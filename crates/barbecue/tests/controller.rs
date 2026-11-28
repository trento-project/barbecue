// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use barbecue::controller::{self, Config};
use barbecue_core::api::{
    CallRecord, CollectedPayload, ExecRequest, ExecResponse, HostFiles, HostInfo, HostNetwork,
    StateView,
};
use serde_json::{Value, json};
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;

const SCENARIO: &str = r#"
name: demo
hosts:
  - name: node01
    ip: 10.10.0.11
    sap_instances: ["00"]
    network:
      addresses: ["10.90.1.27/24", "10.90.1.100/24"]
    cloud:
      metadata:
        /metadata/instance: { compute: { name: vm01 } }
        /latest/meta-data/ami-id: ami-0123
  - name: node02
    ip: 10.10.0.12
cluster:
  name: hana_cluster
  nodes: [node01, node02]
  maintenance: false
"#;

const RULES: &str = r#"
commands:
  - id: crm-mon
    command: crm_mon
    args: { exact: ["-X"] }
    template: crm.j2
    counters: [crm]
  - id: maintenance-on
    command: crm
    args: { exact: ["maintenance", "on"] }
    stdout: "ok\n"
    effects:
      - set: { path: cluster.maintenance, value: true }
  - id: uptime
    command: uptime
    stdout: "up\n"
  - id: broken
    command: broken
    template: broken.j2
  - id: exit-from-model
    command: probe
    stdout: "probed\n"
    exit_code: 9
    exit_code_expr: "0 if model.cluster.maintenance else (3 if args[0] == 'a' else 4)"
  - id: exit-not-a-number
    command: badexit
    stdout: "x\n"
    exit_code_expr: "'one'"
files:
  - id: motd
    path: "/etc/motd-{{ host.name }}"
    template: motd.j2
  - id: maintenance-flag
    path: /etc/maintenance
    template: motd.j2
    hosts: [node01]
    when: model.cluster.maintenance
    mode: 384
soap:
  - id: process-list
    operation: GetProcessList
    template: plist.j2
  - id: no-ha
    operation: HACheckConfig
    fault: "no HA interface on {{ host.name }} instance {{ extra.instance }}"
  - id: start
    operation: Start
    template: plist.j2
    effects:
      - set: { path: cluster.started, value: true }
metadata:
  - id: token
    method: PUT
    path: '^/latest/api/token$'
    body: "token-of-{{ host.name }}"
  - id: instance
    path: '^/metadata/'
    headers: { Metadata: "true" }
    when: "host.cloud is defined and extra.path in host.cloud.metadata"
    body: "{{ host.cloud.metadata[extra.path] | tojson }}"
    content_type: application/json
  - id: plain
    path: '^/latest/meta-data/'
    when: "host.cloud is defined and extra.path in host.cloud.metadata"
    template: metadata.j2
"#;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

struct Server {
    base: String,
    client: reqwest::Client,
    _dir: TempDir,
}

impl Server {
    async fn start() -> Server {
        Server::start_with(Duration::from_secs(25)).await
    }

    async fn start_with(long_poll: Duration) -> Server {
        Server::start_configured(long_poll, None).await
    }

    async fn start_configured(long_poll: Duration, token: Option<&str>) -> Server {
        Server::start_full(long_poll, token, None).await
    }

    async fn start_full(long_poll: Duration, token: Option<&str>, subnet: Option<&str>) -> Server {
        let dir = TempDir::new().unwrap();
        let scenario = dir.path().join("demo");
        write(&scenario.join("scenario.yaml"), SCENARIO);
        write(&scenario.join("rules.yaml"), RULES);
        write(
            &scenario.join("actions.yaml"),
            "maintain:\n  - set: { path: cluster.maintenance, value: true }\n",
        );
        write(
            &scenario.join("templates/crm.j2"),
            "maintenance={{ model.cluster.maintenance }} host={{ host.name }} agent={{ host.agent_id }} calls={{ counters.crm | default(0) }}",
        );
        write(&scenario.join("templates/broken.j2"), "{{ nope.nothing }}");
        write(
            &scenario.join("templates/metadata.j2"),
            "{{ host.cloud.metadata[extra.path] }} via {{ extra.method }} {{ extra.query }}",
        );
        write(
            &scenario.join("templates/motd.j2"),
            "hello {{ host.name }} {{ model.cluster.maintenance }}",
        );
        write(
            &scenario.join("templates/plist.j2"),
            "<SAPControl:GetProcessListResponse><instance>{{ extra.instance }}</instance></SAPControl:GetProcessListResponse>",
        );
        write(
            &scenario.join("overrides/node01/uptime/-p"),
            "raw override\n",
        );
        fs::create_dir_all(dir.path().join("templates")).unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let config = Config {
            scenario,
            templates: dir.path().join("templates"),
            salt: None,
            listen: addr,
            long_poll,
            scenarios_root: None,
            token: token.map(ToString::to_string),
            subnet: subnet.map(|s| s.parse().unwrap()),
        };
        tokio::spawn(controller::serve(config, listener));
        Server {
            base: format!("http://{addr}"),
            client: reqwest::Client::new(),
            _dir: dir,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> T {
        let response = self.client.get(self.url(path)).send().await.unwrap();
        assert!(
            response.status().is_success(),
            "{path}: {}",
            response.status()
        );
        response.json().await.unwrap()
    }

    async fn post<T: serde::de::DeserializeOwned>(&self, path: &str, body: Value) -> T {
        let response = self
            .client
            .post(self.url(path))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert!(
            response.status().is_success(),
            "{path}: {}",
            response.status()
        );
        response.json().await.unwrap()
    }

    async fn exec(&self, host: &str, argv: &[&str]) -> ExecResponse {
        let request = ExecRequest {
            argv: argv.iter().map(ToString::to_string).collect(),
            user: None,
            stdin: None,
        };
        self.post(
            &format!("/v1/hosts/{host}/exec"),
            serde_json::to_value(request).unwrap(),
        )
        .await
    }
}

#[tokio::test]
async fn healthz() {
    let server = Server::start().await;
    let response = server
        .client
        .get(server.url("/healthz"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().await.unwrap().trim(), "ok");
}

#[tokio::test]
async fn exec_matches_rule() {
    let server = Server::start().await;
    let response = server.exec("node01", &["/usr/sbin/crm_mon", "-X"]).await;
    assert_eq!(response.exit_code, 0);
    assert_eq!(response.rule.as_deref(), Some("crm-mon"));
    let hosts: Vec<HostInfo> = server.get("/v1/hosts").await;
    let agent_id = &hosts[0].agent_id;
    assert_eq!(
        response.stdout,
        format!("maintenance=False host=node01 agent={agent_id} calls=0")
    );
    // The counter named by the rule increments after each match.
    let again = server.exec("node02", &["crm_mon", "-X"]).await;
    assert!(again.stdout.ends_with("calls=1"), "{}", again.stdout);
    let calls: Vec<CallRecord> = server.get("/v1/calls").await;
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].seq + 1, calls[1].seq);
    assert_eq!(calls[0].host, "node01");
    assert_eq!(calls[0].rule.as_deref(), Some("crm-mon"));
    assert_eq!(calls[0].exit_code, Some(0));
    assert!(
        calls[0].at.ends_with('Z') && calls[0].at.contains('T'),
        "{}",
        calls[0].at
    );
}

#[tokio::test]
async fn exec_no_rule_is_127_and_unmatched() {
    let server = Server::start().await;
    let response = server.exec("node01", &["frobnicate", "--now"]).await;
    assert_eq!(response.exit_code, 127);
    assert_eq!(response.stderr, "barbecue: no rule for frobnicate --now");
    assert_eq!(response.rule, None);
    let calls: Vec<CallRecord> = server.get("/v1/calls?unmatched=true").await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].rule, None);
    assert_eq!(calls[0].exit_code, Some(127));
}

#[tokio::test]
async fn exec_unknown_host_is_404() {
    let server = Server::start().await;
    let response = server
        .client
        .post(server.url("/v1/hosts/nope/exec"))
        .json(&json!({"argv": ["uptime"], "user": null, "stdin": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
}

#[tokio::test]
async fn exec_override_wins() {
    let server = Server::start().await;
    let overridden = server.exec("node01", &["uptime", "-p"]).await;
    assert_eq!(overridden.stdout, "raw override\n");
    assert_eq!(overridden.exit_code, 0);
    let plain = server.exec("node02", &["uptime", "-p"]).await;
    assert_eq!(plain.stdout, "up\n");
}

#[tokio::test]
async fn exec_effect_changes_state() {
    let server = Server::start().await;
    let before: StateView = server.get("/v1/state").await;
    assert_eq!(before.model["cluster"]["maintenance"], json!(false));
    let response = server.exec("node01", &["crm", "maintenance", "on"]).await;
    assert_eq!(response.stdout, "ok\n");
    let after: StateView = server.get("/v1/state").await;
    assert_eq!(after.model["cluster"]["maintenance"], json!(true));
    assert!(after.generation > before.generation);
    // Every node sees the change.
    let other = server.exec("node02", &["crm_mon", "-X"]).await;
    assert!(
        other.stdout.starts_with("maintenance=True"),
        "{}",
        other.stdout
    );
}

#[tokio::test]
async fn actions_and_patches_change_state() {
    let server = Server::start().await;
    let missing = server
        .client
        .post(server.url("/v1/actions/nope"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    let view: StateView = server.post("/v1/actions/maintain", json!({})).await;
    assert_eq!(view.model["cluster"]["maintenance"], json!(true));
    let before = view.generation;
    let view: StateView = server
        .post(
            "/v1/patches",
            json!([{"set": {"path": "cluster.maintenance", "value": false}}]),
        )
        .await;
    assert_eq!(view.model["cluster"]["maintenance"], json!(false));
    assert!(view.generation > before);
    let bad = server
        .client
        .post(server.url("/v1/patches"))
        .json(&json!([{"set": {"path": "cluster.name.x.y", "value": 1}}]))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
}

#[tokio::test]
async fn files_are_rendered_per_host() {
    let server = Server::start().await;
    let one: HostFiles = server.get("/v1/hosts/node01/files").await;
    assert_eq!(one.files.len(), 1);
    assert_eq!(one.files[0].path, "/etc/motd-node01");
    assert_eq!(one.files[0].mode, 0o644);
    let _: StateView = server
        .post(
            "/v1/patches",
            json!([{"set": {"path": "cluster.maintenance", "value": true}}]),
        )
        .await;
    let one: HostFiles = server.get("/v1/hosts/node01/files").await;
    let two: HostFiles = server.get("/v1/hosts/node02/files").await;
    assert_eq!(one.files.len(), 2);
    assert_eq!(one.files[1].path, "/etc/maintenance");
    assert_eq!(one.files[1].mode, 0o600);
    assert_eq!(two.files.len(), 1);
}

#[tokio::test]
async fn files_long_poll_wakes_on_patch() {
    let server = Server::start().await;
    let state: StateView = server.get("/v1/state").await;
    let url = server.url(&format!(
        "/v1/hosts/node01/files?after={}",
        state.generation
    ));
    let client = server.client.clone();
    let poll = tokio::spawn(async move {
        client
            .get(url)
            .send()
            .await
            .unwrap()
            .json::<HostFiles>()
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !poll.is_finished(),
        "the poll must wait while nothing changes"
    );
    let _: StateView = server
        .post(
            "/v1/patches",
            json!([{"set": {"path": "cluster.maintenance", "value": true}}]),
        )
        .await;
    let files = tokio::time::timeout(Duration::from_secs(5), poll)
        .await
        .expect("the poll wakes after the patch")
        .unwrap();
    assert!(files.generation > state.generation);
    assert_eq!(files.files.len(), 2);
}

#[tokio::test]
async fn files_long_poll_times_out_with_current_files() {
    let server = Server::start_with(Duration::from_millis(300)).await;
    let state: StateView = server.get("/v1/state").await;
    let files: HostFiles = server
        .get(&format!(
            "/v1/hosts/node01/files?after={}",
            state.generation
        ))
        .await;
    assert_eq!(files.generation, state.generation);
}

#[tokio::test]
async fn reset_changes_identity() {
    let server = Server::start().await;
    let before: Vec<HostInfo> = server.get("/v1/hosts").await;
    let state: StateView = server.get("/v1/state").await;
    let files: HostFiles = server.get("/v1/hosts/node01/files").await;
    server.exec("node01", &["crm_mon", "-X"]).await;
    let view: StateView = server.post("/v1/reset", json!({"salt": "other"})).await;
    assert_eq!(view.salt, "other");
    assert!(view.generation > state.generation);
    let after: Vec<HostInfo> = server.get("/v1/hosts").await;
    assert_ne!(before[0].machine_id, after[0].machine_id);
    assert_ne!(before[0].agent_id, after[0].agent_id);
    assert_eq!(after[0].sap_instances, vec!["00".to_string()]);
    assert!(after[1].sap_instances.is_empty());
    let new_files: HostFiles = server.get("/v1/hosts/node01/files").await;
    assert_eq!(new_files.identity_generation, files.identity_generation + 1);
    // Counters reset, the call log stays.
    let again = server.exec("node01", &["crm_mon", "-X"]).await;
    assert!(again.stdout.ends_with("calls=0"), "{}", again.stdout);
    let calls: Vec<CallRecord> = server.get("/v1/calls").await;
    assert_eq!(calls.len(), 2);
    let host: HostInfo = server.get("/v1/hosts/node01").await;
    assert_eq!(host, after[0]);
}

#[tokio::test]
async fn soap_wraps_envelope() {
    let server = Server::start().await;
    let request = r#"<?xml version="1.0"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/">
  <SOAP-ENV:Header/>
  <SOAP-ENV:Body><SAPControl:GetProcessList xmlns:SAPControl="urn:SAPControl"/></SOAP-ENV:Body>
</SOAP-ENV:Envelope>"#;
    let response = server
        .client
        .post(server.url("/v1/hosts/node01/soap/00"))
        .body(request)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(
        response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/xml")
    );
    let body = response.text().await.unwrap();
    assert!(body.contains("<SOAP-ENV:Envelope"), "{body}");
    assert!(
        body.contains("http://schemas.xmlsoap.org/soap/envelope/"),
        "{body}"
    );
    assert!(
        body.contains("<SOAP-ENV:Body><SAPControl:GetProcessListResponse><instance>00</instance>"),
        "{body}"
    );
    let calls: Vec<CallRecord> = server.get("/v1/calls?kind=soap").await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].summary, "00 GetProcessList");
    assert_eq!(calls[0].rule.as_deref(), Some("process-list"));
    let execs: Vec<CallRecord> = server.get("/v1/calls?kind=exec").await;
    assert!(execs.is_empty());
}

/// fakehost holds a SOAP answer until it has written the files of the model that the answer
/// comes from, so the agent never reads an answer that is ahead of the files.
#[tokio::test]
async fn a_soap_answer_names_the_generation_of_the_model_after_the_call() {
    let server = Server::start().await;
    let envelope = |operation: &str| {
        format!(
            r#"<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><SAPControl:{operation} xmlns:SAPControl="urn:SAPControl"/></SOAP-ENV:Body></SOAP-ENV:Envelope>"#
        )
    };
    let generation = |response: &reqwest::Response| -> u64 {
        response.headers()[barbecue_core::api::GENERATION_HEADER]
            .to_str()
            .unwrap()
            .parse()
            .unwrap()
    };
    let before: StateView = server.get("/v1/state").await;
    let read = server
        .client
        .post(server.url("/v1/hosts/node01/soap/00"))
        .body(envelope("GetProcessList"))
        .send()
        .await
        .unwrap();
    assert_eq!(generation(&read), before.generation);
    // The effect of the call changes the model, and the answer names the new generation.
    let start = server
        .client
        .post(server.url("/v1/hosts/node01/soap/00"))
        .body(envelope("Start"))
        .send()
        .await
        .unwrap();
    let after: StateView = server.get("/v1/state").await;
    assert!(after.generation > before.generation);
    assert_eq!(generation(&start), after.generation);
}

#[tokio::test]
async fn soap_unknown_operation_is_a_fault_and_unmatched() {
    let server = Server::start().await;
    let response = server
        .client
        .post(server.url("/v1/hosts/node01/soap/00"))
        .body("<e:Envelope xmlns:e='x'><e:Body><Nope/></e:Body></e:Envelope>")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 500);
    assert!(response.text().await.unwrap().contains("Fault"));
    let calls: Vec<CallRecord> = server.get("/v1/calls?unmatched=true").await;
    assert_eq!(calls.len(), 1);
}

/// A rule with a `fault` answers the SOAP fault of sapstartsrv, and the call is matched.
#[tokio::test]
async fn a_fault_rule_answers_a_soap_fault_and_counts_as_matched() {
    let server = Server::start().await;
    let response = server
        .client
        .post(server.url("/v1/hosts/node01/soap/00"))
        .body("<e:Envelope xmlns:e='x'><e:Body><HACheckConfig/></e:Body></e:Envelope>")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 500);
    let body = response.text().await.unwrap();
    assert!(
        body.contains("<faultstring>no HA interface on node01 instance 00</faultstring>"),
        "{body}"
    );
    let unmatched: Vec<CallRecord> = server.get("/v1/calls?unmatched=true").await;
    assert!(unmatched.is_empty(), "{unmatched:?}");
    let calls: Vec<CallRecord> = server.get("/v1/calls?kind=soap").await;
    assert_eq!(calls.last().unwrap().rule.as_deref(), Some("no-ha"));
}

#[tokio::test]
async fn template_error_is_500_and_recorded() {
    let server = Server::start().await;
    let response = server
        .client
        .post(server.url("/v1/hosts/node01/exec"))
        .json(&json!({"argv": ["broken"], "user": null, "stdin": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 500);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["template"], json!("broken.j2"));
    assert!(body["error"].as_str().unwrap().contains("nope"), "{body}");
    let calls: Vec<CallRecord> = server.get("/v1/calls").await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].exit_code, None);
    assert_eq!(calls[0].rule.as_deref(), Some("broken"));
    // The controller keeps running.
    let ok = server.exec("node01", &["uptime"]).await;
    assert_eq!(ok.exit_code, 0);
}

#[tokio::test]
async fn agent_config_503_then_yaml() {
    let server = Server::start().await;
    let response = server
        .client
        .get(server.url("/v1/hosts/node01/agent-config"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 503);
    let put = server
        .client
        .put(server.url("/v1/agent-settings"))
        .json(&json!({
            "server_url": "http://web:4000",
            "api_key": "secret",
            "facts_service_url": "amqp://guest:guest@rabbitmq:5672",
            "log_level": "debug"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), 204);
    let response = server
        .client
        .get(server.url("/v1/hosts/node01/agent-config"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(
        response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/yaml")
    );
    let yaml: Value = serde_yaml_ng::from_str(&response.text().await.unwrap()).unwrap();
    // The agent runs its saptune and subscription discoveries every 900 s by default. The
    // fake model can change at any time, so the hosts run them as often as the agent allows,
    // at most every 10 s: subscription has a minimum of 20 s. The others keep their 10 s.
    assert_eq!(
        yaml,
        json!({
            "server-url": "http://web:4000",
            "api-key": "secret",
            "facts-service-url": "amqp://guest:guest@rabbitmq:5672",
            "log-level": "debug",
            "cluster-discovery-period": "10s",
            "sapsystem-discovery-period": "10s",
            "cloud-discovery-period": "10s",
            "host-discovery-period": "10s",
            "subscription-discovery-period": "20s",
            "saptune-discovery-period": "10s"
        })
    );
}

#[tokio::test]
async fn calls_filter_unmatched() {
    let server = Server::start().await;
    server.exec("node01", &["uptime"]).await;
    server.exec("node01", &["nothing"]).await;
    server.exec("node02", &["uptime"]).await;
    let all: Vec<CallRecord> = server.get("/v1/calls").await;
    assert_eq!(all.len(), 3);
    let unmatched: Vec<CallRecord> = server.get("/v1/calls?unmatched=true").await;
    assert_eq!(unmatched.len(), 1);
    assert_eq!(unmatched[0].summary, "nothing");
    let matched: Vec<CallRecord> = server.get("/v1/calls?unmatched=false").await;
    assert_eq!(matched.len(), 2);
    let node02: Vec<CallRecord> = server.get("/v1/calls?host=node02").await;
    assert_eq!(node02.len(), 1);
    let after: Vec<CallRecord> = server.get(&format!("/v1/calls?after={}", all[1].seq)).await;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].seq, all[2].seq);
}

#[tokio::test]
async fn override_rejects_traversal() {
    let server = Server::start().await;
    let scenario = server._dir.path().join("demo");
    write(&scenario.join("overrides/secret"), "SECRET");
    write(&scenario.join("secret"), "SECRET");
    for argv in [
        vec!["..", "secret"],
        vec![".", "secret"],
        vec!["uptime", ".."],
        vec!["..", ".."],
    ] {
        let response = server.exec("node01", &argv).await;
        assert!(!response.stdout.contains("SECRET"), "{argv:?}");
        if argv[0] == "uptime" {
            assert_eq!(response.stdout, "up\n", "the normal rule answers");
        } else {
            assert_eq!(response.exit_code, 127, "{argv:?}");
        }
    }
    let response = server
        .client
        .post(server.url("/v1/hosts/..%2f..%2fdemo/exec"))
        .json(&json!({"argv": ["secret"], "user": null, "stdin": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
}

#[tokio::test]
async fn reset_rejects_scenario_outside_root() {
    let server = Server::start().await;
    let outside = TempDir::new().unwrap();
    write(&outside.path().join("other/scenario.yaml"), SCENARIO);
    for scenario in [
        outside.path().join("other").to_string_lossy().into_owned(),
        "../".to_string(),
        "demo/../../".to_string(),
    ] {
        let response = server
            .client
            .post(server.url("/v1/reset"))
            .json(&json!({ "scenario": scenario }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400, "{scenario}");
    }
    // A name inside the root, and the absolute path of it, are fine.
    let view: StateView = server.post("/v1/reset", json!({"scenario": "demo"})).await;
    assert_eq!(view.scenario, "demo");
    let absolute = server._dir.path().join("demo");
    let view: StateView = server
        .post("/v1/reset", json!({"scenario": absolute}))
        .await;
    assert_eq!(view.scenario, "demo");
}

#[tokio::test]
async fn token_required_when_set() {
    let server = Server::start_configured(Duration::from_secs(25), Some("s3cret")).await;
    for path in ["/v1/state", "/v1/hosts/node01/agent-config", "/v1/calls"] {
        let none = server.client.get(server.url(path)).send().await.unwrap();
        assert_eq!(none.status(), 401, "{path}");
        let wrong = server
            .client
            .get(server.url(path))
            .bearer_auth("nope")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), 401, "{path}");
    }
    let post = server
        .client
        .post(server.url("/v1/reset"))
        .send()
        .await
        .unwrap();
    assert_eq!(post.status(), 401);
    let ok = server
        .client
        .get(server.url("/v1/state"))
        .bearer_auth("s3cret")
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
}

#[tokio::test]
async fn healthz_open_with_token() {
    let server = Server::start_configured(Duration::from_secs(25), Some("s3cret")).await;
    let response = server
        .client
        .get(server.url("/healthz"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
}

#[tokio::test]
async fn counter_does_not_bump_generation() {
    let server = Server::start().await;
    let before: StateView = server.get("/v1/state").await;
    let first = server.exec("node01", &["crm_mon", "-X"]).await;
    let second = server.exec("node01", &["crm_mon", "-X"]).await;
    assert!(first.stdout.ends_with("calls=0"));
    assert!(second.stdout.ends_with("calls=1"));
    let after: StateView = server.get("/v1/state").await;
    assert_eq!(before.generation, after.generation);
}

#[tokio::test]
async fn files_after_ahead_returns_immediately() {
    let server = Server::start().await;
    let state: StateView = server.get("/v1/state").await;
    let url = format!("/v1/hosts/node01/files?after={}", state.generation + 1000);
    let files: HostFiles = tokio::time::timeout(Duration::from_secs(3), server.get(&url))
        .await
        .expect("must not wait");
    assert_eq!(files.generation, state.generation);
}

#[tokio::test]
async fn a_files_poll_records_the_synced_generation() {
    let server = Server::start_with(Duration::from_millis(50)).await;
    let before: HostInfo = server.get("/v1/hosts/node01").await;
    assert_eq!(before.synced_generation, None);
    let raw: Value = server.get("/v1/hosts/node01").await;
    assert_eq!(raw["synced_generation"], Value::Null);

    let state: StateView = server.get("/v1/state").await;
    let _: HostFiles = server
        .get(&format!(
            "/v1/hosts/node01/files?after={}",
            state.generation
        ))
        .await;
    let one: HostInfo = server.get("/v1/hosts/node01").await;
    let all: Vec<HostInfo> = server.get("/v1/hosts").await;
    assert_eq!(one.synced_generation, Some(state.generation));
    assert_eq!(all[0].synced_generation, Some(state.generation));
    // Another host that never polled stays unknown.
    assert_eq!(all[1].synced_generation, None);
}

#[tokio::test]
async fn the_first_poll_of_a_host_is_not_a_synced_generation() {
    let server = Server::start().await;
    // `fakehost` asks with `u64::MAX` before it has applied any file.
    let _: HostFiles = server
        .get(&format!("/v1/hosts/node01/files?after={}", u64::MAX))
        .await;
    let host: HostInfo = server.get("/v1/hosts/node01").await;
    assert_eq!(host.synced_generation, None);
}

/// `barbecue render` loads the scenario through `Controller::load` too, so this covers both.
#[tokio::test]
async fn the_controller_loads_the_rules_directory_and_library_actions() {
    use barbecue::controller::{Controller, LONG_POLL};
    let dir = TempDir::new().unwrap();
    let scenario = dir.path().join("scenarios/lib");
    let templates = dir.path().join("templates");
    write(&scenario.join("scenario.yaml"), SCENARIO);
    write(
        &scenario.join("actions.yaml"),
        "maintain:\n  use: cluster-maintenance\n  with: { on: true }\n",
    );
    write(
        &templates.join("rules/cluster.yaml"),
        "commands:\n  - id: crm-maintenance\n    command: crm\n    args: { exact: [maintenance] }\n    template: cluster/maintenance.j2\n",
    );
    write(
        &templates.join("cluster/maintenance.j2"),
        "{{ at(model, 'cluster.maintenance') | tojson }}",
    );
    write(
        &templates.join("actions/library/cluster.yaml"),
        "cluster-maintenance:\n  - set: { path: cluster.maintenance, value: \"{{ params.on }}\" }\n",
    );
    let controller = Controller::load(&scenario, &templates, None, None, LONG_POLL).unwrap();
    async fn maintenance(controller: &Controller) -> ExecResponse {
        let request = ExecRequest {
            argv: vec!["crm".into(), "maintenance".into()],
            user: None,
            stdin: None,
        };
        controller.exec("node01", request).await.unwrap()
    }
    let before = maintenance(&controller).await;
    assert_eq!(before.rule.as_deref(), Some("crm-maintenance"));
    assert_eq!(before.stdout, "false");
    let state = controller.action("maintain").await.unwrap();
    assert_eq!(state.model["cluster"]["maintenance"], json!(true));
    assert_eq!(maintenance(&controller).await.stdout, "true");
}

const PROMOTE: &str = r#"
promote:
  - set: { path: "hosts[name={{ model.hana.primary }}].role", value: secondary }
  - set: { path: hana.primary, value: "{{ params.to }}" }
  - set: { path: "hosts[name={{ params.to }}].role", value: primary }
saptune-solution:
  - set: { path: "hosts[name={{ params.host }}].saptune.solution", value: "{{ params.solution }}" }
"#;

fn library_controller(dir: &TempDir, effect_rule: bool) -> barbecue::controller::Controller {
    use barbecue::controller::{Controller, LONG_POLL};
    let scenario = dir.path().join("scenarios/lib");
    let templates = dir.path().join("templates");
    write(
        &scenario.join("scenario.yaml"),
        "name: lib\nhosts:\n  - name: node01\n    role: primary\n    saptune: { solution: HANA }\n  - name: node02\n    role: secondary\n    saptune: { solution: HANA }\nhana: { sid: PRD, primary: node01 }\n",
    );
    write(
        &scenario.join("actions.yaml"),
        "failover:\n  use: promote\n  with: { to: node02 }\nfailback:\n  use: promote\n  with: { to: node01 }\n",
    );
    write(&templates.join("actions/library/hana.yaml"), PROMOTE);
    if !effect_rule {
        return Controller::load(&scenario, &templates, None, None, LONG_POLL).unwrap();
    }
    write(
        &templates.join("rules/saptune.yaml"),
        r#"commands:
  - id: saptune-solution-apply
    command: saptune
    args: { regex: '^solution apply \S+$' }
    stdout: "applied\n"
    effects:
      - use: saptune-solution
        with: { host: "{{ host.name }}", solution: "{{ args[2] }}" }
"#,
    );
    Controller::load(&scenario, &templates, None, None, LONG_POLL).unwrap()
}

/// A library action reads the model when it runs, not when the scenario loads.
#[tokio::test]
async fn a_library_action_reads_the_model_when_it_runs() {
    let dir = TempDir::new().unwrap();
    let controller = library_controller(&dir, false);
    controller.action("failover").await.unwrap();
    let state = controller.action("failback").await.unwrap();
    let roles: Vec<&Value> = state.model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| &h["role"])
        .collect();
    assert_eq!(roles, [&json!("primary"), &json!("secondary")]);
    assert_eq!(state.model["hana"]["primary"], json!("node01"));
}

/// A rule effect fills the parameters of a library action from the call.
#[tokio::test]
async fn a_rule_effect_uses_a_library_action_with_the_call_arguments() {
    let dir = TempDir::new().unwrap();
    let controller = library_controller(&dir, true);
    let request = ExecRequest {
        argv: ["saptune", "solution", "apply", "S4HANA-DBSERVER"]
            .map(String::from)
            .to_vec(),
        user: None,
        stdin: None,
    };
    let reply = controller.exec("node01", request).await.unwrap();
    assert_eq!(reply.stdout, "applied\n");
    let state = controller.state().await;
    assert_eq!(
        state.model["hosts"][0]["saptune"]["solution"],
        json!("S4HANA-DBSERVER")
    );
    // The other host keeps its own solution.
    assert_eq!(
        state.model["hosts"][1]["saptune"]["solution"],
        json!("HANA")
    );
}

/// A rule whose `when` is false does not match: the call falls through to the next rule, or
/// to "no rule".
#[tokio::test]
async fn a_false_when_lets_the_call_fall_through() {
    use barbecue::controller::{Controller, LONG_POLL, SoapOutcome};
    let dir = TempDir::new().unwrap();
    let scenario = dir.path().join("scenarios/when");
    let templates = dir.path().join("templates");
    write(&scenario.join("scenario.yaml"), SCENARIO);
    write(
        &templates.join("rules/when.yaml"),
        r#"commands:
  - id: only-node01
    command: tool
    when: host.name == "node01"
    stdout: "first\n"
  - id: everyone-else
    command: tool
    stdout: "second\n"
  - id: never
    command: never
    when: "false"
    stdout: "never\n"
  - id: broken-when
    command: broken-when
    when: host.missing.key
    stdout: "unreachable\n"
soap:
  - id: plist-node01
    operation: GetProcessList
    when: host.name == "node01" and extra.instance == "00"
    template: plist.j2
"#,
    );
    write(&templates.join("plist.j2"), "<GetProcessListResponse/>");
    let controller = Controller::load(&scenario, &templates, None, None, LONG_POLL).unwrap();
    let exec = |host: &'static str, program: &'static str| {
        let controller = &controller;
        async move {
            let request = ExecRequest {
                argv: vec![program.into()],
                user: None,
                stdin: None,
            };
            controller.exec(host, request).await.unwrap()
        }
    };
    let reply = exec("node01", "tool").await;
    assert_eq!(
        (reply.stdout.as_str(), reply.rule.as_deref()),
        ("first\n", Some("only-node01"))
    );
    let reply = exec("node02", "tool").await;
    assert_eq!(
        (reply.stdout.as_str(), reply.rule.as_deref()),
        ("second\n", Some("everyone-else"))
    );
    let reply = exec("node01", "never").await;
    assert_eq!((reply.exit_code, reply.rule), (127, None));
    // A `when` that cannot be evaluated is an error that names the rule, not "no rule".
    let request = ExecRequest {
        argv: vec!["broken-when".into()],
        user: None,
        stdin: None,
    };
    let error = controller.exec("node01", request).await.unwrap_err();
    assert!(
        format!("{error:?}").contains("broken-when:when"),
        "{error:?}"
    );

    let request = r#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><SAPControl:GetProcessList xmlns:SAPControl="urn:SAPControl"/></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;
    assert!(matches!(
        controller.soap("node01", "00", request).await.unwrap(),
        SoapOutcome::Response(_)
    ));
    assert!(matches!(
        controller.soap("node02", "00", request).await.unwrap(),
        SoapOutcome::NoRule(_)
    ));
}

/// A host without SAP, saptune, cloud data and a cluster answers like a real host without
/// those tools: "no rule" (127) for every command and the SOAP fault, never a template error.
#[tokio::test]
async fn a_host_without_optional_sections_answers_no_rule() {
    use barbecue::controller::{Controller, LONG_POLL, SoapOutcome};
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = fs::read_to_string(root.join("scenarios/hana-scale-up/scenario.yaml")).unwrap();
    let mut model: Value = serde_yaml_ng::from_str(&text).unwrap();
    let bare = model["hosts"][1].as_object_mut().unwrap();
    for key in [
        "cloud",
        "subscription",
        "packages",
        "units",
        "saptune",
        "sap",
    ] {
        bare.remove(key);
    }
    model["clusters"][0]["nodes"] = json!(["node01"]);
    let dir = TempDir::new().unwrap();
    let scenario = dir.path().join("scenarios/bare");
    write(&scenario.join("scenario.yaml"), &model.to_string());
    let controller =
        Controller::load(&scenario, &root.join("templates"), None, None, LONG_POLL).unwrap();
    let sap = "/usr/sap/PRD/HDB00/exe";
    let mut commands = vec![
        "/usr/sbin/crm_mon -X --inactive".to_string(),
        "/usr/sbin/crm_mon -1".into(),
        "cibadmin --query --local".into(),
        "/usr/sbin/crmadmin -qD".into(),
        "/usr/sbin/crmadmin -qS node01".into(),
        "sbd -d /dev/vdb dump".into(),
        "sbd -d /dev/vdb list".into(),
        "corosync-cmapctl -b".into(),
        "dmidecode -s system-manufacturer".into(),
        "dmidecode".into(),
        "systemd-detect-virt".into(),
        "SUSEConnect -s".into(),
        "rpm -q --qf %{VERSION} saptune".into(),
        "saptune --format json status".into(),
        "saptune --format json status --non-compliance-check".into(),
        "saptune --format json solution applied".into(),
        "saptune solution apply HANA".into(),
        "saptune solution revert HANA".into(),
        "saptune solution change --force HANA".into(),
        "crm configure get_property -t maintenance-mode".into(),
        "crm maintenance on".into(),
        "crm maintenance off".into(),
        "/usr/sbin/crm resource refresh".into(),
        "sappfpar all pf=/usr/sap/PRD/SYS/profile/DEFAULT.PFL".into(),
        format!("{sap}/hdbnsutil -sr_state -sapcontrol=1"),
        format!("python {sap}/python_support/landscapeHostConfiguration.py --sapcontrol=1"),
        format!("python {sap}/python_support/systemReplicationStatus.py --sapcontrol=1"),
        "@systemd GetAll pacemaker.service".into(),
    ];
    // The package_version gatherer passes its format as one argument with newlines.
    let package_version = |name: &str| -> Vec<String> {
        [
            "rpm",
            "-q",
            "--qf",
            "VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n",
            name,
        ]
        .map(String::from)
        .to_vec()
    };
    commands.push(package_version("pacemaker").join(" "));
    for line in &commands {
        for (host, answers) in [("node01", true), ("node02", false)] {
            let argv = if line.starts_with("rpm -q --qf VERSION=") {
                package_version("pacemaker")
            } else {
                line.split(' ').map(String::from).collect()
            };
            let request = ExecRequest {
                argv,
                user: Some("prdadm".into()),
                stdin: None,
            };
            let reply = controller
                .exec(host, request)
                .await
                .unwrap_or_else(|e| panic!("{host} {line}: {e:?}"));
            if answers {
                assert!(reply.rule.is_some(), "{host} {line}: no rule");
            } else {
                assert_eq!((reply.exit_code, reply.rule), (127, None), "{host} {line}");
            }
        }
    }
    for operation in [
        "GetInstanceProperties",
        "GetProcessList",
        "GetSystemInstanceList",
    ] {
        let request = format!(
            r#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><SAPControl:{operation} xmlns:SAPControl="urn:SAPControl"/></SOAP-ENV:Body></SOAP-ENV:Envelope>"#
        );
        let outcome = controller
            .soap("node02", "00", &request)
            .await
            .unwrap_or_else(|e| panic!("node02 {operation}: {e:?}"));
        assert!(
            matches!(outcome, SoapOutcome::NoRule(_)),
            "node02 {operation}"
        );
        // An instance number that the host does not have gets the fault too.
        let outcome = controller.soap("node01", "42", &request).await.unwrap();
        assert!(
            matches!(outcome, SoapOutcome::NoRule(_)),
            "node01 42 {operation}"
        );
    }
}

/// A second stack runs on another subnet: the controller moves the host IPs of the model
/// into it, so its answers name the addresses that the containers really have.
#[tokio::test]
async fn host_ips_come_from_the_subnet() {
    let server = Server::start_full(Duration::from_secs(25), None, Some("10.10.5.0/24")).await;
    let hosts: Vec<HostInfo> = server.get("/v1/hosts").await;
    let ips: Vec<&str> = hosts.iter().map(|h| h.ip.as_str()).collect();
    assert_eq!(ips, ["10.10.5.11", "10.10.5.12"]);
    let state: StateView = server.get("/v1/state").await;
    assert_eq!(state.model["hosts"][0]["ip"], "10.10.5.11");

    // A reset reloads the scenario and moves the IPs again.
    let after: StateView = server.post("/v1/reset", json!({ "salt": "other" })).await;
    assert_eq!(after.model["hosts"][1]["ip"], "10.10.5.12");
}

/// A discovery payload of web 3.2.0 `test/fixtures/scenarios/hana-scale-up-angi`.
fn fixture(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/photofinish/hana-scale-up-angi")
        .join(name);
    serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap()
}

const HOST_DISCOVERY: &str = "4b67842f-ccf7-46a4-a344-9e918648b117_host_discovery.json";

impl Server {
    async fn put_settings(&self, api_key: &str) {
        let response = self
            .client
            .put(self.url("/v1/agent-settings"))
            .json(&json!({
                "server_url": "http://controller:24900",
                "api_key": api_key,
                "facts_service_url": "amqp://trento:x@rabbitmq:5672",
                "log_level": "info",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 204);
    }

    async fn agent_id(&self, host: &str) -> String {
        let info: HostInfo = self.get(&format!("/v1/hosts/{host}")).await;
        info.agent_id
    }

    /// What the agent v3.2.0 collector client sends (internal/discovery/collector/client.go).
    async fn collect(&self, api_key: Option<&str>, body: &Value) -> reqwest::StatusCode {
        let mut request = self.client.post(self.url("/api/v1/collect")).json(body);
        if let Some(key) = api_key {
            request = request.header("X-Trento-Apikey", key);
        }
        request.send().await.unwrap().status()
    }
}

#[tokio::test]
async fn a_collected_fixture_payload_appears_under_collected() {
    let server = Server::start().await;
    server.put_settings("agent-key").await;
    let agent_id = server.agent_id("node01").await;
    let payload = fixture(HOST_DISCOVERY)["payload"].clone();
    let body = json!({
        "agent_id": agent_id,
        "discovery_type": "host_discovery",
        "payload": payload,
    });
    assert_eq!(server.collect(Some("agent-key"), &body).await, 202);

    let collected: Vec<CollectedPayload> = server.get("/v1/collected").await;
    assert_eq!(collected.len(), 1);
    assert_eq!(collected[0].host.as_deref(), Some("node01"));
    assert_eq!(collected[0].agent_id, agent_id);
    assert_eq!(collected[0].discovery_type, "host_discovery");
    assert_eq!(collected[0].count, 1);
    assert_eq!(collected[0].payload, payload);

    // The controller keeps the last payload of a host and type, and counts them.
    let mut changed = body.clone();
    changed["payload"]["cpu_count"] = json!(64);
    assert_eq!(server.collect(Some("agent-key"), &changed).await, 202);
    let one: CollectedPayload = server.get("/v1/collected/node01/host_discovery").await;
    assert_eq!(one.count, 2);
    assert_eq!(one.payload["cpu_count"], 64);

    let missing = server
        .client
        .get(server.url("/v1/collected/node01/cloud_discovery"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
}

#[tokio::test]
async fn collect_and_heartbeat_check_the_api_key() {
    let server = Server::start().await;
    let agent_id = server.agent_id("node01").await;
    let body = json!({
        "agent_id": agent_id,
        "discovery_type": "host_discovery",
        "payload": fixture(HOST_DISCOVERY)["payload"],
    });
    // No agent settings yet, so no key is right.
    assert_eq!(server.collect(Some("agent-key"), &body).await, 401);

    server.put_settings("agent-key").await;
    assert_eq!(server.collect(Some("wrong"), &body).await, 401);
    assert_eq!(server.collect(None, &body).await, 401);
    let collected: Vec<CollectedPayload> = server.get("/v1/collected").await;
    assert!(collected.is_empty());

    let heartbeat = |key: &'static str| {
        server
            .client
            .post(server.url(&format!("/api/v1/hosts/{agent_id}/heartbeat")))
            .header("X-Trento-Apikey", key)
            .send()
    };
    assert_eq!(heartbeat("wrong").await.unwrap().status(), 401);
    assert_eq!(heartbeat("agent-key").await.unwrap().status(), 204);
}

/// The agent sends its API key, not the controller token. The collected payloads are
/// controller data, so they need the token.
#[tokio::test]
async fn the_agent_endpoints_take_the_api_key_and_collected_takes_the_token() {
    let server = Server::start_configured(Duration::from_secs(25), Some("tok")).await;
    let settings = server
        .client
        .put(server.url("/v1/agent-settings"))
        .bearer_auth("tok")
        .json(&json!({
            "server_url": "http://controller:24900",
            "api_key": "agent-key",
            "facts_service_url": "amqp://x",
            "log_level": "info",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(settings.status(), 204);
    let body = json!({
        "agent_id": "11111111-2222-3333-4444-555555555555",
        "discovery_type": "cloud_discovery",
        "payload": { "Provider": "kvm", "Metadata": null },
    });
    assert_eq!(server.collect(Some("agent-key"), &body).await, 202);

    let open = server
        .client
        .get(server.url("/v1/collected"))
        .send()
        .await
        .unwrap();
    assert_eq!(open.status(), 401);
    let with_token: Vec<CollectedPayload> = server
        .client
        .get(server.url("/v1/collected"))
        .bearer_auth("tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // An agent ID that no model host has stays under its own ID.
    assert_eq!(with_token[0].host, None);
    assert_eq!(
        with_token[0].agent_id,
        "11111111-2222-3333-4444-555555555555"
    );
}

/// A reset gives the hosts new identities: the payloads of the old ones are gone.
#[tokio::test]
async fn a_reset_forgets_the_collected_payloads() {
    let server = Server::start().await;
    server.put_settings("agent-key").await;
    let body = json!({
        "agent_id": server.agent_id("node02").await,
        "discovery_type": "host_discovery",
        "payload": fixture(HOST_DISCOVERY)["payload"],
    });
    assert_eq!(server.collect(Some("agent-key"), &body).await, 202);
    let _: StateView = server.post("/v1/reset", json!({ "salt": "next" })).await;
    let collected: Vec<CollectedPayload> = server.get("/v1/collected").await;
    assert!(collected.is_empty());
}

#[tokio::test]
async fn a_host_lists_its_extra_addresses() {
    let server = Server::start().await;
    let network: HostNetwork = server.get("/v1/hosts/node01/network").await;
    assert_eq!(network.addresses, ["10.90.1.27/24", "10.90.1.100/24"]);
    let none: HostNetwork = server.get("/v1/hosts/node02/network").await;
    assert!(none.addresses.is_empty());

    let _: StateView = server
        .post(
            "/v1/patches",
            json!([{ "set": { "path": "hosts.0.network.addresses", "value": ["10.90.1.27/24"] } }]),
        )
        .await;
    let after: HostNetwork = server.get("/v1/hosts/node01/network").await;
    assert_eq!(after.addresses, ["10.90.1.27/24"]);
    assert!(after.generation > network.generation);
}

impl Server {
    async fn metadata(
        &self,
        method: reqwest::Method,
        host: &str,
        path_and_query: &str,
        headers: &[(&str, &str)],
    ) -> (u16, String, String) {
        let mut request = self.client.request(
            method,
            self.url(&format!("/v1/hosts/{host}/metadata{path_and_query}")),
        );
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        (status, content_type, response.text().await.unwrap())
    }
}

/// The controller answers a metadata request from `cloud.metadata` of the host, through
/// the first metadata rule whose method, path and headers match.
#[tokio::test]
async fn metadata_comes_from_the_model_through_a_rule() {
    let server = Server::start().await;
    let get = reqwest::Method::GET;
    let (status, content_type, body) = server
        .metadata(
            get.clone(),
            "node01",
            "/metadata/instance?api-version=2021-02-01&format=json",
            &[("Metadata", "True")],
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(
        content_type.starts_with("application/json"),
        "{content_type}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({ "compute": { "name": "vm01" } })
    );

    // A template sees the method and the query.
    let (status, _, body) = server
        .metadata(get.clone(), "node01", "/latest/meta-data/ami-id?x=1", &[])
        .await;
    assert_eq!(status, 200);
    assert_eq!(body, "ami-0123 via GET x=1");

    let (status, _, body) = server
        .metadata(reqwest::Method::PUT, "node01", "/latest/api/token", &[])
        .await;
    assert_eq!((status, body.as_str()), (200, "token-of-node01"));
}

#[tokio::test]
async fn metadata_without_model_data_is_404() {
    let server = Server::start().await;
    let get = reqwest::Method::GET;
    // node02 has no cloud metadata.
    let (status, _, _) = server
        .metadata(
            get.clone(),
            "node02",
            "/metadata/instance",
            &[("Metadata", "true")],
        )
        .await;
    assert_eq!(status, 404);
    // A path the model does not hold.
    let (status, _, _) = server
        .metadata(
            get.clone(),
            "node01",
            "/metadata/other",
            &[("Metadata", "true")],
        )
        .await;
    assert_eq!(status, 404);
    // Azure answers only with the Metadata header: without it no rule matches.
    let (status, _, body) = server
        .metadata(get.clone(), "node01", "/metadata/instance", &[])
        .await;
    assert_eq!(status, 404);
    assert!(body.contains("/metadata/instance"), "{body}");
    // An unknown host.
    let (status, _, _) = server
        .metadata(get, "nope", "/metadata/instance", &[("Metadata", "true")])
        .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn exit_code_expr_reads_the_model_and_the_args() {
    let server = Server::start().await;
    let response = server.exec("node01", &["probe", "a"]).await;
    assert_eq!(response.stdout, "probed\n");
    assert_eq!(response.exit_code, 3);
    assert_eq!(response.rule.as_deref(), Some("exit-from-model"));
    assert_eq!(server.exec("node01", &["probe", "b"]).await.exit_code, 4);
    let _: StateView = server
        .post(
            "/v1/patches",
            json!([{"set": {"path": "cluster.maintenance", "value": true}}]),
        )
        .await;
    assert_eq!(server.exec("node01", &["probe", "a"]).await.exit_code, 0);
    let calls: Vec<CallRecord> = server.get("/v1/calls").await;
    let codes: Vec<Option<i32>> = calls.iter().map(|c| c.exit_code).collect();
    assert_eq!(codes, [Some(3), Some(4), Some(0)]);
}

#[tokio::test]
async fn exit_code_expr_that_is_not_an_integer_is_a_render_error_naming_the_rule() {
    let server = Server::start().await;
    let response = server
        .client
        .post(server.url("/v1/hosts/node01/exec"))
        .json(&json!({"argv": ["badexit"], "user": null, "stdin": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 500);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["template"], json!("exit-not-a-number:exit_code_expr"));
    assert!(
        body["error"].as_str().unwrap().contains("not an integer"),
        "{body}"
    );
    let calls: Vec<CallRecord> = server.get("/v1/calls").await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].rule.as_deref(), Some("exit-not-a-number"));
    assert_eq!(calls[0].exit_code, None);
}

impl Server {
    async fn collect_raw(&self, api_key: Option<&str>, body: &str) -> reqwest::StatusCode {
        let mut request = self
            .client
            .post(self.url("/api/v1/collect"))
            .header("Content-Type", "application/json")
            .body(body.to_string());
        if let Some(key) = api_key {
            request = request.header("X-Trento-Apikey", key);
        }
        request.send().await.unwrap().status()
    }
}

/// The key comes first: without the right key, the body is not even read.
#[tokio::test]
async fn a_wrong_api_key_is_401_even_with_a_bad_body() {
    let server = Server::start().await;
    server.put_settings("agent-key").await;
    assert_eq!(server.collect_raw(Some("wrong"), "not json").await, 401);
    assert_eq!(server.collect_raw(None, "{\"agent_id\": 1}").await, 401);
    // With the right key a bad body is the client's error.
    assert_eq!(server.collect_raw(Some("agent-key"), "not json").await, 400);
    assert_eq!(
        server
            .collect_raw(Some("agent-key"), "{\"agent_id\": \"a\"}")
            .await,
        400
    );
}

/// Agent settings with an empty API key accept no key, also not an empty header.
#[tokio::test]
async fn an_empty_api_key_never_matches() {
    let server = Server::start().await;
    server.put_settings("").await;
    let agent_id = server.agent_id("node01").await;
    let body = json!({
        "agent_id": agent_id,
        "discovery_type": "host_discovery",
        "payload": fixture(HOST_DISCOVERY)["payload"],
    });
    assert_eq!(server.collect(Some(""), &body).await, 401);
    assert_eq!(server.collect(None, &body).await, 401);
    let heartbeat = server
        .client
        .post(server.url(&format!("/api/v1/hosts/{agent_id}/heartbeat")))
        .header("X-Trento-Apikey", "")
        .send()
        .await
        .unwrap();
    assert_eq!(heartbeat.status(), 401);
}
