//! Reading a plugin package: a zip archive with a fixed layout.
//!
//! | Entry | Required | Content |
//! | --- | --- | --- |
//! | `manifest.toml` | Yes | Identity, kind, interface version, limits, parameters |
//! | `plugin.wasm` | Yes | The WebAssembly component |
//! | `presets/` | No | Named parameter sets |
//! | `assets/` | No | Read-only data the plugin can request by name |
//! | `LICENSE` | No | The plugin's own licence, shown in the plugin details view |
//! | `CREDITS.toml` | No | The works of others the plugin contains |
//!
//! A package is untrusted input. Sizes are checked against limits before an
//! entry is decompressed and again while it is, so an archive that understates
//! its sizes cannot make the host read more than the limit allows. Nothing in
//! a package is executed here.

use std::io::{Read, Seek, SeekFrom};

use zip::ZipArchive;

use crate::credits::{self, CREDITS, CreditsError, Work};
use crate::manifest::{Manifest, ManifestError};

/// The file name extension of a plugin package.
pub const PACKAGE_EXTENSION: &str = "softaux-plugin";

const MANIFEST: &str = "manifest.toml";
const COMPONENT: &str = "plugin.wasm";
const LICENSE: &str = "LICENSE";
const PRESETS: &str = "presets/";
const ASSETS: &str = "assets/";

/// Size limits applied to a package, in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageLimits {
    /// The package file itself.
    pub package: u64,
    pub manifest: u64,
    pub component: u64,
    /// One entry under `assets/`.
    pub asset: u64,
    /// All entries under `assets/` together.
    pub assets_total: u64,
    /// One entry under `presets/`.
    pub preset: u64,
    pub license: u64,
    pub credits: u64,
    /// Number of entries in the archive.
    pub entries: usize,
}

impl Default for PackageLimits {
    fn default() -> Self {
        const MIB: u64 = 1024 * 1024;
        Self {
            package: 512 * MIB,
            manifest: 256 * 1024,
            component: 64 * MIB,
            asset: 256 * MIB,
            assets_total: 512 * MIB,
            preset: 64 * 1024,
            license: MIB,
            credits: MIB,
            entries: 4096,
        }
    }
}

/// An entry under `assets/`, by the name a plugin asks for it with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub size: u64,
}

/// The contents of a package, with the manifest validated.
#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    pub manifest: Manifest,
    pub component: Vec<u8>,
    /// What is under `assets/`. The data is read when a plugin asks for it.
    pub assets: Vec<Asset>,
    /// Names of the entries under `presets/`.
    pub presets: Vec<String>,
    /// The plugin's own licence: the text of `LICENSE`.
    pub license: Option<String>,
    /// The works of others it contains: what `CREDITS.toml` lists.
    pub works: Vec<Work>,
}

/// Why a package could not be read.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PackageError {
    #[error("the file is not a plugin package: {0}")]
    NotAnArchive(String),
    #[error("{what} is {size} bytes; the limit is {limit} bytes")]
    TooLarge { what: String, size: u64, limit: u64 },
    #[error("the package has {count} entries; the limit is {limit}")]
    TooManyEntries { count: usize, limit: usize },
    #[error("the package has no {0}")]
    MissingEntry(&'static str),
    #[error("the package holds \"{0}\", which does not belong in a plugin package")]
    UnexpectedEntry(String),
    #[error("the package holds an entry with the unsafe name \"{0}\"")]
    UnsafeEntryName(String),
    #[error("{0} is not UTF-8 text")]
    NotText(&'static str),
    #[error("reading the package failed: {0}")]
    Read(String),
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error(transparent)]
    Credits(#[from] CreditsError),
}

fn too_large(what: &str, size: u64, limit: u64) -> PackageError {
    PackageError::TooLarge {
        what: what.to_owned(),
        size,
        limit,
    }
}

/// Reads one entry in full, refusing it once it is known to exceed `limit`.
fn read_entry(
    mut entry: impl Read,
    declared: u64,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>, PackageError> {
    if declared > limit {
        return Err(too_large(name, declared, limit));
    }
    let mut bytes = Vec::new();
    // One byte more than the limit is enough to know the entry is too large,
    // whatever size the archive claimed for it.
    entry
        .by_ref()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| PackageError::Read(error.to_string()))?;
    if bytes.len() as u64 > limit {
        return Err(too_large(name, bytes.len() as u64, limit));
    }
    Ok(bytes)
}

fn text(bytes: Vec<u8>, what: &'static str) -> Result<String, PackageError> {
    String::from_utf8(bytes).map_err(|_| PackageError::NotText(what))
}

/// Reads and checks a package. The component is returned as stored; whether
/// it fits the manifest is checked by [`crate::component::check_component`].
pub fn read_package(
    mut reader: impl Read + Seek,
    limits: &PackageLimits,
) -> Result<Package, PackageError> {
    let size = reader
        .seek(SeekFrom::End(0))
        .map_err(|error| PackageError::Read(error.to_string()))?;
    if size > limits.package {
        return Err(too_large("the package", size, limits.package));
    }

    let mut archive =
        ZipArchive::new(reader).map_err(|error| PackageError::NotAnArchive(error.to_string()))?;
    if archive.len() > limits.entries {
        return Err(PackageError::TooManyEntries {
            count: archive.len(),
            limit: limits.entries,
        });
    }

    let mut manifest = None;
    let mut component = None;
    let mut license = None;
    let mut works = Vec::new();
    let mut assets = Vec::new();
    let mut presets = Vec::new();
    let mut assets_total = 0u64;

    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|error| PackageError::Read(error.to_string()))?;
        let name = entry
            .name()
            .map_err(|error| PackageError::Read(error.to_string()))?
            .into_owned();
        if name.starts_with('/') || name.contains('\\') || name.split('/').any(|part| part == "..")
        {
            return Err(PackageError::UnsafeEntryName(name));
        }
        if entry.is_dir() {
            if name == PRESETS
                || name == ASSETS
                || name.starts_with(ASSETS)
                || name.starts_with(PRESETS)
            {
                continue;
            }
            return Err(PackageError::UnexpectedEntry(name));
        }
        let declared = entry.size();

        if name == MANIFEST {
            manifest = Some(text(
                read_entry(entry, declared, MANIFEST, limits.manifest)?,
                MANIFEST,
            )?);
        } else if name == COMPONENT {
            component = Some(read_entry(entry, declared, COMPONENT, limits.component)?);
        } else if name == LICENSE {
            license = Some(text(
                read_entry(entry, declared, LICENSE, limits.license)?,
                LICENSE,
            )?);
        } else if name == CREDITS {
            works = credits::parse(&text(
                read_entry(entry, declared, CREDITS, limits.credits)?,
                CREDITS,
            )?)?;
        } else if let Some(preset) = name.strip_prefix(PRESETS) {
            if declared > limits.preset {
                return Err(too_large(&name, declared, limits.preset));
            }
            presets.push(preset.to_owned());
        } else if let Some(asset) = name.strip_prefix(ASSETS) {
            if declared > limits.asset {
                return Err(too_large(&name, declared, limits.asset));
            }
            assets_total += declared;
            if assets_total > limits.assets_total {
                return Err(too_large(
                    "the assets together",
                    assets_total,
                    limits.assets_total,
                ));
            }
            assets.push(Asset {
                name: asset.to_owned(),
                size: declared,
            });
        } else {
            return Err(PackageError::UnexpectedEntry(name));
        }
    }

    let manifest = Manifest::parse(&manifest.ok_or(PackageError::MissingEntry(MANIFEST))?)?;
    let component = component.ok_or(PackageError::MissingEntry(COMPONENT))?;
    Ok(Package {
        manifest,
        component,
        assets,
        presets,
        license,
        works,
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use softaux_test_fixtures::Fixture;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(contents).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn read(bytes: &[u8]) -> Result<Package, PackageError> {
        read_package(Cursor::new(bytes), &PackageLimits::default())
    }

    fn gain_with(extra: &[(&str, &[u8])]) -> Vec<u8> {
        let mut entries = vec![
            ("manifest.toml", Fixture::Gain.manifest().as_bytes()),
            ("plugin.wasm", Fixture::Gain.component()),
        ];
        entries.extend_from_slice(extra);
        archive(&entries)
    }

    // nornheim: SOFT-6
    #[test]
    fn fixture_package_reads_with_the_id_in_its_manifest() {
        let package = read(Fixture::Gain.package()).unwrap();

        assert_eq!(package.manifest.id, Fixture::Gain.id());
    }

    // nornheim: SOFT-6
    #[test]
    fn component_of_a_package_is_returned_as_stored() {
        let package = read(Fixture::Gain.package()).unwrap();

        assert_eq!(package.component, Fixture::Gain.component());
    }

    // nornheim: SOFT-6
    #[test]
    fn archive_without_a_component_is_rejected_naming_the_entry() {
        let bytes = archive(&[("manifest.toml", Fixture::Gain.manifest().as_bytes())]);

        assert_eq!(read(&bytes), Err(PackageError::MissingEntry("plugin.wasm")));
    }

    // nornheim: SOFT-6
    #[test]
    fn archive_without_a_manifest_is_rejected_naming_the_entry() {
        let bytes = archive(&[("plugin.wasm", Fixture::Gain.component())]);

        assert_eq!(
            read(&bytes),
            Err(PackageError::MissingEntry("manifest.toml"))
        );
    }

    // nornheim: SOFT-6
    #[test]
    fn entry_that_does_not_belong_is_rejected_naming_it() {
        let bytes = gain_with(&[("install.sh", b"#!/bin/sh")]);

        assert_eq!(
            read(&bytes),
            Err(PackageError::UnexpectedEntry("install.sh".into()))
        );
    }

    // nornheim: SOFT-6
    #[test]
    fn entry_name_that_climbs_out_of_the_package_is_rejected_naming_it() {
        let bytes = gain_with(&[("assets/../../evil", b"x")]);

        assert_eq!(
            read(&bytes),
            Err(PackageError::UnsafeEntryName("assets/../../evil".into()))
        );
    }

    // nornheim: SOFT-6
    #[test]
    fn assets_are_listed_by_name_and_size() {
        let bytes = gain_with(&[("assets/impulse.bin", &[0; 10])]);

        assert_eq!(
            read(&bytes).unwrap().assets,
            [Asset {
                name: "impulse.bin".into(),
                size: 10
            }]
        );
    }

    // nornheim: SOFT-6
    #[test]
    fn presets_are_listed_by_name() {
        let bytes = gain_with(&[("presets/loud.toml", b"gain = 2.0")]);

        assert_eq!(read(&bytes).unwrap().presets, ["loud.toml"]);
    }

    // nornheim: SOFT-6
    #[test]
    fn license_text_is_returned() {
        let bytes = gain_with(&[("LICENSE", b"Do as you like.")]);

        assert_eq!(
            read(&bytes).unwrap().license.as_deref(),
            Some("Do as you like.")
        );
    }

    const ONE_WORK: &[u8] = b"[[work]]\nname = \"opuscule\"\nlicence = \"MPL-2.0\"";

    // nornheim: SOFT-148/AC5
    #[test]
    fn works_of_the_credits_file_are_returned() {
        let bytes = gain_with(&[("CREDITS.toml", ONE_WORK)]);

        assert_eq!(
            read(&bytes).unwrap().works,
            [Work {
                name: "opuscule".into(),
                licence: "MPL-2.0".into(),
                ..Work::default()
            }]
        );
    }

    // nornheim: SOFT-148/AC6
    #[test]
    fn package_without_a_credits_file_has_no_works() {
        assert_eq!(read(Fixture::Gain.package()).unwrap().works, []);
    }

    // nornheim: SOFT-148/AC7
    #[test]
    fn package_with_a_licence_and_credits_gives_the_licence_and_the_works() {
        let bytes = gain_with(&[("LICENSE", b"Do as you like."), ("CREDITS.toml", ONE_WORK)]);

        let package = read(&bytes).unwrap();

        assert_eq!(
            (
                package.license.as_deref(),
                package
                    .works
                    .iter()
                    .map(|work| work.name.as_str())
                    .collect::<Vec<_>>()
            ),
            (Some("Do as you like."), vec!["opuscule"])
        );
    }

    // nornheim: SOFT-148/AC8
    #[test]
    fn credits_file_over_its_limit_is_rejected_naming_the_file_size_and_limit() {
        let limits = PackageLimits {
            credits: 16,
            ..PackageLimits::default()
        };
        let bytes = gain_with(&[("CREDITS.toml", ONE_WORK)]);

        assert_eq!(
            read_package(Cursor::new(bytes), &limits),
            Err(PackageError::TooLarge {
                what: "CREDITS.toml".into(),
                size: ONE_WORK.len() as u64,
                limit: 16,
            })
        );
    }

    // nornheim: SOFT-148/AC8
    #[test]
    fn credits_file_that_is_not_valid_is_rejected_with_the_credits_error() {
        let bytes = gain_with(&[("CREDITS.toml", b"[[work]]\nname = \"opuscule\"")]);

        assert!(
            matches!(
                read(&bytes),
                Err(PackageError::Credits(CreditsError::Syntax(ref message))) if message.contains("licence")
            ),
            "{:?}",
            read(&bytes)
        );
    }

    // nornheim: SOFT-6/AC8
    #[test]
    fn manifest_over_its_limit_is_rejected_naming_size_and_limit() {
        let limits = PackageLimits {
            manifest: 16,
            ..PackageLimits::default()
        };

        let result = read_package(Cursor::new(Fixture::Gain.package()), &limits);

        assert_eq!(
            result,
            Err(PackageError::TooLarge {
                what: "manifest.toml".into(),
                size: Fixture::Gain.manifest().len() as u64,
                limit: 16,
            })
        );
    }

    // nornheim: SOFT-6/AC8
    #[test]
    fn component_over_its_limit_is_rejected_naming_size_and_limit() {
        let limits = PackageLimits {
            component: 1000,
            ..PackageLimits::default()
        };

        let result = read_package(Cursor::new(Fixture::Gain.package()), &limits);

        assert_eq!(
            result,
            Err(PackageError::TooLarge {
                what: "plugin.wasm".into(),
                size: Fixture::Gain.component().len() as u64,
                limit: 1000,
            })
        );
    }

    // nornheim: SOFT-6/AC8
    #[test]
    fn assets_over_their_total_limit_are_rejected_naming_the_total() {
        let limits = PackageLimits {
            assets_total: 15,
            ..PackageLimits::default()
        };
        let bytes = gain_with(&[("assets/a", &[0; 10]), ("assets/b", &[0; 10])]);

        assert_eq!(
            read_package(Cursor::new(bytes), &limits),
            Err(PackageError::TooLarge {
                what: "the assets together".into(),
                size: 20,
                limit: 15,
            })
        );
    }

    // nornheim: SOFT-6/AC8
    #[test]
    fn package_file_over_its_limit_is_rejected_naming_size_and_limit() {
        let limits = PackageLimits {
            package: 100,
            ..PackageLimits::default()
        };

        let result = read_package(Cursor::new(Fixture::Gain.package()), &limits);

        assert_eq!(
            result,
            Err(PackageError::TooLarge {
                what: "the package".into(),
                size: Fixture::Gain.package().len() as u64,
                limit: 100,
            })
        );
    }

    // nornheim: SOFT-6
    #[test]
    fn archive_with_more_entries_than_the_limit_is_rejected_naming_both() {
        let limits = PackageLimits {
            entries: 2,
            ..PackageLimits::default()
        };
        let bytes = gain_with(&[("LICENSE", b"x")]);

        assert_eq!(
            read_package(Cursor::new(bytes), &limits),
            Err(PackageError::TooManyEntries { count: 3, limit: 2 })
        );
    }

    // nornheim: SOFT-6
    #[test]
    fn bytes_that_are_not_a_zip_archive_are_rejected_as_not_an_archive() {
        let result = read(b"this is not a zip archive at all, just text");

        assert!(matches!(result, Err(PackageError::NotAnArchive(_))));
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn invalid_manifest_is_rejected_with_the_manifest_error() {
        let bytes = archive(&[
            ("manifest.toml", b"[plugin]\nid = \"x\""),
            ("plugin.wasm", Fixture::Gain.component()),
        ]);

        assert!(matches!(
            read(&bytes),
            Err(PackageError::Manifest(ManifestError::Syntax(_)))
        ));
    }
}
