// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The fake hosts a stack registered in Trento, and their removal.
//!
//! Every reset of `barbecue test` gives the hosts new identities, and Trento keeps every
//! identity that registered. So the stack keeps a ledger: `.barbecue/<project>/agents.json`
//! maps each agent ID it ever ran to its host name. `barbecue down --deregister` removes
//! these hosts from Trento, and only these: it matches by agent ID. `barbecue reset` removes
//! the paused hosts of the fleet among them, and records the agent IDs of the scenario that
//! it loads.

use super::StackDir;
use crate::trento::{Deregistration, Trento};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// The ledger file in the state folder.
pub const LEDGER: &str = "agents.json";

/// The agent IDs of the ledger, with their host names. Empty without a ledger.
pub fn known(stack: &StackDir) -> Result<BTreeMap<String, String>> {
    let path = stack.path(LEDGER);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Adds agent IDs and their host names to the ledger. Returns whether it changed.
pub fn remember(
    stack: &StackDir,
    agents: impl IntoIterator<Item = (String, String)>,
) -> Result<bool> {
    let mut ledger = known(stack)?;
    let mut changed = false;
    for (id, host) in agents {
        if ledger.get(&id) != Some(&host) {
            ledger.insert(id, host);
            changed = true;
        }
    }
    if changed {
        write(stack, &ledger)?;
    }
    Ok(changed)
}

/// Drops agent IDs from the ledger.
pub fn forget(stack: &StackDir, ids: &BTreeSet<String>) -> Result<()> {
    let mut ledger = known(stack)?;
    let before = ledger.len();
    ledger.retain(|id, _| !ids.contains(id));
    if ledger.len() != before {
        write(stack, &ledger)?;
    }
    Ok(())
}

fn write(stack: &StackDir, ledger: &BTreeMap<String, String>) -> Result<()> {
    super::write_private(
        &stack.path(LEDGER),
        format!("{}\n", serde_json::to_string_pretty(ledger)?).as_bytes(),
    )
}

/// A host that `deregister` removed from Trento.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Removed {
    pub id: String,
    pub hostname: String,
}

/// Removes the hosts with these agent IDs from Trento. Web refuses to remove a host while
/// its heartbeat is recent, so this waits until web marks it critical, at most `timeout`.
/// It never sends a request for a host that Trento does not list with one of these IDs.
pub async fn deregister(
    trento: &Trento,
    ids: &BTreeSet<String>,
    timeout: Duration,
    every: Duration,
) -> Result<Vec<Removed>> {
    let late = |hosts: String| {
        anyhow::anyhow!(
            "these fake hosts are still registered after {}s: {hosts}; web removes a host only after its heartbeat stops, so run `barbecue down --deregister` again in a moment",
            timeout.as_secs()
        )
    };
    deregister_until(trento, ids, Instant::now() + timeout, every, &late).await
}

/// [`deregister`] until `deadline`. At the deadline, the error is `late` of the hosts that
/// web still lists: `<hostname> (<agent ID>, heartbeat <state>)`, comma separated, and the
/// last error of the listing.
pub async fn deregister_until(
    trento: &Trento,
    ids: &BTreeSet<String>,
    deadline: Instant,
    every: Duration,
    late: &dyn Fn(String) -> anyhow::Error,
) -> Result<Vec<Removed>> {
    let mut removed: Vec<Removed> = Vec::new();
    // Removed or gone: web may list a host a moment longer than it keeps it.
    let mut done: BTreeSet<String> = BTreeSet::new();
    loop {
        let (left, last_error) = match trento.hosts().await {
            Ok(hosts) => {
                let left: Vec<(String, String, String)> = hosts
                    .iter()
                    .filter_map(|h| {
                        let text = |key: &str| h.get(key).and_then(Value::as_str).unwrap_or("");
                        let id = text("id");
                        (ids.contains(id) && !done.contains(id)).then(|| {
                            (
                                id.to_string(),
                                text("hostname").to_string(),
                                text("heartbeat").to_string(),
                            )
                        })
                    })
                    .collect();
                if left.is_empty() {
                    return Ok(removed);
                }
                for (id, hostname, heartbeat) in &left {
                    if heartbeat == "passing" {
                        continue;
                    }
                    match trento.deregister_host(id).await? {
                        Deregistration::Removed => {
                            done.insert(id.clone());
                            removed.push(Removed {
                                id: id.clone(),
                                hostname: hostname.clone(),
                            });
                        }
                        Deregistration::Gone => {
                            done.insert(id.clone());
                        }
                        Deregistration::Alive => {}
                    }
                }
                (left, None)
            }
            Err(e) => (Vec::new(), Some(e)),
        };
        if Instant::now() >= deadline {
            let hosts: Vec<String> = left
                .iter()
                .filter(|(id, ..)| !done.contains(id))
                .map(|(id, hostname, heartbeat)| {
                    format!("{hostname} ({id}, heartbeat {heartbeat})")
                })
                .collect();
            let cause = last_error
                .map(|e| format!(" (last error: {e:#})"))
                .unwrap_or_default();
            let hosts = if hosts.is_empty() {
                "unknown".to_string()
            } else {
                hosts.join(", ")
            };
            return Err(late(format!("{hosts}{cause}")));
        }
        tokio::time::sleep(every).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Json;
    use axum::extract::{Path, State};
    use axum::http::StatusCode;
    use axum::routing::{delete, get, post};
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    #[test]
    fn the_ledger_keeps_agent_ids_across_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let stack = StackDir::new(tmp.path(), "demo").unwrap();
        assert!(known(&stack).unwrap().is_empty());

        let first = [("a1".to_string(), "node01".to_string())];
        assert!(remember(&stack, first.clone()).unwrap());
        assert!(!remember(&stack, first).unwrap(), "nothing new");
        assert!(remember(&stack, [("b2".to_string(), "node02".to_string())]).unwrap());

        let again = StackDir::new(tmp.path(), "demo").unwrap();
        assert_eq!(
            known(&again).unwrap(),
            BTreeMap::from([
                ("a1".to_string(), "node01".to_string()),
                ("b2".to_string(), "node02".to_string()),
            ])
        );
        let mode = std::fs::metadata(stack.path(LEDGER))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        forget(&again, &BTreeSet::from(["a1".to_string()])).unwrap();
        assert_eq!(known(&stack).unwrap().keys().collect::<Vec<_>>(), ["b2"]);
    }

    /// A fake web: hosts with a heartbeat, `DELETE` refused (422) while the heartbeat
    /// passes. A host stops passing after `stops_after` listings, like an agent that stopped.
    #[derive(Default)]
    struct Web {
        hosts: Vec<(String, String, String)>,
        listings: usize,
        stops_after: usize,
        /// DELETE answers 422 this many times more, also for a critical host.
        refuse: usize,
        deletes: Vec<String>,
    }

    type Shared = Arc<Mutex<Web>>;

    async fn list(State(web): State<Shared>) -> Json<Value> {
        let mut web = web.lock().unwrap();
        web.listings += 1;
        if web.listings > web.stops_after {
            for host in &mut web.hosts {
                if host.0 == "a1" {
                    host.2 = "critical".into();
                }
            }
        }
        Json(Value::Array(
            web.hosts
                .iter()
                .map(|(id, name, heartbeat)| {
                    json!({ "id": id, "hostname": name, "heartbeat": heartbeat })
                })
                .collect(),
        ))
    }

    async fn remove(State(web): State<Shared>, Path(id): Path<String>) -> (StatusCode, String) {
        let mut web = web.lock().unwrap();
        web.deletes.push(id.clone());
        let Some(at) = web.hosts.iter().position(|h| h.0 == id) else {
            return (StatusCode::NOT_FOUND, r#"{"errors":[]}"#.into());
        };
        if web.hosts[at].2 == "passing" || web.refuse > 0 {
            web.refuse = web.refuse.saturating_sub(1);
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                r#"{"errors":[{"detail":"Requested operation not allowed for live hosts."}]}"#
                    .into(),
            );
        }
        web.hosts.remove(at);
        (StatusCode::NO_CONTENT, String::new())
    }

    async fn serve(web: Web) -> (Trento, Shared) {
        let shared = Arc::new(Mutex::new(web));
        let router = axum::Router::new()
            .route(
                "/api/session",
                post(|| async { Json(json!({ "access_token": "tok" })) }),
            )
            .route("/api/v1/hosts", get(list))
            .route("/api/v1/hosts/{id}", delete(remove))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut trento = Trento::new(&base).unwrap();
        trento.login("admin", "Pa55wOrdX").await.unwrap();
        (trento, shared)
    }

    fn host(id: &str, name: &str, heartbeat: &str) -> (String, String, String) {
        (id.into(), name.into(), heartbeat.into())
    }

    fn ids(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[tokio::test]
    async fn deregister_waits_for_the_heartbeat_and_removes_only_the_stack_hosts() {
        let (trento, web) = serve(Web {
            hosts: vec![
                host("a1", "node01", "passing"),
                host("b2", "node02", "critical"),
                // A real host of the same installation, also called node01.
                host("f9", "node01", "passing"),
            ],
            stops_after: 2,
            ..Web::default()
        })
        .await;

        let removed = deregister(
            &trento,
            &ids(&["a1", "b2", "z0"]),
            Duration::from_secs(5),
            Duration::from_millis(20),
        )
        .await
        .unwrap();

        let mut removed: Vec<(String, String)> =
            removed.into_iter().map(|r| (r.id, r.hostname)).collect();
        removed.sort();
        assert_eq!(
            removed,
            [
                ("a1".to_string(), "node01".to_string()),
                ("b2".to_string(), "node02".to_string())
            ]
        );
        let web = web.lock().unwrap();
        assert!(
            !web.deletes.contains(&"f9".to_string()),
            "{:?}",
            web.deletes
        );
        assert!(
            !web.deletes.contains(&"z0".to_string()),
            "a host web does not list needs no DELETE"
        );
        assert!(
            !web.deletes.contains(&"a1".to_string()) || web.listings > 2,
            "a1 was deleted while its heartbeat passed"
        );
        assert_eq!(web.hosts, [host("f9", "node01", "passing")]);
    }

    #[tokio::test]
    async fn deregister_retries_while_web_still_calls_a_host_alive() {
        let (trento, _web) = serve(Web {
            hosts: vec![host("b2", "node02", "critical")],
            refuse: 2,
            ..Web::default()
        })
        .await;
        let removed = deregister(
            &trento,
            &ids(&["b2"]),
            Duration::from_secs(5),
            Duration::from_millis(20),
        )
        .await
        .unwrap();
        assert_eq!(removed.len(), 1);
    }

    #[tokio::test]
    async fn deregister_names_the_hosts_left_at_the_deadline() {
        let (trento, web) = serve(Web {
            hosts: vec![host("a1", "node01", "passing")],
            stops_after: usize::MAX,
            ..Web::default()
        })
        .await;
        let error = format!(
            "{:#}",
            deregister(
                &trento,
                &ids(&["a1"]),
                Duration::from_millis(300),
                Duration::from_millis(20),
            )
            .await
            .unwrap_err()
        );
        assert!(error.contains("node01"), "{error}");
        assert!(error.contains("a1"), "{error}");
        assert!(error.contains("passing"), "{error}");
        assert!(web.lock().unwrap().deletes.is_empty());
    }
}
