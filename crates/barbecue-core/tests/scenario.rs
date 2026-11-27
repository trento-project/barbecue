// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use barbecue_core::identity::{authkey, landscape_id, machine_id};
use barbecue_core::model::{Patch, Scenario};
use barbecue_core::patch::apply;
use serde_json::json;
use std::path::{Path, PathBuf};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn load(salt: Option<&str>) -> Scenario {
    Scenario::load(
        &fixtures().join("scenario"),
        &fixtures().join("templates"),
        salt,
    )
    .unwrap()
}

#[test]
fn scenario_load_merges_rules() {
    let scenario = load(None);
    assert_eq!(scenario.name, "demo");
    let ids: Vec<&str> = scenario
        .rules
        .commands
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    // scenario-only rules come first, same id replaces the library rule in place
    assert_eq!(ids, ["scenario-only", "crm-mon-xml", "lib-only"]);
    let lib_only = scenario
        .rules
        .commands
        .iter()
        .find(|r| r.id == "lib-only")
        .unwrap();
    assert_eq!(lib_only.stdout.as_deref(), Some("scenario up\n"));
    assert_eq!(scenario.rules.files[0].id, "motd");
    assert_eq!(scenario.rules.soap[0].operation, "GetProcessList");
}

#[test]
fn scenario_load_reads_actions() {
    let scenario = load(None);
    let mut model = scenario.model.clone();
    for patch in &scenario.actions["token-drift"] {
        apply(&mut model, patch).unwrap();
    }
    assert_eq!(model["cluster"]["token"], json!(5000));
    assert_eq!(model["cluster"]["nodes"], json!(["node01"]));
    assert_eq!(model["cluster"]["drifts"], json!(1));
    assert!(matches!(
        scenario.actions["token-drift"][0],
        Patch::Set { .. }
    ));
}

#[test]
fn scenario_load_fills_identity() {
    let scenario = load(None);
    let hosts = scenario.model["hosts"].as_array().unwrap();
    // pinned id stays
    assert_eq!(
        hosts[0]["machine_id"],
        json!("11111111111111111111111111111111")
    );
    // missing id derives from the salt, which defaults to the scenario name
    assert_eq!(hosts[1]["machine_id"], json!(machine_id("demo", "node02")));
    assert_eq!(
        scenario.model["cluster"]["authkey_hex"],
        json!(hex::encode(authkey("demo", "hana_cluster")))
    );
    // web keys a HANA database by its landscape id, so each salt gets its own database
    assert_eq!(
        scenario.model["hana"]["landscape_id"],
        json!(landscape_id("demo", "PRD"))
    );
}

#[test]
fn scenario_load_keeps_a_pinned_landscape_id() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("scenario.yaml"),
        "name: pinned\nhosts: []\nhana:\n  sid: PRD\n  landscape_id: fixed-landscape\n",
    )
    .unwrap();
    let scenario = Scenario::load(dir.path(), &fixtures().join("templates"), Some("x")).unwrap();
    assert_eq!(
        scenario.model["hana"]["landscape_id"],
        json!("fixed-landscape")
    );
}

#[test]
fn scenario_load_salt_changes_identity() {
    let a = load(Some("spec-a"));
    let b = load(Some("spec-b"));
    assert_eq!(
        a.model["hosts"][1]["machine_id"],
        json!(machine_id("spec-a", "node02"))
    );
    assert_ne!(
        a.model["hosts"][1]["machine_id"],
        b.model["hosts"][1]["machine_id"]
    );
    assert_ne!(
        a.model["cluster"]["authkey_hex"],
        b.model["cluster"]["authkey_hex"]
    );
    assert_ne!(
        a.model["hana"]["landscape_id"],
        b.model["hana"]["landscape_id"]
    );
    // pinned id is untouched by the salt
    assert_eq!(
        a.model["hosts"][0]["machine_id"],
        b.model["hosts"][0]["machine_id"]
    );
}

#[test]
fn scenario_load_without_optional_files() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("scenario.yaml"), "name: tiny\nhosts: []\n").unwrap();
    let scenario = Scenario::load(dir.path(), &fixtures().join("templates"), None).unwrap();
    assert!(scenario.actions.is_empty());
    assert_eq!(scenario.rules.commands.len(), 2);
    assert!(scenario.model.get("cluster").is_none());
}

#[test]
fn scenario_load_rejects_bad_sap_instances() {
    for bad in [r#""../x""#, r#""1""#, r#""000""#, r#""0a""#, "0"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("scenario.yaml"),
            format!("name: bad\nhosts:\n  - name: node01\n    sap_instances: [{bad}]\n"),
        )
        .unwrap();
        let err = Scenario::load(dir.path(), &fixtures().join("templates"), None)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("node01") && err.contains("sap_instances"),
            "{bad}: {err}"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("scenario.yaml"),
        "name: ok\nhosts:\n  - name: node01\n    sap_instances: [\"00\", \"10\"]\n",
    )
    .unwrap();
    Scenario::load(dir.path(), &fixtures().join("templates"), None).unwrap();
}
