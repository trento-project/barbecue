// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue roundtrip` against a real controller that holds posted payloads.

use barbecue::controller::{self, Config};
use barbecue::stack::compose::{DEFAULT_SUBNET, Ports};
use barbecue::stack::{StackDir, StackInfo, secrets, write_private};
use barbecue_core::api::HostInfo;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

const TOKEN: &str = "controller-token";
const API_KEY: &str = "agent-key";

/// The two hosts carry the host names of the fixture, as an imported scenario will.
const SCENARIO: &str = r#"
name: angi
hosts:
  - name: vmangi01
    ip: 10.10.0.11
  - name: vmangi02
    ip: 10.10.0.12
"#;

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/photofinish/hana-scale-up-angi")
}

struct Stack {
    base: String,
    http: reqwest::Client,
    workdir: tempfile::TempDir,
}

impl Stack {
    async fn start() -> Stack {
        Stack::start_as(true).await
    }

    /// `collector: false` writes the stack file of a stack with a Trento server.
    async fn start_as(collector: bool) -> Stack {
        let workdir = tempfile::tempdir().unwrap();
        let scenario = workdir.path().join("scenarios/angi");
        fs::create_dir_all(&scenario).unwrap();
        fs::write(scenario.join("scenario.yaml"), SCENARIO).unwrap();
        let templates = workdir.path().join("templates");
        fs::create_dir_all(&templates).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = Config {
            scenario: scenario.clone(),
            templates,
            salt: None,
            listen: addr,
            long_poll: Duration::from_millis(100),
            scenarios_root: None,
            token: Some(TOKEN.into()),
            subnet: None,
        };
        tokio::spawn(async move { controller::serve(config, listener).await.unwrap() });
        let base = format!("http://{addr}");

        let stack = StackDir::new(&workdir.path().join(".barbecue"), "default").unwrap();
        write_private(&stack.path(secrets::CONTROLLER_TOKEN), TOKEN.as_bytes()).unwrap();
        let info = StackInfo {
            controller_url: base.clone(),
            collector,
            with_server: !collector,
            ..StackInfo::new(
                &stack,
                scenario,
                Ports::default(),
                DEFAULT_SUBNET.parse().unwrap(),
            )
        };
        stack.write_info(&info).unwrap();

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
        Stack {
            base,
            http,
            workdir,
        }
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

    /// Posts a payload as the agent of `host` does.
    async fn post(&self, host: &str, discovery_type: &str, payload: &Value) {
        let body = json!({
            "agent_id": self.agent_id(host).await,
            "discovery_type": discovery_type,
            "payload": payload,
        });
        let response = self
            .http
            .post(format!("{}/api/v1/collect", self.base))
            .header("X-Trento-Apikey", API_KEY)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 202);
    }

    /// Posts every fixture payload, from the host whose name the fixture agent reports.
    async fn post_fixtures(&self) {
        let mut files: Vec<PathBuf> = fs::read_dir(fixture_dir())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        files.sort();
        for file in files {
            let fixture: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
            let host = if fixture["agent_id"] == "851a4dd3-9693-44c3-a40b-b32d22872e74" {
                "vmangi01"
            } else {
                "vmangi02"
            };
            let discovery_type = fixture["discovery_type"].as_str().unwrap();
            self.post(host, discovery_type, &fixture["payload"]).await;
        }
    }

    async fn roundtrip(&self, args: &[&str]) -> Output {
        let dir = self.workdir.path().to_path_buf();
        let mut command = Command::new(env!("CARGO_BIN_EXE_barbecue"));
        command
            .current_dir(dir)
            .env_remove("BARBECUE_PROJECT")
            .arg("roundtrip")
            .arg("--fixture")
            .arg(fixture_dir())
            .args(args);
        tokio::task::spawn_blocking(move || command.output().unwrap())
            .await
            .unwrap()
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_exit_code_says_whether_the_payloads_differ() {
    let stack = Stack::start().await;
    stack.post_fixtures().await;

    let equal = stack.roundtrip(&["--wait", "5s"]).await;
    assert_eq!(
        equal.status.code(),
        Some(0),
        "{}{}",
        stdout(&equal),
        stderr(&equal)
    );
    assert!(
        stdout(&equal).contains("no differences"),
        "{}",
        stdout(&equal)
    );

    let fixture: Value = serde_json::from_str(
        &fs::read_to_string(
            fixture_dir().join("851a4dd3-9693-44c3-a40b-b32d22872e74_host_discovery.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let mut changed = fixture["payload"].clone();
    changed["os_version"] = json!("16.0");
    stack.post("vmangi01", "host_discovery", &changed).await;

    let differ = stack.roundtrip(&[]).await;
    assert_eq!(differ.status.code(), Some(1), "{}", stderr(&differ));
    let text = stdout(&differ);
    assert!(text.contains("vmangi01 host_discovery"), "{text}");
    assert!(
        text.contains(r#"$.os_version: fixture "15-SP5", collected "16.0""#),
        "{text}"
    );

    let json_run = stack.roundtrip(&["--json"]).await;
    assert_eq!(json_run.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&json_run.stdout).unwrap();
    assert_eq!(report["differences"], 1);
}

/// A discovery type that never arrives is a setup problem, not a difference.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_payload_that_never_arrives_is_exit_2() {
    let stack = Stack::start().await;
    let fixture: Value = serde_json::from_str(
        &fs::read_to_string(
            fixture_dir().join("851a4dd3-9693-44c3-a40b-b32d22872e74_host_discovery.json"),
        )
        .unwrap(),
    )
    .unwrap();
    stack
        .post("vmangi01", "host_discovery", &fixture["payload"])
        .await;
    let output = stack.roundtrip(&["--wait", "1s"]).await;
    assert_eq!(output.status.code(), Some(2), "{}", stdout(&output));
    let error = stderr(&output);
    assert!(error.contains("vmangi02"), "{error}");
    assert!(error.contains("cloud_discovery"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_fixture_folder_is_exit_2() {
    let stack = Stack::start().await;
    let dir = stack.workdir.path().to_path_buf();
    let output = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_barbecue"))
            .current_dir(dir)
            .env_remove("BARBECUE_PROJECT")
            .args(["roundtrip", "--fixture", "/nonexistent/fixtures"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("/nonexistent/fixtures"),
        "{}",
        stderr(&output)
    );
}

/// Only a collector stack holds payloads. Any other stack fails at once, not at the end of
/// the wait.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stack_that_is_not_a_collector_is_exit_2_at_once() {
    let stack = Stack::start_as(false).await;
    let start = std::time::Instant::now();
    let output = stack.roundtrip(&["--wait", "30s"]).await;
    assert_eq!(output.status.code(), Some(2), "{}", stdout(&output));
    let error = stderr(&output);
    assert!(error.contains("collector"), "{error}");
    assert!(start.elapsed() < Duration::from_secs(10), "{error}");
}

/// `--types` compares only those discovery types and waits only for them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn types_limit_the_comparison() {
    let stack = Stack::start().await;
    for (host, agent) in [
        ("vmangi01", "851a4dd3-9693-44c3-a40b-b32d22872e74"),
        ("vmangi02", "4b67842f-ccf7-46a4-a344-9e918648b117"),
    ] {
        let fixture: Value = serde_json::from_str(
            &fs::read_to_string(fixture_dir().join(format!("{agent}_host_discovery.json")))
                .unwrap(),
        )
        .unwrap();
        stack
            .post(host, "host_discovery", &fixture["payload"])
            .await;
    }
    let only_hosts = stack
        .roundtrip(&["--types", "host_discovery", "--wait", "5s", "--json"])
        .await;
    assert_eq!(only_hosts.status.code(), Some(0), "{}", stderr(&only_hosts));
    let report: Value = serde_json::from_slice(&only_hosts.stdout).unwrap();
    assert_eq!(report["payloads"].as_array().unwrap().len(), 2);

    // The host files still map the agents to hosts when their type is not compared.
    for (host, agent) in [
        ("vmangi02", "4b67842f-ccf7-46a4-a344-9e918648b117"),
        ("vmangi01", "851a4dd3-9693-44c3-a40b-b32d22872e74"),
    ] {
        let cloud: Value = serde_json::from_str(
            &fs::read_to_string(fixture_dir().join(format!("{agent}_cloud_discovery.json")))
                .unwrap(),
        )
        .unwrap();
        stack.post(host, "cloud_discovery", &cloud["payload"]).await;
    }
    let only_cloud = stack
        .roundtrip(&["--types", "cloud_discovery", "--wait", "5s", "--json"])
        .await;
    assert_eq!(only_cloud.status.code(), Some(0), "{}", stderr(&only_cloud));
    let report: Value = serde_json::from_slice(&only_cloud.stdout).unwrap();
    assert_eq!(report["payloads"].as_array().unwrap().len(), 2);

    let typo = stack.roundtrip(&["--types", "host"]).await;
    assert_eq!(typo.status.code(), Some(2));
    assert!(
        stderr(&typo).contains("host_discovery"),
        "{}",
        stderr(&typo)
    );
}

/// The `ids.yaml` beside the scenario of the stack sets what the round-trip expects: a listed
/// difference passes. `--entry` picks the list of one photofinish entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_ids_yaml_of_the_scenario_lists_the_expected_differences() {
    let stack = Stack::start().await;
    let ids = r#"
scenario: angi
expected:
  - host: vmangi01
    discovery_type: host_discovery
    path: $.os_version
    reason: the image says 16.0
entries:
  an-entry:
    - host: vmangi02
      discovery_type: host_discovery
      path: $.os_version
      reason: another list
"#;
    fs::write(stack.workdir.path().join("scenarios/angi/ids.yaml"), ids).unwrap();
    for (host, agent) in [
        ("vmangi01", "851a4dd3-9693-44c3-a40b-b32d22872e74"),
        ("vmangi02", "4b67842f-ccf7-46a4-a344-9e918648b117"),
    ] {
        let mut fixture: Value = serde_json::from_str(
            &fs::read_to_string(fixture_dir().join(format!("{agent}_host_discovery.json")))
                .unwrap(),
        )
        .unwrap();
        if host == "vmangi01" {
            fixture["payload"]["os_version"] = json!("16.0");
        }
        stack
            .post(host, "host_discovery", &fixture["payload"])
            .await;
    }
    let base = stack
        .roundtrip(&["--types", "host_discovery", "--wait", "5s"])
        .await;
    assert_eq!(
        base.status.code(),
        Some(0),
        "{}{}",
        stdout(&base),
        stderr(&base)
    );
    assert!(
        stdout(&base).contains("vmangi01 host_discovery: equal, 1 expected difference"),
        "{}",
        stdout(&base)
    );
    let entry = stack
        .roundtrip(&[
            "--types",
            "host_discovery",
            "--wait",
            "5s",
            "--entry",
            "an-entry",
        ])
        .await;
    assert_eq!(entry.status.code(), Some(1), "{}", stdout(&entry));
    let unknown = stack
        .roundtrip(&[
            "--types",
            "host_discovery",
            "--wait",
            "5s",
            "--entry",
            "nope",
        ])
        .await;
    assert_eq!(unknown.status.code(), Some(2));
    assert!(stderr(&unknown).contains("nope"), "{}", stderr(&unknown));
}
