#!/bin/sh
# Builds the player for release and packs its install tree into an archive.
#
#   ci/package-linux.sh PLUGINS_DIR [ARCH]
#
# PLUGINS_DIR holds the plugin packages to bundle (it may be empty). ARCH is
# x86_64 or arm64 and defaults to the machine this runs on; building for the
# other one needs its Rust target and a linker for it.
#
# The archive is the form the player is distributed in on Linux (the
# decision "Packaging format for Linux"). AppImage and distribution packages
# may follow; every format carries the same tree.
set -eu

plugins=${1:?usage: ci/package-linux.sh PLUGINS_DIR [ARCH]}
arch=${2:-$(uname -m)}
case "$arch" in
    x86_64 | amd64) arch=x86_64; target=x86_64-unknown-linux-gnu ;;
    aarch64 | arm64) arch=arm64; target=aarch64-unknown-linux-gnu ;;
    *) echo "$arch is not an architecture the player is packaged for" >&2; exit 1 ;;
esac

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
version=$(cargo metadata --no-deps --format-version 1 |
    sed -n 's/.*"name":"softaux-player","version":"\([^"]*\)".*/\1/p')
name="softaux-audio-player-$version-linux-$arch"
out="$root/target/package"
tree="$out/$name"

# The build writes the credits of what it builds: the crates of this
# target, the fonts and the icons, with the licence texts.
mkdir -p "$out"
SOFTAUX_CREDITS_FILE="$out/CREDITS-$arch.txt" \
    cargo build --release --locked --target "$target" -p softaux-player
# The tool runs on this machine, whatever the tree is for.
cargo build --release --locked -p softaux-package-tool

# A tree from an earlier run has read-only parts.
if [ -d "$tree" ]; then
    chmod -R u+w "$tree"
    rm -rf "$tree"
fi
mkdir -p "$out"
"$root/target/release/softaux-package" \
    --prefix "$tree" \
    --executable "$root/target/$target/release/softaux-player" \
    --icon "$root/packaging/linux/softaux-player.svg" \
    --arch "$arch" \
    --plugins "$plugins"
cp "$root/LICENSE" "$tree/"
cp "$out/CREDITS-$arch.txt" "$tree/CREDITS.txt"

# The same archive from the same tree: fixed order, owner and times.
tar --create --zstd --file "$out/$name.tar.zst" \
    --directory "$out" --sort=name --owner=0 --group=0 --numeric-owner \
    --mtime='2020-01-01 00:00:00Z' "$name"
echo "$out/$name.tar.zst"
