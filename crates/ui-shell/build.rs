//! Compiles the Slint markup in `ui/` into the Rust code `src/lib.rs`
//! includes, and makes the list of works for the credits.

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "build/credits.rs"]
mod credits;

/// The package the credits are for: the program that is distributed.
const PLAYER: &str = "softaux-player";

/// The environment variable that names a file to write the credits to.
const CREDITS_FILE: &str = "SOFTAUX_CREDITS_FILE";

fn main() {
    // Tests find controls by their accessible names, which needs the
    // generated code to say where each element came from. A release build
    // does without.
    let release = std::env::var("PROFILE").as_deref() == Ok("release");
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        // The fonts are compiled into the player. Left to itself the
        // compiler notes where they are on the machine that builds, which
        // is nowhere on the listener's.
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
        .with_debug_info(!release);
    slint_build::compile_with_config("ui/app.slint", config).expect("the Slint markup compiles");

    if let Err(error) = write_credits() {
        panic!("the credits could not be made: {error}");
    }
}

/// Where the text of a licence is, as the files it is made of: a licence
/// has one, and a licence with an exception has the exception's after it.
/// `None` when a file is missing.
fn text_files(here: &Path, licence: &str) -> Option<Vec<PathBuf>> {
    let (licence, exception) = match licence.split_once(" WITH ") {
        Some((licence, exception)) => (licence, Some(exception)),
        None => (licence, None),
    };
    // The player's own licence has its text at the top of the repository.
    let mut files = vec![if licence == "GPL-3.0-only" {
        here.join("../../LICENSE")
    } else {
        here.join("credits/licences").join(format!("{licence}.txt"))
    }];
    if let Some(exception) = exception {
        files.push(
            here.join("credits/exceptions")
                .join(format!("{exception}.txt")),
        );
    }
    files.iter().all(|file| file.is_file()).then_some(files)
}

fn write_credits() -> Result<(), String> {
    let variable = |name: &str| std::env::var(name).map_err(|_| format!("{name} is not set"));
    let here = PathBuf::from(variable("CARGO_MANIFEST_DIR")?);
    let lock = here.join("../../Cargo.lock");
    let named = here.join("credits/works.toml");
    for watched in [
        &lock,
        &named,
        &here.join("credits/licences"),
        &here.join("credits/exceptions"),
    ] {
        println!("cargo::rerun-if-changed={}", watched.display());
    }

    // The graph as Cargo resolves it for the platform being built. Metadata
    // covers the whole workspace, so it can need a package the player build
    // itself did not download. The lock file still fixes every version.
    let output = Command::new(variable("CARGO")?)
        .args(["metadata", "--format-version", "1", "--locked"])
        .args(["--filter-platform", &variable("TARGET")?])
        .current_dir(&here)
        .output()
        .map_err(|error| format!("cargo metadata did not start: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let metadata = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("cargo metadata printed something else than JSON: {error}"))?;

    let mut works = credits::crates(&metadata, PLAYER)?;
    let named = std::fs::read_to_string(&named)
        .map_err(|error| format!("{} could not be read: {error}", named.display()))?;
    works.extend(credits::named(&named)?);
    works.sort_by_key(|work| (work.name.to_lowercase(), work.version.clone()));

    let groups = credits::by_licence(&works, &|licence| text_files(&here, licence).is_some())?;
    let source = credits::source(&works, &groups, &|licence| {
        let files: Vec<String> = text_files(&here, licence)
            .unwrap_or_default()
            .iter()
            .map(|file| format!("include_str!({:?})", file.display().to_string()))
            .collect();
        format!("concat!({})", files.join(", \"\\n\\n\", "))
    });
    // A copy of the player carries the list as a file too. Packaging
    // names where it wants it.
    println!("cargo::rerun-if-env-changed={CREDITS_FILE}");
    if let Some(file) = std::env::var_os(CREDITS_FILE) {
        let text = credits::as_text(&works, &groups, &|licence| {
            text_files(&here, licence)
                .unwrap_or_default()
                .iter()
                .filter_map(|file| std::fs::read_to_string(file).ok())
                .collect::<Vec<_>>()
                .join("\n\n")
        });
        std::fs::write(&file, text)
            .map_err(|error| format!("{} could not be written: {error}", file.display()))?;
    }

    let out = PathBuf::from(variable("OUT_DIR")?).join("credits.rs");
    std::fs::write(&out, source)
        .map_err(|error| format!("{} could not be written: {error}", out.display()))
}
