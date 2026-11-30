//! The state machine: one message in, the state updated, changes published.

use std::sync::mpsc::Sender;
use std::time::Duration;

use crate::ports::{EnginePort, EngineReport, EngineTrack, LibraryPort, Resolved};
use crate::state::{
    Change, EntryId, Notice, Output, PlayState, Queue, QueueEntry, State, TrackRef, Transport,
};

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
    /// Adds tracks to the end of the queue.
    Enqueue(Vec<TrackRef>),
    SetVolume(f32),
    SetMuted(bool),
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
    /// The entry the engine has been told follows the current one.
    prepared_next: Option<EntryId>,
    /// The length of an entry the engine opened ahead of its turn, and
    /// whether it can be sought in, kept until the entry becomes current.
    opened_ahead: Option<(EntryId, Option<Duration>, bool)>,
}

impl<E: EnginePort, L: LibraryPort> Core<E, L> {
    pub fn new(mut engine: E, library: L) -> Self {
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
            prepared_next: None,
            opened_ahead: None,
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

    /// Adds a subscriber. It is sent the whole state now and every change
    /// from now on.
    pub fn subscribe(&mut self, subscriber: Sender<Change>) {
        if subscriber
            .send(Change::Everything(self.state.clone()))
            .is_ok()
        {
            self.subscribers.push(subscriber);
        }
    }

    fn publish(&mut self, change: Change) {
        // A subscriber that has gone is dropped.
        self.subscribers
            .retain(|subscriber| subscriber.send(change.clone()).is_ok());
    }

    /// Changes the transport and publishes it if that changed it.
    fn update_transport(&mut self, update: impl FnOnce(&mut Transport)) {
        let before = self.state.transport.clone();
        update(&mut self.state.transport);
        if self.state.transport != before {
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
        let ticket = self.next_ticket;
        self.next_ticket += 1;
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
        self.prepared_next = None;
        self.update_transport(|transport| {
            *transport = Transport {
                state: PlayState::Loading,
                current: Some(entry),
                ..Transport::default()
            };
        });
        self.ask_for(entry, Purpose::Play);
    }

    /// The entry after `entry` in the queue.
    fn entry_after(&self, entry: EntryId) -> Option<EntryId> {
        let position = self.state.queue.position_of(entry)?;
        self.state
            .queue
            .entries
            .get(position + 1)
            .map(|entry| entry.id)
    }

    /// The first entry after `entry` that has not been found unplayable.
    fn playable_after(&self, entry: EntryId) -> Option<EntryId> {
        let position = self.state.queue.position_of(entry)?;
        self.state.queue.entries[position + 1..]
            .iter()
            .find(|entry| entry.unplayable.is_none())
            .map(|entry| entry.id)
    }

    /// Has the engine prepare the entry that follows the current one.
    fn prepare_next(&mut self) {
        let following = self
            .state
            .transport
            .current
            .and_then(|current| self.entry_after(current));
        match following {
            Some(entry) => self.ask_for(entry, Purpose::Next),
            None => {
                self.awaited
                    .retain(|awaited| awaited.purpose != Purpose::Next);
                self.prepared_next = None;
                self.engine.set_next(None);
            }
        }
    }

    fn mark_unplayable(&mut self, entry: EntryId, reason: String) {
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

    /// The current entry cannot be played: moves on to the one after it, or
    /// stops when there is none.
    fn skip_unplayable(&mut self, entry: EntryId) {
        match self.entry_after(entry) {
            Some(following) => self.load(following),
            None => self.update_transport(|transport| {
                *transport = Transport {
                    current: transport.current,
                    ..Transport::default()
                };
            }),
        }
    }

    fn frames_to_duration(&self, frames: u64) -> Duration {
        let rate = u64::from(self.engine.sample_rate().unwrap_or(48_000).max(1));
        Duration::from_micros(frames * 1_000_000 / rate)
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
                        .or_else(|| self.state.queue.entries.first().map(|entry| entry.id));
                    if let Some(entry) = entry {
                        self.load(entry);
                    }
                }
                PlayState::Paused => {
                    self.engine.resume();
                    self.update_transport(|transport| transport.state = PlayState::Playing);
                }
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
                    self.awaited.clear();
                    self.prepared_next = None;
                    self.engine.stop();
                    // Paused in the engine would mean silence after the next play.
                    self.engine.resume();
                    self.update_transport(|transport| {
                        *transport = Transport {
                            current: transport.current,
                            ..Transport::default()
                        };
                    });
                }
            }
            Command::Seek(position) => {
                let playing = matches!(transport.state, PlayState::Playing | PlayState::Paused);
                if playing && transport.seekable {
                    let position = transport
                        .duration
                        .map_or(position, |duration| position.min(duration));
                    let rate = u128::from(self.engine.sample_rate().unwrap_or(48_000));
                    self.engine
                        .seek((position.as_micros() * rate / 1_000_000) as u64);
                    self.update_transport(|transport| transport.position = position);
                }
            }
            Command::PlayEntry(entry) => {
                if self.state.queue.entry(entry).is_some() {
                    // A pause does not outlive the track it was made in.
                    self.engine.resume();
                    self.load(entry);
                }
            }
            Command::Enqueue(tracks) => {
                if tracks.is_empty() {
                    return;
                }
                let first_id = self.next_entry_id;
                self.next_entry_id += tracks.len() as u64;
                self.update_queue(|queue| {
                    queue
                        .entries
                        .extend(
                            tracks
                                .into_iter()
                                .enumerate()
                                .map(|(index, track)| QueueEntry {
                                    id: EntryId(first_id + index as u64),
                                    track,
                                    unplayable: None,
                                }),
                        );
                });
                // The track playing may have had nothing after it until now.
                let playing = matches!(
                    self.state.transport.state,
                    PlayState::Playing | PlayState::Paused
                );
                if playing && self.prepared_next.is_none() {
                    self.prepare_next();
                }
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
        }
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
            (Purpose::Play, Ok(track)) => self.engine.play(EngineTrack {
                entry: awaited.entry,
                path: track.path,
                subsong: track.subsong,
            }),
            (Purpose::Play, Err(reason)) => {
                self.mark_unplayable(awaited.entry, reason);
                self.skip_unplayable(awaited.entry);
            }
            (Purpose::Next, Ok(track)) => {
                self.prepared_next = Some(awaited.entry);
                self.engine.set_next(Some(EngineTrack {
                    entry: awaited.entry,
                    path: track.path,
                    subsong: track.subsong,
                }));
            }
            // The entry stays in the queue, marked. When the current track
            // ends, playback goes on to it and skips it then.
            (Purpose::Next, Err(reason)) => self.mark_unplayable(awaited.entry, reason),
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
                if current == Some(entry) {
                    self.update_transport(|transport| {
                        transport.duration = duration;
                        transport.seekable = seekable;
                    });
                } else {
                    // The entry that follows is opened while the current one
                    // still plays.
                    self.opened_ahead = Some((entry, duration, seekable));
                }
            }
            EngineReport::TrackStarted { entry, position } => {
                if current != Some(entry) {
                    return;
                }
                let position = self.frames_to_duration(position);
                let was_loading = self.state.transport.state == PlayState::Loading;
                self.update_transport(|transport| {
                    if transport.state == PlayState::Loading {
                        transport.state = PlayState::Playing;
                    }
                    transport.position = position;
                });
                if was_loading {
                    self.prepare_next();
                }
            }
            EngineReport::TrackBoundary { from, to } => {
                if current != Some(from) || self.state.queue.entry(to).is_none() {
                    return;
                }
                self.prepared_next = None;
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
                self.prepare_next();
            }
            EngineReport::TrackFailed { entry, reason } => {
                if self.state.queue.entry(entry).is_none() {
                    return;
                }
                self.mark_unplayable(entry, reason);
                if current == Some(entry) && self.state.transport.state == PlayState::Loading {
                    self.skip_unplayable(entry);
                }
                // A track that fails while it is being heard plays out what
                // it has; the engine then reports the next track or the end.
            }
            EngineReport::EndOfAudio => {
                // While a track is being loaded, the end of the audio before
                // it is not the end of playback.
                if !matches!(
                    self.state.transport.state,
                    PlayState::Playing | PlayState::Paused
                ) {
                    return;
                }
                // The audio has ended although an entry was still to come:
                // it was not prepared in time, or could not be opened. That
                // is no reason to stop; playback goes on with the next entry
                // that can be played, after a gap.
                if let Some(following) = current.and_then(|current| self.playable_after(current)) {
                    self.load(following);
                    return;
                }
                self.awaited.clear();
                self.prepared_next = None;
                self.engine.resume();
                self.update_transport(|transport| {
                    *transport = Transport {
                        current: transport.current,
                        ..Transport::default()
                    };
                });
            }
        }
    }

    /// Brings the published position up to date with the engine's. Called a
    /// few times a second while the control thread is otherwise idle.
    pub fn tick(&mut self) {
        if self.state.transport.state != PlayState::Playing {
            return;
        }
        let Some((entry, frames)) = self.engine.position() else {
            return;
        };
        if self.state.transport.current == Some(entry) {
            let position = self.frames_to_duration(frames);
            self.update_transport(|transport| transport.position = position);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Call, rig, track};

    const SECOND: Duration = Duration::from_secs(1);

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

    #[test]
    fn play_when_stopped_asks_the_library_where_the_entrys_track_is() {
        let mut rig = rig(3);

        rig.core.command(Command::Play);

        assert_eq!(rig.shared.borrow().requests.last().unwrap().1, track(1));
    }

    #[test]
    fn entry_the_library_found_is_given_to_the_engine_to_play() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);

        rig.found();

        assert_eq!(rig.calls(), [Call::Play(EntryId(1))]);
    }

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

    #[test]
    fn track_started_has_the_library_asked_for_the_entry_that_follows() {
        let mut rig = rig(3);

        rig.playing();

        assert_eq!(rig.shared.borrow().requests.last().unwrap().1, track(2));
    }

    #[test]
    fn following_entry_the_library_found_is_given_to_the_engine_as_next() {
        let mut rig = rig(3);
        rig.playing();

        rig.found();

        assert_eq!(rig.calls().last(), Some(&Call::SetNext(Some(EntryId(2)))));
    }

    #[test]
    fn last_entry_starting_tells_the_engine_that_nothing_follows() {
        let mut rig = rig(1);

        rig.playing();

        assert_eq!(rig.calls().last(), Some(&Call::SetNext(None)));
    }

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

    #[test]
    fn unplayable_last_entry_ends_in_stopped() {
        let mut rig = rig(1);
        rig.core.command(Command::Play);

        rig.not_found("the file is missing");

        assert_eq!(rig.core.state().transport.state, PlayState::Stopped);
    }

    #[test]
    fn pause_when_playing_enters_paused() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Pause);

        assert_eq!(rig.core.state().transport.state, PlayState::Paused);
    }

    #[test]
    fn pause_when_playing_pauses_the_engine() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Pause);

        assert_eq!(rig.calls().last(), Some(&Call::Pause));
    }

    #[test]
    fn play_when_paused_enters_playing() {
        let mut rig = rig(3);
        rig.playing();
        rig.core.command(Command::Pause);

        rig.core.command(Command::Play);

        assert_eq!(rig.core.state().transport.state, PlayState::Playing);
    }

    #[test]
    fn play_when_paused_resumes_the_engine_without_loading_anything() {
        let mut rig = rig(3);
        rig.playing();
        rig.core.command(Command::Pause);
        let mark = rig.call_count();

        rig.core.command(Command::Play);

        assert_eq!(rig.calls_since(mark), [Call::Resume]);
    }

    #[test]
    fn toggle_when_playing_pauses() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::TogglePlay);

        assert_eq!(rig.core.state().transport.state, PlayState::Paused);
    }

    #[test]
    fn toggle_when_stopped_starts_loading() {
        let mut rig = rig(3);

        rig.core.command(Command::TogglePlay);

        assert_eq!(rig.core.state().transport.state, PlayState::Loading);
    }

    #[test]
    fn seek_when_playing_tells_the_engine_the_position_in_frames() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Seek(2 * SECOND));

        assert_eq!(rig.calls().last(), Some(&Call::Seek(96_000)));
    }

    #[test]
    fn seek_moves_the_published_position_at_once() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Seek(2 * SECOND));

        assert_eq!(rig.core.state().transport.position, 2 * SECOND);
    }

    #[test]
    fn seek_when_paused_stays_paused() {
        let mut rig = rig(3);
        rig.playing();
        rig.core.command(Command::Pause);

        rig.core.command(Command::Seek(2 * SECOND));

        assert_eq!(rig.core.state().transport.state, PlayState::Paused);
    }

    #[test]
    fn seek_beyond_the_end_goes_to_the_end() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Seek(500 * SECOND));

        assert_eq!(rig.core.state().transport.position, 100 * SECOND);
    }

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

    #[test]
    fn end_of_audio_passes_over_an_entry_already_found_unplayable() {
        let mut rig = rig(3);
        rig.playing();
        rig.not_found("the file is missing");

        rig.core.report(EngineReport::EndOfAudio);

        assert_eq!(rig.core.state().transport.current, Some(EntryId(3)));
    }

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

    #[test]
    fn stop_stops_the_engine() {
        let mut rig = rig(3);
        rig.playing();

        rig.core.command(Command::Stop);

        assert!(rig.calls().contains(&Call::Stop));
    }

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

    #[test]
    fn pause_when_stopped_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        let before = rig.core.state().clone();

        rig.core.command(Command::Pause);

        assert_eq!(rig.core.state(), &before);
    }

    #[test]
    fn command_that_does_not_apply_publishes_no_change() {
        let mut rig = rig(3);

        rig.core.command(Command::Pause);
        rig.core.command(Command::Stop);
        rig.core.command(Command::Seek(SECOND));

        assert_eq!(rig.published(), []);
    }

    #[test]
    fn play_entry_that_is_not_in_the_queue_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        rig.playing();
        let before = rig.core.state().clone();

        rig.core.command(Command::PlayEntry(EntryId(99)));

        assert_eq!(rig.core.state(), &before);
    }

    #[test]
    fn play_with_an_empty_queue_leaves_the_state_as_it_was() {
        let mut rig = rig(0);
        let before = rig.core.state().clone();

        rig.core.command(Command::Play);

        assert_eq!(rig.core.state(), &before);
    }

    #[test]
    fn library_answer_that_arrives_after_stop_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        rig.core.command(Command::Stop);
        let before = rig.core.state().clone();

        rig.found();

        assert_eq!(rig.core.state(), &before);
    }

    #[test]
    fn library_answer_that_arrives_after_stop_gives_the_engine_nothing_to_play() {
        let mut rig = rig(3);
        rig.core.command(Command::Play);
        rig.core.command(Command::Stop);
        let mark = rig.call_count();

        rig.found();

        assert_eq!(rig.calls_since(mark), []);
    }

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

    #[test]
    fn end_of_audio_while_loading_another_track_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        rig.playing();
        rig.core.command(Command::PlayEntry(EntryId(3)));
        let before = rig.core.state().clone();

        rig.core.report(EngineReport::EndOfAudio);

        assert_eq!(rig.core.state(), &before);
    }

    #[test]
    fn subscriber_is_sent_the_whole_state_when_it_subscribes() {
        let mut rig = rig(2);
        let (subscriber, changes) = std::sync::mpsc::channel();

        rig.core.subscribe(subscriber);

        assert_eq!(
            changes.try_recv(),
            Ok(Change::Everything(rig.core.state().clone()))
        );
    }

    #[test]
    fn subscriber_is_sent_the_transport_when_the_transport_changes() {
        let mut rig = rig(3);

        rig.core.command(Command::Play);

        assert_eq!(
            rig.published(),
            [Change::Transport(rig.core.state().transport.clone())]
        );
    }

    #[test]
    fn subscriber_is_sent_the_queue_when_tracks_are_added() {
        let mut rig = rig(1);

        rig.core.command(Command::Enqueue(vec![track(2)]));

        assert_eq!(
            rig.published(),
            [Change::Queue(rig.core.state().queue.clone())]
        );
    }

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

    #[test]
    fn track_added_while_the_last_entry_plays_is_prepared_to_follow_it() {
        let mut rig = rig(1);
        rig.playing();

        rig.core.command(Command::Enqueue(vec![track(2)]));
        rig.found();

        assert_eq!(rig.calls().last(), Some(&Call::SetNext(Some(EntryId(2)))));
    }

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

    #[test]
    fn volume_above_full_is_brought_down_to_full() {
        let mut rig = rig(0);
        rig.core.command(Command::SetVolume(0.5));

        rig.core.command(Command::SetVolume(3.0));

        assert_eq!(rig.core.state().output.volume, 1.0);
    }

    #[test]
    fn mute_is_passed_to_the_engine() {
        let mut rig = rig(0);

        rig.core.command(Command::SetMuted(true));

        assert_eq!(rig.calls(), [Call::SetMuted(true)]);
    }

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

    #[test]
    fn tick_with_a_position_for_another_entry_leaves_the_state_as_it_was() {
        let mut rig = rig(3);
        rig.playing();
        rig.shared.borrow_mut().position = Some((EntryId(2), 72_000));
        let before = rig.core.state().clone();

        rig.core.tick();

        assert_eq!(rig.core.state(), &before);
    }
}
