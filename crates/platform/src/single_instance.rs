//! Running as a single instance and receiving files opened from outside.
//!
//! Starting the player a second time hands its files to the instance that is
//! already running. The two find each other through a socket at a path both
//! know. On systems without such sockets every start is the first.

use std::io;
use std::path::{Path, PathBuf};

/// The outcome of asking to be the instance that runs.
pub enum Claim {
    /// No other instance is running. This one is to carry on, and can
    /// listen for files from later starts.
    First(InstanceListener),
    /// Another instance is running and has been given the files.
    Forwarded,
}

/// Where the instances of an application find each other: in the directory
/// for the user's runtime files, when the system has one.
pub fn default_socket(application: &str) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty())?;
    Some(PathBuf::from(runtime).join(format!("{application}.sock")))
}

#[cfg(any(unix, windows))]
mod imp {
    use std::io::{self, Read, Write};
    #[cfg(unix)]
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    #[cfg(unix)]
    use std::os::unix::net::{UnixListener, UnixStream};
    #[cfg(windows)]
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::thread::{self, JoinHandle};

    #[cfg(windows)]
    use uds_windows::{UnixListener, UnixStream};

    use super::Claim;

    /// The most bytes of file names taken from one start.
    const MESSAGE_LIMIT: u64 = 16 * 1024 * 1024;

    /// The files as bytes: each path, then a zero byte, which no path holds.
    #[cfg(unix)]
    fn encode(files: &[PathBuf]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for file in files {
            bytes.extend_from_slice(file.as_os_str().as_bytes());
            bytes.push(0);
        }
        bytes
    }

    /// The files as UTF-16 bytes: each path, then a zero unit, which no path
    /// holds.
    #[cfg(windows)]
    fn encode(files: &[PathBuf]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for file in files {
            for unit in file.as_os_str().encode_wide() {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            bytes.extend_from_slice(&0u16.to_le_bytes());
        }
        bytes
    }

    #[cfg(unix)]
    fn decode(bytes: &[u8]) -> Vec<PathBuf> {
        bytes
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| std::ffi::OsString::from_vec(path.to_vec()).into())
            .collect()
    }

    #[cfg(windows)]
    fn decode(bytes: &[u8]) -> Vec<PathBuf> {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        units
            .split(|unit| *unit == 0)
            .filter(|path| !path.is_empty())
            .map(|path| std::ffi::OsString::from_wide(path).into())
            .collect()
    }

    pub struct InstanceListener {
        listener: UnixListener,
        socket: PathBuf,
    }

    /// Listens until it is dropped, and then takes the socket away.
    pub struct Listening {
        socket: PathBuf,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl InstanceListener {
        /// Calls `on_files` with the files of every later start, on a thread
        /// of its own.
        pub fn listen(self, on_files: impl Fn(Vec<PathBuf>) + Send + 'static) -> Listening {
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = Arc::clone(&stop);
            let listener = self.listener;
            let thread = thread::Builder::new()
                .name("instance".into())
                .spawn(move || {
                    for stream in listener.incoming() {
                        if stopped.load(Relaxed) {
                            return;
                        }
                        let Ok(stream) = stream else { continue };
                        let mut bytes = Vec::new();
                        if stream.take(MESSAGE_LIMIT).read_to_end(&mut bytes).is_ok() {
                            on_files(decode(&bytes));
                        }
                    }
                })
                .ok();
            Listening {
                socket: self.socket,
                stop,
                thread,
            }
        }
    }

    impl Drop for Listening {
        fn drop(&mut self) {
            self.stop.store(true, Relaxed);
            // A connection wakes the thread so that it sees the flag.
            let _ = UnixStream::connect(&self.socket);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            let _ = std::fs::remove_file(&self.socket);
        }
    }

    pub fn claim(socket: &Path, files: &[PathBuf]) -> io::Result<Claim> {
        if let Some(directory) = socket.parent() {
            std::fs::create_dir_all(directory)?;
        }
        // Twice: when the socket turns out to be left behind by an instance
        // that is gone, it is taken away and bound anew.
        for _ in 0..2 {
            match UnixListener::bind(socket) {
                Ok(listener) => {
                    return Ok(Claim::First(InstanceListener {
                        listener,
                        socket: socket.to_owned(),
                    }));
                }
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                    match UnixStream::connect(socket) {
                        Ok(mut stream) => {
                            stream.write_all(&encode(files))?;
                            return Ok(Claim::Forwarded);
                        }
                        // Nobody listens there any more.
                        Err(_) => std::fs::remove_file(socket)?,
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "the instance socket could not be taken",
        ))
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::io;
    use std::path::{Path, PathBuf};

    use super::Claim;

    pub struct InstanceListener;

    pub struct Listening;

    impl InstanceListener {
        pub fn listen(self, _on_files: impl Fn(Vec<PathBuf>) + Send + 'static) -> Listening {
            Listening
        }
    }

    pub fn claim(_socket: &Path, _files: &[PathBuf]) -> io::Result<Claim> {
        Ok(Claim::First(InstanceListener))
    }
}

pub use imp::{InstanceListener, Listening};

/// Asks to be the instance that runs. When another instance listens at
/// `socket`, it is given `files` and this start is done. Paths are handed
/// over as given, so they should be absolute.
pub fn claim(socket: &Path, files: &[PathBuf]) -> io::Result<Claim> {
    imp::claim(socket, files)
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;

    fn files() -> Vec<PathBuf> {
        vec![
            PathBuf::from("/music/a b.flac"),
            PathBuf::from("/music/ø.mp3"),
        ]
    }

    // nornheim: SOFT-23
    #[test]
    fn first_start_is_told_it_is_the_first() {
        let directory = TempDir::new().unwrap();

        let claim = claim(&directory.path().join("player.sock"), &[]).unwrap();

        assert!(matches!(claim, Claim::First(_)));
    }

    // nornheim: SOFT-23/AC3
    #[test]
    fn second_start_is_told_its_files_were_forwarded() {
        let directory = TempDir::new().unwrap();
        let socket = directory.path().join("player.sock");
        let Claim::First(listener) = claim(&socket, &[]).unwrap() else {
            panic!("the first start was not the first");
        };
        let _listening = listener.listen(|_| {});

        let second = claim(&socket, &files()).unwrap();

        assert!(matches!(second, Claim::Forwarded));
    }

    // nornheim: SOFT-23/AC3
    #[test]
    fn files_of_the_second_start_reach_the_first_as_given() {
        let directory = TempDir::new().unwrap();
        let socket = directory.path().join("player.sock");
        let Claim::First(listener) = claim(&socket, &[]).unwrap() else {
            panic!("the first start was not the first");
        };
        let (received, forwarded) = mpsc::channel();
        let _listening = listener.listen(move |files| {
            let _ = received.send(files);
        });

        let _second = claim(&socket, &files()).unwrap();

        assert_eq!(forwarded.recv_timeout(Duration::from_secs(10)), Ok(files()));
    }

    // nornheim: SOFT-23
    #[test]
    fn start_after_the_first_instance_has_gone_is_the_first_again() {
        let directory = TempDir::new().unwrap();
        let socket = directory.path().join("player.sock");
        let Claim::First(listener) = claim(&socket, &[]).unwrap() else {
            panic!("the first start was not the first");
        };
        drop(listener.listen(|_| {}));

        let next = claim(&socket, &files()).unwrap();

        assert!(matches!(next, Claim::First(_)));
    }

    // nornheim: SOFT-23
    #[test]
    fn socket_left_behind_by_an_instance_that_crashed_is_taken_over() {
        let directory = TempDir::new().unwrap();
        let socket = directory.path().join("player.sock");
        // Bound and dropped without being taken away, as after a crash.
        #[cfg(unix)]
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        #[cfg(windows)]
        drop(uds_windows::UnixListener::bind(&socket).unwrap());

        let next = claim(&socket, &files()).unwrap();

        assert!(matches!(next, Claim::First(_)));
    }
}
