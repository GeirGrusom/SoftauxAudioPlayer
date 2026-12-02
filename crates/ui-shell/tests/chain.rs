//! The effects view and the parameter panel generated from a manifest.

mod common;

use slint::{ComponentHandle, Model};
use softaux_playback_core::core::{Command, PluginCommand, Target};
use softaux_playback_core::state::{
    ChainLoad, ChainSlot, Change, Origin, Param, ParamKind, ParamValue, PluginInfo, PluginKind,
    PluginPresets, Plugins, Preset, Rate, Scale, SlotId, SlotStatus, State,
};
use softaux_ui_shell::ui;

use common::{Rig, playing, showing};

fn plugin(id: &str, name: &str, params: Vec<Param>) -> PluginInfo {
    PluginInfo {
        id: id.into(),
        name: name.into(),
        version: "1.0.0".into(),
        kind: PluginKind::Dsp,
        origin: Origin::Installed,
        author: None,
        description: None,
        license: None,
        params,
        presets: Vec::new(),
        extensions: Vec::new(),
        media_types: Vec::new(),
    }
}

fn param(id: &str, name: &str, kind: ParamKind) -> Param {
    Param {
        id: id.into(),
        name: name.into(),
        unit: None,
        kind,
    }
}

/// An equalizer with a gain in decibels, a logarithmic frequency, a switch
/// and a choice, and a preset that came with it.
fn equalizer() -> PluginInfo {
    let mut equalizer = plugin(
        "org.example.eq",
        "Equalizer",
        vec![
            Param {
                unit: Some("dB".into()),
                ..param(
                    "gain",
                    "Gain",
                    ParamKind::Float {
                        min: -12.0,
                        max: 12.0,
                        default: 0.0,
                        scale: Scale::Linear,
                        step: Some(0.5),
                    },
                )
            },
            param(
                "frequency",
                "Frequency",
                ParamKind::Float {
                    min: 20.0,
                    max: 20_000.0,
                    default: 1000.0,
                    scale: Scale::Logarithmic,
                    step: None,
                },
            ),
            param("on", "On", ParamKind::Bool { default: true }),
            param(
                "shape",
                "Shape",
                ParamKind::Enum {
                    choices: vec!["bell".into(), "shelf".into()],
                    default: 0,
                },
            ),
        ],
    );
    equalizer.presets = vec![Preset {
        name: "Warm".into(),
        values: vec![("gain".into(), ParamValue::Number(3.0))],
    }];
    equalizer
}

fn slot(id: u64, plugin: &str, status: SlotStatus, params: Vec<(&str, ParamValue)>) -> ChainSlot {
    ChainSlot {
        id: SlotId(id),
        plugin: plugin.into(),
        version: "1.0.0".into(),
        params: params
            .into_iter()
            .map(|(id, value)| (id.to_owned(), value))
            .collect(),
        bypassed: status == SlotStatus::Bypassed,
        status,
    }
}

/// A state with two effects installed and three slots: the equalizer
/// active with its gain at 6 dB, a reverb that was switched off, and a
/// slot whose plugin is not installed.
fn with_chain() -> State {
    State {
        plugins: Plugins {
            installed: vec![
                equalizer(),
                plugin("org.example.reverb", "Reverb", Vec::new()),
            ],
            rejected: Vec::new(),
        },
        chain: vec![
            slot(
                4,
                "org.example.eq",
                SlotStatus::Active,
                vec![("gain", ParamValue::Number(6.0))],
            ),
            slot(
                5,
                "org.example.reverb",
                SlotStatus::SwitchedOff("it trapped".into()),
                Vec::new(),
            ),
            slot(6, "org.example.gone", SlotStatus::Missing, Vec::new()),
        ],
        ..playing()
    }
}

fn chain(rig: &Rig) -> ui::ChainView<'_> {
    rig.shell.window().global::<ui::ChainView>()
}

fn panel(rig: &Rig) -> ui::Panel<'_> {
    rig.shell.window().global::<ui::Panel>()
}

/// A shell showing the chain, with the equalizer's slot picked.
fn with_panel() -> Rig {
    let rig = showing(with_chain());
    rig.shell
        .window()
        .global::<ui::Shell>()
        .set_pane("chain".into());
    chain(&rig).set_selected(0);
    chain(&rig).invoke_picked(0);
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

fn set_param(param: &str, value: ParamValue) -> PluginCommand {
    PluginCommand::SetParam {
        target: Target::Slot(SlotId(4)),
        param: param.into(),
        value,
    }
}

// The chain

// nornheim: SOFT-32/AC6
#[test]
fn slots_are_shown_in_order_by_their_plugins_names() {
    let rig = showing(with_chain());

    let names: Vec<String> = chain(&rig)
        .get_slots()
        .iter()
        .map(|row| row.name.to_string())
        .collect();
    assert_eq!(names, ["Equalizer", "Reverb", "org.example.gone"]);
}

// nornheim: SOFT-32/AC6
#[test]
fn slots_are_shown_with_what_each_is_doing() {
    let rig = showing(with_chain());

    let states: Vec<ui::SlotState> = chain(&rig)
        .get_slots()
        .iter()
        .map(|row| row.state)
        .collect();
    assert_eq!(
        states,
        [
            ui::SlotState::Active,
            ui::SlotState::SwitchedOff,
            ui::SlotState::Missing
        ]
    );
}

// nornheim: SOFT-32/AC6
#[test]
fn switched_off_slot_is_shown_with_the_reason() {
    let rig = showing(with_chain());

    assert_eq!(
        chain(&rig).get_slots().row_data(1).unwrap().reason,
        "it trapped"
    );
}

// nornheim: SOFT-32/AC6
#[test]
fn slot_taking_the_most_time_is_shown_with_its_share() {
    let rig = showing(with_chain());

    rig.shell.apply(&Change::ChainLoad(ChainLoad {
        total: 0.31,
        slowest: Some((SlotId(4), 0.24)),
    }));

    let loads: Vec<String> = chain(&rig)
        .get_slots()
        .iter()
        .map(|row| row.load.to_string())
        .collect();
    assert_eq!(
        (loads, chain(&rig).get_load().to_string()),
        (
            vec!["24%".to_owned(), String::new(), String::new()],
            "31%".to_owned()
        )
    );
}

// nornheim: SOFT-32/AC6
#[test]
fn installed_effects_are_offered_for_adding() {
    let rig = showing(with_chain());

    let offered: Vec<String> = chain(&rig)
        .get_available()
        .iter()
        .map(|name| name.to_string())
        .collect();
    assert_eq!(offered, ["Equalizer", "Reverb"]);
}

// nornheim: SOFT-32/AC6
#[test]
fn adding_an_offered_effect_adds_a_slot_for_its_plugin() {
    let rig = showing(with_chain());

    chain(&rig).invoke_add(1);

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::AddSlot {
            plugin: "org.example.reverb".into(),
            at: None
        }]
    );
}

// nornheim: SOFT-32/AC6
#[test]
fn remove_button_removes_the_slot_picked() {
    let rig = with_panel();

    rig.activate("Remove effect");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::RemoveSlot(SlotId(4))]
    );
}

// nornheim: SOFT-32/AC6
#[test]
fn later_button_moves_the_slot_picked_one_place_on() {
    let rig = with_panel();

    rig.activate("Move effect later");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::MoveSlot {
            slot: SlotId(4),
            to: 1
        }]
    );
}

// nornheim: SOFT-32/AC6
#[test]
fn bypass_button_bypasses_its_slot() {
    let rig = with_panel();

    rig.activate("Bypass Equalizer");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::SetBypassed {
            slot: SlotId(4),
            bypassed: true
        }]
    );
}

// nornheim: SOFT-32/AC6
#[test]
fn try_again_button_enables_a_switched_off_slot() {
    let rig = with_panel();

    rig.activate("Try Reverb again");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::EnableSlot(SlotId(5))]
    );
}

// The panel

fn controls(rig: &Rig) -> Vec<ui::ControlRow> {
    panel(rig).get_controls().iter().collect()
}

// nornheim: SOFT-32/AC1
#[test]
fn panel_of_the_slot_picked_has_a_control_for_each_parameter_in_the_manifest() {
    let rig = with_panel();

    let outline: Vec<(String, ui::ControlType)> = controls(&rig)
        .into_iter()
        .map(|control| (control.name.to_string(), control.r#type))
        .collect();
    assert_eq!(
        outline,
        [
            ("Gain".to_owned(), ui::ControlType::Number),
            ("Frequency".to_owned(), ui::ControlType::Number),
            ("On".to_owned(), ui::ControlType::Toggle),
            ("Shape".to_owned(), ui::ControlType::Choice),
        ]
    );
}

// nornheim: SOFT-32/AC1
#[test]
fn panel_is_titled_with_the_plugins_name() {
    let rig = with_panel();

    assert_eq!(panel(&rig).get_title(), "Equalizer");
}

// nornheim: SOFT-32/AC2
#[test]
fn control_shows_the_value_reported_for_its_parameter_with_its_unit() {
    let rig = with_panel();

    let gain = &controls(&rig)[0];
    assert_eq!(
        (gain.text.as_str(), gain.unit.as_str(), gain.position),
        ("6.0", "dB", 0.75)
    );
}

// nornheim: SOFT-32/AC5
#[test]
fn dragging_a_slider_sends_the_value_at_the_place_it_is_dragged_to() {
    let rig = with_panel();

    // A quarter of the way along a range from -12 to 12.
    panel(&rig).invoke_moved(0, 0.25);

    assert_eq!(
        plugin_commands(&rig),
        [set_param("gain", ParamValue::Number(-6.0))]
    );
}

// nornheim: SOFT-32/AC5
#[test]
fn every_move_of_a_dragged_slider_sends_a_value() {
    let rig = with_panel();

    for position in [0.5, 0.52, 0.54, 0.56] {
        panel(&rig).invoke_moved(0, position);
    }

    assert_eq!(plugin_commands(&rig).len(), 4);
}

// nornheim: SOFT-32/AC5
#[test]
fn slider_shows_the_value_that_comes_back_brought_into_range() {
    let rig = with_panel();
    panel(&rig).invoke_moved(0, 1.0);

    // Playback Core reports the value it kept.
    let mut state = with_chain();
    state.chain[0].params = vec![("gain".into(), ParamValue::Number(12.0))];
    rig.shell.apply(&Change::Chain(state.chain));

    assert_eq!(
        (controls(&rig)[0].text.as_str(), controls(&rig)[0].position),
        ("12.0", 1.0)
    );
}

// nornheim: SOFT-32/AC2
#[test]
fn stepping_a_slider_by_keyboard_sends_the_next_step_of_the_manifest() {
    let rig = with_panel();

    rig.control("Gain").invoke_accessible_increment_action();

    assert_eq!(
        plugin_commands(&rig),
        [set_param("gain", ParamValue::Number(6.5))]
    );
}

// nornheim: SOFT-32/AC2
#[test]
fn slider_on_a_logarithmic_scale_sends_the_geometric_middle_from_halfway() {
    let rig = with_panel();

    panel(&rig).invoke_moved(1, 0.5);

    let sent = plugin_commands(&rig);
    assert!(
        matches!(
            sent.as_slice(),
            [PluginCommand::SetParam { param, value: ParamValue::Number(value), .. }]
                if param == "frequency" && (*value - 632.4555).abs() < 0.01
        ),
        "what was sent: {sent:?}"
    );
}

// nornheim: SOFT-32/AC2
#[test]
fn typed_value_is_sent_as_a_number() {
    let rig = with_panel();

    panel(&rig).invoke_typed(0, "-3,5 dB".into());

    assert_eq!(
        plugin_commands(&rig),
        [set_param("gain", ParamValue::Number(-3.5))]
    );
}

// nornheim: SOFT-32/AC2
#[test]
fn switch_sends_the_state_it_is_flipped_to() {
    let rig = with_panel();

    rig.activate("On");

    assert_eq!(
        plugin_commands(&rig),
        [set_param("on", ParamValue::Toggle(false))]
    );
}

// nornheim: SOFT-32/AC2
#[test]
fn choice_sends_the_place_of_the_choice_chosen() {
    let rig = with_panel();

    panel(&rig).invoke_chosen(3, 1);

    assert_eq!(
        plugin_commands(&rig),
        [set_param("shape", ParamValue::Choice(1))]
    );
}

// nornheim: SOFT-32/AC4
#[test]
fn reset_of_one_control_sends_its_parameters_default() {
    let rig = with_panel();

    rig.activate("Reset Gain");

    assert_eq!(
        plugin_commands(&rig),
        [set_param("gain", ParamValue::Number(0.0))]
    );
}

// nornheim: SOFT-32/AC4
#[test]
fn reset_all_sends_the_default_of_every_parameter() {
    let rig = with_panel();

    rig.activate("Reset all settings");

    assert_eq!(
        plugin_commands(&rig),
        [
            set_param("gain", ParamValue::Number(0.0)),
            set_param("frequency", ParamValue::Number(1000.0)),
            set_param("on", ParamValue::Toggle(true)),
            set_param("shape", ParamValue::Choice(0)),
        ]
    );
}

// nornheim: SOFT-32
#[test]
fn slot_whose_plugin_is_not_installed_has_no_panel() {
    let rig = with_panel();

    chain(&rig).invoke_picked(2);

    assert_eq!(panel(&rig).get_title(), "");
}

// Presets

fn with_presets() -> Rig {
    let mut state = with_chain();
    state.presets = vec![PluginPresets {
        plugin: "org.example.eq".into(),
        presets: vec![Preset {
            name: "Mine".into(),
            values: Vec::new(),
        }],
    }];
    let rig = showing(state);
    chain(&rig).set_selected(0);
    chain(&rig).invoke_picked(0);
    rig
}

// nornheim: SOFT-32/AC4
#[test]
fn panel_lists_the_listeners_presets_and_the_ones_that_came_with_the_plugin() {
    let rig = with_presets();

    let presets: Vec<(String, bool)> = panel(&rig)
        .get_presets()
        .iter()
        .map(|preset| (preset.name.to_string(), preset.shipped))
        .collect();
    assert_eq!(
        presets,
        [("Mine".to_owned(), false), ("Warm".to_owned(), true)]
    );
}

// nornheim: SOFT-32/AC4
#[test]
fn applying_a_preset_asks_for_it_by_name() {
    let rig = with_presets();

    panel(&rig).invoke_apply_preset(1);

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::ApplyPreset {
            target: Target::Slot(SlotId(4)),
            name: "Warm".into()
        }]
    );
}

// nornheim: SOFT-32/AC4
#[test]
fn saving_a_preset_keeps_the_panels_values_under_the_name_typed() {
    let rig = with_presets();

    panel(&rig).invoke_save_preset(" Evening ".into());

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::SavePreset {
            target: Target::Slot(SlotId(4)),
            name: "Evening".into()
        }]
    );
}

// nornheim: SOFT-32/AC4
#[test]
fn deleting_one_of_the_listeners_presets_asks_for_it_by_plugin_and_name() {
    let rig = with_presets();

    panel(&rig).invoke_delete_preset(0);

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::DeletePreset {
            plugin: "org.example.eq".into(),
            name: "Mine".into()
        }]
    );
}

// Text from plugins

// nornheim: SOFT-32/AC7
#[test]
fn plugin_name_with_control_characters_and_great_length_is_shown_plain_and_cut() {
    let mut state = with_chain();
    state.plugins.installed[0].name = format!("EQ\u{7}\n{}", "!".repeat(300));

    let rig = showing(state);

    let name = chain(&rig).get_slots().row_data(0).unwrap().name;
    assert_eq!((name.chars().count(), &name.as_str()[..3]), (64, "EQ!"));
}

// The stretcher: an effect that is always first.

const STRETCHER: &str = "org.example.tempo";

/// A stretcher with a switch of its own.
fn stretcher() -> PluginInfo {
    PluginInfo {
        kind: PluginKind::Stretcher,
        ..plugin(
            STRETCHER,
            "Tempo and pitch",
            vec![param("sharp", "Sharp", ParamKind::Bool { default: false })],
        )
    }
}

/// The state of [`with_chain`] with a stretcher installed as well, which
/// has not been added.
fn with_a_stretcher_installed() -> State {
    let mut state = with_chain();
    state.plugins.installed.push(stretcher());
    state
}

/// The same with the stretcher added, at one and a half times the tempo
/// and three semitones down.
fn with_a_stretcher_added() -> State {
    State {
        rate: Rate {
            tempo: 1.5,
            pitch: -3,
            stretcher: Some(STRETCHER.into()),
            chosen: Some(STRETCHER.into()),
            ..Rate::default()
        },
        ..with_a_stretcher_installed()
    }
}

/// A shell showing the effects with the stretcher added, and this row
/// picked.
fn with_row_picked(row: i32) -> Rig {
    let rig = showing(with_a_stretcher_added());
    rig.shell
        .window()
        .global::<ui::Shell>()
        .set_pane("chain".into());
    chain(&rig).set_selected(row);
    chain(&rig).invoke_picked(row);
    rig
}

fn offered(rig: &Rig) -> Vec<String> {
    chain(rig)
        .get_available()
        .iter()
        .map(|name| name.to_string())
        .collect()
}

// nornheim: SOFT-71/AC1
#[test]
fn stretcher_installed_is_offered_for_adding_with_the_effects_while_none_is_added() {
    let rig = showing(with_a_stretcher_installed());

    assert_eq!(offered(&rig), ["Equalizer", "Reverb", "Tempo and pitch"]);
}

// nornheim: SOFT-71/AC2
#[test]
fn adding_an_offered_stretcher_takes_it_into_use() {
    let rig = showing(with_a_stretcher_installed());

    chain(&rig).invoke_add(2);

    assert_eq!(
        rig.commands(),
        [Command::ChooseStretcher(Some(STRETCHER.into()))]
    );
}

// nornheim: SOFT-71/AC2
#[test]
fn stretcher_added_is_shown_first_before_the_slots() {
    let rig = showing(with_a_stretcher_added());

    let names: Vec<String> = chain(&rig)
        .get_slots()
        .iter()
        .map(|row| row.name.to_string())
        .collect();
    assert_eq!(
        names,
        ["Tempo and pitch", "Equalizer", "Reverb", "org.example.gone"]
    );
}

// nornheim: SOFT-71/AC2
#[test]
fn stretcher_added_after_the_window_opened_is_shown_first() {
    let rig = showing(with_a_stretcher_installed());

    rig.shell
        .apply(&Change::Rate(with_a_stretcher_added().rate));

    assert_eq!(
        chain(&rig).get_slots().row_data(0).unwrap().name.as_str(),
        "Tempo and pitch"
    );
}

// nornheim: SOFT-71/AC3
#[test]
fn stretchers_are_left_out_of_what_is_offered_while_one_is_added() {
    let rig = showing(with_a_stretcher_added());

    assert_eq!(offered(&rig), ["Equalizer", "Reverb"]);
}

// nornheim: SOFT-71/AC4
#[test]
fn earlier_button_is_disabled_with_the_stretchers_row_picked() {
    let rig = with_row_picked(0);

    assert_eq!(
        rig.control("Move effect earlier").accessible_enabled(),
        Some(false)
    );
}

// nornheim: SOFT-71/AC4
#[test]
fn later_button_is_disabled_with_the_stretchers_row_picked() {
    let rig = with_row_picked(0);

    assert_eq!(
        rig.control("Move effect later").accessible_enabled(),
        Some(false)
    );
}

// nornheim: SOFT-71/AC4
#[test]
fn earlier_button_is_disabled_with_the_first_slot_after_the_stretcher_picked() {
    let rig = with_row_picked(1);

    assert_eq!(
        rig.control("Move effect earlier").accessible_enabled(),
        Some(false)
    );
}

// nornheim: SOFT-71/AC4
#[test]
fn later_button_moves_a_slot_after_the_stretcher_one_place_on_among_the_slots() {
    let rig = with_row_picked(1);

    rig.activate("Move effect later");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::MoveSlot {
            slot: SlotId(4),
            to: 1
        }]
    );
}

// nornheim: SOFT-71/AC5
#[test]
fn remove_button_takes_the_stretcher_out_of_use_with_its_row_picked() {
    let rig = with_row_picked(0);

    rig.activate("Remove effect");

    assert_eq!(rig.commands(), [Command::ChooseStretcher(None)]);
}

// nornheim: SOFT-71/AC6
#[test]
fn panel_of_the_stretcher_has_tempo_and_pitch_before_the_plugins_own_parameters() {
    let rig = with_row_picked(0);

    let names: Vec<String> = controls(&rig)
        .iter()
        .map(|control| control.name.to_string())
        .collect();
    assert_eq!(names, ["Tempo", "Pitch", "Sharp"]);
}

// nornheim: SOFT-71/AC6
#[test]
fn panel_of_the_stretcher_shows_the_tempo_and_the_pitch_that_are_set() {
    let rig = with_row_picked(0);

    let shown: Vec<String> = controls(&rig)[..2]
        .iter()
        .map(|control| control.text.to_string())
        .collect();
    assert_eq!(shown, ["1.50", "-3"]);
}

// nornheim: SOFT-71/AC6
#[test]
fn dragging_the_tempo_slider_of_the_panel_sets_the_tempo() {
    let rig = with_row_picked(0);

    // All the way along a range from a half to double.
    panel(&rig).invoke_moved(0, 1.0);

    assert_eq!(rig.commands(), [Command::SetTempo(2.0)]);
}

// nornheim: SOFT-71/AC6
#[test]
fn dragging_the_pitch_slider_of_the_panel_sets_the_pitch_in_semitones() {
    let rig = with_row_picked(0);

    // Three quarters of the way along a range from -12 to 12.
    panel(&rig).invoke_moved(1, 0.75);

    assert_eq!(rig.commands(), [Command::SetPitch(6)]);
}

// nornheim: SOFT-71/AC6
#[test]
fn switch_of_the_stretchers_own_sets_that_parameter_of_the_stretcher() {
    let rig = with_row_picked(0);

    panel(&rig).invoke_toggled(2, true);

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::SetParam {
            target: Target::Stretcher(STRETCHER.into()),
            param: "sharp".into(),
            value: ParamValue::Toggle(true),
        }]
    );
}

// nornheim: SOFT-71/AC3
#[test]
fn add_button_adds_the_first_effect_left_once_the_stretcher_shown_in_the_box_is_added() {
    let rig = showing(with_a_stretcher_installed());
    rig.shell
        .window()
        .global::<ui::Shell>()
        .set_pane("chain".into());
    // The box shows the stretcher, the third of what is offered.
    chain(&rig).set_choice(2);
    rig.shell
        .apply(&Change::Rate(with_a_stretcher_added().rate));

    rig.activate("Add effect");

    assert_eq!(
        plugin_commands(&rig),
        [PluginCommand::AddSlot {
            plugin: "org.example.eq".into(),
            at: None
        }]
    );
}
