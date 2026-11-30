// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The round-trip comparator on real discovery payloads of web 3.2.0
//! (`test/fixtures/scenarios/hana-scale-up-angi`, copied to `tests/fixtures/photofinish`).

use barbecue::roundtrip::{self, Fixture, Report, Rules};
use barbecue_core::api::{CollectedPayload, HostInfo};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const VMANGI02: &str = "4b67842f-ccf7-46a4-a344-9e918648b117";
const VMANGI01: &str = "851a4dd3-9693-44c3-a40b-b32d22872e74";

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/photofinish/hana-scale-up-angi")
}

fn fixtures() -> Vec<Fixture> {
    roundtrip::load_fixtures(&fixture_dir()).unwrap()
}

/// The stack hosts carry the fixture host names, as an imported scenario does, but their
/// own agent IDs and compose IPs.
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

/// What the controller would hold if the agents sent exactly the fixture payloads.
fn collected_as_fixtures() -> Vec<CollectedPayload> {
    let hosts = stack_hosts();
    let fixtures = fixtures();
    let mapping = roundtrip::map_to_hosts(&fixtures, &hosts).unwrap();
    mapping
        .iter()
        .map(|(host, fixture)| {
            let info = hosts.iter().find(|h| &h.name == host).unwrap();
            CollectedPayload {
                host: Some(host.clone()),
                agent_id: info.agent_id.clone(),
                discovery_type: fixture.discovery_type.clone(),
                count: 1,
                received_at: "2026-11-27T18:00:00Z".into(),
                payload: fixture.payload.clone(),
            }
        })
        .collect()
}

fn compare(collected: &[CollectedPayload]) -> Report {
    roundtrip::compare(&Rules::shipped(), &fixtures(), &stack_hosts(), collected).unwrap()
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

#[test]
fn fixture_files_map_to_hosts_through_the_hostname_of_their_agent() {
    let fixtures = fixtures();
    let mapping = roundtrip::map_to_hosts(&fixtures, &stack_hosts()).unwrap();
    let mut pairs: Vec<(String, String, String)> = mapping
        .iter()
        .map(|(host, f)| (host.clone(), f.agent_id.clone(), f.discovery_type.clone()))
        .collect();
    pairs.sort();
    let mut wanted: Vec<(String, String, String)> = Vec::new();
    for (host, agent) in [("vmangi01", VMANGI01), ("vmangi02", VMANGI02)] {
        for discovery_type in roundtrip::DISCOVERY_TYPES {
            wanted.push((host.into(), agent.into(), (*discovery_type).into()));
        }
    }
    wanted.sort();
    assert_eq!(pairs, wanted);
}

#[test]
fn a_fixture_host_without_a_stack_host_is_a_setup_error() {
    let mut hosts = stack_hosts();
    hosts.retain(|h| h.name != "vmangi01");
    let error = roundtrip::map_to_hosts(&fixtures(), &hosts)
        .unwrap_err()
        .to_string();
    assert!(error.contains("vmangi01"), "{error}");
}

/// A single file of a photofinish entry has no host discovery beside it: a host that forces
/// its agent ID takes it.
#[test]
fn a_file_without_host_discovery_maps_to_the_host_of_its_forced_agent_id() {
    let mut fixtures = fixtures();
    fixtures.retain(|f| f.agent_id == VMANGI02 && f.discovery_type == "ha_cluster_discovery");
    let mut hosts = stack_hosts();
    hosts[1].agent_id = VMANGI02.to_string();
    let mapping = roundtrip::map_to_hosts(&fixtures, &hosts).unwrap();
    let pairs: Vec<(&str, &str)> = mapping
        .iter()
        .map(|(host, f)| (host.as_str(), f.discovery_type.as_str()))
        .collect();
    assert_eq!(pairs, [("vmangi02", "ha_cluster_discovery")]);
}

#[test]
fn a_fixture_agent_without_host_discovery_is_a_setup_error() {
    let mut fixtures = fixtures();
    fixtures.retain(|f| !(f.agent_id == VMANGI02 && f.discovery_type == "host_discovery"));
    let error = roundtrip::map_to_hosts(&fixtures, &stack_hosts())
        .unwrap_err()
        .to_string();
    assert!(error.contains(VMANGI02), "{error}");
    assert!(error.contains("host_discovery"), "{error}");
}

#[test]
fn equal_payloads_give_exit_0() {
    let report = compare(&collected_as_fixtures());
    assert_eq!(report.exit_code(), 0, "{}", report.text());
    assert_eq!(report.payloads.len(), 12);
    assert!(report.payloads.iter().all(|p| p.differences.is_empty()));
}

#[test]
fn one_changed_value_gives_exit_1_and_names_its_path() {
    let mut collected = collected_as_fixtures();
    payload_mut(&mut collected, "vmangi02", "ha_cluster_discovery")["Crmmon"]["Nodes"][1]["Online"] =
        json!(false);
    let report = compare(&collected);
    assert_eq!(report.exit_code(), 1);
    let differences: Vec<_> = report
        .payloads
        .iter()
        .flat_map(|p| p.differences.iter().map(move |d| (p, d)))
        .collect();
    assert_eq!(differences.len(), 1, "{}", report.text());
    let (payload, difference) = differences[0];
    assert_eq!(payload.host, "vmangi02");
    assert_eq!(payload.discovery_type, "ha_cluster_discovery");
    assert_eq!(difference.path, "$.Crmmon.Nodes[1].Online");
    assert_eq!(difference.fixture, Some(json!(true)));
    assert_eq!(difference.collected, Some(json!(false)));
    let text = report.text();
    assert!(text.contains("$.Crmmon.Nodes[1].Online"), "{text}");
    assert!(
        text.contains("vmangi02 ha_cluster_discovery: 1 difference ("),
        "{text}"
    );
    assert!(
        text.ends_with("1 difference in 1 of 12 payloads\n"),
        "{text}"
    );
}

#[test]
fn ignored_fields_give_exit_0() {
    let mut collected = collected_as_fixtures();
    let host = payload_mut(&mut collected, "vmangi01", "host_discovery");
    host["agent_version"] = json!("3.2.0");
    let cluster = payload_mut(&mut collected, "vmangi02", "ha_cluster_discovery");
    cluster["Id"] = json!("5f0d6e5e2ab1c8f43c3a8ef0b5e3e4a1");
    cluster["Crmmon"]["Summary"]["LastChange"]["Time"] = json!("Fri Nov 27 18:00:00 2026");
    let saptune = payload_mut(&mut collected, "vmangi02", "saptune_discovery");
    saptune["status"]["publish time"] = json!("2026-11-27 18:00:00.000");
    let report = compare(&collected);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// Agent 3.2.0 sends fields that the older fixture agents did not send.
#[test]
fn keys_only_in_the_collected_payload_are_ignored() {
    let mut collected = collected_as_fixtures();
    let host = payload_mut(&mut collected, "vmangi02", "host_discovery");
    host["prometheus_targets"] = json!({ "node_exporter": "10.70.1.5:9100" });
    host["prometheus_mode"] = json!("pull");
    host["last_boot_timestamp"] = json!("2026-11-27T17:00:00Z");
    let report = compare(&collected);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// The fixtures hold the netmasks as strings, agent 3.2.0 sends numbers.
#[test]
fn netmasks_compare_as_text() {
    let mut collected = collected_as_fixtures();
    let host = payload_mut(&mut collected, "vmangi02", "host_discovery");
    host["netmasks"] = json!([8, 128, 24, 64]);
    assert_eq!(compare(&collected).exit_code(), 0);

    let host = payload_mut(&mut collected, "vmangi02", "host_discovery");
    host["netmasks"] = json!([8, 128, 16, 64]);
    let report = compare(&collected);
    assert_eq!(report.exit_code(), 1);
    // Loopback and invalid entries leave both sides first, so the kept 10.70.1.5/24 is
    // item 0.
    assert!(report.text().contains("$.netmasks[0]"), "{}", report.text());
}

/// The compose network gives each fake host one address. A fixture host never had it.
#[test]
fn the_stack_address_of_a_host_is_not_a_difference() {
    let mut collected = collected_as_fixtures();
    let host = payload_mut(&mut collected, "vmangi02", "host_discovery");
    // vmangi02 is the second stack host: 172.31.8.12.
    host["ip_addresses"] = json!([
        "127.0.0.1",
        "::1",
        "172.31.8.12",
        "10.70.1.5",
        "82ef:e867:1dcc:8e1a:50a6"
    ]);
    host["netmasks"] = json!([8, 128, 24, 24, 64]);
    let report = compare(&collected);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// The crm_mon nodes of vmangi02 in reverse order.
fn swap_crm_mon_nodes(collected: &mut [CollectedPayload]) {
    let cluster = payload_mut(collected, "vmangi02", "ha_cluster_discovery");
    cluster["Crmmon"]["Nodes"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
}

/// No list of agent 3.2.0 comes from a Go map, so every list keeps its order.
#[test]
fn list_order_counts() {
    let mut collected = collected_as_fixtures();
    swap_crm_mon_nodes(&mut collected);
    let report = compare(&collected);
    assert_eq!(report.exit_code(), 1);
    let paths: Vec<&str> = report
        .payloads
        .iter()
        .flat_map(|p| p.differences.iter().map(|d| d.path.as_str()))
        .collect();
    assert!(
        paths.contains(&"$.Crmmon.Nodes[0].Name") && paths.contains(&"$.Crmmon.Nodes[1].Name"),
        "{paths:?}"
    );
}

/// A list the rules mark unordered compares as a set of items.
#[test]
fn an_unordered_list_ignores_the_order() {
    let rules = Rules::from_yaml(
        "unordered:\n  - discovery_type: ha_cluster_discovery\n    path: $.Crmmon.Nodes\n    reason: test\n",
    )
    .unwrap();
    let mut collected = collected_as_fixtures();
    swap_crm_mon_nodes(&mut collected);
    let report = roundtrip::compare(&rules, &fixtures(), &stack_hosts(), &collected).unwrap();
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// fakehost fakes the hardware through HOST_PROC, so it counts.
#[test]
fn hardware_values_count() {
    for key in ["cpu_count", "socket_count", "total_memory_mb"] {
        let mut collected = collected_as_fixtures();
        payload_mut(&mut collected, "vmangi01", "host_discovery")[key] = json!(64);
        let report = compare(&collected);
        assert_eq!(report.exit_code(), 1, "{key}");
        assert!(
            report.text().contains(&format!("$.{key}")),
            "{}",
            report.text()
        );
    }
}

/// fakehost writes `btime` into the fake /proc/stat, and the live round-trip of
/// sap-system-java showed that gopsutil reads it there (docs/evidence/import-phase2b.md), so a
/// boot time that differs is a difference.
#[test]
fn the_last_boot_timestamp_counts() {
    let mut fixtures = fixtures();
    let host = fixtures
        .iter_mut()
        .find(|f| f.agent_id == VMANGI01 && f.discovery_type == "host_discovery")
        .unwrap();
    host.payload["last_boot_timestamp"] = json!("2026-01-01T00:00:00Z");
    let mut collected = collected_as_fixtures();
    payload_mut(&mut collected, "vmangi01", "host_discovery")["last_boot_timestamp"] =
        json!("2026-01-02T00:00:00Z");
    let report =
        roundtrip::compare(&Rules::shipped(), &fixtures, &stack_hosts(), &collected).unwrap();
    assert_eq!(report.exit_code(), 1, "{}", report.text());
    assert!(
        report.text().contains("$.last_boot_timestamp"),
        "{}",
        report.text()
    );
}

/// Loopback addresses depend on the IPv6 setup of the container, link-local addresses on the
/// MAC, and some fixtures hold an address that is not an IP (vmangi02). Both sides lose
/// them, with the netmask at the same index.
#[test]
fn loopback_link_local_and_invalid_addresses_are_dropped_on_both_sides() {
    let mut collected = collected_as_fixtures();
    let host = payload_mut(&mut collected, "vmangi02", "host_discovery");
    // The fixture: ["127.0.0.1", "::1", "10.70.1.5", "82ef:e867:1dcc:8e1a:50a6"].
    host["ip_addresses"] = json!([
        "127.0.0.1",
        "172.31.8.12",
        "10.70.1.5",
        "fe80::42:acff:fe1f:80c"
    ]);
    host["netmasks"] = json!([8, 24, 24, 64]);
    let report = compare(&collected);
    assert_eq!(report.exit_code(), 0, "{}", report.text());

    // The netmask of a kept address still counts.
    let host = payload_mut(&mut collected, "vmangi02", "host_discovery");
    host["netmasks"] = json!([8, 24, 16, 64]);
    let report = compare(&collected);
    assert_eq!(report.exit_code(), 1);
    assert!(report.text().contains("$.netmasks[0]"), "{}", report.text());
}

#[test]
fn a_missing_value_and_an_extra_item_are_differences() {
    let mut collected = collected_as_fixtures();
    let cloud = payload_mut(&mut collected, "vmangi02", "cloud_discovery");
    cloud["Metadata"]["compute"]
        .as_object_mut()
        .unwrap()
        .remove("vmSize");
    cloud["Metadata"]["network"]["interface"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "macAddress": "000000000000" }));
    let report = compare(&collected);
    let differences: Vec<_> = report
        .payloads
        .iter()
        .flat_map(|p| p.differences.iter())
        .collect();
    assert_eq!(differences.len(), 2, "{}", report.text());
    assert_eq!(differences[0].path, "$.Metadata.compute.vmSize");
    assert_eq!(differences[0].fixture, Some(json!("Standard_E4s_v3")));
    assert_eq!(differences[0].collected, None);
    assert_eq!(differences[1].path, "$.Metadata.network.interface[1]");
    assert_eq!(differences[1].fixture, None);
}

/// A key that is not a plain name prints in brackets.
#[test]
fn paths_quote_keys_that_are_not_plain_names() {
    let mut collected = collected_as_fixtures();
    let saptune = payload_mut(&mut collected, "vmangi02", "saptune_discovery");
    saptune["status"]["result"]["Notes enabled additionally"] = json!(["1410736"]);
    let report = compare(&collected);
    let paths: Vec<&str> = report
        .payloads
        .iter()
        .flat_map(|p| p.differences.iter().map(|d| d.path.as_str()))
        .collect();
    assert_eq!(
        paths,
        [r#"$.status.result["Notes enabled additionally"][0]"#]
    );
}

#[test]
fn every_entry_of_the_shipped_rules_has_a_reason() {
    let rules = Rules::shipped();
    assert!(!rules.ignore.is_empty());
    for entry in rules
        .ignore
        .iter()
        .chain(&rules.unordered)
        .chain(&rules.text)
    {
        assert!(!entry.reason.trim().is_empty(), "{entry:?}");
    }
    for entry in &rules.stack_address {
        assert!(!entry.reason.trim().is_empty(), "{entry:?}");
    }
    for entry in &rules.drop_address {
        assert!(!entry.reason.trim().is_empty(), "{entry:?}");
    }
}

#[test]
fn the_json_report_carries_both_values() {
    let mut collected = collected_as_fixtures();
    payload_mut(&mut collected, "vmangi01", "host_discovery")["os_version"] = json!("16.0");
    let report = compare(&collected);
    let value = serde_json::to_value(&report).unwrap();
    assert_eq!(value["differences"], 1);
    let payload = value["payloads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["host"] == "vmangi01" && p["discovery_type"] == "host_discovery")
        .unwrap();
    assert_eq!(payload["fixture_agent_id"], VMANGI01);
    assert_eq!(payload["differences"][0]["path"], "$.os_version");
    assert_eq!(payload["differences"][0]["fixture"], "15-SP5");
    assert_eq!(payload["differences"][0]["collected"], "16.0");
}

/// Go writes a nil slice or map as null, and older agents may send `[]` or `{}` for the same
/// "nothing". An empty list or map equals null or a missing key, both ways.
#[test]
fn an_empty_list_or_map_equals_null_or_a_missing_key() {
    let mut collected = collected_as_fixtures();
    let cluster = payload_mut(&mut collected, "vmangi02", "ha_cluster_discovery");
    // The fixture has null here.
    cluster["Crmmon"]["Groups"] = json!([]);
    cluster["Cib"]["Configuration"]["Constraints"]["RscLocations"] = json!([]);
    let saptune = payload_mut(&mut collected, "vmangi02", "saptune_discovery");
    // The fixture has [] here.
    saptune["status"]["result"]
        .as_object_mut()
        .unwrap()
        .remove("Notes enabled additionally");
    let cloud = payload_mut(&mut collected, "vmangi02", "cloud_discovery");
    // The fixture has {} for both.
    cloud["Metadata"]["compute"]["plan"] = Value::Null;
    cloud["Metadata"]["network"]["interface"][0]
        .as_object_mut()
        .unwrap()
        .remove("ipv6");
    let report = compare(&collected);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// An empty string is no value either. Agent 3.2.0 leaves out an empty Azure `tags`
/// (`json:"tags,omitempty"`, internal/core/cloud/azure.go), and the hand-edited fixture of
/// vmangi02 holds `"tags": ""`. The reverse holds too: a string field without omitempty
/// sends "" where an older fixture has no key.
#[test]
fn an_empty_string_equals_null_or_a_missing_key() {
    let mut collected = collected_as_fixtures();
    let cloud = payload_mut(&mut collected, "vmangi02", "cloud_discovery");
    assert_eq!(cloud["Metadata"]["compute"]["tags"], "");
    cloud["Metadata"]["compute"]
        .as_object_mut()
        .unwrap()
        .remove("tags");
    // The fixture has no zone.
    cloud["Metadata"]["compute"]["zone"] = json!("");
    let report = compare(&collected);
    assert_eq!(report.exit_code(), 0, "{}", report.text());

    // A text against an empty string still differs.
    let cloud = payload_mut(&mut collected, "vmangi02", "cloud_discovery");
    cloud["Metadata"]["compute"]["tags"] = json!("env:prod");
    let report = compare(&collected);
    assert_eq!(report.exit_code(), 1);
    assert!(
        report.text().contains("$.Metadata.compute.tags"),
        "{}",
        report.text()
    );
}

/// The rule covers empty values only: a full list against null still differs, and an
/// empty fixture map against a full one still ignores the new keys.
#[test]
fn only_empty_values_equal_null() {
    let mut collected = collected_as_fixtures();
    payload_mut(&mut collected, "vmangi02", "ha_cluster_discovery")["Crmmon"]["Clones"] =
        Value::Null;
    let report = compare(&collected);
    let paths: Vec<&str> = report
        .payloads
        .iter()
        .flat_map(|p| p.differences.iter().map(|d| d.path.as_str()))
        .collect();
    assert_eq!(paths, ["$.Crmmon.Clones"]);

    let mut collected = collected_as_fixtures();
    payload_mut(&mut collected, "vmangi02", "cloud_discovery")["Metadata"]["compute"]["plan"] =
        json!({ "name": "sles-sap" });
    assert_eq!(compare(&collected).exit_code(), 0);
}

/// A list that is one item shorter differs, also when the missing item is empty.
#[test]
fn a_missing_empty_list_item_is_a_difference() {
    let mut fixtures = fixtures();
    let host = fixtures
        .iter_mut()
        .find(|f| f.agent_id == VMANGI02 && f.discovery_type == "host_discovery")
        .unwrap();
    host.payload["systemd_units"]
        .as_array_mut()
        .unwrap()
        .push(json!([]));
    let report = roundtrip::compare(
        &Rules::shipped(),
        &fixtures,
        &stack_hosts(),
        &collected_as_fixtures(),
    )
    .unwrap();
    let paths: Vec<&str> = report
        .payloads
        .iter()
        .flat_map(|p| p.differences.iter().map(|d| d.path.as_str()))
        .collect();
    assert_eq!(paths, ["$.systemd_units[1]"]);
}

#[test]
fn rules_tell_whether_they_ignore_a_report_path() {
    let rules = Rules::shipped();
    assert!(rules.ignores("ha_cluster_discovery", "$.Id"));
    assert!(rules.ignores("sap_system_discovery", "$[1].Id"));
    // Everything below an ignored value is ignored too.
    assert!(rules.ignores("host_discovery", "$.agent_version.x"));
    assert!(!rules.ignores("sap_system_discovery", "$[1].SID"));
    assert!(!rules.ignores("host_discovery", "$.Id"));
    assert!(!rules.ignores("host_discovery", "not a path"));
}

#[test]
fn key_paths_quote_keys_that_are_not_plain_names() {
    assert_eq!(
        roundtrip::key_path("$.SBD.Config", "SBD_OPTS"),
        "$.SBD.Config.SBD_OPTS"
    );
    assert_eq!(
        roundtrip::key_path("$[0].SystemReplication", "site/1/SITE_NAME"),
        r#"$[0].SystemReplication["site/1/SITE_NAME"]"#
    );
    assert_eq!(
        roundtrip::key_path("$.status", "publish time"),
        r#"$.status["publish time"]"#
    );
}
