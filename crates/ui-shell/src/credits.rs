//! The works the player contains that are not the project's own: the crates
//! it is built from, the fonts and the icons. The build script makes the
//! list from Cargo's dependency graph and `credits/works.toml`, so it is
//! the list of this build.

/// A work the player contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Work {
    pub name: &'static str,
    /// Empty for a work that has no version.
    pub version: &'static str,
    /// Those the work names as its authors. Many crates name none.
    pub authors: &'static [&'static str],
    /// Its licence as it states it: an SPDX expression.
    pub licence: &'static str,
    /// Its copyright line, for a work the list has one for.
    pub notice: &'static str,
}

/// A licence, its standard text, and the works under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Licence {
    /// The SPDX identifier, with its exception if it has one.
    pub id: &'static str,
    pub text: &'static str,
    /// The works under it, by their places in [`WORKS`]. A work offered
    /// under a choice of licences is under each the player has a text for.
    pub works: &'static [usize],
}

include!(concat!(env!("OUT_DIR"), "/credits.rs"));
