//! `softaux-package`: builds the install tree of the player.
//!
//! ```text
//! softaux-package --prefix DIR --executable FILE --icon FILE
//!                 [--arch x86_64|arm64] [--plugins DIR] [PACKAGE...]
//! ```
//!
//! `--plugins` names a directory whose plugin packages are all bundled;
//! packages can also be named one by one. Without `--arch` the tree is for
//! the architecture this program runs on.

use std::process::ExitCode;

#[cfg(not(unix))]
fn main() -> ExitCode {
    eprintln!("the install tree is built on Linux");
    ExitCode::FAILURE
}

#[cfg(unix)]
fn main() -> ExitCode {
    use std::path::PathBuf;

    use softaux_package_tool::{Arch, Stage, stage};
    use softaux_plugin_host::package::PACKAGE_EXTENSION;

    let mut arguments = std::env::args().skip(1);
    let mut prefix = None;
    let mut executable = None;
    let mut icon = None;
    let mut arch = Arch::of_host();
    let mut plugins: Vec<PathBuf> = Vec::new();
    while let Some(argument) = arguments.next() {
        let mut value = |name: &str| {
            let value = arguments.next();
            if value.is_none() {
                eprintln!("{name} needs a value");
            }
            value
        };
        match argument.as_str() {
            "--prefix" => prefix = value("--prefix").map(PathBuf::from),
            "--executable" => executable = value("--executable").map(PathBuf::from),
            "--icon" => icon = value("--icon").map(PathBuf::from),
            "--arch" => {
                let Some(name) = value("--arch") else {
                    return ExitCode::FAILURE;
                };
                arch = Arch::named(&name);
                if arch.is_none() {
                    eprintln!("{name} is not an architecture a tree can be for: x86_64 or arm64");
                    return ExitCode::FAILURE;
                }
            }
            "--plugins" => {
                let Some(directory) = value("--plugins").map(PathBuf::from) else {
                    return ExitCode::FAILURE;
                };
                let entries = match std::fs::read_dir(&directory) {
                    Ok(entries) => entries,
                    Err(error) => {
                        eprintln!("{}: {error}", directory.display());
                        return ExitCode::FAILURE;
                    }
                };
                let mut found: Vec<PathBuf> = entries
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .filter(|path| {
                        path.extension()
                            .is_some_and(|extension| extension == PACKAGE_EXTENSION)
                    })
                    .collect();
                found.sort();
                plugins.extend(found);
            }
            other if other.starts_with("--") => {
                eprintln!("{other} is not an option");
                return ExitCode::FAILURE;
            }
            package => plugins.push(PathBuf::from(package)),
        }
    }
    let (Some(prefix), Some(executable), Some(icon), Some(arch)) = (prefix, executable, icon, arch)
    else {
        eprintln!(
            "usage: softaux-package --prefix DIR --executable FILE --icon FILE \
             [--arch x86_64|arm64] [--plugins DIR] [PACKAGE...]"
        );
        return ExitCode::FAILURE;
    };

    match stage(&Stage {
        prefix,
        executable,
        arch,
        plugins,
        icon,
    }) {
        Ok(staged) => {
            println!("{}", staged.executable.display());
            for plugin in &staged.plugins {
                println!("{}  ({})", plugin.package.display(), plugin.id);
            }
            println!("{}", staged.desktop_entry.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
