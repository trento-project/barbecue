// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The template library: the baselines, rules, library actions and file templates that
//! `Scenario::load` merges into a scenario. barbecue carries a copy of `templates/` from the
//! checkout it was built from, so a stack needs no checkout. `barbecue up` resolves the
//! library and records it in stack.json (`StackInfo::templates`). The other commands that
//! load a scenario on this machine take it from there. The controller image carries the
//! same copy at `/templates`.

use anyhow::{Context, Result, ensure};
use include_dir::{Dir, include_dir};
use std::fs;
use std::path::{Path, PathBuf};

/// The environment variable that names a template library folder.
pub const ENV: &str = "BARBECUE_TEMPLATES";

/// `templates/` of the checkout this barbecue was built from. `build.rs` watches the folder,
/// so a build sees added and removed files too.
static EMBEDDED: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../../templates");

/// Where the template library of a stack comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplatesDir {
    /// A folder on this machine, absolute: `--templates`, `BARBECUE_TEMPLATES`, or
    /// `templates/` beside the `scenarios/` folder of the scenario.
    Folder(PathBuf),
    /// The copy built into barbecue, extracted to the cache.
    Embedded(PathBuf),
}

impl TemplatesDir {
    /// The folder to load the templates from.
    pub fn path(&self) -> &Path {
        match self {
            TemplatesDir::Folder(dir) | TemplatesDir::Embedded(dir) => dir,
        }
    }

    /// The folder that stack.json records and that the controller mounts. `None` for the
    /// embedded copy: the controller image carries it.
    pub fn folder(&self) -> Option<&Path> {
        match self {
            TemplatesDir::Folder(dir) => Some(dir),
            TemplatesDir::Embedded(_) => None,
        }
    }
}

/// The template library of a scenario: `flag` (`--templates`), else `BARBECUE_TEMPLATES`,
/// else `<scenario>/../../templates` if it exists, else the embedded copy, extracted once
/// to `<cache>/barbecue/templates/<version>-<revision>`.
pub fn resolve(flag: Option<&Path>, scenario: &Path) -> Result<TemplatesDir> {
    let env = std::env::var_os(ENV).map(PathBuf::from);
    resolve_with(flag, env.as_deref(), scenario, &cache_dir())
}

/// `resolve` with the value of `BARBECUE_TEMPLATES` and the cache folder given. An empty
/// value counts as unset.
pub fn resolve_with(
    flag: Option<&Path>,
    env: Option<&Path>,
    scenario: &Path,
    cache: &Path,
) -> Result<TemplatesDir> {
    if let Some(dir) = flag {
        return folder(dir).context("--templates");
    }
    if let Some(dir) = env.filter(|dir| !dir.as_os_str().is_empty()) {
        return folder(dir).context(ENV);
    }
    let sibling = scenario.join("../../templates");
    if sibling.is_dir() {
        return folder(&sibling);
    }
    embedded(cache).map(TemplatesDir::Embedded)
}

/// The template library of a running stack: `flag` (`--templates`), else the folder that
/// `barbecue up` recorded in stack.json, else (`None` there) the embedded copy.
pub fn of_stack(flag: Option<&Path>, recorded: Option<&Path>) -> Result<TemplatesDir> {
    match flag.or(recorded) {
        Some(dir) => folder(dir),
        None => embedded(&cache_dir()).map(TemplatesDir::Embedded),
    }
}

fn folder(dir: &Path) -> Result<TemplatesDir> {
    let path = dir
        .canonicalize()
        .with_context(|| format!("template folder {}", dir.display()))?;
    ensure!(
        path.is_dir(),
        "template folder {} is not a folder",
        dir.display()
    );
    Ok(TemplatesDir::Folder(path))
}

/// The name of the extracted copy: the version and the revision of this barbecue.
fn embedded_name() -> String {
    format!(
        "{}-{}",
        crate::release::VERSION.unwrap_or(env!("CARGO_PKG_VERSION")),
        crate::release::REVISION.unwrap_or("unknown")
    )
}

/// The embedded copy in `<cache>/barbecue/templates/<version>-<revision>`, extracted on
/// first use. The files go to a temporary folder beside it first, which then takes its
/// name, so a copy is complete when it exists, also when two commands extract at once.
pub fn embedded(cache: &Path) -> Result<PathBuf> {
    let parent = cache.join("barbecue/templates");
    let dir = parent.join(embedded_name());
    if dir.is_dir() {
        return Ok(dir);
    }
    fs::create_dir_all(&parent).with_context(|| format!("creating {}", parent.display()))?;
    let tmp = tempfile::Builder::new()
        .prefix(".extract-")
        .tempdir_in(&parent)
        .with_context(|| format!("creating a folder in {}", parent.display()))?;
    EMBEDDED
        .extract(tmp.path())
        .with_context(|| format!("extracting the templates to {}", tmp.path().display()))?;
    match fs::rename(tmp.path(), &dir) {
        Ok(()) => {
            // The folder has its final name now: nothing to clean up.
            let _ = tmp.keep();
            Ok(dir)
        }
        // Another command extracted the same copy first.
        Err(_) if dir.is_dir() => Ok(dir),
        Err(e) => Err(e).with_context(|| format!("moving the templates to {}", dir.display())),
    }
}

/// `$XDG_CACHE_HOME`, else `~/Library/Caches` on macOS and `~/.cache` elsewhere, else the
/// temporary folder.
fn cache_dir() -> PathBuf {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
    };
    if let Some(dir) = absolute("XDG_CACHE_HOME") {
        return dir;
    }
    match absolute("HOME") {
        Some(home) if cfg!(target_os = "macos") => home.join("Library/Caches"),
        Some(home) => home.join(".cache"),
        None => std::env::temp_dir(),
    }
}
