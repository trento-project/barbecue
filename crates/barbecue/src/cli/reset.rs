// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue reset [<scenario>]`: puts the fleet of a stack back to a scenario as it loads, and
//! waits until web shows it. web's e2e tests call it at the start of every spec.
//!
//! The controller loads the scenario again: the stack's own (stack.json), or a sibling folder
//! of it. The hosts get the identities that `barbecue up` gave them: the salt is the name of
//! the scenario and the identities that it pins stay (`Identities::Fixed`). The model has no
//! `agent.stopped` mark after the load, so every stopped agent runs again. The hosts of a
//! paused include are paused again. A scenario with a host that has no container in the stack
//! is refused: the containers are those of the scenario that `barbecue up` started.
//!
//! Then, within one bound (`--wait`, default 50 s) that starts with the command, two steps run
//! side by side:
//! - Every paused host that web still lists goes from web, if the ledger of the stack
//!   (`agents.json`) has its agent ID. Its fake host applies the reset, which stops its agent.
//!   Web marks its heartbeat critical. The reset sends the DELETE.
//! - The wait of the fleet commands, for every host with a running agent: the host applies
//!   the reset, and one discovery period plus a 2 s margin later web lists it with a passing
//!   heartbeat (on a collector stack: the controller holds a new payload of it). A host that a
//!   test removed from web comes back at the next discovery of its agent.
//!
//! `--no-wait` reloads only: it neither removes paused hosts from web nor waits.
//!
//! Exit codes (`exit`): 0 when web shows the fleet, 1 for a refusal before any change (no
//! stack, an unknown scenario, a host without a container, a scenario that the controller
//! cannot load), 2 for any other error and at the end of the bound.

use super::exit::Refusal;
use super::wait::{self, Deadline, seconds};
use super::{ProjectArg, print_json, progress};
use crate::spec::model::parse_duration;
use crate::stack::registered;
use crate::stack::{ControllerClient, StackDir, StackInfo, compose, http_status};
use anyhow::{Context, Result};
use barbecue_core::agent;
use barbecue_core::api::Identities;
use clap::Args;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// The default bound of `--wait`: web's e2e tests give the command 30 s more.
const DEFAULT_WAIT: &str = "50s";

/// How long a step may run past the end of the bound: a request in flight then gets this long
/// to answer. The command ends with its own message long before web's e2e tests give up on it
/// (bound + 30 s).
const GRACE: Duration = Duration::from_secs(5);

/// How often the reset asks web whether it can remove a paused host.
const EVERY: Duration = Duration::from_millis(500);

#[derive(Args, Debug)]
pub struct ResetArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// The scenario folder to reset to, beside the scenario folder of the stack. Default: the
    /// scenario of the stack. Every host of it needs a container in the stack.
    pub scenario: Option<String>,
    /// Print the result as JSON.
    #[arg(long)]
    pub json: bool,
    /// Remove the paused hosts from web and wait until web lists every running host with a
    /// passing heartbeat, all within this bound (default 50s). Without a Trento server, until
    /// the controller holds a new payload from each running host.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = DEFAULT_WAIT, value_name = "TIMEOUT")]
    pub wait: Option<String>,
    /// Do not wait: reload the model only. Web may still list paused hosts.
    #[arg(long, conflicts_with = "wait")]
    pub no_wait: bool,
    /// Test only: the discovery period to wait for after the reset, instead of the longest
    /// discovery period of the agents (20 s).
    #[arg(long, hide = true)]
    pub discovery_period: Option<String>,
}

/// The bound of the wait: `--wait[=<timeout>]`, the default without a flag. `None`: no wait.
fn wait_bound(args: &ResetArgs) -> Result<Option<Duration>> {
    if args.no_wait {
        return Ok(None);
    }
    let text = args.wait.as_deref().unwrap_or(DEFAULT_WAIT);
    Ok(Some(parse_duration(text).context("--wait")?))
}

/// A sibling folder name: letters, digits, `.`, `_` and `-`, not `.` or `..`.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The scenario folder to reset to, its name (the salt) and its hosts. Refuses a folder that
/// is not a sibling of the stack's scenario, and a host without a container in the stack.
fn scenario_of(
    stack: &StackDir,
    info: &StackInfo,
    requested: Option<&str>,
) -> Result<(String, String)> {
    let refuse = |message: String| -> anyhow::Error { Refusal(message).into() };
    let root = info
        .scenario
        .parent()
        .context("the scenario folder of the stack has no parent")?;
    let folder = match requested {
        Some(name) if plain_name(name) => name.to_string(),
        Some(name) => {
            return Err(refuse(format!(
                "scenario {name:?}: name a folder beside the scenario of the stack, in {}",
                root.display()
            )));
        }
        None => info
            .scenario
            .file_name()
            .context("the scenario folder of the stack has no name")?
            .to_string_lossy()
            .into_owned(),
    };
    let (name, hosts) = barbecue_core::scenario::host_names(&root.join(&folder))
        .map_err(|e| refuse(format!("scenario {folder}: {e:#}")))?;
    let file = stack.compose_file();
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(refuse(format!(
                "no stack for project {:?} here ({} is missing): run `barbecue up` first",
                stack.project(),
                file.display()
            )));
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
    };
    let containers: BTreeSet<String> = compose::fake_host_services(&text)?.into_iter().collect();
    let missing: Vec<&str> = hosts
        .iter()
        .filter(|h| !containers.contains(*h))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(refuse(format!(
            "scenario {folder} has hosts without a container in the stack: {}; the stack runs \
             the hosts of the scenario that `barbecue up` started ({})",
            missing.join(", "),
            containers.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    Ok((folder, name))
}

/// Runs `work` until the end of the bound plus [`GRACE`]. Without a bound, to its end.
async fn within<T>(
    deadline: Option<Deadline>,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let Some(deadline) = deadline else {
        return work.await;
    };
    match tokio::time::timeout_at((deadline.at + GRACE).into(), work).await {
        Ok(result) => result,
        Err(_) => anyhow::bail!(
            "reset: after {}, the controller or web did not answer",
            seconds(deadline.bound)
        ),
    }
}

/// Removes from web the hosts of `leaving` (agent ID → host name) that it lists. Each must
/// first apply `generation`, which stops its agent: a running agent would register its host
/// again. Then web marks its heartbeat critical and takes the DELETE. Returns the names of the
/// hosts that web removed, sorted.
async fn remove_paused(
    info: &StackInfo,
    client: &ControllerClient,
    leaving: &BTreeMap<String, String>,
    generation: u64,
    deadline: Deadline,
) -> Result<Vec<String>> {
    if leaving.is_empty() {
        return Ok(Vec::new());
    }
    let trento = info.trento().await?;
    let listed: BTreeSet<String> = trento
        .hosts()
        .await?
        .iter()
        .filter_map(|h| h.get("id").and_then(Value::as_str))
        .filter(|id| leaving.contains_key(*id))
        .map(str::to_string)
        .collect();
    if listed.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<&str> = listed.iter().map(|id| leaving[id].as_str()).collect();
    progress(format!(
        "removing {} from web: paused after the reset",
        names.join(", ")
    ));
    let late = |why: String| anyhow::anyhow!("reset: after {}, {why}", seconds(deadline.bound));
    loop {
        let behind: Vec<String> = client
            .hosts()
            .await?
            .into_iter()
            .filter(|h| listed.contains(&h.agent_id))
            .filter(|h| h.synced_generation.is_none_or(|g| g < generation))
            .map(|h| h.name)
            .collect();
        if behind.is_empty() {
            break;
        }
        if Instant::now() >= deadline.at {
            return Err(late(format!(
                "{} did not apply generation {generation} of the controller, so their agents \
                 may still run and web still lists them",
                behind.join(", ")
            )));
        }
        tokio::time::sleep(EVERY).await;
    }
    let still = |hosts: String| {
        late(format!(
            "web still lists these paused hosts: {hosts}; web removes a host only after its \
             heartbeat stops"
        ))
    };
    let removed =
        registered::deregister_until(&trento, &listed, deadline.at, EVERY, &still).await?;
    let mut names: Vec<String> = removed
        .into_iter()
        .map(|r| leaving.get(&r.id).cloned().unwrap_or(r.hostname))
        .collect();
    names.sort();
    Ok(names)
}

pub async fn run(args: ResetArgs) -> Result<()> {
    let bound = wait_bound(&args)?;
    let deadline = bound.map(Deadline::after);
    let period = args
        .discovery_period
        .as_deref()
        .map(parse_duration)
        .transpose()
        .context("--discovery-period")?;
    let stack = StackDir::open(&args.project.project).map_err(|e| Refusal(format!("{e:#}")))?;
    if !stack.path("stack.json").is_file() {
        return Err(Refusal(format!(
            "no stack for project {:?} here ({} is missing): run `barbecue up` first",
            stack.project(),
            stack.path("stack.json").display()
        ))
        .into());
    }
    let info = stack.read_info()?;
    let (folder, salt) = scenario_of(&stack, &info, args.scenario.as_deref())?;
    let client = stack.controller()?;
    // Only the agent IDs that this stack ran before go from web.
    let ledger = registered::known(&stack)?;

    let work = async {
        let state = match client.reset_with(&folder, &salt, Identities::Fixed).await {
            Ok(state) => state,
            // The controller loads the scenario before it changes anything.
            Err(e) if http_status(&e) == Some(StatusCode::BAD_REQUEST) => {
                return Err(Refusal(format!("{e:#}")).into());
            }
            Err(e) => return Err(e),
        };
        let reset_at = Instant::now();
        let hosts = client.hosts().await?;
        // `down --deregister` removes the hosts of the scenario from web too.
        registered::remember(
            &stack,
            hosts.iter().map(|h| (h.agent_id.clone(), h.name.clone())),
        )?;
        let Some(deadline) = deadline else {
            return Ok((state, Vec::new(), None));
        };
        let paused = agent::paused_hosts(&state.model);
        let leaving: BTreeMap<String, String> = hosts
            .iter()
            .filter(|h| paused.contains(&h.name) && ledger.contains_key(&h.agent_id))
            .map(|h| (h.agent_id.clone(), h.name.clone()))
            .collect();
        let regions: Vec<String> = hosts.iter().map(|h| format!("{}:*", h.name)).collect();
        let period = period.unwrap_or_else(|| wait::entry_period(&regions));
        let web = info.server_url.is_some() && !info.collector;
        let removal = async {
            if web {
                remove_paused(&info, &client, &leaving, state.generation, deadline).await
            } else {
                Ok(Vec::new())
            }
        };
        let shown = wait::wait_until(
            &info,
            &client,
            "reset",
            &regions,
            state.generation,
            deadline,
            period,
        );
        let (removed, shown) = tokio::try_join!(removal, shown)?;
        let waited = (shown.waited.is_some() || !removed.is_empty()).then(|| reset_at.elapsed());
        Ok((state, removed, waited))
    };
    let (state, removed, waited) = within(deadline, work).await?;

    match (deadline, waited) {
        (None, _) => progress("not waiting: web may still list paused hosts"),
        (Some(_), Some(waited)) => progress(format!(
            "web shows {} after {}",
            state.scenario,
            seconds(waited)
        )),
        (Some(_), None) => progress("no host runs an agent: nothing to wait for"),
    }
    if args.json {
        return print_json(&json!({
            "scenario": state.scenario,
            "generation": state.generation,
            "removed": removed,
            "waited_s": waited.map(|w| w.as_millis() as f64 / 1000.0),
        }));
    }
    let removed = if removed.is_empty() {
        String::new()
    } else {
        format!("; removed {} from web", removed.join(", "))
    };
    println!(
        "Reset {} to {}: generation {}{removed}.",
        stack.project(),
        state.scenario,
        state.generation
    );
    Ok(())
}
