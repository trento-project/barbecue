// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The spec file format. One YAML file holds one spec: a name, a scenario, the stack it
//! needs and the lists `given`, `when` and `then`. Unknown keys fail at load, with the
//! section and the step number in the message.
//!
//! `stack: collector` marks a spec for a collector stack (`barbecue up --collector`): no
//! Trento server, the controller keeps the payloads the agents send. Its setup waits for a
//! host payload of every host instead of the Trento registration, and it may use
//! `payloads_match`, which compares the collected payloads with a photofinish fixture folder
//! (the comparison of `barbecue roundtrip`). Steps that ask Trento are not allowed there.
//! The default, `stack: server`, needs a stack with a Trento server.
//!
//! `identities`: an imported scenario pins the fixture identities (agent IDs, machine IDs,
//! cluster authkeys, HANA landscape ids). On a Trento server the setup replaces them with
//! identities from the spec salt (`salted`, the default), so specs never share hosts,
//! clusters or databases in web. `identities: fixed` keeps the fixture identities. A
//! collector spec always keeps them: `payloads_match` compares the fixture IDs.

use crate::roundtrip;
use anyhow::{Context, Result, bail};
use barbecue_core::api::Identities;
use barbecue_core::model::Patch;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long an assertion polls and how often, unless the step says otherwise.
pub const DEFAULT_WITHIN: Duration = Duration::from_secs(60);
pub const DEFAULT_EVERY: Duration = Duration::from_secs(2);

/// The stack a spec runs on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StackKind {
    /// A stack with a Trento server, where the agents register.
    #[default]
    Server,
    /// A collector stack: the controller keeps the payloads, there is no Trento.
    Collector,
}

#[derive(Debug, Clone)]
pub struct Spec {
    pub name: String,
    /// A folder name under `scenarios/`, or a path whose last part is that folder name.
    pub scenario: String,
    pub stack: StackKind,
    salt: Option<String>,
    /// What the reset of the setup does with the pinned identities of an imported scenario:
    /// `salted` (the default on a Trento server) or `fixed` (always on a collector stack).
    pub identities: Identities,
    pub given: Vec<PlannedStep>,
    pub when: Vec<PlannedStep>,
    pub then: Vec<PlannedStep>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSpec {
    name: String,
    scenario: String,
    #[serde(default)]
    stack: StackKind,
    salt: Option<String>,
    identities: Option<Identities>,
    #[serde(default)]
    given: Vec<Value>,
    #[serde(default)]
    when: Vec<Value>,
    #[serde(default)]
    then: Vec<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Given,
    When,
    Then,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Given => "given",
            Phase::When => "when",
            Phase::Then => "then",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlannedStep {
    pub phase: Phase,
    /// The step as written, for reports: `host: {"heartbeat":"passing","name":"node01"}`.
    pub label: String,
    pub step: Step,
    pub within: Duration,
    pub every: Duration,
}

/// How a field of a Trento object is compared.
#[derive(Debug, Clone, PartialEq)]
pub enum Matcher {
    Eq(Value),
    Contains(Value),
    In(Vec<Value>),
}

pub type Fields = BTreeMap<String, Matcher>;

/// What an operation runs on: `{ cluster }`, `{ host }`, `{ cluster, host }` for one host of a
/// cluster (pacemaker enable and disable, cluster start and stop of a host), `{ sap_system }`
/// (by SID), `{ sap_system, host, instance_number }` for one instance of it, or `{ database }`
/// (by SID). The runner finds the web ID of a SAP system or a database by its SID and an
/// instance on this spec's hosts.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Cluster(String),
    Host(String),
    ClusterHost {
        cluster: String,
        host: String,
    },
    SapSystem(String),
    SapInstance {
        sap_system: String,
        host: String,
        instance_number: String,
    },
    Database(String),
}

/// What `agent_called` looks for: a command with words in its arguments, or a SAPControl SOAP
/// operation, on one SAP instance number or any.
#[derive(Debug, Clone, PartialEq)]
pub enum CallPattern {
    Command {
        command: String,
        args_contain: Vec<String>,
    },
    Soap {
        operation: String,
        instance: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub enum Step {
    HostsRegistered {
        count: usize,
        heartbeat: Option<String>,
    },
    Host {
        name: String,
        fields: Fields,
    },
    Cluster {
        name: String,
        fields: Fields,
    },
    Database {
        sid: String,
        fields: Fields,
    },
    SapSystem {
        sid: String,
        fields: Fields,
    },
    Act(String),
    Patch(Vec<Patch>),
    SelectChecks {
        cluster: String,
        checks: Vec<String>,
    },
    StartChecks {
        cluster: String,
    },
    CheckResult {
        cluster: String,
        check: String,
        result: String,
    },
    Execution {
        cluster: String,
        status: String,
    },
    RequestOperation {
        operation: String,
        target: Target,
        params: Value,
    },
    Operation {
        target: Target,
        result: String,
    },
    /// `host: None` matches a call on any host of the spec: web picks the node that runs a
    /// cluster operation.
    AgentCalled {
        host: Option<String>,
        call: CallPattern,
    },
    NoUnmatchedCalls(bool),
    /// Deregisters a host of the spec in web: `DELETE /api/v1/hosts/<id>`. Web 3.2.0 takes
    /// it when the heartbeat of the host failed, so stop its agent first.
    DeregisterHost(String),
    /// Web lists the host no more: it is deregistered.
    HostDeregistered {
        name: String,
    },
    /// The payloads the controller collected equal the fixtures of `types` (all types when
    /// empty) in the folders and files, apart from the round-trip rules and the expected
    /// differences of `ids` (of its `entry`, or else of the base folder). Collector stacks
    /// only.
    PayloadsMatch {
        fixtures: Vec<PathBuf>,
        files: Vec<PathBuf>,
        types: Vec<String>,
        ids: Option<PathBuf>,
        entry: Option<String>,
    },
}

impl Step {
    /// Steps that ask Trento, so they need a stack with a server.
    pub fn needs_trento(&self) -> bool {
        matches!(
            self,
            Step::HostsRegistered { .. }
                | Step::Host { .. }
                | Step::Cluster { .. }
                | Step::Database { .. }
                | Step::SapSystem { .. }
                | Step::SelectChecks { .. }
                | Step::StartChecks { .. }
                | Step::CheckResult { .. }
                | Step::Execution { .. }
                | Step::RequestOperation { .. }
                | Step::Operation { .. }
                | Step::DeregisterHost(_)
                | Step::HostDeregistered { .. }
        )
    }

    /// Assertions poll until they hold. Actions run once, and so does `no_unmatched_calls`: a
    /// check that nothing went wrong cannot wait for something to appear.
    pub fn is_assertion(&self) -> bool {
        !matches!(
            self,
            Step::Act(_)
                | Step::Patch(_)
                | Step::SelectChecks { .. }
                | Step::StartChecks { .. }
                | Step::RequestOperation { .. }
                | Step::NoUnmatchedCalls(_)
        )
    }
}

impl Spec {
    /// Reads a spec file. A relative `payloads_match` fixture folder is relative to the
    /// folder of the spec file, and it must exist.
    pub fn load(path: &Path) -> Result<Spec> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let base = path.parent().unwrap_or(Path::new(""));
        Spec::parse_in(&text, base).with_context(|| format!("in {}", path.display()))
    }

    /// Parses a spec text. Relative fixture folders stay relative to the working folder.
    pub fn parse(text: &str) -> Result<Spec> {
        Spec::parse_in(text, Path::new(""))
    }

    fn parse_in(text: &str, base: &Path) -> Result<Spec> {
        let raw: RawSpec = serde_yaml_ng::from_str(text).context("reading the spec")?;
        if raw.name.trim().is_empty() {
            bail!("the spec name is empty");
        }
        let stack = raw.stack;
        // Specs on one Trento server must not share hosts, clusters or databases: an imported
        // scenario gets identities from the spec salt there. A collector spec compares the
        // fixture IDs, so it keeps them.
        let identities = match (stack, raw.identities) {
            (StackKind::Collector, Some(Identities::Salted)) => bail!(
                "`identities: salted` does not fit `stack: collector`: payloads_match compares the fixture IDs"
            ),
            (StackKind::Collector, _) => Identities::Fixed,
            (StackKind::Server, chosen) => chosen.unwrap_or(Identities::Salted),
        };
        let steps = |phase: Phase, values: &[Value]| -> Result<Vec<PlannedStep>> {
            values
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    parse_step(phase, v)
                        .and_then(|step| fit_stack(step, stack, base))
                        .with_context(|| {
                            format!("{} step {} (counting from 1)", phase.name(), i + 1)
                        })
                })
                .collect()
        };
        Ok(Spec {
            given: steps(Phase::Given, &raw.given)?,
            when: steps(Phase::When, &raw.when)?,
            then: steps(Phase::Then, &raw.then)?,
            name: raw.name,
            scenario: raw.scenario,
            stack,
            salt: raw.salt,
            identities,
        })
    }

    /// The salt of the run: the `salt` key, else the slug of the name.
    pub fn salt(&self) -> String {
        self.salt.clone().unwrap_or_else(|| slug(&self.name))
    }

    /// The scenario folder name the controller resolves below its scenarios folder.
    pub fn scenario_name(&self) -> String {
        Path::new(&self.scenario).file_name().map_or_else(
            || self.scenario.clone(),
            |n| n.to_string_lossy().into_owned(),
        )
    }
}

/// Lowercase letters and digits, runs of anything else become one `-`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// `500ms`, `30s`, `2m` or `1h`.
pub fn parse_duration(text: &str) -> Result<Duration> {
    let text = text.trim();
    let (digits, unit) = text.split_at(
        text.find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len()),
    );
    let n: u64 = digits
        .parse()
        .with_context(|| format!("{text:?} is not a duration like 30s, 2m or 500ms"))?;
    match unit {
        "ms" => Ok(Duration::from_millis(n)),
        "s" => Ok(Duration::from_secs(n)),
        "m" => Ok(Duration::from_secs(n * 60)),
        "h" => Ok(Duration::from_secs(n * 3600)),
        _ => bail!("{text:?} is not a duration like 30s, 2m or 500ms"),
    }
}

/// Checks a step against the stack of the spec, and resolves a fixture folder against
/// `base`.
fn fit_stack(mut planned: PlannedStep, stack: StackKind, base: &Path) -> Result<PlannedStep> {
    let key = planned
        .label
        .split(':')
        .next()
        .unwrap_or_default()
        .to_string();
    match (&mut planned.step, stack) {
        (Step::PayloadsMatch { .. }, StackKind::Server) => bail!(
            "`payloads_match` needs the payloads that a collector stack keeps: add `stack: collector` to the spec"
        ),
        (
            Step::PayloadsMatch {
                fixtures,
                files,
                ids,
                ..
            },
            StackKind::Collector,
        ) => {
            let known = !base.as_os_str().is_empty();
            let mut resolve = |path: &mut PathBuf| {
                if path.is_relative() && known {
                    *path = base.join(&*path);
                }
            };
            fixtures.iter_mut().for_each(&mut resolve);
            files.iter_mut().for_each(&mut resolve);
            ids.iter_mut().for_each(&mut resolve);
            if known {
                if let Some(folder) = fixtures.iter().find(|f| !f.is_dir()) {
                    bail!("the fixture folder {} does not exist", folder.display());
                }
                if let Some(file) = files.iter().chain(ids.iter()).find(|f| !f.is_file()) {
                    bail!("the file {} does not exist", file.display());
                }
            }
        }
        (step, StackKind::Collector) if step.needs_trento() => {
            bail!("`{key}` asks Trento, and a `stack: collector` spec runs without a Trento server")
        }
        _ => {}
    }
    Ok(planned)
}

fn parse_step(phase: Phase, value: &Value) -> Result<PlannedStep> {
    let Value::Object(map) = value else {
        bail!("a step is a map with one key, for example `act: failover`");
    };
    if map.len() != 1 {
        bail!(
            "a step has exactly one key, found {}: {}",
            map.len(),
            map.keys().cloned().collect::<Vec<_>>().join(", ")
        );
    }
    let (key, body) = map.iter().next().expect("one key");
    let mut body = body.clone();
    let (mut within, mut every) = (DEFAULT_WITHIN, DEFAULT_EVERY);
    let is_assertion = matches!(
        key.as_str(),
        "hosts_registered"
            | "host"
            | "cluster"
            | "database"
            | "sap_system"
            | "check_result"
            | "execution"
            | "operation"
            | "agent_called"
            | "payloads_match"
            | "host_deregistered"
    );
    if phase == Phase::When
        && let Value::Object(fields) = &body
        && let Some(name) = ["within", "every"]
            .into_iter()
            .find(|n| fields.contains_key(*n))
    {
        bail!("`{name}` is not allowed in a `when` step: only `given` and `then` steps wait");
    }
    if is_assertion
        && phase != Phase::When
        && let Value::Object(fields) = &mut body
    {
        if let Some(v) = fields.remove("within") {
            within = duration_field("within", &v)?;
        }
        if let Some(v) = fields.remove("every") {
            every = duration_field("every", &v)?;
        }
    }
    let label = format!("{key}: {}", compact(&body));
    let step = parse_body(key, body).with_context(|| format!("`{key}`"))?;
    Ok(PlannedStep {
        phase,
        label,
        step,
        within,
        every,
    })
}

fn compact(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn duration_field(name: &str, value: &Value) -> Result<Duration> {
    let text = value
        .as_str()
        .with_context(|| format!("{name} is a text like 30s, got {value}"))?;
    parse_duration(text).with_context(|| format!("in {name}"))
}

fn body<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|e| anyhow::anyhow!("{e}"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostsRegisteredBody {
    count: usize,
    heartbeat: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectChecksBody {
    cluster: String,
    checks: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartChecksBody {
    cluster: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckResultBody {
    cluster: String,
    check: String,
    result: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExecutionBody {
    cluster: String,
    status: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetBody {
    cluster: Option<String>,
    host: Option<String>,
    sap_system: Option<String>,
    instance_number: Option<String>,
    database: Option<String>,
}

impl TryFrom<TargetBody> for Target {
    type Error = String;

    fn try_from(t: TargetBody) -> Result<Target, String> {
        match (
            t.cluster,
            t.host,
            t.sap_system,
            t.instance_number,
            t.database,
        ) {
            (Some(c), None, None, None, None) => Ok(Target::Cluster(c)),
            (None, Some(h), None, None, None) => Ok(Target::Host(h)),
            (Some(cluster), Some(host), None, None, None) => {
                Ok(Target::ClusterHost { cluster, host })
            }
            (None, None, Some(sid), None, None) => Ok(Target::SapSystem(sid)),
            (None, Some(host), Some(sap_system), Some(instance_number), None) => {
                Ok(Target::SapInstance {
                    sap_system,
                    host,
                    instance_number,
                })
            }
            (None, None, None, None, Some(sid)) => Ok(Target::Database(sid)),
            _ => Err(
                "target needs `cluster`, `host`, both, `sap_system` (with `host` and \
                 `instance_number` for one instance), or `database`"
                    .into(),
            ),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestOperationBody {
    operation: String,
    target: TargetBody,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OperationBody {
    target: TargetBody,
    result: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostDeregisteredBody {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PayloadsMatchBody {
    /// One fixture folder.
    fixture: Option<PathBuf>,
    /// Several fixture folders (demo loads eight).
    #[serde(default)]
    fixtures: Vec<PathBuf>,
    /// Single fixture files, as a photofinish entry loads them.
    #[serde(default)]
    files: Vec<PathBuf>,
    #[serde(default)]
    types: Vec<String>,
    /// The ids.yaml of the scenario: the ID map and the expected differences.
    ids: Option<PathBuf>,
    /// The photofinish entry whose expected differences apply (`entries` of ids.yaml).
    entry: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentCalledBody {
    host: Option<String>,
    command: Option<String>,
    #[serde(default)]
    args_contain: Vec<String>,
    soap: Option<String>,
    instance: Option<String>,
}

fn parse_body(key: &str, value: Value) -> Result<Step> {
    Ok(match key {
        "hosts_registered" => {
            let b: HostsRegisteredBody = body(value)?;
            Step::HostsRegistered {
                count: b.count,
                heartbeat: b.heartbeat,
            }
        }
        "host" => {
            let (name, fields) = named_fields(value, "name")?;
            Step::Host { name, fields }
        }
        "cluster" => {
            let (name, fields) = named_fields(value, "name")?;
            Step::Cluster { name, fields }
        }
        "database" => {
            let (sid, fields) = named_fields(value, "sid")?;
            Step::Database { sid, fields }
        }
        "sap_system" => {
            let (sid, fields) = named_fields(value, "sid")?;
            Step::SapSystem { sid, fields }
        }
        "act" => Step::Act(body(value)?),
        "patch" => Step::Patch(body(value)?),
        "select_checks" => {
            let b: SelectChecksBody = body(value)?;
            Step::SelectChecks {
                cluster: b.cluster,
                checks: b.checks,
            }
        }
        "start_checks" => {
            let b: StartChecksBody = body(value)?;
            Step::StartChecks { cluster: b.cluster }
        }
        "check_result" => {
            let b: CheckResultBody = body(value)?;
            Step::CheckResult {
                cluster: b.cluster,
                check: b.check,
                result: b.result,
            }
        }
        "execution" => {
            let b: ExecutionBody = body(value)?;
            Step::Execution {
                cluster: b.cluster,
                status: b.status,
            }
        }
        "request_operation" => {
            let b: RequestOperationBody = body(value)?;
            Step::RequestOperation {
                operation: b.operation,
                target: b
                    .target
                    .try_into()
                    .map_err(|e: String| anyhow::anyhow!(e))?,
                params: b.params.unwrap_or_else(|| Value::Object(Map::new())),
            }
        }
        "operation" => {
            let b: OperationBody = body(value)?;
            Step::Operation {
                target: b
                    .target
                    .try_into()
                    .map_err(|e: String| anyhow::anyhow!(e))?,
                result: b.result,
            }
        }
        "agent_called" => {
            let b: AgentCalledBody = body(value)?;
            let call = match (b.command, b.soap) {
                (Some(command), None) if b.instance.is_none() => CallPattern::Command {
                    command,
                    args_contain: b.args_contain,
                },
                (None, Some(operation)) if b.args_contain.is_empty() => CallPattern::Soap {
                    operation,
                    instance: b.instance,
                },
                _ => {
                    bail!("give either `command` (with `args_contain`) or `soap` (with `instance`)")
                }
            };
            Step::AgentCalled { host: b.host, call }
        }
        "no_unmatched_calls" => Step::NoUnmatchedCalls(body(value)?),
        "deregister_host" => Step::DeregisterHost(body(value)?),
        "host_deregistered" => {
            let b: HostDeregisteredBody = body(value)?;
            Step::HostDeregistered { name: b.name }
        }
        "payloads_match" => {
            let b: PayloadsMatchBody = body(value)?;
            roundtrip::check_types(&b.types)?;
            let mut fixtures = b.fixtures;
            fixtures.extend(b.fixture);
            if fixtures.is_empty() && b.files.is_empty() {
                bail!("give the payloads to compare: `fixture`, `fixtures` (folders) or `files`");
            }
            if b.entry.is_some() && b.ids.is_none() {
                bail!("`entry` names the expected differences of an entry in `ids`: add `ids`");
            }
            Step::PayloadsMatch {
                fixtures,
                files: b.files,
                types: b.types,
                ids: b.ids,
                entry: b.entry,
            }
        }
        other => bail!(
            "unknown step `{other}`; known steps: hosts_registered, host, cluster, database, sap_system, \
             act, patch, select_checks, start_checks, check_result, execution, request_operation, operation, \
             agent_called, no_unmatched_calls, deregister_host, host_deregistered, payloads_match"
        ),
    })
}

/// `{ <key>: <name>, <field>: <matcher>... }` for `host`, `cluster`, `database` and
/// `sap_system`.
fn named_fields(value: Value, key: &str) -> Result<(String, Fields)> {
    let Value::Object(mut map) = value else {
        bail!("expected a map with `{key}` and the fields to check");
    };
    let name = match map.remove(key) {
        Some(Value::String(s)) => s,
        Some(other) => bail!("`{key}` must be text, got {other}"),
        None => bail!("`{key}` is missing"),
    };
    let fields = map
        .into_iter()
        .map(|(field, v)| (field, matcher(v)))
        .collect();
    Ok((name, fields))
}

fn matcher(value: Value) -> Matcher {
    if let Value::Object(map) = &value
        && map.len() == 1
    {
        if let Some(v) = map.get("contains") {
            return Matcher::Contains(v.clone());
        }
        if let Some(Value::Array(items)) = map.get("in") {
            return Matcher::In(items.clone());
        }
    }
    Matcher::Eq(value)
}
