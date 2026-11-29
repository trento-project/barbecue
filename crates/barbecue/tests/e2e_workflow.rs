// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The e2e workflow mounts `templates/` into the controller, so its runs never read the
//! copy in the image. A smoke step reads that copy right after the image build.

use serde_json::Value;
use std::path::Path;

fn steps() -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/e2e.yml");
    let text = std::fs::read_to_string(&path).expect("e2e.yml exists");
    let workflow: Value = serde_yaml_ng::from_str(&text).expect("e2e.yml is YAML");
    workflow["jobs"]
        .as_object()
        .expect("e2e.yml has jobs")
        .values()
        .flat_map(|job| job["steps"].as_array().cloned().unwrap_or_default())
        .collect()
}

/// Right after the controller image builds, its user `nobody` reads a template of the copy
/// in the image, and that template exists in the checkout.
#[test]
fn the_controller_image_carries_readable_templates() {
    let steps = steps();
    let build = steps
        .iter()
        .position(|s| s["name"] == "Build the controller image")
        .expect("a step builds the controller image");
    let smoke = steps
        .get(build + 1)
        .and_then(|s| s["run"].as_str())
        .unwrap_or_default();
    assert!(
        smoke.contains("docker run --rm --user nobody --entrypoint cat"),
        "{smoke}"
    );
    let template = smoke
        .split_whitespace()
        .find_map(|word| word.strip_prefix("/templates/"))
        .expect("the smoke step reads a file below /templates");
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates");
    assert!(checkout.join(template).is_file(), "{template}");
}

/// The test above reads e2e.yml, so a pull request that changes it runs the Rust workflow.
#[test]
fn a_change_to_the_e2e_workflow_runs_these_tests() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/rust.yml");
    let text = std::fs::read_to_string(&path).expect("rust.yml exists");
    let rust: Value = serde_yaml_ng::from_str(&text).expect("rust.yml is YAML");
    let paths = rust
        .pointer("/on/pull_request/paths")
        .and_then(Value::as_array)
        .expect("rust.yml filters pull requests by path");
    assert!(
        paths.contains(&Value::from(".github/workflows/e2e.yml")),
        "{paths:?}"
    );
}
