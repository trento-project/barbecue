// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue act <action>`: apply a named action of the scenario.

use super::{ProjectArg, print_json};
use crate::stack::StackDir;
use anyhow::Result;
use clap::Args;
use serde_json::json;

#[derive(Args, Debug)]
pub struct ActArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// The action name from the scenario's `actions.yaml`, for example `failover`.
    pub action: String,
    /// Print the result as JSON.
    #[arg(long)]
    pub json: bool,
}

pub async fn run(args: ActArgs) -> Result<()> {
    let stack = StackDir::open(&args.project.project)?;
    let state = stack.controller()?.action(&args.action).await?;
    if args.json {
        return print_json(&json!({
            "action": args.action,
            "scenario": state.scenario,
            "generation": state.generation,
        }));
    }
    println!(
        "Applied {} to {}: generation {}.",
        args.action, state.scenario, state.generation
    );
    Ok(())
}
