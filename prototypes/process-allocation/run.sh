#!/usr/bin/env bash
# Builds both prototype plugins, turns them into components and runs the
# harness on each. Results are written to build/*.result.txt.
#
# Needs on PATH: cargo (with the wasm32-unknown-unknown target), wasm-tools,
# wit-bindgen (the command-line tool) and zig (used as a C compiler for
# WebAssembly; any clang with a wasm32-wasi sysroot would do).
#
# Usage: ./run.sh [calls-per-block-size]   (default 1000000)
set -euo pipefail
cd "$(dirname "$0")"

calls="${1:-1000000}"
wit=../../wit
mkdir -p build/c-objects

echo "==> Rust guest"
(cd guest-rust && cargo build --release --target wasm32-unknown-unknown)
wasm-tools component new \
    guest-rust/target/wasm32-unknown-unknown/release/prototype_gain_rust.wasm \
    -o build/gain-rust.wasm

echo "==> C guest"
wit-bindgen c "$wit" --world dsp-plugin --out-dir guest-c/generated
cc=(zig cc -target wasm32-wasi -mexec-model=reactor -O2 -Wall -Wextra)
redirect=(-include stdlib.h -include guest-c/arena_redirect.h)
"${cc[@]}" -c guest-c/arena.c -o build/c-objects/arena.o
"${cc[@]}" -c "${redirect[@]}" guest-c/gain.c -o build/c-objects/gain.o
"${cc[@]}" -c "${redirect[@]}" guest-c/generated/dsp_plugin.c -o build/c-objects/bindings.o
"${cc[@]}" build/c-objects/arena.o build/c-objects/gain.o build/c-objects/bindings.o \
    guest-c/generated/dsp_plugin_component_type.o -o build/gain-c.core.wasm
wasm-tools component new build/gain-c.core.wasm -o build/gain-c.wasm

echo "==> Harness"
(cd harness && cargo build --release)

status=0
for guest in gain-rust gain-c; do
    echo "==> Measuring $guest"
    if ! harness/target/release/prototype-process-harness "build/$guest.wasm" "$calls" \
        | tee "build/$guest.result.txt"; then
        status=1
    fi
done
exit "$status"
