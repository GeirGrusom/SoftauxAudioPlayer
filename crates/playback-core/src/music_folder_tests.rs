//! Tests of the music folders: the setting, what the Library is given, and
//! what it says back.

use std::path::PathBuf;

use crate::core::{Command, SAVE_DELAY};
use crate::persist::{Saved, SavedFile, SavedSettings, settings_from_text};
use crate::ports::{EngineReport, FolderNews, FolderReport, PluginReport};
use crate::state::{Change, FolderStatus, MusicFolder, Notice, Plugins, Scan};
use crate::testing::{Rig, bare, fixture_path, rig, rig_of};

fn folder(path: &str) -> MusicFolder {
    MusicFolder::new(fixture_path(path))
}

fn add(rig: &mut Rig, path: &str) {
    rig.core
        .command(Command::AddMusicFolder(fixture_path(path)));
}

/// A rig with these music folders, and nothing published yet.
fn with_folders(paths: &[&str]) -> Rig {
    let mut rig = rig(0);
    for path in paths {
        add(&mut rig, path);
    }
    rig.published();
    rig
}

/// The music folders the Library was given last.
fn given(rig: &Rig) -> Option<Vec<PathBuf>> {
    rig.shared.borrow().music_folders.last().cloned()
}

fn paths(paths: &[&str]) -> Vec<PathBuf> {
    paths.iter().map(|path| fixture_path(path)).collect()
}

fn restored_with(folders: &[&str]) -> Rig {
    let (mut core, shared, now) = bare();
    core.restore(
        Saved {
            settings: Some(SavedSettings {
                music_folders: paths(folders),
                ..SavedSettings::default()
            }),
            ..Saved::default()
        },
        Vec::new(),
    );
    rig_of(core, shared, now)
}

// nornheim: SOFT-82/AC1
#[test]
fn music_folder_added_is_published_as_one_the_library_has_not_looked_at() {
    let mut rig = rig(0);

    add(&mut rig, "/music");

    assert_eq!(
        rig.published(),
        [Change::MusicFolders(vec![folder("/music")])]
    );
}

// nornheim: SOFT-82/AC1
#[test]
fn music_folder_added_is_written_to_the_settings_file() {
    let mut rig = rig(0);
    add(&mut rig, "/music");

    rig.advance(SAVE_DELAY);

    let text = rig.shared.borrow().saves.last().cloned();
    assert_eq!(
        text.map(|(file, text)| (file, settings_from_text(&text).unwrap().music_folders)),
        Some((SavedFile::Settings, paths(&["/music"])))
    );
}

// nornheim: SOFT-82/AC1
#[test]
fn music_folders_saved_are_in_the_state_after_a_restart() {
    let rig = restored_with(&["/music", "/mnt/more"]);

    assert_eq!(
        rig.core.state().music_folders,
        [folder("/music"), folder("/mnt/more")]
    );
}

// nornheim: SOFT-82/AC1
#[test]
fn music_folder_given_relative_is_kept_under_the_working_directory() {
    let mut rig = rig(0);

    add(&mut rig, "music");

    assert_eq!(
        rig.core.state().music_folders,
        [MusicFolder::new(
            std::env::current_dir().unwrap().join("music")
        )]
    );
}

// nornheim: SOFT-82/AC3
#[test]
fn music_folder_given_relative_is_removed_under_the_working_directory() {
    let mut rig = rig(0);
    add(&mut rig, "music");

    rig.core.command(Command::RemoveMusicFolder("music".into()));

    assert_eq!(rig.core.state().music_folders, []);
}

// nornheim: SOFT-82/AC1
#[test]
fn music_folder_added_is_given_to_the_library_with_the_others() {
    let mut rig = with_folders(&["/music"]);

    add(&mut rig, "/mnt/more");

    assert_eq!(given(&rig), Some(paths(&["/music", "/mnt/more"])));
}

// nornheim: SOFT-82/AC2
#[test]
fn music_folder_added_a_second_time_leaves_the_state_as_it_was() {
    let mut rig = with_folders(&["/music"]);
    let before = rig.core.state().clone();

    add(&mut rig, "/music");

    assert_eq!(rig.core.state(), &before);
}

// nornheim: SOFT-82/AC2
#[test]
fn folder_inside_a_music_folder_leaves_the_state_as_it_was_when_added() {
    let mut rig = with_folders(&["/music"]);
    let before = rig.core.state().clone();

    add(&mut rig, "/music/jazz");

    assert_eq!(rig.core.state(), &before);
}

// nornheim: SOFT-82/AC2
#[test]
fn folder_whose_name_begins_like_a_music_folders_is_a_music_folder_of_its_own() {
    let mut rig = with_folders(&["/music"]);

    add(&mut rig, "/music-videos");

    assert_eq!(
        rig.core.state().music_folders,
        [folder("/music"), folder("/music-videos")]
    );
}

// nornheim: SOFT-82/AC2
#[test]
fn folder_that_holds_music_folders_takes_their_place_when_added() {
    let mut rig = with_folders(&["/music/jazz", "/mnt/more", "/music/rock"]);

    add(&mut rig, "/music");

    assert_eq!(
        rig.core.state().music_folders,
        [folder("/mnt/more"), folder("/music")]
    );
}

// nornheim: SOFT-82/AC3
#[test]
fn music_folder_removed_is_published_as_gone() {
    let mut rig = with_folders(&["/music", "/mnt/more"]);

    rig.core
        .command(Command::RemoveMusicFolder(fixture_path("/music")));

    assert_eq!(
        rig.published(),
        [Change::MusicFolders(vec![folder("/mnt/more")])]
    );
}

// nornheim: SOFT-82/AC3
#[test]
fn library_is_given_the_music_folders_without_the_one_removed() {
    let mut rig = with_folders(&["/music", "/mnt/more"]);

    rig.core
        .command(Command::RemoveMusicFolder(fixture_path("/music")));

    assert_eq!(given(&rig), Some(paths(&["/mnt/more"])));
}

// nornheim: SOFT-82/AC3
#[test]
fn removing_a_folder_that_is_not_a_music_folder_leaves_the_state_as_it_was() {
    let mut rig = with_folders(&["/music"]);
    let before = rig.core.state().clone();

    rig.core
        .command(Command::RemoveMusicFolder(fixture_path("/elsewhere")));

    assert_eq!(rig.core.state(), &before);
}

// nornheim: SOFT-82/AC3
#[test]
fn music_folders_written_after_one_is_removed_are_the_ones_left() {
    let mut rig = with_folders(&["/music", "/mnt/more"]);
    rig.core
        .command(Command::RemoveMusicFolder(fixture_path("/music")));

    rig.advance(SAVE_DELAY);

    let text = rig.shared.borrow().saves.last().cloned().unwrap().1;
    assert_eq!(
        settings_from_text(&text).unwrap().music_folders,
        paths(&["/mnt/more"])
    );
}

// nornheim: SOFT-82/AC4
#[test]
fn library_is_given_the_saved_music_folders_when_the_player_starts() {
    let rig = restored_with(&["/music", "/mnt/more"]);

    assert_eq!(given(&rig), Some(paths(&["/music", "/mnt/more"])));
}

// nornheim: SOFT-82/AC5
#[test]
fn music_folder_the_library_has_read_is_published_as_read() {
    let mut rig = with_folders(&["/music", "/mnt/more"]);

    rig.core.music_folder_reported(FolderReport {
        folder: fixture_path("/mnt/more"),
        news: FolderNews::Status(FolderStatus::Read),
    });

    assert_eq!(
        rig.published(),
        [Change::MusicFolders(vec![
            folder("/music"),
            MusicFolder {
                status: FolderStatus::Read,
                ..folder("/mnt/more")
            },
        ])]
    );
}

// nornheim: SOFT-82/AC5
#[test]
fn music_folder_that_cannot_be_watched_is_published_with_the_reason() {
    let mut rig = with_folders(&["/music"]);

    rig.core.music_folder_reported(FolderReport {
        folder: fixture_path("/music"),
        news: FolderNews::Unwatched("the limit on watches was reached".into()),
    });

    assert_eq!(
        rig.core.state().music_folders[0].unwatched.as_deref(),
        Some("the limit on watches was reached")
    );
}

// nornheim: SOFT-82/AC5
#[test]
fn music_folder_that_is_not_there_is_published_as_missing() {
    let mut rig = with_folders(&["/music"]);

    rig.core.music_folder_reported(FolderReport {
        folder: fixture_path("/music"),
        news: FolderNews::Status(FolderStatus::Missing),
    });

    assert_eq!(
        rig.core.state().music_folders[0].status,
        FolderStatus::Missing
    );
}

// nornheim: SOFT-82/AC5
#[test]
fn report_of_a_folder_that_is_no_longer_a_music_folder_leaves_the_state_as_it_was() {
    let mut rig = with_folders(&["/music"]);
    let before = rig.core.state().clone();

    rig.core.music_folder_reported(FolderReport {
        folder: fixture_path("/removed"),
        news: FolderNews::Status(FolderStatus::Read),
    });

    assert_eq!(rig.core.state(), &before);
}

// nornheim: SOFT-82/AC5
#[test]
fn what_the_library_says_of_a_music_folder_is_not_written_to_the_settings_file() {
    let mut rig = with_folders(&["/music"]);
    rig.advance(SAVE_DELAY);
    let written = rig.shared.borrow().saves.len();
    rig.core.music_folder_reported(FolderReport {
        folder: fixture_path("/music"),
        news: FolderNews::Status(FolderStatus::Read),
    });

    rig.advance(SAVE_DELAY);

    assert_eq!(rig.shared.borrow().saves.len(), written);
}

// nornheim: SOFT-82/AC5
#[test]
fn progress_of_the_scan_is_published() {
    let mut rig = rig(0);

    rig.core.scan_reported(Scan::Reading {
        read: 40,
        left: 960,
    });

    assert_eq!(
        rig.published(),
        [Change::Scan(Scan::Reading {
            read: 40,
            left: 960
        })]
    );
}

// nornheim: SOFT-82/AC5
#[test]
fn subscriber_that_comes_later_is_sent_the_music_folders_as_the_library_last_reported_them() {
    let mut rig = with_folders(&["/music"]);
    rig.core.music_folder_reported(FolderReport {
        folder: fixture_path("/music"),
        news: FolderNews::Status(FolderStatus::Read),
    });
    let (subscriber, changes) = std::sync::mpsc::channel();

    rig.core.subscribe(subscriber);

    let Ok(Change::Everything(state)) = changes.try_recv() else {
        panic!("the first change was not the whole state");
    };
    assert_eq!(
        state.music_folders,
        [MusicFolder {
            status: FolderStatus::Read,
            ..folder("/music")
        }]
    );
}

// nornheim: SOFT-82
#[test]
fn scan_command_asks_the_library_to_scan() {
    let mut rig = rig(0);

    rig.core.command(Command::ScanMusicFolders);

    assert_eq!(rig.shared.borrow().scans, 1);
}

// nornheim: SOFT-83/AC1
#[test]
fn library_is_told_that_the_formats_may_have_changed_when_the_plugins_have_been_found() {
    let mut rig = rig(0);

    rig.core.report(EngineReport::Plugin(PluginReport::Scanned(
        Plugins::default(),
    )));

    assert_eq!(rig.shared.borrow().format_changes, 1);
}

fn unwatched(rig: &mut Rig, folder: &str, reason: &str) {
    rig.core.music_folder_reported(FolderReport {
        folder: fixture_path(folder),
        news: FolderNews::Unwatched(reason.into()),
    });
}

fn notices(changes: &[Change]) -> Vec<Notice> {
    changes
        .iter()
        .filter_map(|change| match change {
            Change::Notice(notice) => Some(notice.clone()),
            _ => None,
        })
        .collect()
}

// nornheim: SOFT-84/AC7
#[test]
fn music_folder_that_stops_being_watched_is_announced_with_the_reason() {
    let mut rig = with_folders(&["/music"]);

    unwatched(
        &mut rig,
        "/music",
        "the limit on watched folders was reached",
    );

    assert_eq!(
        notices(&rig.published()),
        [Notice::MusicFolderUnwatched {
            folder: fixture_path("/music"),
            reason: "the limit on watched folders was reached".into(),
        }]
    );
}

// nornheim: SOFT-84/AC8
#[test]
fn music_folder_reported_as_not_watched_a_second_time_is_announced_once() {
    let mut rig = with_folders(&["/music"]);
    unwatched(
        &mut rig,
        "/music",
        "the limit on watched folders was reached",
    );

    unwatched(
        &mut rig,
        "/music",
        "the limit on watched folders was reached",
    );

    assert_eq!(notices(&rig.published()).len(), 1);
}

// nornheim: SOFT-84/AC8
#[test]
fn music_folder_that_is_not_watched_keeps_what_the_library_said_of_its_contents() {
    let mut rig = with_folders(&["/music"]);
    rig.core.music_folder_reported(FolderReport {
        folder: fixture_path("/music"),
        news: FolderNews::Status(FolderStatus::Read),
    });

    unwatched(
        &mut rig,
        "/music",
        "the limit on watched folders was reached",
    );

    assert_eq!(rig.core.state().music_folders[0].status, FolderStatus::Read);
}

// nornheim: SOFT-84/AC6
#[test]
fn music_folder_that_is_watched_again_is_published_without_a_reason() {
    let mut rig = with_folders(&["/music"]);
    unwatched(
        &mut rig,
        "/music",
        "the limit on watched folders was reached",
    );

    rig.core.music_folder_reported(FolderReport {
        folder: fixture_path("/music"),
        news: FolderNews::Watched,
    });

    assert_eq!(rig.core.state().music_folders[0].unwatched, None);
}

// nornheim: SOFT-84/AC7
#[test]
fn subscriber_that_comes_later_is_told_of_a_music_folder_that_is_not_watched() {
    let mut rig = with_folders(&["/music"]);
    unwatched(
        &mut rig,
        "/music",
        "the limit on watched folders was reached",
    );
    let (subscriber, changes) = std::sync::mpsc::channel();

    rig.core.subscribe(subscriber);

    let told: Vec<Change> = changes.try_iter().collect();
    assert_eq!(
        notices(&told),
        [Notice::MusicFolderUnwatched {
            folder: fixture_path("/music"),
            reason: "the limit on watched folders was reached".into(),
        }]
    );
}

// nornheim: SOFT-82/AC2
#[test]
fn music_folder_named_with_a_stroke_at_its_end_is_the_folder_without_it() {
    let mut rig = rig(0);

    add(&mut rig, "/music/Stellaris/");

    assert_eq!(rig.core.state().music_folders, [folder("/music/Stellaris")]);
}

// nornheim: SOFT-82/AC2
#[test]
fn music_folder_saved_with_a_stroke_at_its_end_is_given_to_the_library_without_it() {
    let rig = restored_with(&["/music/Stellaris/"]);

    assert_eq!(given(&rig), Some(paths(&["/music/Stellaris"])));
}
