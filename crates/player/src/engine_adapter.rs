//! The Audio Engine as Playback Core sees it.

use softaux_audio_engine::decode::TrackRequest;
use softaux_audio_engine::engine::{Engine, EngineEvent};
use softaux_playback_core::control::PolledEngine;
use softaux_playback_core::ports::{EnginePort, EngineReport, EngineTrack};
use softaux_playback_core::state::EntryId;

/// Passes Playback Core's instructions to the engine and the engine's events
/// back as reports. A track is identified to the engine by the id of the
/// queue entry it is.
pub struct EngineAdapter {
    engine: Engine,
}

impl EngineAdapter {
    pub fn new(engine: Engine) -> Self {
        Self { engine }
    }
}

fn request(track: EngineTrack) -> TrackRequest {
    TrackRequest {
        id: track.entry.0,
        path: track.path,
        subsong: track.subsong,
        start_frame: 0,
    }
}

impl EnginePort for EngineAdapter {
    fn play(&mut self, track: EngineTrack) {
        self.engine.play(request(track));
    }

    fn set_next(&mut self, track: Option<EngineTrack>) {
        self.engine.set_next(track.map(request));
    }

    fn pause(&mut self) {
        self.engine.pause();
    }

    fn resume(&mut self) {
        self.engine.resume();
    }

    fn seek(&mut self, frames: u64) {
        self.engine.seek(frames);
    }

    fn stop(&mut self) {
        self.engine.stop();
    }

    fn set_volume(&mut self, volume: f32) {
        self.engine.set_volume(volume);
    }

    fn set_muted(&mut self, muted: bool) {
        self.engine.set_muted(muted);
    }

    fn sample_rate(&self) -> Option<u32> {
        self.engine.format().map(|format| format.sample_rate)
    }

    fn position(&self) -> Option<(EntryId, u64)> {
        self.engine
            .position()
            .map(|(track, frames)| (EntryId(track), frames))
    }
}

impl PolledEngine for EngineAdapter {
    fn reports(&mut self) -> Vec<EngineReport> {
        let mut reports = Vec::new();
        for event in self.engine.poll() {
            match event {
                EngineEvent::TrackOpened { track, info, .. } => {
                    reports.push(EngineReport::TrackOpened {
                        entry: EntryId(track),
                        frames: info.frames,
                        sample_rate: info.sample_rate,
                        seekable: info.seekable,
                    })
                }
                EngineEvent::TrackStarted { track, position } => {
                    reports.push(EngineReport::TrackStarted {
                        entry: EntryId(track),
                        position,
                    });
                }
                EngineEvent::TrackBoundary { from, to } => {
                    reports.push(EngineReport::TrackBoundary {
                        from: EntryId(from),
                        to: EntryId(to),
                    })
                }
                EngineEvent::TrackFailed { track, failure, .. } => {
                    reports.push(EngineReport::TrackFailed {
                        entry: EntryId(track),
                        reason: failure.to_string(),
                    });
                }
                EngineEvent::EndOfAudio => reports.push(EngineReport::EndOfAudio),
                // There is no chain to prepare yet, so playback carries on at
                // once. Plugin configuration (SOFT-21) takes this over.
                EngineEvent::OutputReopened { .. } => self.engine.carry_on(),
                // Reported to the listener once Playback Core has notices for
                // them (SOFT-21 and SOFT-23).
                EngineEvent::Underrun { .. }
                | EngineEvent::Recovered
                | EngineEvent::Chain(_)
                | EngineEvent::Device(_)
                | EngineEvent::DeviceUnavailable { .. } => {}
            }
        }
        reports
    }
}
