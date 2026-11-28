// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue import <fixture-dir> --out <scenario-dir> [--name <n>]`, and
//! `barbecue import <fixture-root> --photofinish --out <scenarios-root>`.

use crate::cli::progress;
use crate::import::{self, photofinish};
use anyhow::Result;
use clap::Args;
use std::path::PathBuf;

#[derive(Args, Debug, Clone)]
pub struct ImportArgs {
    /// A photofinish fixture folder: `<agent_id>_<discovery_type>.json` files, as in web
    /// `test/fixtures/scenarios/<name>`. With --photofinish, the folder of all of them, with
    /// the `photofinish.yaml` that scripts/import_photofinish.py writes.
    pub fixtures: PathBuf,
    /// The scenario folder to write: scenario.yaml, actions.yaml, tui.yaml and ids.yaml. With
    /// --photofinish, the folder of the scenarios (scenarios/photofinish).
    #[arg(long)]
    pub out: PathBuf,
    /// The scenario name. Defaults to the name of the fixture folder.
    #[arg(long, conflicts_with = "photofinish")]
    pub name: Option<String>,
    /// Import every photofinish entry: the scenarios, their named actions and the catalog of
    /// `barbecue photofinish`.
    #[arg(long)]
    pub photofinish: bool,
}

pub fn run(args: ImportArgs) -> Result<()> {
    if args.photofinish {
        let generated = photofinish::generate(&args.fixtures)?;
        photofinish::write(&generated, &args.out)?;
        progress(format!(
            "imported {} scenarios from {}",
            generated.scenarios.len(),
            args.fixtures.display()
        ));
        return Ok(());
    }
    let imported = import::import_dir(&args.fixtures, args.name.as_deref())?;
    import::write(&args.out, &imported)?;
    progress(format!(
        "imported {} into {}",
        args.fixtures.display(),
        args.out.display()
    ));
    Ok(())
}
