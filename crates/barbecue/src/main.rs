// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::Result;
use barbecue::cli;
use barbecue::controller::{self, Config};
use barbecue::render_cmd;
use clap::{Args, Parser, Subcommand};
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "barbecue",
    version = barbecue::release::version(),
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
    /// Print what a host answers to a command, a file read or a SOAP call.
    Render(RenderCmdArgs),
    /// Start a stack: the controller, the fake hosts and optionally a Trento Server.
    Up(cli::up::UpArgs),
    /// Stop and remove a stack.
    Down(cli::down::DownArgs),
    /// Show the hosts of a stack, as the controller and Trento see them.
    Status(cli::status::StatusArgs),
    /// Apply a named action, for example `failover`, and wait until web shows it.
    ///
    /// Without `--param` and `--catalog`, the action comes from the scenario's
    /// `actions.yaml`. With either flag, barbecue expands it on this machine from the catalog
    /// and the built-in library, against the live model, and sends its patches. An action with
    /// deferred patches (`after`) needs the scenario's `actions.yaml`.
    ///
    /// The wait (default 50s) covers the immediate part of the action on the hosts that it
    /// changes: they apply the change, then, with a Trento server, web lists each of them with
    /// a passing heartbeat one discovery period plus 2 s later. Without a server, until the
    /// controller holds new payloads. Deferred effects are not waited for: the output counts
    /// the deferred effects pending in the whole stack, not only those of this action.
    ///
    /// Exit codes: 0 when web shows the change, 1 when the command refuses before any change
    /// (an unknown action, a missing or unknown parameter, a catalog error, patches that do
    /// not apply), 2 for a timeout or an infrastructure error.
    Act(cli::act::ActArgs),
    /// Set one value of the model, for example `hosts[name=node01].saptune.solution`, and wait
    /// until web shows it.
    ///
    /// The value is JSON and is not a template. The wait and the exit codes are those of
    /// `act`: 1 for a value that is not JSON or a path that the controller refuses.
    Set(cli::set::SetArgs),
    /// Put the fleet back to its scenario as it loads and wait until web shows it.
    ///
    /// Within one bound (default 50s), the reset removes the paused hosts from web and waits
    /// until web lists every running host with a passing heartbeat. Without a Trento server,
    /// it waits until the controller holds a new payload from each running host. With
    /// `--no-wait` it reloads the model only, and web may still list paused hosts.
    Reset(cli::reset::ResetArgs),
    /// List the calls the agents made.
    Calls(cli::calls::CallsArgs),
    /// Open the terminal UI: hosts, key state, actions and the call log.
    Tui(barbecue::tui::TuiArgs),
    /// Run Given/When/Then specs against the stack and a Trento Server.
    Test(cli::test::TestArgs),
    /// Gather the facts of every check on every host and print the coverage matrix, or merge
    /// saved reports of several landscapes.
    Coverage(cli::coverage::CoverageArgs),
    /// Compare the payloads the agents sent (collector mode) with a fixture folder.
    Roundtrip(cli::roundtrip::RoundtripArgs),
    /// Print the web IDs (hosts, clusters, databases, SAP systems) that a scenario produces.
    Ids(cli::ids::IdsArgs),
    /// Turn a photofinish fixture folder into a scenario folder.
    Import(cli::import::ImportArgs),
    /// Put the stack in the state of a photofinish entry of web 3.2.0.
    Photofinish(cli::photofinish::PhotofinishArgs),
    /// Stop or start the agents of fake hosts.
    Agent(cli::agent::AgentArgs),
    /// Query the Trento web API of the stack with its admin credentials.
    Trento(cli::trento::TrentoArgs),
}

#[derive(Args)]
struct RenderCmdArgs {
    /// The scenario folder.
    #[arg(long)]
    scenario: PathBuf,
    /// The shared template library. Defaults to `BARBECUE_TEMPLATES`, then to `templates/`
    /// beside `scenarios/`, then to the templates built into barbecue.
    #[arg(long)]
    templates: Option<PathBuf>,
    /// Seed of the host identities. Defaults to the scenario name.
    #[arg(long)]
    salt: Option<String>,
    /// The host to render for.
    #[arg(long)]
    host: String,
    /// A command line, for example "crm_mon -X --inactive".
    #[arg(long)]
    command: Option<String>,
    /// The user that `su` runs the command as, for example prdadm.
    #[arg(long)]
    user: Option<String>,
    /// Print every file of the host.
    #[arg(long)]
    files: bool,
    /// Print the reply to a SAPControl operation, for example GetProcessList.
    #[arg(long)]
    soap: Option<String>,
    /// The SAP instance number for --soap.
    #[arg(long, default_value = "00")]
    instance: String,
    /// An action to apply first. Repeat it for more than one.
    #[arg(long = "action")]
    actions: Vec<String>,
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
    /// The network of the stack: the host IPs of the model move into it.
    #[arg(long, env = "BARBECUE_SUBNET")]
    subnet: Option<barbecue::stack::compose::Subnet>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    match Cli::parse().command {
        Command::Render(args) => {
            render_cmd::run(render_cmd::RenderArgs {
                scenario: args.scenario,
                templates: args.templates,
                salt: args.salt,
                host: args.host,
                command: args.command,
                user: args.user,
                files: args.files,
                soap: args.soap,
                instance: args.instance,
                actions: args.actions,
            })
            .await
        }
        Command::Up(args) => cli::up::run(args).await,
        Command::Down(args) => cli::down::run(args).await,
        Command::Status(args) => cli::status::run(args).await,
        Command::Act(args) => std::process::exit(cli::exit::code_of(cli::act::run(args).await)),
        Command::Set(args) => std::process::exit(cli::exit::code_of(cli::set::run(args).await)),
        Command::Reset(args) => std::process::exit(cli::exit::code_of(cli::reset::run(args).await)),
        Command::Calls(args) => cli::calls::run(args).await,
        Command::Tui(args) => barbecue::tui::run(args).await,
        Command::Trento(args) => cli::trento::run(args).await,
        Command::Import(args) => cli::import::run(args),
        Command::Ids(args) => cli::ids::run(args),
        Command::Photofinish(args) => cli::photofinish::run(args).await,
        Command::Agent(args) => std::process::exit(cli::exit::code_of(cli::agent::run(args).await)),
        Command::Test(args) => match cli::test::run(args).await {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                // Exit code 2: the run could not start or the infrastructure failed.
                eprintln!("barbecue: {e:#}");
                std::process::exit(2);
            }
        },
        Command::Coverage(args) => std::process::exit(cli::coverage::run(args).await),
        Command::Roundtrip(args) => match cli::roundtrip::run(args).await {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                // Exit code 2: a setup or infrastructure error, not a difference.
                eprintln!("barbecue: {e:#}");
                std::process::exit(2);
            }
        },
        Command::Controller(args) => {
            controller::run(Config {
                scenario: args.scenario,
                templates: args.templates,
                salt: args.salt,
                listen: args.listen,
                long_poll: controller::LONG_POLL,
                scenarios_root: args.scenarios_root,
                token: args.token.filter(|t| !t.is_empty()),
                subnet: args.subnet,
            })
            .await
        }
    }
}
