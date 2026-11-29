// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue photofinish <entry>`: puts the stack in the state of a photofinish entry of web
//! 3.2.0 (`.photofinish.toml`).
//!
//! The catalog `photofinish.yaml` beside the scenario folder of the stack names, for each
//! entry, the scenarios that run it, its named action and its regions: the payloads that it
//! sets. The command gives those regions the values of the scenario after a reset, then
//! applies the action. What an earlier entry set in another region stays, as photofinish
//! replaces only the last payload of a host and type. The agents send the new payloads at
//! their next discovery.
//!
//! `--wait` waits until the hosts of the entry show it: every host of the regions of the
//! entry applies the new files, then, on a stack with a Trento server, one discovery period
//! plus a 2 s margin later web lists each of them with a passing heartbeat, and on a
//! collector stack the controller holds a new payload of each host and discovery type of the
//! regions. The period is the longest one of the discovery types of the regions
//! (`agent::DISCOVERY_PERIODS`: 20 s for subscriptions and for `<host>:*`, else 10 s). A
//! paused or stopped host is not waited for, and an entry without a running host does not
//! wait. The command line of photofinish (`run ...`) waits by default, because web's e2e
//! tests check web right after `loadScenario`.
//!
//! An agent stopped on purpose (`barbecue agent stop`, `agent-stop-<host>`: `agent.stopped`)
//! stays stopped when an entry loads, also through the reset of a whole fleet, as web's e2e
//! tests stop heartbeats before they load entries. A restore entry (`*-restore`) starts it again, and an entry starts a paused host
//! (demo) that it adds.

use super::{ProjectArg, print_json, progress};
use crate::controller;
use crate::import::photofinish::{CATALOG, Catalog};
use crate::spec::model::parse_duration;
use crate::stack::{ControllerClient, StackDir, StackInfo};
use anyhow::{Context, Result, bail};
use barbecue_core::agent;
use barbecue_core::api::{CollectedPayload, Identities};
use barbecue_core::model::{Patch, Scenario};
use clap::Args;
use serde_json::Value;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Args, Debug)]
pub struct PhotofinishArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// The entry name, as in `.photofinish.toml` of web 3.2.0, for example
    /// `sap-systems-overview-NWD-00-absent`. The command line of photofinish works too:
    /// `run --url <url> <entry> [<api key>]`, where `run`, the URL and the key are ignored.
    #[arg(required = true, num_args = 1..=3, value_name = "ENTRY")]
    pub words: Vec<String>,
    /// Ignored: the URL that photofinish posts to. The fake agents send to their own server.
    #[arg(long, hide = true)]
    pub url: Option<String>,
    /// The template library of the stack. The base model of the scenario comes from it.
    /// Defaults to the one that `barbecue up` recorded for the stack.
    #[arg(long)]
    pub templates: Option<PathBuf>,
    /// The catalog of the entries. Defaults to `photofinish.yaml` beside the scenario folder
    /// of the stack (scenarios/photofinish/photofinish.yaml).
    #[arg(long)]
    pub catalog: Option<PathBuf>,
    /// Print the result as JSON.
    #[arg(long)]
    pub json: bool,
    /// Wait until the hosts of the entry show it, at most this long (`--wait` alone: 50s). The
    /// command line of photofinish waits by default.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = DEFAULT_WAIT, value_name = "TIMEOUT")]
    pub wait: Option<String>,
    /// Do not wait, also with the command line of photofinish.
    #[arg(long, conflicts_with = "wait")]
    pub no_wait: bool,
    /// The discovery period to wait for after the change, instead of the longest period of
    /// the discovery types of the regions of the entry.
    #[arg(long, hide = true)]
    pub discovery_period: Option<String>,
}

/// What the wait adds to one discovery period: the agent sends after its discovery, and web
/// takes the payload in.
const MARGIN: Duration = Duration::from_secs(2);

/// `2s`, or `1.5s`.
fn seconds(d: Duration) -> String {
    if d.subsec_millis() == 0 {
        format!("{}s", d.as_secs())
    } else {
        format!("{:.1}s", d.as_secs_f64())
    }
}

/// The default bound of `--wait`: web's e2e tests give `loadScenario` 60 s.
const DEFAULT_WAIT: &str = "50s";

/// The bound of the wait: `--wait[=<timeout>]`, and the default with photofinish's command
/// line. `None`: no wait.
fn wait_bound(args: &PhotofinishArgs) -> Result<Option<Duration>> {
    if args.no_wait {
        return Ok(None);
    }
    let photofinish_line = args.words.first().is_some_and(|w| w == "run");
    match (&args.wait, photofinish_line) {
        (Some(text), _) => Ok(Some(parse_duration(text).context("--wait")?)),
        (None, true) => Ok(Some(parse_duration(DEFAULT_WAIT)?)),
        (None, false) => Ok(None),
    }
}

/// The entry of the words: `<entry>`, or photofinish's `run <entry> [<api key>]`.
fn entry_of(words: &[String]) -> Result<&str> {
    let rest = match words {
        [first, rest @ ..] if first == "run" && !rest.is_empty() => rest,
        all => all,
    };
    match rest {
        [entry] => Ok(entry),
        // photofinish takes the API key of web after the entry.
        [entry, _key] if words.first().is_some_and(|w| w == "run") => Ok(entry),
        _ => bail!(
            "expected `<entry>` or `run [--url <url>] <entry> [<api key>]`, got {}",
            words.join(" ")
        ),
    }
}

pub async fn run(args: PhotofinishArgs) -> Result<()> {
    let entry = entry_of(&args.words)?.to_string();
    let bound = wait_bound(&args)?;
    let stack = StackDir::open(&args.project.project)?;
    let info = stack.read_info()?;
    let templates =
        crate::templates::of_stack(args.templates.as_deref(), info.templates.as_deref())?;
    let catalog_path = match &args.catalog {
        Some(path) => path.clone(),
        None => info
            .scenario
            .parent()
            .context("the scenario folder of the stack has no parent")?
            .join(CATALOG),
    };
    let catalog = Catalog::load(&catalog_path)?;
    let scenario = info
        .scenario
        .file_name()
        .context("the scenario folder of the stack has no name")?
        .to_string_lossy()
        .into_owned();
    let client = stack.controller()?;
    let state = client.state().await?;
    let subnet = info.subnet.parse().context("the subnet of the stack")?;
    let base = controller::reset_model(
        &info.scenario,
        templates.path(),
        Some(&state.salt),
        Some(subnet),
    )
    .with_context(|| format!("loading the scenario {}", info.scenario.display()))?;
    let plan = catalog.plan(&entry, &scenario, &base, &state.model)?;
    if plan.reset {
        progress(format!(
            "{entry} is a whole fleet of {scenario}: resetting the stack"
        ));
        // The scenario of the stack, also after a reset to another one (a `barbecue test`
        // of another scenario on this stack).
        client
            .reset_with(&scenario, &state.salt, Identities::Fixed)
            .await?;
    }
    if !plan.restore.is_empty() {
        progress(format!(
            "giving {} values of {} their base values",
            plan.restore.len(),
            entry
        ));
    }
    // The action and the restore go in one change. An agent stopped on purpose stays stopped.
    let live = client.state().await?.model;
    let definition = Scenario::load(&info.scenario, templates.path(), Some(&state.salt))
        .with_context(|| format!("loading the scenario {}", info.scenario.display()))?;
    let action = definition
        .action_patches(&plan.action, &live)?
        .with_context(|| format!("the scenario has no action {}", plan.action))?;
    // The agents stopped on purpose before this command: a fleet reset forgets them.
    let stopped = stopped_hosts(&state.model);
    let restore = entry.ends_with("-restore");
    let mut patches = plan.restore.clone();
    if plan.reset && !restore {
        patches.extend(stop_patches(&stopped));
    }
    patches.extend(keep_stopped(action, &stopped, restore));
    let state = client.patches(&patches).await?;
    if let Some(bound) = bound {
        let regions = &catalog.entries[&entry].regions;
        let period = period_of(args.discovery_period.as_deref(), regions)?;
        let waited = wait_for_entry(
            &info,
            &client,
            &entry,
            regions,
            state.generation,
            bound,
            period,
        )
        .await?;
        match waited {
            Some(waited) => progress(format!("web shows {entry} after {}", seconds(waited))),
            None => progress(format!(
                "{entry} has no host with a running agent: nothing to wait for"
            )),
        }
    }
    if args.json {
        return print_json(&json!({
            "entry": entry,
            "scenario": state.scenario,
            "action": plan.action,
            "reset": plan.reset,
            "restored": plan.restore.len(),
            "generation": state.generation,
        }));
    }
    let how = if plan.reset {
        "after a reset".to_string()
    } else {
        format!("{} values restored", plan.restore.len())
    };
    println!(
        "Applied photofinish entry {entry} to {}: {how}, action {}, generation {}.",
        state.scenario, plan.action, state.generation
    );
    Ok(())
}

/// The longest discovery period of the regions: `cluster:<name>` is the cluster discovery,
/// `<host>:<type>` that type, and `<host>:*` every payload of the host. A type that no
/// discovery sends gets the longest period.
fn entry_period(regions: &[String]) -> Duration {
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

/// The discovery period to wait for: `--discovery-period`, or the one of the entry.
fn period_of(given: Option<&str>, regions: &[String]) -> Result<Duration> {
    match given {
        Some(text) => parse_duration(text).context("--discovery-period"),
        None => Ok(entry_period(regions)),
    }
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

/// Waits until the hosts of the regions show the entry, at most `bound`, and returns how long
/// it took, or `None` when no host of the entry has a running agent. See the module docs.
async fn wait_for_entry(
    info: &StackInfo,
    client: &ControllerClient,
    entry: &str,
    regions: &[String],
    generation: u64,
    bound: Duration,
    period: Duration,
) -> Result<Option<Duration>> {
    let start = Instant::now();
    let deadline = start + bound;
    let late =
        |what: String| anyhow::anyhow!("photofinish {entry}: after {}, {what}", seconds(bound));
    let model = client.state().await?.model;
    let wanted = wanted(regions, &model);
    // A paused or stopped agent sends nothing, so web cannot show the entry on its host.
    if wanted.is_empty() {
        return Ok(None);
    }
    // The hosts apply the files of the action.
    let hosts = loop {
        let hosts = client.hosts().await?;
        let behind: Vec<&str> = hosts
            .iter()
            .filter(|h| wanted.contains_key(&h.name))
            .filter(|h| h.synced_generation.is_none_or(|g| g < generation))
            .map(|h| h.name.as_str())
            .collect();
        if behind.is_empty() {
            break hosts;
        }
        if Instant::now() >= deadline {
            return Err(late(format!(
                "{} did not apply generation {generation} of the controller",
                behind.join(", ")
            )));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    if info.collector {
        wait_for_payloads(client, &wanted, deadline, &late).await?;
        return Ok(Some(start.elapsed()));
    }
    // The agents discover every period: one period and the margin after the files, each
    // host has sent what they say.
    let window = period + MARGIN;
    let fresh = Instant::now() + window;
    tokio::time::sleep_until(fresh.min(deadline).into()).await;
    let trento = info.trento().await?;
    let ids: BTreeMap<&str, &str> = hosts
        .iter()
        .map(|h| (h.name.as_str(), h.agent_id.as_str()))
        .collect();
    loop {
        let listed = trento.hosts().await?;
        let mut missing = Vec::new();
        for host in wanted.keys() {
            let id = ids.get(host.as_str()).copied().unwrap_or_default();
            let heartbeat = listed
                .iter()
                .find(|h| h.get("id").and_then(Value::as_str) == Some(id))
                .map(|h| {
                    h.get("heartbeat")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                });
            match heartbeat {
                Some("passing") => {}
                Some(other) => missing.push(format!("{host} ({other})")),
                None => missing.push(format!("{host} (not registered)")),
            }
        }
        if missing.is_empty() && Instant::now() >= fresh {
            return Ok(Some(start.elapsed()));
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

/// The hosts whose agent was stopped on purpose: `agent.stopped`.
fn stopped_hosts(model: &Value) -> BTreeSet<String> {
    model
        .get("hosts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|h| h.pointer("/agent/stopped") == Some(&Value::Bool(true)))
        .filter_map(|h| h.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// Stops the agents of `hosts` on purpose again, after a reset.
fn stop_patches(hosts: &BTreeSet<String>) -> Vec<Patch> {
    hosts
        .iter()
        .flat_map(|host| {
            [
                Patch::Set {
                    path: format!("hosts[name={host}].agent.running"),
                    value: serde_json::json!(false),
                },
                Patch::Set {
                    path: format!("hosts[name={host}].agent.stopped"),
                    value: serde_json::json!(true),
                },
            ]
        })
        .collect()
}

/// The patches of an action, where an agent that was stopped on purpose (`agent.stopped`, by
/// `barbecue agent stop` or `agent-stop-<host>`) stays stopped: web's e2e tests stop
/// heartbeats and then load entries. A restore entry brings its hosts back, so it starts them
/// and drops the mark. A paused host (demo) has no mark: the entry that adds it starts it.
fn keep_stopped(action: Vec<Patch>, stopped: &BTreeSet<String>, restore: bool) -> Vec<Patch> {
    let mut out = Vec::new();
    for patch in action {
        let starts = match &patch {
            Patch::Unset { path } => path
                .strip_prefix("hosts[name=")
                .and_then(|rest| rest.strip_suffix("].agent.running"))
                .filter(|host| stopped.contains(*host))
                .map(str::to_string),
            _ => None,
        };
        match starts {
            Some(_) if !restore => {}
            Some(host) => {
                out.push(patch);
                out.push(Patch::Unset {
                    path: format!("hosts[name={host}].agent.stopped"),
                });
            }
            None => out.push(patch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        args: PhotofinishArgs,
    }

    fn bound(line: &[&str]) -> Option<Duration> {
        let args = Cli::try_parse_from(std::iter::once("photofinish").chain(line.iter().copied()))
            .unwrap()
            .args;
        wait_bound(&args).unwrap()
    }

    /// The command line of photofinish waits by default, a plain entry only with `--wait`.
    #[test]
    fn the_photofinish_command_line_waits_by_default() {
        let fifty = Some(Duration::from_secs(50));
        assert_eq!(bound(&["run", "--url", "http://x", "e"]), fifty);
        assert_eq!(bound(&["--no-wait", "run", "--url", "http://x", "e"]), None);
        assert_eq!(bound(&["e"]), None);
        assert_eq!(bound(&["--wait", "e"]), fifty);
        assert_eq!(bound(&["--wait=5s", "e"]), Some(Duration::from_secs(5)));
    }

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
    fn the_discovery_period_flag_overrides_the_period_of_the_entry() {
        let all = regions(&["a:*"]);
        assert_eq!(period_of(Some("0s"), &all).unwrap(), Duration::ZERO);
        assert_eq!(period_of(None, &all).unwrap(), Duration::from_secs(20));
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
