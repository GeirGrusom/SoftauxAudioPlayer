//! The spectrum analyser the player is bundled with, in the whole player:
//! it is there to choose, it draws while a file plays, and the audio is
//! what it would be without it.
//!
//! These tests need the plugin packages the player's build bundles, which
//! are downloaded and not built here, so they are ignored unless asked for:
//!
//! ```text
//! ci/fetch-plugins.sh
//! cargo test -p softaux-player --test bundled_spectrum -- --ignored
//! ```

mod acceptance;

use std::path::{Path, PathBuf};
use std::time::Duration;

use softaux_playback_core::state::{ParamKind, PluginKind};

use acceptance::{CHANNELS, Player, RATE, as_f32, first_difference, flac, unrepeating};

const SPECTRUM: &str = "org.softaux.visualizer.spectrum";

/// Where `ci/fetch-plugins.sh` puts the packages the player is bundled with.
fn bundled() -> PathBuf {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bundled-plugins");
    assert!(
        directory.is_dir(),
        "the bundled plugins are missing: run ci/fetch-plugins.sh"
    );
    directory
}

/// A FLAC file of three seconds of audio that never repeats, and the audio
/// it holds.
fn flac_file(player: &Player) -> (PathBuf, Vec<i32>) {
    let samples = unrepeating(3 * u64::from(RATE));
    let path = player.directory.path().join("three-seconds.flac");
    std::fs::write(&path, flac::file(RATE, CHANNELS, &samples, &[], None)).unwrap();
    (path, samples)
}

// nornheim: SOFT-54
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn bundled_spectrum_analyser_is_listed_as_a_visualizer_with_a_style_of_four_choices() {
    let player = Player::start_with_bundled(&bundled());

    let analyser = player.state.plugins.get(SPECTRUM).unwrap();

    let params: Vec<(&str, &ParamKind)> = analyser
        .params
        .iter()
        .map(|param| (param.id.as_str(), &param.kind))
        .collect();
    assert_eq!(
        (analyser.kind, params),
        (
            PluginKind::Visualizer,
            vec![(
                "style",
                &ParamKind::Enum {
                    choices: vec![
                        "bars".into(),
                        "line".into(),
                        "heat-map".into(),
                        "grid".into()
                    ],
                    default: 0,
                }
            )]
        )
    );
}

// nornheim: SOFT-54
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn spectrum_analyser_draws_frames_while_a_file_plays() {
    let mut player = Player::start_with_bundled(&bundled());
    let (file, _) = flac_file(&player);
    player.show_visualizer_of(SPECTRUM);

    player.play(vec![file]);
    player.run_for(Duration::from_secs(1));

    // Paced by the display, or by its own cap where there is none: at
    // least a few frames in a second, on the slowest software GPU.
    assert!(
        player.frames_drawn >= 5,
        "{} frames were drawn; notices: {:?}",
        player.frames_drawn,
        player.notices
    );
}

// nornheim: SOFT-54
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn file_played_while_the_spectrum_analyser_draws_is_heard_sample_for_sample() {
    let mut player = Player::start_with_bundled(&bundled());
    let (file, samples) = flac_file(&player);
    player.show_visualizer_of(SPECTRUM);

    player.play(vec![file]);
    player.play_to_the_end();

    assert_eq!(first_difference(&player.heard(), &as_f32(&samples)), None);
}

// nornheim: SOFT-54
#[test]
#[ignore = "needs the bundled plugins, fetched by ci/fetch-plugins.sh"]
fn spectrum_analyser_is_still_drawing_after_the_file_has_played_and_its_area_was_resized() {
    // The area is resized five times a second while the file plays.
    let mut player = Player::start_with_bundled(&bundled());
    let (file, _) = flac_file(&player);
    player.show_visualizer_of(SPECTRUM);
    player.play(vec![file]);
    player.play_to_the_end();
    let drawn = player.frames_drawn;

    player.run_for(Duration::from_millis(500));

    assert!(
        player.frames_drawn > drawn,
        "no frame was drawn after the file ended; notices: {:?}",
        player.notices
    );
}
