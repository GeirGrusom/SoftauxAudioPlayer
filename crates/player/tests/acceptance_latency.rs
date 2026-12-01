//! How soon a command is heard: the time from the command to the first
//! frame the device takes that differs from what it would have taken.
//!
//! The times are by the clock: from when the command is given to when the
//! device takes the frame, which is when a listener would hear it. The
//! device takes ten milliseconds at a time.

mod acceptance;

use std::time::{Duration, Instant};

use softaux_playback_core::core::{Command, Place, PluginCommand, Target};
use softaux_playback_core::state::ParamValue;
use softaux_test_fixtures::Fixture;

use acceptance::{Player, RATE, as_f32, through_gain};

/// Transport commands and the volume are to be heard within this.
const TRANSPORT: Duration = Duration::from_millis(100);

/// A change to the chain or to a parameter is made where the audio is
/// rendered, ahead of the device by the rendered-audio buffer, 150 ms. It
/// is to be heard within that and this margin, which covers the block being
/// rendered when the change arrives, the control thread's turn, and the
/// device's ten milliseconds.
const BUFFER: Duration = Duration::from_millis(150);
const MARGIN: Duration = Duration::from_millis(100);

/// Prints the time measured, for a run with `--nocapture` to show the
/// figures behind the limits.
fn measured(after: &Duration) {
    let test = std::thread::current();
    eprintln!("measured: {} after {after:?}", test.name().unwrap_or("?"));
}

/// A player with one file of twenty seconds in the queue, not yet played,
/// and the file's audio.
fn with_a_file(plugins: &[Fixture]) -> (Player, Vec<f32>) {
    let mut player = Player::start(plugins);
    let (file, samples) = player.file(0, 20 * u64::from(RATE));
    player.command(Command::Add {
        sources: vec![file],
        place: Place::End,
        play: false,
    });
    player.wait("the file to be in the queue", |state| {
        state.queue.entries.len() == 1
    });
    (player, as_f32(&samples))
}

/// How long after `given` the device took the sample at this place.
fn heard_after(player: &Player, given: Instant, sample: usize) -> Duration {
    player
        .recording
        .taken_at(sample)
        .expect("the sample is in the recording")
        .saturating_duration_since(given)
}

/// Plays, and returns where in the recording the audio began.
fn play(player: &mut Player) -> usize {
    player.command(Command::Play);
    player.run_for(Duration::from_millis(1500));
    player
        .recording
        .from(0)
        .iter()
        .position(|sample| *sample != 0.0)
        .expect("something was heard")
}

/// How long after `given` the device took the first sample that differs
/// from `reference`, which the recording has followed from `began` on.
/// `mark` is a place in the recording from before the command.
fn differs_after(
    player: &Player,
    began: usize,
    (mark, given): (usize, Instant),
    reference: &[f32],
) -> Duration {
    let heard = player.recording.from(began);
    let from = mark.saturating_sub(began);
    let first = heard
        .iter()
        .zip(reference)
        .skip(from)
        .position(|(heard, reference)| heard != reference)
        .expect("the command was heard within the time waited");
    heard_after(player, given, began + from + first)
}

/// A place in the recording that is behind the present, and the present.
fn now(player: &Player) -> (usize, Instant) {
    // Two blocks back: the device may be taking one as this is read.
    (player.recording.len().saturating_sub(1920), Instant::now())
}

// nornheim: SOFT-37/AC9
#[test]
fn play_is_heard_within_a_hundred_milliseconds() {
    let (mut player, _) = with_a_file(&[Fixture::PcmDecoder]);
    let given = Instant::now();

    let began = play(&mut player);

    let after = heard_after(&player, given, began);
    measured(&after);
    assert!(after <= TRANSPORT, "heard after {after:?}");
}

// nornheim: SOFT-37/AC9
#[test]
fn pause_is_heard_within_a_hundred_milliseconds() {
    let (mut player, audio) = with_a_file(&[Fixture::PcmDecoder]);
    let began = play(&mut player);
    let mark = now(&player);

    player.command(Command::Pause);
    player.run_for(Duration::from_millis(600));

    let after = differs_after(&player, began, mark, &audio);
    measured(&after);
    assert!(after <= TRANSPORT, "heard after {after:?}");
}

// nornheim: SOFT-37/AC9
#[test]
fn playing_on_after_a_pause_is_heard_within_a_hundred_milliseconds() {
    let (mut player, _) = with_a_file(&[Fixture::PcmDecoder]);
    play(&mut player);
    player.command(Command::Pause);
    player.run_for(Duration::from_millis(600));
    let mark = player.recording.len();
    let given = Instant::now();

    player.command(Command::Play);
    player.run_for(Duration::from_millis(600));

    let first = player
        .recording
        .from(mark)
        .iter()
        .position(|sample| *sample != 0.0)
        .expect("something was heard");
    let after = heard_after(&player, given, mark + first);
    measured(&after);
    assert!(after <= TRANSPORT, "heard after {after:?}");
}

// nornheim: SOFT-37/AC9
#[test]
fn seek_is_heard_within_a_hundred_milliseconds() {
    let (mut player, audio) = with_a_file(&[Fixture::PcmDecoder]);
    let began = play(&mut player);
    let mark = now(&player);

    player.command(Command::Seek(Duration::from_secs(12)));
    player.run_for(Duration::from_millis(600));

    let after = differs_after(&player, began, mark, &audio);
    measured(&after);
    assert!(after <= TRANSPORT, "heard after {after:?}");
}

// nornheim: SOFT-37/AC9
#[test]
fn audio_from_the_position_sought_is_heard_within_a_hundred_milliseconds() {
    let mut player = Player::start(&[Fixture::PcmDecoder]);
    let frames = 20 * u64::from(RATE);
    let samples = acceptance::unrepeating(frames);
    let file = player.directory.path().join("unrepeating.sxpcm");
    acceptance::write_pcm(&file, frames, &samples, Vec::new());
    let audio = as_f32(&samples);
    player.command(Command::Add {
        sources: vec![file],
        place: Place::End,
        play: false,
    });
    player.wait("the file to be in the queue", |state| {
        state.queue.entries.len() == 1
    });
    play(&mut player);
    let (mark, given) = now(&player);
    let target = 12 * RATE as usize;

    player.command(Command::Seek(Duration::from_secs(12)));
    player.run_for(Duration::from_millis(800));

    // The first frames after a seek are faded in; the place found is the
    // first where the file from the position sought is heard as it is.
    let heard = player.recording.from(mark);
    let sought = &audio[target * 2..(target + RATE as usize) * 2];
    let first = (0..heard.len().saturating_sub(64))
        .step_by(2)
        .find(|place| {
            sought
                .as_chunks::<2>()
                .0
                .iter()
                .position(|frame| frame[..] == heard[*place..*place + 2])
                .is_some_and(|frame| sought[frame * 2..].starts_with(&heard[*place..*place + 64]))
        })
        .expect("the file from the position sought was heard");
    let after = heard_after(&player, given, mark + first);
    measured(&after);
    assert!(after <= TRANSPORT, "heard after {after:?}");
}

// nornheim: SOFT-37/AC9
#[test]
fn volume_is_heard_within_a_hundred_milliseconds() {
    let (mut player, audio) = with_a_file(&[Fixture::PcmDecoder]);
    let began = play(&mut player);
    let mark = now(&player);

    player.command(Command::SetVolume(0.5));
    player.run_for(Duration::from_millis(600));

    let after = differs_after(&player, began, mark, &audio);
    measured(&after);
    assert!(after <= TRANSPORT, "heard after {after:?}");
}

/// A player playing a file through the gain fixture at unity, with the
/// slot, where the audio began, and what is heard for as long as nothing
/// is changed.
fn through_an_effect() -> (
    Player,
    softaux_playback_core::state::SlotId,
    usize,
    Vec<f32>,
) {
    let (mut player, audio) = with_a_file(&[Fixture::PcmDecoder, Fixture::Gain]);
    let slot = player.add_effect(Fixture::Gain, &[]);
    let began = play(&mut player);
    let reference = through_gain(&audio, 1.0);
    let reference = acceptance::trimmed(&reference).to_vec();
    (player, slot, began, reference)
}

// nornheim: SOFT-37/AC9
#[test]
fn parameter_change_is_heard_within_the_rendered_buffer_and_the_margin() {
    let (mut player, slot, began, reference) = through_an_effect();
    let mark = now(&player);

    player.plugin(PluginCommand::SetParam {
        target: Target::Slot(slot),
        param: "gain".into(),
        value: ParamValue::Number(0.5),
    });
    player.run_for(Duration::from_millis(800));

    let after = differs_after(&player, began, mark, &reference);
    measured(&after);
    assert!(after <= BUFFER + MARGIN, "heard after {after:?}");
}

// nornheim: SOFT-37/AC9
#[test]
fn chain_edit_is_heard_within_the_rendered_buffer_and_the_margin() {
    let (mut player, slot, began, reference) = through_an_effect();
    let mark = now(&player);

    player.plugin(PluginCommand::SetBypassed {
        slot,
        bypassed: true,
    });
    player.run_for(Duration::from_millis(800));

    let after = differs_after(&player, began, mark, &reference);
    measured(&after);
    assert!(after <= BUFFER + MARGIN, "heard after {after:?}");
}

// nornheim: SOFT-37
#[test]
fn parameter_change_is_heard_no_sooner_than_the_audio_already_rendered_allows() {
    let (mut player, slot, began, reference) = through_an_effect();
    let mark = now(&player);

    player.plugin(PluginCommand::SetParam {
        target: Target::Slot(slot),
        param: "gain".into(),
        value: ParamValue::Number(0.5),
    });
    player.run_for(Duration::from_millis(800));

    // What was rendered before the change is still played as it was.
    let after = differs_after(&player, began, mark, &reference);
    measured(&after);
    assert!(after >= Duration::from_millis(50), "heard after {after:?}");
}
