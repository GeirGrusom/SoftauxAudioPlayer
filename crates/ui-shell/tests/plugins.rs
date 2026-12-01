//! The plugins view, a plugin's details, and the settings view.

mod common;

use std::path::PathBuf;
use std::time::Duration;

use slint::{ComponentHandle, Model};
use softaux_playback_core::core::{Command, PluginCommand};
use softaux_playback_core::state::{
    AudioSettings, ChainSlot, Change, DecoderConfig, Origin, OutputDevice, PluginInfo, PluginKind,
    Plugins, RejectedPackage, ReplayGainMode, Settings, SlotId, SlotStatus, State, Visualizer,
};
use softaux_ui_shell::shell::{DETAILS_INTERVAL, Dialog, DialogResult, PluginDiagnostics};
use softaux_ui_shell::ui;

use common::{Rig, playing, showing};

fn plugin(id: &str, name: &str, kind: PluginKind, origin: Origin) -> PluginInfo {
    PluginInfo {
        id: id.into(),
        name: name.into(),
        version: "1.2.0".into(),
        kind,
        origin,
        author: Some("Ada".into()),
        description: Some("What it does.".into()),
        license: Some("\nMIT License\n\nPermission is hereby granted".into()),
        params: Vec::new(),
        presets: Vec::new(),
        extensions: Vec::new(),
        media_types: Vec::new(),
    }
}

fn decoder(plugin: &str, enabled: bool) -> DecoderConfig {
    DecoderConfig {
        plugin: plugin.into(),
        enabled,
        params: Vec::new(),
    }
}

fn slot(id: u64, plugin: &str, status: SlotStatus) -> ChainSlot {
    ChainSlot {
        id: SlotId(id),
        plugin: plugin.into(),
        version: "1.2.0".into(),
        params: Vec::new(),
        bypassed: false,
        status,
    }
}

/// Two decoders, of which the listener prefers the installed one to the
/// bundled one and has disabled the bundled one; two effects, one in the
/// chain and one switched off; two visualizers, one of them drawing; and a
/// package that could not be loaded.
fn with_plugins() -> State {
    State {
        plugins: Plugins {
            installed: vec![
                plugin("scope", "Scope", PluginKind::Visualizer, Origin::Installed),
                plugin("flac", "FLAC", PluginKind::Decoder, Origin::Bundled),
                plugin("reverb", "Reverb", PluginKind::Dsp, Origin::Installed),
                plugin("bars", "Bars", PluginKind::Visualizer, Origin::Installed),
                plugin("eq", "Equalizer", PluginKind::Dsp, Origin::Installed),
                plugin(
                    "ffmpeg",
                    "Many formats",
                    PluginKind::Decoder,
                    Origin::Installed,
                ),
                plugin("gain", "Gain", PluginKind::Dsp, Origin::Installed),
            ],
            rejected: vec![RejectedPackage {
                path: PathBuf::from("/plugins/broken.softaux-plugin"),
                reason: "the package has no manifest".into(),
            }],
        },
        decoders: vec![decoder("ffmpeg", true), decoder("flac", false)],
        chain: vec![
            slot(1, "eq", SlotStatus::Active),
            slot(2, "reverb", SlotStatus::SwitchedOff("it trapped".into())),
        ],
        visualizer: Visualizer {
            selected: Some("scope".into()),
            shown: true,
            settings: Vec::new(),
        },
        ..playing()
    }
}

fn view(rig: &Rig) -> ui::PluginsView<'_> {
    rig.shell.window().global::<ui::PluginsView>()
}

fn rows(rig: &Rig) -> Vec<ui::PluginRow> {
    view(rig).get_plugins().iter().collect()
}

fn row(rig: &Rig, name: &str) -> ui::PluginRow {
    rows(rig)
        .into_iter()
        .find(|row| row.name == name)
        .unwrap_or_else(|| panic!("no plugin is listed as {name}"))
}

/// A shell showing the plugins pane.
fn listing() -> Rig {
    let rig = showing(with_plugins());
    rig.activate("Plugins");
    rig
}

fn plugin_commands(rig: &Rig) -> Vec<PluginCommand> {
    rig.commands()
        .into_iter()
        .filter_map(|command| match command {
            Command::Plugin(command) => Some(command),
            _ => None,
        })
        .collect()
}

// The list

// nornheim: SOFT-34/AC1
#[test]
fn plugins_are_listed_by_kind_with_decoders_in_order_of_preference_and_the_rest_by_name() {
    let rig = listing();

    let names: Vec<String> = rows(&rig).iter().map(|row| row.name.to_string()).collect();
    assert_eq!(
        names,
        [
            "Many formats",
            "FLAC",
            "Equalizer",
            "Gain",
            "Reverb",
            "Bars",
            "Scope"
        ]
    );
}

// nornheim: SOFT-34/AC1
#[test]
fn first_plugin_of_each_kind_has_the_kinds_heading_above_it() {
    let rig = listing();

    let headed: Vec<String> = rows(&rig)
        .iter()
        .filter(|row| row.first_of_type)
        .map(|row| row.name.to_string())
        .collect();
    assert_eq!(headed, ["Many formats", "Equalizer", "Bars"]);
}

// nornheim: SOFT-34/AC1
#[test]
fn plugin_is_listed_with_its_version_author_and_the_first_line_of_its_licence() {
    let rig = listing();

    let row = row(&rig, "Equalizer");
    assert_eq!(
        (
            row.version.as_str(),
            row.author.as_str(),
            row.licence.as_str()
        ),
        ("1.2.0", "Ada", "MIT License")
    );
}

// nornheim: SOFT-34/AC1
#[test]
fn decoder_the_listener_disabled_is_listed_as_disabled() {
    let rig = listing();

    assert_eq!(row(&rig, "FLAC").status, ui::PluginStatus::Disabled);
}

// nornheim: SOFT-34/AC1
#[test]
fn effect_in_the_chain_is_listed_as_in_use() {
    let rig = listing();

    assert_eq!(row(&rig, "Equalizer").status, ui::PluginStatus::InUse);
}

// nornheim: SOFT-34/AC1
#[test]
fn effect_outside_the_chain_is_listed_as_not_in_use() {
    let rig = listing();

    assert_eq!(row(&rig, "Gain").status, ui::PluginStatus::NotInUse);
}

// nornheim: SOFT-34/AC3
#[test]
fn effect_that_was_switched_off_is_listed_with_the_reason() {
    let rig = listing();

    let row = row(&rig, "Reverb");
    assert_eq!(
        (row.status, row.reason.as_str()),
        (ui::PluginStatus::SwitchedOff, "it trapped")
    );
}

// nornheim: SOFT-34/AC1
#[test]
fn visualizer_that_draws_is_listed_as_in_use() {
    let rig = listing();

    assert_eq!(row(&rig, "Scope").status, ui::PluginStatus::InUse);
}

// nornheim: SOFT-35/AC4
#[test]
fn plugin_row_reads_out_its_name_and_status() {
    let rig = listing();

    assert_eq!(
        rig.control("Reverb").accessible_value().as_deref(),
        Some("Switched off: it trapped")
    );
}

// nornheim: SOFT-34/AC3
#[test]
fn package_that_could_not_be_loaded_is_listed_by_file_name_with_the_reason() {
    let rig = listing();

    let rejected: Vec<(String, String)> = view(&rig)
        .get_rejected()
        .iter()
        .map(|row| (row.file.to_string(), row.reason.to_string()))
        .collect();
    assert_eq!(
        rejected,
        [(
            "broken.softaux-plugin".to_owned(),
            "the package has no manifest".to_owned()
        )]
    );
}

// Managing plugins

// nornheim: SOFT-34/AC2
#[test]
fn install_button_asks_for_a_plugin_package() {
    let rig = listing();

    rig.activate("Install a plugin from a file");

    assert_eq!(*rig.dialogs.borrow(), [Dialog::OpenPlugin]);
}

// nornheim: SOFT-34/AC2
#[test]
fn package_chosen_in_the_dialog_is_installed() {
    let rig = listing();

    rig.shell.dialog_result(DialogResult::Plugin(
        "/downloads/echo.softaux-plugin".into(),
    ));

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::Install(
            "/downloads/echo.softaux-plugin".into()
        )]
    );
}

// nornheim: SOFT-34/AC2
#[test]
fn remove_button_removes_its_plugin() {
    let rig = listing();

    rig.activate("Remove Gain");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::Remove("gain".into())]
    );
}

// nornheim: SOFT-34
#[test]
fn plugins_that_came_with_the_player_are_the_ones_listed_as_bundled() {
    let rig = listing();

    let bundled: Vec<String> = rows(&rig)
        .iter()
        .filter(|row| row.bundled)
        .map(|row| row.name.to_string())
        .collect();
    assert_eq!(bundled, ["FLAC"]);
}

// nornheim: SOFT-34/AC2
#[test]
fn disable_button_disables_its_decoder() {
    let rig = listing();

    rig.activate("Disable Many formats");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::SetDecoderEnabled {
            plugin: "ffmpeg".into(),
            enabled: false
        }]
    );
}

// nornheim: SOFT-34/AC2
#[test]
fn enable_button_enables_a_bundled_decoder_that_was_disabled() {
    let rig = listing();

    rig.activate("Enable FLAC");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::SetDecoderEnabled {
            plugin: "flac".into(),
            enabled: true
        }]
    );
}

// nornheim: SOFT-34/AC2
#[test]
fn prefer_button_puts_its_decoder_first() {
    let rig = listing();

    rig.activate("Prefer FLAC");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::SetDecoderPreference(vec!["flac".into()])]
    );
}

// A decoder's settings

/// The plugins of [`with_plugins`], with a setting on the bundled decoder.
fn with_decoder_settings() -> Rig {
    let mut state = with_plugins();
    let flac = state
        .plugins
        .installed
        .iter_mut()
        .find(|plugin| plugin.id == "flac")
        .unwrap();
    flac.params = vec![softaux_playback_core::state::Param {
        id: "dither".into(),
        name: "Dither".into(),
        unit: None,
        kind: softaux_playback_core::state::ParamKind::Bool { default: false },
    }];
    let rig = showing(state);
    rig.activate("Plugins");
    rig
}

fn panel(rig: &Rig) -> ui::Panel<'_> {
    rig.shell.window().global::<ui::Panel>()
}

// nornheim: SOFT-32
#[test]
fn settings_button_of_a_decoder_shows_its_panel() {
    let rig = with_decoder_settings();

    rig.activate("Settings of FLAC");

    assert_eq!(panel(&rig).get_title(), "FLAC");
}

// nornheim: SOFT-32
#[test]
fn decoders_panel_says_that_changes_are_heard_from_the_next_file() {
    let rig = with_decoder_settings();

    rig.activate("Settings of FLAC");

    assert_eq!(
        rig.control("When changes apply")
            .accessible_value()
            .as_deref(),
        Some("Changes are heard from the next file that is opened.")
    );
}

// nornheim: SOFT-32
#[test]
fn switch_in_a_decoders_panel_sets_the_decoders_parameter() {
    let rig = with_decoder_settings();
    rig.activate("Settings of FLAC");

    rig.activate("Dither");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::SetParam {
            target: softaux_playback_core::core::Target::Decoder("flac".into()),
            param: "dither".into(),
            value: softaux_playback_core::state::ParamValue::Toggle(true),
        }]
    );
}

// nornheim: SOFT-32
#[test]
fn decoders_with_settings_are_the_ones_listed_as_having_them() {
    let rig = with_decoder_settings();

    let with_settings: Vec<String> = rows(&rig)
        .iter()
        .filter(|row| row.has_settings)
        .map(|row| row.name.to_string())
        .collect();
    assert_eq!(with_settings, ["FLAC"]);
}

// A stretcher

/// An effect and a stretcher with a setting, the stretcher in use.
fn with_a_stretcher() -> Rig {
    let mut state = State {
        plugins: Plugins {
            installed: vec![plugin(
                "eq",
                "Equalizer",
                PluginKind::Dsp,
                Origin::Installed,
            )],
            rejected: Vec::new(),
        },
        ..playing()
    };
    let mut stretcher = plugin(
        "stretch",
        "Time stretcher",
        PluginKind::Stretcher,
        Origin::Bundled,
    );
    stretcher.params = vec![softaux_playback_core::state::Param {
        id: "sharp".into(),
        name: "Sharp transients".into(),
        unit: None,
        kind: softaux_playback_core::state::ParamKind::Bool { default: false },
    }];
    state.plugins.installed.push(stretcher);
    state.rate.stretcher = Some("stretch".into());
    let rig = showing(state);
    rig.activate("Plugins");
    rig
}

// nornheim: SOFT-67/AC7
#[test]
fn stretcher_is_listed_among_the_effects_by_name() {
    let rig = with_a_stretcher();

    let effects: Vec<String> = rows(&rig)
        .iter()
        .filter(|row| row.r#type == ui::PluginType::Effect)
        .map(|row| row.name.to_string())
        .collect();
    assert_eq!(effects, ["Equalizer", "Time stretcher"]);
}

// nornheim: SOFT-67/AC7
#[test]
fn stretcher_after_an_effect_is_under_the_same_heading() {
    let rig = with_a_stretcher();

    let headed: Vec<String> = rows(&rig)
        .iter()
        .filter(|row| row.first_of_type)
        .map(|row| row.name.to_string())
        .collect();
    assert_eq!(headed, ["Equalizer"]);
}

// nornheim: SOFT-67/AC7
#[test]
fn stretcher_that_is_used_is_listed_as_in_use() {
    let rig = with_a_stretcher();

    assert_eq!(row(&rig, "Time stretcher").status, ui::PluginStatus::InUse);
}

// nornheim: SOFT-67/AC7
#[test]
fn settings_button_of_a_stretcher_shows_its_panel() {
    let rig = with_a_stretcher();

    rig.activate("Settings of Time stretcher");

    assert_eq!(panel(&rig).get_title(), "Time stretcher");
}

// nornheim: SOFT-67/AC7
#[test]
fn switch_in_a_stretchers_panel_sets_the_stretchers_parameter() {
    let rig = with_a_stretcher();
    rig.activate("Settings of Time stretcher");

    rig.activate("Sharp transients");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::SetParam {
            target: softaux_playback_core::core::Target::Stretcher("stretch".into()),
            param: "sharp".into(),
            value: softaux_playback_core::state::ParamValue::Toggle(true),
        }]
    );
}

// Plugin details

fn figures() -> PluginDiagnostics {
    PluginDiagnostics {
        calls: 1200,
        average: Duration::from_micros(125),
        worst: Duration::from_micros(2400),
        memory_bytes: 3 * 1024 * 1024,
        overruns: 2,
        invalid_frames: 7,
        failure: Some("the plugin trapped: unreachable".into()),
        log: vec![
            ("info".into(), "ready".into()),
            ("warning".into(), "the room is very large".into()),
        ],
        dropped_log_lines: 4,
    }
}

/// A shell with the details of the reverb open, which has run.
fn with_details() -> Rig {
    let rig = listing();
    rig.diagnostics
        .borrow_mut()
        .insert("reverb".into(), figures());
    rig.activate("Details of Reverb");
    rig
}

// nornheim: SOFT-34/AC4
#[test]
fn details_show_the_plugins_time_per_call_memory_overruns_and_frames_that_were_not_valid() {
    let rig = with_details();

    let details = view(&rig).get_details();
    assert_eq!(
        (
            details.calls.as_str(),
            details.average.as_str(),
            details.worst.as_str(),
            details.memory.as_str(),
            details.overruns.as_str(),
            details.invalid_frames.as_str()
        ),
        ("1200", "0.125 ms", "2.400 ms", "3.0 MiB", "2", "7")
    );
}

// nornheim: SOFT-34/AC4
#[test]
fn details_show_the_plugins_last_failure() {
    let rig = with_details();

    assert_eq!(
        rig.control("Last failure").accessible_value().as_deref(),
        Some("the plugin trapped: unreachable")
    );
}

// nornheim: SOFT-34/AC4
#[test]
fn details_list_the_plugins_log_lines_with_their_levels() {
    let rig = with_details();

    let lines: Vec<(String, String)> = view(&rig)
        .get_log()
        .iter()
        .map(|line| (line.level.to_string(), line.text.to_string()))
        .collect();
    assert_eq!(
        lines,
        [
            ("info".to_owned(), "ready".to_owned()),
            ("warning".to_owned(), "the room is very large".to_owned())
        ]
    );
}

// nornheim: SOFT-34
#[test]
fn details_show_the_whole_licence_that_came_with_the_plugin() {
    let rig = with_details();

    assert_eq!(
        view(&rig).get_details().licence,
        "\nMIT License\n\nPermission is hereby granted"
    );
}

// nornheim: SOFT-34
#[test]
fn details_of_a_plugin_that_has_not_run_say_so() {
    let rig = listing();

    rig.activate("Details of Gain");

    let details = view(&rig).get_details();
    assert_eq!(
        (view(&rig).get_details_open(), details.has_run),
        (true, false)
    );
}

// nornheim: SOFT-34/AC4
#[test]
fn open_details_show_the_figures_as_they_are_a_second_later() {
    let rig = with_details();
    rig.diagnostics.borrow_mut().insert(
        "reverb".into(),
        PluginDiagnostics {
            calls: 1300,
            ..figures()
        },
    );

    i_slint_backend_testing::mock_elapsed_time(DETAILS_INTERVAL + Duration::from_millis(10));

    assert_eq!(view(&rig).get_details().calls, "1300");
}

// nornheim: SOFT-34/AC4
#[test]
fn details_that_were_closed_keep_the_figures_they_had_when_closed() {
    let rig = with_details();
    rig.activate("Close plugin details");
    rig.diagnostics.borrow_mut().insert(
        "reverb".into(),
        PluginDiagnostics {
            calls: 1300,
            ..figures()
        },
    );

    i_slint_backend_testing::mock_elapsed_time(DETAILS_INTERVAL * 3);

    assert_eq!(view(&rig).get_details().calls, "1200");
}

// nornheim: SOFT-34
#[test]
fn details_of_a_plugin_that_is_removed_are_closed() {
    let rig = with_details();
    let mut plugins = with_plugins().plugins;
    plugins.installed.retain(|plugin| plugin.id != "reverb");

    rig.shell.apply(&Change::Plugins(plugins));

    assert!(!view(&rig).get_details_open());
}

// Settings

fn with_devices() -> State {
    State {
        devices: vec![
            OutputDevice {
                id: "speakers".into(),
                name: "Speakers".into(),
                is_default: true,
            },
            OutputDevice {
                id: "headphones".into(),
                name: "Headphones".into(),
                is_default: false,
            },
        ],
        audio: AudioSettings {
            device: Some("headphones".into()),
            buffer_ms: 200,
            replay_gain: ReplayGainMode::Track,
            preamp_db: -3.0,
        },
        settings: Settings {
            ui: vec![("theme".into(), "light".into())],
        },
        ..playing()
    }
}

fn settings(rig: &Rig) -> ui::SettingsView<'_> {
    rig.shell.window().global::<ui::SettingsView>()
}

fn audio_set(rig: &Rig) -> Vec<AudioSettings> {
    rig.commands()
        .into_iter()
        .filter_map(|command| match command {
            Command::SetAudio(audio) => Some(audio),
            _ => None,
        })
        .collect()
}

// nornheim: SOFT-34/AC5
#[test]
fn output_devices_are_offered_after_the_systems_default() {
    let rig = showing(with_devices());

    let offered: Vec<String> = settings(&rig)
        .get_devices()
        .iter()
        .map(|name| name.to_string())
        .collect();
    assert_eq!(offered, ["System default", "Speakers", "Headphones"]);
}

// nornheim: SOFT-34/AC5
#[test]
fn settings_show_the_device_buffer_replay_gain_and_colours_that_are_set() {
    let rig = showing(with_devices());

    let view = settings(&rig);
    assert_eq!(
        (
            view.get_device(),
            view.get_buffer_ms(),
            view.get_replay_gain(),
            view.get_preamp_db(),
            view.get_theme()
        ),
        (2, 200, 1, -3.0, 2)
    );
}

// nornheim: SOFT-34/AC5
#[test]
fn choosing_a_device_sets_it_by_its_id() {
    let rig = showing(with_devices());

    settings(&rig).invoke_choose_device(1);

    assert_eq!(
        audio_set(&rig),
        [AudioSettings {
            device: Some("speakers".into()),
            ..with_devices().audio
        }]
    );
}

// nornheim: SOFT-34/AC5
#[test]
fn choosing_the_systems_default_sets_no_device() {
    let rig = showing(with_devices());

    settings(&rig).invoke_choose_device(0);

    assert_eq!(
        audio_set(&rig),
        [AudioSettings {
            device: None,
            ..with_devices().audio
        }]
    );
}

// nornheim: SOFT-34/AC5
#[test]
fn buffer_length_let_go_of_is_set_in_milliseconds() {
    let rig = showing(with_devices());

    settings(&rig).invoke_set_buffer(350);

    assert_eq!(
        audio_set(&rig),
        [AudioSettings {
            buffer_ms: 350,
            ..with_devices().audio
        }]
    );
}

// nornheim: SOFT-34/AC5
#[test]
fn choosing_album_loudness_sets_replay_gain_to_album() {
    let rig = showing(with_devices());

    settings(&rig).invoke_set_replay_gain(2);

    assert_eq!(
        audio_set(&rig),
        [AudioSettings {
            replay_gain: ReplayGainMode::Album,
            ..with_devices().audio
        }]
    );
}

// nornheim: SOFT-34/AC5
#[test]
fn moving_the_pre_amplification_sets_it_in_decibels() {
    let rig = showing(with_devices());

    settings(&rig).invoke_set_preamp(4.5);

    assert_eq!(
        audio_set(&rig),
        [AudioSettings {
            preamp_db: 4.5,
            ..with_devices().audio
        }]
    );
}

// nornheim: SOFT-34/AC5
#[test]
fn choosing_dark_colours_has_playback_core_keep_them() {
    let rig = showing(with_devices());

    settings(&rig).invoke_set_theme(1);

    assert_eq!(
        rig.commands(),
        [Command::SetUiSetting {
            key: "theme".into(),
            value: "dark".into()
        }]
    );
}

// nornheim: SOFT-34/AC5
#[test]
fn opening_the_settings_asks_for_the_output_devices_to_be_looked_for() {
    let rig = showing(with_devices());

    rig.activate("Settings");

    assert!(rig.commands().contains(&Command::ListDevices));
}

// nornheim: SOFT-34/AC5
#[test]
fn refresh_button_asks_for_the_output_devices_to_be_looked_for() {
    let rig = showing(with_devices());
    rig.activate("Settings");
    let before = rig.commands().len();

    rig.activate("Look for output devices again");

    assert_eq!(rig.commands()[before..], [Command::ListDevices]);
}

// nornheim: SOFT-34/AC5
#[test]
fn devices_reported_later_are_offered() {
    let rig = showing(playing());

    rig.shell.apply(&Change::Devices(with_devices().devices));

    assert_eq!(settings(&rig).get_devices().row_count(), 3);
}
