# Credits

What the build makes the player's credits from.

- `licences/` holds one standard text for each licence, named by its SPDX
  identifier. `exceptions/` holds the texts of exceptions, for a licence
  written as `Apache-2.0 WITH LLVM-exception`. The texts are from the SPDX
  licence list (https://github.com/spdx/license-list-data, `text/`),
  unchanged. GPL-3.0-only is not here: its text is `LICENSE` at the top of
  the repository.
- `works.toml` names what the player carries that is not a crate: the fonts
  and the icons.

The crates come from Cargo's dependency graph, read by `../build.rs`. A crate
is listed under each licence of its expression that has a text here. The
build fails when a crate has no licence with a text. Before adding a text,
see `LICENSING.md`: the licence must be one the player may be combined with.
