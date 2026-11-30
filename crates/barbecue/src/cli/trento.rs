// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue trento get <api path>`: query the Trento web API of a stack. The CLI reads the
//! admin credentials of the stack itself and logs in. It prints the JSON answer and never
//! the credentials or the access token.

use super::{ProjectArg, print_json};
use crate::stack::StackDir;
use anyhow::{Result, ensure};
use clap::{Args, Subcommand};

#[derive(Args, Debug)]
pub struct TrentoArgs {
    #[command(subcommand)]
    pub command: TrentoCommand,
}

#[derive(Subcommand, Debug)]
pub enum TrentoCommand {
    /// GET a web API path, for example /api/v1/hosts, and print the JSON answer.
    Get(GetArgs),
}

#[derive(Args, Debug)]
pub struct GetArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// The API path, starting with /.
    pub path: String,
}

pub async fn run(args: TrentoArgs) -> Result<()> {
    match args.command {
        TrentoCommand::Get(args) => get(&args).await,
    }
}

async fn get(args: &GetArgs) -> Result<()> {
    // The path goes after the server URL. Anything but a path could move the request, and
    // the token with it, to another host (`@evil.example/` reads as user info and a host).
    ensure!(
        args.path.starts_with('/'),
        "the API path {:?} must start with /, for example /api/v1/hosts",
        args.path
    );
    let info = StackDir::open(&args.project.project)?.read_info()?;
    let trento = info.trento().await?;
    let answer = trento.get_json(&args.path).await?;
    print_json(&answer)
}
