//! Tests of tempo and pitch: setting them, the stretcher that is used, when
//! the engine is told, and what is saved.

use std::time::Duration;

use crate::core::{Command, PluginCommand, RATE_SETTLES, SAVE_DELAY, Target};
use crate::persist::{
    Saved, SavedFile, SavedRate, SavedSettings, settings_from_text, settings_to_text,
};
use crate::ports::{EngineReport, PluginReport};
use crate::state::{
    Change, Notice, Origin, Param, ParamKind, ParamValue, PluginInfo, PluginKind, PluginSettings,
    Plugins, Rate,
};
use crate::testing::{Call, Rig, bare, rig, rig_of};

fn stretcher(id: &str, origin: Origin) -> PluginInfo {
    PluginInfo {
        id: id.into(),
        name: id.into(),
        version: "1.0.0".into(),
        kind: PluginKind::Stretcher,
        origin,
        author: None,
        description: None,
        license: None,
        params: Vec::new(),
        presets: Vec::new(),
        extensions: Vec::new(),
        media_types: Vec::new(),
    }
}

fn scanned(rig: &mut Rig, installed: Vec<PluginInfo>) {
    rig.core
        .report(EngineReport::Plugin(PluginReport::Scanned(Plugins {
            installed,
            rejected: Vec::new(),
        })));
}

/// A core that has found one stretcher, "stretch", which the listener has
/// added, with what that changed out of the way.
fn rig_with_a_stretcher() -> Rig {
    let mut rig = rig(1);
    scanned(&mut rig, vec![stretcher("stretch", Origin::Bundled)]);
    rig.core
        .command(Command::ChooseStretcher(Some("stretch".into())));
    rig.shared.borrow_mut().calls.clear();
    rig.published();
    rig
}

/// The rates the engine was given.
fn rates_given(rig: &Rig) -> Vec<Call> {
    rig.calls()
        .into_iter()
        .filter(|call| matches!(call, Call::SetRate(..)))
        .collect()
}

/// The stretchers the engine was given.
fn stretchers_given(rig: &Rig) -> Vec<Call> {
    rig.calls()
        .into_iter()
        .filter(|call| matches!(call, Call::SetStretcher(..)))
        .collect()
}

// nornheim: SOFT-66/AC1
#[test]
fn rate_of_a_new_core_is_unchanged_and_in_effect_with_no_stretcher() {
    let rig = rig(0);

    assert_eq!(
        rig.core.state().rate,
        Rate {
            tempo: 1.0,
            pitch: 0,
            in_effect: true,
            stretcher: None,
            chosen: None,
            settings: Vec::new(),
        }
    );
}

// nornheim: SOFT-66/AC1
#[test]
fn tempo_that_is_set_is_published_with_the_stretcher_and_as_in_effect() {
    let mut rig = rig_with_a_stretcher();

    rig.core.command(Command::SetTempo(1.5));

    assert_eq!(
        rig.published(),
        [Change::Rate(Rate {
            tempo: 1.5,
            pitch: 0,
            in_effect: true,
            stretcher: Some("stretch".into()),
            chosen: Some("stretch".into()),
            settings: Vec::new(),
        })]
    );
}

// nornheim: SOFT-66/AC1
#[test]
fn pitch_that_is_set_is_part_of_the_state() {
    let mut rig = rig_with_a_stretcher();

    rig.core.command(Command::SetPitch(-3));

    assert_eq!(rig.core.state().rate.pitch, -3);
}

// nornheim: SOFT-66/AC2
#[test]
fn tempo_above_its_range_is_set_to_double() {
    let mut rig = rig_with_a_stretcher();

    rig.core.command(Command::SetTempo(7.0));

    assert_eq!(rig.core.state().rate.tempo, 2.0);
}

// nornheim: SOFT-66/AC2
#[test]
fn tempo_below_its_range_is_set_to_half() {
    let mut rig = rig_with_a_stretcher();

    rig.core.command(Command::SetTempo(0.0));

    assert_eq!(rig.core.state().rate.tempo, 0.5);
}

// nornheim: SOFT-66/AC2
#[test]
fn tempo_that_is_not_a_number_is_set_to_unchanged() {
    let mut rig = rig_with_a_stretcher();
    rig.core.command(Command::SetTempo(1.5));

    rig.core.command(Command::SetTempo(f32::NAN));

    assert_eq!(rig.core.state().rate.tempo, 1.0);
}

// nornheim: SOFT-66/AC2
#[test]
fn pitch_beyond_an_octave_is_set_to_an_octave() {
    let mut rig = rig_with_a_stretcher();

    rig.core.command(Command::SetPitch(-40));

    assert_eq!(rig.core.state().rate.pitch, -12);
}

// nornheim: SOFT-66/AC3
#[test]
fn burst_of_tempo_changes_gives_the_engine_the_last_one_once_it_has_ended() {
    let mut rig = rig_with_a_stretcher();
    for tempo in [1.1, 1.2, 1.3, 1.4] {
        rig.core.command(Command::SetTempo(tempo));
        rig.advance(RATE_SETTLES / 3);
    }

    rig.advance(RATE_SETTLES);

    assert_eq!(rates_given(&rig), [Call::SetRate(1.4, 1.0)]);
}

// nornheim: SOFT-66/AC3
#[test]
fn tempo_is_kept_from_the_engine_while_it_is_still_being_changed() {
    let mut rig = rig_with_a_stretcher();
    rig.core.command(Command::SetTempo(1.1));
    rig.advance(RATE_SETTLES / 2);
    rig.core.command(Command::SetTempo(1.2));

    rig.advance(RATE_SETTLES / 2);

    assert_eq!(rates_given(&rig), []);
}

// nornheim: SOFT-66/AC3
#[test]
fn pitch_is_given_to_the_engine_as_what_frequencies_are_multiplied_by() {
    let mut rig = rig_with_a_stretcher();
    rig.core.command(Command::SetPitch(12));

    rig.advance(RATE_SETTLES);

    assert_eq!(rates_given(&rig), [Call::SetRate(1.0, 2.0)]);
}

// nornheim: SOFT-66/AC1
#[test]
fn setting_the_rate_back_gives_the_engine_tempo_and_pitch_unchanged() {
    let mut rig = rig_with_a_stretcher();
    rig.core.command(Command::SetTempo(1.5));
    rig.core.command(Command::SetPitch(4));
    rig.advance(RATE_SETTLES);
    rig.shared.borrow_mut().calls.clear();

    rig.core.command(Command::ResetRate);
    rig.advance(RATE_SETTLES);

    assert_eq!(rates_given(&rig), [Call::SetRate(1.0, 1.0)]);
}

// nornheim: SOFT-66/AC4
#[test]
fn tempo_and_pitch_are_written_to_the_settings_once_they_stand_still() {
    let mut rig = rig_with_a_stretcher();
    rig.core.command(Command::SetTempo(0.75));
    rig.core.command(Command::SetPitch(5));

    rig.advance(SAVE_DELAY);

    let text = rig
        .shared
        .borrow()
        .saves
        .iter()
        .find(|(file, _)| *file == SavedFile::Settings)
        .map(|(_, text)| text.clone())
        .expect("the settings were written");
    assert_eq!(
        settings_from_text(&text).unwrap().rate,
        SavedRate {
            tempo: 0.75,
            pitch: 5,
            stretcher: Some("stretch".into()),
        }
    );
}

// nornheim: SOFT-66/AC4
#[test]
fn saved_rate_reads_back_as_it_was_written() {
    let settings = SavedSettings {
        rate: SavedRate {
            tempo: 1.25,
            pitch: -7,
            stretcher: Some("stretch".into()),
        },
        ..SavedSettings::default()
    };

    let read = settings_from_text(&settings_to_text(&settings));

    assert_eq!(read, Ok(settings));
}

// nornheim: SOFT-66/AC4
#[test]
fn settings_saved_before_there_was_a_rate_read_as_tempo_and_pitch_unchanged() {
    let read = settings_from_text("schema = 1\n[output]\nvolume = 0.5\nmuted = false\n");

    assert_eq!(read.unwrap().rate, SavedRate::default());
}

// nornheim: SOFT-66/AC4
#[test]
fn saved_tempo_out_of_range_is_read_as_the_nearest_that_can_be_set() {
    let read = settings_from_text(
        "schema = 1\n[output]\nvolume = 0.5\nmuted = false\n[rate]\ntempo = 9.0\npitch = 30\n",
    );

    assert_eq!(
        read.unwrap().rate,
        SavedRate {
            tempo: 2.0,
            pitch: 12,
            stretcher: None,
        }
    );
}

/// A core restored with a saved rate, before any plugin has been found.
fn restored(rate: SavedRate) -> Rig {
    let (mut core, shared, now) = bare();
    core.restore(
        Saved {
            settings: Some(SavedSettings {
                rate,
                ..SavedSettings::default()
            }),
            ..Saved::default()
        },
        Vec::new(),
    );
    rig_of(core, shared, now)
}

// nornheim: SOFT-66/AC4
#[test]
fn restored_rate_is_given_to_the_engine() {
    let (mut core, shared, _) = bare();
    shared.borrow_mut().calls.clear();

    core.restore(
        Saved {
            settings: Some(SavedSettings {
                rate: SavedRate {
                    tempo: 0.5,
                    pitch: 12,
                    stretcher: None,
                },
                ..SavedSettings::default()
            }),
            ..Saved::default()
        },
        Vec::new(),
    );

    assert!(
        shared.borrow().calls.contains(&Call::SetRate(0.5, 2.0)),
        "the engine was given {:?}",
        shared.borrow().calls
    );
}

// nornheim: SOFT-66/AC4
#[test]
fn restored_rate_is_not_in_effect_until_a_stretcher_has_been_found() {
    let rig = restored(SavedRate {
        tempo: 0.5,
        pitch: 0,
        stretcher: None,
    });

    assert_eq!(
        (rig.core.state().rate.tempo, rig.core.state().rate.in_effect),
        (0.5, false)
    );
}

// nornheim: SOFT-66/AC4
#[test]
fn restored_rate_is_in_effect_once_a_stretcher_has_been_found() {
    let mut rig = restored(SavedRate {
        tempo: 0.5,
        pitch: 0,
        stretcher: Some("stretch".into()),
    });

    scanned(&mut rig, vec![stretcher("stretch", Origin::Bundled)]);

    assert_eq!(
        (rig.core.state().rate.tempo, rig.core.state().rate.in_effect),
        (0.5, true)
    );
}

// nornheim: SOFT-71/AC7
#[test]
fn stretcher_installed_and_not_added_leaves_the_rate_with_none_in_use() {
    let mut rig = rig(0);

    scanned(&mut rig, vec![stretcher("stretch", Origin::Bundled)]);

    assert_eq!(rig.core.state().rate.stretcher, None);
}

// nornheim: SOFT-71/AC5
#[test]
fn stretcher_that_is_taken_out_of_use_leaves_the_engine_with_none() {
    let mut rig = rig_with_a_stretcher();

    rig.core.command(Command::ChooseStretcher(None));

    assert_eq!(
        stretchers_given(&rig),
        [Call::SetStretcher(None, Vec::new())]
    );
}

// nornheim: SOFT-71/AC2
#[test]
fn stretcher_the_listener_added_is_the_one_given_to_the_engine() {
    let mut rig = rig(0);
    scanned(
        &mut rig,
        vec![
            stretcher("theirs", Origin::Installed),
            stretcher("ours", Origin::Bundled),
        ],
    );
    rig.shared.borrow_mut().calls.clear();

    rig.core
        .command(Command::ChooseStretcher(Some("theirs".into())));

    assert_eq!(
        stretchers_given(&rig),
        [Call::SetStretcher(Some("theirs".into()), Vec::new())]
    );
}

// nornheim: SOFT-71/AC7
#[test]
fn stretcher_the_listener_added_is_the_one_used_after_a_restart() {
    let mut rig = restored(SavedRate {
        tempo: 1.0,
        pitch: 0,
        stretcher: Some("theirs".into()),
    });

    scanned(
        &mut rig,
        vec![
            stretcher("theirs", Origin::Installed),
            stretcher("ours", Origin::Bundled),
        ],
    );

    assert_eq!(rig.core.state().rate.stretcher.as_deref(), Some("theirs"));
}

// nornheim: SOFT-71/AC7
#[test]
fn added_stretcher_that_is_no_longer_installed_leaves_the_rate_with_none_in_use() {
    let mut rig = restored(SavedRate {
        tempo: 1.0,
        pitch: 0,
        stretcher: Some("gone".into()),
    });

    scanned(&mut rig, vec![stretcher("ours", Origin::Bundled)]);

    assert_eq!(rig.core.state().rate.stretcher, None);
}

// nornheim: SOFT-66/AC5
#[test]
fn stretcher_in_use_that_is_removed_leaves_the_engine_with_none() {
    let mut rig = rig_with_a_stretcher();

    scanned(&mut rig, Vec::new());

    assert_eq!(
        stretchers_given(&rig),
        [Call::SetStretcher(None, Vec::new())]
    );
}

// nornheim: SOFT-66/AC6
#[test]
fn tempo_set_with_no_stretcher_installed_leaves_the_state_as_it_was() {
    let mut rig = rig(0);
    let before = rig.core.state().clone();

    rig.core.command(Command::SetTempo(1.5));

    assert_eq!(rig.core.state(), &before);
}

// nornheim: SOFT-66/AC6
#[test]
fn pitch_set_with_no_stretcher_installed_gives_the_engine_nothing() {
    let mut rig = rig(0);
    rig.shared.borrow_mut().calls.clear();

    rig.core.command(Command::SetPitch(3));
    rig.advance(RATE_SETTLES);

    assert_eq!(rig.calls(), []);
}

fn stretcher_failed() -> EngineReport {
    EngineReport::StretcherFailed {
        plugin: "stretch".into(),
        reason: "it trapped".into(),
    }
}

// nornheim: SOFT-66/AC7
#[test]
fn rate_is_published_as_not_in_effect_when_the_stretcher_has_failed() {
    let mut rig = rig_with_a_stretcher();
    rig.core.command(Command::SetTempo(1.5));
    rig.published();

    rig.core.report(stretcher_failed());

    assert_eq!(
        rig.published()[0],
        Change::Rate(Rate {
            tempo: 1.5,
            pitch: 0,
            in_effect: false,
            stretcher: Some("stretch".into()),
            chosen: Some("stretch".into()),
            settings: Vec::new(),
        })
    );
}

// nornheim: SOFT-66/AC7
#[test]
fn failed_stretcher_is_told_of_in_a_notice_naming_it_and_the_reason() {
    let mut rig = rig_with_a_stretcher();
    rig.core.command(Command::SetTempo(1.5));
    rig.published();

    rig.core.report(stretcher_failed());

    assert_eq!(
        rig.published()[1],
        Change::Notice(Notice::StretcherFailed {
            plugin: "stretch".into(),
            reason: "it trapped".into(),
        })
    );
}

// nornheim: SOFT-66/AC7
#[test]
fn tempo_set_again_after_the_stretcher_failed_is_in_effect() {
    let mut rig = rig_with_a_stretcher();
    rig.core.command(Command::SetTempo(1.5));
    rig.core.report(stretcher_failed());

    rig.core.command(Command::SetTempo(1.5));

    assert!(rig.core.state().rate.in_effect);
}

// nornheim: SOFT-66/AC7
#[test]
fn tempo_set_again_to_what_it_was_after_the_stretcher_failed_is_given_to_the_engine() {
    let mut rig = rig_with_a_stretcher();
    rig.core.command(Command::SetTempo(1.5));
    rig.advance(RATE_SETTLES);
    rig.core.report(stretcher_failed());
    rig.shared.borrow_mut().calls.clear();

    rig.core.command(Command::SetTempo(1.5));
    rig.advance(RATE_SETTLES);

    assert_eq!(rates_given(&rig), [Call::SetRate(1.5, 1.0)]);
}

// nornheim: SOFT-66/AC8
#[test]
fn position_moves_at_the_tempo_while_it_is_in_effect() {
    let mut rig = rig_with_a_stretcher();

    rig.core.command(Command::SetTempo(2.0));

    assert_eq!(rig.core.state().rate.speed(), 2.0);
}

// nornheim: SOFT-66/AC8
#[test]
fn position_moves_as_the_clock_does_while_the_tempo_is_not_in_effect() {
    let mut rig = rig_with_a_stretcher();
    rig.core.command(Command::SetTempo(2.0));

    rig.core.report(stretcher_failed());

    assert_eq!(rig.core.state().rate.speed(), 1.0);
}

// nornheim: SOFT-66/AC8
#[test]
fn position_published_while_playing_at_a_tempo_is_the_engines_position_in_the_file() {
    let mut rig = rig_with_a_stretcher();
    rig.core.command(Command::SetTempo(2.0));
    rig.core.command(Command::Play);
    rig.found();
    rig.playing();
    // The engine counts in the file's time: 96 000 frames at 48 kHz.
    rig.shared.borrow_mut().position = Some((crate::state::EntryId(1), 96_000));

    rig.advance(Duration::from_millis(10));

    assert_eq!(rig.core.state().transport.position, Duration::from_secs(2));
}

/// A core that has found one stretcher, "stretch", with a switch of its own
/// that is off unless set.
fn rig_with_a_stretcher_that_has_a_setting() -> Rig {
    let mut rig = rig(1);
    let mut plugin = stretcher("stretch", Origin::Bundled);
    plugin.params = vec![Param {
        id: "sharp".into(),
        name: "Sharp".into(),
        unit: None,
        kind: ParamKind::Bool { default: false },
    }];
    scanned(&mut rig, vec![plugin]);
    rig.core
        .command(Command::ChooseStretcher(Some("stretch".into())));
    rig.shared.borrow_mut().calls.clear();
    rig.published();
    rig
}

fn set_sharp(rig: &mut Rig, on: bool) {
    rig.core.command(Command::Plugin(PluginCommand::SetParam {
        target: Target::Stretcher("stretch".into()),
        param: "sharp".into(),
        value: ParamValue::Toggle(on),
    }));
}

// nornheim: SOFT-67/AC7
#[test]
fn stretcher_is_given_to_the_engine_with_its_parameters_at_their_defaults() {
    let mut rig = rig(0);
    let mut plugin = stretcher("stretch", Origin::Bundled);
    plugin.params = vec![Param {
        id: "sharp".into(),
        name: "Sharp".into(),
        unit: None,
        kind: ParamKind::Bool { default: false },
    }];

    scanned(&mut rig, vec![plugin]);
    rig.core
        .command(Command::ChooseStretcher(Some("stretch".into())));

    assert_eq!(
        stretchers_given(&rig),
        [Call::SetStretcher(
            Some("stretch".into()),
            vec![ParamValue::Toggle(false)]
        )]
    );
}

// nornheim: SOFT-67/AC7
#[test]
fn parameter_of_a_stretcher_that_is_set_is_part_of_the_state() {
    let mut rig = rig_with_a_stretcher_that_has_a_setting();

    set_sharp(&mut rig, true);

    assert_eq!(
        rig.core.state().rate.settings,
        [PluginSettings {
            plugin: "stretch".into(),
            params: vec![("sharp".into(), ParamValue::Toggle(true))],
        }]
    );
}

// nornheim: SOFT-67/AC7
#[test]
fn parameter_set_on_the_stretcher_in_use_gives_the_engine_the_stretcher_anew_once_it_rests() {
    let mut rig = rig_with_a_stretcher_that_has_a_setting();
    set_sharp(&mut rig, true);

    rig.advance(RATE_SETTLES);

    assert_eq!(
        stretchers_given(&rig),
        [Call::SetStretcher(
            Some("stretch".into()),
            vec![ParamValue::Toggle(true)]
        )]
    );
}

// nornheim: SOFT-67/AC7
#[test]
fn parameter_set_on_a_stretcher_is_kept_from_the_engine_until_it_rests() {
    let mut rig = rig_with_a_stretcher_that_has_a_setting();

    set_sharp(&mut rig, true);

    assert_eq!(stretchers_given(&rig), []);
}

// nornheim: SOFT-67/AC7
#[test]
fn parameters_of_stretchers_are_written_with_the_plugins_once_they_stand_still() {
    let mut rig = rig_with_a_stretcher_that_has_a_setting();
    set_sharp(&mut rig, true);

    rig.advance(SAVE_DELAY);

    let text = rig
        .shared
        .borrow()
        .saves
        .iter()
        .find(|(file, _)| *file == SavedFile::Plugins)
        .map(|(_, text)| text.clone())
        .expect("the plugins were written");
    assert_eq!(
        crate::persist::plugins_from_text(&text).unwrap().stretchers,
        [PluginSettings {
            plugin: "stretch".into(),
            params: vec![("sharp".into(), ParamValue::Toggle(true))],
        }]
    );
}
