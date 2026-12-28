//! Windows: the per-user application-data directories.
//!
//! `APPDATA` is the roaming application-data folder, used for configuration
//! and data that belongs to the user. `LOCALAPPDATA` is the machine-local
//! folder, used for the compiled-plugin cache. The child folders keep those
//! kinds of files apart. When a variable is missing or relative, the usual
//! folder under `USERPROFILE` is used instead.

use std::path::PathBuf;

use super::{APP_DIR_NAME, AppDirectories, DirectoriesError, EnvLookup};

pub(super) fn resolve(env: EnvLookup<'_>) -> Result<AppDirectories, DirectoriesError> {
    let roaming = base_dir(env, "APPDATA", r"AppData\Roaming")?.join(APP_DIR_NAME);
    let local = base_dir(env, "LOCALAPPDATA", r"AppData\Local")?.join(APP_DIR_NAME);

    Ok(AppDirectories {
        config: roaming.join("config"),
        data: roaming.join("data"),
        cache: local.join("cache"),
    })
}

fn base_dir(
    env: EnvLookup<'_>,
    variable: &str,
    default_under_home: &str,
) -> Result<PathBuf, DirectoriesError> {
    absolute_path(env, variable)
        .or_else(|| absolute_path(env, "USERPROFILE").map(|home| home.join(default_under_home)))
        .ok_or(DirectoriesError::HomeNotSet)
}

fn absolute_path(env: EnvLookup<'_>, variable: &str) -> Option<PathBuf> {
    env(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::resolve;
    use crate::directories::{AppDirectories, DirectoriesError};

    fn resolve_with(variables: &[(&str, &str)]) -> Result<AppDirectories, DirectoriesError> {
        resolve(&|name| {
            variables
                .iter()
                .find(|(variable, _)| *variable == name)
                .map(|(_, value)| OsString::from(value))
        })
    }

    // nornheim: SOFT-152
    #[test]
    fn appdata_set_places_config_in_the_app_config_folder() {
        let dirs = resolve_with(&[
            ("APPDATA", r"C:\Users\Ada\AppData\Roaming"),
            ("LOCALAPPDATA", r"C:\Users\Ada\AppData\Local"),
        ])
        .unwrap();

        assert_eq!(
            dirs.config,
            PathBuf::from(r"C:\Users\Ada\AppData\Roaming\softaux-player\config")
        );
    }

    // nornheim: SOFT-152
    #[test]
    fn appdata_set_places_data_in_the_app_data_folder() {
        let dirs = resolve_with(&[
            ("APPDATA", r"C:\Users\Ada\AppData\Roaming"),
            ("LOCALAPPDATA", r"C:\Users\Ada\AppData\Local"),
        ])
        .unwrap();

        assert_eq!(
            dirs.data,
            PathBuf::from(r"C:\Users\Ada\AppData\Roaming\softaux-player\data")
        );
    }

    // nornheim: SOFT-152
    #[test]
    fn localappdata_set_places_cache_in_the_app_cache_folder() {
        let dirs = resolve_with(&[
            ("APPDATA", r"C:\Users\Ada\AppData\Roaming"),
            ("LOCALAPPDATA", r"C:\Users\Ada\AppData\Local"),
        ])
        .unwrap();

        assert_eq!(
            dirs.cache,
            PathBuf::from(r"C:\Users\Ada\AppData\Local\softaux-player\cache")
        );
    }

    // nornheim: SOFT-152
    #[test]
    fn userprofile_set_supplies_the_default_appdata_directories() {
        let dirs = resolve_with(&[("USERPROFILE", r"C:\Users\Ada")]).unwrap();

        assert_eq!(
            dirs,
            AppDirectories {
                config: PathBuf::from(r"C:\Users\Ada\AppData\Roaming\softaux-player\config"),
                data: PathBuf::from(r"C:\Users\Ada\AppData\Roaming\softaux-player\data"),
                cache: PathBuf::from(r"C:\Users\Ada\AppData\Local\softaux-player\cache"),
            }
        );
    }

    // nornheim: SOFT-152
    #[test]
    fn relative_appdata_variables_use_the_userprofile_defaults() {
        let dirs = resolve_with(&[
            ("APPDATA", r"relative\roaming"),
            ("LOCALAPPDATA", r"relative\local"),
            ("USERPROFILE", r"C:\Users\Ada"),
        ])
        .unwrap();

        assert_eq!(
            dirs,
            AppDirectories {
                config: PathBuf::from(r"C:\Users\Ada\AppData\Roaming\softaux-player\config"),
                data: PathBuf::from(r"C:\Users\Ada\AppData\Roaming\softaux-player\data"),
                cache: PathBuf::from(r"C:\Users\Ada\AppData\Local\softaux-player\cache"),
            }
        );
    }

    // nornheim: SOFT-152
    #[test]
    fn appdata_and_userprofile_unset_returns_home_not_set() {
        let result = resolve_with(&[("LOCALAPPDATA", r"C:\Users\Ada\AppData\Local")]);

        assert_eq!(result, Err(DirectoriesError::HomeNotSet));
    }

    // nornheim: SOFT-152
    #[test]
    fn localappdata_and_userprofile_unset_returns_home_not_set() {
        let result = resolve_with(&[("APPDATA", r"C:\Users\Ada\AppData\Roaming")]);

        assert_eq!(result, Err(DirectoriesError::HomeNotSet));
    }
}
