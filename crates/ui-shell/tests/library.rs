//! The library view, and the music folders in the settings.

mod common;

use std::time::Duration;

use slint::{ComponentHandle, Model};
use softaux_library::TrackRef;
use softaux_library::database::views::{
    AlbumKey, AlbumRow, Albums, ArtistName, ArtistRow, GenreRow, Page, Range, TracksOf,
};
use softaux_library::service::{Found, LibraryEvent, LibraryTrack, View, ViewRows};
use softaux_playback_core::core::Command;
use softaux_playback_core::state::{Change, FolderStatus, MusicFolder, Scan, State};
use softaux_ui_shell::shell::library::PAGE;
use softaux_ui_shell::shell::{Dialog, DialogResult};
use softaux_ui_shell::ui;

use common::{Request, Rig, showing, track};

fn library_view(rig: &Rig) -> ui::LibraryView<'_> {
    rig.shell.window().global::<ui::LibraryView>()
}

fn settings_view(rig: &Rig) -> ui::SettingsView<'_> {
    rig.shell.window().global::<ui::SettingsView>()
}

fn open(rig: &Rig, pane: &str) {
    rig.shell
        .window()
        .global::<ui::Shell>()
        .invoke_open(pane.into());
}

fn folder(path: &str) -> MusicFolder {
    MusicFolder {
        status: FolderStatus::Read,
        ..MusicFolder::new(path.into())
    }
}

/// A shell whose listener has named a music folder, with the library pane
/// open.
fn with_library() -> Rig {
    let rig = showing(State {
        music_folders: vec![folder("/music")],
        ..State::default()
    });
    open(&rig, "library");
    rig.commands.borrow_mut().clear();
    rig
}

/// The views asked for, each with the range of rows.
fn views_asked(rig: &Rig) -> Vec<(View, Range)> {
    rig.requests
        .borrow()
        .iter()
        .filter_map(|request| match request {
            Request::View(_, view, range) => Some((view.clone(), *range)),
            _ => None,
        })
        .collect()
}

fn first_page() -> Range {
    Range {
        offset: 0,
        limit: PAGE as u32,
    }
}

/// Answers the view asked for last.
fn answer(rig: &Rig, rows: ViewRows) {
    let ticket = rig.last_ticket(|request| match request {
        Request::View(ticket, ..) => Some(*ticket),
        _ => None,
    });
    rig.shell.library_event(LibraryEvent::View {
        ticket,
        result: Ok(rows),
    });
}

fn artist(name: &str, albums: u32) -> ArtistRow {
    ArtistRow {
        key: name.to_lowercase(),
        name: ArtistName::Named(name.into()),
        albums,
    }
}

/// Artists numbered from `from`, as a page of a view of `total`.
fn artists(from: usize, count: usize, total: u64) -> ViewRows {
    ViewRows::Artists(Page {
        rows: (from..from + count)
            .map(|number| artist(&format!("Artist {number}"), 1))
            .collect(),
        total,
    })
}

fn album(artist: &str, title: &str) -> AlbumRow {
    AlbumRow {
        key: album_key(artist, title),
        title: Some(title.into()),
        artist: ArtistName::Named(artist.into()),
        date: Some("1997-09-22".into()),
        tracks: 10,
    }
}

fn album_key(artist: &str, title: &str) -> AlbumKey {
    AlbumKey {
        artist: artist.to_lowercase(),
        album: Some(title.to_lowercase()),
    }
}

fn albums(rows: Vec<AlbumRow>) -> ViewRows {
    ViewRows::Albums(Page {
        total: rows.len() as u64,
        rows,
    })
}

fn tracks(numbers: &[u64]) -> ViewRows {
    ViewRows::Tracks(Page {
        total: numbers.len() as u64,
        rows: numbers
            .iter()
            .map(|number| LibraryTrack {
                track: track(*number),
                title: Some(format!("Track {number}")),
                artist: Some("Björk".into()),
                track_number: Some(*number as u32),
                disc_number: None,
                duration: Some(Duration::from_secs(187)),
            })
            .collect(),
    })
}

/// A library pane showing the artists Björk and Low.
fn showing_artists() -> Rig {
    let rig = with_library();
    answer(
        &rig,
        ViewRows::Artists(Page {
            rows: vec![artist("Björk", 2), artist("Low", 1)],
            total: 2,
        }),
    );
    rig
}

/// A library pane showing Björk's albums Homogenic and Post.
fn showing_albums() -> Rig {
    let rig = showing_artists();
    library_view(&rig).invoke_open(0);
    answer(
        &rig,
        albums(vec![album("Björk", "Homogenic"), album("Björk", "Post")]),
    );
    rig
}

fn titles(rig: &Rig) -> Vec<String> {
    library_view(rig)
        .get_rows()
        .iter()
        .map(|row| row.title.to_string())
        .collect()
}

/// Answers the request for tracks made last with these.
fn answer_tracks(rig: &Rig, tracks: Vec<TrackRef>) {
    let ticket = rig.last_ticket(|request| match request {
        Request::TracksOf(ticket, _) => Some(*ticket),
        _ => None,
    });
    rig.shell.library_event(LibraryEvent::TracksOf {
        ticket,
        result: Ok(tracks),
    });
}

fn tracks_asked(rig: &Rig) -> Vec<TracksOf> {
    rig.requests
        .borrow()
        .iter()
        .filter_map(|request| match request {
            Request::TracksOf(_, whose) => Some(whose.clone()),
            _ => None,
        })
        .collect()
}

// nornheim: SOFT-87/AC1
#[test]
fn library_pane_asks_for_the_first_artists_when_it_is_opened() {
    let rig = with_library();

    assert_eq!(views_asked(&rig), [(View::Artists, first_page())]);
}

// nornheim: SOFT-87/AC1
#[test]
fn artists_answered_are_the_rows_of_the_list() {
    let rig = showing_artists();

    assert_eq!(titles(&rig), ["Björk", "Low"]);
}

// nornheim: SOFT-87/AC1
#[test]
fn opening_an_artist_asks_for_the_albums_listed_under_it() {
    let rig = showing_artists();

    library_view(&rig).invoke_open(0);

    assert_eq!(
        views_asked(&rig).last(),
        Some(&(View::Albums(Albums::Of("björk".into())), first_page()))
    );
}

// nornheim: SOFT-87/AC1
#[test]
fn opening_an_artist_shows_whose_albums_are_listed() {
    let rig = showing_albums();

    assert_eq!(
        (library_view(&rig).get_heading().to_string(), titles(&rig)),
        (
            "Björk".to_owned(),
            vec!["Homogenic".to_owned(), "Post".to_owned()]
        )
    );
}

// nornheim: SOFT-87/AC1
#[test]
fn opening_an_album_asks_for_its_tracks() {
    let rig = showing_albums();

    library_view(&rig).invoke_open(1);

    assert_eq!(
        views_asked(&rig).last(),
        Some(&(View::Tracks(album_key("Björk", "Post")), first_page()))
    );
}

// nornheim: SOFT-87/AC1
#[test]
fn track_of_an_album_is_shown_with_its_number_and_its_length() {
    let rig = showing_albums();
    library_view(&rig).invoke_open(0);

    answer(&rig, tracks(&[3]));

    let row = library_view(&rig).get_rows().row_data(0).unwrap();
    assert_eq!(
        (
            row.title.as_str(),
            row.number.as_str(),
            row.duration.as_str()
        ),
        ("Track 3", "3", "3:07")
    );
}

// nornheim: SOFT-87/AC1
#[test]
fn going_back_from_an_artists_albums_asks_for_the_artists_again() {
    let rig = showing_albums();

    library_view(&rig).invoke_up();

    assert_eq!(
        views_asked(&rig).last(),
        Some(&(View::Artists, first_page()))
    );
}

// nornheim: SOFT-87/AC1
#[test]
fn albums_tab_asks_for_every_album() {
    let rig = showing_artists();

    library_view(&rig).invoke_show("albums".into());

    assert_eq!(
        views_asked(&rig).last(),
        Some(&(View::Albums(Albums::All), first_page()))
    );
}

// nornheim: SOFT-87/AC1
#[test]
fn opening_a_genre_asks_for_the_albums_with_a_track_of_it() {
    let rig = with_library();
    library_view(&rig).invoke_show("genres".into());
    answer(
        &rig,
        ViewRows::Genres(Page {
            rows: vec![GenreRow {
                key: "slowcore".into(),
                name: "Slowcore".into(),
                albums: 2,
            }],
            total: 1,
        }),
    );

    library_view(&rig).invoke_open(0);

    assert_eq!(
        views_asked(&rig).last(),
        Some(&(View::Albums(Albums::In("slowcore".into())), first_page()))
    );
}

// nornheim: SOFT-87/AC1
#[test]
fn compilations_are_listed_in_the_players_own_words() {
    let rig = with_library();
    answer(
        &rig,
        ViewRows::Artists(Page {
            rows: vec![ArtistRow {
                key: "various artists".into(),
                name: ArtistName::Various,
                albums: 4,
            }],
            total: 1,
        }),
    );

    let row = library_view(&rig).get_rows().row_data(0).unwrap();

    assert_eq!(
        library_view(&rig).invoke_name(row.name, row.title),
        "Various artists"
    );
}

// nornheim: SOFT-87/AC2
#[test]
fn playing_an_album_asks_for_its_tracks() {
    let rig = showing_albums();

    library_view(&rig).invoke_play(0);

    assert_eq!(
        tracks_asked(&rig),
        [TracksOf::Album(album_key("Björk", "Homogenic"))]
    );
}

// nornheim: SOFT-87/AC2
#[test]
fn tracks_answered_for_an_album_to_play_are_played_in_place_of_the_queue() {
    let rig = showing_albums();
    library_view(&rig).invoke_play(0);

    answer_tracks(&rig, vec![track(1), track(2)]);

    assert_eq!(
        rig.commands(),
        [Command::PlayTracks(vec![track(1), track(2)])]
    );
}

// nornheim: SOFT-87/AC3
#[test]
fn tracks_answered_for_an_album_to_add_are_added_to_the_end_of_the_queue() {
    let rig = showing_albums();
    library_view(&rig).invoke_add(1);

    answer_tracks(&rig, vec![track(1), track(2)]);

    assert_eq!(rig.commands(), [Command::Enqueue(vec![track(1), track(2)])]);
}

// nornheim: SOFT-87/AC3
#[test]
fn adding_an_artist_asks_for_everything_listed_under_it() {
    let rig = showing_artists();

    library_view(&rig).invoke_add(1);

    assert_eq!(tracks_asked(&rig), [TracksOf::Artist("low".into())]);
}

// nornheim: SOFT-87/AC3
#[test]
fn tracks_answered_to_play_next_are_put_after_the_current_entry() {
    let rig = showing_artists();
    library_view(&rig).invoke_play_next(0);

    answer_tracks(&rig, vec![track(4)]);

    assert_eq!(rig.commands(), [Command::EnqueueNext(vec![track(4)])]);
}

// nornheim: SOFT-87/AC3
#[test]
fn adding_a_track_adds_it_without_asking_the_library() {
    let rig = showing_albums();
    library_view(&rig).invoke_open(0);
    answer(&rig, tracks(&[1, 2]));

    library_view(&rig).invoke_add(1);

    assert_eq!(
        (rig.commands(), tracks_asked(&rig)),
        (vec![Command::Enqueue(vec![track(2)])], Vec::new())
    );
}

// nornheim: SOFT-87/AC5
#[test]
fn list_of_ten_thousand_rows_has_ten_thousand_rows_with_one_page_answered() {
    let rig = with_library();

    answer(&rig, artists(0, PAGE, 10_000));

    assert_eq!(library_view(&rig).get_rows().row_count(), 10_000);
}

// nornheim: SOFT-87/AC5
#[test]
fn list_scrolled_to_its_middle_asks_for_the_rows_there_and_no_others() {
    let rig = with_library();
    answer(&rig, artists(0, PAGE, 10_000));

    library_view(&rig).invoke_visible(5010, 5030);

    assert_eq!(
        views_asked(&rig)[1..],
        [(
            View::Artists,
            Range {
                offset: 5000,
                limit: PAGE as u32
            }
        )]
    );
}

// nornheim: SOFT-87/AC5
#[test]
fn rows_in_view_across_two_pages_are_asked_for_as_both_pages() {
    let rig = with_library();
    answer(&rig, artists(0, PAGE, 10_000));

    library_view(&rig).invoke_visible(190, 210);

    let offsets: Vec<u64> = views_asked(&rig)[1..]
        .iter()
        .map(|(_, range)| range.offset)
        .collect();
    assert_eq!(offsets, [100, 200]);
}

// nornheim: SOFT-87/AC5
#[test]
fn rows_asked_for_and_not_answered_yet_are_not_asked_for_again_while_the_list_moves() {
    let rig = with_library();
    answer(&rig, artists(0, PAGE, 10_000));
    library_view(&rig).invoke_visible(5010, 5030);

    library_view(&rig).invoke_visible(5020, 5040);

    assert_eq!(views_asked(&rig).len(), 2);
}

// nornheim: SOFT-87/AC5
#[test]
fn rows_answered_for_the_middle_of_a_list_are_shown_at_their_places() {
    let rig = with_library();
    answer(&rig, artists(0, PAGE, 10_000));
    library_view(&rig).invoke_visible(5010, 5030);

    answer(&rig, artists(5000, PAGE, 10_000));

    let row = library_view(&rig).get_rows().row_data(5010).unwrap();
    assert_eq!(row.title, "Artist 5010");
}

// nornheim: SOFT-87/AC6
#[test]
fn rows_in_view_are_asked_for_again_when_the_library_has_changed() {
    let rig = with_library();
    answer(&rig, artists(0, PAGE, 10_000));
    library_view(&rig).invoke_visible(5010, 5030);
    answer(&rig, artists(5000, PAGE, 10_000));

    rig.shell
        .library_event(LibraryEvent::LibraryChanged { unreadable: 0 });

    assert_eq!(
        views_asked(&rig)[2..],
        [(
            View::Artists,
            Range {
                offset: 5000,
                limit: PAGE as u32
            }
        )]
    );
}

// nornheim: SOFT-87/AC6
#[test]
fn rows_in_view_stay_as_they_are_until_the_changed_library_has_answered() {
    let rig = with_library();
    answer(&rig, artists(0, PAGE, 10_000));
    library_view(&rig).invoke_visible(10, 30);

    rig.shell
        .library_event(LibraryEvent::LibraryChanged { unreadable: 0 });

    let rows = library_view(&rig).get_rows();
    assert_eq!(
        (
            rows.row_count(),
            rows.row_data(10).unwrap().title.to_string()
        ),
        (10_000, "Artist 10".to_owned())
    );
}

// nornheim: SOFT-87/AC6
#[test]
fn list_grows_at_its_end_when_the_changed_library_has_more_rows() {
    let rig = with_library();
    answer(&rig, artists(0, PAGE, 10_000));
    rig.shell
        .library_event(LibraryEvent::LibraryChanged { unreadable: 0 });

    answer(&rig, artists(0, PAGE, 10_050));

    assert_eq!(library_view(&rig).get_rows().row_count(), 10_050);
}

// nornheim: SOFT-87/AC6
#[test]
fn library_pane_that_has_not_been_opened_asks_for_nothing_when_the_library_changes() {
    let rig = showing(State::default());

    rig.shell
        .library_event(LibraryEvent::LibraryChanged { unreadable: 0 });

    assert_eq!(views_asked(&rig), []);
}

// nornheim: SOFT-87/AC7
#[test]
fn library_pane_says_that_no_music_folders_are_named_when_there_are_none() {
    let rig = showing(State::default());

    open(&rig, "library");

    assert_eq!(
        rig.control("No music folders")
            .accessible_value()
            .as_deref(),
        Some(
            "No music folders have been named. Name the folders your music is in, and it is \
             shown here by artist and album."
        )
    );
}

// nornheim: SOFT-87/AC7
#[test]
fn library_pane_without_music_folders_leads_to_the_settings() {
    let rig = showing(State::default());
    open(&rig, "library");

    rig.activate("Music folders in the settings");

    assert_eq!(
        rig.shell.window().global::<ui::Shell>().get_pane(),
        "settings"
    );
}

// nornheim: SOFT-87/AC8
#[test]
fn library_pane_shows_how_many_files_could_not_be_read_when_the_scan_is_done() {
    let rig = with_library();

    rig.shell
        .library_event(LibraryEvent::LibraryChanged { unreadable: 12 });

    assert_eq!(
        rig.control("Scan").accessible_value().as_deref(),
        Some("12 files could not be read")
    );
}

// nornheim: SOFT-87/AC8
#[test]
fn library_pane_shows_how_many_files_the_scan_has_read_and_has_left() {
    let rig = with_library();

    rig.shell.apply(&Change::Scan(Scan::Reading {
        read: 40,
        left: 960,
    }));

    assert_eq!(
        rig.control("Scan").accessible_value().as_deref(),
        Some("Reading files: 40 read, 960 left")
    );
}

// nornheim: SOFT-87/AC9
#[test]
fn library_pane_shows_why_the_library_is_not_available() {
    let rig = with_library();
    let ticket = rig.last_ticket(|request| match request {
        Request::View(ticket, ..) => Some(*ticket),
        _ => None,
    });

    rig.shell.library_event(LibraryEvent::View {
        ticket,
        result: Err("the library has no database".into()),
    });

    assert_eq!(
        rig.control("Library problem").accessible_value().as_deref(),
        Some("The library is not available: the library has no database")
    );
}

// Search

fn found(rows: Vec<Found>) -> ViewRows {
    ViewRows::Found(Page {
        total: rows.len() as u64,
        rows,
    })
}

fn one_track(number: u64) -> LibraryTrack {
    LibraryTrack {
        track: track(number),
        title: Some(format!("Track {number}")),
        artist: Some("Björk".into()),
        track_number: Some(number as u32),
        disc_number: None,
        duration: None,
    }
}

// nornheim: SOFT-86/AC10
#[test]
fn typing_in_the_search_field_asks_for_what_the_text_finds() {
    let rig = showing_artists();

    library_view(&rig).invoke_search("bjork".into());

    assert_eq!(
        views_asked(&rig).last(),
        Some(&(View::Search("bjork".into()), first_page()))
    );
}

// nornheim: SOFT-86/AC10
#[test]
fn what_a_search_finds_is_listed_as_the_artists_albums_and_tracks_it_is() {
    let rig = showing_artists();
    library_view(&rig).invoke_search("bjork".into());

    answer(
        &rig,
        found(vec![
            Found::Artist(artist("Björk", 2)),
            Found::Album(album("Björk", "Homogenic")),
            Found::Track(one_track(3)),
        ]),
    );

    let kinds: Vec<ui::LibraryRowKind> = library_view(&rig)
        .get_rows()
        .iter()
        .map(|row| row.kind)
        .collect();
    assert_eq!(
        (titles(&rig), kinds),
        (
            vec![
                "Björk".to_owned(),
                "Homogenic".to_owned(),
                "Track 3".to_owned()
            ],
            vec![
                ui::LibraryRowKind::Artist,
                ui::LibraryRowKind::Album,
                ui::LibraryRowKind::Track
            ]
        )
    );
}

// nornheim: SOFT-86/AC10
#[test]
fn typing_on_asks_for_what_the_longer_text_finds() {
    let rig = showing_artists();
    library_view(&rig).invoke_search("bj".into());

    library_view(&rig).invoke_search("bjo".into());

    assert_eq!(
        views_asked(&rig).last(),
        Some(&(View::Search("bjo".into()), first_page()))
    );
}

// nornheim: SOFT-86/AC10
#[test]
fn answer_to_a_search_that_has_been_typed_past_is_not_shown() {
    let rig = showing_artists();
    library_view(&rig).invoke_search("bj".into());
    let stale = rig.last_ticket(|request| match request {
        Request::View(ticket, ..) => Some(*ticket),
        _ => None,
    });
    library_view(&rig).invoke_search("low".into());

    rig.shell.library_event(LibraryEvent::View {
        ticket: stale,
        result: Ok(found(vec![Found::Artist(artist("Björk", 2))])),
    });

    assert_eq!(titles(&rig), Vec::<String>::new());
}

// nornheim: SOFT-86/AC10
#[test]
fn emptying_the_search_field_asks_again_for_the_list_that_was_there() {
    let rig = showing_albums();
    library_view(&rig).invoke_search("low".into());

    library_view(&rig).invoke_search("".into());

    assert_eq!(
        views_asked(&rig).last(),
        Some(&(View::Albums(Albums::Of("björk".into())), first_page()))
    );
}

// nornheim: SOFT-86/AC10
#[test]
fn album_found_by_a_search_is_opened_to_its_tracks() {
    let rig = showing_artists();
    library_view(&rig).invoke_search("homo".into());
    answer(&rig, found(vec![Found::Album(album("Björk", "Homogenic"))]));

    library_view(&rig).invoke_open(0);

    assert_eq!(
        views_asked(&rig).last(),
        Some(&(View::Tracks(album_key("Björk", "Homogenic")), first_page()))
    );
}

// nornheim: SOFT-86/AC10
#[test]
fn going_back_from_what_was_opened_from_a_search_asks_for_the_search_again() {
    let rig = showing_artists();
    library_view(&rig).invoke_search("homo".into());
    answer(&rig, found(vec![Found::Album(album("Björk", "Homogenic"))]));
    library_view(&rig).invoke_open(0);

    library_view(&rig).invoke_up();

    assert_eq!(
        views_asked(&rig).last(),
        Some(&(View::Search("homo".into()), first_page()))
    );
}

// nornheim: SOFT-86/AC10
#[test]
fn track_found_by_a_search_is_played_when_it_is_picked_to_play() {
    let rig = showing_artists();
    library_view(&rig).invoke_search("track".into());
    answer(&rig, found(vec![Found::Track(one_track(3))]));

    library_view(&rig).invoke_play(0);

    assert_eq!(rig.commands(), [Command::PlayTracks(vec![track(3)])]);
}

// nornheim: SOFT-86/AC10
#[test]
fn choosing_a_tab_ends_the_search_and_empties_the_field() {
    let rig = showing_artists();
    library_view(&rig).set_search_text("low".into());
    library_view(&rig).invoke_search("low".into());

    library_view(&rig).invoke_show("genres".into());

    assert_eq!(
        (
            library_view(&rig).get_search_text().to_string(),
            views_asked(&rig).last().cloned()
        ),
        (String::new(), Some((View::Genres, first_page())))
    );
}

// The music folders in the settings

/// A shell with these music folders and the settings open.
fn with_settings(folders: Vec<MusicFolder>) -> Rig {
    let rig = showing(State {
        music_folders: folders,
        ..State::default()
    });
    open(&rig, "settings");
    rig.make_tall();
    rig.commands.borrow_mut().clear();
    rig
}

fn statuses(rig: &Rig) -> Vec<String> {
    rig.controls("Music folder status")
        .into_iter()
        .filter_map(|control| control.accessible_value().map(|value| value.to_string()))
        .collect()
}

// nornheim: SOFT-88/AC1
#[test]
fn settings_list_the_music_folders() {
    let folders = vec![folder("/music"), folder("/mnt/more")];
    let expected: Vec<String> = folders
        .iter()
        .map(|folder| folder.path.to_string_lossy().into_owned())
        .collect();
    let rig = with_settings(folders);

    let paths: Vec<String> = settings_view(&rig)
        .get_music_folders()
        .iter()
        .map(|row| row.path.to_string())
        .collect();

    assert_eq!(paths, expected);
}

// nornheim: SOFT-88/AC1
#[test]
fn music_folder_is_shown_as_read_not_there_or_not_looked_at_yet() {
    let rig = with_settings(vec![
        folder("/music"),
        MusicFolder {
            status: FolderStatus::Missing,
            ..MusicFolder::new("/mnt/unplugged".into())
        },
        MusicFolder::new("/new".into()),
    ]);

    assert_eq!(
        statuses(&rig),
        [
            "In the library",
            "Not there. What was found in it is kept.",
            "Not looked at yet"
        ]
    );
}

// nornheim: SOFT-88/AC1
#[test]
fn music_folder_that_is_not_watched_is_shown_with_the_reason() {
    let rig = with_settings(vec![MusicFolder {
        unwatched: Some("the limit on watches was reached".into()),
        ..folder("/music")
    }]);

    assert_eq!(
        statuses(&rig),
        ["Changes are not noticed until the next scan: the limit on watches was reached"]
    );
}

// nornheim: SOFT-88/AC1
#[test]
fn settings_follow_what_the_library_says_of_a_music_folder() {
    let rig = with_settings(vec![MusicFolder::new("/music".into())]);

    rig.shell
        .apply(&Change::MusicFolders(vec![folder("/music")]));

    assert_eq!(statuses(&rig), ["In the library"]);
}

// nornheim: SOFT-88/AC2
#[test]
fn adding_a_music_folder_asks_for_a_folder() {
    let rig = with_settings(Vec::new());

    rig.activate("Add music folder");

    assert_eq!(*rig.dialogs.borrow(), [Dialog::ChooseMusicFolder]);
}

// nornheim: SOFT-88/AC2
#[test]
fn folder_chosen_as_a_music_folder_is_sent_to_be_added() {
    let rig = with_settings(Vec::new());

    rig.shell
        .dialog_result(DialogResult::MusicFolder("/music".into()));

    assert_eq!(rig.commands(), [Command::AddMusicFolder("/music".into())]);
}

// nornheim: SOFT-88/AC3
#[test]
fn removing_a_music_folder_asks_first_saying_that_no_file_is_touched() {
    let rig = with_settings(vec![folder("/music")]);

    rig.activate("Remove music folder");

    assert_eq!(
        (
            rig.control("Removing a music folder")
                .accessible_value()
                .map(|value| value.to_string()),
            rig.commands()
        ),
        (
            Some("Its tracks leave the library. No file is touched.".to_owned()),
            Vec::new()
        )
    );
}

// nornheim: SOFT-88/AC3
#[test]
fn music_folder_is_sent_to_be_removed_when_the_listener_says_so() {
    let rig = with_settings(vec![folder("/music"), folder("/mnt/more")]);
    settings_view(&rig).set_removing(1);

    rig.activate("Remove from the library");

    assert_eq!(
        rig.commands(),
        [Command::RemoveMusicFolder("/mnt/more".into())]
    );
}

// nornheim: SOFT-88/AC3
#[test]
fn music_folder_is_kept_when_the_listener_says_so() {
    let rig = with_settings(vec![folder("/music")]);
    rig.activate("Remove music folder");

    rig.activate("Keep music folder");

    assert_eq!(
        (settings_view(&rig).get_removing(), rig.commands()),
        (-1, Vec::new())
    );
}

// nornheim: SOFT-88/AC4
#[test]
fn scan_again_sends_the_command_to_scan() {
    let rig = with_settings(vec![folder("/music")]);

    rig.activate("Scan music folders");

    assert_eq!(rig.commands(), [Command::ScanMusicFolders]);
}

// nornheim: SOFT-88/AC4
#[test]
fn settings_show_how_the_scan_is_going() {
    let rig = with_settings(vec![folder("/music")]);

    rig.shell.apply(&Change::Scan(Scan::Walking));

    assert_eq!(
        rig.control("Scan of the music folders")
            .accessible_value()
            .as_deref(),
        Some("Looking through the music folders…")
    );
}
