#!/usr/bin/env bash
# Runs, under Miri, the tests of every module that opts in to unsafe code.
#
# A module opts in with `#[allow(unsafe_code, reason = "...")]` (or `expect`).
# This script finds the source files that do so and runs, with `cargo miri
# test`, the unit tests of each one's module, or the whole test binary when
# the file is an integration test under `tests/`.
#
# It looks in the player's crates and in the library crates of the fixture
# workspace. The fixture plugins themselves are not included: their only unsafe
# code is the bindings wit-bindgen generates, and they are built only for
# WebAssembly.
#
# A module whose unsafe code Miri cannot execute at all says so with a comment
# line starting `// miri-skip:` followed by the reason. Such a module is
# listed and skipped. A test that Miri cannot execute (foreign
# calls, generated machine code) is marked `#[cfg_attr(miri, ignore)]` with the
# reason next to it.
#
# Environment:
#   MIRI_TOOLCHAIN  nightly toolchain that has the miri component (default: nightly)
#   DRY_RUN         when set, print the commands without running them
set -euo pipefail

toolchain="${MIRI_TOOLCHAIN:-nightly}"
cd "$(dirname "$0")/.."

# Source files with a line that names the unsafe_code lint, comments excluded.
mapfile -t files < <(
    grep -rnE '\bunsafe_code\b' crates fixtures/model fixtures/support --include='*.rs' \
        | grep -vE '^[^:]+:[0-9]+:\s*//' \
        | cut -d: -f1 \
        | sort -u
)

if [ "${#files[@]}" -eq 0 ]; then
    echo "No module opts in to unsafe code; nothing to run under Miri."
    exit 0
fi

for file in "${files[@]}"; do
    if reason="$(grep -m 1 -oE '// miri-skip: .*' "$file")"; then
        echo "==> $file"
        echo "    skipped${reason#// miri-skip}"
        continue
    fi

    # An integration test (crates/x/tests/name.rs) is a test binary of its
    # own; a file under src/ is a module of its crate.
    if [[ "$file" == */tests/* ]]; then
        crate_dir="${file%%/tests/*}"
    else
        crate_dir="${file%%/src/*}"
    fi
    package="$(sed -nE 's/^name = "(.*)"$/\1/p' "$crate_dir/Cargo.toml" | head -n 1)"

    command=(cargo "+$toolchain" miri test --package "$package")
    if [[ "$file" == fixtures/* ]]; then
        command+=(--manifest-path fixtures/Cargo.toml)
    fi
    if [[ "$file" == */tests/* ]]; then
        test_name="${file##*/}"
        command+=(--test "${test_name%.rs}")
    else
        # crates/x/src/a/b.rs -> a::b ; lib.rs, main.rs and mod.rs name their parent.
        module="${file#*/src/}"
        module="${module%.rs}"
        case "${module##*/}" in
            lib | main | mod)
                if [[ "$module" == */* ]]; then module="${module%/*}"; else module=""; fi
                ;;
        esac
        module="${module//\//::}"
        if [ -n "$module" ]; then
            command+=(-- "$module::")
        fi
    fi

    echo "==> $file"
    echo "    ${command[*]}"
    if [ -z "${DRY_RUN:-}" ]; then
        "${command[@]}"
    fi
done
