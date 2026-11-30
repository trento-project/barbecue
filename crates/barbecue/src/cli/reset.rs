// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue reset [<scenario>]`: puts the fleet of a stack back to its scenario as it loads,
//! and waits until web shows it. web's e2e tests call it at the start of every spec.
//!
//! The controller loads the scenario of the stack (stack.json) again. Another scenario is
//! refused: the hosts that it defines would get new identities, and web would keep the old
//! ones next to them. `<scenario>` may only name the stack's own scenario, by its folder or
//! its name. The hosts get the identities that `barbecue up` gave them: the salt is the name
//! of the scenario and the identities that it pins stay (`Identities::Fixed`). The model has
//! no `agent.stopped` mark after the load, so every stopped agent runs again. The hosts of a
//! paused include are paused again. A host that the scenario gained after `barbecue up` has
//! no container, and the reset refuses it. An agent restarts only when the reset changes its
//! agent ID or its launch settings, after a patch or an edit of the scenario. The other hosts
//! take the reset as new files, and their agents report it at their next discoveries.
//!
//! Then, within one bound (`--wait`, default 50 s) that starts with the command, two steps run
//! side by side:
//! - Every paused host whose agent ID the ledger of the stack (`agents.json`) holds first
//!   applies the reset, which stops its agent. Then each of them that web lists goes from web:
//!   web marks its heartbeat critical and the reset sends the DELETE. A host that registered
//!   just before its agent stopped goes too.
//! - The wait of the fleet commands, for every host with a running agent: the host applies
//!   the reset, and one discovery period plus a 2 s margin later web lists it with a passing
//!   heartbeat (on a collector stack: the controller holds a new payload of it). A host that a
//!   test removed from web comes back at the next discovery of its agent.
//!
//! `--no-wait` reloads only: it neither removes paused hosts from web nor waits.
//!
//! Exit codes (`exit`): 0 when web shows the fleet, 1 for a refusal before any change (no
//! stack, another scenario, a host without a container, a scenario that the controller cannot
//! load), 2 for any other error and at the end of the bound.

use super::exit::Refusal;
use super::wait::{self, Deadline, seconds};
use super::{ProjectArg, WaitArgs, print_json, progress, waited_s};
use crate::spec::model::parse_duration;
use crate::stack::registered;
use crate::stack::{ControllerClient, StackDir, StackInfo, compose, http_status};
use anyhow::{Context, Result};
use barbecue_core::agent;
use barbecue_core::api::Identities;
use clap::Args;
use reqwest::StatusCode;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// How often the reset asks web whether it can remove a paused host.
const EVERY: Duration = Duration::from_millis(500);

#[derive(Args, Debug)]
pub struct ResetArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// The scenario of the stack, by its folder or its name. Any other scenario is refused:
    /// start another stack for it.
    pub scenario: Option<String>,
    /// Print the result as JSON: `scenario`, `generation`, `removed` and `waited_s` (null
    /// without a wait).
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub wait: WaitArgs,
    /// Test only: the discovery period to wait for after the reset, instead of the longest
    /// discovery period of the agents (20 s).
    #[arg(long, hide = true)]
    pub discovery_period: Option<String>,
}

/// The folder and the name (the salt) of the stack's scenario. Refuses another scenario and a
/// host without a container in the stack.
fn scenario_of(
    stack: &StackDir,
    info: &StackInfo,
    requested: Option<&str>,
) -> Result<(String, String)> {
    let refuse = |message: String| -> anyhow::Error { Refusal(message).into() };
    let folder = info
        .scenario
        .file_name()
        .context("the scenario folder of the stack has no name")?
        .to_string_lossy()
        .into_owned();
    let (name, hosts) = barbecue_core::scenario::host_names(&info.scenario)
        .map_err(|e| refuse(format!("scenario {folder}: {e:#}")))?;
    if let Some(other) = requested.filter(|r| *r != folder && *r != name) {
        return Err(refuse(format!(
            "reset only returns a stack to its own scenario ({folder}); start another stack for \
             {other}"
        )));
    }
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

/// Removes from web the hosts of `leaving` (agent ID → host name) that it lists. Each first
/// applies `generation`, which stops its agent, so none registers after the listing. Then web
/// marks its heartbeat critical and takes the DELETE. Returns the names of the hosts that web
/// removed, sorted.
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
    let late = |why: String| anyhow::anyhow!("reset: after {}, {why}", seconds(deadline.bound));
    loop {
        let behind: Vec<String> = client
            .hosts()
            .await?
            .into_iter()
            .filter(|h| leaving.contains_key(&h.agent_id))
            .filter(|h| h.synced_generation.is_none_or(|g| g < generation))
            .map(|h| h.name)
            .collect();
        if behind.is_empty() {
            break;
        }
        if Instant::now() >= deadline.at {
            return Err(late(format!(
                "{} did not apply generation {generation} of the controller, so their agents \
                 may still run",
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
    // Web lists them now or never again: their agents stopped.
    let ids: BTreeSet<String> = leaving.keys().cloned().collect();
    let removed = registered::deregister_until(&trento, &ids, deadline.at, EVERY, &still).await?;
    let mut names: Vec<String> = removed
        .into_iter()
        .map(|r| leaving.get(&r.id).cloned().unwrap_or(r.hostname))
        .collect();
    names.sort();
    if !names.is_empty() {
        progress(format!(
            "removed {} from web: paused after the reset",
            names.join(", ")
        ));
    }
    Ok(names)
}

pub async fn run(args: ResetArgs) -> Result<()> {
    let deadline = args.wait.bound()?.map(Deadline::after);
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
    let (state, removed, waited) = wait::within("reset", deadline, work).await?;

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
            "waited_s": waited_s(waited),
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
