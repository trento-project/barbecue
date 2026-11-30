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

use super::exit::Refusal;
use super::wait::seconds;
use super::{ProjectArg, WaitArgs, print_json, progress, waited_s};
use crate::stack::{ControllerClient, StackDir, StackInfo};
use anyhow::Result;
use barbecue_core::api::HostInfo;
use barbecue_core::model::Patch;
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use std::collections::BTreeMap;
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
    let bound = targets.wait.bound()?;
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
    let verb = if stop { "stopped" } else { "started" };
    let waited = match bound {
        Some(bound) => {
            let info = stack.read_info()?;
            let change = Change {
                hosts: &hosts,
                names: &names,
                stop,
                generation: state.generation,
            };
            let waited = wait_for_web(&info, &client, &change, bound).await?;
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
    if targets.json {
        return print_json(&json!({
            verb: names,
            "generation": state.generation,
            "waited_s": waited_s(waited),
        }));
    }
    println!(
        "{} the agents of {}: generation {}.",
        if stop { "Stopped" } else { "Started" },
        names.join(", "),
        state.generation
    );
    Ok(())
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
/// a passing heartbeat (start). At most `bound`. How long it waited.
async fn wait_for_web(
    info: &StackInfo,
    client: &ControllerClient,
    change: &Change<'_>,
    bound: Duration,
) -> Result<Duration> {
    let start = Instant::now();
    let deadline = start + bound;
    let what = if change.stop {
        "agent stop"
    } else {
        "agent start"
    };
    let late = |why: String| anyhow::anyhow!("{what}: after {}, {why}", seconds(bound));
    loop {
        let synced = client.hosts().await?;
        let behind: Vec<&str> = change
            .names
            .iter()
            .filter(|name| {
                synced
                    .iter()
                    .find(|h| h.name == **name)
                    .is_none_or(|h| h.synced_generation.is_none_or(|g| g < change.generation))
            })
            .map(String::as_str)
            .collect();
        if behind.is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            return Err(late(format!(
                "{} did not apply generation {} of the controller",
                behind.join(", "),
                change.generation
            )));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    if info.collector {
        return Ok(start.elapsed());
    }
    let trento = info.trento().await?;
    let ids: BTreeMap<&str, &str> = change
        .hosts
        .iter()
        .map(|h| (h.name.as_str(), h.agent_id.as_str()))
        .collect();
    loop {
        let listed = trento.hosts().await?;
        let mut wrong = Vec::new();
        for name in change.names {
            let id = ids.get(name.as_str()).copied().unwrap_or_default();
            let heartbeat = listed
                .iter()
                .find(|h| h.get("id").and_then(Value::as_str) == Some(id))
                .map(|h| {
                    h.get("heartbeat")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                });
            // A host that web does not list has no passing heartbeat either.
            if (heartbeat == Some("passing")) == change.stop {
                wrong.push(format!(
                    "{name} ({})",
                    heartbeat.unwrap_or("not registered")
                ));
            }
        }
        if wrong.is_empty() {
            return Ok(start.elapsed());
        }
        if Instant::now() >= deadline {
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
