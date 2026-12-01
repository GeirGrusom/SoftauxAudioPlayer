//! What the host keeps for one plugin instance, and the functions a plugin
//! may import from it.
//!
//! Everything a plugin passes in here is untrusted: log lines are counted,
//! rate-limited and cut to length, and asset names are looked up in the
//! plugin's own package only.

use std::any::Any;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wasmtime::ResourceLimiter;
use wasmtime::component::ResourceTable;
use zip::ZipArchive;

use crate::bindings::host;
use crate::diagnostics::Diagnostics;
use crate::package::Asset;

/// What the instance is being called for, which decides what it may ask of
/// the host during the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// `prepare`, `init` or `open`: assets may be read.
    Setup,
    /// Any other call off the audio path.
    Running,
    /// `process` on the render thread: log lines are dropped and counted.
    RealTime,
}

/// The severity of a log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Debug,
    Info,
    Warning,
    Error,
}

impl From<host::LogLevel> for LogLevel {
    fn from(level: host::LogLevel) -> Self {
        match level {
            host::LogLevel::Debug => Self::Debug,
            host::LogLevel::Info => Self::Info,
            host::LogLevel::Warning => Self::Warning,
            host::LogLevel::Error => Self::Error,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub level: LogLevel,
    pub message: String,
}

/// The recent log lines of one plugin instance.
///
/// A plugin may log as much as it likes; what is kept is bounded. Lines
/// arrive through a token bucket of [`LogBuffer::BURST`] lines refilled at
/// [`LogBuffer::LINES_PER_SECOND`], each line is cut to
/// [`LogBuffer::MAX_CHARS`], and only the most recent [`LogBuffer::KEPT`]
/// lines stay. Lines that did not get through are counted.
#[derive(Debug)]
pub struct LogBuffer {
    lines: VecDeque<LogLine>,
    dropped: u64,
    tokens: f64,
    refilled_at: Option<Instant>,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl LogBuffer {
    pub const BURST: u32 = 50;
    pub const LINES_PER_SECOND: u32 = 50;
    pub const MAX_CHARS: usize = 1000;
    pub const KEPT: usize = 200;

    pub fn new() -> Self {
        Self {
            lines: VecDeque::new(),
            dropped: 0,
            tokens: f64::from(Self::BURST),
            refilled_at: None,
        }
    }

    /// The lines kept, oldest first.
    pub fn lines(&self) -> impl ExactSizeIterator<Item = &LogLine> {
        self.lines.iter()
    }

    /// Lines the plugin logged that were not kept: over the rate, or logged
    /// during real-time processing.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Records a line logged at `now`. With `suppressed` the line is only
    /// counted.
    pub fn record(&mut self, level: LogLevel, message: &str, now: Instant, suppressed: bool) {
        if suppressed {
            self.dropped += 1;
            return;
        }

        let elapsed = self.refilled_at.map_or(Duration::ZERO, |earlier| {
            now.saturating_duration_since(earlier)
        });
        self.refilled_at = Some(now);
        self.tokens = (self.tokens + elapsed.as_secs_f64() * f64::from(Self::LINES_PER_SECOND))
            .min(f64::from(Self::BURST));
        if self.tokens < 1.0 {
            self.dropped += 1;
            return;
        }
        self.tokens -= 1.0;

        if self.lines.len() == Self::KEPT {
            self.lines.pop_front();
        }
        self.lines.push_back(LogLine {
            level,
            message: message.chars().take(Self::MAX_CHARS).collect(),
        });
    }
}

/// The assets a plugin instance may read: the entries under `assets/` in the
/// package it was loaded from.
#[derive(Debug, Clone, Default)]
pub struct Assets {
    package: Option<PathBuf>,
    entries: Vec<Asset>,
    /// Largest asset that will be read, in bytes.
    limit: u64,
}

impl Assets {
    /// No assets: every request is answered with none.
    pub fn none() -> Self {
        Self::default()
    }

    /// The assets `entries` of the package at `package`.
    pub fn of_package(package: PathBuf, entries: Vec<Asset>, limit: u64) -> Self {
        Self {
            package: Some(package),
            entries,
            limit,
        }
    }

    /// Reads the asset called `name`, or returns `None` when the package has
    /// no such asset or it cannot be read.
    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        // Only names the package was found to hold are looked up, so a name
        // cannot be used to reach another entry of the archive.
        let asset = self.entries.iter().find(|asset| asset.name == name)?;
        if asset.size > self.limit {
            return None;
        }
        let file = File::open(self.package.as_ref()?).ok()?;
        let mut archive = ZipArchive::new(BufReader::new(file)).ok()?;
        let entry = archive.by_name(&format!("assets/{name}")).ok()?;
        let mut contents = Vec::new();
        entry.take(self.limit + 1).read_to_end(&mut contents).ok()?;
        (contents.len() as u64 <= self.limit).then_some(contents)
    }
}

/// Why a request to grow memory was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryDenied {
    /// The instance asked for more than its ceiling.
    OverCeiling { requested: usize, ceiling: usize },
    /// The instance asked for memory while growth was frozen.
    WhileFrozen { requested: usize },
}

/// Enforces an instance's memory ceiling.
#[derive(Debug)]
pub struct MemoryGuard {
    ceiling: usize,
    frozen: bool,
    current: usize,
    denied: Option<MemoryDenied>,
}

/// Elements a table may hold. Plugins need few; the cap bounds host memory.
const TABLE_ELEMENTS: usize = 100_000;

impl MemoryGuard {
    pub fn new(ceiling: usize) -> Self {
        Self {
            ceiling,
            frozen: false,
            current: 0,
            denied: None,
        }
    }

    /// Bytes of linear memory the instance has.
    pub fn current(&self) -> usize {
        self.current
    }

    /// While frozen, every request to grow is refused, whatever the ceiling.
    pub fn set_frozen(&mut self, frozen: bool) {
        self.frozen = frozen;
    }

    /// The refusal since the last call to this function, if there was one.
    pub fn take_denied(&mut self) -> Option<MemoryDenied> {
        self.denied.take()
    }
}

impl ResourceLimiter for MemoryGuard {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let denied = if desired > self.ceiling {
            MemoryDenied::OverCeiling {
                requested: desired,
                ceiling: self.ceiling,
            }
        } else if self.frozen {
            MemoryDenied::WhileFrozen { requested: desired }
        } else {
            self.current = desired;
            return Ok(true);
        };
        // The first refusal is the cause; later ones follow from it.
        self.denied.get_or_insert(denied);
        Ok(false)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= TABLE_ELEMENTS)
    }
}

/// The host's side of one plugin instance.
pub struct HostState {
    pub(crate) memory: MemoryGuard,
    pub(crate) diagnostics: Diagnostics,
    pub(crate) assets: Assets,
    pub(crate) phase: Phase,
    /// The host-side objects the instance holds handles to: its input stream,
    /// or what it has made through the GPU interface.
    pub(crate) table: ResourceTable,
    /// State another host component keeps with the instance: the
    /// Visualization Host's, for a visualizer.
    pub(crate) extension: Option<Box<dyn Any + Send>>,
}

impl HostState {
    pub(crate) fn new(memory_ceiling: usize, assets: Assets) -> Self {
        Self {
            memory: MemoryGuard::new(memory_ceiling),
            diagnostics: Diagnostics::new(),
            assets,
            phase: Phase::Setup,
            table: ResourceTable::new(),
            extension: None,
        }
    }

    /// Gives the instance state of another host component to carry.
    pub fn set_extension(&mut self, extension: Box<dyn Any + Send>) {
        self.extension = Some(extension);
    }

    /// The state set with [`HostState::set_extension`], when it is a `T`.
    pub fn extension<T: 'static>(&self) -> Option<&T> {
        self.extension.as_ref()?.downcast_ref()
    }

    /// The resource table and the extension together, for a host function
    /// that needs both.
    pub fn table_and_extension<T: 'static>(&mut self) -> (&mut ResourceTable, Option<&mut T>) {
        (
            &mut self.table,
            self.extension
                .as_mut()
                .and_then(|extension| extension.downcast_mut()),
        )
    }

    /// Which kind of call the instance is in.
    pub fn phase(&self) -> Phase {
        self.phase
    }
}

impl host::Host for HostState {
    fn log(&mut self, level: host::LogLevel, message: String) {
        self.diagnostics
            .log(level.into(), &message, self.phase == Phase::RealTime);
    }

    fn asset(&mut self, name: String) -> Option<Vec<u8>> {
        if self.phase == Phase::Setup {
            self.assets.read(&name)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log_burst(buffer: &mut LogBuffer, count: u32, at: Instant) {
        for index in 0..count {
            buffer.record(LogLevel::Info, &format!("line {index}"), at, false);
        }
    }

    // nornheim: SOFT-8/AC11
    #[test]
    fn lines_within_the_burst_are_all_kept() {
        let mut buffer = LogBuffer::new();

        log_burst(&mut buffer, LogBuffer::BURST, Instant::now());

        assert_eq!(buffer.lines().len(), LogBuffer::BURST as usize);
    }

    // nornheim: SOFT-8/AC11, SOFT-11/AC4
    #[test]
    fn lines_beyond_the_burst_at_one_instant_are_counted_as_dropped() {
        let mut buffer = LogBuffer::new();

        log_burst(&mut buffer, LogBuffer::BURST + 30, Instant::now());

        assert_eq!(buffer.dropped(), 30);
    }

    // nornheim: SOFT-8/AC11
    #[test]
    fn one_second_after_the_burst_is_spent_a_second_worth_of_lines_is_kept_again() {
        let mut buffer = LogBuffer::new();
        let start = Instant::now();
        log_burst(&mut buffer, LogBuffer::BURST, start);

        log_burst(&mut buffer, 1000, start + Duration::from_secs(1));

        assert_eq!(
            buffer.lines().len(),
            (LogBuffer::BURST + LogBuffer::LINES_PER_SECOND) as usize
        );
    }

    // nornheim: SOFT-8/AC11
    #[test]
    fn line_longer_than_the_limit_is_cut_to_the_limit() {
        let mut buffer = LogBuffer::new();

        buffer.record(LogLevel::Info, &"é".repeat(5000), Instant::now(), false);

        assert_eq!(
            buffer.lines().next().unwrap().message.chars().count(),
            LogBuffer::MAX_CHARS
        );
    }

    // nornheim: SOFT-11/AC4
    #[test]
    fn suppressed_line_is_counted_as_dropped() {
        let mut buffer = LogBuffer::new();

        buffer.record(LogLevel::Info, "in process", Instant::now(), true);

        assert_eq!((buffer.lines().len(), buffer.dropped()), (0, 1));
    }

    // nornheim: SOFT-11/AC1
    #[test]
    fn buffer_over_its_size_keeps_the_most_recent_lines() {
        let mut buffer = LogBuffer::new();
        let start = Instant::now();
        // One line every 100 ms stays within the rate.
        for index in 0..LogBuffer::KEPT as u32 + 5 {
            let at = start + Duration::from_millis(100) * index;
            buffer.record(LogLevel::Info, &format!("line {index}"), at, false);
        }

        assert_eq!(buffer.lines().next().unwrap().message, "line 5");
    }

    // nornheim: SOFT-8
    #[test]
    fn growth_below_the_ceiling_is_granted_and_becomes_the_current_size() {
        let mut guard = MemoryGuard::new(1000);

        let granted = guard.memory_growing(0, 600, None).unwrap();

        assert_eq!((granted, guard.current()), (true, 600));
    }

    // nornheim: SOFT-8/AC7
    #[test]
    fn growth_above_the_ceiling_is_refused_naming_request_and_ceiling() {
        let mut guard = MemoryGuard::new(1000);

        guard.memory_growing(0, 1001, None).unwrap();

        assert_eq!(
            guard.take_denied(),
            Some(MemoryDenied::OverCeiling {
                requested: 1001,
                ceiling: 1000
            })
        );
    }

    // nornheim: SOFT-10/AC9
    #[test]
    fn growth_while_frozen_is_refused_as_frozen() {
        let mut guard = MemoryGuard::new(1000);
        guard.set_frozen(true);

        guard.memory_growing(100, 200, None).unwrap();

        assert_eq!(
            guard.take_denied(),
            Some(MemoryDenied::WhileFrozen { requested: 200 })
        );
    }

    // nornheim: SOFT-8
    #[test]
    fn asset_of_no_package_is_none() {
        assert_eq!(Assets::none().read("data.bin"), None);
    }
}
