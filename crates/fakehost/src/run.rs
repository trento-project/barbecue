// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `fakehost run`: bring the host up, then keep it in sync with the controller.

use crate::ctl::{self, Ctl};
use crate::supervise::Supervisor;
use crate::{dbus, docker_hosts, launch, metadata, net, shim, soap, sync, trust};
use anyhow::Result;
use barbecue_core::api::HostInfo;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};

pub fn run() -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(main_loop())
}

async fn main_loop() -> Result<()> {
    let ctl = Arc::new(Ctl::from_env(Duration::from_secs(5))?);
    let root = ctl::root();
    let agent_bin =
        std::env::var("BARBECUE_AGENT_BIN").unwrap_or_else(|_| "/usr/bin/trento-agent".into());

    // A server with a private CA: the agent reads the system trust store once, at its start.
    if trust::install_from_env(&root)? {
        println!("[fakehost] trusting the CA of barbecue up --ca-file");
    }
    // Before the first sync replaces docker's /etc/hosts with the one of the model.
    let kept = docker_hosts::capture_from_env(&root)?;
    if kept > 0 {
        println!("[fakehost] keeping {kept} lines of docker's /etc/hosts for the server");
    }
    wait_healthy(&ctl).await;
    let agent_yaml = agent_config(&ctl).await;
    sync::write_file(
        &ctl::under(&root, "/etc/trento/agent.yaml"),
        agent_yaml.as_bytes(),
        0o600,
    )?;
    println!("[fakehost] wrote /etc/trento/agent.yaml");

    let mut info: HostInfo = retry("host info", || host_info(&ctl)).await;
    // The generation of the files on disk, for the SOAP answers that wait for their files.
    let (synced, synced_rx) = tokio::sync::watch::channel(0u64);
    for instance in &info.sap_instances {
        match soap::serve(&root, ctl.clone(), instance, synced_rx.clone()) {
            Ok(()) => println!("[fakehost] SAPControl socket for instance {instance}"),
            Err(e) => eprintln!("fakehost: {e:#}"),
        }
    }

    // `u64::MAX` is never a generation, so the controller answers at once.
    let first = retry("files", || sync::fetch(&ctl, u64::MAX)).await;
    let mut created = BTreeSet::new();
    let _ = sync::write_all(&root, &first.files, &mut created);
    let mut generation = first.generation;
    synced.send_replace(generation);
    let mut identity = first.identity_generation;
    println!(
        "[fakehost] synced {} files (generation {generation})",
        first.files.len()
    );

    // The host must look complete before the agent starts: its first host and cloud
    // discoveries read the interface addresses and the metadata endpoint.
    let mut addresses = net::Reconciler::new(net::DEVICE, info.ip.parse().ok());
    let mut network_error = None;
    net::sync(&ctl, &mut addresses, &mut network_error).await;
    match metadata::start(ctl.clone()).await {
        Ok(()) => println!("[fakehost] cloud metadata on {}:80", metadata::ADDRESS),
        Err(e) => eprintln!("fakehost: no cloud metadata endpoint: {e:#}"),
    }

    // The agent connects to the system bus at its start, so D-Bus comes first. The bus has
    // fixed paths, so it runs only on a real root.
    let mut bus_up_again = None;
    if root == std::path::Path::new("/") {
        let exec: dbus::Exec = Arc::new(|argv| Box::pin(shim::forward(argv)));
        let (result, ups) = dbus::start(exec).await;
        match result {
            Ok(()) => println!("[fakehost] serving {} on the system bus", dbus::BUS_NAME),
            Err(e) => eprintln!("fakehost: D-Bus: {e:#}"),
        }
        bus_up_again = Some(ups);
    }

    // The fake /proc files come with the first sync, so the launch follows it. A host can
    // start with its agent stopped, for example in the middle of a reboot.
    if !first.agent_running {
        println!("[fakehost] agent.running is false, the agent stays stopped");
    }
    let agent = Supervisor::spawn_with(agent_bin, agent_launch(&info, &root), first.agent_running);
    let mut term = signal(SignalKind::terminate())?;
    let mut failures = 0u32;
    loop {
        tokio::select! {
            _ = term.recv() => break,
            _ = tokio::signal::ctrl_c() => break,
            Some(()) = next(&mut bus_up_again) => {
                // The agent connects to the bus once, at its start.
                println!("[fakehost] the system bus is up again, restarting the agent");
                agent.restart();
            }
            result = sync::fetch(&ctl, generation) => match result {
                Ok(files) => {
                    failures = 0;
                    // Any returned generation is current, also a lower one after a controller restart.
                    let _ = sync::write_all(&root, &files.files, &mut created);
                    generation = files.generation;
                    synced.send_replace(generation);
                    net::sync(&ctl, &mut addresses, &mut network_error).await;
                    // The launch settings go first, then the running state: a change that
                    // both runs a paused agent and changes its identity starts it once, with
                    // the new settings. A restart while paused starts nothing.
                    if adopt_identity(files.identity_generation, &mut identity, &mut info, || host_info(&ctl)).await {
                        agent.set_launch(agent_launch(&info, &root));
                        println!("[fakehost] identity changed, restarting the agent");
                        agent.restart();
                    }
                    agent.set_running(files.agent_running);
                }
                Err(e) => {
                    failures += 1;
                    eprintln!("fakehost: files: {e:#}");
                    tokio::select! {
                        () = tokio::time::sleep(backoff(failures)) => {}
                        _ = term.recv() => break,
                        _ = tokio::signal::ctrl_c() => break,
                    }
                }
            },
        }
    }
    agent.stop().await;
    Ok(())
}

/// The next event of an optional receiver. Without a receiver, or after its end, never.
async fn next(events: &mut Option<tokio::sync::mpsc::UnboundedReceiver<()>>) -> Option<()> {
    match events {
        Some(rx) => match rx.recv().await {
            Some(event) => Some(event),
            None => std::future::pending().await,
        },
        None => std::future::pending().await,
    }
}

/// A reset can bring other launch settings, such as another agent ID. When the identity
/// generation of the controller differs from `stored`, this fetches the host info and keeps
/// both on success. It returns whether the agent must restart with the new launch settings.
///
/// The generation is stored only after the fetch works: after a failed fetch the next poll
/// sees the difference again and retries, so the old agent ID cannot stick.
async fn adopt_identity<F, Fut>(
    generation: u64,
    stored: &mut u64,
    info: &mut HostInfo,
    fetch: F,
) -> bool
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<HostInfo>>,
{
    if generation == *stored {
        return false;
    }
    match fetch().await {
        Ok(new) => {
            *info = new;
            *stored = generation;
            true
        }
        Err(e) => {
            eprintln!("fakehost: host info: {e:#} (keeping the last launch settings, retrying)");
            false
        }
    }
}

async fn host_info(ctl: &Ctl) -> Result<HostInfo> {
    let resp = ctl
        .http
        .get(ctl.host_url(""))
        .send()
        .await?
        .error_for_status()?;
    Ok(resp.json().await?)
}

/// The launch of the agent from the host info, with a warning when the fake /proc folder is
/// not complete on disk.
fn agent_launch(info: &HostInfo, root: &std::path::Path) -> launch::Launch {
    let (launch, warning) = launch::launch(&info.agent, root);
    if let Some(warning) = warning {
        eprintln!("fakehost: {warning}");
    }
    launch
}

fn backoff(failures: u32) -> Duration {
    Duration::from_millis(500 * u64::from(failures.min(10)))
}

/// Retries `f` until it works. The controller may be down for a while, so this never gives up.
async fn retry<T, Fut>(what: &str, mut f: impl FnMut() -> Fut) -> T
where
    Fut: Future<Output = Result<T>>,
{
    let mut failures = 0u32;
    loop {
        match f().await {
            Ok(v) => return v,
            Err(e) => {
                failures += 1;
                if failures == 1 || failures.is_multiple_of(10) {
                    eprintln!("fakehost: {what}: {e:#} (retrying)");
                }
                tokio::time::sleep(backoff(failures)).await;
            }
        }
    }
}

async fn wait_healthy(ctl: &Ctl) {
    retry("controller health", || async {
        ctl.http
            .get(format!("{}/healthz", ctl.base))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    })
    .await;
}

/// The controller answers 503 until the scenario has agent settings.
async fn agent_config(ctl: &Ctl) -> String {
    retry("agent config", || async {
        let resp = ctl
            .http
            .get(ctl.host_url("/agent-config"))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.text().await?)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(agent_id: &str) -> HostInfo {
        HostInfo {
            name: "a".into(),
            ip: "10.0.0.1".into(),
            machine_id: "m".into(),
            agent_id: agent_id.into(),
            sap_instances: Vec::new(),
            synced_generation: None,
            agent: Default::default(),
        }
    }

    #[tokio::test]
    async fn a_failed_host_info_fetch_keeps_the_generation_so_the_next_poll_retries() {
        let mut stored = 1;
        let mut current = info("old");
        let changed = adopt_identity(2, &mut stored, &mut current, || async {
            Err(anyhow::anyhow!("controller down"))
        })
        .await;
        assert!(!changed, "no restart without new launch settings");
        assert_eq!(stored, 1, "the generation stays, so the next poll retries");
        assert_eq!(current.agent_id, "old");

        let changed =
            adopt_identity(2, &mut stored, &mut current, || async { Ok(info("new")) }).await;
        assert!(changed);
        assert_eq!((stored, current.agent_id.as_str()), (2, "new"));
        assert!(!adopt_identity(2, &mut stored, &mut current, || async { Ok(info("x")) }).await);
    }
}
