// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue calls`: the calls the agents made, from the controller's call log.

use super::{ProjectArg, print_json};
use crate::stack::{CallQuery, StackDir};
use anyhow::Result;
use barbecue_core::api::{CallKind, CallRecord};
use clap::Args;
use std::time::Duration;

#[derive(Args, Debug)]
pub struct CallsArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// Keep printing new calls until Ctrl-C.
    #[arg(long)]
    pub follow: bool,
    /// Only calls that no rule answered.
    #[arg(long)]
    pub unmatched: bool,
    /// Only the calls of this host.
    #[arg(long)]
    pub host: Option<String>,
    /// Print JSON: one list, or one object per line with `--follow`.
    #[arg(long)]
    pub json: bool,
}

pub async fn run(args: CallsArgs) -> Result<()> {
    let stack = StackDir::open(&args.project.project)?;
    let controller = stack.controller()?;
    let mut query = CallQuery {
        after: None,
        host: args.host.clone(),
        unmatched: args.unmatched,
    };
    let calls = controller.calls(&query).await?;
    if args.json && !args.follow {
        return print_json(&calls);
    }
    let mut last = print_calls(&calls, args.json)?;
    if !args.follow {
        if calls.is_empty() && !args.json {
            eprintln!("barbecue: no calls");
        }
        return Ok(());
    }
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => return Ok(()),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        query.after = last.or(query.after);
        let calls = controller.calls(&query).await?;
        last = print_calls(&calls, args.json)?.or(last);
    }
}

/// Prints the calls and returns the last sequence number.
fn print_calls(calls: &[CallRecord], json: bool) -> Result<Option<u64>> {
    for call in calls {
        if json {
            println!("{}", serde_json::to_string(call)?);
        } else {
            println!("{}", line(call));
        }
    }
    Ok(calls.last().map(|c| c.seq))
}

fn line(call: &CallRecord) -> String {
    let kind = match call.kind {
        CallKind::Exec => "exec",
        CallKind::Soap => "soap",
        CallKind::Effect => "effect",
    };
    let answer = match (&call.rule, call.exit_code) {
        (Some(rule), Some(code)) => format!("{rule} ({code})"),
        (Some(rule), None) => rule.clone(),
        (None, Some(code)) => format!("NO RULE ({code})"),
        (None, None) => "NO RULE".into(),
    };
    format!(
        "{:>6} {} {:<8} {} {}  -> {}",
        call.seq, call.at, call.host, kind, call.summary, answer
    )
}
