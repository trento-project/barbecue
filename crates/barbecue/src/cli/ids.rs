// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue ids <scenario-dir>`: the IDs that web shows for a scenario, so that a test author
//! does not hard-code them. It reads the scenario only and needs no stack.

use super::print_json;
use anyhow::Result;
use barbecue_core::identity::web_ids;
use barbecue_core::model::Scenario;
use clap::Args;
use std::path::PathBuf;

#[derive(Args, Debug, Clone)]
pub struct IdsArgs {
    /// The scenario folder.
    pub scenario: PathBuf,
    /// The template library. Defaults to `<scenario>/../../templates`, as `up` does.
    #[arg(long)]
    pub templates: Option<PathBuf>,
    /// Print JSON instead of YAML.
    #[arg(long)]
    pub json: bool,
}

pub fn run(args: IdsArgs) -> Result<()> {
    let templates = args
        .templates
        .unwrap_or_else(|| args.scenario.join("../../templates"));
    let scenario = Scenario::load(&args.scenario, &templates, None)?;
    let ids = web_ids(&scenario.model)?;
    if args.json {
        print_json(&ids)
    } else {
        print!("{}", serde_yaml_ng::to_string(&ids)?);
        Ok(())
    }
}
