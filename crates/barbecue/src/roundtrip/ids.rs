// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `ids.yaml`: the identities of an imported scenario and the payload differences that its
//! round-trip expects. `barbecue import` writes it beside `scenario.yaml`.
//!
//! - `replace`: every web-visible fixture ID and the ID that web shows for the fake hosts.
//!   A test written against photofinish moves to barbecue with this search and replace.
//! - `hosts`, `clusters`, `databases`, `sap_systems`: each identity with its fixture form and
//!   its barbecue form, as the payload carries it (`fixture_id`, `id`) and as web stores it
//!   (`fixture_web_id`, `web_id`). Host IDs are equal: the fake agents force them.
//! - `expected`: the differences of the base payloads, `entries.<entry>`: those of the files
//!   of one photofinish entry. A listed difference passes, an unlisted one fails.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ids {
    pub scenario: String,
    /// Fixture ID to barbecue ID, for every web-visible ID that differs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub replace: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<HostIds>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clusters: Vec<ClusterIds>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub databases: Vec<DatabaseIds>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sap_systems: Vec<SapSystemIds>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expected: Vec<Expected>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub entries: BTreeMap<String, Vec<Expected>>,
}

/// A host: web keys it by the agent ID, which the fake agent forces to the fixture one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostIds {
    pub name: String,
    pub id: String,
}

/// A cluster: the payload `Id` is the MD5 of the authkey, web stores uuid5 of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClusterIds {
    pub name: String,
    pub fixture_id: String,
    pub id: String,
    pub fixture_web_id: String,
    pub web_id: String,
}

/// A HANA database: the payload `Id` is the MD5 of the landscape id, web stores uuid5 of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseIds {
    pub sid: String,
    pub fixture_id: String,
    pub id: String,
    pub fixture_web_id: String,
    pub web_id: String,
}

/// An application or diagnostics system. Web derives the ID of a SAP system from its
/// database and tenant, not from the payload `Id`, so the web IDs are there only when the
/// fixtures name a database for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SapSystemIds {
    pub sid: String,
    pub fixture_id: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixture_web_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_id: Option<String>,
}

/// One expected difference: a path of one payload of a host, or the whole payload, which the
/// agent never sends (`absent`). With a `value`, the agent sends exactly that value at the
/// path: the comparison takes it instead of the fixture value, so the path still compares.
/// Without one, any value at the path or below it passes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expected {
    pub host: String,
    pub discovery_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub absent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    pub reason: String,
}

impl Expected {
    fn key(&self) -> (&str, &str, Option<&str>, bool, &str, String) {
        (
            &self.host,
            &self.discovery_type,
            self.path.as_deref(),
            self.absent,
            &self.reason,
            self.value
                .as_ref()
                .map(serde_json::Value::to_string)
                .unwrap_or_default(),
        )
    }
}

impl PartialOrd for Expected {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Expected {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

impl Ids {
    pub fn load(path: &Path) -> Result<Ids> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_yaml_ng::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Fixture payload ID to the payload ID of the fake hosts: clusters, databases and SAP
    /// systems.
    pub fn payload_ids(&self) -> BTreeMap<String, String> {
        let clusters = self.clusters.iter().map(|c| (&c.fixture_id, &c.id));
        let databases = self.databases.iter().map(|d| (&d.fixture_id, &d.id));
        let systems = self.sap_systems.iter().map(|s| (&s.fixture_id, &s.id));
        clusters
            .chain(databases)
            .chain(systems)
            .map(|(f, b)| (f.clone(), b.clone()))
            .collect()
    }
}

/// What a comparison expects besides the rules of `ignore.yaml`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Expectations {
    /// Fixture payload ID to the ID that the fake hosts send. When it is not empty, the
    /// `ignore.yaml` rules marked `mapped` give way, and the IDs compare through it.
    pub payload_ids: BTreeMap<String, String>,
    pub expected: Vec<Expected>,
}

impl Expectations {
    /// The base list of `ids`, or the list of `entry`.
    pub fn from_ids(ids: &Ids, entry: Option<&str>) -> Result<Expectations> {
        let expected = match entry {
            None => ids.expected.clone(),
            Some(entry) => ids.entries.get(entry).cloned().with_context(|| {
                format!(
                    "the ids.yaml of {} has no entry {entry:?}; it has {}",
                    ids.scenario,
                    ids.entries.keys().cloned().collect::<Vec<_>>().join(", ")
                )
            })?,
        };
        Ok(Expectations {
            payload_ids: ids.payload_ids(),
            expected,
        })
    }

    pub fn load(path: &Path, entry: Option<&str>) -> Result<Expectations> {
        Expectations::from_ids(&Ids::load(path)?, entry)
    }

    /// `fixtures` without the payloads of agents that no fake host runs, which ids.yaml
    /// lists as absent by agent ID (`host` is the fixture agent ID): no host can send them.
    pub fn present(&self, fixtures: &[super::Fixture]) -> Vec<super::Fixture> {
        fixtures
            .iter()
            .filter(|f| !self.absent(&f.agent_id, &f.discovery_type))
            .cloned()
            .collect()
    }

    /// Whether the agent never sends the payload of `discovery_type` from `host`.
    pub fn absent(&self, host: &str, discovery_type: &str) -> bool {
        self.expected
            .iter()
            .any(|e| e.absent && e.host == host && e.discovery_type == discovery_type)
    }

    /// The values that the agent sends instead of the fixture values: `(path, value)` of the
    /// listed differences of `host` and `discovery_type` that have a value.
    pub fn values(&self, host: &str, discovery_type: &str) -> Vec<(&str, &serde_json::Value)> {
        self.expected
            .iter()
            .filter(|e| e.host == host && e.discovery_type == discovery_type)
            .filter_map(|e| Some((e.path.as_deref()?, e.value.as_ref()?)))
            .collect()
    }

    /// Whether a listed difference of `host` and `discovery_type` covers `path`: the same
    /// path, or one below it. A difference with a value covers nothing: its value compares.
    pub fn covers(&self, host: &str, discovery_type: &str, path: &str) -> bool {
        self.expected.iter().any(|e| {
            e.host == host
                && e.discovery_type == discovery_type
                && e.value.is_none()
                && e.path.as_deref().is_some_and(|listed| {
                    path == listed
                        || path
                            .strip_prefix(listed)
                            .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
                })
        })
    }
}
