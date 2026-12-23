//! Finding the plugins on disk and making them usable.

use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use softaux_playback_core::state::{PluginInfo, Plugins, RejectedPackage};
use softaux_plugin_host::catalog::{Catalog, EntryState, Origin, ValidatedPlugin, load_package};
use softaux_plugin_host::compile::{CodeCache, CompileWorkers, PRECOMPILED_EXTENSION};
use softaux_plugin_host::decoders::{CompiledDecoder, Decoders};
use softaux_plugin_host::manifest::PluginKind;
use softaux_plugin_host::package::{PACKAGE_EXTENSION, PackageLimits};
use softaux_plugin_host::presets::read_shipped;
use softaux_plugin_host::sandbox::PluginRuntime;

/// Where plugins are looked for and where their compiled code is kept.
#[derive(Debug, Clone)]
pub struct PluginPaths {
    /// Plugins installed with the player.
    pub bundled: Option<PathBuf>,
    /// Plugins the listener installed.
    pub installed: PathBuf,
    /// The compiled-code cache.
    pub cache: PathBuf,
}

/// The file beside a bundled plugin that may hold its native code.
pub fn precompiled_beside(package: &Path) -> PathBuf {
    let mut name = package.as_os_str().to_owned();
    name.push(".");
    name.push(PRECOMPILED_EXTENSION);
    PathBuf::from(name)
}

/// Starts the workers that compile plugins, with the code cache.
pub fn compile_workers(runtime: &PluginRuntime, paths: &PluginPaths) -> Arc<CompileWorkers> {
    Arc::new(CompileWorkers::start(
        runtime.engine().clone(),
        CodeCache::new(paths.cache.clone()),
        std::thread::available_parallelism()
            .map_or(2, usize::from)
            .min(4),
    ))
}

/// An installed plugin and the package it is in.
#[derive(Debug, Clone)]
pub struct Installed {
    pub plugin: ValidatedPlugin,
    pub origin: Origin,
    pub package: PathBuf,
}

/// What a look through the plugin directories found.
pub struct Scan {
    /// What Playback Core is told.
    pub plugins: Plugins,
    /// Every plugin that can be loaded, by id.
    pub installed: HashMap<String, Installed>,
    /// The decoders among them, compiled.
    pub decoders: Decoders,
}

fn info(installed: &Installed, limits: &PackageLimits) -> PluginInfo {
    let manifest = &installed.plugin.manifest;
    let presets = File::open(&installed.package)
        .map(|file| read_shipped(BufReader::new(file), manifest, limits))
        .unwrap_or_default();
    let decoder = manifest.decoder.as_ref();
    PluginInfo {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        version: manifest.version.to_string(),
        kind: manifest.kind,
        origin: installed.origin,
        author: manifest.author.clone(),
        description: manifest.description.clone(),
        license: installed.plugin.license.clone(),
        works: installed.plugin.works.clone(),
        params: manifest.params.clone(),
        presets,
        extensions: decoder
            .map(|decoder| decoder.extensions.clone())
            .unwrap_or_default(),
        media_types: decoder
            .map(|decoder| decoder.media_types.clone())
            .unwrap_or_default(),
    }
}

/// Looks through the plugin directories, checks every package and compiles
/// the decoders. A package that cannot be loaded is listed with the reason.
/// Where a plugin is both bundled and installed by the listener, the
/// listener's is used.
pub fn scan(paths: &PluginPaths, workers: &CompileWorkers) -> Scan {
    let limits = PackageLimits::default();
    let mut catalog = Catalog::new(
        paths.bundled.clone(),
        paths.installed.clone(),
        limits.clone(),
    );
    catalog.rescan();

    let mut order = Vec::new();
    let mut installed: HashMap<String, Installed> = HashMap::new();
    let mut rejected = Vec::new();
    for entry in catalog.entries() {
        match &entry.state {
            EntryState::Validated(plugin) => {
                let id = plugin.manifest.id.clone();
                if !installed.contains_key(&id) {
                    order.push(id.clone());
                }
                // Bundled packages come first, so one the listener installed
                // takes the place of a bundled one.
                installed.insert(
                    id,
                    Installed {
                        plugin: (**plugin).clone(),
                        origin: entry.origin,
                        package: entry.path.clone(),
                    },
                );
            }
            EntryState::Failed(rejection) => rejected.push(RejectedPackage {
                path: entry.path.clone(),
                reason: rejection.to_string(),
            }),
        }
    }

    // Every decoder is asked for first and collected after, so that the
    // workers compile side by side.
    let waiting: Vec<_> = order
        .iter()
        .map(|id| &installed[id])
        .filter(|installed| installed.plugin.manifest.kind == PluginKind::Decoder)
        .filter_map(|installed| {
            let (plugin, component) = load_package(&installed.package, &limits).ok()?;
            let precompiled = (installed.origin == Origin::Bundled)
                .then(|| precompiled_beside(&installed.package));
            Some((installed, plugin, workers.load(component, precompiled)))
        })
        .collect();
    let mut compiled = Vec::new();
    for (decoder, plugin, answer) in waiting {
        match answer.recv() {
            Ok(Ok(loaded)) => compiled.push(CompiledDecoder {
                plugin,
                origin: decoder.origin,
                package: decoder.package.clone(),
                component: loaded.component,
            }),
            Ok(Err(error)) => rejected.push(RejectedPackage {
                path: decoder.package.clone(),
                reason: error.to_string(),
            }),
            Err(_) => {}
        }
    }
    // A decoder that did not compile is not installed as far as anyone else
    // is concerned.
    let usable = |id: &String| {
        installed[id].plugin.manifest.kind != PluginKind::Decoder
            || compiled
                .iter()
                .any(|decoder| decoder.plugin.manifest.id == *id)
    };
    let plugins = Plugins {
        installed: order
            .iter()
            .filter(|id| usable(id))
            .map(|id| info(&installed[id], &limits))
            .collect(),
        rejected,
    };
    Scan {
        plugins,
        installed,
        decoders: Decoders::new(compiled),
    }
}

/// Checks a package file and copies it into the listener's plugin directory,
/// in place of an earlier version of the same plugin there.
pub fn install(paths: &PluginPaths, package: &Path) -> Result<(), String> {
    let (plugin, _component) = load_package(package, &PackageLimits::default())
        .map_err(|rejection| rejection.to_string())?;
    std::fs::create_dir_all(&paths.installed).map_err(|error| error.to_string())?;
    let name = format!("{}.{PACKAGE_EXTENSION}", plugin.manifest.id);
    let target = paths.installed.join(&name);
    // Copied under another name and renamed, so that a package is never
    // found half written.
    let partial = paths.installed.join(format!("{name}.partial"));
    std::fs::copy(package, &partial)
        .and_then(|_| std::fs::rename(&partial, &target))
        .map_err(|error| {
            let _ = std::fs::remove_file(&partial);
            error.to_string()
        })
}

/// Deletes the package of a plugin the listener installed.
pub fn remove(installed: &Installed) -> Result<(), String> {
    if installed.origin == Origin::Bundled {
        return Err("it is installed with the player and cannot be removed".to_owned());
    }
    std::fs::remove_file(&installed.package).map_err(|error| error.to_string())
}
