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

#[cfg(not(test))]
const BACKOFF: Duration = Duration::from_secs(2);
#[cfg(test)]
const BACKOFF: Duration = Duration::from_millis(100);
#[cfg(not(test))]
const TERM_WAIT: Duration = Duration::from_secs(10);
#[cfg(test)]
const TERM_WAIT: Duration = Duration::from_secs(1);

enum Msg {
    Restart,
    Stop,
    /// Run the agent (`true`), or stop it and keep it stopped (`false`).
    Run(bool),
}

pub struct Supervisor {
    tx: mpsc::UnboundedSender<Msg>,
    task: JoinHandle<()>,
    launch: Arc<Mutex<Launch>>,
}

impl Supervisor {
    /// Runs `<bin> start`, see [`Supervisor::spawn_with`].
    #[cfg(test)]
    pub fn spawn(bin: String, running: bool) -> Supervisor {
        Supervisor::spawn_with(bin, Launch::default(), running)
    }

    /// Runs `<bin>` with the arguments and the environment of `launch`. With `running`
    /// false, it starts nothing until [`Supervisor::set_running`] says `true`.
    pub fn spawn_with(bin: String, launch: Launch, running: bool) -> Supervisor {
        let (tx, rx) = mpsc::unbounded_channel();
        let launch = Arc::new(Mutex::new(launch));
        Supervisor {
            tx,
            task: tokio::spawn(supervise(bin, launch.clone(), rx, running)),
            launch,
        }
    }

    /// The launch of the next start. It does not restart the agent.
    pub fn set_launch(&self, launch: Launch) {
        *self.launch.lock().unwrap_or_else(|e| e.into_inner()) = launch;
    }

    /// Restarts the agent so it reads its files again. A paused agent stays stopped.
    pub fn restart(&self) {
        let _ = self.tx.send(Msg::Restart);
    }

    /// `false` stops the agent and keeps it stopped, `true` starts it again. Repeating the
    /// current value changes nothing.
    pub fn set_running(&self, running: bool) {
        let _ = self.tx.send(Msg::Run(running));
    }

    /// Stops the agent and waits until it is gone.
    pub async fn stop(self) {
        let _ = self.tx.send(Msg::Stop);
        let _ = self.task.await;
    }
}

async fn supervise(
    bin: String,
    launch: Arc<Mutex<Launch>>,
    mut rx: mpsc::UnboundedReceiver<Msg>,
    mut running: bool,
) {
    loop {
        // A restart that arrived before this start is moot: the new process reads fresh files.
        // A stop is never moot.
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Msg::Stop => return,
                Msg::Run(value) => running = value,
                Msg::Restart => {}
            }
        }
        if !running {
            match rx.recv().await {
                Some(Msg::Run(value)) => running = value,
                Some(Msg::Restart) => {}
                Some(Msg::Stop) | None => return,
            }
            if running {
                println!("[fakehost] agent.running is true, starting the agent");
            }
            continue;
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
                if wait_backoff(&mut rx, &mut running).await {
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
        loop {
            tokio::select! {
                status = child.wait() => {
                    println!("[fakehost] agent exited ({status:?}), restarting in {BACKOFF:?}");
                    if wait_backoff(&mut rx, &mut running).await {
                        return;
                    }
                    break;
                }
                msg = rx.recv() => match msg {
                    Some(Msg::Run(true)) => {}
                    Some(Msg::Run(false)) => {
                        println!("[fakehost] agent.running is false, stopping the agent");
                        terminate(&mut child).await;
                        running = false;
                        break;
                    }
                    Some(Msg::Restart) => {
                        terminate(&mut child).await;
                        break;
                    }
                    Some(Msg::Stop) | None => {
                        terminate(&mut child).await;
                        return;
                    }
                },
            }
        }
    }
}

/// Sleeps the back-off time. Any request ends it early, and `Run` updates `running`.
/// Returns true when told to stop.
async fn wait_backoff(rx: &mut mpsc::UnboundedReceiver<Msg>, running: &mut bool) -> bool {
    tokio::select! {
        () = tokio::time::sleep(BACKOFF) => false,
        msg = rx.recv() => match msg {
            Some(Msg::Run(value)) => {
                *running = value;
                false
            }
            Some(Msg::Restart) => false,
            Some(Msg::Stop) | None => true,
        },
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
    use super::{BACKOFF, Supervisor, forwarded};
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

    /// An agent script that logs one line per start, then sleeps until it is killed.
    fn logging_agent(dir: &std::path::Path) -> String {
        let agent = dir.join("agent.sh");
        std::fs::write(
            &agent,
            format!(
                "#!/bin/sh\necho $$ >> {}/starts\nexec sleep 600\n",
                dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        agent.to_string_lossy().into_owned()
    }

    fn pids(dir: &std::path::Path) -> Vec<i32> {
        std::fs::read_to_string(dir.join("starts"))
            .unwrap_or_default()
            .lines()
            .map(|l| l.parse().unwrap())
            .collect()
    }

    fn alive(pid: i32) -> bool {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
    }

    async fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
        for _ in 0..200 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("timed out waiting for {what}");
    }

    #[tokio::test]
    async fn a_paused_agent_stays_stopped_until_it_runs_again() {
        let dir = tempfile::tempdir().unwrap();
        let sup = Supervisor::spawn(logging_agent(dir.path()), true);
        wait_until("first start", || pids(dir.path()).len() == 1).await;
        let first = pids(dir.path())[0];
        wait_until("agent running", || alive(first)).await;

        sup.set_running(false);
        wait_until("agent stopped", || !alive(first)).await;
        // Neither the back-off, a repeated `false` nor a restart request starts it while it
        // is paused.
        sup.set_running(false);
        sup.restart();
        tokio::time::sleep(BACKOFF).await;
        sup.restart();
        tokio::time::sleep(BACKOFF * 5).await;
        assert_eq!(pids(dir.path()).len(), 1);

        sup.set_running(true);
        wait_until("second start", || pids(dir.path()).len() == 2).await;
        // A repeated `true` leaves the running agent alone.
        let second = pids(dir.path())[1];
        wait_until("agent running again", || alive(second)).await;
        sup.set_running(true);
        tokio::time::sleep(BACKOFF * 3).await;
        assert!(alive(second));
        assert_eq!(pids(dir.path()).len(), 2);
        sup.stop().await;
        assert!(!alive(second));
    }

    #[tokio::test]
    async fn an_agent_that_keeps_exiting_stays_stopped_once_paused() {
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent.sh");
        std::fs::write(
            &agent,
            format!(
                "#!/bin/sh\necho $$ >> {}/starts\nexit 1\n",
                dir.path().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let sup = Supervisor::spawn(agent.to_string_lossy().into_owned(), true);
        wait_until("two starts", || pids(dir.path()).len() >= 2).await;
        // The supervisor spends most of its time in the back-off here.
        sup.set_running(false);
        tokio::time::sleep(BACKOFF * 3).await;
        let starts = pids(dir.path()).len();
        tokio::time::sleep(BACKOFF * 5).await;
        assert_eq!(pids(dir.path()).len(), starts);
        sup.stop().await;
    }

    #[tokio::test]
    async fn a_supervisor_spawned_paused_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let sup = Supervisor::spawn(logging_agent(dir.path()), false);
        tokio::time::sleep(BACKOFF * 5).await;
        assert!(pids(dir.path()).is_empty());
        sup.set_running(true);
        wait_until("start", || pids(dir.path()).len() == 1).await;
        sup.stop().await;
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
        let sup = Supervisor::spawn_with(agent.to_string_lossy().into_owned(), first, true);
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
        let sup = Supervisor::spawn(agent.to_string_lossy().into_owned(), true);
        tokio::time::sleep(Duration::from_millis(500)).await;
        sup.restart();
        tokio::time::sleep(Duration::from_millis(300)).await;
        tokio::time::timeout(Duration::from_secs(15), sup.stop())
            .await
            .expect("stop() never completed");
    }
}
