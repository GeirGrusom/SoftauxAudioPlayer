//! Tests of plugin configuration: the chain, parameters, the visualizer,
//! decoders, presets and installing.

use std::path::PathBuf;

use crate::core::{Command, PluginCommand, Target};
use crate::ports::{EngineReport, PluginReport};
use crate::state::{
    Change, Notice, Origin, Param, ParamKind, ParamValue, PluginInfo, PluginKind, Plugins, Preset,
    Scale, SlotId, SlotStatus,
};
use crate::testing::{Call, Rig, rig};

fn float(id: &str, min: f32, max: f32, default: f32) -> Param {
    Param {
        id: id.into(),
        name: id.into(),
        unit: None,
        kind: ParamKind::Float {
            min,
            max,
            default,
            scale: Scale::Linear,
            step: None,
        },
    }
}

fn int(id: &str, min: i32, max: i32, default: i32) -> Param {
    Param {
        id: id.into(),
        name: id.into(),
        unit: None,
        kind: ParamKind::Int {
            min,
            max,
            default,
            step: None,
        },
    }
}

fn plugin(id: &str, kind: PluginKind, params: Vec<Param>) -> PluginInfo {
    PluginInfo {
        id: id.into(),
        name: id.into(),
        version: "1.0.0".into(),
        kind,
        origin: Origin::Installed,
        author: None,
        description: None,
        license: None,
        works: Vec::new(),
        params,
        presets: Vec::new(),
        extensions: Vec::new(),
        media_types: Vec::new(),
    }
}

/// Two DSP plugins, two visualizers and two decoders. The gain plugin has a
/// float and an integer parameter and ships with a preset.
fn installed() -> Plugins {
    let mut gain = plugin(
        "gain",
        PluginKind::Dsp,
        vec![float("gain", 0.0, 4.0, 1.0), int("taps", 1, 8, 2)],
    );
    gain.presets = vec![Preset {
        name: "loud".into(),
        values: vec![("gain".into(), ParamValue::Number(3.0))],
    }];
    Plugins {
        installed: vec![
            gain,
            plugin("eq", PluginKind::Dsp, Vec::new()),
            plugin(
                "scope",
                PluginKind::Visualizer,
                vec![float("speed", 0.0, 10.0, 1.0)],
            ),
            plugin("bars", PluginKind::Visualizer, Vec::new()),
            plugin("flac", PluginKind::Decoder, Vec::new()),
            plugin("mp3", PluginKind::Decoder, vec![int("quality", 0, 9, 5)]),
        ],
        rejected: Vec::new(),
    }
}

fn without(plugins: &Plugins, id: &str) -> Plugins {
    let mut plugins = plugins.clone();
    plugins.installed.retain(|plugin| plugin.id != id);
    plugins
}

fn report(rig: &mut Rig, report: PluginReport) {
    rig.core.report(EngineReport::Plugin(report));
}

fn command(rig: &mut Rig, command: PluginCommand) {
    rig.core.command(Command::Plugin(command));
}

/// A core that has been told of the installed plugins.
fn rig_with_plugins() -> Rig {
    let mut rig = rig(0);
    report(&mut rig, PluginReport::Scanned(installed()));
    rig.shared.borrow_mut().calls.clear();
    rig.published();
    rig
}

fn add(rig: &mut Rig, plugin: &str) {
    command(
        rig,
        PluginCommand::AddSlot {
            plugin: plugin.into(),
            at: None,
        },
    );
}

/// Answers the request for an instance made last.
fn prepared(rig: &mut Rig, result: Result<(), &str>) {
    let (ticket, slot) = *rig.shared.borrow().prepares.last().expect("a prepare");
    report(
        rig,
        PluginReport::Prepared {
            ticket,
            slot,
            result: result.map_err(str::to_owned),
        },
    );
}

/// A core whose chain holds a gain slot (1) and an eq slot (2), both ready.
fn rig_with_chain() -> Rig {
    let mut rig = rig_with_plugins();
    add(&mut rig, "gain");
    prepared(&mut rig, Ok(()));
    add(&mut rig, "eq");
    prepared(&mut rig, Ok(()));
    rig.shared.borrow_mut().calls.clear();
    rig.published();
    rig
}

fn set_gain(rig: &mut Rig, value: ParamValue) {
    command(
        rig,
        PluginCommand::SetParam {
            target: Target::Slot(SlotId(1)),
            param: "gain".into(),
            value,
        },
    );
}

fn statuses(rig: &Rig) -> Vec<SlotStatus> {
    rig.core
        .state()
        .chain
        .iter()
        .map(|slot| slot.status.clone())
        .collect()
}

fn slot_ids(rig: &Rig) -> Vec<u64> {
    rig.core
        .state()
        .chain
        .iter()
        .map(|slot| slot.id.0)
        .collect()
}

fn gain_value(rig: &Rig) -> ParamValue {
    rig.core.state().chain[0].params[0].1
}

// Chain edits

// nornheim: SOFT-21/AC1
#[test]
fn added_slot_asks_for_an_instance_with_the_plugins_default_values() {
    let mut rig = rig_with_plugins();

    add(&mut rig, "gain");

    assert_eq!(
        rig.calls(),
        [Call::Prepare {
            slot: 1,
            plugin: "gain".into(),
            params: vec![ParamValue::Number(1.0), ParamValue::Integer(2)],
            state: None,
        }]
    );
}

// nornheim: SOFT-21/AC1
#[test]
fn added_slot_is_in_the_chain_as_being_made_ready() {
    let mut rig = rig_with_plugins();

    add(&mut rig, "gain");

    assert_eq!(statuses(&rig), [SlotStatus::Preparing]);
}

// nornheim: SOFT-21/AC1
#[test]
fn slot_whose_instance_is_ready_becomes_active() {
    let mut rig = rig_with_plugins();
    add(&mut rig, "gain");

    prepared(&mut rig, Ok(()));

    assert_eq!(statuses(&rig), [SlotStatus::Active]);
}

// nornheim: SOFT-21/AC1
#[test]
fn slot_whose_instance_is_ready_is_given_to_the_engine_as_the_whole_chain() {
    let mut rig = rig_with_plugins();
    add(&mut rig, "gain");
    prepared(&mut rig, Ok(()));
    add(&mut rig, "eq");

    prepared(&mut rig, Ok(()));

    assert_eq!(
        rig.calls().last(),
        Some(&Call::SetChain(vec![(1, false), (2, false)]))
    );
}

// nornheim: SOFT-21/AC1
#[test]
fn slot_added_at_an_index_takes_that_place_in_the_chain() {
    let mut rig = rig_with_chain();

    command(
        &mut rig,
        PluginCommand::AddSlot {
            plugin: "gain".into(),
            at: Some(0),
        },
    );

    assert_eq!(slot_ids(&rig), [3, 1, 2]);
}

// nornheim: SOFT-21
#[test]
fn adding_a_plugin_that_is_not_a_dsp_plugin_leaves_the_state_as_it_was() {
    let mut rig = rig_with_plugins();
    let before = rig.core.state().clone();

    add(&mut rig, "scope");

    assert_eq!(rig.core.state(), &before);
}

// nornheim: SOFT-19/AC2
#[test]
fn chain_change_is_published_as_the_chain() {
    let mut rig = rig_with_plugins();

    add(&mut rig, "gain");

    assert_eq!(
        rig.published(),
        [Change::Chain(rig.core.state().chain.clone())]
    );
}

// nornheim: SOFT-21/AC1
#[test]
fn removed_slot_is_left_out_of_the_chain_given_to_the_engine() {
    let mut rig = rig_with_chain();

    command(&mut rig, PluginCommand::RemoveSlot(SlotId(1)));

    assert_eq!(rig.calls(), [Call::SetChain(vec![(2, false)])]);
}

// nornheim: SOFT-21/AC1
#[test]
fn removing_a_slot_that_is_being_made_ready_discards_its_instance() {
    let mut rig = rig_with_plugins();
    add(&mut rig, "gain");

    command(&mut rig, PluginCommand::RemoveSlot(SlotId(1)));

    assert!(rig.calls().contains(&Call::Discard(1)));
}

// nornheim: SOFT-21/AC1
#[test]
fn instance_that_becomes_ready_for_a_slot_since_removed_is_discarded() {
    let mut rig = rig_with_plugins();
    add(&mut rig, "gain");
    command(&mut rig, PluginCommand::RemoveSlot(SlotId(1)));
    let mark = rig.call_count();

    prepared(&mut rig, Ok(()));

    assert_eq!(rig.calls_since(mark), [Call::Discard(1)]);
}

// nornheim: SOFT-21/AC1
#[test]
fn moved_slot_changes_the_order_of_the_chain_given_to_the_engine() {
    let mut rig = rig_with_chain();

    command(
        &mut rig,
        PluginCommand::MoveSlot {
            slot: SlotId(2),
            to: 0,
        },
    );

    assert_eq!(rig.calls(), [Call::SetChain(vec![(2, false), (1, false)])]);
}

// nornheim: SOFT-21/AC1
#[test]
fn bypassed_slot_is_given_to_the_engine_as_bypassed() {
    let mut rig = rig_with_chain();

    command(
        &mut rig,
        PluginCommand::SetBypassed {
            slot: SlotId(1),
            bypassed: true,
        },
    );

    assert_eq!(rig.calls(), [Call::SetChain(vec![(1, true), (2, false)])]);
}

// nornheim: SOFT-21
#[test]
fn bypassed_slot_has_the_status_bypassed() {
    let mut rig = rig_with_chain();

    command(
        &mut rig,
        PluginCommand::SetBypassed {
            slot: SlotId(1),
            bypassed: true,
        },
    );

    assert_eq!(statuses(&rig), [SlotStatus::Bypassed, SlotStatus::Active]);
}

// Slots that cannot be made ready, and faults

// nornheim: SOFT-21/AC2
#[test]
fn slot_that_cannot_be_made_ready_stays_in_the_chain_switched_off_with_the_reason() {
    let mut rig = rig_with_plugins();
    add(&mut rig, "gain");

    prepared(&mut rig, Err("the plugin asked for too much memory"));

    assert_eq!(
        statuses(&rig),
        [SlotStatus::SwitchedOff(
            "the plugin asked for too much memory".into()
        )]
    );
}

// nornheim: SOFT-21/AC2
#[test]
fn slot_that_cannot_be_made_ready_is_left_out_of_the_chain_given_to_the_engine() {
    let mut rig = rig_with_chain();
    add(&mut rig, "gain");

    prepared(&mut rig, Err("it trapped"));

    assert_eq!(
        rig.calls().last(),
        Some(&Call::SetChain(vec![(1, false), (2, false)]))
    );
}

// nornheim: SOFT-21/AC1
#[test]
fn enabling_a_switched_off_slot_asks_for_an_instance_again() {
    let mut rig = rig_with_plugins();
    add(&mut rig, "eq");
    prepared(&mut rig, Err("it trapped"));
    let mark = rig.call_count();

    command(&mut rig, PluginCommand::EnableSlot(SlotId(1)));

    assert_eq!(
        rig.calls_since(mark),
        [Call::Prepare {
            slot: 1,
            plugin: "eq".into(),
            params: Vec::new(),
            state: None,
        }]
    );
}

// nornheim: SOFT-21/AC4
#[test]
fn slot_the_engine_took_out_of_service_is_switched_off_with_the_reason() {
    let mut rig = rig_with_chain();

    report(
        &mut rig,
        PluginReport::SlotFault {
            slot: SlotId(1),
            reason: "it ran past its time limit".into(),
        },
    );

    assert_eq!(
        statuses(&rig),
        [
            SlotStatus::SwitchedOff("it ran past its time limit".into()),
            SlotStatus::Active
        ]
    );
}

// nornheim: SOFT-21/AC4
#[test]
fn slot_the_engine_took_out_of_service_is_left_out_of_the_chain_from_then_on() {
    let mut rig = rig_with_chain();

    report(
        &mut rig,
        PluginReport::SlotFault {
            slot: SlotId(1),
            reason: "it trapped".into(),
        },
    );

    assert_eq!(rig.calls(), [Call::SetChain(vec![(2, false)])]);
}

// nornheim: SOFT-30/AC5
#[test]
fn slot_taken_out_of_service_is_announced_naming_the_plugin() {
    let mut rig = rig_with_chain();

    report(
        &mut rig,
        PluginReport::SlotFault {
            slot: SlotId(1),
            reason: "it trapped".into(),
        },
    );

    assert_eq!(
        rig.published().last(),
        Some(&Change::Notice(Notice::PluginSwitchedOff {
            slot: SlotId(1),
            plugin: "gain".into(),
            reason: "it trapped".into(),
        }))
    );
}

// nornheim: SOFT-21/AC4
#[test]
fn switched_off_slot_stays_switched_off_when_plugins_are_scanned_again() {
    let mut rig = rig_with_chain();
    report(
        &mut rig,
        PluginReport::SlotFault {
            slot: SlotId(1),
            reason: "it trapped".into(),
        },
    );
    let before = rig.core.state().chain.clone();

    report(&mut rig, PluginReport::Scanned(installed()));

    assert_eq!(rig.core.state().chain, before);
}

// Parameters

// nornheim: SOFT-21/AC3
#[test]
fn slot_parameter_above_its_range_is_stored_as_the_maximum() {
    let mut rig = rig_with_chain();

    set_gain(&mut rig, ParamValue::Number(40.0));

    assert_eq!(gain_value(&rig), ParamValue::Number(4.0));
}

// nornheim: SOFT-21/AC3
#[test]
fn slot_parameter_is_forwarded_to_the_engine_by_the_parameters_index() {
    let mut rig = rig_with_chain();

    command(
        &mut rig,
        PluginCommand::SetParam {
            target: Target::Slot(SlotId(1)),
            param: "taps".into(),
            value: ParamValue::Integer(6),
        },
    );

    assert_eq!(
        rig.calls(),
        [Call::SetSlotParam(1, 1, ParamValue::Integer(6))]
    );
}

// nornheim: SOFT-21/AC3
#[test]
fn slot_parameter_change_is_published_with_the_chain() {
    let mut rig = rig_with_chain();

    set_gain(&mut rig, ParamValue::Number(2.0));

    assert_eq!(
        rig.published(),
        [Change::Chain(rig.core.state().chain.clone())]
    );
}

// nornheim: SOFT-21
#[test]
fn parameter_value_of_the_wrong_type_leaves_the_state_as_it_was() {
    let mut rig = rig_with_chain();
    let before = rig.core.state().clone();

    set_gain(&mut rig, ParamValue::Toggle(true));

    assert_eq!(rig.core.state(), &before);
}

// nornheim: SOFT-21
#[test]
fn parameter_the_plugin_does_not_have_leaves_the_state_as_it_was() {
    let mut rig = rig_with_chain();
    let before = rig.core.state().clone();

    command(
        &mut rig,
        PluginCommand::SetParam {
            target: Target::Slot(SlotId(1)),
            param: "width".into(),
            value: ParamValue::Number(1.0),
        },
    );

    assert_eq!(rig.core.state(), &before);
}

// nornheim: SOFT-21/AC3
#[test]
fn parameter_set_while_the_slot_is_made_ready_is_in_the_values_of_its_next_instance() {
    let mut rig = rig_with_plugins();
    add(&mut rig, "gain");
    set_gain(&mut rig, ParamValue::Number(2.0));
    prepared(&mut rig, Err("it trapped"));

    command(&mut rig, PluginCommand::EnableSlot(SlotId(1)));

    assert_eq!(
        rig.calls().last(),
        Some(&Call::Prepare {
            slot: 1,
            plugin: "gain".into(),
            params: vec![ParamValue::Number(2.0), ParamValue::Integer(2)],
            state: None,
        })
    );
}

// nornheim: SOFT-21/AC3
#[test]
fn instance_made_ready_with_values_since_changed_is_made_again_with_the_current_values() {
    let mut rig = rig_with_plugins();
    add(&mut rig, "gain");
    set_gain(&mut rig, ParamValue::Number(2.0));

    prepared(&mut rig, Ok(()));

    assert_eq!(
        rig.calls().last(),
        Some(&Call::Prepare {
            slot: 1,
            plugin: "gain".into(),
            params: vec![ParamValue::Number(2.0), ParamValue::Integer(2)],
            state: None,
        })
    );
}

// nornheim: SOFT-21/AC3
#[test]
fn parameter_of_the_selected_visualizer_is_forwarded_to_it() {
    let mut rig = rig_with_plugins();
    command(
        &mut rig,
        PluginCommand::SelectVisualizer(Some("scope".into())),
    );
    let mark = rig.call_count();

    command(
        &mut rig,
        PluginCommand::SetParam {
            target: Target::Visualizer("scope".into()),
            param: "speed".into(),
            value: ParamValue::Number(99.0),
        },
    );

    assert_eq!(
        rig.calls_since(mark),
        [Call::SetVisualizerParam(0, ParamValue::Number(10.0))]
    );
}

// nornheim: SOFT-21/AC3
#[test]
fn parameter_of_a_visualizer_that_is_not_selected_is_given_to_it_when_it_is_selected() {
    let mut rig = rig_with_plugins();
    command(
        &mut rig,
        PluginCommand::SetParam {
            target: Target::Visualizer("scope".into()),
            param: "speed".into(),
            value: ParamValue::Number(4.0),
        },
    );

    command(
        &mut rig,
        PluginCommand::SelectVisualizer(Some("scope".into())),
    );

    assert_eq!(
        rig.calls(),
        [Call::SetVisualizer(
            Some("scope".into()),
            vec![ParamValue::Number(4.0)]
        )]
    );
}

// nornheim: SOFT-21/AC3
#[test]
fn decoder_parameter_is_forwarded_with_all_of_the_decoders_values() {
    let mut rig = rig_with_plugins();

    command(
        &mut rig,
        PluginCommand::SetParam {
            target: Target::Decoder("mp3".into()),
            param: "quality".into(),
            value: ParamValue::Integer(7),
        },
    );

    assert_eq!(
        rig.calls(),
        [Call::SetDecoderParams(
            "mp3".into(),
            vec![ParamValue::Integer(7)]
        )]
    );
}

// nornheim: SOFT-21/AC3
#[test]
fn decoder_parameter_change_is_published_with_the_decoders() {
    let mut rig = rig_with_plugins();

    command(
        &mut rig,
        PluginCommand::SetParam {
            target: Target::Decoder("mp3".into()),
            param: "quality".into(),
            value: ParamValue::Integer(7),
        },
    );

    assert_eq!(
        rig.published(),
        [Change::Decoders(rig.core.state().decoders.clone())]
    );
}

// The output format

// nornheim: SOFT-21/AC5
#[test]
fn output_reopened_in_a_new_format_asks_for_an_instance_of_every_slot_again() {
    let mut rig = rig_with_chain();

    report(
        &mut rig,
        PluginReport::OutputReopened {
            format_changed: true,
        },
    );

    let slots: Vec<u64> = rig
        .calls()
        .iter()
        .filter_map(|call| match call {
            Call::Prepare { slot, .. } => Some(*slot),
            _ => None,
        })
        .collect();
    assert_eq!(slots, [1, 2]);
}

// nornheim: SOFT-21/AC5
#[test]
fn playback_carries_on_with_the_whole_chain_once_the_last_slot_is_ready_for_the_new_format() {
    let mut rig = rig_with_chain();
    report(
        &mut rig,
        PluginReport::OutputReopened {
            format_changed: true,
        },
    );
    let tickets = rig.shared.borrow().prepares.clone();
    let mark = rig.call_count();

    for (ticket, slot) in &tickets[tickets.len() - 2..] {
        report(
            &mut rig,
            PluginReport::Prepared {
                ticket: *ticket,
                slot: *slot,
                result: Ok(()),
            },
        );
    }

    assert_eq!(
        rig.calls_since(mark),
        [Call::SetChain(vec![(1, false), (2, false)]), Call::CarryOn]
    );
}

// nornheim: SOFT-21
#[test]
fn output_reopened_in_the_same_format_gives_the_engine_the_chain_and_carries_on() {
    let mut rig = rig_with_chain();

    report(
        &mut rig,
        PluginReport::OutputReopened {
            format_changed: false,
        },
    );

    assert_eq!(
        rig.calls(),
        [Call::SetChain(vec![(1, false), (2, false)]), Call::CarryOn]
    );
}

// nornheim: SOFT-21/AC5
#[test]
fn output_reopened_with_an_empty_chain_carries_on_at_once() {
    let mut rig = rig_with_plugins();

    report(
        &mut rig,
        PluginReport::OutputReopened {
            format_changed: true,
        },
    );

    assert_eq!(rig.calls(), [Call::SetChain(Vec::new()), Call::CarryOn]);
}

// nornheim: SOFT-21
#[test]
fn state_a_slots_plugin_saved_is_given_to_the_slots_next_instance() {
    let mut rig = rig_with_chain();
    report(
        &mut rig,
        PluginReport::SlotState {
            slot: SlotId(2),
            state: vec![1, 2, 3],
        },
    );

    report(
        &mut rig,
        PluginReport::OutputReopened {
            format_changed: true,
        },
    );

    assert_eq!(
        rig.calls().last(),
        Some(&Call::Prepare {
            slot: 2,
            plugin: "eq".into(),
            params: Vec::new(),
            state: Some(vec![1, 2, 3]),
        })
    );
}

// nornheim: SOFT-32/AC6
#[test]
fn chain_load_is_published_to_the_nearest_hundredth() {
    let mut rig = rig_with_chain();

    report(
        &mut rig,
        PluginReport::ChainLoad(crate::state::ChainLoad {
            total: 0.1234,
            slowest: Some((SlotId(2), 0.0871)),
        }),
    );

    assert_eq!(
        rig.published(),
        [Change::ChainLoad(crate::state::ChainLoad {
            total: 0.12,
            slowest: Some((SlotId(2), 0.09)),
        })]
    );
}

// Plugins that are not installed

// nornheim: SOFT-21/AC6
#[test]
fn slot_whose_plugin_is_no_longer_installed_is_kept_as_missing() {
    let mut rig = rig_with_chain();

    report(
        &mut rig,
        PluginReport::Scanned(without(&installed(), "gain")),
    );

    assert_eq!(statuses(&rig), [SlotStatus::Missing, SlotStatus::Active]);
}

// nornheim: SOFT-21/AC6
#[test]
fn switched_off_slot_whose_plugin_is_no_longer_installed_becomes_missing() {
    let mut rig = rig_with_plugins();
    add(&mut rig, "gain");
    prepared(&mut rig, Err("the package could not be opened"));

    report(
        &mut rig,
        PluginReport::Scanned(without(&installed(), "gain")),
    );

    assert_eq!(statuses(&rig), [SlotStatus::Missing]);
}

// nornheim: SOFT-21/AC6
#[test]
fn slot_whose_plugin_is_no_longer_installed_is_left_out_of_the_chain_given_to_the_engine() {
    let mut rig = rig_with_chain();

    report(
        &mut rig,
        PluginReport::Scanned(without(&installed(), "gain")),
    );

    assert!(rig.calls().contains(&Call::SetChain(vec![(2, false)])));
}

// nornheim: SOFT-21/AC6
#[test]
fn missing_slot_whose_plugin_returns_asks_for_an_instance_with_the_values_it_kept() {
    let mut rig = rig_with_chain();
    set_gain(&mut rig, ParamValue::Number(2.5));
    report(
        &mut rig,
        PluginReport::Scanned(without(&installed(), "gain")),
    );
    let mark = rig.call_count();

    report(&mut rig, PluginReport::Scanned(installed()));

    assert!(rig.calls_since(mark).contains(&Call::Prepare {
        slot: 1,
        plugin: "gain".into(),
        params: vec![ParamValue::Number(2.5), ParamValue::Integer(2)],
        state: None,
    }));
}

// nornheim: SOFT-21/AC7
#[test]
fn scanned_plugins_are_published_with_the_presets_they_ship_with() {
    let mut rig = rig(0);
    rig.published();

    report(&mut rig, PluginReport::Scanned(installed()));

    assert!(rig.published().contains(&Change::Plugins(installed())));
}

// Presets

fn save(rig: &mut Rig, name: &str) {
    command(
        rig,
        PluginCommand::SavePreset {
            target: Target::Slot(SlotId(1)),
            name: name.into(),
        },
    );
}

fn apply(rig: &mut Rig, name: &str) {
    command(
        rig,
        PluginCommand::ApplyPreset {
            target: Target::Slot(SlotId(1)),
            name: name.into(),
        },
    );
}

// nornheim: SOFT-21/AC7
#[test]
fn saved_preset_holds_the_slots_current_values_under_the_plugins_id() {
    let mut rig = rig_with_chain();
    set_gain(&mut rig, ParamValue::Number(2.0));

    save(&mut rig, "mine");

    let presets = &rig.core.state().presets[0];
    assert_eq!(
        (presets.plugin.as_str(), &presets.presets),
        (
            "gain",
            &vec![Preset {
                name: "mine".into(),
                values: vec![
                    ("gain".into(), ParamValue::Number(2.0)),
                    ("taps".into(), ParamValue::Integer(2))
                ],
            }]
        )
    );
}

// nornheim: SOFT-21/AC7
#[test]
fn preset_saved_under_an_existing_name_replaces_the_one_with_that_name() {
    let mut rig = rig_with_chain();
    save(&mut rig, "mine");
    set_gain(&mut rig, ParamValue::Number(0.5));

    save(&mut rig, "mine");

    let presets = &rig.core.state().presets[0].presets;
    assert_eq!(
        (presets.len(), presets[0].values[0].1),
        (1, ParamValue::Number(0.5))
    );
}

// nornheim: SOFT-21/AC7
#[test]
fn applied_preset_of_the_listeners_sets_the_slots_parameters_to_its_values() {
    let mut rig = rig_with_chain();
    set_gain(&mut rig, ParamValue::Number(2.0));
    save(&mut rig, "mine");
    set_gain(&mut rig, ParamValue::Number(0.5));

    apply(&mut rig, "mine");

    assert_eq!(gain_value(&rig), ParamValue::Number(2.0));
}

// nornheim: SOFT-21/AC7
#[test]
fn applied_preset_that_ships_with_the_plugin_is_forwarded_to_the_engine() {
    let mut rig = rig_with_chain();

    apply(&mut rig, "loud");

    assert_eq!(
        rig.calls(),
        [Call::SetSlotParam(1, 0, ParamValue::Number(3.0))]
    );
}

// nornheim: SOFT-21/AC7
#[test]
fn listeners_preset_is_applied_in_place_of_a_shipped_one_with_the_same_name() {
    let mut rig = rig_with_chain();
    set_gain(&mut rig, ParamValue::Number(0.25));
    save(&mut rig, "loud");
    set_gain(&mut rig, ParamValue::Number(1.0));

    apply(&mut rig, "loud");

    assert_eq!(gain_value(&rig), ParamValue::Number(0.25));
}

// nornheim: SOFT-21/AC7
#[test]
fn deleted_preset_is_taken_out_of_the_listeners_presets() {
    let mut rig = rig_with_chain();
    save(&mut rig, "mine");
    save(&mut rig, "other");

    command(
        &mut rig,
        PluginCommand::DeletePreset {
            plugin: "gain".into(),
            name: "mine".into(),
        },
    );

    let names: Vec<_> = rig.core.state().presets[0]
        .presets
        .iter()
        .map(|preset| preset.name.as_str())
        .collect();
    assert_eq!(names, ["other"]);
}

// nornheim: SOFT-19/AC2
#[test]
fn preset_change_is_published_as_the_presets() {
    let mut rig = rig_with_chain();

    save(&mut rig, "mine");

    assert_eq!(
        rig.published(),
        [Change::Presets(rig.core.state().presets.clone())]
    );
}

// Visualizer

// nornheim: SOFT-21
#[test]
fn selected_visualizer_is_given_to_the_visualization_host_with_its_values() {
    let mut rig = rig_with_plugins();

    command(
        &mut rig,
        PluginCommand::SelectVisualizer(Some("scope".into())),
    );

    assert_eq!(
        rig.calls(),
        [Call::SetVisualizer(
            Some("scope".into()),
            vec![ParamValue::Number(1.0)]
        )]
    );
}

// nornheim: SOFT-21
#[test]
fn selecting_no_visualizer_tells_the_visualization_host_that_none_draws() {
    let mut rig = rig_with_plugins();
    command(
        &mut rig,
        PluginCommand::SelectVisualizer(Some("scope".into())),
    );
    let mark = rig.call_count();

    command(&mut rig, PluginCommand::SelectVisualizer(None));

    assert_eq!(
        rig.calls_since(mark),
        [Call::SetVisualizer(None, Vec::new())]
    );
}

// nornheim: SOFT-21
#[test]
fn selecting_a_plugin_that_is_not_a_visualizer_leaves_the_state_as_it_was() {
    let mut rig = rig_with_plugins();
    let before = rig.core.state().clone();

    command(
        &mut rig,
        PluginCommand::SelectVisualizer(Some("gain".into())),
    );

    assert_eq!(rig.core.state(), &before);
}

// nornheim: SOFT-21
#[test]
fn showing_the_visualization_is_published_with_the_visualizer() {
    let mut rig = rig_with_plugins();

    command(&mut rig, PluginCommand::ShowVisualizer(true));

    assert_eq!(
        rig.published(),
        [Change::Visualizer(rig.core.state().visualizer.clone())]
    );
}

// Decoders, installing and removing

fn decoders(rig: &Rig) -> Vec<(&str, bool)> {
    rig.core
        .state()
        .decoders
        .iter()
        .map(|decoder| (decoder.plugin.as_str(), decoder.enabled))
        .collect()
}

// nornheim: SOFT-21/AC8
#[test]
fn decoders_found_by_a_scan_are_enabled_in_the_order_found() {
    let rig = rig_with_plugins();

    assert_eq!(decoders(&rig), [("flac", true), ("mp3", true)]);
}

// nornheim: SOFT-21/AC8
#[test]
fn disabled_decoder_is_passed_on_to_the_plugin_host() {
    let mut rig = rig_with_plugins();

    command(
        &mut rig,
        PluginCommand::SetDecoderEnabled {
            plugin: "flac".into(),
            enabled: false,
        },
    );

    assert_eq!(rig.calls(), [Call::SetDecoderEnabled("flac".into(), false)]);
}

// nornheim: SOFT-21/AC8
#[test]
fn disabled_decoder_stays_disabled_when_plugins_are_scanned_again() {
    let mut rig = rig_with_plugins();
    command(
        &mut rig,
        PluginCommand::SetDecoderEnabled {
            plugin: "flac".into(),
            enabled: false,
        },
    );

    report(&mut rig, PluginReport::Scanned(installed()));

    assert_eq!(decoders(&rig), [("flac", false), ("mp3", true)]);
}

// nornheim: SOFT-21/AC8
#[test]
fn preferred_decoder_is_put_first_in_the_order_of_preference() {
    let mut rig = rig_with_plugins();

    command(
        &mut rig,
        PluginCommand::SetDecoderPreference(vec!["mp3".into()]),
    );

    assert_eq!(decoders(&rig), [("mp3", true), ("flac", true)]);
}

// nornheim: SOFT-21/AC8
#[test]
fn order_of_preference_is_passed_on_to_the_plugin_host() {
    let mut rig = rig_with_plugins();

    command(
        &mut rig,
        PluginCommand::SetDecoderPreference(vec!["mp3".into()]),
    );

    assert_eq!(
        rig.calls(),
        [Call::SetDecoderPreference(vec![
            "mp3".into(),
            "flac".into()
        ])]
    );
}

// nornheim: SOFT-21/AC8
#[test]
fn install_passes_the_package_file_on_to_the_plugin_host() {
    let mut rig = rig_with_plugins();

    command(
        &mut rig,
        PluginCommand::Install(PathBuf::from("/downloads/reverb.softaux-plugin")),
    );

    assert_eq!(
        rig.calls(),
        [Call::Install(PathBuf::from(
            "/downloads/reverb.softaux-plugin"
        ))]
    );
}

// nornheim: SOFT-21/AC8
#[test]
fn package_that_cannot_be_installed_is_announced_with_the_reason() {
    let mut rig = rig_with_plugins();

    report(
        &mut rig,
        PluginReport::InstallFailed {
            package: PathBuf::from("/downloads/reverb.softaux-plugin"),
            reason: "the package has no manifest".into(),
        },
    );

    assert_eq!(
        rig.published(),
        [Change::Notice(Notice::PluginInstallFailed {
            package: PathBuf::from("/downloads/reverb.softaux-plugin"),
            reason: "the package has no manifest".into(),
        })]
    );
}

/// What a scan finds on a machine with effects and no decoder.
fn effects_only() -> Plugins {
    Plugins {
        installed: vec![plugin("eq", PluginKind::Dsp, Vec::new())],
        rejected: Vec::new(),
    }
}

fn notices(changes: Vec<Change>) -> Vec<Notice> {
    changes
        .into_iter()
        .filter_map(|change| match change {
            Change::Notice(notice) => Some(notice),
            _ => None,
        })
        .collect()
}

// nornheim: SOFT-36/AC7
#[test]
fn scan_that_finds_no_decoder_announces_that_no_formats_are_available() {
    let mut rig = rig(0);

    report(&mut rig, PluginReport::Scanned(effects_only()));

    assert_eq!(notices(rig.published()), [Notice::NoFormats]);
}

// nornheim: SOFT-36/AC7
#[test]
fn second_scan_that_finds_no_decoder_leaves_the_one_announcement_standing() {
    let mut rig = rig(0);
    report(&mut rig, PluginReport::Scanned(effects_only()));

    report(&mut rig, PluginReport::Scanned(Plugins::default()));

    assert_eq!(notices(rig.published()), [Notice::NoFormats]);
}

// nornheim: SOFT-36/AC7
#[test]
fn subscriber_that_joins_after_a_scan_without_decoders_is_told_no_formats_are_available() {
    let mut rig = rig(0);
    report(&mut rig, PluginReport::Scanned(effects_only()));
    let (sender, joined) = std::sync::mpsc::channel();

    rig.core.subscribe(sender);

    assert_eq!(notices(joined.try_iter().collect()), [Notice::NoFormats]);
}

// nornheim: SOFT-36
#[test]
fn subscriber_that_joins_once_a_decoder_was_installed_is_sent_the_state_alone() {
    let mut rig = rig(0);
    report(&mut rig, PluginReport::Scanned(effects_only()));
    report(&mut rig, PluginReport::Scanned(installed()));
    let (sender, joined) = std::sync::mpsc::channel();

    rig.core.subscribe(sender);

    let received: Vec<Change> = joined.try_iter().collect();
    assert!(
        matches!(received.as_slice(), [Change::Everything(_)]),
        "what the subscriber was sent: {received:?}"
    );
}

// nornheim: SOFT-33
#[test]
fn visualizer_that_was_stopped_is_announced_by_its_id_with_the_reason() {
    let mut rig = rig_with_plugins();
    command(
        &mut rig,
        PluginCommand::SelectVisualizer(Some("scope".into())),
    );
    rig.published();

    report(
        &mut rig,
        PluginReport::VisualizerStopped {
            reason: "it trapped".into(),
        },
    );

    assert_eq!(
        rig.published(),
        [Change::Notice(Notice::VisualizerStopped {
            plugin: "scope".into(),
            reason: "it trapped".into(),
        })]
    );
}

// nornheim: SOFT-21/AC8
#[test]
fn remove_passes_the_plugins_id_on_to_the_plugin_host() {
    let mut rig = rig_with_plugins();

    command(&mut rig, PluginCommand::Remove("eq".into()));

    assert_eq!(rig.calls(), [Call::Remove("eq".into())]);
}
