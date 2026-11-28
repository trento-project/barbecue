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

/// Sends one SOAP request over the socket and returns the answer and the time it took.
fn soap_request(sock: &Path) -> (String, std::time::Duration) {
    let started = std::time::Instant::now();
    let answer = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let body = "<Envelope>ping</Envelope>";
            let mut s = tokio::net::UnixStream::connect(sock).await.unwrap();
            let req = format!(
                "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            s.write_all(req.as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        });
    (answer, started.elapsed())
}

#[test]
fn a_soap_answer_waits_until_the_files_of_its_generation_are_written() {
    let stub = Stub::start();
    stub.set_files(1, 1, vec![("/etc/before", "1\n", 0o644)]);
    {
        let mut inner = stub.inner.lock().unwrap();
        inner.sap_instances = vec!["00".into()];
        // The call changed the model: its answer comes from generation 2.
        inner.soap_generation = Some(2);
    }
    let run = start(&stub);
    let root = run.root.path().to_path_buf();
    let sock = root.join("tmp/.sapstream50013");
    wait_for("socket and first sync", || {
        sock.exists() && root.join("etc/before").exists()
    });
    let later = stub.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(700));
        later.set_files(2, 1, vec![("/etc/after", "2\n", 0o644)]);
    });
    let (answer, took) = soap_request(&sock);
    assert!(answer.ends_with("<reply>pong</reply>"), "{answer}");
    assert!(
        root.join("etc/after").exists(),
        "the answer came before the files of its generation (after {took:?})"
    );
}

#[test]
fn a_soap_answer_of_a_generation_that_never_comes_waits_two_seconds_at_most() {
    let stub = Stub::start();
    {
        let mut inner = stub.inner.lock().unwrap();
        inner.sap_instances = vec!["00".into()];
        inner.soap_generation = Some(99);
    }
    let run = start(&stub);
    let sock = run.root.path().join("tmp/.sapstream50013");
    wait_for("socket", || sock.exists());
    std::thread::sleep(std::time::Duration::from_millis(300));
    let (answer, took) = soap_request(&sock);
    assert!(answer.ends_with("<reply>pong</reply>"), "{answer}");
    assert!(
        took >= std::time::Duration::from_millis(1500) && took < std::time::Duration::from_secs(4),
        "{took:?}"
    );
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

/// A fake agent that logs its arguments and its `HOST_PROC`.
fn start_logging_env(stub: &Stub) -> Run {
    let root = tempfile::tempdir().unwrap();
    let agent = root.path().join("fake-agent.sh");
    std::fs::write(
        &agent,
        format!(
            "#!/bin/sh\necho \"started $* HOST_PROC=${{HOST_PROC:-unset}}\" >> {root}/agent.log\nexec sleep 600\n",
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
        .env_remove("HOST_PROC")
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    Run { child, root }
}

fn proc_files() -> Vec<(&'static str, &'static str, u32)> {
    vec![
        ("/var/lib/barbecue/proc/cpuinfo", "processor\t: 0\n", 0o644),
        (
            "/var/lib/barbecue/proc/meminfo",
            "MemTotal: 1024 kB\n",
            0o644,
        ),
        (
            "/var/lib/barbecue/proc/stat",
            "cpu0 0 0 0 0 0 0 0\nbtime 1\n",
            0o644,
        ),
        ("/var/lib/barbecue/proc/uptime", "1.00 1.00\n", 0o644),
    ]
}

#[test]
fn the_agent_starts_with_the_forced_id_and_the_fake_proc() {
    use barbecue_core::api::AgentLaunch;
    let stub = Stub::start();
    stub.set_files(1, 1, proc_files());
    stub.set_agent(AgentLaunch {
        force_id: Some("a18a203d-4f2f-4d21-b9a5-e300a9c5eeee".into()),
        host_proc: Some("/var/lib/barbecue/proc".into()),
        prometheus_target: Some("trento.home.com:9100".into()),
        prometheus_exporter_name: Some("node_exporter".into()),
    });
    let run = start_logging_env(&stub);
    let root = run.root.path();
    wait_for("agent start", || starts(root) == 1);
    let proc_dir = root.join("var/lib/barbecue/proc");
    assert_eq!(
        std::fs::read_to_string(root.join("agent.log")).unwrap(),
        format!(
            "started start --force-agent-id a18a203d-4f2f-4d21-b9a5-e300a9c5eeee \
             --prometheus-node-exporter-target trento.home.com:9100 \
             --prometheus-exporter-name node_exporter HOST_PROC={}\n",
            proc_dir.display()
        )
    );

    // A new identity (a reset) brings new launch settings: fakehost reads them again.
    stub.set_agent(AgentLaunch::default());
    stub.set_files(2, 2, vec![]);
    wait_for("restart", || starts(root) == 2);
    let log = std::fs::read_to_string(root.join("agent.log")).unwrap();
    assert_eq!(log.lines().nth(1).unwrap(), "started start HOST_PROC=unset");
}

#[test]
fn set_launch_while_paused_then_set_running_true_starts_once_with_the_new_launch() {
    use barbecue_core::api::AgentLaunch;
    let stub = Stub::start();
    stub.set_files(1, 1, vec![("/etc/machine-id", "abc\n", 0o644)]);
    stub.set_agent(AgentLaunch {
        force_id: Some("old-id".into()),
        ..AgentLaunch::default()
    });
    stub.set_agent_running(false);
    let run = start_logging_env(&stub);
    let root = run.root.path();
    wait_for("the first sync", || root.join("etc/machine-id").exists());
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(starts(root), 0, "the agent started while paused");

    // One model change un-pauses the agent and gives it another identity, as a reset in the
    // middle of a reboot does. A slow host info leaves time for a start with the old launch.
    {
        let mut inner = stub.inner.lock().unwrap();
        inner.info_delay = std::time::Duration::from_millis(500);
        inner.agent = AgentLaunch {
            force_id: Some("new-id".into()),
            ..AgentLaunch::default()
        };
        let files = inner.files.as_mut().unwrap();
        files.generation += 1;
        files.identity_generation += 1;
        files.agent_running = true;
    }
    wait_for("agent start", || starts(root) >= 1);
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert_eq!(
        std::fs::read_to_string(root.join("agent.log")).unwrap(),
        "started start --force-agent-id new-id HOST_PROC=unset\n"
    );
}

#[test]
fn without_the_proc_files_the_agent_keeps_the_real_proc() {
    use barbecue_core::api::AgentLaunch;
    let stub = Stub::start();
    stub.set_agent(AgentLaunch {
        host_proc: Some("/var/lib/barbecue/proc".into()),
        ..AgentLaunch::default()
    });
    let run = start_logging_env(&stub);
    let root = run.root.path();
    wait_for("agent start", || starts(root) == 1);
    // gopsutil fails host.Info() without a stat file, and the agent dereferences the nil
    // result (internal/discovery/host.go getOSVersion), so a folder without it is not used.
    assert_eq!(
        std::fs::read_to_string(root.join("agent.log")).unwrap(),
        "started start HOST_PROC=unset\n"
    );
}

/// Starts `fakehost run` with `BARBECUE_CA_FILE`. The fake agent logs whether the anchor
/// was there when it started.
fn start_with_ca(stub: &Stub, ca_content: &str) -> Run {
    let root = tempfile::tempdir().unwrap();
    let ca = root.path().join("ca.pem");
    std::fs::write(&ca, ca_content).unwrap();
    let anchor = root.path().join("etc/pki/trust/anchors/barbecue-ca.pem");
    let agent = root.path().join("fake-agent.sh");
    std::fs::write(
        &agent,
        format!(
            "#!/bin/sh\nif [ -f {anchor} ]; then echo ca-present >> {root}/agent.log; else echo ca-missing >> {root}/agent.log; fi\nexec sleep 600\n",
            anchor = anchor.display(),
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
        .env("BARBECUE_CA_FILE", &ca)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    Run { child, root }
}

/// Agent 3.2.0 cannot skip certificate checks: the CA of `up --ca-file` must be in the
/// trust store when the agent starts.
#[test]
fn the_ca_is_in_the_trust_anchors_before_the_agent_starts() {
    let stub = Stub::start();
    let pem = "-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIUY2E=\n-----END CERTIFICATE-----\n";
    let run = start_with_ca(&stub, pem);
    wait_for("the agent start", || starts(run.root.path()) == 1);
    assert_eq!(
        std::fs::read_to_string(run.root.path().join("agent.log")).unwrap(),
        "ca-present\n"
    );
}

/// A CA file that holds no certificate stops the host with a message, before the agent runs.
#[test]
fn a_bad_ca_stops_the_host_before_the_agent_runs() {
    let stub = Stub::start();
    let mut run = start_with_ca(&stub, "not a certificate\n");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let status = loop {
        if let Some(status) = run.child.try_wait().unwrap() {
            break status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "fakehost kept running with a bad CA"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let mut stderr = String::new();
    std::io::Read::read_to_string(run.child.stderr.as_mut().unwrap(), &mut stderr).unwrap();
    assert!(!status.success());
    assert!(stderr.contains("ca.pem"), "{stderr}");
    assert_eq!(starts(run.root.path()), 0, "the agent ran");
}

/// fakehost writes the /etc/hosts of the model over the one docker wrote. The lines of the
/// names that compose maps to the docker host (`extra_hosts <name>:host-gateway`) must stay,
/// or the agent resolves a name such as trento.127.0.0.1.sslip.io to 127.0.0.1 again.
#[test]
fn the_names_of_the_docker_host_stay_in_the_hosts_file_of_the_model() {
    let stub = Stub::start();
    stub.set_files(
        1,
        1,
        vec![(
            "/etc/hosts",
            "127.0.0.1\tlocalhost\n172.31.0.11\tnode01\n",
            0o644,
        )],
    );
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("etc")).unwrap();
    std::fs::write(
        root.path().join("etc/hosts"),
        "127.0.0.1\tlocalhost\n172.31.0.11\tnode01\n192.168.65.254\ttrento.example.test\n192.168.65.254\thost.docker.internal\n10.0.0.9\tother.example.test\n",
    )
    .unwrap();
    let agent = root.path().join("fake-agent.sh");
    std::fs::write(&agent, "#!/bin/sh\nexec sleep 600\n").unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_fakehost"))
        .arg("run")
        .env("BARBECUE_CONTROLLER", &stub.url)
        .env("BARBECUE_HOST", "node01")
        .env("BARBECUE_ROOT", root.path())
        .env("BARBECUE_AGENT_BIN", &agent)
        .env(
            "BARBECUE_KEEP_HOSTS",
            "trento.example.test,host.docker.internal",
        )
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    // Killed on drop, also when an assertion fails.
    let run = Run { child, root };
    let hosts = run.root.path().join("etc/hosts");
    let want = "127.0.0.1\tlocalhost\n172.31.0.11\tnode01\n192.168.65.254\ttrento.example.test\n192.168.65.254\thost.docker.internal\n";
    wait_for("the hosts file of the model", || {
        std::fs::read_to_string(&hosts).is_ok_and(|t| t == want)
    });
    // A later model change keeps them too.
    stub.set_files(
        2,
        1,
        vec![(
            "/etc/hosts",
            "127.0.0.1\tlocalhost\n172.31.0.12\tnode02\n",
            0o644,
        )],
    );
    wait_for("the next hosts file of the model", || {
        std::fs::read_to_string(&hosts).is_ok_and(|t| {
            t == "127.0.0.1\tlocalhost\n172.31.0.12\tnode02\n192.168.65.254\ttrento.example.test\n192.168.65.254\thost.docker.internal\n"
        })
    });
}
