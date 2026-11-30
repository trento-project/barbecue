// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The controller tells fakehost how to start the agent of a host: the forced agent ID, the
//! fake /proc folder and the Prometheus target. Payloads of a forced ID belong to
//! its host. A reset restarts the agent of a host only when what it starts with changes.

use barbecue::controller::{CollectRequest, Controller, LONG_POLL, ResetRequest};
use barbecue_core::agent::PROC_DIR;
use barbecue_core::api::{AgentLaunch, Identities};
use barbecue_core::identity::{agent_id, machine_id};
use barbecue_core::model::Patch;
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

/// The identity generation that the controller serves to a host with its files. fakehost
/// restarts the agent of the host when it changes.
async fn identity(controller: &Controller, host: &str) -> u64 {
    controller
        .files(host, u64::MAX)
        .await
        .unwrap()
        .identity_generation
}

async fn identities(controller: &Controller) -> (u64, u64) {
    (
        identity(controller, "vmnwjava01").await,
        identity(controller, "plain").await,
    )
}

/// What `barbecue reset` sends: the scenario of the stack, its own salt, the pinned IDs.
fn stack_reset() -> ResetRequest {
    ResetRequest {
        scenario: Some("launch".into()),
        salt: Some("launch".into()),
        identities: Some(Identities::Fixed),
    }
}

const TARGET: &str = r#"target: "trento.home.com:9100""#;
const OTHER_TARGET: &str = r#"target: "other.home.com:9100""#;

fn patch_target() -> Patch {
    Patch::Set {
        path: "hosts[name=vmnwjava01].agent.prometheus.target".into(),
        value: json!("other.home.com:9100"),
    }
}

/// Every host keeps its agent ID and its launch settings, so every agent runs on. The reset
/// still reaches the hosts as a new generation of their files.
#[tokio::test]
async fn a_reset_to_the_same_scenario_restarts_no_agent() {
    let (_dir, controller) = controller();
    let before = identities(&controller).await;
    let generation = controller.generation().await;

    let view = controller.reset(stack_reset()).await.unwrap();

    assert!(view.generation > generation);
    assert_eq!(identities(&controller).await, before);
}

/// vmnwjava01 loses its pinned fixture ID and takes the ID of the salt. The salt gives
/// `plain` the machine ID that it had, so its agent runs on.
#[tokio::test]
async fn a_salted_reset_with_new_identities_restarts_those_agents() {
    let (dir, controller) = controller();
    fs::write(dir.path().join("scenarios/launch/ids.yaml"), "").unwrap();
    let (java, plain) = identities(&controller).await;

    controller
        .reset(ResetRequest {
            salt: Some("launch".into()),
            identities: Some(Identities::Salted),
            ..ResetRequest::default()
        })
        .await
        .unwrap();

    assert_eq!(
        controller.host("vmnwjava01").await.unwrap().agent_id,
        agent_id(&machine_id("launch", "vmnwjava01"))
    );
    assert_ne!(identity(&controller, "vmnwjava01").await, java);
    assert_eq!(identity(&controller, "plain").await, plain);
}

/// The scenario file changed what vmnwjava01 starts its agent with. `plain` did not change.
#[tokio::test]
async fn a_reset_that_changes_a_hosts_agent_settings_restarts_that_host() {
    let cases = [
        (
            "the forced agent ID",
            "force_id: a18a203d-4f2f-4d21-b9a5-e300a9c5eeee",
            "force_id: 0f0a6c1e-2b55-4c39-9d0a-4a8f1f6a7e21",
        ),
        ("the Prometheus target", TARGET, OTHER_TARGET),
        (
            "the fake /proc folder",
            "    hardware: { cpus: 2, sockets: 1, memory_mb: 7888 }\n",
            "",
        ),
    ];
    for (what, from, to) in cases {
        let (dir, controller) = controller();
        let (java, plain) = identities(&controller).await;
        assert!(SCENARIO.contains(from), "{what}");
        fs::write(
            dir.path().join("scenarios/launch/scenario.yaml"),
            SCENARIO.replace(from, to),
        )
        .unwrap();

        controller.reset(stack_reset()).await.unwrap();

        assert_ne!(identity(&controller, "vmnwjava01").await, java, "{what}");
        assert_eq!(identity(&controller, "plain").await, plain, "{what}");
    }
}

/// A patch restarts no agent, so the agent may still run with the target of its start. Or
/// fakehost started after the patch and read the patched target. The reset goes back to the
/// target of the scenario, so the agent restarts.
#[tokio::test]
async fn a_reset_after_a_patch_of_the_launch_values_restarts_that_agent() {
    let (_dir, controller) = controller();
    let java = identity(&controller, "vmnwjava01").await;
    controller.patches(&[patch_target()]).await.unwrap();
    assert_eq!(identity(&controller, "vmnwjava01").await, java);

    controller.reset(stack_reset()).await.unwrap();

    assert_ne!(identity(&controller, "vmnwjava01").await, java);
}

/// The reset brings the target of the patch, but the agent may still run with the target of
/// its start, from before the patch. So it restarts.
#[tokio::test]
async fn a_reset_to_the_launch_values_of_a_patch_restarts_that_agent() {
    let (dir, controller) = controller();
    let java = identity(&controller, "vmnwjava01").await;
    controller.patches(&[patch_target()]).await.unwrap();
    fs::write(
        dir.path().join("scenarios/launch/scenario.yaml"),
        SCENARIO.replace(TARGET, OTHER_TARGET),
    )
    .unwrap();

    controller.reset(stack_reset()).await.unwrap();

    assert_ne!(identity(&controller, "vmnwjava01").await, java);
}
