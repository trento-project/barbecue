// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Imported scenarios have fixed identities: the scenario file pins every value that the
//! agent hashes into an ID, so no ID depends on the salt or the scenario name. `ids.yaml`
//! maps each fixture ID to the ID that the fake hosts send and web shows.

use barbecue::import;
use barbecue_core::identity::{agent_id, cluster_id, web_id, web_sap_system_id};
use barbecue_core::model::Scenario;
use serde_json::Value;
use std::path::{Path, PathBuf};

fn photofinish(dir: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/photofinish")
        .join(dir)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn model_of(imported: &import::Imported) -> Value {
    serde_yaml_ng::from_str(&imported.scenario).unwrap()
}

fn md5_hex(text: &str) -> String {
    cluster_id(text.as_bytes())
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn bytes_of_hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// aws-landscape: hana_cluster_1 has the fixture Id 04b8f8c2..., netweaver_cluster 057f083c....
#[test]
fn a_cluster_pins_its_authkey_to_the_fixture_id() {
    let model = model_of(&import::import_dir(&photofinish("aws-landscape"), None).unwrap());
    let clusters = model["clusters"].as_array().unwrap();
    let hana = clusters
        .iter()
        .find(|c| c["name"] == "hana_cluster_1")
        .unwrap();
    assert_eq!(
        hana["authkey_hex"],
        hex_of(b"04b8f8c21f9fd8991224478e8c4362f8")
    );
    let key = bytes_of_hex(hana["authkey_hex"].as_str().unwrap());
    // The agent reports the MD5 of the authkey file.
    assert_eq!(
        cluster_id(&key),
        md5_hex("04b8f8c21f9fd8991224478e8c4362f8")
    );
}

#[test]
fn a_host_pins_its_machine_id_to_the_fixture_agent_id() {
    let model = model_of(&import::import_dir(&photofinish("sap-system-java"), None).unwrap());
    let host = &model["hosts"][0];
    assert_eq!(host["machine_id"], "a18a203d4f2f4d21b9a5e300a9c5eeee");
    assert_eq!(
        host["agent"]["force_id"],
        "a18a203d-4f2f-4d21-b9a5-e300a9c5eeee"
    );
}

/// The runner salts each spec with its name. The salt fills only what a scenario does not pin,
/// and an imported scenario pins every identity.
#[test]
fn the_salt_changes_no_identity_of_an_imported_scenario() {
    let dir = repo_root().join("scenarios/photofinish/healthy-27-node-SAP-cluster");
    let templates = repo_root().join("templates");
    let a = Scenario::load(&dir, &templates, Some("spec-a")).unwrap();
    let b = Scenario::load(&dir, &templates, Some("spec-b")).unwrap();
    for (x, y) in a.model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .zip(b.model["hosts"].as_array().unwrap())
    {
        assert_eq!(x["machine_id"], y["machine_id"], "{}", x["name"]);
        assert_eq!(x["agent"]["force_id"], y["agent"]["force_id"]);
        assert_eq!(x["sap"], y["sap"], "{}", x["name"]);
    }
    for (x, y) in a.model["clusters"]
        .as_array()
        .unwrap()
        .iter()
        .zip(b.model["clusters"].as_array().unwrap())
    {
        assert_eq!(x["authkey_hex"], y["authkey_hex"], "{}", x["name"]);
    }
    // The machine ID is not what names the agent: force_id does.
    let host = &a.model["hosts"][0];
    assert_ne!(
        agent_id(host["machine_id"].as_str().unwrap()),
        host["agent"]["force_id"].as_str().unwrap()
    );
}

fn ids_of(dir: &str) -> barbecue::roundtrip::Ids {
    let imported = import::import_dir(&photofinish(dir), None).unwrap();
    serde_yaml_ng::from_str(&imported.ids).unwrap()
}

/// aws-landscape shares its agents, clusters and databases with healthy-27, whose web IDs the
/// web e2e fixtures hold: hana_cluster_1 7965f822..., HDD f534a4ad..., NWD 67b247e4....
#[test]
fn ids_yaml_maps_each_fixture_id_to_the_id_of_the_fake_hosts() {
    let ids = ids_of("aws-landscape");
    assert_eq!(ids.scenario, "aws-landscape");
    assert_eq!(ids.hosts.len(), 6);
    let host = ids.hosts.iter().find(|h| h.name == "vmhdbdev02").unwrap();
    assert_eq!(host.id, "0a055c90-4cb6-54ce-ac9c-ae3fedaf40d4");

    let cluster = ids
        .clusters
        .iter()
        .find(|c| c.name == "hana_cluster_1")
        .unwrap();
    assert_eq!(cluster.fixture_id, "04b8f8c21f9fd8991224478e8c4362f8");
    assert_eq!(cluster.id, md5_hex("04b8f8c21f9fd8991224478e8c4362f8"));
    assert_eq!(
        cluster.fixture_web_id,
        "7965f822-0254-5858-abca-f6e8b4c27714"
    );
    assert_eq!(cluster.web_id, web_id(&cluster.id));

    let database = ids.databases.iter().find(|d| d.sid == "HDD").unwrap();
    assert_eq!(database.fixture_id, "fd44c254ccb14331e54015c720c7a1f2");
    assert_eq!(database.id, md5_hex("fd44c254ccb14331e54015c720c7a1f2"));
    assert_eq!(
        database.fixture_web_id,
        "f534a4ad-cef7-5234-b196-e67082ffb50c"
    );
    assert_eq!(database.web_id, web_id(&database.id));

    let nwd = ids.sap_systems.iter().find(|s| s.sid == "NWD").unwrap();
    // DEFAULT.PFL gives the sappfpar output of NWD, so its payload Id comes back.
    assert_eq!(nwd.fixture_id, "a1e80e3e152a903662f7882fb3f8a851");
    assert_eq!(nwd.id, nwd.fixture_id);
    assert_eq!(nwd.tenant.as_deref(), Some("HDD"));
    assert_eq!(nwd.database.as_deref(), Some("HDD"));
    assert_eq!(
        nwd.fixture_web_id.as_deref(),
        Some("67b247e4-ab5b-5094-993a-a4fd70d0e8d1")
    );
    assert_eq!(nwd.web_id, web_sap_system_id(&database.web_id, "HDD"));

    // The search and replace for the web e2e tests.
    for (fixture, barbecue) in [
        (&cluster.fixture_web_id, &cluster.web_id),
        (&database.fixture_web_id, &database.web_id),
        (
            nwd.fixture_web_id.as_ref().unwrap(),
            nwd.web_id.as_ref().unwrap(),
        ),
    ] {
        assert_eq!(ids.replace.get(fixture), Some(barbecue));
    }
    // Host IDs are equal, so they need no replacement.
    assert!(!ids.replace.contains_key(&host.id));
}

/// gcp-landscape: two hosts have null metadata, so the agent sends no cloud payload for
/// them. The base list says so, and the round-trip does not wait for them.
#[test]
fn a_payload_that_the_agent_never_sends_is_expected_absent() {
    let ids = ids_of("gcp-landscape");
    let absent: Vec<(&str, &str)> = ids
        .expected
        .iter()
        .filter(|e| e.absent)
        .map(|e| (e.host.as_str(), e.discovery_type.as_str()))
        .collect();
    assert_eq!(
        absent,
        [
            ("vmhdbdev02", "cloud_discovery"),
            ("vmnwdev03", "cloud_discovery")
        ]
    );
}

/// hana-scale-up-cost-opt: two values of vmhdbcost01 cannot come back (2b live run). The
/// Ids are not among the expected differences: the map compares them.
#[test]
fn the_base_list_holds_the_values_that_cannot_come_back() {
    let ids = ids_of("hana-scale-up-cost-opt");
    let listed: Vec<(&str, &str, &str)> = ids
        .expected
        .iter()
        .map(|e| {
            (
                e.host.as_str(),
                e.discovery_type.as_str(),
                e.path.as_deref().unwrap_or("$"),
            )
        })
        .collect();
    assert!(
        listed.contains(&("vmhdbcost01", "ha_cluster_discovery", "$.Name")),
        "{listed:?}"
    );
    assert!(
        listed.contains(&("vmhdbcost01", "host_discovery", "$.arch")),
        "{listed:?}"
    );
    assert!(
        !listed.iter().any(|(_, _, path)| path.ends_with(".Id")),
        "{listed:?}"
    );
    assert!(ids.expected.iter().all(|e| !e.reason.is_empty()));
}
