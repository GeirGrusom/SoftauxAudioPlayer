//! Loading the plugins the player finds on disk.

use std::path::{Path, PathBuf};

use softaux_plugin_host::catalog::{Catalog, Entry, EntryState, Origin, load_package};
use softaux_plugin_host::compile::{CodeCache, CompileWorkers, PRECOMPILED_EXTENSION};
use softaux_plugin_host::decoders::{CompiledDecoder, Decoders};
use softaux_plugin_host::manifest::PluginKind;
use softaux_plugin_host::package::PackageLimits;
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
fn precompiled_beside(package: &Path) -> PathBuf {
    let mut name = package.as_os_str().to_owned();
    name.push(".");
    name.push(PRECOMPILED_EXTENSION);
    PathBuf::from(name)
}

/// What was found on disk, and the decoders among it, compiled.
pub struct LoadedPlugins {
    pub catalog: Vec<Entry>,
    pub decoders: Decoders,
}

/// Finds, checks and compiles the decoder plugins. A plugin that cannot be
/// loaded is left out; the catalog says why.
pub fn load(runtime: &PluginRuntime, paths: &PluginPaths) -> LoadedPlugins {
    let limits = PackageLimits::default();
    let mut catalog = Catalog::new(
        paths.bundled.clone(),
        paths.installed.clone(),
        limits.clone(),
    );
    catalog.rescan();

    let workers = CompileWorkers::start(
        runtime.engine().clone(),
        CodeCache::new(paths.cache.clone()),
        std::thread::available_parallelism()
            .map_or(2, usize::from)
            .min(4),
    );
    // Everything is asked for first and collected after, so that the workers
    // compile side by side.
    let waiting: Vec<_> = catalog
        .entries()
        .iter()
        .filter(|entry| {
            matches!(&entry.state, EntryState::Validated(plugin) if plugin.manifest.kind == PluginKind::Decoder)
        })
        .filter_map(|entry| {
            let (plugin, component) = load_package(&entry.path, &limits).ok()?;
            let precompiled =
                (entry.origin == Origin::Bundled).then(|| precompiled_beside(&entry.path));
            Some((entry, plugin, workers.load(component, precompiled)))
        })
        .collect();
    let compiled = waiting
        .into_iter()
        .filter_map(|(entry, plugin, answer)| {
            let loaded = answer.recv().ok()?.ok()?;
            Some(CompiledDecoder {
                plugin,
                origin: entry.origin,
                package: entry.path.clone(),
                component: loaded.component,
            })
        })
        .collect();

    LoadedPlugins {
        catalog: catalog.entries().to_vec(),
        decoders: Decoders::new(compiled),
    }
}
