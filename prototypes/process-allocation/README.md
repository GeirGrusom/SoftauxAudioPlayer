# Prototype: allocation-free `process` calls (SOFT-3)

**Outcome: the `list<f32>` signature of `dsp.process` stands.** A DSP plugin
written in Rust or in C can be called a million times through the Component
Model without its memory growing and without touching a general-purpose
allocator, and the host can make those calls without allocating. The
buffer-resource fallback in "Plugin System Design" is not needed.

Five things turned up that the design documents do not say yet. They are listed
under [Findings](#findings).

## The question

"Plugin System Design" names this as the known risk of choosing the Component
Model. A list argument is copied into the plugin's memory at an address the
plugin's own allocation function returns, so every `process` call asks the
plugin for memory. On the render thread that must not reach a general-purpose
allocator or grow memory. The design's answer is a block arena in the guest;
this prototype checks that the answer works, in both supported languages.

## What was built

| Part | What it is |
| --- | --- |
| `guest-rust/` | A gain plugin for the `dsp-plugin` world. A global allocator serves requests from an arena reserved at `prepare` |
| `guest-c/` | The same plugin in C, over bindings from `wit-bindgen c`. `malloc`, `calloc`, `realloc`, `free` and `cabi_realloc` are routed to the same kind of arena |
| `harness/` | A Wasmtime 51.0.0 host that prepares a plugin, refuses all memory growth from then on, calls `process` and measures |

Both arenas work the same way. A request is served by moving a pointer forward
inside the reserved region. Releasing an arena block only decrements a count,
and when the count reaches zero the pointer returns to the start. A request
that does not fit falls back to the general allocator and is counted.

To let the harness see inside the guest, the prototype plugins return the
allocator's counters from `save-state`. That is a prototype shortcut, not a
proposal.

The harness calls `process` in two ways, because how the host receives the
result turned out to matter:

- **New `Vec`**: the binding Wasmtime generates, which copies the result into a
  freshly allocated `Vec<f32>`.
- **List view**: a typed function returning `WasmList<f32>`, a handle to the
  list in guest memory, read into a buffer the host already owns.

## Results

One million calls per row, stereo at 48 kHz, one parameter change per call,
epoch interruption enabled, on an AMD Ryzen 9 3900X running desktop Linux at
normal thread priority. Times are for the whole call including copying the
block in and out.

### Criteria

| Criterion (SOFT-3) | Rust | C |
| --- | --- | --- |
| Guest memory size after a million calls equals its size after `prepare` | 1 179 648 bytes before and after, every row | 16 973 824 bytes before and after, every row |
| Every allocation request during `process` is served by the arena | 3 000 001 of 3 000 001 per row; none from the general allocator | 2 000 001 of 2 000 001 per row; none from the general allocator |
| The host's allocation count is the same before and after a million calls | Yes, with the list view. The generated binding allocates once per call | Same |
| Time per call reported as percentiles for 64 to 1024 frames | Below | Below |

Memory growth was refused by the host for the whole run, and neither plugin
asked for any. The extra request in each row is the `save-state` call that
reads the counters.

### Time per call, list view (no host allocation)

| Frames | Rust p50 | Rust p99 | Rust p99.9 | C p50 | C p99 | C p99.9 |
| --- | --- | --- | --- | --- | --- | --- |
| 64 | 510 ns | 860 ns | 1.4 µs | 500 ns | 830 ns | 0.9 µs |
| 128 | 650 ns | 1.2 µs | 6.5 µs | 660 ns | 1.1 µs | 1.6 µs |
| 256 | 950 ns | 1.7 µs | 11 µs | 980 ns | 1.8 µs | 7.2 µs |
| 512 | 1.5 µs | 2.8 µs | 16 µs | 1.6 µs | 3.0 µs | 10 µs |
| 1024 | 2.7 µs | 5.1 µs | 13 µs | 2.9 µs | 5.5 µs | 14 µs |

### Time per call, new `Vec` (one host allocation per call)

| Frames | Rust p50 | Rust p99 | Rust p99.9 | C p50 | C p99 | C p99.9 |
| --- | --- | --- | --- | --- | --- | --- |
| 64 | 400 ns | 660 ns | 0.9 µs | 400 ns | 640 ns | 0.7 µs |
| 128 | 460 ns | 760 ns | 0.9 µs | 460 ns | 750 ns | 1.4 µs |
| 256 | 590 ns | 1.0 µs | 1.1 µs | 620 ns | 1.1 µs | 2.3 µs |
| 512 | 820 ns | 1.4 µs | 1.6 µs | 910 ns | 1.6 µs | 6.6 µs |
| 1024 | 1.4 µs | 2.3 µs | 12 µs | 1.5 µs | 2.7 µs | 8.9 µs |

### How stable the time is

- In every row the 99th percentile is less than twice the median.
- The 99.9th percentile stayed below 26 µs in every run made.
- The slowest single call in a row was between 35 µs and 3.8 ms. This is the
  operating system interrupting the thread, not the plugin call: a native
  loop doing the same copy and multiply with no WebAssembly, timed the same
  way, has the same kind of outliers (slowest calls from 32 µs to 1.2 ms
  against medians of 0.1 to 1.2 µs).

The story asks that the worst case be within a stated bound of the median.
What this run supports is the bound on the 99th percentile above. A bound on
the true worst case can only be measured on a thread with real-time priority,
which is how the render thread will run; that measurement belongs with the
render thread (SOFT-14).

For scale: a 1024-frame block lasts 21.3 ms at 48 kHz. The slower way of
calling costs 2.9 µs at the median, about 0.014 % of the block.

## Findings

### 1. The host must not use the generated binding for `process`

The binding Wasmtime generates returns `Vec<f32>`, which is one host
allocation per call on the render thread. Declaring the function by hand with
a `WasmList<f32>` result avoids it: the allocation count across a million
calls was exactly zero.

### 2. Reading the result costs about 1.4 ns per sample more than it should

`WasmList` offers a direct slice into guest memory for integer lists only.
For `f32` the host has to read element by element. That is why the list view
is slower than the `Vec` path despite not allocating: 2.7 µs against 1.4 µs
for 2048 samples. The cost is negligible next to the block's duration, so the
recommendation is to accept it. Two ways to remove it later, neither needed
now: ask Wasmtime for an `f32` slice accessor, or change the WIT to pass
samples as raw bytes, which would make the interface worse for authors.

### 3. The guest releases the result before the host reads it

Wasmtime 51 runs a function's post-return, where the generated code frees the
returned list, inside `call`, before the host gets the list view. With the
arena this is harmless by construction: releasing only moves a pointer, and
the samples stay intact until the next call. A plugin that frees into a
general-purpose allocator may have its output overwritten by the allocator's
bookkeeping before the host reads it. That did not happen in a run with the
arena disabled, but nothing guarantees it. The consequence stays inside the
sandbox (wrong audio from that plugin, nothing else), and such a plugin fails
the allocation rule anyway. Worth a conformance check: the block read through
the list view equals the block the plugin wrote.

### 4. The allocator cannot tell which call a request belongs to

The host asks for memory for the arguments before it enters the function, so
at that moment the guest cannot know whether the request is for `process` or
for, say, `load-state`. The arena therefore has to be active for every call
after `prepare`, and "trap when the arena is exhausted during `process`", as
"Plugin SDK Design" puts it, cannot be decided at the point of the request.

The prototype serves from the arena when the request fits and falls back to
the general allocator otherwise, counting fallbacks. The support libraries
can build the rule on that: note on entry to `process` whether any fallback
has happened since the previous `process` returned, and trap if so. Calls
other than `process` then work with arguments of any size.

### 5. Rust needs more arena than C for the same call

The Rust bindings copy a list of records (`changes`) into a new `Vec` of the
Rust type, so a call with parameter changes makes three requests where C
makes two. The arena size derived from the maximum block and the maximum
number of changes must count the changes twice for Rust. The sample block is
not copied: both languages modify it where the host put it and return the
same memory.

### Also confirmed

- **No WASI.** Both components import nothing but the `softaux:plugin`
  interfaces. The C plugin is built with a WASI C library (for `malloc` and
  `memcpy`) in reactor mode, and still ends up with no WASI imports, which is
  the route "Plugin SDK Design" describes for C.
- **A plugin without an arena is detectable.** Built with the arena disabled,
  the Rust plugin serves every request from the general allocator, and the
  counters show it immediately.
- **Epoch interruption** was enabled throughout, so its cost is included in
  every figure.

## What this does not cover

- Worst-case time on a real-time-priority thread (see above).
- ARM64, and Wasmtime's interpreter, which is slower by an unmeasured factor.
- More than one parameter change per block, and blocks with more channels
  than two.
- The fallback check described in finding 4, which is proposed, not built.
- The C toolchain: the C plugin was compiled with `zig cc` (Clang 22 with a
  bundled WASI C library) because it was at hand. A plain Clang with a
  `wasm32-wasi` sysroot should behave the same but was not tried.

## Proposed changes to the design documents

| Document | Change |
| --- | --- |
| Plugin System Design, "Audio blocks across the component boundary" | The prototype is done and the signature stands. The host calls `process` through a hand-declared typed function returning a list view, not through the generated binding |
| Plugin SDK Design, "The allocation rule and how the SDK meets it" | The arena is active from the end of `prepare` for all calls, not only `process`. Exhaustion is detected by a fallback count checked on entry to `process` (finding 4). The arena empties when its last block is released, which the post-return does. The Rust arena is sized for two copies of the parameter changes (finding 5) |
| Plugin SDK Design, conformance checks | Add: output read through the list view equals what the plugin wrote (finding 3) |

## Reproducing

```sh
./run.sh            # one million calls per row
./run.sh 100000     # quicker
```

`run.sh` lists the tools it needs. Results land in `build/`.
