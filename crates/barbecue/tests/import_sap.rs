// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue import` of `sap_system_discovery`: the SAPControl answers, the SAP files and the
//! HANA tool output of each instance, and agent 3.2.0 sends the same payload again (through
//! the offline stand-in of `common_agent`).

mod common_agent;

use barbecue::controller::{Controller, LONG_POLL};
use barbecue::import;
use barbecue::roundtrip::{self, Report, Rules};
use barbecue_core::model::Patch;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn photofinish(dir: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/photofinish")
        .join(dir)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn imported(dir: &Path) -> import::Imported {
    import::import_dir(dir, Some("imported")).unwrap()
}

fn host<'a>(model: &'a Value, name: &str) -> &'a Value {
    model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == name)
        .unwrap()
}

fn model_of(dir: &Path) -> Value {
    serde_yaml_ng::from_str(&imported(dir).scenario).unwrap()
}

async fn controller_of(dir: &Path) -> (tempfile::TempDir, Controller) {
    let out = tempfile::tempdir().unwrap();
    let scenario_dir = out.path().join("imported");
    import::write(&scenario_dir, &imported(dir)).unwrap();
    let controller = Controller::load(
        &scenario_dir,
        &repo_root().join("templates"),
        None,
        None,
        LONG_POLL,
    )
    .unwrap();
    (out, controller)
}

async fn roundtrip_of(dir: &Path) -> Report {
    let (_out, controller) = controller_of(dir).await;
    let collected = common_agent::collect(&controller).await;
    roundtrip::compare_types(
        &Rules::shipped(),
        &roundtrip::load_fixtures(dir).unwrap(),
        &["sap_system_discovery".to_string()],
        &controller.hosts().await,
        &collected,
    )
    .unwrap()
}

#[test]
fn a_database_system_keeps_its_sapcontrol_answers_and_its_files() {
    let dir = photofinish("hana-scale-up-angi");
    let fixture: Value = serde_json::from_str(
        &std::fs::read_to_string(
            dir.join("4b67842f-ccf7-46a4-a344-9e918648b117_sap_system_discovery.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let system = &fixture["payload"][0];
    let instance = &system["Instances"][0];
    let model = model_of(&dir);
    let vmangi02 = host(&model, "vmangi02");
    // fakehost serves SAPControl on one socket per instance number.
    assert_eq!(vmangi02["sap_instances"], json!(["09"]));
    let imported = &vmangi02["sap"]["systems"][0];
    assert_eq!(imported["sid"], "HN9");
    assert_eq!(imported["profile"], system["Profile"]);
    assert_eq!(imported["databases"], system["Databases"]);
    // nameserver.ini keeps the fixture Id as its landscape id: the agent sends its MD5.
    assert_eq!(imported["landscape_id"], system["Id"]);
    let model_instance = &imported["instances"][0];
    assert_eq!(model_instance["name"], "HDB09");
    assert_eq!(
        model_instance["properties"],
        instance["SAPControl"]["Properties"]
    );
    assert_eq!(
        model_instance["processes"],
        instance["SAPControl"]["Processes"]
    );
    assert_eq!(
        model_instance["system_instances"],
        instance["SAPControl"]["Instances"]
    );
    assert_eq!(
        model_instance["system_replication"],
        instance["SystemReplication"]
    );
    assert_eq!(
        model_instance["host_configuration"],
        instance["HostConfiguration"]
    );
    assert_eq!(model_instance["sr_state"], instance["HdbnsutilSRstate"]);
    // The sapservices line that the checks read (not part of the payload).
    assert_eq!(
        vmangi02["sap"]["sapservices"],
        json!([
            "LD_LIBRARY_PATH=/usr/sap/HN9/HDB09/exe:$LD_LIBRARY_PATH;export LD_LIBRARY_PATH;/usr/sap/HN9/HDB09/exe/sapstartsrv pf=/usr/sap/HN9/SYS/profile/HN9_HDB09_vmangi02 -D -u hn9adm"
        ])
    );
}

#[test]
fn an_application_id_comes_back_when_the_profile_gives_the_sappfpar_output() {
    // HA1: the MD5 of the eight profile values is the fixture Id.
    let single = imported(&photofinish("single-hana-single-app")).scenario;
    assert!(
        !single.contains("trento-vmnetweaver01 sap_system_discovery $[0].Id"),
        "{single}"
    );
    // NW1: sappfpar printed values that DEFAULT.PFL does not hold.
    let multi = imported(&photofinish("multi-tenant")).scenario;
    assert!(
        multi.contains("# - vmnwhso01 sap_system_discovery $[0].Id:"),
        "{multi}"
    );
    assert!(
        multi.contains("# - sap_system_discovery $[*].Id of a database"),
        "{multi}"
    );
}

#[test]
fn the_database_host_of_an_application_resolves_to_the_fixture_address() {
    let model = model_of(&photofinish("multi-tenant"));
    let hosts = &host(&model, "vmnwhso01")["network"]["hosts"];
    assert!(
        hosts
            .as_array()
            .unwrap()
            .contains(&json!({"ip": "10.17.0.4", "names": ["hanadb1"]})),
        "{hosts}"
    );
}

#[tokio::test]
async fn every_system_of_the_reproducible_folders_comes_back() {
    for dir in [
        "hana-scale-up-angi",
        "multi-tenant",
        "sap-system-java",
        "single-hana-single-app",
        "hana-scale-up-cost-opt",
        "hana-scale-out",
        "hana-scale-up-multi-tier",
    ] {
        let report = roundtrip_of(&photofinish(dir)).await;
        assert_eq!(report.exit_code(), 0, "{dir}: {}", report.text());
    }
}

/// The name of the sapcontrol file holds the dispstatus code, so a new dispstatus renames the
/// file and the instance stays the current one.
#[tokio::test]
async fn the_sapcontrol_file_follows_the_dispstatus() {
    let (_out, controller) = controller_of(&photofinish("hana-scale-up-angi")).await;
    let sapcontrol = |files: &[barbecue_core::api::RenderedFile]| -> Vec<String> {
        files
            .iter()
            .filter(|f| f.path.starts_with("/usr/sap/HN9/SYS/global/sapcontrol/"))
            .map(|f| f.path.clone())
            .collect()
    };
    let before = controller.files("vmangi02", u64::MAX).await.unwrap().files;
    assert_eq!(
        sapcontrol(&before),
        ["/usr/sap/HN9/SYS/global/sapcontrol/0.3_50913_50914_HDB|HDB_WORKER_2_09_vmangi02"]
    );
    let patch: Patch = serde_json::from_value(json!({
        "set": {
            "path": "hosts[name=vmangi02].sap.systems[sid=HN9].instances[name=HDB09].system_instances[hostname=vmangi02].dispstatus",
            "value": "SAPControl-YELLOW"
        }
    }))
    .unwrap();
    controller.patches(&[patch]).await.unwrap();
    let after = controller.files("vmangi02", 0).await.unwrap().files;
    assert_eq!(
        sapcontrol(&after),
        ["/usr/sap/HN9/SYS/global/sapcontrol/0.3_50913_50914_HDB|HDB_WORKER_3_09_vmangi02"]
    );
}

/// A copy of an instance payload with another number: its folder name, the properties that
/// name it, and the list item of the current instance.
fn renumbered(instance: &Value, sid: &str, number: u32) -> Value {
    let mut out = instance.clone();
    let name = format!("HDB{number:02}");
    out["Name"] = json!(name);
    for property in out["SAPControl"]["Properties"].as_array_mut().unwrap() {
        match property["property"].as_str().unwrap() {
            "SAPSYSTEM" => property["value"] = json!(format!("{number:02}")),
            "INSTANCE_NAME" => property["value"] = json!(name),
            "SAPSYSTEMNAME" => property["value"] = json!(sid),
            _ => {}
        }
    }
    for item in out["SAPControl"]["Instances"].as_array_mut().unwrap() {
        if item["currentInstance"] == true {
            item["instanceNr"] = json!(number);
        }
    }
    out
}

/// The file rules repeat over the systems and their instances: a host with three systems,
/// one of them with three instances, comes back.
#[tokio::test]
async fn a_host_with_many_systems_and_instances_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let source = photofinish("hana-scale-up-angi");
    let agent = "4b67842f-ccf7-46a4-a344-9e918648b117";
    for kind in ["host_discovery", "sap_system_discovery"] {
        let name = format!("{agent}_{kind}.json");
        let mut root: Value =
            serde_json::from_str(&std::fs::read_to_string(source.join(&name)).unwrap()).unwrap();
        if kind == "sap_system_discovery" {
            let hn9 = root["payload"][0].clone();
            let instance = hn9["Instances"][0].clone();
            let mut systems = Vec::new();
            for (sid, number) in [("HA2", 21), ("HA3", 31)] {
                let mut system = hn9.clone();
                system["SID"] = json!(sid);
                system["Instances"] = json!([renumbered(&instance, sid, number)]);
                systems.push(system);
            }
            let mut many = hn9.clone();
            many["Instances"] = json!([
                instance,
                renumbered(&hn9["Instances"][0], "HN9", 11),
                renumbered(&hn9["Instances"][0], "HN9", 12)
            ]);
            systems.push(many);
            root["payload"] = Value::Array(systems);
        }
        std::fs::write(
            dir.path().join(&name),
            serde_json::to_string(&root).unwrap(),
        )
        .unwrap();
    }
    let model = model_of(dir.path());
    assert_eq!(
        host(&model, "vmangi02")["sap_instances"],
        json!(["09", "11", "12", "21", "31"])
    );
    let report = roundtrip_of(dir.path()).await;
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// The round-trip ignores the Ids, so this checks the sappfpar answer itself: agent 3.2.0
/// sends the MD5 of its output, which is the fixture Id of HA1.
#[tokio::test]
async fn sappfpar_prints_the_preimage_of_the_application_id() {
    let dir = photofinish("single-hana-single-app");
    let (_out, controller) = controller_of(&dir).await;
    let reply = controller
        .exec(
            "trento-vmnetweaver01",
            barbecue_core::api::ExecRequest {
                argv: "sappfpar SAPSYSTEMNAME SAPGLOBALHOST SAPFQDN SAPDBHOST dbs/hdb/dbname dbs/hdb/schema rdisp/msp/msserv rdisp/msserv_internal name=HA1"
                    .split(' ')
                    .map(str::to_string)
                    .collect(),
                user: Some("ha1adm".into()),
                stdin: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(reply.exit_code, 0);
    let fixture = roundtrip::load_fixtures(&dir)
        .unwrap()
        .into_iter()
        .find(|f| f.discovery_type == "sap_system_discovery" && f.payload[0]["SID"] == "HA1")
        .unwrap();
    assert_eq!(
        barbecue_core::identity::cluster_id(reply.stdout.as_bytes()),
        fixture.payload[0]["Id"].as_str().unwrap(),
        "{:?}",
        reply.stdout
    );
}

/// A note on a path that ignore.yaml ignores is not a difference of the round-trip, so the
/// header lists it with the values that are not invertible.
#[test]
fn notes_on_ignored_paths_are_not_listed_as_differences() {
    let scenario = imported(&photofinish("sap-system-java")).scenario;
    let (ignored, differences) = scenario
        .split_once("# Not reproducible")
        .unwrap_or((scenario.as_str(), ""));
    assert!(
        ignored.contains("# - vmnwjava01 sap_system_discovery $[0].Id:"),
        "{scenario}"
    );
    assert!(!differences.contains("$[0].Id"), "{scenario}");
}

#[test]
fn nested_maps_keep_their_names_first_and_their_trees_last() {
    let scenario = imported(&photofinish("hana-scale-up-angi")).scenario;
    let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(&scenario).unwrap();
    let keys = |value: &serde_yaml_ng::Value| -> Vec<String> {
        value
            .as_mapping()
            .unwrap()
            .keys()
            .map(|k| k.as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(
        keys(&yaml["clusters"][0]),
        [
            "name",
            "authkey_hex",
            "nodes",
            "corosync",
            "state",
            "sbd",
            "cib",
            "crm_mon"
        ]
    );
    assert_eq!(
        keys(&yaml["clusters"][0]["crm_mon"]),
        ["tag", "attrs", "children"]
    );
    let system = &yaml["hosts"][0]["sap"]["systems"][0];
    assert_eq!(
        keys(system),
        ["sid", "profile", "landscape_id", "databases", "instances"]
    );
    assert_eq!(
        keys(&system["instances"][0]),
        [
            "name",
            "properties",
            "processes",
            "system_instances",
            "system_replication",
            "host_configuration",
            "sr_state"
        ]
    );
}

/// SAPControl on a number that no instance of the host has. A landscape opens the sockets of
/// every instance that its entries can add, and a moved instance leaves its empty folder, so
/// the agent asks. A real host has no sapstartsrv there: a rule answers with a SOAP fault,
/// and the call is no unmatched call.
#[tokio::test]
async fn sapcontrol_on_a_number_without_an_instance_answers_a_fault() {
    let (_out, controller) = controller_of(&photofinish("hana-scale-up-angi")).await;
    for operation in [
        "GetInstanceProperties",
        "GetProcessList",
        "GetSystemInstanceList",
    ] {
        let request = format!(
            r#"<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><ns:{operation} xmlns:ns="urn:SAPControl"/></SOAP-ENV:Body></SOAP-ENV:Envelope>"#
        );
        match controller.soap("vmangi02", "77", &request).await {
            Ok(barbecue::controller::SoapOutcome::Response(xml)) => {
                assert!(xml.contains("<SOAP-ENV:Fault>"), "{operation}: {xml}");
                assert!(xml.contains("no SAP instance 77"), "{operation}: {xml}");
            }
            Ok(barbecue::controller::SoapOutcome::NoRule(_)) => {
                panic!("{operation}: no rule")
            }
            Ok(barbecue::controller::SoapOutcome::Fault(text)) => {
                panic!("{operation}: a fault rule {text}")
            }
            Err(e) => panic!("{operation}: {e:?}"),
        }
    }
    let unmatched = controller
        .calls(&barbecue::controller::CallFilter {
            unmatched: Some(true),
            ..Default::default()
        })
        .await;
    assert!(unmatched.is_empty(), "{unmatched:?}");
}

/// A note on a key that is not a plain name quotes it like a report path, so it names the
/// difference that the round-trip shows and parses as a pattern of ignore.yaml.
#[tokio::test]
async fn a_note_on_a_key_with_a_slash_quotes_it_like_the_report() {
    let source = photofinish("hana-scale-up-angi");
    let dir = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(&source).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".json") {
            continue;
        }
        let mut root: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        if name.starts_with("4b67842f") && name.contains("sap_system") {
            // A value with `=` cannot come back: the greedy pattern of FindMatches splits at
            // the last `=` of the first word.
            root["payload"][0]["Instances"][0]["SystemReplication"]["site/2/REPLICATION_MODE"] =
                json!("SYNC=x");
        }
        std::fs::write(
            dir.path().join(&name),
            serde_json::to_string(&root).unwrap(),
        )
        .unwrap();
    }
    let path = r#"$[0].Instances[0].SystemReplication["site/2/REPLICATION_MODE"]"#;
    let scenario = imported(dir.path()).scenario;
    assert!(
        scenario.contains(&format!("# - vmangi02 sap_system_discovery {path}:")),
        "{scenario}"
    );
    assert!(path.parse::<roundtrip::Pattern>().is_ok());
    let report = roundtrip_of(dir.path()).await;
    let differences: Vec<&str> = report
        .payloads
        .iter()
        .flat_map(|p| p.differences.iter().map(|d| d.path.as_str()))
        .collect();
    assert_eq!(differences, [path], "{}", report.text());
}
