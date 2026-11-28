// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The round-trip gate with the `ids.yaml` of each scenario, offline with the agent
//! stand-in: what `barbecue roundtrip` and the photofinish CI jobs check. A payload that agent
//! 3.2.0 never sends is listed as absent, and an entry that the fake hosts cannot reproduce
//! lists its difference with the reason.

mod common_agent;

use barbecue::controller::{Controller, LONG_POLL};
use barbecue::roundtrip::{self, Expectations, Fixture, Rules};
use std::path::{Path, PathBuf};

const BASES: &[&str] = &[
    "aws-landscape",
    "gcp-landscape",
    "hana-diskless-sbd",
    "hana-scale-out",
    "hana-scale-up-angi",
    "hana-scale-up-cost-opt",
    "hana-scale-up-multi-tier",
    "healthy-27-node-SAP-cluster",
    "multi-tenant",
    "sap-system-java",
    "single-hana-single-app",
];

const DAA: &str =
    "sap-systems-overview/2ace860d-38e9-55f4-b051-faf4336e71d6_sap_system_discovery_DAA.json";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/photofinish")
}

fn controller(base: &str) -> Controller {
    Controller::load(
        &root().join("scenarios/photofinish").join(base),
        &root().join("templates"),
        None,
        None,
        LONG_POLL,
    )
    .unwrap()
}

fn expectations(base: &str, entry: Option<&str>) -> Expectations {
    let ids = root()
        .join("scenarios/photofinish")
        .join(base)
        .join("ids.yaml");
    Expectations::load(&ids, entry).unwrap()
}

/// The comparison of `barbecue roundtrip`: exit 0 means the gate passes.
async fn gate(controller: &Controller, fixtures: &[Fixture], expectations: &Expectations) -> i32 {
    let hosts = controller.hosts().await;
    let present = expectations.present(fixtures);
    let mapping = roundtrip::map_to_hosts(&present, &hosts).unwrap();
    // The stand-in sends the payloads of the hosts of the fixtures only.
    let mut only: Vec<String> = mapping.iter().map(|(h, _)| h.clone()).collect();
    only.dedup();
    let collected = common_agent::collect_hosts(controller, Some(&only)).await;
    let missing = roundtrip::missing(
        &roundtrip::wanted_expecting(&mapping, expectations),
        &collected,
    );
    assert!(missing.is_empty(), "no payload for {missing:?}");
    let report = roundtrip::compare_expecting(
        &Rules::shipped(),
        fixtures,
        &[],
        &hosts,
        &collected,
        expectations,
    )
    .unwrap();
    if report.exit_code() != 0 {
        eprintln!("{}", report.text());
    }
    report.exit_code()
}

/// Every base folder, gcp-landscape included (two cloud payloads that agent 3.2.0 never
/// sends), passes with the expected differences of its ids.yaml.
#[tokio::test]
async fn every_base_folder_passes_the_gate_of_its_ids_yaml() {
    for base in BASES {
        let fixtures = roundtrip::load_fixtures(&fixtures_root().join(base)).unwrap();
        let code = gate(&controller(base), &fixtures, &expectations(base, None)).await;
        assert_eq!(code, 0, "{base}");
    }
    let gcp = expectations("gcp-landscape", None);
    assert!(gcp.absent("vmhdbdev02", "cloud_discovery"));
    assert!(gcp.absent("vmnwdev03", "cloud_discovery"));
}

/// sap-systems-overview-DAA: no landscape holds the host of its agent, so ids.yaml lists the
/// payload as absent, by agent ID, with the reason.
#[tokio::test]
async fn the_daa_entry_passes_with_its_absent_payload() {
    for base in ["healthy-27-node-SAP-cluster", "demo"] {
        let expectations = expectations(base, Some("sap-systems-overview-DAA"));
        let listed = &expectations.expected;
        assert_eq!(listed.len(), 1, "{base}: {listed:?}");
        assert!(listed[0].absent && listed[0].host == "2ace860d-38e9-55f4-b051-faf4336e71d6");
        assert!(
            listed[0].reason.contains("no landscape"),
            "{}",
            listed[0].reason
        );
        let fixtures = vec![roundtrip::load_fixture(&fixtures_root().join(DAA)).unwrap()];
        assert_eq!(
            gate(&controller(base), &fixtures, &expectations).await,
            0,
            "{base}"
        );
    }
}

/// cluster-sbd-unhealthy: agent 3.2.0 does not report the unhealthy device, and ids.yaml
/// says so for the entry.
#[tokio::test]
async fn cluster_sbd_unhealthy_lists_the_device_that_agent_3_2_0_does_not_report() {
    let base = "healthy-27-node-SAP-cluster";
    let expectations = expectations(base, Some("cluster-sbd-unhealthy"));
    let device = expectations
        .expected
        .iter()
        .find(|e| e.path.as_deref() == Some("$.SBD.Devices[1]"))
        .expect("the device is listed");
    assert!(
        device.reason.contains("not reproduced") && device.reason.contains("SBD_DEVICE"),
        "{}",
        device.reason
    );
    let controller = controller(base);
    controller.action("cluster-sbd-unhealthy").await.unwrap();
    let file = "hana-cluster-details/9cd46919-5f19-59aa-993e-cf3736c71053_ha_cluster_discovery_sbd_unhealthy.json";
    let fixtures = vec![roundtrip::load_fixture(&fixtures_root().join(file)).unwrap()];
    assert_eq!(gate(&controller, &fixtures, &expectations).await, 0);
}
