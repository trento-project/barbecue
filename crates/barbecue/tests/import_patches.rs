// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The model difference between two imported scenarios, written as patches in the path
//! grammar of `barbecue_core::patch`: what a photofinish variant changes in its base.

use barbecue::import::model_patches;
use barbecue_core::model::Patch;
use barbecue_core::patch;
use serde_json::{Value, json};

fn apply(model: &Value, patches: &[Patch]) -> Value {
    let mut out = model.clone();
    for p in patches {
        patch::apply(&mut out, p).unwrap_or_else(|e| panic!("{p:?}: {e:#}"));
    }
    out
}

fn paths(patches: &[Patch]) -> Vec<String> {
    patches
        .iter()
        .map(|p| match p {
            Patch::Set { path, value } => format!("set {path} = {value}"),
            Patch::Unset { path } => format!("unset {path}"),
            Patch::Append { path, value } => format!("append {path} = {value}"),
            Patch::Remove { path } => format!("remove {path}"),
            other => format!("{other:?}"),
        })
        .collect()
}

fn element(tag: &str, attrs: Value, children: Vec<Value>) -> Value {
    json!({ "tag": tag, "attrs": attrs, "children": children })
}

fn crm_mon(sync_state: &str, dc: &str) -> Value {
    element(
        "crm_mon",
        json!({}),
        vec![
            element(
                "nodes",
                json!({}),
                vec![
                    element(
                        "node",
                        json!({"name": "a", "is_dc": if dc == "a" {"true"} else {"false"}}),
                        vec![],
                    ),
                    element(
                        "node",
                        json!({"name": "b", "is_dc": if dc == "b" {"true"} else {"false"}}),
                        vec![],
                    ),
                ],
            ),
            element(
                "node_attributes",
                json!({}),
                vec![element(
                    "node",
                    json!({"name": "a"}),
                    vec![
                        element(
                            "attribute",
                            json!({"name": "hana_prd_sync_state", "value": sync_state}),
                            vec![],
                        ),
                        element(
                            "attribute",
                            json!({"name": "hana_prd_srmode", "value": "sync"}),
                            vec![],
                        ),
                    ],
                )],
            ),
        ],
    )
}

fn model(provider: &str, sync_state: &str, dc: &str) -> Value {
    json!({
        "name": "s",
        "hosts": [
            {"name": "a", "cloud": {"provider": provider}, "saptune": {"status": {"x": 1}},
             "sap": {"systems": [{"sid": "PRD", "instances": [
                 {"name": "HDB00", "system_instances": [{"hostname": "a", "dispstatus": "SAPControl-GREEN"}]}
             ]}]}},
            {"name": "b", "cloud": {"provider": provider}}
        ],
        "clusters": [{"name": "c", "nodes": ["a", "b"], "crm_mon": crm_mon(sync_state, dc)}]
    })
}

#[test]
fn equal_models_give_no_patch() {
    let m = model("azure", "SOK", "a");
    assert!(model_patches(&m, &m).unwrap().is_empty());
}

#[test]
fn a_changed_value_is_one_set_on_its_path() {
    let base = model("azure", "SOK", "a");
    let mut variant = base.clone();
    variant["hosts"][1]["cloud"]["provider"] = json!("kvm");
    let patches = model_patches(&base, &variant).unwrap();
    assert_eq!(
        paths(&patches),
        [r#"set hosts[name=b].cloud.provider = "kvm""#]
    );
    assert_eq!(apply(&base, &patches), variant);
}

#[test]
fn a_removed_key_is_an_unset_and_an_added_one_a_set() {
    let base = model("azure", "SOK", "a");
    let mut variant = base.clone();
    variant["hosts"][0]
        .as_object_mut()
        .unwrap()
        .remove("saptune");
    variant["hosts"][1]["sap_instances"] = json!(["00"]);
    let patches = model_patches(&base, &variant).unwrap();
    assert_eq!(
        paths(&patches),
        [
            "unset hosts[name=a].saptune",
            r#"set hosts[name=b].sap_instances = ["00"]"#
        ]
    );
    assert_eq!(apply(&base, &patches), variant);
}

/// XML children are found by tag and their id or name attribute, attributes with `@`.
#[test]
fn an_xml_attribute_is_found_by_its_element_selectors() {
    let base = model("azure", "SFAIL", "a");
    let variant = model("azure", "SOK", "b");
    let patches = model_patches(&base, &variant).unwrap();
    assert_eq!(
        paths(&patches),
        [
            r#"set clusters[name=c].crm_mon.nodes.node[name=a].@is_dc = "false""#,
            r#"set clusters[name=c].crm_mon.nodes.node[name=b].@is_dc = "true""#,
            r#"set clusters[name=c].crm_mon.node_attributes.node.attribute[name=hana_prd_sync_state].@value = "SOK""#,
        ]
    );
    assert_eq!(apply(&base, &patches), variant);
    assert_eq!(
        apply(&variant, &model_patches(&variant, &base).unwrap()),
        base
    );
}

/// Items of a list of maps are found by their name, id or sid.
#[test]
fn list_items_are_found_by_their_key() {
    let base = model("azure", "SOK", "a");
    let mut variant = base.clone();
    variant["hosts"][0]["sap"]["systems"][0]["instances"][0]["system_instances"][0]["dispstatus"] =
        json!("SAPControl-RED");
    let patches = model_patches(&base, &variant).unwrap();
    assert_eq!(
        paths(&patches),
        [
            r#"set hosts[name=a].sap.systems[sid=PRD].instances[name=HDB00].system_instances.0.dispstatus = "SAPControl-RED""#
        ]
    );
    assert_eq!(apply(&base, &patches), variant);
}

/// When the items of a list change (another count, other keys), the whole list is set.
#[test]
fn a_list_with_other_items_is_set_whole() {
    let base = model("azure", "SOK", "a");
    let mut variant = base.clone();
    variant["hosts"][0]["sap"]["systems"][0]["instances"][0]["name"] = json!("HDB11");
    let patches = model_patches(&base, &variant).unwrap();
    assert_eq!(patches.len(), 1, "{:?}", paths(&patches));
    assert!(
        paths(&patches)[0].starts_with("set hosts[name=a].sap.systems[sid=PRD].instances = "),
        "{:?}",
        paths(&patches)
    );
    assert_eq!(apply(&base, &patches), variant);
}

/// Hosts are containers of the stack: a variant cannot add or remove one.
#[test]
fn a_variant_with_other_hosts_is_an_error() {
    let base = model("azure", "SOK", "a");
    let mut variant = base.clone();
    variant["hosts"].as_array_mut().unwrap().pop();
    let error = model_patches(&base, &variant).unwrap_err();
    assert!(format!("{error:#}").contains("host"), "{error:#}");
}

/// A key with a dot or a value with a bracket is quoted.
#[test]
fn keys_and_values_that_need_quotes_are_quoted() {
    let mut base = model("azure", "SOK", "a");
    base["hosts"][0]["units"] = json!({"pacemaker.service": {"unit_file_state": "enabled"}});
    base["hosts"][0]["sap"]["systems"][0]["sid"] = json!("a]b");
    let mut variant = base.clone();
    variant["hosts"][0]["units"]["pacemaker.service"]["unit_file_state"] = json!("disabled");
    variant["hosts"][0]["sap"]["systems"][0]["instances"][0]["system_instances"][0]["hostname"] =
        json!("z");
    let patches = model_patches(&base, &variant).unwrap();
    assert_eq!(
        paths(&patches),
        [
            r#"set hosts[name=a].sap.systems[sid="a]b"].instances[name=HDB00].system_instances.0.hostname = "z""#,
            r#"set hosts[name=a].units["pacemaker.service"].unit_file_state = "disabled""#,
        ]
    );
    assert_eq!(apply(&base, &patches), variant);
}
