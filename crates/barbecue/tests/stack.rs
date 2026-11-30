// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The stack helpers that do not need docker: secrets, env files and the HTTP clients.

use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use barbecue::controller::{self, Config};
use barbecue::stack::compose::{self, AgentSource, ComposeSpec, Ports};
use barbecue::stack::images::Images;
use barbecue::stack::secrets::{self, Secrets};
use barbecue::stack::trento::Trento;
use barbecue::stack::{ControllerClient, StackDir};
use barbecue_core::api::AgentSettings;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn generated_admin_passwords_pass_the_trento_rules() {
    for _ in 0..500 {
        let password = secrets::admin_password().unwrap();
        assert!(secrets::valid_trento_password(&password), "{password}");
    }
}

#[test]
fn trento_password_rules_reject_runs_and_sequences() {
    assert!(secrets::valid_trento_password("Pa55wOrdX"));
    assert!(!secrets::valid_trento_password("Pa5wOrd"), "shorter than 8");
    assert!(
        !secrets::valid_trento_password("Paaa5wOrdX"),
        "three equal in a row"
    );
    assert!(
        !secrets::valid_trento_password("Pa5wOrd1234"),
        "digit sequence"
    );
    assert!(
        !secrets::valid_trento_password("Pa5wOrd7890"),
        "digit sequence over 9"
    );
    assert!(
        !secrets::valid_trento_password("xyzPa5wOrdKLMN"),
        "upper sequence"
    );
    assert!(
        !secrets::valid_trento_password("Pa5wOrdmnop"),
        "lower sequence"
    );
}

#[test]
fn secrets_are_created_once_and_private() {
    let tmp = tempfile::tempdir().unwrap();
    let stack = StackDir::new(tmp.path(), "demo").unwrap();
    let first = Secrets::load_or_create(&stack).unwrap();
    let again = Secrets::load_or_create(&stack).unwrap();
    assert_eq!(first, again);
    assert_eq!(mode(&tmp.path().join("demo")), 0o700);
    for name in [
        "controller-token",
        "admin-password",
        "postgres-password",
        "rabbitmq-password",
        "collector-api-key",
    ] {
        assert_eq!(mode(&stack.path(name)), 0o600, "{name}");
    }
    assert_eq!(
        fs::read_to_string(stack.path("admin-password")).unwrap(),
        first.admin_password
    );
    // SECRET_KEY_BASE must decode to at least 32 bytes (web 3.2.0 Trento.Vault).
    use base64::Engine as _;
    let key = base64::engine::general_purpose::STANDARD
        .decode(&first.secret_key_base)
        .unwrap();
    assert!(key.len() >= 32);
}

#[test]
fn project_names_are_checked() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(StackDir::new(tmp.path(), "demo-1").is_ok());
    for bad in ["", "Demo", "../x", "a/b", "-x"] {
        assert!(StackDir::new(tmp.path(), bad).is_err(), "{bad:?}");
    }
}

fn compose_spec(stack: &StackDir) -> ComposeSpec {
    ComposeSpec {
        project: "demo".into(),
        subnet: compose::DEFAULT_SUBNET.parse().unwrap(),
        ports: Ports::default(),
        hosts: vec![compose::FakeHost {
            name: "node01".into(),
            ip: "172.31.0.11".parse().unwrap(),
        }],
        repo: PathBuf::from("/src"),
        scenarios_root: PathBuf::from("/src/scenarios"),
        scenario: "s".into(),
        templates: Some(PathBuf::from("/src/templates")),
        state_dir: stack.dir().to_path_buf(),
        agent_source: AgentSource::Rpm,
        images: Images::Build,
        with_server: true,
        collector: false,
        arm64: false,
        external: None,
    }
}

#[test]
fn env_files_hold_the_secrets_and_the_compose_file_does_not() {
    let tmp = tempfile::tempdir().unwrap();
    let stack = StackDir::new(tmp.path(), "demo").unwrap();
    let s = Secrets::load_or_create(&stack).unwrap();
    secrets::write_stack_files(&stack, &s).unwrap();

    let web = fs::read_to_string(stack.path("web.env")).unwrap();
    assert!(web.contains(&format!(
        "DATABASE_URL=ecto://postgres:{}@postgres/trento\n",
        s.postgres_password
    )));
    assert!(web.contains(&format!(
        "AMQP_URL=amqp://trento:{}@rabbitmq:5672\n",
        s.rabbitmq_password
    )));
    assert!(web.contains(&format!("ADMIN_PASSWORD={}\n", s.admin_password)));
    let barbecue = fs::read_to_string(stack.path("barbecue.env")).unwrap();
    assert_eq!(barbecue, format!("BARBECUE_TOKEN={}\n", s.controller_token));
    for name in [
        "web.env",
        "wanda.env",
        "postgres.env",
        "rabbitmq.env",
        "barbecue.env",
    ] {
        assert_eq!(mode(&stack.path(name)), 0o600, "{name}");
    }
    let init = fs::read_to_string(stack.path("postgres-init.sql")).unwrap();
    for db in ["trento", "trento_event_store", "wanda"] {
        assert!(init.contains(&format!("CREATE DATABASE {db};")), "{db}");
    }
    assert!(stack.path("agent").is_dir());

    let text = compose::render(&compose_spec(&stack)).unwrap();
    for secret in [
        &s.controller_token,
        &s.admin_password,
        &s.postgres_password,
        &s.rabbitmq_password,
        &s.secret_key_base,
        &s.wanda_secret_key_base,
        &s.access_token_secret,
        &s.refresh_token_secret,
    ] {
        assert!(
            !text.contains(secret.as_str()),
            "a secret leaked into compose.yaml"
        );
    }
}

#[test]
fn the_facts_service_url_uses_the_broker_user() {
    let tmp = tempfile::tempdir().unwrap();
    let stack = StackDir::new(tmp.path(), "demo").unwrap();
    let s = Secrets::load_or_create(&stack).unwrap();
    assert_eq!(
        s.facts_service_url(),
        format!("amqp://trento:{}@rabbitmq:5672", s.rabbitmq_password)
    );
}

// --- Trento client against a stand-in web ----------------------------------------

async fn session(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    if body == json!({ "username": "admin", "password": "Pa55wOrdX" }) {
        (
            StatusCode::OK,
            Json(json!({ "access_token": "tok", "expires_in": 600, "refresh_token": "r" })),
        )
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid credentials" })),
        )
    }
}

fn bearer_ok(headers: &HeaderMap) -> bool {
    headers.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer tok")
}

async fn spawn(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

fn fake_web() -> Router {
    Router::new()
        .route(
            "/api/readyz",
            get(|| async { Json(json!({ "ready": true })) }),
        )
        .route("/api/session", post(session))
        .route(
            "/api/v1/settings/api_key",
            get(|headers: HeaderMap| async move {
                if bearer_ok(&headers) {
                    Ok(Json(json!({
                        "created_at": "2026-11-27T00:00:00Z",
                        "expire_at": null,
                        "generated_api_key": "the-api-key"
                    })))
                } else {
                    Err(StatusCode::UNAUTHORIZED)
                }
            }),
        )
        .route(
            "/api/v1/hosts",
            get(|headers: HeaderMap| async move {
                if bearer_ok(&headers) {
                    Ok(Json(
                        json!([{ "id": "a1", "hostname": "node01", "heartbeat": "passing" }]),
                    ))
                } else {
                    Err(StatusCode::UNAUTHORIZED)
                }
            }),
        )
}

#[tokio::test]
async fn trento_login_then_api_key_and_hosts() {
    let base = spawn(fake_web()).await;
    let mut trento = Trento::new(&base).unwrap();
    assert!(trento.ready().await);
    trento.login("admin", "Pa55wOrdX").await.unwrap();
    assert_eq!(trento.api_key().await.unwrap(), "the-api-key");
    let hosts = trento.hosts().await.unwrap();
    assert_eq!(hosts[0]["id"], "a1");
}

#[tokio::test]
async fn trento_login_with_a_wrong_password_fails_without_echoing_it() {
    let base = spawn(fake_web()).await;
    let mut trento = Trento::new(&base).unwrap();
    let error = trento
        .login("admin", "WrongPa55word")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("401"), "{error}");
    assert!(!error.contains("WrongPa55word"), "{error}");
}

#[tokio::test]
async fn trento_is_not_ready_when_nothing_listens() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    assert!(!Trento::new(&base).unwrap().ready().await);
}

/// Web access tokens expire after 180 s (web 3.2.0 config.exs). The client logs in again
/// once when web answers 401.
#[tokio::test]
async fn trento_logs_in_again_when_the_token_expired() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let logins = Arc::new(AtomicUsize::new(0));
    let counter = logins.clone();
    let router = Router::new()
        .route(
            "/api/session",
            post(move || {
                let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
                async move { Json(json!({ "access_token": format!("tok{n}"), "expires_in": 180 })) }
            }),
        )
        .route(
            "/api/v1/hosts",
            // Only the second token is still valid.
            get(|headers: HeaderMap| async move {
                if headers.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer tok2")
                {
                    Ok(Json(json!([])))
                } else {
                    Err(StatusCode::UNAUTHORIZED)
                }
            }),
        );
    let base = spawn(router).await;
    let mut trento = Trento::new(&base).unwrap();
    trento.login("admin", "Pa55wOrdX").await.unwrap();
    assert!(trento.hosts().await.unwrap().is_empty());
    assert_eq!(logins.load(Ordering::SeqCst), 2);
}

// --- Controller client against the real controller --------------------------------

const SCENARIO: &str = r#"
name: demo
hosts:
  - name: node01
    ip: 172.31.0.11
cluster:
  name: c
  dc: node01
"#;

const ACTIONS: &str = "move-dc:\n  - set: { path: cluster.dc, value: node02 }\n";

async fn real_controller(token: &str) -> (String, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let scenario = tmp.path().join("scenarios/demo");
    fs::create_dir_all(&scenario).unwrap();
    fs::write(scenario.join("scenario.yaml"), SCENARIO).unwrap();
    fs::write(scenario.join("actions.yaml"), ACTIONS).unwrap();
    let templates = tmp.path().join("templates");
    fs::create_dir_all(&templates).unwrap();
    fs::write(
        templates.join("rules.yaml"),
        "commands:\n  - id: uptime\n    command: uptime\n    stdout: \"up\\n\"\n",
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let config = Config {
        scenario,
        templates,
        salt: None,
        listen: addr,
        long_poll: Duration::from_millis(100),
        scenarios_root: None,
        token: Some(token.to_string()),
        subnet: None,
    };
    tokio::spawn(async move { controller::serve(config, listener).await.unwrap() });
    (format!("http://{addr}"), tmp)
}

#[tokio::test]
async fn the_controller_client_sends_the_token() {
    let (base, _tmp) = real_controller("s3cret").await;
    let client = ControllerClient::new(&base, Some("s3cret".into())).unwrap();
    client.wait_healthy(Duration::from_secs(5)).await.unwrap();
    client
        .put_settings(&AgentSettings {
            server_url: "http://web:4000".into(),
            api_key: "k".into(),
            facts_service_url: "amqp://x".into(),
            log_level: "info".into(),
        })
        .await
        .unwrap();
    let hosts = client.hosts().await.unwrap();
    assert_eq!(hosts[0].name, "node01");
    let state = client.action("move-dc").await.unwrap();
    assert_eq!(state.model["cluster"]["dc"], "node02");
    assert_eq!(client.state().await.unwrap().generation, state.generation);
    assert!(client.calls(&Default::default()).await.unwrap().is_empty());

    let wrong = ControllerClient::new(&base, Some("nope".into())).unwrap();
    let error = wrong.state().await.unwrap_err().to_string();
    assert!(error.contains("401"), "{error}");
}

#[tokio::test]
async fn an_unknown_action_names_itself() {
    let (base, _tmp) = real_controller("t").await;
    let client = ControllerClient::new(&base, Some("t".into())).unwrap();
    let error = client.action("nope").await.unwrap_err().to_string();
    assert!(error.contains("nope"), "{error}");
}

/// A stack file written before `--port-base` and `--subnet` existed belongs to a stack on
/// the default ports and subnet.
#[test]
fn an_old_stack_file_means_the_default_ports_and_subnet() {
    let tmp = tempfile::tempdir().unwrap();
    let stack = StackDir::new(tmp.path(), "default").unwrap();
    let old = json!({
        "project": "default",
        "compose_project": "barbecue-default",
        "scenario": "/src/scenarios/hana-scale-up",
        "controller_url": "http://127.0.0.1:24900",
        "server_url": "http://127.0.0.1:24000",
        "admin_user": "admin",
        "admin_password_file": null,
        "with_server": true
    });
    fs::write(stack.path("stack.json"), old.to_string()).unwrap();
    let info = stack.read_info().unwrap();
    assert_eq!(info.port_base, 24000);
    assert_eq!(info.subnet, compose::DEFAULT_SUBNET);
    assert_eq!(info.ports().unwrap().wanda(), 24001);
}

#[test]
fn a_stack_file_records_the_port_base_and_the_subnet() {
    let tmp = tempfile::tempdir().unwrap();
    let stack = StackDir::new(tmp.path(), "collect").unwrap();
    let info = barbecue::stack::StackInfo::new(
        &stack,
        PathBuf::from("/src/scenarios/hana-scale-up"),
        "25000".parse().unwrap(),
        "172.31.8.0/24".parse().unwrap(),
    );
    assert_eq!(info.controller_url, "http://127.0.0.1:25900");
    stack.write_info(&info).unwrap();
    let text = fs::read_to_string(stack.path("stack.json")).unwrap();
    let written: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(written["port_base"], 25000);
    assert_eq!(written["subnet"], "172.31.8.0/24");
    assert_eq!(stack.read_info().unwrap().ports().unwrap().wanda(), 25001);
}

/// In collector mode the agents post to the controller, with a key the stack generates.
#[test]
fn collector_settings_point_the_agents_at_the_controller() {
    let tmp = tempfile::tempdir().unwrap();
    let stack = StackDir::new(tmp.path(), "collect").unwrap();
    let s = Secrets::load_or_create(&stack).unwrap();
    let settings = barbecue::cli::up::collector_settings(&s, "debug");
    assert_eq!(settings.server_url, "http://controller:24900");
    assert_eq!(settings.api_key, s.collector_api_key);
    assert!(s.collector_api_key.len() >= 32);
    assert_eq!(settings.facts_service_url, s.facts_service_url());
    assert_eq!(settings.log_level, "debug");
}

#[test]
fn a_collector_stack_file_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let stack = StackDir::new(tmp.path(), "default").unwrap();
    let mut info = barbecue::stack::StackInfo::new(
        &stack,
        PathBuf::from("/src/scenarios/hana-scale-up"),
        compose::Ports::default(),
        compose::DEFAULT_SUBNET.parse().unwrap(),
    );
    assert!(!info.collector);
    info.collector = true;
    stack.write_info(&info).unwrap();
    assert!(stack.read_info().unwrap().collector);
}
