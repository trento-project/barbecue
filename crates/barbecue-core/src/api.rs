// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Wire types shared by the controller, the CLI and `fakehost`.

use crate::deferred::Work;
use crate::model::After;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The header of a SOAP answer of the controller with the model generation after the call.
/// fakehost holds the answer until it has written the files of that generation, so the agent
/// never reads an answer that is ahead of the files, such as a new instance status before
/// the sapcontrol file with that status.
pub const GENERATION_HEADER: &str = "x-barbecue-generation";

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
    /// When it changes, fakehost reads the host info again and restarts the agent. Each host
    /// has its own: a reset changes it only for the hosts whose agent ID or launch settings
    /// change, so the agents of the other hosts run on and see the reset in their files.
    pub identity_generation: u64,
    pub files: Vec<RenderedFile>,
    /// False when the model has `agent.running: false` for the host. fakehost then stops
    /// the agent and keeps it stopped until the value is true again.
    #[serde(default = "yes")]
    pub agent_running: bool,
}

fn yes() -> bool {
    true
}

/// What a reset does with the identities that an imported scenario pins (a scenario folder
/// with `ids.yaml`): keep them (`fixed`, the default), or replace them with identities from
/// the salt (`salted`), as `barbecue test` does for a spec on a Trento server. A hand-made
/// scenario keeps its identities either way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Identities {
    #[default]
    Fixed,
    Salted,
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
    /// Not a call: a deferred effect that did not apply (see [`EffectFailure`]). It has no
    /// rule, so it counts as unmatched.
    Effect,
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
    /// The deferred effects that wait, in the order they were deferred.
    #[serde(default)]
    pub pending: Vec<PendingEffect>,
    /// The latest deferred effects that did not apply, oldest first. A reset clears them.
    #[serde(default)]
    pub effect_failures: Vec<EffectFailure>,
    /// The scenario is imported (its folder has `ids.yaml`): it pins the fixture identities,
    /// see [`Identities`].
    #[serde(default)]
    pub imported: bool,
}

/// A deferred effect that did not apply: it failed when it was due.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectFailure {
    /// When, RFC 3339 in UTC.
    pub at: String,
    /// What deferred it, as in [`PendingEffect::source`].
    pub source: String,
    /// The host of the call that deferred it. `None` for a named action.
    pub host: Option<String>,
    pub error: String,
}

/// A deferred effect that waits (see `barbecue_core::deferred`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingEffect {
    /// What deferred it: `rule <id>` or `action <name>`, plus the library action.
    pub source: String,
    /// The host whose calls count. `None` counts calls on any host.
    pub host: Option<String>,
    /// The condition as written: `{"calls": 2, "rule": "<id>"}` or `{"seconds": 20}`.
    pub after: After,
    /// Calls still to come, for a condition on calls.
    pub calls_left: Option<u64>,
    /// Milliseconds still to wait, for a condition on time.
    pub due_in_ms: Option<u64>,
    /// Milliseconds until it expires, for a condition on calls (see
    /// `barbecue_core::deferred::CALLS_EXPIRE_AFTER`).
    #[serde(default)]
    pub expires_in_ms: Option<u64>,
    /// What applies: patches, a use of a library action, or one patch of a library action.
    pub effect: Work,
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
