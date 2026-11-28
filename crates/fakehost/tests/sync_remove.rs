// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! A file that the controller stops listing goes away, as on a real host where the file
//! belongs to a state that ended (for example a scheduled shutdown).

mod common;

use common::{Stub, wait_for};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};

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
    std::fs::write(&agent, "#!/bin/sh\nexec sleep 600\n").unwrap();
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

#[test]
fn a_file_that_is_no_longer_listed_is_removed() {
    let stub = Stub::start();
    stub.set_files(
        1,
        1,
        vec![
            ("/etc/machine-id", "abc\n", 0o644),
            ("/run/systemd/shutdown/scheduled", "MODE=reboot\n", 0o644),
        ],
    );
    let run = start(&stub);
    let root = run.root.path();
    let scheduled = root.join("run/systemd/shutdown/scheduled");
    wait_for("first sync", || scheduled.exists());
    // A file that the controller never listed is not fakehost's to remove.
    let other = root.join("run/systemd/shutdown/other");
    std::fs::write(&other, "keep").unwrap();

    stub.set_files(2, 1, vec![("/etc/machine-id", "def\n", 0o644)]);
    wait_for("removal", || !scheduled.exists());
    assert_eq!(
        std::fs::read_to_string(root.join("etc/machine-id")).unwrap(),
        "def\n"
    );
    assert!(other.exists());
    assert!(root.join("etc/trento/agent.yaml").exists());

    // Listed again, it comes back.
    stub.set_files(
        3,
        1,
        vec![("/run/systemd/shutdown/scheduled", "MODE=reboot\n", 0o644)],
    );
    wait_for("scheduled again", || scheduled.exists());
    wait_for("machine-id removed", || {
        !root.join("etc/machine-id").exists()
    });
}
