//! The library view: the music folders' tracks by artist, album and genre.
//!
//! The lists can be long, so the view holds the rows the list shows and
//! the ones near them, a page at a time, and asks the Library for a page
//! when the list comes to it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelNotify, ModelTracker};
use softaux_library::TrackRef;
use softaux_library::database::views::{
    AlbumKey, AlbumRow, Albums, ArtistName, ArtistRow, GenreRow, Range, TracksOf,
};
use softaux_library::service::{Found, LibraryTrack, View, ViewRows};
use softaux_playback_core::core::Command;
use softaux_playback_core::state::Scan;

use super::Inner;
use crate::ui;
use crate::view::format_time;

/// How many rows are asked for at a time.
pub const PAGE: usize = 100;

/// What a row stands for, to open it or play it.
#[derive(Debug, Clone, PartialEq)]
enum Key {
    Artist(String, ui::LibraryName, String),
    Album(AlbumKey, ui::LibraryName, String),
    Genre(String, String),
    Track(TrackRef),
}

struct Entry {
    row: ui::LibraryRow,
    key: Key,
}

/// The rows of the list that is shown. It has as many rows as the view
/// has, and holds the pages that have been asked for and answered; a row
/// of a page it does not hold is shown as loading.
pub struct LibraryModel {
    total: Cell<usize>,
    pages: RefCell<HashMap<usize, Vec<Entry>>>,
    notify: ModelNotify,
}

impl LibraryModel {
    pub(super) fn new() -> Self {
        Self {
            total: Cell::new(0),
            pages: RefCell::new(HashMap::new()),
            notify: ModelNotify::default(),
        }
    }

    /// Forgets everything, for another list.
    fn clear(&self) {
        self.pages.borrow_mut().clear();
        self.total.set(0);
        self.notify.reset();
    }

    fn has_page(&self, page: usize) -> bool {
        self.pages.borrow().contains_key(&page)
    }

    /// The pages held.
    fn held(&self) -> Vec<usize> {
        self.pages.borrow().keys().copied().collect()
    }

    /// Lets go of every page but these.
    fn keep_only(&self, pages: &[usize]) {
        self.pages
            .borrow_mut()
            .retain(|page, _| pages.contains(page));
    }

    /// Takes in a page of rows and how many rows the list has in all. The
    /// list keeps its place: rows are added to its end or taken from it,
    /// and the rows of the page are told to show what they now hold.
    fn set_page(&self, page: usize, entries: Vec<Entry>, total: usize) {
        let before = self.total.replace(total);
        let rows = entries.len();
        self.pages.borrow_mut().insert(page, entries);
        if total > before {
            self.notify.row_added(before, total - before);
        } else if total < before {
            self.notify.row_removed(total, before - total);
        }
        for row in page * PAGE..(page * PAGE + rows).min(total) {
            self.notify.row_changed(row);
        }
    }

    fn key(&self, row: usize) -> Option<Key> {
        self.pages
            .borrow()
            .get(&(row / PAGE))?
            .get(row % PAGE)
            .map(|entry| entry.key.clone())
    }
}

impl Model for LibraryModel {
    type Data = ui::LibraryRow;

    fn row_count(&self) -> usize {
        self.total.get()
    }

    fn row_data(&self, row: usize) -> Option<ui::LibraryRow> {
        if row >= self.total.get() {
            return None;
        }
        Some(
            self.pages
                .borrow()
                .get(&(row / PAGE))
                .and_then(|page| page.get(row % PAGE))
                .map_or_else(ui::LibraryRow::default, |entry| entry.row.clone()),
        )
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }

    fn as_any(&self) -> &dyn core::any::Any {
        self
    }
}

/// What is done with tracks once the Library has said which they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Use {
    Play,
    Add,
    PlayNext,
}

/// What the library view shows.
pub(super) struct Library {
    /// The list the view starts from.
    tab: View,
    /// What has been opened from it, one inside the other, each with the
    /// name it is shown under.
    opened: Vec<(View, ui::LibraryName, String)>,
    /// What is searched for, while the search field has text. What it
    /// finds is then shown in the place of the list the view starts from.
    search: Option<String>,
    /// What was opened when the search began, to go back to when it ends.
    opened_before: Vec<(View, ui::LibraryName, String)>,
    /// The pages asked for and not answered yet, by ticket.
    awaited: HashMap<u64, usize>,
    /// The rows the list shows, first and last.
    visible: (usize, usize),
    /// The tracks asked for and what they are for, by ticket.
    wanted: HashMap<u64, Use>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            tab: View::Artists,
            opened: Vec::new(),
            search: None,
            opened_before: Vec::new(),
            awaited: HashMap::new(),
            visible: (0, 0),
            wanted: HashMap::new(),
        }
    }
}

impl Library {
    fn view(&self) -> View {
        match (self.opened.last(), &self.search) {
            (Some((view, ..)), _) => view.clone(),
            (None, Some(text)) => View::Search(text.clone()),
            (None, None) => self.tab.clone(),
        }
    }
}

fn artist_name(name: &ArtistName) -> (ui::LibraryName, String) {
    match name {
        ArtistName::Named(name) => (ui::LibraryName::Given, name.clone()),
        ArtistName::Various => (ui::LibraryName::Various, String::new()),
        ArtistName::Unknown => (ui::LibraryName::Unknown, String::new()),
    }
}

fn artist_entry(artist: ArtistRow) -> Entry {
    let (name, title) = artist_name(&artist.name);
    Entry {
        row: ui::LibraryRow {
            kind: ui::LibraryRowKind::Artist,
            name,
            title: title.as_str().into(),
            count: i32::try_from(artist.albums).unwrap_or(i32::MAX),
            ..ui::LibraryRow::default()
        },
        key: Key::Artist(artist.key, name, title),
    }
}

fn album_entry(album: AlbumRow) -> Entry {
    let (artist_name, artist) = artist_name(&album.artist);
    let (name, title) = match &album.title {
        Some(title) => (ui::LibraryName::Given, title.clone()),
        None => (ui::LibraryName::NoAlbum, String::new()),
    };
    Entry {
        row: ui::LibraryRow {
            kind: ui::LibraryRowKind::Album,
            name,
            title: title.as_str().into(),
            artist_name,
            artist: artist.into(),
            count: i32::try_from(album.tracks).unwrap_or(i32::MAX),
            // A date begins with its year.
            year: album
                .date
                .as_deref()
                .map(|date| {
                    date.chars()
                        .take_while(char::is_ascii_digit)
                        .collect::<String>()
                })
                .unwrap_or_default()
                .into(),
            ..ui::LibraryRow::default()
        },
        key: Key::Album(album.key, name, title),
    }
}

fn genre_entry(genre: GenreRow) -> Entry {
    Entry {
        row: ui::LibraryRow {
            kind: ui::LibraryRowKind::Genre,
            title: genre.name.as_str().into(),
            count: i32::try_from(genre.albums).unwrap_or(i32::MAX),
            ..ui::LibraryRow::default()
        },
        key: Key::Genre(genre.key, genre.name),
    }
}

fn track_entry(track: LibraryTrack) -> Entry {
    let title = track.title.clone().unwrap_or_else(|| {
        track
            .track
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let number = match (track.disc_number, track.track_number) {
        (Some(disc), Some(number)) if disc > 1 => format!("{disc}-{number}"),
        (_, Some(number)) => number.to_string(),
        _ => String::new(),
    };
    Entry {
        row: ui::LibraryRow {
            kind: ui::LibraryRowKind::Track,
            title: title.into(),
            artist: track.artist.unwrap_or_default().into(),
            number: number.into(),
            duration: track.duration.map(format_time).unwrap_or_default().into(),
            ..ui::LibraryRow::default()
        },
        key: Key::Track(track.track),
    }
}

fn row(index: i32) -> Option<usize> {
    usize::try_from(index).ok()
}

impl Inner {
    /// Asks the Library for a page of the list that is shown, unless it
    /// has been asked for already.
    fn ask_for_page(&self, page: usize) {
        let ticket = {
            let mut library = self.library_view.borrow_mut();
            if library.awaited.values().any(|awaited| *awaited == page) {
                return;
            }
            let ticket = self.ticket();
            library.awaited.insert(ticket, page);
            ticket
        };
        let view = self.library_view.borrow().view();
        self.library.view(
            ticket,
            view,
            Range {
                offset: (page * PAGE) as u64,
                limit: PAGE as u32,
            },
        );
    }

    /// Shows the list that is to be shown from its beginning.
    fn show_library_list(&self) {
        {
            let mut library = self.library_view.borrow_mut();
            library.awaited.clear();
            library.visible = (0, 0);
        }
        self.library_rows.clear();
        if let Some(window) = self.window() {
            let view = window.global::<ui::LibraryView>();
            let library = self.library_view.borrow();
            view.set_tab(
                match library.tab {
                    View::Albums(_) => "albums",
                    View::Genres => "genres",
                    View::Artists | View::Tracks(_) | View::Search(_) => "artists",
                }
                .into(),
            );
            let (name, heading) = library
                .opened
                .last()
                .map(|(_, name, heading)| (*name, heading.clone()))
                .unwrap_or_default();
            view.set_opened(!library.opened.is_empty());
            view.set_searching(library.search.is_some());
            if library.search.is_none() {
                view.set_search_text("".into());
            }
            view.set_heading_name(name);
            view.set_heading(heading.into());
            view.set_selected(-1);
            view.set_problem("".into());
        }
        self.ask_for_page(0);
    }

    /// Takes in rows of a view, or why there are none.
    pub(super) fn library_rows_answered(&self, ticket: u64, result: Result<ViewRows, String>) {
        let Some(page) = self.library_view.borrow_mut().awaited.remove(&ticket) else {
            return;
        };
        let (entries, total): (Vec<Entry>, u64) = match result {
            Ok(ViewRows::Artists(rows)) => (
                rows.rows.into_iter().map(artist_entry).collect(),
                rows.total,
            ),
            Ok(ViewRows::Albums(rows)) => {
                (rows.rows.into_iter().map(album_entry).collect(), rows.total)
            }
            Ok(ViewRows::Genres(rows)) => {
                (rows.rows.into_iter().map(genre_entry).collect(), rows.total)
            }
            Ok(ViewRows::Tracks(rows)) => {
                (rows.rows.into_iter().map(track_entry).collect(), rows.total)
            }
            Ok(ViewRows::Found(rows)) => (
                rows.rows
                    .into_iter()
                    .map(|found| match found {
                        Found::Artist(artist) => artist_entry(artist),
                        Found::Album(album) => album_entry(album),
                        Found::Track(track) => track_entry(track),
                    })
                    .collect(),
                rows.total,
            ),
            Err(problem) => {
                self.library_rows.clear();
                if let Some(window) = self.window() {
                    window
                        .global::<ui::LibraryView>()
                        .set_problem(problem.into());
                }
                return;
            }
        };
        self.library_rows
            .set_page(page, entries, usize::try_from(total).unwrap_or(usize::MAX));
    }

    /// The library is no longer what it was: the rows in view are asked
    /// for again and shown as they are until the answer comes, so that the
    /// list stays where the listener has it. The rest are let go of, and
    /// asked for when the list comes to them.
    pub(super) fn library_changed(&self, unreadable: u64) {
        if let Some(window) = self.window() {
            window
                .global::<ui::LibraryView>()
                .set_unreadable(i32::try_from(unreadable).unwrap_or(i32::MAX));
        }
        // A view that has not been shown has nothing to ask for again.
        if self.library_rows.held().is_empty() && self.library_view.borrow().awaited.is_empty() {
            return;
        }
        let (first, last) = self.library_view.borrow().visible;
        let in_view: Vec<usize> = (first / PAGE..=last / PAGE).collect();
        self.library_rows.keep_only(&in_view);
        self.library_view.borrow_mut().awaited.clear();
        for page in in_view {
            self.ask_for_page(page);
        }
    }

    /// Shows what the listener's music folders and the scan of them mean
    /// for the library view.
    pub(super) fn show_library_state(&self) {
        let Some(window) = self.window() else { return };
        let view = window.global::<ui::LibraryView>();
        let state = self.state.borrow();
        view.set_no_folders(state.music_folders.is_empty());
        let (scan, read, left) = match state.scan {
            Scan::Idle => (0, 0, 0),
            Scan::Walking => (1, 0, 0),
            Scan::Reading { read, left } => (2, read, left),
        };
        view.set_scan(scan);
        view.set_scan_read(i32::try_from(read).unwrap_or(i32::MAX));
        view.set_scan_left(i32::try_from(left).unwrap_or(i32::MAX));
    }

    /// The library pane was opened: its list is asked for if it has not
    /// been.
    pub(super) fn library_opened(&self) {
        if self.library_rows.held().is_empty() && self.library_view.borrow().awaited.is_empty() {
            self.show_library_list();
        }
    }

    /// Asks the Library for the tracks of an artist or an album, to do
    /// `what` with them when it answers.
    fn want_tracks(&self, whose: TracksOf, what: Use) {
        let ticket = self.ticket();
        self.library_view.borrow_mut().wanted.insert(ticket, what);
        self.library.tracks_of(ticket, whose);
    }

    fn use_tracks(&self, tracks: Vec<TrackRef>, what: Use) {
        if tracks.is_empty() {
            return;
        }
        self.send(match what {
            Use::Play => Command::PlayTracks(tracks),
            Use::Add => Command::Enqueue(tracks),
            Use::PlayNext => Command::EnqueueNext(tracks),
        });
    }

    /// Takes in the tracks that were asked for, to play or to add.
    pub(super) fn library_tracks_answered(
        &self,
        ticket: u64,
        result: Result<Vec<TrackRef>, String>,
    ) {
        let Some(what) = self.library_view.borrow_mut().wanted.remove(&ticket) else {
            return;
        };
        if let Ok(tracks) = result {
            self.use_tracks(tracks, what);
        }
    }

    fn use_row(&self, index: i32, what: Use) {
        match row(index).and_then(|row| self.library_rows.key(row)) {
            Some(Key::Artist(artist, ..)) => self.want_tracks(TracksOf::Artist(artist), what),
            Some(Key::Album(album, ..)) => self.want_tracks(TracksOf::Album(album), what),
            Some(Key::Track(track)) => self.use_tracks(vec![track], what),
            Some(Key::Genre(..)) | None => {}
        }
    }

    pub(super) fn connect_library(self: &Rc<Self>, window: &ui::AppWindow) {
        let view = window.global::<ui::LibraryView>();
        view.on_show({
            let inner = Rc::clone(self);
            move |tab| {
                {
                    let mut library = inner.library_view.borrow_mut();
                    library.tab = match tab.as_str() {
                        "albums" => View::Albums(Albums::All),
                        "genres" => View::Genres,
                        _ => View::Artists,
                    };
                    library.opened.clear();
                    library.opened_before.clear();
                    library.search = None;
                }
                inner.show_library_list();
            }
        });
        view.on_search({
            let inner = Rc::clone(self);
            move |text| {
                {
                    let mut library = inner.library_view.borrow_mut();
                    let text = text.trim();
                    match (text.is_empty(), library.search.is_some()) {
                        // Nothing was searched for, and nothing is.
                        (true, false) => return,
                        // The search is over: back to what was there.
                        (true, true) => {
                            library.search = None;
                            library.opened = std::mem::take(&mut library.opened_before);
                        }
                        // A search begins, from whatever was opened.
                        (false, false) => {
                            library.opened_before = std::mem::take(&mut library.opened);
                            library.search = Some(text.to_owned());
                        }
                        // The listener types on: what was opened from the
                        // results so far is left.
                        (false, true) => {
                            library.opened.clear();
                            library.search = Some(text.to_owned());
                        }
                    }
                }
                inner.show_library_list();
            }
        });
        view.on_open({
            let inner = Rc::clone(self);
            move |index| {
                let opened = match row(index).and_then(|row| inner.library_rows.key(row)) {
                    Some(Key::Artist(artist, name, heading)) => {
                        (View::Albums(Albums::Of(artist)), name, heading)
                    }
                    Some(Key::Genre(genre, heading)) => (
                        View::Albums(Albums::In(genre)),
                        ui::LibraryName::Given,
                        heading,
                    ),
                    Some(Key::Album(album, name, heading)) => (View::Tracks(album), name, heading),
                    Some(Key::Track(_)) | None => return,
                };
                inner.library_view.borrow_mut().opened.push(opened);
                inner.show_library_list();
            }
        });
        view.on_up({
            let inner = Rc::clone(self);
            move || {
                if inner.library_view.borrow_mut().opened.pop().is_some() {
                    inner.show_library_list();
                }
            }
        });
        let with_row = |what: Use| {
            let inner = Rc::clone(self);
            move |index| inner.use_row(index, what)
        };
        view.on_play(with_row(Use::Play));
        view.on_add(with_row(Use::Add));
        view.on_play_next(with_row(Use::PlayNext));
        view.on_visible({
            let inner = Rc::clone(self);
            move |first, last| {
                let total = inner.library_rows.row_count();
                if total == 0 {
                    return;
                }
                let first = row(first).unwrap_or(0).min(total - 1);
                let last = row(last).unwrap_or(0).clamp(first, total - 1);
                inner.library_view.borrow_mut().visible = (first, last);
                for page in first / PAGE..=last / PAGE {
                    if !inner.library_rows.has_page(page) {
                        inner.ask_for_page(page);
                    }
                }
            }
        });
        view.on_open_settings({
            let inner = Rc::clone(self);
            move || {
                if let Some(window) = inner.window() {
                    window.global::<ui::Shell>().invoke_open("settings".into());
                }
            }
        });
    }
}
