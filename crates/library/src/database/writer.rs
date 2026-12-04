//! The thread that writes to the library's database. Everything that
//! changes the database is sent to it, so that there is one writer, and it
//! writes what it is sent in transactions of many records.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use super::{Database, DatabaseError, Opened, Stored};

/// The most records written in one transaction.
pub const BATCH: usize = 500;

/// How long the writer waits for the next record before it writes what it
/// has. Records that come one soon after another, as from a scan, share a
/// transaction; one that comes alone is written this much later.
pub const GATHER: Duration = Duration::from_millis(10);

/// What the writer tells whoever started it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// The database is open, and how it was found.
    Opened(Opened),
    /// The database could not be opened, or a transaction could not be
    /// written. What was to be written is lost, and can be read from the
    /// files again.
    Failed(DatabaseError),
}

enum Message {
    Store(Box<Stored>),
    /// Answered when everything sent before it has been written.
    Flush(Sender<()>),
}

/// The sending end. Dropping it lets the writer write what it has and end.
pub struct Writer {
    sender: Sender<Message>,
    transactions: Arc<AtomicU64>,
}

impl Writer {
    /// Starts the writer. It opens the database at `path` on its own
    /// thread, since that may take a while on a slow disk, and says how it
    /// went with a [`Report`].
    pub fn start(path: PathBuf, report: impl Fn(Report) + Send + 'static) -> Self {
        let (sender, inbox) = mpsc::channel();
        Self::over(path, sender, inbox, report)
    }

    fn over(
        path: PathBuf,
        sender: Sender<Message>,
        inbox: Receiver<Message>,
        report: impl Fn(Report) + Send + 'static,
    ) -> Self {
        let transactions = Arc::new(AtomicU64::new(0));
        let written = Arc::clone(&transactions);
        // The thread ends when the writer, and with it the sender, is
        // dropped.
        let _thread = thread::Builder::new()
            .name("library-write".into())
            .spawn(move || {
                let mut database = match Database::open(&path) {
                    Ok((database, opened)) => {
                        report(Report::Opened(opened));
                        Some(database)
                    }
                    Err(error) => {
                        report(Report::Failed(error));
                        None
                    }
                };
                while let Ok(first) = inbox.recv() {
                    let (records, flushes) = gather(first, &inbox);
                    if let Some(database) = &mut database
                        && !records.is_empty()
                    {
                        match database.store(&records) {
                            Ok(()) => {
                                written.fetch_add(1, Relaxed);
                            }
                            Err(error) => report(Report::Failed(error)),
                        }
                    }
                    for flush in flushes {
                        let _ = flush.send(());
                    }
                }
            });
        Self {
            sender,
            transactions,
        }
    }

    /// Sends what was read of a track to be written.
    pub fn store(&self, record: Stored) {
        let _ = self.sender.send(Message::Store(Box::new(record)));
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
fn gather(first: Message, inbox: &Receiver<Message>) -> (Vec<Stored>, Vec<Sender<()>>) {
    let mut records = Vec::new();
    let mut flushes = Vec::new();
    let mut next = Some(first);
    while let Some(message) = next.take() {
        match message {
            Message::Store(record) => records.push(*record),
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::super::tests::{place, read};
    use super::super::{FILE_NAME, Reader};
    use super::*;
    use crate::track::TrackRef;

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

        let kept = Reader::open(&path).unwrap().stored(&record.track).unwrap();
        assert_eq!(kept, Some(record));
    }

    // nornheim: SOFT-80/AC6
    #[test]
    fn thousand_records_waiting_are_written_in_two_transactions_of_five_hundred() {
        let (_folder, path) = place();
        let (sender, inbox) = mpsc::channel();
        for number in 0..1000 {
            sender
                .send(Message::Store(Box::new(numbered(number))))
                .unwrap();
        }
        let writer = Writer::over(path, sender, inbox, |_| ());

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
                .send(Message::Store(Box::new(numbered(number))))
                .unwrap();
        }
        let writer = Writer::over(path.clone(), sender, inbox, |_| ());

        writer.flush();

        let last = TrackRef::file("/music/999.flac");
        let kept = Reader::open(&path).unwrap().stored(&last).unwrap();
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
}
