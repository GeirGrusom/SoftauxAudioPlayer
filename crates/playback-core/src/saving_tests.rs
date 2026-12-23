//! Tests of when the state is saved and how it is put back at start.

use std::path::PathBuf;
use std::time::Duration;

use crate::core::{Command, POSITION_INTERVAL, PluginCommand, SAVE_DELAY};
use crate::persist::{
    Saved, SavedFile, SavedPlugins, SavedQueue, SavedSession, SavedSettings, SavedSlot, Unreadable,
    plugins_from_text, queue_from_text, session_from_text, settings_from_text,
};
use crate::ports::{EngineReport, PluginReport};
use crate::state::AudioSettings;
use crate::state::{
    ChainSlot, Change, EntryId, Notice, Origin, Output, ParamValue, PlayState, PluginInfo,
    PluginKind, Plugins, Repeat, ReplayGainMode, SlotId, SlotStatus, Transport,
};
use crate::testing::{Call, Rig, bare, rig, rig_of, track};

const SHORT: Duration = Duration::from_millis(100);

/// The text written last to a file.
fn last_text(rig: &Rig, file: SavedFile) -> String {
    rig.shared
        .borrow()
        .saves
        .iter()
        .rev()
        .find(|(saved, _)| *saved == file)
        .map(|(_, text)| text.clone())
        .expect("the file was written")
}

fn eq_plugin() -> Plugins {
    Plugins {
        installed: vec![PluginInfo {
            id: "eq".into(),
            name: "EQ".into(),
            version: "1.0.0".into(),
            kind: PluginKind::Dsp,
            origin: Origin::Installed,
            author: None,
            description: None,
            license: None,
            works: Vec::new(),
            params: Vec::new(),
            presets: Vec::new(),
            extensions: Vec::new(),
            media_types: Vec::new(),
        }],
        rejected: Vec::new(),
    }
}

// When things are written

// nornheim: SOFT-22/AC7
#[test]
fn change_is_written_once_it_has_stood_for_the_save_delay() {
    let mut rig = rig(1);
    rig.core.command(Command::SetVolume(0.5));

    rig.advance(SAVE_DELAY);

    assert_eq!(rig.saved(), [SavedFile::Settings]);
}

// nornheim: SOFT-22/AC7
#[test]
fn burst_of_changes_is_written_once_holding_the_last_value() {
    let mut rig = rig(1);
    for step in 1..=20u8 {
        rig.core
            .command(Command::SetVolume(f32::from(step) / 100.0));
        rig.advance(SHORT);
    }

    rig.advance(SAVE_DELAY);

    let written: Vec<Output> = rig
        .shared
        .borrow()
        .saves
        .iter()
        .map(|(_, text)| settings_from_text(text).unwrap().output)
        .collect();
    assert_eq!(
        written,
        [Output {
            volume: 0.2,
            muted: false
        }]
    );
}

// nornheim: SOFT-22/AC1
#[test]
fn queue_change_is_written_to_the_queue_file_with_its_tracks() {
    let mut rig = rig(1);
    rig.core.command(Command::Enqueue(vec![track(2)]));
    rig.core.command(Command::SetRepeat(Repeat::All));

    rig.advance(SAVE_DELAY);

    assert_eq!(
        queue_from_text(&last_text(&rig, SavedFile::Queue)),
        Ok(SavedQueue {
            tracks: vec![track(1), track(2)],
            shuffle: false,
            repeat: Repeat::All,
            order: Vec::new(),
        })
    );
}

// nornheim: SOFT-22/AC1
#[test]
fn shuffle_order_is_written_as_places_in_the_queue() {
    let mut rig = rig(5);
    rig.core.command(Command::SetShuffle(true));
    let order: Vec<usize> = rig
        .core
        .play_order()
        .iter()
        .map(|id| (id.0 - 1) as usize)
        .collect();

    rig.advance(SAVE_DELAY);

    assert_eq!(
        queue_from_text(&last_text(&rig, SavedFile::Queue))
            .unwrap()
            .order,
        order
    );
}

// nornheim: SOFT-22/AC1
#[test]
fn chain_change_is_written_to_the_plugins_file() {
    let mut rig = rig(0);
    rig.core
        .report(EngineReport::Plugin(PluginReport::Scanned(eq_plugin())));
    rig.core.command(Command::Plugin(PluginCommand::AddSlot {
        plugin: "eq".into(),
        at: None,
    }));

    rig.advance(SAVE_DELAY);

    let chain = plugins_from_text(&last_text(&rig, SavedFile::Plugins))
        .unwrap()
        .chain;
    assert_eq!(
        chain
            .iter()
            .map(|saved| saved.slot.plugin.as_str())
            .collect::<Vec<_>>(),
        ["eq"]
    );
}

// nornheim: SOFT-22/AC1
#[test]
fn entry_becoming_current_is_written_to_the_session_file() {
    let mut rig = rig(3);
    rig.core.command(Command::PlayEntry(EntryId(2)));

    rig.advance(SAVE_DELAY);

    assert_eq!(
        session_from_text(&last_text(&rig, SavedFile::Session))
            .unwrap()
            .current,
        Some(1)
    );
}

// nornheim: SOFT-22/AC1
#[test]
fn position_is_written_every_interval_while_a_track_plays() {
    let mut rig = rig(1);
    rig.playing();
    rig.advance(SAVE_DELAY);
    rig.saved();
    rig.shared.borrow_mut().position = Some((EntryId(1), 5 * 48_000));

    rig.advance(POSITION_INTERVAL);

    assert_eq!(
        session_from_text(&last_text(&rig, SavedFile::Session)),
        Ok(SavedSession {
            current: Some(0),
            position: Duration::from_secs(5),
        })
    );
}

// Closing

// nornheim: SOFT-22/AC1
#[test]
fn shutdown_writes_every_file_and_waits_for_the_store() {
    let mut rig = rig(1);

    rig.core.shutdown();

    assert_eq!(
        (rig.saved(), rig.shared.borrow().flushes),
        (SavedFile::ALL.to_vec(), 1)
    );
}

// nornheim: SOFT-22
#[test]
fn shutdown_while_playing_pauses_the_engine() {
    let mut rig = rig(1);
    rig.playing();
    let mark = rig.call_count();

    rig.core.shutdown();

    assert_eq!(rig.calls_since(mark), [Call::Pause]);
}

// nornheim: SOFT-22/AC1
#[test]
fn shutdown_writes_the_state_the_chains_plugins_want_kept() {
    let mut rig = rig(0);
    rig.core
        .report(EngineReport::Plugin(PluginReport::Scanned(eq_plugin())));
    rig.core.command(Command::Plugin(PluginCommand::AddSlot {
        plugin: "eq".into(),
        at: None,
    }));
    rig.shared.borrow_mut().states_at_shutdown = vec![(SlotId(1), vec![9, 8, 7])];

    rig.core.shutdown();

    let chain = plugins_from_text(&last_text(&rig, SavedFile::Plugins))
        .unwrap()
        .chain;
    assert_eq!(chain[0].state, Some(vec![9, 8, 7]));
}

// Starting

fn saved_queue() -> Saved {
    Saved {
        queue: Some(SavedQueue {
            tracks: vec![track(1), track(2), track(3)],
            shuffle: false,
            repeat: Repeat::One,
            order: Vec::new(),
        }),
        session: Some(SavedSession {
            current: Some(1),
            position: Duration::from_secs(30),
        }),
        ..Saved::default()
    }
}

fn restored(saved: Saved, unreadable: Vec<Unreadable>) -> Rig {
    let (mut core, shared, now) = bare();
    core.restore(saved, unreadable);
    rig_of(core, shared, now)
}

// nornheim: SOFT-22/AC8
#[test]
fn restored_queue_holds_the_saved_tracks_and_repeat_setting() {
    let rig = restored(saved_queue(), Vec::new());

    let queue = &rig.core.state().queue;
    assert_eq!(
        (
            queue
                .entries
                .iter()
                .map(|entry| entry.track.clone())
                .collect::<Vec<_>>(),
            queue.repeat
        ),
        (vec![track(1), track(2), track(3)], Repeat::One)
    );
}

// nornheim: SOFT-22/AC8
#[test]
fn restored_player_is_paused_at_the_saved_entry_and_position() {
    let rig = restored(saved_queue(), Vec::new());

    assert_eq!(
        rig.core.state().transport,
        Transport {
            state: PlayState::Paused,
            current: Some(EntryId(2)),
            position: Duration::from_secs(30),
            ..Transport::default()
        }
    );
}

// nornheim: SOFT-22/AC8
#[test]
fn play_after_a_restore_plays_the_entry_from_the_saved_position() {
    let mut rig = restored(saved_queue(), Vec::new());
    rig.core.command(Command::Play);

    rig.found();

    assert_eq!(
        rig.calls().last(),
        Some(&Call::PlayFrom(EntryId(2), 30 * 48_000))
    );
}

// nornheim: SOFT-22/AC8
#[test]
fn seek_after_a_restore_moves_where_play_starts_from() {
    let mut rig = restored(saved_queue(), Vec::new());
    rig.core.command(Command::Seek(Duration::from_secs(10)));
    rig.core.command(Command::Play);

    rig.found();

    assert_eq!(
        rig.calls().last(),
        Some(&Call::PlayFrom(EntryId(2), 10 * 48_000))
    );
}

// nornheim: SOFT-22/AC1
#[test]
fn restored_shuffle_order_is_the_saved_one() {
    let mut saved = saved_queue();
    let queue = saved.queue.as_mut().unwrap();
    queue.shuffle = true;
    queue.order = vec![2, 0, 1];

    let rig = restored(saved, Vec::new());

    assert_eq!(rig.core.play_order(), [EntryId(3), EntryId(1), EntryId(2)]);
}

// nornheim: SOFT-22
#[test]
fn restored_shuffle_order_that_does_not_fit_the_queue_is_replaced_by_one_of_every_entry() {
    let mut saved = saved_queue();
    let queue = saved.queue.as_mut().unwrap();
    queue.shuffle = true;
    queue.order = vec![0, 0, 7];

    let rig = restored(saved, Vec::new());

    let mut order = rig.core.play_order();
    order.sort();
    assert_eq!(order, [EntryId(1), EntryId(2), EntryId(3)]);
}

// nornheim: SOFT-22/AC1, SOFT-34/AC5
#[test]
fn restored_volume_and_audio_settings_are_given_to_the_engine() {
    let (mut core, shared, _) = bare();
    shared.borrow_mut().calls.clear();
    let audio = AudioSettings {
        device: Some("headphones".into()),
        buffer_ms: 300,
        ..AudioSettings::default()
    };

    core.restore(
        Saved {
            settings: Some(SavedSettings {
                music_folders: Vec::new(),
                audio: audio.clone(),
                output: Output {
                    volume: 0.25,
                    muted: true,
                },
                ui: Vec::new(),
            }),
            ..Saved::default()
        },
        Vec::new(),
    );

    assert_eq!(
        shared.borrow().calls,
        [
            Call::SetVolume(0.25),
            Call::SetMuted(true),
            Call::SetAudio(audio)
        ]
    );
}

fn slot(id: u64, status: SlotStatus) -> SavedSlot {
    SavedSlot {
        slot: ChainSlot {
            id: SlotId(id),
            plugin: "eq".into(),
            version: "1.0.0".into(),
            params: Vec::new(),
            bypassed: false,
            status,
        },
        state: Some(vec![id as u8]),
    }
}

fn saved_chain() -> Saved {
    Saved {
        plugins: Some(SavedPlugins {
            chain: vec![
                slot(4, SlotStatus::Preparing),
                slot(6, SlotStatus::SwitchedOff("it trapped".into())),
            ],
            ..SavedPlugins::default()
        }),
        ..Saved::default()
    }
}

// nornheim: SOFT-22/AC1
#[test]
fn restored_slot_is_made_ready_with_its_saved_state_when_the_plugins_are_found() {
    let mut rig = restored(saved_chain(), Vec::new());

    rig.core
        .report(EngineReport::Plugin(PluginReport::Scanned(eq_plugin())));

    let prepares: Vec<Call> = rig
        .calls()
        .into_iter()
        .filter(|call| matches!(call, Call::Prepare { .. }))
        .collect();
    assert_eq!(
        prepares,
        [Call::Prepare {
            slot: 4,
            plugin: "eq".into(),
            params: Vec::<ParamValue>::new(),
            state: Some(vec![4]),
        }]
    );
}

// nornheim: SOFT-21/AC4
#[test]
fn slot_switched_off_before_the_restart_is_still_switched_off_with_its_reason() {
    let mut rig = restored(saved_chain(), Vec::new());

    rig.core
        .report(EngineReport::Plugin(PluginReport::Scanned(eq_plugin())));

    assert_eq!(
        rig.core.state().chain[1].status,
        SlotStatus::SwitchedOff("it trapped".into())
    );
}

// nornheim: SOFT-22
#[test]
fn slot_added_after_a_restore_gets_an_id_above_the_restored_ones() {
    let mut rig = restored(saved_chain(), Vec::new());
    rig.core
        .report(EngineReport::Plugin(PluginReport::Scanned(eq_plugin())));

    rig.core.command(Command::Plugin(PluginCommand::AddSlot {
        plugin: "eq".into(),
        at: None,
    }));

    assert_eq!(rig.core.state().chain.last().unwrap().id, SlotId(7));
}

// nornheim: SOFT-22/AC9
#[test]
fn file_that_could_not_be_read_is_announced_to_a_subscriber() {
    let unreadable = Unreadable {
        file: PathBuf::from("/config/queue.toml"),
        moved_to: Some(PathBuf::from("/config/queue.toml.unreadable")),
        reason: "it is not valid TOML".into(),
    };
    let (mut core, _, _) = bare();
    core.restore(Saved::default(), vec![unreadable]);
    let (subscriber, changes) = std::sync::mpsc::channel();

    core.subscribe(subscriber);

    assert_eq!(
        changes.try_iter().nth(1),
        Some(Change::Notice(Notice::SavedStateUnreadable {
            file: PathBuf::from("/config/queue.toml"),
            moved_to: Some(PathBuf::from("/config/queue.toml.unreadable")),
            reason: "it is not valid TOML".into(),
        }))
    );
}

// What the user interface asks to have kept

fn ui_setting(key: &str, value: &str) -> Command {
    Command::SetUiSetting {
        key: key.into(),
        value: value.into(),
    }
}

// nornheim: SOFT-30/AC10
#[test]
fn ui_setting_is_kept_under_its_key_and_published_with_the_settings() {
    let mut rig = rig(0);

    rig.core.command(ui_setting("window.width", "1024"));

    assert_eq!(
        rig.published(),
        [Change::Settings(crate::state::Settings {
            ui: vec![("window.width".into(), "1024".into())],
        })]
    );
}

// nornheim: SOFT-30/AC10
#[test]
fn ui_setting_given_again_replaces_the_value_kept() {
    let mut rig = rig(0);
    rig.core.command(ui_setting("pane", "queue"));

    rig.core.command(ui_setting("pane", "files"));

    assert_eq!(rig.core.state().settings.ui("pane"), Some("files"));
}

// nornheim: SOFT-30/AC10
#[test]
fn ui_setting_is_written_to_the_settings_file() {
    let mut rig = rig(0);
    rig.core.command(ui_setting("pane", "files"));

    rig.advance(SAVE_DELAY);

    assert_eq!(
        settings_from_text(&last_text(&rig, SavedFile::Settings))
            .unwrap()
            .ui,
        [("pane".to_owned(), "files".to_owned())]
    );
}

// nornheim: SOFT-30/AC10
#[test]
fn restored_ui_settings_are_in_the_state_a_subscriber_is_sent() {
    let rig = restored(
        Saved {
            settings: Some(SavedSettings {
                music_folders: Vec::new(),
                audio: AudioSettings::default(),
                output: Output::default(),
                ui: vec![("pane".into(), "files".into())],
            }),
            ..Saved::default()
        },
        Vec::new(),
    );

    assert_eq!(rig.core.state().settings.ui("pane"), Some("files"));
}

// Play before the plugins have been found

// nornheim: SOFT-30
#[test]
fn play_before_the_plugins_are_known_enters_loading_and_asks_for_nothing_yet() {
    let (mut core, shared, now) = bare();
    core.wait_for_plugins();
    core.command(Command::Enqueue(vec![track(1)]));
    let mut rig = rig_of(core, shared, now);

    rig.core.command(Command::Play);

    assert_eq!(
        (
            rig.core.state().transport.state,
            rig.shared.borrow().requests.len()
        ),
        (PlayState::Loading, 0)
    );
}

// nornheim: SOFT-30
#[test]
fn entry_waiting_for_the_plugins_is_asked_for_when_they_have_been_found() {
    let (mut core, shared, now) = bare();
    core.wait_for_plugins();
    core.command(Command::Enqueue(vec![track(1)]));
    let mut rig = rig_of(core, shared, now);
    rig.core.command(Command::Play);

    rig.core
        .report(EngineReport::Plugin(PluginReport::Scanned(eq_plugin())));

    assert_eq!(rig.shared.borrow().requests.last().unwrap().1, track(1));
}

/// Saved settings with volume normalization on.
fn normalizing() -> SavedSettings {
    SavedSettings {
        output: Output::default(),
        audio: AudioSettings {
            replay_gain: ReplayGainMode::Track,
            ..AudioSettings::default()
        },
        ui: Vec::new(),
        music_folders: Vec::new(),
    }
}

// nornheim: SOFT-108/AC5
#[test]
fn restored_queue_is_named_to_the_library_from_the_entry_after_the_saved_one() {
    let mut saved = saved_queue();
    saved.settings = Some(normalizing());

    let rig = restored(saved, Vec::new());

    assert_eq!(rig.shared.borrow().ahead, [vec![track(3)]]);
}

// nornheim: SOFT-107/AC7
#[test]
fn library_is_told_to_measure_when_the_saved_settings_have_normalization_on() {
    let saved = Saved {
        settings: Some(normalizing()),
        ..Saved::default()
    };

    let rig = restored(saved, Vec::new());

    assert_eq!(rig.shared.borrow().measuring, [true]);
}
