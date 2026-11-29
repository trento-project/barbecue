// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! How the model sets up the agent of a host. The host keys:
//!
//! - `agent.force_id`: the agent ID, instead of the UUIDv5 of the machine ID. An imported
//!   scenario keeps the agent IDs of its fixture this way.
//! - `agent.prometheus`: `{exporter_name, target}`, the `prometheus_targets` entry that host
//!   discovery reports.
//! - `hardware`: `{cpus, sockets, memory_mb, boot_time}`. The rules of `host.yaml` write
//!   fake /proc files to [`PROC_DIR`], and fakehost points the agent there with `HOST_PROC`.
//!   `boot_time` is in seconds since the epoch, as `btime` in /proc/stat.

use crate::api::AgentLaunch;
use crate::identity::agent_id;
use anyhow::{Result, bail};
use serde_json::Value;
use std::time::Duration;

/// The folder of the fake /proc files of a host with `hardware`.
pub const PROC_DIR: &str = "/var/lib/barbecue/proc";

/// A discovery loop of the agent and how often the fake agents run it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscoveryPeriod {
    /// The `discovery_type` of its payloads.
    pub discovery_type: &'static str,
    /// Its key in agent.yaml.
    pub config_key: &'static str,
    pub period: Duration,
}

const fn every(
    discovery_type: &'static str,
    config_key: &'static str,
    secs: u64,
) -> DiscoveryPeriod {
    DiscoveryPeriod {
        discovery_type,
        config_key,
        period: Duration::from_secs(secs),
    }
}

/// The discovery loops of agent 3.2.0 and the periods the fake agents run them at. The agent
/// (`cmd/start.go`) runs the cluster, SAP system, cloud and host discoveries every 10 s, and
/// the subscription and saptune discoveries every 900 s. The model can change at any time (an
/// action, a patch, an operation effect), so every change must reach web within one short
/// period: saptune runs every 10 s too, and subscription every 20 s, the shortest period the
/// agent accepts for it (`SubscriptionDiscoveryMinPeriod`, internal/discovery/subscription.go;
/// the other minimums are 1 s). The controller writes these into agent.yaml, and
/// `barbecue photofinish --wait` waits one period after a change.
pub const DISCOVERY_PERIODS: [DiscoveryPeriod; 6] = [
    every("ha_cluster_discovery", "cluster-discovery-period", 10),
    every("sap_system_discovery", "sapsystem-discovery-period", 10),
    every("cloud_discovery", "cloud-discovery-period", 10),
    every("host_discovery", "host-discovery-period", 10),
    every(
        "subscription_discovery",
        "subscription-discovery-period",
        20,
    ),
    every("saptune_discovery", "saptune-discovery-period", 10),
];

/// The period of the discovery that sends payloads of `discovery_type`.
pub fn discovery_period(discovery_type: &str) -> Option<Duration> {
    DISCOVERY_PERIODS
        .iter()
        .find(|d| d.discovery_type == discovery_type)
        .map(|d| d.period)
}

/// The longest period of [`DISCOVERY_PERIODS`].
pub fn longest_discovery_period() -> Duration {
    DISCOVERY_PERIODS
        .iter()
        .map(|d| d.period)
        .max()
        .unwrap_or_default()
}

fn text<'a>(host: &'a Value, pointer: &str) -> Option<&'a str> {
    host.pointer(pointer).and_then(Value::as_str)
}

/// The agent ID of a model host: `agent.force_id`, or else the UUIDv5 of its machine ID.
pub fn agent_id_of(host: &Value) -> String {
    match text(host, "/agent/force_id") {
        Some(id) if !id.is_empty() => id.to_string(),
        _ => agent_id(text(host, "/machine_id").unwrap_or_default()),
    }
}

/// What fakehost sets up before it starts the agent of `host`.
pub fn launch_of(host: &Value) -> AgentLaunch {
    let owned = |pointer: &str| text(host, pointer).map(str::to_string);
    AgentLaunch {
        force_id: owned("/agent/force_id").filter(|id| !id.is_empty()),
        host_proc: host
            .get("hardware")
            .filter(|h| h.is_object())
            .map(|_| PROC_DIR.to_string()),
        prometheus_target: owned("/agent/prometheus/target"),
        prometheus_exporter_name: owned("/agent/prometheus/exporter_name"),
    }
}

/// Fails on agent settings of the wrong type, so that a typo does not start an agent with
/// the wrong identity.
pub fn validate(model: &Value) -> Result<()> {
    let hosts = model.get("hosts").and_then(Value::as_array);
    for host in hosts.into_iter().flatten() {
        let name = host.get("name").and_then(Value::as_str).unwrap_or("?");
        let check_text = |pointer: &str, label: &str, allow_empty: bool| -> Result<()> {
            match host.pointer(pointer) {
                None | Some(Value::Null) => Ok(()),
                Some(Value::String(s)) if allow_empty || !s.is_empty() => Ok(()),
                Some(other) => bail!("host {name}: {label} must be a non-empty text, got {other}"),
            }
        };
        check_text("/agent/force_id", "agent.force_id", false)?;
        check_text("/agent/prometheus/target", "agent.prometheus.target", false)?;
        check_text(
            "/agent/prometheus/exporter_name",
            "agent.prometheus.exporter_name",
            false,
        )?;
        match host.get("hardware") {
            None | Some(Value::Null) => {}
            Some(Value::Object(hardware)) => {
                for key in ["cpus", "sockets", "memory_mb", "boot_time"] {
                    match hardware.get(key) {
                        None => {}
                        Some(v) if v.is_u64() => {}
                        Some(other) => bail!(
                            "host {name}: hardware.{key} must be a whole number of 0 or more, got {other}"
                        ),
                    }
                }
            }
            Some(other) => bail!(
                "host {name}: hardware must be a map like {{cpus: 2, sockets: 1, memory_mb: 7888}}, got {other}"
            ),
        }
    }
    Ok(())
}

/// The hosts whose agent is stopped (`agent.running: false`): a paused host of demo, or a
/// host after `barbecue agent stop`. They send nothing until their agent starts.
pub fn paused_hosts(model: &Value) -> std::collections::BTreeSet<String> {
    model
        .get("hosts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|h| h.pointer("/agent/running") == Some(&Value::Bool(false)))
        .filter_map(|h| h.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}
