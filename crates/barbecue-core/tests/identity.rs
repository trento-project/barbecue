// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use barbecue_core::identity::{
    agent_id, authkey, cluster_id, landscape_id, machine_id, web_cluster_id, web_id,
    web_sap_system_id,
};
use uuid::Uuid;

#[test]
fn identity_is_stable() {
    let id = machine_id("salt", "node01");
    assert_eq!(id.len(), 32);
    assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(id, machine_id("salt", "node01"));
    // hex(sha256("barbecue:salt:node01"))[0..32]
    assert_eq!(id, "6c25340665099382d5b7bbda038930bd");
}

#[test]
fn identity_differs_per_salt() {
    assert_ne!(
        machine_id("spec-a", "node01"),
        machine_id("spec-b", "node01")
    );
    assert_ne!(authkey("spec-a", "hana"), authkey("spec-b", "hana"));
    assert_ne!(landscape_id("spec-a", "PRD"), landscape_id("spec-b", "PRD"));
}

#[test]
fn landscape_id_is_sha256_of_salt_and_sid() {
    // hex(sha256("barbecue-landscape:salt:PRD"))[0..32]
    assert_eq!(
        landscape_id("salt", "PRD"),
        "474ffabf06280b9503f3ec15550e3f48"
    );
    assert_ne!(landscape_id("salt", "PRD"), landscape_id("salt", "QAS"));
}

#[test]
fn authkey_is_sha256_of_salt_and_cluster() {
    let key = authkey("salt", "hana");
    // sha256("barbecue-authkey:salt:hana")
    assert_eq!(
        hex::encode(key),
        "6a15a1fb2af1e869c322aea3853feddd5ed2c51c3c389701c439d1732bab5555"
    );
}

#[test]
fn agent_id_matches_agent_uuidv5() {
    let machine_id = "11111111111111111111111111111111";
    let namespace = Uuid::parse_str("fb92284e-aa5e-47f6-a883-bf9469e7a0dc").unwrap();
    let expected = Uuid::new_v5(&namespace, machine_id.as_bytes()).to_string();
    assert_eq!(agent_id(machine_id), expected);
    // computed independently with Python uuid.uuid5
    assert_eq!(agent_id(machine_id), "96c6ce49-9911-5823-9850-61a2ee4de522");
}

#[test]
fn agent_id_trims_the_machine_id() {
    assert_eq!(
        agent_id("11111111111111111111111111111111\n"),
        agent_id("11111111111111111111111111111111")
    );
}

#[test]
fn cluster_id_is_md5_of_the_authkey() {
    // md5 of the bytes "barbecue-test-key", computed with the md5 tool
    assert_eq!(
        cluster_id(b"barbecue-test-key"),
        "a82ba70c54b2230417cf10ec4d614fa6"
    );
}

#[test]
fn web_cluster_id_is_the_uuid_web_stores_for_the_authkey() {
    // The id web 3.2.0 returned for hana_cluster of the hana-scale-up scenario on the live
    // stack, and the same value computed independently with Python uuid.uuid5.
    let key = authkey("hana-scale-up", "hana_cluster");
    assert_eq!(web_cluster_id(&key), "17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f");
}

/// Web 3.2.0 keys a cluster and a database by uuid5 of the payload Id in the agent namespace
/// (cluster_policy.ex generate_cluster_id, sap_system_policy.ex RegisterDatabaseInstance).
/// The values are those of the web e2e fixtures for healthy-27 hana_cluster_1 and HDD.
#[test]
fn web_id_is_uuid5_of_the_payload_id() {
    assert_eq!(
        web_id("04b8f8c21f9fd8991224478e8c4362f8"),
        "7965f822-0254-5858-abca-f6e8b4c27714"
    );
    assert_eq!(
        web_id("fd44c254ccb14331e54015c720c7a1f2"),
        "f534a4ad-cef7-5234-b196-e67082ffb50c"
    );
}

/// A SAP system: uuid5 of the tenant in the namespace of its database ID
/// (enrich_register_application_instance.ex). NWD on HDD of healthy-27, from the web e2e
/// fixtures.
#[test]
fn web_sap_system_id_is_uuid5_of_the_tenant_below_the_database() {
    assert_eq!(
        web_sap_system_id("f534a4ad-cef7-5234-b196-e67082ffb50c", "HDD").as_deref(),
        Some("67b247e4-ab5b-5094-993a-a4fd70d0e8d1")
    );
    assert_eq!(web_sap_system_id("not a uuid", "HDD"), None);
}
