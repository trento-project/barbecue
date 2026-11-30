// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `ActionLibrary::load_file` and `ActionLibrary::merged`: a catalog of the caller, in the
//! format of the library, next to the built-in library.

use barbecue_core::actions::ActionLibrary;
use barbecue_core::model::Patch;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const SAPTUNE: &str = r#"
saptune-state:
  - set: { path: "hosts[name={{ params.host }}].saptune.solution", value: "{{ params.solution }}" }
"#;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn params(pairs: &[(&str, serde_json::Value)]) -> BTreeMap<String, serde_json::Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

#[test]
fn load_file_reads_the_actions_of_one_file() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("saptune.yaml");
    write(&file, SAPTUNE);
    let library = ActionLibrary::load_file(&file).unwrap();
    let model = json!({ "hosts": [{ "name": "a" }] });
    let patches = library
        .expand(
            "saptune-state",
            &params(&[("host", json!("a")), ("solution", json!("HANA"))]),
            &model,
        )
        .unwrap();
    assert_eq!(
        patches,
        [Patch::Set {
            path: "hosts[name=a].saptune.solution".into(),
            value: json!("HANA"),
        }]
    );
}

/// A file is checked like the library: a patch of the wrong shape names the file.
#[test]
fn load_file_checks_the_shape_and_names_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("bad.yaml");
    write(&file, "broken:\n  - sett: { path: x, value: 1 }\n");
    let error = format!("{:#}", ActionLibrary::load_file(&file).unwrap_err());
    assert!(
        error.contains("bad.yaml") && error.contains("broken"),
        "{error}"
    );

    let missing = tmp.path().join("missing.yaml");
    let error = format!("{:#}", ActionLibrary::load_file(&missing).unwrap_err());
    assert!(error.contains("missing.yaml"), "{error}");
}

/// Two libraries merge into one. A name in both is an error that names both files.
#[test]
fn merged_refuses_a_name_in_both() {
    let tmp = tempfile::tempdir().unwrap();
    let (one, two, other) = (
        tmp.path().join("one.yaml"),
        tmp.path().join("two.yaml"),
        tmp.path().join("other.yaml"),
    );
    write(&one, SAPTUNE);
    write(&two, SAPTUNE);
    write(
        &other,
        "other:\n  - set: { path: \"hosts[name=a].x\", value: 1 }\n",
    );
    let load = |path: &Path| ActionLibrary::load_file(path).unwrap();

    let merged = load(&one).merged(load(&other)).unwrap();
    let model = json!({ "hosts": [{ "name": "a" }] });
    assert!(merged.expand("other", &params(&[]), &model).is_ok());
    assert!(
        merged
            .expand(
                "saptune-state",
                &params(&[("host", json!("a")), ("solution", json!("HANA"))]),
                &model,
            )
            .is_ok()
    );

    let error = format!("{:#}", load(&one).merged(load(&two)).unwrap_err());
    assert!(
        error.contains("saptune-state") && error.contains("one.yaml") && error.contains("two.yaml"),
        "{error}"
    );
}
