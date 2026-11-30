// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Specs on a collector stack (`stack: collector`): the setup waits for the host payloads
//! instead of Trento, and `payloads_match` compares the collected payloads with a fixture
//! folder. A real controller holds the payloads; a task posts them as the agents would.

use barbecue::controller::{self, Config};
use barbecue::spec::model::{Spec, StackKind, Step};
use barbecue::spec::report::{Report, Status};
use barbecue::spec::run::{Options, Runner};
use barbecue::stack::{ControllerClient, StackDir, StackInfo, secrets, write_private};
use barbecue::trento::Trento;
use barbecue_core::api::HostInfo;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TOKEN: &str = "controller-token";
const API_KEY: &str = "agent-key";
const HOST_LEVEL: &str =
    "[host_discovery, cloud_discovery, subscription_discovery, saptune_discovery]";

fn photofinish(dir: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/photofinish")
        .join(dir)
}

/// The host-level fixture payloads of sap-system-java, by discovery type.
fn java_payloads() -> Vec<(String, Value)> {
    barbecue::roundtrip::load_fixtures(&photofinish("sap-system-java"))
        .unwrap()
        .into_iter()
        .filter(|f| f.discovery_type != "sap_system_discovery")
        .map(|f| (f.discovery_type, f.payload))
        .collect()
}

struct Collector {
    client: ControllerClient,
    base: String,
    workdir: tempfile::TempDir,
    /// What the fake agent posts, again and again.
    payloads: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Collector {
    async fn start() -> Collector {
        Collector::start_with(false).await
    }

    /// `paused`: the agent of the host starts paused (`agent.running: false`), as the hosts
    /// of demo do.
    async fn start_with(paused: bool) -> Collector {
        let workdir = tempfile::tempdir().unwrap();
        let scenario = workdir.path().join("scenarios/java");
        let mut imported =
            barbecue::import::import_dir(&photofinish("sap-system-java"), Some("java")).unwrap();
        if paused {
            imported.scenario =
                imported
                    .scenario
                    .replacen("  agent:\n", "  agent:\n    running: false\n", 1);
            assert!(imported.scenario.contains("running: false"));
        }
        barbecue::import::write(&scenario, &imported).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = Config {
            scenario,
            templates: Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates"),
            salt: None,
            listen: addr,
            long_poll: Duration::from_millis(100),
            scenarios_root: None,
            token: Some(TOKEN.into()),
            subnet: None,
        };
        tokio::spawn(async move { controller::serve(config, listener).await.unwrap() });
        let base = format!("http://{addr}");
        let client = ControllerClient::new(&base, Some(TOKEN.into())).unwrap();
        client.wait_healthy(Duration::from_secs(5)).await.unwrap();
        let response = reqwest::Client::new()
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
        let collector = Collector {
            client,
            base,
            workdir,
            payloads: Arc::new(Mutex::new(java_payloads())),
        };
        collector.post_forever();
        collector
    }

    /// Posts every payload for every host each 100 ms, with the agent ID of the host, as
    /// agents keep sending after a reset.
    fn post_forever(&self) {
        let base = self.base.clone();
        let payloads = self.payloads.clone();
        tokio::spawn(async move {
            let http = reqwest::Client::new();
            loop {
                let hosts: Vec<HostInfo> = match http
                    .get(format!("{base}/v1/hosts"))
                    .bearer_auth(TOKEN)
                    .send()
                    .await
                {
                    Ok(r) => r.json().await.unwrap_or_default(),
                    Err(_) => Vec::new(),
                };
                // A stopped agent sends nothing.
                let model: Value = match http
                    .get(format!("{base}/v1/state"))
                    .bearer_auth(TOKEN)
                    .send()
                    .await
                {
                    Ok(r) => r.json::<Value>().await.unwrap_or_default()["model"].clone(),
                    Err(_) => Value::Null,
                };
                let stopped =
                    |name: &str| {
                        model["hosts"].as_array().into_iter().flatten().any(|h| {
                            h["name"] == name && h["agent"]["running"] == Value::Bool(false)
                        })
                    };
                let current = payloads.lock().unwrap().clone();
                for host in hosts.iter().filter(|h| !stopped(&h.name)) {
                    for (discovery_type, payload) in &current {
                        let _ = http
                            .post(format!("{base}/api/v1/collect"))
                            .header("X-Trento-Apikey", API_KEY)
                            .json(&json!({
                                "agent_id": host.agent_id,
                                "discovery_type": discovery_type,
                                "payload": payload,
                            }))
                            .send()
                            .await;
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
    }

    fn change(&self, discovery_type: &str, key: &str, value: Value) {
        let mut payloads = self.payloads.lock().unwrap();
        let payload = payloads
            .iter_mut()
            .find(|(t, _)| t == discovery_type)
            .unwrap();
        payload.1[key] = value;
    }

    fn only(&self, discovery_types: &[&str]) {
        self.payloads
            .lock()
            .unwrap()
            .retain(|(t, _)| discovery_types.contains(&t.as_str()));
    }

    async fn run(&self, text: &str) -> Report {
        let spec = Spec::parse(text).unwrap();
        let options = Options {
            setup_timeout: Duration::from_secs(5),
            setup_every: Duration::from_millis(100),
            ..Options::default()
        };
        Runner::collector(&self.client, options)
            .run(vec![("spec.yaml".into(), spec)])
            .await
    }
}

fn matching_spec(within: &str) -> String {
    format!(
        "name: java payloads\nscenario: java\nstack: collector\nthen:\n  - payloads_match: {{ fixture: {}, types: {HOST_LEVEL}, within: {within} }}\n",
        photofinish("sap-system-java").display()
    )
}

#[test]
fn a_collector_spec_parses_payloads_match() {
    let spec = Spec::parse(&matching_spec("30s")).unwrap();
    assert_eq!(spec.stack, StackKind::Collector);
    let step = &spec.then[0];
    assert_eq!(step.within, Duration::from_secs(30));
    match &step.step {
        Step::PayloadsMatch {
            fixtures, types, ..
        } => {
            assert_eq!(fixtures, &[photofinish("sap-system-java")]);
            assert_eq!(types.len(), 4);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        Spec::parse("name: s\nscenario: x\n").unwrap().stack,
        StackKind::Server
    );
}

#[test]
fn steps_must_fit_the_stack_of_the_spec() {
    let payloads_on_server = "name: s\nscenario: x\nthen:\n  - payloads_match: { fixture: /tmp, types: [host_discovery] }\n";
    let error = format!("{:#}", Spec::parse(payloads_on_server).unwrap_err());
    assert!(error.contains("stack: collector"), "{error}");

    let trento_on_collector = "name: s\nscenario: x\nstack: collector\nthen:\n  - host: { name: node01, heartbeat: passing }\n";
    let error = format!("{:#}", Spec::parse(trento_on_collector).unwrap_err());
    assert!(
        error.contains("Trento") && error.contains("host"),
        "{error}"
    );

    let bad_type = "name: s\nscenario: x\nstack: collector\nthen:\n  - payloads_match: { fixture: /tmp, types: [hosts] }\n";
    let error = format!("{:#}", Spec::parse(bad_type).unwrap_err());
    assert!(error.contains("host_discovery"), "{error}");

    let bad_stack = "name: s\nscenario: x\nstack: cloud\n";
    assert!(Spec::parse(bad_stack).is_err());
}

#[test]
fn a_relative_fixture_is_relative_to_the_spec_file() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("fixtures/java")).unwrap();
    let file = dir.path().join("spec.yaml");
    fs::write(
        &file,
        "name: s\nscenario: x\nstack: collector\nthen:\n  - payloads_match: { fixture: fixtures/java, types: [host_discovery] }\n",
    )
    .unwrap();
    let spec = Spec::load(&file).unwrap();
    match &spec.then[0].step {
        Step::PayloadsMatch { fixtures, .. } => {
            assert_eq!(fixtures, &[dir.path().join("fixtures/java")])
        }
        other => panic!("{other:?}"),
    }

    fs::write(
        &file,
        "name: s\nscenario: x\nstack: collector\nthen:\n  - payloads_match: { fixture: nowhere, types: [host_discovery] }\n",
    )
    .unwrap();
    let error = format!("{:#}", Spec::load(&file).unwrap_err());
    assert!(error.contains("nowhere"), "{error}");
}

const JAVA_HOST: &str = "a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_host_discovery.json";

/// The ids.yaml of a photofinish entry `e` that expects `$.os_version` of vmnwjava01 to differ.
const IDS: &str = r#"
scenario: java
entries:
  e:
    - host: vmnwjava01
      discovery_type: host_discovery
      path: $.os_version
      reason: the entry changes it
"#;

/// A spec folder with one fixture file, an ids.yaml and `spec` as spec.yaml.
fn entry_dir(spec: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::copy(
        photofinish("sap-system-java").join(JAVA_HOST),
        dir.path().join(JAVA_HOST),
    )
    .unwrap();
    fs::write(dir.path().join("ids.yaml"), IDS).unwrap();
    fs::write(dir.path().join("spec.yaml"), spec).unwrap();
    dir
}

fn entry_spec(entry: &str) -> String {
    format!(
        "name: entry\nscenario: java\nstack: collector\nthen:\n  - payloads_match: {{ files: [{JAVA_HOST}], ids: ids.yaml{entry}, within: 1s }}\n"
    )
}

/// A photofinish entry of single files: `files` instead of a folder, all types by default,
/// and the expected differences of the entry in ids.yaml. Paths are relative to the spec.
#[test]
fn payloads_match_takes_files_ids_and_an_entry() {
    let dir = entry_dir(&entry_spec(", entry: e"));
    let spec = Spec::load(&dir.path().join("spec.yaml")).unwrap();
    match &spec.then[0].step {
        Step::PayloadsMatch {
            fixtures,
            files,
            types,
            ids,
            entry,
        } => {
            assert!(fixtures.is_empty());
            assert_eq!(files, &[dir.path().join(JAVA_HOST)]);
            assert!(types.is_empty());
            assert_eq!(ids.as_deref(), Some(dir.path().join("ids.yaml").as_path()));
            assert_eq!(entry.as_deref(), Some("e"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn payloads_match_needs_a_source_that_exists_and_ids_for_an_entry() {
    let cases = [
        (
            "name: s\nscenario: java\nstack: collector\nthen:\n  - payloads_match: { types: [host_discovery] }\n",
            "fixture",
        ),
        (
            "name: s\nscenario: java\nstack: collector\nthen:\n  - payloads_match: { files: [missing.json] }\n",
            "missing.json",
        ),
        (
            "name: s\nscenario: java\nstack: collector\nthen:\n  - payloads_match: { files: [missing.json], entry: e }\n",
            "ids",
        ),
    ];
    for (text, wanted) in cases {
        let dir = entry_dir(text);
        let error = format!(
            "{:#}",
            Spec::load(&dir.path().join("spec.yaml")).unwrap_err()
        );
        assert!(error.contains(wanted), "{wanted}: {error}");
    }
}

/// A difference that the entry lists passes, the same difference without the entry fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entry_passes_with_its_listed_differences_only() {
    let collector = Collector::start().await;
    collector.change("host_discovery", "os_version", json!("16.0"));
    for (entry, code) in [(", entry: e", 0), ("", 1)] {
        let dir = entry_dir(&entry_spec(entry));
        let spec = Spec::load(&dir.path().join("spec.yaml")).unwrap();
        let options = Options {
            setup_timeout: Duration::from_secs(5),
            setup_every: Duration::from_millis(100),
            ..Options::default()
        };
        let report = Runner::collector(&collector.client, options)
            .run(vec![("spec.yaml".into(), spec)])
            .await;
        assert_eq!(
            report.exit_code(),
            code,
            "{entry:?}: {}",
            report.text(false)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn payloads_that_match_the_fixture_pass() {
    let collector = Collector::start().await;
    let report = collector.run(&matching_spec("10s")).await;
    assert_eq!(report.exit_code(), 0, "{}", report.text(false));
    // The setup waits for a host payload of every host, not for Trento.
    assert!(
        report.specs[0].steps[0].step.contains("host payloads"),
        "{}",
        report.text(false)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_different_payload_fails_with_the_differences() {
    let collector = Collector::start().await;
    collector.change("host_discovery", "os_version", json!("16.0"));
    let report = collector.run(&matching_spec("1s")).await;
    assert_eq!(report.exit_code(), 1, "{}", report.text(false));
    let step = &report.specs[0].steps[1];
    let message = step.message.as_deref().unwrap();
    assert!(
        message.contains(r#"$.os_version: fixture "15-SP5", collected "16.0""#),
        "{message}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_payload_that_never_comes_names_the_host_and_type() {
    let collector = Collector::start().await;
    collector.only(&["host_discovery"]);
    let report = collector.run(&matching_spec("1s")).await;
    assert_eq!(report.exit_code(), 1, "{}", report.text(false));
    let message = report.specs[0].steps[1].message.clone().unwrap();
    assert!(message.contains("vmnwjava01 cloud_discovery"), "{message}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spec_on_the_wrong_stack_is_broken() {
    let collector = Collector::start().await;
    // A server spec on a collector stack.
    let report = collector
        .run("name: s\nscenario: java\nthen:\n  - no_unmatched_calls: true\n")
        .await;
    assert_eq!(report.specs[0].status, Status::Broken);
    let message = report.specs[0].steps[0].message.clone().unwrap();
    assert!(message.contains("Trento server"), "{message}");

    // A collector spec on a server stack.
    let trento = Trento::new("http://127.0.0.1:9").unwrap();
    let spec = Spec::parse(&matching_spec("1s")).unwrap();
    let report = Runner::new(&collector.client, &trento, Options::default())
        .run(vec![("spec.yaml".into(), spec)])
        .await;
    assert_eq!(report.specs[0].status, Status::Broken);
    assert_eq!(report.exit_code(), 2);
    let message = report.specs[0].steps[0].message.clone().unwrap();
    assert!(message.contains("barbecue up --collector"), "{message}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_that_never_sends_its_host_payload_breaks_the_setup() {
    let collector = Collector::start().await;
    collector.only(&["cloud_discovery"]);
    let report = collector.run(&matching_spec("1s")).await;
    assert_eq!(report.specs[0].status, Status::Broken);
    let message = report.specs[0].steps[0].message.clone().unwrap();
    assert!(
        message.contains("no host payload yet from vmnwjava01"),
        "{message}"
    );
}

/// A collector spec compares fixture IDs, so it keeps the pinned identities. A spec on a
/// Trento server gets identities from its salt unless it says `identities: fixed`.
#[test]
fn identities_are_fixed_on_a_collector_and_salted_on_a_server_by_default() {
    use barbecue_core::api::Identities;
    let collector = Spec::parse(&matching_spec("1s")).unwrap();
    assert_eq!(collector.identities, Identities::Fixed);
    let server = Spec::parse("name: s\nscenario: java\nthen: []\n").unwrap();
    assert_eq!(server.identities, Identities::Salted);
    let fixed = Spec::parse("name: s\nscenario: java\nidentities: fixed\nthen: []\n").unwrap();
    assert_eq!(fixed.identities, Identities::Fixed);
    let error = Spec::parse(&format!("{}identities: salted\n", matching_spec("1s")))
        .unwrap_err()
        .to_string();
    assert!(error.contains("identities"), "{error}");
}

/// The setup of a collector spec keeps the fixture agent IDs of an imported scenario.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_collector_spec_keeps_the_fixture_agent_ids() {
    let collector = Collector::start().await;
    let report = collector
        .run("name: fixed\nscenario: java\nstack: collector\nthen:\n  - no_unmatched_calls: true\n")
        .await;
    assert_eq!(
        report.specs[0].status,
        Status::Passed,
        "{:?}",
        report.specs[0].steps
    );
    let hosts = collector.client.hosts().await.unwrap();
    assert_eq!(hosts[0].agent_id, "a18a203d-4f2f-4d21-b9a5-e300a9c5eeee");
}

/// A paused agent sends nothing until an entry starts it: the setup does not wait for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_setup_does_not_wait_for_a_paused_agent() {
    let collector = Collector::start_with(true).await;
    let report = collector
        .run(
            "name: paused\nscenario: java\nstack: collector\nthen:\n  - no_unmatched_calls: true\n",
        )
        .await;
    assert_eq!(
        report.specs[0].status,
        Status::Passed,
        "{:?}",
        report.specs[0].steps
    );
}

/// `barbecue test` on a collector stack: no Trento server, no login.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn barbecue_test_runs_collector_specs_without_trento() {
    let collector = Collector::start().await;
    let dir = collector.workdir.path();
    let stack = StackDir::new(&dir.join(".barbecue"), "default").unwrap();
    write_private(&stack.path(secrets::CONTROLLER_TOKEN), TOKEN.as_bytes()).unwrap();
    stack
        .write_info(&StackInfo {
            project: "default".into(),
            compose_project: "barbecue-default".into(),
            scenario: "scenarios/java".into(),
            controller_url: collector.base.clone(),
            server_url: None,
            admin_user: "admin".into(),
            admin_password_file: None,
            with_server: false,
            port_base: 24000,
            subnet: "172.31.0.0/24".into(),
            collector: true,
            ca_file: None,
            templates: None,
        })
        .unwrap();
    fs::write(dir.join("java.yaml"), matching_spec("10s")).unwrap();
    let dir = dir.to_path_buf();
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new(env!("CARGO_BIN_EXE_barbecue"))
            .current_dir(&dir)
            .env_remove("BARBECUE_PROJECT")
            .args(["test", "java.yaml", "--setup-timeout", "5"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stdout}{stderr}");
    assert!(stdout.contains("PASS java payloads"), "{stdout}");
    assert!(stderr.contains("collector stack"), "{stderr}");
}
