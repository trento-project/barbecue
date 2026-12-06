// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The docker compose stack: compose generation, secrets, docker and the HTTP clients.

pub mod compose;
pub mod images;
pub mod reach;
pub mod registered;
pub mod secrets;
pub use crate::trento;

use anyhow::{Context, Result, bail, ensure};
use barbecue_core::api::{
    AgentSettings, CallRecord, CollectedPayload, HostInfo, Identities, StateView,
};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The folder that holds the state of every stack, relative to the current directory, when
/// `BARBECUE_STATE_DIR` is not set.
pub const STATE_ROOT: &str = ".barbecue";
/// The environment variable that names the folder of the stack states.
pub const STATE_DIR_ENV: &str = "BARBECUE_STATE_DIR";
pub const DEFAULT_PROJECT: &str = "default";

/// The folder that holds the state of every stack: `BARBECUE_STATE_DIR`, else `.barbecue`
/// in the current directory. An empty value counts as unset.
pub fn state_root() -> PathBuf {
    std::env::var_os(STATE_DIR_ENV)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(STATE_ROOT))
}

/// `<state root>/<project>/`: the compose file, generated secrets and env files. Mode 0700.
pub struct StackDir {
    project: String,
    /// The state root as given, made absolute: the place that `NoStack` names.
    root: PathBuf,
    dir: PathBuf,
}

/// There is no stack of `project` in `root`: the folder of the project is missing, or it
/// has no stack.json (a failed `up` can leave one). A command that needs a stack refuses
/// before any change, so the fleet commands exit 1 on it (`cli::exit`).
#[derive(Debug)]
pub struct NoStack {
    pub project: String,
    pub root: PathBuf,
}

impl std::fmt::Display for NoStack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "no stack {} in {}: run `barbecue up` first, or set {STATE_DIR_ENV} to the folder that holds it",
            self.project,
            self.root.display()
        )
    }
}

impl std::error::Error for NoStack {}

fn absolute(root: &Path) -> PathBuf {
    std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())
}

fn validate_project(project: &str) -> Result<()> {
    let valid = project
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && project
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'));
    ensure!(
        valid,
        "project {project:?}: use lowercase letters, digits, - and _, starting with a letter or digit"
    );
    Ok(())
}

impl StackDir {
    /// Creates the folder if needed. A project name is a lowercase compose name.
    pub fn new(root: &Path, project: &str) -> Result<StackDir> {
        validate_project(project)?;
        for dir in [root.to_path_buf(), root.join(project)] {
            fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
                .with_context(|| format!("restricting {}", dir.display()))?;
        }
        let dir = root
            .join(project)
            .canonicalize()
            .context("resolving the state folder")?;
        Ok(StackDir {
            project: project.to_string(),
            root: absolute(root),
            dir,
        })
    }

    /// The existing stack of a project below the state root (`state_root`). It creates
    /// nothing: without the folder of the project, it fails with `NoStack`.
    pub fn open(project: &str) -> Result<StackDir> {
        validate_project(project)?;
        let root = absolute(&state_root());
        let dir = root.join(project);
        if !dir.is_dir() {
            return Err(NoStack {
                project: project.to_string(),
                root,
            }
            .into());
        }
        let dir = dir.canonicalize().context("resolving the state folder")?;
        let me = nix::unistd::geteuid().as_raw();
        let root_dir = root.canonicalize().context("resolving the state root")?;
        check_trusted(&root_dir, true, me)?;
        check_trusted(&dir, true, me)?;
        let info = dir.join("stack.json");
        if info.exists() {
            check_trusted(&info, false, me)?;
        }
        Ok(StackDir {
            project: project.to_string(),
            root,
            dir,
        })
    }

    /// The stack of a project below the state root, created if needed, for `barbecue up`.
    pub fn create(project: &str) -> Result<StackDir> {
        StackDir::new(&state_root(), project)
    }

    pub fn project(&self) -> &str {
        &self.project
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn compose_file(&self) -> PathBuf {
        self.path("compose.yaml")
    }

    /// stack.json. Without it, there is no stack: `NoStack`.
    pub fn read_info(&self) -> Result<StackInfo> {
        let path = self.path("stack.json");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(NoStack {
                    project: self.project.clone(),
                    root: self.root.clone(),
                }
                .into());
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn write_info(&self, info: &StackInfo) -> Result<()> {
        write_private(
            &self.path("stack.json"),
            format!("{}\n", serde_json::to_string_pretty(info)?).as_bytes(),
        )
    }

    pub fn controller_token(&self) -> Result<Option<String>> {
        read_secret(&self.path(secrets::CONTROLLER_TOKEN))
    }

    /// The controller client of this stack, with its token.
    pub fn controller(&self) -> Result<ControllerClient> {
        let info = self.read_info()?;
        ControllerClient::new(&info.controller_url, self.controller_token()?)
    }
}

/// Why a path is not private to the user `me`, if it is not: a symbolic link, the wrong kind,
/// another owner, or writable by the group or by others. `folder` says what it must be.
pub(crate) fn not_private_as(path: &Path, folder: bool, me: u32) -> Option<String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) => return Some(e.to_string()),
    };
    if meta.file_type().is_symlink() {
        return Some("a symbolic link".into());
    }
    if folder && !meta.is_dir() {
        return Some("not a folder".into());
    }
    if !folder && !meta.is_file() {
        return Some("not a file".into());
    }
    if meta.uid() != me {
        return Some(format!("owner {}, not {me}", meta.uid()));
    }
    if meta.mode() & 0o022 != 0 {
        return Some(format!("mode {:o}", meta.mode() & 0o777));
    }
    None
}

/// Refuses a state path that another user owns or that others can write: its `stack.json`
/// names the server and the password file that the commands then use.
pub(crate) fn check_trusted(path: &Path, folder: bool, me: u32) -> Result<()> {
    let Some(problem) = not_private_as(path, folder, me) else {
        return Ok(());
    };
    let fix = if folder { "chmod 700" } else { "chmod 600" };
    bail!(
        "{} is not private to you ({problem}): barbecue will not read a stack from it. \
         Run `{fix} {}` if it is yours, or point {STATE_DIR_ENV} to a folder that is",
        path.display(),
        path.display()
    )
}

/// What a running stack looks like from the outside. Holds paths, never secrets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StackInfo {
    pub project: String,
    pub compose_project: String,
    pub scenario: PathBuf,
    pub controller_url: String,
    /// The Trento web URL the CLI uses, if a server is attached.
    pub server_url: Option<String>,
    pub admin_user: String,
    pub admin_password_file: Option<PathBuf>,
    pub with_server: bool,
    /// Every published port is `port_base + offset`, see `compose::Ports`. A stack file
    /// without it is from a stack on the default ports.
    #[serde(default = "default_port_base")]
    pub port_base: u16,
    /// The network of the stack. The host IPs come from it.
    #[serde(default = "default_subnet")]
    pub subnet: String,
    /// Collector mode: the controller takes the agent payloads, there is no Trento server.
    #[serde(default)]
    pub collector: bool,
    /// The CA of an external server (`up --ca-file`), copied into the state folder.
    #[serde(default)]
    pub ca_file: Option<PathBuf>,
    /// The template folder of the stack (absolute), which the controller mounts at
    /// `/templates`. `None`: the templates built into barbecue, and the controller uses the
    /// copy in its image. The commands that load the scenario on this machine take the
    /// templates from here, see `crate::templates::of_stack`.
    #[serde(default)]
    pub templates: Option<PathBuf>,
}

fn default_port_base() -> u16 {
    compose::DEFAULT_PORT_BASE
}

fn default_subnet() -> String {
    compose::DEFAULT_SUBNET.to_string()
}

impl StackInfo {
    /// A stack without a Trento server yet: the controller URL follows the port base.
    pub fn new(
        stack: &StackDir,
        scenario: PathBuf,
        ports: compose::Ports,
        subnet: compose::Subnet,
    ) -> StackInfo {
        StackInfo {
            project: stack.project().to_string(),
            compose_project: compose::project_name(stack.project()),
            scenario,
            controller_url: format!("http://127.0.0.1:{}", ports.controller()),
            server_url: None,
            admin_user: "admin".to_string(),
            admin_password_file: None,
            with_server: false,
            port_base: ports.base(),
            subnet: subnet.to_string(),
            collector: false,
            ca_file: None,
            templates: None,
        }
    }

    /// The published ports of the stack.
    pub fn ports(&self) -> Result<compose::Ports> {
        compose::Ports::new(self.port_base)
    }

    /// Logs in to the attached Trento server.
    pub async fn trento(&self) -> Result<trento::Trento> {
        let (Some(url), Some(file)) = (&self.server_url, &self.admin_password_file) else {
            bail!("the stack has no Trento server");
        };
        let password = read_secret(file)?
            .with_context(|| format!("{} is missing or empty", file.display()))?;
        let mut client = trento::Trento::with_ca(url, self.ca_file.as_deref())?;
        client.login(&self.admin_user, &password).await?;
        Ok(client)
    }
}

/// Writes a file only the owner can read, replacing it atomically.
pub fn write_private(path: &Path, content: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    file.write_all(content)?;
    file.sync_all()?;
    fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

/// Reads a secret file, trimmed. `None` when it does not exist or is empty.
pub fn read_secret(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let text = text.trim();
            Ok((!text.is_empty()).then(|| text.to_string()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Runs `docker compose -f <file> <args>`. Docker's output goes to stderr, so the
/// command's stdout stays clean for `--json`.
pub fn compose(file: &Path, args: &[&str]) -> Result<()> {
    let status = Command::new("docker")
        .arg("compose")
        .arg("-f")
        .arg(file)
        .args(args)
        .stdout(std::io::stderr())
        .status()
        .context("running docker compose (is docker installed?)")?;
    ensure!(
        status.success(),
        "docker compose {} failed ({status})",
        args.join(" ")
    );
    Ok(())
}

/// True when the docker host is arm64, so amd64 images run emulated.
pub fn docker_is_arm64() -> Result<bool> {
    let output = Command::new("docker")
        .args(["info", "--format", "{{.Architecture}}"])
        .output()
        .context("running docker info (is docker running?)")?;
    ensure!(
        output.status.success(),
        "docker info failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let arch = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(matches!(arch.as_str(), "aarch64" | "arm64"))
}

/// Filters for `GET /v1/calls`.
#[derive(Debug, Default, Clone)]
pub struct CallQuery {
    pub after: Option<u64>,
    pub host: Option<String>,
    pub unmatched: bool,
}

/// The client of the controller API.
pub struct ControllerClient {
    base: String,
    http: reqwest::Client,
}

impl ControllerClient {
    pub fn new(base: &str, token: Option<String>) -> Result<ControllerClient> {
        let mut headers = HeaderMap::new();
        if let Some(token) = token.filter(|t| !t.is_empty()) {
            let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
                .context("the controller token is not a valid header value")?;
            value.set_sensitive(true);
            headers.insert(AUTHORIZATION, value);
        }
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(ControllerClient {
            base: base.trim_end_matches('/').to_string(),
            http,
        })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// Polls `/healthz` until it answers or the time is up.
    pub async fn wait_healthy(&self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let ok = self
                .http
                .get(self.url("/healthz"))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success());
            if ok {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "the controller at {} did not answer within {}s",
                self.base,
                timeout.as_secs()
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    pub async fn put_settings(&self, settings: &AgentSettings) -> Result<()> {
        let response = self
            .http
            .put(self.url("/v1/agent-settings"))
            .json(settings)
            .send()
            .await?;
        checked(response, "PUT /v1/agent-settings").await?;
        Ok(())
    }

    pub async fn hosts(&self) -> Result<Vec<HostInfo>> {
        self.get_json("/v1/hosts").await
    }

    pub async fn state(&self) -> Result<StateView> {
        self.get_json("/v1/state").await
    }

    /// `GET /v1/collected`: the last payload per host and discovery type (collector mode).
    pub async fn collected(&self) -> Result<Vec<CollectedPayload>> {
        self.get_json("/v1/collected").await
    }

    pub async fn action(&self, name: &str) -> Result<StateView> {
        let path = format!("/v1/actions/{name}");
        let response = self.http.post(self.url(&path)).send().await?;
        Ok(checked(response, &format!("POST {path}"))
            .await?
            .json()
            .await?)
    }

    /// `POST /v1/reset`: reloads the scenario with a new salt, so the fake hosts take new
    /// identities. An imported scenario keeps its pinned identities.
    pub async fn reset(&self, scenario: &str, salt: &str) -> Result<StateView> {
        self.reset_with(scenario, salt, Identities::Fixed).await
    }

    /// `reset`, with `identities: salted` to replace the pinned identities of an imported
    /// scenario with those of the salt.
    pub async fn reset_with(
        &self,
        scenario: &str,
        salt: &str,
        identities: Identities,
    ) -> Result<StateView> {
        let response = self
            .http
            .post(self.url("/v1/reset"))
            .json(&serde_json::json!({
                "scenario": scenario,
                "salt": salt,
                "identities": identities,
            }))
            .send()
            .await?;
        Ok(checked(response, "POST /v1/reset").await?.json().await?)
    }

    /// `POST /v1/patches`
    pub async fn patches(&self, patches: &[barbecue_core::model::Patch]) -> Result<StateView> {
        let response = self
            .http
            .post(self.url("/v1/patches"))
            .json(patches)
            .send()
            .await?;
        Ok(checked(response, "POST /v1/patches").await?.json().await?)
    }

    pub async fn calls(&self, query: &CallQuery) -> Result<Vec<CallRecord>> {
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(after) = query.after {
            params.push(("after", after.to_string()));
        }
        if let Some(host) = &query.host {
            params.push(("host", host.clone()));
        }
        if query.unmatched {
            params.push(("unmatched", "true".into()));
        }
        let response = self
            .http
            .get(self.url("/v1/calls"))
            .query(&params)
            .send()
            .await?;
        Ok(checked(response, "GET /v1/calls").await?.json().await?)
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let response = self.http.get(self.url(path)).send().await?;
        Ok(checked(response, &format!("GET {path}"))
            .await?
            .json()
            .await?)
    }
}

/// An HTTP answer with an error status: the request, the status and the server's message.
#[derive(Debug)]
pub struct StatusError {
    pub what: String,
    pub status: reqwest::StatusCode,
    pub message: String,
}

impl std::fmt::Display for StatusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}: {}", self.what, self.status, self.message)
    }
}

impl std::error::Error for StatusError {}

/// The HTTP status of an error from `checked`, if it is one.
pub fn http_status(error: &anyhow::Error) -> Option<reqwest::StatusCode> {
    error.downcast_ref::<StatusError>().map(|e| e.status)
}

/// Turns an error status into an error that carries the status and the server's message.
pub(crate) async fn checked(response: reqwest::Response, what: &str) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    let message = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("error").map(|e| e.to_string()))
        .unwrap_or_else(|| body.chars().take(300).collect());
    Err(StatusError {
        what: what.to_string(),
        status,
        message,
    }
    .into())
}

#[cfg(test)]
mod private_tests {
    use super::*;

    #[test]
    fn another_owner_or_a_group_writable_mode_is_not_private() {
        let tmp = tempfile::tempdir().unwrap();
        let me = nix::unistd::geteuid().as_raw();
        assert_eq!(not_private_as(tmp.path(), true, me), None);
        let reason = not_private_as(tmp.path(), true, me + 1).unwrap();
        assert!(reason.starts_with("owner "), "{reason}");
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o770)).unwrap();
        assert_eq!(
            not_private_as(tmp.path(), true, me).as_deref(),
            Some("mode 770")
        );
        let message = check_trusted(tmp.path(), true, me).unwrap_err().to_string();
        assert!(message.contains("chmod 700"), "{message}");
        assert!(
            message.contains(&tmp.path().display().to_string()),
            "{message}"
        );
    }
}
