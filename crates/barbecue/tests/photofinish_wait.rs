// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue photofinish --wait`: after the action, the command waits until the hosts of the
//! entry show fresh data. On a stack with a Trento server, web lists every host of the entry
//! with a passing heartbeat after the agents' next discovery. On a collector stack, the
//! controller holds a new payload of each host and discovery type of the entry.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use barbecue::controller::{self, Config};
use barbecue::stack::compose::{DEFAULT_SUBNET, Ports};
use barbecue::stack::{StackDir, StackInfo, secrets, write_private};
use barbecue_core::api::HostInfo;
use serde_json::{Value, json};
use std::fs;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TOKEN: &str = "controller-token";
const API_KEY: &str = "agent-key";
const PASSWORD: &str = "Pa55wOrdXk9q";
const ACCESS_TOKEN: &str = "eyJhbGciOiJIUzI1NiJ9.access-token-of-the-test";

const SCENARIO: &str = r#"
name: land
hosts:
  - name: a
    ip: 172.31.0.11
    saptune: { status: { tuning: compliant } }
  - name: b
    ip: 172.31.0.12
    saptune: { status: { tuning: compliant } }
"#;

const ACTIONS: &str = r#"
a-not-tuned:
  - unset: { path: "hosts[name=a].agent.running" }
  - set: { path: "hosts[name=a].saptune.status.tuning", value: not-tuned }
retune-a:
  - set: { path: "hosts[name=a].saptune.status.tuning", value: retuned }
broken:
  - set: { path: "hosts[name=a].saptune.status.tuning", value: half-applied }
  - remove: { path: "hosts[name=a].saptune.status.nothing" }
tune-later:
  use: tune-then-later
  with: { host: a }
"#;

const LIBRARY: &str = r#"
tune-then-later:
  - set: { path: "hosts[name={{ params.host }}].saptune.status.tuning", value: now }
  - set: { path: "hosts[name={{ params.host }}].saptune.status.tuning", value: later }
    after: { seconds: 3600 }
"#;

const CATALOG: &str = r#"
entries:
  a-not-tuned:
    bases: [land]
    action: a-not-tuned
    regions: ["a:saptune_discovery"]
"#;

/// The hosts that the fake web lists: `(agent ID, heartbeat)`.
type WebHosts = Arc<Mutex<Vec<(String, String)>>>;

async fn fake_web(hosts: WebHosts) -> String {
    let app = Router::new()
        .route(
            "/api/session",
            post(|Json(body): Json<Value>| async move {
                if body["password"] == PASSWORD {
                    Ok(Json(
                        json!({ "access_token": ACCESS_TOKEN, "refresh_token": "r" }),
                    ))
                } else {
                    Err(StatusCode::UNAUTHORIZED)
                }
            }),
        )
        .route(
            "/api/v1/hosts",
            get(|State(hosts): State<WebHosts>| async move {
                let list: Vec<Value> = hosts
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(id, heartbeat)| json!({ "id": id, "heartbeat": heartbeat }))
                    .collect();
                Json(list)
            }),
        )
        .with_state(hosts);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

struct Stack {
    base: String,
    http: reqwest::Client,
    workdir: tempfile::TempDir,
    web: WebHosts,
}

impl Stack {
    /// `server`: a stack with the fake web, else a collector stack.
    async fn start(server: bool) -> Stack {
        let workdir = tempfile::tempdir().unwrap();
        let root = workdir.path().join("scenarios/photofinish");
        let scenario = root.join("land");
        fs::create_dir_all(&scenario).unwrap();
        fs::write(scenario.join("scenario.yaml"), SCENARIO).unwrap();
        fs::write(scenario.join("actions.yaml"), ACTIONS).unwrap();
        fs::write(root.join("photofinish.yaml"), CATALOG).unwrap();
        let templates = workdir.path().join("templates");
        fs::create_dir_all(templates.join("actions/library")).unwrap();
        fs::write(templates.join("actions/library/test.yaml"), LIBRARY).unwrap();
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
        let http = reqwest::Client::new();
        let response = http
            .put(format!("{base}/v1/agent-settings"))
            .bearer_auth(TOKEN)
            .json(&json!({
                "server_url": "http://controller:24900",
                "api_key": API_KEY,
                "facts_service_url": "amqp://x",
                "log_level": "info",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 204);

        let web: WebHosts = Arc::default();
        let stack = StackDir::new(&workdir.path().join(".barbecue"), "default").unwrap();
        write_private(&stack.path(secrets::CONTROLLER_TOKEN), TOKEN.as_bytes()).unwrap();
        let password = stack.path("admin-password");
        write_private(&password, PASSWORD.as_bytes()).unwrap();
        let plain = StackInfo {
            controller_url: base.clone(),
            templates: Some(templates),
            ..StackInfo::new(
                &stack,
                scenario,
                Ports::default(),
                DEFAULT_SUBNET.parse().unwrap(),
            )
        };
        let info = if server {
            StackInfo {
                server_url: Some(fake_web(web.clone()).await),
                admin_password_file: Some(password),
                with_server: true,
                ..plain
            }
        } else {
            StackInfo {
                collector: true,
                ..plain
            }
        };
        stack.write_info(&info).unwrap();
        let stack = Stack {
            base,
            http,
            workdir,
            web,
        };
        stack.sync_forever();
        stack
    }

    /// Long-polls the files of every host, as fakehost does, so the controller knows the
    /// generation that each host applied.
    fn sync_forever(&self) {
        for host in ["a", "b"] {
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

    async fn state(&self) -> Value {
        self.http
            .get(format!("{}/v1/state", self.base))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn agent_id(&self, host: &str) -> String {
        let info: HostInfo = self
            .http
            .get(format!("{}/v1/hosts/{host}", self.base))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        info.agent_id
    }

    /// Posts a saptune payload of `host`, as its agent does at each discovery.
    async fn post_saptune(&self, host: &str) {
        let response = self
            .http
            .post(format!("{}/api/v1/collect", self.base))
            .header("X-Trento-Apikey", API_KEY)
            .json(&json!({
                "agent_id": self.agent_id(host).await,
                "discovery_type": "saptune_discovery",
                "payload": { "tuning": "not-tuned" },
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 202);
    }

    async fn photofinish(&self, args: &[&str]) -> (Output, Duration) {
        self.photofinish_every("0s", args).await
    }

    /// `barbecue photofinish` with the discovery period of the agents set to `period`.
    async fn photofinish_every(&self, period: &str, args: &[&str]) -> (Output, Duration) {
        let mut line = vec!["photofinish", "--discovery-period", period];
        line.extend_from_slice(args);
        self.barbecue(&line).await
    }

    async fn barbecue(&self, args: &[&str]) -> (Output, Duration) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_barbecue"));
        command
            .current_dir(self.workdir.path())
            .env_remove("BARBECUE_PROJECT")
            .args(args);
        let start = Instant::now();
        let output = tokio::task::spawn_blocking(move || command.output().unwrap())
            .await
            .unwrap();
        (output, start.elapsed())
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

/// Web lists host a with a passing heartbeat after 1.5 s: the command returns then.
#[tokio::test(flavor = "multi_thread")]
async fn wait_returns_when_web_shows_the_hosts_of_the_entry() {
    let stack = Stack::start(true).await;
    let id = stack.agent_id("a").await;
    let web = stack.web.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        web.lock().unwrap().push((id, "passing".into()));
    });
    let (output, took) = stack.photofinish(&["--wait=20s", "a-not-tuned"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(took >= Duration::from_millis(1500), "{took:?}");
}

/// A host that web never shows with a passing heartbeat: exit 1 at the bound, and the
/// message names the host.
#[tokio::test(flavor = "multi_thread")]
async fn wait_fails_at_its_bound_and_names_the_host() {
    let stack = Stack::start(true).await;
    let id = stack.agent_id("a").await;
    stack.web.lock().unwrap().push((id, "critical".into()));
    let (output, took) = stack.photofinish(&["--wait=2s", "a-not-tuned"]).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let message = text(&output);
    assert!(
        message.contains("a ") && message.contains("critical") && message.contains("2s"),
        "{message}"
    );
    assert!(took < Duration::from_secs(15), "{took:?}");
}

/// The command line of photofinish waits too: with no host in web it fails at the bound.
#[tokio::test(flavor = "multi_thread")]
async fn the_photofinish_command_line_waits() {
    let stack = Stack::start(true).await;
    let (output, _) = stack
        .photofinish(&[
            "--wait=2s",
            "run",
            "--url",
            "http://x/api/v1/collect",
            "a-not-tuned",
        ])
        .await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let (output, _) = stack
        .photofinish(&[
            "--no-wait",
            "run",
            "--url",
            "http://x/api/v1/collect",
            "a-not-tuned",
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
}

/// On a collector stack: a new saptune payload of host a after the action ends the wait.
#[tokio::test(flavor = "multi_thread")]
async fn wait_on_a_collector_stack_needs_a_new_payload() {
    let stack = Stack::start(false).await;
    stack.post_saptune("a").await;
    let (output, _) = stack.photofinish(&["--wait=2s", "a-not-tuned"]).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(
        text(&output).contains("saptune_discovery"),
        "{}",
        text(&output)
    );

    let poster = {
        let (base, http) = (stack.base.clone(), stack.http.clone());
        let id = stack.agent_id("a").await;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let _ = http
                    .post(format!("{base}/api/v1/collect"))
                    .header("X-Trento-Apikey", API_KEY)
                    .json(&json!({
                        "agent_id": id,
                        "discovery_type": "saptune_discovery",
                        "payload": { "tuning": "not-tuned" },
                    }))
                    .send()
                    .await;
            }
        })
    };
    let (output, _) = stack.photofinish(&["--wait=20s", "a-not-tuned"]).await;
    poster.abort();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
}

/// web lists host a with a passing heartbeat from the start. The agents send the entry at
/// their next discovery, so the command waits one discovery period plus a 2 s margin after
/// the hosts applied the change: 1 s + 2 s here.
#[tokio::test(flavor = "multi_thread")]
async fn wait_lasts_one_discovery_period_plus_a_margin() {
    let stack = Stack::start(true).await;
    let id = stack.agent_id("a").await;
    stack.web.lock().unwrap().push((id, "passing".into()));
    let (output, took) = stack
        .photofinish_every("1s", &["--wait=20s", "a-not-tuned"])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(took >= Duration::from_secs(3), "{took:?}");
}

/// A bound shorter than one discovery period plus the margin: web shows host a with a
/// passing heartbeat, but its agent may not have sent the entry yet. The message names the
/// host and the time it needs.
#[tokio::test(flavor = "multi_thread")]
async fn a_wait_shorter_than_one_discovery_period_names_the_hosts() {
    let stack = Stack::start(true).await;
    let id = stack.agent_id("a").await;
    stack.web.lock().unwrap().push((id, "passing".into()));
    let (output, _) = stack
        .photofinish_every("5s", &["--wait=2s", "a-not-tuned"])
        .await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = stderr.trim_end();
    assert!(message.ends_with(": a"), "{message}");
    assert!(message.contains("7s"), "{message}");
}

/// An entry whose hosts all have a stopped agent: no host sends anything, so there is
/// nothing to wait for in web.
#[tokio::test(flavor = "multi_thread")]
async fn an_entry_without_a_running_host_does_not_wait() {
    let stack = Stack::start(true).await;
    let (stop, _) = stack.barbecue(&["agent", "stop", "a"]).await;
    assert_eq!(stop.status.code(), Some(0), "{}", text(&stop));
    let (output, took) = stack
        .photofinish_every("5s", &["--wait=20s", "a-not-tuned"])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(took < Duration::from_secs(4), "{took:?}");
}

/// `act` waits for web as photofinish does: it returns once web lists host a, the host that
/// the action changes, with a passing heartbeat.
#[tokio::test(flavor = "multi_thread")]
async fn act_waits_for_web() {
    let stack = Stack::start(true).await;
    let id = stack.agent_id("a").await;
    let web = stack.web.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        web.lock().unwrap().push((id, "passing".into()));
    });
    let (output, took) = stack
        .barbecue(&["act", "--discovery-period=0s", "retune-a"])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(took >= Duration::from_millis(1500), "{took:?}");

    // Web never shows host a: exit 2 at the bound, and the message names the host.
    let stack = Stack::start(true).await;
    let (output, _) = stack
        .barbecue(&["act", "--discovery-period=0s", "--wait=2s", "retune-a"])
        .await;
    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    assert!(
        text(&output).contains("a (not registered)"),
        "{}",
        text(&output)
    );

    // --no-wait does not look at web.
    let (output, _) = stack.barbecue(&["act", "--no-wait", "retune-a"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
}

/// An action that the scenario does not have is a refusal: exit 1, nothing changes.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_action_exits_1() {
    let stack = Stack::start(false).await;
    let (output, _) = stack.barbecue(&["act", "no-such-action"]).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(
        text(&output).contains("no-such-action"),
        "{}",
        text(&output)
    );
}

/// An action whose patches fail is refused as a whole: exit 1, and not even its first patch
/// is applied (the controller applies the patches of an action all or none).
#[tokio::test(flavor = "multi_thread")]
async fn an_action_that_fails_to_apply_exits_1_and_changes_nothing() {
    let stack = Stack::start(false).await;
    let before: Value = stack.state().await;
    let (output, _) = stack.barbecue(&["act", "--no-wait", "broken"]).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let after = stack.state().await;
    assert_eq!(after["generation"], before["generation"]);
    assert_eq!(after["model"], before["model"]);
}

/// A deferred part is not waited for: `act` says how many deferred effects of the whole
/// stack wait.
#[tokio::test(flavor = "multi_thread")]
async fn act_reports_the_deferred_effects_that_wait() {
    let stack = Stack::start(false).await;
    let (output, _) = stack.barbecue(&["act", "--no-wait", "tune-later"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(
        text(&output).contains("; 1 deferred effect pending in the stack."),
        "{}",
        text(&output)
    );
    let (output, _) = stack
        .barbecue(&["act", "--no-wait", "--json", "tune-later"])
        .await;
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["pending"], 2, "{}", text(&output));
    let (output, _) = stack.barbecue(&["act", "--no-wait", "tune-later"]).await;
    assert!(
        text(&output).contains("; 3 deferred effects pending in the stack."),
        "{}",
        text(&output)
    );
    // With nothing deferred: no note, and 0 in the JSON.
    let stack = Stack::start(false).await;
    let (output, _) = stack.barbecue(&["act", "--no-wait", "retune-a"]).await;
    assert!(!text(&output).contains("deferred"), "{}", text(&output));
    let (output, _) = stack
        .barbecue(&["act", "--no-wait", "--json", "retune-a"])
        .await;
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["pending"], 0, "{}", text(&output));
}
