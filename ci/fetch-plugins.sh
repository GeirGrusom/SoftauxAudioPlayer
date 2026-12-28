#!/bin/sh
# Downloads the plugin packages the player is bundled with, as
# packaging/bundled-plugins.txt names them, and checks each against the
# SHA-256 recorded there.
#
#   ci/fetch-plugins.sh [OUT_DIR]
#
# OUT_DIR is target/bundled-plugins unless given, which is where the tests
# that need the bundled plugins look for them. A package already there with
# the right sum is not downloaded again. Anything else in OUT_DIR with a
# package's file name ending is removed, so that the directory holds exactly
# what is to be bundled.
set -eu

releases=https://github.com/GeirGrusom/SoftauxAudioPlayerPlugins/releases/download

root=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-$root/target/bundled-plugins}
mkdir -p "$out"

sum_of() {
    # MSYS sha256sum prefixes the hash with a backslash when it escapes a
    # Windows path. CRLF output must not become part of the hash either.
    sha256sum "$1" | cut -d ' ' -f 1 | sed 's/^\\//' | tr -d '\r\n'
}

wanted=""
while read -r release file sum; do
    # A Windows checkout may give the manifest CRLF line endings.
    sum=${sum%"$(printf '\r')"}
    case "$release" in '' | '#'*) continue ;; esac
    wanted="$wanted $file"
    if [ -f "$out/$file" ] && [ "$(sum_of "$out/$file")" = "$sum" ]; then
        echo "$file is there already"
        continue
    fi
    curl --fail --silent --show-error --location \
        --output "$out/$file.part" "$releases/$release/$file"
    actual=$(sum_of "$out/$file.part")
    if [ "$actual" != "$sum" ]; then
        rm -f "$out/$file.part"
        echo "$file of $release has SHA-256 $actual, and $sum is recorded for it" >&2
        exit 1
    fi
    mv "$out/$file.part" "$out/$file"
    echo "$file of $release fetched"
done < "$root/packaging/bundled-plugins.txt"

for present in "$out"/*.softaux-plugin; do
    [ -e "$present" ] || continue
    case " $wanted " in
        *" $(basename "$present") "*) ;;
        *) rm -f "$present"; echo "$(basename "$present") removed: it is not to be bundled" ;;
    esac
done
