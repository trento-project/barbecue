// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Runs `trento-agent start` and keeps it running.

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const BACKOFF: Duration = Duration::from_secs(2);
const TERM_WAIT: Duration = Duration::from_secs(10);

enum Msg {
    Restart,
    Stop,
}

pub struct Supervisor {
    tx: mpsc::UnboundedSender<Msg>,
    task: JoinHandle<()>,
}

impl Supervisor {
    pub fn spawn(bin: String) -> Supervisor {
        let (tx, rx) = mpsc::unbounded_channel();
        Supervisor {
            tx,
            task: tokio::spawn(supervise(bin, rx)),
        }
    }

    /// Restarts the agent so it reads its files again.
    pub fn restart(&self) {
        let _ = self.tx.send(Msg::Restart);
    }

    /// Stops the agent and waits until it is gone.
    pub async fn stop(self) {
        let _ = self.tx.send(Msg::Stop);
        let _ = self.task.await;
    }
}

async fn supervise(bin: String, mut rx: mpsc::UnboundedReceiver<Msg>) {
    loop {
        // A restart that arrived before this start is moot: the new process reads fresh files.
        while let Ok(Msg::Restart) = rx.try_recv() {}
        let spawned = Command::new(&bin)
            .arg("start")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) => {
                eprintln!("fakehost: cannot start {bin}: {e}");
                if wait_backoff(&mut rx).await {
                    return;
                }
                continue;
            }
        };
        if let Some(out) = child.stdout.take() {
            tokio::spawn(forward(out));
        }
        if let Some(err) = child.stderr.take() {
            tokio::spawn(forward(err));
        }
        tokio::select! {
            status = child.wait() => {
                println!("[fakehost] agent exited ({status:?}), restarting in {}s", BACKOFF.as_secs());
                if wait_backoff(&mut rx).await {
                    return;
                }
            }
            msg = rx.recv() => {
                terminate(&mut child).await;
                if !matches!(msg, Some(Msg::Restart)) {
                    return;
                }
            }
        }
    }
}

/// Sleeps the back-off time. A restart request ends it early. Returns true when told to stop.
async fn wait_backoff(rx: &mut mpsc::UnboundedReceiver<Msg>) -> bool {
    tokio::select! {
        () = tokio::time::sleep(BACKOFF) => false,
        msg = rx.recv() => !matches!(msg, Some(Msg::Restart)),
    }
}

/// SIGTERM, then SIGKILL after 10 s.
async fn terminate(child: &mut Child) {
    if let Some(pid) = child.id().and_then(|p| i32::try_from(p).ok()) {
        let _ = kill(Pid::from_raw(pid), Signal::SIGTERM);
    }
    if tokio::time::timeout(TERM_WAIT, child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
}

/// Copies the lines of one agent stream to stdout with the `[agent]` prefix.
async fn forward(stream: impl AsyncRead + Unpin) {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let text = String::from_utf8_lossy(&line);
                println!("[agent] {}", text.trim_end_matches(['\n', '\r']));
            }
        }
    }
}
