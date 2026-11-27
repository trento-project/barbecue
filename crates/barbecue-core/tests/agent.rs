// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! How the model sets up the agent of a host: a forced agent ID, the fake /proc folder and
//! the Prometheus target.

use barbecue_core::actions::ActionLibrary;
use barbecue_core::agent::{self, PROC_DIR};
use barbecue_core::api::AgentLaunch;
use barbecue_core::identity::agent_id;
use barbecue_core::model::Scenario;
use barbecue_core::render::Renderer;
use barbecue_core::surface::World;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;

const FIXTURE_ID: &str = "a18a203d-4f2f-4d21-b9a5-e300a9c5eeee";
const MACHINE_ID: &str = "11111111111111111111111111111111";

#[test]
fn a_forced_agent_id_wins_over_the_machine_id() {
    let host = json!({"name": "n", "machine_id": MACHINE_ID, "agent": {"force_id": FIXTURE_ID}});
    assert_eq!(agent::agent_id_of(&host), FIXTURE_ID);
}

#[test]
fn without_a_forced_id_the_agent_id_derives_from_the_machine_id() {
    let host = json!({"name": "n", "machine_id": MACHINE_ID});
    assert_eq!(agent::agent_id_of(&host), agent_id(MACHINE_ID));
    let empty = json!({"name": "n", "machine_id": MACHINE_ID, "agent": {}});
    assert_eq!(agent::agent_id_of(&empty), agent_id(MACHINE_ID));
}

#[test]
fn a_plain_host_starts_the_agent_without_extras() {
    let host = json!({"name": "n", "machine_id": MACHINE_ID});
    assert_eq!(agent::launch_of(&host), AgentLaunch::default());
}

#[test]
fn the_launch_carries_the_forced_id_the_proc_folder_and_the_prometheus_target() {
    let host = json!({
        "name": "hana1",
        "machine_id": MACHINE_ID,
        "hardware": {"cpus": 2, "sockets": 1, "memory_mb": 7888},
        "agent": {
            "force_id": FIXTURE_ID,
            "prometheus": {"exporter_name": "node_exporter", "target": "trento.home.com:9100"}
        }
    });
    assert_eq!(
        agent::launch_of(&host),
        AgentLaunch {
            force_id: Some(FIXTURE_ID.into()),
            host_proc: Some(PROC_DIR.into()),
            prometheus_target: Some("trento.home.com:9100".into()),
            prometheus_exporter_name: Some("node_exporter".into()),
        }
    );
}

fn scenario_dir(yaml: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("scenario.yaml"), yaml).unwrap();
    fs::create_dir_all(dir.path().join("templates")).unwrap();
    dir
}

#[test]
fn templates_see_the_forced_agent_id() {
    let dir = scenario_dir(&format!(
        "name: s\nhosts:\n  - name: node01\n    ip: 10.0.0.1\n    agent: {{ force_id: {FIXTURE_ID} }}\n"
    ));
    let templates = dir.path().join("templates");
    let scenario = Scenario::load(dir.path(), &templates, None).unwrap();
    let renderer = Renderer::new(&templates, dir.path()).unwrap();
    let library = ActionLibrary::default();
    let counters = BTreeMap::new();
    let world = World {
        rules: &scenario.rules,
        renderer: &renderer,
        library: &library,
        model: &scenario.model,
        counters: &counters,
    };
    assert_eq!(world.host("node01").unwrap()["agent_id"], FIXTURE_ID);
}

#[test]
fn scenario_load_rejects_agent_settings_of_the_wrong_type() {
    for (bad, needle) in [
        ("agent: { force_id: 7 }", "agent.force_id"),
        ("agent: { force_id: \"\" }", "agent.force_id"),
        ("hardware: { cpus: two }", "hardware.cpus"),
        ("hardware: 4", "hardware"),
        (
            "agent: { prometheus: { target: 1 } }",
            "agent.prometheus.target",
        ),
    ] {
        let dir = scenario_dir(&format!(
            "name: s\nhosts:\n  - name: node01\n    ip: 10.0.0.1\n    {bad}\n"
        ));
        let templates = dir.path().join("templates");
        let error = Scenario::load(dir.path(), &templates, None).unwrap_err();
        let text = format!("{error:#}");
        assert!(
            text.contains("node01") && text.contains(needle),
            "{bad}: {text}"
        );
    }
}
