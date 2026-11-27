// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Runs `trento-agent start` and keeps it running.

use crate::launch::Launch;
use crate::mask::mask_url_passwords;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const BACKOFF: Duration = Duration::from_secs(2);
#[cfg(not(test))]
const TERM_WAIT: Duration = Duration::from_secs(10);
#[cfg(test)]
const TERM_WAIT: Duration = Duration::from_secs(1);

enum Msg {
    Restart,
    Stop,
}

pub struct Supervisor {
    tx: mpsc::UnboundedSender<Msg>,
    task: JoinHandle<()>,
    launch: Arc<Mutex<Launch>>,
}

impl Supervisor {
    /// Runs `<bin> start`.
    #[cfg(test)]
    pub fn spawn(bin: String) -> Supervisor {
        Supervisor::spawn_with(bin, Launch::default())
    }

    /// Runs `<bin>` with the arguments and the environment of `launch`.
    pub fn spawn_with(bin: String, launch: Launch) -> Supervisor {
        let (tx, rx) = mpsc::unbounded_channel();
        let launch = Arc::new(Mutex::new(launch));
        Supervisor {
            tx,
            task: tokio::spawn(supervise(bin, launch.clone(), rx)),
            launch,
        }
    }

    /// The launch of the next start. It does not restart the agent.
    pub fn set_launch(&self, launch: Launch) {
        *self.launch.lock().unwrap_or_else(|e| e.into_inner()) = launch;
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

async fn supervise(bin: String, launch: Arc<Mutex<Launch>>, mut rx: mpsc::UnboundedReceiver<Msg>) {
    loop {
        // A restart that arrived before this start is moot: the new process reads fresh files.
        // A stop is never moot.
        while let Ok(msg) = rx.try_recv() {
            if matches!(msg, Msg::Stop) {
                return;
            }
        }
        let Launch { args, env } = launch.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let spawned = Command::new(&bin)
            .args(args)
            .envs(env)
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

/// One output line of the agent as it reaches the container log: prefixed, with the
/// passwords of URLs hidden. The agent logs its RabbitMQ URL at start.
fn forwarded(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    let text = text.trim_end_matches(['\n', '\r']);
    format!("[agent] {}", mask_url_passwords(text))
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
                println!("{}", forwarded(&line));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Supervisor, forwarded};
    use crate::launch::Launch;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    #[test]
    fn forwarded_lines_have_no_url_password() {
        assert_eq!(
            forwarded(b"factsEngineService=amqp://trento:s3cret@rabbitmq:5672/vhost\n"),
            "[agent] factsEngineService=amqp://trento:***@rabbitmq:5672/vhost"
        );
        assert_eq!(forwarded(b"plain line\r\n"), "[agent] plain line");
    }

    fn lines(path: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .map(|s| s.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    async fn wait_lines(path: &std::path::Path, n: usize) -> Vec<String> {
        for _ in 0..100 {
            if lines(path).len() >= n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        lines(path)
    }

    #[tokio::test]
    async fn each_start_uses_the_current_launch() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("agent.log");
        let agent = dir.path().join("agent.sh");
        std::fs::write(
            &agent,
            format!(
                "#!/bin/sh\necho \"$* HOST_PROC=${{HOST_PROC:-unset}}\" >> {}\nexec sleep 600\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let first = Launch {
            args: vec!["start".into(), "--force-agent-id".into(), "id-1".into()],
            env: vec![("HOST_PROC".into(), "/p".into())],
        };
        let sup = Supervisor::spawn_with(agent.to_string_lossy().into_owned(), first);
        assert_eq!(
            wait_lines(&log, 1).await,
            ["start --force-agent-id id-1 HOST_PROC=/p"]
        );
        sup.set_launch(Launch::default());
        sup.restart();
        assert_eq!(
            wait_lines(&log, 2).await,
            [
                "start --force-agent-id id-1 HOST_PROC=/p",
                "start HOST_PROC=unset"
            ]
        );
        tokio::time::timeout(Duration::from_secs(15), sup.stop())
            .await
            .expect("stop() never completed");
    }

    #[tokio::test]
    async fn stop_during_restart_completes() {
        // An agent that ignores SIGTERM keeps `terminate` busy, so Stop arrives while it runs.
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent.sh");
        std::fs::write(
            &agent,
            "#!/bin/sh\ntrap '' TERM\nwhile :; do sleep 0.2; done\n",
        )
        .unwrap();
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let sup = Supervisor::spawn(agent.to_string_lossy().into_owned());
        tokio::time::sleep(Duration::from_millis(500)).await;
        sup.restart();
        tokio::time::sleep(Duration::from_millis(300)).await;
        tokio::time::timeout(Duration::from_secs(15), sup.stop())
            .await
            .expect("stop() never completed");
    }
}
