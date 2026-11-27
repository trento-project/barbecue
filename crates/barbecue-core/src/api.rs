// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Wire types shared by the controller, the CLI and `fakehost`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecRequest {
    pub argv: Vec<String>,
    pub user: Option<String>,
    pub stdin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecResponse {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    /// The id of the rule that answered, or `None` when no rule matched.
    pub rule: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderedFile {
    pub path: String,
    pub content_b64: String,
    pub mode: u32,
    /// A user name or a numeric uid that fakehost gives the file. `None` leaves the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// A group name or a numeric gid, like `owner`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostFiles {
    pub generation: u64,
    pub identity_generation: u64,
    pub files: Vec<RenderedFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostInfo {
    pub name: String,
    pub ip: String,
    pub machine_id: String,
    /// The ID the agent reports: `agent.force_id` of the model, or else the UUIDv5 of the
    /// machine ID in the agent namespace (see `agent::agent_id_of`).
    pub agent_id: String,
    pub sap_instances: Vec<String>,
    /// The generation whose files the host has on disk: the last `after` it sent on the files
    /// long poll. `None` until the host has polled.
    #[serde(default)]
    pub synced_generation: Option<u64>,
    /// What fakehost sets up before it starts the agent of the host.
    #[serde(default)]
    pub agent: AgentLaunch,
}

/// What fakehost sets up before it starts `trento-agent start`, from the host model (see
/// `agent::launch_of`). Everything is optional: the default is a plain start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLaunch {
    /// `--force-agent-id <id>` (agent v3.2.0 `cmd/start.go`, a hidden flag that
    /// `cmd/config.go` reads before it derives the ID from /etc/machine-id). From
    /// `agent.force_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force_id: Option<String>,
    /// `HOST_PROC=<folder>` for the agent process only. gopsutil reads cpuinfo, meminfo and
    /// stat from there. Set when the model has `hardware`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_proc: Option<String>,
    /// `--prometheus-node-exporter-target`. From `agent.prometheus.target`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prometheus_target: Option<String>,
    /// `--prometheus-exporter-name`. From `agent.prometheus.exporter_name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prometheus_exporter_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallKind {
    Exec,
    Soap,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallRecord {
    pub seq: u64,
    pub at: String,
    pub host: String,
    pub kind: CallKind,
    pub summary: String,
    pub rule: Option<String>,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateView {
    pub scenario: String,
    pub salt: String,
    pub generation: u64,
    pub model: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSettings {
    pub server_url: String,
    pub api_key: String,
    pub facts_service_url: String,
    pub log_level: String,
}

/// A discovery payload that an agent posted to the controller (`POST /api/v1/collect`, the
/// endpoint of web that agent v3.2.0 calls). The controller keeps the last one per host and
/// discovery type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectedPayload {
    /// The model host with this agent ID. `None` when no host of the model has it.
    pub host: Option<String>,
    pub agent_id: String,
    pub discovery_type: String,
    /// How many payloads of this host and type arrived.
    pub count: u64,
    /// When the last one arrived, RFC 3339 in UTC.
    pub received_at: String,
    pub payload: Value,
}

/// The extra addresses of a host (`network.addresses` in the model), which fakehost adds
/// inside the container. `GET /v1/hosts/{host}/network`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostNetwork {
    /// The model generation the addresses belong to.
    pub generation: u64,
    /// Addresses with a prefix length, for example `10.90.1.27/24`.
    pub addresses: Vec<String>,
}
