// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

mod common;

use common::Stub;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn shim(name: &str, url: &str, args: &[&str], stdin: Option<&str>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fakehost"));
    cmd.arg0(name)
        .args(args)
        .env("BARBECUE_CONTROLLER", url)
        .env("BARBECUE_HOST", "node01")
        .env_remove("BARBECUE_TOKEN")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    if let Some(s) = stdin {
        pipe.write_all(s.as_bytes()).unwrap();
    }
    drop(pipe);
    child.wait_with_output().unwrap()
}

#[test]
fn shim_forwards_argv_and_exit_code() {
    let stub = Stub::start();
    stub.reply("crm_mon", "<crm/>\n", 3);
    let out = shim("crm_mon", &stub.url, &["-X", "--one"], Some("in"));
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "<crm/>\n");
    let log = stub.exec_log();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].argv, ["crm_mon", "-X", "--one"]);
    assert_eq!(log[0].stdin.as_deref(), Some("in"));
    assert_eq!(log[0].user, None);
}

#[test]
fn shim_uses_basename_of_absolute_argv0() {
    let stub = Stub::start();
    stub.reply("cibadmin", "x", 0);
    let out = shim("/usr/sbin/cibadmin", &stub.url, &["-Q"], None);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stub.exec_log()[0].argv, ["cibadmin", "-Q"]);
}

#[test]
fn shim_no_rule_exit_127() {
    let stub = Stub::start();
    let out = shim("saptune", &stub.url, &["status"], None);
    assert_eq!(out.status.code(), Some(127));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "barbecue: no rule for saptune status"
    );
}

/// The shim retries the connect for 5 s, as long as a controller takes to restart, and no
/// longer: the 30 s answer wait does not apply before a connection.
#[test]
fn refused_connection_still_fails_after_5s() {
    let started = Instant::now();
    let out = shim("crm_mon", "http://127.0.0.1:1", &["-X"], None);
    let took = started.elapsed();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        took >= Duration::from_millis(4500),
        "gave up after {took:?}"
    );
    assert!(took < Duration::from_secs(7), "took {took:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("barbecue: controller unreachable at http://127.0.0.1:1")
    );
}

/// A busy controller makes a command slow, as on a real host, not failed.
#[test]
fn slow_answer_within_30s_succeeds() {
    let stub = Stub::start();
    stub.reply("crm_mon", "<crm/>\n", 0);
    stub.inner.lock().unwrap().exec_delay = Duration::from_secs(6);
    let started = Instant::now();
    let out = shim("crm_mon", &stub.url, &["-X"], None);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "<crm/>\n");
    assert!(started.elapsed() >= Duration::from_secs(6));
}

/// A shim under `root` (BARBECUE_ROOT), so its container log is `root/proc/1/fd/2`.
fn shim_under(root: &Path, name: &str, url: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fakehost"))
        .arg0(name)
        .args(args)
        .env("BARBECUE_CONTROLLER", url)
        .env("BARBECUE_HOST", "node01")
        .env("BARBECUE_ROOT", root)
        .env_remove("BARBECUE_TOKEN")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// The agent does not log the stderr of a command. The reason goes to the stderr of PID 1,
/// which is the log of the container.
#[test]
fn failure_reason_reaches_the_container_log() {
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("proc/1/fd/2");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "earlier line\n").unwrap();
    let out = shim_under(root.path(), "crm_mon", "http://127.0.0.1:1", &["-X"]);
    assert_eq!(out.status.code(), Some(1));

    let text = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text:?}");
    assert_eq!(lines[0], "earlier line");
    let rest = lines[1]
        .strip_prefix("fakehost: shim crm_mon -X failed after ")
        .unwrap_or_else(|| panic!("{:?}", lines[1]));
    let (seconds, reason) = rest.split_once("s: ").unwrap();
    let seconds: f64 = seconds.parse().unwrap();
    assert!(seconds >= 4.5, "{seconds}");
    assert!(
        reason.starts_with("barbecue: controller unreachable at http://127.0.0.1:1"),
        "{reason}"
    );
    assert!(reason.contains("Connection refused"), "{reason}");
}

/// Without a container log (outside a container), the line goes to the shim's stderr.
#[test]
fn failure_reason_falls_back_to_the_shim_stderr() {
    let root = tempfile::tempdir().unwrap();
    let out = shim_under(
        root.path(),
        "crm_mon",
        "https://controller.example",
        &["-X"],
    );
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let line = stderr
        .lines()
        .find(|l| l.starts_with("fakehost: shim crm_mon -X failed after "))
        .unwrap_or_else(|| panic!("{stderr:?}"));
    assert!(
        line.contains("s: barbecue: https is not supported"),
        "{line}"
    );
}

#[test]
fn shim_sends_bearer_token() {
    let stub = Stub::start();
    stub.reply("crm_mon", "", 0);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fakehost"));
    cmd.arg0("crm_mon")
        .env("BARBECUE_CONTROLLER", &stub.url)
        .env("BARBECUE_HOST", "node01")
        .env("BARBECUE_TOKEN", "s3cret")
        .stdin(Stdio::null());
    assert!(cmd.output().unwrap().status.success());
    assert_eq!(
        stub.inner.lock().unwrap().auth_log,
        [Some("Bearer s3cret".to_string())]
    );
}

#[test]
fn su_lc_unwraps() {
    let stub = Stub::start();
    stub.reply("sappfpar", "ok\n", 0);
    let out = shim(
        "su",
        &stub.url,
        &["-lc", "/usr/sap/HDB/exe/sappfpar 'check pf=/x y'", "hdbadm"],
        None,
    );
    assert_eq!(out.status.code(), Some(0));
    let log = stub.exec_log();
    assert_eq!(log[0].argv, ["sappfpar", "check pf=/x y"]);
    assert_eq!(log[0].user.as_deref(), Some("hdbadm"));
}

#[test]
fn su_dash_c_unwraps() {
    let stub = Stub::start();
    stub.reply("hdbnsutil", "ok\n", 0);
    shim(
        "su",
        &stub.url,
        &["-", "hdbadm", "-c", "hdbnsutil -sr_state"],
        None,
    );
    shim(
        "su",
        &stub.url,
        &["hdbadm", "-c", "hdbnsutil -sr_state"],
        None,
    );
    shim(
        "su",
        &stub.url,
        &["-l", "hdbadm", "-c", "hdbnsutil -sr_state"],
        None,
    );
    for r in stub.exec_log() {
        assert_eq!(r.argv, ["hdbnsutil", "-sr_state"]);
        assert_eq!(r.user.as_deref(), Some("hdbadm"));
    }
    assert_eq!(stub.exec_log().len(), 3);
}

#[test]
fn su_other_forms_forward_as_su() {
    let stub = Stub::start();
    shim("su", &stub.url, &["hdbadm"], None);
    assert_eq!(stub.exec_log()[0].argv, ["su", "hdbadm"]);
    assert_eq!(stub.exec_log()[0].user, None);
}

#[test]
fn rpm_is_a_plain_shim_without_fallback() {
    // The image keeps the real rpm at /usr/lib/barbecue/rpm.real. The shim never runs it.
    let stub = Stub::start();
    let root = tempfile::tempdir().unwrap();
    for real in ["usr/lib/barbecue/rpm.real", "usr/bin/rpm"] {
        let real = root.path().join(real);
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        std::fs::write(&real, "#!/bin/sh\necho real-rpm \"$@\"\n").unwrap();
        std::fs::set_permissions(&real, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }
    let run = |url: &str| {
        Command::new(env!("CARGO_BIN_EXE_fakehost"))
            .arg0("/usr/bin/rpm")
            .args(["-q", "saptune"])
            .env("BARBECUE_CONTROLLER", url)
            .env("BARBECUE_HOST", "node01")
            .env("BARBECUE_ROOT", root.path())
            .env_remove("BARBECUE_TOKEN")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let out = run(&stub.url);
    assert_eq!(out.status.code(), Some(127));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "barbecue: no rule for rpm -q saptune"
    );

    stub.reply("rpm", "saptune-3.1\n", 0);
    let out = run(&stub.url);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "saptune-3.1\n");

    // A controller that is down is an error, like for every other shim.
    let out = run("http://127.0.0.1:1");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
}

#[test]
fn install_shims_puts_rpm_at_usr_bin() {
    let root = tempfile::tempdir().unwrap();
    let st = Command::new(env!("CARGO_BIN_EXE_fakehost"))
        .args(["install-shims", "--dir"])
        .arg(root.path())
        .status()
        .unwrap();
    assert!(st.success());
    let me = std::path::Path::new(env!("CARGO_BIN_EXE_fakehost"));
    assert_eq!(
        std::fs::read_link(root.path().join("usr/bin/rpm"))
            .unwrap()
            .canonicalize()
            .unwrap(),
        me.canonicalize().unwrap()
    );
    assert!(
        std::fs::symlink_metadata(root.path().join("usr/local/bin/rpm")).is_err(),
        "the old shim path must stay empty"
    );
}

/// The sudoers, sysctl and fs_usage gatherers of agent v3.2.0 run these paths.
#[test]
fn install_shims_covers_the_sudo_sysctl_and_df_paths_of_the_gatherers() {
    let root = tempfile::tempdir().unwrap();
    let st = Command::new(env!("CARGO_BIN_EXE_fakehost"))
        .args(["install-shims", "--dir"])
        .arg(root.path())
        .status()
        .unwrap();
    assert!(st.success());
    let me = std::path::Path::new(env!("CARGO_BIN_EXE_fakehost"))
        .canonicalize()
        .unwrap();
    for path in ["usr/bin/sudo", "sbin/sysctl", "usr/bin/df"] {
        let target =
            std::fs::read_link(root.path().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert_eq!(target.canonicalize().unwrap(), me, "{path}");
    }
}

#[test]
fn install_shims_is_idempotent_and_keeps_real_binaries() {
    let root = tempfile::tempdir().unwrap();
    let su = root.path().join("usr/bin/su");
    std::fs::create_dir_all(su.parent().unwrap()).unwrap();
    std::fs::write(&su, "real su").unwrap();
    for _ in 0..2 {
        let st = Command::new(env!("CARGO_BIN_EXE_fakehost"))
            .args(["install-shims", "--dir"])
            .arg(root.path())
            .status()
            .unwrap();
        assert!(st.success());
    }
    let me = std::path::Path::new(env!("CARGO_BIN_EXE_fakehost"));
    assert_eq!(
        std::fs::read_link(&su).unwrap().canonicalize().unwrap(),
        me.canonicalize().unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("usr/libexec/barbecue/su.real")).unwrap(),
        "real su"
    );
    assert_eq!(
        std::fs::read_link(root.path().join("usr/sbin/crm_mon"))
            .unwrap()
            .canonicalize()
            .unwrap(),
        me.canonicalize().unwrap()
    );
    assert!(
        root.path()
            .join("usr/sap/hostctrl/exe/saphostctrl")
            .is_symlink()
    );
}

/// The shim waits 30 s for an answer, then the command fails.
#[test]
fn shim_controller_slow() {
    // A controller that accepts the connection and never answers.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for conn in listener.incoming().flatten() {
            held.push(conn);
        }
    });
    let started = Instant::now();
    let out = shim("crm_mon", &url, &["-X"], None);
    let took = started.elapsed();
    assert_eq!(out.status.code(), Some(1));
    assert!(took >= Duration::from_secs(29), "gave up after {took:?}");
    assert!(took < Duration::from_secs(35), "took {took:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("barbecue: no answer from the controller"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn shim_rejects_https_controller() {
    let out = shim("crm_mon", "https://controller.example:24900", &["-X"], None);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("https is not supported"));
}

/// Agent v3.2.0 `hostreboot_v1.go` runs `shutdown` by name.
#[test]
fn install_shims_puts_shutdown_on_both_paths() {
    let root = tempfile::tempdir().unwrap();
    let st = Command::new(env!("CARGO_BIN_EXE_fakehost"))
        .args(["install-shims", "--dir"])
        .arg(root.path())
        .status()
        .unwrap();
    assert!(st.success());
    let me = std::path::Path::new(env!("CARGO_BIN_EXE_fakehost"))
        .canonicalize()
        .unwrap();
    for path in ["usr/sbin/shutdown", "usr/bin/shutdown"] {
        let target = std::fs::read_link(root.path().join(path)).unwrap();
        assert_eq!(target.canonicalize().unwrap(), me, "{path}");
    }
}
