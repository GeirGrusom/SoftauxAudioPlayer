//! Compiling plugin components to native code, and keeping the result.
//!
//! Compilation is the expensive step in loading a plugin, so it happens on
//! worker threads, never on a playback thread, and its result is stored in a
//! cache on disk. A component is compiled once per machine and per player
//! version; after that its native code is read from the cache.
//!
//! Plugins bundled with the player can come with native code compiled when
//! the player was built, so that the first launch compiles nothing. Such code
//! sits in a file next to the package.
//!
//! Native code is only ever read from those two places, which the player and
//! its installer write to. It is never taken from a plugin package.

use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use sha2::{Digest, Sha256};
use wasmtime::Engine;
use wasmtime::component::Component;

use crate::native_code;

/// The extension of a file holding native code for a bundled plugin. The file
/// is named after the package with this appended: `flac.softaux-plugin.cwasm`.
pub const PRECOMPILED_EXTENSION: &str = "cwasm";

/// Start of every stored native-code file.
const MAGIC: &[u8; 8] = b"SXCWASM1";
const DIGEST_BYTES: usize = 32;
const HEADER_BYTES: usize = MAGIC.len() + 2 * DIGEST_BYTES;

type Digest256 = [u8; DIGEST_BYTES];

fn sha256(bytes: &[u8]) -> Digest256 {
    Sha256::digest(bytes).into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Feeds what is hashed into SHA-256, so that the result is the same in every
/// run and every build, which the standard library's hasher does not promise.
struct Sha256Hasher(Sha256);

impl Hasher for Sha256Hasher {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        let digest: Digest256 = self.0.clone().finalize().into();
        u64::from_le_bytes(digest[..8].try_into().expect("eight bytes"))
    }
}

/// Identifies native code: which component it was compiled from, and by what.
///
/// The second part is Wasmtime's own compatibility hash of the engine. It
/// covers the Wasmtime version, the compiler settings and the processor
/// features compiled for, so a change in any of them gives a different key
/// and the old code is simply not found.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    component: Digest256,
    engine: u64,
}

impl CacheKey {
    pub fn new(engine: &Engine, component: &[u8]) -> Self {
        let mut hasher = Sha256Hasher(Sha256::new());
        engine.precompile_compatibility_hash().hash(&mut hasher);
        Self {
            component: sha256(component),
            engine: hasher.finish(),
        }
    }

    fn file_name(&self) -> String {
        format!(
            "{}-{:016x}.{PRECOMPILED_EXTENSION}",
            hex(&self.component),
            self.engine
        )
    }
}

/// Wraps native code for storage: a magic number, the hash of the component it
/// was compiled from, and a checksum of the code.
fn encode(component: &Digest256, code: &[u8]) -> Vec<u8> {
    let mut file = Vec::with_capacity(HEADER_BYTES + code.len());
    file.extend_from_slice(MAGIC);
    file.extend_from_slice(component);
    file.extend_from_slice(&sha256(code));
    file.extend_from_slice(code);
    file
}

/// Unwraps stored native code. Returns it only when the file is intact and
/// was compiled from the component with the hash `component`.
fn decode<'a>(file: &'a [u8], component: &Digest256) -> Option<&'a [u8]> {
    let (header, code) = file.split_at_checked(HEADER_BYTES)?;
    let (magic, digests) = header.split_at(MAGIC.len());
    let (for_component, checksum) = digests.split_at(DIGEST_BYTES);
    (magic == MAGIC && for_component == component && checksum == sha256(code)).then_some(code)
}

/// The native code in a stored file, when the file is intact: an object
/// file for the machine it was compiled for.
pub fn code_of(file: &[u8]) -> Option<&[u8]> {
    let (header, code) = file.split_at_checked(HEADER_BYTES)?;
    let (magic, digests) = header.split_at(MAGIC.len());
    let (_, checksum) = digests.split_at(DIGEST_BYTES);
    (magic == MAGIC && checksum == sha256(code)).then_some(code)
}

/// Compiles `component` to native code in the form stored beside a bundled
/// plugin. This is what the player's packaging step calls.
pub fn precompile(engine: &Engine, component: &[u8]) -> wasmtime::Result<Vec<u8>> {
    Ok(encode(
        &sha256(component),
        &engine.precompile_component(component)?,
    ))
}

/// The compiled-code cache: a directory of native-code files named by key.
#[derive(Debug, Clone)]
pub struct CodeCache {
    directory: PathBuf,
}

impl CodeCache {
    /// A cache in `directory`, which is created when first written to.
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }

    pub fn path_of(&self, key: &CacheKey) -> PathBuf {
        self.directory.join(key.file_name())
    }

    fn read(&self, key: &CacheKey) -> Option<Vec<u8>> {
        fs::read(self.path_of(key)).ok()
    }

    /// Stores a file under `key`. It is written beside its final place and
    /// renamed, so a reader sees either the old file or the whole new one.
    /// Failing to store is not an error: the plugin is compiled again next time.
    fn write(&self, key: &CacheKey, file: &[u8]) {
        let stored = fs::create_dir_all(&self.directory).and_then(|()| {
            let path = self.path_of(key);
            let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
            fs::File::create(&temporary)
                .and_then(|mut handle| handle.write_all(file))
                .and_then(|()| fs::rename(&temporary, &path))
        });
        // Nothing useful can be done about a cache that cannot be written.
        let _ = stored;
    }
}

/// Where the native code of a loaded plugin came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeSource {
    /// Compiled now, on the named worker thread, and stored in the cache.
    Compiled { worker: String },
    /// Read from the compiled-code cache.
    Cache,
    /// Read from the file installed beside a bundled plugin.
    Precompiled,
}

/// A plugin's component, ready to instantiate.
pub struct Loaded {
    pub component: Component,
    pub source: CodeSource,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CompileError {
    #[error("the component could not be compiled: {0}")]
    Compilation(String),
    #[error("the compile workers have stopped")]
    WorkersStopped,
}

/// How many plugins were loaded from each source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LoadCounts {
    pub compiled: u64,
    pub from_cache: u64,
    pub precompiled: u64,
}

#[derive(Default)]
struct Counters {
    compiled: AtomicU64,
    from_cache: AtomicU64,
    precompiled: AtomicU64,
}

struct Request {
    component: Vec<u8>,
    /// The file beside a bundled plugin that may hold its native code.
    precompiled: Option<PathBuf>,
    reply: Sender<Result<Loaded, CompileError>>,
}

/// The worker threads that load and compile plugins.
pub struct CompileWorkers {
    requests: Option<Sender<Request>>,
    workers: Vec<JoinHandle<()>>,
    counters: Arc<Counters>,
}

impl CompileWorkers {
    /// Starts `workers` threads that compile for `engine` and keep their
    /// results in `cache`.
    pub fn start(engine: Engine, cache: CodeCache, workers: usize) -> Self {
        let (requests, inbox) = mpsc::channel::<Request>();
        let inbox = Arc::new(Mutex::new(inbox));
        let counters = Arc::new(Counters::default());
        let workers = (0..workers.max(1))
            .map(|index| {
                let name = format!("plugin-compile-{index}");
                let engine = engine.clone();
                let cache = cache.clone();
                let inbox = Arc::clone(&inbox);
                let counters = Arc::clone(&counters);
                thread::Builder::new()
                    .name(name.clone())
                    .spawn(move || {
                        loop {
                            // The lock is held only while waiting for a
                            // request, not while serving it.
                            let request = inbox
                                .lock()
                                .expect("no worker panics holding the lock")
                                .recv();
                            let Ok(request) = request else { return };
                            let result = load(
                                &engine,
                                &cache,
                                &counters,
                                &name,
                                &request.component,
                                request.precompiled.as_deref(),
                            );
                            // The requester may have stopped waiting.
                            let _ = request.reply.send(result);
                        }
                    })
                    .expect("a compile worker thread starts")
            })
            .collect();
        Self {
            requests: Some(requests),
            workers,
            counters,
        }
    }

    /// Asks for `component` to be made ready. The answer arrives on the
    /// returned channel. `precompiled` names the file beside a bundled plugin
    /// that may hold its native code; it is `None` for installed plugins.
    pub fn load(
        &self,
        component: Vec<u8>,
        precompiled: Option<PathBuf>,
    ) -> Receiver<Result<Loaded, CompileError>> {
        let (reply, answer) = mpsc::channel();
        let request = Request {
            component,
            precompiled,
            reply,
        };
        if let Some(Err(mpsc::SendError(request))) = self
            .requests
            .as_ref()
            .map(|requests| requests.send(request))
        {
            let _ = request.reply.send(Err(CompileError::WorkersStopped));
        }
        answer
    }

    pub fn counts(&self) -> LoadCounts {
        LoadCounts {
            compiled: self.counters.compiled.load(Relaxed),
            from_cache: self.counters.from_cache.load(Relaxed),
            precompiled: self.counters.precompiled.load(Relaxed),
        }
    }
}

impl Drop for CompileWorkers {
    fn drop(&mut self) {
        // Closing the channel ends each worker's loop.
        self.requests = None;
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

/// Makes native code out of a stored file, when the file is intact, belongs
/// to this component and this engine accepts it.
///
/// `file` must have been read from the compiled-code cache or from beside a
/// bundled plugin. Every caller is in this module.
// miri-skip: every test here compiles or loads machine code with Cranelift, which Miri cannot execute
#[allow(
    unsafe_code,
    reason = "the one call that loads stored native code; see native_code for why that is unsafe"
)]
fn from_stored(engine: &Engine, file: &[u8], component: &Digest256) -> Option<Component> {
    let code = decode(file, component)?;
    // SAFETY: `file` was read from the compiled-code cache or from beside a
    // bundled plugin, the two locations only the player and its installer
    // write to, and `decode` has just verified its checksum and that it was
    // compiled from this component.
    unsafe { native_code::load(engine, code) }.ok()
}

fn load(
    engine: &Engine,
    cache: &CodeCache,
    counters: &Counters,
    worker: &str,
    component: &[u8],
    precompiled: Option<&Path>,
) -> Result<Loaded, CompileError> {
    let key = CacheKey::new(engine, component);

    if let Some(loaded) = precompiled
        .and_then(|path| fs::read(path).ok())
        .and_then(|file| from_stored(engine, &file, &key.component))
    {
        counters.precompiled.fetch_add(1, Relaxed);
        return Ok(Loaded {
            component: loaded,
            source: CodeSource::Precompiled,
        });
    }

    if let Some(loaded) = cache
        .read(&key)
        .and_then(|file| from_stored(engine, &file, &key.component))
    {
        counters.from_cache.fetch_add(1, Relaxed);
        return Ok(Loaded {
            component: loaded,
            source: CodeSource::Cache,
        });
    }

    // Not stored, or stored but damaged or stale: compile, and replace it.
    let code = engine
        .precompile_component(component)
        .map_err(|error| CompileError::Compilation(format!("{error:#}")))?;
    let file = encode(&key.component, &code);
    cache.write(&key, &file);
    let loaded = from_stored(engine, &file, &key.component).ok_or_else(|| {
        CompileError::Compilation("the engine refused the code it had just compiled".into())
    })?;
    counters.compiled.fetch_add(1, Relaxed);
    Ok(Loaded {
        component: loaded,
        source: CodeSource::Compiled {
            worker: worker.to_owned(),
        },
    })
}

#[cfg(test)]
mod tests {
    use softaux_test_fixtures::Fixture;
    use tempfile::TempDir;

    use super::*;
    use crate::engine;

    /// Fixtures that are valid plugins.
    const VALID: [Fixture; 5] = [
        Fixture::Gain,
        Fixture::FaultyDsp,
        Fixture::PcmDecoder,
        Fixture::ToneDecoder,
        Fixture::FaultyDecoder,
    ];

    fn workers(cache: &TempDir) -> CompileWorkers {
        CompileWorkers::start(
            engine::new().unwrap(),
            CodeCache::new(cache.path().join("plugins")),
            2,
        )
    }

    fn source(
        workers: &CompileWorkers,
        fixture: Fixture,
        precompiled: Option<PathBuf>,
    ) -> CodeSource {
        workers
            .load(fixture.component().to_vec(), precompiled)
            .recv()
            .unwrap()
            .map(|loaded| loaded.source)
            .unwrap()
    }

    fn cache_files(cache: &TempDir) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = fs::read_dir(cache.path().join("plugins"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        files.sort();
        files
    }

    // nornheim: SOFT-7/AC6
    #[test]
    fn component_not_in_the_cache_is_compiled_on_a_compile_worker() {
        let cache = TempDir::new().unwrap();

        let source = source(&workers(&cache), Fixture::Gain, None);

        assert!(matches!(
            source,
            CodeSource::Compiled { ref worker } if worker.starts_with("plugin-compile-")
        ));
    }

    // nornheim: SOFT-7/AC2
    #[test]
    fn compiled_code_is_stored_in_the_cache_under_its_key() {
        let cache = TempDir::new().unwrap();
        source(&workers(&cache), Fixture::Gain, None);

        let expected = CodeCache::new(cache.path().join("plugins")).path_of(&CacheKey::new(
            &engine::new().unwrap(),
            Fixture::Gain.component(),
        ));

        assert_eq!(cache_files(&cache), [expected]);
    }

    // nornheim: SOFT-7/AC7
    #[test]
    fn component_already_in_the_cache_is_loaded_from_the_cache() {
        let cache = TempDir::new().unwrap();
        source(&workers(&cache), Fixture::Gain, None);

        let source = source(&workers(&cache), Fixture::Gain, None);

        assert_eq!(source, CodeSource::Cache);
    }

    // nornheim: SOFT-7/AC7
    #[test]
    fn start_with_a_populated_cache_loads_every_plugin_from_the_cache() {
        let cache = TempDir::new().unwrap();
        let first_run = workers(&cache);
        for fixture in VALID {
            source(&first_run, fixture, None);
        }
        drop(first_run);

        let second_run = workers(&cache);
        for fixture in VALID {
            source(&second_run, fixture, None);
        }

        assert_eq!(
            second_run.counts(),
            LoadCounts {
                compiled: 0,
                from_cache: VALID.len() as u64,
                precompiled: 0,
            }
        );
    }

    // nornheim: SOFT-7/AC2
    #[test]
    fn two_components_get_two_cache_entries() {
        let cache = TempDir::new().unwrap();
        let workers = workers(&cache);
        source(&workers, Fixture::Gain, None);
        source(&workers, Fixture::ToneDecoder, None);

        assert_eq!(cache_files(&cache).len(), 2);
    }

    // nornheim: SOFT-7/AC2
    #[test]
    fn key_for_an_engine_with_other_compiler_settings_is_a_different_key() {
        let mut other = engine::config();
        other.cranelift_opt_level(wasmtime::OptLevel::None);
        let other = Engine::new(&other).unwrap();

        assert_ne!(
            CacheKey::new(&other, Fixture::Gain.component()),
            CacheKey::new(&engine::new().unwrap(), Fixture::Gain.component())
        );
    }

    // nornheim: SOFT-7/AC9
    #[test]
    fn damaged_cache_entry_is_replaced_by_a_fresh_compile() {
        let cache = TempDir::new().unwrap();
        source(&workers(&cache), Fixture::Gain, None);
        let entry = cache_files(&cache).remove(0);
        let mut bytes = fs::read(&entry).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
        fs::write(&entry, bytes).unwrap();

        let source = source(&workers(&cache), Fixture::Gain, None);

        assert!(matches!(source, CodeSource::Compiled { .. }));
    }

    // nornheim: SOFT-7/AC9
    #[test]
    fn cache_entry_replaced_after_damage_is_loaded_from_the_cache_next_time() {
        let cache = TempDir::new().unwrap();
        source(&workers(&cache), Fixture::Gain, None);
        let entry = cache_files(&cache).remove(0);
        fs::write(&entry, b"SXCWASM1 but nothing like native code").unwrap();
        source(&workers(&cache), Fixture::Gain, None);

        let source = source(&workers(&cache), Fixture::Gain, None);

        assert_eq!(source, CodeSource::Cache);
    }

    // nornheim: SOFT-7/AC8
    #[test]
    fn precompiled_code_for_the_component_is_loaded_in_place_of_compiling() {
        let cache = TempDir::new().unwrap();
        let beside = cache.path().join("gain.softaux-plugin.cwasm");
        fs::write(
            &beside,
            precompile(&engine::new().unwrap(), Fixture::Gain.component()).unwrap(),
        )
        .unwrap();

        let source = source(&workers(&cache), Fixture::Gain, Some(beside));

        assert_eq!(source, CodeSource::Precompiled);
    }

    // nornheim: SOFT-7/AC8
    #[test]
    fn precompiled_code_for_another_component_leads_to_compiling_the_component() {
        let cache = TempDir::new().unwrap();
        let beside = cache.path().join("gain.softaux-plugin.cwasm");
        fs::write(
            &beside,
            precompile(&engine::new().unwrap(), Fixture::ToneDecoder.component()).unwrap(),
        )
        .unwrap();

        let source = source(&workers(&cache), Fixture::Gain, Some(beside));

        assert!(matches!(source, CodeSource::Compiled { .. }));
    }

    // nornheim: SOFT-7/AC8
    #[test]
    fn precompiled_code_from_an_engine_with_other_settings_leads_to_compiling() {
        let cache = TempDir::new().unwrap();
        let mut other = engine::config();
        other.epoch_interruption(false);
        let beside = cache.path().join("gain.softaux-plugin.cwasm");
        fs::write(
            &beside,
            precompile(&Engine::new(&other).unwrap(), Fixture::Gain.component()).unwrap(),
        )
        .unwrap();

        let source = source(&workers(&cache), Fixture::Gain, Some(beside));

        assert!(matches!(source, CodeSource::Compiled { .. }));
    }

    // nornheim: SOFT-7
    #[test]
    fn bytes_that_are_not_a_component_fail_with_a_compilation_error() {
        let cache = TempDir::new().unwrap();

        let result = workers(&cache)
            .load(b"not a component".to_vec(), None)
            .recv()
            .unwrap();

        assert!(matches!(result, Err(CompileError::Compilation(_))));
    }

    // nornheim: SOFT-7/AC9
    #[test]
    fn stored_file_with_one_byte_changed_is_not_decoded() {
        let component = sha256(b"component");
        let mut file = encode(&component, b"native code");
        file[HEADER_BYTES] ^= 1;

        assert_eq!(decode(&file, &component), None);
    }

    // nornheim: SOFT-7
    #[test]
    fn stored_file_decodes_to_the_code_it_was_encoded_from() {
        let component = sha256(b"component");

        assert_eq!(
            decode(&encode(&component, b"native code"), &component),
            Some(&b"native code"[..])
        );
    }
}
