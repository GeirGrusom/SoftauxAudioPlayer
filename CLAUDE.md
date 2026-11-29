# Softaux Audio Player

## Unsafe Rust

`unsafe` is never a way to get code to compile. If the borrow checker, `Send`/`Sync` or a lifetime rejects the code, change the design: restructure ownership, pass messages, use a safe abstraction from the standard library or an existing dependency. If that seems impossible, stop and ask instead of reaching for `unsafe`.

`unsafe` is allowed in exactly two situations:

1. **Crossing a boundary that requires it.** Foreign function and operating system interfaces, and synchronization primitives shared between threads (for example the lock-free ring buffers on the audio path) where no safe equivalent meets the requirement. Look for a safe wrapper or a well-established crate first.
2. **Optimization that has been profiled and tested.** A measurement must show that the safe version is a real bottleneck and that the unsafe version is faster, and tests must cover the unsafe code's behaviour, including its edge cases. No speculative `unsafe` for speed.

When `unsafe` is used:

- Keep it as small as possible and wrap it in a safe API. Callers must not need `unsafe`.
- Every `unsafe` block has a `// SAFETY:` comment stating the invariants it relies on and why they hold. Every `unsafe fn` documents its safety contract.
- The workspace denies `unsafe_code`. A module that needs it opts in with `#[allow(unsafe_code)]` on the smallest item possible, with a `reason` naming the boundary it crosses or the measurement that justifies it. Never allow it for a whole crate.
- Mention it in the summary of the change so it is reviewed deliberately.
- Run the tests that cover it under Miri where Miri supports the code.

Not allowed: `transmute` to silence a type error, `unsafe impl Send`/`Sync` to share something the compiler refused, `static mut`, raw pointers to dodge a lifetime, `get_unchecked` or `unwrap_unchecked` without a profile.

## Tests

**The name states what is tested and what is expected.** Pattern: `<subject>_<condition>_<expected outcome>`.

```rust
#[test]
fn seek_beyond_end_of_stream_returns_out_of_range() { ... }

#[test]
fn chain_with_bypassed_plugin_delays_dry_signal_by_plugin_latency() { ... }
```

Not `test_seek`, `seek_works` or `it_handles_errors`.

**The test asserts what its name claims, and only that.** One behaviour per test. Several `assert!` lines are fine only when together they check that single claim (for example the fields of one returned value). If a test wants to check a second behaviour, write a second test. Prefer many small tests over one test with many assertions. Shared setup goes in helper functions or fixtures, not in a long test.

**Tests describe behaviour, never non-behaviour.** A test states what the system does: the value returned, the state reached, the event emitted, the samples produced. We do not write tests for absence conditions, meaning tests whose claim is that something did not happen. They are unreliable (there are endless ways for something not to happen, most of them for the wrong reason), they explain nothing about how the system works, and when they fail they say very little about what the system did.

Absence tests, not allowed:

- "process does not crash", "parsing does not panic", or a test with no assertion.
- A successful call "does not return an error": `assert!(result.is_ok())` or `assert!(result.is_err() == false)` as the check. Assert the value the call returns.
- "Nothing was written to disk", "no event was emitted", "the callback was not called", "no message was logged".

Behaviour tests, including ones that involve zero or silence:

- `gain_of_minus_six_db_halves_sample_amplitude`, `trapping_plugin_is_bypassed_and_chain_outputs_dry_signal`.
- Asserting a concrete observed value is behaviour even when that value is zero or empty: a buffer is filled with zeroes, a measured level or counter has a specific value, the state after a command equals the state before it.
- For failures, assert the specific error: `manifest_with_duplicate_param_id_is_rejected_naming_the_id`, not merely `is_err()`.

A requirement phrased as something that must not happen is tested through what happens instead. "No click on bypass" becomes a test that the output across the switch is a crossfade between the two signals. "Does not write settings while a control is dragged" becomes a test that a burst of changes produces one write holding the final value.

A test that fails must tell the reader, from its name and its one assertion, what is broken.

## Git rules for agents

- Never push. Do not run `git push`, open or merge pull requests, or publish commits to the remote in any other way. Henning pushes.
- Commit only when asked.
- Do not add a `Co-Authored-By` trailer, a "Generated with" line, or any other mention of an agent or AI tool to commit messages or pull request text.
