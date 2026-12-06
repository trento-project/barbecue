// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue status`: the hosts of a stack, as the controller and Trento see them.

use super::{ProjectArg, print_json};
use crate::stack::{CallQuery, StackDir};
use anyhow::Result;
use clap::Args;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Args, Debug)]
pub struct StatusArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// Print the result as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Serialize)]
struct Status {
    project: String,
    scenario: String,
    salt: String,
    generation: u64,
    unmatched_calls: usize,
    server_url: Option<String>,
    /// Why the Trento columns are empty, when they are.
    trento_error: Option<String>,
    hosts: Vec<HostStatus>,
}

#[derive(Serialize)]
struct HostStatus {
    name: String,
    ip: String,
    agent_id: String,
    registered: Option<bool>,
    heartbeat: Option<String>,
}

pub async fn run(args: StatusArgs) -> Result<()> {
    let stack = StackDir::open(&args.project.project)?;
    let info = stack.read_info()?;
    let controller = stack.controller()?;
    let state = controller.state().await?;
    let hosts = controller.hosts().await?;
    let unmatched = controller
        .calls(&CallQuery {
            unmatched: true,
            ..CallQuery::default()
        })
        .await?
        .len();

    let (trento_hosts, trento_error) = match trento_hosts(&info).await {
        Ok(found) => (Some(found), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    let status = Status {
        project: info.project.clone(),
        scenario: state.scenario,
        salt: state.salt,
        generation: state.generation,
        unmatched_calls: unmatched,
        server_url: info.server_url.clone(),
        trento_error,
        hosts: hosts
            .into_iter()
            .map(|h| {
                let seen = trento_hosts.as_ref().map(|t| t.get(&h.agent_id));
                HostStatus {
                    registered: seen.map(|s| s.is_some()),
                    heartbeat: seen.flatten().and_then(|t| {
                        t.get("heartbeat")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    }),
                    name: h.name,
                    ip: h.ip,
                    agent_id: h.agent_id,
                }
            })
            .collect(),
    };
    if args.json {
        return print_json(&status);
    }
    println!(
        "Scenario {} (salt {}), generation {}, unmatched calls {}",
        status.scenario, status.salt, status.generation, status.unmatched_calls
    );
    if let Some(error) = &status.trento_error {
        println!("Trento: {error}");
    }
    println!(
        "{:<10} {:<15} {:<36}  {:<12} HEARTBEAT",
        "HOST", "IP", "AGENT ID", "TRENTO"
    );
    for h in &status.hosts {
        let registered = match h.registered {
            Some(true) => "registered",
            Some(false) => "missing",
            None => "unknown",
        };
        println!(
            "{:<10} {:<15} {:<36}  {:<12} {}",
            h.name,
            h.ip,
            h.agent_id,
            registered,
            h.heartbeat.as_deref().unwrap_or("-")
        );
    }
    Ok(())
}

/// Trento's hosts by ID.
async fn trento_hosts(info: &crate::stack::StackInfo) -> Result<BTreeMap<String, Value>> {
    let trento = info.trento().await?;
    Ok(trento
        .hosts()
        .await?
        .into_iter()
        .filter_map(|h| {
            let id = h.get("id").and_then(Value::as_str)?.to_string();
            Some((id, h))
        })
        .collect())
}
