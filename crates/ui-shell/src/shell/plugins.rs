//! The plugins view with a plugin's details, and the settings view.

use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, TimerMode, VecModel};
use softaux_playback_core::core::{Command, PluginCommand, Target};
use softaux_playback_core::state::{
    AudioSettings, FolderStatus, PluginInfo, PluginKind, ReplayGainMode, Scan, SlotStatus, State,
};

use super::{Dialog, Inner, keys};
use crate::panel::{NAME_CHARS, plain};
use crate::ui;

/// How often a plugin's details are read anew while they are open.
pub const DETAILS_INTERVAL: Duration = Duration::from_secs(1);

/// The most characters shown of a reason, a log line or a description, and
/// of a licence's text.
const TEXT_CHARS: usize = 400;
const LICENCE_CHARS: usize = 20_000;

/// How a plugin is doing: the figures of its latest instance.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PluginDiagnostics {
    /// Timed calls made: blocks processed, packets decoded, frames drawn.
    pub calls: u64,
    pub average: Duration,
    pub worst: Duration,
    pub memory_bytes: u64,
    pub overruns: u64,
    /// Frames in which a visualizer made a GPU call that was not valid.
    pub invalid_frames: u64,
    pub failure: Option<String>,
    /// The log lines kept, oldest first, each with its level.
    pub log: Vec<(String, String)>,
    /// Log lines that were not kept.
    pub dropped_log_lines: u64,
}

/// Gives the figures of a plugin's latest instance, by plugin id. `None`
/// while the plugin has not run.
pub type DiagnosticsSource = Box<dyn Fn(&str) -> Option<PluginDiagnostics>>;

/// A time as a listener reads it: in milliseconds below a second.
pub fn time_text(time: Duration) -> String {
    let millis = time.as_secs_f64() * 1000.0;
    if millis >= 1000.0 {
        format!("{:.2} s", millis / 1000.0)
    } else if millis >= 10.0 {
        format!("{millis:.1} ms")
    } else {
        format!("{millis:.3} ms")
    }
}

/// An amount of memory as a listener reads it.
pub fn memory_text(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    let bytes = bytes as f64;
    if bytes >= MIB {
        format!("{:.1} MiB", bytes / MIB)
    } else {
        format!("{:.0} KiB", bytes / 1024.0)
    }
}

/// The plugins in the order they are listed: decoders in the listener's
/// order of preference, then effects and visualizers, each by name.
fn listed(state: &State) -> Vec<PluginInfo> {
    let place = |plugin: &PluginInfo| {
        state
            .decoders
            .iter()
            .position(|decoder| decoder.plugin == plugin.id)
            .unwrap_or(usize::MAX)
    };
    let of_kind = |kind: PluginKind| {
        let mut plugins: Vec<PluginInfo> = state
            .plugins
            .installed
            .iter()
            .filter(|plugin| plugin.kind == kind)
            .cloned()
            .collect();
        plugins.sort_by(|a, b| {
            (place(a), a.name.to_lowercase(), &a.id).cmp(&(place(b), b.name.to_lowercase(), &b.id))
        });
        plugins
    };
    [PluginKind::Decoder, PluginKind::Dsp, PluginKind::Visualizer]
        .into_iter()
        .flat_map(of_kind)
        .collect()
}

/// What a plugin is doing, and why it was switched off if it was.
fn status(state: &State, plugin: &PluginInfo) -> (ui::PluginStatus, String) {
    let used = |used: bool| {
        if used {
            ui::PluginStatus::InUse
        } else {
            ui::PluginStatus::NotInUse
        }
    };
    match plugin.kind {
        PluginKind::Decoder => {
            let enabled = decoder_enabled(state, &plugin.id);
            let status = if enabled {
                ui::PluginStatus::Enabled
            } else {
                ui::PluginStatus::Disabled
            };
            (status, String::new())
        }
        PluginKind::Dsp => {
            let mut slots = state.chain.iter().filter(|slot| slot.plugin == plugin.id);
            let switched_off = slots.clone().find_map(|slot| match &slot.status {
                SlotStatus::SwitchedOff(reason) => Some(reason.clone()),
                _ => None,
            });
            match switched_off {
                Some(reason) => (ui::PluginStatus::SwitchedOff, plain(&reason, TEXT_CHARS)),
                None => (used(slots.next().is_some()), String::new()),
            }
        }
        PluginKind::Visualizer => (
            used(state.visualizer.selected.as_deref() == Some(plugin.id.as_str())),
            String::new(),
        ),
    }
}

/// A decoder is used unless the listener disabled it.
fn decoder_enabled(state: &State, plugin: &str) -> bool {
    state
        .decoders
        .iter()
        .find(|decoder| decoder.plugin == plugin)
        .is_none_or(|decoder| decoder.enabled)
}

fn row_of(
    state: &State,
    plugin: &PluginInfo,
    first_of_type: bool,
    can_prefer: bool,
) -> ui::PluginRow {
    let (status, reason) = status(state, plugin);
    let licence = plugin
        .license
        .as_deref()
        .and_then(|text| text.lines().find(|line| !line.trim().is_empty()))
        .map(|line| plain(line.trim(), NAME_CHARS))
        .unwrap_or_default();
    ui::PluginRow {
        r#type: match plugin.kind {
            PluginKind::Decoder => ui::PluginType::Decoder,
            PluginKind::Dsp => ui::PluginType::Effect,
            PluginKind::Visualizer => ui::PluginType::Visualizer,
        },
        first_of_type,
        name: plain(&plugin.name, NAME_CHARS).into(),
        version: plain(&plugin.version, NAME_CHARS).into(),
        author: plain(plugin.author.as_deref().unwrap_or_default(), NAME_CHARS).into(),
        licence: licence.into(),
        status,
        reason: reason.into(),
        bundled: plugin.origin == softaux_playback_core::state::Origin::Bundled,
        enabled: decoder_enabled(state, &plugin.id),
        can_prefer,
        has_settings: plugin.kind == PluginKind::Decoder && !plugin.params.is_empty(),
    }
}

/// The place of a device among the choices shown, of which the first is
/// the system's default.
fn device_index(state: &State) -> i32 {
    state
        .audio
        .device
        .as_ref()
        .and_then(|id| state.devices.iter().position(|device| device.id == *id))
        .and_then(|index| i32::try_from(index + 1).ok())
        .unwrap_or(0)
}

impl Inner {
    fn listed_plugin(&self, index: i32) -> Option<PluginInfo> {
        let id = self
            .listed_plugins
            .borrow()
            .get(usize::try_from(index).ok()?)?
            .clone();
        self.state.borrow().plugins.get(&id).cloned()
    }

    /// Shows the plugins that are installed and the packages that could
    /// not be loaded.
    pub(super) fn show_plugins(&self) {
        let state = self.state.borrow();
        let plugins = listed(&state);
        let mut rows = Vec::with_capacity(plugins.len());
        for (index, plugin) in plugins.iter().enumerate() {
            let first_of_type = index == 0 || plugins[index - 1].kind != plugin.kind;
            let can_prefer = plugin.kind == PluginKind::Decoder && !first_of_type;
            rows.push(row_of(&state, plugin, first_of_type, can_prefer));
        }
        *self.listed_plugins.borrow_mut() =
            plugins.iter().map(|plugin| plugin.id.clone()).collect();
        self.plugin_rows.set_vec(rows);
        let rejected: Vec<ui::RejectedRow> = state
            .plugins
            .rejected
            .iter()
            .map(|package| ui::RejectedRow {
                file: plain(
                    &package
                        .path
                        .file_name()
                        .unwrap_or(package.path.as_os_str())
                        .to_string_lossy(),
                    NAME_CHARS,
                )
                .into(),
                reason: plain(&package.reason, TEXT_CHARS).into(),
            })
            .collect();
        self.rejected_rows.set_vec(rejected);
        drop(state);
        self.show_plugin_details();
    }

    /// Shows the details of the plugin they are open for, with its figures
    /// as they are now.
    pub(super) fn show_plugin_details(&self) {
        let Some(window) = self.window() else { return };
        let view = window.global::<ui::PluginsView>();
        let open = self.details_of.borrow().clone();
        let plugin = open.and_then(|id| self.state.borrow().plugins.get(&id).cloned());
        let Some(plugin) = plugin else {
            // Closed, or the plugin has been removed.
            *self.details_of.borrow_mut() = None;
            self.details_clock.stop();
            view.set_details_open(false);
            return;
        };
        let figures = (self.diagnostics)(&plugin.id);
        let has_run = figures.is_some();
        let figures = figures.unwrap_or_default();
        view.set_details(ui::PluginDetails {
            name: plain(&plugin.name, NAME_CHARS).into(),
            version: plain(&plugin.version, NAME_CHARS).into(),
            author: plain(plugin.author.as_deref().unwrap_or_default(), NAME_CHARS).into(),
            description: plain(
                plugin.description.as_deref().unwrap_or_default(),
                TEXT_CHARS,
            )
            .into(),
            licence: plugin
                .license
                .as_deref()
                .map(licence_text)
                .unwrap_or_default()
                .into(),
            works: ModelRc::new(VecModel::from(
                plugin.works.iter().map(work_of).collect::<Vec<_>>(),
            )),
            has_run,
            calls: figures.calls.to_string().into(),
            average: time_text(figures.average).into(),
            worst: time_text(figures.worst).into(),
            memory: memory_text(figures.memory_bytes).into(),
            overruns: figures.overruns.to_string().into(),
            invalid_frames: figures.invalid_frames.to_string().into(),
            failure: plain(figures.failure.as_deref().unwrap_or_default(), TEXT_CHARS).into(),
            dropped_lines: if figures.dropped_log_lines > 0 {
                figures.dropped_log_lines.to_string().into()
            } else {
                SharedString::new()
            },
        });
        self.log_rows.set_vec(
            figures
                .log
                .iter()
                .map(|(level, text)| ui::LogRow {
                    level: plain(level, NAME_CHARS).into(),
                    text: plain(text, TEXT_CHARS).into(),
                })
                .collect::<Vec<_>>(),
        );
        view.set_details_open(true);
    }

    /// Shows how far the measuring of the tracks' loudness has come.
    pub(super) fn show_measuring(&self) {
        let Some(window) = self.window() else { return };
        let view = window.global::<ui::SettingsView>();
        let measuring = self.state.borrow().measuring;
        view.set_measured(i32::try_from(measuring.measured).unwrap_or(i32::MAX));
        view.set_to_measure(i32::try_from(measuring.of).unwrap_or(i32::MAX));
    }

    /// Shows the settings: the output devices and the one chosen, the
    /// buffer, volume normalization, and the colours.
    pub(super) fn show_settings(&self) {
        let Some(window) = self.window() else { return };
        let view = window.global::<ui::SettingsView>();
        let state = self.state.borrow();
        let devices: Vec<SharedString> = std::iter::once(view.get_system_default())
            .chain(
                state
                    .devices
                    .iter()
                    .map(|device| SharedString::from(plain(&device.name, NAME_CHARS))),
            )
            .collect();
        self.device_names.set_vec(devices);
        view.set_device(device_index(&state));
        view.set_buffer_ms(i32::try_from(state.audio.buffer_ms).unwrap_or(i32::MAX));
        view.set_replay_gain(match state.audio.replay_gain {
            ReplayGainMode::Off => 0,
            ReplayGainMode::Track => 1,
            ReplayGainMode::Album => 2,
        });
        view.set_level(state.audio.level_lufs);
        view.set_measured(i32::try_from(state.measuring.measured).unwrap_or(i32::MAX));
        view.set_to_measure(i32::try_from(state.measuring.of).unwrap_or(i32::MAX));
        view.set_theme(match state.settings.ui(keys::THEME) {
            Some("dark") => 1,
            Some("light") => 2,
            _ => 0,
        });
        view.set_less_motion(state.settings.ui(keys::MOTION) == Some("reduced"));
        self.folder_rows.set_vec(
            state
                .music_folders
                .iter()
                .map(|folder| ui::MusicFolderRow {
                    path: folder.path.to_string_lossy().as_ref().into(),
                    status: match folder.status {
                        FolderStatus::Pending => 0,
                        FolderStatus::Read => 1,
                        FolderStatus::Missing => 2,
                    },
                    unwatched: folder.unwatched.as_deref().unwrap_or_default().into(),
                })
                .collect::<Vec<_>>(),
        );
        // A row that is asked about is not the same row after the folders
        // have changed.
        if usize::try_from(view.get_removing()).is_ok_and(|row| row >= state.music_folders.len()) {
            view.set_removing(-1);
        }
        let (scan, read, left) = match state.scan {
            Scan::Idle => (0, 0, 0),
            Scan::Walking => (1, 0, 0),
            Scan::Reading { read, left } => (2, read, left),
        };
        view.set_scan(scan);
        view.set_scan_read(i32::try_from(read).unwrap_or(i32::MAX));
        view.set_scan_left(i32::try_from(left).unwrap_or(i32::MAX));
    }

    /// Sends the audio settings with one of them changed.
    fn change_audio(&self, change: impl FnOnce(&mut AudioSettings, &State)) {
        let audio = {
            let state = self.state.borrow();
            let mut audio = state.audio.clone();
            change(&mut audio, &state);
            audio
        };
        self.send(Command::SetAudio(audio));
    }

    pub(super) fn connect_plugins(self: &Rc<Self>, window: &ui::AppWindow) {
        let view = window.global::<ui::PluginsView>();
        view.set_plugins(slint::ModelRc::from(Rc::clone(&self.plugin_rows)));
        view.set_rejected(slint::ModelRc::from(Rc::clone(&self.rejected_rows)));
        view.set_log(slint::ModelRc::from(Rc::clone(&self.log_rows)));
        view.on_install({
            let inner = Rc::clone(self);
            move || inner.dialogs.ask(Dialog::OpenPlugin)
        });
        view.on_remove({
            let inner = Rc::clone(self);
            move |index| {
                if let Some(plugin) = inner.listed_plugin(index) {
                    inner.send(Command::Plugin(PluginCommand::Remove(plugin.id)));
                }
            }
        });
        view.on_set_enabled({
            let inner = Rc::clone(self);
            move |index, enabled| {
                if let Some(plugin) = inner.listed_plugin(index) {
                    inner.send(Command::Plugin(PluginCommand::SetDecoderEnabled {
                        plugin: plugin.id,
                        enabled,
                    }));
                }
            }
        });
        view.on_prefer({
            let inner = Rc::clone(self);
            move |index| {
                if let Some(plugin) = inner.listed_plugin(index) {
                    inner.send(Command::Plugin(PluginCommand::SetDecoderPreference(vec![
                        plugin.id,
                    ])));
                }
            }
        });
        view.on_open_details({
            let inner = Rc::clone(self);
            move |index| {
                let Some(plugin) = inner.listed_plugin(index) else {
                    return;
                };
                *inner.details_of.borrow_mut() = Some(plugin.id);
                inner.show_plugin_details();
                // The figures are read anew for as long as they are shown.
                let shown = Rc::clone(&inner);
                inner
                    .details_clock
                    .start(TimerMode::Repeated, DETAILS_INTERVAL, move || {
                        shown.show_plugin_details();
                    });
            }
        });
        view.on_open_settings({
            let inner = Rc::clone(self);
            move |index| {
                if let Some(plugin) = inner.listed_plugin(index) {
                    inner.set_panel_target(Some(Target::Decoder(plugin.id)));
                }
            }
        });
        view.on_close_details({
            let inner = Rc::clone(self);
            move || {
                *inner.details_of.borrow_mut() = None;
                inner.show_plugin_details();
            }
        });

        let view = window.global::<ui::SettingsView>();
        view.set_devices(slint::ModelRc::from(Rc::clone(&self.device_names)));
        view.on_choose_device({
            let inner = Rc::clone(self);
            move |index| {
                inner.change_audio(|audio, state| {
                    // The first choice is the system's default.
                    audio.device = usize::try_from(index - 1)
                        .ok()
                        .and_then(|index| state.devices.get(index))
                        .map(|device| device.id.clone());
                });
            }
        });
        view.on_refresh_devices({
            let inner = Rc::clone(self);
            move || inner.send(Command::ListDevices)
        });
        view.on_set_buffer({
            let inner = Rc::clone(self);
            move |millis| {
                inner.change_audio(|audio, _| {
                    audio.buffer_ms = u32::try_from(millis).unwrap_or(0);
                });
            }
        });
        view.on_set_replay_gain({
            let inner = Rc::clone(self);
            move |mode| {
                inner.change_audio(|audio, _| {
                    audio.replay_gain = match mode {
                        1 => ReplayGainMode::Track,
                        2 => ReplayGainMode::Album,
                        _ => ReplayGainMode::Off,
                    };
                });
            }
        });
        view.on_set_level({
            let inner = Rc::clone(self);
            move |level| inner.change_audio(|audio, _| audio.level_lufs = level)
        });
        view.on_add_music_folder({
            let inner = Rc::clone(self);
            move || inner.dialogs.ask(Dialog::ChooseMusicFolder)
        });
        view.on_remove_music_folder({
            let inner = Rc::clone(self);
            move |index| {
                let folder = usize::try_from(index).ok().and_then(|index| {
                    inner
                        .state
                        .borrow()
                        .music_folders
                        .get(index)
                        .map(|folder| folder.path.clone())
                });
                if let Some(folder) = folder {
                    inner.send(Command::RemoveMusicFolder(folder));
                }
            }
        });
        view.on_scan_music_folders({
            let inner = Rc::clone(self);
            move || inner.send(Command::ScanMusicFolders)
        });
        view.on_set_less_motion({
            let inner = Rc::clone(self);
            move |less| {
                inner.send(Command::SetUiSetting {
                    key: keys::MOTION.into(),
                    value: if less { "reduced" } else { "" }.into(),
                });
            }
        });
        view.on_set_theme({
            let inner = Rc::clone(self);
            move |theme| {
                inner.send(Command::SetUiSetting {
                    key: keys::THEME.into(),
                    value: match theme {
                        1 => "dark",
                        2 => "light",
                        _ => "",
                    }
                    .into(),
                });
            }
        });
    }
}

/// A work a plugin contains, for its details.
fn work_of(work: &softaux_playback_core::state::Work) -> ui::PluginWork {
    ui::PluginWork {
        title: plain(format!("{} {}", work.name, work.version).trim(), NAME_CHARS).into(),
        licence: plain(&work.licence, NAME_CHARS).into(),
        authors: plain(&work.authors.join(", "), TEXT_CHARS).into(),
        source: plain(&work.source, TEXT_CHARS).into(),
        notice: licence_text(&work.notice).into(),
    }
}

/// A licence's text for showing: its lines kept, control characters out,
/// and cut to a length.
fn licence_text(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(|line| plain(line, usize::MAX)).collect();
    lines.join("\n").chars().take(LICENCE_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // nornheim: SOFT-34/AC4
    #[test]
    fn time_below_ten_milliseconds_is_given_to_the_microsecond() {
        assert_eq!(time_text(Duration::from_micros(125)), "0.125 ms");
    }

    // nornheim: SOFT-34/AC4
    #[test]
    fn time_of_tens_of_milliseconds_is_given_to_a_tenth() {
        assert_eq!(time_text(Duration::from_micros(16_660)), "16.7 ms");
    }

    // nornheim: SOFT-34/AC4
    #[test]
    fn time_of_a_second_or_more_is_given_in_seconds() {
        assert_eq!(time_text(Duration::from_millis(2500)), "2.50 s");
    }

    // nornheim: SOFT-34/AC4
    #[test]
    fn memory_of_a_mebibyte_or_more_is_given_in_mebibytes() {
        assert_eq!(memory_text(3 * 1024 * 1024 / 2), "1.5 MiB");
    }

    // nornheim: SOFT-34/AC4
    #[test]
    fn memory_below_a_mebibyte_is_given_in_kibibytes() {
        assert_eq!(memory_text(65_536), "64 KiB");
    }

    // nornheim: SOFT-34
    #[test]
    fn licence_text_keeps_its_lines_and_drops_control_characters() {
        assert_eq!(
            licence_text("MIT\u{7} License\n\nPermission"),
            "MIT License\n\nPermission"
        );
    }
}
