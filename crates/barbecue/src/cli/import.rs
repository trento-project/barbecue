// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue import <fixture-dir> --out <scenario-dir> [--name <n>]`, and
//! `barbecue import <fixture-root> --photofinish --out <scenarios-root> --specs <specs-root>`.

use crate::cli::progress;
use crate::import::{self, photofinish};
use anyhow::{Context, Result};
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
    /// Import every photofinish entry: the scenarios, their named actions, the catalog of
    /// `barbecue photofinish` and the specs.
    #[arg(long, requires = "specs")]
    pub photofinish: bool,
    /// With --photofinish, the folder of the specs (specs/photofinish).
    #[arg(long, requires = "photofinish")]
    pub specs: Option<PathBuf>,
    /// With --photofinish, the template library: the actions are differences of the models
    /// with their baselines, as a stack loads them. Defaults to `BARBECUE_TEMPLATES`, then to
    /// `templates/` two levels above --out (as for scenarios/photofinish), then to the
    /// templates built into barbecue.
    #[arg(long)]
    pub templates: Option<PathBuf>,
}

pub fn run(args: ImportArgs) -> Result<()> {
    if args.photofinish {
        let specs = args.specs.clone().context("--photofinish needs --specs")?;
        let templates = crate::templates::resolve(args.templates.as_deref(), &args.out)?;
        let generated = photofinish::generate(&args.fixtures, &specs, &args.out, templates.path())?;
        photofinish::write(&generated, &args.out, &specs)?;
        progress(format!(
            "imported {} scenarios and {} specs from {}",
            generated.scenarios.len(),
            generated.specs.len(),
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
