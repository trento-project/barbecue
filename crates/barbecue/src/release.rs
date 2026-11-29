// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a barbecue build knows about itself. The release workflow builds the CLI with
//! `BARBECUE_BUILD_VERSION` (the tag without its `v`) and `BARBECUE_BUILD_REVISION` (the
//! commit). A local build has no version: it reports the package version, and `barbecue up`
//! builds its images unless `--images` and `--images-tag` say otherwise. Its revision is the
//! short commit of its checkout, which `build.rs` records at build time.

use std::sync::LazyLock;

/// The version of a released barbecue. `None` for a local build.
pub const VERSION: Option<&str> = non_empty(option_env!("BARBECUE_BUILD_VERSION"));
/// The commit this barbecue was built from. `None` without git data, for example in the
/// image builds, which copy only `crates/`.
pub const REVISION: Option<&str> = non_empty(option_env!("BARBECUE_REVISION"));

const fn non_empty(value: Option<&'static str>) -> Option<&'static str> {
    match value {
        Some(text) if !text.is_empty() => Some(text),
        _ => None,
    }
}

/// The text after the name in `barbecue --version`.
pub fn version_text(version: Option<&str>, revision: Option<&str>) -> String {
    format!(
        "{} (revision {})",
        version.unwrap_or(env!("CARGO_PKG_VERSION")),
        revision.unwrap_or("unknown")
    )
}

/// `version_text` of this build.
pub fn version() -> &'static str {
    static TEXT: LazyLock<String> = LazyLock::new(|| version_text(VERSION, REVISION));
    TEXT.as_str()
}
