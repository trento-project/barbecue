// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The git revision of a local build, for `build.rs` (and its tests in `tests/version.rs`).
//! git finds the repository from any folder in it, also when `.git` is a file, as in a git
//! worktree. Without git data, as in the image builds that copy only `crates/`, or without
//! git itself, there is no revision.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The short commit of the checkout that holds `dir`.
pub fn git_revision(dir: &Path) -> Option<String> {
    git(dir, &["rev-parse", "--short", "HEAD"]).filter(|r| !r.is_empty())
}

/// The files that change when HEAD moves: HEAD, the branch it points to, and packed-refs.
/// Only files that exist: cargo reruns a build script on every build for a missing file.
pub fn watched_files(dir: &Path) -> Vec<PathBuf> {
    let mut names = vec!["HEAD".to_string(), "packed-refs".to_string()];
    names.extend(git(dir, &["symbolic-ref", "-q", "HEAD"]));
    names
        .iter()
        .filter_map(|name| git(dir, &["rev-parse", "--git-path", name]))
        .map(|path| dir.join(path))
        .filter(|path| path.is_file())
        .collect()
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}
