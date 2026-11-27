// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The specs of the repository load offline, and every `act` step names an action of the
//! spec's scenario. A live run is slow, so a typo should fail here first.

use barbecue::spec::model::{Spec, Step};
use barbecue_core::model::Scenario;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn spec_files(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            spec_files(&path, found);
        } else if path.extension().is_some_and(|e| e == "yaml") {
            found.push(path);
        }
    }
}

#[test]
fn every_spec_loads_and_acts_on_actions_of_its_scenario() {
    let mut files = Vec::new();
    spec_files(&root().join("specs"), &mut files);
    assert!(
        files
            .iter()
            .any(|f| f.to_string_lossy().contains("operations")),
        "the operations specs are missing: {files:?}"
    );
    for file in files {
        let spec = Spec::load(&file).unwrap_or_else(|e| panic!("{}: {e:#}", file.display()));
        let scenario = Scenario::load(
            &root().join("scenarios").join(spec.scenario_name()),
            &root().join("templates"),
            None,
        )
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
