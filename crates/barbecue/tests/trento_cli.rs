// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue trento get`: a web API query with the admin credentials of the stack, which
//! never shows the credentials or the token.

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use barbecue::stack::compose::{DEFAULT_SUBNET, Ports};
use barbecue::stack::{StackDir, StackInfo, write_private};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

const PASSWORD: &str = "Pa55wOrdXk9q";
const ACCESS_TOKEN: &str = "eyJhbGciOiJIUzI1NiJ9.access-token-of-the-test";

#[derive(Default)]
struct Seen {
    /// The Authorization header of each API request.
    authorization: Vec<Option<String>>,
}

/// A web with a session endpoint and two API paths.
async fn fake_web() -> (String, Arc<Mutex<Seen>>) {
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let app = Router::new()
        .route(
            "/api/session",
            post(|Json(body): Json<Value>| async move {
                if body["username"] == "admin" && body["password"] == PASSWORD {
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
            get(
                |State(seen): State<Arc<Mutex<Seen>>>, headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let ok = auth.as_deref() == Some(&format!("Bearer {ACCESS_TOKEN}"));
                    seen.lock().unwrap().authorization.push(auth);
                    if ok {
                        Ok(Json(json!([{ "id": "a1", "hostname": "node01" }])))
                    } else {
                        Err(StatusCode::UNAUTHORIZED)
                    }
                },
            ),
        )
        .route(
            "/api/v1/nothing",
            get(|| async { (StatusCode::NOT_FOUND, Json(json!({ "error": "Not found" }))) }),
        )
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, seen)
}

/// A stack folder whose server is `web`. `None` makes a collector stack, without a server.
fn workdir(web: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let stack = StackDir::new(&dir.path().join(".barbecue"), "default").unwrap();
    let password: PathBuf = stack.path("admin-password");
    write_private(&password, format!("{PASSWORD}\n").as_bytes()).unwrap();
    let base = StackInfo::new(
        &stack,
        PathBuf::from("/src/scenarios/hana-scale-up"),
        Ports::default(),
        DEFAULT_SUBNET.parse().unwrap(),
    );
    let info = match web {
        Some(url) => StackInfo {
            server_url: Some(url.to_string()),
            admin_password_file: Some(password),
            with_server: true,
            ..base
        },
        None => StackInfo {
            collector: true,
            ..base
        },
    };
    stack.write_info(&info).unwrap();
    dir
}

async fn barbecue(dir: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_barbecue"));
    command
        .current_dir(dir)
        .env_remove("BARBECUE_PROJECT")
        .arg("trento")
        .args(args);
    tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap()
}

fn assert_no_credential(output: &Output) {
    for stream in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(stream);
        assert!(!text.contains(PASSWORD), "the password leaked: {text}");
        assert!(!text.contains(ACCESS_TOKEN), "the token leaked: {text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_prints_the_json_and_no_credential() {
    let (web, seen) = fake_web().await;
    let dir = workdir(Some(&web));
    let output = barbecue(dir.path(), &["get", "/api/v1/hosts"]).await;
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let printed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(printed, json!([{ "id": "a1", "hostname": "node01" }]));
    // The request carried the bearer token of the session.
    assert_eq!(
        seen.lock().unwrap().authorization,
        [Some(format!("Bearer {ACCESS_TOKEN}"))]
    );
    assert_no_credential(&output);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_error_answer_names_the_status_and_no_credential() {
    let (web, _) = fake_web().await;
    let dir = workdir(Some(&web));
    let output = barbecue(dir.path(), &["get", "/api/v1/nothing"]).await;
    assert_ne!(output.status.code(), Some(0));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("404"), "{error}");
    assert_no_credential(&output);
}

/// Only a path: anything else could send the token to another host, as in
/// `@evil.example/`, which a URL parser reads as user info and a host.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_takes_a_path_only() {
    let (web, seen) = fake_web().await;
    let dir = workdir(Some(&web));
    for bad in [
        "@evil.example/api/v1/hosts",
        "http://evil.example/api",
        "api/v1/hosts",
    ] {
        let output = barbecue(dir.path(), &["get", bad]).await;
        assert_ne!(output.status.code(), Some(0), "{bad} was accepted");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("must start with /"), "{error}");
    }
    assert!(seen.lock().unwrap().authorization.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stack_without_a_server_says_so() {
    let dir = workdir(None);
    let output = barbecue(dir.path(), &["get", "/api/v1/hosts"]).await;
    assert_ne!(output.status.code(), Some(0));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("no Trento server"), "{error}");
}
