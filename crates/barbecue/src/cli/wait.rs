// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The wait of the fleet commands (`photofinish`, `act`): until web shows a change.
//!
//! The hosts of the regions apply the new files, then, on a stack with a Trento server, one
//! discovery period plus a 2 s margin later web lists each of them with a passing heartbeat,
//! and on a collector stack the controller holds a new payload of each host and discovery
//! type of the regions. The period is the longest one of the discovery types of the regions
//! (`agent::DISCOVERY_PERIODS`: 20 s for subscriptions and for `<host>:*`, else 10 s). A
//! paused or stopped host is not waited for, and a change without a running host does not
//! wait.
//!
//! A region is `<host>:<discovery type>`, `<host>:*` (every payload of the host) or
//! `cluster:<name>` (the cluster discovery of its nodes). [`regions_of`] derives them from the
//! patches of a change.

use crate::stack::{ControllerClient, StackInfo};
use crate::trento::Trento;
use anyhow::Result;
use barbecue_core::agent;
use barbecue_core::api::{CollectedPayload, HostInfo};
use barbecue_core::model::Patch;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// How a wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitOutcome {
    /// How long web took to show the change. `None`: no host of the regions has a running
    /// agent, so there was nothing to wait for.
    pub waited: Option<Duration>,
}

/// What the wait adds to one discovery period: the agent sends after its discovery, and web
/// takes the payload in.
pub(crate) const MARGIN: Duration = Duration::from_secs(2);

/// `2s`, or `1.5s`.
pub(crate) fn seconds(d: Duration) -> String {
    if d.subsec_millis() == 0 {
        format!("{}s", d.as_secs())
    } else {
        format!("{:.1}s", d.as_secs_f64())
    }
}

/// The longest discovery period of the regions: `cluster:<name>` is the cluster discovery,
/// `<host>:<type>` that type, and `<host>:*` every payload of the host. A type that no
/// discovery sends gets the longest period.
pub(crate) fn entry_period(regions: &[String]) -> Duration {
    let longest = agent::longest_discovery_period();
    regions
        .iter()
        .map(|region| match region.split_once(':') {
            Some(("cluster", _)) => {
                agent::discovery_period("ha_cluster_discovery").unwrap_or(longest)
            }
            Some((_, kind)) if kind != "*" => agent::discovery_period(kind).unwrap_or(longest),
            _ => longest,
        })
        .max()
        .unwrap_or(longest)
}

/// The hosts of `regions` and the discovery types of each: `<host>:<type>` is that type,
/// `<host>:*` the host discovery, `cluster:<name>` the cluster discovery of its nodes. Paused
/// hosts are left out: their agents send nothing.
fn wanted(regions: &[String], model: &Value) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for region in regions {
        let Some((left, right)) = region.split_once(':') else {
            continue;
        };
        if left == "cluster" {
            let nodes = model
                .get("clusters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|c| c.get("name").and_then(Value::as_str) == Some(right))
                .and_then(|c| c.get("nodes"))
                .and_then(Value::as_array);
            for node in nodes.into_iter().flatten().filter_map(Value::as_str) {
                out.entry(node.to_string())
                    .or_default()
                    .insert("ha_cluster_discovery".into());
            }
        } else {
            let kind = if right == "*" {
                "host_discovery"
            } else {
                right
            };
            out.entry(left.to_string()).or_default().insert(kind.into());
        }
    }
    let paused = barbecue_core::agent::paused_hosts(model);
    out.retain(|host, _| !paused.contains(host));
    out
}

/// The path of a patch.
fn path_of(patch: &Patch) -> &str {
    match patch {
        Patch::Set { path, .. }
        | Patch::Unset { path }
        | Patch::Increment { path, .. }
        | Patch::Remove { path }
        | Patch::Append { path, .. }
        | Patch::Merge { path, .. } => path,
    }
}

/// The item that a path selects in `list[name=X]`, and the rest of the path after it.
fn selected<'a>(path: &'a str, list: &str) -> Option<(&'a str, &'a str)> {
    let rest = path.strip_prefix(list)?.strip_prefix("[name=")?;
    let (name, rest) = rest.split_once(']')?;
    Some((name, rest.strip_prefix('.').unwrap_or(rest)))
}

/// The agent discovery that reports an area of a host.
fn discovery_of(area: &str) -> Option<&'static str> {
    Some(match area {
        "saptune" => "saptune_discovery",
        "subscription" => "subscription_discovery",
        "sap" => "sap_system_discovery",
        "cloud" => "cloud_discovery",
        "network" | "os" | "packages" | "units" => "host_discovery",
        _ => return None,
    })
}

/// The regions that the patches of a change touch, sorted and without duplicates:
/// `hosts[name=H].<area>` is the discovery that reports the area (`H:<type>`),
/// `clusters[name=C]...` the cluster discovery of every node of C, `hosts[name=H].agent...`
/// and every other path of a host `H:*`, and a path without a host every host of the model.
pub fn regions_of(patches: &[Patch], model: &Value) -> Vec<String> {
    let names = |list: &str| -> Vec<String> {
        model
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| item.get("name").and_then(Value::as_str).map(str::to_string))
            .collect()
    };
    let mut out = BTreeSet::new();
    for patch in patches {
        let path = path_of(patch);
        if let Some((host, rest)) = selected(path, "hosts") {
            let area = rest.split(['.', '[']).next().unwrap_or_default();
            match discovery_of(area) {
                Some(kind) => out.insert(format!("{host}:{kind}")),
                None => out.insert(format!("{host}:*")),
            };
        } else if let Some((cluster, _)) = selected(path, "clusters") {
            let nodes = model
                .get("clusters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|c| c.get("name").and_then(Value::as_str) == Some(cluster))
                .and_then(|c| c.get("nodes"))
                .and_then(Value::as_array);
            for node in nodes.into_iter().flatten().filter_map(Value::as_str) {
                out.insert(format!("{node}:ha_cluster_discovery"));
            }
        } else {
            out.extend(names("hosts").into_iter().map(|h| format!("{h}:*")));
        }
    }
    out.into_iter().collect()
}

/// Waits until web shows the change of `generation` on the hosts of `regions`, at most
/// `bound`. The period to wait for is the longest discovery period of the regions. See the
/// module docs.
pub async fn wait_for_change(
    info: &StackInfo,
    client: &ControllerClient,
    regions: &[String],
    generation: u64,
    bound: Duration,
) -> Result<WaitOutcome> {
    let period = entry_period(regions);
    wait_with(info, client, "wait", regions, generation, bound, period).await
}

/// The end of the bound of a command that waits in several steps (`reset`): each step gets
/// what is left until `at`, and a late end names the whole `bound`.
#[derive(Debug, Clone, Copy)]
pub struct Deadline {
    pub at: Instant,
    pub bound: Duration,
}

impl Deadline {
    /// The bound starts now.
    pub fn after(bound: Duration) -> Deadline {
        Deadline {
            at: Instant::now() + bound,
            bound,
        }
    }
}

/// How long a command may run past the end of its bound: a request in flight then gets this
/// long to answer. The command ends with its own message long before web's e2e tests give up
/// on it (bound + 30 s), and before web's client gives up on a request that hangs (30 s).
pub(crate) const GRACE: Duration = Duration::from_secs(5);

/// Runs `work` until the end of the bound plus [`GRACE`]; `what` starts the message of a late
/// end. Without a bound, to its end.
pub(crate) async fn within<T>(
    what: &str,
    deadline: Option<Deadline>,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let Some(deadline) = deadline else {
        return work.await;
    };
    match tokio::time::timeout_at((deadline.at + GRACE).into(), work).await {
        Ok(result) => result,
        Err(_) => anyhow::bail!(
            "{what}: after {}, the controller or web did not answer",
            seconds(deadline.bound)
        ),
    }
}

/// [`wait_for_change`] with the discovery `period` given and `what` that starts the message
/// of a late end (photofinish names its entry).
pub(crate) async fn wait_with(
    info: &StackInfo,
    client: &ControllerClient,
    what: &str,
    regions: &[String],
    generation: u64,
    bound: Duration,
    period: Duration,
) -> Result<WaitOutcome> {
    let deadline = Deadline::after(bound);
    wait_until(info, client, what, regions, generation, deadline, period).await
}

/// [`wait_with`] until a deadline that an earlier step of the command started.
pub(crate) async fn wait_until(
    info: &StackInfo,
    client: &ControllerClient,
    what: &str,
    regions: &[String],
    generation: u64,
    deadline: Deadline,
    period: Duration,
) -> Result<WaitOutcome> {
    let start = Instant::now();
    let Deadline {
        at: deadline,
        bound,
    } = deadline;
    let late = |why: String| anyhow::anyhow!("{what}: after {}, {why}", seconds(bound));
    let model = client.state().await?.model;
    let wanted = wanted(regions, &model);
    // A paused or stopped agent sends nothing, so web cannot show the entry on its host.
    if wanted.is_empty() {
        return Ok(WaitOutcome { waited: None });
    }
    // The hosts apply the files of the action.
    let names: Vec<String> = wanted.keys().cloned().collect();
    let hosts = wait_synced(client, &names, generation, deadline, &late).await?;
    if info.collector {
        wait_for_payloads(client, &wanted, deadline, &late).await?;
        return Ok(WaitOutcome {
            waited: Some(start.elapsed()),
        });
    }
    // The agents discover every period: one period and the margin after the files, each
    // host has sent what they say.
    let window = period + MARGIN;
    let fresh = Instant::now() + window;
    tokio::time::sleep_until(fresh.min(deadline).into()).await;
    let trento = info.trento().await?;
    loop {
        let missing: Vec<String> = web_heartbeats(&trento, &hosts, &names)
            .await?
            .into_iter()
            .filter(|(_, heartbeat)| heartbeat.as_deref() != Some("passing"))
            .map(|(host, heartbeat)| heartbeat_of(host, heartbeat.as_deref()))
            .collect();
        if missing.is_empty() && Instant::now() >= fresh {
            return Ok(WaitOutcome {
                waited: Some(start.elapsed()),
            });
        }
        if Instant::now() >= deadline {
            if missing.is_empty() {
                // Every host passes, but its agent may not have sent the entry yet.
                return Err(late(format!(
                    "web shows these hosts with a passing heartbeat, but they did not have one \
                     discovery period plus {} ({}) to send the entry: {}",
                    seconds(MARGIN),
                    seconds(window),
                    wanted.keys().cloned().collect::<Vec<_>>().join(", ")
                )));
            }
            return Err(late(format!(
                "web does not show these hosts with a passing heartbeat: {}",
                missing.join(", ")
            )));
        }
        tokio::time::sleep(Duration::from_millis(1000)).await;
    }
}

/// Waits until every host of `names` that the controller lists applied `generation`, at most
/// until `deadline`; `late` makes the error of a late end. Returns the host list of the
/// controller at that moment.
pub(crate) async fn wait_synced(
    client: &ControllerClient,
    names: &[String],
    generation: u64,
    deadline: Instant,
    late: &dyn Fn(String) -> anyhow::Error,
) -> Result<Vec<HostInfo>> {
    loop {
        let hosts = client.hosts().await?;
        let behind: Vec<&str> = hosts
            .iter()
            .filter(|h| names.contains(&h.name))
            .filter(|h| h.synced_generation.is_none_or(|g| g < generation))
            .map(|h| h.name.as_str())
            .collect();
        if behind.is_empty() {
            return Ok(hosts);
        }
        if Instant::now() >= deadline {
            return Err(late(format!(
                "{} did not apply generation {generation} of the controller",
                behind.join(", ")
            )));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// What web lists for each host of `names`, in that order: its heartbeat (`unknown` when web
/// gives none), or `None` when web does not list the agent ID of the host. `hosts`: the host
/// list of the controller, for the agent IDs.
pub(crate) async fn web_heartbeats<'n>(
    trento: &Trento,
    hosts: &[HostInfo],
    names: &'n [String],
) -> Result<Vec<(&'n str, Option<String>)>> {
    let listed = trento.hosts().await?;
    Ok(names
        .iter()
        .map(|name| {
            let id = hosts
                .iter()
                .find(|h| h.name == *name)
                .map_or("", |h| h.agent_id.as_str());
            let heartbeat = listed
                .iter()
                .find(|h| h.get("id").and_then(Value::as_str) == Some(id))
                .map(|h| {
                    h.get("heartbeat")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string()
                });
            (name.as_str(), heartbeat)
        })
        .collect())
}

/// `a (critical)`, `b (not registered)`: a host and the heartbeat that web shows of it.
pub(crate) fn heartbeat_of(host: &str, heartbeat: Option<&str>) -> String {
    format!("{host} ({})", heartbeat.unwrap_or("not registered"))
}

/// On a collector stack: waits until the controller holds a newer payload of each wanted host
/// and discovery type than when the hosts applied the files.
async fn wait_for_payloads(
    client: &ControllerClient,
    wanted: &BTreeMap<String, BTreeSet<String>>,
    deadline: Instant,
    late: &dyn Fn(String) -> anyhow::Error,
) -> Result<()> {
    let count = |collected: &[CollectedPayload], host: &str, kind: &str| {
        collected
            .iter()
            .find(|c| c.host.as_deref() == Some(host) && c.discovery_type == kind)
            .map_or(0, |c| c.count)
    };
    let before = client.collected().await?;
    loop {
        let now = client.collected().await?;
        let mut missing = Vec::new();
        for (host, kinds) in wanted {
            for kind in kinds {
                if count(&now, host, kind) <= count(&before, host, kind) {
                    missing.push(format!("{host} {kind}"));
                }
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(late(format!("no new payload from {}", missing.join(", "))));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regions(list: &[&str]) -> Vec<String> {
        list.iter().map(|r| r.to_string()).collect()
    }

    #[test]
    fn the_wait_of_an_entry_is_the_longest_discovery_period_of_its_regions() {
        let secs = Duration::from_secs;
        assert_eq!(entry_period(&regions(&["a:saptune_discovery"])), secs(10));
        assert_eq!(entry_period(&regions(&["cluster:k"])), secs(10));
        assert_eq!(
            entry_period(&regions(&[
                "a:saptune_discovery",
                "b:subscription_discovery"
            ])),
            secs(20)
        );
        // Every payload of the host, its subscriptions too.
        assert_eq!(entry_period(&regions(&["a:*"])), secs(20));
        // A type that no discovery of agent 3.2.0 sends: the longest period.
        assert_eq!(entry_period(&regions(&["a:other_discovery"])), secs(20));
    }

    #[test]
    fn the_regions_name_the_hosts_and_types_to_wait_for() {
        let model = serde_json::json!({
            "hosts": [{"name": "a"}, {"name": "b"}, {"name": "c", "agent": {"running": false}}],
            "clusters": [{"name": "k", "nodes": ["a", "b"]}]
        });
        let regions: Vec<String> = ["a:saptune_discovery", "b:*", "cluster:k", "c:*"]
            .iter()
            .map(|r| r.to_string())
            .collect();
        let got = wanted(&regions, &model);
        let flat: Vec<(String, Vec<String>)> = got
            .into_iter()
            .map(|(h, k)| (h, k.into_iter().collect()))
            .collect();
        assert_eq!(
            flat,
            [
                (
                    "a".to_string(),
                    vec![
                        "ha_cluster_discovery".to_string(),
                        "saptune_discovery".to_string()
                    ]
                ),
                (
                    "b".to_string(),
                    vec![
                        "ha_cluster_discovery".to_string(),
                        "host_discovery".to_string()
                    ]
                ),
            ]
        );
    }
}
