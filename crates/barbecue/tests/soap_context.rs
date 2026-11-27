// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! A SOAP rule sees the host, the instance number and the fields of the request body: its
//! `when`, its template and its effects.

use barbecue::controller::{Controller, LONG_POLL, SoapOutcome};
use serde_json::Value;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const SCENARIO: &str = "
name: soap
hosts:
  - name: node01
    sap_instances: [\"00\"]
  - name: node02
    sap_instances: [\"10\"]
";

const RULES: &str = r#"
soap:
  - id: start-system-abap
    operation: StartSystem
    when: extra.request.options == "SAPControl-ABAP-INSTANCES"
    template: started.j2
    effects:
      - use: started
        with: { host: "{{ host.name }}", instance: "{{ extra.instance }}", options: "{{ extra.request.options }}" }
  - id: start-system
    operation: StartSystem
    template: started.j2
"#;

const LIBRARY: &str = r#"
started:
  - set: { path: "hosts[name={{ params.host }}].started", value: "{{ params.instance }} {{ params.options }}" }
"#;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn controller(dir: &TempDir) -> Controller {
    let scenario = dir.path().join("scenarios/soap");
    let templates = dir.path().join("templates");
    write(&scenario.join("scenario.yaml"), SCENARIO);
    write(&templates.join("rules/test.yaml"), RULES);
    write(&templates.join("actions/library/test.yaml"), LIBRARY);
    write(
        &templates.join("started.j2"),
        "<StartSystemResponse xmlns=\"urn:SAPControl\"><!-- {{ host.name }} {{ extra.instance }} {{ extra.request.waittimeout | default('none') }} --></StartSystemResponse>",
    );
    Controller::load(&scenario, &templates, None, None, LONG_POLL).unwrap()
}

fn start_system(options: &str) -> String {
    format!(
        concat!(
            r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body>"#,
            r#"<StartSystem xmlns="urn:SAPControl"><options>{}</options><waittimeout>300</waittimeout>"#,
            r#"</StartSystem></soap:Body></soap:Envelope>"#
        ),
        options
    )
}

async fn call(c: &Controller, host: &str, instance: &str, xml: &str) -> String {
    match c.soap(host, instance, xml).await.unwrap() {
        SoapOutcome::Response(text) => text,
        SoapOutcome::NoRule(op) => panic!("no rule for {op}"),
    }
}

fn started(model: &Value, host: &str) -> Value {
    model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == host)
        .unwrap()["started"]
        .clone()
}

#[tokio::test]
async fn a_soap_rule_sees_the_request_fields_in_when_template_and_effects() {
    let dir = TempDir::new().unwrap();
    let c = controller(&dir);
    let answer = call(
        &c,
        "node02",
        "10",
        &start_system("SAPControl-ABAP-INSTANCES"),
    )
    .await;
    assert!(answer.contains("<!-- node02 10 300 -->"), "{answer}");
    let state = c.state().await;
    assert_eq!(
        started(&state.model, "node02"),
        "10 SAPControl-ABAP-INSTANCES"
    );
    assert_eq!(started(&state.model, "node01"), Value::Null);
    let calls = c.calls(&Default::default()).await;
    assert_eq!(calls[0].rule.as_deref(), Some("start-system-abap"));
}

#[tokio::test]
async fn another_option_falls_through_to_the_next_soap_rule() {
    let dir = TempDir::new().unwrap();
    let c = controller(&dir);
    call(
        &c,
        "node01",
        "00",
        &start_system("SAPControl-ALL-INSTANCES"),
    )
    .await;
    assert_eq!(started(&c.state().await.model, "node01"), Value::Null);
    let calls = c.calls(&Default::default()).await;
    assert_eq!(calls[0].rule.as_deref(), Some("start-system"));
}
