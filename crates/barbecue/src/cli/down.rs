// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue down`: stop and remove the containers of a stack. With `--deregister`, first
//! remove the fake hosts of the stack from Trento.

use super::{ProjectArg, print_json, progress};
use crate::stack::registered::{self, Removed};
use crate::stack::{StackDir, StackInfo, compose};
use anyhow::{Context, Result, ensure};
use clap::Args;
use serde_json::json;
use std::collections::BTreeSet;
use std::time::Duration;

/// How long `--deregister` waits for web to see that the agents stopped. Web 3.2.0 allows
/// the removal one heartbeat interval (5 s by default) after the last heartbeat.
const DEREGISTER_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Args, Debug)]
pub struct DownArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// Also remove the volumes: the Trento database, the broker data and the checks.
    #[arg(long)]
    pub volumes: bool,
    /// First remove every fake host of the stack from Trento: stop the agents, wait until web
    /// marks their heartbeats critical, then deregister them. Hosts that this stack did not
    /// run stay: the match is by agent ID.
    #[arg(long)]
    pub deregister: bool,
    /// Print the result as JSON.
    #[arg(long)]
    pub json: bool,
}

/// Stops the agents with `stop`, then removes every fake host of the stack from Trento.
/// The agent IDs: every identity of the ledger, and the current ones of the controller
/// when it still runs.
async fn deregister_stack(
    stack: &StackDir,
    info: &StackInfo,
    stop: impl FnOnce() -> Result<()>,
    timeout: Duration,
    every: Duration,
) -> Result<Vec<Removed>> {
    let controller =
        crate::stack::ControllerClient::new(&info.controller_url, stack.controller_token()?)?;
    match controller.hosts().await {
        Ok(hosts) => {
            registered::remember(stack, hosts.into_iter().map(|h| (h.agent_id, h.name)))?;
        }
        Err(e) => progress(format!(
            "the controller does not answer ({e:#}): using the agent IDs of {}",
            registered::LEDGER
        )),
    }
    let ids: BTreeSet<String> = registered::known(stack)?.into_keys().collect();
    if ids.is_empty() {
        progress("no fake host of this stack is on record, so nothing to deregister");
        return Ok(Vec::new());
    }
    let trento = info
        .trento()
        .await
        .context("logging in to remove the fake hosts")?;
    stop()?;
    progress(format!(
        "waiting until Trento sees that the agents stopped, then removing up to {} fake hosts",
        ids.len()
    ));
    let removed = registered::deregister(&trento, &ids, timeout, every).await?;
    registered::forget(stack, &ids)?;
    Ok(removed)
}

/// The reminder for a stack whose hosts stay registered in an external Trento.
fn reminder(info: &StackInfo) -> Option<String> {
    let url = info.server_url.as_ref()?;
    if info.with_server || info.collector {
        return None;
    }
    Some(format!(
        "the fake hosts stay registered in Trento at {url}; remove them with `barbecue down --project {} --deregister`",
        info.project
    ))
}

/// `docker compose stop` of the fake hosts: their agents stop sending heartbeats.
fn stop_fake_hosts(file: &std::path::Path) -> Result<()> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let hosts = crate::stack::compose::fake_host_services(&text)?;
    if hosts.is_empty() {
        return Ok(());
    }
    progress(format!("stopping the agents of {}", hosts.join(", ")));
    let mut command = vec!["stop"];
    command.extend(hosts.iter().map(String::as_str));
    compose(file, &command)
}

pub async fn run(args: DownArgs) -> Result<()> {
    let stack = StackDir::open(&args.project.project)?;
    let file = stack.compose_file();
    ensure!(
        file.is_file(),
        "no stack for project {:?} here ({} is missing)",
        stack.project(),
        file.display()
    );
    let info = stack.read_info().ok();
    let mut removed = Vec::new();
    if args.deregister {
        let info = info
            .as_ref()
            .context("the stack has no stack.json, so there is no Trento to clean up")?;
        ensure!(
            info.server_url.is_some(),
            "the stack has no Trento server, so it registered no hosts"
        );
        removed = deregister_stack(
            &stack,
            info,
            || stop_fake_hosts(&file),
            DEREGISTER_TIMEOUT,
            Duration::from_secs(2),
        )
        .await?;
    }
    let mut command = vec!["down", "--remove-orphans"];
    if args.volumes {
        command.push("--volumes");
    }
    progress(format!("stopping barbecue-{}", stack.project()));
    compose(&file, &command)?;
    if !args.deregister
        && let Some(text) = info.as_ref().and_then(reminder)
    {
        progress(text);
    }
    if args.json {
        return print_json(&json!({
            "project": stack.project(),
            "down": true,
            "volumes_removed": args.volumes,
            "deregistered": removed,
        }));
    }
    for host in &removed {
        println!("Removed {} ({}) from Trento.", host.hostname, host.id);
    }
    println!("Stack barbecue-{} is down.", stack.project());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stack::compose::{DEFAULT_SUBNET, Ports};
    use crate::stack::{StackInfo, registered};
    use axum::Json;
    use axum::extract::{Path as UrlPath, State};
    use axum::http::StatusCode;
    use axum::routing::{delete, get, post};
    use serde_json::Value;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    type Hosts = Arc<Mutex<Vec<(String, String, String)>>>;

    /// A fake web whose hosts stop passing after the first listing, and a fake controller
    /// that runs one host.
    async fn servers(web_hosts: Vec<(&str, &str, &str)>) -> (String, String, Hosts) {
        let hosts: Hosts = Arc::new(Mutex::new(
            web_hosts
                .into_iter()
                .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
                .collect(),
        ));
        async fn list(State(hosts): State<Hosts>) -> Json<Value> {
            let mut hosts = hosts.lock().unwrap();
            let out = hosts
                .iter()
                .map(|(id, name, hb)| serde_json::json!({"id": id, "hostname": name, "heartbeat": hb}))
                .collect();
            // The agents stopped: the next listing shows them critical.
            for h in hosts.iter_mut() {
                if h.0 != "foreign" {
                    h.2 = "critical".into();
                }
            }
            Json(Value::Array(out))
        }
        async fn remove(State(hosts): State<Hosts>, UrlPath(id): UrlPath<String>) -> StatusCode {
            let mut hosts = hosts.lock().unwrap();
            match hosts.iter().position(|h| h.0 == id) {
                Some(at) if hosts[at].2 != "passing" => {
                    hosts.remove(at);
                    StatusCode::NO_CONTENT
                }
                Some(_) => StatusCode::UNPROCESSABLE_ENTITY,
                None => StatusCode::NOT_FOUND,
            }
        }
        let web = axum::Router::new()
            .route(
                "/api/session",
                post(|| async { Json(serde_json::json!({ "access_token": "tok" })) }),
            )
            .route("/api/v1/hosts", get(list))
            .route("/api/v1/hosts/{id}", delete(remove))
            .with_state(hosts.clone());
        let controller = axum::Router::new().route(
            "/v1/hosts",
            get(|| async {
                Json(serde_json::json!([{
                    "name": "node01", "ip": "172.31.15.11", "machine_id": "m",
                    "agent_id": "cur1", "sap_instances": []
                }]))
            }),
        );
        let mut urls = Vec::new();
        for router in [web, controller] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            urls.push(format!("http://{}", listener.local_addr().unwrap()));
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        }
        (urls.remove(0), urls.remove(0), hosts)
    }

    fn external_info(
        stack: &StackDir,
        web: &str,
        controller: &str,
        password: &std::path::Path,
    ) -> StackInfo {
        StackInfo {
            server_url: Some(web.to_string()),
            admin_password_file: Some(password.to_path_buf()),
            controller_url: controller.to_string(),
            ..StackInfo::new(
                stack,
                "scenarios/hana-scale-up".into(),
                Ports::default(),
                DEFAULT_SUBNET.parse().unwrap(),
            )
        }
    }

    /// Earlier identities (the ledger) and the current one (the controller) go, a real host
    /// of the same installation stays, and the agents stop before the wait.
    #[tokio::test]
    async fn deregister_removes_every_identity_of_the_stack_and_nothing_else() {
        let (web, controller, hosts) = servers(vec![
            ("old1", "node01", "critical"),
            ("cur1", "node01", "passing"),
            ("foreign", "node01", "passing"),
        ])
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let stack = StackDir::new(tmp.path(), "ext").unwrap();
        let password = tmp.path().join("pw");
        std::fs::write(&password, "Pa55wOrdX").unwrap();
        registered::remember(&stack, [("old1".to_string(), "node01".to_string())]).unwrap();
        let info = external_info(&stack, &web, &controller, &password);

        let stopped = Arc::new(Mutex::new(false));
        let flag = stopped.clone();
        let mut removed = deregister_stack(
            &stack,
            &info,
            move || {
                *flag.lock().unwrap() = true;
                Ok(())
            },
            Duration::from_secs(5),
            Duration::from_millis(20),
        )
        .await
        .unwrap();
        removed.sort_by(|a, b| a.id.cmp(&b.id));

        assert!(*stopped.lock().unwrap());
        let ids: Vec<&str> = removed.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["cur1", "old1"]);
        assert_eq!(
            *hosts.lock().unwrap(),
            [(
                "foreign".to_string(),
                "node01".to_string(),
                "passing".to_string()
            )]
        );
        assert_eq!(registered::known(&stack).unwrap(), BTreeMap::new());
    }

    /// Nothing to remove: no login, no stop.
    #[tokio::test]
    async fn deregister_without_identities_does_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let stack = StackDir::new(tmp.path(), "ext").unwrap();
        let info = external_info(
            &stack,
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            tmp.path(),
        );
        let removed = deregister_stack(
            &stack,
            &info,
            || panic!("nothing runs, so nothing stops"),
            Duration::from_secs(1),
            Duration::from_millis(20),
        )
        .await
        .unwrap();
        assert!(removed.is_empty());
    }

    #[test]
    fn only_an_external_stack_gets_the_reminder() {
        let tmp = tempfile::tempdir().unwrap();
        let stack = StackDir::new(tmp.path(), "ext").unwrap();
        let external = external_info(
            &stack,
            "https://trento.example.com",
            "http://127.0.0.1:1",
            tmp.path(),
        );
        let text = reminder(&external).unwrap();
        assert!(text.contains("https://trento.example.com"), "{text}");
        assert!(
            text.contains("barbecue down --project ext --deregister"),
            "{text}"
        );

        let bundled = StackInfo {
            with_server: true,
            ..external.clone()
        };
        assert_eq!(reminder(&bundled), None);
        let collector = StackInfo {
            server_url: None,
            collector: true,
            ..external
        };
        assert_eq!(reminder(&collector), None);
    }
}
