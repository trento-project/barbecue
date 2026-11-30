// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue up`: write the compose file, start the stack and register the fake hosts.

use super::{ProjectArg, print_json, progress};
use crate::stack::compose::{
    self, AgentSource, CONTROLLER_URL, ComposeSpec, DEFAULT_SUBNET, Ports, Subnet, WEB_URL,
};
use crate::stack::images;
use crate::stack::secrets::{self, Secrets};
use crate::stack::trento::Trento;
use crate::stack::{StackDir, StackInfo, compose as docker_compose, docker_is_arm64, read_secret};
use crate::stack::{reach, registered};
use crate::templates::{self, TemplatesDir};
use anyhow::{Context, Result, bail, ensure};
use barbecue_core::api::{AgentSettings, HostInfo};
use barbecue_core::model::Scenario;
use clap::Args;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Args, Debug)]
pub struct UpArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// The scenario folder.
    #[arg(long, default_value = "scenarios/hana-scale-up")]
    pub scenario: PathBuf,
    /// The shared template library. Defaults to `BARBECUE_TEMPLATES`, then to `templates/`
    /// beside `scenarios/`, then to the templates built into barbecue.
    #[arg(long)]
    pub templates: Option<PathBuf>,
    /// Also run a Trento Server 3.2.0 (web, wanda, PostgreSQL, RabbitMQ) in the stack.
    #[arg(long, conflicts_with = "server_url")]
    pub with_server: bool,
    /// Collector mode: no Trento server. The controller takes the agent payloads (see
    /// `GET /v1/collected`), and RabbitMQ runs because the agent needs it.
    #[arg(long, conflicts_with_all = ["with_server", "server_url"])]
    pub collector: bool,
    /// Use an existing Trento Server instead. A host name that points at this machine
    /// (localhost, 127.0.0.1, *.localhost) is mapped to the docker host for the fake hosts.
    /// Needs `--admin-password-file` and an AMQP URL.
    #[arg(long, requires = "admin_password_file")]
    pub server_url: Option<String>,
    /// The Trento user that reads the API key.
    #[arg(long, default_value = "admin")]
    pub admin_user: String,
    /// A file with the password of `--admin-user` on the existing server.
    #[arg(long)]
    pub admin_password_file: Option<PathBuf>,
    /// The AMQP URL the agents use with `--server-url`. It holds a password, so prefer the
    /// environment variable or `--facts-service-url-file`.
    #[arg(long, env = "BARBECUE_FACTS_SERVICE_URL", hide_env_values = true)]
    pub facts_service_url: Option<String>,
    /// A file with the AMQP URL, for `--server-url`. It wins over `--facts-service-url`.
    #[arg(long)]
    pub facts_service_url_file: Option<PathBuf>,
    /// A CA certificate (PEM) of the server, for `--server-url` with a private CA. The fake
    /// hosts and barbecue trust it on top of the system CAs.
    #[arg(long, requires = "server_url")]
    pub ca_file: Option<PathBuf>,
    /// Where the fake-host image gets the agent: rpm, git:<ref> or file:<path>.
    #[arg(long, default_value = "rpm")]
    pub agent_source: AgentSource,
    /// The network of the stack. Each host IP keeps its host part and takes the network part
    /// of this subnet; it must land in the lower half. A second stack needs another subnet.
    #[arg(long, default_value = DEFAULT_SUBNET)]
    pub subnet: Subnet,
    /// Every published port is this plus an offset, on 127.0.0.1: web +0, wanda +1,
    /// controller +900. A second stack needs another port base, for example 25000.
    #[arg(long, default_value_t = Ports::default())]
    pub port_base: Ports,
    /// Build the images even when they exist.
    #[arg(long)]
    pub build: bool,
    /// Pull prebuilt images from this registry instead of building them, for example
    /// ghcr.io/trento-project. The stack then needs no checkout, only the scenarios.
    #[arg(long, env = "BARBECUE_IMAGES")]
    pub images: Option<String>,
    /// The tag of the prebuilt images, for example 0.1.0 or main. A released barbecue
    /// defaults to its own version.
    #[arg(long, env = "BARBECUE_IMAGES_TAG")]
    pub images_tag: Option<String>,
    /// The agent log level.
    #[arg(long, default_value = "info")]
    pub log_level: String,
    /// How long to wait for each phase (server ready, hosts registered), in seconds.
    #[arg(long, default_value_t = 900)]
    pub timeout: u64,
    /// Print the result as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Serialize)]
struct UpReport {
    project: String,
    compose_project: String,
    compose_file: PathBuf,
    controller_url: String,
    server_url: Option<String>,
    admin_user: String,
    admin_password_file: Option<PathBuf>,
    hosts: Vec<HostReport>,
}

#[derive(Serialize)]
struct HostReport {
    name: String,
    ip: String,
    agent_id: String,
    registered: bool,
}

struct Paths {
    scenario: PathBuf,
    templates: TemplatesDir,
    scenarios_root: PathBuf,
    scenario_name: String,
    repo: PathBuf,
}

/// `templates` comes from `templates::resolve`. `checkout`: the stack builds its images, so
/// the templates must be a folder in a barbecue checkout.
fn resolve_paths(scenario: &Path, templates: TemplatesDir, checkout: bool) -> Result<Paths> {
    let scenario = scenario
        .canonicalize()
        .with_context(|| format!("scenario folder {}", scenario.display()))?;
    ensure!(
        !checkout || templates.folder().is_some(),
        "the images build from a barbecue checkout, and there is none here (no --templates, no {}, no templates/ beside scenarios/): pass --templates from a checkout, or --images to pull prebuilt images",
        templates::ENV
    );
    let scenarios_root = scenario
        .parent()
        .context("the scenario folder has no parent")?
        .to_path_buf();
    let scenario_name = scenario
        .file_name()
        .context("the scenario folder has no name")?
        .to_string_lossy()
        .into_owned();
    // The images build from the checkout that holds the template library.
    let repo = templates
        .path()
        .parent()
        .context("the template folder has no parent")?
        .to_path_buf();
    ensure!(
        !checkout || repo.join("images/fakehost/Dockerfile").is_file(),
        "{} is not a barbecue checkout (images/fakehost/Dockerfile is missing); pass --templates from one",
        repo.display()
    );
    Ok(Paths {
        scenario,
        templates,
        scenarios_root,
        scenario_name,
        repo,
    })
}

/// The broker URL of a server stack as this machine reaches it, for another stack.
pub const HOST_FACTS_URL: &str = "facts-service-url";

fn write_host_facts_url(stack: &StackDir, secrets: &Secrets, ports: Ports) -> Result<()> {
    crate::stack::write_private(
        &stack.path(HOST_FACTS_URL),
        format!(
            "amqp://trento:{}@localhost:{}\n",
            secrets.rabbitmq_password,
            ports.amqp()
        )
        .as_bytes(),
    )
}

/// What `up --server-url` needs: the URLs for the CLI and for the agents, and the compose
/// part.
struct ExternalPlan {
    cli_server_url: String,
    agent_server_url: String,
    agent_facts_url: String,
    password_file: PathBuf,
    ca_file: Option<PathBuf>,
    compose: compose::External,
    notes: Vec<String>,
}

/// Checks the inputs of `--server-url` and works out what the fake hosts use. The errors
/// never show the AMQP URL: it holds a password.
fn plan_external(
    args: &UpArgs,
    stack: &StackDir,
    resolve: &dyn Fn(&str, u16) -> Vec<std::net::IpAddr>,
) -> Result<ExternalPlan> {
    let cli_server_url = args.server_url.clone().unwrap_or_default();
    let password_file = args
        .admin_password_file
        .clone()
        .context("--server-url needs --admin-password-file")?
        .canonicalize()
        .context("the admin password file")?;
    let facts = match (&args.facts_service_url_file, &args.facts_service_url) {
        (Some(file), _) => read_secret(file)?
            .with_context(|| format!("the AMQP URL file {} is missing or empty", file.display()))?,
        (None, Some(url)) => url.clone(),
        (None, None) => bail!(
            "--server-url needs the AMQP URL of the server: --facts-service-url-file <file>, or BARBECUE_FACTS_SERVICE_URL"
        ),
    };
    let scheme = |url: &str| url.split_once("://").map(|(s, _)| s.to_ascii_lowercase());
    ensure!(
        matches!(scheme(&cli_server_url).as_deref(), Some("http" | "https")),
        "--server-url must be an http:// or https:// URL"
    );
    ensure!(
        matches!(scheme(&facts).as_deref(), Some("amqp" | "amqps")),
        "the AMQP URL must start with amqp:// or amqps://"
    );
    let web = reach::for_containers(&cli_server_url, resolve).context("--server-url")?;
    let amqp = reach::for_containers(&facts, resolve).context("the AMQP URL")?;
    let ca_file = args
        .ca_file
        .as_deref()
        .map(|ca| keep_ca(stack, ca))
        .transpose()?;
    let mut extra_hosts: Vec<String> = Vec::new();
    for entry in [&web.extra_host, &amqp.extra_host].into_iter().flatten() {
        if !extra_hosts.contains(entry) {
            extra_hosts.push(entry.clone());
        }
    }
    let notes = [&web.note, &amqp.note]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    Ok(ExternalPlan {
        cli_server_url,
        agent_server_url: web.url.clone(),
        agent_facts_url: amqp.url,
        password_file,
        ca_file: ca_file.clone(),
        compose: compose::External {
            extra_hosts,
            ca_file,
            server_url: web.url,
            amqp_address: format!("{}:{}", amqp.host, amqp.port),
        },
        notes,
    })
}

/// `docker compose run --rm preflight`. Its output goes to stderr as it comes. A failure
/// carries the lines in which fakehost names the URL and the addresses it resolved to.
fn run_preflight(file: &Path) -> Result<()> {
    use std::io::BufRead;
    let mut child = std::process::Command::new("docker")
        .arg("compose")
        .arg("-f")
        .arg(file)
        .args(["run", "--rm", "--no-deps", "-T", compose::PREFLIGHT])
        .stdout(std::io::stderr())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("running docker compose (is docker installed?)")?;
    let stderr = child
        .stderr
        .take()
        .context("the stderr of docker compose")?;
    let lines: Vec<String> = std::io::BufReader::new(stderr)
        .lines()
        .map_while(Result::ok)
        .inspect(|line| eprintln!("{line}"))
        .collect();
    let failure = preflight_failure(lines.into_iter());
    let status = child.wait()?;
    if status.success() {
        return Ok(());
    }
    match failure {
        Some(block) => bail!("the preflight failed: {block}"),
        None => bail!(
            "docker compose run {} failed ({status})",
            compose::PREFLIGHT
        ),
    }
}

/// The error block of `fakehost preflight` in its stderr lines, without its prefix.
fn preflight_failure(lines: impl Iterator<Item = String>) -> Option<String> {
    const PREFIX: &str = "fakehost: preflight: ";
    let mut block: Vec<String> = Vec::new();
    for line in lines {
        if let Some(first) = line.strip_prefix(PREFIX) {
            block = vec![first.to_string()];
        } else if !block.is_empty() && line.starts_with("  ") {
            block.push(line);
        } else if !block.is_empty() {
            break;
        }
    }
    (!block.is_empty()).then(|| block.join("\n"))
}

/// Copies the CA into the state folder as `ca.pem`, mode 0644: the fake hosts read it
/// through a bind mount, and later commands find it there.
fn keep_ca(stack: &StackDir, ca: &Path) -> Result<PathBuf> {
    let pem = fs::read(ca).with_context(|| format!("reading the CA {}", ca.display()))?;
    ensure!(
        String::from_utf8_lossy(&pem).contains("-----BEGIN CERTIFICATE-----"),
        "{} holds no PEM certificate (-----BEGIN CERTIFICATE-----)",
        ca.display()
    );
    let copy = stack.path("ca.pem");
    crate::stack::write_private(&copy, &pem)?;
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o644))
        .with_context(|| format!("setting the mode of {}", copy.display()))?;
    Ok(copy)
}

/// Copies a local agent binary into the build context folder of the `file` source.
fn stage_agent_file(stack: &StackDir, source: &AgentSource) -> Result<()> {
    let dest = stack.path("agent/trento-agent");
    let _ = fs::remove_file(&dest);
    if let AgentSource::File(path) = source {
        fs::copy(path, &dest)
            .with_context(|| format!("copying the agent binary {}", path.display()))?;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// The agent settings of collector mode: the agents post to the controller with the key
/// the stack generated, and reach the RabbitMQ of the stack.
pub fn collector_settings(secrets: &Secrets, log_level: &str) -> AgentSettings {
    AgentSettings {
        server_url: CONTROLLER_URL.to_string(),
        api_key: secrets.collector_api_key.clone(),
        facts_service_url: secrets.facts_service_url(),
        log_level: log_level.to_string(),
    }
}

pub async fn run(args: UpArgs) -> Result<()> {
    if !args.with_server && !args.collector && args.server_url.is_none() {
        bail!("pass --with-server, --collector, or --server-url with --admin-password-file");
    }
    let images = images::resolve(
        args.images.as_deref(),
        args.images_tag.as_deref(),
        crate::release::VERSION,
        args.build,
        &args.agent_source,
    )?;
    let stack = StackDir::create(&args.project.project)?;
    let templates = templates::resolve(args.templates.as_deref(), &args.scenario)?;
    let paths = resolve_paths(&args.scenario, templates, images.build())?;
    let scenario = Scenario::load(&paths.scenario, paths.templates.path(), None)?;
    let templates_folder = paths.templates.folder().map(Path::to_path_buf);
    let hosts = compose::relocate_hosts(args.subnet, &compose::fake_hosts(&scenario.model)?);
    let arm64 = docker_is_arm64()?;

    let secrets = Secrets::load_or_create(&stack)?;
    secrets::write_stack_files(&stack, &secrets)?;
    stage_agent_file(&stack, &args.agent_source)?;
    let external = match &args.server_url {
        Some(_) => Some(plan_external(&args, &stack, &reach::resolve_here)?),
        None => None,
    };
    for note in external.iter().flat_map(|plan| &plan.notes) {
        progress(note);
    }

    let spec = ComposeSpec {
        project: stack.project().to_string(),
        subnet: args.subnet,
        ports: args.port_base,
        hosts: hosts.clone(),
        repo: paths.repo.clone(),
        scenarios_root: paths.scenarios_root.clone(),
        scenario: paths.scenario_name.clone(),
        templates: templates_folder.clone(),
        state_dir: stack.dir().to_path_buf(),
        agent_source: args.agent_source.clone(),
        images: images.clone(),
        with_server: args.with_server,
        collector: args.collector,
        arm64,
        external: external.as_ref().map(|plan| plan.compose.clone()),
    };
    let file = stack.compose_file();
    crate::stack::write_private(&file, compose::render(&spec)?.as_bytes())?;
    progress(format!("wrote {}", file.display()));
    if let (Some(fakehost), Some(controller)) = (images.fakehost(), images.controller()) {
        progress(format!(
            "using the prebuilt images {fakehost} and {controller}"
        ));
    }

    if args.collector {
        let info = StackInfo {
            collector: true,
            templates: templates_folder,
            ..StackInfo::new(&stack, paths.scenario.clone(), args.port_base, args.subnet)
        };
        stack.write_info(&info)?;
        return run_collector(&args, &stack, &info, &secrets, &hosts).await;
    }

    let (cli_server_url, agent_server_url, password_file, facts_service_url, ca_file) =
        match &external {
            None => {
                write_host_facts_url(&stack, &secrets, args.port_base)?;
                (
                    format!("http://127.0.0.1:{}", args.port_base.web()),
                    WEB_URL.to_string(),
                    stack.path(secrets::ADMIN_PASSWORD),
                    secrets.facts_service_url(),
                    None,
                )
            }
            Some(plan) => (
                plan.cli_server_url.clone(),
                plan.agent_server_url.clone(),
                plan.password_file.clone(),
                plan.agent_facts_url.clone(),
                plan.ca_file.clone(),
            ),
        };
    let info = StackInfo {
        server_url: Some(cli_server_url.clone()),
        admin_user: args.admin_user.clone(),
        admin_password_file: Some(password_file.clone()),
        with_server: args.with_server,
        ca_file: ca_file.clone(),
        templates: templates_folder,
        ..StackInfo::new(&stack, paths.scenario.clone(), args.port_base, args.subnet)
    };
    stack.write_info(&info)?;

    if args.build {
        progress("building the images");
        docker_compose(&file, &["build"])?;
    }
    let mut first = vec!["up", "-d", "--remove-orphans", "controller"];
    if args.with_server {
        first.extend(["postgres", "rabbitmq", "checks", "wanda", "web"]);
    }
    progress(if args.with_server {
        "starting the controller and the server"
    } else {
        "starting the controller"
    });
    docker_compose(&file, &first)?;

    let controller = stack.controller()?;
    controller.wait_healthy(Duration::from_secs(120)).await?;
    let timeout = Duration::from_secs(args.timeout);

    progress(format!("waiting for Trento at {cli_server_url}"));
    let mut trento = Trento::with_ca(&cli_server_url, ca_file.as_deref())?;
    let hint = args
        .with_server
        .then_some("see `docker compose logs web` of the stack");
    wait_ready(&trento, timeout, Duration::from_secs(3), hint).await?;
    let password = read_secret(&password_file)?
        .with_context(|| format!("{} is empty", password_file.display()))?;
    trento.login(&args.admin_user, &password).await?;
    let api_key = trento.api_key().await?;
    controller
        .put_settings(&AgentSettings {
            server_url: agent_server_url,
            api_key,
            facts_service_url,
            log_level: args.log_level.clone(),
        })
        .await?;
    progress("pushed the agent settings to the controller");

    if let Some(plan) = &external {
        progress(format!(
            "checking from a fake-host container that {} answers and that the AMQP broker {} takes connections",
            plan.agent_server_url, plan.compose.amqp_address
        ));
        run_preflight(&file)?;
    }

    let mut second = vec!["up", "-d"];
    second.extend(hosts.iter().map(|h| h.name.as_str()));
    progress("starting the fake hosts");
    docker_compose(&file, &second)?;

    let infos = controller.hosts().await?;
    let model = controller.state().await?.model;
    // `down --deregister` removes them again, also when the registration below times out.
    registered::remember(
        &stack,
        infos.iter().map(|h| (h.agent_id.clone(), h.name.clone())),
    )?;
    let wanted: BTreeSet<String> = awaited(&infos, &model)
        .iter()
        .map(|h| h.agent_id.clone())
        .collect();
    progress(format!("waiting for {} hosts to register", wanted.len()));
    let registered = wait_registered(&trento, &wanted, timeout, Duration::from_secs(3)).await?;

    let report = UpReport {
        project: info.project.clone(),
        compose_project: info.compose_project.clone(),
        compose_file: file.clone(),
        controller_url: info.controller_url.clone(),
        server_url: info.server_url.clone(),
        admin_user: info.admin_user.clone(),
        admin_password_file: info.admin_password_file.clone(),
        hosts: infos
            .iter()
            .map(|h| HostReport {
                name: h.name.clone(),
                ip: h.ip.clone(),
                agent_id: h.agent_id.clone(),
                registered: registered.contains(&h.agent_id),
            })
            .collect(),
    };
    if args.json {
        return print_json(&report);
    }
    println!("Stack {} is up.", report.compose_project);
    if args.with_server {
        println!(
            "Trento web:  http://localhost:{}  (user {}, password in {})",
            args.port_base.web(),
            report.admin_user,
            password_file.display()
        );
    } else {
        println!("Trento web:  {cli_server_url}");
        println!(
            "The fake hosts stay registered there until `barbecue down --project {} --deregister`.",
            report.project
        );
    }
    println!("Controller:  {}", report.controller_url);
    for host in &report.hosts {
        println!(
            "  {:<10} {:<15} {}  {}",
            host.name,
            host.ip,
            host.agent_id,
            if host.registered {
                "registered"
            } else {
                "paused"
            }
        );
    }
    Ok(())
}

/// Starts the controller and RabbitMQ, hands the agents the collector settings, then starts
/// the hosts and waits for one host discovery payload of each.
async fn run_collector(
    args: &UpArgs,
    stack: &StackDir,
    info: &StackInfo,
    secrets: &Secrets,
    hosts: &[compose::FakeHost],
) -> Result<()> {
    let file = stack.compose_file();
    if args.build {
        progress("building the images");
        docker_compose(&file, &["build"])?;
    }
    let wait_timeout = args.timeout.to_string();
    progress("starting the controller and RabbitMQ");
    docker_compose(
        &file,
        &[
            "up",
            "-d",
            "--remove-orphans",
            "--wait",
            "--wait-timeout",
            &wait_timeout,
            "controller",
            "rabbitmq",
        ],
    )?;
    let controller = stack.controller()?;
    controller.wait_healthy(Duration::from_secs(120)).await?;
    controller
        .put_settings(&collector_settings(secrets, &args.log_level))
        .await?;
    progress("pushed the collector settings to the controller");

    let mut second = vec!["up", "-d"];
    second.extend(hosts.iter().map(|h| h.name.as_str()));
    progress("starting the fake hosts");
    docker_compose(&file, &second)?;

    let infos = controller.hosts().await?;
    let model = controller.state().await?.model;
    let wanted: BTreeSet<String> = awaited(&infos, &model)
        .iter()
        .map(|h| h.name.clone())
        .collect();
    progress(format!(
        "waiting for a host discovery of {} hosts",
        wanted.len()
    ));
    let seen = wait_collected(
        &controller,
        &wanted,
        Duration::from_secs(args.timeout),
        Duration::from_secs(2),
    )
    .await?;
    let report = UpReport {
        project: info.project.clone(),
        compose_project: info.compose_project.clone(),
        compose_file: file.clone(),
        controller_url: info.controller_url.clone(),
        server_url: None,
        admin_user: info.admin_user.clone(),
        admin_password_file: None,
        hosts: infos
            .iter()
            .map(|h| HostReport {
                name: h.name.clone(),
                ip: h.ip.clone(),
                agent_id: h.agent_id.clone(),
                registered: seen.contains(&h.name),
            })
            .collect(),
    };
    if args.json {
        return print_json(&report);
    }
    println!("Stack {} is up in collector mode.", report.compose_project);
    println!("Controller:  {}", report.controller_url);
    println!("Payloads:    barbecue roundtrip, or GET /v1/collected on the controller");
    for host in &report.hosts {
        println!(
            "  {:<10} {:<15} {}  {}",
            host.name,
            host.ip,
            host.agent_id,
            if host.registered {
                "collected"
            } else {
                "paused"
            }
        );
    }
    Ok(())
}

/// The hosts that `up` waits for: those whose agent runs. A paused host (`agent.running:
/// false`, every host of demo) has its container and sends nothing.
fn awaited<'a>(infos: &'a [HostInfo], model: &serde_json::Value) -> Vec<&'a HostInfo> {
    let paused = barbecue_core::agent::paused_hosts(model);
    infos.iter().filter(|h| !paused.contains(&h.name)).collect()
}

/// Polls `GET /v1/collected` until every wanted host has sent a host discovery. A refusal
/// (401, 403: a wrong token) or a 404 (a controller without the route) never gets better, so
/// it ends the wait at once. Other errors may pass; the last one goes into the timeout message.
async fn wait_collected(
    controller: &crate::stack::ControllerClient,
    wanted: &BTreeSet<String>,
    timeout: Duration,
    every: Duration,
) -> Result<BTreeSet<String>> {
    use reqwest::StatusCode;
    let deadline = Instant::now() + timeout;
    let mut seen = BTreeSet::new();
    loop {
        let last_error = match controller.collected().await {
            Ok(collected) => {
                seen = collected
                    .into_iter()
                    .filter(|c| c.discovery_type == "host_discovery")
                    .filter_map(|c| c.host)
                    .filter(|h| wanted.contains(h))
                    .collect();
                if seen.len() == wanted.len() {
                    return Ok(seen);
                }
                None
            }
            Err(e) => {
                let fatal = matches!(
                    crate::stack::http_status(&e),
                    Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND)
                );
                if fatal {
                    return Err(e.context("the controller refused the collected payloads"));
                }
                Some(e)
            }
        };
        if Instant::now() >= deadline {
            let missing: Vec<&String> = wanted.difference(&seen).collect();
            let cause = last_error
                .map(|e| format!(" (last error: {e:#})"))
                .unwrap_or_default();
            bail!(
                "hosts {missing:?} sent no host discovery within {}s{cause}; see `docker compose logs` of the fake hosts",
                timeout.as_secs()
            );
        }
        tokio::time::sleep(every).await;
    }
}

/// Polls `GET /api/readyz`. At the deadline the error names the last reason, such as a
/// certificate error.
async fn wait_ready(
    trento: &Trento,
    timeout: Duration,
    every: Duration,
    hint: Option<&str>,
) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let reason = match trento.readiness().await {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        if Instant::now() >= deadline {
            let hint = hint.map(|h| format!("; {h}")).unwrap_or_default();
            bail!(
                "Trento at {} was not ready within {}s (last error: {reason:#}){hint}",
                trento.base(),
                timeout.as_secs()
            );
        }
        tokio::time::sleep(every).await;
    }
}

/// Polls `GET /api/v1/hosts` until every wanted agent ID is there. A failed request counts
/// as "not yet"; the last error goes into the timeout message.
async fn wait_registered(
    trento: &Trento,
    wanted: &BTreeSet<String>,
    timeout: Duration,
    every: Duration,
) -> Result<BTreeSet<String>> {
    let deadline = Instant::now() + timeout;
    let mut found = BTreeSet::new();
    loop {
        let last_error = match trento.hosts().await {
            Ok(hosts) => {
                let ids: BTreeSet<String> = hosts
                    .iter()
                    .filter_map(|h| h.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect();
                found = wanted.intersection(&ids).cloned().collect();
                if found.len() == wanted.len() {
                    return Ok(found);
                }
                None
            }
            Err(e) => Some(e),
        };
        if Instant::now() >= deadline {
            let missing: Vec<&String> = wanted.difference(&found).collect();
            let cause = last_error
                .map(|e| format!(" (last error: {e:#})"))
                .unwrap_or_default();
            bail!(
                "hosts {missing:?} did not register within {}s{cause}; see `docker compose logs` of the fake hosts",
                timeout.as_secs()
            );
        }
        tokio::time::sleep(every).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::net::IpAddr;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        up: UpArgs,
    }

    fn parse(args: &[&str]) -> Result<UpArgs, clap::Error> {
        Cli::try_parse_from(std::iter::once("up").chain(args.iter().copied())).map(|c| c.up)
    }

    fn here(_: &str, _: u16) -> Vec<IpAddr> {
        Vec::new()
    }

    const PEM: &str =
        "-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIUY2E=\n-----END CERTIFICATE-----\n";

    /// A state folder, an admin password file and an AMQP URL file outside it.
    fn external_setup() -> (tempfile::TempDir, StackDir, String, String) {
        let tmp = tempfile::tempdir().unwrap();
        let stack = StackDir::new(&tmp.path().join(".barbecue"), "ext").unwrap();
        let password = tmp.path().join("admin-password");
        fs::write(&password, "Pa55wOrdX\n").unwrap();
        let facts = tmp.path().join("facts-url");
        fs::write(&facts, "amqp://trento:s3cretpw@localhost:31002\n").unwrap();
        (
            tmp,
            stack,
            password.display().to_string(),
            facts.display().to_string(),
        )
    }

    #[test]
    fn the_ca_file_belongs_to_an_external_server() {
        let ok = parse(&[
            "--server-url",
            "https://trento.example.com",
            "--admin-password-file",
            "/tmp/p",
            "--facts-service-url-file",
            "/tmp/f",
            "--ca-file",
            "/tmp/ca.pem",
        ])
        .unwrap();
        assert_eq!(ok.ca_file, Some(PathBuf::from("/tmp/ca.pem")));
        assert_eq!(ok.facts_service_url_file, Some(PathBuf::from("/tmp/f")));
        assert!(parse(&["--with-server", "--ca-file", "/tmp/ca.pem"]).is_err());
        assert!(parse(&["--collector", "--ca-file", "/tmp/ca.pem"]).is_err());
    }

    /// The agents run in containers: localhost becomes the docker host for them, and the
    /// CLI keeps the URL it was given.
    #[test]
    fn an_external_plan_maps_localhost_for_the_agents_only() {
        let (_tmp, stack, password, facts) = external_setup();
        let args = parse(&[
            "--server-url",
            "http://localhost:31000",
            "--admin-password-file",
            &password,
            "--facts-service-url-file",
            &facts,
        ])
        .unwrap();
        let plan = plan_external(&args, &stack, &here).unwrap();
        assert_eq!(plan.cli_server_url, "http://localhost:31000");
        assert_eq!(plan.agent_server_url, "http://host.docker.internal:31000");
        assert_eq!(
            plan.agent_facts_url,
            "amqp://trento:s3cretpw@host.docker.internal:31002"
        );
        assert_eq!(
            plan.compose.extra_hosts,
            ["host.docker.internal:host-gateway"]
        );
        assert_eq!(plan.compose.server_url, "http://host.docker.internal:31000");
        assert_eq!(plan.compose.amqp_address, "host.docker.internal:31002");
        assert_eq!(plan.compose.ca_file, None);
        assert_eq!(plan.notes.len(), 2, "{:?}", plan.notes);
        for note in &plan.notes {
            assert!(!note.contains("s3cretpw"), "{note}");
        }
    }

    #[test]
    fn an_external_plan_needs_an_amqp_url_and_never_echoes_it() {
        let (_tmp, stack, password, _) = external_setup();
        let args = parse(&[
            "--server-url",
            "http://localhost:31000",
            "--admin-password-file",
            &password,
        ])
        .unwrap();
        if args.facts_service_url.is_none() {
            let error = format!("{:#}", plan_external(&args, &stack, &here).err().unwrap());
            assert!(error.contains("--facts-service-url-file"), "{error}");
            assert!(error.contains("BARBECUE_FACTS_SERVICE_URL"), "{error}");
        }
        for (server, facts) in [
            (
                "amqp://u:s3cretpw@localhost:5672",
                "amqp://u:s3cretpw@localhost:5672",
            ),
            (
                "http://localhost:31000",
                "http://u:s3cretpw@localhost:31002",
            ),
        ] {
            let args = parse(&[
                "--server-url",
                server,
                "--admin-password-file",
                &password,
                "--facts-service-url",
                facts,
            ])
            .unwrap();
            let error = format!("{:#}", plan_external(&args, &stack, &here).err().unwrap());
            assert!(!error.contains("s3cretpw"), "{error}");
        }
    }

    /// The CA goes into the state folder, so the later commands find it there.
    #[test]
    fn an_external_plan_keeps_a_copy_of_the_ca() {
        let (tmp, stack, password, facts) = external_setup();
        let ca = tmp.path().join("my-ca.pem");
        fs::write(&ca, PEM).unwrap();
        let args = parse(&[
            "--server-url",
            "https://trento.example.com",
            "--admin-password-file",
            &password,
            "--facts-service-url-file",
            &facts,
            "--ca-file",
            &ca.display().to_string(),
        ])
        .unwrap();
        let plan = plan_external(&args, &stack, &|_, _| vec!["10.0.0.5".parse().unwrap()]).unwrap();
        let copy = stack.path("ca.pem");
        assert_eq!(plan.ca_file.as_deref(), Some(copy.as_path()));
        assert_eq!(plan.compose.ca_file.as_deref(), Some(copy.as_path()));
        assert_eq!(fs::read_to_string(&copy).unwrap(), PEM);
        // The root user of a fake host reads it through a bind mount.
        assert_eq!(
            fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
            0o644
        );
        // A remote web needs no mapping. The broker of the fixture is on localhost.
        assert_eq!(
            plan.compose.extra_hosts,
            ["host.docker.internal:host-gateway"]
        );
        assert_eq!(plan.agent_server_url, "https://trento.example.com");

        fs::write(
            &ca,
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
        )
        .unwrap();
        let error = format!("{:#}", plan_external(&args, &stack, &here).err().unwrap());
        assert!(error.contains("my-ca.pem"), "{error}");
        assert!(!error.contains("AAAA"), "{error}");
    }

    /// A server stack can be the external Trento of another stack: its broker URL, as this
    /// machine reaches it, goes to a private file for `--facts-service-url-file`.
    #[test]
    fn a_server_stack_writes_its_broker_url_for_other_stacks() {
        let tmp = tempfile::tempdir().unwrap();
        let stack = StackDir::new(tmp.path(), "srv").unwrap();
        let secrets = Secrets::load_or_create(&stack).unwrap();
        write_host_facts_url(&stack, &secrets, "31000".parse().unwrap()).unwrap();
        let path = stack.path(HOST_FACTS_URL);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            format!(
                "amqp://trento:{}@localhost:31002\n",
                secrets.rabbitmq_password
            )
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// The failure of the preflight is the block that fakehost printed, without the
    /// noise of docker compose around it.
    #[test]
    fn the_preflight_failure_is_the_fakehost_block() {
        let lines = [
            " Container barbecue-ext-preflight-run-1 Creating",
            "[preflight] web http://host.docker.internal:31000/api/healthz answers HTTP 200 (host.docker.internal is 192.168.65.254)",
            "fakehost: preflight: a fake host cannot reach the Trento server:",
            "  AMQP host.docker.internal:31002 takes no connection (host.docker.internal is 192.168.65.254): Connection refused (os error 111)",
            "some later line",
        ];
        assert_eq!(
            preflight_failure(lines.iter().map(|l| l.to_string())).as_deref(),
            Some(
                "a fake host cannot reach the Trento server:\n  AMQP host.docker.internal:31002 takes no connection (host.docker.internal is 192.168.65.254): Connection refused (os error 111)"
            )
        );
        assert_eq!(
            preflight_failure(["all good".to_string()].into_iter()),
            None
        );
    }

    /// A readiness wait that runs out says why, for example a certificate error.
    #[tokio::test]
    async fn wait_ready_names_the_last_error() {
        use axum::http::StatusCode;
        use axum::routing::get;
        let router = axum::Router::new().route(
            "/api/readyz",
            get(|| async { (StatusCode::SERVICE_UNAVAILABLE, "starting") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let trento = Trento::new(&base).unwrap();
        let error = format!(
            "{:#}",
            wait_ready(
                &trento,
                Duration::from_millis(200),
                Duration::from_millis(50),
                None
            )
            .await
            .unwrap_err()
        );
        assert!(error.contains("503"), "{error}");
        assert!(error.contains("starting"), "{error}");
        // A server outside the stack has no `docker compose logs web`.
        assert!(!error.contains("docker compose"), "{error}");
    }

    fn info(name: &str) -> HostInfo {
        HostInfo {
            name: name.into(),
            ip: "172.31.0.11".into(),
            machine_id: String::new(),
            agent_id: format!("id-{name}"),
            sap_instances: Vec::new(),
            synced_generation: None,
            agent: Default::default(),
        }
    }

    /// A paused host (demo starts with every agent paused) never registers or sends: up
    /// waits for the others only.
    #[test]
    fn up_waits_for_the_hosts_whose_agent_runs() {
        let infos = [info("a"), info("b"), info("c")];
        let model = serde_json::json!({
            "hosts": [{"name": "a"}, {"name": "b", "agent": {"running": false}}, {"name": "c"}]
        });
        let names: Vec<&str> = awaited(&infos, &model)
            .iter()
            .map(|h| h.name.as_str())
            .collect();
        assert_eq!(names, ["a", "c"]);
    }

    #[test]
    fn a_file_source_is_staged_and_other_sources_clear_it() {
        let tmp = tempfile::tempdir().unwrap();
        let stack = StackDir::new(tmp.path(), "demo").unwrap();
        fs::create_dir_all(stack.path("agent")).unwrap();
        let binary = tmp.path().join("my-agent");
        fs::write(&binary, b"#!/bin/sh\n").unwrap();

        stage_agent_file(&stack, &AgentSource::File(binary.clone())).unwrap();
        let staged = stack.path("agent/trento-agent");
        assert_eq!(fs::read(&staged).unwrap(), b"#!/bin/sh\n");
        assert_eq!(
            fs::metadata(&staged).unwrap().permissions().mode() & 0o777,
            0o755
        );

        // A later rpm stack must not ship a stale binary in its build context.
        stage_agent_file(&stack, &AgentSource::Rpm).unwrap();
        assert!(!staged.exists());
    }

    /// One failed `GET /api/v1/hosts` must not end the wait: web may restart or hiccup.
    #[tokio::test]
    async fn wait_registered_tolerates_transient_errors() {
        use axum::Json;
        use axum::http::StatusCode;
        use axum::routing::{get, post};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let router = axum::Router::new()
            .route(
                "/api/session",
                post(|| async { Json(serde_json::json!({ "access_token": "tok" })) }),
            )
            .route(
                "/api/v1/hosts",
                get(move || {
                    let n = seen.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if n == 0 {
                            Err(StatusCode::BAD_GATEWAY)
                        } else {
                            Ok(Json(serde_json::json!([{ "id": "a1" }, { "id": "b2" }])))
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let mut trento = Trento::new(&base).unwrap();
        trento.login("admin", "Pa55wOrdX").await.unwrap();
        let wanted = BTreeSet::from(["a1".to_string(), "b2".to_string()]);
        let found = wait_registered(
            &trento,
            &wanted,
            Duration::from_secs(5),
            Duration::from_millis(50),
        )
        .await
        .unwrap();
        assert_eq!(found, wanted);
        assert!(calls.load(Ordering::SeqCst) >= 2);
    }

    #[tokio::test]
    async fn wait_registered_names_the_last_error_at_the_deadline() {
        use axum::Json;
        use axum::http::StatusCode;
        use axum::routing::{get, post};

        let router = axum::Router::new()
            .route(
                "/api/session",
                post(|| async { Json(serde_json::json!({ "access_token": "tok" })) }),
            )
            .route(
                "/api/v1/hosts",
                get(|| async { Err::<Json<serde_json::Value>, _>(StatusCode::BAD_GATEWAY) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let mut trento = Trento::new(&base).unwrap();
        trento.login("admin", "Pa55wOrdX").await.unwrap();
        let wanted = BTreeSet::from(["a1".to_string()]);
        let error = wait_registered(
            &trento,
            &wanted,
            Duration::from_millis(300),
            Duration::from_millis(50),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("a1"), "{error}");
        assert!(error.contains("502"), "{error}");
    }

    /// Prebuilt images need the scenarios and the templates, not a checkout to build from.
    #[test]
    fn prebuilt_images_need_no_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let scenario = tmp.path().join("scenarios/s");
        fs::create_dir_all(&scenario).unwrap();
        fs::create_dir_all(tmp.path().join("templates")).unwrap();
        let folder = TemplatesDir::Folder(tmp.path().join("templates"));

        let error = resolve_paths(&scenario, folder.clone(), true)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("not a barbecue checkout"), "{error}");
        let paths = resolve_paths(&scenario, folder, false).unwrap();
        assert_eq!(paths.scenario_name, "s");
    }

    /// The templates built into barbecue come from no checkout, so the images cannot build.
    #[test]
    fn embedded_templates_need_prebuilt_images() {
        let tmp = tempfile::tempdir().unwrap();
        let scenario = tmp.path().join("scenarios/s");
        fs::create_dir_all(&scenario).unwrap();
        let embedded = TemplatesDir::Embedded(tmp.path().join("cache/barbecue/templates/v"));

        let error = resolve_paths(&scenario, embedded.clone(), true)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("--images"), "{error}");
        assert!(error.contains("--templates"), "{error}");
        let paths = resolve_paths(&scenario, embedded.clone(), false).unwrap();
        assert_eq!(paths.templates, embedded);
    }

    #[test]
    fn a_missing_agent_file_names_its_path() {
        let tmp = tempfile::tempdir().unwrap();
        let stack = StackDir::new(tmp.path(), "demo").unwrap();
        fs::create_dir_all(stack.path("agent")).unwrap();
        let error = stage_agent_file(&stack, &AgentSource::File("/nonexistent/agent".into()))
            .unwrap_err()
            .to_string();
        assert!(error.contains("/nonexistent/agent"), "{error}");
    }

    /// A controller that answers `GET /v1/collected` with `status` for the first `failures`
    /// calls, then with one host discovery of node01.
    async fn collected_controller(status: u16, failures: usize) -> String {
        use axum::Json;
        use axum::http::StatusCode;
        use axum::routing::get;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let router = axum::Router::new().route(
            "/v1/collected",
            get(move || {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n < failures {
                        return Err((
                            StatusCode::from_u16(status).unwrap(),
                            Json(serde_json::json!({ "error": format!("answer {status}") })),
                        ));
                    }
                    Ok(Json(serde_json::json!([{
                        "host": "node01",
                        "agent_id": "a1",
                        "discovery_type": "host_discovery",
                        "count": 1,
                        "received_at": "2026-11-27T18:00:00Z",
                        "payload": {}
                    }])))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        base
    }

    async fn wait_on(base: &str, timeout: Duration) -> (Result<BTreeSet<String>>, Duration) {
        let controller = crate::stack::ControllerClient::new(base, None).unwrap();
        let wanted = BTreeSet::from(["node01".to_string()]);
        let start = Instant::now();
        let result = wait_collected(&controller, &wanted, timeout, Duration::from_millis(50)).await;
        (result, start.elapsed())
    }

    /// A wrong token or a controller without `/v1/collected` never gets better: say so at
    /// once, with the answer of the controller.
    #[tokio::test]
    async fn wait_collected_fails_at_once_on_401_and_404() {
        for status in [401, 404] {
            let base = collected_controller(status, usize::MAX).await;
            let (result, took) = wait_on(&base, Duration::from_secs(5)).await;
            let error = format!("{:#}", result.unwrap_err());
            assert!(error.contains(&status.to_string()), "{error}");
            assert!(error.contains(&format!("answer {status}")), "{error}");
            assert!(took < Duration::from_secs(2), "{status} took {took:?}");
        }
    }

    /// Other errors may pass (the controller restarts): the wait goes on and names the last
    /// error at the deadline.
    #[tokio::test]
    async fn wait_collected_retries_other_errors_and_names_the_last_one() {
        let base = collected_controller(502, 2).await;
        let (result, _) = wait_on(&base, Duration::from_secs(5)).await;
        assert_eq!(result.unwrap(), BTreeSet::from(["node01".to_string()]));

        let base = collected_controller(502, usize::MAX).await;
        let (result, _) = wait_on(&base, Duration::from_millis(300)).await;
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("node01"), "{error}");
        assert!(error.contains("502"), "{error}");
    }
}
