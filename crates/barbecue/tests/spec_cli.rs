// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue test` as a process: exit codes, stdout and the JUnit file.

mod common_spec;

use barbecue::stack::{StackDir, StackInfo, secrets, write_private};
use common_spec::Mock;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const PASSING: &str = "name: Passing\nscenario: hana-scale-up\ngiven:\n  - hosts_registered: { count: 2 }\nthen:\n  - cluster: { name: hana_cluster, health: passing, within: 1s }\n";
const FAILING: &str = "name: Failing\nscenario: hana-scale-up\ngiven:\n  - hosts_registered: { count: 2 }\nthen:\n  - cluster: { name: hana_cluster, health: critical, within: 100ms, every: 20ms }\n";
const BROKEN: &str = "name: Broken\nscenario: hana-scale-up\ngiven:\n  - hosts_registered: { count: 7, within: 100ms, every: 20ms }\n";

/// A folder with `.barbecue/default/` that points at the mock.
fn workdir(mock: &Mock) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let stack = StackDir::new(&dir.path().join(".barbecue"), "default").unwrap();
    let password = stack.path("admin-password");
    write_private(&password, b"secret\n").unwrap();
    write_private(
        &stack.path(secrets::CONTROLLER_TOKEN),
        b"controller-token\n",
    )
    .unwrap();
    stack
        .write_info(&StackInfo {
            project: "default".into(),
            compose_project: "barbecue-default".into(),
            scenario: "scenarios/hana-scale-up".into(),
            controller_url: mock.url.clone(),
            server_url: Some(mock.url.clone()),
            admin_user: "admin".into(),
            admin_password_file: Some(password),
            with_server: true,
            port_base: 24000,
            subnet: "172.31.0.0/24".into(),
            collector: false,
            ca_file: None,
            templates: None,
        })
        .unwrap();
    dir
}

fn barbecue(dir: &Path, mock: &Mock, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_barbecue"))
        .current_dir(dir)
        .arg("test")
        .args(args)
        .args(["--wanda-url", &mock.url, "--setup-timeout", "2"])
        .output()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_codes_follow_the_worst_spec() {
    let mock = Mock::start().await;
    let dir = workdir(&mock);
    for (name, text) in [
        ("pass.yaml", PASSING),
        ("fail.yaml", FAILING),
        ("broken.yaml", BROKEN),
    ] {
        fs::write(dir.path().join(name), text).unwrap();
    }
    let code = |files: &[&str]| barbecue(dir.path(), &mock, files).status.code().unwrap();
    assert_eq!(code(&["pass.yaml"]), 0);
    assert_eq!(code(&["fail.yaml"]), 1);
    assert_eq!(code(&["broken.yaml"]), 2);
    assert_eq!(code(&["pass.yaml", "fail.yaml", "broken.yaml"]), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn json_is_the_only_thing_on_stdout_and_junit_is_written() {
    let mock = Mock::start().await;
    let dir = workdir(&mock);
    fs::create_dir(dir.path().join("specs")).unwrap();
    fs::write(dir.path().join("specs/b-fail.yaml"), FAILING).unwrap();
    fs::write(dir.path().join("specs/a-pass.yaml"), PASSING).unwrap();
    fs::write(dir.path().join("specs/notes.txt"), "not a spec").unwrap();
    let out = barbecue(
        dir.path(),
        &mock,
        &["specs", "--json", "--junit", "out.xml"],
    );
    assert_eq!(out.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is one JSON document: {e}\n{}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    let names: Vec<_> = report["specs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["Passing", "Failing"],
        "a folder runs its specs sorted"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("barbecue:"),
        "progress goes to stderr"
    );
    let xml = fs::read_to_string(dir.path().join("out.xml")).unwrap();
    assert_eq!(xml.matches("<testcase ").count(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn text_has_no_colors_without_a_terminal_and_a_bad_spec_exits_2() {
    let mock = Mock::start().await;
    let dir = workdir(&mock);
    fs::write(dir.path().join("pass.yaml"), PASSING).unwrap();
    let out = barbecue(dir.path(), &mock, &["pass.yaml"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("PASS Passing") && !text.contains('\x1b'),
        "{text}"
    );

    fs::write(
        dir.path().join("typo.yaml"),
        "name: Typo\nscenario: hana-scale-up\ngiven:\n  - host_registered: { count: 1 }\n",
    )
    .unwrap();
    let out = barbecue(dir.path(), &mock, &["typo.yaml"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        out.stdout.is_empty(),
        "nothing on stdout when the spec does not load"
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("typo.yaml")
            && err.contains("given step 1")
            && err.contains("host_registered"),
        "{err}"
    );
}
