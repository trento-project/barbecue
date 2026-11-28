// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The `ids.yaml` of an imported scenario (see [`crate::roundtrip::Ids`]): every fixture ID
//! and the ID that the fake hosts send for it, in the payload and in web.
//!
//! The import pins each input that the agent hashes, so each barbecue ID is a constant:
//! - a cluster `Id` is the MD5 of the authkey, which holds the fixture `Id` as text;
//! - a database `Id` is the MD5 of the landscape id, which is the fixture `Id`;
//! - an application `Id` is the MD5 of the sappfpar output, the eight DEFAULT.PFL values;
//! - a diagnostics agent `Id` is the MD5 of the machine ID.
//!
//! Web keys clusters and databases by uuid5 of the payload `Id`, and a SAP system by uuid5 of
//! its tenant below the web ID of its database (`barbecue_core::identity`).

use super::sap::sappfpar_output;
use crate::roundtrip::{
    ClusterIds, DatabaseIds, Expected, Fixture, HostIds, Ids, Rules, SapSystemIds,
};
use anyhow::{Context, Result, bail};
use barbecue_core::identity::{cluster_id, web_id, web_sap_system_id};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The IDs of one folder, or of a folder and the variant payloads of its entries.
#[derive(Debug, Clone, Default)]
pub(crate) struct IdTables {
    hosts: Vec<HostIds>,
    clusters: Vec<ClusterIds>,
    databases: Vec<DatabaseIds>,
    sap_systems: Vec<SapSystemIds>,
}

/// A fixture ID that maps to two barbecue IDs: a variant changed what the agent hashes.
#[derive(Debug, Clone)]
pub(crate) struct Conflict {
    pub host: String,
    pub discovery_type: String,
    pub path: String,
    pub text: String,
}

impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {} {}: {}",
            self.host, self.discovery_type, self.path, self.text
        )
    }
}

/// One note of the import, for the expected differences.
#[derive(Debug, Clone)]
pub(crate) struct HostNote {
    pub host: String,
    pub discovery_type: String,
    pub path: String,
    pub reason: String,
}

fn md5_hex(text: &str) -> String {
    cluster_id(text.as_bytes())
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The model host of an agent ID.
fn host_of<'a>(hosts: &'a [Value], agent_id: &str) -> Option<&'a Value> {
    hosts
        .iter()
        .find(|h| h.pointer("/agent/force_id").and_then(Value::as_str) == Some(agent_id))
}

/// The model system `sid` of a host.
fn model_system<'a>(host: &'a Value, sid: &str) -> Option<&'a Value> {
    host.pointer("/sap/systems")?
        .as_array()?
        .iter()
        .find(|s| text(s, "sid") == sid)
}

impl IdTables {
    /// Adds the IDs of `fixtures` as the imported `model` sends them. An ID that is already
    /// there and maps to another barbecue ID is a conflict: the first mapping stays, and the
    /// conflict comes back, with the host and the payload path of the other mapping.
    pub(crate) fn add(&mut self, fixtures: &[Fixture], model: &Value) -> Result<Vec<Conflict>> {
        let hosts: Vec<Value> = model
            .get("hosts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for host in &hosts {
            let name = text(host, "name").to_string();
            let id = host
                .pointer("/agent/force_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if !self.hosts.iter().any(|h| h.name == name) {
                self.hosts.push(HostIds { name, id });
            }
        }
        let mut conflicts = self.add_clusters(fixtures, model, &hosts)?;
        conflicts.extend(self.add_systems(fixtures, &hosts)?);
        Ok(conflicts)
    }

    fn add_clusters(
        &mut self,
        fixtures: &[Fixture],
        model: &Value,
        hosts: &[Value],
    ) -> Result<Vec<Conflict>> {
        let mut conflicts = Vec::new();
        let clusters = model.get("clusters").and_then(Value::as_array);
        for cluster in clusters.into_iter().flatten() {
            let name = text(cluster, "name").to_string();
            let nodes: Vec<&str> = cluster
                .get("nodes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            // The fixture Id: the payload of a node of the cluster.
            let fixture_id = fixtures
                .iter()
                .filter(|f| f.discovery_type == "ha_cluster_discovery")
                .find(|f| {
                    host_of(hosts, &f.agent_id).is_some_and(|h| nodes.contains(&text(h, "name")))
                        && f.payload.get("Id").is_some()
                })
                .map(|f| text(&f.payload, "Id").to_string());
            let Some(fixture_id) = fixture_id else {
                continue;
            };
            let key = decode_hex(text(cluster, "authkey_hex"))
                .with_context(|| format!("cluster {name}: authkey_hex is not hex"))?;
            let id = cluster_id(&key);
            if let Some(known) = self.clusters.iter().find(|c| c.fixture_id == fixture_id) {
                if known.id != id {
                    for node in &nodes {
                        conflicts.push(Conflict {
                            host: (*node).to_string(),
                            discovery_type: "ha_cluster_discovery".into(),
                            path: "$.Id".into(),
                            text: format!(
                                "cluster {name}: the fixture Id {fixture_id} maps to {} and to {id}",
                                known.id
                            ),
                        });
                    }
                }
                continue;
            }
            self.clusters.push(ClusterIds {
                name,
                fixture_web_id: web_id(&fixture_id),
                web_id: web_id(&id),
                fixture_id,
                id,
            });
        }
        Ok(conflicts)
    }

    fn add_systems(&mut self, fixtures: &[Fixture], hosts: &[Value]) -> Result<Vec<Conflict>> {
        let mut conflicts = Vec::new();
        let sap = || {
            fixtures
                .iter()
                .filter(|f| f.discovery_type == "sap_system_discovery")
                .filter_map(|f| Some((f, host_of(hosts, &f.agent_id)?)))
        };
        // Databases first: the SAP systems point at them.
        for (fixture, host) in sap() {
            for (index, system) in fixture.payload.as_array().into_iter().flatten().enumerate() {
                if system.get("Type").and_then(Value::as_i64) != Some(1) {
                    continue;
                }
                let sid = text(system, "SID");
                let fixture_id = text(system, "Id").to_string();
                let landscape = model_system(host, sid)
                    .map(|s| text(s, "landscape_id"))
                    .filter(|l| !l.is_empty())
                    .with_context(|| {
                        format!("{} has no landscape_id for {sid}", text(host, "name"))
                    })?;
                let id = md5_hex(landscape);
                if let Some(known) = self.databases.iter().find(|d| d.fixture_id == fixture_id) {
                    if known.id != id {
                        conflicts.push(Conflict {
                            host: text(host, "name").to_string(),
                            discovery_type: "sap_system_discovery".into(),
                            path: format!("$[{index}].Id"),
                            text: format!(
                                "database {sid}: the fixture Id {fixture_id} maps to {} and to {id}",
                                known.id
                            ),
                        });
                    }
                    continue;
                }
                self.databases.push(DatabaseIds {
                    sid: sid.to_string(),
                    fixture_web_id: web_id(&fixture_id),
                    web_id: web_id(&id),
                    fixture_id,
                    id,
                });
            }
        }
        for (fixture, host) in sap() {
            for (index, system) in fixture.payload.as_array().into_iter().flatten().enumerate() {
                let kind = system.get("Type").and_then(Value::as_i64).unwrap_or(0);
                if kind == 1 {
                    continue;
                }
                let sid = text(system, "SID").to_string();
                let fixture_id = text(system, "Id").to_string();
                let profile = model_system(host, &sid)
                    .and_then(|s| s.get("profile"))
                    .cloned()
                    .unwrap_or(Value::Object(Map::new()));
                let id = match kind {
                    2 => md5_hex(&sappfpar_output(&profile)),
                    3 => md5_hex(text(host, "machine_id").trim()),
                    _ => "-".to_string(),
                };
                let tenant = system
                    .pointer("/Profile/dbs~1hdb~1dbname")
                    .and_then(Value::as_str)
                    .filter(|_| kind == 2)
                    .map(str::to_string);
                let database = tenant
                    .as_deref()
                    .and_then(|t| database_of(fixtures, text(system, "DBAddress"), t));
                let (database_sid, fixture_web_id, web_id) = match (&tenant, database) {
                    (Some(tenant), Some((db_sid, db_fixture_id))) => {
                        let ours = self
                            .databases
                            .iter()
                            .find(|d| d.fixture_id == db_fixture_id)
                            .map(|d| d.web_id.clone());
                        (
                            Some(db_sid),
                            web_sap_system_id(&web_id(&db_fixture_id), tenant),
                            ours.and_then(|w| web_sap_system_id(&w, tenant)),
                        )
                    }
                    _ => (None, None, None),
                };
                if let Some(known) = self
                    .sap_systems
                    .iter()
                    .find(|s| s.fixture_id == fixture_id && s.sid == sid)
                {
                    if known.id != id {
                        conflicts.push(Conflict {
                            host: text(host, "name").to_string(),
                            discovery_type: "sap_system_discovery".into(),
                            path: format!("$[{index}].Id"),
                            text: format!(
                                "SAP system {sid}: the fixture Id {fixture_id} maps to {} and to {id}",
                                known.id
                            ),
                        });
                    }
                    continue;
                }
                self.sap_systems.push(SapSystemIds {
                    sid,
                    fixture_id,
                    id,
                    tenant,
                    database: database_sid,
                    fixture_web_id,
                    web_id,
                });
            }
        }
        Ok(conflicts)
    }

    /// The tables with the replacements of the web IDs and the expected differences.
    pub(crate) fn into_ids(
        self,
        scenario: &str,
        expected: Vec<Expected>,
        entries: BTreeMap<String, Vec<Expected>>,
    ) -> Result<Ids> {
        let mut replace = BTreeMap::new();
        let pairs = self
            .clusters
            .iter()
            .map(|c| (Some(&c.fixture_web_id), Some(&c.web_id)))
            .chain(
                self.databases
                    .iter()
                    .map(|d| (Some(&d.fixture_web_id), Some(&d.web_id))),
            )
            .chain(
                self.sap_systems
                    .iter()
                    .map(|s| (s.fixture_web_id.as_ref(), s.web_id.as_ref())),
            );
        for (fixture, ours) in pairs {
            let (Some(fixture), Some(ours)) = (fixture, ours) else {
                continue;
            };
            if fixture == ours {
                continue;
            }
            if let Some(known) = replace.insert(fixture.clone(), ours.clone())
                && known != *ours
            {
                bail!("the web ID {fixture} maps to {known} and to {ours}");
            }
        }
        Ok(Ids {
            scenario: scenario.to_string(),
            replace,
            hosts: self.hosts,
            clusters: self.clusters,
            databases: self.databases,
            sap_systems: self.sap_systems,
            expected,
            entries,
        })
    }
}

/// The database that web 3.2.0 associates with an application system: a database system of
/// a host whose addresses hold `address` and whose tenants hold `tenant`
/// (enrich_register_application_instance.ex). `(sid, fixture Id)`.
fn database_of(fixtures: &[Fixture], address: &str, tenant: &str) -> Option<(String, String)> {
    if address.is_empty() {
        return None;
    }
    let agents: Vec<&str> = fixtures
        .iter()
        .filter(|f| f.discovery_type == "host_discovery")
        .filter(|f| {
            f.payload
                .get("ip_addresses")
                .and_then(Value::as_array)
                .is_some_and(|ips| ips.iter().any(|ip| ip.as_str() == Some(address)))
        })
        .map(|f| f.agent_id.as_str())
        .collect();
    fixtures
        .iter()
        .filter(|f| {
            f.discovery_type == "sap_system_discovery" && agents.contains(&f.agent_id.as_str())
        })
        .flat_map(|f| f.payload.as_array().into_iter().flatten())
        .find(|s| {
            s.get("Type").and_then(Value::as_i64) == Some(1)
                && s.get("Databases")
                    .and_then(Value::as_array)
                    .is_some_and(|dbs| dbs.iter().any(|d| text(d, "Database") == tenant))
        })
        .map(|s| (text(s, "SID").to_string(), text(s, "Id").to_string()))
}

/// The expected differences of the notes: a note on the whole payload (`$`) is an absent
/// payload, and a note on a path that the round-trip ignores, or whose ID the map compares,
/// is no difference.
pub(crate) fn expected_of(notes: &[HostNote]) -> Vec<Expected> {
    let rules = Rules::shipped();
    let mut out: Vec<Expected> = notes
        .iter()
        .filter(|n| n.path == "$" || !rules.ignores(&n.discovery_type, &n.path))
        .map(|n| Expected {
            host: n.host.clone(),
            discovery_type: n.discovery_type.clone(),
            path: (n.path != "$").then(|| n.path.clone()),
            absent: n.path == "$",
            value: None,
            reason: n.reason.clone(),
        })
        .collect();
    out.sort();
    out.dedup_by(|a, b| {
        a.host == b.host && a.discovery_type == b.discovery_type && a.path == b.path
    });
    out
}

const SPDX: &str =
    "# SPDX-FileCopyrightText: SUSE LLC\n# SPDX-License-Identifier: GPL-3.0-or-later\n";

/// The text of `ids.yaml`: a header that says how to use it, then the tables.
pub(crate) fn ids_yaml(ids: &Ids) -> Result<String> {
    Ok(format!(
        "{SPDX}
# Written by `barbecue import`. Import again rather than edit it by hand.
#
# The identities of scenario {name}. The scenario pins every value that agent 3.2.0 hashes
# into an ID, so these IDs are constants of the scenario: barbecue up, barbecue photofinish
# and collector specs keep them. A spec on a Trento server gets identities from its salt
# instead, unless it says `identities: fixed`. Its setup then deregisters in web the hosts of
# earlier identities with the same names, once their heartbeat failed: web finds the
# database of an application instance by address and tenant and takes one match.
#
# - replace: each web-visible ID of the photofinish fixtures, and the ID that web shows for
#   the fake hosts. A web e2e test written against photofinish moves to barbecue with this
#   search and replace. Host IDs are equal and not listed: the fake agents force them.
# - hosts, clusters, databases, sap_systems: each ID as the payload carries it (fixture_id,
#   id) and as web stores it (fixture_web_id, web_id). A cluster or database payload Id is
#   the MD5 of the authkey or the landscape id, which hold the fixture Id, so the fake one
#   is the MD5 of the fixture Id. Web keys a SAP system by its tenant below its database.
# - expected: the payload differences of the base folder that the round-trip expects.
#   `absent: true` is a payload that agent 3.2.0 never sends. entries.<entry>: the same for
#   the files of one photofinish entry. A listed difference passes, an unlisted one fails.
#   The rules of crates/barbecue/src/roundtrip/ignore.yaml apply as well: agent_version,
#   timestamps and the addresses of the stack.

{yaml}",
        name = ids.scenario,
        yaml = serde_yaml_ng::to_string(ids)?
    ))
}
