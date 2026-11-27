// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue down`: stop and remove the containers of a stack.

use super::{ProjectArg, print_json, progress};
use crate::stack::{StackDir, compose};
use anyhow::{Result, ensure};
use clap::Args;
use serde_json::json;

#[derive(Args, Debug)]
pub struct DownArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// Also remove the volumes: the Trento database, the broker data and the checks.
    #[arg(long)]
    pub volumes: bool,
    /// Print the result as JSON.
    #[arg(long)]
    pub json: bool,
}

pub fn run(args: DownArgs) -> Result<()> {
    let stack = StackDir::open(&args.project.project)?;
    let file = stack.compose_file();
    ensure!(
        file.is_file(),
        "no stack for project {:?} here ({} is missing)",
        stack.project(),
        file.display()
    );
    let mut command = vec!["down", "--remove-orphans"];
    if args.volumes {
        command.push("--volumes");
    }
    progress(format!("stopping barbecue-{}", stack.project()));
    compose(&file, &command)?;
    if args.json {
        return print_json(&json!({
            "project": stack.project(),
            "down": true,
            "volumes_removed": args.volumes,
        }));
    }
    println!("Stack barbecue-{} is down.", stack.project());
    Ok(())
}
