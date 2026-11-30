// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Generates the compose file of a stack.
//!
//! The file holds no secrets: passwords and tokens live in env files next to it, in the
//! state folder `.barbecue/<project>/`, which `stack::secrets` writes with mode 0600.

use super::images::Images;
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

pub const DEFAULT_SUBNET: &str = "172.31.0.0/24";
pub const NETWORK: &str = "barbecue";
/// The port the controller listens on inside its container.
pub const CONTROLLER_PORT: u16 = 24900;
/// The published ports of the default stack: web 24000, wanda 24001, controller 24900.
pub const DEFAULT_PORT_BASE: u16 = 24000;
const WEB_OFFSET: u16 = 0;
const WANDA_OFFSET: u16 = 1;
const AMQP_OFFSET: u16 = 2;
const CONTROLLER_OFFSET: u16 = 900;
/// The address of the controller inside the compose network.
pub const CONTROLLER_URL: &str = "http://controller:24900";
/// The address of web inside the compose network, as the agents and wanda see it.
pub const WEB_URL: &str = "http://web:4000";

const PLATFORM: &str = "linux/amd64";
const WEB_IMAGE: &str = "registry.suse.com/trento/trento-web:3.2.0";
const WANDA_IMAGE: &str = "registry.suse.com/trento/trento-wanda:2.2.0";
const CHECKS_IMAGE: &str = "registry.suse.com/trento/trento-checks:1.4.0";
const POSTGRES_IMAGE: &str = "registry.suse.com/suse/postgres:17.5";
const RABBITMQ_IMAGE: &str = "docker.io/rabbitmq:3.12.6-management-alpine";
const CONTROLLER_IMAGE: &str = "barbecue/controller:local";
/// The cargo target cache of the image builds. A second project gets its own, see
/// `ComposeSpec::build_args`.
const TARGET_CACHE: &str = "barbecue-target-amd64";
/// The project whose images keep the plain names.
const DEFAULT_PROJECT: &str = "default";
/// The agent RPM version the fake-host image installs (global constraint: agent 3.2.0).
pub const AGENT_VERSION: &str = "3.2.0";
/// BEAM under amd64 emulation on arm64 runs stale JIT code unless it maps code once.
const ERL_FLAGS: &str = "+JMsingle true";
/// The cloud metadata address. fakehost serves it inside each fake host.
const METADATA_ADDRESS: &str = "169.254.169.254";
/// The name the GCP discovery of the agent asks for (internal/core/cloud/gcp.go).
const GCP_METADATA_HOST: &str = "metadata.google.internal";
/// The folder the wanda image reads checks from. The checks image copies its catalog there.
const CHECKS_DIR: &str = "/usr/share/trento/checks";
/// Where a fake host finds the CA of `up --ca-file`. fakehost reads `BARBECUE_CA_FILE`.
pub const CA_IN_CONTAINER: &str = "/run/barbecue/ca.pem";
/// The service that checks, before the hosts start, that a fake host reaches the server.
pub const PREFLIGHT: &str = "preflight";

/// Names the stack uses for its own services. A model host may not take one.
const STACK_SERVICES: &[&str] = &[
    "controller",
    "postgres",
    "rabbitmq",
    "checks",
    "wanda",
    "web",
    PREFLIGHT,
];

/// An IPv4 network such as `172.31.0.0/24`. The lower half holds the static host IPs of the
/// model, the upper half is the range docker picks dynamic addresses from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subnet {
    network: Ipv4Addr,
    prefix: u8,
}

impl Subnet {
    fn base(self) -> u32 {
        u32::from(self.network)
    }

    fn size(self) -> u32 {
        1 << (32 - u32::from(self.prefix))
    }

    pub fn contains(self, ip: Ipv4Addr) -> bool {
        u32::from(ip) & !(self.size() - 1) == self.base()
    }

    pub fn gateway(self) -> Ipv4Addr {
        Ipv4Addr::from(self.base() + 1)
    }

    fn broadcast(self) -> Ipv4Addr {
        Ipv4Addr::from(self.base() + self.size() - 1)
    }

    /// The upper half: services without a static IP get their address from here.
    pub fn dynamic_range(self) -> Subnet {
        Subnet {
            network: Ipv4Addr::from(self.base() + self.size() / 2),
            prefix: self.prefix + 1,
        }
    }
}

impl FromStr for Subnet {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Subnet> {
        let (ip, prefix) = s
            .split_once('/')
            .with_context(|| format!("subnet {s:?} needs a prefix length, like 172.31.0.0/24"))?;
        let network: Ipv4Addr = ip.parse().with_context(|| format!("subnet {s:?}"))?;
        let prefix: u8 = prefix.parse().with_context(|| format!("subnet {s:?}"))?;
        // A /28 leaves 6 static and 7 dynamic addresses: enough for the server stack.
        ensure!(
            (8..=28).contains(&prefix),
            "subnet {s:?}: the prefix length must be between 8 and 28"
        );
        let subnet = Subnet { network, prefix };
        ensure!(
            u32::from(network) & (subnet.size() - 1) == 0,
            "subnet {s:?} has host bits set"
        );
        Ok(subnet)
    }
}

impl std::fmt::Display for Subnet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

impl Subnet {
    /// The address with the host part of `ip` in this subnet. A model IP keeps its host
    /// part, so `172.31.0.11` becomes `172.31.8.11` in `172.31.8.0/24` and stays
    /// `172.31.0.11` in the default subnet.
    pub fn relocate(self, ip: Ipv4Addr) -> Ipv4Addr {
        Ipv4Addr::from(self.base() | (u32::from(ip) & (self.size() - 1)))
    }
}

/// The published ports of a stack: `port base + offset`, on 127.0.0.1 only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ports {
    base: u16,
}

impl Default for Ports {
    fn default() -> Ports {
        Ports {
            base: DEFAULT_PORT_BASE,
        }
    }
}

impl Ports {
    pub fn new(base: u16) -> Result<Ports> {
        ensure!(
            (1024..=u16::MAX - CONTROLLER_OFFSET).contains(&base),
            "port base {base}: use 1024 to {}, so that every port (base + {CONTROLLER_OFFSET} for the controller) is unprivileged and valid",
            u16::MAX - CONTROLLER_OFFSET
        );
        Ok(Ports { base })
    }

    pub fn base(self) -> u16 {
        self.base
    }

    pub fn web(self) -> u16 {
        self.base + WEB_OFFSET
    }

    pub fn wanda(self) -> u16 {
        self.base + WANDA_OFFSET
    }

    /// RabbitMQ of a stack with a server, so that the agents of another stack can use it.
    pub fn amqp(self) -> u16 {
        self.base + AMQP_OFFSET
    }

    pub fn controller(self) -> u16 {
        self.base + CONTROLLER_OFFSET
    }
}

impl std::fmt::Display for Ports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.base)
    }
}

impl FromStr for Ports {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Ports> {
        let base: u16 = s
            .parse()
            .with_context(|| format!("port base {s:?} is not a port number"))?;
        Ports::new(base)
    }
}

/// Where the fake-host image gets the agent from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentSource {
    /// The released RPM from OBS `devel:sap:trento`, repository `SLES16.0`.
    Rpm,
    /// A branch, tag or commit of `trento-project/agent`, built in the image.
    Git(String),
    /// A local binary, copied into the image.
    File(PathBuf),
}

impl AgentSource {
    /// The `AGENT_SOURCE` build argument of `images/fakehost/Dockerfile`.
    pub fn kind(&self) -> &'static str {
        match self {
            AgentSource::Rpm => "rpm",
            AgentSource::Git(_) => "git",
            AgentSource::File(_) => "file",
        }
    }

    /// The image tag. An rpm tag names the pinned version. A file source is local to one
    /// project, so its tag names the project. Other projects than `default` add their name
    /// to every tag, see `image_suffix`.
    pub fn image(&self, project: &str) -> String {
        let tag = match self {
            AgentSource::Rpm => format!("rpm-{AGENT_VERSION}{}", image_suffix(project)),
            AgentSource::Git(reference) => {
                format!("git-{}{}", tag_safe(reference), image_suffix(project))
            }
            AgentSource::File(_) => format!("file-{}", tag_safe(project)),
        };
        format!("barbecue/fakehost:{tag}")
    }
}

impl FromStr for AgentSource {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<AgentSource> {
        match s.split_once(':') {
            None if s == "rpm" => Ok(AgentSource::Rpm),
            Some(("git", reference)) if !reference.is_empty() => {
                Ok(AgentSource::Git(reference.to_string()))
            }
            Some(("file", path)) if !path.is_empty() => Ok(AgentSource::File(PathBuf::from(path))),
            _ => bail!("agent source {s:?}: use rpm, git:<ref> or file:<path>"),
        }
    }
}

/// The default project keeps the plain image names. Any other project builds its own images,
/// so a stack from another checkout never replaces the images of a running stack.
fn image_suffix(project: &str) -> String {
    if project == DEFAULT_PROJECT {
        String::new()
    } else {
        format!("-{}", tag_safe(project))
    }
}

/// The controller image of a project.
pub fn controller_image(project: &str) -> String {
    format!("{CONTROLLER_IMAGE}{}", image_suffix(project))
}

/// A docker tag allows `[A-Za-z0-9_.-]`, at most 128 characters, and no leading `.` or `-`.
fn tag_safe(text: &str) -> String {
    let tag: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(100)
        .collect();
    tag.trim_start_matches(['.', '-']).to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeHost {
    pub name: String,
    pub ip: Ipv4Addr,
}

/// The hosts with their IPs moved into the subnet, see `Subnet::relocate`.
pub fn relocate_hosts(subnet: Subnet, hosts: &[FakeHost]) -> Vec<FakeHost> {
    hosts
        .iter()
        .map(|host| FakeHost {
            name: host.name.clone(),
            ip: subnet.relocate(host.ip),
        })
        .collect()
}

/// The hosts of a model with their static IPs.
pub fn fake_hosts(model: &Value) -> Result<Vec<FakeHost>> {
    let hosts = model
        .get("hosts")
        .and_then(Value::as_array)
        .context("the model has no hosts")?;
    hosts
        .iter()
        .map(|host| {
            let name = host
                .get("name")
                .and_then(Value::as_str)
                .context("a host has no name")?;
            let ip = host
                .get("ip")
                .and_then(Value::as_str)
                .with_context(|| format!("host {name} has no ip"))?
                .parse()
                .with_context(|| format!("host {name}: ip is not an IPv4 address"))?;
            Ok(FakeHost {
                name: name.to_string(),
                ip,
            })
        })
        .collect()
}

/// Everything the compose file depends on. Paths must be absolute: docker resolves
/// relative paths against the folder of the compose file.
pub struct ComposeSpec {
    pub project: String,
    pub subnet: Subnet,
    pub ports: Ports,
    /// The hosts with their IPs in `subnet`, see `relocate_hosts`.
    pub hosts: Vec<FakeHost>,
    /// The barbecue checkout: the build context of both images, when the stack builds them.
    pub repo: PathBuf,
    /// Mounted at `/scenarios`. A reset may load any scenario below it.
    pub scenarios_root: PathBuf,
    /// The folder name of the scenario below `scenarios_root`.
    pub scenario: String,
    /// A template folder mounted over `/templates` of the controller. `None`: the controller
    /// uses the templates in its image.
    pub templates: Option<PathBuf>,
    /// `.barbecue/<project>/`: env files, the postgres init script, the agent build context.
    pub state_dir: PathBuf,
    pub agent_source: AgentSource,
    /// Build the images from `repo`, or pull prebuilt ones.
    pub images: Images,
    pub with_server: bool,
    /// Collector mode: no Trento server, the controller takes the agent payloads. RabbitMQ
    /// still runs, because the agent does not start without it.
    pub collector: bool,
    /// The docker host is arm64, so the amd64 BEAM images need `ERL_FLAGS`.
    pub arm64: bool,
    /// A Trento server outside the stack (`up --server-url`).
    pub external: Option<External>,
}

/// What the fake hosts need to use a Trento server outside the stack. It holds no secret:
/// the AMQP URL with its password goes to the agents through the controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct External {
    /// compose `extra_hosts` entries, `<name>:host-gateway`, see `stack::reach`.
    pub extra_hosts: Vec<String>,
    /// A CA certificate file (absolute path) that the fake hosts trust.
    pub ca_file: Option<PathBuf>,
    /// The web URL as the agents use it.
    pub server_url: String,
    /// `host:port` of the AMQP broker as the agents reach it.
    pub amqp_address: String,
}

impl ComposeSpec {
    fn state_file(&self, name: &str) -> String {
        path_text(&self.state_dir.join(name))
    }

    /// The build arguments every image of the stack shares. Cargo decides freshness by file
    /// times, so a build from another checkout could reuse the binaries of this one: each
    /// project other than `default` gets its own cargo target cache.
    fn build_args(&self) -> BTreeMap<String, String> {
        let mut args = BTreeMap::new();
        if self.project != DEFAULT_PROJECT {
            args.insert(
                "CARGO_TARGET_CACHE".to_string(),
                format!("{TARGET_CACHE}-{}", tag_safe(&self.project)),
            );
        }
        args
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The compose project name. Every stack's name starts with `barbecue-`.
pub fn project_name(project: &str) -> String {
    format!("barbecue-{project}")
}

/// Checks that the model hosts can run on the subnet: valid unique names, and unique
/// static IPs in the lower half of the subnet, off the network, gateway and broadcast address.
pub fn validate_hosts(subnet: Subnet, hosts: &[FakeHost]) -> Result<()> {
    ensure!(!hosts.is_empty(), "the model has no hosts");
    let dynamic = subnet.dynamic_range();
    let mut names = BTreeSet::new();
    let mut ips = BTreeSet::new();
    for host in hosts {
        let name = &host.name;
        let valid_name = name.len() <= 63
            && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        ensure!(
            valid_name,
            "host {name:?}: a host name must be a lowercase DNS label (a-z, 0-9, -)"
        );
        ensure!(
            !STACK_SERVICES.contains(&name.as_str()),
            "host {name:?}: the stack uses this name for a service"
        );
        ensure!(names.insert(name.clone()), "host {name:?} appears twice");
        let ip = host.ip;
        ensure!(
            subnet.contains(ip),
            "host {name}: {ip} is outside the subnet {subnet} (pass --subnet or change the IPs in scenario.yaml)"
        );
        ensure!(
            ip != subnet.network && ip != subnet.gateway() && ip != subnet.broadcast(),
            "host {name}: {ip} is the network, gateway or broadcast address of {subnet}"
        );
        ensure!(
            !dynamic.contains(ip),
            "host {name}: {ip} is in {dynamic}, the range docker gives to other services; use the lower half of {subnet}"
        );
        ensure!(ips.insert(ip), "host {name}: {ip} is taken by another host");
    }
    Ok(())
}

/// The compose file as YAML text.
pub fn render(spec: &ComposeSpec) -> Result<String> {
    ensure!(
        !(spec.with_server && spec.collector),
        "a stack is either a collector or has a Trento server, not both"
    );
    validate_hosts(spec.subnet, &spec.hosts)?;
    let mut services = BTreeMap::new();
    services.insert("controller".to_string(), controller(spec));
    for host in &spec.hosts {
        services.insert(host.name.clone(), fake_host(spec, host));
    }
    let mut volumes = BTreeMap::new();
    if spec.with_server {
        services.insert("postgres".into(), postgres(spec));
        services.insert("rabbitmq".into(), rabbitmq(spec));
        services.insert("checks".into(), checks());
        services.insert("wanda".into(), wanda(spec));
        services.insert("web".into(), web(spec));
        for name in ["postgres-data", "rabbitmq-data", "checks"] {
            volumes.insert(name.to_string(), BTreeMap::new());
        }
    } else if spec.collector {
        services.insert("rabbitmq".into(), rabbitmq(spec));
        volumes.insert("rabbitmq-data".to_string(), BTreeMap::new());
    }
    if let Some(external) = &spec.external {
        services.insert(PREFLIGHT.to_string(), preflight(spec, external));
    }
    let compose = Compose {
        name: project_name(&spec.project),
        services,
        networks: BTreeMap::from([(
            NETWORK.to_string(),
            Network {
                ipam: Ipam {
                    config: vec![IpamConfig {
                        subnet: spec.subnet.to_string(),
                        ip_range: spec.subnet.dynamic_range().to_string(),
                        gateway: spec.subnet.gateway().to_string(),
                    }],
                },
            },
        )]),
        volumes,
    };
    let header = "# Generated by `barbecue up`. Secrets live in the env files next to this file.\n";
    Ok(format!("{header}{}", serde_yaml_ng::to_string(&compose)?))
}

/// The fake-host services of a compose file that `render` wrote, sorted.
pub fn fake_host_services(compose_text: &str) -> Result<Vec<String>> {
    let compose: Value =
        serde_yaml_ng::from_str(compose_text).context("reading the compose file")?;
    let services = compose
        .get("services")
        .and_then(Value::as_object)
        .context("the compose file has no services")?;
    // Only fake hosts know their host name: BARBECUE_HOST.
    Ok(services
        .iter()
        .filter(|(_, s)| s.pointer("/environment/BARBECUE_HOST").is_some())
        .map(|(name, _)| name.clone())
        .collect())
}

fn on_network() -> BTreeMap<String, Attach> {
    BTreeMap::from([(NETWORK.to_string(), Attach { ipv4_address: None })])
}

fn localhost_port(host: u16, container: u16) -> String {
    format!("127.0.0.1:{host}:{container}")
}

fn depends(pairs: &[(&str, &'static str)]) -> BTreeMap<String, Depends> {
    pairs
        .iter()
        .map(|(name, condition)| (name.to_string(), Depends { condition }))
        .collect()
}

fn erl_flags(spec: &ComposeSpec, environment: &mut BTreeMap<String, String>) {
    if spec.arm64 {
        environment.insert("ERL_FLAGS".into(), ERL_FLAGS.into());
    }
}

fn controller(spec: &ComposeSpec) -> Service {
    let args = vec![
        "--scenario".to_string(),
        format!("/scenarios/{}", spec.scenario),
        "--scenarios-root".into(),
        "/scenarios".into(),
        "--templates".into(),
        "/templates".into(),
        "--listen".into(),
        format!("0.0.0.0:{CONTROLLER_PORT}"),
    ];
    Service {
        image: spec
            .images
            .controller()
            .unwrap_or_else(|| controller_image(&spec.project)),
        build: spec.images.build().then(|| Build {
            context: path_text(&spec.repo),
            dockerfile: "images/controller/Dockerfile".into(),
            args: spec.build_args(),
            additional_contexts: BTreeMap::new(),
        }),
        platform: Some(PLATFORM),
        command: Some(args),
        // An environment variable, not a flag: an older controller image ignores it.
        environment: BTreeMap::from([("BARBECUE_SUBNET".to_string(), spec.subnet.to_string())]),
        env_file: vec![spec.state_file("barbecue.env")],
        ports: vec![localhost_port(spec.ports.controller(), CONTROLLER_PORT)],
        volumes: std::iter::once(format!("{}:/scenarios:ro", path_text(&spec.scenarios_root)))
            .chain(
                spec.templates
                    .iter()
                    .map(|dir| format!("{}:/templates:ro", path_text(dir))),
            )
            .collect(),
        networks: on_network(),
        ..Service::default()
    }
}

/// The image of the fake hosts, and its build when the stack builds its own images.
fn fake_host_image(spec: &ComposeSpec) -> (String, Option<Build>) {
    let source = &spec.agent_source;
    let mut args = spec.build_args();
    args.insert("AGENT_SOURCE".to_string(), source.kind().to_string());
    match source {
        AgentSource::Rpm => {
            args.insert("AGENT_VERSION".into(), AGENT_VERSION.into());
        }
        AgentSource::Git(reference) => {
            args.insert("AGENT_REF".into(), reference.clone());
        }
        AgentSource::File(_) => {}
    }
    let image = spec
        .images
        .fakehost()
        .unwrap_or_else(|| source.image(&spec.project));
    let build = spec.images.build().then(|| Build {
        context: path_text(&spec.repo),
        dockerfile: "images/fakehost/Dockerfile".into(),
        args,
        // The `file` source copies the binary from here; the other sources ignore it.
        additional_contexts: BTreeMap::from([("agent".to_string(), spec.state_file("agent"))]),
    });
    (image, build)
}

/// The names a fake host resolves without DNS.
fn fake_host_names(spec: &ComposeSpec) -> Vec<String> {
    // The agent resolves SAPDBHOST and peer names through DNS.
    let mut names: Vec<String> = spec
        .hosts
        .iter()
        .map(|h| format!("{}:{}", h.name, h.ip))
        .chain([format!("{GCP_METADATA_HOST}:{METADATA_ADDRESS}")])
        .collect();
    // A server on this machine: its names point at the docker host.
    if let Some(external) = &spec.external {
        names.extend(external.extra_hosts.iter().cloned());
    }
    names
}

/// The CA mount and the variable that tells fakehost where it is.
fn ca_mount(spec: &ComposeSpec, environment: &mut BTreeMap<String, String>) -> Vec<String> {
    match spec.external.as_ref().and_then(|e| e.ca_file.as_ref()) {
        Some(ca) => {
            environment.insert("BARBECUE_CA_FILE".into(), CA_IN_CONTAINER.into());
            vec![format!("{}:{CA_IN_CONTAINER}:ro", path_text(ca))]
        }
        None => Vec::new(),
    }
}

fn fake_host(spec: &ComposeSpec, host: &FakeHost) -> Service {
    let (image, build) = fake_host_image(spec);
    let mut environment = BTreeMap::from([
        (
            "BARBECUE_CONTROLLER".to_string(),
            CONTROLLER_URL.to_string(),
        ),
        ("BARBECUE_HOST".to_string(), host.name.clone()),
    ]);
    let volumes = ca_mount(spec, &mut environment);
    // fakehost writes the /etc/hosts of the model over docker's. It keeps docker's lines for
    // the names of a server on this machine.
    if let Some(external) = spec.external.as_ref().filter(|e| !e.extra_hosts.is_empty()) {
        let names: Vec<&str> = external
            .extra_hosts
            .iter()
            .filter_map(|entry| entry.split_once(':').map(|(name, _)| name))
            .collect();
        environment.insert("BARBECUE_KEEP_HOSTS".into(), names.join(","));
    }
    Service {
        image,
        build,
        platform: Some(PLATFORM),
        // The agent reports os.Hostname(), and SAP discovery compares it with the model.
        hostname: Some(host.name.clone()),
        // fakehost would be PID 1 and would not reap the agent's grandchildren.
        init: Some(true),
        environment,
        env_file: vec![spec.state_file("barbecue.env")],
        volumes,
        networks: BTreeMap::from([(
            NETWORK.to_string(),
            Attach {
                ipv4_address: Some(host.ip.to_string()),
            },
        )]),
        extra_hosts: fake_host_names(spec),
        // fakehost adds the model addresses and routes the metadata address to itself.
        // NET_ADMIN applies to the network namespace of the container only.
        cap_add: vec!["NET_ADMIN".to_string()],
        depends_on: depends(&[("controller", "service_started")]),
        ..Service::default()
    }
}

/// `docker compose run --rm preflight`: a fake-host container with the same names and the
/// same CA checks that web answers and that the AMQP port takes a connection. It has no
/// static IP, so it also runs while the hosts run.
fn preflight(spec: &ComposeSpec, external: &External) -> Service {
    let (image, build) = fake_host_image(spec);
    let mut environment = BTreeMap::new();
    let volumes = ca_mount(spec, &mut environment);
    Service {
        image,
        build,
        platform: Some(PLATFORM),
        profiles: vec![PREFLIGHT.to_string()],
        entrypoint: Some(vec![
            "/usr/local/bin/fakehost".to_string(),
            "preflight".to_string(),
        ]),
        command: Some(vec![
            "--http".to_string(),
            external.server_url.clone(),
            "--tcp".to_string(),
            external.amqp_address.clone(),
        ]),
        environment,
        volumes,
        networks: on_network(),
        extra_hosts: fake_host_names(spec),
        ..Service::default()
    }
}

fn postgres(spec: &ComposeSpec) -> Service {
    Service {
        image: POSTGRES_IMAGE.into(),
        platform: Some(PLATFORM),
        env_file: vec![spec.state_file("postgres.env")],
        volumes: vec![
            "postgres-data:/var/lib/pgsql/data".into(),
            format!(
                "{}:/docker-entrypoint-initdb.d/barbecue.sql:ro",
                spec.state_file("postgres-init.sql")
            ),
        ],
        networks: on_network(),
        // Over TCP: the temporary server of the init phase listens on the socket only.
        healthcheck: Some(Healthcheck {
            test: vec![
                "CMD-SHELL".into(),
                "pg_isready -h 127.0.0.1 -U postgres -d postgres".into(),
            ],
            interval: "5s",
            timeout: "5s",
            retries: 60,
            start_period: "10s",
        }),
        ..Service::default()
    }
}

fn rabbitmq(spec: &ComposeSpec) -> Service {
    // No ERL_FLAGS: this image runs OTP 25, which rejects +JMsingle, and boots fine emulated.
    let environment = BTreeMap::from([("RABBITMQ_DEFAULT_USER".to_string(), "trento".to_string())]);
    // The agents of another stack on this machine can use the broker of a server stack.
    let ports = if spec.with_server {
        vec![localhost_port(spec.ports.amqp(), 5672)]
    } else {
        Vec::new()
    };
    Service {
        image: RABBITMQ_IMAGE.into(),
        platform: Some(PLATFORM),
        hostname: Some("rabbitmq".into()),
        environment,
        env_file: vec![spec.state_file("rabbitmq.env")],
        ports,
        volumes: vec!["rabbitmq-data:/var/lib/rabbitmq".into()],
        networks: on_network(),
        healthcheck: Some(Healthcheck {
            test: vec![
                "CMD".into(),
                "rabbitmq-diagnostics".into(),
                "-q".into(),
                "check_port_connectivity".into(),
            ],
            interval: "10s",
            timeout: "30s",
            retries: 30,
            start_period: "20s",
        }),
        ..Service::default()
    }
}

/// Runs once (compose restarts nothing by default): the image's entrypoint copies its
/// catalog into the `checks` volume.
fn checks() -> Service {
    Service {
        image: CHECKS_IMAGE.into(),
        platform: Some(PLATFORM),
        volumes: vec![format!("checks:{CHECKS_DIR}")],
        networks: on_network(),
        ..Service::default()
    }
}

/// Runs the release's migrations, then starts it. The image's entrypoint is the binary.
fn release_command(binary: &str, init: &str) -> (Vec<String>, Vec<String>) {
    (
        vec!["sh".into(), "-c".into()],
        vec![format!("{binary} eval '{init}' && exec {binary} start")],
    )
}

fn wanda(spec: &ComposeSpec) -> Service {
    let (entrypoint, command) = release_command("/usr/lib/wanda/bin/wanda", "Wanda.Release.init()");
    let mut environment = BTreeMap::from([
        ("PORT".to_string(), "4000".to_string()),
        ("AUTH_SERVER_URL".into(), WEB_URL.into()),
        // The browser calls wanda from the web page, so the allowed origin is the web URL.
        (
            "CORS_ORIGIN".into(),
            format!("http://localhost:{}", spec.ports.web()),
        ),
    ]);
    erl_flags(spec, &mut environment);
    Service {
        image: WANDA_IMAGE.into(),
        platform: Some(PLATFORM),
        entrypoint: Some(entrypoint),
        command: Some(command),
        environment,
        env_file: vec![spec.state_file("wanda.env")],
        ports: vec![localhost_port(spec.ports.wanda(), 4000)],
        volumes: vec![format!("checks:{CHECKS_DIR}:ro")],
        networks: on_network(),
        depends_on: depends(&[
            ("postgres", "service_healthy"),
            ("rabbitmq", "service_healthy"),
            ("checks", "service_completed_successfully"),
        ]),
        ..Service::default()
    }
}

fn web(spec: &ComposeSpec) -> Service {
    let (entrypoint, command) =
        release_command("/usr/lib/trento/bin/trento", "Trento.Release.init()");
    let mut environment = BTreeMap::from([
        ("PORT".to_string(), "4000".to_string()),
        ("ADMIN_USER".into(), "admin".into()),
        ("TRENTO_WEB_ORIGIN".into(), "localhost".into()),
        // The browser reaches wanda here (web 3.2.0 config/runtime.exs, page_controller.ex).
        (
            "CHECKS_SERVICE_BASE_URL".into(),
            format!("http://localhost:{}", spec.ports.wanda()),
        ),
        ("CHARTS_ENABLED".into(), "false".into()),
        ("ENABLE_ALERTING".into(), "false".into()),
    ]);
    erl_flags(spec, &mut environment);
    Service {
        image: WEB_IMAGE.into(),
        platform: Some(PLATFORM),
        entrypoint: Some(entrypoint),
        command: Some(command),
        environment,
        env_file: vec![spec.state_file("web.env")],
        ports: vec![localhost_port(spec.ports.web(), 4000)],
        networks: on_network(),
        depends_on: depends(&[
            ("postgres", "service_healthy"),
            ("rabbitmq", "service_healthy"),
        ]),
        ..Service::default()
    }
}

#[derive(Serialize)]
struct Compose {
    name: String,
    services: BTreeMap<String, Service>,
    networks: BTreeMap<String, Network>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    volumes: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Serialize, Default)]
struct Service {
    image: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    build: Option<Build>,
    #[serde(skip_serializing_if = "Option::is_none")]
    platform: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    profiles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hostname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    init: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    entrypoint: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<Vec<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    environment: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    env_file: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    ports: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    volumes: Vec<String>,
    networks: BTreeMap<String, Attach>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    extra_hosts: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cap_add: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    depends_on: BTreeMap<String, Depends>,
    #[serde(skip_serializing_if = "Option::is_none")]
    healthcheck: Option<Healthcheck>,
}

#[derive(Serialize)]
struct Build {
    context: String,
    dockerfile: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    args: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    additional_contexts: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct Attach {
    #[serde(skip_serializing_if = "Option::is_none")]
    ipv4_address: Option<String>,
}

#[derive(Serialize)]
struct Depends {
    condition: &'static str,
}

#[derive(Serialize)]
struct Healthcheck {
    test: Vec<String>,
    interval: &'static str,
    timeout: &'static str,
    retries: u32,
    start_period: &'static str,
}

#[derive(Serialize)]
struct Network {
    ipam: Ipam,
}

#[derive(Serialize)]
struct Ipam {
    config: Vec<IpamConfig>,
}

#[derive(Serialize)]
struct IpamConfig {
    subnet: String,
    ip_range: String,
    gateway: String,
}
