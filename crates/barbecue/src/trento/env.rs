// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The environment that web 3.2.0 builds for a checks execution, mirrored from what its API
//! answers. The coverage command and the spec runner share it.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The environment of one target: the keys that web 3.2.0 sends to wanda for an execution,
/// plus `target_type`, which web adds when it lists the checks that a target can select.
pub type Env = BTreeMap<String, String>;

pub fn text<'v>(value: &'v Value, key: &str) -> Option<&'v str> {
    value.get(key).and_then(Value::as_str)
}

/// The env of a cluster execution, as web 3.2.0 builds it
/// (`Trento.Clusters.maybe_request_checks_execution`), plus `target_type: cluster`.
pub fn cluster_env(cluster: &Value, hosts: &[Value], sap_systems: &[Value]) -> Env {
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
pub fn ensa_version(cluster: &Value, hosts: &[Value], sap_systems: &[Value]) -> String {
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
