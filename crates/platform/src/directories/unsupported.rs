//! Placeholder for operating systems whose directories are not implemented yet.

use super::{AppDirectories, DirectoriesError, EnvLookup};

pub(super) fn resolve(_env: EnvLookup<'_>) -> Result<AppDirectories, DirectoriesError> {
    Err(DirectoriesError::UnsupportedPlatform)
}
