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

use std::time::Duration;

use softaux_plugin_host::dsp::{BlockOutcome, DspInstance, ParamChange};
use softaux_plugin_host::sandbox::Failure;

/// The most slots a chain can hold.
pub const MAX_SLOTS: usize = 64;

/// Parameter changes a slot can hold between two blocks. More than this in
/// one block's time are merged by keeping the latest.
pub const MAX_PENDING_CHANGES: usize = 64;

/// Length of the fade when a slot enters, leaves or is bypassed.
pub const FADE: Duration = Duration::from_millis(10);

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
        }
    }

    /// The plugin instance, for reading its diagnostics or saving its state
    /// once the slot is back on the control thread.
    pub fn instance_mut(&mut self) -> &mut DspInstance {
        &mut self.instance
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

/// What the chain reports.
#[derive(Debug, Clone, PartialEq)]
pub enum ChainEvent {
    /// A slot's plugin failed. The slot now passes its dry signal.
    SlotFailed { id: u64, failure: Failure },
    /// A slot's plugin returned a block that could not be used, which was
    /// replaced with silence.
    BlockSilenced { id: u64, outcome: BlockOutcome },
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
    /// The plugin failed. As `Dry`, for good.
    Failed,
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
            .filter(|slot| !matches!(slot.state, State::Dry | State::Failed))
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
                State::Dry | State::Failed => slot.state,
            };
        }
        self.pending = Some(update);
        self.finish_update_if_faded();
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
                        (State::Failed, _) => State::Failed,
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

    /// Passes one block through the chain, in place. `block` holds `frames`
    /// frames, channel after channel.
    pub fn process(&mut self, block: &mut [f32], frames: usize) {
        debug_assert!(frames <= self.max_block_frames);
        debug_assert_eq!(block.len(), frames * self.channels);

        for index in 0..self.slots.len() {
            let fade_frames = self.fade_frames;
            let channels = self.channels;
            let call_limit = self.call_limit;
            let slot = &mut self.slots[index];
            let prepared = &mut *slot.prepared;
            prepared.delay_input(block, channels, frames);
            let dry = &prepared.dry[..block.len()];

            if matches!(slot.state, State::Dry | State::Failed) {
                block.copy_from_slice(dry);
                prepared.changes.clear();
                continue;
            }

            let result = prepared
                .instance
                .process(block, &prepared.changes, call_limit);
            prepared.changes.clear();
            let id = prepared.id;
            match result {
                Ok(BlockOutcome::Processed) => {}
                Ok(outcome) => {
                    let _ = self.events.push(ChainEvent::BlockSilenced { id, outcome });
                }
                Err(failure) => {
                    block.copy_from_slice(dry);
                    slot.state = State::Failed;
                    let _ = self.events.push(ChainEvent::SlotFailed { id, failure });
                    continue;
                }
            }

            // Mix wet (in `block`) and dry according to the fade.
            let (mut done, rising) = match slot.state {
                State::FadingIn { done } => (done, true),
                State::FadingOut { done, .. } => (done, false),
                _ => continue,
            };
            for frame in 0..frames {
                let progress = ((done + frame + 1) as f32 / fade_frames as f32).min(1.0);
                let wet_level = if rising { progress } else { 1.0 - progress };
                for channel in 0..channels {
                    let sample = &mut block[channel * frames + frame];
                    *sample =
                        *sample * wet_level + dry[channel * frames + frame] * (1.0 - wet_level);
                }
            }
            done += frames;
            slot.state = match slot.state {
                State::FadingIn { .. } if done >= fade_frames => State::Wet,
                State::FadingIn { .. } => State::FadingIn { done },
                State::FadingOut { .. } if done >= fade_frames => State::Dry,
                State::FadingOut { then, .. } => State::FadingOut { done, then },
                other => other,
            };
        }

        if self.pending.is_some() {
            self.finish_update_if_faded();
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
        let runtime = PluginRuntime::new(engine::new().unwrap()).unwrap();
        let (retired_in, retired) = rtrb::RingBuffer::new(64);
        let (events_in, events) = rtrb::RingBuffer::new(64);
        Rig {
            gain: Component::new(runtime.engine(), Fixture::Gain.component()).unwrap(),
            faulty: Component::new(runtime.engine(), Fixture::FaultyDsp.component()).unwrap(),
            chain: Chain::new(
                RATE,
                1,
                BLOCK,
                Duration::from_secs(5),
                retired_in,
                events_in,
            ),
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
                    memory_ceiling: 64 * 1024 * 1024,
                    assets: Assets::none(),
                },
                StreamConfig {
                    sample_rate: RATE,
                    channels: 1,
                    max_block_frames: BLOCK as u32,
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

        fn apply(&mut self, entries: Vec<UpdateEntry>) {
            self.chain.apply(Box::new(ChainUpdate { entries }));
        }

        /// Passes `input` through the chain block by block.
        fn run(&mut self, input: &[f32]) -> Vec<f32> {
            let mut output = input.to_vec();
            for block in output.chunks_mut(BLOCK) {
                let frames = block.len();
                self.chain.process(block, frames);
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

    #[test]
    fn empty_chain_leaves_a_block_as_it_is() {
        let mut rig = rig();

        assert_eq!(rig.run(&signal(600)), signal(600));
    }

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

    #[test]
    fn bypassed_slot_outputs_its_input_delayed_by_the_plugins_latency() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);
        rig.apply(vec![entry(1, true, Some(slot))]);

        let output = rig.run(&signal(1000));

        assert_eq!(output, delayed(&signal(1000)));
    }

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

    #[test]
    fn update_that_has_been_applied_is_handed_back() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);

        rig.apply(vec![entry(1, false, Some(slot))]);

        assert!(matches!(rig.retired.pop(), Ok(Retired::Update(_))));
    }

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

    #[test]
    fn tail_of_a_chain_whose_slots_are_all_bypassed_is_zero() {
        let mut rig = rig();
        let slot = rig.gain_slot(1, 0.5);

        rig.apply(vec![entry(1, true, Some(slot))]);

        assert_eq!(rig.chain.tail_frames(), 0);
    }

    #[test]
    fn slot_whose_plugin_traps_passes_its_input_from_then_on() {
        let mut rig = rig();
        let slot = rig.faulty_slot(1, faulty_dsp::Mode::Trap);
        rig.apply(vec![entry(1, false, Some(slot))]);

        assert_eq!(rig.run(&signal(1000)), signal(1000));
    }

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

        let output = rig.run(&signal(2000));

        assert_eq!(
            output[FADE_FRAMES..],
            gain::reference(&signal(2000), 1, 0.5)[FADE_FRAMES..]
        );
    }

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
