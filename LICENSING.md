# Licensing

Softaux Audio Player is free software, released under the GNU General Public
License, version 3 only (`GPL-3.0-only`). The full text is in [LICENSE](LICENSE).
It is not intended to be commercial software.

## Slint

The user interface is built with [Slint](https://slint.dev), which is offered
under three licences: GPL-3.0-only, the Slint Royalty-free licence, and a paid
commercial licence.

**The player uses Slint under GPL-3.0-only.** This was decided on 2026-11-29.
It is why the player itself is GPL-3.0-only.

If a library we need later turns out to be incompatible with the GPL, the
Slint Royalty-free licence is the alternative to reconsider. It would let the
player carry a different licence, and it requires the application to show
attribution to Slint. Changing this means changing the licence of the player,
the allow-list in `deny.toml` and this file together.

## Dependencies

Every dependency must be available under a licence that may be combined into a
GPLv3 work. Continuous integration enforces this with `cargo deny check
licenses`, using the allow-list in [deny.toml](deny.toml):

| Licence | Why it is allowed |
| --- | --- |
| GPL-3.0-only | The player's own licence; the option taken for Slint |
| MIT, ISC, Zlib, BSD-2-Clause, BSD-3-Clause, BSL-1.0, Unicode-3.0 | Permissive licences compatible with GPLv3 |
| Apache-2.0 | Compatible with GPLv3 (not with GPLv2) |
| MPL-2.0 | Compatible with GPLv3 through its secondary-licence clause, as long as the code is not marked "Incompatible With Secondary Licenses". Used by `audio_thread_priority`, which is not so marked |
| Apache-2.0 WITH LLVM-exception | Apache-2.0 with an added permission; used by Wasmtime |
| CC0-1.0 | A public-domain dedication with a permissive fallback licence, which the Free Software Foundation lists as compatible with the GNU GPL. Used by `notify`, which watches the music folders and is offered under no other licence |

Slint's royalty-free and commercial licence identifiers are deliberately not on
the list, so the check confirms that Slint is being used through its GPL option.

To add a licence to the list, first confirm that it is GPLv3-compatible, then
add it to `deny.toml` and to the table above.

## Plugins

Plugins are separate WebAssembly programs that the player loads at run time
through a defined interface. Their licences are their authors' choice and are
outside the scope of this file. The decoder plugins bundled with the player are
developed in their own repositories and state their own licences.

The bundled MP3 decoder does its decoding with
[nanomp3](https://crates.io/crates/nanomp3), which is offered under MIT or
Apache-2.0. It is compiled into the plugin's package, not into the player.

## Fonts

The player carries three font families, compiled into it: Sora, IBM Plex Sans
and IBM Plex Mono. All are under the SIL Open Font License 1.1, which allows a
font to be bundled with software under any licence, the fonts themselves
staying under the Open Font License. The files are unchanged from their
publishers, and are in `crates/ui-shell/ui/fonts` with the licence texts and
copyright notices, and a note of where each came from.

## Icons

The symbols the player shows are from Tabler Icons, the outline set, under
the MIT licence. Only the icons the player uses are carried, compiled into
it. The files are unchanged, and are in `crates/ui-shell/ui/icons` with the
licence text and a note of where they came from.

## The GPU interface

`wit/gpu.wit` is a reduced copy of the WebGPU interface proposed for WASI,
taken from <https://github.com/WebAssembly/wasi-webgpu>. The copy it is
generated from is kept unchanged in `wit/upstream/`, with upstream's licence
notice beside it: the W3C Community Contributor License Agreement, which
permits copying and derivative works. `wit/upstream/reduce.py` records the
revision and everything that is left out.
