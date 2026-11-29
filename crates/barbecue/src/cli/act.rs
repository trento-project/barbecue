// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue act <action>`: apply a named action of the scenario.
//!
//! A refusal (exit 1) changes nothing: an unknown action (404) and an action whose patches
//! fail to apply (400, the controller applies them all or none). Any other error exits 2.
//!
//! `--wait` waits for the immediate part of the action only. The hosts to wait for come from
//! the difference between the model read just before the action and the model that the action
//! returns, so a change from another command between the two can widen or narrow them. A
//! deferred effect (`after:`) may fire later or never within the bound, so it is not waited
//! for: the output says how many deferred effects are pending.

use super::exit::Refusal;
use super::wait::{self, seconds};
use super::{ProjectArg, print_json, progress};
use crate::spec::model::parse_duration;
use crate::stack::{StackDir, http_status};
use anyhow::{Context, Result};
use barbecue_core::model::Patch;
use clap::Args;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::time::Duration;

/// The default bound of `--wait`: web's e2e tests give `loadScenario` 60 s.
const DEFAULT_WAIT: &str = "50s";

#[derive(Args, Debug)]
pub struct ActArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// The action name from the scenario's `actions.yaml`, for example `failover`.
    pub action: String,
    /// Print the result as JSON.
    #[arg(long)]
    pub json: bool,
    /// Wait until web shows the change on the hosts that it touches, at most this long
    /// (default 50s). Without a Trento server, until the controller holds new payloads. It
    /// waits for the immediate part of the action only, not for deferred effects, and a
    /// change from another command between the two reads of the model can widen or narrow the
    /// hosts it waits for.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = DEFAULT_WAIT, value_name = "TIMEOUT")]
    pub wait: Option<String>,
    /// Do not wait.
    #[arg(long, conflicts_with = "wait")]
    pub no_wait: bool,
    /// The discovery period to wait for, instead of the longest period of the discovery
    /// types that the action touches.
    #[arg(long, hide = true)]
    pub discovery_period: Option<String>,
}

/// The bound of the wait: `--wait[=<timeout>]`, the default without a flag. `None`: no wait.
fn wait_bound(args: &ActArgs) -> Result<Option<Duration>> {
    if args.no_wait {
        return Ok(None);
    }
    let text = args.wait.as_deref().unwrap_or(DEFAULT_WAIT);
    Ok(Some(parse_duration(text).context("--wait")?))
}

/// What an action changed, as patches that name the touched areas: the values are not used,
/// only the paths. A host or cluster that appeared or went away is a change of its own item.
fn changes(before: &Value, after: &Value) -> Vec<Patch> {
    let touched = |path: String| Patch::Unset { path };
    let mut out = Vec::new();
    let empty = serde_json::Map::new();
    let (b, a) = (
        before.as_object().unwrap_or(&empty),
        after.as_object().unwrap_or(&empty),
    );
    let keys: BTreeSet<&String> = b.keys().chain(a.keys()).collect();
    for key in keys {
        let (old, new) = (b.get(key), a.get(key));
        if old == new {
            continue;
        }
        let list = |v: Option<&Value>| v.and_then(Value::as_array).cloned().unwrap_or_default();
        let named = |item: &Value| item.get("name").and_then(Value::as_str).map(str::to_string);
        if key != "hosts" && key != "clusters" {
            out.push(touched(key.clone()));
            continue;
        }
        let (old, new) = (list(old), list(new));
        let names: BTreeSet<String> = old.iter().chain(&new).filter_map(named).collect();
        for name in names {
            let find = |items: &[Value]| {
                items
                    .iter()
                    .find(|i| named(i) == Some(name.clone()))
                    .cloned()
            };
            let (o, n) = (find(&old), find(&new));
            if o == n {
                continue;
            }
            match (
                o.as_ref().and_then(Value::as_object),
                n.as_ref().and_then(Value::as_object),
            ) {
                (Some(o), Some(n)) => {
                    let fields: BTreeSet<&String> = o.keys().chain(n.keys()).collect();
                    for field in fields.into_iter().filter(|f| o.get(*f) != n.get(*f)) {
                        out.push(touched(format!("{key}[name={name}].{field}")));
                    }
                }
                _ => out.push(touched(format!("{key}[name={name}]"))),
            }
        }
    }
    out
}

pub async fn run(args: ActArgs) -> Result<()> {
    let stack = StackDir::open(&args.project.project)?;
    let bound = wait_bound(&args)?;
    let client = stack.controller()?;
    let before = client.state().await?.model;
    let state = match client.action(&args.action).await {
        Ok(state) => state,
        Err(e)
            if matches!(
                http_status(&e),
                Some(StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST)
            ) =>
        {
            return Err(Refusal(format!("{e:#}")).into());
        }
        Err(e) => return Err(e),
    };
    if let Some(bound) = bound {
        let info = stack.read_info()?;
        let regions = wait::regions_of(&changes(&before, &state.model), &state.model);
        let waited = match &args.discovery_period {
            Some(text) => {
                let period = parse_duration(text).context("--discovery-period")?;
                let what = format!("act {}", args.action);
                wait::wait_with(
                    &info,
                    &client,
                    &what,
                    &regions,
                    state.generation,
                    bound,
                    period,
                )
                .await?
            }
            None => {
                wait::wait_for_change(&info, &client, &regions, state.generation, bound).await?
            }
        };
        match waited.waited {
            Some(waited) => progress(format!(
                "web shows {} after {}",
                args.action,
                seconds(waited)
            )),
            None => progress(format!(
                "{} touches no host with a running agent: nothing to wait for",
                args.action
            )),
        }
    }
    let pending = state.pending.len();
    if args.json {
        return print_json(&json!({
            "action": args.action,
            "scenario": state.scenario,
            "generation": state.generation,
            "pending": pending,
        }));
    }
    let deferred = if pending > 0 {
        format!("; {pending} deferred effects pending")
    } else {
        String::new()
    };
    println!(
        "Applied {} to {}: generation {}{deferred}.",
        args.action, state.scenario, state.generation
    );
    Ok(())
}
