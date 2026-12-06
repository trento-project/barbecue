// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue test`: run Given/When/Then specs against the stack.
//!
//! Progress goes to stderr. The report goes to stdout: text for people, or one JSON
//! document with `--json`. Exit code 0: every spec passed. 1: a `then` failed. 2: a spec is
//! broken (its `given` failed) or the run could not start.
//!
//! On a collector stack (`barbecue up --collector`) there is no Trento server to log in to:
//! the specs need `stack: collector`, and the others are broken.

use super::{ProjectArg, progress};
use crate::spec::model::Spec;
use crate::spec::run::{Options, Runner};
use crate::stack::{StackDir, read_secret};
use crate::trento::Trento;
use anyhow::{Context, Result, bail};
use clap::Args;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Args, Debug)]
pub struct TestArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// Spec files, or folders whose `*.yaml` files run in sorted order.
    #[arg(required = true)]
    pub specs: Vec<PathBuf>,
    /// The Trento web URL. Defaults to the one of the stack.
    #[arg(long)]
    pub server_url: Option<String>,
    /// The wanda URL. For the bundled server of the stack it defaults to the host of the web
    /// URL on the wanda port of the stack (port base + 1, 24001 by default). A server outside
    /// the stack needs it: usually https://<server>/wanda behind its reverse proxy.
    #[arg(long)]
    pub wanda_url: Option<String>,
    /// Print the report as one JSON document and nothing else on stdout.
    #[arg(long)]
    pub json: bool,
    /// Also write a JUnit XML report to this file.
    #[arg(long)]
    pub junit: Option<PathBuf>,
    /// Stop after the first spec that does not pass.
    #[arg(long)]
    pub fail_fast: bool,
    /// Run only the specs whose name or file contains this text.
    #[arg(long)]
    pub filter: Option<String>,
    /// Seconds to wait, per spec, for its hosts to register after the reset.
    #[arg(long, default_value_t = 300)]
    pub setup_timeout: u64,
}

pub async fn run(args: TestArgs) -> Result<i32> {
    let files = collect(&args.specs)?;
    let mut specs = Vec::new();
    for file in &files {
        specs.push((file.display().to_string(), Spec::load(file)?));
    }

    let stack = StackDir::open(&args.project.project)?;
    let info = stack.read_info()?;
    let controller = stack.controller()?;
    let options = Options {
        setup_timeout: Duration::from_secs(args.setup_timeout),
        fail_fast: args.fail_fast,
        filter: args.filter.clone(),
        progress: true,
        ..Options::default()
    };
    if info.collector && args.server_url.is_none() {
        progress(format!(
            "running {} specs on the collector stack {}",
            specs.len(),
            args.project.project
        ));
        let report = Runner::collector(&controller, options).run(specs).await;
        return finish(&args, &report);
    }
    let server_url = args
        .server_url
        .clone()
        .or_else(|| info.server_url.clone())
        .context("the stack has no Trento server: pass --server-url")?;
    let wanda_url = wanda_url(args.wanda_url.as_deref(), &info, args.server_url.as_deref())?;
    let password = info
        .admin_password_file
        .as_deref()
        .map(read_secret)
        .transpose()?
        .flatten()
        .context("no admin password: the stack has no admin password file")?;
    let mut trento = Trento::with_ca(&server_url, info.ca_file.as_deref())?.with_wanda(&wanda_url);
    trento.login(&info.admin_user, &password).await?;

    progress(format!(
        "running {} specs against {server_url}",
        specs.len()
    ));
    // Each reset gives the hosts new identities, and Trento keeps every one of them.
    let report = track_agents(
        &stack,
        &controller,
        Duration::from_secs(1),
        Runner::new(&controller, &trento, options).run(specs),
    )
    .await;
    finish(&args, &report)
}

/// Writes the reports and gives the exit code.
fn finish(args: &TestArgs, report: &crate::spec::report::Report) -> Result<i32> {
    if let Some(path) = &args.junit {
        std::fs::write(path, report.junit())
            .with_context(|| format!("writing {}", path.display()))?;
    }
    if args.json {
        super::print_json(report)?;
    } else {
        let color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
        print!("{}", report.text(color));
    }
    Ok(report.exit_code())
}

/// Files stay as given. A folder gives its `*.yaml` files, sorted by name.
fn collect(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            let mut found: Vec<PathBuf> = std::fs::read_dir(path)
                .with_context(|| format!("reading {}", path.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file() && is_yaml(p))
                .collect();
            found.sort();
            if found.is_empty() {
                bail!("no *.yaml specs in {}", path.display());
            }
            files.extend(found);
        } else {
            files.push(path.clone());
        }
    }
    Ok(files)
}

fn is_yaml(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "yaml")
}

/// `--wanda-url`, or for the bundled server of the stack, the wanda port of its layout.
fn wanda_url(
    given: Option<&str>,
    info: &crate::stack::StackInfo,
    server_url: Option<&str>,
) -> Result<String> {
    if let Some(url) = given {
        return Ok(url.trim_end_matches('/').to_string());
    }
    match (&info.server_url, server_url) {
        (Some(bundled), None) if info.with_server => {
            derive_wanda_url(bundled, info.ports()?.wanda())
        }
        _ => bail!(
            "pass --wanda-url for a Trento server outside the stack: https://<server>/wanda behind the reverse proxy of an RPM, container or Kubernetes install, or http://localhost:4001 for a local development server"
        ),
    }
}

/// Runs `work` and meanwhile records the agent IDs of the controller in the ledger.
async fn track_agents<F: std::future::Future>(
    stack: &StackDir,
    controller: &crate::stack::ControllerClient,
    every: Duration,
    work: F,
) -> F::Output {
    let record = || async {
        if let Ok(hosts) = controller.hosts().await
            && let Err(e) = crate::stack::registered::remember(
                stack,
                hosts.into_iter().map(|h| (h.agent_id, h.name)),
            )
        {
            progress(format!("could not record the agent IDs: {e:#}"));
        }
    };
    let done = tokio::sync::Notify::new();
    let recorder = async {
        loop {
            tokio::select! {
                () = done.notified() => break,
                () = tokio::time::sleep(every) => record().await,
            }
        }
    };
    let run = async {
        let output = work.await;
        done.notify_one();
        output
    };
    let (output, ()) = tokio::join!(run, recorder);
    record().await;
    output
}

fn derive_wanda_url(server_url: &str, wanda_port: u16) -> Result<String> {
    let mut url =
        reqwest::Url::parse(server_url).with_context(|| format!("{server_url:?} is not a URL"))?;
    url.set_port(Some(wanda_port))
        .map_err(|()| anyhow::anyhow!("cannot set the wanda port on {server_url}"))?;
    Ok(url.as_str().trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stack::StackInfo;
    use crate::stack::compose::{DEFAULT_SUBNET, Ports};

    fn info(dir: &Path, with_server: bool) -> StackInfo {
        let stack = StackDir::new(dir, "demo").unwrap();
        StackInfo {
            server_url: Some("http://127.0.0.1:31000".into()),
            with_server,
            ..StackInfo::new(
                &stack,
                "scenarios/hana-scale-up".into(),
                "31000".parse::<Ports>().unwrap(),
                DEFAULT_SUBNET.parse().unwrap(),
            )
        }
    }

    /// Only the bundled server has wanda on the port layout of the stack.
    #[test]
    fn the_wanda_url_comes_from_the_port_layout_only_for_the_bundled_server() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = info(tmp.path(), true);
        assert_eq!(
            wanda_url(None, &bundled, None).unwrap(),
            "http://127.0.0.1:31001"
        );
        assert_eq!(
            wanda_url(Some("https://trento.example.com/wanda/"), &bundled, None).unwrap(),
            "https://trento.example.com/wanda"
        );

        let external = info(tmp.path(), false);
        let error = format!("{:#}", wanda_url(None, &external, None).unwrap_err());
        for hint in ["--wanda-url", "/wanda", "4001"] {
            assert!(error.contains(hint), "{hint}: {error}");
        }
        // Another server than the bundled one: no guess either.
        assert!(wanda_url(None, &bundled, Some("https://trento.example.com")).is_err());
        assert_eq!(
            wanda_url(Some("http://localhost:4001"), &external, None).unwrap(),
            "http://localhost:4001"
        );
    }

    /// Every reset of a spec gives the hosts new identities. The ledger keeps all of them,
    /// so that `down --deregister` removes them from Trento.
    #[tokio::test]
    async fn the_identities_of_a_run_go_into_the_ledger() {
        use axum::Json;
        use axum::routing::get;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let router = axum::Router::new().route(
            "/v1/hosts",
            get(move || {
                let n = seen.fetch_add(1, Ordering::SeqCst);
                let id = if n < 2 { "first" } else { "second" };
                async move {
                    Json(serde_json::json!([{
                        "name": "node01", "ip": "172.31.0.11", "machine_id": "m",
                        "agent_id": id, "sap_instances": []
                    }]))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let tmp = tempfile::tempdir().unwrap();
        let stack = StackDir::new(tmp.path(), "demo").unwrap();
        let controller = crate::stack::ControllerClient::new(&base, None).unwrap();
        let answer = track_agents(
            &stack,
            &controller,
            Duration::from_millis(20),
            tokio::time::sleep(Duration::from_millis(200)),
        )
        .await;
        assert_eq!(answer, ());
        let ledger = crate::stack::registered::known(&stack).unwrap();
        assert_eq!(
            ledger.keys().collect::<Vec<_>>(),
            ["first", "second"],
            "after {} calls",
            calls.load(Ordering::SeqCst)
        );
    }

    #[test]
    fn wanda_url_keeps_the_host_and_changes_the_port() {
        assert_eq!(
            derive_wanda_url("http://localhost:24000", 24001).unwrap(),
            "http://localhost:24001"
        );
        assert_eq!(
            derive_wanda_url("https://trento.example.com", 24001).unwrap(),
            "https://trento.example.com:24001"
        );
        // A second stack on port base 25000 has wanda on 25001.
        assert_eq!(
            derive_wanda_url("http://127.0.0.1:25000", 25001).unwrap(),
            "http://127.0.0.1:25001"
        );
    }
}
