// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue set <path> <json>`: sets one value of the model of the stack, then waits for web
//! like `act`.
//!
//! The value is JSON and is stored as it is: it is not a template, so `{{` in a text stays.
//! A value that is not JSON and a path that the controller refuses exit 1 and change
//! nothing. Any other error exits 2.

use super::act::{refused, wait_for_web};
use super::exit::Refusal;
use super::wait::{self, Deadline};
use super::{ProjectArg, WaitArgs, print_json, waited_s};
use crate::stack::StackDir;
use anyhow::Result;
use barbecue_core::model::Patch;
use clap::Args;
use serde_json::{Value, json};

#[derive(Args, Debug)]
pub struct SetArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// The path in the model, for example `hosts[name=node01].saptune.solution`.
    pub path: String,
    /// The value as JSON, for example '"HANA"' (text needs the quotes), 3, false, null or
    /// '{"tuning": "not-tuned"}'. It is not a template.
    #[arg(allow_hyphen_values = true)]
    pub value: String,
    /// Print the result as JSON: `path`, `generation` and `waited_s` (null without a wait).
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub wait: WaitArgs,
    /// The discovery period to wait for, instead of the longest period of the discovery
    /// types that the path touches.
    #[arg(long, hide = true)]
    pub discovery_period: Option<String>,
}

pub async fn run(args: SetArgs) -> Result<()> {
    let stack = StackDir::open(&args.project.project)?;
    // The bound starts with the command, and the command ends soon after it.
    let deadline = args.wait.bound()?.map(Deadline::after);
    let value: Value = serde_json::from_str(&args.value).map_err(|e| {
        Refusal(format!(
            "the value {:?} is not JSON ({e}): text needs quotes, for example '\"HANA\"'",
            args.value
        ))
    })?;
    let client = stack.controller()?;
    let what = format!("set {}", args.path);
    let work = async {
        let before = client.state().await?.model;
        let patch = Patch::Set {
            path: args.path.clone(),
            value,
        };
        let state = refused(client.patches(&[patch]).await)?;
        let waited = wait_for_web(
            &stack,
            &client,
            &what,
            &before,
            &state,
            deadline,
            args.discovery_period.as_deref(),
        )
        .await?;
        Ok((state, waited))
    };
    let (state, waited) = wait::within(&what, deadline, work).await?;
    if args.json {
        return print_json(&json!({
            "path": args.path,
            "generation": state.generation,
            "waited_s": waited_s(waited),
        }));
    }
    println!(
        "Set {} in {}: generation {}.",
        args.path, state.scenario, state.generation
    );
    Ok(())
}
