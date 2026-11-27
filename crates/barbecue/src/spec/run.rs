// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Runs specs: reset with the spec's salt, wait for the hosts, then given, when, then.

use super::model::{Phase, PlannedStep, Spec};
use super::report::{Report, SpecResult, Status, StepResult, StepStatus};
use super::steps::{self, Env, Fail, Scope};
use crate::stack::{CallQuery, ControllerClient};
use crate::trento::Trento;
use serde_json::Value;
use std::future::Future;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Options {
    /// How long the setup waits for every host of the spec to register with a passing heartbeat.
    pub setup_timeout: Duration,
    pub setup_every: Duration,
    pub fail_fast: bool,
    /// Run only the specs whose name or file contains this text, ignoring case.
    pub filter: Option<String>,
    /// Print one line per step to stderr.
    pub progress: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            setup_timeout: Duration::from_secs(300),
            setup_every: Duration::from_secs(2),
            fail_fast: false,
            filter: None,
            progress: false,
        }
    }
}

pub struct Runner<'a> {
    controller: &'a ControllerClient,
    trento: &'a Trento,
    options: Options,
}

/// Repeats `attempt` until it passes, fails for good, or `within` is over. There is no fixed
/// sleep: a passing attempt returns at once. The error is the last reason.
pub async fn eventually<F, Fut>(
    within: Duration,
    every: Duration,
    mut attempt: F,
) -> Result<(), String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), Fail>>,
{
    let start = Instant::now();
    loop {
        let reason = match attempt().await {
            Ok(()) => return Ok(()),
            Err(Fail::Fatal(message)) => return Err(message),
            Err(Fail::Retry(message)) => message,
        };
        let elapsed = start.elapsed();
        if elapsed >= within {
            return Err(format!("{reason} (after {})", human(elapsed)));
        }
        tokio::time::sleep(every.min(within - elapsed)).await;
    }
}

fn human(d: Duration) -> String {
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
    pub fn new(
        controller: &'a ControllerClient,
        trento: &'a Trento,
        options: Options,
    ) -> Runner<'a> {
        Runner {
            controller,
            trento,
            options,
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
        Report::new(results, millis(start.elapsed()))
    }

    pub async fn run_spec(&self, file: &str, spec: &Spec) -> SpecResult {
        let start = Instant::now();
        let salt = spec.salt();
        self.progress(format!("spec {:?} (salt {salt})", spec.name));
        let env = Env {
            controller: self.controller,
            trento: self.trento,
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
        let label = format!(
            "setup: reset to {} with salt {salt}, wait for the hosts",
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
                Err(message) if planned_step.phase == Phase::Then => {
                    status = Status::Failed;
                    (StepStatus::Failed, Some(message))
                }
                Err(message) => {
                    status = Status::Broken;
                    (StepStatus::Broken, Some(message))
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
        self.progress(format!("spec {:?}: {:?}", spec.name, status));
        SpecResult {
            file: file.to_string(),
            name: spec.name.clone(),
            scenario: spec.scenario_name(),
            salt,
            status,
            duration_ms: millis(start.elapsed()),
            steps,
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
    /// is registered in Trento with a passing heartbeat. Part of `given`.
    async fn setup(&self, env: &Env<'_>, spec: &Spec, salt: &str) -> Result<Scope, String> {
        let state = self
            .controller
            .reset(&spec.scenario_name(), salt)
            .await
            .map_err(|e| format!("resetting the controller: {e:#}"))?;
        let hosts = self
            .controller
            .hosts()
            .await
            .map_err(|e| format!("reading the hosts from the controller: {e:#}"))?;
        // The agents of the new identities start after the reset: count their calls only.
        let baseline = self
            .controller
            .calls(&CallQuery::default())
            .await
            .map_err(|e| format!("reading the calls from the controller: {e:#}"))?
            .iter()
            .map(|c| c.seq)
            .max()
            .unwrap_or(0);
        let scope = Scope::new(salt.to_string(), hosts, state.model, baseline);
        eventually(self.options.setup_timeout, self.options.setup_every, || async {
            let found = steps::registered_hosts(env, &scope).await?;
            let passing = found
                .iter()
                .filter(|h| h.get("heartbeat").and_then(Value::as_str) == Some("passing"))
                .count();
            if passing == scope.hosts.len() {
                Ok(())
            } else {
                Err(Fail::Retry(format!(
                    "{passing} of {} hosts are registered with a passing heartbeat ({} registered)",
                    scope.hosts.len(),
                    found.len()
                )))
            }
        })
        .await
        .map_err(|e| format!("waiting for the hosts of the spec: {e}"))?;
        Ok(scope)
    }

    /// An assertion polls. An action runs once.
    async fn execute(
        &self,
        env: &Env<'_>,
        scope: &Scope,
        planned: &PlannedStep,
    ) -> Result<(), String> {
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
