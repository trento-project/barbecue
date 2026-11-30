// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The release workflow publishes what `barbecue up --images` pulls. Nothing runs the
//! workflow before the first tag, so these tests hold it to the names in the CLI.

use barbecue::stack::compose::AGENT_VERSION;
use barbecue::stack::images::{CONTROLLER_REPOSITORY, FAKEHOST_REPOSITORY};
use serde_json::{Value, json};
use std::path::Path;

fn workflow() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/release.yml");
    let text = std::fs::read_to_string(&path).expect("release.yml exists");
    serde_yaml_ng::from_str(&text).expect("release.yml is YAML")
}

fn job<'a>(workflow: &'a Value, name: &str) -> &'a Value {
    workflow
        .pointer(&format!("/jobs/{name}"))
        .unwrap_or_else(|| panic!("no job {name}"))
}

/// These tests read release.yml, so a pull request that changes it runs the Rust workflow.
#[test]
fn a_change_to_the_release_workflow_runs_these_tests() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/rust.yml");
    let text = std::fs::read_to_string(&path).expect("rust.yml exists");
    let rust: Value = serde_yaml_ng::from_str(&text).expect("rust.yml is YAML");
    let paths = rust
        .pointer("/on/pull_request/paths")
        .and_then(Value::as_array)
        .expect("rust.yml filters pull requests by path");
    assert!(
        paths.contains(&json!(".github/workflows/release.yml")),
        "{paths:?}"
    );
}

/// A `v*` tag publishes a release, `main` publishes images, and nothing else triggers it.
#[test]
fn only_tags_and_main_publish() {
    let workflow = workflow();
    assert_eq!(
        workflow["on"],
        json!({ "push": { "branches": ["main"], "tags": ["v*"] } })
    );
}

/// The release job writes the release, the image job pushes and signs. No other job and
/// no other scope gets write access.
#[test]
fn write_permissions_stay_with_the_jobs_that_publish() {
    let workflow = workflow();
    assert_eq!(workflow["permissions"], json!({}));
    let jobs = workflow["jobs"].as_object().unwrap();
    for (name, job) in jobs {
        let permissions = &job["permissions"];
        let expected = match name.as_str() {
            "release" => json!({ "contents": "write" }),
            "images" => json!({
                "contents": "read",
                "packages": "write",
                "id-token": "write"
            }),
            _ => {
                let scopes = permissions.as_object().cloned().unwrap_or_default();
                assert!(
                    scopes.values().all(|v| v == "read"),
                    "job {name}: {permissions}"
                );
                continue;
            }
        };
        assert_eq!(permissions, &expected, "job {name}");
    }
}

/// Each image is published under the repository name and tag that `barbecue up --images`
/// pulls, and the fake-host image installs the agent version its tag names.
#[test]
fn the_images_carry_the_names_the_cli_pulls() {
    let workflow = workflow();
    let entries = job(&workflow, "images")
        .pointer("/strategy/matrix/include")
        .and_then(Value::as_array)
        .expect("the images job has a matrix of images");
    let entry = |repository: &str| {
        entries
            .iter()
            .find(|e| e["repository"] == repository)
            .unwrap_or_else(|| panic!("no matrix entry for {repository}"))
    };
    assert_eq!(entries.len(), 2);

    let fakehost = entry(FAKEHOST_REPOSITORY);
    assert_eq!(fakehost["dockerfile"], "images/fakehost/Dockerfile");
    assert_eq!(
        fakehost["tag-suffix"],
        Value::from(format!("-agent-{AGENT_VERSION}"))
    );
    let args: Vec<&str> = fakehost["build-args"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .collect();
    let agent_version = format!("AGENT_VERSION={AGENT_VERSION}");
    assert_eq!(args, ["AGENT_SOURCE=rpm", agent_version.as_str()]);

    let controller = entry(CONTROLLER_REPOSITORY);
    assert_eq!(controller["dockerfile"], "images/controller/Dockerfile");
    assert_eq!(controller["tag-suffix"], "");
}

/// The CLI reads its version and revision with `option_env!` (`barbecue::release`).
#[test]
fn the_cli_build_passes_the_version_and_revision() {
    let workflow = workflow();
    let steps = job(&workflow, "cli")["steps"]
        .as_array()
        .expect("the cli job has steps");
    let build = steps
        .iter()
        .find(|s| {
            s["run"]
                .as_str()
                .is_some_and(|run| run.contains("cargo build --release --locked -p barbecue"))
        })
        .expect("a step builds the CLI");
    for name in ["BARBECUE_BUILD_VERSION", "BARBECUE_BUILD_REVISION"] {
        assert!(build["env"].get(name).is_some(), "{name}: {build}");
    }
}

/// The CLI links against the glibc of its runner. A fixed image keeps that floor where
/// web's runners are, and `ubuntu-latest` would move it.
#[test]
fn the_cli_builds_on_a_pinned_runner() {
    let workflow = workflow();
    let entries = job(&workflow, "cli")
        .pointer("/strategy/matrix/include")
        .and_then(Value::as_array)
        .expect("the cli job has a matrix of targets");
    let linux = entries
        .iter()
        .find(|e| e["target"] == "x86_64-unknown-linux-gnu")
        .expect("a matrix entry for x86_64-unknown-linux-gnu");
    assert_eq!(linux["runner"], "ubuntu-24.04");
}

/// `cosign verify` of these signatures needs a v3 client, so the signing client is pinned.
#[test]
fn the_images_are_signed_with_cosign_v3() {
    let workflow = workflow();
    let steps = job(&workflow, "images")["steps"]
        .as_array()
        .expect("the images job has steps");
    let installer = steps
        .iter()
        .find(|s| {
            s["uses"]
                .as_str()
                .is_some_and(|uses| uses.starts_with("sigstore/cosign-installer@"))
        })
        .expect("a step installs cosign");
    assert_eq!(
        installer.pointer("/with/cosign-release"),
        Some(&json!("v3.1.4"))
    );
}

/// A tag whose CLI build fails must not push or sign images: `images` waits for `cli`.
#[test]
fn the_images_wait_for_the_cli_build() {
    let workflow = workflow();
    let needs = job(&workflow, "images")["needs"].clone();
    let needs: Vec<&str> = match &needs {
        Value::String(one) => vec![one.as_str()],
        Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
        other => panic!("needs: {other}"),
    };
    assert!(needs.contains(&"version"), "{needs:?}");
    assert!(needs.contains(&"cli"), "{needs:?}");
}

/// Every action is pinned to a commit with its version in a comment, so that a reader and
/// Dependabot can tell which release it is.
#[test]
fn every_action_pin_names_its_version() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/release.yml");
    let text = std::fs::read_to_string(path).unwrap();
    for line in text.lines().filter(|l| l.trim_start().starts_with("uses:")) {
        let (_, comment) = line.split_once(" # v").unwrap_or(("", ""));
        assert!(!comment.is_empty(), "no version comment: {line}");
    }
}

/// `cli` is skipped on a push to `main`, and GitHub skips a job whose dependency was skipped
/// unless it has a status condition. So `images` accepts a skipped `cli`, and still refuses
/// to publish when `cli` failed or the run was cancelled.
#[test]
fn the_images_still_publish_on_main_where_the_cli_is_skipped() {
    let workflow = workflow();
    let condition = job(&workflow, "images")["if"]
        .as_str()
        .expect("images has an explicit condition");
    for part in [
        "!cancelled()",
        "needs.version.result == 'success'",
        "needs.cli.result == 'success'",
        "needs.cli.result == 'skipped'",
    ] {
        assert!(condition.contains(part), "{part} missing from: {condition}");
    }
    assert!(!condition.contains("failure"), "{condition}");
    assert!(!condition.contains("always()"), "{condition}");
    let cli = job(&workflow, "cli")["if"].as_str().unwrap_or_default();
    assert!(cli.contains("release == 'true'"), "{cli}");
}
