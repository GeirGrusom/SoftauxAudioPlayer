//! Where music comes from. The library's catalogue (its scan, its database,
//! its views and search) is built against [`Source`] and not against the
//! file system, so that a library that is somewhere else can be added later
//! without the catalogue being built again.
//!
//! Design: "Indexed Library Design" in Nornheim Architect, under "Sources".
//!
//! There is one source, the [`local`] one. The contract reaches as far as
//! the catalogue needs and no further: opening an item for playback is not
//! part of it yet, and a track outside the Library is still a file's path.
//!
//! Ids and stamps are bytes that mean something to their source only. The
//! Library keeps them, gives them back, and compares them for being the
//! same. It never takes one for a path: the local source is the only code
//! that turns an id into a file, and it is the player's own.

pub mod local;

use std::sync::Arc;

use crate::tags::RawMetadata;

/// What an item was like when it was listed. An item that has changed
/// since has another stamp, and what was read of it no longer holds.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Stamp(pub Vec<u8>);

/// Something a source can list: a folder, for the local source.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContainerId(pub Vec<u8>);

/// An item of a source, by the container it is in and its id there. This is
/// what the database finds a file by.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ItemKey {
    /// The [`Source::name`] of the source the item is from.
    pub source: String,
    pub container: ContainerId,
    /// The item's id in its container.
    pub item: Vec<u8>,
}

/// An item as a list gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedItem {
    /// Its id in the container that was listed.
    pub item: Vec<u8>,
    pub stamp: Stamp,
}

/// Where a list goes on from, for a container given in several pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor(pub Vec<u8>);

/// A page of what is directly in a container.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listed {
    pub items: Vec<ListedItem>,
    /// The containers in it, to be listed in their turn. A source may give
    /// the same container in more than one place; whoever walks a source
    /// lists each one once.
    pub containers: Vec<ContainerId>,
    /// Set when there is more: the same container is to be listed again
    /// with this.
    pub more: Option<Cursor>,
}

/// What a source says of its own accord about the roots it was asked to
/// watch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hint {
    /// Something under this root may have changed. It says no more than
    /// that, and is not to be trusted for more: whoever is told looks.
    Changed(ContainerId),
    /// Changes under this root are told of from now on.
    Watched(ContainerId),
    /// Changes under this root, or under part of it, are not told of, and
    /// why. What changes there is found when the root is next looked
    /// through.
    Unwatched { root: ContainerId, reason: String },
}

pub type Hints = Arc<dyn Fn(Hint) + Send + Sync>;

/// A source of music.
pub trait Source: Send + Sync {
    /// What the source is called in the database. It does not change for as
    /// long as what the source has stored is to be found again.
    fn name(&self) -> &str;

    /// What is directly in a container: the first page, or the one `from`
    /// a cursor an earlier page gave. An error is a container that could
    /// not be read, which is not a container with nothing in it: what was
    /// known of its contents is then kept.
    fn list(&self, container: &ContainerId, from: Option<&Cursor>) -> Result<Listed, String>;

    /// An item's tags and what else is known of it, for one of its pieces
    /// (0 for an item that is one piece). An error is the reason there are
    /// none, and is kept in their place.
    fn describe(&self, item: &ItemKey, subsong: u32) -> Result<RawMetadata, String>;

    /// Watches these roots, and no others, for changes, and tells of them
    /// through `hints`, on a thread of the source's own. For each root it
    /// says whether it is watched. A source that cannot tell when
    /// something changes says nothing, and its roots are kept right by
    /// being looked through.
    fn watch(&self, roots: &[ContainerId], hints: Hints) {
        let _ = (roots, hints);
    }
}
