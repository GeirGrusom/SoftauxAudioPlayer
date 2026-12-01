//! Where an installed player keeps the plugins that came with it.
//!
//! An installation is a tree under a prefix, whatever the prefix is: `/usr`,
//! `/opt/softaux`, `/app`, or a folder an archive was unpacked into. The
//! executable is in `bin`, and the bundled plugins are found from where the
//! executable is, so the tree can be moved.

use std::path::{Path, PathBuf};

/// The directory of bundled plugins, under the prefix. Each plugin package
/// in it may have its native code beside it, in a file named as the package
/// with [`crate::compile::PRECOMPILED_EXTENSION`] added.
pub const BUNDLED_PLUGINS: &str = "share/softaux-audio-player/plugins";

/// The directory the executable is in, under the prefix.
pub const BINARIES: &str = "bin";

/// The bundled-plugins directory of the installation `executable` is part
/// of: the executable is in `bin` under the prefix.
pub fn bundled_plugins_for(executable: &Path) -> Option<PathBuf> {
    let prefix = executable.parent()?.parent()?;
    Some(prefix.join(BUNDLED_PLUGINS))
}

#[cfg(test)]
mod tests {
    use super::*;

    // nornheim: SOFT-36
    #[test]
    fn bundled_plugins_of_an_executable_in_bin_are_under_share_of_the_same_prefix() {
        assert_eq!(
            bundled_plugins_for(Path::new("/opt/softaux/bin/softaux-player")),
            Some(PathBuf::from(
                "/opt/softaux/share/softaux-audio-player/plugins"
            ))
        );
    }
}
