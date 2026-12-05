//! Measures what the design asks to have measured: how long it takes to
//! read the tags of several thousand files, with one decoder instance made
//! per file.
//!
//! ```text
//! cargo run --release -p softaux-library --example tag_scan [FILES]
//! ```
//!
//! Measured on 2026-11-30 with the PCM fixture decoder, five thousand files
//! on a memory-backed file system, an AMD Ryzen 9 3900X:
//!
//! | | |
//! | --- | --- |
//! | One file, one instance | 0.13 ms |
//! | 30 visible rows filled | 3.4 ms |
//! | All 5000 files filled, two workers | 0.56 s |
//!
//! The target in "Library Design" is visible rows within a moment and the
//! rest within some tens of seconds. It is met with a wide margin, so an
//! instance is made per file and instances are not reused. What this does
//! not show: a decoder with a large module, and a slow disk, where reading
//! the file and not making the instance sets the pace.

#[path = "../tests/common/mod.rs"]
mod common;

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use softaux_library::TrackRef;
use softaux_library::reading::{Priority, ReadEvent, Reader, WORKERS};
use softaux_library::tags::TagSource;

fn main() {
    let files: usize = std::env::args()
        .nth(1)
        .and_then(|count| count.parse().ok())
        .unwrap_or(5_000);
    let directory = tempfile::TempDir::new().unwrap();
    let tags = Arc::new(common::decoder_tags(directory.path()));
    let tracks: Vec<TrackRef> = (0..files)
        .map(|number| {
            let title = format!("Track {number}");
            TrackRef::file(common::pcm_file(
                &directory.path().join(format!("{number}.sxpcm")),
                &[("title", &title), ("artist", "Fixture"), ("album", "Scan")],
                None,
            ))
        })
        .collect();

    // One file alone, on this thread: the cost of one instance and one read.
    let started = Instant::now();
    for track in tracks.iter().take(200) {
        tags.metadata(track).unwrap();
    }
    let single = started.elapsed() / 200;

    // All of them through the reader, as a folder being opened: the rows in
    // view first, the rest in the background.
    let (sender, events) = mpsc::channel();
    let sender = Mutex::new(sender);
    let reader = Reader::start(
        Arc::clone(&tags) as Arc<dyn TagSource>,
        move |event| {
            let _ = sender.lock().unwrap().send((Instant::now(), event));
        },
        WORKERS,
        files,
        // Without a database: this measures reading the files.
        None,
    );
    let visible = 30.min(files);
    let started = Instant::now();
    for (ticket, track) in tracks.iter().enumerate() {
        let priority = if ticket < visible {
            Priority::Visible
        } else {
            Priority::Background
        };
        reader.request_metadata(ticket as u64, track.clone(), priority);
    }
    let mut visible_done = Duration::ZERO;
    let mut read = 0;
    let mut finished = started;
    while read < files {
        let (at, event) = events.recv().unwrap();
        let ReadEvent::Metadata { ticket, result, .. } = event else {
            continue;
        };
        result.unwrap();
        read += 1;
        finished = at;
        if (ticket as usize) < visible {
            visible_done = visible_done.max(at - started);
        }
    }
    let total = finished - started;

    println!("files:                    {files}");
    println!("workers:                  {WORKERS}");
    println!("one file, one instance:   {single:.2?}");
    println!("{visible} visible rows filled in:  {visible_done:.2?}");
    println!("all files filled in:      {total:.2?}");
    println!(
        "files per second:         {:.0}",
        files as f64 / total.as_secs_f64()
    );
}
