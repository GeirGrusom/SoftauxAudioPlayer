//! The control thread: the one thread Playback Core runs on.
//!
//! Everything that changes the state arrives here as a message and is
//! handled to completion before the next. Nothing else touches the state, so
//! it needs no lock.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::core::{Command, Core};
use crate::persist::{NoStore, Saved, StorePort, Unreadable};
use crate::ports::{
    EnginePort, EngineReport, Expanded, FolderReport, LibraryPort, LibraryRemade, PluginPort,
    Resolved,
};
use crate::state::{Change, Measuring, Scan};

/// The name of the control thread.
pub const THREAD_NAME: &str = "control";

/// How long the thread waits for a message before it looks at the engine and
/// the position again.
pub const IDLE_INTERVAL: Duration = Duration::from_millis(50);

/// What the control thread is sent.
pub enum Message {
    Command(Command),
    /// A new subscriber to state changes.
    Subscribe(Sender<Change>),
    /// The Library's answer to a resolve request.
    Resolved(Resolved),
    /// Tracks the Library found in sources.
    Expanded(Expanded),
    /// The Library made its database anew.
    LibraryRemade(LibraryRemade),
    /// What the Library says of a music folder.
    MusicFolder(FolderReport),
    /// What the Library is doing about the music folders.
    Scan(Scan),
    /// How far the Library has come with measuring loudness.
    Measuring(Measuring),
    Shutdown,
}

/// An engine the control thread can ask for what has happened.
pub trait PolledEngine: EnginePort + PluginPort {
    /// What the engine has to report since it was last asked.
    fn reports(&mut self) -> Vec<EngineReport>;
}

/// What Playback Core is made of when the player starts.
pub struct Parts<E, L> {
    pub engine: E,
    pub library: L,
    /// Where the state is saved.
    pub store: Box<dyn StorePort>,
    /// The state as it was saved, to start from.
    pub saved: Saved,
    /// The saved files that could not be read.
    pub unreadable: Vec<Unreadable>,
    /// Whether what is to be played is held until the Plugin Host has said
    /// what is installed.
    pub wait_for_plugins: bool,
}

impl<E, L> Parts<E, L> {
    /// Parts for a core that starts empty and saves nothing.
    pub fn new(engine: E, library: L) -> Self {
        Self {
            engine,
            library,
            store: Box::new(NoStore),
            saved: Saved::default(),
            unreadable: Vec::new(),
            wait_for_plugins: false,
        }
    }
}

/// A handle to the control thread. Dropping it ends the thread and saves
/// the state.
pub struct Control {
    messages: Sender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl Control {
    /// Starts the control thread. What the core is made of is made on the
    /// thread itself by `make`, because an engine holds its audio device and
    /// stays on the thread it was made on. `make` is given the sender for
    /// messages to this thread, which a library port needs for its answers.
    /// When `make` returns `None` (the engine could not be started) the
    /// thread ends at once.
    pub fn spawn<E, L>(
        make: impl FnOnce(Sender<Message>) -> Option<Parts<E, L>> + Send + 'static,
    ) -> Self
    where
        E: PolledEngine + 'static,
        L: LibraryPort + 'static,
    {
        let (messages, inbox) = mpsc::channel();
        let to_self = messages.clone();
        let thread = thread::Builder::new()
            .name(THREAD_NAME.into())
            .spawn(move || {
                if let Some(parts) = make(to_self) {
                    let mut core = Core::new(parts.engine, parts.library);
                    core.set_store(parts.store);
                    core.restore(parts.saved, parts.unreadable);
                    if parts.wait_for_plugins {
                        core.wait_for_plugins();
                    }
                    run(core, &inbox);
                }
            })
            .expect("the control thread starts");
        Self {
            messages,
            thread: Some(thread),
        }
    }

    /// A sender for messages to the control thread.
    pub fn sender(&self) -> Sender<Message> {
        self.messages.clone()
    }

    pub fn command(&self, command: Command) {
        let _ = self.messages.send(Message::Command(command));
    }

    /// Subscribes to the state. The first change received is the whole state.
    pub fn subscribe(&self) -> Receiver<Change> {
        let (sender, receiver) = mpsc::channel();
        let _ = self.messages.send(Message::Subscribe(sender));
        receiver
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = self.messages.send(Message::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run<E: PolledEngine, L: LibraryPort>(mut core: Core<E, L>, inbox: &Receiver<Message>) {
    loop {
        match inbox.recv_timeout(IDLE_INTERVAL) {
            Ok(Message::Command(command)) => core.command(command),
            Ok(Message::Subscribe(subscriber)) => core.subscribe(subscriber),
            Ok(Message::Resolved(resolved)) => core.resolved(resolved),
            Ok(Message::Expanded(expanded)) => core.expanded(expanded),
            Ok(Message::LibraryRemade(remade)) => core.library_remade(remade),
            Ok(Message::MusicFolder(report)) => core.music_folder_reported(report),
            Ok(Message::Scan(scan)) => core.scan_reported(scan),
            Ok(Message::Measuring(measuring)) => core.measuring_reported(measuring),
            Ok(Message::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                core.shutdown();
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        for report in core.engine_mut().reports() {
            core.report(report);
        }
        core.tick();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::time::Instant;

    use super::*;
    use crate::ports::{ChainEntry, EngineTrack};
    use crate::state::{EntryId, ParamValue, PlayState, SlotId, TrackRef};

    /// What the fakes on the control thread record, shared with the test.
    #[derive(Default)]
    struct Seen {
        made_on_thread: Option<String>,
        played: Vec<EntryId>,
        reports: Vec<EngineReport>,
    }

    struct ThreadedEngine {
        seen: Arc<Mutex<Seen>>,
    }

    impl EnginePort for ThreadedEngine {
        fn play(&mut self, track: EngineTrack) {
            let mut seen = self.seen.lock().unwrap();
            seen.played.push(track.entry);
            // The fake engine says the track started as soon as it is asked.
            seen.reports.push(EngineReport::TrackStarted {
                entry: track.entry,
                position: 0,
            });
        }

        fn set_next(&mut self, _track: Option<EngineTrack>) {}
        fn pause(&mut self) {}
        fn resume(&mut self) {}
        fn seek(&mut self, _frames: u64) {}
        fn stop(&mut self) {}
        fn set_volume(&mut self, _volume: f32) {}
        fn set_muted(&mut self, _muted: bool) {}
        fn set_audio(&mut self, _audio: &crate::state::AudioSettings) {}
        fn list_devices(&mut self) {}

        fn sample_rate(&self) -> Option<u32> {
            Some(48_000)
        }

        fn position(&self) -> Option<(EntryId, u64)> {
            None
        }
    }

    impl PluginPort for ThreadedEngine {
        fn prepare(
            &mut self,
            _ticket: u64,
            _slot: SlotId,
            _plugin: &str,
            _params: &[ParamValue],
            _state: Option<&[u8]>,
        ) {
        }
        fn discard(&mut self, _slot: SlotId) {}
        fn set_chain(&mut self, _chain: &[ChainEntry]) {}
        fn set_slot_param(&mut self, _slot: SlotId, _index: u32, _value: ParamValue) {}
        fn set_visualizer(&mut self, _plugin: Option<&str>, _params: &[ParamValue]) {}
        fn set_visualizer_param(&mut self, _index: u32, _value: ParamValue) {}
        fn set_decoder_params(&mut self, _plugin: &str, _params: &[ParamValue]) {}
        fn set_decoder_enabled(&mut self, _plugin: &str, _enabled: bool) {}
        fn set_decoder_preference(&mut self, _plugins: &[String]) {}
        fn install(&mut self, _package: &std::path::Path) {}
        fn remove(&mut self, _plugin: &str) {}
        fn carry_on(&mut self) {}
        fn take_states(&mut self) -> Vec<(SlotId, Vec<u8>)> {
            Vec::new()
        }
    }

    impl PolledEngine for ThreadedEngine {
        fn reports(&mut self) -> Vec<EngineReport> {
            std::mem::take(&mut self.seen.lock().unwrap().reports)
        }
    }

    /// A library that finds every track, answering through the control
    /// thread's own inbox as a worker would.
    struct AnsweringLibrary {
        answers: Sender<Message>,
    }

    impl LibraryPort for AnsweringLibrary {
        fn measure_loudness(&mut self, _on: bool) {}

        fn about_to_play(&mut self, _tracks: &[TrackRef]) {}

        fn resolve(&mut self, ticket: u64, track: &TrackRef) {
            let _ = self.answers.send(Message::Resolved(Resolved {
                ticket,
                result: Ok(track.clone()),
            }));
        }

        fn expand(&mut self, ticket: u64, sources: &[std::path::PathBuf]) {
            let _ = self.answers.send(Message::Expanded(Expanded {
                ticket,
                tracks: sources.iter().map(TrackRef::file).collect(),
                done: true,
            }));
        }

        fn cancel(&mut self, _ticket: u64) {}

        fn set_music_folders(&mut self, _folders: &[std::path::PathBuf]) {}

        fn scan_music_folders(&mut self) {}

        fn formats_changed(&mut self) {}
    }

    fn control(seen: &Arc<Mutex<Seen>>) -> Control {
        let seen = Arc::clone(seen);
        Control::spawn(move |answers| {
            seen.lock().unwrap().made_on_thread = thread::current().name().map(str::to_owned);
            Some(Parts::new(
                ThreadedEngine { seen },
                AnsweringLibrary { answers },
            ))
        })
    }

    /// Waits for the state `wanted` to be published.
    fn wait_for(changes: &Receiver<Change>, wanted: PlayState) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(Change::Transport(transport)) =
                changes.recv_timeout(Duration::from_millis(100))
                && transport.state == wanted
            {
                return true;
            }
        }
        false
    }

    // nornheim: SOFT-19/AC7
    #[test]
    fn engine_is_made_on_the_control_thread() {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let control = control(&seen);

        // The first change arrives once the thread is running.
        let _ = control.subscribe().recv_timeout(Duration::from_secs(10));

        assert_eq!(
            seen.lock().unwrap().made_on_thread.as_deref(),
            Some(THREAD_NAME)
        );
    }

    // nornheim: SOFT-19/AC7
    #[test]
    fn commands_sent_to_the_control_thread_lead_to_playing_being_published() {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let control = control(&seen);
        let changes = control.subscribe();

        control.command(Command::Enqueue(vec![TrackRef::file("/music/a.flac")]));
        control.command(Command::Play);

        assert!(wait_for(&changes, PlayState::Playing));
    }

    // nornheim: SOFT-19/AC7
    #[test]
    fn entry_played_through_the_control_thread_reaches_the_engine() {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let control = control(&seen);
        let changes = control.subscribe();
        control.command(Command::Enqueue(vec![TrackRef::file("/music/a.flac")]));

        control.command(Command::Play);
        wait_for(&changes, PlayState::Playing);

        assert_eq!(seen.lock().unwrap().played, [EntryId(1)]);
    }
}
