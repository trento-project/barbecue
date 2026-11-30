// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue agent stop|start <host or agent ID>... | --all`: stops or starts the agents of
//! fake hosts through `agent.running` in the model.
//!
//! A stopped agent sends neither heartbeats nor discovery payloads: web marks the host as
//! critical after its heartbeat timeout, and a deregistered host stays deregistered until its
//! agent runs again. web's e2e heartbeat tasks name agents by ID, so both forms work. A stop
//! also sets `agent.stopped`, so a later photofinish entry keeps the agent stopped (a restore
//! entry starts it).
//!
//! The command waits by default (`--wait[=<t>]`, 50 s; `--no-wait`): until every host applied
//! the change, then, on a stack with a Trento server, a stop until web lists none of the hosts
//! with a passing heartbeat (web refuses to deregister a host whose heartbeat is recent) and
//! a start until web lists each of them with a passing heartbeat. On a collector stack it
//! waits for the hosts only. A timeout exits 2 and names the hosts.
//!
//! Why "not passing" is enough before a DELETE: web refuses a deregistration (`host_alive`)
//! while its last heartbeat is younger than the heartbeat interval (5 s) plus
//! `deregistration_debounce`, which is 0 in web's shipped configuration (config/config.exs:133,
//! enrich_request_host_deregistration.ex). It marks a host critical once its last heartbeat is
//! older than the interval plus a 1 s tolerance (lib/trento/heartbeats.ex:70-83). So a host
//! that web shows as critical can go. A web configuration with a debounce above that 1 s
//! tolerance breaks this.

use super::exit::Refusal;
use super::wait::{self, Deadline, seconds};
use super::{ProjectArg, WaitArgs, print_json, progress, waited_s};
use crate::stack::{ControllerClient, StackDir, StackInfo};
use anyhow::Result;
use barbecue_core::api::HostInfo;
use barbecue_core::model::Patch;
use clap::{Args, Subcommand};
use serde_json::json;
use std::time::{Duration, Instant};

#[derive(Args, Debug)]
pub struct AgentArgs {
    #[command(subcommand)]
    pub command: AgentCommand,
}

#[derive(Subcommand, Debug)]
pub enum AgentCommand {
    /// Stop the agents: no heartbeat, no discovery, until they start again.
    ///
    /// Waits until the hosts applied the change and web lists none of them with a passing
    /// heartbeat, so that web lets a test deregister them. Without a Trento server, until the
    /// hosts applied the change. A timeout exits 2.
    Stop(Targets),
    /// Start the agents again.
    ///
    /// Waits until the hosts applied the change and web lists each of them with a passing
    /// heartbeat. Without a Trento server, until the hosts applied the change. A timeout
    /// exits 2.
    Start(Targets),
}

#[derive(Args, Debug)]
pub struct Targets {
    #[command(flatten)]
    pub project: ProjectArg,
    /// Host names or agent IDs of the stack.
    #[arg(required_unless_present = "all", conflicts_with = "all")]
    pub agents: Vec<String>,
    /// Every host of the stack.
    #[arg(long)]
    pub all: bool,
    /// Print the result as JSON: the hosts, `generation` and `waited_s` (null without a
    /// wait).
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub wait: WaitArgs,
}

pub async fn run(args: AgentArgs) -> Result<()> {
    let (targets, stop) = match &args.command {
        AgentCommand::Stop(t) => (t, true),
        AgentCommand::Start(t) => (t, false),
    };
    let stack = StackDir::open(&targets.project.project)?;
    // The bound starts with the command, and the command ends soon after it.
    let deadline = targets.wait.bound()?.map(Deadline::after);
    let what = if stop { "agent stop" } else { "agent start" };
    let (names, generation, waited) = wait::within(
        what,
        deadline,
        change_agents(&stack, targets, stop, deadline),
    )
    .await?;
    let verb = if stop { "stopped" } else { "started" };
    if targets.json {
        return print_json(&json!({
            verb: names,
            "generation": generation,
            "waited_s": waited_s(waited),
        }));
    }
    println!(
        "{} the agents of {}: generation {}.",
        if stop { "Stopped" } else { "Started" },
        names.join(", "),
        generation
    );
    Ok(())
}

/// Stops or starts the agents of the targets, and waits for web until `deadline`. The names
/// of the hosts, the generation of the change and how long the wait took.
async fn change_agents(
    stack: &StackDir,
    targets: &Targets,
    stop: bool,
    deadline: Option<Deadline>,
) -> Result<(Vec<String>, u64, Option<Duration>)> {
    let client = stack.controller()?;
    let hosts = client.hosts().await?;
    let names: Vec<String> = if targets.all {
        hosts.iter().map(|h| h.name.clone()).collect()
    } else {
        let mut names = Vec::new();
        let mut unknown = Vec::new();
        for wanted in &targets.agents {
            match hosts
                .iter()
                .find(|h| h.name == *wanted || h.agent_id == *wanted)
            {
                Some(host) => names.push(host.name.clone()),
                None => unknown.push(wanted.as_str()),
            }
        }
        if !unknown.is_empty() {
            return Err(Refusal(format!(
                "no host or agent ID {} in the stack (hosts: {})",
                unknown.join(", "),
                hosts
                    .iter()
                    .map(|h| h.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .into());
        }
        names
    };
    // `agent.stopped` marks an explicit stop: a photofinish entry keeps such an agent
    // stopped, and starts a paused one (demo) that it adds.
    let patches: Vec<Patch> = names
        .iter()
        .flat_map(|name| {
            let running = format!("hosts[name={name}].agent.running");
            let stopped = format!("hosts[name={name}].agent.stopped");
            if stop {
                vec![
                    Patch::Set {
                        path: running,
                        value: json!(false),
                    },
                    Patch::Set {
                        path: stopped,
                        value: json!(true),
                    },
                ]
            } else {
                vec![
                    Patch::Unset { path: running },
                    Patch::Unset { path: stopped },
                ]
            }
        })
        .collect();
    let state = client.patches(&patches).await?;
    let waited = match deadline {
        Some(deadline) => {
            let info = stack.read_info()?;
            let change = Change {
                hosts: &hosts,
                names: &names,
                stop,
                generation: state.generation,
            };
            let waited = wait_for_web(&info, &client, &change, deadline).await?;
            progress(format!(
                "{} after {}",
                if info.collector {
                    "the hosts applied the change"
                } else if stop {
                    "web shows no passing heartbeat"
                } else {
                    "web shows the heartbeats passing"
                },
                seconds(waited)
            ));
            Some(waited)
        }
        None => None,
    };
    Ok((names, state.generation, waited))
}

/// A stop or a start of the agents of `names`, as generation `generation` of the controller.
struct Change<'a> {
    /// The hosts of the stack, for their agent IDs.
    hosts: &'a [HostInfo],
    names: &'a [String],
    stop: bool,
    generation: u64,
}

/// Waits until the hosts of the change applied its generation, then, on a stack with a Trento
/// server, until web lists none of them with a passing heartbeat (stop) or each of them with
/// a passing heartbeat (start), until `deadline`. How long it waited.
async fn wait_for_web(
    info: &StackInfo,
    client: &ControllerClient,
    change: &Change<'_>,
    deadline: Deadline,
) -> Result<Duration> {
    let start = Instant::now();
    let what = if change.stop {
        "agent stop"
    } else {
        "agent start"
    };
    let late = |why: String| anyhow::anyhow!("{what}: after {}, {why}", seconds(deadline.bound));
    wait::wait_synced(client, change.names, change.generation, deadline.at, &late).await?;
    if info.collector {
        return Ok(start.elapsed());
    }
    let trento = info.trento().await?;
    loop {
        let wrong: Vec<String> = wait::web_heartbeats(&trento, change.hosts, change.names)
            .await?
            .into_iter()
            // A host that web does not list has no passing heartbeat either.
            .filter(|(_, heartbeat)| (heartbeat.as_deref() == Some("passing")) == change.stop)
            .map(|(name, heartbeat)| wait::heartbeat_of(name, heartbeat.as_deref()))
            .collect();
        if wrong.is_empty() {
            return Ok(start.elapsed());
        }
        if Instant::now() >= deadline.at {
            let shows = if change.stop {
                "web still shows these hosts with a passing heartbeat"
            } else {
                "web does not show these hosts with a passing heartbeat"
            };
            return Err(late(format!("{shows}: {}", wrong.join(", "))));
        }
        tokio::time::sleep(Duration::from_millis(1000)).await;
    }
}
