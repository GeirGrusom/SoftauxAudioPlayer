//! What the player costs when it is doing nothing, and whether what it
//! holds grows over hours.

#![cfg(target_os = "linux")]

mod acceptance;

use std::time::{Duration, Instant};

use softaux_playback_core::core::Command;
use softaux_playback_core::state::{ParamValue, PlayState, Repeat};
use softaux_test_fixtures::Fixture;

use acceptance::Player;

/// Processor time this process has used, in seconds.
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    // The fields after the name, which is in brackets and may hold spaces.
    let fields: Vec<&str> = stat
        .rsplit_once(')')
        .map(|(_, rest)| rest.split_whitespace().collect())
        .unwrap();
    // User and system time, in ticks of a hundredth of a second.
    let ticks: u64 = fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap();
    ticks as f64 / 100.0
}

/// Memory this process holds, in bytes.
fn resident_bytes() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
    let pages: u64 = statm.split_whitespace().nth(1).unwrap().parse().unwrap();
    pages * 4096
}

/// The share of one processor core the player may use with playback
/// stopped and the visualization hidden.
const IDLE_SHARE: f64 = 0.02;

// nornheim: SOFT-37/AC10
#[test]
fn player_with_playback_stopped_and_no_visualization_uses_under_two_hundredths_of_a_core() {
    let mut player = Player::start_on(
        &[Fixture::PcmDecoder, Fixture::Gain, Fixture::Visualizer],
        false,
    );
    // Something is played and stopped, so that this is the player after
    // use and not one that has done nothing yet.
    let (file, _) = player.file(0, 48_000);
    player.add_effect(Fixture::Gain, &[("gain", ParamValue::Number(0.5))]);
    player.play(vec![file]);
    player.play_to_the_end();
    // The device is closed a while after playback stops.
    player.run_for(Duration::from_secs(12));

    let before = cpu_seconds();
    let started = Instant::now();
    std::thread::sleep(Duration::from_secs(10));
    let share = (cpu_seconds() - before) / started.elapsed().as_secs_f64();

    eprintln!("measured: {:.2} % of a core when idle", share * 100.0);
    assert!(share < IDLE_SHARE, "{:.2} % of a core", share * 100.0);
}

/// By how much the memory held at the end of the long run may be above
/// what was held after its first ten minutes.
const GROWTH_ALLOWED: f64 = 0.10;

/// Plays a queue round and round for hours, through an effect and with a
/// visualizer drawing and resized, a folder looked at every minute, and
/// the transport used now and then. Run on its own:
///
/// ```text
/// cargo test -p softaux-player --test acceptance_resources -- --ignored --nocapture
/// ```
///
/// `SOFTAUX_SOAK_MINUTES` sets how long it runs; three hours unless set.
// nornheim: SOFT-37/AC11
#[test]
#[ignore = "runs for hours"]
fn memory_at_the_end_of_a_run_of_hours_is_within_a_tenth_of_what_it_was_after_ten_minutes() {
    let minutes: u64 = std::env::var("SOFTAUX_SOAK_MINUTES")
        .ok()
        .and_then(|minutes| minutes.parse().ok())
        .unwrap_or(180);
    let settled_after = Duration::from_secs(600).min(Duration::from_secs(minutes * 60) / 3);
    let mut player = Player::start_on(
        &[Fixture::PcmDecoder, Fixture::Gain, Fixture::Visualizer],
        false,
    );
    let queue: Vec<_> = (0..8)
        .map(|number| player.file(number, 240_000).0)
        .collect();
    let slot = player.add_effect(Fixture::Gain, &[("gain", ParamValue::Number(0.5))]);
    // `SOFTAUX_SOAK_VISUALIZER=0` runs without a visualizer drawing, to
    // tell what the player holds from what drawing on the GPU holds: see
    // `examples/submit_memory.rs` in the Visualization Host.
    if std::env::var("SOFTAUX_SOAK_VISUALIZER").as_deref() != Ok("0") {
        player.show_visualizer();
    }
    player.command(Command::SetRepeat(Repeat::All));
    player.play(queue);
    player.scan_a_folder(200);

    let started = Instant::now();
    let mut settled = None;
    let mut minute = 0;
    while started.elapsed() < Duration::from_secs(minutes * 60) {
        player.run_for(Duration::from_secs(20));
        player.resize();
        // What a listener does over an evening, a little every minute.
        player.command(Command::Seek(Duration::from_secs(2)));
        player.run_for(Duration::from_secs(20));
        player.command(Command::Next);
        player.plugin(softaux_playback_core::core::PluginCommand::SetBypassed {
            slot,
            bypassed: minute % 2 == 0,
        });
        player.run_for(Duration::from_secs(20));
        // The folder is looked at again as it is. Rewriting its files each
        // time, as this run first did, makes every read a new entry in the
        // Library's cache of tags, and the run then measures that cache
        // filling to its bound of twenty thousand entries.
        player.look_at_the_folder_again(200);
        minute += 1;
        let held = resident_bytes();
        eprintln!(
            "after {:>4} min: {:>7.1} MiB, {:?}",
            started.elapsed().as_secs() / 60,
            held as f64 / 1_048_576.0,
            player.state.transport.state
        );
        if settled.is_none() && started.elapsed() >= settled_after {
            settled = Some(held);
        }
    }
    assert_eq!(
        player.state.transport.state,
        PlayState::Playing,
        "the run is to end still playing"
    );

    let settled = settled.expect("the run lasted long enough to settle") as f64;
    let end = resident_bytes() as f64;
    assert!(
        end <= settled * (1.0 + GROWTH_ALLOWED),
        "{:.1} MiB at the end, {:.1} MiB after the first part",
        end / 1_048_576.0,
        settled / 1_048_576.0
    );
}
