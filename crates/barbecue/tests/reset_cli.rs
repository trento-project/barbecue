// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue reset [<scenario>]`: the fleet of a stack goes back to its scenario as it loads,
//! and the command returns when web shows it: every running host listed with a passing
//! heartbeat, and the paused hosts that a test started removed from web.
//!
//! The stack here is a real controller, a fake web and one fake agent per host. A fake agent
//! long-polls its files as fakehost does, and runs while its files say so. While it runs, web
//! lists its host with a passing heartbeat. When it stops, web marks the heartbeat critical a
//! moment later. Web refuses to remove a host with a passing heartbeat.

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use barbecue::controller::{self, Config};
use barbecue::stack::compose::{DEFAULT_SUBNET, Ports};
use barbecue::stack::{StackDir, StackInfo, registered, secrets, write_private};
use barbecue_core::api::{HostInfo, StateView};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TOKEN: &str = "controller-token";
const PASSWORD: &str = "Pa55wOrdXk9q";
const ACCESS_TOKEN: &str = "eyJhbGciOiJIUzI1NiJ9.access-token-of-the-test";

/// The fleet of the stack: two hosts of its own and the paused host x of the base `extra`.
const FLEET: &str = r#"
name: fleet
hosts:
  - name: a
    ip: 172.31.0.11
    saptune: { status: { tuning: compliant } }
  - name: b
    ip: 172.31.0.12
include:
  - scenario: extra
"#;

const FLEET_ACTIONS: &str = r#"
start-x:
  - unset: { path: "hosts[name=x].agent.running" }
not-tuned:
  - set: { path: "hosts[name=a].saptune.status.tuning", value: not-tuned }
"#;

const EXTRA: &str = r#"
name: extra
hosts:
  - name: x
    ip: 172.31.0.11
"#;

/// Another scenario beside the fleet. The stack has a container for each of its hosts.
const OTHER: &str = r#"
name: other
hosts:
  - name: a
    ip: 172.31.0.11
    saptune: { status: { tuning: not-tuned } }
  - name: b
    ip: 172.31.0.12
"#;

/// The tests that assert how long a reset takes run one at a time.
static TIMING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The fake web, and how the fake agents behave in it.
#[derive(Default)]
struct Web {
    /// The hosts that web lists, by agent ID: host name and heartbeat.
    hosts: BTreeMap<String, (String, String)>,
    /// Every DELETE that web got, by agent ID, also the refused ones.
    deletes: Vec<String>,
    /// Hosts that a test removed from web, by agent ID: their running agent registers them
    /// again at this time, as a real one does at its next discovery.
    away_until: BTreeMap<String, Instant>,
    /// Hosts that web never lists, by host name.
    never_listed: BTreeSet<String>,
    /// How long after its agent stops web marks a host critical, by host name. Default 300 ms.
    critical_after: BTreeMap<String, Duration>,
    /// How long a host takes to apply new files, by host name. Default at once.
    apply_delay: BTreeMap<String, Duration>,
    /// The host list does not answer.
    hangs: bool,
}

type Shared = Arc<Mutex<Web>>;

async fn fake_web(web: Shared) -> String {
    async fn list(State(web): State<Shared>) -> Json<Value> {
        if web.lock().unwrap().hangs {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        let web = web.lock().unwrap();
        Json(Value::Array(
            web.hosts
                .iter()
                .map(|(id, (name, heartbeat))| {
                    json!({ "id": id, "hostname": name, "heartbeat": heartbeat })
                })
                .collect(),
        ))
    }
    async fn remove(State(web): State<Shared>, UrlPath(id): UrlPath<String>) -> StatusCode {
        let mut web = web.lock().unwrap();
        web.deletes.push(id.clone());
        match web.hosts.get(&id) {
            None => StatusCode::NOT_FOUND,
            Some((_, heartbeat)) if heartbeat == "passing" => StatusCode::UNPROCESSABLE_ENTITY,
            Some(_) => {
                web.hosts.remove(&id);
                StatusCode::NO_CONTENT
            }
        }
    }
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
        .route("/api/v1/hosts", get(list))
        .route("/api/v1/hosts/{id}", delete(remove))
        .with_state(web);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

/// The agent of one fake host: applies its files as fakehost does, and runs while they say
/// so. A tokio task: it ends with the test.
async fn fake_agent(base: String, http: reqwest::Client, host: &'static str, web: Shared) {
    let mut after = 0u64;
    let mut stopped_since: Option<Instant> = None;
    let mut running = true;
    // New files that the host applies later: their generation, `agent_running` and when.
    // Meanwhile the agent goes on as before.
    let mut pending: Option<(u64, bool, Instant)> = None;
    loop {
        if pending.is_none() {
            let files = http
                .get(format!("{base}/v1/hosts/{host}/files?after={after}"))
                .bearer_auth(TOKEN)
                .send()
                .await;
            if let Ok(files) = files
                && let Ok(files) = files.json::<Value>().await
                && let Some(generation) = files["generation"].as_u64()
                && generation != after
            {
                let delay = web.lock().unwrap().apply_delay.get(host).copied();
                pending = Some((
                    generation,
                    files["agent_running"].as_bool().unwrap_or(true),
                    Instant::now() + delay.unwrap_or_default(),
                ));
            }
        }
        if let Some((generation, run, at)) = pending
            && Instant::now() >= at
        {
            after = generation;
            running = run;
            pending = None;
        }
        let info = http
            .get(format!("{base}/v1/hosts/{host}"))
            .bearer_auth(TOKEN)
            .send()
            .await;
        if let Ok(info) = info
            && let Ok(info) = info.json::<HostInfo>().await
        {
            let id = info.agent_id;
            let mut web = web.lock().unwrap();
            let now = Instant::now();
            if running {
                stopped_since = None;
                let away = web.away_until.get(&id).is_some_and(|until| now < *until);
                if !away && !web.never_listed.contains(host) {
                    web.away_until.remove(&id);
                    web.hosts.insert(id, (host.to_string(), "passing".into()));
                }
            } else {
                let since = *stopped_since.get_or_insert(now);
                let critical_after = web
                    .critical_after
                    .get(host)
                    .copied()
                    .unwrap_or(Duration::from_millis(300));
                if now.duration_since(since) >= critical_after
                    && let Some(listed) = web.hosts.get_mut(&id)
                {
                    listed.1 = "critical".into();
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct Stack {
    base: String,
    http: reqwest::Client,
    workdir: tempfile::TempDir,
    web: Shared,
    fleet: PathBuf,
    templates: PathBuf,
}

impl Stack {
    async fn start() -> Stack {
        Stack::start_with(|_| {}).await
    }

    /// A stack with containers for a, b and x, whose fake web and agents `setup` tunes. It
    /// returns when web lists a and b with a passing heartbeat, as `barbecue up` does.
    async fn start_with(setup: impl FnOnce(&mut Web)) -> Stack {
        let workdir = tempfile::tempdir().unwrap();
        let root = workdir.path().join("scenarios");
        let fleet = root.join("fleet");
        for (folder, scenario) in [("fleet", FLEET), ("extra", EXTRA), ("other", OTHER)] {
            fs::create_dir_all(root.join(folder)).unwrap();
            fs::write(root.join(folder).join("scenario.yaml"), scenario).unwrap();
        }
        fs::write(fleet.join("actions.yaml"), FLEET_ACTIONS).unwrap();
        let templates = workdir.path().join("templates");
        fs::create_dir_all(&templates).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = Config {
            scenario: fleet.clone(),
            templates: templates.clone(),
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

        let mut web = Web::default();
        setup(&mut web);
        let web: Shared = Arc::new(Mutex::new(web));
        let stack_dir = StackDir::new(&workdir.path().join(".barbecue"), "default").unwrap();
        write_private(&stack_dir.path(secrets::CONTROLLER_TOKEN), TOKEN.as_bytes()).unwrap();
        let password = stack_dir.path("admin-password");
        write_private(&password, PASSWORD.as_bytes()).unwrap();
        // The containers of the stack: those of the fleet that `up` started.
        let compose = "services:\n  controller:\n    image: controller\n  a:\n    environment:\n      BARBECUE_HOST: a\n  b:\n    environment:\n      BARBECUE_HOST: b\n  x:\n    environment:\n      BARBECUE_HOST: x\n";
        write_private(&stack_dir.compose_file(), compose.as_bytes()).unwrap();
        let info = StackInfo {
            controller_url: base.clone(),
            server_url: Some(fake_web(web.clone()).await),
            admin_password_file: Some(password),
            with_server: true,
            ..StackInfo::new(
                &stack_dir,
                fleet.clone(),
                Ports::default(),
                DEFAULT_SUBNET.parse().unwrap(),
            )
        };
        stack_dir.write_info(&info).unwrap();
        let stack = Stack {
            base,
            http,
            workdir,
            web,
            fleet,
            templates,
        };
        // `up` records the agent IDs of every host in the ledger, paused ones too.
        registered::remember(
            &stack_dir,
            stack
                .hosts()
                .await
                .into_iter()
                .map(|h| (h.agent_id, h.name)),
        )
        .unwrap();
        for host in ["a", "b", "x"] {
            tokio::spawn(fake_agent(
                stack.base.clone(),
                stack.http.clone(),
                host,
                stack.web.clone(),
            ));
        }
        let (id_a, id_b) = (stack.agent_id("a").await, stack.agent_id("b").await);
        let never = stack.web.lock().unwrap().never_listed.clone();
        stack
            .until(|web| {
                [("a", &id_a), ("b", &id_b)]
                    .iter()
                    .filter(|(name, _)| !never.contains(*name))
                    .all(|(_, id)| heartbeat(web, id) == Some("passing"))
            })
            .await;
        stack
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> T {
        self.http
            .get(format!("{}{path}", self.base))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn post(&self, path: &str, body: Value) {
        let response = self
            .http
            .post(format!("{}{path}", self.base))
            .bearer_auth(TOKEN)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "POST {path}");
    }

    async fn state(&self) -> StateView {
        self.get("/v1/state").await
    }

    async fn hosts(&self) -> Vec<HostInfo> {
        self.get("/v1/hosts").await
    }

    async fn agent_id(&self, host: &str) -> String {
        self.get::<HostInfo>(&format!("/v1/hosts/{host}"))
            .await
            .agent_id
    }

    /// Waits until the fake web is in a state, at most 10 s.
    async fn until(&self, done: impl Fn(&Web) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(&self.web.lock().unwrap()) {
            assert!(Instant::now() < deadline, "the fake web never got there");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Waits until `host` has applied `generation`, at most 10 s.
    async fn until_applied(&self, host: &str, generation: u64) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let info: HostInfo = self.get(&format!("/v1/hosts/{host}")).await;
            if info.synced_generation.is_some_and(|g| g >= generation) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{host} never applied {generation}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Starts the paused host x and waits until web lists it with a passing heartbeat.
    async fn start_x(&self) -> String {
        self.post("/v1/actions/start-x", Value::Null).await;
        let id = self.agent_id("x").await;
        self.until(|web| heartbeat(web, &id) == Some("passing"))
            .await;
        id
    }

    /// `barbecue <args>`, and how long it took.
    async fn barbecue(&self, args: &[&str]) -> (Output, Duration) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_barbecue"));
        command
            .current_dir(self.workdir.path())
            .env_remove("BARBECUE_PROJECT")
            .env_remove("BARBECUE_STATE_DIR")
            .args(args);
        let start = Instant::now();
        let output = tokio::task::spawn_blocking(move || command.output().unwrap())
            .await
            .unwrap();
        (output, start.elapsed())
    }

    /// `barbecue reset <args>` with the agents discovering at once: the wait after the reset
    /// is the 2 s margin alone.
    async fn reset(&self, args: &[&str]) -> (Output, Duration) {
        let mut line = vec!["reset", "--discovery-period", "0s"];
        line.extend_from_slice(args);
        self.barbecue(&line).await
    }
}

fn heartbeat<'w>(web: &'w Web, id: &str) -> Option<&'w str> {
    web.hosts.get(id).map(|(_, heartbeat)| heartbeat.as_str())
}

fn host<'m>(model: &'m Value, name: &str) -> &'m Value {
    model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == name)
        .unwrap()
}

fn text(output: &Output) -> String {
    format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// After a patch and an action, the model is the fleet as a fresh load gives it.
#[tokio::test(flavor = "multi_thread")]
async fn reset_restores_the_base_model() {
    let stack = Stack::start().await;
    stack.post("/v1/actions/not-tuned", Value::Null).await;
    stack.start_x().await;
    stack
        .post(
            "/v1/patches",
            json!([{ "set": { "path": "hosts[name=b].saptune", "value": { "status": { "tuning": "x" } } } }]),
        )
        .await;
    let fresh = controller::reset_model(
        &stack.fleet,
        &stack.templates,
        None,
        Some(DEFAULT_SUBNET.parse().unwrap()),
    )
    .unwrap();
    assert_ne!(stack.state().await.model, fresh);

    let (output, _) = stack.reset(&[]).await;

    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let state = stack.state().await;
    assert_eq!(state.scenario, "fleet");
    assert_eq!(state.model, fresh);
}

/// The hosts get the identities that `barbecue up` gave them, also after a reset with
/// another salt (`barbecue test` on the same stack).
#[tokio::test(flavor = "multi_thread")]
async fn reset_gives_back_the_identities_of_up() {
    let stack = Stack::start().await;
    let ids = |hosts: Vec<HostInfo>| -> Vec<(String, String)> {
        hosts.into_iter().map(|h| (h.name, h.agent_id)).collect()
    };
    let of_up = ids(stack.hosts().await);
    stack
        .post(
            "/v1/reset",
            json!({ "scenario": "fleet", "salt": "spec-1" }),
        )
        .await;
    assert_ne!(ids(stack.hosts().await), of_up);

    let (output, _) = stack.reset(&[]).await;

    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(ids(stack.hosts().await), of_up);
}

/// An agent stopped with `barbecue agent stop` runs again, and web lists its host as passing.
#[tokio::test(flavor = "multi_thread")]
async fn reset_starts_stopped_agents() {
    let stack = Stack::start().await;
    let (output, _) = stack.barbecue(&["agent", "stop", "a"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let id = stack.agent_id("a").await;
    stack
        .until(|web| heartbeat(web, &id) == Some("critical"))
        .await;

    let (output, _) = stack.reset(&[]).await;

    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.state().await.model;
    let agent = &host(&model, "a")["agent"];
    assert_ne!(agent["running"], false, "{agent}");
    assert!(agent.get("stopped").is_none(), "{agent}");
    assert_eq!(heartbeat(&stack.web.lock().unwrap(), &id), Some("passing"));
}

/// A test removed host a from web while its agent runs. The agent registers it again at its
/// next discovery, 3.5 s later here: the reset returns only after web lists it passing again,
/// and it sends no DELETE for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_deregistered_in_web_comes_back() {
    let stack = Stack::start().await;
    let id = stack.agent_id("a").await;
    let back_at = Instant::now() + Duration::from_millis(3500);
    {
        let mut web = stack.web.lock().unwrap();
        web.hosts.remove(&id);
        web.away_until.insert(id.clone(), back_at);
    }

    let (output, _) = stack.reset(&["--wait=20s"]).await;

    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(
        Instant::now() >= back_at,
        "the reset returned before a was back"
    );
    let web = stack.web.lock().unwrap();
    assert_eq!(heartbeat(&web, &id), Some("passing"));
    assert!(web.deletes.is_empty(), "{:?}", web.deletes);
}

/// An action started the paused host x of the base `extra`, and the test left it running.
/// The reset pauses it again and removes it from web, and only it.
#[tokio::test(flavor = "multi_thread")]
async fn started_extras_are_paused_and_removed_from_web() {
    let stack = Stack::start().await;
    let id_x = stack.start_x().await;

    let (output, _) = stack.reset(&["--json"]).await;

    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let state = stack.state().await;
    assert_eq!(host(&state.model, "x")["agent"]["running"], false);
    {
        let web = stack.web.lock().unwrap();
        assert!(
            web.deletes.iter().all(|id| *id == id_x),
            "{:?}",
            web.deletes
        );
        assert!(!web.hosts.contains_key(&id_x));
        let listed: BTreeSet<&str> = web.hosts.values().map(|(n, _)| n.as_str()).collect();
        assert_eq!(listed, BTreeSet::from(["a", "b"]));
    }
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["scenario"], "fleet", "{report}");
    assert_eq!(report["generation"], state.generation, "{report}");
    assert_eq!(report["removed"], json!(["x"]), "{report}");
    assert!(
        report["waited_s"].as_f64().is_some_and(|s| s >= 2.0),
        "{report}"
    );
}

/// The scenario of the stack gained host z after `barbecue up`, so z has no container: exit 1,
/// the message names z, and the controller keeps its state.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_without_a_container_is_refused() {
    let stack = Stack::start().await;
    let before = stack.state().await;
    let file = stack.fleet.join("scenario.yaml");
    let grown = format!(
        "{}\n  - name: z\n    ip: 172.31.0.13\n",
        FLEET
            .replace("include:\n  - scenario: extra\n", "")
            .trim_end()
    ) + "include:\n  - scenario: extra\n";
    fs::write(&file, grown).unwrap();

    let (output, _) = stack.reset(&[]).await;

    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("hosts without a container") && stderr.contains(": z;"),
        "{stderr}"
    );
    let after = stack.state().await;
    assert_eq!(after.generation, before.generation);
    assert_eq!(after.model, before.model);
}

/// A reset returns the stack to its own scenario only: another one gives new identities to
/// the hosts that it defines, and web would keep the old ones. Exit 1, nothing changes.
#[tokio::test(flavor = "multi_thread")]
async fn reset_returns_a_stack_to_its_own_scenario_only() {
    let stack = Stack::start().await;
    let before = stack.state().await;

    let (output, _) = stack.reset(&["other"]).await;

    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("its own scenario (fleet)") && stderr.contains("other"),
        "{stderr}"
    );
    let after = stack.state().await;
    assert_eq!(after.generation, before.generation);
    assert_eq!(after.scenario, "fleet");
}

/// `reset fleet` on the stack of fleet is `reset`.
#[tokio::test(flavor = "multi_thread")]
async fn reset_by_the_name_of_its_own_scenario_is_reset() {
    let stack = Stack::start().await;
    stack.post("/v1/actions/not-tuned", Value::Null).await;
    let fresh = controller::reset_model(
        &stack.fleet,
        &stack.templates,
        None,
        Some(DEFAULT_SUBNET.parse().unwrap()),
    )
    .unwrap();

    let (output, _) = stack.reset(&["fleet"]).await;

    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(stack.state().await.model, fresh);
}

/// An action started x, and its agent registers in web only after the reload: the reset
/// stops it before web lists it. The same reset removes it once web lists it.
#[tokio::test(flavor = "multi_thread")]
async fn an_extra_that_registers_after_the_reload_is_removed_too() {
    let stack = Stack::start().await;
    let id_x = stack.agent_id("x").await;
    // x registers 2 s from now, and takes 3.5 s to apply the reset that stops it.
    stack
        .web
        .lock()
        .unwrap()
        .away_until
        .insert(id_x.clone(), Instant::now() + Duration::from_secs(2));
    stack.post("/v1/actions/start-x", Value::Null).await;
    stack
        .until_applied("x", stack.state().await.generation)
        .await;
    stack
        .web
        .lock()
        .unwrap()
        .apply_delay
        .insert("x".into(), Duration::from_millis(3500));
    assert!(!stack.web.lock().unwrap().hosts.contains_key(&id_x));

    let (output, _) = stack.reset(&["--json"]).await;

    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let state = stack.state().await;
    assert_eq!(host(&state.model, "x")["agent"]["running"], false);
    {
        let web = stack.web.lock().unwrap();
        assert!(!web.hosts.contains_key(&id_x), "x is still listed");
        assert!(web.deletes.contains(&id_x), "{:?}", web.deletes);
        assert!(
            web.deletes.iter().all(|id| *id == id_x),
            "{:?}",
            web.deletes
        );
    }
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["removed"], json!(["x"]), "{report}");
}

/// A second reset finds the fleet as the first left it, and leaves it so.
#[tokio::test(flavor = "multi_thread")]
async fn reset_twice_is_reset_once() {
    let stack = Stack::start().await;
    stack.post("/v1/actions/not-tuned", Value::Null).await;
    stack.start_x().await;

    let (first, _) = stack.reset(&["--json"]).await;
    assert_eq!(first.status.code(), Some(0), "{}", text(&first));
    let model = stack.state().await.model;
    let listed = stack.web.lock().unwrap().hosts.clone();
    let (second, _) = stack.reset(&["--json"]).await;

    assert_eq!(second.status.code(), Some(0), "{}", text(&second));
    assert_eq!(stack.state().await.model, model);
    let web = stack.web.lock().unwrap();
    assert_eq!(web.hosts, listed);
    assert_eq!(web.deletes.len(), 1, "{:?}", web.deletes);
    let removed = |output: &Output| {
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["removed"].clone()
    };
    assert_eq!(removed(&first), json!(["x"]));
    assert_eq!(removed(&second), json!([]));
}

/// Web never lists host b: exit 2 at the bound, with a message that names b, long before web's
/// e2e tests kill the command (bound + 30 s).
#[tokio::test(flavor = "multi_thread")]
async fn a_web_that_never_shows_the_hosts_times_out() {
    let _one_at_a_time = TIMING.lock().await;
    let stack = Stack::start_with(|web| {
        web.never_listed.insert("b".into());
    })
    .await;

    let (output, took) = stack.reset(&["--wait=3s"]).await;

    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("b (not registered)"), "{stderr}");
    assert!(stderr.contains("3s"), "{stderr}");
    assert!(took < Duration::from_secs(8), "{took:?}");
}

/// The bound covers the whole reset: x takes 4.5 s to apply the reset, and web never marks
/// it critical. The removal gets what is left of the 5 s, not 5 s of its own.
#[tokio::test(flavor = "multi_thread")]
async fn the_whole_reset_fits_in_one_bound() {
    let _one_at_a_time = TIMING.lock().await;
    let stack = Stack::start_with(|web| {
        web.critical_after
            .insert("x".into(), Duration::from_secs(3600));
    })
    .await;
    stack.start_x().await;
    stack
        .web
        .lock()
        .unwrap()
        .apply_delay
        .insert("x".into(), Duration::from_millis(4500));

    let (output, took) = stack.reset(&["--wait=5s"]).await;

    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("x (") && stderr.contains("passing"),
        "{stderr}"
    );
    assert!(stderr.contains("after 5s"), "{stderr}");
    assert!(took < Duration::from_millis(7500), "{took:?}");
}

/// Web lists the paused host x with an agent ID that the ledger of the stack does not hold:
/// a host that this stack did not run. The reset leaves it there.
#[tokio::test(flavor = "multi_thread")]
async fn only_agent_ids_of_the_ledger_leave_web() {
    let stack = Stack::start().await;
    let id_x = stack.agent_id("x").await;
    let stack_dir = StackDir::new(&stack.workdir.path().join(".barbecue"), "default").unwrap();
    registered::forget(&stack_dir, &BTreeSet::from([id_x.clone()])).unwrap();
    stack
        .web
        .lock()
        .unwrap()
        .hosts
        .insert(id_x.clone(), ("x".into(), "critical".into()));

    let (output, _) = stack.reset(&["--json"]).await;

    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let web = stack.web.lock().unwrap();
    assert!(web.deletes.is_empty(), "{:?}", web.deletes);
    assert!(web.hosts.contains_key(&id_x));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["removed"], json!([]), "{report}");
}

/// Web stops answering the host list. Its client gives up after 30 s, but the reset ends at
/// the bound plus a 5 s grace, with its own message, before web's e2e tests kill it.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_that_does_not_answer_ends_the_reset_soon_after_the_bound() {
    let _one_at_a_time = TIMING.lock().await;
    let stack = Stack::start().await;
    stack.web.lock().unwrap().hangs = true;

    let (output, took) = stack.reset(&["--wait=2s"]).await;

    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("after 2s") && stderr.contains("did not answer"),
        "{stderr}"
    );
    assert!(took < Duration::from_secs(15), "{took:?}");
}

/// Without a stack in the current folder: exit 1.
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_stack_is_refused() {
    let empty = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_barbecue"))
        .current_dir(empty.path())
        .env_remove("BARBECUE_PROJECT")
        .env_remove("BARBECUE_STATE_DIR")
        .args(["reset", "--project", "nothing"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no stack"),
        "{}",
        text(&output)
    );
}

/// A `--wait` value that does not parse is refused before any change, as in `act`, `set` and
/// `agent`: exit 1.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_wait_value_is_refused() {
    let stack = Stack::start().await;
    let before = stack.state().await;
    let (output, _) = stack.reset(&["--wait=soon"]).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(text(&output).contains("--wait"), "{}", text(&output));
    assert_eq!(stack.state().await.generation, before.generation);
}
