// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Runs specs: reset with the spec's salt, wait for the hosts, then given, when, then.

use super::model::{Phase, PlannedStep, Spec, StackKind};
use super::report::{Report, SpecResult, Status, StepResult, StepStatus};
use super::steps::{self, Env, Fail, Scope};
use crate::stack::ControllerClient;
use crate::trento::{Deregistration, Trento};
use barbecue_core::api::Identities;
use serde_json::Value;
use std::future::Future;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Options {
    /// How long the setup waits for every host of the spec to register with a passing heartbeat.
    pub setup_timeout: Duration,
    pub setup_every: Duration,
    /// How long an `act` or `patch` step waits for every host to apply the new files.
    pub sync_timeout: Duration,
    pub sync_every: Duration,
    /// How long `select_checks` waits for web to store the selection, and how long
    /// `start_checks` retries web's "no checks selected" answer, and how often they look.
    pub checks_timeout: Duration,
    pub checks_every: Duration,
    /// How long `start_checks` waits until web knows the ENSA version of an `ascs_ers`
    /// cluster.
    pub ensa_timeout: Duration,
    pub fail_fast: bool,
    /// Run only the specs whose name or file contains this text, ignoring case.
    pub filter: Option<String>,
    /// Print one line per step to stderr.
    pub progress: bool,
}

/// The default bound of the wait for the ENSA version. The application instances of a new
/// identity register at the next SAP discovery of their hosts, which runs every 10 s, so the
/// bound covers two periods and the time web needs to handle the discovery.
pub const ENSA_TIMEOUT: Duration = Duration::from_secs(30);

impl Default for Options {
    fn default() -> Options {
        Options {
            setup_timeout: Duration::from_secs(300),
            setup_every: Duration::from_secs(2),
            sync_timeout: Duration::from_secs(10),
            sync_every: Duration::from_millis(100),
            checks_timeout: Duration::from_secs(10),
            checks_every: Duration::from_millis(250),
            ensa_timeout: ENSA_TIMEOUT,
            fail_fast: false,
            filter: None,
            progress: false,
        }
    }
}

pub struct Runner<'a> {
    controller: &'a ControllerClient,
    /// `None` on a collector stack.
    trento: Option<&'a Trento>,
    options: Options,
}

/// Why a step did not pass. `infra` marks a call to Trento or the controller that failed.
#[derive(Debug)]
pub struct StepError {
    pub message: String,
    pub infra: bool,
}

/// Repeats `attempt` until it passes, fails for good, or `within` is over. There is no fixed
/// sleep: a passing attempt returns at once. The error is the last reason.
pub async fn eventually<F, Fut>(
    within: Duration,
    every: Duration,
    mut attempt: F,
) -> Result<(), StepError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), Fail>>,
{
    let start = Instant::now();
    loop {
        let (reason, infra) = match attempt().await {
            Ok(()) => return Ok(()),
            Err(Fail::Fatal(message)) => {
                return Err(StepError {
                    message,
                    infra: false,
                });
            }
            Err(Fail::Broken(message)) => {
                return Err(StepError {
                    message,
                    infra: true,
                });
            }
            Err(Fail::Retry(message)) => (message, false),
            Err(Fail::Infra(message)) => (message, true),
        };
        let elapsed = start.elapsed();
        if elapsed >= within {
            // A step that never waits has no time to report.
            let message = if within.is_zero() {
                reason
            } else {
                format!("{reason} (after {})", human(elapsed))
            };
            return Err(StepError { message, infra });
        }
        tokio::time::sleep(every.min(within - elapsed)).await;
    }
}

pub(super) fn human(d: Duration) -> String {
    if d.as_secs() >= 1 {
        format!("{}s", d.as_secs())
    } else {
        format!("{}ms", d.as_millis())
    }
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

impl<'a> Runner<'a> {
    /// A runner for a stack with a Trento server.
    pub fn new(
        controller: &'a ControllerClient,
        trento: &'a Trento,
        options: Options,
    ) -> Runner<'a> {
        Runner {
            controller,
            trento: Some(trento),
            options,
        }
    }

    /// A runner for a collector stack: no Trento server, the controller keeps the payloads.
    pub fn collector(controller: &'a ControllerClient, options: Options) -> Runner<'a> {
        Runner {
            controller,
            trento: None,
            options,
        }
    }

    fn stack(&self) -> StackKind {
        if self.trento.is_some() {
            StackKind::Server
        } else {
            StackKind::Collector
        }
    }

    fn progress(&self, message: impl std::fmt::Display) {
        if self.options.progress {
            eprintln!("barbecue: {message}");
        }
    }

    /// Runs the specs one after the other. Each spec is `(file, spec)`.
    pub async fn run(&self, specs: Vec<(String, Spec)>) -> Report {
        let start = Instant::now();
        let filter = self.options.filter.as_ref().map(|f| f.to_lowercase());
        let mut results = Vec::new();
        for (file, spec) in specs {
            if let Some(filter) = &filter
                && !spec.name.to_lowercase().contains(filter)
                && !file.to_lowercase().contains(filter)
            {
                continue;
            }
            let result = self.run_spec(&file, &spec).await;
            let stop = self.options.fail_fast && result.status != Status::Passed;
            results.push(result);
            if stop {
                break;
            }
        }
        let mut report = Report::new(results, millis(start.elapsed()));
        if report.specs.is_empty() {
            report.error = Some("no spec matched".into());
        }
        report
    }

    pub async fn run_spec(&self, file: &str, spec: &Spec) -> SpecResult {
        let start = Instant::now();
        let salt = spec.salt();
        self.progress(format!("spec {:?} (salt {salt})", spec.name));
        let env = Env {
            controller: self.controller,
            trento: self.trento,
            sync_timeout: self.options.sync_timeout,
            sync_every: self.options.sync_every,
            checks_timeout: self.options.checks_timeout,
            checks_every: self.options.checks_every,
            ensa_timeout: self.options.ensa_timeout,
        };
        let mut steps = Vec::new();
        let mut status = Status::Passed;

        let setup_start = Instant::now();
        let setup = self.setup(&env, spec, &salt).await;
        let planned: Vec<&PlannedStep> = spec
            .given
            .iter()
            .chain(&spec.when)
            .chain(&spec.then)
            .collect();
        let waits_for = match spec.stack {
            StackKind::Server => "the hosts",
            StackKind::Collector => "the host payloads",
        };
        let label = format!(
            "setup: reset to {} with salt {salt}, wait for {waits_for}",
            spec.scenario_name()
        );
        let scope = match setup {
            Ok(scope) => {
                steps.push(result(
                    "given",
                    label,
                    StepStatus::Passed,
                    setup_start,
                    None,
                ));
                Some(scope)
            }
            Err(message) => {
                status = Status::Broken;
                steps.push(result(
                    "given",
                    label,
                    StepStatus::Broken,
                    setup_start,
                    Some(message),
                ));
                None
            }
        };
        self.progress_step(steps.last());

        for planned_step in planned {
            let Some(scope) = scope.as_ref().filter(|_| status != Status::Broken) else {
                steps.push(skipped(planned_step));
                continue;
            };
            let step_start = Instant::now();
            let outcome = self.execute(&env, scope, planned_step).await;
            let (step_status, message) = match outcome {
                Ok(()) => (StepStatus::Passed, None),
                Err(e) if planned_step.phase == Phase::Then && !e.infra => {
                    status = Status::Failed;
                    (StepStatus::Failed, Some(e.message))
                }
                Err(e) => {
                    status = Status::Broken;
                    (StepStatus::Broken, Some(e.message))
                }
            };
            steps.push(result(
                planned_step.phase.name(),
                planned_step.label.clone(),
                step_status,
                step_start,
                message,
            ));
            self.progress_step(steps.last());
        }
        let duration_ms = millis(start.elapsed());
        let cleanup = match &scope {
            Some(scope) => steps::deselect_checks(&env, scope).await,
            None => Vec::new(),
        };
        for error in &cleanup {
            self.progress(format!("  cleanup warning: {error}"));
        }
        self.progress(format!("spec {:?}: {:?}", spec.name, status));
        SpecResult {
            file: file.to_string(),
            name: spec.name.clone(),
            scenario: spec.scenario_name(),
            salt,
            status,
            duration_ms,
            steps,
            cleanup,
        }
    }

    fn progress_step(&self, step: Option<&StepResult>) {
        if let Some(s) = step {
            self.progress(format!(
                "  {} {} {} ({}ms)",
                s.status_name(),
                s.phase,
                s.step,
                s.duration_ms
            ));
        }
    }

    /// Resets the controller with the spec's salt, then waits until every host of the model
    /// is registered in Trento with a passing heartbeat, or on a collector stack until every
    /// host has sent its host payload. A host whose agent starts paused is not waited for.
    /// Part of `given`.
    async fn setup(&self, env: &Env<'_>, spec: &Spec, salt: &str) -> Result<Scope, String> {
        match (spec.stack, self.stack()) {
            (StackKind::Collector, StackKind::Server) => {
                return Err(
                    "the spec has `stack: collector`, and this stack has a Trento server: run it on a stack from `barbecue up --collector`".into(),
                );
            }
            (StackKind::Server, StackKind::Collector) => {
                return Err(
                    "the spec needs a Trento server, and this is a collector stack: add `stack: collector` to the spec or run it on a stack with a server".into(),
                );
            }
            _ => {}
        }
        let state = self
            .controller
            .reset_with(&spec.scenario_name(), salt, spec.identities)
            .await
            .map_err(|e| {
                let name = spec.scenario_name();
                let message = format!("resetting the controller: {e:#}");
                if message.contains("No such file or directory") {
                    // The controller reads scenarios from the folder of the scenario it
                    // started with, and a reset keeps the host containers of the stack.
                    format!(
                        "{message}; this stack does not serve the scenario {name}, which the spec needs. Start a stack for it with `barbecue up --scenario <folder of {name}>`"
                    )
                } else {
                    message
                }
            })?;
        let hosts = self
            .controller
            .hosts()
            .await
            .map_err(|e| format!("reading the hosts from the controller: {e:#}"))?;
        // Count the calls after the reset only: the agents of new identities start now, and
        // the other agents read the files of the reset from now on.
        let baseline = steps::max_call_seq(self.controller)
            .await
            .map_err(|e| format!("reading the calls from the controller: {e:#}"))?;
        let imported = state.imported;
        let scope = Scope::new(salt.to_string(), hosts, state.model, baseline);
        if spec.stack == StackKind::Collector {
            self.wait_for_host_payloads(&scope).await?;
            return Ok(scope);
        }
        if imported && spec.identities == Identities::Salted {
            self.deregister_earlier_identities(env, &scope).await?;
        }
        // A paused agent (agent.running: false) never registers: wait for the others.
        let running: Vec<&str> = scope
            .running_hosts()
            .iter()
            .map(|h| h.agent_id.as_str())
            .collect();
        eventually(self.options.setup_timeout, self.options.setup_every, || async {
            let found = steps::registered_hosts(env, &scope).await?;
            let passing = found
                .iter()
                .filter(|h| h.get("heartbeat").and_then(Value::as_str) == Some("passing"))
                .filter(|h| {
                    h.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| running.contains(&id))
                })
                .count();
            if passing == running.len() {
                Ok(())
            } else {
                Err(Fail::Retry(format!(
                    "{passing} of {} hosts are registered with a passing heartbeat ({} registered)",
                    running.len(),
                    found.len()
                )))
            }
        })
        .await
        .map_err(|e| format!("waiting for the hosts of the spec: {}", e.message))?;
        Ok(scope)
    }

    /// Salted identities of an imported scenario: web still lists the hosts of the earlier
    /// identities (earlier specs), with the same fixture addresses. Web finds the database of
    /// an application instance by address and tenant and takes exactly one match, so they
    /// would keep the application instances of this spec out. Deregisters each host that web
    /// lists with the name of a host of the scenario and another agent ID, once its heartbeat
    /// failed (web refuses it before), and waits until web lists none of them. Bounded by the
    /// setup timeout.
    async fn deregister_earlier_identities(
        &self,
        env: &Env<'_>,
        scope: &Scope,
    ) -> Result<(), String> {
        let trento = env
            .trento
            .ok_or_else(|| "a spec on a Trento server runs without a Trento client".to_string())?;
        let ours: std::collections::BTreeMap<&str, &str> = scope
            .hosts
            .iter()
            .map(|h| (h.name.as_str(), h.agent_id.as_str()))
            .collect();
        eventually(
            self.options.setup_timeout,
            self.options.setup_every,
            || async {
                let listed = trento
                    .hosts()
                    .await
                    .map_err(|e| Fail::Infra(format!("reading the hosts from Trento: {e:#}")))?;
                let mut waiting = Vec::new();
                for host in &listed {
                    let (Some(name), Some(id)) = (
                        host.get("hostname").and_then(Value::as_str),
                        host.get("id").and_then(Value::as_str),
                    ) else {
                        continue;
                    };
                    if ours.get(name).is_none_or(|current| *current == id) {
                        continue;
                    }
                    let heartbeat = host
                        .get("heartbeat")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    if heartbeat == "passing" {
                        waiting.push(format!("{name} ({id}, heartbeat passing)"));
                        continue;
                    }
                    match trento.deregister_host(id).await {
                        Ok(Deregistration::Removed | Deregistration::Gone) => {
                            waiting.push(format!("{name} ({id}, deregistered, still listed)"));
                        }
                        Ok(Deregistration::Alive) => waiting.push(format!(
                            "{name} ({id}, deregistration: heartbeat too recent, 422)"
                        )),
                        Err(e) => {
                            waiting.push(format!("{name} ({id}, deregistration: {e:#})"));
                        }
                    }
                }
                if waiting.is_empty() {
                    Ok(())
                } else {
                    Err(Fail::Retry(format!(
                        "hosts of earlier identities still in Trento: {}",
                        waiting.join(", ")
                    )))
                }
            },
        )
        .await
        .map_err(|e| {
            format!(
                "deregistering the hosts of earlier identities: {}",
                e.message
            )
        })
    }

    /// The reset empties the payloads of the controller: waits until every host of the scope
    /// whose agent runs has sent its host payload again.
    async fn wait_for_host_payloads(&self, scope: &Scope) -> Result<(), String> {
        eventually(
            self.options.setup_timeout,
            self.options.setup_every,
            || async {
                let collected = self.controller.collected().await.map_err(|e| {
                    Fail::Infra(format!("reading the payloads from the controller: {e:#}"))
                })?;
                let waiting: Vec<&str> = scope
                    .running_hosts()
                    .into_iter()
                    .filter(|h| {
                        !collected.iter().any(|c| {
                            c.host.as_deref() == Some(h.name.as_str())
                                && c.discovery_type == "host_discovery"
                        })
                    })
                    .map(|h| h.name.as_str())
                    .collect();
                if waiting.is_empty() {
                    Ok(())
                } else {
                    Err(Fail::Retry(format!(
                        "no host payload yet from {}",
                        waiting.join(", ")
                    )))
                }
            },
        )
        .await
        .map_err(|e| format!("waiting for the host payloads of the spec: {}", e.message))
    }

    /// An assertion polls. An action runs once.
    async fn execute(
        &self,
        env: &Env<'_>,
        scope: &Scope,
        planned: &PlannedStep,
    ) -> Result<(), StepError> {
        if planned.phase == Phase::When {
            // Count only the calls the event causes.
            let seq = steps::max_call_seq(self.controller)
                .await
                .map_err(|e| StepError {
                    message: format!("reading the calls from the controller: {e:#}"),
                    infra: true,
                })?;
            scope.set_call_baseline(seq);
        }
        let (within, every) = if planned.step.is_assertion() {
            (planned.within, planned.every)
        } else {
            (Duration::ZERO, Duration::ZERO)
        };
        eventually(within, every, || steps::attempt(env, scope, &planned.step)).await
    }
}

fn result(
    phase: &'static str,
    step: String,
    status: StepStatus,
    start: Instant,
    message: Option<String>,
) -> StepResult {
    StepResult {
        phase,
        step,
        status,
        duration_ms: millis(start.elapsed()),
        message,
    }
}

fn skipped(planned: &PlannedStep) -> StepResult {
    StepResult {
        phase: planned.phase.name(),
        step: planned.label.clone(),
        status: StepStatus::Skipped,
        duration_ms: 0,
        message: None,
    }
}
