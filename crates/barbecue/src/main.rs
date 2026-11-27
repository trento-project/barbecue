// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::Result;
use barbecue::controller::{self, Config};
use clap::{Args, Parser, Subcommand};
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "barbecue",
    version,
    about = "Fake Trento agents on fake SAP hosts"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the controller: the HTTP service that owns the state of a scenario.
    Controller(ControllerArgs),
}

#[derive(Args)]
struct ControllerArgs {
    /// The scenario folder.
    #[arg(long)]
    scenario: PathBuf,
    /// The shared template library.
    #[arg(long)]
    templates: PathBuf,
    /// Seed of the host identities. Defaults to the scenario name.
    #[arg(long)]
    salt: Option<String>,
    /// The address to listen on.
    #[arg(long, default_value = "127.0.0.1:24900")]
    listen: SocketAddr,
    /// The folder a reset may load scenarios from. Defaults to the parent of `--scenario`.
    #[arg(long)]
    scenarios_root: Option<PathBuf>,
    /// Require this bearer token on every route except `/healthz`.
    #[arg(long, env = "BARBECUE_TOKEN", hide_env_values = true)]
    token: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    match Cli::parse().command {
        Command::Controller(args) => {
            controller::run(Config {
                scenario: args.scenario,
                templates: args.templates,
                salt: args.salt,
                listen: args.listen,
                long_poll: controller::LONG_POLL,
                scenarios_root: args.scenarios_root,
                token: args.token.filter(|t| !t.is_empty()),
            })
            .await
        }
    }
}
