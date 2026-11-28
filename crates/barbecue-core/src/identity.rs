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

/// Replaces the identities that an imported scenario pins with identities from `salt`, as a
/// hand-made scenario gets them: every host loses `agent.force_id` and gets the machine ID of
/// the salt, every cluster the authkey of the salt, and every `sap.systems[].landscape_id`
/// the landscape id of the salt and the pinned value, so the hosts of one database keep
/// sharing it. `barbecue test` uses it for a spec on a Trento server, so that two specs never
/// share hosts, clusters or databases in web.
pub fn salt_pinned_identities(model: &mut serde_json::Value, salt: &str) {
    use serde_json::Value;
    let hosts = model.get_mut("hosts").and_then(Value::as_array_mut);
    for host in hosts.into_iter().flatten() {
        let Some(name) = host.get("name").and_then(Value::as_str).map(str::to_string) else {
            continue;
        };
        if let Some(agent) = host.get_mut("agent").and_then(Value::as_object_mut) {
            agent.remove("force_id");
        }
        host["machine_id"] = Value::from(machine_id(salt, &name));
        let systems = host
            .pointer_mut("/sap/systems")
            .and_then(Value::as_array_mut);
        for system in systems.into_iter().flatten() {
            if let Some(pinned) = system.get("landscape_id").and_then(Value::as_str) {
                let salted = landscape_id(salt, pinned);
                system["landscape_id"] = Value::from(salted);
            }
        }
    }
    let clusters = model.get_mut("clusters").and_then(Value::as_array_mut);
    for cluster in clusters.into_iter().flatten() {
        if let Some(name) = cluster
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            cluster["authkey_hex"] = Value::from(hex::encode(authkey(salt, &name)));
        }
    }
}
