//! Builds the install tree of the player: what a Linux package of any
//! format carries.
//!
//! ```text
//! <prefix>/bin/softaux-player
//! <prefix>/share/softaux-audio-player/plugins/<name>.softaux-plugin
//! <prefix>/share/softaux-audio-player/plugins/<name>.softaux-plugin.cwasm
//! <prefix>/share/applications/softaux-player.desktop
//! <prefix>/share/icons/hicolor/scalable/apps/softaux-player.svg
//! ```
//!
//! The bundled plugins are built in their own projects and come here as
//! package files. Each is checked as the player checks it, copied in, and
//! compiled to native code for the architecture the tree is for, so that
//! the player does not compile it on a listener's machine. Everything in
//! the plugins directory is installed read-only.
//!
//! The player finds the plugins from where its executable is
//! ([`softaux_plugin_host::layout`]), so the tree works under any prefix.

#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use softaux_platform::desktop_entry::{self, APP_ID, APP_TITLE};
use softaux_plugin_host::catalog::load_package;
use softaux_plugin_host::compile::{PRECOMPILED_EXTENSION, precompile};
use softaux_plugin_host::engine;
use softaux_plugin_host::layout::{BINARIES, BUNDLED_PLUGINS};
use softaux_plugin_host::manifest::PluginKind;
use softaux_plugin_host::package::{PACKAGE_EXTENSION, PackageLimits};

/// The name of the player's executable in the tree.
pub const EXECUTABLE: &str = "softaux-player";

/// The processor architecture a tree is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Arm64,
}

impl Arch {
    /// The architecture by the name it is given on the command line.
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "x86_64" | "x86-64" | "amd64" => Some(Self::X86_64),
            "aarch64" | "arm64" => Some(Self::Arm64),
            _ => None,
        }
    }

    /// The architecture this program was built for, when it is one a tree
    /// can be for.
    pub fn of_host() -> Option<Self> {
        Self::named(std::env::consts::ARCH)
    }

    /// The target the plugins' native code is compiled for.
    pub fn triple(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64-unknown-linux-gnu",
            Self::Arm64 => "aarch64-unknown-linux-gnu",
        }
    }
}

/// What a tree is built from.
#[derive(Debug, Clone)]
pub struct Stage {
    /// The directory the tree is built in. It is created.
    pub prefix: PathBuf,
    /// The player's executable, built for `arch`.
    pub executable: PathBuf,
    pub arch: Arch,
    /// The plugin packages to bundle.
    pub plugins: Vec<PathBuf>,
    /// The icon, as an SVG file.
    pub icon: PathBuf,
}

/// A plugin as it was put in the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedPlugin {
    pub id: String,
    pub package: PathBuf,
    /// The native code beside it.
    pub precompiled: PathBuf,
}

/// The tree that was built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub executable: PathBuf,
    pub plugins: Vec<StagedPlugin>,
    pub desktop_entry: PathBuf,
    pub icon: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum StageError {
    #[error("{path}: {error}")]
    File { path: PathBuf, error: io::Error },
    #[error("{package} is not a plugin the player would load: {reason}")]
    Rejected { package: PathBuf, reason: String },
    #[error("{package} is not named as a plugin package (.{PACKAGE_EXTENSION})")]
    NotAPackage { package: PathBuf },
    #[error("two of the plugins have the id {id}")]
    Duplicate { id: String },
    #[error("{package} could not be compiled for {triple}: {reason}")]
    Compile {
        package: PathBuf,
        triple: &'static str,
        reason: String,
    },
}

fn at(path: &Path) -> impl FnOnce(io::Error) -> StageError + '_ {
    move |error| StageError::File {
        path: path.to_owned(),
        error,
    }
}

fn set_mode(path: &Path, mode: u32) -> Result<(), StageError> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(at(path))
}

/// Writes a file that may be there already, read-only, from an earlier run.
fn write(path: &Path, contents: &[u8], mode: u32) -> Result<(), StageError> {
    if path.exists() {
        fs::remove_file(path).map_err(at(path))?;
    }
    fs::write(path, contents).map_err(at(path))?;
    set_mode(path, mode)
}

/// Builds the tree. A plugin the player would not load, or that cannot be
/// compiled, stops the build: a package must not carry it.
pub fn stage(stage: &Stage) -> Result<Staged, StageError> {
    let binaries = stage.prefix.join(BINARIES);
    let plugins = stage.prefix.join(BUNDLED_PLUGINS);
    let applications = stage.prefix.join("share/applications");
    let icons = stage.prefix.join("share/icons/hicolor/scalable/apps");
    // The plugins directory may be read-only from an earlier run.
    if plugins.is_dir() {
        set_mode(&plugins, 0o755)?;
    }
    for directory in [&binaries, &plugins, &applications, &icons] {
        fs::create_dir_all(directory).map_err(at(directory))?;
    }

    let executable = binaries.join(EXECUTABLE);
    let code = fs::read(&stage.executable).map_err(at(&stage.executable))?;
    write(&executable, &code, 0o755)?;

    let compiler =
        engine::for_target(stage.arch.triple()).map_err(|error| StageError::Compile {
            package: PathBuf::new(),
            triple: stage.arch.triple(),
            reason: format!("{error:#}"),
        })?;
    let limits = PackageLimits::default();
    let mut staged = Vec::new();
    let mut mime_types = Vec::new();
    for package in &stage.plugins {
        let named_as_package = package
            .extension()
            .is_some_and(|extension| extension == PACKAGE_EXTENSION);
        let Some(name) = package.file_name().filter(|_| named_as_package) else {
            return Err(StageError::NotAPackage {
                package: package.clone(),
            });
        };
        let (plugin, component) =
            load_package(package, &limits).map_err(|rejection| StageError::Rejected {
                package: package.clone(),
                reason: rejection.to_string(),
            })?;
        let id = plugin.manifest.id.clone();
        if staged.iter().any(|earlier: &StagedPlugin| earlier.id == id) {
            return Err(StageError::Duplicate { id });
        }
        let native = precompile(&compiler, &component).map_err(|error| StageError::Compile {
            package: package.clone(),
            triple: stage.arch.triple(),
            reason: format!("{error:#}"),
        })?;

        let placed = plugins.join(name);
        let mut beside = placed.clone().into_os_string();
        beside.push(".");
        beside.push(PRECOMPILED_EXTENSION);
        let beside = PathBuf::from(beside);
        let bytes = fs::read(package).map_err(at(package))?;
        write(&placed, &bytes, 0o444)?;
        write(&beside, &native, 0o444)?;

        if plugin.manifest.kind == PluginKind::Decoder
            && let Some(decoder) = &plugin.manifest.decoder
        {
            mime_types.extend(decoder.media_types.iter().cloned());
        }
        staged.push(StagedPlugin {
            id,
            package: placed,
            precompiled: beside,
        });
    }
    // Nothing is added to or taken from the bundled plugins after this.
    set_mode(&plugins, 0o555)?;

    // The executable is found on the path the package installs it on.
    let entry = desktop_entry::render(APP_TITLE, Path::new(EXECUTABLE), APP_ID, &mime_types);
    let desktop_entry = applications.join(format!("{APP_ID}.desktop"));
    write(&desktop_entry, entry.as_bytes(), 0o644)?;

    let icon = icons.join(format!("{APP_ID}.svg"));
    let picture = fs::read(&stage.icon).map_err(at(&stage.icon))?;
    write(&icon, &picture, 0o644)?;

    Ok(Staged {
        executable,
        plugins: staged,
        desktop_entry,
        icon,
    })
}
