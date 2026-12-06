// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The SAP start and stop operators of agent v3.2.0 against the imported landscape
//! `single-hana-single-app`, offline: an application system HA1 (ASCS00 and D01 on
//! trento-vmnetweaver01) and a HANA database PRD (HDB00 on trento-hana01), no cluster.
//!
//! Each test replays the SOAP calls of one operator in its order (PLAN, COMMIT, VERIFY) through
//! a loaded controller, as the fake host forwards them, and checks the answers the way the
//! operator reads them. Discovery rounds of the agent (`common_agent::sap`) run in between, as
//! every 10 s on a real host: their GetProcessList calls drive the steps of a start or a stop,
//! and their payloads show what web reads.
//!
//! The operator checks copy agent v3.2.0 internal/operations/operator/sapinstancestart_v1.go
//! (`allProcessesInState`) and sapsystemstart_v1.go (`allInstancesInState`).

mod common_agent;

use barbecue::controller::{Controller, LONG_POLL, SoapOutcome};
use barbecue_core::model::Patch;
use barbecue_core::xml::tree_from_xml;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

const APP: &str = "trento-vmnetweaver01";
const DB: &str = "trento-hana01";
const GRAY: &str = "SAPControl-GRAY";
const YELLOW: &str = "SAPControl-YELLOW";
const GREEN: &str = "SAPControl-GREEN";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn controller() -> Controller {
    controller_of("single-hana-single-app")
}

fn controller_of(scenario: &str) -> Controller {
    let root = repo_root();
    Controller::load(
        &root.join("scenarios/photofinish").join(scenario),
        &root.join("templates"),
        None,
        None,
        LONG_POLL,
    )
    .unwrap()
}

/// The envelope of agent v3.2.0's SOAP client around one operation element.
fn envelope(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body>{body}</soap:Body></soap:Envelope>"#
    )
}

/// The answer of a SOAP call as an XML tree, or the reason it failed.
async fn call(c: &Controller, host: &str, number: &str, body: &str) -> Result<Value, String> {
    match c.soap(host, number, &envelope(body)).await {
        Ok(SoapOutcome::Response(xml)) => {
            let tree = tree_from_xml(&xml).map_err(|e| e.to_string())?;
            if find(&tree, "Fault").is_some() {
                Err(format!("SOAP fault: {xml}"))
            } else {
                Ok(tree)
            }
        }
        Ok(SoapOutcome::NoRule(op)) => Err(format!("no rule for {op}")),
        Ok(SoapOutcome::Fault(text)) => Err(format!("SOAP fault of a rule: {text}")),
        Err(e) => Err(format!("{e:?}")),
    }
}

fn local_name(tag: &str) -> &str {
    tag.rsplit(':').next().unwrap_or(tag)
}

fn find<'a>(element: &'a Value, name: &str) -> Option<&'a Value> {
    if element["tag"].as_str().map(local_name) == Some(name) {
        return Some(element);
    }
    element["children"]
        .as_array()?
        .iter()
        .find_map(|c| find(c, name))
}

/// The `<item>` children of the list element `list`, each as a map of field texts.
fn items(response: &Value, list: &str) -> Vec<Map<String, Value>> {
    let Some(list) = find(response, list) else {
        return Vec::new();
    };
    list["children"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["tag"].as_str().map(local_name) == Some("item"))
        .map(|item| {
            item["children"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| {
                    (
                        local_name(f["tag"].as_str().unwrap_or_default()).to_string(),
                        json!(f["text"].as_str().unwrap_or_default()),
                    )
                })
                .collect()
        })
        .collect()
}

/// The dispstatus of every process, in order.
async fn process_states(c: &Controller, host: &str, number: &str) -> Vec<String> {
    let answer = call(
        c,
        host,
        number,
        r#"<GetProcessList xmlns="urn:SAPControl"/>"#,
    )
    .await
    .unwrap();
    items(&answer, "process")
        .iter()
        .map(|p| p["dispstatus"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// `allProcessesInState`: a non-empty list whose processes all have the state.
fn all_in(states: &[String], state: &str) -> bool {
    !states.is_empty() && states.iter().all(|s| s == state)
}

/// The one state of a process list (`mixed` when they differ), to compare sequences.
fn summary(states: &[String]) -> String {
    match states.first() {
        Some(first) if states.iter().all(|s| s == first) => first.clone(),
        Some(_) => "mixed".into(),
        None => "empty".into(),
    }
}

/// The filter of `allInstancesInState` for an option.
fn feature_filter(option: &str) -> &'static str {
    match option {
        "SAPControl-ALL-INSTANCES" => "",
        "SAPControl-ABAP-INSTANCES" => "ABAP",
        "SAPControl-J2EE-INSTANCES" => "J2EE",
        "SAPControl-SCS-INSTANCES" => "MESSAGESERVER",
        "SAPControl-ENQREP-INSTANCES" => "ENQREP",
        other => panic!("the agent never sends {other}"),
    }
}

/// `allInstancesInState`: every item of GetSystemInstanceList whose features contain the
/// filter of the option has the state. An empty selection is in every state.
async fn instances_in(c: &Controller, host: &str, number: &str, option: &str, state: &str) -> bool {
    let answer = call(
        c,
        host,
        number,
        r#"<GetSystemInstanceList xmlns="urn:SAPControl"/>"#,
    )
    .await
    .unwrap();
    items(&answer, "instance")
        .iter()
        .filter(|i| {
            i["features"]
                .as_str()
                .unwrap_or_default()
                .contains(feature_filter(option))
        })
        .all(|i| i["dispstatus"] == state)
}

async fn start(c: &Controller, host: &str, number: &str) {
    call(c, host, number, r#"<Start xmlns="urn:SAPControl"/>"#)
        .await
        .unwrap();
}

async fn stop(c: &Controller, host: &str, number: &str) {
    // softtimeout and IsSystemStop are 0, so omitempty leaves them out (webservice.go).
    call(c, host, number, r#"<Stop xmlns="urn:SAPControl"/>"#)
        .await
        .unwrap();
}

async fn start_system(c: &Controller, host: &str, number: &str, option: &str) {
    call(
        c,
        host,
        number,
        &format!(
            r#"<StartSystem xmlns="urn:SAPControl"><options>{option}</options><waittimeout>300</waittimeout></StartSystem>"#
        ),
    )
    .await
    .unwrap();
}

async fn stop_system(c: &Controller, host: &str, number: &str, option: &str) {
    call(
        c,
        host,
        number,
        &format!(r#"<StopSystem xmlns="urn:SAPControl"><options>{option}</options></StopSystem>"#),
    )
    .await
    .unwrap();
}

/// One discovery round of the agent on `host`: the instances of its SAP systems by name.
async fn discover(c: &Controller, host: &str) -> Map<String, Value> {
    let systems = common_agent::sap::sap_system_discovery(c, host).await;
    systems
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["Instances"].as_array().unwrap().iter())
        .map(|i| (i["Name"].as_str().unwrap().to_string(), i.clone()))
        .collect()
}

/// The dispstatus that web reads for an instance: its item with currentInstance.
fn web_status(instance: &Value) -> String {
    instance["SAPControl"]["Instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["currentInstance"] == true)
        .map_or_else(
            || "no current instance".to_string(),
            |i| i["dispstatus"].as_str().unwrap().to_string(),
        )
}

/// The dispstatus of every item of the instance's system list, by `<hostname>/<nr>`.
fn list_states(instance: &Value) -> Vec<(String, String)> {
    instance["SAPControl"]["Instances"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                format!(
                    "{}/{:02}",
                    i["hostname"].as_str().unwrap(),
                    i["instanceNr"].as_i64().unwrap()
                ),
                i["dispstatus"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// What a spec's `given` writes to start from a stopped instance (see the sap-control
/// library actions): a command that is done.
fn stopped(sid: &str, keys: &[&str]) -> Patch {
    Patch::Append {
        path: "sap_control.commands".into(),
        value: json!({ "id": 0, "sid": sid, "select": keys, "target": GRAY, "step": "done" }),
    }
}

#[tokio::test]
async fn sap_instance_stop_goes_yellow_then_gray_one_poll_at_a_time() {
    let c = controller();
    let before = discover(&c, APP).await;
    assert_eq!(web_status(&before["D01"]), GREEN);

    // PLAN: not stopped yet.
    assert!(!all_in(&process_states(&c, APP, "01").await, GRAY));
    // COMMIT, then VERIFY polls until every process is GRAY.
    stop(&c, APP, "01").await;
    let mut seen = Vec::new();
    for _ in 0..5 {
        let states = process_states(&c, APP, "01").await;
        seen.push(summary(&states));
        if all_in(&states, GRAY) {
            break;
        }
    }
    assert_eq!(seen, [GREEN, YELLOW, GRAY]);

    // Web reads D01 stopped and ASCS00 running, and ASCS00's list shows D01 stopped.
    let after = discover(&c, APP).await;
    assert_eq!(web_status(&after["D01"]), GRAY);
    assert_eq!(web_status(&after["ASCS00"]), GREEN);
    assert_eq!(
        list_states(&after["ASCS00"]),
        [
            ("sapha1as/00".to_string(), GREEN.to_string()),
            ("sapha1pas/01".to_string(), GRAY.to_string())
        ]
    );
    // A stopped ABAP instance lists its processes, GRAY and stopped, without times.
    let processes = after["D01"]["SAPControl"]["Processes"].as_array().unwrap();
    assert_eq!(processes.len(), 4);
    for (p, b) in processes
        .iter()
        .zip(before["D01"]["SAPControl"]["Processes"].as_array().unwrap())
    {
        assert_eq!(p["name"], b["name"]);
        assert_eq!(p["pid"], b["pid"]);
        assert_eq!(p["dispstatus"], GRAY);
        assert_eq!(p["textstatus"], "Stopped");
        assert!(p.get("starttime").is_none() && p.get("elapsedtime").is_none());
    }
    // ASCS00 runs as before.
    assert_eq!(
        after["ASCS00"]["SAPControl"]["Processes"],
        before["ASCS00"]["SAPControl"]["Processes"]
    );
}

#[tokio::test]
async fn sap_instance_start_goes_yellow_then_green_and_restores_the_imported_answers() {
    let c = controller();
    let original = discover(&c, APP).await;
    c.patches(&[stopped("HA1", &["sapha1pas/01"])])
        .await
        .unwrap();
    assert_eq!(web_status(&discover(&c, APP).await["D01"]), GRAY);

    assert!(!all_in(&process_states(&c, APP, "01").await, GREEN));
    start(&c, APP, "01").await;
    let mut seen = Vec::new();
    for _ in 0..5 {
        let states = process_states(&c, APP, "01").await;
        seen.push(summary(&states));
        if all_in(&states, GREEN) {
            break;
        }
    }
    assert_eq!(seen, [GRAY, YELLOW, GREEN]);
    // Started again, the instance answers as imported.
    assert_eq!(discover(&c, APP).await, original);
}

#[tokio::test]
async fn the_sapcontrol_file_follows_the_status_so_the_agent_finds_the_current_instance() {
    let c = controller();
    let dir = "/usr/sap/HA1/SYS/global/sapcontrol/";
    let names = |files: std::collections::BTreeMap<String, Vec<u8>>| -> Vec<String> {
        files
            .into_keys()
            .filter_map(|p| p.strip_prefix(dir).map(str::to_string))
            .collect()
    };
    assert!(
        names(common_agent::raw_files(&c, APP).await)
            .contains(&"3_50113_50114_ABAP|GATEWAY|ICMAN|IGS_2_01_sapha1pas".to_string())
    );
    stop(&c, APP, "01").await;
    process_states(&c, APP, "01").await;
    assert!(
        names(common_agent::raw_files(&c, APP).await)
            .contains(&"3_50113_50114_ABAP|GATEWAY|ICMAN|IGS_3_01_sapha1pas".to_string())
    );
    process_states(&c, APP, "01").await;
    let files = names(common_agent::raw_files(&c, APP).await);
    assert!(files.contains(&"3_50113_50114_ABAP|GATEWAY|ICMAN|IGS_1_01_sapha1pas".to_string()));
    assert!(files.contains(&"1_50013_50014_MESSAGESERVER|ENQUE_2_00_sapha1as".to_string()));
}

/// Discovery rounds on `host` until the operator check holds, at most `rounds`. Returns the
/// web status of `watch` after each round.
async fn rounds_until(
    c: &Controller,
    host: &str,
    number: &str,
    option: &str,
    state: &str,
    watch: &str,
    rounds: usize,
) -> Vec<String> {
    let mut seen = Vec::new();
    for _ in 0..rounds {
        let found = discover(c, host).await;
        seen.push(web_status(&found[watch]));
        if instances_in(c, host, number, option, state).await {
            return seen;
        }
    }
    panic!("the operator check never held: {seen:?}");
}

#[tokio::test]
async fn sap_system_stop_of_the_abap_instances_stops_d01_only() {
    let c = controller();
    let option = "SAPControl-ABAP-INSTANCES";
    // Web sends a system operation to the first application instance: ASCS00 here.
    assert!(!instances_in(&c, APP, "00", option, GRAY).await);
    stop_system(&c, APP, "00", option).await;
    rounds_until(&c, APP, "00", option, GRAY, "D01", 3).await;
    let after = discover(&c, APP).await;
    assert_eq!(web_status(&after["D01"]), GRAY);
    assert_eq!(web_status(&after["ASCS00"]), GREEN);
    // The other options select nothing else: SCS still runs, so a stop of all is not done.
    assert!(instances_in(&c, APP, "00", "SAPControl-SCS-INSTANCES", GREEN).await);
    assert!(!instances_in(&c, APP, "00", "SAPControl-ALL-INSTANCES", GRAY).await);
}

#[tokio::test]
async fn sap_system_start_of_the_scs_instances_starts_ascs00_only() {
    let c = controller();
    c.patches(&[stopped("HA1", &["sapha1as/00", "sapha1pas/01"])])
        .await
        .unwrap();
    let option = "SAPControl-SCS-INSTANCES";
    assert!(!instances_in(&c, APP, "00", option, GREEN).await);
    start_system(&c, APP, "00", option).await;
    rounds_until(&c, APP, "00", option, GREEN, "ASCS00", 3).await;
    let after = discover(&c, APP).await;
    assert_eq!(web_status(&after["ASCS00"]), GREEN);
    assert_eq!(web_status(&after["D01"]), GRAY);
}

#[tokio::test]
async fn sap_system_stop_and_start_of_all_instances() {
    let c = controller();
    let original = discover(&c, APP).await;
    let option = "SAPControl-ALL-INSTANCES";
    stop_system(&c, APP, "01", option).await;
    rounds_until(&c, APP, "01", option, GRAY, "ASCS00", 4).await;
    let stopped = discover(&c, APP).await;
    assert_eq!(web_status(&stopped["ASCS00"]), GRAY);
    assert_eq!(web_status(&stopped["D01"]), GRAY);

    start_system(&c, APP, "01", option).await;
    rounds_until(&c, APP, "01", option, GREEN, "ASCS00", 4).await;
    assert_eq!(discover(&c, APP).await, original);
}

#[tokio::test]
async fn an_option_that_the_agent_never_sends_gets_the_soap_fault() {
    let c = controller();
    let answer = call(
        &c,
        APP,
        "00",
        r#"<StartSystem xmlns="urn:SAPControl"><options>SAPControl-PRIORITY-LEVEL</options></StartSystem>"#,
    )
    .await;
    assert!(answer.is_err(), "{answer:?}");
}

#[tokio::test]
async fn database_stop_reports_a_stopped_hana_in_every_answer() {
    let c = controller();
    // Web's database_stop runs sapsystemstop@v1 with the instance type `all`.
    let option = "SAPControl-ALL-INSTANCES";
    stop_system(&c, DB, "00", option).await;
    let seen = rounds_until(&c, DB, "00", option, GRAY, "HDB00", 4).await;
    assert!(seen.contains(&YELLOW.to_string()), "{seen:?}");
    let after = discover(&c, DB).await;
    let hdb = &after["HDB00"];
    assert_eq!(web_status(hdb), GRAY);
    // As web's fixture sap_system_discovery_database_stopped_instance.json: only the
    // daemon, GRAY; the scripts and hdbnsutil of a stopped database.
    assert_eq!(
        hdb["SAPControl"]["Processes"],
        json!([{ "name": "hdbdaemon", "description": "HDB Daemon", "dispstatus": GRAY, "textstatus": "Stopped", "pid": 4869 }])
    );
    assert_eq!(
        hdb["HostConfiguration"],
        json!({
            "host": DB, "hostActive": "no", "hostConfigRoles": "worker", "hostStatus": "error",
            "indexServerConfigRole": "worker", "nameServerConfigRole": "master 1",
            "workerConfigGroups": "default"
        })
    );
    assert_eq!(hdb["SystemReplication"], json!({ "local_site_id": "0" }));
    assert_eq!(
        hdb["HdbnsutilSRstate"],
        json!({ "mode": "none", "online": "false" })
    );
    // The application system on the other host does not change.
    assert_eq!(web_status(&discover(&c, APP).await["D01"]), GREEN);
}

#[tokio::test]
async fn database_start_restores_the_imported_answers() {
    let c = controller();
    let original = discover(&c, DB).await;
    c.patches(&[stopped("PRD", &["trento-hana01/00"])])
        .await
        .unwrap();
    assert_eq!(web_status(&discover(&c, DB).await["HDB00"]), GRAY);
    let option = "SAPControl-ALL-INSTANCES";
    start_system(&c, DB, "00", option).await;
    let seen = rounds_until(&c, DB, "00", option, GREEN, "HDB00", 4).await;
    assert!(seen.contains(&YELLOW.to_string()), "{seen:?}");
    assert_eq!(discover(&c, DB).await, original);
}

/// In a HANA system replication, each site is its own SAP system for sapstartsrv: its
/// GetSystemInstanceList lists its own hosts. Web sends a database stop to one host per site
/// (web 3.2.0 lib/trento/databases.ex request_operation), tier by tier; a stop of the secondary
/// site leaves the primary running. The stopped secondary has no tier mapping, so web gives it
/// no tier (sap_system_policy.ex parse_system_replication_tier).
#[tokio::test]
async fn a_database_stop_on_one_site_leaves_the_other_site_running() {
    let c = controller_of("hana-scale-up-angi");
    let option = "SAPControl-ALL-INSTANCES";
    stop_system(&c, "vmangi02", "09", option).await;
    rounds_until(&c, "vmangi02", "09", option, GRAY, "HDB09", 4).await;
    let secondary = &discover(&c, "vmangi02").await["HDB09"];
    assert_eq!(web_status(secondary), GRAY);
    let srstate = &secondary["HdbnsutilSRstate"];
    assert_eq!(srstate["online"], "false");
    assert_eq!(srstate["mode"], "sync");
    assert!(
        srstate
            .as_object()
            .unwrap()
            .keys()
            .all(|k| !k.starts_with("siteTier")),
        "{srstate}"
    );
    assert_eq!(web_status(&discover(&c, "vmangi01").await["HDB09"]), GREEN);
}
