// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The round-trip with the `ids.yaml` of an imported scenario: fixture IDs map to the IDs
//! that the fake hosts send and compare exactly, a listed difference passes, an unlisted one
//! fails, and a payload that the agent never sends is not waited for.

use barbecue::roundtrip::{self, Expectations, Expected, Fixture, Ids, Report, Rules};
use barbecue_core::api::{CollectedPayload, HostInfo};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The fixture Id of the hana_angi cluster.
const ANGI_ID: &str = "04dcf01eefda0e3b4cc897968150169e";

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/photofinish/hana-scale-up-angi")
}

fn fixtures() -> Vec<Fixture> {
    roundtrip::load_fixtures(&fixture_dir()).unwrap()
}

fn stack_hosts() -> Vec<HostInfo> {
    ["vmangi01", "vmangi02"]
        .iter()
        .enumerate()
        .map(|(i, name)| HostInfo {
            name: (*name).to_string(),
            ip: format!("172.31.8.{}", 11 + i),
            machine_id: format!("{i:032}"),
            agent_id: format!("00000000-0000-0000-0000-00000000000{i}"),
            sap_instances: vec![],
            synced_generation: None,
            agent: Default::default(),
        })
        .collect()
}

fn collected_as_fixtures() -> Vec<CollectedPayload> {
    let hosts = stack_hosts();
    let fixtures = fixtures();
    roundtrip::map_to_hosts(&fixtures, &hosts)
        .unwrap()
        .iter()
        .map(|(host, fixture)| CollectedPayload {
            host: Some(host.clone()),
            agent_id: hosts
                .iter()
                .find(|h| &h.name == host)
                .unwrap()
                .agent_id
                .clone(),
            discovery_type: fixture.discovery_type.clone(),
            count: 1,
            received_at: "2026-11-28T10:00:00Z".into(),
            payload: fixture.payload.clone(),
        })
        .collect()
}

fn payload_mut<'a>(
    collected: &'a mut [CollectedPayload],
    host: &str,
    discovery_type: &str,
) -> &'a mut Value {
    &mut collected
        .iter_mut()
        .find(|c| c.host.as_deref() == Some(host) && c.discovery_type == discovery_type)
        .unwrap()
        .payload
}

fn compare(collected: &[CollectedPayload], expectations: &Expectations) -> Report {
    roundtrip::compare_expecting(
        &Rules::shipped(),
        &fixtures(),
        &[],
        &stack_hosts(),
        collected,
        expectations,
    )
    .unwrap()
}

fn expected(host: &str, discovery_type: &str, path: &str) -> Expected {
    Expected {
        host: host.into(),
        discovery_type: discovery_type.into(),
        path: Some(path.into()),
        absent: false,
        value: None,
        reason: "a test".into(),
    }
}

#[test]
fn a_listed_difference_passes_and_an_unlisted_one_fails() {
    let mut collected = collected_as_fixtures();
    payload_mut(&mut collected, "vmangi01", "host_discovery")["os_version"] = json!("16.0");
    let expectations = Expectations {
        expected: vec![expected("vmangi01", "host_discovery", "$.os_version")],
        ..Expectations::default()
    };
    let report = compare(&collected, &expectations);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
    let host = report
        .payloads
        .iter()
        .find(|p| p.host == "vmangi01" && p.discovery_type == "host_discovery")
        .unwrap();
    assert_eq!(host.expected.len(), 1);
    assert!(
        report
            .text()
            .contains("vmangi01 host_discovery: equal, 1 expected difference ("),
        "{}",
        report.text()
    );

    payload_mut(&mut collected, "vmangi01", "host_discovery")["cpu_count"] = json!(99);
    let report = compare(&collected, &expectations);
    assert_eq!(report.exit_code(), 1);
    let paths: Vec<&str> = report
        .payloads
        .iter()
        .flat_map(|p| p.differences.iter().map(|d| d.path.as_str()))
        .collect();
    assert_eq!(paths, ["$.cpu_count"], "{}", report.text());
}

/// An expected difference with a `value` says what the agent sends there: the comparison
/// takes that value instead of the fixture one, so a payload that still has the fixture
/// value fails, and so does any other value.
#[test]
fn an_expected_value_is_compared_exactly() {
    let mut collected = collected_as_fixtures();
    let expectations = Expectations {
        expected: vec![Expected {
            value: Some(json!("16.0")),
            ..expected("vmangi01", "host_discovery", "$.os_version")
        }],
        ..Expectations::default()
    };
    // The agent still sends the fixture value: a difference.
    let report = compare(&collected, &expectations);
    assert_eq!(report.exit_code(), 1, "{}", report.text());
    // It sends the expected value: equal.
    payload_mut(&mut collected, "vmangi01", "host_discovery")["os_version"] = json!("16.0");
    let report = compare(&collected, &expectations);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
    // It sends something else: a difference.
    payload_mut(&mut collected, "vmangi01", "host_discovery")["os_version"] = json!("17.0");
    let report = compare(&collected, &expectations);
    assert_eq!(report.exit_code(), 1, "{}", report.text());
}

/// A listed path covers the values below it, and only on its own host and type.
#[test]
fn a_listed_path_covers_the_values_below_it_on_its_host_and_type() {
    let mut collected = collected_as_fixtures();
    payload_mut(&mut collected, "vmangi02", "ha_cluster_discovery")["Crmmon"]["Nodes"][1]["Online"] =
        json!(false);
    payload_mut(&mut collected, "vmangi01", "ha_cluster_discovery")["Crmmon"]["Nodes"][1]["Online"] =
        json!(false);
    let expectations = Expectations {
        expected: vec![expected(
            "vmangi02",
            "ha_cluster_discovery",
            "$.Crmmon.Nodes",
        )],
        ..Expectations::default()
    };
    let report = compare(&collected, &expectations);
    let unexpected: Vec<(String, String)> = report
        .payloads
        .iter()
        .flat_map(|p| {
            p.differences
                .iter()
                .map(|d| (p.host.clone(), d.path.clone()))
        })
        .collect();
    assert_eq!(
        unexpected,
        [(
            "vmangi01".to_string(),
            "$.Crmmon.Nodes[1].Online".to_string()
        )]
    );
}

/// Without an ID map the cluster Id is ignored (ignore.yaml). With one, the fixture Id maps
/// to the Id that the fake cluster sends, and the two compare.
#[test]
fn mapped_ids_compare_exactly() {
    let mut collected = collected_as_fixtures();
    for host in ["vmangi01", "vmangi02"] {
        payload_mut(&mut collected, host, "ha_cluster_discovery")["Id"] =
            json!("aaaabbbbccccddddeeeeffff00001111");
    }
    assert_eq!(compare(&collected, &Expectations::default()).exit_code(), 0);

    let mapped = Expectations {
        payload_ids: BTreeMap::from([(
            ANGI_ID.to_string(),
            "aaaabbbbccccddddeeeeffff00001111".to_string(),
        )]),
        ..Expectations::default()
    };
    let report = compare(&collected, &mapped);
    assert_eq!(report.exit_code(), 0, "{}", report.text());

    payload_mut(&mut collected, "vmangi02", "ha_cluster_discovery")["Id"] =
        json!("99998888777766665555444433332222");
    let report = compare(&collected, &mapped);
    let paths: Vec<(String, String)> = report
        .payloads
        .iter()
        .flat_map(|p| {
            p.differences
                .iter()
                .map(|d| (p.host.clone(), d.path.clone()))
        })
        .collect();
    assert_eq!(paths, [("vmangi02".to_string(), "$.Id".to_string())]);
}

/// The agent never sends some payloads (gcp with null metadata). An absent pair is neither
/// waited for nor compared.
#[test]
fn an_absent_payload_is_not_waited_for() {
    let mut collected = collected_as_fixtures();
    collected.retain(|c| {
        !(c.host.as_deref() == Some("vmangi01") && c.discovery_type == "cloud_discovery")
    });
    let expectations = Expectations {
        expected: vec![Expected {
            host: "vmangi01".into(),
            discovery_type: "cloud_discovery".into(),
            path: None,
            absent: true,
            value: None,
            reason: "a test".into(),
        }],
        ..Expectations::default()
    };
    let fixtures = fixtures();
    let mapping = roundtrip::map_to_hosts(&fixtures, &stack_hosts()).unwrap();
    let wanted = roundtrip::wanted_expecting(&mapping, &expectations);
    assert!(roundtrip::missing(&wanted, &collected).is_empty());
    let report = compare(&collected, &expectations);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
    assert!(
        report
            .text()
            .contains("vmangi01 cloud_discovery: absent, as expected"),
        "{}",
        report.text()
    );
}

#[test]
fn ids_yaml_selects_the_base_list_or_the_list_of_an_entry() {
    let text = format!(
        r#"
scenario: hana-scale-up-angi
replace:
  "web-a": "web-b"
clusters:
  - name: hana_angi
    fixture_id: {ANGI_ID}
    id: aaaabbbbccccddddeeeeffff00001111
    fixture_web_id: web-a
    web_id: web-b
expected:
  - host: vmangi01
    discovery_type: host_discovery
    path: $.os_version
    reason: base
entries:
  cluster-hana-scale-up-angi-failover:
    - host: vmangi02
      discovery_type: ha_cluster_discovery
      path: $.Crmmon
      reason: entry
"#
    );
    let ids: Ids = serde_yaml_ng::from_str(&text).unwrap();
    let base = Expectations::from_ids(&ids, None).unwrap();
    assert_eq!(base.expected.len(), 1);
    assert_eq!(base.expected[0].reason, "base");
    assert_eq!(
        base.payload_ids.get(ANGI_ID).map(String::as_str),
        Some("aaaabbbbccccddddeeeeffff00001111")
    );
    let entry = Expectations::from_ids(&ids, Some("cluster-hana-scale-up-angi-failover")).unwrap();
    assert_eq!(entry.expected[0].reason, "entry");
    let error = Expectations::from_ids(&ids, Some("nope")).unwrap_err();
    assert!(format!("{error:#}").contains("nope"), "{error:#}");
}
