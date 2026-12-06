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

/// The IDs that web shows for a scenario, by the name that a test author knows.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct WebIds {
    /// Host name to agent ID.
    pub hosts: std::collections::BTreeMap<String, String>,
    /// Cluster name to web cluster ID.
    pub clusters: std::collections::BTreeMap<String, String>,
    /// HANA SID to web database ID.
    pub databases: std::collections::BTreeMap<String, String>,
    /// Application SID to web SAP system ID.
    pub sap_systems: std::collections::BTreeMap<String, String>,
}

/// Adds `key -> id` to `map`. The same ID again is fine (several hosts of one system); another
/// ID for a key that is there is an error that names the map, the key and both IDs.
fn put(
    map: &mut std::collections::BTreeMap<String, String>,
    what: &str,
    key: &str,
    id: String,
) -> anyhow::Result<()> {
    match map.get(key) {
        Some(known) if *known != id => {
            anyhow::bail!("{what}: {key} is {known} and {id}: the scenario defines it twice")
        }
        Some(_) => {}
        None => {
            map.insert(key.to_string(), id);
        }
    }
    Ok(())
}

fn str_at<'a>(value: &'a serde_json::Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

/// The database `(sid, landscape id)` pairs of a host: imported `sap.systems[]` entries with a
/// `landscape_id`, and the `sap.hana` of a hand-made host. `nameserver.ini` renders the
/// landscape id (`templates/sap/imported_nameserver.j2`, `templates/files/nameserver.ini.j2`).
fn host_databases(host: &serde_json::Value) -> Vec<(String, String, Vec<String>)> {
    let mut out = Vec::new();
    let systems = host.pointer("/sap/systems").and_then(|s| s.as_array());
    for system in systems.into_iter().flatten() {
        let landscape = str_at(system, "landscape_id");
        if landscape.is_empty() {
            continue;
        }
        let tenants = system
            .get("databases")
            .and_then(|d| d.as_array())
            .into_iter()
            .flatten()
            .map(|d| str_at(d, "Database").to_string())
            .collect();
        out.push((
            str_at(system, "sid").to_string(),
            landscape.to_string(),
            tenants,
        ));
    }
    if let Some(hana) = host.pointer("/sap/hana") {
        let landscape = str_at(hana, "landscape_id");
        if !landscape.is_empty() {
            let sid = str_at(hana, "sid").to_string();
            out.push((sid.clone(), landscape.to_string(), vec![sid]));
        }
    }
    out
}

/// The addresses of a model host: `ip`, `network.addresses` without the prefix length.
fn host_addresses(host: &serde_json::Value) -> Vec<String> {
    let mut out: Vec<String> = host
        .get("ip")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .into_iter()
        .collect();
    let listed = host
        .pointer("/network/addresses")
        .and_then(|a| a.as_array());
    for address in listed.into_iter().flatten().filter_map(|a| a.as_str()) {
        out.push(address.split('/').next().unwrap_or(address).to_string());
    }
    out
}

/// The address that an application's `SAPDBHOST` resolves to: itself when it is an address,
/// else the address of the host of that name, else the `network.hosts` entry that lists it
/// (sapsystem.go GetDBAddress).
fn resolve_db_host(hosts: &[serde_json::Value], db_host: &str) -> Option<String> {
    if db_host.parse::<std::net::IpAddr>().is_ok() {
        return Some(db_host.to_string());
    }
    if let Some(host) = hosts.iter().find(|h| str_at(h, "name") == db_host) {
        return host_addresses(host).into_iter().next();
    }
    hosts
        .iter()
        .flat_map(|h| {
            h.pointer("/network/hosts")
                .and_then(|a| a.as_array())
                .into_iter()
                .flatten()
        })
        .find(|entry| {
            entry
                .get("names")
                .and_then(|n| n.as_array())
                .is_some_and(|names| names.iter().any(|n| n.as_str() == Some(db_host)))
        })
        .map(|entry| str_at(entry, "ip").to_string())
}

/// The web IDs of a loaded scenario model, from the model alone. Each value comes from what
/// the agent reads, which the scenario pins or fills (`Scenario::load`):
/// - host: `agent.force_id`, or the UUIDv5 of `machine_id`;
/// - cluster: the MD5 of the corosync authkey, `authkey_hex`;
/// - database: the MD5 of the landscape id in `nameserver.ini`, `landscape_id`;
/// - SAP system: its tenant, `dbs/hdb/dbname` of the profile, below the web ID of the database
///   that web finds by address (`SAPDBHOST`) and tenant.
///
/// An application whose database is not in the model has no SAP system ID. A name that two
/// hosts, clusters, databases or SAP systems share with different IDs is an error.
pub fn web_ids(model: &serde_json::Value) -> anyhow::Result<WebIds> {
    use anyhow::Context;
    let hosts: Vec<serde_json::Value> = model
        .get("hosts")
        .and_then(|h| h.as_array())
        .cloned()
        .unwrap_or_default();
    let mut ids = WebIds::default();
    for host in &hosts {
        let id = crate::agent::agent_id_of(host);
        put(&mut ids.hosts, "hosts", str_at(host, "name"), id)?;
    }
    let clusters = model.get("clusters").and_then(|c| c.as_array());
    for cluster in clusters.into_iter().flatten() {
        let name = str_at(cluster, "name");
        let key = hex::decode(str_at(cluster, "authkey_hex"))
            .with_context(|| format!("cluster {name}: authkey_hex is not hex"))?;
        put(&mut ids.clusters, "clusters", name, web_cluster_id(&key))?;
    }
    // Databases: (sid, web id, tenants, addresses of the host).
    let mut databases = Vec::new();
    for host in &hosts {
        for (sid, landscape, tenants) in host_databases(host) {
            let web = web_id(&cluster_id(landscape.as_bytes()));
            put(&mut ids.databases, "databases", &sid, web.clone())?;
            databases.push((web, tenants, host_addresses(host)));
        }
    }
    for host in &hosts {
        let systems = host.pointer("/sap/systems").and_then(|s| s.as_array());
        for system in systems.into_iter().flatten() {
            let profile = system.get("profile");
            let text = |key: &str| {
                profile
                    .map(|p| str_at(p, key))
                    .unwrap_or_default()
                    .to_string()
            };
            let tenant = text("dbs/hdb/dbname");
            if !str_at(system, "landscape_id").is_empty() || tenant.is_empty() {
                continue;
            }
            let address = resolve_db_host(&hosts, &text("SAPDBHOST"));
            let database = databases.iter().find(|(_, tenants, addresses)| {
                tenants.contains(&tenant) && address.as_ref().is_some_and(|a| addresses.contains(a))
            });
            if let Some((web, _, _)) = database
                && let Some(id) = web_sap_system_id(web, &tenant)
            {
                put(
                    &mut ids.sap_systems,
                    "sap_systems",
                    str_at(system, "sid"),
                    id,
                )?;
            }
        }
    }
    Ok(ids)
}
