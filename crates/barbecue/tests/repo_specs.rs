// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The specs of the repository load offline, and every `act` step names an action of the
//! spec's scenario. A live run is slow, so a typo should fail here first. As `barbecue test
//! specs/<folder>` does, it reads the `*.yaml` files of each folder under `specs/`, not the
//! folders inside them: `specs/checks/pending/` holds specs for scenarios that do not exist
//! yet.

use barbecue::spec::model::{Spec, Step};
use barbecue_core::model::Scenario;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The `*.yaml` files in `dir` and in the folders right under it.
fn spec_files(dir: &Path, found: &mut Vec<PathBuf>, depth: usize) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if depth == 0 {
                spec_files(&path, found, 1);
            }
        } else if path.extension().is_some_and(|e| e == "yaml") {
            found.push(path);
        }
    }
}

#[test]
fn every_spec_loads_and_acts_on_actions_of_its_scenario() {
    let mut files = Vec::new();
    spec_files(&root().join("specs"), &mut files, 0);
    assert!(
        files
            .iter()
            .any(|f| f.to_string_lossy().contains("operations")),
        "the operations specs are missing: {files:?}"
    );
    for file in files {
        let spec = Spec::load(&file).unwrap_or_else(|e| panic!("{}: {e:#}", file.display()));
        // The imported photofinish scenarios sit in scenarios/photofinish, which is the
        // scenario folder of the stack that runs their specs.
        let dir = ["scenarios", "scenarios/photofinish"]
            .iter()
            .map(|d| root().join(d).join(spec.scenario_name()))
            .find(|d| d.join("scenario.yaml").is_file())
            .unwrap_or_else(|| root().join("scenarios").join(spec.scenario_name()));
        let scenario = Scenario::load(&dir, &root().join("templates"), None)
            .unwrap_or_else(|e| panic!("{}: {e:#}", file.display()));
        for step in spec.given.iter().chain(&spec.when).chain(&spec.then) {
            if let Step::Act(name) = &step.step {
                assert!(
                    scenario
                        .action_staged(name, &scenario.model)
                        .unwrap()
                        .is_some(),
                    "{}: no action {name:?} in scenario {}",
                    file.display(),
                    spec.scenario
                );
            }
        }
    }
}
