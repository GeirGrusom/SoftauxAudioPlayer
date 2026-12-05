//! Reading tags and cover art: in priority order, a few at a time, with
//! what was read kept in memory and, for tags, in the library's database,
//! so that a file is read once and not once for each run of the player.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::SystemTime;

use crate::cover::{self, CoverImage, MAX_FOLDER_IMAGE_BYTES};
use crate::database::writer::Writer;
use crate::database::{self, Stored};
use crate::metadata::TrackMetadata;
use crate::source::{Stamp, local};
use crate::tags::TagSource;
use crate::track::TrackRef;

/// How many tags are read at a time, so that a scan of a long playlist does
/// not take the disk from the decode thread.
pub const WORKERS: usize = 2;

/// How many tracks' metadata is kept.
pub const METADATA_CACHED: usize = 20_000;

/// How many scaled pictures are kept.
pub const PICTURES_CACHED: usize = 64;

/// Whose turn it is. Requests of a higher priority are served first, and
/// those of the same priority in the order they were made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// The track playing and the one after it.
    Playing = 0,
    /// A row the listener can see.
    Visible = 1,
    /// The rest of the queue or playlist.
    Background = 2,
}

/// Why there is no metadata or picture.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unavailable {
    /// The request was cancelled before it was started.
    #[error("the request was cancelled")]
    Cancelled,
    /// The file could not be read for it. The track may play all the same.
    #[error("{0}")]
    Failed(String),
}

/// What the reader answers with.
#[derive(Debug, Clone, PartialEq)]
pub enum ReadEvent {
    Metadata {
        ticket: u64,
        track: TrackRef,
        result: Result<Arc<TrackMetadata>, Unavailable>,
    },
    /// The picture for a track scaled to the size asked for, or `None`
    /// when the track has none.
    CoverArt {
        ticket: u64,
        track: TrackRef,
        size: u32,
        result: Result<Option<Arc<CoverImage>>, Unavailable>,
    },
}

/// A file as it was when something was read from it. A file that has
/// changed since has another size or time, and is read again.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FileKey {
    track: TrackRef,
    size: u64,
    modified: Option<SystemTime>,
}

impl FileKey {
    fn of(track: &TrackRef) -> Result<Self, String> {
        let metadata = std::fs::metadata(&track.path).map_err(|error| error.to_string())?;
        Ok(Self {
            track: track.clone(),
            size: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }

    /// The file's stamp as the local source gives it, so that what a scan
    /// stored of the file is found here, and the other way round.
    fn stamp(&self) -> Stamp {
        local::stamp(self.size, self.modified)
    }
}

/// Keeps the entries used most recently, up to a bound.
struct Cache<K, V> {
    entries: HashMap<K, (V, u64)>,
    bound: usize,
    uses: u64,
}

impl<K: Hash + Eq + Clone, V: Clone> Cache<K, V> {
    fn new(bound: usize) -> Self {
        Self {
            entries: HashMap::new(),
            bound: bound.max(1),
            uses: 0,
        }
    }

    fn get(&mut self, key: &K) -> Option<V> {
        self.uses += 1;
        let (value, used) = self.entries.get_mut(key)?;
        *used = self.uses;
        Some(value.clone())
    }

    fn insert(&mut self, key: K, value: V) {
        self.uses += 1;
        self.entries.insert(key, (value, self.uses));
        while self.entries.len() > self.bound {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => self.entries.remove(&key),
                None => break,
            };
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Job {
    Metadata {
        ticket: u64,
        track: TrackRef,
    },
    CoverArt {
        ticket: u64,
        track: TrackRef,
        size: u32,
    },
}

impl Job {
    fn ticket(&self) -> u64 {
        match self {
            Self::Metadata { ticket, .. } | Self::CoverArt { ticket, .. } => *ticket,
        }
    }

    /// The answer to a request that will not be carried out.
    fn cancelled(self) -> ReadEvent {
        match self {
            Self::Metadata { ticket, track } => ReadEvent::Metadata {
                ticket,
                track,
                result: Err(Unavailable::Cancelled),
            },
            Self::CoverArt {
                ticket,
                track,
                size,
            } => ReadEvent::CoverArt {
                ticket,
                track,
                size,
                result: Err(Unavailable::Cancelled),
            },
        }
    }
}

/// Something to do when no request is waiting.
pub type Work = Box<dyn FnOnce() + Send>;

/// What a worker does next.
enum Next {
    Job(Job),
    Work(Work),
}

#[derive(Default)]
struct Pending {
    /// One queue per priority, the highest first.
    queues: [VecDeque<Job>; 3],
    /// What is done when the queues are empty, in the order it was given.
    work: VecDeque<Work>,
    closed: bool,
}

/// Gives the tag readers something to do when no request is waiting: the
/// scan's reading, which is behind everything else they do and is held to
/// the same few files at a time.
#[derive(Clone)]
pub struct Idle {
    shared: Arc<Shared>,
}

impl Idle {
    /// Has `work` done by a tag reader when it has no request to answer.
    /// Work given to a reader that has closed is dropped.
    pub fn run(&self, work: Work) {
        self.shared
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .work
            .push_back(work);
        self.shared.wake.notify_one();
    }
}

type MetadataResult = Result<Arc<TrackMetadata>, String>;

/// Scaled pictures by file and size. `None` is kept too: a file known to
/// have no picture is not searched again.
type PictureCache = Cache<(FileKey, u32), Option<Arc<CoverImage>>>;

struct Shared {
    pending: Mutex<Pending>,
    wake: Condvar,
    tags: Arc<dyn TagSource>,
    events: Box<dyn Fn(ReadEvent) + Send + Sync>,
    metadata: Mutex<Cache<FileKey, MetadataResult>>,
    pictures: Mutex<PictureCache>,
    /// Where what is read is sent to be kept between runs. `None` for a
    /// reader that keeps things in memory only.
    database: Option<Arc<Writer>>,
}

impl Shared {
    /// A track's metadata, from the first of these that has it for the
    /// file as it is now: memory, the database, the file itself.
    /// `connection` is the worker's own connection to the database, opened
    /// when it is first needed.
    fn read_metadata(
        &self,
        track: &TrackRef,
        connection: &mut Option<database::Reader>,
    ) -> MetadataResult {
        let key = FileKey::of(track)?;
        let cached = self
            .metadata
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key);
        if let Some(cached) = cached {
            return cached;
        }
        let result = match self.kept(track, &key, connection) {
            Some(kept) => kept,
            None => {
                let read = self
                    .tags
                    .metadata(track)
                    .map(|raw| Arc::new(TrackMetadata::from_decoder(&raw.tags, &raw.facts)));
                if let Some(writer) = &self.database {
                    writer.store(Stored {
                        item: local::item(&track.path),
                        root: None,
                        subsong: track.subsong,
                        stamp: key.stamp(),
                        outcome: read.clone().map(|metadata| (*metadata).clone()),
                    });
                }
                read
            }
        };
        self.metadata
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, result.clone());
        result
    }

    /// What the database keeps of a track, when the file is as it was when
    /// that was read. A database that is not there or cannot be asked is
    /// the same as one that does not know: the file is read.
    fn kept(
        &self,
        track: &TrackRef,
        key: &FileKey,
        connection: &mut Option<database::Reader>,
    ) -> Option<MetadataResult> {
        let writer = self.database.as_ref()?;
        if connection.is_none() {
            // The writer makes the database on its own thread, so it may
            // not be there for the first requests.
            *connection = database::Reader::open(writer.path()).ok();
        }
        let item = local::item(&track.path);
        match connection.as_ref()?.stored(&item, track.subsong) {
            Ok(Some(stored)) if stored.stamp == key.stamp() => {
                writer.used(item);
                Some(stored.outcome.map(Arc::new))
            }
            Ok(_) => None,
            Err(_) => {
                // The file may have been set aside and made anew since the
                // connection was opened. The next request opens another.
                *connection = None;
                None
            }
        }
    }

    fn read_cover(&self, track: &TrackRef, size: u32) -> Result<Option<Arc<CoverImage>>, String> {
        let key = (FileKey::of(track)?, size);
        let cached = self
            .pictures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key);
        if let Some(cached) = cached {
            return Ok(cached);
        }
        // A picture stored in the file, or else an image beside it. A file
        // whose pictures cannot be read may still have one beside it.
        let embedded = self.tags.pictures(track).unwrap_or_default();
        let image = cover::choose(&embedded)
            .and_then(|picture| cover::decode(&picture.data, size))
            .or_else(|| {
                let file = cover::folder_image(track.path.parent()?)?;
                let small_enough = std::fs::metadata(&file)
                    .is_ok_and(|metadata| metadata.len() <= MAX_FOLDER_IMAGE_BYTES);
                small_enough
                    .then(|| std::fs::read(&file).ok())
                    .flatten()
                    .and_then(|data| cover::decode(&data, size))
            })
            .map(Arc::new);
        self.pictures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, image.clone());
        Ok(image)
    }

    fn carry_out(&self, job: Job, connection: &mut Option<database::Reader>) {
        let event = match job {
            Job::Metadata { ticket, track } => ReadEvent::Metadata {
                ticket,
                result: self
                    .read_metadata(&track, connection)
                    .map_err(Unavailable::Failed),
                track,
            },
            Job::CoverArt {
                ticket,
                track,
                size,
            } => ReadEvent::CoverArt {
                ticket,
                size,
                result: self.read_cover(&track, size).map_err(Unavailable::Failed),
                track,
            },
        };
        (self.events)(event);
    }

    /// The next request to carry out, waiting for one if there is none.
    /// `None` when the reader is closing.
    fn next(&self) -> Option<Next> {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if pending.closed {
                return None;
            }
            if let Some(job) = pending.queues.iter_mut().find_map(VecDeque::pop_front) {
                return Some(Next::Job(job));
            }
            if let Some(work) = pending.work.pop_front() {
                return Some(Next::Work(work));
            }
            pending = self
                .wake
                .wait(pending)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Reads tags and cover art on a few workers. Dropping it ends them once
/// they have finished what they are reading.
pub struct Reader {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

impl Reader {
    /// Starts `workers` workers that read through `tags` and answer
    /// through `events`, which is called on the workers. With a `database`,
    /// a file's tags are looked for there before the file is read, and
    /// what is read is sent there to be kept.
    pub fn start(
        tags: Arc<dyn TagSource>,
        events: impl Fn(ReadEvent) + Send + Sync + 'static,
        workers: usize,
        metadata_cached: usize,
        database: Option<Arc<Writer>>,
    ) -> Self {
        let shared = Arc::new(Shared {
            pending: Mutex::new(Pending::default()),
            wake: Condvar::new(),
            tags,
            events: Box::new(events),
            metadata: Mutex::new(Cache::new(metadata_cached)),
            pictures: Mutex::new(Cache::new(PICTURES_CACHED)),
            database,
        });
        let workers = (0..workers.max(1))
            .filter_map(|number| {
                let shared = Arc::clone(&shared);
                thread::Builder::new()
                    .name(format!("library-tags-{number}"))
                    .spawn(move || {
                        let mut connection = None;
                        while let Some(next) = shared.next() {
                            match next {
                                Next::Job(job) => shared.carry_out(job, &mut connection),
                                Next::Work(work) => work(),
                            }
                        }
                    })
                    .ok()
            })
            .collect();
        Self { shared, workers }
    }

    /// A way of giving the readers work for when they have no request.
    pub fn idle(&self) -> Idle {
        Idle {
            shared: Arc::clone(&self.shared),
        }
    }

    fn enqueue(&self, job: Job, priority: Priority) {
        self.shared
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .queues[priority as usize]
            .push_back(job);
        self.shared.wake.notify_one();
    }

    /// Asks for a track's metadata. Answered with [`ReadEvent::Metadata`].
    pub fn request_metadata(&self, ticket: u64, track: TrackRef, priority: Priority) {
        self.enqueue(Job::Metadata { ticket, track }, priority);
    }

    /// Asks for the picture for a track, scaled to fit a square of `size`
    /// pixels. Answered with [`ReadEvent::CoverArt`].
    pub fn request_cover_art(&self, ticket: u64, track: TrackRef, size: u32, priority: Priority) {
        self.enqueue(
            Job::CoverArt {
                ticket,
                track,
                size,
            },
            priority,
        );
    }

    /// The answer to the request made with `ticket` is no longer wanted. If
    /// it has not been started it is answered as cancelled; one that has
    /// been started is answered as usual.
    pub fn cancel(&self, ticket: u64) {
        let cancelled = {
            let mut pending = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            pending.queues.iter_mut().find_map(|queue| {
                let index = queue.iter().position(|job| job.ticket() == ticket)?;
                queue.remove(index)
            })
        };
        if let Some(job) = cancelled {
            (self.shared.events)(job.cancelled());
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.shared
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .closed = true;
        self.shared.wake.notify_all();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;
    use crate::cover::tests::png;
    use crate::tags::{RawMetadata, RawPicture};

    /// A source of tags that gives each file its name as title, counts how
    /// often each file is read, and can be held up.
    struct FakeTags {
        reads: Mutex<Vec<TrackRef>>,
        /// While a sender is here, a read announces itself through it and
        /// waits to be let through.
        started: Mutex<Option<Sender<()>>>,
        /// Whether reads are let through.
        open: (Mutex<bool>, Condvar),
        pictures: Vec<RawPicture>,
    }

    impl FakeTags {
        fn new(pictures: Vec<RawPicture>) -> Arc<Self> {
            Arc::new(Self {
                reads: Mutex::new(Vec::new()),
                started: Mutex::new(None),
                open: (Mutex::new(true), Condvar::new()),
                pictures,
            })
        }

        fn reads_of(&self, track: &TrackRef) -> usize {
            self.reads
                .lock()
                .unwrap()
                .iter()
                .filter(|read| *read == track)
                .count()
        }
    }

    impl TagSource for FakeTags {
        fn metadata(&self, track: &TrackRef) -> Result<RawMetadata, String> {
            self.reads.lock().unwrap().push(track.clone());
            let started = self.started.lock().unwrap().clone();
            if let Some(started) = started {
                let _ = started.send(());
                let (open, opened) = &self.open;
                let _unused = opened
                    .wait_timeout_while(open.lock().unwrap(), Duration::from_secs(10), |open| {
                        !*open
                    })
                    .unwrap();
            }
            let name = track.path.file_stem().unwrap().to_string_lossy();
            if name == "broken" {
                return Err("the decoder trapped".to_owned());
            }
            // A tag outside the standard set, which says how long the file
            // was when it was read.
            let length = std::fs::metadata(&track.path).map_or(0, |file| file.len());
            Ok(RawMetadata {
                tags: vec![
                    ("title".into(), name.into_owned()),
                    ("x-length".into(), length.to_string()),
                ],
                ..RawMetadata::default()
            })
        }

        fn pictures(&self, _track: &TrackRef) -> Result<Vec<RawPicture>, String> {
            Ok(self.pictures.clone())
        }
    }

    struct Rig {
        directory: TempDir,
        tags: Arc<FakeTags>,
        reader: Reader,
        events: Receiver<ReadEvent>,
    }

    fn rig_with(pictures: Vec<RawPicture>, cached: usize) -> Rig {
        let tags = FakeTags::new(pictures);
        let (sender, events) = mpsc::channel();
        let sender = Mutex::new(sender);
        let reader = Reader::start(
            Arc::clone(&tags) as Arc<dyn TagSource>,
            move |event| {
                let _ = sender.lock().unwrap().send(event);
            },
            1,
            cached,
            None,
        );
        Rig {
            directory: TempDir::new().unwrap(),
            tags,
            reader,
            events,
        }
    }

    fn rig() -> Rig {
        rig_with(Vec::new(), 100)
    }

    impl Rig {
        /// A track whose file is there.
        fn track(&self, name: &str) -> TrackRef {
            let track = TrackRef::file(self.directory.path().join(format!("{name}.flac")));
            if !track.path.exists() {
                std::fs::write(&track.path, b"audio").unwrap();
            }
            track
        }

        fn next(&self) -> ReadEvent {
            self.events
                .recv_timeout(Duration::from_secs(10))
                .expect("an event")
        }

        /// Asks for a track's metadata and waits for the answer.
        fn read(&self, name: &str) -> ReadEvent {
            self.reader
                .request_metadata(0, self.track(name), Priority::Visible);
            self.next()
        }

        fn title(event: &ReadEvent) -> Option<String> {
            match event {
                ReadEvent::Metadata {
                    result: Ok(metadata),
                    ..
                } => metadata.title.clone(),
                _ => None,
            }
        }

        /// Holds reads up. Returns what tells when a read has started.
        fn hold(&self) -> Receiver<()> {
            let (started_in, started) = mpsc::channel();
            *self.tags.open.0.lock().unwrap() = false;
            *self.tags.started.lock().unwrap() = Some(started_in);
            started
        }

        /// Lets reads through again, the one held up included.
        fn release(&self) {
            *self.tags.started.lock().unwrap() = None;
            *self.tags.open.0.lock().unwrap() = true;
            self.tags.open.1.notify_all();
        }
    }

    // nornheim: SOFT-25/AC9
    #[test]
    fn request_is_answered_with_the_tracks_metadata_and_its_ticket() {
        let rig = rig();
        let track = rig.track("So What");

        rig.reader
            .request_metadata(41, track.clone(), Priority::Visible);

        let event = rig.next();
        assert_eq!(
            (
                matches!(&event, ReadEvent::Metadata { ticket: 41, track: answered, .. } if *answered == track),
                Rig::title(&event)
            ),
            (true, Some("So What".to_owned()))
        );
    }

    // nornheim: SOFT-25/AC11
    #[test]
    fn second_request_for_an_unchanged_file_is_answered_without_reading_it_again() {
        let rig = rig();
        rig.read("a");

        rig.read("a");

        assert_eq!(rig.tags.reads_of(&rig.track("a")), 1);
    }

    // nornheim: SOFT-25/AC11
    #[test]
    fn file_that_has_changed_is_read_again() {
        let rig = rig();
        rig.read("a");
        std::fs::write(&rig.track("a").path, b"audio, and more of it").unwrap();

        rig.read("a");

        assert_eq!(rig.tags.reads_of(&rig.track("a")), 2);
    }

    // nornheim: SOFT-25/AC11
    #[test]
    fn entry_used_least_recently_is_the_one_dropped_at_the_bound() {
        let rig = rig_with(Vec::new(), 2);
        rig.read("a");
        rig.read("b");
        rig.read("a");
        rig.read("c");

        rig.read("a");
        rig.read("b");

        assert_eq!(
            (
                rig.tags.reads_of(&rig.track("a")),
                rig.tags.reads_of(&rig.track("b"))
            ),
            (1, 2)
        );
    }

    // nornheim: SOFT-25/AC10
    #[test]
    fn requests_are_served_in_the_order_of_their_priority() {
        let rig = rig();
        let started = rig.hold();
        // The worker is busy with this one while the others are asked for.
        rig.reader
            .request_metadata(0, rig.track("first"), Priority::Background);
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        rig.reader
            .request_metadata(3, rig.track("rest"), Priority::Background);
        rig.reader
            .request_metadata(2, rig.track("row"), Priority::Visible);
        rig.reader
            .request_metadata(1, rig.track("playing"), Priority::Playing);

        rig.release();

        let titles: Vec<_> = (0..4).map(|_| Rig::title(&rig.next()).unwrap()).collect();
        assert_eq!(titles, ["first", "playing", "row", "rest"]);
    }

    // nornheim: SOFT-83/AC7
    #[test]
    fn request_made_after_idle_work_was_given_is_carried_out_before_the_work_is_done() {
        let rig = rig();
        let started = rig.hold();
        rig.reader
            .request_metadata(0, rig.track("busy"), Priority::Visible);
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let (done, files_read_before_the_work) = mpsc::channel();
        let tags = Arc::clone(&rig.tags);
        rig.reader.idle().run(Box::new(move || {
            let _ = done.send(tags.reads.lock().unwrap().len());
        }));
        rig.reader
            .request_metadata(1, rig.track("row"), Priority::Background);

        rig.release();

        assert_eq!(
            files_read_before_the_work.recv_timeout(Duration::from_secs(10)),
            Ok(2)
        );
    }

    // nornheim: SOFT-25/AC10
    #[test]
    fn request_cancelled_before_it_is_started_is_answered_as_cancelled() {
        let rig = rig();
        let started = rig.hold();
        rig.reader
            .request_metadata(0, rig.track("busy"), Priority::Visible);
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let track = rig.track("scrolled away");
        rig.reader
            .request_metadata(8, track.clone(), Priority::Visible);

        rig.reader.cancel(8);

        let answer = rig.next();
        rig.release();
        assert_eq!(
            answer,
            ReadEvent::Metadata {
                ticket: 8,
                track,
                result: Err(Unavailable::Cancelled),
            }
        );
    }

    // nornheim: SOFT-25/AC12
    #[test]
    fn file_whose_tags_cannot_be_read_is_answered_as_unavailable_with_the_reason() {
        let rig = rig();
        let track = rig.track("broken");

        rig.reader
            .request_metadata(5, track.clone(), Priority::Visible);

        assert_eq!(
            rig.next(),
            ReadEvent::Metadata {
                ticket: 5,
                track,
                result: Err(Unavailable::Failed("the decoder trapped".into())),
            }
        );
    }

    fn cover_size(event: &ReadEvent) -> Option<(u32, u32)> {
        match event {
            ReadEvent::CoverArt {
                result: Ok(Some(image)),
                ..
            } => Some((image.width, image.height)),
            _ => None,
        }
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn cover_art_is_the_front_cover_stored_in_the_file_scaled_to_the_size_asked_for() {
        let rig = rig_with(
            vec![
                RawPicture {
                    front_cover: false,
                    data: png(10, 10, [0, 0, 0, 255]),
                },
                RawPicture {
                    front_cover: true,
                    data: png(300, 150, [0, 0, 0, 255]),
                },
            ],
            100,
        );

        rig.reader
            .request_cover_art(1, rig.track("a"), 100, Priority::Visible);

        assert_eq!(cover_size(&rig.next()), Some((100, 50)));
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn cover_art_is_the_image_in_the_folder_when_the_file_stores_none() {
        let rig = rig();
        std::fs::write(
            rig.directory.path().join("folder.png"),
            png(30, 20, [0, 0, 0, 255]),
        )
        .unwrap();

        rig.reader
            .request_cover_art(1, rig.track("a"), 100, Priority::Visible);

        assert_eq!(cover_size(&rig.next()), Some((30, 20)));
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn track_with_no_picture_anywhere_is_answered_with_none() {
        let rig = rig();
        let track = rig.track("a");

        rig.reader
            .request_cover_art(6, track.clone(), 100, Priority::Visible);

        assert_eq!(
            rig.next(),
            ReadEvent::CoverArt {
                ticket: 6,
                track,
                size: 100,
                result: Ok(None),
            }
        );
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn stored_picture_that_cannot_be_decoded_gives_way_to_the_image_in_the_folder() {
        let rig = rig_with(
            vec![RawPicture {
                front_cover: true,
                data: b"not an image".to_vec(),
            }],
            100,
        );
        std::fs::write(
            rig.directory.path().join("cover.png"),
            png(8, 8, [0, 0, 0, 255]),
        )
        .unwrap();

        rig.reader
            .request_cover_art(1, rig.track("a"), 100, Priority::Visible);

        assert_eq!(cover_size(&rig.next()), Some((8, 8)));
    }

    /// Music, a source of tags and a place for a database that outlast a
    /// run of the reader, as they outlast a run of the player.
    struct Kept {
        directory: TempDir,
        tags: Arc<FakeTags>,
    }

    /// One run: a reader with a database behind it.
    struct Run<'kept> {
        kept: &'kept Kept,
        reader: Reader,
        writer: Arc<Writer>,
        events: Receiver<ReadEvent>,
    }

    impl Kept {
        fn new() -> Self {
            Self {
                directory: TempDir::new().unwrap(),
                tags: FakeTags::new(Vec::new()),
            }
        }

        fn database(&self) -> PathBuf {
            self.directory.path().join("library.db")
        }

        /// A track whose file is there.
        fn track(&self, name: &str) -> TrackRef {
            let track = TrackRef::file(self.directory.path().join(format!("{name}.flac")));
            if !track.path.exists() {
                std::fs::write(&track.path, b"audio").unwrap();
            }
            track
        }

        fn reads_of(&self, name: &str) -> usize {
            self.tags.reads_of(&self.track(name))
        }

        /// Starts a run that keeps `cached` tracks in memory, once its
        /// database is open.
        fn run_keeping(&self, cached: usize) -> Run<'_> {
            let (opened_in, opened) = mpsc::channel();
            let opened_in = Mutex::new(opened_in);
            let writer = Arc::new(Writer::start(self.database(), move |report| {
                let _ = opened_in.lock().unwrap().send(report);
            }));
            opened
                .recv_timeout(Duration::from_secs(10))
                .expect("the database to be opened");
            let (sender, events) = mpsc::channel();
            let sender = Mutex::new(sender);
            let reader = Reader::start(
                Arc::clone(&self.tags) as Arc<dyn TagSource>,
                move |event| {
                    let _ = sender.lock().unwrap().send(event);
                },
                1,
                cached,
                Some(Arc::clone(&writer)),
            );
            Run {
                kept: self,
                reader,
                writer,
                events,
            }
        }

        fn run(&self) -> Run<'_> {
            self.run_keeping(100)
        }
    }

    impl Run<'_> {
        /// Asks for a track's metadata and waits for the answer.
        fn read(&self, name: &str) -> Result<Arc<TrackMetadata>, Unavailable> {
            self.reader
                .request_metadata(0, self.kept.track(name), Priority::Visible);
            match self
                .events
                .recv_timeout(Duration::from_secs(10))
                .expect("an event")
            {
                ReadEvent::Metadata { result, .. } => result,
                ReadEvent::CoverArt { .. } => panic!("the answer was not metadata"),
            }
        }

        /// Ends the run with everything it read written.
        fn end(self) {
            self.writer.flush();
        }
    }

    // nornheim: SOFT-81/AC1
    #[test]
    fn track_read_in_one_run_is_answered_in_the_next_without_its_file_being_read() {
        let kept = Kept::new();
        let first = kept.run();
        first.read("a").unwrap();
        first.end();

        kept.run().read("a").unwrap();

        assert_eq!(kept.reads_of("a"), 1);
    }

    // nornheim: SOFT-81/AC1
    #[test]
    fn track_read_in_one_run_is_answered_in_the_next_with_the_metadata_it_had() {
        let kept = Kept::new();
        let first = kept.run();
        let read = first.read("a").unwrap();
        first.end();

        let answered = kept.run().read("a").unwrap();

        assert_eq!(answered, read);
    }

    // nornheim: SOFT-81/AC4
    #[test]
    fn tag_outside_the_standard_set_is_answered_in_the_next_run_as_it_was_read() {
        let kept = Kept::new();
        let first = kept.run();
        first.read("a").unwrap();
        first.end();

        let answered = kept.run().read("a").unwrap();

        assert_eq!(answered.other, [("x-length".to_owned(), "5".to_owned())]);
    }

    // nornheim: SOFT-81/AC2
    #[test]
    fn file_changed_between_two_runs_is_read_again() {
        let kept = Kept::new();
        let first = kept.run();
        first.read("a").unwrap();
        first.end();
        std::fs::write(&kept.track("a").path, b"audio, and more of it").unwrap();

        kept.run().read("a").unwrap();

        assert_eq!(kept.reads_of("a"), 2);
    }

    // nornheim: SOFT-81/AC2
    #[test]
    fn what_is_read_of_a_changed_file_takes_the_place_of_what_was_kept() {
        let kept = Kept::new();
        let first = kept.run();
        first.read("a").unwrap();
        first.end();
        std::fs::write(&kept.track("a").path, b"audio, and more of it").unwrap();
        let second = kept.run();
        second.read("a").unwrap();
        second.end();

        let answered = kept.run().read("a").unwrap();

        assert_eq!(
            (answered.other.clone(), kept.reads_of("a")),
            (vec![("x-length".to_owned(), "21".to_owned())], 2)
        );
    }

    // nornheim: SOFT-81/AC3
    #[test]
    fn file_that_failed_is_answered_from_the_database_with_the_same_reason_without_being_read() {
        let kept = Kept::new();
        // Memory holds one track, so that the second request for the file
        // that failed is not answered from there.
        let run = kept.run_keeping(1);
        let failed = run.read("broken");
        run.read("a").unwrap();
        run.writer.flush();

        let answered = run.read("broken");

        assert_eq!(
            (answered, kept.reads_of("broken")),
            (failed, 1),
            "the first answer was the failure, so the second is to be it too"
        );
    }

    // nornheim: SOFT-81/AC3
    #[test]
    fn file_that_failed_in_one_run_is_read_again_in_the_next() {
        let kept = Kept::new();
        let first = kept.run();
        let _ = first.read("broken");
        first.end();

        let _ = kept.run().read("broken");

        assert_eq!(kept.reads_of("broken"), 2);
    }

    // nornheim: SOFT-81/AC5
    #[test]
    fn track_answered_from_the_database_counts_as_used_when_files_are_trimmed() {
        let kept = Kept::new();
        let stamp = |name: &str| FileKey::of(&kept.track(name)).unwrap().stamp();
        let record = |name: &str| {
            database::Change::Read(Box::new(Stored {
                item: local::item(&kept.track(name).path),
                root: None,
                subsong: 0,
                stamp: stamp(name),
                outcome: Ok(TrackMetadata::default()),
            }))
        };
        {
            // Both read long ago, the one that is asked for first.
            let (mut database, _) = database::Database::open(&kept.database()).unwrap();
            database.apply(&[record("asked-for")], 1).unwrap();
            database.apply(&[record("left-alone")], 2).unwrap();
        }
        let run = kept.run();
        run.read("asked-for").unwrap();
        run.end();

        let (mut database, _) = database::Database::open(&kept.database()).unwrap();
        database.trim(1).unwrap();

        let reader = database::Reader::open(&kept.database()).unwrap();
        assert_eq!(
            ["asked-for", "left-alone"].map(|name| reader
                .stored(&local::item(&kept.track(name).path), 0)
                .unwrap()
                .is_some()),
            [true, false]
        );
    }

    /// The one item the local source lists in the music folder, as a scan
    /// would come by it.
    fn listed_by_the_local_source(kept: &Kept) -> (crate::source::ItemKey, Stamp) {
        use crate::source::{ItemKey, Source};
        let source = local::LocalSource::new(
            Arc::clone(&kept.tags) as Arc<dyn TagSource>,
            Arc::new(|| crate::sources::Extensions::new(["flac"])),
        );
        let container = local::container(kept.directory.path());
        let listed = source.list(&container, None).unwrap().items.remove(0);
        (
            ItemKey {
                source: source.name().to_owned(),
                container,
                item: listed.item,
            },
            listed.stamp,
        )
    }

    // nornheim: SOFT-90/AC6
    #[test]
    fn request_for_a_file_is_answered_with_what_was_stored_of_it_as_the_local_source_lists_it() {
        let kept = Kept::new();
        kept.track("a");
        let (item, stamp) = listed_by_the_local_source(&kept);
        {
            let (mut database, _) = database::Database::open(&kept.database()).unwrap();
            let stored = Stored {
                item,
                root: None,
                subsong: 0,
                stamp,
                outcome: Ok(TrackMetadata {
                    title: Some("As the scan read it".into()),
                    ..TrackMetadata::default()
                }),
            };
            database
                .apply(&[database::Change::Read(Box::new(stored))], 1)
                .unwrap();
        }

        let answered = kept.run().read("a").unwrap();

        assert_eq!(
            (answered.title.as_deref(), kept.reads_of("a")),
            (Some("As the scan read it"), 0)
        );
    }

    // nornheim: SOFT-90/AC6
    #[test]
    fn what_a_request_stored_of_a_file_is_found_as_the_local_source_lists_the_file() {
        let kept = Kept::new();
        let run = kept.run();
        run.read("a").unwrap();
        run.end();
        let (item, stamp) = listed_by_the_local_source(&kept);

        let stored = database::Reader::open(&kept.database())
            .unwrap()
            .stored(&item, 0)
            .unwrap();

        assert_eq!(stored.map(|stored| stored.stamp), Some(stamp));
    }
}
