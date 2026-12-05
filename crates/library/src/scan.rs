//! The scan: bringing the database in line with what a source has under
//! the listener's music folders.
//!
//! Design: "Indexed Library Design" in Nornheim Architect, under "The scan".
//!
//! A scan asks the source to list a root and every container under it, and
//! compares each list with what the database has for that container. An
//! item that is new or has another stamp is read; one that is no longer
//! listed is removed. Nothing is read to find out that nothing has
//! changed.
//!
//! Reading is not done here. It is handed to the tag readers as work for
//! when they have no request to answer, so that it is behind the playing
//! track, the rows in view and the queue.
//!
//! The scan knows nothing of files. What it walks is a [`Source`], and the
//! ids and stamps it handles are the source's own.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::database::writer::Writer;
use crate::database::{self, Change, Known, RootKey, Stored};
use crate::metadata::TrackMetadata;
use crate::reading::{Idle, Work};
use crate::source::{ContainerId, ItemKey, ListedItem, Source, Stamp};

/// How long after an item was seen new or changed it is looked at again,
/// to find out whether it has stopped changing.
pub const SETTLE: Duration = Duration::from_secs(2);

/// How long a root has to have been quiet, with no hint of a change, before
/// it is scanned for the hints it has had. Copying an album in gives
/// hundreds of hints in a few seconds, and they are to cause one scan when
/// the copying pauses and not one each.
pub const QUIET: Duration = Duration::from_secs(1);

/// Gathers the hints of changes to roots until each root has been quiet for
/// a while.
#[derive(Debug, Default)]
pub struct Gatherer {
    /// The roots hinted at, each with when it was last hinted at.
    hinted: HashMap<ContainerId, Instant>,
}

impl Gatherer {
    /// Takes in a hint that something under `root` may have changed.
    pub fn hint(&mut self, root: ContainerId, now: Instant) {
        self.hinted.insert(root, now);
    }

    /// The roots that have been hinted at and have been quiet since for
    /// [`QUIET`]. They are scanned now, and are no longer waited for.
    pub fn due(&mut self, now: Instant) -> Vec<ContainerId> {
        let mut due: Vec<ContainerId> = self
            .hinted
            .iter()
            .filter(|(_, last)| now.saturating_duration_since(**last) >= QUIET)
            .map(|(root, _)| root.clone())
            .collect();
        due.sort();
        for root in &due {
            self.hinted.remove(root);
        }
        due
    }

    /// When the first of the roots hinted at will have been quiet for long
    /// enough, if any is waited for.
    pub fn next(&self) -> Option<Instant> {
        self.hinted.values().min().map(|last| *last + QUIET)
    }

    /// Forgets the hints for every root but these.
    pub fn keep_only(&mut self, roots: &[ContainerId]) {
        self.hinted.retain(|root, _| roots.contains(root));
    }
}

/// While more items than this are left to read, progress is reported for
/// one item in this many.
const REPORT_EVERY: u64 = 32;

/// Where the scan's reading is done.
pub trait Background: Send + Sync {
    /// Has `work` done at some later time, behind everything more urgent.
    fn run(&self, work: Work);
}

impl Background for Idle {
    fn run(&self, work: Work) {
        Idle::run(self, work);
    }
}

/// What the scan is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Progress {
    #[default]
    Idle,
    /// Listing containers and comparing them with the database.
    Walking,
    /// Reading the items that are new or have changed.
    Reading { read: u64, left: u64 },
}

/// What the scan tells whoever started it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanEvent {
    /// A root was looked at, and whether it could be listed. What is under
    /// one that could not is kept as it was.
    Root {
        root: RootKey,
        available: bool,
    },
    Progress(Progress),
}

pub type ScanEvents = Arc<dyn Fn(ScanEvent) + Send + Sync>;

/// How far a look at a source is trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// What is new or has changed is read at once. For the scan of a root
    /// when the player starts and when the root is named: what is there is
    /// taken to have been there for a while.
    Now,
    /// What is new or has changed is read when a later look finds it the
    /// same. For looks made because something is changing, where an item
    /// may be half written.
    Settled,
}

#[derive(Default)]
struct State {
    roots: HashSet<RootKey>,
    /// The items handed over to be read and not read yet, each with the
    /// stamp it is to be stored under.
    waiting: HashMap<ItemKey, Stamp>,
    read: u64,
    queued: u64,
    walking: bool,
}

impl State {
    fn progress(&self) -> Progress {
        if self.walking {
            Progress::Walking
        } else if self.queued > self.read {
            Progress::Reading {
                read: self.read,
                left: self.queued - self.read,
            }
        } else {
            Progress::Idle
        }
    }
}

/// What the scanner and the reading it has handed over have in common.
struct Shared {
    source: Arc<dyn Source>,
    writer: Arc<Writer>,
    events: ScanEvents,
    state: Mutex<State>,
    /// Set when the scanner is gone. Reading that is still waiting is then
    /// let go of.
    stopped: AtomicBool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads an item and sends what came of it to be written, unless it is
    /// no longer wanted: its root was taken away, it was seen changed again
    /// since, or the scanner is gone.
    fn read(&self, item: ItemKey, stamp: Stamp, root: RootKey) {
        let wanted = !self.stopped.load(Relaxed) && {
            let state = self.state();
            state.roots.contains(&root) && state.waiting.get(&item) == Some(&stamp)
        };
        if wanted {
            let outcome = self
                .source
                .describe(&item, 0)
                .map(|raw| TrackMetadata::from_decoder(&raw.tags, &raw.facts));
            self.writer.store(Stored {
                item: item.clone(),
                root: Some(root),
                subsong: 0,
                stamp: stamp.clone(),
                outcome,
            });
        }
        let (progress, report) = {
            let mut state = self.state();
            if state.waiting.get(&item) == Some(&stamp) {
                state.waiting.remove(&item);
            }
            state.read += 1;
            let progress = state.progress();
            let left = state.queued.saturating_sub(state.read);
            let report = left < REPORT_EVERY || state.read.is_multiple_of(REPORT_EVERY);
            if progress == Progress::Idle {
                state.read = 0;
                state.queued = 0;
            }
            (progress, report)
        };
        if report && !self.stopped.load(Relaxed) {
            (self.events)(ScanEvent::Progress(progress));
        }
    }
}

/// Scans the roots of one source. Dropping it lets go of the reading that
/// has not been done; what has been written stays, and a later scan finds
/// the rest by the same comparison.
pub struct Scanner {
    shared: Arc<Shared>,
    background: Arc<dyn Background>,
    /// Opened when it is first needed: the writer makes the database on its
    /// own thread.
    connection: Option<database::Reader>,
    /// The roots in the order they were named.
    roots: Vec<RootKey>,
    /// Items seen new or changed by a look that was not trusted, each with
    /// the stamp it had then.
    unsettled: HashMap<ItemKey, (Stamp, RootKey)>,
}

impl Scanner {
    /// A scanner of `source` that writes through `writer`, has its reading
    /// done by `background`, and tells how it goes through `events`, which
    /// is called on whichever thread has something to tell.
    pub fn new(
        source: Arc<dyn Source>,
        writer: Arc<Writer>,
        background: Arc<dyn Background>,
        events: ScanEvents,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                source,
                writer,
                events,
                state: Mutex::new(State::default()),
                stopped: AtomicBool::new(false),
            }),
            background,
            connection: None,
            roots: Vec::new(),
            unsettled: HashMap::new(),
        }
    }

    fn root(&self, container: ContainerId) -> RootKey {
        RootKey {
            source: self.shared.source.name().to_owned(),
            container,
        }
    }

    /// Makes these containers the roots, all of them. What is under a root
    /// that is no longer one leaves the database. A root that was not one
    /// before is scanned.
    pub fn set_roots(&mut self, containers: Vec<ContainerId>) {
        let roots: Vec<RootKey> = containers
            .into_iter()
            .map(|container| self.root(container))
            .collect();
        let new: Vec<RootKey> = roots
            .iter()
            .filter(|root| !self.roots.contains(root))
            .cloned()
            .collect();
        self.shared.state().roots = roots.iter().cloned().collect();
        self.unsettled.retain(|_, (_, root)| roots.contains(root));
        self.shared.writer.change(Change::Roots(roots.clone()));
        self.roots = roots;
        for root in new {
            self.scan(&root, Trust::Now);
        }
    }

    /// Scans the root this container is, if it is one.
    pub fn scan_root(&mut self, container: &ContainerId, trust: Trust) {
        let root = self.root(container.clone());
        if self.roots.contains(&root) {
            self.scan(&root, trust);
        }
    }

    /// Scans every root.
    pub fn scan_all(&mut self, trust: Trust) {
        for root in self.roots.clone() {
            self.scan(&root, trust);
        }
    }

    /// Whether items are waiting to be looked at again.
    pub fn has_unsettled(&self) -> bool {
        !self.unsettled.is_empty()
    }

    /// The database as it is with everything sent to the writer written.
    /// `None` when there is no database to scan into.
    fn database(&mut self) -> Option<&database::Reader> {
        self.shared.writer.flush();
        if self.connection.is_none() {
            self.connection = database::Reader::open(self.shared.writer.path()).ok();
        }
        self.connection.as_ref()
    }

    /// Everything directly in a container, all its pages.
    fn list(&self, container: &ContainerId) -> Result<(Vec<ListedItem>, Vec<ContainerId>), String> {
        let mut items = Vec::new();
        let mut containers = Vec::new();
        let mut from = None;
        loop {
            let page = self.shared.source.list(container, from.as_ref())?;
            items.extend(page.items);
            containers.extend(page.containers);
            match page.more {
                Some(cursor) => from = Some(cursor),
                None => return Ok((items, containers)),
            }
        }
    }

    fn walking(&self, walking: bool) {
        let progress = {
            let mut state = self.shared.state();
            state.walking = walking;
            state.progress()
        };
        (self.shared.events)(ScanEvent::Progress(progress));
    }

    /// Scans a root: lists it and every container under it, each once, and
    /// brings the database in line with what is listed.
    ///
    /// A root that cannot be listed is reported as not available and
    /// nothing under it is touched. A container under it that cannot be
    /// listed keeps what it had, and so does every container that was not
    /// reached in this scan: without having seen all of the root, what is
    /// missing from it cannot be told from what was not looked at.
    pub fn scan(&mut self, root: &RootKey, trust: Trust) {
        if self.database().is_none() {
            return;
        }
        self.walking(true);
        let mut listed_all = true;
        let mut visited = HashSet::new();
        let mut to_list = vec![root.container.clone()];
        let mut available = true;
        while let Some(container) = to_list.pop() {
            if !visited.insert(container.clone()) {
                continue;
            }
            match self.list(&container) {
                Ok((items, containers)) => {
                    self.compare(root, &container, items, trust);
                    to_list.extend(containers);
                }
                Err(_) if container == root.container => {
                    available = false;
                    break;
                }
                Err(_) => listed_all = false,
            }
        }
        self.shared
            .writer
            .change(Change::Available(root.clone(), available));
        if available && listed_all {
            let kept = self
                .connection
                .as_ref()
                .and_then(|database| database.containers_of(root).ok())
                .unwrap_or_default();
            for container in kept {
                if !visited.contains(&container) {
                    self.unsettled.retain(|item, _| item.container != container);
                    self.shared
                        .writer
                        .change(Change::RemoveContainer(root.clone(), container));
                }
            }
        }
        (self.shared.events)(ScanEvent::Root {
            root: root.clone(),
            available,
        });
        self.walking(false);
    }

    /// Looks again at the containers of the items that were seen new or
    /// changed, and reads those that are as they were then.
    pub fn look_again(&mut self) {
        let mut containers: Vec<(RootKey, ContainerId)> = self
            .unsettled
            .iter()
            .map(|(item, (_, root))| (root.clone(), item.container.clone()))
            .collect();
        containers.sort_by(|a, b| a.1.cmp(&b.1));
        containers.dedup();
        if containers.is_empty() || self.database().is_none() {
            return;
        }
        self.walking(true);
        for (root, container) in containers {
            match self.list(&container) {
                Ok((items, _)) => self.compare(&root, &container, items, Trust::Settled),
                // What cannot be looked at is left for the next scan.
                Err(_) => self.unsettled.retain(|item, _| item.container != container),
            }
        }
        self.walking(false);
    }

    /// Brings the database in line with what a container lists: what is
    /// new or has another stamp is to be read, what is not listed goes.
    fn compare(
        &mut self,
        root: &RootKey,
        container: &ContainerId,
        items: Vec<ListedItem>,
        trust: Trust,
    ) {
        let Some(known) = self
            .connection
            .as_ref()
            .and_then(|database| database.items_in(&root.source, container).ok())
        else {
            return;
        };
        let mut known: HashMap<Vec<u8>, Known> = known
            .into_iter()
            .map(|known| (known.item.clone(), known))
            .collect();
        // What was waiting to be looked at again here and is not listed any
        // more is not waited for.
        let listed: HashSet<&[u8]> = items.iter().map(|listed| listed.item.as_slice()).collect();
        self.unsettled.retain(|item, _| {
            item.container != *container || listed.contains(item.item.as_slice())
        });
        drop(listed);
        for listed in items {
            let item = ItemKey {
                source: root.source.clone(),
                container: container.clone(),
                item: listed.item,
            };
            let kept = known.remove(&item.item);
            let unchanged = kept.as_ref().is_some_and(|kept| kept.stamp == listed.stamp);
            match kept {
                Some(kept) if unchanged && kept.read => {
                    // Read before, for the queue or a playlist perhaps.
                    self.unsettled.remove(&item);
                    if !kept.rooted {
                        self.shared.writer.change(Change::Adopt(item, root.clone()));
                    }
                }
                // As it was when something of it was stored, and its first
                // piece is not there: there is nothing to wait for.
                Some(_) if unchanged => self.read(item, listed.stamp, root),
                _ => {
                    let settled = trust == Trust::Now
                        || self
                            .unsettled
                            .get(&item)
                            .is_some_and(|(seen, _)| *seen == listed.stamp);
                    if settled {
                        self.read(item, listed.stamp, root);
                    } else {
                        self.unsettled.insert(item, (listed.stamp, root.clone()));
                    }
                }
            }
        }
        for (gone, _) in known {
            let item = ItemKey {
                source: root.source.clone(),
                container: container.clone(),
                item: gone,
            };
            self.shared.state().waiting.remove(&item);
            self.shared.writer.change(Change::Remove(item));
        }
    }

    /// Hands an item over to be read, unless it is waiting to be read as it
    /// is already.
    fn read(&mut self, item: ItemKey, stamp: Stamp, root: &RootKey) {
        self.unsettled.remove(&item);
        {
            let mut state = self.shared.state();
            if state.waiting.get(&item) == Some(&stamp) {
                return;
            }
            state.waiting.insert(item.clone(), stamp.clone());
            state.queued += 1;
        }
        let shared = Arc::clone(&self.shared);
        let root = root.clone();
        self.background
            .run(Box::new(move || shared.read(item, stamp, root)));
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use tempfile::TempDir;

    use super::*;
    use crate::source::{Cursor, Listed};
    use crate::tags::RawMetadata;

    type Folder = Result<(Vec<(String, String)>, Vec<String>), String>;

    /// A source that answers from a table, and counts what it is asked.
    #[derive(Default)]
    struct Table {
        /// By container: its items, each with a stamp, and its containers;
        /// or why it cannot be listed.
        folders: Mutex<HashMap<String, Folder>>,
        listed: Mutex<Vec<String>>,
        described: Mutex<Vec<String>>,
        /// Gives a container's items one to a page.
        one_to_a_page: AtomicBool,
    }

    impl Source for Table {
        fn name(&self) -> &str {
            "table"
        }

        fn list(&self, container: &ContainerId, from: Option<&Cursor>) -> Result<Listed, String> {
            let name = String::from_utf8(container.0.clone()).unwrap();
            if from.is_none() {
                self.listed.lock().unwrap().push(name.clone());
            }
            let folders = self.folders.lock().unwrap();
            let (items, containers) = folders
                .get(&name)
                .cloned()
                .unwrap_or_else(|| Err("there is no such container".to_owned()))?;
            let item = |(item, stamp): &(String, String)| ListedItem {
                item: item.clone().into_bytes(),
                stamp: Stamp(stamp.clone().into_bytes()),
            };
            let containers = containers
                .iter()
                .map(|container| ContainerId(container.clone().into_bytes()))
                .collect();
            if !self.one_to_a_page.load(Relaxed) {
                return Ok(Listed {
                    items: items.iter().map(item).collect(),
                    containers,
                    more: None,
                });
            }
            let at = from.map_or(0, |cursor| usize::from(cursor.0[0]));
            Ok(Listed {
                items: items.get(at).map(item).into_iter().collect(),
                containers: if at == 0 { containers } else { Vec::new() },
                more: (at + 1 < items.len()).then(|| Cursor(vec![(at + 1) as u8])),
            })
        }

        fn describe(&self, item: &ItemKey, _subsong: u32) -> Result<RawMetadata, String> {
            let name = String::from_utf8(item.item.clone()).unwrap();
            self.described.lock().unwrap().push(name.clone());
            if name == "broken" {
                return Err("it cannot be read".to_owned());
            }
            let folders = self.folders.lock().unwrap();
            let container = String::from_utf8(item.container.0.clone()).unwrap();
            let stamp = folders
                .get(&container)
                .and_then(|folder| folder.as_ref().ok())
                .and_then(|(items, _)| items.iter().find(|(item, _)| *item == name))
                .map(|(_, stamp)| stamp.clone())
                .unwrap_or_default();
            Ok(RawMetadata {
                tags: vec![("title".into(), format!("{name} as of {stamp}"))],
                ..RawMetadata::default()
            })
        }
    }

    /// Work that is done when the test says.
    #[derive(Default)]
    struct ByHand {
        waiting: Mutex<VecDeque<Work>>,
    }

    impl Background for ByHand {
        fn run(&self, work: Work) {
            self.waiting.lock().unwrap().push_back(work);
        }
    }

    impl ByHand {
        /// Does up to `count` pieces of the work that is waiting.
        fn work(&self, count: usize) {
            for _ in 0..count {
                let Some(work) = self.waiting.lock().unwrap().pop_front() else {
                    return;
                };
                work();
            }
        }
    }

    struct Rig {
        _folder: TempDir,
        source: Arc<Table>,
        background: Arc<ByHand>,
        writer: Arc<Writer>,
        events: Arc<Mutex<Vec<ScanEvent>>>,
        scanner: Scanner,
    }

    fn container(name: &str) -> ContainerId {
        ContainerId(name.as_bytes().to_vec())
    }

    fn root(name: &str) -> RootKey {
        RootKey {
            source: "table".into(),
            container: container(name),
        }
    }

    fn item(folder: &str, name: &str) -> ItemKey {
        ItemKey {
            source: "table".into(),
            container: container(folder),
            item: name.as_bytes().to_vec(),
        }
    }

    impl Rig {
        fn new() -> Self {
            let folder = TempDir::new().unwrap();
            let writer = Arc::new(Writer::start(folder.path().join("library.db"), |_| ()));
            let source = Arc::new(Table::default());
            let background = Arc::new(ByHand::default());
            let events = Arc::new(Mutex::new(Vec::new()));
            let scanner = Self::scanner(&source, &writer, &background, &events);
            Self {
                _folder: folder,
                source,
                background,
                writer,
                events,
                scanner,
            }
        }

        fn scanner(
            source: &Arc<Table>,
            writer: &Arc<Writer>,
            background: &Arc<ByHand>,
            events: &Arc<Mutex<Vec<ScanEvent>>>,
        ) -> Scanner {
            let events = Arc::clone(events);
            Scanner::new(
                Arc::clone(source) as Arc<dyn Source>,
                Arc::clone(writer),
                Arc::clone(background) as Arc<dyn Background>,
                Arc::new(move |event| events.lock().unwrap().push(event)),
            )
        }

        /// A rig whose root "music" holds these items, each with the stamp
        /// "1", scanned and read.
        fn scanned(items: &[&str]) -> Self {
            let mut rig = Self::new();
            rig.put("music", items, &[]);
            rig.scanner.set_roots(vec![container("music")]);
            rig.work_all();
            rig.events.lock().unwrap().clear();
            rig
        }

        /// Sets what a container holds: items, each with the stamp "1", or
        /// as "name@stamp" with another; and containers.
        fn put(&self, folder: &str, items: &[&str], containers: &[&str]) {
            let items = items
                .iter()
                .map(|item| match item.split_once('@') {
                    Some((name, stamp)) => (name.to_owned(), stamp.to_owned()),
                    None => ((*item).to_owned(), "1".to_owned()),
                })
                .collect();
            let containers = containers.iter().map(|name| (*name).to_owned()).collect();
            self.source
                .folders
                .lock()
                .unwrap()
                .insert(folder.to_owned(), Ok((items, containers)));
        }

        fn fail(&self, folder: &str, reason: &str) {
            self.source
                .folders
                .lock()
                .unwrap()
                .insert(folder.to_owned(), Err(reason.to_owned()));
        }

        /// Does all the reading that is waiting.
        fn work_all(&self) {
            self.background.work(usize::MAX);
        }

        fn database(&self) -> database::Reader {
            self.writer.flush();
            database::Reader::open(self.writer.path()).unwrap()
        }

        /// The title stored for an item, or the reason it could not be
        /// read. `None` when nothing is stored of it.
        fn title(&self, folder: &str, name: &str) -> Option<Result<String, String>> {
            self.database()
                .stored(&item(folder, name), 0)
                .unwrap()
                .map(|stored| stored.outcome.map(|metadata| metadata.title.unwrap()))
        }

        fn described(&self) -> Vec<String> {
            self.source.described.lock().unwrap().clone()
        }

        fn events(&self) -> Vec<ScanEvent> {
            self.events.lock().unwrap().clone()
        }

        fn rescan(&mut self) {
            self.scanner.scan(&root("music"), Trust::Now);
            self.work_all();
        }
    }

    // nornheim: SOFT-83/AC1
    #[test]
    fn item_under_a_root_is_stored_with_what_the_source_says_of_it() {
        let rig = Rig::scanned(&["a", "b"]);

        assert_eq!(
            [rig.title("music", "a"), rig.title("music", "b")],
            [Some(Ok("a as of 1".into())), Some(Ok("b as of 1".into()))]
        );
    }

    // nornheim: SOFT-83/AC1
    #[test]
    fn item_in_a_container_under_a_root_is_stored_as_well() {
        let mut rig = Rig::new();
        rig.put("music", &[], &["music/live"]);
        rig.put("music/live", &[], &["music/live/1999"]);
        rig.put("music/live/1999", &["c"], &[]);

        rig.scanner.set_roots(vec![container("music")]);
        rig.work_all();

        assert_eq!(
            rig.title("music/live/1999", "c"),
            Some(Ok("c as of 1".into()))
        );
    }

    // nornheim: SOFT-83/AC1
    #[test]
    fn item_found_under_a_root_is_stored_as_belonging_to_it() {
        let rig = Rig::scanned(&["a"]);

        let stored = rig.database().stored(&item("music", "a"), 0).unwrap();

        assert_eq!(stored.and_then(|stored| stored.root), Some(root("music")));
    }

    // nornheim: SOFT-83/AC1
    #[test]
    fn item_that_cannot_be_read_is_stored_with_the_reason() {
        let rig = Rig::scanned(&["broken"]);

        assert_eq!(
            rig.title("music", "broken"),
            Some(Err("it cannot be read".into()))
        );
    }

    // nornheim: SOFT-83/AC1
    #[test]
    fn item_that_could_not_be_read_is_read_again_by_the_next_scan() {
        let mut rig = Rig::scanned(&["broken"]);

        rig.rescan();

        assert_eq!(rig.described(), ["broken", "broken"]);
    }

    // nornheim: SOFT-83/AC1
    #[test]
    fn container_given_in_pages_has_the_items_of_every_page_stored() {
        let mut rig = Rig::new();
        rig.source.one_to_a_page.store(true, Relaxed);
        rig.put("music", &["a", "b", "c"], &[]);

        rig.scanner.set_roots(vec![container("music")]);
        rig.work_all();

        assert_eq!(
            ["a", "b", "c"].map(|name| rig.title("music", name).is_some()),
            [true, true, true]
        );
    }

    // nornheim: SOFT-83/AC1
    #[test]
    fn container_the_source_gives_in_two_places_is_listed_once() {
        let mut rig = Rig::new();
        rig.put("music", &[], &["music/a", "music/b"]);
        rig.put("music/a", &[], &["shared"]);
        rig.put("music/b", &[], &["shared", "music"]);
        rig.put("shared", &["c"], &[]);

        rig.scanner.set_roots(vec![container("music")]);

        let mut listed = rig.source.listed.lock().unwrap().clone();
        listed.sort();
        assert_eq!(listed, ["music", "music/a", "music/b", "shared"]);
    }

    // nornheim: SOFT-83/AC2
    #[test]
    fn second_scan_of_a_root_that_has_not_changed_reads_nothing() {
        let mut rig = Rig::scanned(&["a", "b"]);

        rig.rescan();

        assert_eq!(rig.described().len(), 2);
    }

    // nornheim: SOFT-83/AC2
    #[test]
    fn item_read_before_it_was_under_a_root_is_taken_into_the_root_without_being_read() {
        let mut rig = Rig::new();
        rig.put("music", &["a"], &[]);
        rig.writer.store(Stored {
            item: item("music", "a"),
            root: None,
            subsong: 0,
            stamp: Stamp(b"1".to_vec()),
            outcome: Ok(TrackMetadata::default()),
        });

        rig.scanner.set_roots(vec![container("music")]);
        rig.work_all();

        let stored = rig.database().stored(&item("music", "a"), 0).unwrap();
        assert_eq!(
            (stored.and_then(|stored| stored.root), rig.described().len()),
            (Some(root("music")), 0)
        );
    }

    // nornheim: SOFT-83/AC2
    #[test]
    fn item_of_which_only_another_piece_was_read_has_its_first_piece_read() {
        let mut rig = Rig::new();
        rig.put("music", &["tune"], &[]);
        rig.writer.store(Stored {
            item: item("music", "tune"),
            root: None,
            subsong: 3,
            stamp: Stamp(b"1".to_vec()),
            outcome: Ok(TrackMetadata::default()),
        });

        rig.scanner.set_roots(vec![container("music")]);
        rig.work_all();

        assert_eq!(rig.title("music", "tune"), Some(Ok("tune as of 1".into())));
    }

    // nornheim: SOFT-83/AC2
    #[test]
    fn item_waiting_to_be_read_is_read_once_when_its_root_is_scanned_again_meanwhile() {
        let mut rig = Rig::new();
        rig.put("music", &["a"], &[]);
        rig.scanner.set_roots(vec![container("music")]);

        rig.rescan();

        assert_eq!(rig.described(), ["a"]);
    }

    // nornheim: SOFT-83/AC3
    #[test]
    fn item_added_since_the_last_scan_is_stored_by_the_next() {
        let mut rig = Rig::scanned(&["a"]);
        rig.put("music", &["a", "b"], &[]);

        rig.rescan();

        assert_eq!(rig.title("music", "b"), Some(Ok("b as of 1".into())));
    }

    // nornheim: SOFT-83/AC3
    #[test]
    fn item_changed_since_the_last_scan_is_stored_anew_by_the_next() {
        let mut rig = Rig::scanned(&["a"]);
        rig.put("music", &["a@2"], &[]);

        rig.rescan();

        assert_eq!(rig.title("music", "a"), Some(Ok("a as of 2".into())));
    }

    // nornheim: SOFT-83/AC3
    #[test]
    fn item_changed_since_the_last_scan_is_the_only_one_read_by_the_next() {
        let mut rig = Rig::scanned(&["a", "b"]);
        rig.put("music", &["a@2", "b"], &[]);

        rig.rescan();

        assert_eq!(rig.described()[2..], ["a"]);
    }

    // nornheim: SOFT-83/AC3
    #[test]
    fn item_removed_since_the_last_scan_is_out_of_the_database_after_the_next() {
        let mut rig = Rig::scanned(&["a", "b"]);
        rig.put("music", &["b"], &[]);

        rig.rescan();

        assert_eq!(
            [rig.title("music", "a"), rig.title("music", "b")],
            [None, Some(Ok("b as of 1".into()))]
        );
    }

    // nornheim: SOFT-83/AC3
    #[test]
    fn items_of_a_container_removed_since_the_last_scan_are_out_of_the_database_after_the_next() {
        let mut rig = Rig::new();
        rig.put("music", &["a"], &["music/live"]);
        rig.put("music/live", &["b"], &[]);
        rig.scanner.set_roots(vec![container("music")]);
        rig.work_all();
        rig.put("music", &["a"], &[]);

        rig.rescan();

        assert_eq!(
            [rig.title("music", "a"), rig.title("music/live", "b")],
            [Some(Ok("a as of 1".into())), None]
        );
    }

    // nornheim: SOFT-83/AC4
    #[test]
    fn scan_carried_on_by_a_new_scanner_reads_only_what_the_first_did_not_get_to() {
        let mut rig = Rig::new();
        rig.put("music", &["a", "b", "c"], &[]);
        rig.scanner.set_roots(vec![container("music")]);
        rig.background.work(1);
        let read_first = rig.described();

        rig.scanner = Rig::scanner(&rig.source, &rig.writer, &rig.background, &rig.events);
        rig.scanner.set_roots(vec![container("music")]);
        rig.work_all();

        let mut read_in_all = rig.described();
        read_in_all.sort();
        assert_eq!(
            (read_first.len(), read_in_all),
            (1, vec!["a".to_owned(), "b".to_owned(), "c".to_owned()])
        );
    }

    // nornheim: SOFT-83/AC5
    #[test]
    fn root_that_cannot_be_listed_is_reported_as_not_available() {
        let mut rig = Rig::scanned(&["a"]);
        rig.fail("music", "the drive is not plugged in");

        rig.rescan();

        assert_eq!(
            rig.events()[1],
            ScanEvent::Root {
                root: root("music"),
                available: false
            }
        );
    }

    // nornheim: SOFT-83/AC5
    #[test]
    fn root_that_cannot_be_listed_keeps_what_was_stored_of_its_items() {
        let mut rig = Rig::scanned(&["a"]);
        rig.fail("music", "the drive is not plugged in");

        rig.rescan();

        assert_eq!(rig.title("music", "a"), Some(Ok("a as of 1".into())));
    }

    // nornheim: SOFT-83/AC5
    #[test]
    fn root_that_cannot_be_listed_is_marked_not_available_in_the_database() {
        let mut rig = Rig::scanned(&["a"]);
        rig.fail("music", "the drive is not plugged in");

        rig.rescan();

        assert_eq!(rig.database().roots().unwrap(), [(root("music"), false)]);
    }

    // nornheim: SOFT-83/AC5
    #[test]
    fn root_that_can_be_listed_again_is_reported_as_available() {
        let mut rig = Rig::scanned(&["a"]);
        rig.fail("music", "the drive is not plugged in");
        rig.rescan();
        rig.put("music", &["a"], &[]);

        rig.rescan();

        assert_eq!(rig.database().roots().unwrap(), [(root("music"), true)]);
    }

    // nornheim: SOFT-83/AC5
    #[test]
    fn container_that_cannot_be_listed_keeps_what_was_stored_of_its_items() {
        let mut rig = Rig::new();
        rig.put("music", &[], &["music/live"]);
        rig.put("music/live", &["b"], &[]);
        rig.scanner.set_roots(vec![container("music")]);
        rig.work_all();
        rig.fail("music/live", "no permission");

        rig.rescan();

        assert_eq!(rig.title("music/live", "b"), Some(Ok("b as of 1".into())));
    }

    // nornheim: SOFT-83/AC5
    #[test]
    fn container_no_longer_listed_keeps_its_items_while_another_cannot_be_listed() {
        let mut rig = Rig::new();
        rig.put("music", &[], &["music/live", "music/studio"]);
        rig.put("music/live", &["b"], &[]);
        rig.put("music/studio", &["c"], &[]);
        rig.scanner.set_roots(vec![container("music")]);
        rig.work_all();
        rig.put("music", &[], &["music/studio"]);
        rig.fail("music/studio", "no permission");

        rig.rescan();

        assert_eq!(rig.title("music/live", "b"), Some(Ok("b as of 1".into())));
    }

    // nornheim: SOFT-83/AC6
    #[test]
    fn items_of_a_root_that_is_no_longer_one_are_out_of_the_database() {
        let mut rig = Rig::scanned(&["a"]);
        rig.put("more", &["b"], &[]);
        rig.scanner
            .set_roots(vec![container("music"), container("more")]);
        rig.work_all();

        rig.scanner.set_roots(vec![container("more")]);

        assert_eq!(
            [rig.title("music", "a"), rig.title("more", "b")],
            [None, Some(Ok("b as of 1".into()))]
        );
    }

    // nornheim: SOFT-83/AC6
    #[test]
    fn item_under_a_root_that_is_replaced_by_the_container_it_is_in_is_stored_under_the_new_root() {
        let mut rig = Rig::new();
        rig.put("music", &[], &["disc"]);
        rig.put("disc", &["a"], &[]);
        rig.scanner.set_roots(vec![container("music")]);
        rig.work_all();

        rig.scanner.set_roots(vec![container("disc")]);
        rig.work_all();

        assert_eq!(rig.title("disc", "a"), Some(Ok("a as of 1".into())));
    }

    // nornheim: SOFT-83/AC6
    #[test]
    fn item_waiting_to_be_read_when_its_root_is_taken_away_is_not_read() {
        let mut rig = Rig::new();
        rig.put("music", &["a"], &[]);
        rig.scanner.set_roots(vec![container("music")]);

        rig.scanner.set_roots(Vec::new());
        rig.work_all();

        assert_eq!(rig.described(), Vec::<String>::new());
    }

    // nornheim: SOFT-83/AC6
    #[test]
    fn root_named_beside_one_that_has_been_scanned_is_the_only_one_listed() {
        let mut rig = Rig::scanned(&["a"]);
        rig.put("more", &["b"], &[]);
        rig.source.listed.lock().unwrap().clear();

        rig.scanner
            .set_roots(vec![container("music"), container("more")]);

        assert_eq!(*rig.source.listed.lock().unwrap(), ["more"]);
    }

    // nornheim: SOFT-83/AC8
    #[test]
    fn progress_goes_from_walking_through_the_items_read_and_left_to_idle() {
        let mut rig = Rig::new();
        rig.put("music", &["a", "b"], &[]);

        rig.scanner.set_roots(vec![container("music")]);
        rig.work_all();

        let progress: Vec<Progress> = rig
            .events()
            .into_iter()
            .filter_map(|event| match event {
                ScanEvent::Progress(progress) => Some(progress),
                ScanEvent::Root { .. } => None,
            })
            .collect();
        assert_eq!(
            progress,
            [
                Progress::Walking,
                Progress::Reading { read: 0, left: 2 },
                Progress::Reading { read: 1, left: 1 },
                Progress::Idle,
            ]
        );
    }

    // nornheim: SOFT-83/AC8
    #[test]
    fn scan_that_finds_nothing_to_read_goes_from_walking_to_idle() {
        let mut rig = Rig::scanned(&["a"]);

        rig.rescan();

        assert_eq!(
            rig.events(),
            [
                ScanEvent::Progress(Progress::Walking),
                ScanEvent::Root {
                    root: root("music"),
                    available: true
                },
                ScanEvent::Progress(Progress::Idle),
            ]
        );
    }

    /// Scans the root as a look that is not trusted, and does the reading
    /// that comes of it.
    fn look(rig: &mut Rig) {
        rig.scanner.scan(&root("music"), Trust::Settled);
        rig.work_all();
    }

    // nornheim: SOFT-83/AC9
    #[test]
    fn item_seen_changed_by_a_look_that_is_not_trusted_is_not_read_by_it() {
        let mut rig = Rig::scanned(&["a"]);
        rig.put("music", &["a@2"], &[]);

        look(&mut rig);

        assert_eq!(rig.title("music", "a"), Some(Ok("a as of 1".into())));
    }

    // nornheim: SOFT-83/AC9
    #[test]
    fn item_seen_new_by_a_look_that_is_not_trusted_waits_to_be_looked_at_again() {
        let mut rig = Rig::scanned(&["a"]);
        rig.put("music", &["a", "b"], &[]);

        look(&mut rig);

        assert_eq!(
            (rig.title("music", "b"), rig.scanner.has_unsettled()),
            (None, true)
        );
    }

    // nornheim: SOFT-83/AC9
    #[test]
    fn item_found_the_same_when_looked_at_again_is_read() {
        let mut rig = Rig::scanned(&["a"]);
        rig.put("music", &["a@2"], &[]);
        look(&mut rig);

        rig.scanner.look_again();
        rig.work_all();

        assert_eq!(
            (rig.title("music", "a"), rig.scanner.has_unsettled()),
            (Some(Ok("a as of 2".into())), false)
        );
    }

    // nornheim: SOFT-83/AC9
    #[test]
    fn item_found_changed_again_when_looked_at_again_goes_on_waiting() {
        let mut rig = Rig::scanned(&["a"]);
        rig.put("music", &["a@2"], &[]);
        look(&mut rig);
        rig.put("music", &["a@3"], &[]);

        rig.scanner.look_again();
        rig.work_all();

        assert_eq!(
            (rig.title("music", "a"), rig.scanner.has_unsettled()),
            (Some(Ok("a as of 1".into())), true)
        );
    }

    // nornheim: SOFT-83/AC9
    #[test]
    fn looking_again_lists_only_the_containers_with_items_that_are_waiting() {
        let mut rig = Rig::new();
        rig.put("music", &["a"], &["music/live"]);
        rig.put("music/live", &["b"], &[]);
        rig.scanner.set_roots(vec![container("music")]);
        rig.work_all();
        rig.put("music/live", &["b@2"], &[]);
        look(&mut rig);
        rig.source.listed.lock().unwrap().clear();

        rig.scanner.look_again();

        assert_eq!(*rig.source.listed.lock().unwrap(), ["music/live"]);
    }

    // nornheim: SOFT-83/AC9
    #[test]
    fn item_gone_when_looked_at_again_is_no_longer_waited_for() {
        let mut rig = Rig::scanned(&["a"]);
        rig.put("music", &["a", "b"], &[]);
        look(&mut rig);
        rig.put("music", &["a"], &[]);

        rig.scanner.look_again();
        rig.work_all();

        assert_eq!(
            (rig.title("music", "b"), rig.scanner.has_unsettled()),
            (None, false)
        );
    }

    // nornheim: SOFT-84/AC4
    #[test]
    fn items_in_a_container_that_has_appeared_are_read_once_they_have_been_seen_twice() {
        let mut rig = Rig::scanned(&["a"]);
        rig.put("music", &["a"], &["music/new album"]);
        rig.put("music/new album", &["b", "c"], &[]);
        rig.scanner.scan_root(&container("music"), Trust::Settled);

        rig.scanner.look_again();
        rig.work_all();

        assert_eq!(
            [
                rig.title("music/new album", "b"),
                rig.title("music/new album", "c")
            ],
            [Some(Ok("b as of 1".into())), Some(Ok("c as of 1".into()))]
        );
    }

    // nornheim: SOFT-84/AC9
    #[test]
    fn container_that_is_not_a_root_is_not_scanned_as_one() {
        let mut rig = Rig::scanned(&["a"]);
        rig.put("elsewhere", &["b"], &[]);

        rig.scanner.scan_root(&container("elsewhere"), Trust::Now);
        rig.work_all();

        assert_eq!(rig.title("elsewhere", "b"), None);
    }

    fn at(start: Instant, milliseconds: u64) -> Instant {
        start + Duration::from_millis(milliseconds)
    }

    // nornheim: SOFT-84/AC1
    #[test]
    fn burst_of_hints_for_a_root_is_one_scan_of_it_when_it_has_been_quiet() {
        let start = Instant::now();
        let mut gatherer = Gatherer::default();
        for milliseconds in [0, 100, 200, 300] {
            gatherer.hint(container("music"), at(start, milliseconds));
        }

        let due = [900, 1300, 1400].map(|milliseconds| gatherer.due(at(start, milliseconds)));

        assert_eq!(due, [vec![], vec![container("music")], vec![]]);
    }

    // nornheim: SOFT-84/AC1
    #[test]
    fn root_that_is_hinted_at_again_is_waited_for_from_the_last_hint() {
        let start = Instant::now();
        let mut gatherer = Gatherer::default();
        gatherer.hint(container("music"), start);
        gatherer.hint(container("music"), at(start, 800));

        assert_eq!(gatherer.next(), Some(at(start, 800) + QUIET));
    }

    // nornheim: SOFT-84/AC2
    #[test]
    fn hints_for_two_roots_are_a_scan_of_each() {
        let start = Instant::now();
        let mut gatherer = Gatherer::default();
        gatherer.hint(container("music"), start);
        gatherer.hint(container("more"), start);

        assert_eq!(
            gatherer.due(start + QUIET),
            [container("more"), container("music")]
        );
    }

    // nornheim: SOFT-84/AC2
    #[test]
    fn root_hinted_at_later_is_scanned_later_than_one_that_has_gone_quiet() {
        let start = Instant::now();
        let mut gatherer = Gatherer::default();
        gatherer.hint(container("music"), start);
        gatherer.hint(container("more"), at(start, 700));

        assert_eq!(gatherer.due(start + QUIET), [container("music")]);
    }

    // nornheim: SOFT-84/AC9
    #[test]
    fn hint_for_a_root_that_is_no_longer_one_is_forgotten() {
        let start = Instant::now();
        let mut gatherer = Gatherer::default();
        gatherer.hint(container("music"), start);

        gatherer.keep_only(&[container("more")]);

        assert_eq!(gatherer.due(start + QUIET), []);
    }

    // nornheim: SOFT-84/AC1
    #[test]
    fn gatherer_with_no_hints_waits_for_nothing() {
        assert_eq!(Gatherer::default().next(), None);
    }
}
