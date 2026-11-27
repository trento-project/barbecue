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

// Path selectors and the remove, append and merge operations.

use barbecue_core::patch::get;
use serde_json::Value;

fn element(tag: &str, attrs: Value, children: Vec<Value>) -> Value {
    json!({"tag": tag, "attrs": attrs, "children": children})
}

/// Two hosts in a plain list, and a CIB tree with two property sets of the same tag.
fn model() -> Value {
    let cib = element(
        "cib",
        json!({"epoch": "12"}),
        vec![element(
            "configuration",
            json!({}),
            vec![element(
                "crm_config",
                json!({}),
                vec![
                    element("cluster_property_set", json!({"id": "other"}), vec![]),
                    element(
                        "cluster_property_set",
                        json!({"id": "cib-bootstrap-options"}),
                        vec![
                            element(
                                "nvpair",
                                json!({"id": "o1", "name": "stonith-enabled", "value": "true"}),
                                vec![],
                            ),
                            element(
                                "nvpair",
                                json!({"id": "o2", "name": "maintenance-mode", "value": "false"}),
                                vec![],
                            ),
                        ],
                    ),
                ],
            )],
        )],
    );
    json!({
        "hosts": [
            {"name": "node01", "ip": "10.0.0.1", "port": 22},
            {"name": "node02", "ip": "10.0.0.2", "port": 2222},
        ],
        "cluster": {"cib": cib},
    })
}

const BOOTSTRAP: &str =
    "cluster.cib.configuration.crm_config.cluster_property_set[id=cib-bootstrap-options]";

fn set(path: &str, value: Value) -> Patch {
    Patch::Set {
        path: path.into(),
        value,
    }
}

fn err(model: &mut Value, patch: &Patch) -> String {
    format!("{:#}", apply(model, patch).unwrap_err())
}

#[test]
fn a_name_on_an_xml_element_is_its_first_child_with_that_tag() {
    let model = model();
    let first = get(
        &model,
        "cluster.cib.configuration.crm_config.cluster_property_set",
    )
    .unwrap()
    .unwrap();
    assert_eq!(first["attrs"]["id"], json!("other"));
}

#[test]
fn a_key_selector_picks_an_item_of_a_plain_list() {
    let mut model = model();
    apply(&mut model, &set("hosts[name=node02].ip", json!("10.9.9.9"))).unwrap();
    assert_eq!(model["hosts"][1]["ip"], json!("10.9.9.9"));
    assert_eq!(model["hosts"][0]["ip"], json!("10.0.0.1"));
}

#[test]
fn a_key_selector_picks_a_child_of_an_xml_element_by_attribute() {
    let mut model = model();
    let path = format!("{BOOTSTRAP}.nvpair[name=maintenance-mode].@value");
    apply(&mut model, &set(&path, json!(true))).unwrap();
    // XML attributes hold text, so the boolean is stored as "true".
    assert_eq!(get(&model, &path).unwrap(), Some(&json!("true")));
    let stonith = format!("{BOOTSTRAP}.nvpair[name=stonith-enabled].@value");
    assert_eq!(get(&model, &stonith).unwrap(), Some(&json!("true")));
}

#[test]
fn selector_values_compare_as_strings() {
    let model = model();
    assert_eq!(
        get(&model, "hosts[port=2222].name").unwrap(),
        Some(&json!("node02"))
    );
}

#[test]
fn selector_values_may_contain_dots() {
    let model = model();
    assert_eq!(
        get(&model, "hosts[ip=10.0.0.2].name").unwrap(),
        Some(&json!("node02"))
    );
}

#[test]
fn an_index_selector_picks_an_item_of_a_plain_list() {
    let mut model = model();
    apply(&mut model, &set("hosts[1].name", json!("node09"))).unwrap();
    assert_eq!(model["hosts"][1]["name"], json!("node09"));
}

#[test]
fn an_index_selector_picks_the_nth_child_with_a_tag() {
    let model = model();
    let path = "cluster.cib.configuration.crm_config.cluster_property_set[1].@id";
    assert_eq!(
        get(&model, path).unwrap(),
        Some(&json!("cib-bootstrap-options"))
    );
    let second_nvpair = format!("{BOOTSTRAP}.nvpair[1].@name");
    assert_eq!(
        get(&model, &second_nvpair).unwrap(),
        Some(&json!("maintenance-mode"))
    );
}

#[test]
fn an_attribute_selector_reads_and_writes_attributes() {
    let mut model = model();
    assert_eq!(
        get(&model, "cluster.cib.@epoch").unwrap(),
        Some(&json!("12"))
    );
    assert_eq!(get(&model, "cluster.cib.@nope").unwrap(), None);
    apply(&mut model, &set("cluster.cib.@num_updates", json!(3))).unwrap();
    assert_eq!(model["cluster"]["cib"]["attrs"]["num_updates"], json!("3"));
    let message = err(
        &mut model,
        &set("cluster.cib.@epoch", json!({"not": "text"})),
    );
    assert!(message.contains("\"@epoch\""), "{message}");
}

#[test]
fn the_fields_of_an_xml_element_stay_reachable_by_name() {
    let mut model = model();
    let path = format!("{BOOTSTRAP}.nvpair[name=maintenance-mode].attrs.value");
    apply(&mut model, &set(&path, json!("true"))).unwrap();
    let attr = format!("{BOOTSTRAP}.nvpair[name=maintenance-mode].@value");
    assert_eq!(get(&model, &attr).unwrap(), Some(&json!("true")));
    assert_eq!(get(&model, "cluster.cib.tag").unwrap(), Some(&json!("cib")));
}

#[test]
fn get_answers_none_when_nothing_matches() {
    let model = model();
    for path in [
        "hosts[name=node09].ip",
        "hosts[7]",
        "cluster.cib.configuration.nope",
        "cluster.cib.@nope",
        "missing.key",
    ] {
        assert_eq!(get(&model, path).unwrap(), None, "{path}");
    }
}

#[test]
fn a_selector_that_matches_nothing_names_the_path_and_the_segment() {
    let cases = [
        ("hosts[name=node09].ip", "hosts[name=node09]"),
        ("hosts[5].ip", "hosts[5]"),
        ("cluster.cib.configuration.nope.x", "nope"),
        (
            "cluster.cib.configuration.crm_config.cluster_property_set[id=missing].@x",
            "cluster_property_set[id=missing]",
        ),
        (
            "cluster.cib.configuration.crm_config.cluster_property_set[9].@x",
            "cluster_property_set[9]",
        ),
        ("hosts.@x", "@x"),
    ];
    for (path, segment) in cases {
        let mut model = model();
        let message = err(&mut model, &set(path, json!("v")));
        assert!(
            message.contains(&format!("{path:?}")) && message.contains(&format!("{segment:?}")),
            "{path}: {message}"
        );
    }
}

#[test]
fn a_bad_path_is_an_error() {
    let model = model();
    for path in [
        "hosts[name=x",
        "hosts]",
        "hosts[]",
        "[name=x]",
        "hosts[x]",
        "@",
        "a..b",
    ] {
        assert!(get(&model, path).is_err(), "{path}");
    }
}

#[test]
fn remove_deletes_what_the_path_selects() {
    let mut model = model();
    let remove = |path: &str| Patch::Remove { path: path.into() };
    apply(&mut model, &remove("hosts[name=node01]")).unwrap();
    apply(
        &mut model,
        &remove(&format!("{BOOTSTRAP}.nvpair[name=stonith-enabled]")),
    )
    .unwrap();
    apply(&mut model, &remove("cluster.cib.@epoch")).unwrap();
    apply(&mut model, &remove("hosts[0].port")).unwrap();
    assert_eq!(
        model["hosts"],
        json!([{"name": "node02", "ip": "10.0.0.2"}])
    );
    let nvpairs = get(&model, BOOTSTRAP).unwrap().unwrap()["children"].clone();
    assert_eq!(nvpairs.as_array().unwrap().len(), 1);
    assert_eq!(nvpairs[0]["attrs"]["name"], json!("maintenance-mode"));
    assert_eq!(model["cluster"]["cib"]["attrs"], json!({}));
}

#[test]
fn remove_of_something_missing_names_the_segment() {
    let mut model = model();
    let message = err(
        &mut model,
        &Patch::Remove {
            path: "hosts[name=node09]".into(),
        },
    );
    assert!(message.contains("\"hosts[name=node09]\""), "{message}");
    let message = err(
        &mut model,
        &Patch::Remove {
            path: "cluster.cib.@nope".into(),
        },
    );
    assert!(message.contains("\"@nope\""), "{message}");
}

#[test]
fn unset_of_a_selector_that_matches_nothing_is_fine() {
    let mut model = model();
    let before = model.clone();
    apply(
        &mut model,
        &Patch::Unset {
            path: "hosts[name=node09].ip".into(),
        },
    )
    .unwrap();
    apply(
        &mut model,
        &Patch::Unset {
            path: format!("{BOOTSTRAP}.nvpair[name=nope]"),
        },
    )
    .unwrap();
    assert_eq!(model, before);
    apply(
        &mut model,
        &Patch::Unset {
            path: format!("{BOOTSTRAP}.nvpair[name=maintenance-mode]"),
        },
    )
    .unwrap();
    assert_eq!(
        get(&model, BOOTSTRAP).unwrap().unwrap()["children"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn append_pushes_to_a_list_or_adds_a_child_element() {
    let mut model = model();
    let append = |path: &str, value: Value| Patch::Append {
        path: path.into(),
        value,
    };
    apply(&mut model, &append("hosts", json!({"name": "node03"}))).unwrap();
    apply(&mut model, &append("hosts[name=node03].tags", json!("new"))).unwrap();
    let nvpair = element(
        "nvpair",
        json!({"id": "o3", "name": "stonith-timeout", "value": "150"}),
        vec![],
    );
    apply(&mut model, &append(BOOTSTRAP, nvpair.clone())).unwrap();
    assert_eq!(
        model["hosts"][2],
        json!({"name": "node03", "tags": ["new"]})
    );
    let children = get(&model, BOOTSTRAP).unwrap().unwrap()["children"].clone();
    assert_eq!(children[2], nvpair);
    let message = err(&mut model, &append(BOOTSTRAP, json!("not an element")));
    assert!(message.contains(BOOTSTRAP), "{message}");
    let message = err(&mut model, &append("hosts[0].name", json!("x")));
    assert!(message.contains("hosts[0].name"), "{message}");
}

#[test]
fn merge_deep_merges_a_map() {
    let mut model = json!({"a": {"b": {"c": 1, "d": 2}, "list": [1, 2]}});
    let merge = |path: &str, value: Value| Patch::Merge {
        path: path.into(),
        value,
    };
    apply(
        &mut model,
        &merge("a", json!({"b": {"d": 3, "e": 4}, "list": [9], "f": true})),
    )
    .unwrap();
    apply(&mut model, &merge("fresh.x", json!({"y": 1}))).unwrap();
    assert_eq!(
        model,
        json!({
            "a": {"b": {"c": 1, "d": 3, "e": 4}, "list": [9], "f": true},
            "fresh": {"x": {"y": 1}},
        })
    );
    assert!(apply(&mut model, &merge("a", json!(5))).is_err());
    assert!(apply(&mut model, &merge("a.b.c", json!({"z": 1}))).is_err());
}

#[test]
fn merge_into_an_xml_element_adds_attributes() {
    let mut model = model();
    apply(
        &mut model,
        &Patch::Merge {
            path: "cluster.cib".into(),
            value: json!({"attrs": {"num_updates": "4"}}),
        },
    )
    .unwrap();
    assert_eq!(
        model["cluster"]["cib"]["attrs"],
        json!({"epoch": "12", "num_updates": "4"})
    );
}

#[test]
fn the_new_operations_parse_from_yaml() {
    let patches: Vec<Patch> = serde_yaml_ng::from_str(
        "- remove: { path: a }\n- append: { path: b, value: 1 }\n- merge: { path: c, value: { d: 1 } }\n",
    )
    .unwrap();
    assert_eq!(
        patches,
        [
            Patch::Remove { path: "a".into() },
            Patch::Append {
                path: "b".into(),
                value: json!(1)
            },
            Patch::Merge {
                path: "c".into(),
                value: json!({"d": 1})
            },
        ]
    );
    let two: Result<Vec<Patch>, _> =
        serde_yaml_ng::from_str("- remove: { path: a }\n  set: { path: a, value: 1 }\n");
    assert!(two.unwrap_err().to_string().contains("exactly one of"));
}

// Fix round 1: quoted segments, the [*] selector, atomic patches.

#[test]
fn a_quoted_key_addresses_a_key_with_dots() {
    let mut model = json!({"units": {"sbd.service": {"enabled": false}}});
    apply(
        &mut model,
        &set(r#"units["sbd.service"].enabled"#, json!(true)),
    )
    .unwrap();
    assert_eq!(model, json!({"units": {"sbd.service": {"enabled": true}}}));
    assert_eq!(
        get(&model, r#"units["sbd.service"].enabled"#).unwrap(),
        Some(&json!(true))
    );
    // A new key with dots stays one key, it does not become nested maps.
    apply(
        &mut model,
        &set(r#"units["corosync.service"]"#, json!({"on": 1})),
    )
    .unwrap();
    assert_eq!(model["units"]["corosync.service"], json!({"on": 1}));
    // A segment can be only a quoted key, and a quoted key holds any character.
    apply(&mut model, &set(r#"["top.level"]"#, json!(1))).unwrap();
    assert_eq!(model["top.level"], json!(1));
    let odd = r#"files["/etc/a[1] \"x\" \\.conf"].mode"#;
    apply(&mut model, &set(odd, json!("0644"))).unwrap();
    assert_eq!(
        model["files"][r#"/etc/a[1] "x" \.conf"#]["mode"],
        json!("0644")
    );
    assert_eq!(get(&model, odd).unwrap(), Some(&json!("0644")));
}

#[test]
fn quoted_selector_values_may_hold_dots_brackets_and_quotes() {
    let model = json!({"items": [
        {"name": "a.b", "v": 1},
        {"name": "x]y", "v": 2},
        {"name": "say \"hi\"", "v": 3},
    ]});
    assert_eq!(
        get(&model, r#"items[name="a.b"].v"#).unwrap(),
        Some(&json!(1))
    );
    assert_eq!(
        get(&model, r#"items[name="x]y"].v"#).unwrap(),
        Some(&json!(2))
    );
    assert_eq!(
        get(&model, r#"items[name="say \"hi\""].v"#).unwrap(),
        Some(&json!(3))
    );
    let mut cib = model_with_dotted_nvpair();
    apply(
        &mut cib,
        &set(
            &format!(r#"{BOOTSTRAP}.nvpair[name="a.b"].@value"#),
            json!("on"),
        ),
    )
    .unwrap();
    assert_eq!(
        get(&cib, &format!(r#"{BOOTSTRAP}.nvpair[name="a.b"].@value"#)).unwrap(),
        Some(&json!("on"))
    );
}

fn model_with_dotted_nvpair() -> Value {
    let mut model = model();
    apply(
        &mut model,
        &Patch::Append {
            path: BOOTSTRAP.into(),
            value: element(
                "nvpair",
                json!({"id": "o3", "name": "a.b", "value": "off"}),
                vec![],
            ),
        },
    )
    .unwrap();
    model
}

#[test]
fn a_quoted_key_on_a_list_is_an_error() {
    let mut model = json!({"nodes": ["a"]});
    let message = err(&mut model, &set(r#"nodes["0"]"#, json!("b")));
    assert!(
        message.contains(r#"segment "[\"0\"]": a quoted key needs a map"#),
        "{message}"
    );
    assert_eq!(model, json!({"nodes": ["a"]}));
}

#[test]
fn bad_quoting_is_an_error() {
    for path in [
        r#"units["a"#,
        r#"units["a"x]"#,
        r#"a[name="x]"#,
        r#"a."b""#,
        r#"a"b".c"#,
        r#"a[name="x"y]"#,
        r#"units["a\q"]"#,
    ] {
        let message = format!("{:#}", get(&json!({}), path).unwrap_err());
        assert!(message.contains("invalid patch path"), "{path}: {message}");
    }
}

#[test]
fn a_star_selector_changes_every_item_of_a_list() {
    let mut model = model();
    apply(&mut model, &set("hosts[*].role", json!("member"))).unwrap();
    assert_eq!(model["hosts"][0]["role"], json!("member"));
    assert_eq!(model["hosts"][1]["role"], json!("member"));
    apply(
        &mut model,
        &Patch::Unset {
            path: "hosts[*].port".into(),
        },
    )
    .unwrap();
    assert!(model["hosts"][0].get("port").is_none() && model["hosts"][1].get("port").is_none());
    apply(
        &mut model,
        &Patch::Merge {
            path: "hosts[*]".into(),
            value: json!({"os": {"name": "sles"}}),
        },
    )
    .unwrap();
    assert_eq!(model["hosts"][1]["os"], json!({"name": "sles"}));
}

#[test]
fn a_star_selector_changes_every_child_with_the_tag() {
    let mut model = model();
    apply(
        &mut model,
        &set(&format!("{BOOTSTRAP}.nvpair[*].@managed"), json!(false)),
    )
    .unwrap();
    let pairs = get(&model, &format!("{BOOTSTRAP}.children"))
        .unwrap()
        .unwrap();
    for pair in pairs.as_array().unwrap() {
        assert_eq!(pair["attrs"]["managed"], json!("false"), "{pair}");
    }
    // The other property set has no nvpair: it is not touched.
    apply(
        &mut model,
        &Patch::Remove {
            path: format!("{BOOTSTRAP}.nvpair[*]"),
        },
    )
    .unwrap();
    assert_eq!(
        get(&model, &format!("{BOOTSTRAP}.children")).unwrap(),
        Some(&json!([]))
    );
}

#[test]
fn a_star_selector_with_no_match_is_fine() {
    let mut model = json!({"hosts": [], "list": []});
    apply(&mut model, &set("hosts[*].role", json!("x"))).unwrap();
    apply(
        &mut model,
        &Patch::Remove {
            path: "list[*]".into(),
        },
    )
    .unwrap();
    // A missing list has no items either.
    apply(&mut model, &set("absent[*].role", json!("x"))).unwrap();
    assert_eq!(model, json!({"hosts": [], "list": []}));
}

#[test]
fn increment_reads_and_writes_an_attribute_as_text() {
    let mut model = model();
    let path = "cluster.cib.@epoch";
    for _ in 0..2 {
        apply(
            &mut model,
            &Patch::Increment {
                path: path.into(),
                by: 1,
            },
        )
        .unwrap();
    }
    assert_eq!(get(&model, path).unwrap(), Some(&json!("14")));
}

#[test]
fn a_failed_patch_leaves_the_model_unchanged() {
    let mut model = json!({});
    assert!(apply(&mut model, &set("new.key.@attr", json!("v"))).is_err());
    assert_eq!(model, json!({}));

    let before = json!({"hosts": [{"sub": {}}, {"sub": "text"}]});
    let mut model = before.clone();
    assert!(apply(&mut model, &set("hosts[*].sub.x", json!(1))).is_err());
    assert_eq!(model, before);
}
