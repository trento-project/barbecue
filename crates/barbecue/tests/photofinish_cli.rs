// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue photofinish <entry>` against a real controller: it gives the payloads of the
//! entry their base values, then applies the action of the entry.

use barbecue::controller::{self, Config};
use barbecue::stack::compose::{DEFAULT_SUBNET, Ports};
use barbecue::stack::{StackDir, StackInfo, secrets, write_private};
use barbecue_core::api::StateView;
use serde_json::{Value, json};
use std::fs;
use std::process::{Command, Output};
use std::time::Duration;

const TOKEN: &str = "controller-token";

/// Host IPs outside the subnet of the stack: the controller moves them into it, and the
/// restore must not move them back.
const SCENARIO: &str = r#"
name: land
hosts:
  - name: a
    ip: 10.10.0.11
    saptune: { status: { tuning: compliant } }
  - name: b
    ip: 10.10.0.12
    saptune: { status: { tuning: compliant } }
  - name: c
    ip: 10.10.0.13
    agent: { running: false }
"#;

const ACTIONS: &str = r#"
a-extra:
  - unset: { path: "hosts[name=a].agent.running" }
  - set: { path: "hosts[name=a].saptune.status.extra", value: 1 }
a-not-tuned:
  - unset: { path: "hosts[name=a].agent.running" }
  - set: { path: "hosts[name=a].saptune.status.tuning", value: not-tuned }
b-not-tuned:
  - unset: { path: "hosts[name=b].agent.running" }
  - set: { path: "hosts[name=b].saptune.status.tuning", value: not-tuned }
agent-stop-a:
  - set: { path: "hosts[name=a].agent.running", value: false }
  - set: { path: "hosts[name=a].agent.stopped", value: true }
a-restore:
  - unset: { path: "hosts[name=a].agent.running" }
c-entry:
  - unset: { path: "hosts[name=c].agent.running" }
  - set: { path: "hosts[name=c].saptune", value: { status: { tuning: compliant } } }
hidden:
  - set: { path: "hosts[name=a].saptune.status.extra", value: 2 }
land:
  - unset: { path: "hosts[name=a].agent.running" }
  - unset: { path: "hosts[name=b].agent.running" }
"#;

const CATALOG: &str = r#"
entries:
  a-restore:
    bases: [land]
    action: a-restore
    regions: ["a:*"]
  c-entry:
    bases: [land]
    action: c-entry
    regions: ["c:saptune_discovery"]
  hidden:
    bases: [land]
    action: hidden
    regions: ["a:saptune_discovery"]
    not_visible: agent 3.2.0 does not report this change
    notes: ["the device is not in SBD_DEVICE"]
  a-extra:
    bases: [land]
    action: a-extra
    regions: ["a:saptune_discovery"]
  a-not-tuned:
    bases: [land]
    action: a-not-tuned
    regions: ["a:saptune_discovery"]
  b-not-tuned:
    bases: [land]
    action: b-not-tuned
    regions: ["b:saptune_discovery"]
  a-landscape:
    bases: [land]
    action: a-not-tuned
    regions: ["a:*"]
  land:
    bases: [land]
    action: land
    regions: ["a:*", "b:*"]
    directories: [land]
  elsewhere:
    bases: [other-land]
    action: x
    regions: ["a:*"]
"#;

struct Stack {
    base: String,
    http: reqwest::Client,
    workdir: tempfile::TempDir,
}

impl Stack {
    async fn start() -> Stack {
        let workdir = tempfile::tempdir().unwrap();
        let root = workdir.path().join("scenarios/photofinish");
        let scenario = root.join("land");
        fs::create_dir_all(&scenario).unwrap();
        fs::write(scenario.join("scenario.yaml"), SCENARIO).unwrap();
        fs::write(scenario.join("actions.yaml"), ACTIONS).unwrap();
        fs::write(root.join("photofinish.yaml"), CATALOG).unwrap();
        let other = root.join("other-land");
        fs::create_dir_all(&other).unwrap();
        fs::write(
            other.join("scenario.yaml"),
            SCENARIO.replace("name: land", "name: other-land"),
        )
        .unwrap();
        let templates = workdir.path().join("templates");
        fs::create_dir_all(&templates).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = Config {
            scenario: scenario.clone(),
            templates: templates.clone(),
            salt: None,
            listen: addr,
            long_poll: Duration::from_millis(100),
            scenarios_root: Some(root),
            token: Some(TOKEN.into()),
            subnet: Some(DEFAULT_SUBNET.parse().unwrap()),
        };
        tokio::spawn(async move { controller::serve(config, listener).await.unwrap() });
        let base = format!("http://{addr}");

        let stack = StackDir::new(&workdir.path().join(".barbecue"), "default").unwrap();
        write_private(&stack.path(secrets::CONTROLLER_TOKEN), TOKEN.as_bytes()).unwrap();
        let info = StackInfo {
            controller_url: base.clone(),
            collector: true,
            templates: Some(templates),
            ..StackInfo::new(
                &stack,
                scenario,
                Ports::default(),
                DEFAULT_SUBNET.parse().unwrap(),
            )
        };
        stack.write_info(&info).unwrap();
        let stack = Stack {
            base,
            http: reqwest::Client::new(),
            workdir,
        };
        stack.sync_forever();
        stack
    }

    /// Long-polls the files of every host, as fakehost does: `agent stop|start` wait until
    /// the hosts applied the change.
    fn sync_forever(&self) {
        for host in ["a", "b", "c"] {
            let (base, http) = (self.base.clone(), self.http.clone());
            tokio::spawn(async move {
                let mut after = 0u64;
                loop {
                    let answer = http
                        .get(format!("{base}/v1/hosts/{host}/files?after={after}"))
                        .bearer_auth(TOKEN)
                        .send()
                        .await;
                    if let Ok(answer) = answer
                        && let Ok(files) = answer.json::<Value>().await
                    {
                        after = files["generation"].as_u64().unwrap_or(after);
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
        }
    }

    async fn model(&self) -> Value {
        let state: StateView = self
            .http
            .get(format!("{}/v1/state", self.base))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        state.model
    }

    async fn act(&self, action: &str) {
        let response = self
            .http
            .post(format!("{}/v1/actions/{action}", self.base))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
    }

    async fn photofinish(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_barbecue"));
        command
            .current_dir(self.workdir.path())
            .env_remove("BARBECUE_PROJECT")
            .arg("photofinish")
            .args(args);
        tokio::task::spawn_blocking(move || command.output().unwrap())
            .await
            .unwrap()
    }
}

fn text(output: &Output) -> String {
    format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn host<'a>(model: &'a Value, name: &str) -> &'a Value {
    model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == name)
        .unwrap()
}

/// a-not-tuned replaces a-extra, which set the same payload of a, and b-not-tuned stays.
#[tokio::test(flavor = "multi_thread")]
async fn an_entry_replaces_the_entries_on_its_payloads_and_keeps_the_others() {
    let stack = Stack::start().await;
    let before = stack.model().await;
    for entry in ["a-extra", "b-not-tuned", "a-not-tuned"] {
        let output = stack.photofinish(&[entry]).await;
        assert_eq!(output.status.code(), Some(0), "{entry}: {}", text(&output));
    }
    let model = stack.model().await;
    assert_eq!(
        host(&model, "a")["saptune"]["status"],
        json!({ "tuning": "not-tuned" })
    );
    assert_eq!(
        host(&model, "b")["saptune"]["status"],
        json!({ "tuning": "not-tuned" })
    );
    // The addresses stay those of the stack.
    assert_eq!(host(&model, "a")["ip"], host(&before, "a")["ip"]);
    assert_eq!(host(&model, "a")["ip"], "172.31.0.11");
}

/// An entry keeps an agent that `agent-stop-<host>` or `barbecue agent stop` stopped: web's
/// e2e tests stop heartbeats before they load entries and expect them to stay expired.
#[tokio::test(flavor = "multi_thread")]
async fn an_entry_keeps_a_stopped_agent_stopped() {
    let stack = Stack::start().await;
    stack.act("agent-stop-a").await;
    let output = stack.photofinish(&["a-not-tuned"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.model().await;
    assert_eq!(host(&model, "a")["agent"]["running"], false);
    assert_eq!(
        host(&model, "a")["saptune"]["status"]["tuning"],
        "not-tuned"
    );

    let stack = Stack::start().await;
    let output = barbecue(&stack, &["agent", "stop", "a"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let output = stack.photofinish(&["a-not-tuned"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(host(&stack.model().await, "a")["agent"]["running"], false);
}

/// A restore entry brings its hosts back, and a host that an entry adds for the first time (a
/// paused host of demo) starts.
#[tokio::test(flavor = "multi_thread")]
async fn restore_entries_and_new_hosts_start_their_agents() {
    let stack = Stack::start().await;
    let output = barbecue(&stack, &["agent", "stop", "a"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let output = stack.photofinish(&["a-restore"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.model().await;
    let a = &host(&model, "a")["agent"];
    assert!(
        a.get("running").is_none() && a.get("stopped").is_none(),
        "{a}"
    );

    assert_eq!(host(&stack.model().await, "c")["agent"]["running"], false);
    let output = stack.photofinish(&["c-entry"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(
        host(&stack.model().await, "c")["agent"]
            .get("running")
            .is_none()
    );
}

/// Loading one entry twice gives the same model as once.
#[tokio::test(flavor = "multi_thread")]
async fn an_entry_twice_is_the_entry_once() {
    let stack = Stack::start().await;
    let output = stack.photofinish(&["a-extra"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let once = stack.model().await;
    let output = stack.photofinish(&["a-extra"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(stack.model().await, once);
}

/// The fleet reset goes back to the scenario of the stack, also after a reset to another one
/// (a `barbecue test` of another scenario on the stack).
#[tokio::test(flavor = "multi_thread")]
async fn a_fleet_entry_resets_to_the_scenario_of_the_stack() {
    let stack = Stack::start().await;
    let response = stack
        .http
        .post(format!("{}/v1/reset", stack.base))
        .bearer_auth(TOKEN)
        .json(&json!({ "scenario": "other-land" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let output = stack.photofinish(&["land"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let state: StateView = stack
        .http
        .get(format!("{}/v1/state", stack.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(state.scenario, "land");
}

/// An entry that web cannot show fails loudly with its reason and notes, and changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn an_entry_that_web_cannot_show_fails_with_its_reason() {
    let stack = Stack::start().await;
    let before = stack.model().await;
    let output = stack.photofinish(&["hidden"]).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let message = text(&output);
    assert!(
        message.contains("does not report this change") && message.contains("SBD_DEVICE"),
        "{message}"
    );
    assert_eq!(stack.model().await, before);
}

/// An entry of another landscape fails and names the scenario to start.
#[tokio::test(flavor = "multi_thread")]
async fn an_entry_of_another_landscape_fails_and_names_its_scenario() {
    let stack = Stack::start().await;
    let output = stack.photofinish(&["elsewhere"]).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(text(&output).contains("other-land"), "{}", text(&output));
}

/// An entry that sets every payload of a host gives the host its base model, with the
/// address that the stack gave it.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_wide_entry_keeps_the_address_of_the_stack() {
    let stack = Stack::start().await;
    for entry in ["a-extra", "a-landscape"] {
        let output = stack.photofinish(&[entry]).await;
        assert_eq!(output.status.code(), Some(0), "{entry}: {}", text(&output));
    }
    let model = stack.model().await;
    assert_eq!(
        host(&model, "a")["saptune"]["status"],
        json!({ "tuning": "not-tuned" })
    );
    assert_eq!(host(&model, "a")["ip"], "172.31.0.11");
}

/// The command line of photofinish works too: `run`, `--url` and an API key are ignored, so
/// web can point its `photofinish_binary` at barbecue. It waits by default
/// (photofinish_wait.rs), and this stack has no fake hosts, so `--no-wait`.
#[tokio::test(flavor = "multi_thread")]
async fn the_photofinish_command_line_works_too() {
    let stack = Stack::start().await;
    let output = stack
        .photofinish(&[
            "--no-wait",
            "run",
            "--url",
            "http://localhost:4000/api/v1/collect",
            "a-not-tuned",
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let output = stack
        .photofinish(&[
            "--no-wait",
            "run",
            "--url",
            "http://x/api/v1/collect",
            "b-not-tuned",
            "an-api-key",
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.model().await;
    assert_eq!(
        host(&model, "a")["saptune"]["status"]["tuning"],
        "not-tuned"
    );
    assert_eq!(
        host(&model, "b")["saptune"]["status"]["tuning"],
        "not-tuned"
    );
}

/// A whole fleet on its own landscape resets the stack: every earlier entry is gone. An agent
/// stopped on purpose stays stopped (a_fleet_reset_keeps_a_stopped_agent_stopped).
#[tokio::test(flavor = "multi_thread")]
async fn a_fleet_entry_resets_the_stack() {
    let stack = Stack::start().await;
    let before = stack.model().await;
    for entry in ["a-extra", "b-not-tuned"] {
        let output = stack.photofinish(&[entry]).await;
        assert_eq!(output.status.code(), Some(0), "{entry}: {}", text(&output));
    }
    let output = stack.photofinish(&["land"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(text(&output).contains("reset"), "{}", text(&output));
    assert_eq!(stack.model().await, before);
}

async fn barbecue(stack: &Stack, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_barbecue"));
    command
        .current_dir(stack.workdir.path())
        .env_remove("BARBECUE_PROJECT")
        .args(args);
    tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap()
}

fn running(model: &Value, name: &str) -> bool {
    host(model, name)["agent"]["running"] != false
}

/// `barbecue agent stop` and `start` take host names or agent IDs, as web's heartbeat tasks
/// name agents by ID.
#[tokio::test(flavor = "multi_thread")]
async fn agents_stop_and_start_by_host_name_or_agent_id() {
    let stack = Stack::start().await;
    let hosts: Vec<barbecue_core::api::HostInfo> = stack
        .http
        .get(format!("{}/v1/hosts", stack.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id_b = hosts
        .iter()
        .find(|h| h.name == "b")
        .unwrap()
        .agent_id
        .clone();

    let output = barbecue(&stack, &["agent", "stop", "a", &id_b]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.model().await;
    assert!(!running(&model, "a") && !running(&model, "b"));

    let output = barbecue(&stack, &["agent", "start", &id_b]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.model().await;
    assert!(!running(&model, "a") && running(&model, "b"));
}

/// `--all` names every host of the stack, as web's stop task does with an empty list.
#[tokio::test(flavor = "multi_thread")]
async fn all_agents_stop_and_start() {
    let stack = Stack::start().await;
    let output = barbecue(&stack, &["agent", "stop", "--all"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.model().await;
    assert!(!running(&model, "a") && !running(&model, "b"));
    let output = barbecue(&stack, &["agent", "start", "--all"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.model().await;
    assert!(running(&model, "a") && running(&model, "b"));
}

/// A name that is neither a host nor an agent ID of the stack changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_agent_changes_nothing() {
    let stack = Stack::start().await;
    let before = stack.model().await;
    let output = barbecue(&stack, &["agent", "stop", "a", "nobody"]).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(text(&output).contains("nobody"), "{}", text(&output));
    assert_eq!(stack.model().await, before);
}

/// Stopping or starting an agent twice is the same as once.
#[tokio::test(flavor = "multi_thread")]
async fn agent_stop_and_start_twice_are_the_same_as_once() {
    let stack = Stack::start().await;
    for _ in 0..2 {
        let output = barbecue(&stack, &["agent", "stop", "a"]).await;
        assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    }
    let model = stack.model().await;
    assert_eq!(host(&model, "a")["agent"]["running"], false);
    assert_eq!(host(&model, "a")["agent"]["stopped"], true);
    for _ in 0..2 {
        let output = barbecue(&stack, &["agent", "start", "a"]).await;
        assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    }
    let model = stack.model().await;
    let a = &host(&model, "a")["agent"];
    assert!(
        a.get("running").is_none() && a.get("stopped").is_none(),
        "{a}"
    );
}

/// A whole fleet resets the stack and keeps an agent that was stopped on purpose stopped:
/// web's sap_systems_overview stops heartbeats, then preloads the fleet.
#[tokio::test(flavor = "multi_thread")]
async fn a_fleet_reset_keeps_a_stopped_agent_stopped() {
    let stack = Stack::start().await;
    let output = barbecue(&stack, &["agent", "stop", "a"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let output = stack.photofinish(&["a-extra"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let output = stack.photofinish(&["land"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.model().await;
    let a = &host(&model, "a");
    assert_eq!(a["agent"]["running"], false);
    assert_eq!(a["agent"]["stopped"], true);
    // The reset gave the payloads back.
    assert!(a["saptune"]["status"].get("extra").is_none(), "{a}");
    assert!(running(&model, "b"));
}

/// The exit codes of `agent`: an unknown host is a refusal (1, nothing changes), a controller
/// that is down is a failure (2).
#[tokio::test(flavor = "multi_thread")]
async fn agent_exit_codes_follow_the_contract() {
    let stack = Stack::start().await;
    let before = stack.model().await;
    let output = barbecue(&stack, &["agent", "start", "nobody"]).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert_eq!(stack.model().await, before);

    // The same stack folder with a controller address that nobody listens on.
    let state = StackDir::new(&stack.workdir.path().join(".barbecue"), "down").unwrap();
    write_private(&state.path(secrets::CONTROLLER_TOKEN), TOKEN.as_bytes()).unwrap();
    let scenario = stack.workdir.path().join("scenarios/photofinish/land");
    let info = StackInfo {
        controller_url: "http://127.0.0.1:1".into(),
        collector: true,
        ..StackInfo::new(
            &state,
            scenario,
            Ports::default(),
            DEFAULT_SUBNET.parse().unwrap(),
        )
    };
    state.write_info(&info).unwrap();
    let output = barbecue(&stack, &["agent", "stop", "--project", "down", "a"]).await;
    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
}
