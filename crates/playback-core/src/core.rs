//! The state machine: one message in, the state updated, changes published.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::persist::{NoStore, SavedFile, StorePort};
use crate::ports::{
    EnginePort, EngineReport, EngineTrack, Expanded, FolderNews, FolderReport, LibraryPort,
    LibraryRemade, PluginPort, Resolved,
};
use crate::state::{
    AudioSettings, Change, EntryId, Measuring, MusicFolder, Notice, Output, ParamValue, PlayState,
    Queue, QueueEntry, Repeat, ReplayGainMode, Scan, SlotId, State, TrackRef, Transport,
};

/// How many of the tracks after the current one the Library is told of,
/// to measure before the others.
const NAMED_AHEAD: usize = 16;

mod plugins;
mod saving;

pub use plugins::{PluginCommand, Target, default_values};
pub use saving::{POSITION_INTERVAL, SAVE_DELAY};

/// How many tracks in a row may fail to play before playback stops instead
/// of going on through the queue.
pub const MAX_CONSECUTIVE_FAILURES: u32 = 5;

/// How far into a track "previous" starts the track again instead of going
/// to the one before it.
pub const PREVIOUS_RESTARTS_AFTER: Duration = Duration::from_secs(3);

/// Where in the queue new entries go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// After the last entry.
    End,
    /// Directly after the current entry, to be played next.
    Next,
}

/// What the listener, or the operating system on the listener's behalf, asks
/// for.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Play,
    Pause,
    /// Play when paused or stopped, pause when playing.
    TogglePlay,
    Stop,
    /// Moves to a position in the current track.
    Seek(Duration),
    /// Plays a queue entry now.
    PlayEntry(EntryId),
    /// Goes to the entry that follows in the play order.
    Next,
    /// Starts the current track again when it is more than a few seconds
    /// in, and otherwise goes to the entry before it in the play order.
    Previous,
    /// Adds tracks to the end of the queue.
    Enqueue(Vec<TrackRef>),
    /// Adds tracks directly after the current entry.
    EnqueueNext(Vec<TrackRef>),
    /// Empties the queue, puts these tracks in it and plays the first of
    /// them. With no tracks it changes nothing.
    PlayTracks(Vec<TrackRef>),
    /// Adds what the Library finds in files and folders, as it finds it.
    /// With `play`, the first track found is played.
    Add {
        sources: Vec<PathBuf>,
        place: Place,
        play: bool,
    },
    /// Empties the queue and plays what the Library finds in the sources.
    Replace(Vec<PathBuf>),
    Remove(Vec<EntryId>),
    /// Puts one entry for each piece of a file that holds several in the
    /// place of the entry for the file: pieces 0 to `count` less one.
    ExpandSubsongs {
        entry: EntryId,
        count: u32,
    },
    /// Moves an entry to an index in the list.
    Move {
        entry: EntryId,
        to: usize,
    },
    Clear,
    SetShuffle(bool),
    SetRepeat(Repeat),
    SetVolume(f32),
    SetMuted(bool),
    /// Sets the output up: the device, the buffer's length, and how
    /// ReplayGain is applied. Values are brought into their ranges.
    SetAudio(AudioSettings),
    /// Asks for the list of output devices to be read anew.
    ListDevices,
    /// Keeps a value for the user interface under a key, such as the
    /// window's size. An empty value forgets the key.
    SetUiSetting {
        key: String,
        value: String,
    },
    /// Names a folder as holding the listener's music. A folder that is
    /// one of the music folders already, or is inside one, changes nothing;
    /// one that holds music folders takes their place.
    AddMusicFolder(PathBuf),
    /// Takes a folder out of the music folders. Its tracks leave the
    /// library; no file is touched.
    RemoveMusicFolder(PathBuf),
    /// Asks for the music folders to be looked through again now.
    ScanMusicFolders,
    /// Something about plugins.
    Plugin(PluginCommand),
}

/// A request to the Library that has not been answered yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Awaited {
    ticket: u64,
    entry: EntryId,
    purpose: Purpose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// To play the entry now.
    Play,
    /// To have the entry follow the current one.
    Next,
}

/// Sources the Library is still finding the tracks of.
#[derive(Debug, Clone, Copy)]
struct Expansion {
    ticket: u64,
    place: Place,
    /// The entry added last, which the next tracks found go after.
    last: Option<EntryId>,
    /// Whether the first track found is to be played.
    play: bool,
}

/// Where entries are put into the queue.
#[derive(Debug, Clone, Copy)]
enum Anchor {
    End,
    Front,
    After(EntryId),
}

/// A small random number generator for the shuffle order (SplitMix64).
/// Shuffling needs to be unpredictable to a listener, nothing more.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number below `bound`, which is at least one.
    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound.max(1) as u64) as usize
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for index in (1..items.len()).rev() {
            items.swap(index, self.below(index + 1));
        }
    }
}

/// Playback Core. `E` is the Audio Engine and `L` the Library, or stand-ins.
pub struct Core<E, L> {
    state: State,
    engine: E,
    library: L,
    subscribers: Vec<Sender<Change>>,
    next_entry_id: u64,
    next_ticket: u64,
    /// The resolve requests whose answers are still wanted.
    awaited: Vec<Awaited>,
    /// The entry that is to follow the current one: asked for from the
    /// Library, or already given to the engine.
    planned_next: Option<EntryId>,
    /// The length of an entry the engine opened ahead of its turn, and
    /// whether it can be sought in, kept until the entry becomes current.
    opened_ahead: Option<(EntryId, Option<Duration>, bool)>,
    /// The play order while shuffle is on: every entry once. What comes
    /// before the current entry is what was played.
    order: Vec<EntryId>,
    /// Whether the Library was last told to measure loudness, once it has
    /// been told.
    measuring_told: Option<bool>,
    /// The entry that was current, and the tracks after it, when the
    /// Library was last told what is about to be played.
    ahead_told: (Option<EntryId>, Vec<TrackRef>),
    expansions: Vec<Expansion>,
    /// How many tracks in a row could not be played.
    failures: u32,
    random: Random,
    next_slot_id: u64,
    /// The chain slots that have an instance, ready or in the chain.
    ready: Vec<SlotId>,
    /// The chain slots an instance is being made ready for, by ticket.
    preparing: Vec<(u64, SlotId)>,
    /// The parameter values each instance being made ready was asked for
    /// with.
    requested_values: HashMap<SlotId, Vec<ParamValue>>,
    /// The state each slot's plugin saved last.
    slot_states: HashMap<SlotId, Vec<u8>>,
    /// Playback is on hold until the chain has been given to the engine.
    resume_pending: bool,
    store: Box<dyn StorePort>,
    clock: Box<dyn Fn() -> Instant>,
    /// The saved files that are out of date, with when each last changed.
    dirty: Vec<(SavedFile, Instant)>,
    /// When the position was last saved.
    position_saved: Instant,
    /// Where the current entry is to be picked up: the position restored
    /// when the player started, until something is played.
    resume_at: Option<Duration>,
    /// True from a seek until the engine reports that the track is heard
    /// from the new position. Until then the engine's position is still
    /// that of the audio before the seek, and is not published.
    seek_pending: bool,
    /// Where in the track being loaded playback is to start.
    pending_start: Option<Duration>,
    /// What every subscriber is told about how the player started.
    startup_notices: Vec<Notice>,
    /// Whether the Plugin Host has said what is installed. Until it has,
    /// no decoder is there to open a file with.
    plugins_known: bool,
    /// The entry to play once the plugins are known.
    deferred_load: Option<EntryId>,
}

impl<E: EnginePort + PluginPort, L: LibraryPort> Core<E, L> {
    pub fn new(engine: E, library: L) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos() as u64);
        Self::with_seed(engine, library, seed)
    }

    /// A core whose shuffle orders follow from `seed`.
    pub fn with_seed(mut engine: E, library: L, seed: u64) -> Self {
        let state = State::default();
        engine.set_volume(state.output.volume);
        engine.set_muted(state.output.muted);
        Self {
            state,
            engine,
            library,
            subscribers: Vec::new(),
            next_entry_id: 1,
            next_ticket: 1,
            awaited: Vec::new(),
            planned_next: None,
            opened_ahead: None,
            order: Vec::new(),
            expansions: Vec::new(),
            failures: 0,
            random: Random(seed),
            next_slot_id: 1,
            ready: Vec::new(),
            preparing: Vec::new(),
            requested_values: HashMap::new(),
            slot_states: HashMap::new(),
            resume_pending: false,
            store: Box::new(NoStore),
            clock: Box::new(Instant::now),
            dirty: Vec::new(),
            position_saved: Instant::now(),
            resume_at: None,
            seek_pending: false,
            pending_start: None,
            startup_notices: Vec::new(),
            measuring_told: None,
            ahead_told: (None, Vec::new()),
            plugins_known: true,
            deferred_load: None,
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn engine(&self) -> &E {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut E {
        &mut self.engine
    }

    pub fn library_mut(&mut self) -> &mut L {
        &mut self.library
    }

    /// The entries in the order they play: the shuffle order while shuffle
    /// is on, and list order otherwise.
    pub fn play_order(&self) -> Vec<EntryId> {
        if self.state.queue.shuffle {
            self.order.clone()
        } else {
            self.state
                .queue
                .entries
                .iter()
                .map(|entry| entry.id)
                .collect()
        }
    }

    /// Adds a subscriber. It is sent the whole state now and every change
    /// from now on.
    pub fn subscribe(&mut self, subscriber: Sender<Change>) {
        if subscriber
            .send(Change::Everything(Box::new(self.state.clone())))
            .is_ok()
        {
            for notice in &self.startup_notices {
                let _ = subscriber.send(Change::Notice(notice.clone()));
            }
            self.subscribers.push(subscriber);
        }
    }

    fn publish(&mut self, change: Change) {
        // What is published is what is saved.
        match &change {
            Change::Output(_) | Change::Settings(_) | Change::Audio(_) => {
                self.mark_dirty(SavedFile::Settings);
            }
            Change::Queue(_) => self.mark_dirty(SavedFile::Queue),
            Change::Chain(_) | Change::Visualizer(_) | Change::Decoders(_) | Change::Presets(_) => {
                self.mark_dirty(SavedFile::Plugins)
            }
            Change::Everything(_)
            | Change::Transport(_)
            | Change::Plugins(_)
            | Change::Devices(_)
            | Change::ChainLoad(_)
            // The music folders are saved when the listener changes them,
            // not when the Library says something about one.
            | Change::MusicFolders(_)
            | Change::Scan(_)
            | Change::Measuring(_)
            | Change::Notice(_) => {}
        }
        // What the Library measures first follows the queue, the track
        // that is current and whether normalization is on. The position
        // in a track, which moves many times a second, changes nothing.
        let ahead_changed = match &change {
            Change::Queue(_) | Change::Audio(_) => true,
            Change::Transport(transport) => transport.current != self.ahead_told.0,
            _ => false,
        };
        if ahead_changed {
            self.tell_what_is_ahead();
        }
        // A subscriber that has gone is dropped.
        self.subscribers
            .retain(|subscriber| subscriber.send(change.clone()).is_ok());
    }

    /// Changes the transport and publishes it if that changed it.
    fn update_transport(&mut self, update: impl FnOnce(&mut Transport)) {
        let before = self.state.transport.clone();
        update(&mut self.state.transport);
        if self.state.transport != before {
            if self.state.transport.current != before.current {
                self.mark_dirty(SavedFile::Session);
            }
            self.publish(Change::Transport(self.state.transport.clone()));
        }
    }

    fn update_queue(&mut self, update: impl FnOnce(&mut Queue)) {
        let before = self.state.queue.clone();
        update(&mut self.state.queue);
        if self.state.queue != before {
            self.publish(Change::Queue(self.state.queue.clone()));
        }
    }

    fn update_output(&mut self, update: impl FnOnce(&mut Output)) {
        let before = self.state.output.clone();
        update(&mut self.state.output);
        if self.state.output != before {
            self.publish(Change::Output(self.state.output.clone()));
        }
    }

    fn is_active(&self) -> bool {
        matches!(
            self.state.transport.state,
            PlayState::Playing | PlayState::Paused
        )
    }

    fn ticket(&mut self) -> u64 {
        let ticket = self.next_ticket;
        self.next_ticket += 1;
        ticket
    }

    /// Asks the Library where an entry's track is. The answer comes back
    /// through [`Core::resolved`].
    fn ask_for(&mut self, entry: EntryId, purpose: Purpose) {
        let Some(track) = self
            .state
            .queue
            .entry(entry)
            .map(|entry| entry.track.clone())
        else {
            return;
        };
        let ticket = self.ticket();
        // An earlier request for the same purpose is no longer wanted.
        self.awaited.retain(|awaited| awaited.purpose != purpose);
        self.awaited.push(Awaited {
            ticket,
            entry,
            purpose,
        });
        self.library.resolve(ticket, &track);
    }

    /// Starts loading `entry` to play it now.
    fn load(&mut self, entry: EntryId) {
        self.resume_at = None;
        self.seek_pending = false;
        self.pending_start = None;
        self.deferred_load = None;
        self.awaited
            .retain(|awaited| awaited.purpose != Purpose::Next);
        self.planned_next = None;
        // Playing an entry is a new attempt at it.
        self.update_queue(|queue| {
            if let Some(entry) = queue
                .entries
                .iter_mut()
                .find(|candidate| candidate.id == entry)
            {
                entry.unplayable = None;
            }
        });
        self.update_transport(|transport| {
            *transport = Transport {
                state: PlayState::Loading,
                current: Some(entry),
                ..Transport::default()
            };
        });
        if self.plugins_known {
            self.ask_for(entry, Purpose::Play);
        } else {
            // Asked for when the plugins have been found.
            self.deferred_load = Some(entry);
        }
    }

    /// Makes the core hold what is to be played until the Plugin Host has
    /// said what is installed: the player's window opens, and play can be
    /// pressed, before the plugins have been found.
    pub fn wait_for_plugins(&mut self) {
        self.plugins_known = false;
    }

    /// Makes `entry` the current one: plays it, or when stopped, stays
    /// stopped at its start.
    fn go_to(&mut self, entry: EntryId) {
        if self.state.transport.state == PlayState::Stopped {
            self.update_transport(|transport| {
                *transport = Transport {
                    current: Some(entry),
                    ..Transport::default()
                };
            });
        } else {
            // A pause does not outlive the track it was made in.
            self.engine.resume();
            self.load(entry);
        }
    }

    /// Stops the engine and enters stopped, at the start of `current`.
    fn enter_stopped(&mut self, current: Option<EntryId>, stop_engine: bool) {
        self.seek_pending = false;
        self.awaited.clear();
        self.planned_next = None;
        self.failures = 0;
        self.resume_at = None;
        self.deferred_load = None;
        if stop_engine {
            self.engine.stop();
        }
        // Paused in the engine would mean silence after the next play.
        self.engine.resume();
        self.update_transport(|transport| {
            *transport = Transport {
                current,
                ..Transport::default()
            };
        });
    }

    /// The entry that follows `entry` in the play order. `automatic` is for
    /// playback going on by itself: it repeats one track when that is asked
    /// for, and passes over entries found unplayable.
    fn following(&self, entry: EntryId, automatic: bool) -> Option<EntryId> {
        let queue = &self.state.queue;
        let playable = |id: EntryId| {
            queue
                .entry(id)
                .is_some_and(|entry| entry.unplayable.is_none())
        };
        if automatic && queue.repeat == Repeat::One && playable(entry) {
            return Some(entry);
        }
        let order = self.play_order();
        let position = order.iter().position(|id| *id == entry)?;
        for step in 1..=order.len() {
            let index = position + step;
            if index >= order.len() && queue.repeat != Repeat::All {
                return None;
            }
            let candidate = order[index % order.len()];
            if !automatic || playable(candidate) {
                return Some(candidate);
            }
        }
        None
    }

    /// The entry before `entry` in the play order.
    fn preceding(&self, entry: EntryId) -> Option<EntryId> {
        let order = self.play_order();
        let position = order.iter().position(|id| *id == entry)?;
        match position.checked_sub(1) {
            Some(before) => Some(order[before]),
            None if self.state.queue.repeat == Repeat::All => order.last().copied(),
            None => None,
        }
    }

    /// Sees to it that the engine prepares the entry that follows the
    /// current one. With `again`, the engine is told even when the entry is
    /// the one already planned.
    fn prepare_next(&mut self, again: bool) {
        let wanted = if self.is_active() && self.failures < MAX_CONSECUTIVE_FAILURES {
            self.state
                .transport
                .current
                .and_then(|current| self.following(current, true))
        } else {
            None
        };
        if !again && wanted == self.planned_next {
            return;
        }
        self.awaited
            .retain(|awaited| awaited.purpose != Purpose::Next);
        self.planned_next = wanted;
        match wanted {
            Some(entry) => self.ask_for(entry, Purpose::Next),
            None => self.engine.set_next(None),
        }
    }

    fn mark_unplayable(&mut self, entry: EntryId, reason: String) {
        self.failures += 1;
        self.update_queue(|queue| {
            if let Some(entry) = queue
                .entries
                .iter_mut()
                .find(|candidate| candidate.id == entry)
            {
                entry.unplayable = Some(reason.clone());
            }
        });
        self.publish(Change::Notice(Notice::Unplayable { entry, reason }));
    }

    /// Too many tracks in a row could not be played: stops and says so.
    fn stop_after_failures(&mut self) {
        let failures = self.failures;
        self.enter_stopped(self.state.transport.current, true);
        self.publish(Change::Notice(Notice::StoppedAfterFailures { failures }));
    }

    /// The current entry cannot be played: moves on to the one after it, or
    /// stops when there is none or too many have failed.
    fn skip_unplayable(&mut self, entry: EntryId) {
        if self.failures >= MAX_CONSECUTIVE_FAILURES {
            self.stop_after_failures();
            return;
        }
        match self.following(entry, true) {
            Some(following) => self.load(following),
            None => self.enter_stopped(self.state.transport.current, false),
        }
    }

    fn frames_to_duration(&self, frames: u64) -> Duration {
        let rate = u64::from(self.engine.sample_rate().unwrap_or(48_000).max(1));
        Duration::from_micros(frames * 1_000_000 / rate)
    }

    /// Puts tracks into the queue as new entries and returns their ids.
    fn insert(&mut self, tracks: Vec<TrackRef>, anchor: Anchor) -> Vec<EntryId> {
        let ids: Vec<EntryId> = (0..tracks.len() as u64)
            .map(|index| EntryId(self.next_entry_id + index))
            .collect();
        self.next_entry_id += tracks.len() as u64;
        if ids.is_empty() {
            return ids;
        }

        // The play order first, while the queue still is as it was.
        if self.state.queue.shuffle {
            let after = |order: &[EntryId], entry: EntryId| {
                order
                    .iter()
                    .position(|id| *id == entry)
                    .map(|index| index + 1)
            };
            match anchor {
                // Somewhere at random among what is still to be played.
                Anchor::End => {
                    let played = self
                        .state
                        .transport
                        .current
                        .and_then(|current| after(&self.order, current))
                        .unwrap_or(0);
                    for id in &ids {
                        let index = played + self.random.below(self.order.len() - played + 1);
                        self.order.insert(index, *id);
                    }
                }
                Anchor::Front => {
                    self.order.splice(0..0, ids.iter().copied());
                }
                Anchor::After(entry) => {
                    let index = after(&self.order, entry).unwrap_or(self.order.len());
                    self.order.splice(index..index, ids.iter().copied());
                }
            }
        }

        let entries = tracks.into_iter().zip(&ids).map(|(track, id)| QueueEntry {
            id: *id,
            track,
            unplayable: None,
        });
        self.update_queue(|queue| {
            let index = match anchor {
                Anchor::End => queue.entries.len(),
                Anchor::Front => 0,
                Anchor::After(entry) => queue
                    .position_of(entry)
                    .map_or(queue.entries.len(), |index| index + 1),
            };
            queue.entries.splice(index..index, entries);
        });
        self.prepare_next(false);
        ids
    }

    /// Where entries to be played next go.
    fn next_anchor(&self) -> Anchor {
        self.state
            .transport
            .current
            .filter(|current| self.state.queue.entry(*current).is_some())
            .map_or(Anchor::Front, Anchor::After)
    }

    fn cancel_expansions(&mut self) {
        for expansion in std::mem::take(&mut self.expansions) {
            self.library.cancel(expansion.ticket);
        }
    }

    fn clear(&mut self) {
        self.cancel_expansions();
        if self.state.transport.state != PlayState::Stopped {
            self.engine.stop();
        }
        self.enter_stopped(None, false);
        self.order.clear();
        self.update_queue(|queue| queue.entries.clear());
    }

    fn remove(&mut self, entries: &[EntryId]) {
        let gone = |id: EntryId| entries.contains(&id);
        let current = self.state.transport.current;
        // What takes the current entry's place when it is removed: the next
        // entry in the play order that stays.
        let successor = current
            .filter(|current| gone(*current))
            .and_then(|current| {
                let order = self.play_order();
                let position = order.iter().position(|id| *id == current)?;
                order[position + 1..].iter().copied().find(|id| !gone(*id))
            });
        self.order.retain(|id| !gone(*id));
        self.awaited.retain(|awaited| !gone(awaited.entry));
        self.update_queue(|queue| queue.entries.retain(|entry| !gone(entry.id)));

        if current.is_some_and(gone) {
            match (self.state.transport.state, successor) {
                (PlayState::Stopped, successor) => self.enter_stopped(successor, false),
                (_, Some(successor)) => self.go_to(successor),
                (_, None) => self.enter_stopped(None, true),
            }
        } else {
            self.prepare_next(false);
        }
    }

    /// Starts the current track again.
    fn restart(&mut self, current: EntryId) {
        if self.is_active() && self.state.transport.seekable {
            self.engine.seek(0);
            self.update_transport(|transport| transport.position = Duration::ZERO);
        } else {
            self.go_to(current);
        }
    }

    /// Handles a command. One that makes no sense in the current state
    /// changes nothing.
    pub fn command(&mut self, command: Command) {
        let transport = &self.state.transport;
        match command {
            Command::Play => match transport.state {
                PlayState::Stopped => {
                    let entry = transport
                        .current
                        .filter(|current| self.state.queue.entry(*current).is_some())
                        .or_else(|| self.play_order().first().copied());
                    match entry {
                        Some(entry) => {
                            // Pressing play is a new attempt at everything.
                            self.failures = 0;
                            self.update_queue(|queue| {
                                for entry in &mut queue.entries {
                                    entry.unplayable = None;
                                }
                            });
                            self.load(entry);
                        }
                        // Nothing to play yet, but tracks are on their way:
                        // the first to arrive is played.
                        None => {
                            if let Some(expansion) = self.expansions.first_mut() {
                                expansion.play = true;
                            }
                        }
                    }
                }
                PlayState::Paused => match (self.resume_at.take(), transport.current) {
                    // Paused since the player started: nothing is loaded
                    // yet. The entry is played from where it was left.
                    (Some(position), Some(entry)) => {
                        self.engine.resume();
                        self.load(entry);
                        self.pending_start = Some(position);
                    }
                    _ => {
                        self.engine.resume();
                        self.update_transport(|transport| transport.state = PlayState::Playing);
                    }
                },
                PlayState::Loading | PlayState::Playing => {}
            },
            Command::Pause => {
                if transport.state == PlayState::Playing {
                    self.engine.pause();
                    self.update_transport(|transport| transport.state = PlayState::Paused);
                }
            }
            Command::TogglePlay => {
                let command = if transport.state == PlayState::Playing {
                    Command::Pause
                } else {
                    Command::Play
                };
                self.command(command);
            }
            Command::Stop => {
                if transport.state != PlayState::Stopped {
                    self.enter_stopped(transport.current, true);
                }
            }
            Command::Seek(position) => {
                if self.resume_at.is_some() {
                    // Nothing is loaded yet: the entry will be picked up at
                    // the new position.
                    self.resume_at = Some(position);
                    self.update_transport(|transport| transport.position = position);
                    self.mark_dirty(SavedFile::Session);
                } else if self.is_active() && transport.seekable {
                    let position = transport
                        .duration
                        .map_or(position, |duration| position.min(duration));
                    let rate = u128::from(self.engine.sample_rate().unwrap_or(48_000));
                    self.engine
                        .seek((position.as_micros() * rate / 1_000_000) as u64);
                    self.seek_pending = true;
                    self.update_transport(|transport| transport.position = position);
                }
            }
            Command::PlayEntry(entry) => {
                if self.state.queue.entry(entry).is_none() {
                    return;
                }
                // Under shuffle the entry is played out of turn: it takes
                // the place after the current one, so that what comes before
                // the current entry stays what was played.
                if self.state.queue.shuffle
                    && let Some(current) = transport.current
                    && current != entry
                    && self.order.contains(&current)
                {
                    self.order.retain(|id| *id != entry);
                    let index = self.order.iter().position(|id| *id == current).unwrap_or(0);
                    self.order.insert(index + 1, entry);
                    self.mark_dirty(SavedFile::Queue);
                }
                self.engine.resume();
                self.load(entry);
            }
            Command::Next => {
                if let Some(following) = transport
                    .current
                    .and_then(|current| self.following(current, false))
                {
                    self.go_to(following);
                }
            }
            Command::Previous => {
                let Some(current) = transport
                    .current
                    .filter(|current| self.state.queue.entry(*current).is_some())
                else {
                    return;
                };
                let position = match self.engine.position() {
                    Some((entry, frames)) if entry == current && self.is_active() => {
                        self.frames_to_duration(frames)
                    }
                    _ => transport.position,
                };
                if position > PREVIOUS_RESTARTS_AFTER {
                    self.restart(current);
                } else if let Some(before) = self.preceding(current) {
                    self.go_to(before);
                } else if self.state.transport.state != PlayState::Stopped {
                    self.restart(current);
                }
            }
            Command::Enqueue(tracks) => {
                self.insert(tracks, Anchor::End);
            }
            Command::EnqueueNext(tracks) => {
                let anchor = self.next_anchor();
                self.insert(tracks, anchor);
            }
            Command::PlayTracks(tracks) => {
                if tracks.is_empty() {
                    return;
                }
                self.clear();
                let entries = self.insert(tracks, Anchor::End);
                if let Some(first) = entries.first() {
                    self.command(Command::PlayEntry(*first));
                }
            }
            Command::Add {
                sources,
                place,
                play,
            } => {
                if sources.is_empty() {
                    return;
                }
                let ticket = self.ticket();
                self.expansions.push(Expansion {
                    ticket,
                    place,
                    last: None,
                    play,
                });
                self.library.expand(ticket, &sources);
            }
            Command::Replace(sources) => {
                self.clear();
                self.command(Command::Add {
                    sources,
                    place: Place::End,
                    play: true,
                });
            }
            Command::Remove(entries) => {
                let entries: Vec<EntryId> = entries
                    .into_iter()
                    .filter(|entry| self.state.queue.entry(*entry).is_some())
                    .collect();
                if !entries.is_empty() {
                    self.remove(&entries);
                }
            }
            Command::ExpandSubsongs { entry, count } => {
                let Some(track) = self
                    .state
                    .queue
                    .entry(entry)
                    .map(|entry| entry.track.clone())
                else {
                    return;
                };
                if count < 2 {
                    return;
                }
                // The other pieces go in after the entry, which stays, so
                // that what is playing goes on playing.
                let rest: Vec<TrackRef> = (0..count)
                    .filter(|piece| *piece != track.subsong)
                    .map(|piece| TrackRef {
                        path: track.path.clone(),
                        subsong: piece,
                    })
                    .collect();
                self.insert(rest, Anchor::After(entry));
            }
            Command::Move { entry, to } => {
                let Some(from) = self.state.queue.position_of(entry) else {
                    return;
                };
                self.update_queue(|queue| {
                    let moved = queue.entries.remove(from);
                    let to = to.min(queue.entries.len());
                    queue.entries.insert(to, moved);
                });
                self.prepare_next(false);
            }
            Command::Clear => {
                if !self.state.queue.entries.is_empty() || !self.expansions.is_empty() {
                    self.clear();
                }
            }
            Command::SetShuffle(shuffle) => {
                if self.state.queue.shuffle == shuffle {
                    return;
                }
                self.order.clear();
                if shuffle {
                    let current = transport.current;
                    // A new order over what is still to be played, with the
                    // current entry first.
                    let mut rest: Vec<EntryId> = self
                        .state
                        .queue
                        .entries
                        .iter()
                        .map(|entry| entry.id)
                        .filter(|id| Some(*id) != current)
                        .collect();
                    self.random.shuffle(&mut rest);
                    self.order.extend(
                        current.filter(|current| self.state.queue.entry(*current).is_some()),
                    );
                    self.order.extend(rest);
                }
                self.update_queue(|queue| queue.shuffle = shuffle);
                self.prepare_next(false);
            }
            Command::SetRepeat(repeat) => {
                self.update_queue(|queue| queue.repeat = repeat);
                self.prepare_next(false);
            }
            Command::SetVolume(volume) => {
                let volume = if volume.is_finite() {
                    volume.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                self.engine.set_volume(volume);
                self.update_output(|output| output.volume = volume);
            }
            Command::SetMuted(muted) => {
                self.engine.set_muted(muted);
                self.update_output(|output| output.muted = muted);
            }
            Command::SetUiSetting { key, value } => {
                let before = self.state.settings.clone();
                let ui = &mut self.state.settings.ui;
                ui.retain(|(existing, _)| *existing != key);
                if !value.is_empty() {
                    ui.push((key, value));
                    ui.sort();
                }
                if self.state.settings != before {
                    self.publish(Change::Settings(self.state.settings.clone()));
                }
            }
            Command::SetAudio(audio) => {
                let audio = audio.fitted();
                if audio != self.state.audio {
                    self.engine.set_audio(&audio);
                    self.state.audio = audio.clone();
                    self.publish(Change::Audio(audio));
                }
            }
            Command::ListDevices => self.engine.list_devices(),
            Command::AddMusicFolder(folder) => {
                let folder = MusicFolder::new(std::path::absolute(&folder).unwrap_or(folder)).path;
                let folders = &mut self.state.music_folders;
                if !folders.iter().any(|named| folder.starts_with(&named.path)) {
                    folders.retain(|named| !named.path.starts_with(&folder));
                    folders.push(MusicFolder::new(folder));
                    self.music_folders_changed();
                }
            }
            Command::RemoveMusicFolder(folder) => {
                let folder = MusicFolder::new(std::path::absolute(&folder).unwrap_or(folder)).path;
                let folders = &mut self.state.music_folders;
                let before = folders.len();
                folders.retain(|named| named.path != folder);
                if folders.len() != before {
                    self.music_folders_changed();
                }
            }
            Command::ScanMusicFolders => self.library.scan_music_folders(),
            Command::Plugin(command) => self.plugin_command(command),
        }
    }

    /// Publishes and saves the music folders, and gives them to the
    /// Library.
    fn music_folders_changed(&mut self) {
        self.mark_dirty(SavedFile::Settings);
        self.publish(Change::MusicFolders(self.state.music_folders.clone()));
        self.give_music_folders();
    }

    pub(crate) fn give_music_folders(&mut self) {
        let folders: Vec<PathBuf> = self
            .state
            .music_folders
            .iter()
            .map(|folder| folder.path.clone())
            .collect();
        self.library.set_music_folders(&folders);
    }

    /// Takes in what the Library says of a music folder. What it says of a
    /// folder that is no longer one changes nothing.
    pub fn music_folder_reported(&mut self, report: FolderReport) {
        let Some(folder) = self
            .state
            .music_folders
            .iter_mut()
            .find(|folder| folder.path == report.folder)
        else {
            return;
        };
        let before = folder.clone();
        match report.news {
            FolderNews::Status(status) => folder.status = status,
            FolderNews::Watched => folder.unwatched = None,
            FolderNews::Unwatched(reason) => folder.unwatched = Some(reason),
        }
        let after = folder.clone();
        if after == before {
            return;
        }
        self.publish(Change::MusicFolders(self.state.music_folders.clone()));
        // The listener is told when a folder stops being watched, once:
        // while it stays so, the settings say it. Whoever starts listening
        // later is told as well, since it mostly happens as the player
        // starts.
        let about = |notice: &Notice| matches!(notice, Notice::MusicFolderUnwatched { folder, .. } if *folder == after.path);
        match (before.unwatched, after.unwatched) {
            (None, Some(reason)) => {
                let notice = Notice::MusicFolderUnwatched {
                    folder: after.path.clone(),
                    reason,
                };
                self.startup_notices.push(notice.clone());
                self.publish(Change::Notice(notice));
            }
            (Some(_), None) => self.startup_notices.retain(|notice| !about(notice)),
            _ => {}
        }
    }

    /// Tells the Library whether to measure loudness, which it does while
    /// volume normalization is on, and which tracks are about to be
    /// played: those after the current one in the play order, the first
    /// [`NAMED_AHEAD`] of them. It is told only what is new to it.
    pub(crate) fn tell_what_is_ahead(&mut self) {
        let on = self.state.audio.replay_gain != ReplayGainMode::Off;
        let turned_on = on && self.measuring_told != Some(true);
        if self.measuring_told != Some(on) {
            self.measuring_told = Some(on);
            self.library.measure_loudness(on);
        }
        if !on {
            return;
        }
        let current = self.state.transport.current;
        let order = self.play_order();
        let from = current
            .and_then(|current| order.iter().position(|id| *id == current))
            .map_or(0, |position| position + 1);
        let ahead: Vec<TrackRef> = order[from.min(order.len())..]
            .iter()
            .filter_map(|id| self.state.queue.entry(*id))
            .take(NAMED_AHEAD)
            .map(|entry| entry.track.clone())
            .collect();
        if turned_on || self.ahead_told != (current, ahead.clone()) {
            self.library.about_to_play(&ahead);
            self.ahead_told = (current, ahead);
        }
    }

    /// Takes in how far the Library has come with measuring loudness.
    pub fn measuring_reported(&mut self, measuring: Measuring) {
        if measuring != self.state.measuring {
            self.state.measuring = measuring;
            self.publish(Change::Measuring(measuring));
        }
    }

    /// Takes in what the Library is doing about the music folders.
    pub fn scan_reported(&mut self, scan: Scan) {
        if scan != self.state.scan {
            self.state.scan = scan;
            self.publish(Change::Scan(scan));
        }
    }

    /// Tells the listener that the Library made its database anew, and
    /// whoever starts listening later as well: it happens as the player
    /// starts, usually before there is a window.
    pub fn library_remade(&mut self, remade: LibraryRemade) {
        let notice = Notice::LibraryRemade {
            moved_to: remade.moved_to,
            reason: remade.reason,
        };
        self.startup_notices.push(notice.clone());
        self.publish(Change::Notice(notice));
    }

    /// Handles the Library's answer to a resolve request. An answer nobody
    /// is waiting for any more changes nothing.
    pub fn resolved(&mut self, resolved: Resolved) {
        let Some(index) = self
            .awaited
            .iter()
            .position(|awaited| awaited.ticket == resolved.ticket)
        else {
            return;
        };
        let awaited = self.awaited.remove(index);
        match (awaited.purpose, resolved.result) {
            (Purpose::Play, Ok(track)) => {
                let rate = u128::from(self.engine.sample_rate().unwrap_or(48_000));
                let start = self.pending_start.take().unwrap_or_default();
                self.engine.play(EngineTrack {
                    entry: awaited.entry,
                    path: track.path,
                    subsong: track.subsong,
                    start_frame: (start.as_micros() * rate / 1_000_000) as u64,
                });
            }
            (Purpose::Play, Err(reason)) => {
                self.mark_unplayable(awaited.entry, reason);
                self.skip_unplayable(awaited.entry);
            }
            (Purpose::Next, Ok(track)) => self.engine.set_next(Some(EngineTrack {
                entry: awaited.entry,
                path: track.path,
                subsong: track.subsong,
                start_frame: 0,
            })),
            // The entry after it is prepared in its place.
            (Purpose::Next, Err(reason)) => {
                self.mark_unplayable(awaited.entry, reason);
                self.prepare_next(false);
            }
        }
    }

    /// Handles tracks the Library found in sources it was asked to expand.
    /// Tracks for a request that has been cancelled change nothing.
    pub fn expanded(&mut self, expanded: Expanded) {
        let Some(index) = self
            .expansions
            .iter()
            .position(|expansion| expansion.ticket == expanded.ticket)
        else {
            return;
        };
        let expansion = self.expansions[index];
        let anchor = match expansion.place {
            Place::End => Anchor::End,
            Place::Next => expansion
                .last
                .filter(|last| self.state.queue.entry(*last).is_some())
                .map_or_else(|| self.next_anchor(), Anchor::After),
        };
        let ids = self.insert(expanded.tracks, anchor);
        let play = expansion.play && !ids.is_empty();
        if expanded.done {
            self.expansions.remove(index);
        } else {
            let expansion = &mut self.expansions[index];
            expansion.last = ids.last().copied().or(expansion.last);
            expansion.play &= ids.is_empty();
        }
        if play {
            self.failures = 0;
            self.engine.resume();
            self.load(ids[0]);
        }
    }

    /// Handles a report from the Audio Engine. A report about something that
    /// is no longer current changes nothing.
    pub fn report(&mut self, report: EngineReport) {
        let current = self.state.transport.current;
        match report {
            EngineReport::TrackOpened {
                entry,
                frames,
                sample_rate,
                seekable,
            } => {
                let duration = frames.map(|frames| {
                    Duration::from_micros(frames * 1_000_000 / u64::from(sample_rate.max(1)))
                });
                // The entry that follows is opened while the current one
                // still plays. With one track repeating it is the same entry.
                if self.planned_next == Some(entry) && self.is_active() {
                    self.opened_ahead = Some((entry, duration, seekable));
                } else if current == Some(entry) {
                    self.update_transport(|transport| {
                        transport.duration = duration;
                        transport.seekable = seekable;
                    });
                }
            }
            EngineReport::TrackStarted { entry, position } => {
                if current != Some(entry) {
                    return;
                }
                let position = self.frames_to_duration(position);
                self.seek_pending = false;
                let was_loading = self.state.transport.state == PlayState::Loading;
                self.update_transport(|transport| {
                    if transport.state == PlayState::Loading {
                        transport.state = PlayState::Playing;
                    }
                    transport.position = position;
                });
                if was_loading {
                    self.failures = 0;
                    self.prepare_next(true);
                }
            }
            EngineReport::TrackBoundary { from, to } => {
                if current != Some(from) || self.state.queue.entry(to).is_none() {
                    return;
                }
                self.failures = 0;
                self.seek_pending = false;
                let (duration, seekable) = match self.opened_ahead.take() {
                    Some((entry, duration, seekable)) if entry == to => (duration, seekable),
                    _ => (None, false),
                };
                self.update_transport(|transport| {
                    *transport = Transport {
                        state: transport.state,
                        current: Some(to),
                        position: Duration::ZERO,
                        duration,
                        seekable,
                    };
                });
                self.prepare_next(true);
            }
            EngineReport::TrackFailed { entry, reason } => {
                if self.state.queue.entry(entry).is_none() {
                    return;
                }
                let loading = self.state.transport.state == PlayState::Loading;
                if current == Some(entry) && loading {
                    self.mark_unplayable(entry, reason);
                    self.skip_unplayable(entry);
                } else if self.planned_next == Some(entry) && current != Some(entry) {
                    // The entry that was to follow cannot be opened: the one
                    // after it is prepared in its place.
                    self.mark_unplayable(entry, reason);
                    self.prepare_next(false);
                } else {
                    // A track that fails while it is being heard plays out
                    // what it has; the engine then reports the next track or
                    // the end.
                    self.mark_unplayable(entry, reason);
                }
            }
            EngineReport::Plugin(report) => self.plugin_report(report),
            EngineReport::Dropout(cause) => {
                self.publish(Change::Notice(Notice::Dropout(cause)));
            }
            EngineReport::NoOutput { reason } => {
                // Whoever starts listening later is told as well.
                let notice = Notice::NoAudioOutput { reason };
                self.startup_notices.push(notice.clone());
                self.publish(Change::Notice(notice));
            }
            EngineReport::Devices(devices) => {
                if devices != self.state.devices {
                    self.state.devices.clone_from(&devices);
                    self.publish(Change::Devices(devices));
                }
            }
            EngineReport::EndOfAudio => {
                // While a track is being loaded, the end of the audio before
                // it is not the end of playback.
                if !self.is_active() {
                    return;
                }
                if self.failures >= MAX_CONSECUTIVE_FAILURES {
                    self.stop_after_failures();
                    return;
                }
                // The audio has ended although an entry was still to come:
                // it was not prepared in time, or could not be opened. That
                // is no reason to stop; playback goes on with the next entry
                // that can be played, after a gap.
                match current.and_then(|current| self.following(current, true)) {
                    Some(following) => self.load(following),
                    None => self.enter_stopped(current, false),
                }
            }
        }
    }

    /// Brings the published position up to date with the engine's. Called a
    /// few times a second while the control thread is otherwise idle.
    pub fn tick(&mut self) {
        if self.state.transport.state == PlayState::Playing
            && !self.seek_pending
            && let Some((entry, frames)) = self.engine.position()
            && self.state.transport.current == Some(entry)
        {
            let position = self.frames_to_duration(frames);
            self.update_transport(|transport| transport.position = position);
        }
        self.save_due();
    }
}

impl<E, L> Core<E, L> {
    /// The state the plugin in a chain slot saved last, if it has saved any.
    pub fn slot_state(&self, slot: SlotId) -> Option<&[u8]> {
        self.slot_states.get(&slot).map(Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Call, rig, track};

    const SECOND: Duration = Duration::from_secs(1);

    // nornheim: SOFT-19/AC8
    #[test]
    fn play_when_stopped_starts_loading_the_first_entry() {
        let mut rig = rig(3);

        rig.core.command(Command::Play);

        assert_eq!(
            rig.core.state().transport,
            Transport {
                state: PlayState::Loading,
                current: Some(EntryId(1)),
                ..Transport::default()
            }
        );
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn play_when_stopped_asks_the_library_where_the_entrys_track_is() {
        let mut rig = rig(3);

        rig.core.command(Command::Play);

        assert_eq!(rig.shared.borrow().requests.last().unwrap().1, track(1));
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn entry_the_library_found_is_given_to_the_engine_to_play() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);

        rig.found();

        assert_eq!(rig.calls(), [Call::Play(EntryId(1))]);
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn track_started_while_loading_enters_playing() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        rig.found();

        rig.core.report(EngineReport::TrackStarted {
            entry: EntryId(1),
            position: 0,
        });

        assert_eq!(rig.core.state().transport.state, PlayState::Playing);
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn track_opened_sets_the_duration_and_whether_it_can_be_sought_in() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        rig.found();

        rig.core.report(EngineReport::TrackOpened {
            entry: EntryId(1),
            frames: Some(441_000),
            sample_rate: 44_100,
            seekable: true,
        });

        let transport = &rig.core.state().transport;
        assert_eq!(
            (transport.duration, transport.seekable),
            (Some(Duration::from_secs(10)), true)
        );
    }

    // nornheim: SOFT-19
    #[test]
    fn track_without_a_length_has_no_duration() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        rig.found();

        rig.core.report(EngineReport::TrackOpened {
            entry: EntryId(1),
            frames: None,
            sample_rate: 48_000,
            seekable: false,
        });

        assert_eq!(rig.core.state().transport.duration, None);
    }

    // nornheim: SOFT-20/AC5
    #[test]
    fn track_started_has_the_library_asked_for_the_entry_that_follows() {
        let mut rig = rig(3);

        rig.playing();

        assert_eq!(rig.shared.borrow().requests.last().unwrap().1, track(2));
    }

    // nornheim: SOFT-20/AC5
    #[test]
    fn following_entry_the_library_found_is_given_to_the_engine_as_next() {
        let mut rig = rig(3);
        rig.playing();

        rig.found();

        assert_eq!(rig.calls().last(), Some(&Call::SetNext(Some(EntryId(2)))));
    }

    // nornheim: SOFT-20/AC5
    #[test]
    fn last_entry_starting_tells_the_engine_that_nothing_follows() {
        let mut rig = rig(1);

        rig.playing();

        assert_eq!(rig.calls().last(), Some(&Call::SetNext(None)));
    }

    // nornheim: SOFT-19/AC8, SOFT-20/AC6
    #[test]
    fn entry_the_library_cannot_find_is_marked_with_the_reason() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);

        rig.not_found("the file is missing");

        assert_eq!(
            rig.core.state().queue.entries[0].unplayable.as_deref(),
            Some("the file is missing")
        );
    }

    // nornheim: SOFT-19/AC8, SOFT-20/AC6
    #[test]
    fn entry_the_library_cannot_find_is_passed_over_for_the_one_after_it() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);

        rig.not_found("the file is missing");

        assert_eq!(
            rig.core.state().transport,
            Transport {
                state: PlayState::Loading,
                current: Some(EntryId(2)),
                ..Transport::default()
            }
        );
    }

    // nornheim: SOFT-19/AC8, SOFT-20/AC6
    #[test]
    fn entry_the_engine_cannot_open_is_passed_over_for_the_one_after_it() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        rig.found();

        rig.core.report(EngineReport::TrackFailed {
            entry: EntryId(1),
            reason: "no decoder plugin accepts this file".into(),
        });

        assert_eq!(rig.core.state().transport.current, Some(EntryId(2)));
    }

    // nornheim: SOFT-30/AC5
    #[test]
    fn unplayable_entry_is_announced_with_a_notice() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        rig.published();

        rig.not_found("the file is missing");

        assert!(
            rig.published()
                .contains(&Change::Notice(Notice::Unplayable {
                    entry: EntryId(1),
                    reason: "the file is missing".into(),
                }))
        );
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn unplayable_last_entry_ends_in_stopped() {
        let mut rig = rig(1);
        rig.core.command(Command::Play);

        rig.not_found("the file is missing");

        assert_eq!(rig.core.state().transport.state, PlayState::Stopped);
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn pause_when_playing_enters_paused() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Pause);

        assert_eq!(rig.core.state().transport.state, PlayState::Paused);
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn pause_when_playing_pauses_the_engine() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Pause);

        assert_eq!(rig.calls().last(), Some(&Call::Pause));
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn play_when_paused_enters_playing() {
        let mut rig = rig(3);
        rig.playing();
        rig.core.command(Command::Pause);

        rig.core.command(Command::Play);

        assert_eq!(rig.core.state().transport.state, PlayState::Playing);
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn play_when_paused_resumes_the_engine_without_loading_anything() {
        let mut rig = rig(3);
        rig.playing();
        rig.core.command(Command::Pause);
        let mark = rig.call_count();

        rig.core.command(Command::Play);

        assert_eq!(rig.calls_since(mark), [Call::Resume]);
    }

    // nornheim: SOFT-19
    #[test]
    fn toggle_when_playing_pauses() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::TogglePlay);

        assert_eq!(rig.core.state().transport.state, PlayState::Paused);
    }

    // nornheim: SOFT-19
    #[test]
    fn toggle_when_stopped_starts_loading() {
        let mut rig = rig(3);

        rig.core.command(Command::TogglePlay);

        assert_eq!(rig.core.state().transport.state, PlayState::Loading);
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn seek_when_playing_tells_the_engine_the_position_in_frames() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Seek(2 * SECOND));

        assert_eq!(rig.calls().last(), Some(&Call::Seek(96_000)));
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn seek_moves_the_published_position_at_once() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Seek(2 * SECOND));

        assert_eq!(rig.core.state().transport.position, 2 * SECOND);
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn seek_when_paused_stays_paused() {
        let mut rig = rig(3);
        rig.playing();
        rig.core.command(Command::Pause);

        rig.core.command(Command::Seek(2 * SECOND));

        assert_eq!(rig.core.state().transport.state, PlayState::Paused);
    }

    // nornheim: SOFT-19
    #[test]
    fn seek_beyond_the_end_goes_to_the_end() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Seek(500 * SECOND));

        assert_eq!(rig.core.state().transport.position, 100 * SECOND);
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn seek_in_a_track_that_cannot_be_sought_in_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        rig.found();
        rig.core.report(EngineReport::TrackOpened {
            entry: EntryId(1),
            frames: None,
            sample_rate: 48_000,
            seekable: false,
        });
        rig.core.report(EngineReport::TrackStarted {
            entry: EntryId(1),
            position: 0,
        });
        let before = rig.core.state().clone();

        rig.core.command(Command::Seek(2 * SECOND));

        assert_eq!(rig.core.state(), &before);
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn boundary_makes_the_prepared_entry_current_and_stays_playing() {
        let mut rig = rig(3);
        rig.playing();
        rig.found();

        rig.core.report(EngineReport::TrackBoundary {
            from: EntryId(1),
            to: EntryId(2),
        });

        assert_eq!(
            rig.core.state().transport,
            Transport {
                state: PlayState::Playing,
                current: Some(EntryId(2)),
                ..Transport::default()
            }
        );
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn boundary_gives_the_new_current_entry_the_duration_it_was_opened_with() {
        let mut rig = rig(3);
        rig.playing();
        rig.found();
        rig.core.report(EngineReport::TrackOpened {
            entry: EntryId(2),
            frames: Some(96_000),
            sample_rate: 48_000,
            seekable: true,
        });

        rig.core.report(EngineReport::TrackBoundary {
            from: EntryId(1),
            to: EntryId(2),
        });

        let transport = &rig.core.state().transport;
        assert_eq!(
            (transport.duration, transport.seekable),
            (Some(2 * SECOND), true)
        );
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn boundary_needs_no_instruction_to_the_engine_but_the_entry_after() {
        let mut rig = rig(3);
        rig.playing();
        rig.found();
        let mark = rig.call_count();

        rig.core.report(EngineReport::TrackBoundary {
            from: EntryId(1),
            to: EntryId(2),
        });
        rig.found();

        assert_eq!(rig.calls_since(mark), [Call::SetNext(Some(EntryId(3)))]);
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn end_of_audio_when_playing_enters_stopped_at_the_start_of_the_current_entry() {
        let mut rig = rig(1);
        rig.playing();

        rig.core.report(EngineReport::EndOfAudio);

        assert_eq!(
            rig.core.state().transport,
            Transport {
                state: PlayState::Stopped,
                current: Some(EntryId(1)),
                ..Transport::default()
            }
        );
    }

    // nornheim: SOFT-19
    #[test]
    fn end_of_audio_with_an_entry_still_to_come_starts_loading_that_entry() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.report(EngineReport::EndOfAudio);

        assert_eq!(
            rig.core.state().transport,
            Transport {
                state: PlayState::Loading,
                current: Some(EntryId(2)),
                ..Transport::default()
            }
        );
    }

    // nornheim: SOFT-20/AC6
    #[test]
    fn end_of_audio_passes_over_an_entry_already_found_unplayable() {
        let mut rig = rig(3);
        rig.playing();
        rig.not_found("the file is missing");

        rig.core.report(EngineReport::EndOfAudio);

        assert_eq!(rig.core.state().transport.current, Some(EntryId(3)));
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn stop_when_playing_enters_stopped_at_the_start_of_the_current_entry() {
        let mut rig = rig(3);
        rig.playing();
        rig.core.command(Command::Seek(2 * SECOND));

        rig.core.command(Command::Stop);

        assert_eq!(
            rig.core.state().transport,
            Transport {
                state: PlayState::Stopped,
                current: Some(EntryId(1)),
                ..Transport::default()
            }
        );
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn stop_stops_the_engine() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Stop);

        assert!(rig.calls().contains(&Call::Stop));
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn play_after_stop_loads_the_entry_that_was_current() {
        let mut rig = rig(3);
        rig.playing();
        rig.found();
        rig.core.report(EngineReport::TrackBoundary {
            from: EntryId(1),
            to: EntryId(2),
        });
        rig.core.command(Command::Stop);

        rig.core.command(Command::Play);

        assert_eq!(rig.core.state().transport.current, Some(EntryId(2)));
    }

    // nornheim: SOFT-19
    #[test]
    fn play_entry_starts_loading_that_entry() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::PlayEntry(EntryId(3)));

        assert_eq!(
            rig.core.state().transport,
            Transport {
                state: PlayState::Loading,
                current: Some(EntryId(3)),
                ..Transport::default()
            }
        );
    }

    // nornheim: SOFT-19/AC11
    #[test]
    fn pause_when_stopped_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        let before = rig.core.state().clone();

        rig.core.command(Command::Pause);

        assert_eq!(rig.core.state(), &before);
    }

    // nornheim: SOFT-19/AC11
    #[test]
    fn command_that_does_not_apply_publishes_no_change() {
        let mut rig = rig(3);

        rig.core.command(Command::Pause);
        rig.core.command(Command::Stop);
        rig.core.command(Command::Seek(SECOND));

        assert_eq!(rig.published(), []);
    }

    // nornheim: SOFT-19/AC11
    #[test]
    fn play_entry_that_is_not_in_the_queue_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        rig.playing();
        let before = rig.core.state().clone();

        rig.core.command(Command::PlayEntry(EntryId(99)));

        assert_eq!(rig.core.state(), &before);
    }

    // nornheim: SOFT-19/AC11
    #[test]
    fn play_with_an_empty_queue_leaves_the_state_as_it_was() {
        let mut rig = rig(0);
        let before = rig.core.state().clone();

        rig.core.command(Command::Play);

        assert_eq!(rig.core.state(), &before);
    }

    // nornheim: SOFT-19/AC12
    #[test]
    fn library_answer_that_arrives_after_stop_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        rig.core.command(Command::Stop);
        let before = rig.core.state().clone();

        rig.found();

        assert_eq!(rig.core.state(), &before);
    }

    // nornheim: SOFT-19/AC12
    #[test]
    fn library_answer_that_arrives_after_stop_gives_the_engine_nothing_to_play() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        rig.core.command(Command::Stop);
        let mark = rig.call_count();

        rig.found();

        assert_eq!(rig.calls_since(mark), []);
    }

    // nornheim: SOFT-19/AC12
    #[test]
    fn library_answer_for_an_entry_since_replaced_by_another_is_not_played() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        let (overtaken, overtaken_track) = rig.shared.borrow().requests.last().cloned().unwrap();
        rig.core.command(Command::PlayEntry(EntryId(3)));
        let mark = rig.call_count();

        rig.core.resolved(Resolved {
            ticket: overtaken,
            result: Ok(overtaken_track),
        });

        assert_eq!(rig.calls_since(mark), []);
    }

    // nornheim: SOFT-19/AC12
    #[test]
    fn report_that_a_track_started_which_is_not_current_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        rig.core.command(Command::PlayEntry(EntryId(3)));
        let before = rig.core.state().clone();

        rig.core.report(EngineReport::TrackStarted {
            entry: EntryId(1),
            position: 0,
        });

        assert_eq!(rig.core.state(), &before);
    }

    // nornheim: SOFT-19/AC12
    #[test]
    fn end_of_audio_while_loading_another_track_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        rig.playing();
        rig.core.command(Command::PlayEntry(EntryId(3)));
        let before = rig.core.state().clone();

        rig.core.report(EngineReport::EndOfAudio);

        assert_eq!(rig.core.state(), &before);
    }

    // nornheim: SOFT-30/AC5
    #[test]
    fn dropout_is_announced_with_what_it_is_put_down_to() {
        let mut rig = rig(1);
        rig.playing();
        rig.published();

        rig.core
            .report(EngineReport::Dropout(crate::state::DropoutCause::Decoder(
                "org.example.slow".into(),
            )));

        assert_eq!(
            rig.published(),
            [Change::Notice(Notice::Dropout(
                crate::state::DropoutCause::Decoder("org.example.slow".into())
            ))]
        );
    }

    // nornheim: SOFT-19/AC2
    #[test]
    fn subscriber_is_sent_the_whole_state_when_it_subscribes() {
        let mut rig = rig(2);
        let (subscriber, changes) = std::sync::mpsc::channel();

        rig.core.subscribe(subscriber);

        assert_eq!(
            changes.try_recv(),
            Ok(Change::Everything(Box::new(rig.core.state().clone())))
        );
    }

    // nornheim: SOFT-19/AC2
    #[test]
    fn subscriber_is_sent_the_transport_when_the_transport_changes() {
        let mut rig = rig(3);

        rig.core.command(Command::Play);

        assert_eq!(
            rig.published(),
            [Change::Transport(rig.core.state().transport.clone())]
        );
    }

    // nornheim: SOFT-19/AC2
    #[test]
    fn subscriber_is_sent_the_queue_when_tracks_are_added() {
        let mut rig = rig(1);

        rig.core.command(Command::Enqueue(vec![track(2)]));

        assert_eq!(
            rig.published(),
            [Change::Queue(rig.core.state().queue.clone())]
        );
    }

    // nornheim: SOFT-87/AC2
    #[test]
    fn playing_tracks_puts_them_in_the_queue_in_the_place_of_what_was_there() {
        let mut rig = rig(3);

        rig.core
            .command(Command::PlayTracks(vec![track(7), track(8)]));

        let tracks: Vec<TrackRef> = rig
            .core
            .state()
            .queue
            .entries
            .iter()
            .map(|entry| entry.track.clone())
            .collect();
        assert_eq!(tracks, [track(7), track(8)]);
    }

    // nornheim: SOFT-87/AC2
    #[test]
    fn playing_tracks_starts_loading_the_first_of_them() {
        let mut rig = rig(3);

        rig.core
            .command(Command::PlayTracks(vec![track(7), track(8)]));

        let first = rig.core.state().queue.entries[0].id;
        assert_eq!(
            (
                rig.core.state().transport.state,
                rig.core.state().transport.current
            ),
            (PlayState::Loading, Some(first))
        );
    }

    // nornheim: SOFT-87/AC2
    #[test]
    fn playing_no_tracks_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        rig.playing();
        let before = rig.core.state().clone();

        rig.core.command(Command::PlayTracks(Vec::new()));

        assert_eq!(rig.core.state(), &before);
    }

    // nornheim: SOFT-20/AC1
    #[test]
    fn tracks_added_become_entries_with_ids_of_their_own_at_the_end_of_the_queue() {
        let mut rig = rig(2);

        rig.core.command(Command::Enqueue(vec![track(7), track(7)]));

        let ids: Vec<u64> = rig
            .core
            .state()
            .queue
            .entries
            .iter()
            .map(|entry| entry.id.0)
            .collect();
        assert_eq!(ids, [1, 2, 3, 4]);
    }

    // nornheim: SOFT-20/AC5
    #[test]
    fn track_added_while_the_last_entry_plays_is_prepared_to_follow_it() {
        let mut rig = rig(1);
        rig.playing();

        rig.core.command(Command::Enqueue(vec![track(2)]));
        rig.found();

        assert_eq!(rig.calls().last(), Some(&Call::SetNext(Some(EntryId(2)))));
    }

    // nornheim: SOFT-19
    #[test]
    fn volume_is_passed_to_the_engine_and_published() {
        let mut rig = rig(0);

        rig.core.command(Command::SetVolume(0.25));

        assert_eq!(
            (rig.calls(), rig.published()),
            (
                vec![Call::SetVolume(0.25)],
                vec![Change::Output(Output {
                    volume: 0.25,
                    muted: false
                })]
            )
        );
    }

    fn headphones_with_a_long_buffer() -> AudioSettings {
        AudioSettings {
            device: Some("headphones".into()),
            buffer_ms: 300,
            replay_gain: crate::state::ReplayGainMode::Album,
            level_lufs: -16.0,
        }
    }

    // nornheim: SOFT-34/AC5
    #[test]
    fn audio_settings_are_passed_to_the_engine_and_published() {
        let mut rig = rig(0);

        rig.core
            .command(Command::SetAudio(headphones_with_a_long_buffer()));

        assert_eq!(
            (rig.calls(), rig.published()),
            (
                vec![Call::SetAudio(headphones_with_a_long_buffer())],
                vec![Change::Audio(headphones_with_a_long_buffer())]
            )
        );
    }

    // nornheim: SOFT-34/AC5
    #[test]
    fn buffer_length_below_the_shortest_is_brought_up_to_the_shortest() {
        let mut rig = rig(0);

        rig.core.command(Command::SetAudio(AudioSettings {
            buffer_ms: 5,
            ..AudioSettings::default()
        }));

        assert_eq!(rig.core.state().audio.buffer_ms, 50);
    }

    // nornheim: SOFT-117/AC2
    #[test]
    fn level_above_the_loudest_is_brought_down_to_the_loudest() {
        let mut rig = rig(0);

        rig.core.command(Command::SetAudio(AudioSettings {
            level_lufs: 0.0,
            ..AudioSettings::default()
        }));

        assert_eq!(rig.core.state().audio.level_lufs, -8.0);
    }

    // nornheim: SOFT-38/AC6
    #[test]
    fn player_started_without_an_audio_output_announces_it_with_the_reason() {
        let mut rig = rig(0);

        rig.core.report(EngineReport::NoOutput {
            reason: "there is no audio output device".into(),
        });

        assert_eq!(
            rig.published(),
            [Change::Notice(Notice::NoAudioOutput {
                reason: "there is no audio output device".into()
            })]
        );
    }

    fn remade() -> (LibraryRemade, Notice) {
        let moved_to = std::path::PathBuf::from("/data/library.db.aside");
        let reason = "file is not a database".to_owned();
        (
            LibraryRemade {
                moved_to: moved_to.clone(),
                reason: reason.clone(),
            },
            Notice::LibraryRemade { moved_to, reason },
        )
    }

    // nornheim: SOFT-80/AC4
    #[test]
    fn library_database_made_anew_is_announced_with_the_reason_and_where_the_old_one_is() {
        let mut rig = rig(0);
        let (remade, notice) = remade();

        rig.core.library_remade(remade);

        assert_eq!(rig.published(), [Change::Notice(notice)]);
    }

    // nornheim: SOFT-80/AC4
    #[test]
    fn library_database_made_anew_is_announced_to_a_subscriber_that_comes_later() {
        let mut rig = rig(0);
        let (remade, notice) = remade();
        rig.core.library_remade(remade);
        let (subscriber, changes) = std::sync::mpsc::channel();

        rig.core.subscribe(subscriber);

        assert_eq!(changes.try_iter().nth(1), Some(Change::Notice(notice)));
    }

    // nornheim: SOFT-34/AC5
    #[test]
    fn list_devices_asks_the_engine_for_the_output_devices() {
        let mut rig = rig(0);

        rig.core.command(Command::ListDevices);

        assert_eq!(rig.calls(), [Call::ListDevices]);
    }

    // nornheim: SOFT-34/AC5
    #[test]
    fn output_devices_reported_are_published() {
        let mut rig = rig(0);
        let devices = vec![crate::state::OutputDevice {
            id: "headphones".into(),
            name: "Headphones".into(),
            is_default: true,
        }];

        rig.core.report(EngineReport::Devices(devices.clone()));

        assert_eq!(rig.published(), [Change::Devices(devices)]);
    }

    // nornheim: SOFT-19
    #[test]
    fn volume_above_full_is_brought_down_to_full() {
        let mut rig = rig(0);
        rig.core.command(Command::SetVolume(0.5));

        rig.core.command(Command::SetVolume(3.0));

        assert_eq!(rig.core.state().output.volume, 1.0);
    }

    // nornheim: SOFT-19
    #[test]
    fn mute_is_passed_to_the_engine() {
        let mut rig = rig(0);

        rig.core.command(Command::SetMuted(true));

        assert_eq!(rig.calls(), [Call::SetMuted(true)]);
    }

    // nornheim: SOFT-19
    #[test]
    fn tick_while_playing_publishes_the_engines_position() {
        let mut rig = rig(3);
        rig.playing();
        rig.shared.borrow_mut().position = Some((EntryId(1), 72_000));

        rig.core.tick();

        assert_eq!(
            rig.core.state().transport.position,
            Duration::from_millis(1500)
        );
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn tick_after_a_seek_keeps_the_position_sought_while_the_engine_is_still_at_the_old_one() {
        let mut rig = rig(3);
        rig.playing();
        rig.shared.borrow_mut().position = Some((EntryId(1), 72_000));
        rig.core.command(Command::Seek(2 * SECOND));

        rig.core.tick();

        assert_eq!(rig.core.state().transport.position, 2 * SECOND);
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn tick_once_the_engine_reports_the_track_heard_from_the_position_sought_follows_the_engine() {
        let mut rig = rig(3);
        rig.playing();
        rig.core.command(Command::Seek(2 * SECOND));
        rig.core.report(EngineReport::TrackStarted {
            entry: EntryId(1),
            position: 96_000,
        });
        rig.shared.borrow_mut().position = Some((EntryId(1), 120_000));

        rig.core.tick();

        assert_eq!(
            rig.core.state().transport.position,
            Duration::from_millis(2500)
        );
    }

    // nornheim: SOFT-19/AC8
    #[test]
    fn tick_after_another_entry_is_played_following_a_seek_follows_the_engine() {
        let mut rig = rig(3);
        rig.playing();
        rig.core.command(Command::Seek(2 * SECOND));
        rig.core.command(Command::PlayEntry(EntryId(2)));
        rig.core.report(EngineReport::TrackStarted {
            entry: EntryId(2),
            position: 0,
        });
        rig.shared.borrow_mut().position = Some((EntryId(2), 24_000));

        rig.core.tick();

        assert_eq!(
            rig.core.state().transport.position,
            Duration::from_millis(500)
        );
    }

    // nornheim: SOFT-19/AC12
    #[test]
    fn tick_with_a_position_for_another_entry_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        rig.playing();
        rig.shared.borrow_mut().position = Some((EntryId(2), 72_000));
        let before = rig.core.state().clone();

        rig.core.tick();

        assert_eq!(rig.core.state(), &before);
    }

    fn normalization(mode: ReplayGainMode) -> Command {
        Command::SetAudio(AudioSettings {
            replay_gain: mode,
            ..AudioSettings::default()
        })
    }

    // nornheim: SOFT-107/AC7
    #[test]
    fn library_measures_while_normalization_is_on_and_is_told_to_stop_when_it_is_off() {
        let mut rig = rig(0);
        rig.shared.borrow_mut().measuring.clear();

        rig.core.command(normalization(ReplayGainMode::Track));
        rig.core.command(normalization(ReplayGainMode::Album));
        rig.core.command(normalization(ReplayGainMode::Off));

        assert_eq!(rig.shared.borrow().measuring, [true, false]);
    }

    // nornheim: SOFT-108/AC5
    #[test]
    fn tracks_after_the_current_one_are_named_to_the_library_when_the_queue_changes() {
        let mut rig = rig(2);
        rig.playing();
        rig.core.command(normalization(ReplayGainMode::Track));

        rig.core.command(Command::Enqueue(vec![track(7)]));

        assert_eq!(
            rig.shared.borrow().ahead,
            [vec![track(2)], vec![track(2), track(7)]]
        );
    }

    // nornheim: SOFT-108/AC5
    #[test]
    fn tracks_named_to_the_library_start_after_the_track_that_became_current() {
        let mut rig = rig(4);
        rig.core.command(normalization(ReplayGainMode::Track));

        rig.playing_entry(2);

        assert_eq!(
            rig.shared.borrow().ahead.last(),
            Some(&vec![track(3), track(4)])
        );
    }

    // nornheim: SOFT-109/AC2
    #[test]
    fn how_far_measuring_has_come_is_published_as_the_library_reports_it() {
        let mut rig = rig(0);
        rig.changes.try_iter().count();
        let measuring = Measuring {
            measured: 3,
            of: 10,
        };

        rig.core.measuring_reported(measuring);

        assert_eq!(
            rig.changes.try_iter().collect::<Vec<_>>(),
            [Change::Measuring(measuring)]
        );
    }
}
