// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The live state: model, counters, generations, agent settings and the call log.

use super::soap;
use crate::stack::compose::Subnet;
use anyhow::{Context as _, Result};
use barbecue_core::agent;
use barbecue_core::api::{
    AgentLaunch, AgentSettings, CallKind, CallRecord, CollectedPayload, EffectFailure, ExecRequest,
    ExecResponse, HostFiles, HostInfo, HostNetwork, Identities, RenderedFile, StateView,
};
use barbecue_core::deferred::{self, Applied, Deferred, Failure, Pending};
use barbecue_core::identity;
use barbecue_core::model::{After, CommandRule, Effect, MetadataRule, Patch, Scenario};
use barbecue_core::patch;
use barbecue_core::render::{ConvertedModel, RenderContext, Renderer};
use barbecue_core::rules::override_path;
use barbecue_core::surface::{Call, RenderError, World};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::sync::{Notify, RwLock, watch};
use tokio::time::Instant;

pub const CALL_LOG_CAPACITY: usize = 10_000;

/// The rule id the call log shows for an answer that came from an override file.
const OVERRIDE_RULE: &str = "override";

#[derive(Debug)]
pub enum ApiError {
    NotFound(String),
    BadRequest(String),
    Unavailable(String),
    Template { template: String, error: String },
    Internal(String),
}

impl ApiError {}

impl From<RenderError> for ApiError {
    fn from(e: RenderError) -> ApiError {
        ApiError::Template {
            template: e.template,
            error: format!("{:#}", e.error),
        }
    }
}

pub enum SoapOutcome {
    Response(String),
    NoRule(String),
    /// A rule answered with a SOAP fault: the fault string.
    Fault(String),
}

/// A cloud metadata request as fakehost forwards it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MetadataRequest {
    pub method: String,
    /// The path below 169.254.169.254, with its leading `/`.
    pub path: String,
    /// The raw query string, empty without one.
    pub query: String,
    /// Header names in lowercase.
    pub headers: BTreeMap<String, String>,
}

pub enum MetadataOutcome {
    Answer { content_type: String, body: String },
    NotFound(String),
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct ResetRequest {
    pub scenario: Option<PathBuf>,
    pub salt: Option<String>,
    /// `salted` replaces the pinned identities of an imported scenario with those of the
    /// salt. The default keeps them.
    #[serde(default)]
    pub identities: Option<Identities>,
}

/// The body of `POST /api/v1/collect` (agent v3.2.0 internal/discovery/collector/client.go).
#[derive(Debug, serde::Deserialize)]
pub struct CollectRequest {
    pub agent_id: String,
    pub discovery_type: String,
    pub payload: Value,
}

#[derive(Debug, Default)]
pub struct CallFilter {
    pub after: Option<u64>,
    pub host: Option<String>,
    pub kind: Option<String>,
    pub unmatched: Option<bool>,
}

/// A ring buffer of the most recent calls, with increasing sequence numbers.
pub struct CallLog {
    capacity: usize,
    next_seq: u64,
    records: VecDeque<CallRecord>,
}

impl CallLog {
    pub fn new(capacity: usize) -> CallLog {
        CallLog {
            capacity,
            next_seq: 1,
            records: VecDeque::new(),
        }
    }

    pub fn push(
        &mut self,
        host: &str,
        kind: CallKind,
        summary: String,
        rule: Option<String>,
        exit_code: Option<i32>,
    ) {
        if self.records.len() == self.capacity {
            self.records.pop_front();
        }
        let at = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        self.records.push_back(CallRecord {
            seq: self.next_seq,
            at,
            host: host.to_string(),
            kind,
            summary,
            rule,
            exit_code,
        });
        self.next_seq += 1;
    }

    pub fn query(&self, filter: &CallFilter) -> Vec<CallRecord> {
        self.records
            .iter()
            .filter(|r| filter.after.is_none_or(|after| r.seq > after))
            .filter(|r| filter.host.as_ref().is_none_or(|h| &r.host == h))
            .filter(|r| {
                filter.kind.as_ref().is_none_or(|k| {
                    let name = match r.kind {
                        CallKind::Exec => "exec",
                        CallKind::Soap => "soap",
                        CallKind::Effect => "effect",
                    };
                    k.eq_ignore_ascii_case(name)
                })
            })
            .filter(|r| filter.unmatched.is_none_or(|u| r.rule.is_none() == u))
            .cloned()
            .collect()
    }
}

struct Live {
    scenario: Scenario,
    renderer: Renderer,
    model: Value,
    counters: BTreeMap<String, u64>,
    salt: String,
    generation: u64,
    /// The newest identity generation. A host takes it when a reset changes what its agent
    /// starts with, and a host without an entry in `identities` has it.
    identity_generation: u64,
    /// The identity generation of each host and what its agent starts with since then.
    identities: BTreeMap<String, HostIdentity>,
    settings: Option<AgentSettings>,
    /// The call log has its own lock, so an exec that changes nothing else logs its call
    /// under the read lock of the state.
    calls: Mutex<CallLog>,
    /// The resets so far. An exec rendered before a reset applies nothing after it.
    resets: u64,
    /// The last payload per host (or unknown agent ID) and discovery type.
    collected: BTreeMap<(String, String), CollectedPayload>,
    changed: watch::Sender<u64>,
    /// The deferred effects that wait. Their time counts from `started`.
    pending: Pending,
    started: Instant,
    /// The latest deferred effects that did not apply, at most `EFFECT_FAILURES_KEPT`.
    effect_failures: VecDeque<EffectFailure>,
    /// The files that hosts polled at the current generation. A files poll holds the read
    /// lock of the state, so the cache has its own lock, like the call log.
    files_cache: Mutex<FilesCache>,
    /// The model as a template value. The first render of a generation converts it, and the
    /// renders after it use it. `bump` drops it: every change of the model calls `bump`.
    converted_model: OnceLock<ConvertedModel>,
}

/// The rendered files of each host at one generation. Each host polls its files again at
/// the end of each long poll, also when nothing changed, and the files of a large model
/// take long to render.
#[derive(Default)]
struct FilesCache {
    generation: u64,
    hosts: BTreeMap<String, Vec<RenderedFile>>,
}

/// What the agent of a host reads only when it starts: its agent ID (`--force-agent-id`, or
/// the ID of /etc/machine-id, agent v3.2.0 `cmd/config.go`) and the launch settings that
/// fakehost turns into its arguments and environment.
#[derive(Debug, Clone, PartialEq)]
struct Launch {
    agent_id: String,
    agent: AgentLaunch,
}

/// The identity generation that the controller serves to a host, and the launch it stands for.
#[derive(Debug, Clone)]
struct HostIdentity {
    generation: u64,
    launch: Launch,
}

/// How long one exec waited for the lock of the state, and how long it held it.
#[derive(Debug, Default)]
struct ExecTiming {
    waited: Duration,
    held: Duration,
}

impl ExecTiming {
    /// Adds one hold of the lock, asked for at `asked`, got at `got` and released now.
    fn add(&mut self, asked: Instant, got: Instant) {
        self.waited += got.saturating_duration_since(asked);
        self.held += got.elapsed();
    }
}

/// What the read phase of an exec found.
#[derive(Debug)]
enum Rendered {
    /// The answer, with its call logged. The rest of the state stays as it is.
    Answered(Result<ExecResponse, ApiError>),
    /// The answer of a rule whose call changes the state: the bookkeeping takes the write
    /// lock.
    Bookkeeping(Box<Finish>),
}

/// The answer that the read phase rendered, and what the bookkeeping needs.
#[derive(Debug)]
struct Finish {
    rule: CommandRule,
    request: ExecRequest,
    summary: String,
    response: ExecResponse,
    /// `Live::resets` when it rendered.
    resets: u64,
}

/// How many failed deferred effects `GET /v1/state` keeps. The call log has them all, until
/// its own capacity.
const EFFECT_FAILURES_KEPT: usize = 50;

/// One exec that takes longer than this, lock waits included, logs a warning.
const SLOW_EXEC: Duration = Duration::from_secs(1);

/// The shared controller. One lock guards the live state. An exec matches and renders under
/// the read lock, so the execs of the hosts run in parallel. The effects of one request apply
/// as a unit under the write lock before its response is returned.
pub struct Controller {
    live: RwLock<Live>,
    changed: watch::Sender<u64>,
    templates: PathBuf,
    scenarios_root: PathBuf,
    long_poll: Duration,
    subnet: Option<Subnet>,
    /// The last `after` each host sent on the files long poll, by host name.
    synced: Mutex<BTreeMap<String, u64>>,
    /// Wakes `run_timers` when a deferred effect may have changed the next due time.
    timers: Notify,
}

fn load(
    scenario_dir: &Path,
    templates: &Path,
    salt: Option<&str>,
    subnet: Option<Subnet>,
    identities: Identities,
) -> Result<(Scenario, Renderer, String)> {
    let mut scenario = Scenario::load(scenario_dir, templates, salt)?;
    // An imported scenario (with ids.yaml) pins the fixture identities.
    if identities == Identities::Salted && scenario_dir.join("ids.yaml").is_file() {
        let salt = salt.unwrap_or(&scenario.name).to_string();
        identity::salt_pinned_identities(&mut scenario.model, &salt);
    }
    for rule in &scenario.rules.metadata {
        regex::Regex::new(&rule.path).with_context(|| {
            format!("metadata rule {}: bad path regex {:?}", rule.id, rule.path)
        })?;
    }
    if let Some(subnet) = subnet {
        relocate_host_ips(&mut scenario.model, subnet)?;
    }
    let renderer = Renderer::new(templates, scenario_dir)?;
    let salt = salt.unwrap_or(&scenario.name).to_string();
    Ok((scenario, renderer, salt))
}

/// The model of `scenario_dir` as a controller in `subnet` holds it after a reset with
/// `salt`: the base model that `barbecue photofinish` gives the regions of an entry back.
pub fn reset_model(
    scenario_dir: &Path,
    templates: &Path,
    salt: Option<&str>,
    subnet: Option<Subnet>,
) -> Result<Value> {
    Ok(
        load(scenario_dir, templates, salt, subnet, Identities::Fixed)?
            .0
            .model,
    )
}

/// Moves `hosts[].ip` into the subnet of the stack, as `barbecue up` does for the containers.
/// Other addresses of the model (`network.addresses`, a cluster IP) stay as they are.
fn relocate_host_ips(model: &mut Value, subnet: Subnet) -> Result<()> {
    let hosts = model.get_mut("hosts").and_then(Value::as_array_mut);
    for host in hosts.into_iter().flatten() {
        let Some(ip) = host.get("ip").and_then(Value::as_str) else {
            continue;
        };
        let ip: std::net::Ipv4Addr = ip
            .parse()
            .with_context(|| format!("host ip {ip:?} is not an IPv4 address"))?;
        host["ip"] = Value::from(subnet.relocate(ip).to_string());
    }
    Ok(())
}

impl Controller {
    pub fn load(
        scenario_dir: &Path,
        templates: &Path,
        salt: Option<&str>,
        scenarios_root: Option<&Path>,
        long_poll: Duration,
    ) -> Result<Controller> {
        Controller::load_in_subnet(
            scenario_dir,
            templates,
            salt,
            scenarios_root,
            long_poll,
            None,
        )
    }

    /// Like `load`, and moves the host IPs of the model into `subnet` at load and at reset.
    pub fn load_in_subnet(
        scenario_dir: &Path,
        templates: &Path,
        salt: Option<&str>,
        scenarios_root: Option<&Path>,
        long_poll: Duration,
        subnet: Option<Subnet>,
    ) -> Result<Controller> {
        let scenarios_root = match scenarios_root {
            Some(root) => root.canonicalize(),
            None => scenario_dir.canonicalize().and_then(|dir| {
                dir.parent()
                    .map(Path::to_path_buf)
                    .ok_or_else(|| std::io::Error::other("the scenario has no parent folder"))
            }),
        }
        .context("resolving the scenarios root")?;
        let (scenario, renderer, salt) =
            load(scenario_dir, templates, salt, subnet, Identities::Fixed)?;
        let (changed, _) = watch::channel(1);
        let mut live = Live {
            model: scenario.model.clone(),
            scenario,
            renderer,
            counters: BTreeMap::new(),
            salt,
            generation: 1,
            identity_generation: 1,
            identities: BTreeMap::new(),
            settings: None,
            calls: Mutex::new(CallLog::new(CALL_LOG_CAPACITY)),
            resets: 0,
            collected: BTreeMap::new(),
            changed: changed.clone(),
            pending: Pending::default(),
            started: Instant::now(),
            effect_failures: VecDeque::new(),
            files_cache: Mutex::default(),
            converted_model: OnceLock::new(),
        };
        live.renew_identities(&BTreeMap::new());
        Ok(Controller {
            live: RwLock::new(live),
            changed,
            templates: templates.to_path_buf(),
            scenarios_root,
            long_poll,
            subnet,
            synced: Mutex::new(BTreeMap::new()),
            timers: Notify::new(),
        })
    }

    /// Applies the deferred effects that wait for time, when their time comes. Runs until the
    /// controller is dropped; `serve` and `run` start it.
    pub async fn run_timers(self: Arc<Self>) {
        loop {
            let next = {
                let live = self.live.read().await;
                live.pending
                    .next_due()
                    .and_then(|due| live.started.checked_add(due))
            };
            match next {
                Some(at) => tokio::select! {
                    () = tokio::time::sleep_until(at) => {}
                    () = self.timers.notified() => {}
                },
                None => self.timers.notified().await,
            }
            self.live.write().await.tick();
        }
    }

    pub async fn state(&self) -> StateView {
        self.live.read().await.view()
    }

    pub async fn action(&self, name: &str) -> Result<StateView, ApiError> {
        let mut live = self.live.write().await;
        let staged = live
            .scenario
            .action_staged(name, &live.model)
            .map_err(|e| ApiError::BadRequest(format!("action {name}: {e:#}")))?
            .ok_or_else(|| ApiError::NotFound(format!("no action named {name:?}")))?;
        live.apply_patches(&staged.now)
            .map_err(|e| ApiError::BadRequest(format!("action {name}: {e:#}")))?;
        let now = live.now();
        for (after, work) in staged.later {
            let source = format!("action {name}");
            let deferred = Deferred {
                source,
                host: None,
                after,
                work,
            };
            if let Err(refused) = live.pending.schedule(deferred, now) {
                live.record_failure(refused);
            }
        }
        self.timers.notify_one();
        Ok(live.view())
    }

    pub async fn patches(&self, patches: &[Patch]) -> Result<StateView, ApiError> {
        let mut live = self.live.write().await;
        live.apply_patches(patches)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        Ok(live.view())
    }

    /// Reloads the scenario. Without `scenario` the current folder and salt stay. With a
    /// new `scenario` and no `salt`, the salt defaults to the scenario name. `identities`
    /// says whether an imported scenario keeps its pinned identities (see `Identities`).
    pub async fn reset(&self, request: ResetRequest) -> Result<StateView, ApiError> {
        let mut live = self.live.write().await;
        let (dir, salt) = match request.scenario {
            Some(dir) => (self.resolve_scenario(&dir)?, request.salt),
            None => (
                live.scenario.dir.clone(),
                request.salt.or_else(|| Some(live.salt.clone())),
            ),
        };
        let identities = request.identities.unwrap_or_default();
        let (scenario, renderer, salt) = load(
            &dir,
            &self.templates,
            salt.as_deref(),
            self.subnet,
            identities,
        )
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        let before = live.launches();
        live.model = scenario.model.clone();
        live.scenario = scenario;
        live.renderer = renderer;
        live.salt = salt;
        live.counters.clear();
        live.pending.clear();
        live.effect_failures.clear();
        // The payloads show the model before the reset, some of them under old agent IDs.
        live.collected.clear();
        live.identity_generation += 1;
        live.resets += 1;
        live.renew_identities(&before);
        live.bump();
        Ok(live.view())
    }

    /// A scenario name or path must resolve to a folder inside the scenarios root.
    fn resolve_scenario(&self, requested: &Path) -> Result<PathBuf, ApiError> {
        let outside = || {
            ApiError::BadRequest(format!(
                "scenario {} is not inside {}",
                requested.display(),
                self.scenarios_root.display()
            ))
        };
        let dir = self
            .scenarios_root
            .join(requested)
            .canonicalize()
            .map_err(|e| ApiError::BadRequest(format!("scenario {}: {e}", requested.display())))?;
        if dir.starts_with(&self.scenarios_root) && dir != self.scenarios_root {
            Ok(dir)
        } else {
            Err(outside())
        }
    }

    pub async fn hosts(&self) -> Vec<HostInfo> {
        let mut hosts = self.live.read().await.hosts();
        for host in &mut hosts {
            host.synced_generation = self.synced_generation(&host.name);
        }
        hosts
    }

    pub async fn host(&self, name: &str) -> Result<HostInfo, ApiError> {
        let mut host = self.live.read().await.host_info(name)?;
        host.synced_generation = self.synced_generation(name);
        Ok(host)
    }

    fn synced_generation(&self, host: &str) -> Option<u64> {
        let synced = self
            .synced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        synced.get(host).copied()
    }

    /// A host sends the generation it has applied. `u64::MAX` is what it sends before it has
    /// applied any file, so it says nothing.
    fn record_synced(&self, host: &str, after: u64) {
        if after != u64::MAX {
            self.synced
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(host.to_string(), after);
        }
    }

    /// Answers at once when the generation is above `after`, else waits for a change.
    pub async fn files(&self, host: &str, after: u64) -> Result<HostFiles, ApiError> {
        let mut changes = self.changed.subscribe();
        let deadline = Instant::now() + self.long_poll;
        loop {
            {
                let live = self.live.read().await;
                live.host_object(host)?;
                self.record_synced(host, after);
                // A larger `after` means the controller restarted: answer at once too.
                if live.generation != after {
                    return live.files(host);
                }
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => {}
                _ => return self.live.read().await.files(host),
            }
        }
    }

    /// Answers a command. Matching and rendering take the read lock. Only the bookkeeping of
    /// a rule that changes the state (effects, counters, a deferred effect that counts the
    /// call) takes the write lock, see `Live::needs_bookkeeping`.
    pub async fn exec(&self, host: &str, request: ExecRequest) -> Result<ExecResponse, ApiError> {
        let started = Instant::now();
        let summary = request.argv.join(" ");
        let mut timing = ExecTiming::default();
        let answer = match self.render_exec(host, request, &mut timing).await {
            Rendered::Answered(answer) => answer,
            Rendered::Bookkeeping(finish) => self.finish_exec(host, *finish, &mut timing).await,
        };
        let took = started.elapsed();
        if took > SLOW_EXEC {
            tracing::warn!(
                "slow exec on {host}: {summary} took {took:.2?}, waited {:.2?} for the state lock, handled in {:.2?}",
                timing.waited,
                timing.held
            );
        }
        answer
    }

    /// The read phase of an exec.
    async fn render_exec(
        &self,
        host: &str,
        request: ExecRequest,
        timing: &mut ExecTiming,
    ) -> Rendered {
        let asked = Instant::now();
        let live = self.live.read().await;
        let got = Instant::now();
        let rendered = live.render_exec(host, request);
        drop(live);
        timing.add(asked, got);
        rendered
    }

    /// The bookkeeping of an exec. It wakes the timer loop only when it moved the moment the
    /// next deferred effect is due or expires.
    async fn finish_exec(
        &self,
        host: &str,
        finish: Finish,
        timing: &mut ExecTiming,
    ) -> Result<ExecResponse, ApiError> {
        let asked = Instant::now();
        let mut live = self.live.write().await;
        let got = Instant::now();
        let next_due = live.pending.next_due();
        let answer = live.finish_exec(host, finish);
        let moved = live.pending.next_due() != next_due;
        drop(live);
        timing.add(asked, got);
        if moved {
            self.timers.notify_one();
        }
        answer
    }

    pub async fn soap(
        &self,
        host: &str,
        instance: &str,
        xml: &str,
    ) -> Result<SoapOutcome, ApiError> {
        let outcome = self.live.write().await.soap(host, instance, xml);
        self.timers.notify_one();
        outcome
    }

    /// The generation of the model now.
    pub async fn generation(&self) -> u64 {
        self.live.read().await.generation
    }

    pub async fn agent_config(&self, host: &str) -> Result<String, ApiError> {
        let live = self.live.read().await;
        live.host_object(host)?;
        let settings = live
            .settings
            .as_ref()
            .ok_or_else(|| ApiError::Unavailable("the agent settings are not set yet".into()))?;
        let mut config = BTreeMap::from([
            ("server-url", settings.server_url.clone()),
            ("api-key", settings.api_key.clone()),
            ("facts-service-url", settings.facts_service_url.clone()),
            ("log-level", settings.log_level.clone()),
        ]);
        // Every discovery as often as the agent allows, at most every 10 s: the model can
        // change at any time (agent::DISCOVERY_PERIODS).
        for discovery in agent::DISCOVERY_PERIODS {
            config.insert(
                discovery.config_key,
                format!("{}s", discovery.period.as_secs()),
            );
        }
        serde_yaml_ng::to_string(&config).map_err(|e| ApiError::Internal(e.to_string()))
    }

    pub async fn set_agent_settings(&self, settings: AgentSettings) {
        let mut live = self.live.write().await;
        live.settings = Some(settings);
        live.bump();
    }

    pub async fn calls(&self, filter: &CallFilter) -> Vec<CallRecord> {
        let live = self.live.read().await;
        let calls = live.calls.lock().unwrap_or_else(PoisonError::into_inner);
        calls.query(filter)
    }

    /// The extra addresses of a host, `network.addresses` in the model.
    pub async fn network(&self, host: &str) -> Result<HostNetwork, ApiError> {
        let live = self.live.read().await;
        let addresses = live
            .host_object(host)?
            .pointer("/network/addresses")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|a| a.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        Ok(HostNetwork {
            generation: live.generation,
            addresses,
        })
    }

    pub async fn metadata(
        &self,
        host: &str,
        request: &MetadataRequest,
    ) -> Result<MetadataOutcome, ApiError> {
        self.live.read().await.metadata(host, request)
    }

    /// True when `given` is the API key of the agent settings. Without settings, or with an
    /// empty key in them, no key is.
    pub async fn api_key_matches(&self, given: Option<&str>) -> bool {
        let live = self.live.read().await;
        match (&live.settings, given) {
            (Some(settings), Some(given)) if !settings.api_key.is_empty() => {
                constant_time_eq(given.as_bytes(), settings.api_key.as_bytes())
            }
            _ => false,
        }
    }

    /// Keeps the payload as the last one of its host and discovery type.
    pub async fn collect(&self, request: CollectRequest) {
        let mut live = self.live.write().await;
        let host = live.host_of_agent(&request.agent_id);
        let key = (
            host.clone().unwrap_or_else(|| request.agent_id.clone()),
            request.discovery_type.clone(),
        );
        let count = live.collected.get(&key).map_or(0, |c| c.count) + 1;
        let received_at = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        live.collected.insert(
            key,
            CollectedPayload {
                host,
                agent_id: request.agent_id,
                discovery_type: request.discovery_type,
                count,
                received_at,
                payload: request.payload,
            },
        );
    }

    pub async fn collected(&self) -> Vec<CollectedPayload> {
        self.live.read().await.collected.values().cloned().collect()
    }

    /// The last payload of a host (its name or, for an unknown agent, its agent ID).
    pub async fn collected_one(
        &self,
        host: &str,
        discovery_type: &str,
    ) -> Result<CollectedPayload, ApiError> {
        self.live
            .read()
            .await
            .collected
            .get(&(host.to_string(), discovery_type.to_string()))
            .cloned()
            .ok_or_else(|| {
                ApiError::NotFound(format!("no {discovery_type} payload from {host:?} yet"))
            })
    }
}

/// Compares in time that depends only on the longer length, not on the matching prefix.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

impl Live {
    fn bump(&mut self) {
        self.generation += 1;
        self.converted_model = OnceLock::new();
        self.changed.send_replace(self.generation);
    }

    fn view(&self) -> StateView {
        StateView {
            scenario: self.scenario.name.clone(),
            salt: self.salt.clone(),
            generation: self.generation,
            model: self.model.clone(),
            pending: self.pending.view(self.now()),
            effect_failures: self.effect_failures.iter().cloned().collect(),
            imported: self.scenario.dir.join("ids.yaml").is_file(),
        }
    }

    /// The time of the deferred effects.
    fn now(&self) -> Duration {
        Instant::now().saturating_duration_since(self.started)
    }

    /// Applies the deferred effects whose time has come.
    fn tick(&mut self) {
        let now = self.now();
        let world = World {
            rules: &self.scenario.rules,
            renderer: &self.renderer,
            library: &self.scenario.library,
            model: &self.model,
            converted_model: None,
            counters: &self.counters,
        };
        let applied = deferred::tick(&mut self.pending, &world, now);
        self.take(applied);
    }

    /// Keeps the model of applied effects and records the deferred effects that did not
    /// apply: in the log, in the call log (as unmatched) and in `GET /v1/state`.
    fn take(&mut self, applied: Applied) {
        for failure in applied.errors {
            self.record_failure(failure);
        }
        if let Some(model) = applied.model {
            self.model = model;
            self.bump();
        }
    }

    /// Adds a record to the call log. The read lock of the state is enough.
    fn log_call(
        &self,
        host: &str,
        kind: CallKind,
        summary: String,
        rule: Option<String>,
        exit_code: Option<i32>,
    ) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(host, kind, summary, rule, exit_code);
    }

    fn record_failure(&mut self, failure: Failure) {
        tracing::warn!("{failure}");
        let host = failure.host.clone().unwrap_or_default();
        self.log_call(&host, CallKind::Effect, failure.to_string(), None, None);
        if self.effect_failures.len() == EFFECT_FAILURES_KEPT {
            self.effect_failures.pop_front();
        }
        self.effect_failures.push_back(EffectFailure {
            at: OffsetDateTime::now_utc()
                .format(&Rfc3339)
                .unwrap_or_default(),
            source: failure.source,
            host: failure.host,
            error: failure.error,
        });
    }

    /// Applies all patches or none.
    fn apply_patches(&mut self, patches: &[Patch]) -> Result<()> {
        let mut model = self.model.clone();
        for p in patches {
            patch::apply(&mut model, p)?;
        }
        self.model = model;
        self.bump();
        Ok(())
    }

    /// The model host with this agent ID: its forced ID, or the ID of its machine ID.
    fn host_of_agent(&self, agent: &str) -> Option<String> {
        self.hosts()
            .into_iter()
            .find(|h| h.agent_id == agent)
            .map(|h| h.name)
    }

    fn host_object(&self, name: &str) -> Result<&Value, ApiError> {
        self.model
            .get("hosts")
            .and_then(Value::as_array)
            .and_then(|hosts| {
                hosts
                    .iter()
                    .find(|h| h.get("name").and_then(Value::as_str) == Some(name))
            })
            .ok_or_else(|| ApiError::NotFound(format!("no host named {name:?}")))
    }

    /// The model's host object plus its `agent_id`, as templates see it.
    fn host_context(&self, name: &str) -> Result<Value, ApiError> {
        let mut host = self.host_object(name)?.clone();
        host["agent_id"] = Value::from(agent::agent_id_of(&host));
        Ok(host)
    }

    fn host_info(&self, name: &str) -> Result<HostInfo, ApiError> {
        let host = self.host_context(name)?;
        let text = |key: &str| {
            host.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Ok(HostInfo {
            name: text("name"),
            ip: text("ip"),
            machine_id: text("machine_id"),
            agent_id: text("agent_id"),
            sap_instances: host
                .get("sap_instances")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|i| i.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            synced_generation: None,
            agent: agent::launch_of(&host),
        })
    }

    /// What the agent of each host of the model starts with, by host name.
    fn launches(&self) -> BTreeMap<String, Launch> {
        self.hosts()
            .into_iter()
            .map(|h| {
                let launch = Launch {
                    agent_id: h.agent_id,
                    agent: h.agent,
                };
                (h.name, launch)
            })
            .collect()
    }

    /// Gives the newest identity generation to every host whose agent may run with another
    /// launch than the model has now, so fakehost restarts that agent and no other. The agent
    /// runs with the launch of the last identity generation of its host. A patch changes the
    /// launch in the model and restarts nothing, but fakehost reads the patched launch when its
    /// container starts again: `before`, the launches before the reset, covers that. A host
    /// keeps its identity generation only when both are the launch now. A host that is new to
    /// the model takes the newest one, which no earlier host of that name had.
    fn renew_identities(&mut self, before: &BTreeMap<String, Launch>) {
        let newest = self.identity_generation;
        let identities = self
            .launches()
            .into_iter()
            .map(|(host, launch)| {
                let generation = match self.identities.get(&host) {
                    Some(known) if known.launch == launch && before.get(&host) == Some(&launch) => {
                        known.generation
                    }
                    _ => newest,
                };
                (host, HostIdentity { generation, launch })
            })
            .collect();
        self.identities = identities;
    }

    fn hosts(&self) -> Vec<HostInfo> {
        self.model
            .get("hosts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|h| h.get("name").and_then(Value::as_str))
            .filter_map(|name| self.host_info(name).ok())
            .collect()
    }

    fn world(&self) -> World<'_> {
        World {
            rules: &self.scenario.rules,
            renderer: &self.renderer,
            library: &self.scenario.library,
            model: &self.model,
            converted_model: Some(
                self.converted_model
                    .get_or_init(|| ConvertedModel::new(&self.model)),
            ),
            counters: &self.counters,
        }
    }

    fn files(&self, host: &str) -> Result<HostFiles, ApiError> {
        let agent_running = self
            .host_object(host)?
            .pointer("/agent/running")
            .and_then(Value::as_bool)
            != Some(false);
        let files = self.rendered_files(host)?;
        let identity_generation = self
            .identities
            .get(host)
            .map_or(self.identity_generation, |i| i.generation);
        Ok(HostFiles {
            generation: self.generation,
            identity_generation,
            files,
            agent_running,
        })
    }

    /// The files of a host, rendered once per generation. They read the model, the rules and
    /// the templates, and each of those changes only with a new generation. The counters
    /// change without one, so file templates must not read them (see `World::files`). The
    /// caller holds the read lock, so the generation stays the same until the files are in
    /// the cache.
    fn rendered_files(&self, host: &str) -> Result<Vec<RenderedFile>, ApiError> {
        let cache = || {
            self.files_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        {
            let cache = cache();
            if cache.generation == self.generation
                && let Some(files) = cache.hosts.get(host)
            {
                return Ok(files.clone());
            }
        }
        let files = self.world().files(host).map_err(ApiError::from)?;
        let mut cache = cache();
        if cache.generation != self.generation {
            *cache = FilesCache {
                generation: self.generation,
                hosts: BTreeMap::new(),
            };
        }
        cache.hosts.insert(host.to_string(), files.clone());
        Ok(files)
    }

    /// Matches and renders an exec under the read lock. A call that changes nothing else is
    /// logged and answered here.
    fn render_exec(&self, host: &str, request: ExecRequest) -> Rendered {
        let log = |summary, rule, exit_code| {
            self.log_call(host, CallKind::Exec, summary, rule, exit_code);
        };
        if let Err(error) = self.host_object(host) {
            return Rendered::Answered(Err(error));
        }
        let Some(program) = request.argv.first() else {
            return Rendered::Answered(Err(ApiError::BadRequest("argv is empty".into())));
        };
        let summary = request.argv.join(" ");
        let command = Path::new(program)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(program)
            .to_string();

        if let Some(stdout) = read_override(&self.scenario.dir, host, &command, &request.argv[1..])
        {
            log(summary, Some(OVERRIDE_RULE.into()), Some(0));
            return Rendered::Answered(Ok(ExecResponse {
                stdout,
                stderr: String::new(),
                exit_code: 0,
                rule: Some(OVERRIDE_RULE.into()),
            }));
        }

        let found = self
            .world()
            .find_command(
                host,
                &request.argv,
                request.user.as_deref(),
                request.stdin.as_deref(),
            )
            .map(|rule| rule.cloned());
        let rule = match found {
            Ok(rule) => rule,
            Err(error) => {
                log(summary, None, None);
                return Rendered::Answered(Err(ApiError::from(error)));
            }
        };
        let Some(rule) = rule else {
            log(summary.clone(), None, Some(127));
            return Rendered::Answered(Ok(ExecResponse {
                stdout: String::new(),
                stderr: format!("barbecue: no rule for {summary}"),
                exit_code: 127,
                rule: None,
            }));
        };

        let outcome = self
            .run_command_rule(&rule, host, &request)
            .and_then(|stdout| Ok((stdout, self.rule_exit_code(&rule, host, &request)?)));
        let (stdout, exit_code) = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                log(summary, Some(rule.id), None);
                return Rendered::Answered(Err(error));
            }
        };
        let response = ExecResponse {
            stdout,
            stderr: rule.stderr.clone().unwrap_or_default(),
            exit_code,
            rule: Some(rule.id.clone()),
        };
        if self.needs_bookkeeping(host, &rule) {
            return Rendered::Bookkeeping(Box::new(Finish {
                rule,
                request,
                summary,
                response,
                resets: self.resets,
            }));
        }
        log(summary, Some(rule.id), Some(exit_code));
        Rendered::Answered(Ok(response))
    }

    /// True when a call of `rule` on `host` changes the state: the rule has effects or
    /// counters, or a deferred effect waits for calls of the rule on that host (what
    /// `Pending::count_call` counts). Without that, the call leaves the state as it is: an
    /// expiry that it would notice is the timer's work too.
    fn needs_bookkeeping(&self, host: &str, rule: &CommandRule) -> bool {
        if !rule.effects.is_empty() || !rule.counters.is_empty() {
            return true;
        }
        !self.pending.is_empty()
            && self.pending.view(self.now()).iter().any(|waiting| {
                matches!(&waiting.after, After::Calls { rule: r, .. } if *r == rule.id)
                    && waiting.host.as_deref().is_none_or(|h| h == host)
            })
    }

    /// The bookkeeping of a rendered exec under the write lock: its effects apply on the
    /// model of now, then its call is logged.
    fn finish_exec(&mut self, host: &str, finish: Finish) -> Result<ExecResponse, ApiError> {
        let Finish {
            rule,
            request,
            summary,
            response,
            resets,
        } = finish;
        // After a reset the call came before it, and the reset undid what it did.
        if resets == self.resets {
            let call = Call::Exec {
                argv: &request.argv,
                user: request.user.as_deref(),
                stdin: request.stdin.as_deref(),
            };
            if let Err(error) = self.finish(host, &rule.id, &call, &rule.effects, &rule.counters) {
                self.log_call(host, CallKind::Exec, summary, Some(rule.id), None);
                return Err(error);
            }
        }
        let exit_code = Some(response.exit_code);
        self.log_call(host, CallKind::Exec, summary, Some(rule.id), exit_code);
        Ok(response)
    }

    fn run_command_rule(
        &self,
        rule: &barbecue_core::model::CommandRule,
        host: &str,
        request: &ExecRequest,
    ) -> Result<String, ApiError> {
        self.world()
            .command(
                rule,
                host,
                &request.argv,
                request.user.as_deref(),
                request.stdin.as_deref(),
            )
            .map_err(ApiError::from)
    }

    fn rule_exit_code(
        &self,
        rule: &barbecue_core::model::CommandRule,
        host: &str,
        request: &ExecRequest,
    ) -> Result<i32, ApiError> {
        self.world()
            .exit_code(
                rule,
                host,
                &request.argv,
                request.user.as_deref(),
                request.stdin.as_deref(),
            )
            .map_err(ApiError::from)
    }

    /// Applies the effects of the rule that answered as a unit and defers the ones with
    /// `after`, counts the call for the deferred effects that wait for it, then increments
    /// the counters of the rule.
    fn finish(
        &mut self,
        host: &str,
        rule: &str,
        call: &Call,
        effects: &[Effect],
        counters: &[String],
    ) -> Result<(), ApiError> {
        let now = self.now();
        let world = World {
            rules: &self.scenario.rules,
            renderer: &self.renderer,
            library: &self.scenario.library,
            model: &self.model,
            converted_model: None,
            counters: &self.counters,
        };
        let applied =
            deferred::after_call(&mut self.pending, &world, host, rule, call, effects, now)
                .map_err(|e| ApiError::Internal(format!("applying an effect: {e:#}")))?;
        for name in counters {
            *self.counters.entry(name.clone()).or_insert(0) += 1;
        }
        // Counters alone do not change the generation, so polling commands do not wake
        // the file long-polls.
        self.take(applied);
        Ok(())
    }

    fn soap(&mut self, host: &str, instance: &str, xml: &str) -> Result<SoapOutcome, ApiError> {
        self.host_object(host)?;
        let (operation, request) =
            soap::request(xml).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        let summary = format!("{instance} {operation}");
        let found = self
            .world()
            .find_soap_request(host, instance, &operation, &request)
            .map(|rule| rule.cloned());
        let rule = match found {
            Ok(rule) => rule,
            Err(error) => {
                self.log_call(host, CallKind::Soap, summary, None, None);
                return Err(ApiError::from(error));
            }
        };
        let Some(rule) = rule else {
            self.log_call(host, CallKind::Soap, summary, None, None);
            return Ok(SoapOutcome::NoRule(operation));
        };
        if rule.fault.is_some() {
            let fault = self
                .world()
                .soap_fault(&rule, host, instance, &operation)
                .map(Option::unwrap_or_default);
            let text = match fault {
                Ok(text) => text,
                Err(e) => {
                    self.log_call(host, CallKind::Soap, summary, Some(rule.id), None);
                    return Err(ApiError::from(e));
                }
            };
            let call = Call::Soap {
                instance,
                operation: &operation,
                request: &request,
            };
            self.finish(host, &rule.id, &call, &rule.effects, &[])?;
            self.log_call(host, CallKind::Soap, summary, Some(rule.id), None);
            return Ok(SoapOutcome::Fault(text));
        }
        let rendered = self
            .world()
            .soap_request(&rule, host, instance, &operation, &request);
        let element = match rendered {
            Ok(element) => element,
            Err(e) => {
                self.log_call(host, CallKind::Soap, summary, Some(rule.id), None);
                return Err(ApiError::from(e));
            }
        };
        let call = Call::Soap {
            instance,
            operation: &operation,
            request: &request,
        };
        self.finish(host, &rule.id, &call, &rule.effects, &[])?;
        self.log_call(host, CallKind::Soap, summary, Some(rule.id), None);
        Ok(SoapOutcome::Response(soap::envelope(&element)))
    }
}

/// The method, the path regex and the headers of the rule match. An invalid regex never
/// matches; the controller rejects one at load.
fn metadata_rule_matches(rule: &MetadataRule, request: &MetadataRequest) -> bool {
    rule.method.eq_ignore_ascii_case(&request.method)
        && regex::Regex::new(&rule.path).is_ok_and(|re| re.is_match(&request.path))
        && rule.headers.iter().all(|(name, value)| {
            request
                .headers
                .get(&name.to_ascii_lowercase())
                .is_some_and(|given| given.eq_ignore_ascii_case(value))
        })
}

impl Live {
    /// Answers from the model through the first metadata rule that matches.
    fn metadata(&self, host: &str, request: &MetadataRequest) -> Result<MetadataOutcome, ApiError> {
        self.host_object(host)?;
        let what = format!("{} {}", request.method, request.path);
        let Some(rule) = self
            .scenario
            .rules
            .metadata
            .iter()
            .find(|r| metadata_rule_matches(r, request))
        else {
            return Ok(MetadataOutcome::NotFound(format!(
                "barbecue: no metadata rule for {what}"
            )));
        };
        let host_value = self
            .world()
            .host(host)
            .ok_or_else(|| ApiError::NotFound(format!("no host named {host:?}")))?;
        let extra = serde_json::to_value(request).map_err(|e| ApiError::Internal(e.to_string()))?;
        let ctx = RenderContext {
            model: &self.model,
            converted_model: None,
            host: &host_value,
            args: &[],
            counters: &self.counters,
            extra,
        };
        let fail = |part: &str, error: anyhow::Error| ApiError::Template {
            template: format!("{}:{part}", rule.id),
            error: format!("{error:#}"),
        };
        if let Some(when) = &rule.when {
            let on = self
                .renderer
                .eval_when(when, &ctx)
                .map_err(|e| fail("when", e))?;
            if !on {
                return Ok(MetadataOutcome::NotFound(format!(
                    "barbecue: no metadata for {what} on {host}"
                )));
            }
        }
        let body = match (&rule.template, &rule.body) {
            (Some(template), _) => self
                .renderer
                .render(template, &ctx)
                .map_err(|e| fail(template, e))?,
            (None, Some(body)) => self
                .renderer
                .render_str(body, &ctx)
                .map_err(|e| fail("body", e))?,
            (None, None) => String::new(),
        };
        Ok(MetadataOutcome::Answer {
            content_type: rule.content_type.clone(),
            body,
        })
    }
}

/// A path component that is safe to join: not empty, not `.` or `..`, no separators or NUL.
fn safe_component(part: &str) -> bool {
    !part.is_empty() && part != "." && part != ".." && !part.contains(['/', '\\', '\0'])
}

/// The content of the override file for a call, if one exists inside `overrides/`.
/// The caller has checked that `host` is a model host.
fn read_override(
    scenario_dir: &Path,
    host: &str,
    command: &str,
    args: &[String],
) -> Option<String> {
    let name = args.join("_").replace('/', "%");
    if ![host, command, name.as_str()]
        .into_iter()
        .all(safe_component)
    {
        return None;
    }
    let root = scenario_dir.join("overrides").canonicalize().ok()?;
    let file = override_path(scenario_dir, host, command, args)
        .canonicalize()
        .ok()?;
    if !file.starts_with(&root) || !file.is_file() {
        return None;
    }
    std::fs::read_to_string(file).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn the_call_log_keeps_the_newest_records() {
        let mut log = CallLog::new(3);
        for i in 0..5 {
            log.push("h", CallKind::Exec, format!("c{i}"), None, Some(0));
        }
        let all = log.query(&CallFilter::default());
        assert_eq!(all.iter().map(|r| r.seq).collect::<Vec<_>>(), [3, 4, 5]);
        assert_eq!(all[0].summary, "c2");
    }

    const SCENARIO: &str = "
name: busy
hosts:
  - name: node01
    flag: before
";

    /// `status` has no effects and no counters. `copy` copies the flag of the host, as the
    /// model has it when the effect applies. `later` sets the flag 10 s after the call.
    const RULES: &str = r#"
commands:
  - id: later
    command: later
    stdout: ""
    effects:
      - set: { path: "hosts[name=node01].flag", value: later }
        after: { seconds: 10 }
  - id: status
    command: status
    stdout: "ok\n"
  - id: copy
    command: copy
    stdout: "copied\n"
    effects:
      - use: copy-flag
        with: { value: "{{ host.flag }}" }
"#;

    const LIBRARY: &str = r#"
copy-flag:
  - set: { path: "hosts[name=node01].copied", value: "{{ params.value }}" }
"#;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn controller(dir: &TempDir) -> Arc<Controller> {
        let scenario = dir.path().join("scenarios/busy");
        let templates = dir.path().join("templates");
        write(&scenario.join("scenario.yaml"), SCENARIO);
        write(&templates.join("rules/test.yaml"), RULES);
        write(&templates.join("actions/library/test.yaml"), LIBRARY);
        let long_poll = Duration::from_secs(25);
        Arc::new(Controller::load(&scenario, &templates, None, None, long_poll).unwrap())
    }

    fn request(argv: &[&str]) -> ExecRequest {
        ExecRequest {
            argv: argv.iter().map(ToString::to_string).collect(),
            user: None,
            stdin: None,
        }
    }

    /// A tokio write lock waits for every read guard. An exec that answers while a read guard
    /// is held (as by an exec of another host that renders) never asked for the write lock.
    /// The clock is paused, so the timeout passes at once when the exec waits.
    #[tokio::test(start_paused = true)]
    async fn exec_of_a_rule_without_effects_does_not_wait_for_a_held_read_lock() {
        let dir = TempDir::new().unwrap();
        let c = controller(&dir);
        let reader = c.live.read().await;
        let answered = tokio::time::timeout(
            Duration::from_secs(5),
            c.exec("node01", request(&["status"])),
        )
        .await;
        drop(reader);
        let response = answered
            .expect("the exec waited for the read guard")
            .unwrap();
        assert_eq!(response.stdout, "ok\n");
    }

    fn node01(model: &Value) -> &Value {
        &model["hosts"][0]
    }

    /// The answer of `copy` in the read phase, before its bookkeeping.
    async fn render_copy(c: &Controller) -> Finish {
        match c
            .render_exec("node01", request(&["copy"]), &mut ExecTiming::default())
            .await
        {
            Rendered::Bookkeeping(finish) => *finish,
            Rendered::Answered(answer) => panic!("copy has effects, but answered {answer:?}"),
        }
    }

    #[tokio::test]
    async fn exec_with_effects_still_applies_them_on_the_current_model() {
        let dir = TempDir::new().unwrap();
        let c = controller(&dir);
        let finish = render_copy(&c).await;
        let patch = Patch::Set {
            path: "hosts[name=node01].flag".into(),
            value: Value::from("after"),
        };
        c.patches(&[patch]).await.unwrap();
        let response = c
            .finish_exec("node01", finish, &mut ExecTiming::default())
            .await
            .unwrap();
        assert_eq!(response.stdout, "copied\n");
        let model = c.state().await.model;
        assert_eq!(node01(&model)["flag"], "after", "the patch must stay");
        assert_eq!(
            node01(&model)["copied"],
            "after",
            "the effect must see the patch"
        );
    }

    /// The call came before the reset, so the reset undid its effects.
    #[tokio::test]
    async fn exec_rendered_before_a_reset_applies_no_effects_after_it() {
        let dir = TempDir::new().unwrap();
        let c = controller(&dir);
        let finish = render_copy(&c).await;
        let generation = c.reset(ResetRequest::default()).await.unwrap().generation;
        let response = c
            .finish_exec("node01", finish, &mut ExecTiming::default())
            .await
            .unwrap();
        assert_eq!(response.stdout, "copied\n");
        let state = c.state().await;
        assert_eq!(node01(&state.model).get("copied"), None);
        assert_eq!(state.generation, generation);
        let calls = c.calls(&CallFilter::default()).await;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].rule.as_deref(), Some("copy"));
        assert_eq!(calls[0].exit_code, Some(0));
    }

    #[tokio::test]
    async fn exec_does_not_wake_the_timer_loop_without_pending_changes() {
        let dir = TempDir::new().unwrap();
        let c = controller(&dir);
        c.exec("node01", request(&["status"])).await.unwrap();
        c.exec("node01", request(&["copy"])).await.unwrap();
        // `notify_one` without a waiter stores a permit that the next `notified` takes.
        let woken = tokio::time::timeout(Duration::ZERO, c.timers.notified()).await;
        assert!(woken.is_err(), "the execs woke the timer loop");
    }

    /// The timer loop waits without a due time when nothing is pending. The exec that defers
    /// an effect must wake it, or the effect never applies.
    #[tokio::test(start_paused = true)]
    async fn exec_that_defers_an_effect_wakes_the_waiting_timer_loop() {
        let dir = TempDir::new().unwrap();
        let c = controller(&dir);
        tokio::spawn(c.clone().run_timers());
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        c.exec("node01", request(&["later"])).await.unwrap();
        tokio::time::advance(Duration::from_secs(10)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(node01(&c.state().await.model)["flag"], "later");
    }

    /// `probe` counts its calls and leaves the generation as it is. `/etc/probes` shows the
    /// count. A file template must not read counters (see `World::files`): here the count
    /// only shows when the controller renders the files again. `show` answers with the flag
    /// of node01 as the model has it, and the count. `flip` changes the flag.
    const FILE_RULES: &str = r#"
commands:
  - id: probe
    command: probe
    stdout: ""
    counters: [probes]
  - id: show
    command: show
    template: show.j2
  - id: flip
    command: flip
    stdout: ""
    effects:
      - set: { path: "hosts[name=node01].flag", value: flipped }
files:
  - id: flag
    path: /etc/flag
    template: files/flag.j2
  - id: probes
    path: /etc/probes
    template: files/probes.j2
  - id: agent-id
    path: /etc/agent-id
    template: files/agent_id.j2
"#;

    fn files_controller(dir: &TempDir) -> Arc<Controller> {
        let templates = dir.path().join("templates");
        write(&templates.join("rules/files.yaml"), FILE_RULES);
        write(&templates.join("files/flag.j2"), "{{ host.flag }}\n");
        write(
            &templates.join("files/probes.j2"),
            "{{ counters.probes | default(0) }}\n",
        );
        write(
            &templates.join("files/agent_id.j2"),
            "{{ host.agent_id }}\n",
        );
        write(
            &templates.join("show.j2"),
            "{{ model.hosts[0].flag }} {{ counters.probes | default(0) }}\n",
        );
        controller(dir)
    }

    /// The text of the file at `path`.
    fn text(files: &HostFiles, path: &str) -> String {
        use base64::Engine as _;
        let file = files
            .files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("no {path} in {files:?}"));
        let content = base64::engine::general_purpose::STANDARD
            .decode(&file.content_b64)
            .unwrap();
        String::from_utf8(content).unwrap()
    }

    /// Each host polls its files again at the end of each long poll, also when nothing has
    /// changed. The files of a large model take long to render, so that poll answers with the
    /// files of the generation. `probe` changes a counter and not the generation, so only a
    /// new render shows it. The paused clock ends the long poll at once.
    #[tokio::test(start_paused = true)]
    async fn a_files_poll_without_a_change_does_not_render_the_files_again() {
        let dir = TempDir::new().unwrap();
        let c = files_controller(&dir);
        let first = c.files("node01", 0).await.unwrap();
        assert_eq!(text(&first, "/etc/probes"), "0\n");
        c.exec("node01", request(&["probe"])).await.unwrap();
        let again = c.files("node01", first.generation).await.unwrap();
        assert_eq!(again.generation, first.generation);
        assert_eq!(
            text(&again, "/etc/probes"),
            "0\n",
            "the poll rendered the files again"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn files_are_rendered_again_after_a_patch() {
        let dir = TempDir::new().unwrap();
        let c = files_controller(&dir);
        let first = c.files("node01", 0).await.unwrap();
        assert_eq!(text(&first, "/etc/flag"), "before\n");
        let patch = Patch::Set {
            path: "hosts[name=node01].flag".into(),
            value: Value::from("patched"),
        };
        c.patches(&[patch]).await.unwrap();
        let next = c.files("node01", first.generation).await.unwrap();
        assert!(next.generation > first.generation);
        assert_eq!(text(&next, "/etc/flag"), "patched\n");
    }

    /// A deferred effect changes the model from the timer loop, without a request. The paused
    /// clock moves to the effect, 10 s on, before the end of the long poll.
    #[tokio::test(start_paused = true)]
    async fn files_are_rendered_again_after_a_deferred_effect_applies() {
        let dir = TempDir::new().unwrap();
        let c = files_controller(&dir);
        tokio::spawn(c.clone().run_timers());
        let first = c.files("node01", 0).await.unwrap();
        c.exec("node01", request(&["later"])).await.unwrap();
        let next = c.files("node01", first.generation).await.unwrap();
        assert!(next.generation > first.generation);
        assert_eq!(text(&next, "/etc/flag"), "later\n");
    }

    /// A patch of the forced agent ID restarts no agent. The reset that takes it away again
    /// gives node01 a new identity generation, so fakehost restarts its agent.
    #[tokio::test(start_paused = true)]
    async fn files_after_a_reset_carry_the_new_identity_generation_and_the_reset_model() {
        let dir = TempDir::new().unwrap();
        let c = files_controller(&dir);
        let first = c.files("node01", 0).await.unwrap();
        let force = Patch::Merge {
            path: "hosts[name=node01]".into(),
            value: serde_json::json!({"agent": {"force_id": "forced"}}),
        };
        c.patches(&[force]).await.unwrap();
        let forced = c.files("node01", first.generation).await.unwrap();
        assert_eq!(text(&forced, "/etc/agent-id"), "forced\n");
        assert_eq!(forced.identity_generation, first.identity_generation);

        c.reset(ResetRequest::default()).await.unwrap();
        let reset = c.files("node01", forced.generation).await.unwrap();
        assert_eq!(reset.identity_generation, first.identity_generation + 1);
        assert_eq!(text(&reset, "/etc/agent-id"), text(&first, "/etc/agent-id"));
    }

    /// The answer of `show` on node01.
    async fn show(c: &Controller) -> String {
        c.exec("node01", request(&["show"])).await.unwrap().stdout
    }

    /// The controller converts the model once for each generation, not for each render. It
    /// never changes the model without a new generation. Here the test does, to show whether
    /// the exec converted the model again.
    #[tokio::test]
    async fn an_exec_reuses_the_converted_model_of_its_generation() {
        let dir = TempDir::new().unwrap();
        let c = files_controller(&dir);
        assert_eq!(show(&c).await, "before 0\n");
        c.live.write().await.model["hosts"][0]["flag"] = Value::from("unseen");
        assert_eq!(
            show(&c).await,
            "before 0\n",
            "the exec converted the model again"
        );
    }

    #[tokio::test]
    async fn an_exec_shows_a_patch_at_once() {
        let dir = TempDir::new().unwrap();
        let c = files_controller(&dir);
        assert_eq!(show(&c).await, "before 0\n");
        let patch = Patch::Set {
            path: "hosts[name=node01].flag".into(),
            value: Value::from("patched"),
        };
        c.patches(&[patch]).await.unwrap();
        assert_eq!(show(&c).await, "patched 0\n");
    }

    #[tokio::test]
    async fn an_exec_shows_the_effect_of_a_call_at_once() {
        let dir = TempDir::new().unwrap();
        let c = files_controller(&dir);
        assert_eq!(show(&c).await, "before 0\n");
        c.exec("node01", request(&["flip"])).await.unwrap();
        assert_eq!(show(&c).await, "flipped 0\n");
    }

    /// The timer loop applies the effect of `later` 10 s after the call. The files poll waits
    /// for that change, and the paused clock gets there at once.
    #[tokio::test(start_paused = true)]
    async fn an_exec_shows_a_deferred_effect_once_it_applies() {
        let dir = TempDir::new().unwrap();
        let c = files_controller(&dir);
        tokio::spawn(c.clone().run_timers());
        let generation = c.generation().await;
        assert_eq!(show(&c).await, "before 0\n");
        c.exec("node01", request(&["later"])).await.unwrap();
        c.files("node01", generation).await.unwrap();
        assert_eq!(show(&c).await, "later 0\n");
    }

    #[tokio::test]
    async fn an_exec_shows_the_model_of_a_reset() {
        let dir = TempDir::new().unwrap();
        let c = files_controller(&dir);
        let patch = Patch::Set {
            path: "hosts[name=node01].flag".into(),
            value: Value::from("patched"),
        };
        c.patches(&[patch]).await.unwrap();
        assert_eq!(show(&c).await, "patched 0\n");
        c.reset(ResetRequest::default()).await.unwrap();
        assert_eq!(show(&c).await, "before 0\n");
    }

    /// Counters change without a new generation, and command templates can read them.
    #[tokio::test]
    async fn an_exec_shows_the_counters_of_now_within_a_generation() {
        let dir = TempDir::new().unwrap();
        let c = files_controller(&dir);
        let generation = c.generation().await;
        assert_eq!(show(&c).await, "before 0\n");
        c.exec("node01", request(&["probe"])).await.unwrap();
        assert_eq!(show(&c).await, "before 1\n");
        c.exec("node01", request(&["probe"])).await.unwrap();
        assert_eq!(show(&c).await, "before 2\n");
        assert_eq!(c.generation().await, generation);
    }

    /// The log lines of the tracing events, as `barbecue controller` prints them.
    #[derive(Clone, Default)]
    struct Logs(Arc<Mutex<Vec<u8>>>);

    impl Logs {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    impl std::io::Write for Logs {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Logs {
        type Writer = Logs;

        fn make_writer(&'a self) -> Logs {
            self.clone()
        }
    }

    /// The paused clock moves 1.5 s while a writer holds the state, so the exec waits that
    /// long for its lock. The test runtime has one thread, so the subscriber sees the task.
    #[tokio::test(start_paused = true)]
    async fn slow_exec_logs_a_warning() {
        let logs = Logs::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(logs.clone())
            .with_ansi(false)
            .finish();
        let _default = tracing::subscriber::set_default(subscriber);
        let dir = TempDir::new().unwrap();
        let c = controller(&dir);
        c.exec("node01", request(&["status", "--fast"]))
            .await
            .unwrap();
        assert_eq!(logs.text(), "", "a quick exec logs nothing");

        let writer = c.live.write().await;
        let exec = tokio::spawn({
            let c = c.clone();
            async move { c.exec("node01", request(&["status", "--slow"])).await }
        });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(1500)).await;
        drop(writer);
        exec.await.unwrap().unwrap();

        let text = logs.text();
        let line = text
            .lines()
            .find(|l| l.contains("slow exec"))
            .unwrap_or_else(|| panic!("no warning in {text:?}"));
        assert!(line.contains("WARN"), "{line}");
        assert!(line.contains("node01"), "{line}");
        assert!(line.contains("status --slow"), "{line}");
        assert!(line.contains("waited 1.5"), "{line}");
        assert!(line.contains("handled in "), "{line}");
    }
}
