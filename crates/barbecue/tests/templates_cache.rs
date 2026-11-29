// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The cached copy of the templates built into barbecue: barbecue reuses a copy only when it
//! is complete, unchanged and private to the user. Otherwise it extracts the copy again, or
//! uses a private folder for the run.

use barbecue::templates::{self, MARKER, TemplatesDir};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::time::{Duration, SystemTime};

/// The barbecue checkout of this test build.
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// Every file below `dir`, relative to it, with its bytes.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let bytes = fs::read(&path).unwrap();
                found.insert(path.strip_prefix(dir).unwrap().to_path_buf(), bytes);
            }
        }
    }
    found
}

/// The files of a copy without its marker equal the template library of the checkout, and
/// the marker holds the hash of the build.
fn assert_intact(copy: &Path) {
    let mut found = files(copy);
    let marker = found
        .remove(Path::new(MARKER))
        .expect("the copy has its marker");
    assert_eq!(String::from_utf8(marker).unwrap(), templates::hash());
    assert!(
        found == files(&repo().join("templates")),
        "{} differs from the checkout",
        copy.display()
    );
}

fn parent(cache: &Path) -> PathBuf {
    cache.join("barbecue/templates")
}

/// The leftovers of extractions in the cache.
fn extracts(cache: &Path) -> Vec<String> {
    fs::read_dir(parent(cache))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".extract-"))
        .collect()
}

fn cached(cache: &Path) -> PathBuf {
    match templates::embedded(Some(cache)).unwrap() {
        TemplatesDir::Embedded(dir) => dir,
        other => panic!("not the cached copy: {other:?}"),
    }
}

fn inode(path: &Path) -> u64 {
    fs::metadata(path).unwrap().ino()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The folder name ends in a hash of the embedded templates, so another build of the same
/// revision with other templates gets another folder.
#[test]
fn the_copy_is_named_after_the_version_the_revision_and_the_hash() {
    let hash = templates::hash();
    assert_eq!(hash.len(), 12, "{hash}");
    assert!(
        hash.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "{hash}"
    );
    let tmp = tempfile::tempdir().unwrap();
    let dir = cached(tmp.path());
    let name = format!(
        "{}-{}-{hash}",
        barbecue::release::VERSION.unwrap_or(env!("CARGO_PKG_VERSION")),
        barbecue::release::REVISION.unwrap_or("unknown")
    );
    assert_eq!(dir, parent(tmp.path()).join(name));
    assert_intact(&dir);
    // Only the user reads the cache.
    for folder in [tmp.path().join("barbecue"), parent(tmp.path()), dir] {
        assert_eq!(mode(&folder), 0o700, "{}", folder.display());
    }
}

/// A copy with a changed, added or missing file, without its marker, or with the marker of
/// another hash, is extracted again in the same place.
#[test]
fn a_tampered_copy_is_extracted_again() {
    type Tamper = fn(&Path);
    let tampers: [(&str, Tamper); 5] = [
        ("an edited file", |dir| {
            fs::write(dir.join("baselines/hana-scale-up.yaml"), "host: {}\n").unwrap()
        }),
        ("an added file", |dir| {
            fs::write(dir.join("rules/extra.yaml"), "[]\n").unwrap()
        }),
        ("a deleted file", |dir| {
            fs::remove_file(dir.join("baselines/aws.yaml")).unwrap()
        }),
        ("no marker", |dir| {
            fs::remove_file(dir.join(MARKER)).unwrap()
        }),
        ("the marker of another hash", |dir| {
            fs::write(dir.join(MARKER), "0123456789ab").unwrap()
        }),
    ];
    for (what, tamper) in tampers {
        let tmp = tempfile::tempdir().unwrap();
        let dir = cached(tmp.path());
        let before = inode(&dir);
        tamper(&dir);
        let again = cached(tmp.path());
        assert_eq!(again, dir, "{what}");
        assert_ne!(inode(&again), before, "{what}: the copy was reused");
        assert_intact(&again);
        assert!(extracts(tmp.path()).is_empty(), "{what}");
    }
}

/// A copy or a cache folder that others can write is never used: the run gets a private
/// copy, and barbecue leaves the folder as it is.
#[test]
fn a_cache_that_others_can_write_is_not_used() {
    for (what, writable) in [
        ("the copy", 0o777),
        ("the copy, group", 0o770),
        ("the cache folder", 0o777),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = cached(tmp.path());
        let folder = if what.starts_with("the copy") {
            dir.clone()
        } else {
            parent(tmp.path())
        };
        fs::set_permissions(&folder, fs::Permissions::from_mode(writable)).unwrap();
        let private = templates::embedded(Some(tmp.path())).unwrap();
        let TemplatesDir::Private(_) = &private else {
            panic!("{what}: {private:?}");
        };
        assert!(!private.path().starts_with(tmp.path()), "{what}");
        assert_eq!(mode(private.path()), 0o700, "{what}");
        assert_intact(private.path());
        assert_eq!(mode(&folder), writable, "{what}: barbecue changed it");
    }
}

/// Threads that extract the first copy at once all get the same intact copy, and no
/// temporary folder stays behind.
#[test]
fn concurrent_first_calls_share_one_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = Arc::new(tmp.path().to_path_buf());
    let barrier = Arc::new(Barrier::new(8));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let cache = cache.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                cached(&cache)
            })
        })
        .collect();
    let dirs: Vec<PathBuf> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert!(dirs.iter().all(|d| d == &dirs[0]), "{dirs:?}");
    assert_intact(&dirs[0]);
    assert!(
        extracts(tmp.path()).is_empty(),
        "{:?}",
        extracts(tmp.path())
    );
}

/// Without a cache folder (no XDG_CACHE_HOME and no home), each run extracts into a fresh
/// private folder, never into a shared one, and the folder goes when the run ends.
#[test]
fn without_a_cache_each_run_gets_a_private_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let scenario = tmp.path().join("fleet/s");
    fs::create_dir_all(&scenario).unwrap();
    let first = templates::resolve_with(None, None, &scenario, None).unwrap();
    let second = templates::resolve_with(None, None, &scenario, None).unwrap();
    for copy in [&first, &second] {
        assert!(matches!(copy, TemplatesDir::Private(_)), "{copy:?}");
        assert_eq!(copy.folder(), None);
        assert_eq!(mode(copy.path()), 0o700);
        assert!(
            !copy
                .path()
                .starts_with(std::env::temp_dir().join("barbecue")),
            "{copy:?}"
        );
        assert_intact(copy.path());
    }
    assert_ne!(first.path(), second.path());
    let path = first.path().to_path_buf();
    let clone = first.clone();
    drop(first);
    assert!(path.is_dir(), "a clone still holds it");
    drop(clone);
    assert!(!path.exists(), "{} stays", path.display());
}

/// An extraction removes the leftovers of extractions that stopped more than an hour ago,
/// and keeps those that may still run.
#[test]
fn old_leftovers_go_when_barbecue_extracts() {
    let tmp = tempfile::tempdir().unwrap();
    let leftovers = parent(tmp.path());
    fs::create_dir_all(&leftovers).unwrap();
    fs::set_permissions(
        tmp.path().join("barbecue"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    fs::set_permissions(&leftovers, fs::Permissions::from_mode(0o700)).unwrap();
    let old = leftovers.join(".extract-old");
    let recent = leftovers.join(".extract-recent");
    for dir in [&old, &recent] {
        fs::create_dir_all(dir.join("baselines")).unwrap();
    }
    let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
    fs::File::open(&old)
        .unwrap()
        .set_modified(two_hours_ago)
        .unwrap();
    cached(tmp.path());
    assert!(!old.exists());
    assert!(recent.exists());
}

/// A cache that barbecue cannot create, such as one below a read-only home, gives a private
/// copy for the run, not an error.
#[test]
fn a_cache_that_cannot_be_created_gives_a_private_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o500)).unwrap();
    let copy = templates::embedded(Some(&home.join(".cache")));
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
    let copy = copy.unwrap();
    assert!(matches!(copy, TemplatesDir::Private(_)), "{copy:?}");
    assert_intact(copy.path());
}
