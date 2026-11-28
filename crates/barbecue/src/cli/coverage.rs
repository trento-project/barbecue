// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue coverage`: which checks of the catalog gather their facts without errors.
//!
//! For every check and every host of the stack, it runs the agent's own fact gathering
//! inside the host container: `trento-agent facts gather --gatherer <name> --argument <arg>`
//! (agent v3.2.0 `cmd/facts.go`), through `docker compose -p <project> exec`. A gatherer
//! named `name@vN` goes to the agent as written. The agent logs to stdout and exits 1 when
//! the fact has an error, with the error in its last `ERROR` line. When the gatherer returns
//! no fact, the agent exits 0 and logs "No value gathered". That is not a covered fact: it
//! has its own column and counts against the check like an error.
//!
//! On a stack with a Trento server, each row also says whether the check applies to the
//! host: the env that web 3.2.0 gives wanda for the host's cluster and for the host itself,
//! matched like wanda 2.2.0 does. A check counts only where it applies, and a check that
//! applies to no host is listed apart. `--merge` prints the union of saved `--json` reports
//! of several landscapes.
//!
//! Exit codes: 0 when every check that applies has a host where it applies with zero
//! gathering errors and zero facts without value, 1 when some check has none, 2 for a setup
//! error (catalog, stack, controller, web, docker or a report file).

use super::{ProjectArg, print_json, progress};
use crate::stack::StackDir;
use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where the trento-checks image keeps the catalog. Its entrypoint copies it from here to
/// /usr/share/trento/checks, the folder that wanda reads.
const IMAGE_CHECKS_DIR: &str = "/virtualroot/usr/share/trento/checks";
/// The text table cuts longer first errors. `--json` has them in full.
const TEXT_ERROR_WIDTH: usize = 120;

#[derive(Args, Debug)]
pub struct CoverageArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// A folder of check files, for example `checks/` of trento-project/checks.
    #[arg(
        long,
        required_unless_present = "checks_image",
        conflicts_with = "checks_image"
    )]
    pub checks: Option<PathBuf>,
    /// A trento-checks image. The catalog comes from its /virtualroot/usr/share/trento/checks.
    #[arg(long)]
    pub checks_image: Option<String>,
    /// Saved `--json` reports of several landscapes: print their union, without a stack. A
    /// check is covered when one landscape has a clean host where the check applies. Every
    /// report must have the checks of the catalog (`--checks` or `--checks-image`).
    #[arg(long, num_args = 1..)]
    pub merge: Vec<PathBuf>,
    /// The checks that may apply to no host (one run) or no landscape (`--merge`), each with
    /// its reason. Any other check that applies nowhere fails the run.
    #[arg(long, default_value = DEFAULT_ALLOWLIST)]
    pub allow_not_applicable: PathBuf,
    /// How long to wait, in seconds, until web knows every host and has attached each node to
    /// its cluster.
    #[arg(long, default_value_t = 300)]
    pub web_wait: u64,
    /// Print the matrix as JSON.
    #[arg(long)]
    pub json: bool,
}

/// One check of the catalog. Expectations and values do not matter for gathering.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub id: String,
    pub facts: Vec<Fact>,
    /// The check-level `when` expression, if any.
    pub when: Option<String>,
    /// The environment conditions: target type, cluster type, provider and so on.
    pub metadata: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub name: String,
    /// As written in the check, with or without `@vN`.
    pub gatherer: String,
    pub argument: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Ok,
    /// The fact has a gathering error with this message.
    Error(String),
    /// The agent exited 0 but gathered no fact ("No value gathered").
    NoValue,
}

/// Gathers one fact on one host. An `Err` is a setup error and stops the run.
pub trait Gatherer: Sync {
    fn gather(&self, host: &str, gatherer: &str, argument: Option<&str>) -> Result<Outcome>;
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Row {
    pub check: String,
    pub host: String,
    /// Whether the check applies to the host, see [`applies`]. `None` when the environments
    /// are unknown (a stack without a Trento server).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applies: Option<bool>,
    /// The gatherers of the check, each once, in fact order.
    pub gatherers: Vec<String>,
    pub facts_ok: usize,
    pub facts_with_errors: usize,
    pub facts_no_value: usize,
    /// `<fact name>: <message>` of the first fact with an error.
    pub first_error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    /// The name of the scenario of the stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landscape: Option<String>,
    /// The ids of the catalog of the run, in catalog order.
    #[serde(default)]
    pub catalog: Vec<String>,
    pub rows: Vec<Row>,
    pub checks: usize,
    /// Checks with zero gathering errors and zero facts without value on at least one host.
    pub covered: usize,
    /// The other checks.
    pub uncovered: Vec<String>,
    /// The checks that apply to no host of the stack.
    #[serde(default)]
    pub not_applicable: Vec<String>,
    /// Hosts without the envs they need: `<host>: <why>`. Any of them fails the run: web may
    /// not have attached the host to its cluster yet, and every cluster check would then
    /// apply to no host.
    #[serde(default)]
    pub missing_envs: Vec<String>,
    /// The checks of the allowlist that may apply to no host, see [`load_allowlist`].
    #[serde(default)]
    pub allowed_not_applicable: Vec<String>,
    /// The envs of each host that decided where the checks apply.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub envs: BTreeMap<String, Vec<Env>>,
}

/// The application instances that the model puts on the nodes of its clusters, as `(sid,
/// instance number)` by host. Web gives an ASCS/ERS cluster its ENSA version from the SAP
/// systems with an application instance on its nodes, and those register from other payloads
/// than the cluster.
///
/// An instance is an application instance when its features match those of agent 3.2.0
/// (`sapinstance.go` detectType: MESSAGESERVER, ENQREP, ABAP, J2EE). A HANA instance has HDB in
/// its features, whatever its name (HDC10 of hana-scale-up-cost-opt), and web lists it as a
/// database instance. The features of an imported instance are those of its row in
/// GetSystemInstanceList whose host is its SAPLOCALHOST property, else of the row with its
/// number. A hand-made instance (`sap.instances`) has its `features`.
pub fn expected_app_instances(model: &Value) -> BTreeMap<String, Vec<(String, String)>> {
    let nodes = clustered_hosts(model);
    let mut out = BTreeMap::new();
    for host in model
        .get("hosts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = text(host, "name").filter(|n| nodes.contains(*n)) else {
            continue;
        };
        let list = |value: &'_ Value, key: &str| -> Vec<Value> {
            value
                .get(key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        let sap = host.get("sap").cloned().unwrap_or(Value::Null);
        let mut found: Vec<(String, String)> = Vec::new();
        for system in list(&sap, "systems") {
            let Some(sid) = text(&system, "sid") else {
                continue;
            };
            for instance in list(&system, "instances") {
                let Some(instance_name) = text(&instance, "name") else {
                    continue;
                };
                if instance_name.len() < 2 {
                    continue;
                }
                let number = &instance_name[instance_name.len() - 2..];
                if is_application(imported_features(&instance, number).as_deref()) {
                    found.push((sid.to_string(), number.to_string()));
                }
            }
        }
        for instance in list(&sap, "instances") {
            if let (true, Some(sid), Some(number)) = (
                is_application(text(&instance, "features")),
                text(&instance, "sid"),
                text(&instance, "number"),
            ) {
                found.push((sid.to_string(), number.to_string()));
            }
        }
        if !found.is_empty() {
            out.insert(name.to_string(), found);
        }
    }
    out
}

/// The features of an imported instance: the GetSystemInstanceList row on its SAPLOCALHOST,
/// else the row with its number.
fn imported_features(instance: &Value, number: &str) -> Option<String> {
    let rows: Vec<&Value> = instance
        .get("system_instances")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .collect();
    let localhost = instance
        .get("properties")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|p| text(p, "property") == Some("SAPLOCALHOST"))
        .and_then(|p| text(p, "value"));
    let by_host = localhost.and_then(|h| rows.iter().find(|r| text(r, "hostname") == Some(h)));
    let by_number = || {
        rows.iter().find(|r| {
            r.get("instanceNr")
                .map(|n| match n {
                    Value::Number(n) => format!("{n:0>2}"),
                    other => other.as_str().unwrap_or_default().to_string(),
                })
                .is_some_and(|n| n == number)
        })
    };
    by_host
        .or_else(by_number)
        .and_then(|r| text(r, "features"))
        .map(str::to_string)
}

/// Agent 3.2.0 `applicationFeatures`, checked after `databaseFeatures` (HDB), as detectType
/// does: a HANA instance is never an application instance.
fn is_application(features: Option<&str>) -> bool {
    let Some(features) = features else {
        return false;
    };
    !features.contains("HDB")
        && ["MESSAGESERVER", "ENQREP", "ABAP", "J2EE"]
            .iter()
            .any(|f| features.contains(f))
}

/// The instances of `expected` that web does not list yet as application instances on that
/// host (`/api/v1/sap_systems`, by the host ID of `/api/v1/hosts`), each as `<host>: <why>`.
pub fn missing_app_instances(
    expected: &BTreeMap<String, Vec<(String, String)>>,
    hosts: &[Value],
    sap_systems: &[Value],
) -> Vec<String> {
    let mut out = Vec::new();
    for (host, instances) in expected {
        let id = hosts
            .iter()
            .find(|h| text(h, "hostname") == Some(host.as_str()))
            .and_then(|h| text(h, "id"));
        for (sid, number) in instances {
            let listed = id.is_some_and(|id| {
                sap_systems
                    .iter()
                    .flat_map(|s| {
                        s.get("application_instances")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                    })
                    .any(|a| {
                        text(a, "host_id") == Some(id)
                            && text(a, "sid") == Some(sid.as_str())
                            && text(a, "instance_number") == Some(number.as_str())
                    })
            });
            if !listed {
                out.push(format!(
                    "{host}: web does not list the application instance {sid} {number} yet"
                ));
            }
        }
    }
    out
}

/// The checked-in list of checks that may apply to no landscape, each with the reason.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allowlist {
    pub not_applicable: Vec<AllowedCheck>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowedCheck {
    pub id: String,
    pub reason: String,
}

impl Allowlist {
    pub fn ids(&self) -> BTreeSet<String> {
        self.not_applicable.iter().map(|c| c.id.clone()).collect()
    }
}

/// Where `barbecue coverage` looks for the allowlist by default, from the repository root.
pub const DEFAULT_ALLOWLIST: &str = "scenarios/coverage-not-applicable.yaml";

/// Reads the allowlist: `not_applicable`, a list of `{id, reason}`. Each check once, each with
/// a reason.
pub fn load_allowlist(path: &Path) -> Result<Allowlist> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading the allowlist {}", path.display()))?;
    let list: Allowlist = serde_yaml_ng::from_str(&text)
        .with_context(|| format!("parsing the allowlist {}", path.display()))?;
    let mut seen = BTreeSet::new();
    for check in &list.not_applicable {
        ensure!(
            !check.reason.trim().is_empty(),
            "{}: check {} has no reason",
            path.display(),
            check.id
        );
        ensure!(
            seen.insert(check.id.as_str()),
            "{}: check {} is listed twice",
            path.display(),
            check.id
        );
    }
    Ok(list)
}

/// The hosts of the stack without the envs they need: a host that web does not know, and a
/// node of a cluster of the model without a cluster env. Each as `<host>: <why>`.
pub fn missing_envs(
    hosts: &[String],
    clustered: &BTreeSet<String>,
    envs: &BTreeMap<String, Vec<Env>>,
) -> Vec<String> {
    let mut out = Vec::new();
    for host in hosts {
        let Some(list) = envs.get(host) else {
            out.push(format!("{host}: web does not know the host"));
            continue;
        };
        let has_cluster = list
            .iter()
            .any(|env| env.get("target_type").map(String::as_str) == Some("cluster"));
        if clustered.contains(host) && !has_cluster {
            out.push(format!(
                "{host}: no cluster env (web has not attached the host to its cluster)"
            ));
        }
    }
    out
}

impl Report {
    /// The checks of the allowlist: they may apply to no host without failing the run.
    pub fn allow_not_applicable(&mut self, ids: &BTreeSet<String>) {
        self.allowed_not_applicable = ids.iter().cloned().collect();
    }

    /// The checks that apply to no host and that the allowlist does not name.
    pub fn unexpected_not_applicable(&self) -> Vec<String> {
        self.not_applicable
            .iter()
            .filter(|id| !self.allowed_not_applicable.contains(id))
            .cloned()
            .collect()
    }

    /// 0 when every check is covered or named by the allowlist, and every host has its envs.
    /// One landscape rarely reaches the whole catalog: `--merge` joins several.
    pub fn exit_code(&self) -> i32 {
        let all_covered =
            self.uncovered.is_empty() && self.covered + self.not_applicable.len() == self.checks;
        if all_covered
            && self.unexpected_not_applicable().is_empty()
            && self.missing_envs.is_empty()
        {
            0
        } else {
            1
        }
    }

    pub fn summary(&self) -> String {
        if self.rows.iter().all(|r| r.applies.is_none()) {
            return format!(
                "{} of {} checks have a host with zero gathering errors and zero facts without value",
                self.covered, self.checks
            );
        }
        let applicable = self.checks - self.not_applicable.len();
        let none = match self.not_applicable.len() {
            1 => "1 check applies to no host".to_string(),
            n => format!("{n} checks apply to no host"),
        };
        let mut out = format!(
            "{} of {applicable} checks that apply here have a host where they apply with zero \
             gathering errors and zero facts without value. {none}",
            self.covered
        );
        let unexpected = self.unexpected_not_applicable();
        if !unexpected.is_empty() {
            out.push_str(&format!(". Not in the allowlist: {}", unexpected.join(" ")));
        }
        if !self.missing_envs.is_empty() {
            out.push_str(&format!(
                ". Hosts without envs: {}",
                self.missing_envs.join("; ")
            ));
        }
        out
    }

    /// A table for people, then the summary line.
    pub fn text(&self) -> String {
        let header = [
            "CHECK",
            "HOST",
            "APPLIES",
            "GATHERERS",
            "OK",
            "ERRORS",
            "NO VALUE",
            "FIRST ERROR",
        ];
        let mut lines: Vec<[String; 8]> = vec![header.map(String::from)];
        for row in &self.rows {
            let mut error = row.first_error.clone().unwrap_or_default();
            if error.chars().count() > TEXT_ERROR_WIDTH {
                error = error.chars().take(TEXT_ERROR_WIDTH - 3).collect::<String>() + "...";
            }
            let applies = match row.applies {
                Some(true) => "yes",
                Some(false) => "no",
                None => "-",
            };
            lines.push([
                row.check.clone(),
                row.host.clone(),
                applies.to_string(),
                row.gatherers.join(","),
                row.facts_ok.to_string(),
                row.facts_with_errors.to_string(),
                row.facts_no_value.to_string(),
                error,
            ]);
        }
        let mut out = table(&lines);
        out.push_str(&self.summary());
        out.push('\n');
        out
    }
}

/// Columns padded to their widest cell, two spaces apart.
fn table<const N: usize>(lines: &[[String; N]]) -> String {
    let mut widths = [0; N];
    for line in lines {
        for (width, cell) in widths.iter_mut().zip(line) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut out = String::new();
    for line in lines {
        let cells: Vec<String> = line
            .iter()
            .zip(widths)
            .map(|(cell, width)| format!("{cell:width$}"))
            .collect();
        out.push_str(cells.join("  ").trim_end());
        out.push('\n');
    }
    out
}

/// The environment of one target: the keys that web 3.2.0 sends to wanda for an execution,
/// plus `target_type`, which web adds when it lists the checks that a target can select.
pub type Env = BTreeMap<String, String>;

/// Whether a check applies to a target with this environment, like wanda 2.2.0
/// (`Wanda.Catalog.match_metadata`): each key of the env must match the check's metadata of
/// that key. A metadata key that is missing matches anything, a list matches when one of its
/// items does, any other value when it equals the env value. Metadata keys that the env does
/// not have do not matter.
pub fn applies(check: &Check, env: &Env) -> bool {
    env.iter()
        .all(|(key, value)| match check.metadata.get(key) {
            None | Some(Value::Null) => true,
            Some(Value::Array(items)) => items.iter().any(|item| item.as_str() == Some(value)),
            Some(other) => other.as_str() == Some(value.as_str()),
        })
}

fn text<'v>(value: &'v Value, key: &str) -> Option<&'v str> {
    value.get(key).and_then(Value::as_str)
}

/// The environments of each host, by host name, from the answers of web 3.2.0
/// (`GET /api/v1/hosts`, `/api/v2/clusters`, `/api/v1/sap_systems`). A node of a cluster gets
/// the env of its cluster first. Every host gets its host env: `target_type: host` with its
/// `arch` and `provider` (web `HostExecutionEnv`).
pub fn host_envs(
    hosts: &[Value],
    clusters: &[Value],
    sap_systems: &[Value],
) -> BTreeMap<String, Vec<Env>> {
    let mut out = BTreeMap::new();
    for host in hosts {
        let Some(name) = text(host, "hostname") else {
            continue;
        };
        let mut envs = Vec::new();
        let cluster = text(host, "cluster_id")
            .and_then(|id| clusters.iter().find(|c| text(c, "id") == Some(id)));
        if let Some(cluster) = cluster {
            envs.push(cluster_env(cluster, hosts, sap_systems));
        }
        let mut own = Env::from([("target_type".to_string(), "host".to_string())]);
        for key in ["arch", "provider"] {
            if let Some(value) = text(host, key) {
                own.insert(key.to_string(), value.to_string());
            }
        }
        envs.push(own);
        out.insert(name.to_string(), envs);
    }
    out
}

/// The env of a cluster execution, as web 3.2.0 builds it
/// (`Trento.Clusters.maybe_request_checks_execution`), plus `target_type: cluster`.
fn cluster_env(cluster: &Value, hosts: &[Value], sap_systems: &[Value]) -> Env {
    let kind = text(cluster, "type").unwrap_or("unknown");
    let mut env = Env::new();
    env.insert("target_type".into(), "cluster".into());
    env.insert("cluster_type".into(), kind.into());
    env.insert(
        "provider".into(),
        text(cluster, "provider").unwrap_or("unknown").into(),
    );
    let details = cluster.get("details").unwrap_or(&Value::Null);
    let architecture = match text(details, "architecture_type") {
        Some("angi") => "angi",
        _ => "classic",
    };
    match kind {
        "ascs_ers" => {
            env.insert(
                "ensa_version".into(),
                ensa_version(cluster, hosts, sap_systems),
            );
            env.insert("filesystem_type".into(), filesystem_type(details).into());
        }
        "hana_scale_up" => {
            env.insert("architecture_type".into(), architecture.into());
            let scenario = text(details, "hana_scenario")
                .filter(|s| matches!(*s, "performance_optimized" | "cost_optimized"))
                .unwrap_or("unknown");
            env.insert("hana_scenario".into(), scenario.into());
        }
        _ => {
            env.insert("architecture_type".into(), architecture.into());
        }
    }
    env
}

/// Web `get_filesystem_type`: every SAP system of the cluster with resource-based file
/// systems, none of them, or anything else (also no SAP system).
fn filesystem_type(details: &Value) -> &'static str {
    let kinds: BTreeSet<Option<bool>> = details
        .get("sap_systems")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|s| s.get("filesystem_resource_based").and_then(Value::as_bool))
        .collect();
    let kinds: Vec<Option<bool>> = kinds.into_iter().collect();
    match kinds.as_slice() {
        [Some(true)] => "resource_managed",
        [Some(false)] => "simple_mount",
        _ => "mixed_fs_types",
    }
}

/// Web `get_cluster_ensa_version`: the ENSA versions of the SAP systems that have an
/// application instance on a node of the cluster, with a SID and an instance number that the
/// cluster holds. None: `unknown`. More than one: `mixed_versions`.
fn ensa_version(cluster: &Value, hosts: &[Value], sap_systems: &[Value]) -> String {
    let id = text(cluster, "id");
    let host_ids: Vec<&str> = hosts
        .iter()
        .filter(|h| id.is_some() && text(h, "cluster_id") == id)
        .filter_map(|h| text(h, "id"))
        .collect();
    let list = |key: &str| -> Vec<&Value> {
        cluster
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .collect()
    };
    let sids: Vec<&str> = list("additional_sids")
        .into_iter()
        .filter_map(Value::as_str)
        .collect();
    let numbers: Vec<&str> = list("sap_instances")
        .into_iter()
        .filter_map(|i| text(i, "instance_number"))
        .collect();
    let versions: BTreeSet<&str> = sap_systems
        .iter()
        .filter(|system| {
            system
                .get("application_instances")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|a| {
                    text(a, "host_id").is_some_and(|h| host_ids.contains(&h))
                        && text(a, "sid").is_some_and(|s| sids.contains(&s))
                        && text(a, "instance_number").is_some_and(|n| numbers.contains(&n))
                })
        })
        .filter_map(|system| text(system, "ensa_version"))
        .collect();
    let versions: Vec<&str> = versions.into_iter().collect();
    match versions.as_slice() {
        [] => "unknown".into(),
        [one] => (*one).into(),
        _ => "mixed_versions".into(),
    }
}

/// One check across the reports of several landscapes.
#[derive(Debug, Serialize)]
pub struct UnionRow {
    pub check: String,
    /// The landscapes where the check applies to a host.
    pub applies_on: Vec<String>,
    /// `<landscape>/<host>` of each host where the check applies and gathers without errors
    /// and without facts that have no value.
    pub clean_on: Vec<String>,
}

/// The coverage of several landscapes together.
#[derive(Debug, Serialize)]
pub struct Union {
    pub landscapes: Vec<String>,
    pub checks: Vec<UnionRow>,
    /// Checks with a clean host on a landscape where they apply.
    pub covered: Vec<String>,
    /// Checks that apply to some landscape but have no clean host there.
    pub uncovered: Vec<String>,
    /// Checks that apply to no landscape.
    pub not_applicable: Vec<String>,
    /// Checks that apply to no landscape and that the allowlist does not name.
    pub unexpected_not_applicable: Vec<String>,
    /// Checks of the allowlist that apply to a landscape after all.
    pub stale_allowed: Vec<String>,
}

impl Union {
    pub fn exit_code(&self) -> i32 {
        let clean = self.uncovered.is_empty()
            && self.unexpected_not_applicable.is_empty()
            && self.stale_allowed.is_empty();
        if clean { 0 } else { 1 }
    }

    pub fn summary(&self) -> String {
        let applicable = self.covered.len() + self.uncovered.len();
        let mut out = format!(
            "{} of {applicable} checks that apply to a landscape have a clean host there",
            self.covered.len()
        );
        if !self.uncovered.is_empty() {
            out.push_str(&format!(". Not covered: {}", self.uncovered.join(" ")));
        }
        if !self.not_applicable.is_empty() {
            out.push_str(&format!(
                ". {} apply to no landscape: {}",
                self.not_applicable.len(),
                self.not_applicable.join(" ")
            ));
        }
        if !self.unexpected_not_applicable.is_empty() {
            out.push_str(&format!(
                ". Not in the allowlist: {}",
                self.unexpected_not_applicable.join(" ")
            ));
        }
        if !self.stale_allowed.is_empty() {
            out.push_str(&format!(
                ". In the allowlist but they apply: {}",
                self.stale_allowed.join(" ")
            ));
        }
        out
    }

    /// A table for people, then the summary line.
    pub fn text(&self) -> String {
        let mut lines = vec![[
            "CHECK".to_string(),
            "APPLIES ON".to_string(),
            "CLEAN ON".to_string(),
        ]];
        for row in &self.checks {
            let clean = match row.clean_on.as_slice() {
                [] => "-".to_string(),
                [one] => one.clone(),
                [first, rest @ ..] => format!("{first} (+{})", rest.len()),
            };
            let applies = if row.applies_on.is_empty() {
                "-".to_string()
            } else {
                row.applies_on.join(", ")
            };
            lines.push([row.check.clone(), applies, clean]);
        }
        let mut out = table(&lines);
        out.push_str(&self.summary());
        out.push('\n');
        out
    }
}

/// The union of the reports of several landscapes. Each report needs the environments of
/// its hosts (a stack with a Trento server).
pub fn union(reports: &[Report], catalog: &[String], allowed: &BTreeSet<String>) -> Result<Union> {
    let want: BTreeSet<&str> = catalog.iter().map(String::as_str).collect();
    let unknown: Vec<&String> = allowed
        .iter()
        .filter(|id| !want.contains(id.as_str()))
        .collect();
    ensure!(
        unknown.is_empty(),
        "the allowlist names checks that are not in the catalog: {unknown:?}"
    );
    let mut checks: BTreeMap<String, UnionRow> = BTreeMap::new();
    let mut landscapes = Vec::new();
    for (i, report) in reports.iter().enumerate() {
        let landscape = report
            .landscape
            .clone()
            .unwrap_or_else(|| format!("report {}", i + 1));
        landscapes.push(landscape.clone());
        ensure!(
            report.missing_envs.is_empty(),
            "{landscape}: hosts without envs, so the report cannot say where checks apply: {}",
            report.missing_envs.join("; ")
        );
        // The catalog that the report names, and the checks of its rows: both must be the
        // catalog of the merge.
        let rows: BTreeSet<&str> = report.rows.iter().map(|r| r.check.as_str()).collect();
        let named: BTreeSet<&str> = report.catalog.iter().map(String::as_str).collect();
        for (what, have) in [("rows", &rows), ("catalog", &named)] {
            if what == "catalog" && named.is_empty() {
                continue;
            }
            let missing: Vec<&&str> = want.difference(have).collect();
            let extra: Vec<&&str> = have.difference(&want).collect();
            ensure!(
                missing.is_empty() && extra.is_empty(),
                "{landscape}: the {what} of the report differ from the catalog of the merge \
                 (missing {missing:?}, not in the catalog {extra:?})"
            );
        }
        for row in &report.rows {
            let applies = row.applies.with_context(|| {
                format!(
                    "{landscape}: the report does not say where {} applies (run barbecue \
                     coverage on a stack with a Trento server)",
                    row.check
                )
            })?;
            let entry = checks.entry(row.check.clone()).or_insert_with(|| UnionRow {
                check: row.check.clone(),
                applies_on: Vec::new(),
                clean_on: Vec::new(),
            });
            if !applies {
                continue;
            }
            if !entry.applies_on.contains(&landscape) {
                entry.applies_on.push(landscape.clone());
            }
            if row.facts_with_errors == 0 && row.facts_no_value == 0 {
                entry.clean_on.push(format!("{landscape}/{}", row.host));
            }
        }
    }
    let checks: Vec<UnionRow> = checks.into_values().collect();
    let ids = |keep: &dyn Fn(&UnionRow) -> bool| -> Vec<String> {
        checks
            .iter()
            .filter(|c| keep(c))
            .map(|c| c.check.clone())
            .collect()
    };
    Ok(Union {
        covered: ids(&|c| !c.clean_on.is_empty()),
        uncovered: ids(&|c| !c.applies_on.is_empty() && c.clean_on.is_empty()),
        not_applicable: ids(&|c| c.applies_on.is_empty()),
        unexpected_not_applicable: ids(&|c| c.applies_on.is_empty() && !allowed.contains(&c.check)),
        stale_allowed: ids(&|c| !c.applies_on.is_empty() && allowed.contains(&c.check)),
        landscapes,
        checks,
    })
}

#[derive(Deserialize)]
struct RawCheck {
    id: serde_yaml_ng::Value,
    #[serde(default)]
    facts: Vec<RawFact>,
    when: Option<String>,
    #[serde(default)]
    metadata: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct RawFact {
    name: String,
    gatherer: String,
    argument: Option<serde_yaml_ng::Value>,
}

/// A YAML scalar as text: an unquoted `1` and `"1"` are the same argument.
fn scalar(value: serde_yaml_ng::Value) -> Result<String> {
    match value {
        serde_yaml_ng::Value::String(s) => Ok(s),
        serde_yaml_ng::Value::Number(n) => Ok(n.to_string()),
        serde_yaml_ng::Value::Bool(b) => Ok(b.to_string()),
        other => bail!("{other:?} is not a scalar"),
    }
}

/// Reads every `.yaml` and `.yml` file of `dir`, in file name order.
pub fn load_catalog(dir: &Path) -> Result<Vec<Check>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("reading the checks folder {}", dir.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    files.retain(|p| p.is_file() && p.extension().is_some_and(|e| e == "yaml" || e == "yml"));
    files.sort();
    ensure!(!files.is_empty(), "{} has no check files", dir.display());
    files
        .iter()
        .map(|path| {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?;
            parse_check(&text).with_context(|| format!("parsing {}", path.display()))
        })
        .collect()
}

fn parse_check(text: &str) -> Result<Check> {
    let raw: RawCheck = serde_yaml_ng::from_str(text)?;
    Ok(Check {
        id: scalar(raw.id).context("id")?,
        facts: raw
            .facts
            .into_iter()
            .map(|f| {
                Ok(Fact {
                    argument: f.argument.map(scalar).transpose().context("argument")?,
                    name: f.name,
                    gatherer: f.gatherer,
                })
            })
            .collect::<Result<_>>()?,
        when: raw.when,
        metadata: raw.metadata,
    })
}

type FactKey = (String, Option<String>);

/// Gathers each distinct fact once per host, the hosts in parallel, then builds one row per
/// check and host. Every row may count, see [`matrix_where`].
pub fn matrix(checks: &[Check], hosts: &[String], gatherer: &dyn Gatherer) -> Result<Report> {
    matrix_where(checks, hosts, None, gatherer)
}

/// Like [`matrix`], with the environments of each host (see [`host_envs`]): a row says whether
/// the check applies to its host, and a check is covered only by a clean row where it
/// applies. A check that applies to no host is listed in `not_applicable` and does not fail
/// the run. Without envs, every row counts.
pub fn matrix_where(
    checks: &[Check],
    hosts: &[String],
    envs: Option<&BTreeMap<String, Vec<Env>>>,
    gatherer: &dyn Gatherer,
) -> Result<Report> {
    ensure!(!hosts.is_empty(), "the stack has no hosts");
    let keys: BTreeSet<FactKey> = checks
        .iter()
        .flat_map(|c| &c.facts)
        .map(|f| (f.gatherer.clone(), f.argument.clone()))
        .collect();
    let outcomes: Vec<BTreeMap<FactKey, Outcome>> = std::thread::scope(|scope| {
        let workers: Vec<_> = hosts
            .iter()
            .map(|host| {
                let keys = &keys;
                scope.spawn(move || -> Result<BTreeMap<FactKey, Outcome>> {
                    progress(format!("{host}: gathering {} facts", keys.len()));
                    keys.iter()
                        .map(|key| {
                            let outcome = gatherer
                                .gather(host, &key.0, key.1.as_deref())
                                .with_context(|| format!("{host}: gathering {}", key.0))?;
                            Ok((key.clone(), outcome))
                        })
                        .collect()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| {
                w.join()
                    .unwrap_or_else(|_| bail!("a gathering thread panicked"))
            })
            .collect::<Result<_>>()
    })?;

    let mut rows = Vec::new();
    let mut uncovered = Vec::new();
    let mut not_applicable = Vec::new();
    for check in checks {
        let mut gatherers: Vec<String> = Vec::new();
        for fact in &check.facts {
            if !gatherers.contains(&fact.gatherer) {
                gatherers.push(fact.gatherer.clone());
            }
        }
        let mut clean_somewhere = false;
        let mut applies_somewhere = envs.is_none();
        for (host, outcome) in hosts.iter().zip(&outcomes) {
            let applies_here = envs.map(|envs| {
                envs.get(host)
                    .is_some_and(|list| list.iter().any(|env| applies(check, env)))
            });
            applies_somewhere |= applies_here == Some(true);
            let mut row = Row {
                check: check.id.clone(),
                host: host.clone(),
                applies: applies_here,
                gatherers: gatherers.clone(),
                facts_ok: 0,
                facts_with_errors: 0,
                facts_no_value: 0,
                first_error: None,
            };
            for fact in &check.facts {
                match &outcome[&(fact.gatherer.clone(), fact.argument.clone())] {
                    Outcome::Ok => row.facts_ok += 1,
                    Outcome::Error(message) => {
                        row.facts_with_errors += 1;
                        row.first_error
                            .get_or_insert_with(|| format!("{}: {message}", fact.name));
                    }
                    Outcome::NoValue => row.facts_no_value += 1,
                }
            }
            clean_somewhere |=
                row.applies != Some(false) && row.facts_with_errors == 0 && row.facts_no_value == 0;
            rows.push(row);
        }
        if !applies_somewhere {
            not_applicable.push(check.id.clone());
        } else if !clean_somewhere {
            uncovered.push(check.id.clone());
        }
    }
    Ok(Report {
        landscape: None,
        catalog: checks.iter().map(|c| c.id.clone()).collect(),
        rows,
        checks: checks.len(),
        covered: checks.len() - uncovered.len() - not_applicable.len(),
        uncovered,
        not_applicable,
        missing_envs: Vec::new(),
        allowed_not_applicable: Vec::new(),
        envs: envs.cloned().unwrap_or_default(),
    })
}

/// The arguments of `docker` that gather one fact inside a host container.
pub fn gather_argv(
    compose_project: &str,
    host: &str,
    gatherer: &str,
    argument: Option<&str>,
) -> Vec<String> {
    let mut argv: Vec<String> = [
        "compose",
        "-p",
        compose_project,
        "exec",
        "-T",
        host,
        "trento-agent",
        "facts",
        "gather",
        "--gatherer",
        gatherer,
    ]
    .map(String::from)
    .into();
    if let Some(argument) = argument {
        argv.extend(["--argument".to_string(), argument.to_string()]);
    }
    argv
}

/// What the agent logs when a gatherer returns no fact.
const NO_VALUE: &str = "No value gathered";

/// `YYYY-MM-DD hh:mm:ss LEVEL message`: the level and the message of an agent log line.
fn log_line(line: &str) -> Option<(&str, &str)> {
    let mut parts = line.splitn(4, ' ');
    let (date, time) = (parts.next()?, parts.next()?);
    let digits = |s: &str, layout: &str| {
        s.len() == layout.len()
            && s.bytes().zip(layout.bytes()).all(|(c, l)| match l {
                b'9' => c.is_ascii_digit(),
                _ => c == l,
            })
    };
    if !digits(date, "9999-99-99") || !digits(time, "99:99:99") {
        return None;
    }
    Some((parts.next()?, parts.next().unwrap_or_default()))
}

/// The outcome of one `facts gather` run. Output without any agent log line means that
/// docker failed, which is a setup error.
pub fn agent_outcome(exit_code: Option<i32>, stdout: &str, stderr: &str) -> Result<Outcome> {
    let Some(code) = exit_code else {
        bail!("trento-agent facts gather was killed by a signal");
    };
    let lines: Vec<&str> = stdout.lines().collect();
    if code == 0 {
        // Agent v3.2.0 cmd/facts.go: a gatherer that returns no fact exits 0 with this line.
        let empty = lines.iter().any(|l| {
            log_line(l)
                .is_some_and(|(level, message)| level == "INFO" && message.starts_with(NO_VALUE))
        });
        return Ok(if empty { Outcome::NoValue } else { Outcome::Ok });
    }
    if !lines.iter().any(|l| log_line(l).is_some()) {
        bail!(
            "docker compose exec exited {code}: {}",
            stderr.trim().lines().last().unwrap_or("no output")
        );
    }
    let last_error = lines
        .iter()
        .rposition(|l| log_line(l).is_some_and(|(level, _)| level == "ERROR"));
    let Some(start) = last_error else {
        return Ok(Outcome::Error(format!("exit status {code}")));
    };
    let mut message = vec![log_line(lines[start]).map_or("", |(_, m)| m)];
    message.extend(
        lines[start + 1..]
            .iter()
            .take_while(|l| log_line(l).is_none())
            .map(|l| l.trim())
            .filter(|l| !l.is_empty()),
    );
    Ok(Outcome::Error(message.join(" ")))
}

/// Gathers through `docker compose -p <project> exec` on the running stack.
struct ComposeGatherer {
    compose_project: String,
}

impl Gatherer for ComposeGatherer {
    fn gather(&self, host: &str, gatherer: &str, argument: Option<&str>) -> Result<Outcome> {
        let output = Command::new("docker")
            .args(gather_argv(&self.compose_project, host, gatherer, argument))
            .stdin(std::process::Stdio::null())
            .output()
            .context("running docker compose exec (is docker running?)")?;
        agent_outcome(
            output.status.code(),
            &String::from_utf8_lossy(&output.stdout),
            &String::from_utf8_lossy(&output.stderr),
        )
    }
}

/// The `docker cp` source of the catalog in a container of a checks image.
pub fn image_catalog_source(container: &str) -> String {
    format!("{container}:{IMAGE_CHECKS_DIR}/.")
}

/// Copies the catalog out of a checks image into `dest`.
fn catalog_from_image(image: &str, dest: &Path) -> Result<()> {
    let docker = |args: &[&str]| -> Result<String> {
        let output = Command::new("docker")
            .args(args)
            .output()
            .context("running docker (is docker running?)")?;
        ensure!(
            output.status.success(),
            "docker {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    let id = docker(&["create", "--platform", "linux/amd64", image])?;
    let source = image_catalog_source(&id);
    let copied = docker(&["cp", &source, &dest.to_string_lossy()]);
    let removed = docker(&["rm", &id]);
    copied?;
    removed.map(|_| ())
}

pub async fn run(args: CoverageArgs) -> i32 {
    match coverage(args).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("barbecue: {e:#}");
            2
        }
    }
}

/// A new private folder for the catalog of a checks image: a random name that did not
/// exist before, mode 0700. Dropping it removes the folder.
pub fn scratch_dir() -> Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    // tempfile leaves the mode to the umask, often 0755.
    tempfile::Builder::new()
        .prefix("barbecue-checks-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .context("creating a temporary folder")
}

/// The union of saved reports, against the catalog.
fn merge(
    paths: &[PathBuf],
    catalog: &[String],
    allowed: &BTreeSet<String>,
    json: bool,
) -> Result<i32> {
    let reports = paths
        .iter()
        .map(|path| {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?;
            serde_json::from_str::<Report>(&text)
                .with_context(|| format!("{} is not a coverage report", path.display()))
        })
        .collect::<Result<Vec<_>>>()?;
    let all = union(&reports, catalog, allowed)?;
    if json {
        print_json(&all)?;
    } else {
        print!("{}", all.text());
    }
    Ok(all.exit_code())
}

/// The nodes of the clusters of the model.
fn clustered_hosts(model: &Value) -> BTreeSet<String> {
    model
        .get("clusters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| c.get("nodes").and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// The environments of the hosts as web sees them, or `None` for a stack without a server.
/// What web 3.2.0 knows: the envs of each host, and what is not settled yet.
struct WebView {
    envs: BTreeMap<String, Vec<Env>>,
    missing: Vec<String>,
}

/// The envs of the hosts as web sees them, or `None` for a stack without a server. `missing`
/// lists the hosts without their envs and the application instances of cluster nodes that web
/// does not list yet: until then a cluster env may still change (the ENSA version).
async fn web_view(
    info: &crate::stack::StackInfo,
    hosts: &[String],
    clustered: &BTreeSet<String>,
    expected: &BTreeMap<String, Vec<(String, String)>>,
) -> Result<Option<WebView>> {
    if !info.with_server {
        progress("no Trento server: every host counts for every check");
        return Ok(None);
    }
    let trento = info.trento().await?;
    let web_hosts = trento.hosts().await?;
    let clusters = trento.clusters().await?;
    let sap_systems = match trento.get_json("/api/v1/sap_systems").await? {
        Value::Array(list) => list,
        other => bail!("GET /api/v1/sap_systems: expected a list, got {other}"),
    };
    let envs = host_envs(&web_hosts, &clusters, &sap_systems);
    let mut missing = missing_envs(hosts, clustered, &envs);
    missing.extend(missing_app_instances(expected, &web_hosts, &sap_systems));
    Ok(Some(WebView { envs, missing }))
}

async fn coverage(args: CoverageArgs) -> Result<i32> {
    let allowed = load_allowlist(&args.allow_not_applicable)?.ids();
    let mut scratch = None;
    let checks_dir = match (&args.checks, &args.checks_image) {
        (Some(dir), _) => dir.clone(),
        (None, Some(image)) => {
            let dir = scratch.insert(scratch_dir()?);
            catalog_from_image(image, dir.path())?;
            dir.path().to_path_buf()
        }
        (None, None) => bail!("pass --checks <dir> or --checks-image <image>"),
    };
    let checks = load_catalog(&checks_dir)?;
    if !args.merge.is_empty() {
        let ids: Vec<String> = checks.iter().map(|c| c.id.clone()).collect();
        return merge(&args.merge, &ids, &allowed, args.json);
    }
    let stack = StackDir::open(&args.project.project)?;
    let info = stack.read_info()?;
    let controller = stack.controller()?;
    let hosts: Vec<String> = controller
        .hosts()
        .await?
        .into_iter()
        .map(|h| h.name)
        .collect();
    let state = controller.state().await?;
    let landscape = state.scenario;
    let clustered = clustered_hosts(&state.model);
    let expected = expected_app_instances(&state.model);
    // Web attaches each node to its cluster when it handles the node's cluster payload, and
    // lists the SAP systems when it handles their own payloads.
    let start = std::time::Instant::now();
    let mut view = web_view(&info, &hosts, &clustered, &expected).await?;
    while let Some(found) = &view {
        if found.missing.is_empty() || start.elapsed().as_secs() >= args.web_wait {
            break;
        }
        progress(format!("waiting for web: {}", found.missing.join("; ")));
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        view = web_view(&info, &hosts, &clustered, &expected).await?;
    }
    let (envs, missing) = match view {
        Some(found) => (Some(found.envs), found.missing),
        None => (None, Vec::new()),
    };
    progress(format!(
        "{} checks, hosts {}, compose project {}",
        checks.len(),
        hosts.join(" "),
        info.compose_project
    ));
    let gatherer = ComposeGatherer {
        compose_project: info.compose_project,
    };
    let mut report = tokio::task::spawn_blocking(move || {
        matrix_where(&checks, &hosts, envs.as_ref(), &gatherer)
    })
    .await
    .context("the gathering task failed")??;
    report.landscape = Some(landscape);
    report.missing_envs = missing;
    report.allow_not_applicable(&allowed);
    if args.json {
        print_json(&report)?;
    } else {
        print!("{}", report.text());
    }
    Ok(report.exit_code())
}
