//! When the state is saved, and how it is put back when the player starts.

use std::time::{Duration, Instant};

use super::Core;
use crate::persist::{
    Saved, SavedFile, SavedPlugins, SavedQueue, SavedRate, SavedSession, SavedSettings, SavedSlot,
    StorePort, Unreadable, plugins_to_text, queue_to_text, session_to_text, settings_to_text,
};
use crate::ports::{EnginePort, LibraryPort, PluginPort};
use crate::state::{EntryId, Notice, PlayState, QueueEntry, SlotStatus, Transport};

/// How long a part of the state has to stay unchanged before it is written.
/// A burst of changes, such as a dragged control, is written once, when it
/// is over.
pub const SAVE_DELAY: Duration = Duration::from_millis(500);

/// How often the position is written while a track plays.
pub const POSITION_INTERVAL: Duration = Duration::from_secs(10);

impl<E: EnginePort + PluginPort, L: LibraryPort> Core<E, L> {
    /// Sets where the state is saved.
    pub fn set_store(&mut self, store: Box<dyn StorePort>) {
        self.store = store;
    }

    /// Sets the clock that saving goes by.
    pub fn set_clock(&mut self, clock: Box<dyn Fn() -> Instant>) {
        self.position_saved = clock();
        self.clock = clock;
    }

    /// Notes that a saved file is out of date.
    pub(super) fn mark_dirty(&mut self, file: SavedFile) {
        let now = (self.clock)();
        match self.dirty.iter_mut().find(|(dirty, _)| *dirty == file) {
            Some(dirty) => dirty.1 = now,
            None => self.dirty.push((file, now)),
        }
    }

    fn text_of(&self, file: SavedFile) -> String {
        let state = &self.state;
        match file {
            SavedFile::Settings => settings_to_text(&SavedSettings {
                output: state.output.clone(),
                rate: SavedRate {
                    tempo: state.rate.tempo,
                    pitch: state.rate.pitch,
                    stretcher: state.rate.chosen.clone(),
                },
                audio: state.audio.clone(),
                ui: state.settings.ui.clone(),
            }),
            SavedFile::Plugins => plugins_to_text(&SavedPlugins {
                chain: state
                    .chain
                    .iter()
                    .map(|slot| SavedSlot {
                        slot: slot.clone(),
                        state: self.slot_states.get(&slot.id).cloned(),
                    })
                    .collect(),
                visualizer: state.visualizer.clone(),
                decoders: state.decoders.clone(),
                stretchers: state.rate.settings.clone(),
                presets: state.presets.clone(),
            }),
            SavedFile::Queue => queue_to_text(&SavedQueue {
                tracks: state
                    .queue
                    .entries
                    .iter()
                    .map(|entry| entry.track.clone())
                    .collect(),
                shuffle: state.queue.shuffle,
                repeat: state.queue.repeat,
                order: self
                    .order
                    .iter()
                    .filter_map(|id| state.queue.position_of(*id))
                    .collect(),
            }),
            SavedFile::Session => session_to_text(&SavedSession {
                current: state
                    .transport
                    .current
                    .and_then(|current| state.queue.position_of(current)),
                position: state.transport.position,
            }),
        }
    }

    fn save(&mut self, file: SavedFile) {
        self.dirty.retain(|(dirty, _)| *dirty != file);
        if file == SavedFile::Session {
            self.position_saved = (self.clock)();
        }
        let text = self.text_of(file);
        self.store.save(file, text);
    }

    /// Writes what has been out of date for long enough, and the position
    /// when it is time.
    pub(super) fn save_due(&mut self) {
        let now = (self.clock)();
        let due: Vec<SavedFile> = self
            .dirty
            .iter()
            .filter(|(_, since)| now.duration_since(*since) >= SAVE_DELAY)
            .map(|(file, _)| *file)
            .collect();
        for file in due {
            self.save(file);
        }
        if self.state.transport.state == PlayState::Playing
            && now.duration_since(self.position_saved) >= POSITION_INTERVAL
        {
            self.save(SavedFile::Session);
        }
    }

    /// Puts back what was saved. Called once, before anything else is done
    /// with the core. The player starts paused at the entry and position it
    /// was closed with; the chain's slots are made ready when the plugins
    /// have been found.
    pub fn restore(&mut self, saved: Saved, unreadable: Vec<Unreadable>) {
        if let Some(settings) = saved.settings {
            self.engine.set_volume(settings.output.volume);
            self.engine.set_muted(settings.output.muted);
            self.state.output = settings.output;
            // The engine has the rate from the start. Which stretcher does
            // the work is known when the plugins have been found, and until
            // then the rate is not in effect.
            self.update_rate(|rate| {
                rate.tempo = settings.rate.tempo;
                rate.pitch = settings.rate.pitch;
                rate.chosen = settings.rate.stretcher;
            });
            if self.state.rate.changed() {
                let rate = &self.state.rate;
                self.engine.set_rate(rate.tempo, rate.pitch_factor());
            }
            self.engine.set_audio(&settings.audio);
            self.state.audio = settings.audio;
            self.state.settings.ui = settings.ui;
        }

        if let Some(queue) = saved.queue {
            let ids: Vec<EntryId> = (0..queue.tracks.len() as u64)
                .map(|index| EntryId(self.next_entry_id + index))
                .collect();
            self.next_entry_id += ids.len() as u64;
            self.state.queue.entries = queue
                .tracks
                .into_iter()
                .zip(&ids)
                .map(|(track, id)| QueueEntry {
                    id: *id,
                    track,
                    unplayable: None,
                })
                .collect();
            self.state.queue.repeat = queue.repeat;
            self.state.queue.shuffle = queue.shuffle;
            if queue.shuffle {
                // The saved order is used when it is an order of exactly
                // these entries. Otherwise a new one is made.
                let mut seen = vec![false; ids.len()];
                let complete = queue.order.len() == ids.len()
                    && queue.order.iter().all(|index| {
                        seen.get_mut(*index)
                            .is_some_and(|seen| !std::mem::replace(seen, true))
                    });
                self.order = if complete {
                    queue.order.iter().map(|index| ids[*index]).collect()
                } else {
                    let mut order = ids.clone();
                    self.random.shuffle(&mut order);
                    order
                };
            }
        }

        if let Some(session) = saved.session
            && let Some(current) = session
                .current
                .and_then(|index| self.state.queue.entries.get(index))
        {
            self.state.transport = Transport {
                state: PlayState::Paused,
                current: Some(current.id),
                position: session.position,
                ..Transport::default()
            };
            self.resume_at = Some(session.position);
        }

        if let Some(plugins) = saved.plugins {
            for saved in plugins.chain {
                self.next_slot_id = self.next_slot_id.max(saved.slot.id.0 + 1);
                if let Some(state) = saved.state {
                    self.slot_states.insert(saved.slot.id, state);
                }
                let mut slot = saved.slot;
                // What the slot is doing is found out anew, except that one
                // switched off stays off.
                if !matches!(slot.status, SlotStatus::SwitchedOff(_)) {
                    slot.status = SlotStatus::Preparing;
                }
                self.state.chain.push(slot);
            }
            self.state.visualizer = plugins.visualizer;
            self.state.decoders = plugins.decoders;
            self.state.rate.settings = plugins.stretchers;
            self.state.presets = plugins.presets;
        }

        self.startup_notices = unreadable
            .into_iter()
            .map(|unreadable| Notice::SavedStateUnreadable {
                file: unreadable.file,
                moved_to: unreadable.moved_to,
                reason: unreadable.reason,
            })
            .collect();
    }

    /// Called when the player closes: pauses, collects what the plugins in
    /// the chain want kept, and saves everything.
    pub fn shutdown(&mut self) {
        if self.is_active() {
            self.engine.pause();
        }
        for (slot, state) in self.engine.take_states() {
            if self
                .state
                .chain
                .iter()
                .any(|candidate| candidate.id == slot)
            {
                self.slot_states.insert(slot, state);
            }
        }
        for file in SavedFile::ALL {
            self.save(file);
        }
        self.store.flush();
    }
}
