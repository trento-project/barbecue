// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Shim mode: forward one command to the controller and act on the answer.

use crate::ctl::{self, Ctl};
use crate::su;
use barbecue_core::api::{ExecRequest, ExecResponse};
use std::io::{IsTerminal, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

/// The total time one shim call may take, retries included.
const BUDGET: Duration = Duration::from_secs(5);
const STDIN_WAIT: Duration = Duration::from_millis(50);
/// Where the real `rpm` stays. The agent runs `rpm` by name (agent v3.2.0,
/// internal/core/saptune/saptune.go:74), so the shim sits in `/usr/local/bin`, ahead of
/// `/usr/bin` in `PATH`, and the real binary needs no move.
const REAL_RPM: &str = "/usr/bin/rpm";

enum Failure {
    Unreachable(String),
    Other(String),
}

/// Runs the shim called `name` and returns the exit code.
pub fn run(name: &str, args: Vec<String>) -> i32 {
    // Only `rpm` falls back to a real binary, and a rpm query never reads stdin.
    let fallback = name == "rpm";
    let (argv, user) = if name == "su" {
        su::unwrap(&args).map_or_else(
            || (prepend(name, &args), None),
            |(argv, user)| (argv, Some(user)),
        )
    } else {
        (prepend(name, &args), None)
    };
    let stdin = if fallback { None } else { read_stdin() };
    let request = ExecRequest { argv, user, stdin };

    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::Other(e.to_string()))
        .and_then(|rt| rt.block_on(exec(&request)));
    match result {
        Ok(resp) if fallback && resp.rule.is_none() => real_rpm(&args),
        Ok(resp) => {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(resp.stdout.as_bytes());
            let _ = out.flush();
            let mut err = std::io::stderr().lock();
            let _ = err.write_all(resp.stderr.as_bytes());
            let _ = err.flush();
            resp.exit_code
        }
        Err(_) if fallback => real_rpm(&args),
        Err(Failure::Unreachable(msg) | Failure::Other(msg)) => {
            eprintln!("{msg}");
            1
        }
    }
}

fn prepend(name: &str, args: &[String]) -> Vec<String> {
    std::iter::once(name.to_string())
        .chain(args.iter().cloned())
        .collect()
}

/// Reads stdin when it is not a terminal and the data (up to the end) arrives within 50 ms.
fn read_stdin() -> Option<String> {
    let mut stdin = std::io::stdin();
    if stdin.is_terminal() {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdin.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let buf = rx.recv_timeout(STDIN_WAIT).ok()?;
    (!buf.is_empty()).then(|| String::from_utf8_lossy(&buf).into_owned())
}

/// One request, with connect retries, inside a single 5 s budget.
async fn exec(request: &ExecRequest) -> Result<ExecResponse, Failure> {
    let ctl = Ctl::from_env(Duration::from_secs(1))
        .map_err(|e| Failure::Other(format!("barbecue: {e}")))?;
    match tokio::time::timeout(BUDGET, attempt(&ctl, request)).await {
        Ok(result) => result,
        Err(_) => Err(Failure::Unreachable(format!(
            "barbecue: controller unreachable at {} (no answer within {}s)",
            ctl.base,
            BUDGET.as_secs()
        ))),
    }
}

async fn attempt(ctl: &Ctl, request: &ExecRequest) -> Result<ExecResponse, Failure> {
    let url = ctl.host_url("/exec");
    let response = loop {
        match ctl.http.post(&url).json(request).send().await {
            Ok(r) => break r,
            // The budget in `exec` ends the retries.
            Err(e) if e.is_connect() => tokio::time::sleep(Duration::from_millis(250)).await,
            Err(e) => {
                return Err(Failure::Other(format!(
                    "barbecue: controller request failed: {e}"
                )));
            }
        }
    };
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(Failure::Other(format!(
            "barbecue: controller answered {status}: {}",
            body.trim()
        )));
    }
    response
        .json()
        .await
        .map_err(|e| Failure::Other(format!("barbecue: bad controller answer: {e}")))
}

/// Replaces this process with the real `rpm`. Returns only when that fails.
fn real_rpm(args: &[String]) -> i32 {
    let real = ctl::under(&ctl::root(), REAL_RPM);
    let err = Command::new(&real).args(args).exec();
    eprintln!("barbecue: cannot run {}: {err}", real.display());
    127
}
