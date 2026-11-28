// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue photofinish <entry>`: puts the stack in the state of a photofinish entry of web
//! 3.2.0 (`.photofinish.toml`).
//!
//! The catalog `photofinish.yaml` beside the scenario folder of the stack names, for each
//! entry, the scenarios that run it, its named action and its regions: the payloads that it
//! sets. The command gives those regions the values of the scenario after a reset, then
//! applies the action. What an earlier entry set in another region stays, as photofinish
//! replaces only the last payload of a host and type. The agents send the new payloads at
//! their next discovery.

use super::{ProjectArg, print_json, progress};
use crate::controller;
use crate::import::photofinish::{CATALOG, Catalog};
use crate::stack::StackDir;
use anyhow::{Context, Result, bail};
use clap::Args;
use serde_json::json;
use std::path::PathBuf;

#[derive(Args, Debug)]
pub struct PhotofinishArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// The entry name, as in `.photofinish.toml` of web 3.2.0, for example
    /// `sap-systems-overview-NWD-00-absent`. The command line of photofinish works too:
    /// `run --url <url> <entry> [<api key>]`, where `run`, the URL and the key are ignored.
    #[arg(required = true, num_args = 1..=3, value_name = "ENTRY")]
    pub words: Vec<String>,
    /// Ignored: the URL that photofinish posts to. The fake agents send to their own server.
    #[arg(long, hide = true)]
    pub url: Option<String>,
    /// The template library of the stack. The base model of the scenario comes from it.
    #[arg(long, default_value = "templates")]
    pub templates: PathBuf,
    /// The catalog of the entries. Defaults to `photofinish.yaml` beside the scenario folder
    /// of the stack (scenarios/photofinish/photofinish.yaml).
    #[arg(long)]
    pub catalog: Option<PathBuf>,
    /// Print the result as JSON.
    #[arg(long)]
    pub json: bool,
}

/// The entry of the words: `<entry>`, or photofinish's `run <entry> [<api key>]`.
fn entry_of(words: &[String]) -> Result<&str> {
    let rest = match words {
        [first, rest @ ..] if first == "run" && !rest.is_empty() => rest,
        all => all,
    };
    match rest {
        [entry] => Ok(entry),
        // photofinish takes the API key of web after the entry.
        [entry, _key] if words.first().is_some_and(|w| w == "run") => Ok(entry),
        _ => bail!(
            "expected `<entry>` or `run [--url <url>] <entry> [<api key>]`, got {}",
            words.join(" ")
        ),
    }
}

pub async fn run(args: PhotofinishArgs) -> Result<()> {
    let entry = entry_of(&args.words)?.to_string();
    let stack = StackDir::open(&args.project.project)?;
    let info = stack.read_info()?;
    let catalog_path = match &args.catalog {
        Some(path) => path.clone(),
        None => info
            .scenario
            .parent()
            .context("the scenario folder of the stack has no parent")?
            .join(CATALOG),
    };
    let catalog = Catalog::load(&catalog_path)?;
    let scenario = info
        .scenario
        .file_name()
        .context("the scenario folder of the stack has no name")?
        .to_string_lossy()
        .into_owned();
    let client = stack.controller()?;
    let state = client.state().await?;
    let subnet = info.subnet.parse().context("the subnet of the stack")?;
    let base = controller::reset_model(
        &info.scenario,
        &args.templates,
        Some(&state.salt),
        Some(subnet),
    )
    .with_context(|| format!("loading the scenario {}", info.scenario.display()))?;
    let plan = catalog.plan(&entry, &scenario, &base, &state.model)?;
    if plan.reset {
        progress(format!(
            "{entry} is a whole fleet of {scenario}: resetting the stack"
        ));
        client.reload().await?;
    }
    if !plan.restore.is_empty() {
        progress(format!(
            "giving {} values of {} their base values",
            plan.restore.len(),
            entry
        ));
        client.patches(&plan.restore).await?;
    }
    let state = client.action(&plan.action).await?;
    if args.json {
        return print_json(&json!({
            "entry": entry,
            "scenario": state.scenario,
            "action": plan.action,
            "reset": plan.reset,
            "restored": plan.restore.len(),
            "generation": state.generation,
        }));
    }
    let how = if plan.reset {
        "after a reset".to_string()
    } else {
        format!("{} values restored", plan.restore.len())
    };
    println!(
        "Applied photofinish entry {entry} to {}: {how}, action {}, generation {}.",
        state.scenario, plan.action, state.generation
    );
    Ok(())
}
