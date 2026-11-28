// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a released barbecue knows about itself. The release workflow builds the CLI with
//! `BARBECUE_BUILD_VERSION` (the tag without its `v`) and `BARBECUE_BUILD_REVISION` (the
//! commit). A local build has neither: it reports the package version, and `barbecue up`
//! builds its images unless `--images` and `--images-tag` say otherwise.

use std::sync::LazyLock;

/// The version of a released barbecue. `None` for a local build.
pub const VERSION: Option<&str> = non_empty(option_env!("BARBECUE_BUILD_VERSION"));
/// The commit a released barbecue was built from.
pub const REVISION: Option<&str> = non_empty(option_env!("BARBECUE_BUILD_REVISION"));

const fn non_empty(value: Option<&'static str>) -> Option<&'static str> {
    match value {
        Some(text) if !text.is_empty() => Some(text),
        _ => None,
    }
}

/// The text after the name in `barbecue --version`.
pub fn version_text(version: Option<&str>, revision: Option<&str>) -> String {
    match version {
        Some(version) => format!("{version} (revision {})", revision.unwrap_or("unknown")),
        None => env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// `version_text` of this build.
pub fn version() -> &'static str {
    static TEXT: LazyLock<String> = LazyLock::new(|| version_text(VERSION, REVISION));
    TEXT.as_str()
}
