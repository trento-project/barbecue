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

use super::exit::Refusal;
use super::{ProjectArg, print_json};
use crate::stack::StackDir;
use anyhow::Result;
use barbecue_core::model::Patch;
use clap::{Args, Subcommand};
use serde_json::json;

#[derive(Args, Debug)]
pub struct AgentArgs {
    #[command(subcommand)]
    pub command: AgentCommand,
}

#[derive(Subcommand, Debug)]
pub enum AgentCommand {
    /// Stop the agents: no heartbeat, no discovery, until they start again.
    Stop(Targets),
    /// Start the agents again.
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
    /// Print the result as JSON.
    #[arg(long)]
    pub json: bool,
}

pub async fn run(args: AgentArgs) -> Result<()> {
    let (targets, stop) = match &args.command {
        AgentCommand::Stop(t) => (t, true),
        AgentCommand::Start(t) => (t, false),
    };
    let stack = StackDir::open(&targets.project.project)?;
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
    if targets.json {
        return print_json(&json!({
            verb: names,
            "generation": state.generation,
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
