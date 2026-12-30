//! The thread that writes to the library's database. Everything that
//! changes the database is sent to it, so that there is one writer, and it
//! writes what it is sent in transactions of many records.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::{Change, Database, DatabaseError, Opened, Stored};
use crate::source::ItemKey;

/// The most records written in one transaction.
pub const BATCH: usize = 500;

/// How long the writer waits for the next record before it writes what it
/// has. Records that come one soon after another, as from a scan, share a
/// transaction; one that comes alone is written this much later.
pub const GATHER: Duration = Duration::from_millis(10);

/// How many files the database keeps. When the player starts, the ones
/// used longest ago beyond this are removed.
// The scan (SOFT-83) exempts the files under a music folder: this is for
// what the queue and playlists played from elsewhere.
pub const FILES_KEPT: usize = 50_000;

/// What the writer tells whoever started it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// The database is open, and how it was found.
    Opened(Opened),
    /// The database could not be opened, or a transaction could not be
    /// written. What was to be written is lost, and can be read from the
    /// files again.
    Failed(DatabaseError),
    /// What the library's views show may be different from what it was.
    /// Told at most once in [`CHANGED_EVERY`], however much is written.
    Changed {
        /// How many items under the roots could not be read.
        unreadable: u64,
    },
}

/// The shortest time between two reports that the library has changed. A
/// scan changes it thousands of times in a minute, and whoever shows it
/// asks again for what they show each time they are told.
pub const CHANGED_EVERY: Duration = Duration::from_millis(250);

enum Message {
    Change(Change),
    /// Answered when everything sent before it has been written.
    Flush(Sender<()>),
}

/// The sending end. Dropping it lets the writer write what it has and end.
pub struct Writer {
    sender: Sender<Message>,
    transactions: Arc<AtomicU64>,
    path: PathBuf,
}

/// The report that the library has changed, with what the database says
/// of the items that could not be read.
fn changed_report(database: Option<&Database>) -> Report {
    Report::Changed {
        unreadable: database
            .and_then(|database| database.unreadable().ok())
            .unwrap_or(0),
    }
}

impl Writer {
    /// Starts the writer. It opens the database at `path` on its own
    /// thread, since that may take a while on a slow disk, and says how it
    /// went with a [`Report`].
    pub fn start(path: PathBuf, report: impl Fn(Report) + Send + 'static) -> Self {
        let (sender, inbox) = mpsc::channel();
        Self::over(path, sender, inbox, FILES_KEPT, report)
    }

    fn over(
        path: PathBuf,
        sender: Sender<Message>,
        inbox: Receiver<Message>,
        files_kept: usize,
        report: impl Fn(Report) + Send + 'static,
    ) -> Self {
        let transactions = Arc::new(AtomicU64::new(0));
        let written = Arc::clone(&transactions);
        let opened_at = path.clone();
        // The thread ends when the writer, and with it the sender, is
        // dropped.
        let _thread = thread::Builder::new()
            .name("library-write".into())
            .spawn(move || {
                let tidied = Database::open(&path).and_then(|(mut database, opened)| {
                    // Once for each run of the player: see `forget_failures`.
                    database.forget_failures()?;
                    database.trim(files_kept)?;
                    database.mend_search()?;
                    Ok((database, opened))
                });
                let mut database = match tidied {
                    Ok((database, opened)) => {
                        report(Report::Opened(opened));
                        Some(database)
                    }
                    Err(error) => {
                        report(Report::Failed(error));
                        None
                    }
                };
                // Whether the library has changed since that was last told,
                // and when it was told.
                let mut changed = false;
                let mut told: Option<Instant> = None;
                loop {
                    let until_told = told.map_or(Duration::ZERO, |told| {
                        CHANGED_EVERY.saturating_sub(told.elapsed())
                    });
                    if changed && until_told.is_zero() {
                        report(changed_report(database.as_ref()));
                        changed = false;
                        told = Some(Instant::now());
                    }
                    // With a change still to tell of, a message is waited
                    // for no longer than until it may be told.
                    let first = if changed {
                        match inbox.recv_timeout(until_told) {
                            Ok(first) => first,
                            Err(RecvTimeoutError::Timeout) => continue,
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match inbox.recv() {
                            Ok(first) => first,
                            Err(_) => break,
                        }
                    };
                    let (changes, flushes) = gather(first, &inbox);
                    if let Some(database) = &mut database
                        && !changes.is_empty()
                    {
                        match database.apply(&changes, now()) {
                            Ok(library_changed) => {
                                written.fetch_add(1, Relaxed);
                                changed |= library_changed;
                            }
                            Err(error) => report(Report::Failed(error)),
                        }
                    }
                    for flush in flushes {
                        let _ = flush.send(());
                    }
                }
                if changed {
                    report(changed_report(database.as_ref()));
                }
            });
        Self {
            sender,
            transactions,
            path: opened_at,
        }
    }

    /// Where the database is, for opening a reader on it. It may not be
    /// there yet: the writer makes it on its own thread.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Sends what was read of a track to be written.
    pub fn store(&self, record: Stored) {
        self.send(Change::Read(Box::new(record)));
    }

    /// Notes that what is kept of an item was asked for and used.
    pub fn used(&self, item: ItemKey) {
        self.send(Change::Used(item));
    }

    /// Sends a change to be written.
    pub fn change(&self, change: Change) {
        self.send(change);
    }

    fn send(&self, change: Change) {
        let _ = self.sender.send(Message::Change(change));
    }

    /// Waits until everything sent so far has been written, or has failed
    /// to be.
    pub fn flush(&self) {
        let (done, wait) = mpsc::channel();
        if self.sender.send(Message::Flush(done)).is_ok() {
            let _ = wait.recv();
        }
    }

    /// How many transactions have been written.
    pub fn transactions(&self) -> u64 {
        self.transactions.load(Relaxed)
    }
}

/// Takes from the inbox what is to be written together: `first` and what
/// follows it within [`GATHER`] of the one before, up to [`BATCH`] records
/// or a flush, which is not kept waiting.
fn gather(first: Message, inbox: &Receiver<Message>) -> (Vec<Change>, Vec<Sender<()>>) {
    let mut records = Vec::new();
    let mut flushes = Vec::new();
    let mut next = Some(first);
    while let Some(message) = next.take() {
        match message {
            Message::Change(change) => records.push(change),
            Message::Flush(done) => {
                flushes.push(done);
                break;
            }
        }
        if records.len() >= BATCH {
            break;
        }
        next = inbox.recv_timeout(GATHER).ok();
    }
    (records, flushes)
}

/// The time in seconds since 1970.
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::super::tests::{place, read};
    use super::super::{FILE_NAME, Reader};
    use super::*;

    fn reports() -> (impl Fn(Report) + Send + 'static, Receiver<Report>) {
        let (sender, reports) = mpsc::channel();
        let sender = Mutex::new(sender);
        (
            move |report| {
                let _ = sender.lock().unwrap().send(report);
            },
            reports,
        )
    }

    fn numbered(number: usize) -> Stored {
        read(&format!("/music/{number}.flac"))
    }

    // nornheim: SOFT-80/AC1
    #[test]
    fn writer_started_where_there_is_no_database_reports_that_it_made_one() {
        let (_folder, path) = place();
        let (report, reports) = reports();

        let _writer = Writer::start(path, report);

        assert_eq!(reports.recv().unwrap(), Report::Opened(Opened::Made));
    }

    // nornheim: SOFT-80/AC2
    #[test]
    fn record_sent_to_the_writer_is_in_the_database_once_it_has_flushed() {
        let (_folder, path) = place();
        let writer = Writer::start(path.clone(), |_| ());
        let record = numbered(1);
        writer.store(record.clone());

        writer.flush();

        let kept = Reader::open(&path)
            .unwrap()
            .stored(&record.item, 0)
            .unwrap();
        assert_eq!(kept, Some(record));
    }

    // nornheim: SOFT-80/AC6
    #[test]
    fn thousand_records_waiting_are_written_in_two_transactions_of_five_hundred() {
        let (_folder, path) = place();
        let (sender, inbox) = mpsc::channel();
        for number in 0..1000 {
            sender
                .send(Message::Change(Change::Read(Box::new(numbered(number)))))
                .unwrap();
        }
        let writer = Writer::over(path, sender, inbox, FILES_KEPT, |_| ());

        writer.flush();

        assert_eq!(writer.transactions(), 2);
    }

    // nornheim: SOFT-80/AC6
    #[test]
    fn last_of_a_thousand_records_waiting_is_in_the_database_once_it_has_flushed() {
        let (_folder, path) = place();
        let (sender, inbox) = mpsc::channel();
        for number in 0..1000 {
            sender
                .send(Message::Change(Change::Read(Box::new(numbered(number)))))
                .unwrap();
        }
        let writer = Writer::over(path.clone(), sender, inbox, FILES_KEPT, |_| ());

        writer.flush();

        let last = numbered(999).item;
        let kept = Reader::open(&path).unwrap().stored(&last, 0).unwrap();
        assert_eq!(kept, Some(numbered(999)));
    }

    // nornheim: SOFT-80/AC6
    #[test]
    fn records_sent_one_soon_after_another_share_a_transaction() {
        let (_folder, path) = place();
        let (report, reports) = reports();
        let writer = Writer::start(path, report);
        // The writer is waiting for records from here on.
        reports.recv().unwrap();

        for number in 0..20 {
            writer.store(numbered(number));
        }
        writer.flush();

        assert_eq!(writer.transactions(), 1);
    }

    // nornheim: SOFT-80/AC5
    #[test]
    fn writer_whose_database_cannot_be_opened_reports_why() {
        let (folder, _) = place();
        let in_the_way = folder.path().join("data");
        std::fs::write(&in_the_way, b"a file where the folder should be").unwrap();
        let (report, reports) = reports();

        let _writer = Writer::start(in_the_way.join(FILE_NAME), report);

        let report = reports.recv().unwrap();
        assert!(
            matches!(
                &report,
                Report::Failed(DatabaseError::Folder { folder, .. }) if *folder == in_the_way
            ),
            "{report:?}"
        );
    }

    // nornheim: SOFT-80/AC5
    #[test]
    fn flush_of_a_writer_without_a_database_returns_with_nothing_written() {
        let (folder, _) = place();
        let in_the_way = folder.path().join("data");
        std::fs::write(&in_the_way, b"a file where the folder should be").unwrap();
        let writer = Writer::start(in_the_way.join(FILE_NAME), |_| ());
        writer.store(numbered(1));

        writer.flush();

        assert_eq!(writer.transactions(), 0);
    }

    /// Starts a writer that keeps `files_kept` files, once its database is
    /// open and tidied.
    fn started_keeping(path: &Path, files_kept: usize) -> Writer {
        let (sender, inbox) = mpsc::channel();
        let (report, reports) = reports();
        let writer = Writer::over(path.to_owned(), sender, inbox, files_kept, report);
        reports.recv().unwrap();
        writer
    }

    fn kept(path: &Path, number: usize) -> bool {
        Reader::open(path)
            .unwrap()
            .stored(&numbered(number).item, 0)
            .unwrap()
            .is_some()
    }

    // nornheim: SOFT-81/AC5
    #[test]
    fn writer_started_on_more_files_than_it_keeps_removes_the_ones_stored_first() {
        let (_folder, path) = place();
        let first = started_keeping(&path, 2);
        for number in 0..3 {
            first.store(numbered(number));
        }
        first.flush();
        drop(first);

        let _second = started_keeping(&path, 2);

        assert_eq!(
            [0, 1, 2].map(|number| kept(&path, number)),
            [false, true, true]
        );
    }

    // nornheim: SOFT-81/AC3
    #[test]
    fn writer_started_on_a_database_with_a_failed_track_forgets_the_failure() {
        let (_folder, path) = place();
        let first = started_keeping(&path, FILES_KEPT);
        first.store(Stored {
            outcome: Err("the decoder took too long".into()),
            ..numbered(1)
        });
        first.flush();
        drop(first);

        let _second = started_keeping(&path, FILES_KEPT);

        let stored = Reader::open(&path)
            .unwrap()
            .stored(&numbered(1).item, 0)
            .unwrap();
        assert_eq!(stored, None);
    }

    /// A track read under the music folder "/music".
    fn in_the_library(number: usize) -> Change {
        Change::Read(Box::new(Stored {
            root: Some(music()),
            ..numbered(number)
        }))
    }

    fn music() -> super::super::RootKey {
        super::super::RootKey {
            source: crate::source::local::NAME.to_owned(),
            container: crate::source::local::container(Path::new("/music")),
        }
    }

    /// How many times the writer says that the library has changed, until
    /// it has said nothing for a while.
    fn times_told_of_a_change(reports: &Receiver<Report>) -> usize {
        let mut times = 0;
        while let Ok(report) = reports.recv_timeout(CHANGED_EVERY * 3) {
            if matches!(report, Report::Changed { .. }) {
                times += 1;
            }
        }
        times
    }

    // nornheim: SOFT-85/AC9
    #[test]
    fn track_stored_under_a_music_folder_is_told_of_as_a_change_to_the_library() {
        let (_folder, path) = place();
        let (report, reports) = reports();
        let writer = Writer::start(path, report);
        writer.change(Change::Roots(vec![music()]));
        writer.flush();
        times_told_of_a_change(&reports);

        writer.change(in_the_library(1));

        assert_eq!(times_told_of_a_change(&reports), 1);
    }

    // nornheim: SOFT-83/AC1
    #[test]
    fn file_under_a_music_folder_that_could_not_be_read_is_counted_in_the_change_told_of() {
        let (_folder, path) = place();
        let (report, reports) = reports();
        let writer = Writer::start(path, report);
        writer.change(Change::Roots(vec![music()]));
        writer.flush();
        times_told_of_a_change(&reports);

        writer.change(Change::Read(Box::new(Stored {
            root: Some(music()),
            outcome: Err("it cannot be read".into()),
            ..numbered(1)
        })));

        assert_eq!(
            reports.recv_timeout(CHANGED_EVERY * 3),
            Ok(Report::Changed { unreadable: 1 })
        );
    }

    // nornheim: SOFT-85/AC9
    #[test]
    fn track_stored_under_no_music_folder_is_not_a_change_to_the_library() {
        let (_folder, path) = place();
        let (report, reports) = reports();
        let writer = Writer::start(path, report);

        writer.store(numbered(1));
        writer.flush();

        assert_eq!(times_told_of_a_change(&reports), 0);
    }

    // nornheim: SOFT-158, SOFT-85/AC9
    #[test]
    fn thousand_tracks_stored_at_once_are_told_of_as_a_few_changes_to_the_library() {
        let (_folder, path) = place();
        let (sender, inbox) = mpsc::channel();
        sender
            .send(Message::Change(Change::Roots(vec![music()])))
            .unwrap();
        for number in 0..1000 {
            sender
                .send(Message::Change(in_the_library(number)))
                .unwrap();
        }
        let (report, reports) = reports();

        let _writer = Writer::over(path, sender, inbox, FILES_KEPT, report);

        // At least once for the scan, and only a few reports for all the
        // records, rather than one for each.
        let times = times_told_of_a_change(&reports);
        assert!(
            (1..=4).contains(&times),
            "{times} reports for a thousand tracks"
        );
    }
}
