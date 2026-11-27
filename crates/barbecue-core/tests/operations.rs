// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The operators of agent v3.2.0 against the `hana-scale-up` scenario, offline. Each test
//! replays the calls of one operator in its order (PLAN, COMMIT, VERIFY, ROLLBACK) through the
//! rules, as the controller answers them: the answer and the exit code first, then the
//! effects, then the deferred effects that the call made due. Time is a fake clock.
//!
//! The parsers below copy what the agent does with each answer, with the file and function
//! that they copy.

use barbecue_core::deferred::{self, Pending};
use barbecue_core::model::Scenario;
use barbecue_core::patch::apply;
use barbecue_core::render::Renderer;
use barbecue_core::surface::{Call, World};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Ops {
    scenario: Scenario,
    renderer: Renderer,
    model: Value,
    counters: BTreeMap<String, u64>,
    pending: Pending,
    now: Duration,
}

#[derive(Debug)]
struct Answer {
    out: String,
    code: i32,
}

impl Ops {
    fn new() -> Ops {
        let dir = root().join("scenarios/hana-scale-up");
        let templates = root().join("templates");
        let scenario = Scenario::load(&dir, &templates, None).unwrap();
        let renderer = Renderer::new(&templates, &dir).unwrap();
        let model = scenario.model.clone();
        Ops {
            scenario,
            renderer,
            model,
            counters: BTreeMap::new(),
            pending: Pending::default(),
            now: Duration::ZERO,
        }
    }

    /// Applies a named action of the scenario.
    fn act(mut self, action: &str) -> Ops {
        let patches = self
            .scenario
            .action_patches(action, &self.model)
            .unwrap()
            .unwrap_or_else(|| panic!("no action {action:?}"));
        for p in &patches {
            apply(&mut self.model, p).unwrap();
        }
        self
    }

    fn world(&self) -> World<'_> {
        World {
            rules: &self.scenario.rules,
            renderer: &self.renderer,
            library: &self.scenario.library,
            model: &self.model,
            counters: &self.counters,
        }
    }

    fn host(&self, name: &str) -> Value {
        self.world().host(name).unwrap()
    }

    /// Moves the fake clock and applies the deferred effects that are due.
    fn advance(&mut self, seconds: u64) {
        self.now += Duration::from_secs(seconds);
        let world = World {
            rules: &self.scenario.rules,
            renderer: &self.renderer,
            library: &self.scenario.library,
            model: &self.model,
            counters: &self.counters,
        };
        let applied = deferred::tick(&mut self.pending, &world, self.now);
        assert!(applied.errors.is_empty(), "{:?}", applied.errors);
        if let Some(model) = applied.model {
            self.model = model;
        }
    }

    /// The content of a file of the host, `None` when the host does not have it.
    fn file(&self, host: &str, path: &str) -> Option<String> {
        self.world()
            .files(host)
            .unwrap()
            .into_iter()
            .find(|f| f.path == path)
            .map(|f| String::from_utf8(STANDARD.decode(f.content_b64).unwrap()).unwrap())
    }

    /// Answers a command like the controller: the stdout and the exit code, then the effects
    /// of the rule and the deferred effects that the call made due.
    fn exec(&mut self, host: &str, argv: &[&str]) -> Answer {
        let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
        let world = World {
            rules: &self.scenario.rules,
            renderer: &self.renderer,
            library: &self.scenario.library,
            model: &self.model,
            counters: &self.counters,
        };
        let rule = world
            .find_command(host, &argv, None, None)
            .unwrap()
            .unwrap_or_else(|| panic!("no rule for {argv:?} on {host}"))
            .clone();
        let out = world.command(&rule, host, &argv, None, None).unwrap();
        let code = world.exit_code(&rule, host, &argv, None, None).unwrap();
        let call = Call::Exec {
            argv: &argv,
            user: None,
            stdin: None,
        };
        let applied = deferred::after_call(
            &mut self.pending,
            &world,
            host,
            &rule.id,
            &call,
            &rule.effects,
            self.now,
        )
        .unwrap();
        assert!(applied.errors.is_empty(), "{:?}", applied.errors);
        if let Some(model) = applied.model {
            self.model = model;
        }
        Answer { out, code }
    }
}

/// Agent v3.2.0 `IsHostOnline` (internal/core/cluster/cmdclient.go): `crm_mon -1` exits 0.
fn online(f: &mut Ops, host: &str) -> bool {
    f.exec(host, &["/usr/sbin/crm_mon", "-1"]).code == 0
}

/// Agent v3.2.0 `GetState` (cmdclient.go): `crmadmin -qD`, then `crmadmin -qS <trimmed dc>`.
fn idle(f: &mut Ops, host: &str) -> bool {
    let dc = f.exec(host, &["/usr/sbin/crmadmin", "-qD"]).out;
    let state = f.exec(host, &["/usr/sbin/crmadmin", "-qS", dc.trim()]).out;
    state.trim() == "S_IDLE"
}

fn crm_mon(f: &mut Ops, host: &str) -> String {
    f.exec(host, &["/usr/sbin/crm_mon", "-X", "--inactive"]).out
}

fn cib(f: &mut Ops, host: &str) -> String {
    f.exec(host, &["/usr/sbin/cibadmin", "--query", "--local"])
        .out
}

/// The line of the crm_mon or CIB XML that holds `needle`.
fn line_with<'a>(xml: &'a str, needle: &str) -> &'a str {
    line_with_all(xml, &[needle])
}

/// The line of the crm_mon or CIB XML that holds every needle.
fn line_with_all<'a>(xml: &'a str, needles: &[&str]) -> &'a str {
    xml.lines()
        .find(|l| needles.iter().all(|n| l.contains(n)))
        .unwrap_or_else(|| panic!("no line with {needles:?} in\n{xml}"))
}

/// The pacemaker view of a stopped (`false`) or running node in the CIB status section.
fn assert_node_state(cib: &str, node: &str, running: bool) {
    let line = line_with_all(cib, &["<node_state", &format!(r#"uname="{node}""#)]);
    let expected = if running {
        [
            r#"crmd="online""#,
            r#"in_ccm="true""#,
            r#"join="member""#,
            r#"expected="member""#,
        ]
    } else {
        [
            r#"crmd="offline""#,
            r#"in_ccm="false""#,
            r#"join="down""#,
            r#"expected="down""#,
        ]
    };
    for attr in expected {
        assert!(line.contains(attr), "{attr} in {line}");
    }
}

/// `Key=value` records split by an empty line, the `@systemd` answer format
/// (crates/fakehost/src/dbus.rs).
fn records(out: &str) -> Vec<BTreeMap<String, String>> {
    out.split("\n\n")
        .filter(|r| !r.trim().is_empty())
        .map(|r| {
            r.lines()
                .filter_map(|l| l.split_once('='))
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        })
        .collect()
}

/// Agent v3.2.0 `IsEnabled` (internal/core/systemd/systemd.go): the `UnitFileState` of
/// `Properties.Get` is exactly `enabled`.
fn unit_enabled(f: &mut Ops, host: &str, unit: &str) -> bool {
    let answer = f.exec(host, &["@systemd", "GetAll", unit]);
    assert_eq!(answer.code, 0, "{answer:?}");
    records(&answer.out)[0]
        .get("UnitFileState")
        .map(String::as_str)
        == Some("enabled")
}

/// Agent v3.2.0 `isRebootScheduled` (hostreboot_v1.go), the parts that reach the controller
/// or the files: a job for a shutdown target, an active shutdown timer, the scheduled file.
/// `pgrep` runs for real in the container and finds no shutdown process.
fn reboot_scheduled(f: &mut Ops, host: &str) -> bool {
    let jobs = f.exec(host, &["@systemd", "ListJobs"]);
    assert_eq!(jobs.code, 0, "{jobs:?}");
    let job = records(&jobs.out).iter().any(|j| {
        [
            "reboot.target",
            "shutdown.target",
            "poweroff.target",
            "halt.target",
        ]
        .contains(&j.get("Unit").map_or("", String::as_str))
    });
    let units = f.exec(host, &["@systemd", "ListUnits"]);
    assert_eq!(units.code, 0, "{units:?}");
    let timer = records(&units.out).iter().any(|u| {
        u.get("LoadState").map(String::as_str) == Some("loaded")
            && u.get("ActiveState").map(String::as_str) == Some("active")
            && ["shutdown.timer", "reboot.timer"]
                .contains(&u.get("Name").map_or("", String::as_str))
    });
    job || timer || f.file(host, "/run/systemd/shutdown/scheduled").is_some()
}

const REFRESH_DONE: &str = "got reply (done)";

/// clusterresourcerefresh@v1: PLAN (online, idle), then `crm resource refresh` with the
/// optional resource and node. VERIFY and ROLLBACK do nothing.
#[test]
fn cluster_resource_refresh_answers_every_form() {
    let mut f = Ops::new();
    let before = f.model.clone();
    assert!(online(&mut f, "node01"));
    assert!(idle(&mut f, "node01"));
    for argv in [
        &["/usr/sbin/crm", "resource", "refresh"][..],
        &["/usr/sbin/crm", "resource", "refresh", "rsc_ip_PRD_HDB00"][..],
        &[
            "/usr/sbin/crm",
            "resource",
            "refresh",
            "rsc_ip_PRD_HDB00",
            "node01",
        ][..],
    ] {
        let answer = f.exec("node01", argv);
        assert_eq!(answer.code, 0);
        assert!(answer.out.contains(REFRESH_DONE), "{argv:?}: {answer:?}");
    }
    assert_eq!(f.model, before, "a refresh changes nothing");
}

/// crmclusterstop@v1 on the DC: PLAN (online, idle), COMMIT, VERIFY polls until crm_mon -1
/// fails. The other node sees it offline and takes over as DC.
#[test]
fn crm_cluster_stop_takes_the_host_offline_and_moves_the_dc() {
    let mut f = Ops::new();
    assert!(online(&mut f, "node01"));
    assert!(idle(&mut f, "node01"));
    assert_eq!(
        f.exec("node01", &["/usr/sbin/crm", "cluster", "stop"]).code,
        0
    );
    let verify = f.exec("node01", &["/usr/sbin/crm_mon", "-1"]);
    assert_ne!(verify.code, 0);
    assert!(verify.out.contains("not available"), "{verify:?}");
    // node02 still runs the cluster, sees node01 offline and is the DC now.
    assert!(online(&mut f, "node02"));
    assert_eq!(
        f.exec("node02", &["/usr/sbin/crmadmin", "-qD"]).out.trim(),
        "node02"
    );
    let mon = crm_mon(&mut f, "node02");
    let node01 = line_with(&mon, r#"name="node01" online="#);
    assert!(node01.contains(r#"online="false""#), "{node01}");
    assert!(node01.contains(r#"is_dc="false""#), "{node01}");
    let node02 = line_with(&mon, r#"name="node02" online="#);
    assert!(node02.contains(r#"online="true""#), "{node02}");
    assert!(node02.contains(r#"is_dc="true""#), "{node02}");
    assert!(line_with(&mon, "<current_dc").contains(r#"name="node02""#));
    let cib = cib(&mut f, "node02");
    assert!(line_with(&cib, "<cib ").contains(r#"dc-uuid="2""#));
    assert_node_state(&cib, "node01", false);
    assert_node_state(&cib, "node02", true);
}

/// Stopping a node that is not the DC leaves the DC where it is.
#[test]
fn crm_cluster_stop_of_another_node_keeps_the_dc() {
    let mut f = Ops::new();
    f.exec("node02", &["/usr/sbin/crm", "cluster", "stop"]);
    assert!(!online(&mut f, "node02"));
    assert!(online(&mut f, "node01"));
    assert_eq!(
        f.exec("node01", &["/usr/sbin/crmadmin", "-qD"]).out.trim(),
        "node01"
    );
    let mon = crm_mon(&mut f, "node01");
    assert!(line_with(&mon, r#"name="node01" online="#).contains(r#"is_dc="true""#));
    assert!(line_with(&mon, r#"name="node02" online="#).contains(r#"online="false""#));
}

/// crmclusterstart@v1: PLAN finds the host offline, COMMIT, VERIFY polls crm_mon -1. The
/// start takes one poll, so the first VERIFY answer is still offline.
#[test]
fn crm_cluster_start_comes_online_after_one_poll() {
    let mut f = Ops::new().act("cluster-stop-node02");
    assert!(!online(&mut f, "node02"));
    assert_eq!(
        f.exec("node02", &["/usr/sbin/crm", "cluster", "start"])
            .code,
        0
    );
    assert!(!online(&mut f, "node02"), "the first poll is still offline");
    assert!(online(&mut f, "node02"));
    assert!(f.pending.is_empty());
    let mon = crm_mon(&mut f, "node01");
    let node02 = line_with(&mon, r#"name="node02" online="#);
    assert!(node02.contains(r#"online="true""#), "{node02}");
    assert!(node02.contains(r#"is_dc="false""#), "{node02}");
    assert!(line_with(&mon, "<current_dc").contains(r#"name="node01""#));
    let cib = cib(&mut f, "node01");
    assert_node_state(&cib, "node02", true);
    assert!(line_with(&cib, "<cib ").contains(r#"dc-uuid="1""#));
}

/// The last node of the cluster that starts again becomes the DC.
#[test]
fn the_first_node_to_start_in_a_stopped_cluster_is_the_dc() {
    let mut f = Ops::new();
    f.exec("node02", &["/usr/sbin/crm", "cluster", "stop"]);
    f.exec("node01", &["/usr/sbin/crm", "cluster", "stop"]);
    assert!(!online(&mut f, "node01"));
    f.exec("node02", &["/usr/sbin/crm", "cluster", "start"]);
    online(&mut f, "node02");
    assert!(online(&mut f, "node02"));
    let mon = crm_mon(&mut f, "node02");
    assert!(line_with(&mon, "<current_dc").contains(r#"name="node02""#));
    assert!(line_with(&mon, r#"name="node02" online="#).contains(r#"is_dc="true""#));
    assert!(line_with(&mon, r#"name="node01" online="#).contains(r#"is_dc="false""#));
}

/// pacemakerdisable@v1 and pacemakerenable@v1 (servicedisable_v1.go, serviceenable_v1.go):
/// read UnitFileState, change the unit file, reload systemd, read again. Only the calling
/// host changes.
#[test]
fn pacemaker_disable_and_enable_pass_the_operator_checks() {
    let mut f = Ops::new();
    let unit = "pacemaker.service";
    assert!(unit_enabled(&mut f, "node02", unit));
    let disable = f.exec("node02", &["@systemd", "DisableUnitFiles", unit, "false"]);
    assert_eq!(disable.code, 0);
    assert!(
        records(&disable.out)
            .iter()
            .all(|r| r.get("Type").map(String::as_str) == Some("unlink"))
    );
    assert_eq!(f.exec("node02", &["@systemd", "Reload"]).code, 0);
    assert!(!unit_enabled(&mut f, "node02", unit));
    assert_eq!(
        f.host("node02")["units"][unit]["unit_file_state"],
        "disabled"
    );
    assert!(
        unit_enabled(&mut f, "node01", unit),
        "node01 keeps its unit"
    );

    let enable = f.exec(
        "node02",
        &["@systemd", "EnableUnitFiles", unit, "false", "true"],
    );
    assert_eq!(enable.code, 0);
    assert!(enable.out.contains("Type=symlink"), "{enable:?}");
    assert_eq!(f.exec("node02", &["@systemd", "Reload"]).code, 0);
    assert!(unit_enabled(&mut f, "node02", unit));
}

/// hostreboot@v1: PLAN finds no reboot, COMMIT runs `shutdown -r +1`, VERIFY finds the
/// scheduled file. 10 s later the host goes down: the agent stops and the schedule is gone.
/// 30 s after that it is up again with its agent.
#[test]
fn host_reboot_schedules_then_bounces_the_agent() {
    let mut f = Ops::new();
    assert!(!reboot_scheduled(&mut f, "node02"));
    let commit = f.exec(
        "node02",
        &[
            "shutdown",
            "-r",
            "+1",
            "Host reboot scheduled by automation",
        ],
    );
    assert_eq!(commit.code, 0);
    assert!(reboot_scheduled(&mut f, "node02"));
    let file = f.file("node02", "/run/systemd/shutdown/scheduled").unwrap();
    assert!(file.contains("MODE=reboot\n"), "{file}");
    assert!(
        file.contains("WALL_MESSAGE=Host reboot scheduled by automation\n"),
        "{file}"
    );
    assert!(!reboot_scheduled(&mut f, "node01"), "node01 keeps running");

    f.advance(9);
    assert_ne!(f.host("node02")["agent"]["running"], false);
    f.advance(1);
    assert_eq!(f.host("node02")["agent"]["running"], false);
    assert!(
        f.file("node02", "/run/systemd/shutdown/scheduled")
            .is_none()
    );
    f.advance(29);
    assert_eq!(f.host("node02")["agent"]["running"], false);
    f.advance(1);
    assert_eq!(f.host("node02")["agent"]["running"], true);
    assert!(f.pending.is_empty());
    assert!(!reboot_scheduled(&mut f, "node02"));
}

/// The ROLLBACK of hostreboot@v1, `shutdown -c`, cancels the reboot: the agent never stops.
#[test]
fn a_cancelled_reboot_keeps_the_agent_running() {
    let mut f = Ops::new();
    f.exec(
        "node02",
        &[
            "shutdown",
            "-r",
            "+1",
            "Host reboot scheduled by automation",
        ],
    );
    assert_eq!(f.exec("node02", &["shutdown", "-c"]).code, 0);
    assert!(!reboot_scheduled(&mut f, "node02"));
    for _ in 0..40 {
        f.advance(1);
        assert_ne!(f.host("node02")["agent"]["running"], false);
    }
}
