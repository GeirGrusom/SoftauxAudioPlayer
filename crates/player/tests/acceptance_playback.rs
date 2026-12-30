//! Glitch-free playback under load: what reaches the device is the queue
//! through the chain, frame for frame, whatever else the player is doing.

mod acceptance;

use std::sync::OnceLock;
use std::time::Duration;

use softaux_playback_core::core::PluginCommand;
use softaux_playback_core::state::{Notice, ParamValue, Visualizer};
use softaux_plugin_host::compile::LoadCounts;
use softaux_plugin_host::diagnostics::Snapshot;
use softaux_test_fixtures::Fixture;
use softaux_test_fixtures::model::gain;

use acceptance::{CHANNELS, Player, as_f32, delayed, first_difference, through_gain, trimmed};

/// The files of the queue: eight, of two and a half seconds each.
const FILES: u64 = 8;
const FRAMES: u64 = 120_000;

/// What came of playing the queue while the player was kept busy.
struct BusyRun {
    heard: Vec<f32>,
    reference: Vec<f32>,
    frames_drawn: u64,
    tags_read: u64,
    resizes: u32,
    frames_during_scan: u64,
    resizes_during_scan: u32,
    software_gpu: bool,
    visualizer: Visualizer,
    visualization_running: bool,
    notices: Vec<Notice>,
    diagnostics: Option<Snapshot>,
    code_loads: LoadCounts,
}

const TAGGED_FILES: u64 = 3000;

/// Plays the queue through a gain of a half. While it plays, a folder is
/// walked and three thousand tags are read, the visualizer draws, and its
/// area is resized five times a second. The run is made once, for the tests
/// that each look at one thing about it.
fn busy_run() -> &'static BusyRun {
    static RUN: OnceLock<BusyRun> = OnceLock::new();
    RUN.get_or_init(|| {
        let mut player = Player::start(&[Fixture::PcmDecoder, Fixture::Gain, Fixture::Visualizer]);
        let mut queue = Vec::new();
        let mut input = Vec::new();
        for number in 0..FILES {
            let (path, samples) = player.file(number, FRAMES);
            queue.push(path);
            input.extend(as_f32(&samples));
        }
        player.add_effect(Fixture::Gain, &[("gain", ParamValue::Number(0.5))]);
        player.show_visualizer();
        player.wait_for_visualizer();
        let frames_before = player.frames_drawn;
        let resizes_before = player.resizes;

        player.play(queue);
        let frames_before_scan = player.frames_drawn;
        let resizes_before_scan = player.resizes;
        player.scan_a_folder(TAGGED_FILES);
        let frames_during_scan = player.frames_drawn - frames_before_scan;
        let resizes_during_scan = player.resizes - resizes_before_scan;
        player.play_to_the_end();

        let diagnostics = player
            .started
            .runtime
            .diagnostics_of(Fixture::Visualizer.id())
            .map(|diagnostics| diagnostics.snapshot());
        BusyRun {
            heard: player.heard(),
            reference: trimmed(&through_gain(&input, 0.5)).to_vec(),
            frames_drawn: player.frames_drawn - frames_before,
            tags_read: player.tags_read,
            resizes: player.resizes - resizes_before,
            frames_during_scan,
            resizes_during_scan,
            software_gpu: player.software_gpu,
            visualizer: player.state.visualizer.clone(),
            visualization_running: player
                .started
                .visualization
                .as_ref()
                .is_some_and(|visualization| visualization.host.is_running()),
            notices: player.notices.clone(),
            diagnostics,
            code_loads: player.started.code.counts(),
        }
    })
}

// nornheim: SOFT-37/AC6
#[test]
fn queue_through_a_chain_reaches_the_device_frame_for_frame_while_the_player_is_busy() {
    let run = busy_run();

    assert_eq!(first_difference(&run.heard, &run.reference), None);
}

// nornheim: SOFT-37/AC6
#[test]
fn every_tag_asked_for_during_the_busy_run_was_read() {
    assert_eq!(busy_run().tags_read, TAGGED_FILES);
}

// nornheim: SOFT-37/AC6
#[test]
fn visualizer_draws_and_the_area_is_resized_while_the_folder_is_scanned() {
    let run = busy_run();

    assert!(
        run.frames_during_scan > 0 && run.resizes_during_scan > 0,
        "during the scan: {} frames and {} resizes; notices: {:?}",
        run.frames_during_scan,
        run.resizes_during_scan,
        run.notices
    );
}

/// Frames a second the visualizer is to keep up through the busy run, with
/// its area resized five times a second: on a GPU, and where the drawing
/// is done on the processor.
const FRAME_RATE_ON_A_GPU: f64 = 50.0;
const FRAME_RATE_IN_SOFTWARE: f64 = 5.0;

// nornheim: SOFT-37/AC6
#[test]
fn visualizer_kept_drawing_through_the_busy_run() {
    let run = busy_run();

    let seconds = (FILES * FRAMES) as f64 / 48_000.0;
    let rate = run.frames_drawn as f64 / seconds;
    let wanted = if run.software_gpu {
        FRAME_RATE_IN_SOFTWARE
    } else {
        FRAME_RATE_ON_A_GPU
    };
    eprintln!(
        "measured: {rate:.1} frames a second (software GPU: {}, wanted over {wanted:.1})",
        run.software_gpu
    );
    assert!(
        rate > wanted,
        "{} frames in {seconds} s, with {} resizes; visualizer: {:?}; host running: {}; notices: {:?}; diagnostics: {:?}; code loads: {:?}",
        run.frames_drawn,
        run.resizes,
        run.visualizer,
        run.visualization_running,
        run.notices,
        run.diagnostics,
        run.code_loads
    );
}

// Chain edits

/// Which rendering of the input a stretch of what was heard is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rendering {
    /// Through the gain fixture at a half.
    HalfGain,
    /// The input itself, as with the effect bypassed or with none in the
    /// chain. The two cannot be told apart by what is heard: a bypassed
    /// effect delays by its latency, and an effect that is removed leaves
    /// what follows where it was in time.
    Unprocessed,
    /// Through the gain fixture as it is when added anew: at unity.
    UnityGain,
}

/// Frames in a stretch that is looked at as one.
const WINDOW: usize = 2400;
/// How far from its place in the input a stretch may be found. An edit that
/// changes the chain's latency moves what follows by that much.
const SLACK: usize = 400;

/// Says for each stretch of `heard` which rendering it is, if any.
fn renderings_heard(heard: &[f32], input: &[f32]) -> Vec<Option<Rendering>> {
    let candidates = [
        (Rendering::HalfGain, through_gain(input, 0.5)),
        (Rendering::Unprocessed, delayed(input, gain::LATENCY_FRAMES)),
        (Rendering::UnityGain, through_gain(input, 1.0)),
    ];
    heard
        .as_chunks::<{ WINDOW * CHANNELS }>()
        .0
        .iter()
        .enumerate()
        .map(|(number, stretch)| {
            let place = number * WINDOW;
            candidates.iter().find_map(|(rendering, audio)| {
                (place.saturating_sub(SLACK)..=place + SLACK)
                    .any(|frame| {
                        audio
                            .get(frame * CHANNELS..)
                            .is_some_and(|from| from.starts_with(stretch))
                    })
                    .then_some(*rendering)
            })
        })
        .collect()
}

/// What came of playing a queue with the chain edited four times on the
/// way: bypassed, brought back, removed, and added anew.
struct EditedRun {
    stretches: Vec<Option<Rendering>>,
}

fn edited_run() -> &'static EditedRun {
    static RUN: OnceLock<EditedRun> = OnceLock::new();
    RUN.get_or_init(|| {
        let mut player = Player::start(&[Fixture::PcmDecoder, Fixture::Gain]);
        let mut queue = Vec::new();
        let mut input = Vec::new();
        for number in 0..5 {
            let (path, samples) = player.file(number, FRAMES);
            queue.push(path);
            input.extend(as_f32(&samples));
        }
        let slot = player.add_effect(Fixture::Gain, &[("gain", ParamValue::Number(0.5))]);
        let between = Duration::from_millis(2200);

        player.play(queue);
        player.run_for(between);
        player.plugin(PluginCommand::SetBypassed {
            slot,
            bypassed: true,
        });
        player.run_for(between);
        player.plugin(PluginCommand::SetBypassed {
            slot,
            bypassed: false,
        });
        player.run_for(between);
        player.plugin(PluginCommand::RemoveSlot(slot));
        player.run_for(between);
        player.add_effect(Fixture::Gain, &[]);
        player.play_to_the_end();

        EditedRun {
            stretches: renderings_heard(&player.heard(), &input),
        }
    })
}

// nornheim: SOFT-37/AC7
#[test]
fn audio_between_chain_edits_is_the_reference_rendering_of_the_chain_in_force() {
    let run = edited_run();

    let mut in_turn: Vec<Rendering> = run.stretches.iter().flatten().copied().collect();
    in_turn.dedup();
    assert_eq!(
        in_turn,
        [
            Rendering::HalfGain,
            Rendering::Unprocessed,
            Rendering::HalfGain,
            Rendering::Unprocessed,
            Rendering::UnityGain
        ],
        "the stretches in full: {:?}",
        run.stretches
    );
}

// nornheim: SOFT-37/AC7
#[test]
fn each_chain_edit_disturbs_no_more_than_a_tenth_of_a_second_of_audio() {
    let run = edited_run();

    // Four edits, and the two ends of the recording.
    let disturbed = run
        .stretches
        .iter()
        .filter(|stretch| stretch.is_none())
        .count();
    assert!(
        disturbed <= 4 * 2 + 2,
        "{disturbed} stretches of {} ms are none of the renderings: {:?}",
        WINDOW * 1000 / 48_000,
        run.stretches
    );
}
