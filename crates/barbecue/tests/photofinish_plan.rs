// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! What `barbecue photofinish <entry>` does on a running stack: it gives the payloads of the
//! entry back their base values, then applies the action of the entry. An entry that sets
//! other payloads stays, as with photofinish, where a file replaces only the last payload of
//! its host and type.

use barbecue::import::photofinish::{Catalog, Entry};
use barbecue_core::model::Patch;
use barbecue_core::patch;
use serde_json::{Value, json};

fn base() -> Value {
    json!({
        "name": "land",
        "hosts": [
            {"name": "a", "ip": "10.0.0.1", "agent": {"force_id": "id-a"},
             "saptune": {"status": {"tuning": "compliant"}},
             "sap": {"systems": [{"sid": "PRD", "instances": [{"name": "HDB00"}]}]}},
            {"name": "b", "ip": "10.0.0.2", "agent": {"force_id": "id-b"},
             "saptune": {"status": {"tuning": "compliant"}}}
        ],
        "clusters": [{"name": "c", "nodes": ["a", "b"], "state": "S_IDLE"}]
    })
}

fn entry(regions: &[&str]) -> Entry {
    Entry {
        bases: vec!["land".into()],
        action: Some("e".into()),
        revert: Some("revert-e".into()),
        regions: regions.iter().map(|r| r.to_string()).collect(),
        ..Entry::default()
    }
}

fn catalog(entries: &[(&str, Entry)]) -> Catalog {
    Catalog {
        entries: entries
            .iter()
            .map(|(n, e)| (n.to_string(), e.clone()))
            .collect(),
    }
}

fn apply(model: &Value, patches: &[Patch]) -> Value {
    let mut out = model.clone();
    for p in patches {
        patch::apply(&mut out, p).unwrap_or_else(|e| panic!("{p:?}: {e:#}"));
    }
    out
}

/// A live model where earlier entries changed the SAP systems of a, the saptune status of b
/// and the cluster state, and stopped the agent of a.
fn live() -> Value {
    let mut live = base();
    live["hosts"][0]["sap"]["systems"][0]["instances"] = json!([]);
    live["hosts"][0]["agent"]["running"] = json!(false);
    live["hosts"][1]["saptune"]["status"]["tuning"] = json!("not-compliant");
    live["clusters"][0]["state"] = json!("S_TRANSITION_ENGINE");
    live
}

#[test]
fn the_restore_gives_back_only_the_payloads_of_the_entry() {
    let c = catalog(&[("e", entry(&["a:sap_system_discovery"]))]);
    let plan = c.plan("e", "land", &base(), &live()).unwrap();
    assert_eq!(plan.action, "e");
    let after = apply(&live(), &plan.restore);
    let mut want = live();
    want["hosts"][0]["sap"] = base()["hosts"][0]["sap"].clone();
    assert_eq!(after, want);
}

#[test]
fn a_host_wide_region_gives_back_every_payload_of_the_host_but_not_its_agent() {
    let c = catalog(&[("e", entry(&["b:*", "a:*"]))]);
    let plan = c.plan("e", "land", &base(), &live()).unwrap();
    let after = apply(&live(), &plan.restore);
    let mut want = base();
    // The agent of a stays stopped: the action of the entry starts it.
    want["hosts"][0]["agent"]["running"] = json!(false);
    want["clusters"][0]["state"] = json!("S_TRANSITION_ENGINE");
    assert_eq!(after, want);
}

#[test]
fn a_cluster_region_gives_back_the_cluster() {
    let c = catalog(&[("e", entry(&["cluster:c"]))]);
    let plan = c.plan("e", "land", &base(), &live()).unwrap();
    let after = apply(&live(), &plan.restore);
    let mut want = live();
    want["clusters"][0]["state"] = json!("S_IDLE");
    assert_eq!(after, want);
}

#[test]
fn nothing_to_give_back_is_an_empty_restore() {
    let c = catalog(&[("e", entry(&["b:saptune_discovery"]))]);
    let plan = c.plan("e", "land", &base(), &base()).unwrap();
    assert!(plan.restore.is_empty(), "{:?}", plan.restore);
}

#[test]
fn an_entry_of_another_landscape_names_the_scenario_to_start() {
    let c = catalog(&[("e", entry(&["a:*"]))]);
    let error = c.plan("e", "other", &base(), &base()).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("land") && text.contains("other"), "{text}");
}

#[test]
fn an_entry_without_an_action_says_why() {
    let gone = Entry {
        not_reproducible: Some("no landscape holds its host".into()),
        ..Entry::default()
    };
    let c = catalog(&[("gone", gone)]);
    let error = c.plan("gone", "land", &base(), &base()).unwrap_err();
    assert!(
        format!("{error:#}").contains("no landscape holds its host"),
        "{error:#}"
    );
}

#[test]
fn an_unknown_entry_is_an_error() {
    let c = catalog(&[("e", entry(&["a:*"]))]);
    let error = c.plan("nope", "land", &base(), &base()).unwrap_err();
    assert!(format!("{error:#}").contains("nope"), "{error:#}");
}

/// A host whose name starts like a cluster region is still a host.
#[test]
fn a_host_named_like_a_cluster_region_is_a_host() {
    let mut base = base();
    base["hosts"][1]["name"] = json!("cluster01");
    base["clusters"][0]["nodes"] = json!(["a", "cluster01"]);
    let mut live = base.clone();
    live["hosts"][1]["saptune"]["status"]["tuning"] = json!("not-compliant");
    let c = catalog(&[("e", entry(&["cluster01:*"]))]);
    let plan = c.plan("e", "land", &base, &live).unwrap();
    assert_eq!(apply(&live, &plan.restore), base);
}

fn fleet(bases: &[&str]) -> Entry {
    Entry {
        bases: bases.iter().map(|b| b.to_string()).collect(),
        action: Some("fleet".into()),
        regions: vec!["a:*".into(), "b:*".into(), "cluster:c".into()],
        directories: vec!["land".into()],
        ..Entry::default()
    }
}

/// A whole fleet on its own landscape: the stack resets, which also undoes every earlier
/// entry, then the action runs.
#[test]
fn a_fleet_on_its_own_landscape_resets_the_stack() {
    let c = catalog(&[("fleet", fleet(&["land", "demo"]))]);
    let plan = c.plan("fleet", "land", &base(), &live()).unwrap();
    assert!(plan.reset);
    assert!(plan.restore.is_empty(), "{:?}", plan.restore);
    assert_eq!(plan.action, "fleet");
}

/// The same fleet on a landscape that holds other fleets too: a reset would pause them, so
/// only the regions of the fleet get their base values.
#[test]
fn a_fleet_on_a_larger_landscape_gives_back_only_its_regions() {
    let c = catalog(&[("fleet", fleet(&["land", "demo"]))]);
    let plan = c.plan("fleet", "demo", &base(), &live()).unwrap();
    assert!(!plan.reset);
    let mut want = base();
    want["hosts"][0]["agent"]["running"] = json!(false);
    assert_eq!(apply(&live(), &plan.restore), want);
}

/// A file entry never resets.
#[test]
fn a_file_entry_never_resets() {
    let c = catalog(&[("e", entry(&["a:*"]))]);
    assert!(!c.plan("e", "land", &base(), &live()).unwrap().reset);
}

/// After specs with salted identities ran on the stack, the hosts have other agent IDs than
/// the entries expect: the stack resets to the fixture identities first.
#[test]
fn a_stack_with_other_identities_resets_first() {
    let c = catalog(&[("e", entry(&["a:saptune_discovery"]))]);
    let mut salted = base();
    salted["hosts"][0]["agent"]
        .as_object_mut()
        .unwrap()
        .remove("force_id");
    salted["hosts"][0]["machine_id"] = json!("0123");
    let plan = c.plan("e", "land", &base(), &salted).unwrap();
    assert!(plan.reset);
    assert!(plan.restore.is_empty(), "{:?}", plan.restore);
    let mut other_key = base();
    other_key["clusters"][0]["authkey_hex"] = json!("00");
    assert!(c.plan("e", "land", &base(), &other_key).unwrap().reset);
}

/// An entry whose change web cannot show fails with the reason, so a web e2e test that loads
/// it fails at the load, not at a later check.
#[test]
fn an_entry_that_web_cannot_show_fails_with_its_reason() {
    let hidden = Entry {
        not_visible: Some("agent 3.2.0 does not report the device".into()),
        notes: vec!["it is not in SBD_DEVICE".into()],
        ..entry(&["a:*"])
    };
    let c = catalog(&[("hidden", hidden)]);
    let error = format!(
        "{:#}",
        c.plan("hidden", "land", &base(), &base()).unwrap_err()
    );
    assert!(
        error.contains("does not report the device") && error.contains("SBD_DEVICE"),
        "{error}"
    );
}
