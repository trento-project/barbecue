// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! What each step does. An assertion makes one attempt and answers `Ok` or why it does not
//! hold yet; the runner repeats the attempt until `within` runs out.

use super::model::{CallPattern, Fields, Matcher, Step, Target};
use crate::roundtrip;
use crate::stack::{CallQuery, ControllerClient, StatusError};
use crate::trento::env::{ensa_version, text};
use crate::trento::{Deregistration, OperationTarget, Trento};
use barbecue_core::api::{CallKind, CallRecord, HostInfo};
use barbecue_core::identity::{authkey, web_cluster_id};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Why a step did not pass.
#[derive(Debug)]
pub enum Fail {
    /// It may hold on the next attempt: Trento is still catching up.
    Retry(String),
    /// Trying again cannot help, for example a name that is not in the scenario.
    Fatal(String),
    /// Trento or the controller did not answer as expected. Retried like `Retry`, but at the
    /// deadline the spec is broken, not failed: the run cannot be trusted.
    Infra(String),
    /// The setup of the run is wrong, for example a fixture folder that the stack cannot
    /// match. Not retried, and the spec is broken.
    Broken(String),
}

impl Fail {
    pub fn message(&self) -> &str {
        match self {
            Fail::Retry(m) | Fail::Fatal(m) | Fail::Infra(m) | Fail::Broken(m) => m,
        }
    }
}

fn retry(message: impl Into<String>) -> Fail {
    Fail::Retry(message.into())
}

fn fatal(message: impl Into<String>) -> Fail {
    Fail::Fatal(message.into())
}

/// The names of one spec run, resolved to what Trento knows.
pub struct Scope {
    pub salt: String,
    pub hosts: Vec<HostInfo>,
    /// The controller's model after the reset.
    pub model: Value,
    /// Only calls after this number count. It starts after the reset and moves to the start
    /// of each `when` step, so a `then` sees what the event caused.
    call_baseline: Mutex<u64>,
    /// The id of the last execution of a cluster when `start_checks` ran (`None`: no execution
    /// yet), by cluster name. A newer execution is the one `start_checks` started.
    executions: Mutex<HashMap<String, Option<String>>>,
    /// The last operation requested on a target, by `cluster:<name>` or `host:<name>`.
    operations: Mutex<HashMap<String, String>>,
    /// The clusters on which a `select_checks` step succeeded, in order, without repeats.
    selected: Mutex<Vec<String>>,
}

impl Scope {
    pub fn new(salt: String, hosts: Vec<HostInfo>, model: Value, call_baseline: u64) -> Scope {
        Scope {
            salt,
            hosts,
            model,
            call_baseline: Mutex::new(call_baseline),
            executions: Mutex::new(HashMap::new()),
            operations: Mutex::new(HashMap::new()),
            selected: Mutex::new(Vec::new()),
        }
    }

    /// The agent ID of a model host: the ID Trento uses for the host.
    pub fn host_id(&self, name: &str) -> Result<&str, Fail> {
        self.hosts
            .iter()
            .find(|h| h.name == name)
            .map(|h| h.agent_id.as_str())
            .ok_or_else(|| {
                fatal(format!(
                    "host {name} is not in the scenario (hosts: {})",
                    self.hosts
                        .iter()
                        .map(|h| h.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })
    }

    pub fn host_ids(&self) -> Vec<&str> {
        self.hosts.iter().map(|h| h.agent_id.as_str()).collect()
    }

    /// The hosts whose agent runs after the reset. A host with `agent.running: false` (the
    /// paused hosts of demo) sends nothing until a step starts its agent.
    pub fn running_hosts(&self) -> Vec<&HostInfo> {
        let paused = barbecue_core::agent::paused_hosts(&self.model);
        self.hosts
            .iter()
            .filter(|h| !paused.contains(&h.name))
            .collect()
    }

    /// The cluster ID web stores. It derives from the authkey of the cluster with that name in
    /// `model.clusters` (pinned, or filled by the controller), or from the salt and the name
    /// when the model has no such cluster.
    pub fn cluster_id(&self, name: &str) -> String {
        let pinned = self
            .model
            .get("clusters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|c| c.get("name").and_then(Value::as_str) == Some(name))
            .and_then(|c| c.get("authkey_hex"))
            .and_then(Value::as_str)
            .and_then(decode_hex);
        match pinned {
            Some(key) => web_cluster_id(&key),
            None => web_cluster_id(&authkey(&self.salt, name)),
        }
    }

    /// The key that remembers the operation ID of a target.
    fn target_key(&self, target: &Target) -> Result<String, Fail> {
        Ok(match target {
            Target::Cluster(name) => format!("cluster:{name}"),
            Target::Host(name) => {
                self.host_id(name)?;
                format!("host:{name}")
            }
            Target::ClusterHost { cluster, host } => {
                self.host_id(host)?;
                format!("cluster:{cluster}/host:{host}")
            }
            Target::SapSystem(sid) => format!("sap_system:{sid}"),
            Target::SapInstance {
                sap_system,
                host,
                instance_number,
            } => {
                self.host_id(host)?;
                format!("sap_system:{sap_system}/host:{host}/instance:{instance_number}")
            }
            Target::Database(sid) => format!("database:{sid}"),
        })
    }

    pub fn call_baseline(&self) -> u64 {
        *self
            .call_baseline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn set_call_baseline(&self, seq: u64) {
        *self
            .call_baseline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = seq;
    }

    fn executions(&self) -> std::sync::MutexGuard<'_, HashMap<String, Option<String>>> {
        self.executions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn remember_selected(&self, cluster: &str) {
        let mut selected = self
            .selected
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !selected.iter().any(|c| c == cluster) {
            selected.push(cluster.to_string());
        }
    }

    fn selected(&self) -> Vec<String> {
        self.selected
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn operations(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

pub struct Env<'a> {
    pub controller: &'a ControllerClient,
    /// `None` on a collector stack, which has no Trento server.
    pub trento: Option<&'a Trento>,
    /// How long `act` and `patch` wait for the hosts to apply the new files, and how often
    /// they look.
    pub sync_timeout: Duration,
    pub sync_every: Duration,
    /// How long `select_checks` waits for web to store the selection, and how long
    /// `start_checks` retries web's "no checks selected" answer, and how often they look.
    pub checks_timeout: Duration,
    pub checks_every: Duration,
    /// How long `start_checks` waits until web knows the ENSA version of an `ascs_ers`
    /// cluster.
    pub ensa_timeout: Duration,
}

impl<'a> Env<'a> {
    fn trento(&self) -> Result<&'a Trento, Fail> {
        self.trento.ok_or_else(|| {
            Fail::Broken("this step asks Trento, and the stack has no Trento server".into())
        })
    }
}

/// A failed call to Trento or the controller.
fn io<T>(result: anyhow::Result<T>) -> Result<T, Fail> {
    result.map_err(|e| Fail::Infra(format!("{e:#}")))
}

/// The highest call number the controller has recorded.
pub async fn max_call_seq(controller: &ControllerClient) -> anyhow::Result<u64> {
    Ok(controller
        .calls(&CallQuery::default())
        .await?
        .iter()
        .map(|c| c.seq)
        .max()
        .unwrap_or(0))
}

/// The web target of an operation. A SAP system or a database is the one with the SID that
/// has an instance on this spec's hosts, as web lists it now.
async fn web_target(
    env: &Env<'_>,
    scope: &Scope,
    target: &Target,
) -> Result<OperationTarget, Fail> {
    let id_of = |found: &Value| found.get("id").and_then(Value::as_str).map(str::to_string);
    Ok(match target {
        Target::Cluster(name) => OperationTarget::Cluster(scope.cluster_id(name)),
        Target::Host(name) => OperationTarget::Host(scope.host_id(name)?.to_string()),
        Target::ClusterHost { cluster, host } => OperationTarget::ClusterHost {
            cluster: scope.cluster_id(cluster),
            host: scope.host_id(host)?.to_string(),
        },
        Target::SapSystem(sid) => {
            let system = sap_system_of(env, scope, sid).await?;
            OperationTarget::SapSystem(
                id_of(&system).ok_or_else(|| retry(format!("SAP system {sid} has no id")))?,
            )
        }
        Target::SapInstance {
            sap_system,
            host,
            instance_number,
        } => {
            let system = sap_system_of(env, scope, sap_system).await?;
            OperationTarget::SapInstance {
                sap_system: id_of(&system)
                    .ok_or_else(|| retry(format!("SAP system {sap_system} has no id")))?,
                host: scope.host_id(host)?.to_string(),
                instance_number: instance_number.clone(),
            }
        }
        Target::Database(sid) => {
            let database = database_of(env, scope, sid).await?;
            OperationTarget::Database(
                id_of(&database).ok_or_else(|| retry(format!("database {sid} has no id")))?,
            )
        }
    })
}

/// The first item of `list` with the SID that has an item of `instances` on this spec's hosts.
fn with_our_instance(list: Vec<Value>, sid: &str, instances: &str, ours: &[&str]) -> Option<Value> {
    list.into_iter().find(|item| {
        item.get("sid").and_then(Value::as_str) == Some(sid)
            && item
                .get(instances)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|i| {
                    i.get("host_id")
                        .and_then(Value::as_str)
                        .is_some_and(|h| ours.contains(&h))
                })
    })
}

/// The database with the SID that has an instance on this spec's hosts.
async fn database_of(env: &Env<'_>, scope: &Scope, sid: &str) -> Result<Value, Fail> {
    let databases = io(env.trento()?.databases().await)?;
    with_our_instance(databases, sid, "database_instances", &scope.host_ids()).ok_or_else(|| {
        retry(format!(
            "no database {sid} with an instance on this spec's hosts"
        ))
    })
}

/// The SAP system with the SID that has an application instance on this spec's hosts.
async fn sap_system_of(env: &Env<'_>, scope: &Scope, sid: &str) -> Result<Value, Fail> {
    let systems = io(env.trento()?.sap_systems().await)?;
    with_our_instance(systems, sid, "application_instances", &scope.host_ids()).ok_or_else(|| {
        retry(format!(
            "no SAP system {sid} with an application instance on this spec's hosts"
        ))
    })
}

/// One attempt at a step.
pub async fn attempt(env: &Env<'_>, scope: &Scope, step: &Step) -> Result<(), Fail> {
    match step {
        Step::HostsRegistered { count, heartbeat } => {
            let found = registered_hosts(env, scope).await?;
            let matching = found
                .iter()
                .filter(|h| {
                    heartbeat
                        .as_deref()
                        .is_none_or(|want| h.get("heartbeat").and_then(Value::as_str) == Some(want))
                })
                .count();
            if matching == *count {
                Ok(())
            } else {
                let with = heartbeat
                    .as_deref()
                    .map_or(String::new(), |h| format!(" with heartbeat {h}"));
                Err(retry(format!(
                    "expected {count} of this spec's hosts registered{with}, found {matching} \
                     (registered: {}, in the scenario: {})",
                    found.len(),
                    scope.hosts.len()
                )))
            }
        }
        Step::Host { name, fields } => {
            let id = scope.host_id(name)?;
            let hosts = io(env.trento()?.hosts().await)?;
            let host = hosts
                .iter()
                .find(|h| h.get("id").and_then(Value::as_str) == Some(id))
                .ok_or_else(|| retry(format!("host {name} ({id}) is not registered in Trento")))?;
            check_fields(&format!("host {name}"), host, fields).map_err(retry)
        }
        Step::DeregisterHost(name) => {
            let id = scope.host_id(name)?;
            match io(env.trento()?.deregister_host(id).await)? {
                Deregistration::Removed => Ok(()),
                Deregistration::Gone => Err(Fail::Infra(format!(
                    "DELETE /api/v1/hosts/{id}: Trento does not know host {name} (404)"
                ))),
                Deregistration::Alive => Err(Fail::Infra(format!(
                    "DELETE /api/v1/hosts/{id}: Trento refuses to deregister host {name}, its heartbeat is too recent (422)"
                ))),
            }
        }
        Step::HostDeregistered { name } => {
            let id = scope.host_id(name)?;
            let hosts = io(env.trento()?.hosts().await)?;
            if hosts
                .iter()
                .any(|h| h.get("id").and_then(Value::as_str) == Some(id))
            {
                Err(retry(format!("web still lists host {name} ({id})")))
            } else {
                Ok(())
            }
        }
        Step::Cluster { name, fields } => {
            let id = scope.cluster_id(name);
            let clusters = io(env.trento()?.clusters().await)?;
            let cluster = clusters
                .iter()
                .find(|c| c.get("id").and_then(Value::as_str) == Some(id.as_str()))
                .ok_or_else(|| retry(format!("cluster {name} ({id}) is not in Trento")))?;
            check_fields(&format!("cluster {name}"), cluster, fields).map_err(retry)
        }
        Step::Database { sid, fields } => {
            let database = database_of(env, scope, sid).await?;
            check_fields(&format!("database {sid}"), &database, fields).map_err(retry)
        }
        Step::SapSystem { sid, fields } => {
            let system = sap_system_of(env, scope, sid).await?;
            check_fields(&format!("SAP system {sid}"), &system, fields).map_err(retry)
        }
        Step::Act(name) => {
            let state = io(env.controller.action(name).await)?;
            wait_synced(env, state.generation).await
        }
        Step::Patch(patches) => {
            let state = io(env.controller.patches(patches).await)?;
            wait_synced(env, state.generation).await
        }
        Step::SelectChecks { cluster, checks } => {
            let id = scope.cluster_id(cluster);
            io(env.trento()?.select_checks(&id, checks).await)?;
            scope.remember_selected(cluster);
            wait_selected(env, cluster, &id, checks).await
        }
        Step::StartChecks { cluster } => {
            let id = scope.cluster_id(cluster);
            wait_members(env, scope, cluster, &id).await?;
            wait_ensa_version(env, cluster, &id).await?;
            // The execution that exists now is the one a later read must not accept.
            let before = io(env.trento()?.last_execution(&id).await)?
                .as_ref()
                .and_then(execution_id);
            start_selected(env, &id).await?;
            scope.executions().insert(cluster.clone(), before);
            Ok(())
        }
        Step::CheckResult {
            cluster,
            check,
            result,
        } => {
            let execution = new_execution(env, scope, cluster).await?;
            if execution.get("status").and_then(Value::as_str) != Some("completed") {
                return Err(retry(format!(
                    "the new execution of {cluster} is still running"
                )));
            }
            let results = execution
                .get("check_results")
                .and_then(Value::as_array)
                .ok_or_else(|| retry("the last execution is still running"))?;
            let found = results
                .iter()
                .find(|r| r.get("check_id").and_then(Value::as_str) == Some(check.as_str()))
                .ok_or_else(|| {
                    retry(format!(
                        "check {check} is not in the last execution (it has: {})",
                        results
                            .iter()
                            .filter_map(|r| r.get("check_id").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                })?;
            let actual = found.get("result").and_then(Value::as_str).unwrap_or("");
            if actual == result {
                Ok(())
            } else {
                Err(retry(format!(
                    "check {check}: expected result {result:?}, actual {actual:?}"
                )))
            }
        }
        Step::Execution { cluster, status } => {
            let execution = new_execution(env, scope, cluster).await?;
            let actual = execution
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("");
            if actual == status {
                Ok(())
            } else {
                Err(retry(format!(
                    "execution of {cluster}: expected status {status:?}, actual {actual:?}"
                )))
            }
        }
        Step::RequestOperation {
            operation,
            target,
            params,
        } => {
            let key = scope.target_key(target)?;
            let web_target = web_target(env, scope, target).await?;
            let operation_id = match target {
                Target::Cluster(cluster) => {
                    let nodes = cluster_nodes(scope, cluster);
                    request_cluster_operation(
                        env,
                        scope,
                        cluster,
                        &nodes,
                        &web_target,
                        operation,
                        params,
                    )
                    .await?
                }
                Target::ClusterHost { cluster, host } => {
                    let nodes = [host.as_str()];
                    request_cluster_operation(
                        env,
                        scope,
                        cluster,
                        &nodes,
                        &web_target,
                        operation,
                        params,
                    )
                    .await?
                }
                _ => io(env
                    .trento()?
                    .request_operation(&web_target, operation, params)
                    .await)?,
            };
            scope.operations().insert(key, operation_id);
            Ok(())
        }
        Step::Operation { target, result } => {
            let key = scope.target_key(target)?;
            let id = scope
                .operations()
                .get(&key)
                .cloned()
                .ok_or_else(|| fatal(format!("no operation was requested on {key}")))?;
            let operation = io(env.trento()?.operation(&id).await)?
                .ok_or_else(|| retry(format!("wanda does not know operation {id} yet")))?;
            let actual = operation.get("result").and_then(Value::as_str);
            if actual == Some(result.as_str()) {
                Ok(())
            } else {
                Err(retry(format!(
                    "operation on {key}: expected result {result:?}, actual {} (status {})",
                    actual.map_or("none yet".to_string(), |a| format!("{a:?}")),
                    operation.get("status").unwrap_or(&Value::Null)
                )))
            }
        }
        Step::AgentCalled { host, call } => {
            if let Some(host) = host {
                scope.host_id(host)?;
            }
            // The controller holds only this spec's hosts after the reset.
            let calls = io(env
                .controller
                .calls(&CallQuery {
                    after: Some(scope.call_baseline()),
                    host: host.clone(),
                    unmatched: false,
                })
                .await)?;
            if calls.iter().any(|c| pattern_matches(c, call)) {
                Ok(())
            } else {
                let (place, counted) = match host {
                    Some(host) => (host.as_str(), host.as_str()),
                    None => ("any host", "all hosts"),
                };
                let what = match call {
                    CallPattern::Command {
                        command,
                        args_contain,
                    } => format!(
                        "call of {command}{}",
                        if args_contain.is_empty() {
                            String::new()
                        } else {
                            format!(" with {}", args_contain.join(", "))
                        }
                    ),
                    CallPattern::Soap {
                        operation,
                        instance,
                    } => format!(
                        "SOAP call {operation}{}",
                        instance
                            .as_ref()
                            .map_or(String::new(), |i| format!(" on instance {i}"))
                    ),
                };
                Err(retry(format!(
                    "no {what} on {place} since the reset ({} calls on {counted})",
                    calls.len()
                )))
            }
        }
        Step::PayloadsMatch {
            fixtures,
            files,
            types,
            ids,
            entry,
        } => {
            let source = Source {
                fixtures,
                files,
                ids: ids.as_deref(),
                entry: entry.as_deref(),
            };
            payloads_match(env, scope, &source, types).await
        }
        Step::NoUnmatchedCalls(expect) => {
            if !expect {
                return Ok(());
            }
            let calls = io(env
                .controller
                .calls(&CallQuery {
                    after: Some(scope.call_baseline()),
                    host: None,
                    unmatched: true,
                })
                .await)?;
            if calls.is_empty() {
                Ok(())
            } else {
                Err(retry(format!(
                    "{} unmatched calls since the reset: {}",
                    calls.len(),
                    calls
                        .iter()
                        .take(5)
                        .map(|c| format!("{}: {}", c.host, c.summary))
                        .collect::<Vec<_>>()
                        .join("; ")
                )))
            }
        }
    }
}

/// Selects an empty check list on every cluster the spec selected checks on, so web stops
/// running them in the background. Returns one message per cluster that failed.
pub async fn deselect_checks(env: &Env<'_>, scope: &Scope) -> Vec<String> {
    let mut errors = Vec::new();
    let Some(trento) = env.trento else {
        return errors;
    };
    for cluster in scope.selected() {
        if let Err(e) = trento.select_checks(&scope.cluster_id(&cluster), &[]).await {
            errors.push(format!(
                "deselecting the checks of cluster {cluster}: {e:#}"
            ));
        }
    }
    errors
}

/// Waits until web reports `checks` as the selection of the cluster. Web 3.2.0 answers the
/// select before it stores the selection, and a start before that finds no checks.
async fn wait_selected(env: &Env<'_>, name: &str, id: &str, checks: &[String]) -> Result<(), Fail> {
    let want: BTreeSet<&str> = checks.iter().map(String::as_str).collect();
    let start = Instant::now();
    loop {
        let clusters = io(env.trento()?.clusters().await)?;
        let reported = clusters
            .iter()
            .find(|c| c.get("id").and_then(Value::as_str) == Some(id))
            .and_then(|c| c.get("selected_checks"))
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .collect::<BTreeSet<_>>()
            });
        if reported.as_ref() == Some(&want) {
            return Ok(());
        }
        if start.elapsed() >= env.checks_timeout {
            let reported = reported.map_or("no such cluster".to_string(), |r| format!("{r:?}"));
            return Err(Fail::Infra(format!(
                "web did not store the check selection {want:?} of cluster {name} within {} \
                 (it reports: {reported})",
                super::run::human(env.checks_timeout)
            )));
        }
        tokio::time::sleep(env.checks_every).await;
    }
}

/// Waits until web lists every node of the model's cluster `name` as a member of the cluster
/// `id`. Web attaches a node when it handles that node's cluster payload, and an execution
/// runs on the members of the moment it starts: a node that joins later never gathers for
/// it. A cluster that the model does not list has no nodes to wait for.
async fn wait_members(env: &Env<'_>, scope: &Scope, name: &str, id: &str) -> Result<(), Fail> {
    let mut wanted = Vec::new();
    for node in cluster_nodes(scope, name) {
        wanted.push((node, scope.host_id(node)?));
    }
    let why = "so a checks execution would run on a part of the cluster";
    wait_for_members(env, name, id, &wanted, why).await
}

/// Waits until web lists each `(node, agent ID)` of `wanted` as a member of the cluster `id`,
/// until the bound of the checks.
async fn wait_for_members(
    env: &Env<'_>,
    name: &str,
    id: &str,
    wanted: &[(&str, &str)],
    why: &str,
) -> Result<(), Fail> {
    let start = Instant::now();
    loop {
        let hosts = io(env.trento()?.hosts().await)?;
        let missing: Vec<&str> = wanted
            .iter()
            .filter(|(_, agent)| {
                !hosts.iter().any(|h| {
                    h.get("id").and_then(Value::as_str) == Some(*agent)
                        && h.get("cluster_id").and_then(Value::as_str) == Some(id)
                })
            })
            .map(|(node, _)| *node)
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        if start.elapsed() >= env.checks_timeout {
            return Err(Fail::Infra(format!(
                "web did not list {} as a member of cluster {name} within {}, {why}",
                missing.join(", "),
                super::run::human(env.checks_timeout)
            )));
        }
        tokio::time::sleep(env.checks_every).await;
    }
}

/// Waits until the ENSA version that web computes for the `ascs_ers` cluster `id` is `ensa1` or
/// `ensa2`. Web takes it from the SAP systems that have an application instance on a node of
/// the cluster, and sends `unknown` before such a system is registered. Wanda 2.2.0 then
/// filters out every check (they apply to `ensa1` and `ensa2` only), stores no execution, and
/// web has answered 202 already (CI run 46200737670). Other cluster types need no wait.
async fn wait_ensa_version(env: &Env<'_>, name: &str, id: &str) -> Result<(), Fail> {
    let start = Instant::now();
    loop {
        let trento = env.trento()?;
        let clusters = io(trento.clusters().await)?;
        let Some(cluster) = clusters
            .iter()
            .find(|c| c.get("id").and_then(Value::as_str) == Some(id))
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("ascs_ers"))
        else {
            return Ok(());
        };
        let hosts = io(trento.hosts().await)?;
        let sap_systems = io(trento.sap_systems().await)?;
        let version = ensa_version(cluster, &hosts, &sap_systems);
        if matches!(version.as_str(), "ensa1" | "ensa2") {
            return Ok(());
        }
        if start.elapsed() >= env.ensa_timeout {
            return Err(Fail::Infra(format!(
                "web computes ensa_version {version} for cluster {name} after {}, so wanda would \
                 drop an execution as no_checks_selected (the checks apply to ensa1 and ensa2). \
                 /api/v1/sap_systems lists for its nodes: {}",
                super::run::human(env.ensa_timeout),
                sap_systems_of_nodes(id, &hosts, &sap_systems)
            )));
        }
        tokio::time::sleep(env.checks_every).await;
    }
}

/// The SAP systems of `/api/v1/sap_systems` that have an application instance on a node of
/// the cluster `id`, as `SID (ensa_version)`, for a message.
fn sap_systems_of_nodes(id: &str, hosts: &[Value], sap_systems: &[Value]) -> String {
    let nodes: Vec<&str> = hosts
        .iter()
        .filter(|h| text(h, "cluster_id") == Some(id))
        .filter_map(|h| text(h, "id"))
        .collect();
    let listed: Vec<String> = sap_systems
        .iter()
        .filter(|system| {
            system
                .get("application_instances")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|a| text(a, "host_id").is_some_and(|h| nodes.contains(&h)))
        })
        .map(|system| {
            format!(
                "{} ({})",
                text(system, "sid").unwrap_or("?"),
                text(system, "ensa_version").unwrap_or("no ensa_version")
            )
        })
        .collect();
    if listed.is_empty() {
        "no SAP system".into()
    } else {
        listed.join(", ")
    }
}

/// The nodes of the model's cluster `name`.
fn cluster_nodes<'s>(scope: &'s Scope, name: &str) -> Vec<&'s str> {
    scope
        .model
        .get("clusters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|c| c.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// Requests an operation on a cluster or on a host of a cluster. Web 3.2.0 answers 404 while
/// the cluster does not hold the host (OperationsPolicyPlug), so it first waits until web lists
/// `nodes` as members of the cluster, then tries a 404 again until the bound.
async fn request_cluster_operation(
    env: &Env<'_>,
    scope: &Scope,
    cluster: &str,
    nodes: &[&str],
    web_target: &OperationTarget,
    operation: &str,
    params: &Value,
) -> Result<String, Fail> {
    let id = scope.cluster_id(cluster);
    let mut wanted = Vec::new();
    for node in nodes {
        wanted.push((*node, scope.host_id(node)?));
    }
    let why = format!("so web would not find the {operation} target");
    wait_for_members(env, cluster, &id, &wanted, &why).await?;
    let start = Instant::now();
    loop {
        match env
            .trento()?
            .request_operation(web_target, operation, params)
            .await
        {
            Ok(operation_id) => return Ok(operation_id),
            Err(e) if not_found(&e) && start.elapsed() < env.checks_timeout => {
                tokio::time::sleep(env.checks_every).await;
            }
            Err(e) => return Err(Fail::Infra(format!("{e:#}"))),
        }
    }
}

fn not_found(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<StatusError>()
        .is_some_and(|e| e.status == reqwest::StatusCode::NOT_FOUND)
}

/// Requests the checks execution. While web answers 422 "No checks were selected", the
/// selection is not stored yet: it tries again until the bound, then fails with that answer.
async fn start_selected(env: &Env<'_>, id: &str) -> Result<(), Fail> {
    let start = Instant::now();
    loop {
        match env.trento()?.request_checks_execution(id).await {
            Ok(()) => return Ok(()),
            Err(e) if no_checks_selected(&e) && start.elapsed() < env.checks_timeout => {
                tokio::time::sleep(env.checks_every).await;
            }
            Err(e) => return Err(Fail::Infra(format!("{e:#}"))),
        }
    }
}

/// Web 3.2.0's answer to a checks execution request on a cluster without a selection.
fn no_checks_selected(error: &anyhow::Error) -> bool {
    error.downcast_ref::<StatusError>().is_some_and(|e| {
        e.status == reqwest::StatusCode::UNPROCESSABLE_ENTITY
            && e.message.contains("No checks were selected")
    })
}

/// What `payloads_match` compares: fixture folders and files, and the expectations of an
/// ids.yaml.
struct Source<'a> {
    fixtures: &'a [std::path::PathBuf],
    files: &'a [std::path::PathBuf],
    ids: Option<&'a std::path::Path>,
    entry: Option<&'a str>,
}

/// The payloads of the spec's hosts that the controller collected, against the fixtures of
/// `types` (the comparison of `barbecue roundtrip`, with the expectations of the ids.yaml).
/// Missing payloads and differences are retried: the agents send again on their next
/// discovery. A payload that ids.yaml lists as absent is not waited for.
async fn payloads_match(
    env: &Env<'_>,
    scope: &Scope,
    source: &Source<'_>,
    types: &[String],
) -> Result<(), Fail> {
    if env.trento.is_some() {
        return Err(Fail::Broken(
            "payloads_match needs a collector stack (`barbecue up --collector`): on a stack with \
             a Trento server the payloads go to web"
                .into(),
        ));
    }
    let broken = |e: anyhow::Error| Fail::Broken(format!("{e:#}"));
    let mut fixtures = Vec::new();
    for folder in source.fixtures {
        fixtures.extend(roundtrip::load_fixtures(folder).map_err(broken)?);
    }
    for file in source.files {
        fixtures.push(roundtrip::load_fixture(file).map_err(broken)?);
    }
    let expectations = match source.ids {
        Some(ids) => roundtrip::Expectations::load(ids, source.entry).map_err(broken)?,
        None => roundtrip::Expectations::default(),
    };
    // An agent that no fake host runs: ids.yaml lists its payloads as absent by agent ID.
    let present = expectations.present(&fixtures);
    let mapping = if present.is_empty() {
        Vec::new()
    } else {
        roundtrip::map_types_to_hosts(&present, &scope.hosts, types).map_err(broken)?
    };
    let collected = io(env.controller.collected().await)?;
    let missing = roundtrip::missing(
        &roundtrip::wanted_expecting(&mapping, &expectations),
        &collected,
    );
    if !missing.is_empty() {
        let names: Vec<String> = missing
            .iter()
            .map(|(host, kind)| format!("{host} {kind}"))
            .collect();
        return Err(retry(format!("no payload yet for: {}", names.join(", "))));
    }
    let report = roundtrip::compare_expecting(
        &roundtrip::Rules::shipped(),
        &fixtures,
        types,
        &scope.hosts,
        &collected,
        &expectations,
    )
    .map_err(broken)?;
    if report.differences == 0 {
        Ok(())
    } else {
        Err(retry(report.text().trim_end().to_string()))
    }
}

/// Waits until every host of the scenario has applied the files of `generation`. The hosts
/// get them through a long poll, so a step that reads the files must not start before.
async fn wait_synced(env: &Env<'_>, generation: u64) -> Result<(), Fail> {
    let start = Instant::now();
    loop {
        let hosts = io(env.controller.hosts().await)?;
        let behind = hosts
            .iter()
            .find(|h| h.synced_generation.is_none_or(|synced| synced < generation));
        let Some(host) = behind else {
            return Ok(());
        };
        if start.elapsed() >= env.sync_timeout {
            return Err(Fail::Infra(format!(
                "host {} did not sync generation {generation} within {} (synced: {})",
                host.name,
                super::run::human(env.sync_timeout),
                host.synced_generation
                    .map_or("none".to_string(), |g| g.to_string())
            )));
        }
        tokio::time::sleep(env.sync_every).await;
    }
}

/// Trento's hosts that belong to this spec, by agent ID.
pub async fn registered_hosts(env: &Env<'_>, scope: &Scope) -> Result<Vec<Value>, Fail> {
    let ours = scope.host_ids();
    Ok(io(env.trento()?.hosts().await)?
        .into_iter()
        .filter(|h| {
            h.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| ours.contains(&id))
        })
        .collect())
}

fn execution_id(execution: &Value) -> Option<String> {
    execution
        .get("execution_id")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The execution that `start_checks` started: the last one of the cluster, once its id differs
/// from the one before the start. Without a `start_checks` in this spec there is nothing to
/// wait for, and an old execution from an earlier run must never count.
async fn new_execution(env: &Env<'_>, scope: &Scope, cluster: &str) -> Result<Value, Fail> {
    let before = scope.executions().get(cluster).cloned().ok_or_else(|| {
        fatal(format!(
            "no start_checks for cluster {cluster} in this spec"
        ))
    })?;
    let id = scope.cluster_id(cluster);
    let last = io(env.trento()?.last_execution(&id).await)?.ok_or_else(|| {
        retry(format!(
            "wanda has no execution for cluster {cluster} ({id}) yet"
        ))
    })?;
    if before.is_some() && execution_id(&last) == before {
        return Err(retry(format!(
            "the last execution of {cluster} is still the earlier execution {}",
            before.unwrap_or_default()
        )));
    }
    Ok(last)
}

/// Whether a recorded call matches what `agent_called` looks for. The controller summarizes a
/// SOAP call as `<instance> <operation>`.
fn pattern_matches(call: &CallRecord, pattern: &CallPattern) -> bool {
    match pattern {
        CallPattern::Command {
            command,
            args_contain,
        } => call.kind == CallKind::Exec && call_matches(call, command, args_contain),
        CallPattern::Soap {
            operation,
            instance,
        } => {
            let mut words = call.summary.split_whitespace();
            let (Some(number), Some(name)) = (words.next(), words.next()) else {
                return false;
            };
            call.kind == CallKind::Soap
                && name == operation
                && instance.as_ref().is_none_or(|i| i == number)
        }
    }
}

/// The command is the basename of the first word of the call. A call through `su -lc "<cmd>"`
/// matches on any word, because the agent runs the HANA tools that way. Every `args_contain`
/// entry must appear in the rest of the call.
fn call_matches(call: &CallRecord, command: &str, args_contain: &[String]) -> bool {
    let words: Vec<&str> = call.summary.split_whitespace().collect();
    let base = |w: &str| w.rsplit('/').next().unwrap_or(w).to_string();
    let Some(first) = words.first() else {
        return false;
    };
    let named =
        base(first) == command || (base(first) == "su" && words.iter().any(|w| base(w) == command));
    let rest = words[1..].join(" ");
    named && args_contain.iter().all(|a| rest.contains(a.as_str()))
}

/// Follows a dotted path through objects, and through arrays by index.
pub fn lookup<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.split('.') {
        current = match current {
            Value::Object(map) => map.get(segment)?,
            Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

/// Checks every field. The message names each field with the expected and the actual value.
pub fn check_fields(what: &str, actual: &Value, fields: &Fields) -> Result<(), String> {
    let problems: Vec<String> = fields
        .iter()
        .filter_map(|(path, matcher)| {
            let Some(found) = lookup(actual, path) else {
                return Some(format!("field `{path}` is missing"));
            };
            matches(matcher, found)
                .err()
                .map(|expected| format!("field `{path}`: expected {expected}, actual {found}"))
        })
        .collect();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("{what}: {}", problems.join("; ")))
    }
}

/// `Err` holds the words that describe what was expected.
fn matches(matcher: &Matcher, actual: &Value) -> Result<(), String> {
    match matcher {
        Matcher::Eq(expected) => (expected == actual)
            .then_some(())
            .ok_or_else(|| expected.to_string()),
        Matcher::Contains(expected) => contains(actual, expected)
            .then_some(())
            .ok_or_else(|| format!("a value that contains {expected}")),
        Matcher::In(options) => options
            .contains(actual)
            .then_some(())
            .ok_or_else(|| format!("one of {}", Value::Array(options.clone()))),
    }
}

/// Text contains text. An array contains an element that matches. An object contains the
/// pairs of the expected object, recursively.
fn contains(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::String(a), Value::String(e)) => a.contains(e.as_str()),
        (Value::Array(items), _) => items.iter().any(|i| contains_or_equal(i, expected)),
        (Value::Object(_), Value::Object(_)) => subset(actual, expected),
        _ => false,
    }
}

fn contains_or_equal(item: &Value, expected: &Value) -> bool {
    match (item, expected) {
        (Value::Object(_), Value::Object(_)) => subset(item, expected),
        _ => item == expected,
    }
}

fn subset(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(a), Value::Object(e)) => e
            .iter()
            .all(|(k, v)| a.get(k).is_some_and(|av| subset(av, v))),
        _ => actual == expected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A scenario can pin the authkey of a cluster. Web keys the cluster by it, so the spec
    /// must read the pinned key of the cluster with that name.
    #[test]
    fn the_cluster_id_comes_from_the_pinned_authkey_of_the_named_cluster() {
        let pinned = [7u8; 32];
        let model = json!({"clusters": [
            {"name": "other", "authkey_hex": "01".repeat(32)},
            {"name": "hana_cluster", "authkey_hex": "07".repeat(32)},
        ]});
        let scope = Scope::new("salt".into(), vec![], model, 0);
        assert_eq!(scope.cluster_id("hana_cluster"), web_cluster_id(&pinned));
        assert_ne!(
            scope.cluster_id("hana_cluster"),
            web_cluster_id(&authkey("salt", "hana_cluster"))
        );
        // A cluster that the model does not have derives from the salt.
        assert_eq!(
            scope.cluster_id("absent"),
            web_cluster_id(&authkey("salt", "absent"))
        );
    }

    #[test]
    fn lookup_follows_objects_and_array_indexes() {
        let v = json!({ "a": { "b": [ { "c": 1 } ] } });
        assert_eq!(lookup(&v, "a.b.0.c"), Some(&json!(1)));
        assert_eq!(lookup(&v, "a.x"), None);
        assert_eq!(lookup(&v, "a.b.9"), None);
    }

    #[test]
    fn call_match_uses_the_basename_and_unwraps_su() {
        let call = |summary: &str| CallRecord {
            seq: 1,
            at: String::new(),
            host: "node01".into(),
            kind: barbecue_core::api::CallKind::Exec,
            summary: summary.into(),
            rule: None,
            exit_code: None,
        };
        assert!(call_matches(
            &call("/usr/sbin/crm_mon -X"),
            "crm_mon",
            &["-X".into()]
        ));
        assert!(!call_matches(
            &call("/usr/sbin/crm_mon -X"),
            "crm_mon",
            &["-Z".into()]
        ));
        assert!(call_matches(
            &call("/usr/bin/su -lc sappfpar check prdadm"),
            "sappfpar",
            &[]
        ));
        assert!(!call_matches(&call("crm_mon_extra"), "crm_mon", &[]));
    }
}
