// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The controller tells fakehost how to start the agent of a host: the forced agent ID, the
//! fake /proc folder and the Prometheus target. Payloads of a forced ID belong to
//! its host.

use barbecue::controller::{CollectRequest, Controller, LONG_POLL};
use barbecue_core::agent::PROC_DIR;
use barbecue_core::api::AgentLaunch;
use barbecue_core::identity::{agent_id, machine_id};
use serde_json::json;
use std::fs;

const FIXTURE_ID: &str = "a18a203d-4f2f-4d21-b9a5-e300a9c5eeee";

const SCENARIO: &str = r#"
name: launch
hosts:
  - name: vmnwjava01
    ip: 10.10.0.11
    hardware: { cpus: 2, sockets: 1, memory_mb: 7888 }
    agent:
      force_id: a18a203d-4f2f-4d21-b9a5-e300a9c5eeee
      prometheus: { exporter_name: node_exporter, target: "trento.home.com:9100" }
  - name: plain
    ip: 10.10.0.12
"#;

fn controller() -> (tempfile::TempDir, Controller) {
    let dir = tempfile::tempdir().unwrap();
    let scenario = dir.path().join("scenarios/launch");
    fs::create_dir_all(&scenario).unwrap();
    fs::write(scenario.join("scenario.yaml"), SCENARIO).unwrap();
    let templates = dir.path().join("templates");
    fs::create_dir_all(&templates).unwrap();
    let controller = Controller::load(&scenario, &templates, None, None, LONG_POLL).unwrap();
    (dir, controller)
}

#[tokio::test]
async fn host_info_carries_the_forced_agent_id_and_the_launch() {
    let (_dir, controller) = controller();
    let info = controller.host("vmnwjava01").await.unwrap();
    assert_eq!(info.agent_id, FIXTURE_ID);
    assert_eq!(
        info.agent,
        AgentLaunch {
            force_id: Some(FIXTURE_ID.into()),
            host_proc: Some(PROC_DIR.into()),
            prometheus_target: Some("trento.home.com:9100".into()),
            prometheus_exporter_name: Some("node_exporter".into()),
        }
    );

    let plain = controller.host("plain").await.unwrap();
    assert_eq!(plain.agent_id, agent_id(&machine_id("launch", "plain")));
    assert_eq!(plain.agent, AgentLaunch::default());
}

#[tokio::test]
async fn a_payload_of_the_forced_id_belongs_to_its_host() {
    let (_dir, controller) = controller();
    controller
        .collect(CollectRequest {
            agent_id: FIXTURE_ID.into(),
            discovery_type: "host_discovery".into(),
            payload: json!({"hostname": "vmnwjava01"}),
        })
        .await;
    let collected = controller.collected().await;
    assert_eq!(collected.len(), 1);
    assert_eq!(collected[0].host.as_deref(), Some("vmnwjava01"));
}
