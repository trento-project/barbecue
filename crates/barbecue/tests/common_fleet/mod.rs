// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! A stack for the fleet commands that change the model and wait for web (`act`, `set`,
//! `agent`): a real controller on a free port, hosts `a` and `b` that sync their files like
//! fakehost, and on a server stack a fake web that lists the hosts and heartbeats of the
//! test. The barbecue binary runs with its own cache folder, so the embedded templates go to
//! the stack's temporary folder.

#![allow(dead_code)]

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use barbecue::controller::{self, Config};
use barbecue::stack::compose::{DEFAULT_SUBNET, Ports};
use barbecue::stack::{StackDir, StackInfo, secrets, write_private};
use barbecue_core::api::HostInfo;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const TOKEN: &str = "controller-token";
const PASSWORD: &str = "Pa55wOrdXk9q";
const ACCESS_TOKEN: &str = "eyJhbGciOiJIUzI1NiJ9.access-token-of-the-test";

const SCENARIO: &str = r#"
name: land
hosts:
  - name: a
    ip: 172.31.0.11
    saptune: { status: { tuning: compliant } }
  - name: b
    ip: 172.31.0.12
    saptune: { status: { tuning: compliant } }
"#;

const ACTIONS: &str = r#"
retune-a:
  - set: { path: "hosts[name=a].saptune.status.tuning", value: retuned }
"#;

/// The hosts that the fake web lists: `(agent ID, heartbeat)`.
pub type WebHosts = Arc<Mutex<Vec<(String, String)>>>;

/// While true, the host list of the fake web does not answer.
pub type Hangs = Arc<AtomicBool>;

async fn fake_web(hosts: WebHosts, hangs: Hangs) -> String {
    let app = Router::new()
        .route(
            "/api/session",
            post(|Json(body): Json<Value>| async move {
                if body["password"] == PASSWORD {
                    Ok(Json(
                        json!({ "access_token": ACCESS_TOKEN, "refresh_token": "r" }),
                    ))
                } else {
                    Err(StatusCode::UNAUTHORIZED)
                }
            }),
        )
        .route(
            "/api/v1/hosts",
            get(move |State(hosts): State<WebHosts>| {
                let hangs = hangs.clone();
                async move {
                    if hangs.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_secs(3600)).await;
                    }
                    let list: Vec<Value> = hosts
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|(id, heartbeat)| json!({ "id": id, "heartbeat": heartbeat }))
                        .collect();
                    Json(list)
                }
            }),
        )
        .with_state(hosts);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

pub struct Stack {
    pub base: String,
    pub http: reqwest::Client,
    pub workdir: tempfile::TempDir,
    pub web: WebHosts,
    /// Set it to make the host list of web stop answering.
    pub hangs: Hangs,
    syncers: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Stack {
    fn drop(&mut self) {
        for task in &self.syncers {
            task.abort();
        }
    }
}

impl Stack {
    /// `server`: a stack with the fake web, else a collector stack. The hosts sync their
    /// files. The stack records no template folder: the CLI uses the embedded templates.
    pub async fn start(server: bool) -> Stack {
        let mut stack = Stack::start_quiet(server).await;
        stack.sync_forever();
        stack
    }

    /// [`Stack::start`] without hosts that sync their files.
    pub async fn start_quiet(server: bool) -> Stack {
        let workdir = tempfile::tempdir().unwrap();
        let root = workdir.path().join("scenarios");
        let scenario = root.join("land");
        fs::create_dir_all(&scenario).unwrap();
        fs::write(scenario.join("scenario.yaml"), SCENARIO).unwrap();
        fs::write(scenario.join("actions.yaml"), ACTIONS).unwrap();
        let templates = workdir.path().join("controller-templates");
        fs::create_dir_all(&templates).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = Config {
            scenario: scenario.clone(),
            templates,
            salt: None,
            listen: addr,
            long_poll: Duration::from_millis(100),
            scenarios_root: Some(root),
            token: Some(TOKEN.into()),
            subnet: Some(DEFAULT_SUBNET.parse().unwrap()),
        };
        tokio::spawn(async move { controller::serve(config, listener).await.unwrap() });
        let base = format!("http://{addr}");
        let http = reqwest::Client::new();

        let web: WebHosts = Arc::default();
        let hangs: Hangs = Arc::default();
        let stack = StackDir::new(&workdir.path().join(".barbecue"), "default").unwrap();
        write_private(&stack.path(secrets::CONTROLLER_TOKEN), TOKEN.as_bytes()).unwrap();
        let password = stack.path("admin-password");
        write_private(&password, PASSWORD.as_bytes()).unwrap();
        let plain = StackInfo {
            controller_url: base.clone(),
            ..StackInfo::new(
                &stack,
                scenario,
                Ports::default(),
                DEFAULT_SUBNET.parse().unwrap(),
            )
        };
        let info = if server {
            StackInfo {
                server_url: Some(fake_web(web.clone(), hangs.clone()).await),
                admin_password_file: Some(password),
                with_server: true,
                ..plain
            }
        } else {
            StackInfo {
                collector: true,
                ..plain
            }
        };
        stack.write_info(&info).unwrap();
        Stack {
            base,
            http,
            workdir,
            web,
            hangs,
            syncers: Vec::new(),
        }
    }

    /// Records `templates` as the template folder of the stack, as `barbecue up` does.
    pub fn record_templates(&self, templates: Option<&Path>) {
        let stack = StackDir::new(&self.workdir.path().join(".barbecue"), "default").unwrap();
        let info = StackInfo {
            templates: templates.map(Path::to_path_buf),
            ..stack.read_info().unwrap()
        };
        stack.write_info(&info).unwrap();
    }

    /// Long-polls the files of every host, as fakehost does, so the controller knows the
    /// generation that each host applied.
    pub fn sync_forever(&mut self) {
        for host in ["a", "b"] {
            let (base, http) = (self.base.clone(), self.http.clone());
            self.syncers.push(tokio::spawn(async move {
                let mut after = 0u64;
                loop {
                    let answer = http
                        .get(format!("{base}/v1/hosts/{host}/files?after={after}"))
                        .bearer_auth(TOKEN)
                        .send()
                        .await;
                    if let Ok(answer) = answer
                        && let Ok(files) = answer.json::<Value>().await
                    {
                        after = files["generation"].as_u64().unwrap_or(after);
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }));
        }
    }

    /// Writes a file below the folder of the stack and returns its path.
    pub fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.workdir.path().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    pub async fn state(&self) -> Value {
        self.http
            .get(format!("{}/v1/state", self.base))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    pub async fn model(&self) -> Value {
        self.state().await["model"].clone()
    }

    pub async fn agent_id(&self, host: &str) -> String {
        let info: HostInfo = self
            .http
            .get(format!("{}/v1/hosts/{host}", self.base))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        info.agent_id
    }

    /// Web lists `host` with `heartbeat`, now or instead of what it listed.
    pub async fn web_shows(&self, host: &str, heartbeat: &str) {
        let id = self.agent_id(host).await;
        let mut hosts = self.web.lock().unwrap();
        hosts.retain(|(listed, _)| *listed != id);
        hosts.push((id, heartbeat.to_string()));
    }

    /// Web lists `host` with `heartbeat` after `delay`.
    pub async fn web_shows_after(&self, delay: Duration, host: &str, heartbeat: &str) {
        let id = self.agent_id(host).await;
        let web = self.web.clone();
        let heartbeat = heartbeat.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let mut hosts = web.lock().unwrap();
            hosts.retain(|(listed, _)| *listed != id);
            hosts.push((id, heartbeat));
        });
    }

    /// Runs barbecue in the folder of the stack: its output and how long it took.
    pub async fn barbecue(&self, args: &[&str]) -> (Output, Duration) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_barbecue"));
        command
            .current_dir(self.workdir.path())
            .env_remove("BARBECUE_PROJECT")
            .env_remove("BARBECUE_STATE_DIR")
            .env_remove("BARBECUE_TEMPLATES")
            .env("XDG_CACHE_HOME", self.workdir.path().join("cache"))
            .args(args);
        let start = Instant::now();
        let output = tokio::task::spawn_blocking(move || command.output().unwrap())
            .await
            .unwrap();
        (output, start.elapsed())
    }
}

/// The exit code, stdout and stderr of a run, for assertion messages.
pub fn text(output: &Output) -> String {
    format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The JSON document that a run printed.
pub fn json_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {}", text(output)))
}

/// The host `name` of a model.
pub fn host<'m>(model: &'m Value, name: &str) -> &'m Value {
    model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == name)
        .unwrap()
}
