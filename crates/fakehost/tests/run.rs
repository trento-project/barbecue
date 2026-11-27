// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

mod common;

use common::{Stub, wait_for};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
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
    std::fs::write(
        &agent,
        format!(
            "#!/bin/sh\necho \"started $*\" >> {root}/agent.log\necho hello from agent\nexec sleep 600\n",
            root = root.path().display()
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
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    Run { child, root }
}

fn starts(root: &Path) -> usize {
    std::fs::read_to_string(root.join("agent.log"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

#[test]
fn sync_writes_files_with_mode() {
    let stub = Stub::start();
    stub.set_files(
        1,
        1,
        vec![
            ("/etc/machine-id", "abc\n", 0o644),
            ("/etc/corosync/authkey", "secret", 0o400),
        ],
    );
    let run = start(&stub);
    let root = run.root.path();
    wait_for("agent start", || starts(root) == 1);
    assert_eq!(
        std::fs::read_to_string(root.join("etc/machine-id")).unwrap(),
        "abc\n"
    );
    let key = root.join("etc/corosync/authkey");
    assert_eq!(std::fs::read_to_string(&key).unwrap(), "secret");
    assert_eq!(
        std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
        0o400
    );
    let cfg = root.join("etc/trento/agent.yaml");
    assert!(
        std::fs::read_to_string(&cfg)
            .unwrap()
            .contains("api-key: k")
    );
    assert_eq!(
        std::fs::metadata(&cfg).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::read_to_string(root.join("agent.log")).unwrap(),
        "started start\n"
    );

    // A new generation rewrites the file; the agent keeps running.
    stub.set_files(2, 1, vec![("/etc/machine-id", "def\n", 0o644)]);
    wait_for("rewrite", || {
        std::fs::read_to_string(root.join("etc/machine-id")).unwrap() == "def\n"
    });
    assert_eq!(starts(root), 1);
}

#[test]
fn sync_restarts_agent_on_identity_change() {
    let stub = Stub::start();
    stub.set_files(1, 1, vec![("/etc/machine-id", "abc\n", 0o644)]);
    let run = start(&stub);
    let root = run.root.path();
    wait_for("first start", || starts(root) == 1);
    stub.set_files(2, 2, vec![("/etc/machine-id", "new\n", 0o644)]);
    wait_for("restart", || starts(root) == 2);
    assert_eq!(
        std::fs::read_to_string(root.join("etc/machine-id")).unwrap(),
        "new\n"
    );
}

#[test]
fn run_restarts_agent_that_exits() {
    let stub = Stub::start();
    let root = tempfile::tempdir().unwrap();
    let agent = root.path().join("agent.sh");
    std::fs::write(
        &agent,
        format!("#!/bin/sh\necho x >> {}/agent.log\n", root.path().display()),
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fakehost"))
        .arg("run")
        .env("BARBECUE_CONTROLLER", &stub.url)
        .env("BARBECUE_HOST", "node01")
        .env("BARBECUE_ROOT", root.path())
        .env("BARBECUE_AGENT_BIN", &agent)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    wait_for("two starts", || starts(root.path()) >= 2);
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn soap_socket_forwards() {
    let stub = Stub::start();
    stub.inner.lock().unwrap().sap_instances = vec!["00".into()];
    let run = start(&stub);
    let sock = run.root.path().join("tmp/.sapstream50013");
    wait_for("socket", || sock.exists());
    let body = "<Envelope>ping</Envelope>";
    let resp = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut s = tokio::net::UnixStream::connect(&sock).await.unwrap();
            let req = format!(
                "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Type: text/xml\r\nSOAPAction: \"urn:getprocess\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            s.write_all(req.as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        });
    assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
    assert!(
        resp.to_lowercase().contains("content-type: text/xml"),
        "{resp}"
    );
    assert!(resp.ends_with("<reply>pong</reply>"), "{resp}");
    let log = stub.inner.lock().unwrap().soap_log.clone();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].0, "00");
    assert_eq!(log[0].1, body);
    assert_eq!(log[0].2.as_deref(), Some("\"urn:getprocess\""));
}

#[test]
fn soap_skips_invalid_instance() {
    let stub = Stub::start();
    stub.inner.lock().unwrap().sap_instances =
        vec!["1".into(), "0a".into(), "../x".into(), "00".into()];
    let run = start(&stub);
    let tmp = run.root.path().join("tmp");
    wait_for("valid socket", || tmp.join(".sapstream50013").exists());
    let mut names: Vec<_> = std::fs::read_dir(&tmp)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, [".sapstream50013"]);
    assert!(!run.root.path().join("x13").exists());
}
