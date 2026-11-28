// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic identities. Nothing here is random.

use md5::Md5;
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Namespace of the Trento agent identity (agent v3.2.0, `internal/identity/identity.go`).
const AGENT_NAMESPACE: Uuid = Uuid::from_u128(0xfb92284e_aa5e_47f6_a883_bf9469e7a0dc);

/// `hex(sha256("barbecue:" + salt + ":" + host))[0..32]`
pub fn machine_id(salt: &str, host: &str) -> String {
    let digest = Sha256::digest(format!("barbecue:{salt}:{host}").as_bytes());
    hex::encode(digest)[..32].to_string()
}

/// `sha256("barbecue-authkey:" + salt + ":" + cluster)`, the 32 bytes of a corosync authkey.
pub fn authkey(salt: &str, cluster: &str) -> [u8; 32] {
    Sha256::digest(format!("barbecue-authkey:{salt}:{cluster}").as_bytes()).into()
}

/// `hex(sha256("barbecue-landscape:" + salt + ":" + sid))[0..32]`, the HANA landscape id in
/// `nameserver.ini`. The agent reports the MD5 of it as the database ID (agent v3.2.0
/// `internal/core/sapsystem/sapsystem.go`, `getUniqueIDHana`), and web keys the database by it.
pub fn landscape_id(salt: &str, sid: &str) -> String {
    let digest = Sha256::digest(format!("barbecue-landscape:{salt}:{sid}").as_bytes());
    hex::encode(digest)[..32].to_string()
}

/// The agent ID: UUIDv5 of the trimmed machine ID in the agent namespace.
/// Same as Go `uuid.NewSHA1(namespace, []byte(machineID))` in the agent.
pub fn agent_id(machine_id: &str) -> String {
    Uuid::new_v5(&AGENT_NAMESPACE, machine_id.trim().as_bytes()).to_string()
}

/// The cluster ID the agent reports: the MD5 of the corosync authkey file, in hex.
/// Source: agent v3.2.0 `internal/core/cluster/cluster.go`, `getCorosyncAuthkeyMd5`
/// (line 199) calling `Md5sumFile` (line 64).
pub fn cluster_id(authkey: &[u8]) -> String {
    hex::encode(Md5::digest(authkey))
}

/// The cluster ID web stores: UUIDv5 of the agent's cluster ID (the MD5 hex) in the same
/// namespace as the agent ID. Source: web 3.2.0 `lib/trento/discovery/policies/cluster_policy.ex`
/// (`generate_cluster_id`, line 1151: `UUID.uuid5(@uuid_namespace, id)`).
pub fn web_cluster_id(authkey: &[u8]) -> String {
    agent_id(&cluster_id(authkey))
}

/// The ID web stores for a payload `Id` of a cluster or a HANA database: UUIDv5 of it in the
/// agent namespace. Sources: web 3.2.0 `cluster_policy.ex` (`generate_cluster_id`) and
/// `sap_system_policy.ex` (`database_id: UUID.uuid5(@uuid_namespace, id)`, line 113).
pub fn web_id(payload_id: &str) -> String {
    Uuid::new_v5(&AGENT_NAMESPACE, payload_id.as_bytes()).to_string()
}

/// The ID web stores for a SAP system: UUIDv5 of its tenant in the namespace of the web ID of
/// its database. Source: web 3.2.0
/// `lib/trento/infrastructure/commanded/middleware/enrich_register_application_instance.ex`
/// (`sap_system_id: UUID.uuid5(database_id, tenant)`). `None` when the database ID is not a
/// UUID.
pub fn web_sap_system_id(web_database_id: &str, tenant: &str) -> Option<String> {
    let namespace = Uuid::parse_str(web_database_id).ok()?;
    Some(Uuid::new_v5(&namespace, tenant.as_bytes()).to_string())
}
