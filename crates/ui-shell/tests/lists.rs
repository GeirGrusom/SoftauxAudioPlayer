//! The queue, files and playlist views.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model};
use softaux_library::TrackRef;
use softaux_library::folder::FolderListing;
use softaux_library::metadata::TrackMetadata;
use softaux_library::playlist::{EntryStatus, Item, Playlist, PlaylistEntry, Target};
use softaux_library::reading::Priority;
use softaux_library::service::{LibraryEvent, PlaylistRequest};
use softaux_playback_core::core::{Command, Place};
use softaux_playback_core::state::{
    Change, DecoderConfig, EntryId, Origin, PluginInfo, PluginKind, Plugins, State,
};
use softaux_ui_shell::shell::{Dialog, DialogResult};
use softaux_ui_shell::ui;

use common::{MUSIC, PLAYLISTS, Request, Rig, playing, queue, showing, track};

fn queue_view(rig: &Rig) -> ui::QueueView<'_> {
    rig.shell.window().global::<ui::QueueView>()
}

fn files_view(rig: &Rig) -> ui::FilesView<'_> {
    rig.shell.window().global::<ui::FilesView>()
}

fn playlists_view(rig: &Rig) -> ui::PlaylistsView<'_> {
    rig.shell.window().global::<ui::PlaylistsView>()
}

fn open(rig: &Rig, pane: &str) {
    rig.shell
        .window()
        .global::<ui::Shell>()
        .set_pane(pane.into());
}

fn tags(title: &str, subsongs: u32) -> LibraryEvent {
    LibraryEvent::Metadata {
        ticket: 0,
        track: track(1),
        result: Ok(Arc::new(TrackMetadata {
            title: Some(title.into()),
            artist: Some("Miles Davis".into()),
            duration: Some(Duration::from_secs(187)),
            format_name: "FLAC".into(),
            sample_rate: 44_100,
            other: vec![("composer".into(), "Miles Davis".into())],
            subsongs,
            ..TrackMetadata::default()
        })),
    }
}

// The queue: tags for what is in view

fn asked_for_tags(rig: &Rig, priority: Priority) -> Vec<TrackRef> {
    rig.requests
        .borrow()
        .iter()
        .filter_map(|request| match request {
            Request::Metadata(_, track, asked) if *asked == priority => Some(track.clone()),
            _ => None,
        })
        .collect()
}

// nornheim: SOFT-31/AC2
#[test]
fn tags_are_asked_for_the_rows_in_view() {
    let rig = showing(State {
        queue: queue(100),
        ..State::default()
    });

    queue_view(&rig).invoke_visible(10, 12);

    assert_eq!(
        asked_for_tags(&rig, Priority::Visible),
        [track(11), track(12), track(13)]
    );
}

// nornheim: SOFT-31/AC2
#[test]
fn tags_asked_for_rows_that_scroll_out_of_view_are_withdrawn() {
    let rig = showing(State {
        queue: queue(100),
        ..State::default()
    });
    queue_view(&rig).invoke_visible(10, 11);
    let asked: Vec<u64> = rig
        .requests
        .borrow()
        .iter()
        .filter_map(|request| match request {
            Request::Metadata(ticket, ..) => Some(*ticket),
            _ => None,
        })
        .collect();

    queue_view(&rig).invoke_visible(50, 51);

    let withdrawn: Vec<u64> = rig
        .requests
        .borrow()
        .iter()
        .filter_map(|request| match request {
            Request::Cancel(ticket) if asked.contains(ticket) => Some(*ticket),
            _ => None,
        })
        .collect();
    assert_eq!(withdrawn.len(), 2);
}

// nornheim: SOFT-31/AC2
#[test]
fn row_in_view_whose_tags_are_known_is_not_asked_for_again() {
    let rig = showing(State {
        queue: queue(3),
        ..State::default()
    });
    rig.shell.library_event(tags("So What", 1));

    queue_view(&rig).invoke_visible(0, 0);

    assert_eq!(asked_for_tags(&rig, Priority::Visible), []);
}

// nornheim: SOFT-31/AC2
#[test]
fn row_shows_title_and_length_once_its_tags_arrive() {
    let rig = showing(State {
        queue: queue(3),
        ..State::default()
    });

    rig.shell.library_event(tags("So What", 1));

    let row = queue_view(&rig).get_rows().row_data(0).unwrap();
    assert_eq!(
        (
            row.title.as_str(),
            row.subtitle.as_str(),
            row.duration.as_str()
        ),
        ("So What", "Miles Davis", "3:07")
    );
}

// nornheim: SOFT-31/AC1
#[test]
fn rows_of_a_queue_of_fifty_thousand_are_made_well_within_a_frame() {
    let rig = showing(State {
        queue: queue(50_000),
        ..State::default()
    });
    let rows = queue_view(&rig).get_rows();

    // What a hundred frames of scrolling ask for: thirty rows each, from
    // all over the queue.
    let started = Instant::now();
    let mut made = 0;
    for frame in 0..100 {
        for row in 0..30 {
            made += usize::from(rows.row_data(frame * 499 + row).is_some());
        }
    }
    let each_frame = started.elapsed() / 100;

    assert!(
        made == 3000 && each_frame < Duration::from_millis(4),
        "{made} rows were made, in {each_frame:?} for each frame"
    );
}

// nornheim: SOFT-31/AC1
#[test]
fn queue_of_fifty_thousand_has_a_row_for_each_entry() {
    let rig = showing(State {
        queue: queue(50_000),
        ..State::default()
    });

    assert_eq!(queue_view(&rig).get_rows().row_count(), 50_000);
}

// The queue: editing

// nornheim: SOFT-31/AC3
#[test]
fn unplayable_entry_is_shown_with_the_reason() {
    let mut state = playing();
    state.queue.entries[0].unplayable = Some("the file is missing".into());

    let rig = showing(state);

    assert_eq!(
        queue_view(&rig).get_rows().row_data(0).unwrap().problem,
        "the file is missing"
    );
}

// nornheim: SOFT-31/AC3
#[test]
fn remove_button_removes_the_entry_of_the_row_picked() {
    let rig = showing(playing());
    queue_view(&rig).set_selected(2);

    rig.activate("Remove from queue");

    assert_eq!(rig.commands(), [Command::Remove(vec![EntryId(3)])]);
}

// nornheim: SOFT-31/AC3
#[test]
fn clear_button_clears_the_queue() {
    let rig = showing(playing());

    rig.activate("Clear queue");

    assert_eq!(rig.commands(), [Command::Clear]);
}

// nornheim: SOFT-31/AC3
#[test]
fn move_down_button_moves_the_entry_one_place_on() {
    let rig = showing(playing());
    queue_view(&rig).set_selected(0);

    rig.activate("Move down");

    assert_eq!(
        rig.commands(),
        [Command::Move {
            entry: EntryId(1),
            to: 1
        }]
    );
}

// nornheim: SOFT-31/AC3
#[test]
fn dragging_a_row_to_another_place_moves_its_entry_there() {
    let rig = showing(playing());

    // What the list reports when the first row is let go over the third.
    queue_view(&rig).invoke_move(0, 2);

    assert_eq!(
        rig.commands(),
        [Command::Move {
            entry: EntryId(1),
            to: 2
        }]
    );
}

// The queue: track details

fn details(rig: &Rig) -> Vec<(String, String)> {
    queue_view(rig)
        .get_details()
        .iter()
        .map(|row| (row.name.to_string(), row.value.to_string()))
        .collect()
}

// nornheim: SOFT-31/AC8
#[test]
fn details_show_every_tag_and_the_format_of_the_row_picked() {
    let rig = showing(playing());
    rig.shell.library_event(tags("So What", 1));
    queue_view(&rig).set_selected(0);

    queue_view(&rig).invoke_picked(0);

    let file = track(1).path.to_string_lossy().into_owned();
    assert_eq!(
        details(&rig),
        [
            ("title", "So What"),
            ("artist", "Miles Davis"),
            ("composer", "Miles Davis"),
            (":duration", "3:07"),
            (":format", "FLAC"),
            (":sample-rate", "44100 Hz"),
            (":file", file.as_str()),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
    );
}

// nornheim: SOFT-31/AC8
#[test]
fn details_of_a_track_without_tags_show_its_file() {
    let rig = showing(playing());
    queue_view(&rig).set_selected(0);

    queue_view(&rig).invoke_picked(0);

    let file = track(1).path.to_string_lossy().into_owned();
    assert_eq!(details(&rig), [(":file".to_owned(), file)]);
}

// nornheim: SOFT-31/AC8
#[test]
fn details_of_a_file_with_several_pieces_show_how_many() {
    let rig = showing(playing());
    rig.shell.library_event(tags("Module", 4));
    queue_view(&rig).set_selected(0);

    queue_view(&rig).invoke_picked(0);

    assert_eq!(queue_view(&rig).get_subsongs(), 4);
}

// nornheim: SOFT-31/AC8
#[test]
fn expanding_a_file_with_several_pieces_asks_for_an_entry_for_each() {
    let rig = showing(playing());
    rig.shell.library_event(tags("Module", 4));
    queue_view(&rig).set_selected(0);

    queue_view(&rig).invoke_expand_subsongs(0);

    assert_eq!(
        rig.commands(),
        [Command::ExpandSubsongs {
            entry: EntryId(1),
            count: 4
        }]
    );
}

// Files

fn listing_ticket(rig: &Rig) -> u64 {
    rig.last_ticket(|request| match request {
        Request::ListFolder(ticket, _) => Some(*ticket),
        _ => None,
    })
}

fn listed(rig: &Rig) -> Vec<PathBuf> {
    rig.requests
        .borrow()
        .iter()
        .filter_map(|request| match request {
            Request::ListFolder(_, folder) => Some(folder.clone()),
            _ => None,
        })
        .collect()
}

/// A shell whose files view shows a folder with an album and two files.
fn browsing() -> Rig {
    let rig = showing(playing());
    open(&rig, "files");
    rig.shell.library_event(LibraryEvent::FolderListed {
        ticket: listing_ticket(&rig),
        folder: MUSIC.into(),
        result: Ok(FolderListing {
            folders: vec![format!("{MUSIC}/Kind of Blue").into()],
            files: vec![
                format!("{MUSIC}/a.flac").into(),
                format!("{MUSIC}/b.flac").into(),
            ],
        }),
    });
    rig
}

// nornheim: SOFT-31/AC4
#[test]
fn files_view_starts_in_the_music_folder() {
    let rig = showing(playing());

    assert_eq!(listed(&rig), [PathBuf::from(MUSIC)]);
}

// nornheim: SOFT-31/AC4
#[test]
fn folder_is_shown_with_its_folders_before_its_files() {
    let rig = browsing();

    let rows: Vec<(String, bool)> = files_view(&rig)
        .get_rows()
        .iter()
        .map(|row| (row.name.to_string(), row.is_folder))
        .collect();
    assert_eq!(
        rows,
        [
            ("Kind of Blue".to_owned(), true),
            ("a.flac".to_owned(), false),
            ("b.flac".to_owned(), false)
        ]
    );
}

// nornheim: SOFT-31/AC4
#[test]
fn activating_a_folder_row_lists_that_folder() {
    let rig = browsing();

    rig.activate("Kind of Blue");

    assert_eq!(
        listed(&rig).last(),
        Some(&PathBuf::from(format!("{MUSIC}/Kind of Blue")))
    );
}

// nornheim: SOFT-31/AC4
#[test]
fn up_button_lists_the_parent_folder() {
    let rig = browsing();

    rig.activate("Parent folder");

    assert_eq!(listed(&rig).last(), Some(&PathBuf::from("/home/listener")));
}

// nornheim: SOFT-31/AC4
#[test]
fn refresh_button_lists_the_folder_again() {
    let rig = browsing();

    rig.activate("Refresh");

    assert_eq!(listed(&rig), [PathBuf::from(MUSIC), PathBuf::from(MUSIC)]);
}

// nornheim: SOFT-31/AC4
#[test]
fn listing_that_arrives_for_a_folder_no_longer_shown_is_left_unshown() {
    let rig = browsing();
    let old = listing_ticket(&rig);
    rig.activate("Kind of Blue");

    rig.shell.library_event(LibraryEvent::FolderListed {
        ticket: old,
        folder: MUSIC.into(),
        result: Ok(FolderListing::default()),
    });

    assert_eq!(files_view(&rig).get_rows().row_count(), 3);
}

// nornheim: SOFT-31/AC4
#[test]
fn folder_that_cannot_be_read_is_shown_with_the_reason() {
    let rig = showing(playing());

    rig.shell.library_event(LibraryEvent::FolderListed {
        ticket: listing_ticket(&rig),
        folder: MUSIC.into(),
        result: Err("Permission denied".into()),
    });

    assert_eq!(files_view(&rig).get_problem(), "Permission denied");
}

// nornheim: SOFT-31/AC4
#[test]
fn add_to_queue_adds_the_row_picked_at_the_end() {
    let rig = browsing();
    files_view(&rig).set_selected(1);

    rig.activate("Add to queue");

    assert_eq!(
        rig.commands(),
        [Command::Add {
            sources: vec![format!("{MUSIC}/a.flac").into()],
            place: Place::End,
            play: false,
        }]
    );
}

// nornheim: SOFT-31/AC4
#[test]
fn play_now_adds_the_row_picked_after_the_current_entry_and_plays_it() {
    let rig = browsing();
    files_view(&rig).set_selected(0);

    rig.activate("Play now");

    assert_eq!(
        rig.commands(),
        [Command::Add {
            sources: vec![format!("{MUSIC}/Kind of Blue").into()],
            place: Place::Next,
            play: true,
        }]
    );
}

// nornheim: SOFT-31/AC4
#[test]
fn play_next_adds_the_row_picked_after_the_current_entry() {
    let rig = browsing();
    files_view(&rig).set_selected(2);

    rig.activate("Play next");

    assert_eq!(
        rig.commands(),
        [Command::Add {
            sources: vec![format!("{MUSIC}/b.flac").into()],
            place: Place::Next,
            play: false,
        }]
    );
}

fn decoder(id: &str, extensions: &[&str]) -> PluginInfo {
    PluginInfo {
        id: id.into(),
        name: id.into(),
        version: "1.0.0".into(),
        kind: PluginKind::Decoder,
        origin: Origin::Bundled,
        author: None,
        description: None,
        license: None,
        works: Vec::new(),
        params: Vec::new(),
        presets: Vec::new(),
        extensions: extensions
            .iter()
            .map(|extension| (*extension).to_owned())
            .collect(),
        media_types: Vec::new(),
    }
}

// nornheim: SOFT-31/AC7
#[test]
fn open_files_asks_for_the_platforms_dialog_with_the_enabled_decoders_extensions() {
    let mut state = playing();
    state.plugins = Plugins {
        installed: vec![decoder("mp3", &["mp3"]), decoder("flac", &["flac", "fla"])],
        rejected: Vec::new(),
    };
    state.decoders = vec![DecoderConfig {
        plugin: "mp3".into(),
        enabled: false,
        params: Vec::new(),
    }];
    let rig = showing(state);
    open(&rig, "files");

    rig.activate("Open files");

    assert_eq!(
        *rig.dialogs.borrow(),
        [Dialog::OpenFiles {
            extensions: vec!["fla".into(), "flac".into()]
        }]
    );
}

// nornheim: SOFT-31
#[test]
fn files_chosen_in_the_dialog_are_added_and_played() {
    let rig = showing(playing());

    rig.shell
        .dialog_result(DialogResult::Files(vec!["/elsewhere/c.flac".into()]));

    assert_eq!(
        rig.commands(),
        [Command::Add {
            sources: vec!["/elsewhere/c.flac".into()],
            place: Place::End,
            play: true,
        }]
    );
}

// nornheim: SOFT-31/AC4
#[test]
fn folder_chosen_in_the_dialog_is_listed() {
    let rig = showing(playing());

    rig.shell
        .dialog_result(DialogResult::Folder("/media/usb".into()));

    assert_eq!(listed(&rig).last(), Some(&PathBuf::from("/media/usb")));
}

// Playlists

fn playlist_requests(rig: &Rig) -> Vec<PlaylistRequest> {
    rig.requests
        .borrow()
        .iter()
        .filter_map(|request| match request {
            Request::Playlist(_, request) => Some(request.clone()),
            _ => None,
        })
        .collect()
}

fn mix() -> Playlist {
    Playlist {
        items: vec![
            Item::Entry(PlaylistEntry {
                target: Target::Track(track(1)),
                title: Some("Miles Davis - So What".into()),
                duration: Some(Duration::from_secs(187)),
            }),
            Item::Comment("#EXTGRP:Slow".into()),
            Item::Entry(PlaylistEntry::track(track(2))),
            Item::Entry(PlaylistEntry {
                target: Target::Url("https://example.com/stream".into()),
                title: None,
                duration: None,
            }),
        ],
    }
}

/// A shell whose playlists view lists two playlists and shows the first.
fn with_playlists() -> Rig {
    let rig = showing(playing());
    open(&rig, "playlists");
    rig.shell.library_event(LibraryEvent::Playlists {
        ticket: 0,
        result: Ok(vec!["Mix".into(), "Evening".into()]),
    });
    rig.activate("Mix");
    let ticket = rig.last_ticket(|request| match request {
        Request::Playlist(ticket, PlaylistRequest::Load(_)) => Some(*ticket),
        _ => None,
    });
    rig.shell.library_event(LibraryEvent::PlaylistLoaded {
        ticket,
        result: Ok((
            mix(),
            vec![
                EntryStatus::Present,
                EntryStatus::Missing,
                EntryStatus::Unsupported,
            ],
        )),
    });
    rig.requests.borrow_mut().clear();
    rig
}

// nornheim: SOFT-31/AC5
#[test]
fn playlists_are_asked_for_when_the_window_opens() {
    let rig = showing(playing());

    assert_eq!(playlist_requests(&rig), [PlaylistRequest::List]);
}

// nornheim: SOFT-31/AC5
#[test]
fn playlists_are_listed_by_name() {
    let rig = with_playlists();

    let names: Vec<String> = playlists_view(&rig)
        .get_names()
        .iter()
        .map(|name| name.to_string())
        .collect();
    assert_eq!(names, ["Mix", "Evening"]);
}

// nornheim: SOFT-31/AC5
#[test]
fn picking_a_playlist_shows_its_entries_by_title_or_file_name() {
    let rig = with_playlists();

    let titles: Vec<String> = playlists_view(&rig)
        .get_entries()
        .iter()
        .map(|row| row.title.to_string())
        .collect();
    assert_eq!(
        titles,
        [
            "Miles Davis - So What",
            "02 Track.flac",
            "https://example.com/stream"
        ]
    );
}

// nornheim: SOFT-31
#[test]
fn entry_whose_file_is_missing_is_flagged_missing() {
    let rig = with_playlists();

    let flags: Vec<(bool, bool)> = playlists_view(&rig)
        .get_entries()
        .iter()
        .map(|row| (row.missing, row.unsupported))
        .collect();
    assert_eq!(flags, [(false, false), (true, false), (false, true)]);
}

// nornheim: SOFT-31/AC5
#[test]
fn play_button_puts_the_playlist_in_the_queues_place() {
    let rig = with_playlists();

    rig.activate("Play playlist");

    assert_eq!(
        rig.commands(),
        [Command::Replace(vec![
            format!("{PLAYLISTS}/Mix.m3u8").into()
        ])]
    );
}

// nornheim: SOFT-31/AC5
#[test]
fn add_button_adds_the_playlist_to_the_queue() {
    let rig = with_playlists();

    rig.activate("Add playlist to queue");

    assert_eq!(
        rig.commands(),
        [Command::Add {
            sources: vec![format!("{PLAYLISTS}/Mix.m3u8").into()],
            place: Place::End,
            play: false,
        }]
    );
}

// nornheim: SOFT-31/AC5
#[test]
fn saving_the_queue_as_a_playlist_saves_its_tracks_under_the_name() {
    let rig = with_playlists();

    playlists_view(&rig).invoke_save_queue_as(" Favourites ".into());

    assert_eq!(
        playlist_requests(&rig),
        [PlaylistRequest::Save {
            name: "Favourites".into(),
            playlist: Playlist::of_tracks([track(1), track(2), track(3)]),
        }]
    );
}

// nornheim: SOFT-31/AC5
#[test]
fn queue_saved_as_a_playlist_carries_the_titles_and_lengths_that_are_known() {
    let rig = with_playlists();
    rig.shell.library_event(tags("So What", 1));

    playlists_view(&rig).invoke_save_queue_as("Favourites".into());

    let Some(PlaylistRequest::Save { playlist, .. }) = playlist_requests(&rig).pop() else {
        panic!("the queue was not saved");
    };
    let first = playlist.entries().next().unwrap();
    assert_eq!(
        (first.title.as_deref(), first.duration),
        (
            Some("Miles Davis - So What"),
            Some(Duration::from_secs(187))
        )
    );
}

// nornheim: SOFT-31/AC5
#[test]
fn renaming_a_playlist_asks_the_library_to_rename_it() {
    let rig = with_playlists();

    playlists_view(&rig).invoke_rename(0, "Morning".into());

    assert_eq!(
        playlist_requests(&rig),
        [PlaylistRequest::Rename {
            name: "Mix".into(),
            new_name: "Morning".into(),
        }]
    );
}

// nornheim: SOFT-31/AC5
#[test]
fn delete_button_asks_the_library_to_delete_the_playlist_picked() {
    let rig = with_playlists();

    rig.activate("Delete playlist");

    assert_eq!(
        playlist_requests(&rig),
        [PlaylistRequest::Delete("Mix".into())]
    );
}

// nornheim: SOFT-31/AC5
#[test]
fn removing_an_entry_saves_the_playlist_without_it_and_keeps_its_comments() {
    let rig = with_playlists();

    playlists_view(&rig).invoke_remove_entry(1);

    let mut expected = mix();
    expected.items.remove(2);
    assert_eq!(
        playlist_requests(&rig),
        [PlaylistRequest::Save {
            name: "Mix".into(),
            playlist: expected,
        }]
    );
}

// nornheim: SOFT-31/AC5
#[test]
fn moving_an_entry_saves_the_playlist_in_the_new_order() {
    let rig = with_playlists();

    playlists_view(&rig).invoke_move_entry(2, 0);

    let Some(PlaylistRequest::Save { playlist, .. }) = playlist_requests(&rig).pop() else {
        panic!("the playlist was not saved");
    };
    let first = playlist.entries().next().unwrap();
    assert_eq!(
        first.target,
        Target::Url("https://example.com/stream".into())
    );
}

// nornheim: SOFT-31/AC5
#[test]
fn playlists_are_listed_again_after_one_was_changed() {
    let rig = with_playlists();

    rig.shell.library_event(LibraryEvent::PlaylistChanged {
        ticket: 0,
        result: Ok(()),
    });

    assert_eq!(playlist_requests(&rig), [PlaylistRequest::List]);
}

// nornheim: SOFT-31/AC5
#[test]
fn change_that_could_not_be_made_is_shown_with_the_reason() {
    let rig = with_playlists();

    rig.shell.library_event(LibraryEvent::PlaylistChanged {
        ticket: 0,
        result: Err("there is already a playlist named `Evening`".into()),
    });

    assert_eq!(
        rig.control("Playlist problem")
            .accessible_value()
            .as_deref(),
        Some("there is already a playlist named `Evening`")
    );
}

// nornheim: SOFT-31/AC5
#[test]
fn playlist_file_chosen_in_the_dialog_is_played_in_the_queues_place() {
    let rig = showing(playing());

    rig.shell
        .dialog_result(DialogResult::PlaylistToOpen("/music/album/mix.m3u8".into()));

    assert_eq!(
        rig.commands(),
        [Command::Replace(vec!["/music/album/mix.m3u8".into()])]
    );
}

// nornheim: SOFT-31/AC5
#[test]
fn playlist_saved_to_a_file_chosen_in_the_dialog_is_written_there() {
    let rig = with_playlists();
    rig.activate("Save playlist to a file");

    rig.shell
        .dialog_result(DialogResult::PlaylistToSave("/music/album/mix.m3u8".into()));

    assert_eq!(
        playlist_requests(&rig),
        [PlaylistRequest::SaveFile {
            path: "/music/album/mix.m3u8".into(),
            playlist: mix(),
        }]
    );
}

// nornheim: SOFT-30/AC8
#[test]
fn queue_change_published_after_an_edit_is_what_the_queue_shows() {
    let rig = showing(playing());

    rig.shell.apply(&Change::Queue(queue(1)));

    assert_eq!(queue_view(&rig).get_rows().row_count(), 1);
}
