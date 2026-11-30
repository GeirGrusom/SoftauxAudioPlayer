//! Tags and pictures read through real decoder plugins.

mod common;

use std::io::Cursor;
use std::time::Duration;

use image::{ImageFormat, Rgba, RgbaImage};
use softaux_library::TrackRef;
use softaux_library::metadata::TrackMetadata;
use softaux_library::resolve::resolve;
use softaux_library::tags::TagSource;
use softaux_test_fixtures::model::faulty_decoder;
use tempfile::TempDir;

use common::{decoder_tags, pcm_file};

// nornheim: SOFT-25
#[test]
fn tags_of_a_file_are_read_through_the_decoder_that_opens_it() {
    let directory = TempDir::new().unwrap();
    let tags = decoder_tags(directory.path());
    let file = pcm_file(
        &directory.path().join("a.sxpcm"),
        &[("title", "So What"), ("track-number", "1/5")],
        None,
    );

    let raw = tags.metadata(&TrackRef::file(file)).unwrap();

    assert_eq!(
        raw.tags,
        [
            ("title".to_owned(), "So What".to_owned()),
            ("track-number".to_owned(), "1/5".to_owned())
        ]
    );
}

// nornheim: SOFT-25
#[test]
fn duration_of_a_file_comes_from_what_the_decoder_says_about_it() {
    let directory = TempDir::new().unwrap();
    let tags = decoder_tags(directory.path());
    let file = pcm_file(&directory.path().join("a.sxpcm"), &[], None);

    let raw = tags.metadata(&TrackRef::file(file)).unwrap();

    assert_eq!(
        TrackMetadata::from_decoder(&raw.tags, &raw.facts).duration,
        Some(Duration::from_secs(1))
    );
}

// nornheim: SOFT-25/AC6
#[test]
fn picture_stored_in_a_file_is_read_as_its_front_cover() {
    let directory = TempDir::new().unwrap();
    let tags = decoder_tags(directory.path());
    let mut png = Vec::new();
    RgbaImage::from_pixel(4, 4, Rgba([1, 2, 3, 255]))
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .unwrap();
    let file = pcm_file(&directory.path().join("a.sxpcm"), &[], Some(png.clone()));

    let pictures = tags.pictures(&TrackRef::file(file)).unwrap();

    assert_eq!(
        pictures
            .iter()
            .map(|picture| (picture.front_cover, &picture.data))
            .collect::<Vec<_>>(),
        [(true, &png)]
    );
}

// nornheim: SOFT-25/AC12
#[test]
fn file_whose_decoder_fails_to_open_it_gives_the_reason_instead_of_tags() {
    let directory = TempDir::new().unwrap();
    let tags = decoder_tags(directory.path());
    let file = directory
        .path()
        .join(format!("a.{}", faulty_decoder::EXTENSION));
    std::fs::write(&file, b"anything").unwrap();

    let result = tags.metadata(&TrackRef::file(file));

    assert!(
        result.as_ref().is_err_and(|reason| !reason.is_empty()),
        "the result was {result:?}"
    );
}

// nornheim: SOFT-25/AC12
#[test]
fn file_whose_tags_cannot_be_read_still_resolves_for_playback() {
    let directory = TempDir::new().unwrap();
    let tags = decoder_tags(directory.path());
    let track = TrackRef::file(
        directory
            .path()
            .join(format!("a.{}", faulty_decoder::EXTENSION)),
    );
    std::fs::write(&track.path, b"anything").unwrap();
    let _unavailable = tags.metadata(&track);

    assert_eq!(resolve(&track), Ok(track));
}

// nornheim: SOFT-25
#[test]
fn file_no_decoder_accepts_gives_the_reason_instead_of_tags() {
    let directory = TempDir::new().unwrap();
    let tags = decoder_tags(directory.path());
    let file = directory.path().join("notes.txt");
    std::fs::write(&file, b"not audio").unwrap();

    let result = tags.metadata(&TrackRef::file(file));

    assert!(
        result
            .as_ref()
            .is_err_and(|reason| reason.contains("decoder")),
        "the result was {result:?}"
    );
}
