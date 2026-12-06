// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue import` of `ha_cluster_discovery`: the CIB and crm_mon of a fixture cluster become
//! XML trees of one model cluster, and agent 3.2.0 sends the same payload again (through the
//! offline stand-in of `common_agent`).

mod common_agent;

use barbecue::controller::{Controller, LONG_POLL};
use barbecue::import;
use barbecue::roundtrip::{self, Report, Rules};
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

fn model_of(dir: &Path) -> Value {
    let imported = import::import_dir(dir, Some("imported")).unwrap();
    serde_yaml_ng::from_str(&imported.scenario).unwrap()
}

/// A copy of a fixture folder, with `change` applied to the root of each file.
fn changed_copy(dir: &str, change: impl Fn(&str, &mut Value)) -> tempfile::TempDir {
    let out = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(photofinish(dir)).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".json") {
            continue;
        }
        let mut root: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        change(&name, &mut root);
        std::fs::write(
            out.path().join(&name),
            serde_json::to_string(&root).unwrap(),
        )
        .unwrap();
    }
    out
}

/// Imports `fixtures`, loads the scenario in a controller, lets the agent stand-in build the
/// payloads of `types`, and compares them with the fixtures of those types.
async fn roundtrip_of(fixtures: &Path, types: &[&str]) -> Report {
    let out = tempfile::tempdir().unwrap();
    let scenario_dir = out.path().join("imported");
    let imported = import::import_dir(fixtures, Some("imported")).unwrap();
    import::write(&scenario_dir, &imported).unwrap();
    let controller = Controller::load(
        &scenario_dir,
        &repo_root().join("templates"),
        None,
        None,
        LONG_POLL,
    )
    .unwrap();
    let collected = common_agent::collect(&controller).await;
    let types: Vec<String> = types.iter().map(ToString::to_string).collect();
    roundtrip::compare_types(
        &Rules::shipped(),
        &roundtrip::load_fixtures(fixtures).unwrap(),
        &types,
        &controller.hosts().await,
        &collected,
    )
    .unwrap()
}

fn cluster<'a>(model: &'a Value, name: &str) -> &'a Value {
    model["clusters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no cluster {name}: {}", model["clusters"]))
}

/// The children of a tree element with a tag.
fn children<'a>(element: &'a Value, tag: &str) -> Vec<&'a Value> {
    element["children"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["tag"] == tag)
        .collect()
}

#[test]
fn the_nodes_of_one_fixture_cluster_share_one_model_cluster() {
    let model = model_of(&photofinish("hana-scale-up-angi"));
    let clusters = model["clusters"].as_array().unwrap();
    assert_eq!(clusters.len(), 1);
    let angi = &clusters[0];
    assert_eq!(angi["name"], "hana_angi");
    // Hosts in file order: 4b67842f is vmangi02.
    assert_eq!(angi["nodes"], json!(["vmangi02", "vmangi01"]));
    assert_eq!(angi["state"], "S_IDLE");
    // The corosync timings are not in the payload: the azure best practice.
    assert_eq!(angi["corosync"]["token"], 30000);
    assert!(angi.get("per_node").is_none(), "{}", angi["per_node"]);
}

#[test]
fn the_cib_becomes_a_tree_with_the_flattened_lists() {
    let model = model_of(&photofinish("hana-scale-up-angi"));
    let cib = &cluster(&model, "hana_angi")["cib"];
    assert_eq!(cib["tag"], "cib");
    let configuration = children(cib, "configuration")[0];
    let crm_config = children(configuration, "crm_config")[0];
    let nvpairs: usize = children(crm_config, "cluster_property_set")
        .iter()
        .map(|set| children(set, "nvpair").len())
        .sum();
    assert_eq!(nvpairs, 29);
    let nodes = children(children(configuration, "nodes")[0], "node");
    assert_eq!(nodes[0]["attrs"], json!({"id": "1", "uname": "vmangi01"}));
    let resources = children(configuration, "resources")[0];
    let stonith = children(resources, "primitive")[0];
    // An empty provider is no attribute: Go reads a missing attribute as "".
    assert_eq!(
        stonith["attrs"],
        json!({"id": "stonith-sbd", "class": "stonith", "type": "external/sbd"})
    );
    assert_eq!(children(resources, "clone").len(), 2);
}

#[test]
fn crm_mon_becomes_a_tree_with_the_dc_in_its_summary() {
    let model = model_of(&photofinish("hana-scale-up-angi"));
    let crm_mon = &cluster(&model, "hana_angi")["crm_mon"];
    assert_eq!(
        crm_mon["attrs"]["version"],
        "2.1.5+20221208.a3f44794f-150500.6.14.4"
    );
    let summary = children(crm_mon, "summary")[0];
    // `crmadmin -qD` and `crm_mon -1` read the DC from summary/current_dc.
    assert_eq!(
        children(summary, "current_dc")[0]["attrs"],
        json!({"id": "2", "name": "vmangi02"})
    );
    assert_eq!(
        children(summary, "cluster_options")[0]["attrs"],
        json!({"stonith-enabled": "true"})
    );
    let nodes = children(children(crm_mon, "nodes")[0], "node");
    assert_eq!(nodes[1]["attrs"]["is_dc"], "true");
    assert_eq!(nodes[1]["attrs"]["name"], "vmangi02");
}

#[test]
fn sbd_keeps_the_config_and_the_device_answers() {
    let model = model_of(&photofinish("hana-scale-up-angi"));
    let sbd = &cluster(&model, "hana_angi")["sbd"];
    assert_eq!(sbd["config"]["SBD_STARTMODE"], "clean");
    assert_eq!(
        sbd["devices"][0],
        json!({
            "device": "/dev/disk/by-id/scsi-3600140549ffde0461745510a8f5e399",
            "status": "healthy",
            "dump": {
                "header_version": "2.1",
                "uuid": "8c306a35-a58b-451e-a34b-9341076b2f49",
                "slots": 255,
                "sector_size": 512,
                "timeout_watchdog": 60,
                "timeout_allocate": 2,
                "timeout_loop": 1,
                "timeout_msgwait": 120
            },
            "list": [
                {"id": 0, "name": "vmangi01", "status": "clear"},
                {"id": 1, "name": "vmangi02", "status": "clear"}
            ]
        })
    );
}

#[tokio::test]
async fn an_angi_cluster_comes_back_without_differences() {
    let report = roundtrip_of(
        &photofinish("hana-scale-up-angi"),
        &["ha_cluster_discovery"],
    )
    .await;
    assert_eq!(report.payloads.len(), 2);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

#[tokio::test]
async fn a_diskless_sbd_cluster_comes_back_without_differences() {
    let report = roundtrip_of(&photofinish("hana-diskless-sbd"), &["ha_cluster_discovery"]).await;
    assert_eq!(report.payloads.len(), 3);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// hana-scale-up-multi-tier: an ANGI cluster with SAPHanaFilesystem, and a host without a
/// cluster, whose payload is null.
#[tokio::test]
async fn a_host_without_a_cluster_sends_null() {
    let report = roundtrip_of(
        &photofinish("hana-scale-up-multi-tier"),
        &["ha_cluster_discovery"],
    )
    .await;
    assert_eq!(report.payloads.len(), 3);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// `crm_mon -1` decides Online: an offline node makes it fail, and the agent sends the zero
/// payload with the Id and the Name.
#[tokio::test]
async fn an_offline_node_comes_back_offline() {
    let dir = changed_copy("hana-scale-up-angi", |name, root| {
        if name.starts_with("851a4dd3") && name.contains("ha_cluster") {
            let id = root["payload"]["Id"].clone();
            root["payload"] = json!({"Name": "hana_angi", "Id": id, "Online": false});
        }
    });
    let model = model_of(dir.path());
    assert_eq!(
        cluster(&model, "hana_angi")["per_node"],
        json!({"vmangi01": {"online": false}})
    );
    let report = roundtrip_of(dir.path(), &["ha_cluster_discovery"]).await;
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// No node online: the agent stops after `crm_mon -1` and reads no SBD file, and the model
/// has no SBD values. The hosts render every file without a template error and come back.
#[tokio::test]
async fn a_cluster_without_an_online_node_renders_and_comes_back_offline() {
    let dir = changed_copy("hana-scale-up-angi", |name, root| {
        if name.contains("ha_cluster") {
            let id = root["payload"]["Id"].clone();
            root["payload"] = json!({"Name": "hana_angi", "Id": id, "Online": false});
        }
    });
    let report = roundtrip_of(dir.path(), &["ha_cluster_discovery"]).await;
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// `sbd dump` decides the device status: its exit code is 1 for an unhealthy device.
#[tokio::test]
async fn an_unhealthy_sbd_device_comes_back_unhealthy() {
    let dir = changed_copy("hana-scale-up-angi", |name, root| {
        if name.contains("ha_cluster") {
            root["payload"]["SBD"]["Devices"][0]["Status"] = json!("unhealthy");
        }
    });
    let report = roundtrip_of(dir.path(), &["ha_cluster_discovery"]).await;
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// Two fixture clusters with one name (healthy-27 has three `drbd_cluster`): each gets its
/// own model name, so its own authkey and Id, and corosync keeps the fixture name.
#[tokio::test]
async fn clusters_with_one_name_keep_it_in_corosync() {
    let dir = changed_copy("hana-scale-up-angi", |name, root| {
        if name.starts_with("851a4dd3") && name.contains("ha_cluster") {
            root["payload"]["Id"] = json!("00000000000000000000000000000001");
        }
    });
    let model = model_of(dir.path());
    let names: Vec<&Value> = model["clusters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| &c["name"])
        .collect();
    assert_eq!(names, [&json!("hana_angi"), &json!("hana_angi_2")]);
    assert_eq!(
        cluster(&model, "hana_angi_2")["corosync"]["cluster_name"],
        "hana_angi"
    );
    let report = roundtrip_of(dir.path(), &["ha_cluster_discovery"]).await;
    // The DC flag of vmangi01 comes from its own cluster now, where it is not the DC.
    let differences: Vec<&str> = report
        .payloads
        .iter()
        .flat_map(|p| p.differences.iter().map(|d| d.path.as_str()))
        .collect();
    assert_eq!(differences, Vec::<&str>::new(), "{}", report.text());
}

/// hana-scale-out: one node recorded its CIB at another time (one property differs), and
/// another node claims to be the DC while its crm_mon names another DC.
#[tokio::test]
async fn a_node_with_its_own_cib_gets_its_own_tree() {
    let model = model_of(&photofinish("hana-scale-out"));
    let scale_out = cluster(&model, "hana_scale_out_cluster");
    let per_node = scale_out["per_node"].as_object().unwrap();
    assert_eq!(per_node.keys().collect::<Vec<_>>(), ["vms4prdhdb01"]);
    assert!(per_node["vms4prdhdb01"].get("cib").is_some());
    // Only LastChange differs in its crm_mon, which the round-trip ignores.
    assert!(per_node["vms4prdhdb01"].get("crm_mon").is_none());
    let report = roundtrip_of(&photofinish("hana-scale-out"), &["ha_cluster_discovery"]).await;
    let differences: Vec<(String, String)> = report
        .payloads
        .iter()
        .flat_map(|p| {
            p.differences
                .iter()
                .map(|d| (p.host.clone(), d.path.clone()))
        })
        .collect();
    assert_eq!(
        differences,
        [("vms4prdmm".to_string(), "$.DC".to_string())],
        "{}",
        report.text()
    );
    let imported = import::import_dir(&photofinish("hana-scale-out"), None).unwrap();
    assert!(
        imported
            .scenario
            .contains("# - vms4prdmm ha_cluster_discovery $.DC:"),
        "{}",
        imported.scenario
    );
}

#[test]
fn the_header_names_the_cluster_id_as_not_invertible() {
    let imported = import::import_dir(&photofinish("hana-scale-up-angi"), None).unwrap();
    let header: String = imported
        .scenario
        .lines()
        .take_while(|l| l.starts_with('#') || l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        header.contains("# - ha_cluster_discovery $.Id: the MD5 of /etc/corosync/authkey"),
        "{header}"
    );
    // No TODO is left for the cluster payloads.
    assert!(!header.contains("(ha_cluster_discovery)"), "{header}");
}

/// healthy-27: vmhdbprd01 lists a second SBD device that SBD_DEVICE does not name. The agent
/// asks only for the devices of SBD_DEVICE, so only vmhdbprd01 differs, and vmhdbprd02,
/// whose payload has the one device, gets no note.
#[test]
fn only_the_node_with_the_extra_sbd_device_gets_a_note() {
    let imported = import::import_dir(&photofinish("healthy-27-node-SAP-cluster"), None).unwrap();
    assert!(
        imported
            .scenario
            .contains("# - vmhdbprd01 ha_cluster_discovery $.SBD.Devices[1]:"),
        "{}",
        imported.scenario
    );
    assert!(
        !imported
            .scenario
            .contains("vmhdbprd02 ha_cluster_discovery $.SBD"),
        "{}",
        imported.scenario
    );
}
