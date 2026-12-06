// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Shim mode: forward one command to the controller and act on the answer.

use crate::ctl::{self, Ctl};
use crate::su;
use barbecue_core::api::{ExecRequest, ExecResponse};
use std::io::{IsTerminal, Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long the shim retries the connect, as long as the controller takes to restart.
const CONNECT_BUDGET: Duration = Duration::from_secs(5);
const RETRY_PAUSE: Duration = Duration::from_millis(250);
/// How long one request may take, from its connect to the end of the answer. A busy
/// controller makes a command slow, as on a real host, not failed.
const ANSWER_WAIT: Duration = Duration::from_secs(30);
const STDIN_WAIT: Duration = Duration::from_millis(50);
/// The stderr of PID 1 is the log of the container. The agent does not log the stderr of a
/// command, so a failed call says why there.
const CONTAINER_LOG: &str = "/proc/1/fd/2";

enum Failure {
    Unreachable(String),
    Other(String),
}

/// Runs the shim called `name` and returns the exit code.
pub fn run(name: &str, args: Vec<String>) -> i32 {
    let started = Instant::now();
    let (argv, user) = if name == "su" {
        su::unwrap(&args).map_or_else(
            || (prepend(name, &args), None),
            |(argv, user)| (argv, Some(user)),
        )
    } else {
        (prepend(name, &args), None)
    };
    let stdin = read_stdin();
    let request = ExecRequest { argv, user, stdin };

    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::Other(e.to_string()))
        .and_then(|rt| rt.block_on(exec(&request)));
    match result {
        Ok(resp) => {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(resp.stdout.as_bytes());
            let _ = out.flush();
            let mut err = std::io::stderr().lock();
            let _ = err.write_all(resp.stderr.as_bytes());
            let _ = err.flush();
            resp.exit_code
        }
        Err(Failure::Unreachable(msg) | Failure::Other(msg)) => {
            eprintln!("{msg}");
            log_failure(&request.argv, started.elapsed(), &msg);
            1
        }
    }
}

/// Writes one line on a failed call to the container log, or to stderr where there is none
/// (outside a container, or without the right to open it).
fn log_failure(argv: &[String], elapsed: Duration, reason: &str) {
    let line = format!(
        "fakehost: shim {} failed after {:.2}s: {}\n",
        argv.join(" "),
        elapsed.as_secs_f64(),
        reason.replace('\n', " ")
    );
    let written = std::fs::OpenOptions::new()
        .append(true)
        .open(ctl::under(&ctl::root(), CONTAINER_LOG))
        .and_then(|mut log| log.write_all(line.as_bytes()));
    if written.is_err() {
        let _ = std::io::stderr().write_all(line.as_bytes());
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

/// Forwards one argv like a shim does, for the D-Bus service. The error is the message.
pub(crate) async fn forward(argv: Vec<String>) -> Result<ExecResponse, String> {
    let request = ExecRequest {
        argv,
        user: None,
        stdin: None,
    };
    exec(&request)
        .await
        .map_err(|(Failure::Unreachable(msg) | Failure::Other(msg))| msg)
}

/// One request: connect retries for 5 s, then up to 30 s for the answer.
async fn exec(request: &ExecRequest) -> Result<ExecResponse, Failure> {
    let ctl = Ctl::from_env(Duration::from_secs(1))
        .map_err(|e| Failure::Other(format!("barbecue: {e}")))?;
    attempt(&ctl, request).await
}

async fn attempt(ctl: &Ctl, request: &ExecRequest) -> Result<ExecResponse, Failure> {
    let url = ctl.host_url("/exec");
    let deadline = tokio::time::Instant::now() + CONNECT_BUDGET;
    let response = loop {
        let sent = ctl
            .http
            .post(&url)
            .json(request)
            .timeout(ANSWER_WAIT)
            .send()
            .await;
        match sent {
            Ok(r) => break r,
            Err(e) if e.is_connect() => {
                let left = deadline.saturating_duration_since(tokio::time::Instant::now());
                if left.is_zero() {
                    return Err(Failure::Unreachable(format!(
                        "barbecue: controller unreachable at {} (no connection within {}s: {:#})",
                        ctl.base,
                        CONNECT_BUDGET.as_secs(),
                        anyhow::Error::new(e)
                    )));
                }
                tokio::time::sleep(RETRY_PAUSE.min(left)).await;
            }
            Err(e) if e.is_timeout() => {
                return Err(Failure::Other(format!(
                    "barbecue: no answer from the controller at {} within {}s",
                    ctl.base,
                    ANSWER_WAIT.as_secs()
                )));
            }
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
