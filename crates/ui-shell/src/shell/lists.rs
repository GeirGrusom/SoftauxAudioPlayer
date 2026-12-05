//! The queue, files and playlist views: what the listener does in them, and
//! what the Library answers.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use slint::{ComponentHandle, Model, SharedString};
use softaux_library::TrackRef;
use softaux_library::folder::FolderListing;
use softaux_library::metadata::TrackMetadata;
use softaux_library::playlist::{EXTENSION, EntryStatus, Item, Playlist, PlaylistEntry, Target};
use softaux_library::reading::Priority;
use softaux_library::service::PlaylistRequest;
use softaux_playback_core::core::{Command, Place, PluginCommand};
use softaux_playback_core::state::PluginKind;

use super::{Dialog, DialogResult, Inner};
use crate::ui;
use crate::view::{file_name, format_time};

/// What the files view shows.
#[derive(Default)]
pub(super) struct Files {
    pub folder: PathBuf,
    /// The folders and files of the rows, in row order.
    pub paths: Vec<PathBuf>,
    /// The ticket of the listing that is awaited.
    pub ticket: u64,
}

/// What the playlists view shows.
#[derive(Default)]
pub(super) struct Playlists {
    pub names: Vec<String>,
    /// The playlist picked, by name, with its contents once they arrive.
    pub loaded: Option<(String, Playlist)>,
    /// The ticket of the contents that are awaited.
    pub ticket: u64,
    /// A playlist on its way to a file the listener is choosing.
    pub to_save: Option<Playlist>,
}

fn row(index: i32) -> Option<usize> {
    usize::try_from(index).ok()
}

/// Everything known about a track, as rows of name and value. The names
/// are keys the view knows how to word.
pub(super) fn details(track: &TrackRef, metadata: Option<&TrackMetadata>) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let mut add = |key: &str, value: Option<String>| {
        if let Some(value) = value {
            rows.push((key.to_owned(), value));
        }
    };
    if let Some(metadata) = metadata {
        let numbered = |number: Option<u32>, total: Option<u32>| {
            number.map(|number| match total {
                Some(total) => format!("{number}/{total}"),
                None => number.to_string(),
            })
        };
        add("title", metadata.title.clone());
        add("artist", metadata.artist.clone());
        add("album", metadata.album.clone());
        add("album-artist", metadata.album_artist.clone());
        add(
            "track-number",
            numbered(metadata.track_number, metadata.track_total),
        );
        add(
            "disc-number",
            numbered(metadata.disc_number, metadata.disc_total),
        );
        add("date", metadata.date.clone());
        add("genre", metadata.genre.clone());
        add("comment", metadata.comment.clone());
        for (key, value) in &metadata.other {
            add(key, Some(value.clone()));
        }
        add(":duration", metadata.duration.map(format_time));
        add(
            ":format",
            Some(metadata.format_name.clone()).filter(|name| !name.is_empty()),
        );
        add(
            ":sample-rate",
            (metadata.sample_rate > 0).then(|| format!("{} Hz", metadata.sample_rate)),
        );
        add(
            ":bits",
            metadata.bits_per_sample.map(|bits| bits.to_string()),
        );
        add(
            ":bit-rate",
            metadata
                .bit_rate
                .map(|rate| format!("{} kbit/s", rate.div_ceil(1000))),
        );
        add(
            ":pieces",
            (metadata.subsongs > 1).then(|| metadata.subsongs.to_string()),
        );
    }
    add(":file", Some(track.path.to_string_lossy().into_owned()));
    rows
}

impl Inner {
    // The queue

    /// Asks for the tags of the rows the list shows, and withdraws what was
    /// asked for rows it no longer shows.
    pub(super) fn rows_visible(&self, first: i32, last: i32) {
        let count = self.queue.row_count();
        let first = row(first).unwrap_or(0).min(count);
        let last = row(last).map_or(0, |last| last + 1).min(count);
        let visible: Vec<TrackRef> = (first..last)
            .filter_map(|row| self.queue.entry(row))
            .map(|entry| entry.track)
            .collect();

        let mut asked = self.visible_requests.borrow_mut();
        asked.retain(|track, ticket| {
            let still_shown = visible.contains(track);
            if !still_shown {
                self.library.cancel(*ticket);
            }
            still_shown
        });
        for track in visible {
            if self.queue.metadata_of(&track).is_none() && !asked.contains_key(&track) {
                let ticket = self.ticket();
                self.library
                    .metadata(ticket, track.clone(), Priority::Visible);
                asked.insert(track, ticket);
            }
        }
    }

    /// Shows what is known about the row picked.
    pub(super) fn show_details(&self) {
        let Some(window) = self.window() else { return };
        let view = window.global::<ui::QueueView>();
        let entry = row(view.get_selected()).and_then(|row| self.queue.entry(row));
        let Some(entry) = entry else {
            self.detail_rows.set_vec(Vec::new());
            view.set_subsongs(1);
            return;
        };
        let metadata = self.queue.metadata_of(&entry.track);
        self.detail_rows.set_vec(
            details(&entry.track, metadata.as_deref())
                .into_iter()
                .map(|(name, value)| ui::DetailRow {
                    name: name.into(),
                    value: value.into(),
                })
                .collect::<Vec<_>>(),
        );
        view.set_subsongs(
            metadata.map_or(1, |metadata| i32::try_from(metadata.subsongs).unwrap_or(1)),
        );
    }

    pub(super) fn connect_queue(self: &Rc<Self>, window: &ui::AppWindow) {
        let view = window.global::<ui::QueueView>();
        view.on_remove({
            let inner = Rc::clone(self);
            move |index| {
                if let Some(entry) = row(index).and_then(|row| inner.queue.entry(row)) {
                    inner.send(Command::Remove(vec![entry.id]));
                }
            }
        });
        view.on_clear({
            let inner = Rc::clone(self);
            move || inner.send(Command::Clear)
        });
        view.on_move({
            let inner = Rc::clone(self);
            move |from, to| {
                if let (Some(entry), Some(to)) =
                    (row(from).and_then(|row| inner.queue.entry(row)), row(to))
                {
                    inner.send(Command::Move {
                        entry: entry.id,
                        to,
                    });
                }
            }
        });
        view.on_visible({
            let inner = Rc::clone(self);
            move |first, last| inner.rows_visible(first, last)
        });
        view.on_picked({
            let inner = Rc::clone(self);
            move |index| {
                // The tags of a row picked are wanted even when it has
                // scrolled out of view.
                if let Some(entry) = row(index).and_then(|row| inner.queue.entry(row))
                    && inner.queue.metadata_of(&entry.track).is_none()
                {
                    inner
                        .library
                        .metadata(inner.ticket(), entry.track, Priority::Visible);
                }
                inner.show_details();
            }
        });
        view.on_toggle_details({
            let inner = Rc::clone(self);
            move || {
                if let Some(window) = inner.window() {
                    let view = window.global::<ui::QueueView>();
                    view.set_details_open(!view.get_details_open());
                    inner.show_details();
                }
            }
        });
        view.on_expand_subsongs({
            let inner = Rc::clone(self);
            move |index| {
                let Some(entry) = row(index).and_then(|row| inner.queue.entry(row)) else {
                    return;
                };
                if let Some(metadata) = inner.queue.metadata_of(&entry.track) {
                    inner.send(Command::ExpandSubsongs {
                        entry: entry.id,
                        count: metadata.subsongs,
                    });
                }
            }
        });
        view.on_save_as_playlist({
            let inner = Rc::clone(self);
            move || inner.open_pane("playlists")
        });
        view.on_dropped({
            let inner = Rc::clone(self);
            move |data| {
                if let Ok(paths) = data.file_paths() {
                    inner.send(Command::Add {
                        sources: paths.map(Path::to_owned).collect(),
                        place: Place::End,
                        play: false,
                    });
                }
            }
        });
    }

    // Files

    /// The extensions of the files the enabled decoders read, for the
    /// platform's file dialog.
    pub(super) fn supported_extensions(&self) -> Vec<String> {
        let state = self.state.borrow();
        let enabled = |id: &str| {
            state
                .decoders
                .iter()
                .find(|decoder| decoder.plugin == id)
                .is_none_or(|decoder| decoder.enabled)
        };
        let mut extensions: Vec<String> = state
            .plugins
            .installed
            .iter()
            .filter(|plugin| plugin.kind == PluginKind::Decoder && enabled(&plugin.id))
            .flat_map(|plugin| plugin.extensions.iter().cloned())
            .collect();
        extensions.sort();
        extensions.dedup();
        extensions
    }

    /// Asks the Library what a folder holds, to show it.
    pub(super) fn list_folder(&self, folder: &Path) {
        let ticket = self.ticket();
        {
            let mut files = self.files.borrow_mut();
            files.folder = folder.to_owned();
            files.ticket = ticket;
        }
        if let Some(window) = self.window() {
            let view = window.global::<ui::FilesView>();
            view.set_folder(folder.to_string_lossy().as_ref().into());
            view.set_selected(-1);
        }
        self.library.list_folder(ticket, folder.to_owned());
    }

    pub(super) fn folder_listed(&self, ticket: u64, result: Result<FolderListing, String>) {
        if ticket != self.files.borrow().ticket {
            return;
        }
        let Some(window) = self.window() else { return };
        let view = window.global::<ui::FilesView>();
        let (rows, paths, problem) = match result {
            Ok(listing) => {
                let folders = listing.folders.into_iter().map(|path| (path, true));
                let files = listing.files.into_iter().map(|path| (path, false));
                let (rows, paths): (Vec<_>, Vec<_>) = folders
                    .chain(files)
                    .map(|(path, is_folder)| {
                        let name = path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        (
                            ui::FileRow {
                                name: name.into(),
                                is_folder,
                            },
                            path,
                        )
                    })
                    .unzip();
                (rows, paths, String::new())
            }
            Err(problem) => (Vec::new(), Vec::new(), problem),
        };
        self.file_rows.set_vec(rows);
        self.files.borrow_mut().paths = paths;
        view.set_problem(problem.into());
    }

    fn file_at(&self, index: i32) -> Option<PathBuf> {
        self.files.borrow().paths.get(row(index)?).cloned()
    }

    pub(super) fn connect_files(self: &Rc<Self>, window: &ui::AppWindow) {
        let view = window.global::<ui::FilesView>();
        view.on_open({
            let inner = Rc::clone(self);
            move |index| {
                if let Some(folder) = inner.file_at(index) {
                    inner.list_folder(&folder);
                }
            }
        });
        view.on_up({
            let inner = Rc::clone(self);
            move || {
                let parent = inner.files.borrow().folder.parent().map(Path::to_owned);
                if let Some(parent) = parent {
                    inner.list_folder(&parent);
                }
            }
        });
        view.on_refresh({
            let inner = Rc::clone(self);
            move || {
                let folder = inner.files.borrow().folder.clone();
                inner.list_folder(&folder);
            }
        });
        let add = |place: Place, play: bool| {
            let inner = Rc::clone(self);
            move |index| {
                if let Some(source) = inner.file_at(index) {
                    inner.send(Command::Add {
                        sources: vec![source],
                        place,
                        play,
                    });
                }
            }
        };
        view.on_add(add(Place::End, false));
        view.on_play_now(add(Place::Next, true));
        view.on_play_next(add(Place::Next, false));
        view.on_choose_folder({
            let inner = Rc::clone(self);
            move || inner.dialogs.ask(Dialog::ChooseFolder)
        });
        view.on_open_files({
            let inner = Rc::clone(self);
            move || {
                inner.dialogs.ask(Dialog::OpenFiles {
                    extensions: inner.supported_extensions(),
                });
            }
        });
    }

    // Playlists

    /// Where one of the player's own playlists is kept.
    fn playlist_file(&self, name: &str) -> PathBuf {
        self.playlists_folder.join(format!("{name}.{EXTENSION}"))
    }

    fn playlist_name(&self, index: i32) -> Option<String> {
        self.playlists.borrow().names.get(row(index)?).cloned()
    }

    pub(super) fn list_playlists(&self) {
        self.library.playlist(self.ticket(), PlaylistRequest::List);
    }

    pub(super) fn playlists_listed(&self, result: Result<Vec<String>, String>) {
        let Some(window) = self.window() else { return };
        let view = window.global::<ui::PlaylistsView>();
        match result {
            Ok(names) => {
                self.playlist_names.set_vec(
                    names
                        .iter()
                        .map(SharedString::from)
                        .collect::<Vec<SharedString>>(),
                );
                // The one picked stays picked, wherever it is now.
                let picked = self
                    .playlists
                    .borrow()
                    .loaded
                    .as_ref()
                    .and_then(|(name, _)| names.iter().position(|other| other == name));
                view.set_selected(picked.and_then(|row| i32::try_from(row).ok()).unwrap_or(-1));
                if picked.is_none() {
                    self.playlists.borrow_mut().loaded = None;
                    self.playlist_rows.set_vec(Vec::new());
                }
                self.playlists.borrow_mut().names = names;
            }
            Err(problem) => view.set_problem(problem.into()),
        }
    }

    fn show_playlist(&self, playlist: &Playlist, statuses: &[EntryStatus]) {
        let rows: Vec<ui::PlaylistRow> = playlist
            .entries()
            .enumerate()
            .map(|(index, entry)| {
                let title = entry.title.clone().unwrap_or_else(|| match &entry.target {
                    Target::Track(track) => file_name(track),
                    Target::Url(url) => url.clone(),
                });
                let status = statuses.get(index).copied().unwrap_or(EntryStatus::Present);
                ui::PlaylistRow {
                    title: title.into(),
                    duration: entry.duration.map(format_time).unwrap_or_default().into(),
                    missing: status == EntryStatus::Missing,
                    unsupported: status == EntryStatus::Unsupported,
                }
            })
            .collect();
        self.playlist_rows.set_vec(rows);
    }

    pub(super) fn playlist_loaded(
        &self,
        ticket: u64,
        result: Result<(Playlist, Vec<EntryStatus>), String>,
    ) {
        if ticket != self.playlists.borrow().ticket {
            return;
        }
        let Some(window) = self.window() else { return };
        let view = window.global::<ui::PlaylistsView>();
        match result {
            Ok((playlist, statuses)) => {
                self.show_playlist(&playlist, &statuses);
                view.set_selected_entry(-1);
                if let Some(loaded) = &mut self.playlists.borrow_mut().loaded {
                    loaded.1 = playlist;
                }
                view.set_problem("".into());
            }
            Err(problem) => view.set_problem(problem.into()),
        }
    }

    pub(super) fn playlist_changed(&self, result: Result<(), String>) {
        if let Some(window) = self.window() {
            window
                .global::<ui::PlaylistsView>()
                .set_problem(result.err().unwrap_or_default().into());
        }
        self.list_playlists();
    }

    /// The queue as a playlist, with what is known of each track for the
    /// text shown before its file has been read.
    fn queue_as_playlist(&self) -> Playlist {
        let state = self.state.borrow();
        Playlist {
            items: state
                .queue
                .entries
                .iter()
                .map(|entry| {
                    let metadata = self.queue.metadata_of(&entry.track);
                    Item::Entry(PlaylistEntry {
                        target: Target::Track(entry.track.clone()),
                        title: metadata.as_ref().and_then(|metadata| {
                            match (&metadata.artist, &metadata.title) {
                                (Some(artist), Some(title)) => Some(format!("{artist} - {title}")),
                                (None, Some(title)) => Some(title.clone()),
                                _ => None,
                            }
                        }),
                        duration: metadata.and_then(|metadata| metadata.duration),
                    })
                })
                .collect(),
        }
    }

    /// Changes the playlist picked and saves it under its name.
    fn edit_playlist(&self, edit: impl FnOnce(&mut Vec<Item>, &[usize])) {
        let saved = {
            let mut playlists = self.playlists.borrow_mut();
            let Some((name, playlist)) = &mut playlists.loaded else {
                return;
            };
            // Where each entry is among the items, which hold comments too.
            let entries: Vec<usize> = playlist
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| matches!(item, Item::Entry(_)))
                .map(|(index, _)| index)
                .collect();
            edit(&mut playlist.items, &entries);
            (name.clone(), playlist.clone())
        };
        // Shown as edited at once; whether the files are there is found
        // out again when the saved playlist is next loaded.
        self.show_playlist(&saved.1, &[]);
        self.library.playlist(
            self.ticket(),
            PlaylistRequest::Save {
                name: saved.0,
                playlist: saved.1,
            },
        );
    }

    pub(super) fn connect_playlists(self: &Rc<Self>, window: &ui::AppWindow) {
        let view = window.global::<ui::PlaylistsView>();
        view.on_select({
            let inner = Rc::clone(self);
            move |index| {
                let Some(name) = inner.playlist_name(index) else {
                    return;
                };
                let ticket = inner.ticket();
                {
                    let mut playlists = inner.playlists.borrow_mut();
                    playlists.loaded = Some((name.clone(), Playlist::default()));
                    playlists.ticket = ticket;
                }
                inner.playlist_rows.set_vec(Vec::new());
                inner.library.playlist(ticket, PlaylistRequest::Load(name));
            }
        });
        view.on_load({
            let inner = Rc::clone(self);
            move |index| {
                if let Some(name) = inner.playlist_name(index) {
                    inner.send(Command::Replace(vec![inner.playlist_file(&name)]));
                }
            }
        });
        view.on_enqueue({
            let inner = Rc::clone(self);
            move |index| {
                if let Some(name) = inner.playlist_name(index) {
                    inner.send(Command::Add {
                        sources: vec![inner.playlist_file(&name)],
                        place: Place::End,
                        play: false,
                    });
                }
            }
        });
        view.on_save_queue_as({
            let inner = Rc::clone(self);
            move |name| {
                inner.library.playlist(
                    inner.ticket(),
                    PlaylistRequest::Save {
                        name: name.trim().to_owned(),
                        playlist: inner.queue_as_playlist(),
                    },
                );
            }
        });
        view.on_rename({
            let inner = Rc::clone(self);
            move |index, new_name| {
                let Some(name) = inner.playlist_name(index) else {
                    return;
                };
                let new_name = new_name.trim().to_owned();
                if let Some(loaded) = &mut inner.playlists.borrow_mut().loaded
                    && loaded.0 == name
                {
                    loaded.0.clone_from(&new_name);
                }
                inner
                    .library
                    .playlist(inner.ticket(), PlaylistRequest::Rename { name, new_name });
            }
        });
        view.on_delete({
            let inner = Rc::clone(self);
            move |index| {
                if let Some(name) = inner.playlist_name(index) {
                    inner
                        .library
                        .playlist(inner.ticket(), PlaylistRequest::Delete(name));
                }
            }
        });
        view.on_remove_entry({
            let inner = Rc::clone(self);
            move |index| {
                inner.edit_playlist(|items, entries| {
                    if let Some(at) = row(index).and_then(|row| entries.get(row)) {
                        items.remove(*at);
                    }
                });
            }
        });
        view.on_move_entry({
            let inner = Rc::clone(self);
            move |from, to| {
                inner.edit_playlist(|items, entries| {
                    let from = row(from).and_then(|row| entries.get(row));
                    let to = row(to).and_then(|row| entries.get(row));
                    if let (Some(from), Some(to)) = (from, to) {
                        let moved = items.remove(*from);
                        items.insert(*to, moved);
                    }
                });
            }
        });
        view.on_open_file({
            let inner = Rc::clone(self);
            move || inner.dialogs.ask(Dialog::OpenPlaylist)
        });
        view.on_save_file({
            let inner = Rc::clone(self);
            move |_index| {
                let loaded = inner.playlists.borrow().loaded.clone();
                if let Some((name, playlist)) = loaded {
                    inner.playlists.borrow_mut().to_save = Some(playlist);
                    inner.dialogs.ask(Dialog::SavePlaylist { suggested: name });
                }
            }
        });
        view.on_dropped({
            let inner = Rc::clone(self);
            move |data| {
                let Ok(paths) = data.file_paths() else { return };
                let tracks: Vec<TrackRef> = paths.map(TrackRef::file).collect();
                inner.edit_playlist(|items, _| {
                    items.extend(
                        tracks
                            .iter()
                            .cloned()
                            .map(|track| Item::Entry(PlaylistEntry::track(track))),
                    );
                });
            }
        });
    }

    /// Takes in what the listener chose in one of the platform's dialogs.
    pub(super) fn dialog_result(&self, result: DialogResult) {
        match result {
            DialogResult::Files(files) => {
                if !files.is_empty() {
                    self.send(Command::Add {
                        sources: files,
                        place: Place::End,
                        play: true,
                    });
                }
            }
            DialogResult::Folder(folder) => self.list_folder(&folder),
            DialogResult::MusicFolder(folder) => self.send(Command::AddMusicFolder(folder)),
            DialogResult::PlaylistToOpen(file) => self.send(Command::Replace(vec![file])),
            DialogResult::Plugin(package) => {
                self.send(Command::Plugin(PluginCommand::Install(package)));
            }
            DialogResult::PlaylistToSave(path) => {
                if let Some(playlist) = self.playlists.borrow_mut().to_save.take() {
                    self.library
                        .playlist(self.ticket(), PlaylistRequest::SaveFile { path, playlist });
                }
            }
        }
    }
}
