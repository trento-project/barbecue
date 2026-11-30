// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue --version`: the version and the revision. A released CLI names its tag and
//! commit, a local build the package version and the short commit of its checkout.

#[path = "../build/revision.rs"]
mod revision;

use barbecue::release;
use std::path::Path;
use std::process::Command;

#[test]
fn a_released_cli_reports_its_version_and_revision() {
    assert_eq!(
        release::version_text(Some("0.1.0"), Some("06be2c2")),
        "0.1.0 (revision 06be2c2)"
    );
    assert_eq!(
        release::version_text(Some("0.1.0-rc.1"), None),
        "0.1.0-rc.1 (revision unknown)"
    );
}

#[test]
fn a_local_build_reports_the_package_version_and_revision() {
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        release::version_text(None, Some("06be2c2")),
        format!("{version} (revision 06be2c2)")
    );
    assert_eq!(
        release::version_text(None, None),
        format!("{version} (revision unknown)")
    );
}

/// The test binary is a local build.
#[test]
fn version_flag_prints_the_version_text() {
    let output = Command::new(env!("CARGO_BIN_EXE_barbecue"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim_end(),
        format!("barbecue {}", release::version())
    );
    assert_eq!(
        release::version(),
        release::version_text(release::VERSION, release::REVISION)
    );
}

/// git with the user's configuration left out, so hooks, signing and abbreviation
/// settings do not change the result.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The build script records the revision at build time: the override of the release
/// workflow, else the short commit of the checkout, else nothing.
#[test]
fn a_local_build_takes_the_revision_of_its_checkout() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let wanted = option_env!("BARBECUE_BUILD_REVISION").filter(|r| !r.is_empty());
    match (wanted, git(manifest, &["rev-parse", "HEAD"])) {
        (Some(wanted), _) => assert_eq!(release::REVISION, Some(wanted)),
        (None, Some(head)) => {
            let revision = release::REVISION.expect("a checkout gives a revision");
            assert!(
                revision.len() >= 7 && head.starts_with(revision),
                "{revision} is not short for {head}"
            );
        }
        (None, None) => assert_eq!(release::REVISION, None),
    }
}

/// The image builds copy only `crates/`: no `.git`, so no revision.
#[test]
fn a_build_without_git_data_has_no_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let crate_dir = tmp.path().join("crates/barbecue");
    std::fs::create_dir_all(&crate_dir).unwrap();
    assert_eq!(revision::git_revision(&crate_dir), None);
    assert!(revision::watched_files(&crate_dir).is_empty());
}

/// In a git worktree `.git` is a file that points to the repository.
#[test]
fn a_git_worktree_gives_the_revision_of_its_head() {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("main");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q"]).unwrap();
    git(
        &main,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "first",
        ],
    )
    .unwrap();
    git(
        &main,
        &["worktree", "add", "-q", "--detach", "../wt", "HEAD"],
    )
    .unwrap();
    let wt = tmp.path().join("wt");
    assert!(wt.join(".git").is_file());
    let crate_dir = wt.join("crates/barbecue");
    std::fs::create_dir_all(&crate_dir).unwrap();

    let head = git(&wt, &["rev-parse", "HEAD"]).unwrap();
    let revision = revision::git_revision(&crate_dir).expect("a revision");
    assert!(
        revision.len() >= 7 && head.starts_with(&revision),
        "{revision} is not short for {head}"
    );
    // A checkout or a commit moves HEAD of the worktree: cargo reruns the build script.
    let watched = revision::watched_files(&crate_dir);
    let worktree_head = wt
        .join(git(&wt, &["rev-parse", "--git-path", "HEAD"]).unwrap())
        .canonicalize()
        .unwrap();
    assert!(
        watched
            .iter()
            .any(|f| f.canonicalize().ok().as_ref() == Some(&worktree_head)),
        "{watched:?} misses {}",
        worktree_head.display()
    );
    assert!(watched.iter().all(|f| f.exists()), "{watched:?}");
}
