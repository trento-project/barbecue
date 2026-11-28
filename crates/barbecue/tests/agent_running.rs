// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The file list tells fakehost whether its agent runs: `hosts[name].agent.running` in the
//! model. Only an explicit `false` stops the agent.

use barbecue::controller::{Controller, LONG_POLL};
use barbecue_core::model::Patch;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const SCENARIO: &str = "
name: bounce
hosts:
  - name: node01
    agent: { running: false }
  - name: node02
";

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn controller(dir: &TempDir) -> Controller {
    let scenario = dir.path().join("scenarios/bounce");
    let templates = dir.path().join("templates");
    write(&scenario.join("scenario.yaml"), SCENARIO);
    write(&templates.join("rules/test.yaml"), "commands: []\n");
    Controller::load(&scenario, &templates, None, None, LONG_POLL).unwrap()
}

#[tokio::test]
async fn the_files_say_whether_the_agent_runs() {
    let dir = TempDir::new().unwrap();
    let c = controller(&dir);
    assert!(!c.files("node01", u64::MAX).await.unwrap().agent_running);
    assert!(c.files("node02", u64::MAX).await.unwrap().agent_running);

    let before = c.state().await.generation;
    let patch: Patch =
        serde_yaml_ng::from_str("set: { path: \"hosts[name=node01].agent.running\", value: true }")
            .unwrap();
    c.patches(&[patch]).await.unwrap();
    let files = c.files("node01", before).await.unwrap();
    assert!(files.generation > before);
    assert!(files.agent_running);
}

#[test]
fn a_file_list_without_the_field_keeps_the_agent_running() {
    let files: barbecue_core::api::HostFiles =
        serde_json::from_str(r#"{"generation": 1, "identity_generation": 1, "files": []}"#)
            .unwrap();
    assert!(files.agent_running);
}
