//! Linux: the XDG Base Directory Specification.
//!
//! Each base directory comes from its `XDG_*_HOME` variable when that holds an
//! absolute path. The specification says a relative path is invalid and must be
//! ignored, in which case the default under the home directory is used.

use std::path::PathBuf;

use super::{APP_DIR_NAME, AppDirectories, DirectoriesError, EnvLookup};

pub(super) fn resolve(env: EnvLookup<'_>) -> Result<AppDirectories, DirectoriesError> {
    Ok(AppDirectories {
        config: base_dir(env, "XDG_CONFIG_HOME", ".config")?.join(APP_DIR_NAME),
        data: base_dir(env, "XDG_DATA_HOME", ".local/share")?.join(APP_DIR_NAME),
        cache: base_dir(env, "XDG_CACHE_HOME", ".cache")?.join(APP_DIR_NAME),
    })
}

fn base_dir(
    env: EnvLookup<'_>,
    variable: &str,
    default_under_home: &str,
) -> Result<PathBuf, DirectoriesError> {
    match absolute_path(env, variable) {
        Some(dir) => Ok(dir),
        None => absolute_path(env, "HOME")
            .map(|home| home.join(default_under_home))
            .ok_or(DirectoriesError::HomeNotSet),
    }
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

    // nornheim: SOFT-1
    #[test]
    fn xdg_config_home_set_places_config_in_app_folder_under_it() {
        let dirs = resolve_with(&[("HOME", "/home/ada"), ("XDG_CONFIG_HOME", "/cfg")]).unwrap();

        assert_eq!(dirs.config, PathBuf::from("/cfg/softaux-player"));
    }

    // nornheim: SOFT-1
    #[test]
    fn xdg_config_home_unset_places_config_under_home_dot_config() {
        let dirs = resolve_with(&[("HOME", "/home/ada")]).unwrap();

        assert_eq!(
            dirs.config,
            PathBuf::from("/home/ada/.config/softaux-player")
        );
    }

    // nornheim: SOFT-1
    #[test]
    fn relative_xdg_config_home_places_config_under_home_dot_config() {
        let dirs = resolve_with(&[("HOME", "/home/ada"), ("XDG_CONFIG_HOME", "cfg")]).unwrap();

        assert_eq!(
            dirs.config,
            PathBuf::from("/home/ada/.config/softaux-player")
        );
    }

    // nornheim: SOFT-1
    #[test]
    fn xdg_data_home_set_places_data_in_app_folder_under_it() {
        let dirs = resolve_with(&[("HOME", "/home/ada"), ("XDG_DATA_HOME", "/data")]).unwrap();

        assert_eq!(dirs.data, PathBuf::from("/data/softaux-player"));
    }

    // nornheim: SOFT-1
    #[test]
    fn xdg_data_home_unset_places_data_under_home_dot_local_share() {
        let dirs = resolve_with(&[("HOME", "/home/ada")]).unwrap();

        assert_eq!(
            dirs.data,
            PathBuf::from("/home/ada/.local/share/softaux-player")
        );
    }

    // nornheim: SOFT-1
    #[test]
    fn xdg_cache_home_set_places_cache_in_app_folder_under_it() {
        let dirs = resolve_with(&[("HOME", "/home/ada"), ("XDG_CACHE_HOME", "/cache")]).unwrap();

        assert_eq!(dirs.cache, PathBuf::from("/cache/softaux-player"));
    }

    // nornheim: SOFT-1
    #[test]
    fn xdg_cache_home_unset_places_cache_under_home_dot_cache() {
        let dirs = resolve_with(&[("HOME", "/home/ada")]).unwrap();

        assert_eq!(dirs.cache, PathBuf::from("/home/ada/.cache/softaux-player"));
    }

    // nornheim: SOFT-1
    #[test]
    fn home_unset_with_an_xdg_variable_unset_returns_home_not_set() {
        let result = resolve_with(&[("XDG_CONFIG_HOME", "/cfg"), ("XDG_DATA_HOME", "/data")]);

        assert_eq!(result, Err(DirectoriesError::HomeNotSet));
    }

    // nornheim: SOFT-1
    #[test]
    fn home_unset_with_all_xdg_variables_set_resolves_from_the_xdg_variables() {
        let result = resolve_with(&[
            ("XDG_CONFIG_HOME", "/cfg"),
            ("XDG_DATA_HOME", "/data"),
            ("XDG_CACHE_HOME", "/cache"),
        ]);

        assert_eq!(
            result,
            Ok(AppDirectories {
                config: PathBuf::from("/cfg/softaux-player"),
                data: PathBuf::from("/data/softaux-player"),
                cache: PathBuf::from("/cache/softaux-player"),
            })
        );
    }
}
