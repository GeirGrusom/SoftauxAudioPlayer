//! Saving the state and loading it again.
//!
//! The state is kept in a few text files in the player's configuration
//! directory, one per part, so that a damaged file costs only its own part.
//! Each file is TOML and says which version of its layout it is written in.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use softaux_library::loudness::REFERENCE;

use crate::state::{
    AudioSettings, ChainSlot, DecoderConfig, Output, ParamValue, ParamValues, PluginPresets,
    PluginSettings, Preset, Repeat, ReplayGainMode, SlotId, SlotStatus, TrackRef, Visualizer,
};

/// The files the state is kept in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SavedFile {
    /// Volume and the other settings.
    Settings,
    /// The chain, the visualizer, the decoders and the listener's presets.
    Plugins,
    /// The queue and how it is played.
    Queue,
    /// Which entry is current and how far into it playback is.
    Session,
}

impl SavedFile {
    pub const ALL: [Self; 4] = [Self::Settings, Self::Plugins, Self::Queue, Self::Session];

    pub fn name(self) -> &'static str {
        match self {
            Self::Settings => "settings.toml",
            Self::Plugins => "plugins.toml",
            Self::Queue => "queue.toml",
            Self::Session => "session.toml",
        }
    }
}

/// Where Playback Core hands texts to be written. Writing does not wait.
pub trait StorePort {
    fn save(&mut self, file: SavedFile, text: String);
    /// Returns when everything handed over has been written.
    fn flush(&mut self);
}

/// A store that keeps nothing.
pub struct NoStore;

impl StorePort for NoStore {
    fn save(&mut self, _file: SavedFile, _text: String) {}
    fn flush(&mut self) {}
}

/// A chain slot as saved, with the state its plugin wanted kept.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedSlot {
    pub slot: ChainSlot,
    pub state: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SavedPlugins {
    pub chain: Vec<SavedSlot>,
    pub visualizer: Visualizer,
    pub decoders: Vec<DecoderConfig>,
    pub presets: Vec<PluginPresets>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SavedQueue {
    /// The entries' tracks, in list order.
    pub tracks: Vec<TrackRef>,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// The shuffle order, as indices into `tracks`.
    pub order: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SavedSession {
    /// The current entry, as an index into the queue.
    pub current: Option<usize>,
    pub position: Duration,
}

/// What was loaded. A part is `None` when it has not been saved, or could
/// not be read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Saved {
    pub settings: Option<SavedSettings>,
    pub plugins: Option<SavedPlugins>,
    pub queue: Option<SavedQueue>,
    pub session: Option<SavedSession>,
}

/// Why a saved file could not be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoadError {
    #[error("it is not valid TOML: {0}")]
    Syntax(String),
    #[error("it does not say which schema version it is written in")]
    NoSchema,
    #[error(
        "it is written in schema version {found}, and this player reads up to version {supported}"
    )]
    NewerSchema { found: i64, supported: u32 },
    #[error("its contents are not what the schema says: {0}")]
    Invalid(String),
}

/// Rewrites a file's contents from one schema version to the next.
pub type Migration = fn(toml::Table) -> toml::Table;

/// Parses a saved file and brings it up to schema version `current`.
/// `migrations[n]` rewrites version `n + 1` into version `n + 2`, so a file
/// passes through every migration from its own version on.
pub fn upgrade(
    text: &str,
    current: u32,
    migrations: &[Migration],
) -> Result<toml::Table, LoadError> {
    let mut table: toml::Table = text
        .parse()
        .map_err(|error: toml::de::Error| LoadError::Syntax(error.message().to_owned()))?;
    let found = table
        .get("schema")
        .and_then(toml::Value::as_integer)
        .ok_or(LoadError::NoSchema)?;
    if found > i64::from(current) {
        return Err(LoadError::NewerSchema {
            found,
            supported: current,
        });
    }
    let first = usize::try_from(found.max(1) - 1).unwrap_or(0);
    for migration in migrations.iter().skip(first) {
        table = migration(table);
    }
    table.insert("schema".into(), toml::Value::Integer(i64::from(current)));
    Ok(table)
}

fn read<T: for<'de> Deserialize<'de>>(
    text: &str,
    current: u32,
    migrations: &[Migration],
) -> Result<T, LoadError> {
    upgrade(text, current, migrations)?
        .try_into()
        .map_err(|error: toml::de::Error| LoadError::Invalid(error.message().to_owned()))
}

fn write<T: Serialize>(file: &T) -> String {
    toml::to_string(file).expect("the saved state is made of what TOML can hold")
}

/// A float as the shortest decimal that reads back as the same `f32`, so
/// that 0.1 is written as 0.1.
fn tidy(value: f32) -> f64 {
    value.to_string().parse().unwrap_or(f64::from(value))
}

// Settings

const SETTINGS_SCHEMA: u32 = 1;

#[derive(Serialize, Deserialize)]
struct SettingsFile {
    schema: u32,
    output: OutputFile,
    #[serde(default)]
    audio: AudioFile,
    /// What the user interface asked to have kept.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ui: BTreeMap<String, String>,
    /// The folders the listener's music is in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    music_folder: Vec<FolderFile>,
}

#[derive(Serialize, Deserialize)]
struct FolderFile {
    /// The folder's path, when it is text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// The folder's path as bytes, when it is not text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path_bytes: Option<Vec<u8>>,
}

/// The settings as saved.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SavedSettings {
    pub output: Output,
    pub audio: AudioSettings,
    pub ui: Vec<(String, String)>,
    pub music_folders: Vec<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct OutputFile {
    volume: f64,
    muted: bool,
}

/// How the output is set up. A file from before these could be set has
/// none of it, and gets the defaults.
#[derive(Serialize, Deserialize, Default)]
struct AudioFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    buffer_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replay_gain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level_lufs: Option<f64>,
    /// What earlier versions had in place of the level: an amount added to
    /// adjustments that aim for the reference. Read, and not written.
    #[serde(default, skip_serializing)]
    preamp_db: Option<f64>,
}

impl AudioFile {
    /// The level that is saved, or the one that a saved pre-amplification
    /// gave. One of nothing was never chosen, so it gives no level.
    fn level_lufs(&self) -> Option<f32> {
        let from_preamp = || {
            self.preamp_db
                .filter(|decibels| *decibels != 0.0)
                .map(|decibels| REFERENCE + decibels)
        };
        self.level_lufs
            .or_else(from_preamp)
            .map(|level| level as f32)
    }
}

fn replay_gain_name(mode: ReplayGainMode) -> &'static str {
    match mode {
        ReplayGainMode::Off => "off",
        ReplayGainMode::Track => "track",
        ReplayGainMode::Album => "album",
    }
}

pub fn settings_to_text(settings: &SavedSettings) -> String {
    write(&SettingsFile {
        schema: SETTINGS_SCHEMA,
        output: OutputFile {
            volume: tidy(settings.output.volume),
            muted: settings.output.muted,
        },
        audio: AudioFile {
            device: settings.audio.device.clone(),
            buffer_ms: Some(settings.audio.buffer_ms),
            replay_gain: Some(replay_gain_name(settings.audio.replay_gain).to_owned()),
            level_lufs: Some(tidy(settings.audio.level_lufs)),
            preamp_db: None,
        },
        ui: settings.ui.iter().cloned().collect(),
        music_folder: settings
            .music_folders
            .iter()
            .map(|folder| match folder.to_str() {
                Some(text) => FolderFile {
                    path: Some(text.to_owned()),
                    path_bytes: None,
                },
                None => FolderFile {
                    path: None,
                    path_bytes: Some(path_to_bytes(folder)),
                },
            })
            .collect(),
    })
}

pub fn settings_from_text(text: &str) -> Result<SavedSettings, LoadError> {
    let file: SettingsFile = read(text, SETTINGS_SCHEMA, &[])?;
    Ok(SavedSettings {
        output: Output {
            volume: (file.output.volume as f32).clamp(0.0, 1.0),
            muted: file.output.muted,
        },
        audio: {
            let defaults = AudioSettings::default();
            let level_lufs = file.audio.level_lufs().unwrap_or(defaults.level_lufs);
            AudioSettings {
                device: file.audio.device,
                buffer_ms: file.audio.buffer_ms.unwrap_or(defaults.buffer_ms),
                // A mode this version does not know is taken as off.
                replay_gain: match file.audio.replay_gain.as_deref() {
                    Some("track") => ReplayGainMode::Track,
                    Some("album") => ReplayGainMode::Album,
                    _ => ReplayGainMode::Off,
                },
                level_lufs,
            }
            .fitted()
        },
        ui: file.ui.into_iter().collect(),
        // An entry with no path in it is passed over.
        music_folders: file
            .music_folder
            .into_iter()
            .filter_map(|folder| {
                folder
                    .path
                    .map(PathBuf::from)
                    .or_else(|| folder.path_bytes.map(path_from_bytes))
            })
            .collect(),
    })
}

// Plugins

const PLUGINS_SCHEMA: u32 = 1;

/// A parameter value: a float, an integer, a switch, or for one of a set of
/// choices, `{ choice = index }`.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum ValueFile {
    Toggle(bool),
    Integer(i32),
    Number(f64),
    Choice { choice: u32 },
}

type ValuesFile = BTreeMap<String, ValueFile>;

fn values_to_file(values: &ParamValues) -> ValuesFile {
    values
        .iter()
        .map(|(id, value)| {
            let value = match *value {
                ParamValue::Number(number) => ValueFile::Number(tidy(number)),
                ParamValue::Integer(integer) => ValueFile::Integer(integer),
                ParamValue::Toggle(toggle) => ValueFile::Toggle(toggle),
                ParamValue::Choice(choice) => ValueFile::Choice { choice },
            };
            (id.clone(), value)
        })
        .collect()
}

fn values_from_file(values: ValuesFile) -> ParamValues {
    values
        .into_iter()
        .map(|(id, value)| {
            let value = match value {
                ValueFile::Number(number) => ParamValue::Number(number as f32),
                ValueFile::Integer(integer) => ParamValue::Integer(integer),
                ValueFile::Toggle(toggle) => ParamValue::Toggle(toggle),
                ValueFile::Choice { choice } => ParamValue::Choice(choice),
            };
            (id, value)
        })
        .collect()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).ok())
        .collect()
}

#[derive(Serialize, Deserialize)]
struct SlotFile {
    id: u64,
    plugin: String,
    version: String,
    #[serde(default)]
    bypassed: bool,
    /// Why the slot is switched off, when it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    switched_off: Option<String>,
    #[serde(default)]
    params: ValuesFile,
    /// What the plugin asked to have kept, as hexadecimal digits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct PluginValuesFile {
    plugin: String,
    #[serde(default)]
    params: ValuesFile,
}

#[derive(Serialize, Deserialize, Default)]
struct VisualizerFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected: Option<String>,
    #[serde(default)]
    shown: bool,
    #[serde(default)]
    settings: Vec<PluginValuesFile>,
}

#[derive(Serialize, Deserialize)]
struct DecoderFile {
    plugin: String,
    enabled: bool,
    #[serde(default)]
    params: ValuesFile,
}

#[derive(Serialize, Deserialize)]
struct PresetFile {
    name: String,
    #[serde(default)]
    values: ValuesFile,
}

#[derive(Serialize, Deserialize)]
struct PresetsFile {
    plugin: String,
    #[serde(default)]
    preset: Vec<PresetFile>,
}

#[derive(Serialize, Deserialize)]
struct PluginsFile {
    schema: u32,
    #[serde(default)]
    visualizer: VisualizerFile,
    #[serde(default)]
    slot: Vec<SlotFile>,
    #[serde(default)]
    decoder: Vec<DecoderFile>,
    #[serde(default)]
    presets: Vec<PresetsFile>,
}

pub fn plugins_to_text(plugins: &SavedPlugins) -> String {
    write(&PluginsFile {
        schema: PLUGINS_SCHEMA,
        visualizer: VisualizerFile {
            selected: plugins.visualizer.selected.clone(),
            shown: plugins.visualizer.shown,
            settings: plugins
                .visualizer
                .settings
                .iter()
                .map(|settings| PluginValuesFile {
                    plugin: settings.plugin.clone(),
                    params: values_to_file(&settings.params),
                })
                .collect(),
        },
        slot: plugins
            .chain
            .iter()
            .map(|saved| SlotFile {
                id: saved.slot.id.0,
                plugin: saved.slot.plugin.clone(),
                version: saved.slot.version.clone(),
                bypassed: saved.slot.bypassed,
                switched_off: match &saved.slot.status {
                    SlotStatus::SwitchedOff(reason) => Some(reason.clone()),
                    _ => None,
                },
                params: values_to_file(&saved.slot.params),
                state: saved.state.as_deref().map(to_hex),
            })
            .collect(),
        decoder: plugins
            .decoders
            .iter()
            .map(|decoder| DecoderFile {
                plugin: decoder.plugin.clone(),
                enabled: decoder.enabled,
                params: values_to_file(&decoder.params),
            })
            .collect(),
        presets: plugins
            .presets
            .iter()
            .map(|presets| PresetsFile {
                plugin: presets.plugin.clone(),
                preset: presets
                    .presets
                    .iter()
                    .map(|preset| PresetFile {
                        name: preset.name.clone(),
                        values: values_to_file(&preset.values),
                    })
                    .collect(),
            })
            .collect(),
    })
}

/// Reads the plugin configuration. A slot that is not switched off comes
/// back as being made ready, which it is once the plugins have been found.
pub fn plugins_from_text(text: &str) -> Result<SavedPlugins, LoadError> {
    let file: PluginsFile = read(text, PLUGINS_SCHEMA, &[])?;
    Ok(SavedPlugins {
        chain: file
            .slot
            .into_iter()
            .map(|slot| SavedSlot {
                state: slot.state.as_deref().and_then(from_hex),
                slot: ChainSlot {
                    id: SlotId(slot.id),
                    plugin: slot.plugin,
                    version: slot.version,
                    params: values_from_file(slot.params),
                    bypassed: slot.bypassed,
                    status: slot
                        .switched_off
                        .map_or(SlotStatus::Preparing, SlotStatus::SwitchedOff),
                },
            })
            .collect(),
        visualizer: Visualizer {
            selected: file.visualizer.selected,
            shown: file.visualizer.shown,
            settings: file
                .visualizer
                .settings
                .into_iter()
                .map(|settings| PluginSettings {
                    plugin: settings.plugin,
                    params: values_from_file(settings.params),
                })
                .collect(),
        },
        decoders: file
            .decoder
            .into_iter()
            .map(|decoder| DecoderConfig {
                plugin: decoder.plugin,
                enabled: decoder.enabled,
                params: values_from_file(decoder.params),
            })
            .collect(),
        presets: file
            .presets
            .into_iter()
            .map(|presets| PluginPresets {
                plugin: presets.plugin,
                presets: presets
                    .preset
                    .into_iter()
                    .map(|preset| Preset {
                        name: preset.name,
                        values: values_from_file(preset.values),
                    })
                    .collect(),
            })
            .collect(),
    })
}

// Queue

const QUEUE_SCHEMA: u32 = 1;

#[derive(Serialize, Deserialize)]
struct EntryFile {
    /// The file's path, when it is text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// The file's path as bytes, when it is not text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path_bytes: Option<Vec<u8>>,
    #[serde(default)]
    subsong: u32,
}

#[derive(Serialize, Deserialize)]
struct QueueFile {
    schema: u32,
    #[serde(default)]
    shuffle: bool,
    #[serde(default)]
    repeat: String,
    #[serde(default)]
    order: Vec<usize>,
    #[serde(default)]
    entry: Vec<EntryFile>,
}

#[cfg(unix)]
fn path_to_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(unix)]
fn path_from_bytes(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(bytes).into()
}

#[cfg(not(unix))]
fn path_to_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: Vec<u8>) -> PathBuf {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

pub fn queue_to_text(queue: &SavedQueue) -> String {
    write(&QueueFile {
        schema: QUEUE_SCHEMA,
        shuffle: queue.shuffle,
        repeat: match queue.repeat {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        }
        .to_owned(),
        order: queue.order.clone(),
        entry: queue
            .tracks
            .iter()
            .map(|track| {
                let text = track.path.to_str().map(str::to_owned);
                EntryFile {
                    path_bytes: text.is_none().then(|| path_to_bytes(&track.path)),
                    path: text,
                    subsong: track.subsong,
                }
            })
            .collect(),
    })
}

pub fn queue_from_text(text: &str) -> Result<SavedQueue, LoadError> {
    let file: QueueFile = read(text, QUEUE_SCHEMA, &[])?;
    let tracks = file
        .entry
        .into_iter()
        .map(|entry| {
            let path = match (entry.path, entry.path_bytes) {
                (Some(path), _) => PathBuf::from(path),
                (None, Some(bytes)) => path_from_bytes(bytes),
                (None, None) => {
                    return Err(LoadError::Invalid("a queue entry has no path".to_owned()));
                }
            };
            Ok(TrackRef {
                path,
                subsong: entry.subsong,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(SavedQueue {
        tracks,
        shuffle: file.shuffle,
        repeat: match file.repeat.as_str() {
            "all" => Repeat::All,
            "one" => Repeat::One,
            _ => Repeat::Off,
        },
        order: file.order,
    })
}

// Session

const SESSION_SCHEMA: u32 = 1;

#[derive(Serialize, Deserialize)]
struct SessionFile {
    schema: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    current: Option<usize>,
    #[serde(default)]
    position_ms: u64,
}

pub fn session_to_text(session: &SavedSession) -> String {
    write(&SessionFile {
        schema: SESSION_SCHEMA,
        current: session.current,
        position_ms: u64::try_from(session.position.as_millis()).unwrap_or(u64::MAX),
    })
}

pub fn session_from_text(text: &str) -> Result<SavedSession, LoadError> {
    let file: SessionFile = read(text, SESSION_SCHEMA, &[])?;
    Ok(SavedSession {
        current: file.current,
        position: Duration::from_millis(file.position_ms),
    })
}

// Files

/// A saved file that could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    pub file: PathBuf,
    /// Where the file was moved to, out of the way.
    pub moved_to: Option<PathBuf>,
    pub reason: String,
}

/// Loads one file. One that is not there gives `None`. One that cannot be
/// used is moved aside, so that it is neither read again nor overwritten,
/// and gives `None` with the reason.
fn load_file<T>(
    directory: &Path,
    file: SavedFile,
    parse: impl FnOnce(&str) -> Result<T, LoadError>,
    problems: &mut Vec<Unreadable>,
) -> Option<T> {
    let path = directory.join(file.name());
    let reason = match std::fs::read_to_string(&path) {
        Ok(text) => match parse(&text) {
            Ok(part) => return Some(part),
            Err(error) => error.to_string(),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => error.to_string(),
    };
    let aside = directory.join(format!("{}.unreadable", file.name()));
    let moved_to = std::fs::rename(&path, &aside).is_ok().then_some(aside);
    problems.push(Unreadable {
        file: path,
        moved_to,
        reason,
    });
    None
}

/// Loads what is saved in `directory`, and says which files could not be
/// used.
pub fn load(directory: &Path) -> (Saved, Vec<Unreadable>) {
    let mut problems = Vec::new();
    let saved = Saved {
        settings: load_file(
            directory,
            SavedFile::Settings,
            settings_from_text,
            &mut problems,
        ),
        plugins: load_file(
            directory,
            SavedFile::Plugins,
            plugins_from_text,
            &mut problems,
        ),
        queue: load_file(directory, SavedFile::Queue, queue_from_text, &mut problems),
        session: load_file(
            directory,
            SavedFile::Session,
            session_from_text,
            &mut problems,
        ),
    };
    (saved, problems)
}

/// Writes a file so that it is never found half written: under another name
/// first, then renamed into place.
pub fn write_file(directory: &Path, name: &str, text: &str) -> io::Result<()> {
    std::fs::create_dir_all(directory)?;
    let partial = directory.join(format!("{name}.partial"));
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, directory.join(name))
}

enum Job {
    Write(SavedFile, String),
    Flush(Sender<()>),
}

/// A store that writes to a directory, on a thread of its own.
pub struct FileStore {
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl FileStore {
    pub fn start(directory: PathBuf) -> Self {
        let (jobs, inbox) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("save".into())
            .spawn(move || {
                for job in inbox {
                    match job {
                        // A write that fails is tried again the next time
                        // the part changes; there is nobody to tell here.
                        Job::Write(file, text) => {
                            let _ = write_file(&directory, file.name(), &text);
                        }
                        Job::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })
            .ok();
        Self {
            jobs: Some(jobs),
            thread,
        }
    }
}

impl StorePort for FileStore {
    fn save(&mut self, file: SavedFile, text: String) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(Job::Write(file, text));
        }
    }

    fn flush(&mut self) {
        let (done, flushed) = mpsc::channel();
        if let Some(jobs) = &self.jobs
            && jobs.send(Job::Flush(done)).is_ok()
        {
            let _ = flushed.recv();
        }
    }
}

impl Drop for FileStore {
    fn drop(&mut self) {
        // Closing the channel ends the thread once it has written the rest.
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn plugins() -> SavedPlugins {
        SavedPlugins {
            chain: vec![
                SavedSlot {
                    slot: ChainSlot {
                        id: SlotId(3),
                        plugin: "com.example.eq".into(),
                        version: "1.2.0".into(),
                        params: vec![
                            ("bands".into(), ParamValue::Integer(5)),
                            ("gain".into(), ParamValue::Number(0.1)),
                            ("on".into(), ParamValue::Toggle(true)),
                            ("shape".into(), ParamValue::Choice(2)),
                        ],
                        bypassed: true,
                        status: SlotStatus::Preparing,
                    },
                    state: Some(vec![0, 1, 254, 255]),
                },
                SavedSlot {
                    slot: ChainSlot {
                        id: SlotId(4),
                        plugin: "com.example.reverb".into(),
                        version: "0.1.0".into(),
                        params: Vec::new(),
                        bypassed: false,
                        status: SlotStatus::SwitchedOff("it trapped".into()),
                    },
                    state: None,
                },
            ],
            visualizer: Visualizer {
                selected: Some("com.example.scope".into()),
                shown: true,
                settings: vec![PluginSettings {
                    plugin: "com.example.scope".into(),
                    params: vec![("speed".into(), ParamValue::Number(2.5))],
                }],
            },
            decoders: vec![DecoderConfig {
                plugin: "com.example.flac".into(),
                enabled: false,
                params: Vec::new(),
            }],
            presets: vec![PluginPresets {
                plugin: "com.example.eq".into(),
                presets: vec![Preset {
                    name: "Warm".into(),
                    values: vec![("gain".into(), ParamValue::Number(3.0))],
                }],
            }],
        }
    }

    fn queue() -> SavedQueue {
        SavedQueue {
            tracks: vec![
                TrackRef::file("/music/a.flac"),
                TrackRef {
                    path: "/music/tunes.mod".into(),
                    subsong: 3,
                },
            ],
            shuffle: true,
            repeat: Repeat::All,
            order: vec![1, 0],
        }
    }

    // nornheim: SOFT-22/AC1
    #[test]
    fn settings_read_back_as_they_were_written() {
        let settings = SavedSettings {
            music_folders: Vec::new(),
            audio: AudioSettings::default(),
            output: Output {
                volume: 0.35,
                muted: true,
            },
            ui: vec![
                ("pane".into(), "queue".into()),
                ("window.width".into(), "1024".into()),
            ],
        };

        let read = settings_from_text(&settings_to_text(&settings));

        assert_eq!(read, Ok(settings));
    }

    // nornheim: SOFT-82/AC1
    #[test]
    fn music_folders_read_back_as_they_were_written() {
        let settings = SavedSettings {
            music_folders: vec!["/music".into(), "/mnt/Björk and more".into()],
            ..half_volume()
        };

        let read = settings_from_text(&settings_to_text(&settings));

        assert_eq!(read, Ok(settings));
    }

    // nornheim: SOFT-82/AC1
    #[cfg(unix)]
    #[test]
    fn music_folder_whose_name_is_not_unicode_reads_back_as_it_was_written() {
        use std::os::unix::ffi::OsStringExt;
        let folder: PathBuf = std::ffi::OsString::from_vec(b"/music/caf\xe9".to_vec()).into();
        let settings = SavedSettings {
            music_folders: vec![folder],
            ..half_volume()
        };

        let read = settings_from_text(&settings_to_text(&settings));

        assert_eq!(read, Ok(settings));
    }

    // nornheim: SOFT-82/AC1
    #[test]
    fn settings_written_before_there_were_music_folders_read_with_none() {
        let read = settings_from_text("schema = 1\n[output]\nvolume = 0.5\nmuted = false\n");

        assert_eq!(read.map(|settings| settings.music_folders), Ok(Vec::new()));
    }

    // nornheim: SOFT-22/AC1, SOFT-34/AC5
    #[test]
    fn audio_settings_read_back_as_they_were_written() {
        let settings = SavedSettings {
            audio: AudioSettings {
                device: Some("alsa:hw:1".into()),
                buffer_ms: 300,
                replay_gain: ReplayGainMode::Album,
                level_lufs: -16.5,
            },
            ..half_volume()
        };

        let read = settings_from_text(&settings_to_text(&settings));

        assert_eq!(read, Ok(settings));
    }

    // nornheim: SOFT-22
    #[test]
    fn settings_written_before_the_output_could_be_set_up_read_with_the_defaults() {
        let read = settings_from_text("schema = 1\n[output]\nvolume = 0.5\nmuted = false\n");

        assert_eq!(
            read.map(|settings| settings.audio),
            Ok(AudioSettings::default())
        );
    }

    // nornheim: SOFT-34/AC5
    #[test]
    fn saved_buffer_length_out_of_range_is_read_as_the_longest() {
        let read = settings_from_text(
            "schema = 1\n[output]\nvolume = 0.5\nmuted = false\n[audio]\nbuffer_ms = 90000\n",
        );

        assert_eq!(read.map(|settings| settings.audio.buffer_ms), Ok(500));
    }

    /// The level read from settings with this in their audio section.
    fn level_read_from(audio: &str) -> Result<f32, LoadError> {
        settings_from_text(&format!(
            "schema = 1\n[output]\nvolume = 0.5\nmuted = false\n[audio]\n{audio}\n"
        ))
        .map(|settings| settings.audio.level_lufs)
    }

    // nornheim: SOFT-117/AC5
    #[test]
    fn saved_pre_amplification_of_minus_3_db_is_read_as_a_level_of_minus_21_lufs() {
        assert_eq!(level_read_from("preamp_db = -3.0"), Ok(-21.0));
    }

    // nornheim: SOFT-117/AC5
    #[test]
    fn saved_pre_amplification_of_0_db_is_read_as_the_default_level() {
        assert_eq!(level_read_from("preamp_db = 0.0"), Ok(-14.0));
    }

    // nornheim: SOFT-117/AC5
    #[test]
    fn saved_pre_amplification_past_the_loudest_level_is_read_as_the_loudest() {
        assert_eq!(level_read_from("preamp_db = 15.0"), Ok(-8.0));
    }

    // nornheim: SOFT-22/AC1
    #[test]
    fn plugin_configuration_reads_back_as_it_was_written() {
        let read = plugins_from_text(&plugins_to_text(&plugins()));

        assert_eq!(read, Ok(plugins()));
    }

    // nornheim: SOFT-22/AC1
    #[test]
    fn queue_reads_back_as_it_was_written() {
        let read = queue_from_text(&queue_to_text(&queue()));

        assert_eq!(read, Ok(queue()));
    }

    // nornheim: SOFT-22/AC1
    #[cfg(unix)]
    #[test]
    fn queue_entry_whose_path_is_not_text_reads_back_as_the_same_path() {
        use std::os::unix::ffi::OsStringExt;
        let path: PathBuf = std::ffi::OsString::from_vec(vec![b'/', 0xff, 0xfe, b'a']).into();
        let queue = SavedQueue {
            tracks: vec![TrackRef::file(path)],
            ..SavedQueue::default()
        };

        let read = queue_from_text(&queue_to_text(&queue));

        assert_eq!(read, Ok(queue));
    }

    // nornheim: SOFT-22/AC1
    #[test]
    fn session_reads_back_as_it_was_written() {
        let session = SavedSession {
            current: Some(4),
            position: Duration::from_millis(61_250),
        };

        let read = session_from_text(&session_to_text(&session));

        assert_eq!(read, Ok(session));
    }

    // nornheim: SOFT-22/AC2
    #[test]
    fn every_file_says_which_schema_version_it_is_written_in() {
        let texts = [
            settings_to_text(&SavedSettings::default()),
            plugins_to_text(&plugins()),
            queue_to_text(&queue()),
            session_to_text(&SavedSession::default()),
        ];

        let versions: Vec<Option<i64>> = texts
            .iter()
            .map(|text| text.parse::<toml::Table>().unwrap()["schema"].as_integer())
            .collect();
        assert_eq!(versions, [Some(1); 4]);
    }

    // nornheim: SOFT-22/AC2
    #[test]
    fn float_is_written_as_the_short_decimal_it_was_set_to() {
        let text = settings_to_text(&SavedSettings {
            music_folders: Vec::new(),
            audio: AudioSettings::default(),
            output: Output {
                volume: 0.1,
                muted: false,
            },
            ui: Vec::new(),
        });

        assert!(text.contains("volume = 0.1\n"), "the file was:\n{text}");
    }

    // nornheim: SOFT-22/AC10
    #[test]
    fn file_in_an_older_schema_passes_through_every_migration_from_its_version_on() {
        fn first(mut table: toml::Table) -> toml::Table {
            table.insert("first".into(), true.into());
            table
        }
        fn second(mut table: toml::Table) -> toml::Table {
            let level = table.remove("level").unwrap();
            table.insert("volume".into(), level);
            table
        }
        fn third(mut table: toml::Table) -> toml::Table {
            table.insert("third".into(), true.into());
            table
        }

        let table = upgrade("schema = 2\nlevel = 7", 4, &[first, second, third]).unwrap();

        let expected: toml::Table = "schema = 4\nvolume = 7\nthird = true".parse().unwrap();
        assert_eq!(table, expected);
    }

    // nornheim: SOFT-22
    #[test]
    fn file_in_a_newer_schema_is_refused_naming_both_versions() {
        let read = settings_from_text("schema = 9\n[output]\nvolume = 1.0\nmuted = false");

        assert_eq!(
            read,
            Err(LoadError::NewerSchema {
                found: 9,
                supported: 1
            })
        );
    }

    // nornheim: SOFT-22
    #[test]
    fn file_without_a_schema_version_is_refused_saying_so() {
        let read = session_from_text("position_ms = 5");

        assert_eq!(read, Err(LoadError::NoSchema));
    }

    fn half_volume() -> SavedSettings {
        SavedSettings {
            music_folders: Vec::new(),
            audio: AudioSettings::default(),
            output: Output {
                volume: 0.5,
                muted: false,
            },
            ui: Vec::new(),
        }
    }

    /// A directory with every part saved.
    fn saved_directory() -> TempDir {
        let directory = TempDir::new().unwrap();
        let write = |file: SavedFile, text: String| {
            write_file(directory.path(), file.name(), &text).unwrap();
        };
        write(SavedFile::Settings, settings_to_text(&half_volume()));
        write(SavedFile::Plugins, plugins_to_text(&plugins()));
        write(SavedFile::Queue, queue_to_text(&queue()));
        write(
            SavedFile::Session,
            session_to_text(&SavedSession {
                current: Some(1),
                position: Duration::from_secs(9),
            }),
        );
        directory
    }

    // nornheim: SOFT-22/AC1
    #[test]
    fn saved_directory_loads_every_part_as_it_was_saved() {
        let directory = saved_directory();

        let (saved, _) = load(directory.path());

        assert_eq!(
            saved,
            Saved {
                settings: Some(half_volume()),
                plugins: Some(plugins()),
                queue: Some(queue()),
                session: Some(SavedSession {
                    current: Some(1),
                    position: Duration::from_secs(9),
                }),
            }
        );
    }

    // nornheim: SOFT-22
    #[test]
    fn empty_directory_loads_as_nothing_saved() {
        let directory = TempDir::new().unwrap();

        let loaded = load(directory.path());

        assert_eq!(loaded, (Saved::default(), Vec::new()));
    }

    // nornheim: SOFT-22/AC9
    #[test]
    fn unreadable_file_leaves_its_part_unset_while_the_other_parts_load() {
        let directory = saved_directory();
        std::fs::write(directory.path().join("queue.toml"), "schema = [").unwrap();

        let (saved, _) = load(directory.path());

        assert_eq!((saved.queue, saved.plugins), (None, Some(plugins())));
    }

    // nornheim: SOFT-22/AC9
    #[test]
    fn unreadable_file_is_moved_aside_with_its_contents() {
        let directory = saved_directory();
        std::fs::write(directory.path().join("queue.toml"), "schema = [").unwrap();

        load(directory.path());

        assert_eq!(
            std::fs::read_to_string(directory.path().join("queue.toml.unreadable")).unwrap(),
            "schema = ["
        );
    }

    // nornheim: SOFT-22/AC9
    #[test]
    fn unreadable_file_is_reported_with_where_it_went() {
        let directory = saved_directory();
        std::fs::write(directory.path().join("queue.toml"), "position_ms = 1").unwrap();

        let (_, problems) = load(directory.path());

        assert_eq!(
            problems,
            [Unreadable {
                file: directory.path().join("queue.toml"),
                moved_to: Some(directory.path().join("queue.toml.unreadable")),
                reason: LoadError::NoSchema.to_string(),
            }]
        );
    }

    // nornheim: SOFT-22/AC2
    #[test]
    fn written_file_is_the_only_file_left_in_the_directory() {
        let directory = TempDir::new().unwrap();

        write_file(directory.path(), "settings.toml", "schema = 1").unwrap();

        let names: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["settings.toml"]);
    }

    // nornheim: SOFT-22
    #[test]
    fn file_store_has_written_what_it_was_given_when_flush_returns() {
        let directory = TempDir::new().unwrap();
        let mut store = FileStore::start(directory.path().to_owned());
        store.save(SavedFile::Session, "schema = 1\nposition_ms = 1".into());
        store.save(SavedFile::Session, "schema = 1\nposition_ms = 2".into());

        store.flush();

        assert_eq!(
            std::fs::read_to_string(directory.path().join("session.toml")).unwrap(),
            "schema = 1\nposition_ms = 2"
        );
    }
}
