//! Tells the player which commit it is built from, for `--version`.
//!
//! A release build is told by the workflow that builds it, through
//! `SOFTAUX_BUILD_COMMIT`. A build in a working copy asks git. Where neither
//! says, the commit is "unknown".

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=SOFTAUX_BUILD_COMMIT");
    // The log of HEAD gets a line whenever HEAD moves: a commit, a
    // checkout, a rebase.
    println!("cargo:rerun-if-changed=../../.git/logs/HEAD");

    let from_git = || {
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()
            .filter(|output| output.status.success())?;
        String::from_utf8(output.stdout).ok()
    };
    let commit = std::env::var("SOFTAUX_BUILD_COMMIT")
        .ok()
        .or_else(from_git)
        .map(|commit| commit.trim().to_owned())
        .filter(|commit| !commit.is_empty() && commit.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=SOFTAUX_COMMIT={commit}");
}
