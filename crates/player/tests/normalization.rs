//! Volume normalization in the whole player: files without ReplayGain tags
//! are measured and then played equally loud.

mod acceptance;

use std::f64::consts::TAU;
use std::path::PathBuf;

use softaux_playback_core::core::Command;
use softaux_playback_core::state::{AudioSettings, ReplayGainMode};
use softaux_test_fixtures::Fixture;

use acceptance::{CHANNELS, Player, RATE, write_pcm};

/// The length of each file: three seconds.
const FRAMES: u64 = 3 * RATE as u64;

/// Writes a file of a tone of 1 kHz with this peak, and no tags.
fn tone(player: &Player, name: &str, peak: f64) -> PathBuf {
    let samples: Vec<i32> = (0..FRAMES)
        .flat_map(|frame| {
            let turn = TAU * 1000.0 * frame as f64 / f64::from(RATE);
            [(peak * 32_767.0 * turn.sin()) as i32; CHANNELS]
        })
        .collect();
    let path = player.directory.path().join(name);
    write_pcm(&path, FRAMES, &samples, Vec::new());
    path
}

/// The level of some audio in decibels, as its mean power.
fn level(samples: &[f32]) -> f64 {
    let power: f64 = samples
        .iter()
        .map(|sample| f64::from(*sample).powi(2))
        .sum::<f64>()
        / samples.len() as f64;
    10.0 * power.log10()
}

// nornheim: SOFT-108/AC6
#[test]
fn untagged_quiet_file_and_loud_one_are_heard_at_one_level_once_they_are_measured() {
    let mut player = Player::start(&[Fixture::PcmDecoder]);
    let folder = player.directory.path().join("music");
    std::fs::create_dir(&folder).unwrap();
    // 24 dB apart.
    let quiet = tone(&player, "music/quiet.sxpcm", 0.05);
    let loud = tone(&player, "music/loud.sxpcm", 0.8);
    player.command(Command::SetAudio(AudioSettings {
        replay_gain: ReplayGainMode::Track,
        ..AudioSettings::default()
    }));
    player.command(Command::AddMusicFolder(folder));
    player.wait("both files to be measured", |state| {
        (state.measuring.measured, state.measuring.of) == (2, 2)
    });

    player.play(vec![quiet, loud]);
    player.play_to_the_end();

    // The middle second of each, clear of the change from one to the
    // other.
    let heard = player.heard();
    let second = RATE as usize * CHANNELS;
    let (first, other) = (
        level(&heard[second..2 * second]),
        level(&heard[4 * second..5 * second]),
    );
    assert!(
        (first - other).abs() < 1.0,
        "the quiet file was heard at {first:.2} dB and the loud one at {other:.2} dB"
    );
}
