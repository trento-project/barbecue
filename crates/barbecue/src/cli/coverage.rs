// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue coverage`: which checks of the catalog gather their facts without errors.
//!
//! For every check and every host of the stack, it runs the agent's own fact gathering
//! inside the host container: `trento-agent facts gather --gatherer <name> --argument <arg>`
//! (agent v3.2.0 `cmd/facts.go`), through `docker compose -p <project> exec`. A gatherer
//! named `name@vN` goes to the agent as written. The agent logs to stdout and exits 1 when
//! the fact has an error, with the error in its last `ERROR` line. When the gatherer returns
//! no fact, the agent exits 0 and logs "No value gathered". That is not a covered fact: it
//! has its own column and counts against the check like an error.
//!
//! Exit codes: 0 when every check has a host with zero gathering errors and zero facts
//! without value, 1 when some check has none, 2 for a setup error (catalog, stack,
//! controller or docker).

use super::{ProjectArg, print_json, progress};
use crate::stack::StackDir;
use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where the trento-checks image keeps the catalog. Its entrypoint copies it from here to
/// /usr/share/trento/checks, the folder that wanda reads.
const IMAGE_CHECKS_DIR: &str = "/virtualroot/usr/share/trento/checks";
/// The text table cuts longer first errors. `--json` has them in full.
const TEXT_ERROR_WIDTH: usize = 120;

#[derive(Args, Debug)]
pub struct CoverageArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// A folder of check files, for example `checks/` of trento-project/checks.
    #[arg(
        long,
        required_unless_present = "checks_image",
        conflicts_with = "checks_image"
    )]
    pub checks: Option<PathBuf>,
    /// A trento-checks image. The catalog comes from its /virtualroot/usr/share/trento/checks.
    #[arg(long)]
    pub checks_image: Option<String>,
    /// Print the matrix as JSON.
    #[arg(long)]
    pub json: bool,
}

/// One check of the catalog. Expectations and values do not matter for gathering.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub id: String,
    pub facts: Vec<Fact>,
    /// The check-level `when` expression, if any.
    pub when: Option<String>,
    /// The environment conditions: target type, cluster type, provider and so on.
    pub metadata: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub name: String,
    /// As written in the check, with or without `@vN`.
    pub gatherer: String,
    pub argument: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Ok,
    /// The fact has a gathering error with this message.
    Error(String),
    /// The agent exited 0 but gathered no fact ("No value gathered").
    NoValue,
}

/// Gathers one fact on one host. An `Err` is a setup error and stops the run.
pub trait Gatherer: Sync {
    fn gather(&self, host: &str, gatherer: &str, argument: Option<&str>) -> Result<Outcome>;
}

#[derive(Debug, Serialize)]
pub struct Row {
    pub check: String,
    pub host: String,
    /// The gatherers of the check, each once, in fact order.
    pub gatherers: Vec<String>,
    pub facts_ok: usize,
    pub facts_with_errors: usize,
    pub facts_no_value: usize,
    /// `<fact name>: <message>` of the first fact with an error.
    pub first_error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub rows: Vec<Row>,
    pub checks: usize,
    /// Checks with zero gathering errors and zero facts without value on at least one host.
    pub covered: usize,
    /// The other checks.
    pub uncovered: Vec<String>,
}

impl Report {
    pub fn exit_code(&self) -> i32 {
        if self.covered == self.checks { 0 } else { 1 }
    }

    pub fn summary(&self) -> String {
        format!(
            "{} of {} checks have a host with zero gathering errors and zero facts without value",
            self.covered, self.checks
        )
    }

    /// A table for people, then the summary line.
    pub fn text(&self) -> String {
        let header = [
            "CHECK",
            "HOST",
            "GATHERERS",
            "OK",
            "ERRORS",
            "NO VALUE",
            "FIRST ERROR",
        ];
        let mut lines: Vec<[String; 7]> = vec![header.map(String::from)];
        for row in &self.rows {
            let mut error = row.first_error.clone().unwrap_or_default();
            if error.chars().count() > TEXT_ERROR_WIDTH {
                error = error.chars().take(TEXT_ERROR_WIDTH - 3).collect::<String>() + "...";
            }
            lines.push([
                row.check.clone(),
                row.host.clone(),
                row.gatherers.join(","),
                row.facts_ok.to_string(),
                row.facts_with_errors.to_string(),
                row.facts_no_value.to_string(),
                error,
            ]);
        }
        let mut widths = [0; 7];
        for line in &lines {
            for (width, cell) in widths.iter_mut().zip(line) {
                *width = (*width).max(cell.chars().count());
            }
        }
        let mut out = String::new();
        for line in &lines {
            let cells: Vec<String> = line
                .iter()
                .zip(widths)
                .map(|(cell, width)| format!("{cell:width$}"))
                .collect();
            out.push_str(cells.join("  ").trim_end());
            out.push('\n');
        }
        out.push_str(&self.summary());
        out.push('\n');
        out
    }
}

#[derive(Deserialize)]
struct RawCheck {
    id: serde_yaml_ng::Value,
    #[serde(default)]
    facts: Vec<RawFact>,
    when: Option<String>,
    #[serde(default)]
    metadata: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct RawFact {
    name: String,
    gatherer: String,
    argument: Option<serde_yaml_ng::Value>,
}

/// A YAML scalar as text: an unquoted `1` and `"1"` are the same argument.
fn scalar(value: serde_yaml_ng::Value) -> Result<String> {
    match value {
        serde_yaml_ng::Value::String(s) => Ok(s),
        serde_yaml_ng::Value::Number(n) => Ok(n.to_string()),
        serde_yaml_ng::Value::Bool(b) => Ok(b.to_string()),
        other => bail!("{other:?} is not a scalar"),
    }
}

/// Reads every `.yaml` and `.yml` file of `dir`, in file name order.
pub fn load_catalog(dir: &Path) -> Result<Vec<Check>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("reading the checks folder {}", dir.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    files.retain(|p| p.is_file() && p.extension().is_some_and(|e| e == "yaml" || e == "yml"));
    files.sort();
    ensure!(!files.is_empty(), "{} has no check files", dir.display());
    files
        .iter()
        .map(|path| {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?;
            parse_check(&text).with_context(|| format!("parsing {}", path.display()))
        })
        .collect()
}

fn parse_check(text: &str) -> Result<Check> {
    let raw: RawCheck = serde_yaml_ng::from_str(text)?;
    Ok(Check {
        id: scalar(raw.id).context("id")?,
        facts: raw
            .facts
            .into_iter()
            .map(|f| {
                Ok(Fact {
                    argument: f.argument.map(scalar).transpose().context("argument")?,
                    name: f.name,
                    gatherer: f.gatherer,
                })
            })
            .collect::<Result<_>>()?,
        when: raw.when,
        metadata: raw.metadata,
    })
}

type FactKey = (String, Option<String>);

/// Gathers each distinct fact once per host, the hosts in parallel, then builds one row per
/// check and host.
pub fn matrix(checks: &[Check], hosts: &[String], gatherer: &dyn Gatherer) -> Result<Report> {
    ensure!(!hosts.is_empty(), "the stack has no hosts");
    let keys: BTreeSet<FactKey> = checks
        .iter()
        .flat_map(|c| &c.facts)
        .map(|f| (f.gatherer.clone(), f.argument.clone()))
        .collect();
    let outcomes: Vec<BTreeMap<FactKey, Outcome>> = std::thread::scope(|scope| {
        let workers: Vec<_> = hosts
            .iter()
            .map(|host| {
                let keys = &keys;
                scope.spawn(move || -> Result<BTreeMap<FactKey, Outcome>> {
                    progress(format!("{host}: gathering {} facts", keys.len()));
                    keys.iter()
                        .map(|key| {
                            let outcome = gatherer
                                .gather(host, &key.0, key.1.as_deref())
                                .with_context(|| format!("{host}: gathering {}", key.0))?;
                            Ok((key.clone(), outcome))
                        })
                        .collect()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| {
                w.join()
                    .unwrap_or_else(|_| bail!("a gathering thread panicked"))
            })
            .collect::<Result<_>>()
    })?;

    let mut rows = Vec::new();
    let mut uncovered = Vec::new();
    for check in checks {
        let mut gatherers: Vec<String> = Vec::new();
        for fact in &check.facts {
            if !gatherers.contains(&fact.gatherer) {
                gatherers.push(fact.gatherer.clone());
            }
        }
        let mut clean_somewhere = false;
        for (host, outcome) in hosts.iter().zip(&outcomes) {
            let mut row = Row {
                check: check.id.clone(),
                host: host.clone(),
                gatherers: gatherers.clone(),
                facts_ok: 0,
                facts_with_errors: 0,
                facts_no_value: 0,
                first_error: None,
            };
            for fact in &check.facts {
                match &outcome[&(fact.gatherer.clone(), fact.argument.clone())] {
                    Outcome::Ok => row.facts_ok += 1,
                    Outcome::Error(message) => {
                        row.facts_with_errors += 1;
                        row.first_error
                            .get_or_insert_with(|| format!("{}: {message}", fact.name));
                    }
                    Outcome::NoValue => row.facts_no_value += 1,
                }
            }
            clean_somewhere |= row.facts_with_errors == 0 && row.facts_no_value == 0;
            rows.push(row);
        }
        if !clean_somewhere {
            uncovered.push(check.id.clone());
        }
    }
    Ok(Report {
        rows,
        checks: checks.len(),
        covered: checks.len() - uncovered.len(),
        uncovered,
    })
}

/// The arguments of `docker` that gather one fact inside a host container.
pub fn gather_argv(
    compose_project: &str,
    host: &str,
    gatherer: &str,
    argument: Option<&str>,
) -> Vec<String> {
    let mut argv: Vec<String> = [
        "compose",
        "-p",
        compose_project,
        "exec",
        "-T",
        host,
        "trento-agent",
        "facts",
        "gather",
        "--gatherer",
        gatherer,
    ]
    .map(String::from)
    .into();
    if let Some(argument) = argument {
        argv.extend(["--argument".to_string(), argument.to_string()]);
    }
    argv
}

/// What the agent logs when a gatherer returns no fact.
const NO_VALUE: &str = "No value gathered";

/// `YYYY-MM-DD hh:mm:ss LEVEL message`: the level and the message of an agent log line.
fn log_line(line: &str) -> Option<(&str, &str)> {
    let mut parts = line.splitn(4, ' ');
    let (date, time) = (parts.next()?, parts.next()?);
    let digits = |s: &str, layout: &str| {
        s.len() == layout.len()
            && s.bytes().zip(layout.bytes()).all(|(c, l)| match l {
                b'9' => c.is_ascii_digit(),
                _ => c == l,
            })
    };
    if !digits(date, "9999-99-99") || !digits(time, "99:99:99") {
        return None;
    }
    Some((parts.next()?, parts.next().unwrap_or_default()))
}

/// The outcome of one `facts gather` run. Output without any agent log line means that
/// docker failed, which is a setup error.
pub fn agent_outcome(exit_code: Option<i32>, stdout: &str, stderr: &str) -> Result<Outcome> {
    let Some(code) = exit_code else {
        bail!("trento-agent facts gather was killed by a signal");
    };
    let lines: Vec<&str> = stdout.lines().collect();
    if code == 0 {
        // Agent v3.2.0 cmd/facts.go: a gatherer that returns no fact exits 0 with this line.
        let empty = lines.iter().any(|l| {
            log_line(l)
                .is_some_and(|(level, message)| level == "INFO" && message.starts_with(NO_VALUE))
        });
        return Ok(if empty { Outcome::NoValue } else { Outcome::Ok });
    }
    if !lines.iter().any(|l| log_line(l).is_some()) {
        bail!(
            "docker compose exec exited {code}: {}",
            stderr.trim().lines().last().unwrap_or("no output")
        );
    }
    let last_error = lines
        .iter()
        .rposition(|l| log_line(l).is_some_and(|(level, _)| level == "ERROR"));
    let Some(start) = last_error else {
        return Ok(Outcome::Error(format!("exit status {code}")));
    };
    let mut message = vec![log_line(lines[start]).map_or("", |(_, m)| m)];
    message.extend(
        lines[start + 1..]
            .iter()
            .take_while(|l| log_line(l).is_none())
            .map(|l| l.trim())
            .filter(|l| !l.is_empty()),
    );
    Ok(Outcome::Error(message.join(" ")))
}

/// Gathers through `docker compose -p <project> exec` on the running stack.
struct ComposeGatherer {
    compose_project: String,
}

impl Gatherer for ComposeGatherer {
    fn gather(&self, host: &str, gatherer: &str, argument: Option<&str>) -> Result<Outcome> {
        let output = Command::new("docker")
            .args(gather_argv(&self.compose_project, host, gatherer, argument))
            .stdin(std::process::Stdio::null())
            .output()
            .context("running docker compose exec (is docker running?)")?;
        agent_outcome(
            output.status.code(),
            &String::from_utf8_lossy(&output.stdout),
            &String::from_utf8_lossy(&output.stderr),
        )
    }
}

/// The `docker cp` source of the catalog in a container of a checks image.
pub fn image_catalog_source(container: &str) -> String {
    format!("{container}:{IMAGE_CHECKS_DIR}/.")
}

/// Copies the catalog out of a checks image into `dest`.
fn catalog_from_image(image: &str, dest: &Path) -> Result<()> {
    let docker = |args: &[&str]| -> Result<String> {
        let output = Command::new("docker")
            .args(args)
            .output()
            .context("running docker (is docker running?)")?;
        ensure!(
            output.status.success(),
            "docker {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    let id = docker(&["create", "--platform", "linux/amd64", image])?;
    let source = image_catalog_source(&id);
    let copied = docker(&["cp", &source, &dest.to_string_lossy()]);
    let removed = docker(&["rm", &id]);
    copied?;
    removed.map(|_| ())
}

pub async fn run(args: CoverageArgs) -> i32 {
    match coverage(args).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("barbecue: {e:#}");
            2
        }
    }
}

/// A new private folder for the catalog of a checks image: a random name that did not
/// exist before, mode 0700. Dropping it removes the folder.
pub fn scratch_dir() -> Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    // tempfile leaves the mode to the umask, often 0755.
    tempfile::Builder::new()
        .prefix("barbecue-checks-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .context("creating a temporary folder")
}

async fn coverage(args: CoverageArgs) -> Result<i32> {
    let mut scratch = None;
    let checks_dir = match (&args.checks, &args.checks_image) {
        (Some(dir), _) => dir.clone(),
        (None, Some(image)) => {
            let dir = scratch.insert(scratch_dir()?);
            catalog_from_image(image, dir.path())?;
            dir.path().to_path_buf()
        }
        (None, None) => bail!("pass --checks <dir> or --checks-image <image>"),
    };
    let checks = load_catalog(&checks_dir)?;
    let stack = StackDir::open(&args.project.project)?;
    let info = stack.read_info()?;
    let hosts: Vec<String> = stack
        .controller()?
        .hosts()
        .await?
        .into_iter()
        .map(|h| h.name)
        .collect();
    progress(format!(
        "{} checks, hosts {}, compose project {}",
        checks.len(),
        hosts.join(" "),
        info.compose_project
    ));
    let gatherer = ComposeGatherer {
        compose_project: info.compose_project,
    };
    let report = tokio::task::spawn_blocking(move || matrix(&checks, &hosts, &gatherer))
        .await
        .context("the gathering task failed")??;
    if args.json {
        print_json(&report)?;
    } else {
        print!("{}", report.text());
    }
    Ok(report.exit_code())
}
