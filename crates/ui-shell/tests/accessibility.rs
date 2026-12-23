//! What a screen reader is told: the role of each kind of control, under
//! the label it is found by.

mod common;

use i_slint_backend_testing::AccessibleRole;
use slint::ComponentHandle;
use softaux_playback_core::state::{
    ChainSlot, Origin, Param, ParamKind, PluginInfo, PluginKind, Plugins, ReplayGainMode, Scale,
    SlotId, SlotStatus, State,
};
use softaux_ui_shell::ui;

use common::{Rig, playing, showing};

fn roles(rig: &Rig, labels: &[&str]) -> Vec<Option<AccessibleRole>> {
    labels
        .iter()
        .map(|label| rig.control(label).accessible_role())
        .collect()
}

fn param(id: &str, name: &str, kind: ParamKind) -> Param {
    Param {
        id: id.into(),
        name: name.into(),
        unit: None,
        kind,
    }
}

/// A shell showing the panel of an effect with a number, a switch and a
/// choice among its parameters.
fn with_panel() -> Rig {
    let effect = PluginInfo {
        id: "eq".into(),
        name: "Equalizer".into(),
        version: "1.0.0".into(),
        kind: PluginKind::Dsp,
        origin: Origin::Installed,
        author: None,
        description: None,
        license: None,
        works: Vec::new(),
        params: vec![
            param(
                "gain",
                "Gain",
                ParamKind::Float {
                    min: -12.0,
                    max: 12.0,
                    default: 0.0,
                    scale: Scale::Linear,
                    step: None,
                },
            ),
            param("on", "Engaged", ParamKind::Bool { default: true }),
            param(
                "shape",
                "Shape",
                ParamKind::Enum {
                    choices: vec!["bell".into(), "shelf".into()],
                    default: 0,
                },
            ),
        ],
        presets: Vec::new(),
        extensions: Vec::new(),
        media_types: Vec::new(),
    };
    let rig = showing(State {
        plugins: Plugins {
            installed: vec![effect],
            rejected: Vec::new(),
        },
        chain: vec![ChainSlot {
            id: SlotId(1),
            plugin: "eq".into(),
            version: "1.0.0".into(),
            params: Vec::new(),
            bypassed: false,
            status: SlotStatus::Active,
        }],
        ..playing()
    });
    rig.shell
        .window()
        .global::<ui::Shell>()
        .set_pane("chain".into());
    let chain = rig.shell.window().global::<ui::ChainView>();
    chain.set_selected(0);
    chain.invoke_picked(0);
    rig
}

// nornheim: SOFT-35/AC4
#[test]
fn transport_controls_that_are_pressed_are_buttons() {
    let rig = showing(playing());

    assert_eq!(
        roles(&rig, &["Previous", "Stop", "Next", "Shuffle"]),
        [Some(AccessibleRole::Button); 4]
    );
}

// nornheim: SOFT-35/AC4
#[test]
fn position_and_volume_are_sliders() {
    let rig = showing(playing());

    assert_eq!(
        roles(&rig, &["Position", "Volume"]),
        [Some(AccessibleRole::Slider); 2]
    );
}

// nornheim: SOFT-35/AC4
#[test]
fn generated_control_for_a_number_is_a_slider_named_for_its_parameter() {
    let rig = with_panel();

    assert_eq!(
        rig.control("Gain").accessible_role(),
        Some(AccessibleRole::Slider)
    );
}

// nornheim: SOFT-35/AC4
#[test]
fn generated_control_for_a_number_has_a_text_field_for_typing_the_value() {
    let rig = with_panel();

    assert_eq!(
        rig.control("Gain value").accessible_role(),
        Some(AccessibleRole::TextInput)
    );
}

// nornheim: SOFT-35/AC4
#[test]
fn generated_control_for_a_boolean_is_a_switch_named_for_its_parameter() {
    let rig = with_panel();

    assert_eq!(
        rig.control("Engaged").accessible_role(),
        Some(AccessibleRole::Switch)
    );
}

// nornheim: SOFT-35/AC4
#[test]
fn generated_control_for_a_choice_is_a_combo_box_named_for_its_parameter() {
    let rig = with_panel();

    assert_eq!(
        rig.control("Shape").accessible_role(),
        Some(AccessibleRole::Combobox)
    );
}

// nornheim: SOFT-35/AC4
#[test]
fn settings_controls_carry_the_names_shown_beside_them() {
    let rig = showing(playing());
    rig.activate("Settings");
    rig.make_tall();

    assert_eq!(
        roles(
            &rig,
            &[
                "Output device",
                "Buffer length",
                "Volume normalization",
                "Level",
                "Colours"
            ]
        ),
        [
            Some(AccessibleRole::Combobox),
            Some(AccessibleRole::Slider),
            Some(AccessibleRole::Combobox),
            Some(AccessibleRole::Slider),
            Some(AccessibleRole::Combobox)
        ]
    );
}

/// Whether the control for the level can be used with normalization as
/// `mode` has it.
fn level_is_enabled(mode: ReplayGainMode) -> Option<bool> {
    let mut state = playing();
    state.audio.replay_gain = mode;
    let rig = showing(state);
    rig.activate("Settings");
    rig.control("Level").accessible_enabled()
}

// nornheim: SOFT-117/AC3
#[test]
fn level_is_disabled_while_normalization_is_off() {
    assert_eq!(level_is_enabled(ReplayGainMode::Off), Some(false));
}

// nornheim: SOFT-117/AC3
#[test]
fn level_is_enabled_while_normalization_is_on() {
    assert_eq!(level_is_enabled(ReplayGainMode::Track), Some(true));
}

// nornheim: SOFT-144/AC1
#[test]
fn generated_control_for_a_choice_is_the_players_dropdown() {
    let rig = with_panel();

    assert_eq!(
        rig.control("Shape").type_name().as_deref(),
        Some("Dropdown")
    );
}
