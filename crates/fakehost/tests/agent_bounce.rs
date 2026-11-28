// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `agent_running: false` in the file list stops the agent and keeps it stopped. `true`
//! starts it again. A host reboot uses this to make web see the heartbeat fail.

mod common;

use common::{Stub, wait_for};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Run {
    child: Child,
    root: tempfile::TempDir,
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(stub: &Stub) -> Run {
    let root = tempfile::tempdir().unwrap();
    let agent = root.path().join("fake-agent.sh");
    std::fs::write(
        &agent,
        format!(
            "#!/bin/sh\necho $$ >> {}/agent.pids\nexec sleep 600\n",
            root.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_fakehost"))
        .arg("run")
        .env("BARBECUE_CONTROLLER", &stub.url)
        .env("BARBECUE_HOST", "node01")
        .env("BARBECUE_ROOT", root.path())
        .env("BARBECUE_AGENT_BIN", &agent)
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    Run { child, root }
}

fn pids(root: &Path) -> Vec<i32> {
    std::fs::read_to_string(root.join("agent.pids"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.parse().unwrap())
        .collect()
}

fn alive(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

#[test]
fn the_agent_stops_while_agent_running_is_false() {
    let stub = Stub::start();
    let run = start(&stub);
    let root = run.root.path();
    wait_for("first start", || pids(root).len() == 1);
    let first = pids(root)[0];
    wait_for("agent running", || alive(first));

    stub.set_agent_running(false);
    wait_for("agent stopped", || !alive(first));
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(pids(root).len(), 1, "the agent started while paused");

    stub.set_agent_running(true);
    wait_for("second start", || pids(root).len() == 2);
}

#[test]
fn a_host_whose_agent_is_not_running_starts_without_it() {
    let stub = Stub::start();
    stub.set_files(1, 1, vec![("/etc/machine-id", "abc\n", 0o644)]);
    stub.set_agent_running(false);
    let run = start(&stub);
    let root = run.root.path();
    wait_for("first sync", || root.join("etc/machine-id").exists());
    std::thread::sleep(Duration::from_secs(1));
    assert!(pids(root).is_empty(), "the agent started while paused");

    stub.set_agent_running(true);
    wait_for("start", || pids(root).len() == 1);
}
