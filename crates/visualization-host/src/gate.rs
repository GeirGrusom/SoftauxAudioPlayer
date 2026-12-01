//! Keeping the visualizers' GPU work out of the way while the window
//! reconfigures its surface.
//!
//! The window and the visualizers draw on one GPU device, from two threads.
//! When the window changes size its surface is configured again, and wgpu
//! first waits for the device to be idle: work submitted from another
//! thread during that wait makes the configuration fail, and the window is
//! left without a surface to draw on. So the thread the window is on holds
//! this gate while it handles what may configure the surface, and a
//! visualizer's work is submitted through it.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How long a submission waits for the gate to be released before it goes
/// ahead all the same. The gate is held for a moment at a time; were a
/// release ever to be lost, visualizers would otherwise stand still for good.
const LONGEST_WAIT: Duration = Duration::from_secs(1);

#[derive(Default)]
struct State {
    /// How many times the gate is held and not yet released.
    holds: u32,
    /// How many submissions are being made.
    submitting: u32,
}

/// See the module.
#[derive(Default)]
pub struct SubmitGate {
    state: Mutex<State>,
    changed: Condvar,
}

impl SubmitGate {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                holds: 0,
                submitting: 0,
            }),
            changed: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // The state is two counters, which a panic elsewhere leaves whole.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Holds the gate: returns once no submission is being made, and none
    /// is begun until [`SubmitGate::release`]. It may be held several times
    /// over and is then released as many times.
    pub fn hold(&self) {
        let mut state = self.state();
        state.holds += 1;
        while state.submitting > 0 {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Gives up one hold.
    pub fn release(&self) {
        let mut state = self.state();
        state.holds = state.holds.saturating_sub(1);
        drop(state);
        self.changed.notify_all();
    }

    /// Makes a submission: `submit` is run once the gate is not held.
    pub fn submit<T>(&self, submit: impl FnOnce() -> T) -> T {
        let state = self.state();
        let (mut state, _) = self
            .changed
            .wait_timeout_while(state, LONGEST_WAIT, |state| state.holds > 0)
            .unwrap_or_else(PoisonError::into_inner);
        state.submitting += 1;
        drop(state);

        let result = submit();

        self.state().submitting -= 1;
        self.changed.notify_all();
        result
    }
}

/// The gate of the device the window and the visualizers share. There is
/// one such device in a process.
pub fn submit_gate() -> &'static SubmitGate {
    static GATE: SubmitGate = SubmitGate::new();
    &GATE
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::thread;

    use super::*;

    // nornheim: SOFT-33
    #[test]
    fn submission_with_the_gate_not_held_is_made_at_once() {
        let gate = SubmitGate::new();

        assert_eq!(gate.submit(|| 7), 7);
    }

    // nornheim: SOFT-33
    #[test]
    fn submission_begun_while_the_gate_is_held_is_made_once_it_is_released() {
        let gate = Arc::new(SubmitGate::new());
        let (events_in, events) = mpsc::channel();
        gate.hold();
        let submitter = thread::spawn({
            let (gate, events_in) = (Arc::clone(&gate), events_in.clone());
            move || gate.submit(|| events_in.send("submitted").unwrap())
        });
        thread::sleep(Duration::from_millis(100));

        events_in.send("released").unwrap();
        gate.release();
        submitter.join().unwrap();

        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            ["released", "submitted"]
        );
    }

    // nornheim: SOFT-33
    #[test]
    fn hold_taken_while_a_submission_is_made_returns_once_it_has_been_made() {
        let gate = Arc::new(SubmitGate::new());
        let (events_in, events) = mpsc::channel();
        let (begun_in, begun) = mpsc::channel();
        let submitter = thread::spawn({
            let (gate, events_in) = (Arc::clone(&gate), events_in.clone());
            move || {
                gate.submit(|| {
                    begun_in.send(()).unwrap();
                    thread::sleep(Duration::from_millis(100));
                    events_in.send("submitted").unwrap();
                });
            }
        });
        begun.recv().unwrap();

        gate.hold();
        events_in.send("held").unwrap();
        submitter.join().unwrap();

        assert_eq!(events.try_iter().collect::<Vec<_>>(), ["submitted", "held"]);
    }

    // nornheim: SOFT-33
    #[test]
    fn gate_held_twice_and_released_once_still_keeps_a_submission_waiting() {
        let gate = Arc::new(SubmitGate::new());
        let (events_in, events) = mpsc::channel();
        gate.hold();
        gate.hold();
        let submitter = thread::spawn({
            let (gate, events_in) = (Arc::clone(&gate), events_in.clone());
            move || gate.submit(|| events_in.send("submitted").unwrap())
        });

        gate.release();
        thread::sleep(Duration::from_millis(100));
        events_in.send("released again").unwrap();
        gate.release();
        submitter.join().unwrap();

        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            ["released again", "submitted"]
        );
    }
}
