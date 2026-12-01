//! What the host knows about a running plugin instance, readable from another
//! thread while the instance is in use.
//!
//! The thread that owns an instance records into atomics and never waits. The
//! thread that shows the figures reads them whenever it likes. Log lines are
//! the exception: they are kept behind a lock, which is taken only for lines
//! logged off the audio path. A line logged during real-time processing is
//! not kept at all, only counted.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::host_state::{LogBuffer, LogLevel, LogLine};
use crate::sandbox::Failure;

/// The figures for one instance at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    /// Timed calls made: `process` for a DSP plugin, `decode` for a decoder.
    pub calls: u64,
    /// Mean time of a timed call.
    pub average: Duration,
    /// Longest timed call.
    pub worst: Duration,
    /// Calls the owner judged to be over budget.
    pub overruns: u64,
    /// Blocks replaced with silence because the plugin's output was unusable.
    pub silenced_blocks: u64,
    /// Samples that were not finite and were replaced.
    pub sanitized_samples: u64,
    /// Frames in which a visualizer made a GPU call that was not valid.
    pub invalid_frames: u64,
    /// Bytes of linear memory the instance has.
    pub memory_bytes: u64,
    /// Log lines that were not kept: over the rate, or logged during
    /// real-time processing.
    pub dropped_log_lines: u64,
    /// Why the instance failed, if it has.
    pub failure: Option<Failure>,
}

/// The diagnostics of one plugin instance. Clones share the same figures.
#[derive(Debug, Clone, Default)]
pub struct Diagnostics {
    shared: Arc<Shared>,
}

#[derive(Debug, Default)]
struct Shared {
    calls: AtomicU64,
    total_nanos: AtomicU64,
    worst_nanos: AtomicU64,
    overruns: AtomicU64,
    silenced_blocks: AtomicU64,
    sanitized_samples: AtomicU64,
    invalid_frames: AtomicU64,
    memory_bytes: AtomicU64,
    suppressed_log_lines: AtomicU64,
    log: Mutex<LogBuffer>,
    failure: OnceLock<Failure>,
}

impl Diagnostics {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one timed call. Wait-free.
    pub fn record_call(&self, elapsed: Duration) {
        let nanos = elapsed.as_nanos().min(u128::from(u64::MAX)) as u64;
        self.shared.calls.fetch_add(1, Relaxed);
        self.shared.total_nanos.fetch_add(nanos, Relaxed);
        self.shared.worst_nanos.fetch_max(nanos, Relaxed);
    }

    /// Counts a call that took more than its share of real time. Wait-free.
    pub fn count_overrun(&self) {
        self.shared.overruns.fetch_add(1, Relaxed);
    }

    /// Counts a block that was replaced with silence. Wait-free.
    pub fn count_silenced_block(&self) {
        self.shared.silenced_blocks.fetch_add(1, Relaxed);
    }

    /// Counts samples that were not finite and were replaced. Wait-free.
    pub fn count_sanitized_samples(&self, samples: u64) {
        self.shared.sanitized_samples.fetch_add(samples, Relaxed);
    }

    /// Counts a frame in which a visualizer made a GPU call that was not
    /// valid. Wait-free.
    pub fn count_invalid_frame(&self) {
        self.shared.invalid_frames.fetch_add(1, Relaxed);
    }

    /// Wait-free.
    pub(crate) fn set_memory_bytes(&self, bytes: usize) {
        self.shared.memory_bytes.store(bytes as u64, Relaxed);
    }

    /// Records a line the plugin logged. With `real_time` the line is only
    /// counted, which is wait-free; otherwise it goes through the rate limit
    /// into the kept lines, which takes a lock.
    pub(crate) fn log(&self, level: LogLevel, message: &str, real_time: bool) {
        if real_time {
            self.shared.suppressed_log_lines.fetch_add(1, Relaxed);
            return;
        }
        if let Ok(mut log) = self.shared.log.lock() {
            log.record(level, message, Instant::now(), false);
        }
    }

    /// Records why the instance failed. The first reason is kept.
    pub(crate) fn set_failure(&self, failure: Failure) {
        let _ = self.shared.failure.set(failure);
    }

    /// The log lines kept, oldest first.
    pub fn log_lines(&self) -> Vec<LogLine> {
        self.shared
            .log
            .lock()
            .map(|log| log.lines().cloned().collect())
            .unwrap_or_default()
    }

    pub fn snapshot(&self) -> Snapshot {
        let shared = &self.shared;
        let calls = shared.calls.load(Relaxed);
        let rate_dropped = shared.log.lock().map(|log| log.dropped()).unwrap_or(0);
        Snapshot {
            calls,
            average: Duration::from_nanos(
                shared
                    .total_nanos
                    .load(Relaxed)
                    .checked_div(calls)
                    .unwrap_or(0),
            ),
            worst: Duration::from_nanos(shared.worst_nanos.load(Relaxed)),
            overruns: shared.overruns.load(Relaxed),
            silenced_blocks: shared.silenced_blocks.load(Relaxed),
            sanitized_samples: shared.sanitized_samples.load(Relaxed),
            invalid_frames: shared.invalid_frames.load(Relaxed),
            memory_bytes: shared.memory_bytes.load(Relaxed),
            dropped_log_lines: shared.suppressed_log_lines.load(Relaxed) + rate_dropped,
            failure: shared.failure.get().cloned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // nornheim: SOFT-11/AC1
    #[test]
    fn average_is_the_mean_time_of_the_calls_recorded() {
        let diagnostics = Diagnostics::new();
        diagnostics.record_call(Duration::from_micros(10));
        diagnostics.record_call(Duration::from_micros(30));

        assert_eq!(diagnostics.snapshot().average, Duration::from_micros(20));
    }

    // nornheim: SOFT-11/AC1
    #[test]
    fn worst_is_the_longest_call_recorded() {
        let diagnostics = Diagnostics::new();
        diagnostics.record_call(Duration::from_micros(10));
        diagnostics.record_call(Duration::from_micros(30));
        diagnostics.record_call(Duration::from_micros(20));

        assert_eq!(diagnostics.snapshot().worst, Duration::from_micros(30));
    }

    // nornheim: SOFT-11
    #[test]
    fn snapshot_before_any_call_is_all_zero() {
        assert_eq!(Diagnostics::new().snapshot(), Snapshot::default());
    }

    // nornheim: SOFT-11/AC1, SOFT-11/AC3
    #[test]
    fn counts_recorded_through_one_clone_are_read_through_another() {
        let diagnostics = Diagnostics::new();
        let reader = diagnostics.clone();
        diagnostics.count_overrun();
        diagnostics.count_silenced_block();
        diagnostics.count_sanitized_samples(64);

        let snapshot = reader.snapshot();

        assert_eq!(
            (
                snapshot.overruns,
                snapshot.silenced_blocks,
                snapshot.sanitized_samples
            ),
            (1, 1, 64)
        );
    }

    // nornheim: SOFT-11/AC1
    #[test]
    fn line_logged_off_the_audio_path_is_kept() {
        let diagnostics = Diagnostics::new();

        diagnostics.log(LogLevel::Warning, "careful", false);

        assert_eq!(
            diagnostics.log_lines(),
            [LogLine {
                level: LogLevel::Warning,
                message: "careful".into(),
            }]
        );
    }

    // nornheim: SOFT-11/AC4
    #[test]
    fn line_logged_during_real_time_processing_is_counted_as_dropped() {
        let diagnostics = Diagnostics::new();

        diagnostics.log(LogLevel::Warning, "in process", true);

        assert_eq!(
            (
                diagnostics.log_lines().len(),
                diagnostics.snapshot().dropped_log_lines
            ),
            (0, 1)
        );
    }

    // nornheim: SOFT-11/AC1
    #[test]
    fn first_failure_recorded_is_the_one_reported() {
        let diagnostics = Diagnostics::new();
        diagnostics.set_failure(Failure::Trap("first".into()));
        diagnostics.set_failure(Failure::Trap("second".into()));

        assert_eq!(
            diagnostics.snapshot().failure,
            Some(Failure::Trap("first".into()))
        );
    }
}
