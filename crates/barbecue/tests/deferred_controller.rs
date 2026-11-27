// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Deferred effects in the controller: calls count per rule and host, time runs on the tokio
//! clock (paused in these tests, so nothing really sleeps), `GET /v1/state` shows what waits
//! and a reset forgets it.

use barbecue::controller::{Controller, LONG_POLL};
use barbecue_core::api::ExecRequest;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

const SCENARIO: &str = "
name: later
hosts:
  - name: node01
    state: idle
    agent: { running: true }
  - name: node02
    state: idle
";

const RULES: &str = r#"
commands:
  - id: start
    command: start
    stdout: "starting\n"
    effects:
      - set: { path: "hosts[name=node01].state", value: starting }
      - set: { path: "hosts[name=node01].state", value: running }
        after: { calls: 2, rule: poll }
  - id: poll
    command: poll
    template: state.j2
  - id: reboot
    command: reboot
    stdout: ""
    effects:
      - use: bounce
        with: { host: "{{ host.name }}" }
"#;

const LIBRARY: &str = r#"
bounce:
  - set: { path: "hosts[name={{ params.host }}].agent.running", value: false }
    after: { seconds: 10 }
  - set: { path: "hosts[name={{ params.host }}].agent.running", value: true }
    after: { seconds: 30 }
"#;

const ACTIONS: &str = "
reboot-node01:
  use: bounce
  with: { host: node01 }
";

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn controller(dir: &TempDir) -> Arc<Controller> {
    let scenario = dir.path().join("scenarios/later");
    let templates = dir.path().join("templates");
    write(&scenario.join("scenario.yaml"), SCENARIO);
    write(&scenario.join("actions.yaml"), ACTIONS);
    write(&templates.join("rules/test.yaml"), RULES);
    write(&templates.join("actions/library/test.yaml"), LIBRARY);
    write(&templates.join("state.j2"), "{{ host.state }}");
    Arc::new(Controller::load(&scenario, &templates, None, None, LONG_POLL).unwrap())
}

async fn exec(c: &Controller, host: &str, argv: &[&str]) -> String {
    let request = ExecRequest {
        argv: argv.iter().map(ToString::to_string).collect(),
        user: None,
        stdin: None,
    };
    c.exec(host, request).await.unwrap().stdout
}

fn host<'v>(model: &'v Value, name: &str) -> &'v Value {
    model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == name)
        .unwrap()
}

/// Lets the timer task run after the clock moved.
async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn a_deferred_patch_applies_after_the_nth_later_call_of_its_rule() {
    let dir = TempDir::new().unwrap();
    let c = controller(&dir);
    exec(&c, "node01", &["start"]).await;
    let state = c.state().await;
    assert_eq!(host(&state.model, "node01")["state"], "starting");
    assert_eq!(state.pending.len(), 1);
    assert_eq!(state.pending[0].calls_left, Some(2));
    assert_eq!(state.pending[0].source, "rule start");
    let before = state.generation;

    // Calls of the rule on another host do not count.
    exec(&c, "node02", &["poll"]).await;
    assert_eq!(exec(&c, "node01", &["poll"]).await, "starting");
    assert_eq!(c.state().await.pending[0].calls_left, Some(1));
    assert_eq!(exec(&c, "node01", &["poll"]).await, "starting");
    let state = c.state().await;
    assert_eq!(host(&state.model, "node01")["state"], "running");
    assert!(state.pending.is_empty());
    assert!(state.generation > before);
    assert_eq!(exec(&c, "node01", &["poll"]).await, "running");
}

#[tokio::test(start_paused = true)]
async fn a_deferred_patch_applies_when_its_seconds_have_passed() {
    let dir = TempDir::new().unwrap();
    let c = controller(&dir);
    tokio::spawn(c.clone().run_timers());
    exec(&c, "node01", &["reboot"]).await;
    let state = c.state().await;
    assert_eq!(state.pending.len(), 2);
    assert_eq!(state.pending[0].due_in_ms, Some(10_000));
    assert_eq!(host(&state.model, "node01")["agent"]["running"], true);

    tokio::time::advance(Duration::from_secs(9)).await;
    settle().await;
    assert_eq!(
        host(&c.state().await.model, "node01")["agent"]["running"],
        true
    );

    let generation = c.state().await.generation;
    tokio::time::advance(Duration::from_secs(1)).await;
    settle().await;
    let state = c.state().await;
    assert_eq!(host(&state.model, "node01")["agent"]["running"], false);
    assert!(state.generation > generation, "the hosts must hear of it");
    assert_eq!(state.pending.len(), 1);
    assert_eq!(state.pending[0].due_in_ms, Some(20_000));

    tokio::time::advance(Duration::from_secs(20)).await;
    settle().await;
    let state = c.state().await;
    assert_eq!(host(&state.model, "node01")["agent"]["running"], true);
    assert!(state.pending.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_named_action_defers_its_library_patches_too() {
    let dir = TempDir::new().unwrap();
    let c = controller(&dir);
    tokio::spawn(c.clone().run_timers());
    let state = c.action("reboot-node01").await.unwrap();
    assert_eq!(state.pending.len(), 2);
    assert_eq!(state.pending[0].source, "action reboot-node01");
    assert_eq!(state.pending[0].host, None);
    tokio::time::advance(Duration::from_secs(10)).await;
    settle().await;
    assert_eq!(
        host(&c.state().await.model, "node01")["agent"]["running"],
        false
    );
}

#[tokio::test(start_paused = true)]
async fn a_reset_forgets_the_pending_effects() {
    let dir = TempDir::new().unwrap();
    let c = controller(&dir);
    tokio::spawn(c.clone().run_timers());
    exec(&c, "node01", &["reboot"]).await;
    exec(&c, "node01", &["start"]).await;
    assert_eq!(c.state().await.pending.len(), 3);
    let state = c.reset(Default::default()).await.unwrap();
    assert!(state.pending.is_empty());
    tokio::time::advance(Duration::from_secs(60)).await;
    settle().await;
    let state = c.state().await;
    assert_eq!(host(&state.model, "node01")["agent"]["running"], true);
    assert_eq!(host(&state.model, "node01")["state"], "idle");
}

#[tokio::test]
async fn the_state_endpoint_shows_the_pending_effects() {
    let dir = TempDir::new().unwrap();
    let c = controller(&dir);
    exec(&c, "node01", &["start"]).await;
    let json = serde_json::to_value(c.state().await).unwrap();
    assert_eq!(
        json["pending"][0]["after"],
        json!({"calls": 2, "rule": "poll"})
    );
    assert_eq!(json["pending"][0]["host"], "node01");
    assert_eq!(
        json["pending"][0]["effect"][0]["set"]["value"],
        json!("running")
    );
}
