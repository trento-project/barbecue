// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Records the revision that `barbecue --version` prints, at build time. The release
//! workflow sets `BARBECUE_BUILD_REVISION`. A local build takes the short commit of its
//! checkout. A build without git data has none (see `crate::release`).
//!
//! It also watches `templates/`, which `crate::templates` embeds: rustc tracks the files
//! that the embed reads, but not the files added to the folder or removed from it.

#[path = "build/revision.rs"]
mod revision;

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/revision.rs");
    println!("cargo:rerun-if-env-changed=BARBECUE_BUILD_REVISION");
    // Cargo scans a watched folder recursively.
    println!("cargo:rerun-if-changed=../../templates");
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    for file in revision::watched_files(&dir) {
        println!("cargo:rerun-if-changed={}", file.display());
    }
    let revision = std::env::var("BARBECUE_BUILD_REVISION")
        .ok()
        .filter(|r| !r.is_empty())
        .or_else(|| revision::git_revision(&dir));
    if let Some(revision) = revision {
        println!("cargo:rustc-env=BARBECUE_REVISION={revision}");
    }
}
