// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue import <fixture-dir> --out <scenario-dir> [--name <n>]`.

use crate::cli::progress;
use crate::import;
use anyhow::Result;
use clap::Args;
use std::path::PathBuf;

#[derive(Args, Debug, Clone)]
pub struct ImportArgs {
    /// A photofinish fixture folder: `<agent_id>_<discovery_type>.json` files, as in web
    /// `test/fixtures/scenarios/<name>`.
    pub fixtures: PathBuf,
    /// The scenario folder to write: scenario.yaml, actions.yaml and tui.yaml.
    #[arg(long)]
    pub out: PathBuf,
    /// The scenario name. Defaults to the name of the fixture folder.
    #[arg(long)]
    pub name: Option<String>,
}

pub fn run(args: ImportArgs) -> Result<()> {
    let imported = import::import_dir(&args.fixtures, args.name.as_deref())?;
    import::write(&args.out, &imported)?;
    progress(format!(
        "imported {} into {}",
        args.fixtures.display(),
        args.out.display()
    ));
    Ok(())
}
