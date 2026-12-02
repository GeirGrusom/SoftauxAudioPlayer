//! The DSP chain as the render thread runs it.
//!
//! A chain is a series of slots, each holding one prepared plugin instance.
//! A block of audio passes through the slots in order.
//!
//! # How a chain is edited
//!
//! The design describes an edit as a crossfade between the old chain's signal
//! and the new chain's. A plugin instance has one owner and one state, so it
//! cannot run in two chains at once; an edit is therefore carried out slot by
//! slot. Every slot always has two signals at hand: what its plugin produced
//! (wet), and what went in, delayed by the plugin's latency (dry). A slot that
//! enters the chain fades from dry to wet, one that leaves or is bypassed
//! fades from wet to dry, and the others are not touched. For adding,
//! removing and bypassing, this is exactly the crossfade between the old and
//! the new chain's signals. When slots change order, the slots that stay are
//! faded to dry, reordered, and faded back in.
//!
//! An edit arrives as a complete description of the new chain. It is applied
//! in two steps: first the slots that leave or move fade out, then the chain
//! is rearranged and the slots that enter or moved fade in.
//!
//! # What does not happen here
//!
//! Nothing in this module allocates, frees, locks or performs I/O once a
//! chain is running. Slots and updates are built on the control thread, and
//! what the chain no longer needs is handed back through a queue to be freed
//! there.

use std::time::{Duration, Instant};

use softaux_plugin_host::dsp::{BlockOutcome, DspInstance, ParamChange};
use softaux_plugin_host::sandbox::Failure;

/// The most slots a chain can hold.
pub const MAX_SLOTS: usize = 64;

/// Parameter changes a slot can hold between two blocks. More than this in
/// one block's time are merged by keeping the latest.
pub const MAX_PENDING_CHANGES: usize = 64;

/// Length of the fade when a slot enters, leaves or is bypassed.
pub const FADE: Duration = Duration::from_millis(10);

/// Blocks in a row a plugin may take longer than the block lasts before it is
/// judged too slow. One such block alone can be the operating system keeping
/// the render thread waiting.
pub const SLOW_BLOCKS: u32 = 3;

/// Blocks in a row a plugin may return unusable output before it is switched
/// off.
pub const UNUSABLE_BLOCKS: u32 = 3;

/// How much of a slot's load figure comes from the latest block.
const LOAD_SMOOTHING: f32 = 0.25;

/// A plugin instance prepared for the chain, with the buffers its slot needs.
/// Built on the control thread.
pub struct PreparedSlot {
    /// Identifies the slot across updates.
    pub id: u64,
    instance: DspInstance,
    latency: usize,
    tail: usize,
    /// The last `latency` frames that went into the slot, per channel: what
    /// the dry signal is read from.
    delay: Vec<f32>,
    delay_position: usize,
    /// The dry signal of the block being processed.
    dry: Vec<f32>,
    changes: Vec<ParamChange>,
    /// The last frame the slot put out, per channel: where a fade starts from
    /// when the plugin fails and there is no output to fade from.
    last_output: Vec<f32>,
    /// Time the plugin takes per block as a fraction of the time the block
    /// lasts, smoothed. Above 1 the plugin alone is slower than real time.
    load: f32,
    slow_blocks: u32,
    unusable_blocks: u32,
}

impl PreparedSlot {
    /// Wraps a prepared instance for a chain of `channels` channels and
    /// blocks of at most `max_block_frames` frames.
    pub fn new(id: u64, instance: DspInstance, channels: usize, max_block_frames: usize) -> Self {
        let info = instance.info();
        let latency = info.latency_frames as usize;
        Self {
            id,
            instance,
            latency,
            tail: info.tail_frames as usize,
            delay: vec![0.0; latency * channels],
            delay_position: 0,
            dry: vec![0.0; max_block_frames * channels],
            changes: Vec::with_capacity(MAX_PENDING_CHANGES),
            last_output: vec![0.0; channels],
            load: 0.0,
            slow_blocks: 0,
            unusable_blocks: 0,
        }
    }

    /// The plugin instance, for reading its diagnostics or saving its state
    /// once the slot is back on the control thread.
    pub fn instance_mut(&mut self) -> &mut DspInstance {
        &mut self.instance
    }

    fn diagnostics_overrun(&self) {
        self.instance.sandbox().diagnostics().count_overrun();
    }

    /// Fills `self.dry` with this block's input delayed by the latency.
    fn delay_input(&mut self, block: &[f32], channels: usize, frames: usize) {
        if self.latency == 0 {
            self.dry[..block.len()].copy_from_slice(block);
            return;
        }
        for channel in 0..channels {
            let history = &mut self.delay[channel * self.latency..][..self.latency];
            let mut position = self.delay_position;
            for frame in 0..frames {
                let index = channel * frames + frame;
                self.dry[index] = history[position];
                history[position] = block[index];
                position = (position + 1) % self.latency;
            }
        }
        self.delay_position = (self.delay_position + frames) % self.latency;
    }
}

/// One slot of a new chain.
pub struct UpdateEntry {
    pub id: u64,
    pub bypassed: bool,
    /// The slot itself, when the chain does not hold a slot with this id yet.
    pub slot: Option<Box<PreparedSlot>>,
}

/// A complete description of the chain as it should become: its slots in
/// order. Built on the control thread.
pub struct ChainUpdate {
    pub entries: Vec<UpdateEntry>,
}

/// What the chain hands back to be freed on the control thread.
pub enum Retired {
    /// A slot that left the chain. Its plugin instance can be asked for its
    /// state before it is dropped.
    Slot(Box<PreparedSlot>),
    /// An update that has been applied.
    Update(Box<ChainUpdate>),
}

/// Why the chain switched a plugin off although it had not failed outright.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SwitchOffReason {
    /// The plugin takes longer per block than the block lasts. `load` is the
    /// time it takes as a fraction of real time.
    OverBudget { load: f32 },
    /// The plugin kept returning output that could not be used.
    UnusableOutput(BlockOutcome),
}

/// The reason as the listener is told it.
impl std::fmt::Display for SwitchOffReason {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OverBudget { load } => write!(
                formatter,
                "it is slower than real time: a block takes {:.0} % of the time it lasts",
                load * 100.0
            ),
            Self::UnusableOutput(BlockOutcome::SilencedNonFinite { samples }) => write!(
                formatter,
                "it kept returning samples that are not numbers, {samples} of them in the last block"
            ),
            Self::UnusableOutput(BlockOutcome::SilencedWrongLength { returned }) => write!(
                formatter,
                "it kept returning blocks of the wrong length, the last of {returned} samples"
            ),
            Self::UnusableOutput(BlockOutcome::SilencedPartFrame { returned }) => write!(
                formatter,
                "it kept returning blocks that are not whole frames, the last of {returned} samples"
            ),
            Self::UnusableOutput(BlockOutcome::SilencedTooManyFrames { returned, room }) => write!(
                formatter,
                "it kept returning more frames than there is room for, the last time {returned} where there is room for {room}"
            ),
            Self::UnusableOutput(BlockOutcome::SilencedReadBeyondInput { read, given }) => write!(
                formatter,
                "it kept saying it read more frames than it was given, the last time {read} of {given}"
            ),
            Self::UnusableOutput(BlockOutcome::Processed) => {
                write!(formatter, "its output could not be used")
            }
        }
    }
}

/// What the chain reports.
#[derive(Debug, Clone, PartialEq)]
pub enum ChainEvent {
    /// A slot's plugin failed: it trapped, ran past the time limit of a call,
    /// or asked for memory while processing. The slot now passes its dry
    /// signal.
    SlotFailed { id: u64, failure: Failure },
    /// A slot's plugin returned a block that could not be used, which was
    /// replaced with silence.
    BlockSilenced { id: u64, outcome: BlockOutcome },
    /// The chain bypassed a slot's plugin because of how it behaved. It stays
    /// bypassed until an update says otherwise.
    SlotSwitchedOff { id: u64, reason: SwitchOffReason },
}

/// How hard the chain is working.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ChainLoad {
    /// Time the whole chain takes per block as a fraction of the time the
    /// block lasts, smoothed. At 1 or above the chain cannot keep up.
    pub total: f32,
    /// The slot taking the most time, with its share.
    pub slowest: Option<(u64, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// The plugin's output is the slot's output.
    Wet,
    /// The dry signal is the slot's output. The plugin is not called.
    Dry,
    /// Fading from dry to wet; `done` frames of the fade have passed.
    FadingIn { done: usize },
    /// Fading from wet to dry.
    FadingOut { done: usize, then: Then },
    /// The plugin failed. As `Dry`, for good. The first `done` frames after
    /// the failure fade from the last frame the slot put out to the dry
    /// signal, because there is no plugin output to fade from.
    Failed { done: usize },
}

/// What a slot does once it has faded out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    StayBypassed,
    /// Leave the chain.
    Leave,
    /// Wait, dry, for the chain to be rearranged.
    Rearrange,
}

struct Slot {
    prepared: Box<PreparedSlot>,
    state: State,
}

/// The chain. Owned by the render thread.
pub struct Chain {
    sample_rate: u32,
    channels: usize,
    max_block_frames: usize,
    fade_frames: usize,
    /// How long one `process` call of a plugin may take before it is aborted.
    call_limit: Duration,
    slots: Vec<Slot>,
    /// Slots being put in their new order; empty between updates.
    rearranged: Vec<Slot>,
    /// The update being applied, from its first step to its second.
    pending: Option<Box<ChainUpdate>>,
    retired: rtrb::Producer<Retired>,
    events: rtrb::Producer<ChainEvent>,
}

impl Chain {
    /// An empty chain for blocks of `channels` channels at `sample_rate`.
    pub fn new(
        sample_rate: u32,
        channels: usize,
        max_block_frames: usize,
        call_limit: Duration,
        retired: rtrb::Producer<Retired>,
        events: rtrb::Producer<ChainEvent>,
    ) -> Self {
        Self {
            sample_rate,
            channels,
            max_block_frames,
            fade_frames: ((u128::from(sample_rate) * FADE.as_micros() / 1_000_000) as usize).max(1),
            call_limit,
            slots: Vec::with_capacity(MAX_SLOTS),
            rearranged: Vec::with_capacity(MAX_SLOTS),
            pending: None,
            retired,
            events,
        }
    }

    /// The ids of the slots, in order.
    pub fn order(&self) -> impl Iterator<Item = u64> + '_ {
        self.slots.iter().map(|slot| slot.prepared.id)
    }

    /// Frames by which the chain's output lags its input: the latencies of
    /// all its slots. A bypassed slot still delays the signal by its latency,
    /// so that bypassing does not shift the audio.
    pub fn latency_frames(&self) -> usize {
        self.slots.iter().map(|slot| slot.prepared.latency).sum()
    }

    /// The longest tail among the slots that are in use.
    pub fn tail_frames(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| !matches!(slot.state, State::Dry | State::Failed { .. }))
            .map(|slot| slot.prepared.tail)
            .max()
            .unwrap_or(0)
    }

    /// Whether an update is still being applied. Another can be given once it
    /// is not.
    pub fn is_updating(&self) -> bool {
        self.pending.is_some()
    }

    fn retire(&mut self, retired: Retired) {
        // If the queue is full the value is dropped here, which frees memory
        // on the render thread. The queue is sized so that this needs more
        // edits in flight than the control thread ever sends.
        let _ = self.retired.push(retired);
    }

    /// Queues a parameter change for a slot. It reaches the plugin with the
    /// next block.
    pub fn set_param(&mut self, slot: u64, change: ParamChange) {
        let Some(slot) = self
            .slots
            .iter_mut()
            .find(|candidate| candidate.prepared.id == slot)
        else {
            return;
        };
        let changes = &mut slot.prepared.changes;
        if let Some(earlier) = changes
            .iter_mut()
            .find(|earlier| earlier.param == change.param && earlier.offset == change.offset)
        {
            *earlier = change;
        } else if changes.len() < MAX_PENDING_CHANGES {
            changes.push(change);
        }
    }

    /// Starts applying `update`. Must not be called while
    /// [`Chain::is_updating`].
    pub fn apply(&mut self, update: Box<ChainUpdate>) {
        // Slots present before and after, in the order each side has them. If
        // the two orders differ, the slots that stay have to be rearranged.
        let staying_before = self
            .slots
            .iter()
            .map(|slot| slot.prepared.id)
            .filter(|id| update.entries.iter().any(|entry| entry.id == *id));
        let staying_after = update
            .entries
            .iter()
            .map(|entry| entry.id)
            .filter(|id| self.slots.iter().any(|slot| slot.prepared.id == *id));
        let reordered = !staying_before.eq(staying_after);

        for slot in &mut self.slots {
            let entry = update
                .entries
                .iter()
                .find(|entry| entry.id == slot.prepared.id);
            let then = match entry {
                None => Then::Leave,
                Some(_) if reordered => Then::Rearrange,
                Some(entry) if entry.bypassed => Then::StayBypassed,
                Some(_) => continue,
            };
            slot.state = match slot.state {
                State::Wet => State::FadingOut { done: 0, then },
                State::FadingIn { done } => State::FadingOut {
                    done: self.fade_frames - done.min(self.fade_frames),
                    then,
                },
                State::FadingOut { done, .. } => State::FadingOut { done, then },
                // A slot that is already dry has nothing to fade; it leaves,
                // or is rearranged, at once.
                State::Dry | State::Failed { .. } => slot.state,
            };
        }
        self.pending = Some(update);
        self.finish_update_if_faded();
    }

    /// Brings every fade to its end at once, and with it the update being
    /// applied. For when no audio is passing through the chain: a fade is
    /// there to join what is heard before an edit to what is heard after,
    /// and with nothing heard there is nothing to join. Without this, an
    /// edit made while stopped would fade in over the start of the next
    /// track.
    pub fn settle(&mut self) {
        // Slots fade out, the chain is rearranged, and slots fade in.
        for _ in 0..2 {
            for slot in &mut self.slots {
                slot.state = match slot.state {
                    State::FadingIn { .. } => State::Wet,
                    State::FadingOut { .. } => State::Dry,
                    settled => settled,
                };
            }
            self.finish_update_if_faded();
        }
    }

    /// The second step of an update, once no slot is fading out any more:
    /// puts the slots in their new order, with new ones added and departed
    /// ones handed back.
    fn finish_update_if_faded(&mut self) {
        if self
            .slots
            .iter()
            .any(|slot| matches!(slot.state, State::FadingOut { .. }))
        {
            return;
        }
        let Some(mut update) = self.pending.take() else {
            return;
        };

        for entry in &mut update.entries {
            let existing = self
                .slots
                .iter()
                .position(|slot| slot.prepared.id == entry.id);
            let slot = match (existing, entry.slot.take()) {
                (Some(index), _) => {
                    let mut slot = self.slots.swap_remove(index);
                    slot.state = match (slot.state, entry.bypassed) {
                        (State::Failed { done }, _) => State::Failed { done },
                        (_, true) => State::Dry,
                        (State::Wet, false) => State::Wet,
                        (State::FadingIn { done }, false) => State::FadingIn { done },
                        // Coming back from bypass or from being rearranged.
                        (State::Dry | State::FadingOut { .. }, false) => {
                            // The plugin's history is cleared, so that it does
                            // not start with what it last heard. One that
                            // cannot even reset fails on its next block, where
                            // the failure is handled.
                            let _ = slot.prepared.instance.reset();
                            State::FadingIn { done: 0 }
                        }
                    };
                    slot
                }
                (None, Some(prepared)) => Slot {
                    prepared,
                    state: if entry.bypassed {
                        State::Dry
                    } else {
                        State::FadingIn { done: 0 }
                    },
                },
                // Named in the update but neither in the chain nor supplied.
                (None, None) => continue,
            };
            if self.rearranged.len() < MAX_SLOTS {
                self.rearranged.push(slot);
            } else {
                self.retire(Retired::Slot(slot.prepared));
            }
        }

        // Whatever is left in the old list is not part of the new chain.
        while let Some(slot) = self.slots.pop() {
            self.retire(Retired::Slot(slot.prepared));
        }
        std::mem::swap(&mut self.slots, &mut self.rearranged);
        self.retire(Retired::Update(update));
    }

    /// How hard the chain worked on the latest blocks.
    pub fn load(&self) -> ChainLoad {
        let active = self
            .slots
            .iter()
            .filter(|slot| !matches!(slot.state, State::Dry | State::Failed { .. }));
        ChainLoad {
            total: active.clone().map(|slot| slot.prepared.load).sum(),
            slowest: active
                .max_by(|a, b| a.prepared.load.total_cmp(&b.prepared.load))
                .map(|slot| (slot.prepared.id, slot.prepared.load)),
        }
    }

    /// Passes one block through the chain, in place. `block` holds `frames`
    /// frames, channel after channel.
    ///
    /// `under_pressure` says that the rendered-audio buffer is running low.
    /// If the chain as a whole is then slower than real time, the slot taking
    /// the most time is switched off before the buffer runs dry.
    pub fn process(&mut self, block: &mut [f32], frames: usize, under_pressure: bool) {
        debug_assert!(frames <= self.max_block_frames);
        debug_assert_eq!(block.len(), frames * self.channels);
        if frames == 0 {
            return;
        }
        let block_seconds = frames as f32 / self.sample_rate as f32;

        for index in 0..self.slots.len() {
            let fade_frames = self.fade_frames;
            let channels = self.channels;
            let call_limit = self.call_limit;
            let slot = &mut self.slots[index];
            let prepared = &mut *slot.prepared;
            prepared.delay_input(block, channels, frames);
            let dry = &prepared.dry[..block.len()];
            let id = prepared.id;

            let mut failed_now = false;
            if !matches!(slot.state, State::Dry | State::Failed { .. }) {
                let start = Instant::now();
                let result = prepared
                    .instance
                    .process(block, &prepared.changes, call_limit);
                let load = start.elapsed().as_secs_f32() / block_seconds;
                // The first measurement stands as it is. Smoothed up from
                // nothing, a plugin that is too slow from its first block
                // would look quick for its first few.
                prepared.load = if prepared.load == 0.0 {
                    load
                } else {
                    prepared.load + (load - prepared.load) * LOAD_SMOOTHING
                };
                prepared.slow_blocks = if load > 1.0 {
                    prepared.slow_blocks + 1
                } else {
                    0
                };

                match result {
                    Ok(BlockOutcome::Processed) => prepared.unusable_blocks = 0,
                    Ok(outcome) => {
                        prepared.unusable_blocks += 1;
                        let _ = self.events.push(ChainEvent::BlockSilenced { id, outcome });
                        if prepared.unusable_blocks >= UNUSABLE_BLOCKS
                            && !matches!(slot.state, State::FadingOut { .. })
                        {
                            slot.state = State::FadingOut {
                                done: 0,
                                then: Then::StayBypassed,
                            };
                            let _ = self.events.push(ChainEvent::SlotSwitchedOff {
                                id,
                                reason: SwitchOffReason::UnusableOutput(outcome),
                            });
                        }
                    }
                    Err(failure) => {
                        slot.state = State::Failed { done: 0 };
                        failed_now = true;
                        let _ = self.events.push(ChainEvent::SlotFailed { id, failure });
                    }
                }

                if !failed_now
                    && prepared.slow_blocks >= SLOW_BLOCKS
                    && prepared.load > 1.0
                    && !matches!(slot.state, State::FadingOut { .. })
                {
                    prepared.diagnostics_overrun();
                    slot.state = State::FadingOut {
                        done: 0,
                        then: Then::StayBypassed,
                    };
                    let _ = self.events.push(ChainEvent::SlotSwitchedOff {
                        id,
                        reason: SwitchOffReason::OverBudget {
                            load: prepared.load,
                        },
                    });
                }
            }
            prepared.changes.clear();

            match slot.state {
                State::Wet => {}
                State::Dry => block.copy_from_slice(dry),
                State::Failed { done } => {
                    // From the slot's last output to the dry signal.
                    for (channel, last) in prepared.last_output.iter().enumerate() {
                        for frame in 0..frames {
                            let progress =
                                ((done + frame + 1) as f32 / fade_frames as f32).min(1.0);
                            let index = channel * frames + frame;
                            block[index] = last * (1.0 - progress) + dry[index] * progress;
                        }
                    }
                    slot.state = State::Failed {
                        done: (done + frames).min(fade_frames),
                    };
                }
                State::FadingIn { done } | State::FadingOut { done, .. } => {
                    let rising = matches!(slot.state, State::FadingIn { .. });
                    for frame in 0..frames {
                        let progress = ((done + frame + 1) as f32 / fade_frames as f32).min(1.0);
                        let wet_level = if rising { progress } else { 1.0 - progress };
                        for channel in 0..channels {
                            let index = channel * frames + frame;
                            block[index] =
                                block[index] * wet_level + dry[index] * (1.0 - wet_level);
                        }
                    }
                    let done = done + frames;
                    slot.state = match slot.state {
                        State::FadingIn { .. } if done >= fade_frames => State::Wet,
                        State::FadingIn { .. } => State::FadingIn { done },
                        State::FadingOut { .. } if done >= fade_frames => State::Dry,
                        State::FadingOut { then, .. } => State::FadingOut { done, then },
                        other => other,
                    };
                }
            }

            // A failed slot keeps the frame its fade started from.
            if !matches!(slot.state, State::Failed { .. }) {
                for (channel, last) in prepared.last_output.iter_mut().enumerate() {
                    *last = block[channel * frames + frames - 1];
                }
            }
        }

        if under_pressure {
            self.relieve_pressure();
        }
        if self.pending.is_some() {
            self.finish_update_if_faded();
        }
    }

    /// With the rendered-audio buffer running low and the chain as a whole
    /// slower than real time, switches off the slot that takes the most time.
    fn relieve_pressure(&mut self) {
        let load = self.load();
        let Some((id, slot_load)) = load.slowest else {
            return;
        };
        if load.total < 1.0 {
            return;
        }
        let Some(slot) = self.slots.iter_mut().find(|slot| slot.prepared.id == id) else {
            return;
        };
        if matches!(slot.state, State::Wet | State::FadingIn { .. }) {
            slot.prepared.diagnostics_overrun();
            slot.state = State::FadingOut {
                done: 0,
                then: Then::StayBypassed,
            };
            let _ = self.events.push(ChainEvent::SlotSwitchedOff {
                id,
                reason: SwitchOffReason::OverBudget { load: slot_load },
            });
        }
    }

    /// Clears all history, as after a seek: the delay lines of the dry
    /// signals, and every plugin's own state.
    pub fn reset(&mut self) {
        for slot in &mut self.slots {
            let prepared = &mut *slot.prepared;
            prepared.delay.fill(0.0);
            prepared.delay_position = 0;
            prepared.last_output.fill(0.0);
            if matches!(slot.state, State::Dry | State::Failed { .. }) {
                continue;
            }
            if let Err(failure) = prepared.instance.reset() {
                slot.state = State::Failed {
                    done: self.fade_frames,
                };
                let _ = self.events.push(ChainEvent::SlotFailed {
                    id: prepared.id,
                    failure,
                });
            }
        }
    }

    /// Hands back every slot, as when the engine shuts down or the output
    /// format changes.
    pub fn clear(&mut self) {
        while let Some(slot) = self.slots.pop() {
            self.retire(Retired::Slot(slot.prepared));
        }
        if let Some(update) = self.pending.take() {
            self.retire(Retired::Update(update));
        }
    }
}

#[cfg(test)]
mod tests {
    use softaux_plugin_host::dsp::{DspTimeLimits, ParamValue, StreamConfig};
    use softaux_plugin_host::engine;
    use softaux_plugin_host::host_state::Assets;
    use softaux_plugin_host::manifest::PluginKind;
    use softaux_plugin_host::sandbox::{InstanceConfig, PluginRuntime};
    use softaux_test_fixtures::Fixture;
    use softaux_test_fixtures::model::{faulty_dsp, gain};
    use wasmtime::component::Component;

    use super::*;

    const RATE: u32 = 48_000;
    const BLOCK: usize = 256;
    /// Frames in one fade at the test rate.
    const FADE_FRAMES: usize = 480;

    struct Rig {
        runtime: PluginRuntime,
        gain: Component,
        faulty: Component,
        chain: Chain,
        retired: rtrb::Consumer<Retired>,
        events: rtrb::Consumer<ChainEvent>,
    }

    fn rig() -> Rig {
        rig_with_call_limit(Duration::from_secs(5))
    }

    fn rig_with_call_limit(call_limit: Duration) -> Rig {
        let runtime = PluginRuntime::new(engine::new().unwrap()).unwrap();
        let (retired_in, retired) = rtrb::RingBuffer::new(64);
        let (events_in, events) = rtrb::RingBuffer::new(64);
        Rig {
            gain: Component::new(runtime.engine(), Fixture::Gain.component()).unwrap(),
            faulty: Component::new(runtime.engine(), Fixture::FaultyDsp.component()).unwrap(),
            chain: Chain::new(RATE, 1, BLOCK, call_limit, retired_in, events_in),
            runtime,
            retired,
            events,
        }
    }

    fn entry(id: u64, bypassed: bool, slot: Option<Box<PreparedSlot>>) -> UpdateEntry {
        UpdateEntry { id, bypassed, slot }
    }

    impl Rig {
        fn slot(&self, id: u64, component: &Component, params: &[ParamValue]) -> Box<PreparedSlot> {
            let instance = DspInstance::prepare(
                &self.runtime,
                component,
                InstanceConfig {
                    kind: PluginKind::Dsp,
                    plugin: None,
                    memory_ceiling: 64 * 1024 * 1024,
                    assets: Assets::none(),
                },
                StreamConfig {
                    sample_rate: RATE,
                    channels: 1,
                    max_block_frames: BLOCK as u32,
                    max_output_frames: BLOCK as u32,
                },
                params,
                DspTimeLimits::default(),
            )
            .unwrap();
            Box::new(PreparedSlot::new(id, instance, 1, BLOCK))
        }

        fn gain_slot(&self, id: u64, gain: f32) -> Box<PreparedSlot> {
            self.slot(id, &self.gain, &[ParamValue::Number(gain)])
        }

        fn faulty_slot(&self, id: u64, mode: faulty_dsp::Mode) -> Box<PreparedSlot> {
            self.slot(id, &self.faulty, &[ParamValue::Choice(mode.choice())])
        }

        /// A slot whose plugin takes several times longer per block than the
        /// block lasts.
        fn slow_slot(&self, id: u64) -> Box<PreparedSlot> {
            self.slot(
                id,
                &self.faulty,
                &[
                    ParamValue::Choice(faulty_dsp::Mode::Slow.choice()),
                    ParamValue::Integer(200_000),
                ],
            )
        }

        /// Makes the faulty plugin in `slot` change its mode with the next block.
        fn set_mode(&mut self, slot: u64, mode: faulty_dsp::Mode) {
            self.chain.set_param(
                slot,
                ParamChange {
                    param: faulty_dsp::PARAM_MODE,
                    value: ParamValue::Choice(mode.choice()),
                    offset: 0,
                },
            );
        }

        fn apply(&mut self, entries: Vec<UpdateEntry>) {
            self.chain.apply(Box::new(ChainUpdate { entries }));
        }

        /// Passes `input` through the chain block by block.
        fn run(&mut self, input: &[f32]) -> Vec<f32> {
            let mut output = input.to_vec();
            for block in output.chunks_mut(BLOCK) {
                let frames = block.len();
                self.chain.process(block, frames, false);
            }
            output
        }

        fn retired_slots(&mut self) -> Vec<u64> {
            std::iter::from_fn(|| self.retired.pop().ok())
                .filter_map(|retired| match retired {
                    Retired::Slot(slot) => Some(slot.id),
                    Retired::Update(_) => None,
                })
                .collect()
        }

        fn events(&mut self) -> Vec<ChainEvent> {
            std::iter::from_fn(|| self.events.pop().ok()).collect()
        }
    }

    fn signal(frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|frame| ((frame % 97) as f32 - 48.0) / 64.0)
            .collect()
    }

    /// `input` delayed by the gain fixture's latency: its dry signal.
    fn delayed(input: &[f32]) -> Vec<f32> {
        let mut dry = vec![0.0; gain::LATENCY_FRAMES];
        dry.extend_from_slice(&input[..input.len() - gain::LATENCY_FRAMES]);
        dry
    }

    /// The level of the wet signal at `frame` of a fade from dry to wet.
    fn fade_in(frame: usize) -> f32 {
        ((frame + 1) as f32 / FADE_FRAMES as f32).min(1.0)
    }

    // nornheim: SOFT-14/AC8
    #[test]
    fn empty_chain_leaves_a_block_as_it_is() {
        let mut rig = rig();

        assert_eq!(rig.run(&signal(600)), signal(600));
    }

    // nornheim: SOFT-14/AC17
    #[test]
    fn slot_entering_the_chain_fades_from_its_delayed_input_to_its_plugins_output() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);
        rig.apply(vec![entry(1, false, Some(slot))]);

        let output = rig.run(&signal(FADE_FRAMES));

        let wet = gain::reference(&signal(FADE_FRAMES), 1, 0.5);
        let dry = delayed(&signal(FADE_FRAMES));
        let expected: Vec<f32> = (0..FADE_FRAMES)
            .map(|frame| wet[frame] * fade_in(frame) + dry[frame] * (1.0 - fade_in(frame)))
            .collect();
        assert_eq!(output, expected);
    }

    // nornheim: SOFT-14/AC8
    #[test]
    fn slot_entering_a_chain_that_is_settled_outputs_what_its_plugin_produces_from_the_first_frame()
    {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);
        rig.apply(vec![entry(1, false, Some(slot))]);

        rig.chain.settle();

        assert_eq!(rig.run(&signal(600)), gain::reference(&signal(600), 1, 0.5));
    }

    // nornheim: SOFT-14
    #[test]
    fn slot_leaving_a_chain_that_is_settled_is_handed_back_at_once() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);
        rig.apply(vec![entry(1, false, Some(slot))]);
        rig.run(&signal(2000));
        rig.apply(Vec::new());

        rig.chain.settle();

        assert_eq!(rig.run(&signal(600)), signal(600));
    }

    // nornheim: SOFT-15/AC9
    #[test]
    fn reason_for_a_plugin_slower_than_real_time_says_how_much_of_a_blocks_time_it_takes() {
        assert_eq!(
            SwitchOffReason::OverBudget { load: 1.37 }.to_string(),
            "it is slower than real time: a block takes 137 % of the time it lasts"
        );
    }

    // nornheim: SOFT-15/AC11
    #[test]
    fn reason_for_samples_that_are_not_numbers_says_how_many_the_last_block_had() {
        assert_eq!(
            SwitchOffReason::UnusableOutput(BlockOutcome::SilencedNonFinite { samples: 2048 })
                .to_string(),
            "it kept returning samples that are not numbers, 2048 of them in the last block"
        );
    }

    // nornheim: SOFT-15
    #[test]
    fn reason_for_blocks_of_the_wrong_length_says_how_long_the_last_was() {
        assert_eq!(
            SwitchOffReason::UnusableOutput(BlockOutcome::SilencedWrongLength { returned: 2047 })
                .to_string(),
            "it kept returning blocks of the wrong length, the last of 2047 samples"
        );
    }

    // nornheim: SOFT-14/AC8
    #[test]
    fn slot_that_has_faded_in_outputs_what_its_plugin_produces() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);
        rig.apply(vec![entry(1, false, Some(slot))]);

        let output = rig.run(&signal(2000));

        assert_eq!(
            output[FADE_FRAMES..],
            gain::reference(&signal(2000), 1, 0.5)[FADE_FRAMES..]
        );
    }

    // nornheim: SOFT-14/AC8
    #[test]
    fn two_slots_pass_the_block_through_both_plugins_in_series() {
        let mut rig = rig();
        let first = rig.gain_slot(1, 0.5);
        let second = rig.gain_slot(2, 2.0);
        rig.apply(vec![
            entry(1, false, Some(first)),
            entry(2, false, Some(second)),
        ]);
        // Long enough for both fades and for the second plugin's history to
        // hold nothing from during them.
        let settled = FADE_FRAMES + gain::HISTORY_FRAMES;
        let silence_then_signal = [vec![0.0; settled], signal(1500)].concat();

        let output = rig.run(&silence_then_signal);

        let through_first = gain::reference(&silence_then_signal, 1, 0.5);
        assert_eq!(
            output[settled..],
            gain::reference(&through_first, 1, 2.0)[settled..]
        );
    }

    // nornheim: SOFT-14/AC18
    #[test]
    fn bypassed_slot_outputs_its_input_delayed_by_the_plugins_latency() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);
        rig.apply(vec![entry(1, true, Some(slot))]);

        let output = rig.run(&signal(1000));

        assert_eq!(output, delayed(&signal(1000)));
    }

    // nornheim: SOFT-14/AC17
    #[test]
    fn bypassing_a_slot_fades_from_its_plugins_output_to_its_delayed_input() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);
        rig.apply(vec![entry(1, false, Some(slot))]);
        let input = signal(1024 + FADE_FRAMES);
        rig.run(&input[..1024]);
        rig.apply(vec![entry(1, true, None)]);

        let output = rig.run(&input[1024..]);

        let wet = &gain::reference(&input, 1, 0.5)[1024..];
        let dry = &delayed(&input)[1024..];
        let expected: Vec<f32> = (0..FADE_FRAMES)
            .map(|frame| {
                wet[frame] * (1.0 - fade_in(frame)) + dry[frame] * (1.0 - (1.0 - fade_in(frame)))
            })
            .collect();
        assert_eq!(output, expected);
    }

    // nornheim: SOFT-14/AC17
    #[test]
    fn slot_taken_out_of_bypass_fades_back_to_its_plugins_output() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);
        rig.apply(vec![entry(1, true, Some(slot))]);
        rig.run(&signal(512));
        rig.apply(vec![entry(1, false, None)]);

        let output = rig.run(&signal(2000));

        // The plugin starts afresh when it comes back.
        assert_eq!(
            output[FADE_FRAMES..],
            gain::reference(&signal(2000), 1, 0.5)[FADE_FRAMES..]
        );
    }

    // nornheim: SOFT-14/AC11
    #[test]
    fn slot_removed_from_the_chain_is_handed_back_once_it_has_faded_out() {
        let mut rig = rig();
        let slot = rig.gain_slot(7, 0.5);
        rig.apply(vec![entry(7, false, Some(slot))]);
        rig.run(&signal(1024));
        rig.apply(Vec::new());

        rig.run(&signal(FADE_FRAMES));

        assert_eq!(rig.retired_slots(), [7]);
    }

    // nornheim: SOFT-14/AC17
    #[test]
    fn slot_removed_from_the_chain_stays_in_it_while_it_fades_out() {
        let mut rig = rig();
        let slot = rig.gain_slot(7, 0.5);
        rig.apply(vec![entry(7, false, Some(slot))]);
        rig.run(&signal(1024));
        rig.apply(Vec::new());

        rig.run(&signal(BLOCK));

        assert_eq!(rig.chain.order().collect::<Vec<_>>(), [7]);
    }

    // nornheim: SOFT-14/AC8
    #[test]
    fn chain_with_its_only_slot_removed_passes_blocks_as_they_are() {
        let mut rig = rig();
        let slot = rig.gain_slot(7, 0.5);
        rig.apply(vec![entry(7, false, Some(slot))]);
        rig.run(&signal(1024));
        rig.apply(Vec::new());
        rig.run(&signal(1024));

        assert_eq!(rig.run(&signal(300)), signal(300));
    }

    // nornheim: SOFT-14/AC11
    #[test]
    fn update_that_has_been_applied_is_handed_back() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);

        rig.apply(vec![entry(1, false, Some(slot))]);

        assert!(matches!(rig.retired.pop(), Ok(Retired::Update(_))));
    }

    // nornheim: SOFT-14/AC17
    #[test]
    fn update_is_in_progress_until_the_slots_leaving_have_faded_out() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);
        rig.apply(vec![entry(1, false, Some(slot))]);
        rig.run(&signal(1024));
        rig.apply(Vec::new());

        let during = rig.chain.is_updating();
        rig.run(&signal(FADE_FRAMES));

        assert_eq!((during, rig.chain.is_updating()), (true, false));
    }

    // nornheim: SOFT-14/AC17
    #[test]
    fn slots_given_in_another_order_end_up_in_that_order() {
        let mut rig = rig();
        let (first, second) = (rig.gain_slot(1, 0.5), rig.gain_slot(2, 2.0));
        rig.apply(vec![
            entry(1, false, Some(first)),
            entry(2, false, Some(second)),
        ]);
        rig.run(&signal(1024));
        rig.apply(vec![entry(2, false, None), entry(1, false, None)]);

        rig.run(&signal(1024));

        assert_eq!(rig.chain.order().collect::<Vec<_>>(), [2, 1]);
    }

    // nornheim: SOFT-14
    #[test]
    fn slot_added_between_two_others_takes_its_place_between_them() {
        let mut rig = rig();
        let (first, second) = (rig.gain_slot(1, 0.5), rig.gain_slot(2, 2.0));
        rig.apply(vec![
            entry(1, false, Some(first)),
            entry(2, false, Some(second)),
        ]);
        rig.run(&signal(1024));
        let third = rig.gain_slot(3, 1.0);

        rig.apply(vec![
            entry(1, false, None),
            entry(3, false, Some(third)),
            entry(2, false, None),
        ]);

        assert_eq!(rig.chain.order().collect::<Vec<_>>(), [1, 3, 2]);
    }

    // nornheim: SOFT-14/AC12
    #[test]
    fn parameter_change_reaches_the_plugin_with_the_next_block() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 1.0);
        rig.apply(vec![entry(1, false, Some(slot))]);
        let input = signal(1024 + BLOCK);
        rig.run(&input[..1024]);
        rig.chain.set_param(
            1,
            ParamChange {
                param: 0,
                value: ParamValue::Number(0.5),
                offset: 0,
            },
        );

        let output = rig.run(&input[1024..]);

        let at_unity = &gain::reference(&input, 1, 1.0)[1024..];
        let expected: Vec<f32> = at_unity.iter().map(|sample| sample * 0.5).collect();
        assert_eq!(output, expected);
    }

    // nornheim: SOFT-14/AC18
    #[test]
    fn latency_of_the_chain_is_the_sum_of_its_slots_latencies() {
        let mut rig = rig();
        let (first, second) = (rig.gain_slot(1, 0.5), rig.gain_slot(2, 2.0));

        rig.apply(vec![
            entry(1, false, Some(first)),
            entry(2, true, Some(second)),
        ]);

        assert_eq!(rig.chain.latency_frames(), 2 * gain::LATENCY_FRAMES);
    }

    // nornheim: SOFT-14/AC19
    #[test]
    fn tail_of_the_chain_is_the_longest_tail_of_a_slot_in_use() {
        let mut rig = rig();
        let (gain, faulty) = (
            rig.gain_slot(1, 0.5),
            rig.faulty_slot(2, faulty_dsp::Mode::Good),
        );

        rig.apply(vec![
            entry(1, false, Some(gain)),
            entry(2, false, Some(faulty)),
        ]);

        assert_eq!(rig.chain.tail_frames(), gain::TAIL_FRAMES);
    }

    // nornheim: SOFT-14/AC19
    #[test]
    fn tail_of_a_chain_whose_slots_are_all_bypassed_is_zero() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);

        rig.apply(vec![entry(1, true, Some(slot))]);

        assert_eq!(rig.chain.tail_frames(), 0);
    }

    // nornheim: SOFT-15/AC8
    #[test]
    fn slot_whose_plugin_traps_passes_its_input_once_the_fade_is_over() {
        let mut rig = rig();
        let slot = rig.faulty_slot(1, faulty_dsp::Mode::Trap);
        rig.apply(vec![entry(1, false, Some(slot))]);

        let output = rig.run(&signal(1000));

        assert_eq!(output[FADE_FRAMES..], signal(1000)[FADE_FRAMES..]);
    }

    // nornheim: SOFT-15/AC8
    #[test]
    fn slot_whose_plugin_fails_fades_from_its_last_output_to_its_input() {
        let mut rig = rig();
        let slot = rig.faulty_slot(1, faulty_dsp::Mode::Good);
        rig.apply(vec![entry(1, false, Some(slot))]);
        let input = signal(1024 + FADE_FRAMES);
        rig.run(&input[..1024]);
        rig.set_mode(1, faulty_dsp::Mode::Trap);

        let output = rig.run(&input[1024..]);

        // The plugin passed its input through, so its last output is the last
        // input before the failure.
        let last_output = input[1023];
        let expected: Vec<f32> = (0..FADE_FRAMES)
            .map(|frame| {
                last_output * (1.0 - fade_in(frame)) + input[1024 + frame] * fade_in(frame)
            })
            .collect();
        assert_eq!(output, expected);
    }

    // nornheim: SOFT-15/AC8
    #[test]
    fn slot_whose_plugin_traps_is_reported_as_failed_with_the_reason() {
        let mut rig = rig();
        let slot = rig.faulty_slot(9, faulty_dsp::Mode::Trap);
        rig.apply(vec![entry(9, false, Some(slot))]);

        rig.run(&signal(BLOCK));

        assert!(matches!(
            rig.events().as_slice(),
            [ChainEvent::SlotFailed {
                id: 9,
                failure: Failure::Trap(_)
            }]
        ));
    }

    // nornheim: SOFT-15/AC11
    #[test]
    fn block_a_plugin_returned_unusable_is_reported_with_what_was_wrong() {
        let mut rig = rig();
        let slot = rig.faulty_slot(9, faulty_dsp::Mode::NonFinite);
        rig.apply(vec![entry(9, false, Some(slot))]);

        rig.run(&signal(BLOCK));

        assert_eq!(
            rig.events(),
            [ChainEvent::BlockSilenced {
                id: 9,
                outcome: BlockOutcome::SilencedNonFinite { samples: BLOCK },
            }]
        );
    }

    // nornheim: SOFT-15/AC8
    #[test]
    fn slots_after_a_failed_one_keep_processing() {
        let mut rig = rig();
        let (faulty, gain) = (
            rig.faulty_slot(1, faulty_dsp::Mode::Trap),
            rig.gain_slot(2, 0.5),
        );
        rig.apply(vec![
            entry(1, false, Some(faulty)),
            entry(2, false, Some(gain)),
        ]);
        // Silence until the fades are over and the gain plugin's history
        // holds nothing from during them.
        let settled = FADE_FRAMES + gain::HISTORY_FRAMES;
        let input = [vec![0.0; settled], signal(1500)].concat();

        let output = rig.run(&input);

        assert_eq!(
            output[settled..],
            gain::reference(&input, 1, 0.5)[settled..]
        );
    }

    // nornheim: SOFT-15/AC10
    #[test]
    fn call_that_does_not_return_fails_the_slot_with_the_time_limit() {
        let limit = Duration::from_millis(30);
        let mut rig = rig_with_call_limit(limit);
        let slot = rig.faulty_slot(3, faulty_dsp::Mode::Hang);
        rig.apply(vec![entry(3, false, Some(slot))]);

        rig.run(&signal(BLOCK));

        assert_eq!(
            rig.events(),
            [ChainEvent::SlotFailed {
                id: 3,
                failure: Failure::TimeLimit { limit },
            }]
        );
    }

    // nornheim: SOFT-15/AC12
    #[test]
    fn plugin_asking_for_memory_while_processing_fails_the_slot_for_that_reason() {
        let mut rig = rig();
        let slot = rig.faulty_slot(3, faulty_dsp::Mode::GrowMemory);
        rig.apply(vec![entry(3, false, Some(slot))]);

        rig.run(&signal(BLOCK));

        assert!(matches!(
            rig.events().as_slice(),
            [ChainEvent::SlotFailed {
                id: 3,
                failure: Failure::MemoryGrowthWhileProcessing { .. },
            }]
        ));
    }

    // nornheim: SOFT-15/AC11
    #[test]
    fn plugin_returning_unusable_output_block_after_block_is_switched_off_for_that_reason() {
        let mut rig = rig();
        let slot = rig.faulty_slot(3, faulty_dsp::Mode::NonFinite);
        rig.apply(vec![entry(3, false, Some(slot))]);

        rig.run(&signal(BLOCK * UNUSABLE_BLOCKS as usize));

        assert_eq!(
            rig.events().last(),
            Some(&ChainEvent::SlotSwitchedOff {
                id: 3,
                reason: SwitchOffReason::UnusableOutput(BlockOutcome::SilencedNonFinite {
                    samples: BLOCK
                }),
            })
        );
    }

    // nornheim: SOFT-15/AC11
    #[test]
    fn plugin_returning_unusable_output_is_left_on_for_fewer_blocks_than_the_limit() {
        let mut rig = rig();
        let slot = rig.faulty_slot(3, faulty_dsp::Mode::WrongLength);
        rig.apply(vec![entry(3, false, Some(slot))]);

        rig.run(&signal(BLOCK * (UNUSABLE_BLOCKS as usize - 1)));

        let outcome = BlockOutcome::SilencedWrongLength {
            returned: BLOCK - 1,
        };
        assert_eq!(
            rig.events(),
            vec![ChainEvent::BlockSilenced { id: 3, outcome }; UNUSABLE_BLOCKS as usize - 1]
        );
    }

    // nornheim: SOFT-15/AC11
    #[test]
    fn slot_switched_off_for_unusable_output_passes_its_input_once_faded_out() {
        let mut rig = rig();
        let slot = rig.faulty_slot(3, faulty_dsp::Mode::NonFinite);
        rig.apply(vec![entry(3, false, Some(slot))]);
        let faded = BLOCK * UNUSABLE_BLOCKS as usize + FADE_FRAMES;

        let output = rig.run(&signal(faded + 500));

        assert_eq!(output[faded..], signal(faded + 500)[faded..]);
    }

    // nornheim: SOFT-15/AC9
    #[test]
    fn plugin_slower_than_real_time_block_after_block_is_switched_off_as_over_budget() {
        let mut rig = rig();
        let slot = rig.slow_slot(3);
        rig.apply(vec![entry(3, false, Some(slot))]);

        rig.run(&signal(BLOCK * SLOW_BLOCKS as usize));

        assert!(matches!(
            rig.events().as_slice(),
            [ChainEvent::SlotSwitchedOff {
                id: 3,
                reason: SwitchOffReason::OverBudget { load },
            }] if *load > 1.0
        ));
    }

    // nornheim: SOFT-15/AC9
    #[test]
    fn plugin_slower_than_real_time_is_left_on_for_fewer_blocks_than_the_limit() {
        let mut rig = rig();
        let slot = rig.slow_slot(3);
        rig.apply(vec![entry(3, false, Some(slot))]);

        rig.run(&signal(BLOCK * (SLOW_BLOCKS as usize - 1)));

        assert_eq!(rig.events(), []);
    }

    // nornheim: SOFT-15/AC9
    #[test]
    fn slot_switched_off_as_over_budget_passes_its_input_once_faded_out() {
        let mut rig = rig();
        let slot = rig.slow_slot(3);
        rig.apply(vec![entry(3, false, Some(slot))]);
        let faded = BLOCK * SLOW_BLOCKS as usize + FADE_FRAMES;

        let output = rig.run(&signal(faded + 500));

        assert_eq!(output[faded..], signal(faded + 500)[faded..]);
    }

    // nornheim: SOFT-15/AC9
    #[test]
    fn chain_slower_than_real_time_under_pressure_has_its_slowest_slot_switched_off_at_once() {
        let mut rig = rig();
        let (gain, slow) = (rig.gain_slot(1, 0.5), rig.slow_slot(2));
        rig.apply(vec![
            entry(1, false, Some(gain)),
            entry(2, false, Some(slow)),
        ]);
        let mut block = signal(BLOCK);

        rig.chain.process(&mut block, BLOCK, true);

        assert!(matches!(
            rig.events().as_slice(),
            [ChainEvent::SlotSwitchedOff {
                id: 2,
                reason: SwitchOffReason::OverBudget { .. },
            }]
        ));
    }

    // nornheim: SOFT-15/AC9
    #[test]
    fn chain_faster_than_real_time_under_pressure_keeps_all_its_slots() {
        let mut rig = rig();
        let gain = rig.gain_slot(1, 0.5);
        rig.apply(vec![entry(1, false, Some(gain))]);
        let mut block = signal(BLOCK);

        rig.chain.process(&mut block, BLOCK, true);

        assert_eq!(rig.events(), []);
    }

    // nornheim: SOFT-14/AC15
    #[test]
    fn load_names_the_slot_that_takes_the_most_time() {
        let mut rig = rig();
        let (gain, slow) = (rig.gain_slot(1, 0.5), rig.slow_slot(2));
        rig.apply(vec![
            entry(1, false, Some(gain)),
            entry(2, false, Some(slow)),
        ]);

        rig.run(&signal(BLOCK));

        assert!(matches!(rig.chain.load().slowest, Some((2, load)) if load > 0.25));
    }

    // nornheim: SOFT-14
    #[test]
    fn load_of_an_empty_chain_is_zero_with_no_slowest_slot() {
        let rig = rig();

        assert_eq!(rig.chain.load(), ChainLoad::default());
    }

    // nornheim: SOFT-16/AC10
    #[test]
    fn output_after_a_reset_is_that_of_a_chain_that_has_heard_nothing() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);
        rig.apply(vec![entry(1, false, Some(slot))]);
        rig.run(&signal(1024));

        rig.chain.reset();
        let output = rig.run(&signal(600));

        assert_eq!(output, gain::reference(&signal(600), 1, 0.5));
    }

    // nornheim: SOFT-14/AC11
    #[test]
    fn clearing_the_chain_hands_back_every_slot() {
        let mut rig = rig();
        let (first, second) = (rig.gain_slot(1, 0.5), rig.gain_slot(2, 2.0));
        rig.apply(vec![
            entry(1, false, Some(first)),
            entry(2, false, Some(second)),
        ]);

        rig.chain.clear();

        let mut handed_back = rig.retired_slots();
        handed_back.sort_unstable();
        assert_eq!(handed_back, [1, 2]);
    }
}
