//! The plugins found on disk, each either validated or failed with a reason.
//!
//! Packages are looked for in two directories: the one the player was
//! installed with (bundled plugins, read-only) and the user's own. Every
//! package found is listed. One that cannot be loaded stays in the list with
//! the reason, so that the listener can be told why a plugin is missing.
//!
//! Scanning reads files and is meant to run on a worker thread.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use crate::component::{ComponentError, check_component};
use crate::manifest::Manifest;
use crate::package::{Asset, PACKAGE_EXTENSION, PackageError, PackageLimits, read_package};

/// Where a package was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// Installed with the player.
    Bundled,
    /// Installed by the listener.
    Installed,
}

/// Why a package was not accepted.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Rejection {
    #[error("the package could not be opened: {0}")]
    Unreadable(String),
    #[error(transparent)]
    Package(#[from] PackageError),
    #[error(transparent)]
    Component(#[from] ComponentError),
}

/// A package that passed every static check. It has not been compiled.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedPlugin {
    pub manifest: Manifest,
    /// Size of the component in bytes.
    pub component_size: u64,
    pub assets: Vec<Asset>,
    pub presets: Vec<String>,
    pub license: Option<String>,
}

/// What became of a package.
#[derive(Debug, Clone, PartialEq)]
pub enum EntryState {
    Validated(Box<ValidatedPlugin>),
    Failed(Rejection),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub origin: Origin,
    pub state: EntryState,
}

/// Reads and checks the package at `path`. Returns the plugin and its
/// component, which is what gets compiled.
pub fn load_package(
    path: &Path,
    limits: &PackageLimits,
) -> Result<(ValidatedPlugin, Vec<u8>), Rejection> {
    let file = File::open(path).map_err(|error| Rejection::Unreadable(error.to_string()))?;
    let package = read_package(BufReader::new(file), limits)?;
    check_component(&package.manifest, &package.component)?;
    let plugin = ValidatedPlugin {
        manifest: package.manifest,
        component_size: package.component.len() as u64,
        assets: package.assets,
        presets: package.presets,
        license: package.license,
    };
    Ok((plugin, package.component))
}

/// The packages in the plugin directories.
#[derive(Debug)]
pub struct Catalog {
    bundled: Option<PathBuf>,
    installed: PathBuf,
    limits: PackageLimits,
    entries: Vec<Entry>,
}

impl Catalog {
    /// A catalog over the two plugin directories. It is empty until
    /// [`Catalog::rescan`] is called. Either directory may not exist.
    pub fn new(bundled: Option<PathBuf>, installed: PathBuf, limits: PackageLimits) -> Self {
        Self {
            bundled,
            installed,
            limits,
            entries: Vec::new(),
        }
    }

    /// The packages found by the last scan: bundled ones first, each group
    /// ordered by path.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Looks through both directories again and checks every package in them.
    pub fn rescan(&mut self) {
        let mut entries = Vec::new();
        let directories = self
            .bundled
            .iter()
            .map(|directory| (directory, Origin::Bundled))
            .chain([(&self.installed, Origin::Installed)]);
        for (directory, origin) in directories {
            for path in packages_in(directory) {
                let state = match load_package(&path, &self.limits) {
                    Ok((plugin, _component)) => EntryState::Validated(Box::new(plugin)),
                    Err(rejection) => EntryState::Failed(rejection),
                };
                entries.push(Entry {
                    path,
                    origin,
                    state,
                });
            }
        }
        self.entries = entries;
    }
}

/// The package files directly inside `directory`, ordered by path. A directory
/// that does not exist or cannot be read holds none.
fn packages_in(directory: &Path) -> Vec<PathBuf> {
    let Ok(listing) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut packages: Vec<PathBuf> = listing
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == PACKAGE_EXTENSION)
        })
        .filter(|path| path.is_file())
        .collect();
    packages.sort();
    packages
}

#[cfg(test)]
mod tests {
    use softaux_test_fixtures::Fixture;
    use tempfile::TempDir;

    use super::*;
    use crate::manifest::PluginKind;

    fn install(directory: &Path, name: &str, package: &[u8]) -> PathBuf {
        let path = directory.join(format!("{name}.{PACKAGE_EXTENSION}"));
        std::fs::write(&path, package).unwrap();
        path
    }

    fn scanned(bundled: Option<&TempDir>, installed: &TempDir) -> Catalog {
        let mut catalog = Catalog::new(
            bundled.map(|directory| directory.path().to_owned()),
            installed.path().to_owned(),
            PackageLimits::default(),
        );
        catalog.rescan();
        catalog
    }

    fn ids(catalog: &Catalog) -> Vec<(Origin, String)> {
        catalog
            .entries()
            .iter()
            .filter_map(|entry| match &entry.state {
                EntryState::Validated(plugin) => Some((entry.origin, plugin.manifest.id.clone())),
                EntryState::Failed(_) => None,
            })
            .collect()
    }

    // nornheim: SOFT-6/AC1
    #[test]
    fn package_in_the_user_directory_is_listed_as_installed() {
        let installed = TempDir::new().unwrap();
        install(installed.path(), "gain", Fixture::Gain.package());

        let catalog = scanned(None, &installed);

        assert_eq!(
            ids(&catalog),
            [(Origin::Installed, Fixture::Gain.id().to_owned())]
        );
    }

    // nornheim: SOFT-6/AC1
    #[test]
    fn package_in_the_bundled_directory_is_listed_as_bundled_before_installed_ones() {
        let bundled = TempDir::new().unwrap();
        let installed = TempDir::new().unwrap();
        install(bundled.path(), "pcm", Fixture::PcmDecoder.package());
        install(installed.path(), "gain", Fixture::Gain.package());

        let catalog = scanned(Some(&bundled), &installed);

        assert_eq!(
            ids(&catalog),
            [
                (Origin::Bundled, Fixture::PcmDecoder.id().to_owned()),
                (Origin::Installed, Fixture::Gain.id().to_owned()),
            ]
        );
    }

    // nornheim: SOFT-6
    #[test]
    fn validated_entry_carries_the_kind_from_the_manifest() {
        let installed = TempDir::new().unwrap();
        install(installed.path(), "tone", Fixture::ToneDecoder.package());

        let catalog = scanned(None, &installed);

        let EntryState::Validated(plugin) = &catalog.entries()[0].state else {
            panic!("the tone decoder fixture validates");
        };
        assert_eq!(plugin.manifest.kind, PluginKind::Decoder);
    }

    // nornheim: SOFT-63/AC9
    #[test]
    fn stretcher_package_is_listed_as_a_validated_stretcher() {
        let installed = TempDir::new().unwrap();
        install(installed.path(), "stretch", Fixture::Stretcher.package());

        let catalog = scanned(None, &installed);

        let EntryState::Validated(plugin) = &catalog.entries()[0].state else {
            panic!("the stretcher fixture validates");
        };
        assert_eq!(plugin.manifest.kind, PluginKind::Stretcher);
    }

    // nornheim: SOFT-6
    #[test]
    fn file_without_the_package_extension_is_not_listed() {
        let installed = TempDir::new().unwrap();
        std::fs::write(installed.path().join("notes.txt"), "not a plugin").unwrap();
        std::fs::write(installed.path().join("gain.zip"), Fixture::Gain.package()).unwrap();

        let catalog = scanned(None, &installed);

        assert_eq!(catalog.entries(), []);
    }

    // nornheim: SOFT-6/AC1
    #[test]
    fn package_dropped_in_after_a_scan_is_listed_by_the_next_scan() {
        let installed = TempDir::new().unwrap();
        let mut catalog = scanned(None, &installed);
        install(installed.path(), "gain", Fixture::Gain.package());

        catalog.rescan();

        assert_eq!(
            ids(&catalog),
            [(Origin::Installed, Fixture::Gain.id().to_owned())]
        );
    }

    // nornheim: SOFT-6
    #[test]
    fn package_removed_after_a_scan_is_gone_after_the_next_scan() {
        let installed = TempDir::new().unwrap();
        let path = install(installed.path(), "gain", Fixture::Gain.package());
        let mut catalog = scanned(None, &installed);
        std::fs::remove_file(path).unwrap();

        catalog.rescan();

        assert_eq!(catalog.entries(), []);
    }

    // nornheim: SOFT-6/AC9
    #[test]
    fn package_that_imports_outside_its_world_is_listed_as_failed_with_the_reason() {
        let installed = TempDir::new().unwrap();
        let path = install(installed.path(), "extra", Fixture::ExtraImport.package());

        let catalog = scanned(None, &installed);

        assert_eq!(
            catalog.entries(),
            [Entry {
                path,
                origin: Origin::Installed,
                state: EntryState::Failed(Rejection::Component(ComponentError::ForeignImports {
                    kind: PluginKind::Dsp,
                    imports: "wasi:clocks/monotonic-clock@0.2.0".into(),
                    hint: crate::component::WASI_HINT,
                })),
            }]
        );
    }

    // nornheim: SOFT-6/AC9
    #[test]
    fn file_that_is_not_an_archive_is_listed_as_failed() {
        let installed = TempDir::new().unwrap();
        install(
            installed.path(),
            "broken",
            b"not a zip archive, only some text here",
        );

        let catalog = scanned(None, &installed);

        assert!(matches!(
            catalog.entries()[0].state,
            EntryState::Failed(Rejection::Package(PackageError::NotAnArchive(_)))
        ));
    }

    // nornheim: SOFT-6
    #[test]
    fn directory_that_does_not_exist_holds_no_packages() {
        let installed = TempDir::new().unwrap();
        let mut catalog = Catalog::new(
            Some(installed.path().join("no-such-bundled")),
            installed.path().join("no-such-installed"),
            PackageLimits::default(),
        );

        catalog.rescan();

        assert_eq!(catalog.entries(), []);
    }

    // nornheim: SOFT-6/AC3
    #[test]
    fn rejection_message_names_the_offending_import() {
        let rejection = Rejection::Component(ComponentError::ForeignImports {
            kind: PluginKind::Dsp,
            imports: "vendor:thing/secret".into(),
            hint: "",
        });

        assert_eq!(
            rejection.to_string(),
            "the component imports what a dsp plugin may not use: vendor:thing/secret."
        );
    }
}
