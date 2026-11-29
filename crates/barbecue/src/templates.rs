// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The template library: the baselines, rules, library actions and file templates that
//! `Scenario::load` merges into a scenario. barbecue carries a copy of `templates/` from the
//! checkout it was built from, so a stack needs no checkout. `barbecue up` resolves the
//! library and records it in stack.json (`StackInfo::templates`). The other commands that
//! load a scenario on this machine take it from there. The controller image carries the
//! same copy at `/templates`.
//!
//! The embedded copy goes to the user's cache once per build, and barbecue reuses it only
//! while it is intact and private to the user (see `embedded`).

use anyhow::{Context, Result, ensure};
use include_dir::{Dir, DirEntry, include_dir};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

/// The environment variable that names a template library folder.
pub const ENV: &str = "BARBECUE_TEMPLATES";

/// `templates/` of the checkout this barbecue was built from. `build.rs` watches the folder,
/// so a build sees added and removed files too.
static EMBEDDED: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../../templates");

/// The file that a complete copy of the embedded templates holds: the hash of the
/// templates, written last.
pub const MARKER: &str = ".barbecue-templates";

/// Where the template library of a stack comes from.
#[derive(Debug, Clone)]
pub enum TemplatesDir {
    /// A folder on this machine, absolute: `--templates`, `BARBECUE_TEMPLATES`, or
    /// `templates/` beside the `scenarios/` folder of the scenario.
    Folder(PathBuf),
    /// The copy built into barbecue, extracted to the cache.
    Embedded(PathBuf),
    /// The copy built into barbecue in a private folder of this run: there is no cache, or
    /// the cache is not private. The folder goes when the last clone is dropped.
    Private(Arc<TempDir>),
}

impl PartialEq for TemplatesDir {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (TemplatesDir::Folder(a), TemplatesDir::Folder(b))
            | (TemplatesDir::Embedded(a), TemplatesDir::Embedded(b)) => a == b,
            (TemplatesDir::Private(a), TemplatesDir::Private(b)) => a.path() == b.path(),
            _ => false,
        }
    }
}

impl Eq for TemplatesDir {}

impl TemplatesDir {
    /// The folder to load the templates from.
    pub fn path(&self) -> &Path {
        match self {
            TemplatesDir::Folder(dir) | TemplatesDir::Embedded(dir) => dir,
            TemplatesDir::Private(dir) => dir.path(),
        }
    }

    /// The folder that stack.json records and that the controller mounts. `None` for the
    /// embedded copy: the controller image carries it.
    pub fn folder(&self) -> Option<&Path> {
        match self {
            TemplatesDir::Folder(dir) => Some(dir),
            TemplatesDir::Embedded(_) | TemplatesDir::Private(_) => None,
        }
    }
}

/// The files of the embedded templates, sorted by path.
fn embedded_files() -> Vec<(&'static Path, &'static [u8])> {
    fn walk(dir: &'static Dir<'static>, files: &mut Vec<(&'static Path, &'static [u8])>) {
        for entry in dir.entries() {
            match entry {
                DirEntry::Dir(dir) => walk(dir, files),
                DirEntry::File(file) => files.push((file.path(), file.contents())),
            }
        }
    }
    let mut files = Vec::new();
    walk(&EMBEDDED, &mut files);
    files.sort_by_key(|(path, _)| *path);
    files
}

/// The first 12 hex digits of a SHA-256 over the paths and contents of the embedded
/// templates. Computed once per process.
pub fn hash() -> &'static str {
    static HASH: LazyLock<String> = LazyLock::new(|| {
        let mut sha = Sha256::new();
        for (path, contents) in embedded_files() {
            sha.update(path.to_string_lossy().as_bytes());
            sha.update([0]);
            sha.update((contents.len() as u64).to_le_bytes());
            sha.update(contents);
        }
        sha.finalize()
            .iter()
            .take(6)
            .map(|b| format!("{b:02x}"))
            .collect()
    });
    HASH.as_str()
}

/// The template library of a scenario: `flag` (`--templates`), else `BARBECUE_TEMPLATES`,
/// else `<scenario>/../../templates` if it exists, else the embedded copy (`embedded`).
pub fn resolve(flag: Option<&Path>, scenario: &Path) -> Result<TemplatesDir> {
    let env = std::env::var_os(ENV).map(PathBuf::from);
    resolve_with(flag, env.as_deref(), scenario, cache_dir().as_deref())
}

/// `resolve` with the value of `BARBECUE_TEMPLATES` and the cache folder given (`None`: no
/// cache). An empty value counts as unset.
pub fn resolve_with(
    flag: Option<&Path>,
    env: Option<&Path>,
    scenario: &Path,
    cache: Option<&Path>,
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
    embedded(cache)
}

/// The template library of a running stack: `flag` (`--templates`), else the folder that
/// `barbecue up` recorded in stack.json, else (`None` there) the embedded copy.
pub fn of_stack(flag: Option<&Path>, recorded: Option<&Path>) -> Result<TemplatesDir> {
    match flag.or(recorded) {
        Some(dir) => folder(dir),
        None => embedded(cache_dir().as_deref()),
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

/// The name of the extracted copy: the version and the revision of this barbecue, and the
/// hash of its templates.
fn embedded_name() -> String {
    format!(
        "{}-{}-{}",
        crate::release::VERSION.unwrap_or(env!("CARGO_PKG_VERSION")),
        crate::release::REVISION.unwrap_or("unknown"),
        hash()
    )
}

/// The prefix of the temporary folders of an extraction in the cache.
const EXTRACT_PREFIX: &str = ".extract-";
/// An extraction folder older than this is a leftover: its barbecue stopped.
const LEFTOVER_AGE: Duration = Duration::from_secs(3600);

/// The embedded copy: `<cache>/barbecue/templates/<version>-<revision>-<hash>`, or a private
/// folder of this run without a cache (`None`) or with a cache that others can write.
///
/// barbecue reuses a cached copy only when `<cache>/barbecue`, `<cache>/barbecue/templates`
/// and the copy belong to the user and nobody else can write them, and the copy is intact:
/// its marker holds the hash, and its files are the embedded ones, no more and no less.
/// Otherwise it extracts the copy into a temporary folder beside it, writes the marker
/// last, and gives the folder the name of the copy, replacing a broken one. It creates the
/// cache folders with mode 0700. Never the shared temporary folder: without a cache, or with
/// one that it cannot create, each run extracts into a fresh private folder, removed when
/// the run drops it.
pub fn embedded(cache: Option<&Path>) -> Result<TemplatesDir> {
    let Some(cache) = cache else {
        return private();
    };
    let base = cache.join("barbecue");
    let parent = base.join("templates");
    if let Err(e) = fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&parent)
    {
        return private_instead(&parent, &format!("cannot create it: {e}"));
    }
    for folder in [&base, &parent] {
        if let Some(reason) = not_private(folder) {
            return private_instead(folder, &reason);
        }
    }
    let dir = parent.join(embedded_name());
    if fs::symlink_metadata(&dir).is_ok() {
        if let Some(reason) = not_private(&dir) {
            return private_instead(&dir, &reason);
        }
        if intact(&dir) {
            return Ok(TemplatesDir::Embedded(dir));
        }
    }
    remove_leftovers(&parent);
    let tmp = private_folder()
        .prefix(EXTRACT_PREFIX)
        .tempdir_in(&parent)
        .with_context(|| format!("creating a folder in {}", parent.display()))?;
    extract(tmp.path())?;
    install(tmp, &dir, &parent)
}

/// Gives the complete copy in `tmp` the name `dir`.
fn install(tmp: TempDir, dir: &Path, parent: &Path) -> Result<TemplatesDir> {
    let moved = |tmp: TempDir| {
        // The folder has its final name now: nothing to clean up.
        let _ = tmp.keep();
        Ok(TemplatesDir::Embedded(dir.to_path_buf()))
    };
    match fs::rename(tmp.path(), dir) {
        Ok(()) => return moved(tmp),
        Err(_) if fs::symlink_metadata(dir).is_ok() => {}
        Err(e) => {
            return Err(e).with_context(|| format!("moving the templates to {}", dir.display()));
        }
    }
    // A copy is there: another barbecue extracted it at the same time, or it is broken.
    if let Some(reason) = not_private(dir) {
        crate::cli::progress(not_private_warning(dir, &reason));
        return Ok(TemplatesDir::Private(Arc::new(tmp)));
    }
    if intact(dir) {
        return Ok(TemplatesDir::Embedded(dir.to_path_buf()));
    }
    // Move the broken copy aside, onto an empty folder that goes when `old` drops.
    let old = private_folder()
        .prefix(EXTRACT_PREFIX)
        .tempdir_in(parent)
        .with_context(|| format!("creating a folder in {}", parent.display()))?;
    fs::rename(dir, old.path())
        .with_context(|| format!("moving the broken copy {} aside", dir.display()))?;
    match fs::rename(tmp.path(), dir) {
        Ok(()) => moved(tmp),
        Err(_) if intact(dir) => Ok(TemplatesDir::Embedded(dir.to_path_buf())),
        Err(e) => Err(e).with_context(|| format!("moving the templates to {}", dir.display())),
    }
}

/// A builder of temporary folders that only the user can enter (mode 0700).
fn private_folder() -> tempfile::Builder<'static, 'static> {
    let mut builder = tempfile::Builder::new();
    builder.permissions(fs::Permissions::from_mode(0o700));
    builder
}

/// The embedded copy in a fresh private folder (mode 0700) of this run.
fn private() -> Result<TemplatesDir> {
    let tmp = private_folder()
        .prefix("barbecue-templates-")
        .tempdir()
        .context("creating a private folder for the templates")?;
    extract(tmp.path())?;
    Ok(TemplatesDir::Private(Arc::new(tmp)))
}

fn private_instead(folder: &Path, reason: &str) -> Result<TemplatesDir> {
    crate::cli::progress(not_private_warning(folder, reason));
    private()
}

fn not_private_warning(folder: &Path, reason: &str) -> String {
    format!(
        "the template cache {} is not private ({reason}): using a private copy for this run",
        folder.display()
    )
}

/// Writes the embedded files into `dir`, then the marker.
fn extract(dir: &Path) -> Result<()> {
    EMBEDDED
        .extract(dir)
        .with_context(|| format!("extracting the templates to {}", dir.display()))?;
    fs::write(dir.join(MARKER), hash())
        .with_context(|| format!("writing {}", dir.join(MARKER).display()))
}

/// Why a folder of the cache is not private to the user, if it is not: a symbolic link,
/// not a folder, another owner, or writable by the group or by others.
fn not_private(folder: &Path) -> Option<String> {
    let meta = match fs::symlink_metadata(folder) {
        Ok(meta) => meta,
        Err(e) => return Some(e.to_string()),
    };
    if meta.file_type().is_symlink() {
        return Some("a symbolic link".into());
    }
    if !meta.is_dir() {
        return Some("not a folder".into());
    }
    let me = nix::unistd::geteuid().as_raw();
    if meta.uid() != me {
        return Some(format!("owner {}, not {me}", meta.uid()));
    }
    if meta.mode() & 0o022 != 0 {
        return Some(format!("mode {:o}", meta.mode() & 0o777));
    }
    None
}

/// The marker holds the hash, and the files are the embedded ones: the same paths, the same
/// bytes, and nothing else but the marker.
fn intact(dir: &Path) -> bool {
    if fs::read(dir.join(MARKER)).ok().as_deref() != Some(hash().as_bytes()) {
        return false;
    }
    let mut found = Vec::new();
    if !files_below(dir, dir, &mut found) {
        return false;
    }
    found.retain(|path| path != Path::new(MARKER));
    found.sort();
    let expected = embedded_files();
    found.len() == expected.len()
        && expected
            .iter()
            .zip(&found)
            .all(|((path, contents), on_disk)| {
                *path == on_disk.as_path()
                    && fs::read(dir.join(on_disk)).is_ok_and(|b| b == *contents)
            })
}

/// The files below `folder`, relative to `root`. False for anything but folders and plain
/// files, such as a symbolic link, or a folder that cannot be read.
fn files_below(root: &Path, folder: &Path, found: &mut Vec<PathBuf>) -> bool {
    let Ok(entries) = fs::read_dir(folder) else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {
                if !files_below(root, &path, found) {
                    return false;
                }
            }
            Ok(kind) if kind.is_file() => match path.strip_prefix(root) {
                Ok(relative) => found.push(relative.to_path_buf()),
                Err(_) => return false,
            },
            _ => return false,
        }
    }
    true
}

/// Removes the extraction folders in `parent` that are older than an hour. Errors do not
/// matter: the next extraction tries again.
fn remove_leftovers(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with(EXTRACT_PREFIX)
        {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|time| now.duration_since(time).is_ok_and(|age| age > LEFTOVER_AGE));
        if old {
            let path = entry.path();
            let _ = match entry.file_type() {
                Ok(kind) if kind.is_dir() => fs::remove_dir_all(&path),
                _ => fs::remove_file(&path),
            };
        }
    }
}

/// `$XDG_CACHE_HOME`, else `~/Library/Caches` on macOS and `~/.cache` elsewhere.
fn cache_dir() -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
    };
    if let Some(dir) = absolute("XDG_CACHE_HOME") {
        return Some(dir);
    }
    let home = absolute("HOME")?;
    Some(if cfg!(target_os = "macos") {
        home.join("Library/Caches")
    } else {
        home.join(".cache")
    })
}
