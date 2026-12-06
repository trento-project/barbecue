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
use barbecue_core::model::{Patch, Scenario};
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
            converted_model: None,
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
            converted_model: None,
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

    /// Whether some rule answers the command.
    fn has_rule(&self, host: &str, argv: &[&str]) -> bool {
        let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
        self.world()
            .find_command(host, &argv, None, None)
            .unwrap()
            .is_some()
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
            converted_model: None,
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

/// Agent v3.2.0 `parseStateOutput` (clustermaintenancechange_v1.go): the last line of the
/// trimmed output, read as a Go bool.
fn parse_state_output(out: &str) -> bool {
    match out.trim().lines().last().unwrap_or("") {
        "1" | "t" | "T" | "true" | "TRUE" | "True" => true,
        "0" | "f" | "F" | "false" | "FALSE" | "False" => false,
        other => panic!("the agent cannot read {other:?} as a bool"),
    }
}

/// Agent v3.2.0 `getMaintenanceState` (clustermaintenancechange_v1.go), resource scope.
fn resource_maintenance(f: &mut Ops, host: &str, resource: &str) -> bool {
    let answer = f.exec(
        host,
        &["crm", "resource", "meta", resource, "show", "maintenance"],
    );
    assert_eq!(answer.code, 0, "{answer:?}");
    if !answer.out.contains("not found") {
        return parse_state_output(&answer.out);
    }
    let answer = f.exec(
        host,
        &["crm", "resource", "meta", resource, "show", "is-managed"],
    );
    assert_eq!(answer.code, 0, "{answer:?}");
    if answer.out.contains("not found") {
        return false;
    }
    !parse_state_output(&answer.out)
}

/// Agent v3.2.0 `getMaintenanceState`, node scope: fails only on "Could not map", else
/// `value=(.*)` must be `true`.
fn node_maintenance(f: &mut Ops, host: &str, node: &str) -> Result<bool, String> {
    let answer = f.exec(
        host,
        &["crm", "node", "attribute", node, "show", "maintenance"],
    );
    if answer.code != 0 && answer.out.contains("Could not map") {
        return Err(answer.out);
    }
    Ok(answer
        .out
        .split_once("value=")
        .is_some_and(|(_, v)| v.lines().next() == Some("true")))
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

/// clustermaintenancechange@v1, resource scope, on a primitive: read the maintenance meta
/// attribute (or else is-managed), set it, read it again. Off refreshes the resource first.
#[test]
fn resource_maintenance_passes_the_operator_checks() {
    let mut f = Ops::new();
    let rsc = "rsc_ip_PRD_HDB00";
    assert!(!resource_maintenance(&mut f, "node01", rsc));
    assert_eq!(f.exec("node01", &["crm", "maintenance", "on", rsc]).code, 0);
    assert!(resource_maintenance(&mut f, "node01", rsc));
    let mon = crm_mon(&mut f, "node02");
    let line = line_with(&mon, &format!(r#"id="{rsc}""#));
    assert!(line.contains(r#"managed="false""#), "{line}");
    assert!(line.contains(r#"maintenance="true""#), "{line}");
    let stonith = line_with(&mon, r#"id="stonith-sbd""#);
    assert!(stonith.contains(r#"managed="true""#), "only {rsc} changes");

    let refresh = f.exec("node02", &["/usr/sbin/crm", "resource", "refresh", rsc]);
    assert!(refresh.out.contains(REFRESH_DONE));
    f.exec("node02", &["crm", "maintenance", "off", rsc]);
    assert!(!resource_maintenance(&mut f, "node02", rsc));
    let mon = crm_mon(&mut f, "node01");
    assert!(line_with(&mon, &format!(r#"id="{rsc}""#)).contains(r#"managed="true""#));
}

/// The web UI offers clones too. A clone and its instances turn unmanaged.
#[test]
fn clone_maintenance_covers_its_instances() {
    let mut f = Ops::new();
    let clone = "msl_SAPHana_PRD_HDB00";
    assert!(!resource_maintenance(&mut f, "node01", clone));
    f.exec("node01", &["crm", "maintenance", "on", clone]);
    assert!(resource_maintenance(&mut f, "node01", clone));
    let mon = crm_mon(&mut f, "node01");
    assert!(line_with(&mon, &format!(r#"id="{clone}""#)).contains(r#"managed="false""#));
    for line in mon
        .lines()
        .filter(|l| l.contains(r#"<resource "#) && l.contains(r#"id="rsc_SAPHana_PRD_HDB00""#))
    {
        assert!(line.contains(r#"managed="false""#), "{line}");
    }
    let topology = line_with(&mon, r#"id="cln_SAPHanaTopology_PRD_HDB00""#);
    assert!(topology.contains(r#"managed="true""#));
    // Ids go into model paths: one with path syntax in it has no rule.
    for id in [
        "rsc_ip_PRD_HDB00].node[id=1",
        "msl_SAPHana_PRD_HDB00].resource[*",
    ] {
        assert!(
            !f.has_rule("node01", &["crm", "maintenance", "on", id]),
            "{id}"
        );
        assert!(!f.has_rule(
            "node01",
            &["crm", "resource", "meta", id, "show", "maintenance"]
        ));
    }
    assert!(!f.has_rule(
        "node01",
        &["crm", "--force", "node", "maintenance", "node02]"]
    ));
    assert!(!f.has_rule(
        "node01",
        &["@systemd", "DisableUnitFiles", "a\"].x", "false"]
    ));
    // An id that the cluster does not have has no rule.
    assert!(!f.has_rule("node01", &["crm", "maintenance", "on", "rsc_nosuch"]));
}

/// The `<resource>` lines of crm_mon with this id: every instance of a cloned primitive.
fn instances<'a>(mon: &'a str, id: &str) -> Vec<&'a str> {
    mon.lines()
        .filter(|l| l.contains("<resource ") && l.contains(&format!(r#"id="{id}""#)))
        .collect()
}

/// Web 3.2.0 offers the maintenance operation on the child rows of a clone or a group too
/// (assets/js/pages/ClusterDetails/Resources.jsx renders the operations column for each child,
/// and clusterOperations.js sends the child's id). Phase 2 needs it: the SAP instance policies
/// ask whether the instance's primitive, a child, is managed. Every instance of the primitive
/// inside the HANA clone turns unmanaged, the clone does not, and the rollback (the same set
/// with the value before) turns it back.
#[test]
fn child_resource_maintenance_passes_the_operator_checks() {
    let mut f = Ops::new();
    let child = "rsc_SAPHana_PRD_HDB00";
    let clone = "msl_SAPHana_PRD_HDB00";
    assert!(!resource_maintenance(&mut f, "node01", child));
    assert_eq!(
        f.exec("node01", &["crm", "maintenance", "on", child]).code,
        0
    );
    assert!(resource_maintenance(&mut f, "node02", child));
    let mon = crm_mon(&mut f, "node02");
    let lines = instances(&mon, child);
    assert_eq!(lines.len(), 2, "{mon}");
    for line in lines {
        assert!(line.contains(r#"managed="false""#), "{line}");
        assert!(line.contains(r#"maintenance="true""#), "{line}");
    }
    assert!(line_with(&mon, &format!(r#"id="{clone}""#)).contains(r#"managed="true""#));
    assert!(!resource_maintenance(&mut f, "node01", clone));

    // ROLLBACK, or the operation that turns it off.
    assert_eq!(
        f.exec("node01", &["crm", "maintenance", "off", child]).code,
        0
    );
    assert!(!resource_maintenance(&mut f, "node01", child));
    for line in instances(&crm_mon(&mut f, "node01"), child) {
        assert!(line.contains(r#"managed="true""#), "{line}");
    }
}

fn element(tag: &str, id: &str, children: Vec<Value>) -> Value {
    serde_json::json!({
        "tag": tag,
        "attrs": {"id": id, "managed": "true", "maintenance": "false"},
        "children": children,
    })
}

/// hana-scale-up plus a group of two primitives and a clone of a group with two instances,
/// as crm_mon shows them.
fn with_groups() -> Ops {
    let member = |id: &str| element("resource", id, vec![]);
    let group = element(
        "group",
        "grp_web",
        vec![member("rsc_web_ip"), member("rsc_web_fs")],
    );
    let instance = || {
        element(
            "group",
            "grp_dlm",
            vec![member("rsc_dlm"), member("rsc_lvm")],
        )
    };
    let clone = element("clone", "cln_grp_dlm", vec![instance(), instance()]);
    let mut f = Ops::new();
    for value in [group, clone] {
        apply(
            &mut f.model,
            &Patch::Append {
                path: "clusters[name=hana_cluster].crm_mon.resources.children".into(),
                value,
            },
        )
        .unwrap();
    }
    f
}

/// Members of a group, members of a cloned group and the cloned group itself.
#[test]
fn group_member_maintenance_passes_the_operator_checks() {
    let mut f = with_groups();
    // A member of a top-level group: only that member changes.
    f.exec("node01", &["crm", "maintenance", "on", "rsc_web_fs"]);
    assert!(resource_maintenance(&mut f, "node01", "rsc_web_fs"));
    assert!(!resource_maintenance(&mut f, "node01", "rsc_web_ip"));
    assert!(!resource_maintenance(&mut f, "node01", "grp_web"));
    // A member of a cloned group: that member in every instance.
    f.exec("node01", &["crm", "maintenance", "on", "rsc_lvm"]);
    let mon = crm_mon(&mut f, "node01");
    assert_eq!(instances(&mon, "rsc_lvm").len(), 2);
    for line in instances(&mon, "rsc_lvm") {
        assert!(line.contains(r#"managed="false""#), "{line}");
    }
    for line in instances(&mon, "rsc_dlm") {
        assert!(line.contains(r#"managed="true""#), "{line}");
    }
    // The cloned group: every instance and its members.
    f.exec("node01", &["crm", "maintenance", "on", "grp_dlm"]);
    assert!(resource_maintenance(&mut f, "node01", "grp_dlm"));
    let mon = crm_mon(&mut f, "node01");
    for line in instances(&mon, "rsc_dlm") {
        assert!(line.contains(r#"managed="false""#), "{line}");
    }
    assert!(line_with(&mon, r#"id="cln_grp_dlm""#).contains(r#"managed="true""#));
    f.exec("node01", &["crm", "maintenance", "off", "rsc_web_fs"]);
    assert!(!resource_maintenance(&mut f, "node01", "rsc_web_fs"));
}

/// clustermaintenancechange@v1, node scope: `crm node attribute` reads the node attribute,
/// `crm --force node maintenance|ready` changes it.
#[test]
fn node_maintenance_passes_the_operator_checks() {
    let mut f = Ops::new();
    assert_eq!(node_maintenance(&mut f, "node01", "node02"), Ok(false));
    assert_eq!(
        f.exec(
            "node01",
            &["crm", "--force", "node", "maintenance", "node02"]
        )
        .code,
        0
    );
    assert_eq!(node_maintenance(&mut f, "node01", "node02"), Ok(true));
    assert_eq!(node_maintenance(&mut f, "node02", "node01"), Ok(false));
    let mon = crm_mon(&mut f, "node01");
    assert!(line_with(&mon, r#"name="node02" online="#).contains(r#"maintenance="true""#));
    assert!(line_with(&mon, r#"name="node01" online="#).contains(r#"maintenance="false""#));

    // Off: the operator refreshes every resource, then sets the node ready.
    assert!(
        f.exec("node01", &["/usr/sbin/crm", "resource", "refresh"])
            .out
            .contains(REFRESH_DONE)
    );
    f.exec("node01", &["crm", "--force", "node", "ready", "node02"]);
    assert_eq!(node_maintenance(&mut f, "node01", "node02"), Ok(false));
    let answer = f.exec(
        "node01",
        &["crm", "node", "attribute", "node02", "show", "maintenance"],
    );
    assert_eq!(answer.out.trim(), "scope=nodes  name=maintenance value=off");

    // A node that the cluster does not know.
    assert!(node_maintenance(&mut f, "node01", "node09").is_err());
}
