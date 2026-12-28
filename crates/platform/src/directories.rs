//! Where the player keeps its files.

use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as os;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows as os;

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
mod unsupported;
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
use unsupported as os;

/// The folder name the player uses inside each of the user's base directories.
pub const APP_DIR_NAME: &str = "softaux-player";

/// The player's per-user directories. They are not created by resolving them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirectories {
    /// Settings, the saved queue and plugin configuration.
    pub config: PathBuf,
    /// Installed plugins and the player's own playlists.
    pub data: PathBuf,
    /// Compiled plugin code. Safe to delete at any time.
    pub cache: PathBuf,
}

/// Why the per-user directories could not be determined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoriesError {
    /// A base directory had to be derived from the home directory, which is not set.
    HomeNotSet,
    /// This operating system has no implementation yet.
    UnsupportedPlatform,
}

impl fmt::Display for DirectoriesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HomeNotSet => f.write_str("the home directory is not set"),
            Self::UnsupportedPlatform => {
                f.write_str("per-user directories are not implemented for this platform")
            }
        }
    }
}

impl Error for DirectoriesError {}

impl AppDirectories {
    /// Resolves the directories for the user running the process.
    pub fn for_current_user() -> Result<Self, DirectoriesError> {
        os::resolve(&|name| std::env::var_os(name))
    }
}

/// Looks up an environment variable by name.
type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<OsString>;
