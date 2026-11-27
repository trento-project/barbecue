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
use barbecue_core::render::Renderer;
use barbecue_core::surface::{Call, World};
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
