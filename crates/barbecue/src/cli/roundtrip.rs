// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue roundtrip`: compare what the agents of a running stack sent with a fixture
//! folder.
//!
//! Exit code 0: no differences. 1: differences. 2: a setup or infrastructure error (the
//! fixture folder, the stack, or a payload that never arrived).

use super::{ProjectArg, print_json, progress};
use crate::roundtrip::{self, Rules};
use crate::stack::StackDir;
use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Args, Debug)]
pub struct RoundtripArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// The fixture folder: one `<agent_id>_<discovery_type>.json` file per agent and type.
    #[arg(long)]
    pub fixture: PathBuf,
    /// How long to wait for a payload of every host and discovery type, for example 120s
    /// or 2m.
    #[arg(long, default_value = "120s", value_parser = parse_wait)]
    pub wait: Duration,
    /// Compare only these discovery types, for example
    /// `host_discovery,cloud_discovery`. All types by default.
    #[arg(long, value_delimiter = ',')]
    pub types: Vec<String>,
    /// Print the report as one JSON document.
    #[arg(long)]
    pub json: bool,
}

/// `120s`, `2m` or a plain number of seconds.
fn parse_wait(text: &str) -> Result<Duration> {
    let (number, unit) = match text.strip_suffix('s') {
        Some(n) => (n, 1),
        None => match text.strip_suffix('m') {
            Some(n) => (n, 60),
            None => (text, 1),
        },
    };
    let value: u64 = number
        .parse()
        .with_context(|| format!("{text:?} is not a duration like 120s or 2m"))?;
    Ok(Duration::from_secs(value * unit))
}

pub async fn run(args: RoundtripArgs) -> Result<i32> {
    roundtrip::check_types(&args.types)?;
    let fixtures = roundtrip::load_fixtures(&args.fixture)?;
    let stack = StackDir::open(&args.project.project)?;
    // Only the controller of a collector stack receives the payloads: elsewhere they go to
    // web, and the wait could only time out.
    ensure!(
        stack.read_info()?.collector,
        "stack {:?} is not in collector mode, so its controller holds no payloads; start it with `barbecue up --collector`",
        args.project.project
    );
    let controller = stack.controller()?;
    let hosts = controller.hosts().await?;
    let mapping = roundtrip::map_types_to_hosts(&fixtures, &hosts, &args.types)?;
    let wanted = roundtrip::wanted(&mapping);

    progress(format!(
        "waiting for {} payloads of {} hosts",
        wanted.len(),
        mapping
            .iter()
            .map(|(host, _)| host)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    ));
    let deadline = Instant::now() + args.wait;
    let collected = loop {
        let collected = controller.collected().await?;
        let missing = roundtrip::missing(&wanted, &collected);
        if missing.is_empty() {
            break collected;
        }
        if Instant::now() >= deadline {
            let names: Vec<String> = missing
                .iter()
                .map(|(host, kind)| format!("{host} {kind}"))
                .collect();
            bail!(
                "no payload within {}s for: {}",
                args.wait.as_secs(),
                names.join(", ")
            );
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };

    let report = roundtrip::compare_types(
        &Rules::shipped(),
        &fixtures,
        &args.types,
        &hosts,
        &collected,
    )?;
    if args.json {
        print_json(&report)?;
    } else {
        print!("{}", report.text());
    }
    Ok(report.exit_code())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_parse_in_seconds_and_minutes() {
        assert_eq!(parse_wait("120s").unwrap(), Duration::from_secs(120));
        assert_eq!(parse_wait("2m").unwrap(), Duration::from_secs(120));
        assert_eq!(parse_wait("5").unwrap(), Duration::from_secs(5));
        assert!(parse_wait("soon").is_err());
    }
}
