// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! A stub controller and helpers shared by the fakehost tests.

#![allow(dead_code)]

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use barbecue_core::api::{AgentLaunch, ExecRequest, ExecResponse, HostFiles, HostInfo};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Inner {
    pub exec_log: Vec<ExecRequest>,
    pub replies: HashMap<String, ExecResponse>,
    pub files: Option<HostFiles>,
    pub sap_instances: Vec<String>,
    pub soap_log: Vec<(String, String, Option<String>)>,
    pub auth_log: Vec<Option<String>>,
    /// What the host info tells fakehost about the agent start.
    pub agent: AgentLaunch,
    /// How long the host info takes to answer, like a slow controller.
    pub info_delay: Duration,
    /// How long an exec takes to answer, like a busy controller.
    pub exec_delay: Duration,
    /// The model generation that SOAP answers name, as the controller does.
    pub soap_generation: Option<u64>,
}

#[derive(Clone)]
pub struct Stub {
    pub inner: Arc<Mutex<Inner>>,
    pub url: String,
}

impl Stub {
    pub fn start() -> Stub {
        let inner = Arc::new(Mutex::new(Inner {
            files: Some(HostFiles {
                generation: 1,
                identity_generation: 1,
                files: vec![],
                agent_running: true,
            }),
            ..Inner::default()
        }));
        let app = Router::new()
            .route("/healthz", get(|| async { "ok" }))
            .route("/v1/hosts/{host}", get(info))
            .route("/v1/hosts/{host}/agent-config", get(agent_config))
            .route("/v1/hosts/{host}/files", get(files))
            .route("/v1/hosts/{host}/exec", post(exec))
            .route("/v1/hosts/{host}/soap/{instance}", post(soap))
            .with_state(inner.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                tx.send(listener.local_addr().unwrap()).unwrap();
                axum::serve(listener, app).await.unwrap();
            });
        });
        let addr = rx.recv().unwrap();
        Stub {
            inner,
            url: format!("http://{addr}"),
        }
    }

    pub fn reply(&self, command: &str, stdout: &str, exit_code: i32) {
        self.inner.lock().unwrap().replies.insert(
            command.to_string(),
            ExecResponse {
                stdout: stdout.into(),
                stderr: String::new(),
                exit_code,
                rule: Some(command.into()),
            },
        );
    }

    pub fn set_files(
        &self,
        generation: u64,
        identity_generation: u64,
        files: Vec<(&str, &str, u32)>,
    ) {
        use base64::Engine;
        let files = files
            .into_iter()
            .map(|(path, content, mode)| barbecue_core::api::RenderedFile {
                path: path.into(),
                content_b64: base64::engine::general_purpose::STANDARD.encode(content),
                mode,
                owner: None,
                group: None,
            })
            .collect();
        let mut inner = self.inner.lock().unwrap();
        let agent_running = inner.files.as_ref().is_none_or(|f| f.agent_running);
        inner.files = Some(HostFiles {
            generation,
            identity_generation,
            files,
            agent_running,
        });
    }

    /// Sets `agent_running` in a new generation with the same files.
    pub fn set_agent_running(&self, running: bool) {
        let mut inner = self.inner.lock().unwrap();
        let files = inner.files.as_mut().unwrap();
        files.generation += 1;
        files.agent_running = running;
    }

    pub fn set_agent(&self, agent: AgentLaunch) {
        self.inner.lock().unwrap().agent = agent;
    }

    pub fn exec_log(&self) -> Vec<ExecRequest> {
        self.inner.lock().unwrap().exec_log.clone()
    }
}

async fn info(State(s): State<Arc<Mutex<Inner>>>, Path(host): Path<String>) -> Json<HostInfo> {
    let delay = s.lock().unwrap().info_delay;
    tokio::time::sleep(delay).await;
    let inner = s.lock().unwrap();
    Json(HostInfo {
        name: host,
        ip: "10.0.0.1".into(),
        machine_id: "a".repeat(32),
        agent_id: "b".into(),
        sap_instances: inner.sap_instances.clone(),
        synced_generation: None,
        agent: inner.agent.clone(),
    })
}

async fn agent_config() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/yaml")],
        "server-url: http://web\napi-key: k\n",
    )
}

async fn files(
    State(s): State<Arc<Mutex<Inner>>>,
    Query(q): Query<HashMap<String, u64>>,
) -> impl IntoResponse {
    let after = q.get("after").copied().unwrap_or(0);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let current = s.lock().unwrap().files.clone().unwrap();
        if current.generation != after || Instant::now() > deadline {
            return Json(current);
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn exec(
    State(s): State<Arc<Mutex<Inner>>>,
    headers: HeaderMap,
    Json(req): Json<ExecRequest>,
) -> Json<ExecResponse> {
    let delay = s.lock().unwrap().exec_delay;
    tokio::time::sleep(delay).await;
    let mut g = s.lock().unwrap();
    g.auth_log.push(
        headers
            .get(header::AUTHORIZATION)
            .map(|v| v.to_str().unwrap().to_string()),
    );
    g.exec_log.push(req.clone());
    let reply = g
        .replies
        .get(&req.argv[0])
        .cloned()
        .unwrap_or(ExecResponse {
            stdout: String::new(),
            stderr: format!("barbecue: no rule for {}", req.argv.join(" ")),
            exit_code: 127,
            rule: None,
        });
    Json(reply)
}

async fn soap(
    State(s): State<Arc<Mutex<Inner>>>,
    Path((_host, instance)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let action = headers
        .get("soapaction")
        .map(|v| v.to_str().unwrap().to_string());
    let mut inner = s.lock().unwrap();
    inner
        .soap_log
        .push((instance, String::from_utf8_lossy(&body).into(), action));
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, "text/xml".parse().unwrap());
    if let Some(generation) = inner.soap_generation {
        headers.insert(
            barbecue_core::api::GENERATION_HEADER,
            generation.to_string().parse().unwrap(),
        );
    }
    (StatusCode::OK, headers, "<reply>pong</reply>")
}

pub fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}
