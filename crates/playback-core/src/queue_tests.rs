//! Tests of the queue, the play order and what is prepared to play next.

use std::path::PathBuf;
use std::time::Duration;

use crate::core::{Command, MAX_CONSECUTIVE_FAILURES, Place};
use crate::ports::{EngineReport, Expanded};
use crate::state::{Change, EntryId, Notice, PlayState, Repeat, Transport};
use crate::testing::{Call, Rig, rig, track};

fn ids(numbers: &[u64]) -> Vec<EntryId> {
    numbers.iter().copied().map(EntryId).collect()
}

fn loading(entry: u64) -> Transport {
    Transport {
        state: PlayState::Loading,
        current: Some(EntryId(entry)),
        ..Transport::default()
    }
}

/// The track the library was asked for last.
fn asked_for(rig: &Rig) -> crate::state::TrackRef {
    rig.shared.borrow().requests.last().unwrap().1.clone()
}

fn sources() -> Vec<PathBuf> {
    vec![PathBuf::from("/music/album")]
}

// Edits

// nornheim: SOFT-20/AC1
#[test]
fn remove_takes_the_entries_out_of_the_list() {
    let mut rig = rig(4);

    rig.core.command(Command::Remove(ids(&[2, 3])));

    assert_eq!(rig.list(), [1, 4]);
}

// nornheim: SOFT-20/AC1
#[test]
fn entry_keeps_its_id_when_entries_before_it_are_removed_and_others_added() {
    let mut rig = rig(3);
    let third = rig.core.state().queue.entries[2].clone();

    rig.core.command(Command::Remove(ids(&[1, 2])));
    rig.core.command(Command::Enqueue(vec![track(9)]));

    assert_eq!(rig.core.state().queue.entries[0], third);
}

// nornheim: SOFT-20/AC1
#[test]
fn removing_the_current_entry_while_playing_starts_loading_the_entry_after_it() {
    let mut rig = rig(3);
    rig.playing();

    rig.core.command(Command::Remove(ids(&[1])));

    assert_eq!(rig.core.state().transport, loading(2));
}

// nornheim: SOFT-20/AC1
#[test]
fn removing_the_current_entry_when_it_is_the_last_enters_stopped_with_no_current_entry() {
    let mut rig = rig(1);
    rig.playing();

    rig.core.command(Command::Remove(ids(&[1])));

    assert_eq!(rig.core.state().transport, Transport::default());
}

// nornheim: SOFT-20/AC1
#[test]
fn removing_the_current_entry_when_stopped_makes_the_entry_after_it_current() {
    let mut rig = rig(3);
    rig.playing();
    rig.core.command(Command::Stop);

    rig.core.command(Command::Remove(ids(&[1])));

    assert_eq!(rig.current(), Some(2));
}

// nornheim: SOFT-20/AC5
#[test]
fn removing_the_entry_prepared_to_follow_prepares_the_one_after_it() {
    let mut rig = rig(3);
    rig.playing();
    rig.found();

    rig.core.command(Command::Remove(ids(&[2])));
    rig.found();

    assert_eq!(rig.calls().last(), Some(&Call::SetNext(Some(EntryId(3)))));
}

// nornheim: SOFT-20/AC5
#[test]
fn removing_the_only_entry_that_follows_tells_the_engine_that_nothing_follows() {
    let mut rig = rig(2);
    rig.playing();
    rig.found();

    rig.core.command(Command::Remove(ids(&[2])));

    assert_eq!(rig.calls().last(), Some(&Call::SetNext(None)));
}

// nornheim: SOFT-19/AC11
#[test]
fn remove_of_an_entry_that_is_gone_publishes_no_change() {
    let mut rig = rig(3);
    rig.core.command(Command::Remove(ids(&[2])));
    rig.published();

    rig.core.command(Command::Remove(ids(&[2])));

    assert_eq!(rig.published(), []);
}

// nornheim: SOFT-20/AC1
#[test]
fn move_puts_the_entry_at_the_index() {
    let mut rig = rig(4);

    rig.core.command(Command::Move {
        entry: EntryId(4),
        to: 1,
    });

    assert_eq!(rig.list(), [1, 4, 2, 3]);
}

// nornheim: SOFT-20/AC1
#[test]
fn move_beyond_the_end_puts_the_entry_last() {
    let mut rig = rig(3);

    rig.core.command(Command::Move {
        entry: EntryId(1),
        to: 99,
    });

    assert_eq!(rig.list(), [2, 3, 1]);
}

// nornheim: SOFT-20/AC5
#[test]
fn moving_an_entry_to_directly_after_the_current_one_prepares_it_to_follow() {
    let mut rig = rig(4);
    rig.playing();
    rig.found();

    rig.core.command(Command::Move {
        entry: EntryId(4),
        to: 1,
    });
    rig.found();

    assert_eq!(rig.calls().last(), Some(&Call::SetNext(Some(EntryId(4)))));
}

// nornheim: SOFT-20/AC5
#[test]
fn queue_edit_that_leaves_the_following_entry_the_same_sends_the_engine_nothing() {
    let mut rig = rig(4);
    rig.playing();
    rig.found();
    let mark = rig.call_count();

    rig.core.command(Command::Remove(ids(&[4])));

    assert_eq!(rig.calls_since(mark), []);
}

// nornheim: SOFT-20/AC1
#[test]
fn clear_while_playing_empties_the_list() {
    let mut rig = rig(3);
    rig.playing();

    rig.core.command(Command::Clear);

    assert_eq!(rig.list(), [] as [u64; 0]);
}

// nornheim: SOFT-20/AC1
#[test]
fn clear_while_playing_enters_stopped_with_no_current_entry() {
    let mut rig = rig(3);
    rig.playing();

    rig.core.command(Command::Clear);

    assert_eq!(rig.core.state().transport, Transport::default());
}

// nornheim: SOFT-20/AC1
#[test]
fn clear_while_playing_stops_the_engine() {
    let mut rig = rig(3);
    rig.playing();
    let mark = rig.call_count();

    rig.core.command(Command::Clear);

    assert_eq!(rig.calls_since(mark), [Call::Stop, Call::Resume]);
}

// nornheim: SOFT-20/AC4
#[test]
fn enqueue_next_puts_the_tracks_directly_after_the_current_entry() {
    let mut rig = rig(3);
    rig.playing();

    rig.core
        .command(Command::EnqueueNext(vec![track(8), track(9)]));

    assert_eq!(rig.list(), [1, 4, 5, 2, 3]);
}

// nornheim: SOFT-20/AC4, SOFT-20/AC5
#[test]
fn enqueue_next_replaces_the_entry_prepared_to_follow() {
    let mut rig = rig(3);
    rig.playing();
    rig.found();

    rig.core.command(Command::EnqueueNext(vec![track(8)]));
    rig.found();

    assert_eq!(rig.calls().last(), Some(&Call::SetNext(Some(EntryId(4)))));
}

// nornheim: SOFT-31/AC8
#[test]
fn expanding_an_entry_puts_an_entry_for_each_other_piece_of_its_file_after_it() {
    let mut rig = rig(2);

    rig.core.command(Command::ExpandSubsongs {
        entry: EntryId(1),
        count: 3,
    });

    let pieces: Vec<(std::path::PathBuf, u32)> = rig
        .core
        .state()
        .queue
        .entries
        .iter()
        .map(|entry| (entry.track.path.clone(), entry.track.subsong))
        .collect();
    assert_eq!(
        pieces,
        [
            (track(1).path, 0),
            (track(1).path, 1),
            (track(1).path, 2),
            (track(2).path, 0)
        ]
    );
}

// Sources expanded by the Library

// nornheim: SOFT-20/AC2
#[test]
fn add_asks_the_library_for_the_tracks_in_the_sources() {
    let mut rig = rig(0);

    rig.core.command(Command::Add {
        sources: sources(),
        place: Place::End,
        play: false,
    });

    assert_eq!(rig.shared.borrow().expansions.last().unwrap().1, sources());
}

// nornheim: SOFT-20/AC2
#[test]
fn tracks_found_are_appended_in_the_order_they_arrive() {
    let mut rig = rig(1);
    rig.core.command(Command::Add {
        sources: sources(),
        place: Place::End,
        play: false,
    });

    rig.expanded(vec![track(5), track(6)], false);
    rig.expanded(vec![track(7)], true);

    let tracks: Vec<_> = rig
        .core
        .state()
        .queue
        .entries
        .iter()
        .map(|entry| entry.track.clone())
        .collect();
    assert_eq!(tracks, [track(1), track(5), track(6), track(7)]);
}

// nornheim: SOFT-20/AC2
#[test]
fn first_tracks_found_start_loading_while_the_library_is_still_walking() {
    let mut rig = rig(0);
    rig.core.command(Command::Add {
        sources: sources(),
        place: Place::End,
        play: true,
    });

    rig.expanded(vec![track(5), track(6)], false);

    assert_eq!(rig.core.state().transport, loading(1));
}

// nornheim: SOFT-20/AC2
#[test]
fn later_tracks_found_leave_the_track_that_is_playing_current() {
    let mut rig = rig(0);
    rig.core.command(Command::Add {
        sources: sources(),
        place: Place::End,
        play: true,
    });
    rig.expanded(vec![track(5)], false);

    rig.expanded(vec![track(6)], true);

    assert_eq!(rig.current(), Some(1));
}

// nornheim: SOFT-20/AC2
#[test]
fn tracks_found_to_play_next_keep_their_order_across_deliveries() {
    let mut rig = rig(3);
    rig.playing();
    rig.core.command(Command::Add {
        sources: sources(),
        place: Place::Next,
        play: false,
    });

    rig.expanded(vec![track(5), track(6)], false);
    rig.expanded(vec![track(7)], true);

    assert_eq!(rig.list(), [1, 4, 5, 6, 2, 3]);
}

// nornheim: SOFT-20/AC2
#[test]
fn play_with_an_empty_queue_while_tracks_are_on_their_way_plays_the_first_to_arrive() {
    let mut rig = rig(0);
    rig.core.command(Command::Add {
        sources: sources(),
        place: Place::End,
        play: false,
    });
    rig.core.command(Command::Play);

    rig.expanded(vec![track(5)], true);

    assert_eq!(rig.core.state().transport, loading(1));
}

// nornheim: SOFT-20/AC1
#[test]
fn replace_empties_the_queue() {
    let mut rig = rig(3);
    rig.playing();

    rig.core.command(Command::Replace(sources()));

    assert_eq!(rig.list(), [] as [u64; 0]);
}

// nornheim: SOFT-20/AC1
#[test]
fn replace_plays_the_first_track_found() {
    let mut rig = rig(3);
    rig.playing();
    rig.core.command(Command::Replace(sources()));

    rig.expanded(vec![track(5), track(6)], true);

    assert_eq!(rig.core.state().transport, loading(4));
}

// nornheim: SOFT-20
#[test]
fn clear_tells_the_library_the_tracks_still_being_found_are_not_wanted() {
    let mut rig = rig(1);
    rig.core.command(Command::Add {
        sources: sources(),
        place: Place::End,
        play: false,
    });
    let ticket = rig.shared.borrow().expansions.last().unwrap().0;

    rig.core.command(Command::Clear);

    assert_eq!(rig.shared.borrow().cancelled, [ticket]);
}

// nornheim: SOFT-19/AC12
#[test]
fn tracks_found_for_a_request_since_cleared_leave_the_state_as_it_was() {
    let mut rig = rig(1);
    rig.core.command(Command::Add {
        sources: sources(),
        place: Place::End,
        play: true,
    });
    let ticket = rig.shared.borrow().expansions.last().unwrap().0;
    rig.core.command(Command::Clear);
    let before = rig.core.state().clone();

    rig.core.expanded(Expanded {
        ticket,
        tracks: vec![track(5)],
        done: true,
    });

    assert_eq!(rig.core.state(), &before);
}

// Next and previous

// nornheim: SOFT-20
#[test]
fn next_starts_loading_the_entry_that_follows() {
    let mut rig = rig(3);
    rig.playing();

    rig.core.command(Command::Next);

    assert_eq!(rig.core.state().transport, loading(2));
}

// nornheim: SOFT-20
#[test]
fn next_on_the_last_entry_leaves_the_state_as_it_was() {
    let mut rig = rig(1);
    rig.playing();
    let before = rig.core.state().clone();

    rig.core.command(Command::Next);

    assert_eq!(rig.core.state(), &before);
}

// nornheim: SOFT-20
#[test]
fn next_when_stopped_makes_the_following_entry_current_and_stays_stopped() {
    let mut rig = rig(3);
    rig.playing();
    rig.core.command(Command::Stop);

    rig.core.command(Command::Next);

    assert_eq!(
        rig.core.state().transport,
        Transport {
            current: Some(EntryId(2)),
            ..Transport::default()
        }
    );
}

// nornheim: SOFT-20
#[test]
fn next_when_paused_resumes_the_engine_for_the_following_entry() {
    let mut rig = rig(3);
    rig.playing();
    rig.core.command(Command::Pause);
    let mark = rig.call_count();

    rig.core.command(Command::Next);
    rig.found();

    assert_eq!(
        rig.calls_since(mark),
        [Call::Resume, Call::Play(EntryId(2))]
    );
}

// nornheim: SOFT-20/AC7
#[test]
fn previous_more_than_a_few_seconds_in_goes_to_the_start_of_the_track() {
    let mut rig = rig(3);
    rig.playing_entry(2);
    rig.shared.borrow_mut().position = Some((EntryId(2), 10 * 48_000));

    rig.core.command(Command::Previous);

    assert_eq!(rig.calls().last(), Some(&Call::Seek(0)));
}

// nornheim: SOFT-20/AC7
#[test]
fn previous_more_than_a_few_seconds_in_stays_on_the_current_entry() {
    let mut rig = rig(3);
    rig.playing_entry(2);
    rig.shared.borrow_mut().position = Some((EntryId(2), 10 * 48_000));

    rig.core.command(Command::Previous);

    assert_eq!(
        (rig.current(), rig.core.state().transport.position),
        (Some(2), Duration::ZERO)
    );
}

// nornheim: SOFT-20
#[test]
fn previous_at_the_start_of_a_track_starts_loading_the_entry_before_it() {
    let mut rig = rig(3);
    rig.playing_entry(2);
    rig.shared.borrow_mut().position = Some((EntryId(2), 48_000));

    rig.core.command(Command::Previous);

    assert_eq!(rig.core.state().transport, loading(1));
}

// nornheim: SOFT-20
#[test]
fn previous_at_the_start_of_the_first_entry_goes_to_its_start() {
    let mut rig = rig(3);
    rig.playing();
    rig.shared.borrow_mut().position = Some((EntryId(1), 48_000));

    rig.core.command(Command::Previous);

    assert_eq!(rig.calls().last(), Some(&Call::Seek(0)));
}

// Repeat

// nornheim: SOFT-20/AC4
#[test]
fn repeat_all_prepares_the_first_entry_to_follow_the_last() {
    let mut rig = rig(3);
    rig.core.command(Command::SetRepeat(Repeat::All));

    rig.playing_entry(3);
    rig.found();

    assert_eq!(rig.calls().last(), Some(&Call::SetNext(Some(EntryId(1)))));
}

// nornheim: SOFT-20/AC4
#[test]
fn repeat_one_prepares_the_current_entry_to_follow_itself() {
    let mut rig = rig(3);
    rig.core.command(Command::SetRepeat(Repeat::One));

    rig.playing();
    rig.found();

    assert_eq!(rig.calls().last(), Some(&Call::SetNext(Some(EntryId(1)))));
}

// nornheim: SOFT-20/AC4
#[test]
fn repeat_one_keeps_the_entry_current_when_it_follows_itself() {
    let mut rig = rig(3);
    rig.core.command(Command::SetRepeat(Repeat::One));
    rig.playing();
    rig.found();

    rig.core.report(EngineReport::TrackBoundary {
        from: EntryId(1),
        to: EntryId(1),
    });

    assert_eq!(
        (rig.current(), rig.core.state().transport.state),
        (Some(1), PlayState::Playing)
    );
}

// nornheim: SOFT-20/AC4
#[test]
fn next_under_repeat_one_starts_loading_the_entry_that_follows_in_the_list() {
    let mut rig = rig(3);
    rig.core.command(Command::SetRepeat(Repeat::One));
    rig.playing();

    rig.core.command(Command::Next);

    assert_eq!(rig.core.state().transport, loading(2));
}

// nornheim: SOFT-20/AC4
#[test]
fn next_on_the_last_entry_under_repeat_all_starts_loading_the_first() {
    let mut rig = rig(3);
    rig.core.command(Command::SetRepeat(Repeat::All));
    rig.playing_entry(3);

    rig.core.command(Command::Next);

    assert_eq!(rig.core.state().transport, loading(1));
}

// nornheim: SOFT-20/AC5
#[test]
fn changing_repeat_while_playing_replaces_the_entry_prepared_to_follow() {
    let mut rig = rig(3);
    rig.playing();
    rig.found();

    rig.core.command(Command::SetRepeat(Repeat::One));
    rig.found();

    assert_eq!(rig.calls().last(), Some(&Call::SetNext(Some(EntryId(1)))));
}

// nornheim: SOFT-19/AC2
#[test]
fn repeat_setting_is_published_with_the_queue() {
    let mut rig = rig(1);

    rig.core.command(Command::SetRepeat(Repeat::All));

    assert_eq!(
        rig.published(),
        [Change::Queue(rig.core.state().queue.clone())]
    );
}

// Shuffle

// nornheim: SOFT-20/AC3
#[test]
fn shuffle_order_holds_every_entry_once() {
    let mut rig = rig(20);

    rig.core.command(Command::SetShuffle(true));

    let mut order = rig.core.play_order();
    order.sort();
    assert_eq!(order, ids(&(1..=20).collect::<Vec<_>>()));
}

// nornheim: SOFT-20/AC3
#[test]
fn shuffle_order_differs_from_list_order() {
    let mut rig = rig(20);

    rig.core.command(Command::SetShuffle(true));

    assert_ne!(rig.core.play_order(), ids(&(1..=20).collect::<Vec<_>>()));
}

// nornheim: SOFT-20/AC3
#[test]
fn shuffle_turned_on_while_playing_puts_the_current_entry_first_in_the_order() {
    let mut rig = rig(20);
    rig.playing_entry(12);

    rig.core.command(Command::SetShuffle(true));

    assert_eq!(rig.core.play_order()[0], EntryId(12));
}

// nornheim: SOFT-20/AC3
#[test]
fn next_under_shuffle_starts_loading_the_second_entry_of_the_order() {
    let mut rig = rig(20);
    rig.playing();
    rig.core.command(Command::SetShuffle(true));
    let second = rig.core.play_order()[1];

    rig.core.command(Command::Next);

    assert_eq!(rig.core.state().transport.current, Some(second));
}

// nornheim: SOFT-20/AC3
#[test]
fn previous_under_shuffle_goes_back_through_the_entries_that_were_played() {
    let mut rig = rig(20);
    rig.playing();
    rig.core.command(Command::SetShuffle(true));
    rig.core.command(Command::Next);
    let second_played = rig.core.state().transport.current;
    rig.core.command(Command::Next);

    rig.core.command(Command::Previous);

    assert_eq!(rig.core.state().transport.current, second_played);
}

// nornheim: SOFT-20/AC3
#[test]
fn previous_after_an_entry_played_out_of_turn_under_shuffle_returns_to_the_entry_before_it() {
    let mut rig = rig(20);
    rig.playing();
    rig.core.command(Command::SetShuffle(true));
    // Not the entry that would have followed anyway.
    let out_of_turn = rig.core.play_order()[10];
    rig.core.command(Command::PlayEntry(out_of_turn));

    rig.core.command(Command::Previous);

    assert_eq!(rig.current(), Some(1));
}

// nornheim: SOFT-20/AC3
#[test]
fn entries_added_under_shuffle_are_all_placed_after_the_current_entry_in_the_order() {
    let mut rig = rig(20);
    rig.playing();
    rig.core.command(Command::SetShuffle(true));
    for _ in 0..10 {
        rig.core.command(Command::Next);
    }
    let current = rig.core.state().transport.current.unwrap();

    rig.core
        .command(Command::Enqueue((30..50).map(track).collect()));

    let order = rig.core.play_order();
    let position = |id: EntryId| order.iter().position(|entry| *entry == id).unwrap();
    let earliest_new = (21..=40).map(|id| position(EntryId(id))).min().unwrap();
    assert!(
        earliest_new > position(current),
        "a new entry is at {earliest_new}, the current one at {}",
        position(current)
    );
}

// nornheim: SOFT-20/AC3, SOFT-20/AC4
#[test]
fn enqueue_next_under_shuffle_puts_the_tracks_directly_after_the_current_entry_in_the_order() {
    let mut rig = rig(20);
    rig.playing();
    rig.core.command(Command::SetShuffle(true));

    rig.core
        .command(Command::EnqueueNext(vec![track(30), track(31)]));

    assert_eq!(rig.core.play_order()[..3], ids(&[1, 21, 22]));
}

// nornheim: SOFT-20/AC3
#[test]
fn shuffle_turned_off_prepares_the_entry_after_the_current_one_in_the_list() {
    let mut rig = rig(20);
    rig.playing();
    rig.core.command(Command::SetShuffle(true));
    rig.core.command(Command::PlayEntry(EntryId(7)));
    rig.found();
    rig.core.report(EngineReport::TrackStarted {
        entry: EntryId(7),
        position: 0,
    });

    rig.core.command(Command::SetShuffle(false));

    assert_eq!(asked_for(&rig), track(8));
}

// nornheim: SOFT-20/AC3
#[test]
fn removed_entry_is_taken_out_of_the_shuffle_order() {
    let mut rig = rig(5);
    rig.core.command(Command::SetShuffle(true));

    rig.core.command(Command::Remove(ids(&[3])));

    let mut order = rig.core.play_order();
    order.sort();
    assert_eq!(order, ids(&[1, 2, 4, 5]));
}

// Tracks that cannot be played

// nornheim: SOFT-20/AC6
#[test]
fn entry_that_cannot_follow_is_passed_over_for_the_one_after_it_when_preparing() {
    let mut rig = rig(3);
    rig.playing();

    rig.not_found("the file is missing");

    assert_eq!(asked_for(&rig), track(3));
}

// nornheim: SOFT-20/AC6
#[test]
fn entry_the_engine_cannot_open_ahead_is_passed_over_for_the_one_after_it() {
    let mut rig = rig(3);
    rig.playing();
    rig.found();

    rig.core.report(EngineReport::TrackFailed {
        entry: EntryId(2),
        reason: "no decoder plugin accepts this file".into(),
    });

    assert_eq!(asked_for(&rig), track(3));
}

/// Play, and then one entry after another cannot be found.
fn failing(rig: &mut Rig, failures: u32) {
    rig.core.command(Command::Play);
    for _ in 0..failures {
        rig.not_found("the drive is gone");
    }
}

// nornheim: SOFT-20/AC6
#[test]
fn entries_failing_in_a_row_below_the_limit_keep_playback_moving_through_the_queue() {
    let mut rig = rig(10);

    failing(&mut rig, MAX_CONSECUTIVE_FAILURES - 1);

    assert_eq!(
        rig.core.state().transport,
        loading(u64::from(MAX_CONSECUTIVE_FAILURES))
    );
}

// nornheim: SOFT-20/AC6
#[test]
fn entries_failing_in_a_row_up_to_the_limit_enter_stopped() {
    let mut rig = rig(10);

    failing(&mut rig, MAX_CONSECUTIVE_FAILURES);

    assert_eq!(rig.core.state().transport.state, PlayState::Stopped);
}

// nornheim: SOFT-20/AC6
#[test]
fn stopping_after_failures_in_a_row_is_announced_with_their_number() {
    let mut rig = rig(10);

    failing(&mut rig, MAX_CONSECUTIVE_FAILURES);

    assert_eq!(
        rig.published().last(),
        Some(&Change::Notice(Notice::StoppedAfterFailures {
            failures: MAX_CONSECUTIVE_FAILURES
        }))
    );
}

// nornheim: SOFT-20/AC6
#[test]
fn track_that_plays_starts_the_count_of_failures_in_a_row_again() {
    let mut rig = rig(12);
    failing(&mut rig, MAX_CONSECUTIVE_FAILURES - 1);
    let playable = rig.current().unwrap();
    rig.found();
    rig.core.report(EngineReport::TrackStarted {
        entry: EntryId(playable),
        position: 0,
    });
    rig.core.command(Command::Next);

    for _ in 0..MAX_CONSECUTIVE_FAILURES - 1 {
        rig.not_found("the drive is gone");
    }

    assert_eq!(rig.core.state().transport.state, PlayState::Loading);
}

// nornheim: SOFT-20/AC6
#[test]
fn entries_failing_to_follow_up_to_the_limit_end_in_stopped_when_the_current_track_ends() {
    let mut rig = rig(10);
    rig.playing();
    for _ in 0..MAX_CONSECUTIVE_FAILURES {
        rig.not_found("the drive is gone");
    }

    rig.core.report(EngineReport::EndOfAudio);

    assert_eq!(rig.core.state().transport.state, PlayState::Stopped);
}

// nornheim: SOFT-20/AC6
#[test]
fn play_after_stopping_on_failures_clears_the_marks_for_a_new_attempt() {
    let mut rig = rig(10);
    failing(&mut rig, MAX_CONSECUTIVE_FAILURES);

    rig.core.command(Command::Play);

    let marked = rig
        .core
        .state()
        .queue
        .entries
        .iter()
        .filter(|entry| entry.unplayable.is_some())
        .count();
    assert_eq!(marked, 0);
}
