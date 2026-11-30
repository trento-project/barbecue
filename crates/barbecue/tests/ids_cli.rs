// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue ids <scenario>`: the web IDs of a scenario, from the model alone. No stack.

use barbecue_core::model::Scenario;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn photofinish(name: &str) -> PathBuf {
    repo_root().join("scenarios/photofinish").join(name)
}

/// `barbecue ids <dir> --json`, parsed.
fn ids_of(dir: &Path) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_barbecue"))
        .arg("ids")
        .arg(dir)
        .arg("--templates")
        .arg(repo_root().join("templates"))
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "barbecue ids {} failed: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn photofinish_folders() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = fs::read_dir(repo_root().join("scenarios/photofinish"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("ids.yaml").is_file())
        .collect();
    folders.sort();
    folders
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Every `name` and id of a table of ids.yaml, as `(key, id)` with `key_field` as the key.
fn table(ids: &Value, section: &str, key_field: &str, id_field: &str) -> Vec<(String, String)> {
    ids[section]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some((
                row[key_field].as_str()?.to_string(),
                row[id_field].as_str()?.to_string(),
            ))
        })
        .collect()
}

#[test]
fn ids_match_the_barbecue_side_of_ids_yaml() {
    let folders = photofinish_folders();
    assert!(folders.len() >= 10, "found {} folders", folders.len());
    for dir in folders {
        let shown = dir.file_name().unwrap().to_string_lossy().into_owned();
        let expected: Value =
            serde_yaml_ng::from_str(&fs::read_to_string(dir.join("ids.yaml")).unwrap()).unwrap();
        let got = ids_of(&dir);
        // Every host of the scenario is listed, also those that ids.yaml omits.
        let model = Scenario::load(&dir, &repo_root().join("templates"), None)
            .unwrap()
            .model;
        let names: Vec<&str> = model["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            got["hosts"].as_object().unwrap().len(),
            names.len(),
            "{shown}"
        );
        for name in names {
            assert!(got["hosts"][name].is_string(), "{shown}: host {name}");
        }
        for (section, key, field, output) in [
            ("hosts", "name", "id", "hosts"),
            ("clusters", "name", "web_id", "clusters"),
            ("databases", "sid", "web_id", "databases"),
            ("sap_systems", "sid", "web_id", "sap_systems"),
        ] {
            for (name, id) in table(&expected, section, key, field) {
                assert_eq!(
                    got[output][&name].as_str(),
                    Some(id.as_str()),
                    "{shown}: {output} {name}"
                );
            }
        }
    }
}

#[test]
fn ids_of_an_include_fleet_cover_every_base() {
    let bases = ["hana-scale-up-angi", "healthy-27-node-SAP-cluster"];
    let root = tempfile::tempdir().unwrap();
    for base in bases {
        copy_dir(&photofinish(base), &root.path().join(base));
    }
    let fleet = root.path().join("fleet");
    fs::create_dir_all(&fleet).unwrap();
    fs::write(
        fleet.join("scenario.yaml"),
        "name: fleet\ninclude:\n  - { scenario: hana-scale-up-angi, paused: false }\n  - { scenario: healthy-27-node-SAP-cluster }\n",
    )
    .unwrap();
    let got = ids_of(&fleet);
    for base in bases {
        let alone = ids_of(&root.path().join(base));
        for section in ["hosts", "clusters", "databases", "sap_systems"] {
            let rows = alone[section].as_object().unwrap();
            assert!(
                !rows.is_empty() || section == "sap_systems",
                "{base} {section}"
            );
            for (name, id) in rows {
                assert_eq!(got[section][name], *id, "{base}: {section} {name}");
            }
        }
    }
}

/// `barbecue ids .` inside a fleet folder finds the includes beside it, as the absolute path
/// does.
#[test]
fn ids_of_dot_inside_a_fleet_folder_match_the_absolute_path() {
    let root = tempfile::tempdir().unwrap();
    copy_dir(
        &photofinish("hana-scale-up-angi"),
        &root.path().join("hana-scale-up-angi"),
    );
    let fleet = root.path().join("fleet");
    fs::create_dir_all(&fleet).unwrap();
    fs::write(
        fleet.join("scenario.yaml"),
        "name: fleet\ninclude:\n  - { scenario: hana-scale-up-angi }\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_barbecue"))
        .current_dir(&fleet)
        .args(["ids", ".", "--json", "--templates"])
        .arg(repo_root().join("templates"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "barbecue ids . failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dot: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(dot, ids_of(&fleet));
}
