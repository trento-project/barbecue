// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use barbecue_core::model::Patch;
use barbecue_core::patch::apply;
use serde_json::json;

#[test]
fn patch_set_nested() {
    let mut model = json!({"a": {"b": 1}});
    let patch = Patch::Set {
        path: "a.c.d".into(),
        value: json!("x"),
    };
    apply(&mut model, &patch).unwrap();
    assert_eq!(model, json!({"a": {"b": 1, "c": {"d": "x"}}}));
}

#[test]
fn patch_array_index() {
    let mut model = json!({"nodes": ["a", "b"]});
    let patch = Patch::Set {
        path: "nodes.1".into(),
        value: json!("z"),
    };
    apply(&mut model, &patch).unwrap();
    assert_eq!(model, json!({"nodes": ["a", "z"]}));
}

#[test]
fn patch_array_index_out_of_range_fails() {
    let mut model = json!({"nodes": ["a"]});
    let patch = Patch::Set {
        path: "nodes.5".into(),
        value: json!("z"),
    };
    assert!(apply(&mut model, &patch).is_err());
}

#[test]
fn patch_unset() {
    let mut model = json!({"a": {"b": 1, "c": 2}, "list": [1, 2, 3]});
    apply(&mut model, &Patch::Unset { path: "a.b".into() }).unwrap();
    apply(
        &mut model,
        &Patch::Unset {
            path: "list.0".into(),
        },
    )
    .unwrap();
    assert_eq!(model, json!({"a": {"c": 2}, "list": [2, 3]}));
}

#[test]
fn patch_increment() {
    let mut model = json!({"n": 1});
    apply(
        &mut model,
        &Patch::Increment {
            path: "n".into(),
            by: 2,
        },
    )
    .unwrap();
    apply(
        &mut model,
        &Patch::Increment {
            path: "fresh".into(),
            by: 5,
        },
    )
    .unwrap();
    assert_eq!(model, json!({"n": 3, "fresh": 5}));
}

#[test]
fn patch_increment_on_text_fails() {
    let mut model = json!({"n": "text"});
    assert!(
        apply(
            &mut model,
            &Patch::Increment {
                path: "n".into(),
                by: 1
            }
        )
        .is_err()
    );
}
