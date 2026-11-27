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
    /// The wanda URL. Defaults to the host of the web URL on the wanda port of the stack
    /// (port base + 1, 24001 by default).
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
    let wanda_url = match &args.wanda_url {
        Some(url) => url.clone(),
        None => derive_wanda_url(&server_url, info.ports()?.wanda())?,
    };
    let password = info
        .admin_password_file
        .as_deref()
        .map(read_secret)
        .transpose()?
        .flatten()
        .context("no admin password: the stack has no admin password file")?;
    let mut trento = Trento::new(&server_url)?.with_wanda(&wanda_url);
    trento.login(&info.admin_user, &password).await?;

    progress(format!(
        "running {} specs against {server_url}",
        specs.len()
    ));
    let report = Runner::new(&controller, &trento, options).run(specs).await;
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
