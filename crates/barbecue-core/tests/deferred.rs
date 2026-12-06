// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Deferred effects: a rule effect or a library patch with `after` applies later, after a
//! number of calls answered by a rule, or after a number of seconds. The tests use a call
//! counter and a fake clock (`now`), never a real sleep.

use barbecue_core::deferred::{self, CALLS_EXPIRE_AFTER, MAX_PENDING, Pending};
use barbecue_core::model::{After, Effect, Patch, Scenario};
use barbecue_core::render::Renderer;
use barbecue_core::surface::{Call, World};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;

const SCENARIO: &str = "
name: later
hosts:
  - name: node01
    state: idle
  - name: node02
    state: idle
";

const RULES: &str = r#"
commands:
  - id: start
    command: start
    stdout: "starting\n"
    effects:
      - set: { path: "hosts[name=node01].state", value: starting }
      - use: set-state
        with: { host: "{{ host.name }}", state: running }
        after: { calls: 2, rule: poll }
  - id: poll
    command: poll
    template: state.j2
  - id: reboot
    command: reboot
    stdout: ""
    effects:
      - use: go-down
        with: { host: "{{ host.name }}" }
  - id: stop-later
    command: stop
    stdout: ""
    effects:
      - set: { path: "hosts[name=node01].state", value: stopped }
        after: { seconds: 5 }
"#;

const LIBRARY: &str = r#"
set-state:
  - set: { path: "hosts[name={{ params.host }}].state", value: "{{ params.state }}" }
# The host goes down after 10 s unless the shutdown was cancelled, and is back after 30 s.
go-down:
  - set: { path: "hosts[name={{ params.host }}].down", value: false }
  - set: { path: "hosts[name={{ params.host }}].down", value: "{{ at(model, 'hosts[name=' ~ params.host ~ '].cancelled') is none }}" }
    after: { seconds: 10 }
  - set: { path: "hosts[name={{ params.host }}].down", value: false }
    after: { seconds: 30 }
"#;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

struct Fixture {
    _dir: TempDir,
    scenario: Scenario,
    renderer: Renderer,
    model: Value,
    counters: BTreeMap<String, u64>,
    pending: Pending,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture::with(RULES, LIBRARY).unwrap()
    }

    fn with(rules: &str, library: &str) -> anyhow::Result<Fixture> {
        let dir = TempDir::new().unwrap();
        let scenario_dir = dir.path().join("scenarios/later");
        let templates = dir.path().join("templates");
        write(&scenario_dir.join("scenario.yaml"), SCENARIO);
        write(&templates.join("rules/test.yaml"), rules);
        write(&templates.join("actions/library/test.yaml"), library);
        write(&templates.join("state.j2"), "{{ host.state }}");
        let scenario = Scenario::load(&scenario_dir, &templates, None)?;
        let renderer = Renderer::new(&templates, &scenario_dir)?;
        Ok(Fixture {
            model: scenario.model.clone(),
            _dir: dir,
            scenario,
            renderer,
            counters: BTreeMap::new(),
            pending: Pending::default(),
        })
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

    /// Answers a command like the controller: render, then the effects of the rule and the
    /// pending effects that the call makes due.
    fn exec(&mut self, host: &str, argv: &[&str], now: Duration) -> String {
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
            .unwrap_or_else(|| panic!("no rule for {argv:?}"));
        let out = world.command(rule, host, &argv, None, None).unwrap();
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
            now,
        )
        .unwrap();
        assert!(applied.errors.is_empty(), "{:?}", applied.errors);
        if let Some(model) = applied.model {
            self.model = model;
        }
        out
    }

    /// Like `exec`, and gives what `after_call` gave, failures included.
    fn exec_applied(
        &mut self,
        host: &str,
        argv: &[&str],
        now: Duration,
    ) -> anyhow::Result<deferred::Applied> {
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
            .unwrap_or_else(|| panic!("no rule for {argv:?}"));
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
            now,
        )?;
        if let Some(model) = &applied.model {
            self.model = model.clone();
        }
        Ok(applied)
    }

    /// Like `tick`, and gives what `tick` gave, failures included.
    fn tick_applied(&mut self, now: Duration) -> deferred::Applied {
        let world = World {
            rules: &self.scenario.rules,
            renderer: &self.renderer,
            library: &self.scenario.library,
            model: &self.model,
            converted_model: None,
            counters: &self.counters,
        };
        let applied = deferred::tick(&mut self.pending, &world, now);
        if let Some(model) = &applied.model {
            self.model = model.clone();
        }
        applied
    }

    fn tick(&mut self, now: Duration) {
        let world = World {
            rules: &self.scenario.rules,
            renderer: &self.renderer,
            library: &self.scenario.library,
            model: &self.model,
            converted_model: None,
            counters: &self.counters,
        };
        let applied = deferred::tick(&mut self.pending, &world, now);
        assert!(applied.errors.is_empty(), "{:?}", applied.errors);
        if let Some(model) = applied.model {
            self.model = model;
        }
    }

    fn host(&self, name: &str, key: &str) -> Value {
        self.model["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["name"] == name)
            .unwrap()[key]
            .clone()
    }
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

#[test]
fn an_effect_reads_its_after_condition() {
    let calls: Effect =
        serde_yaml_ng::from_str("{ set: { path: a, value: 1 }, after: { calls: 2, rule: poll } }")
            .unwrap();
    assert_eq!(
        calls.after,
        Some(After::Calls {
            calls: 2,
            rule: "poll".into()
        })
    );
    let seconds: Effect =
        serde_yaml_ng::from_str("{ use: go-down, with: { host: a }, after: { seconds: 20 } }")
            .unwrap();
    assert_eq!(seconds.after, Some(After::Seconds { seconds: 20 }));
    let now: Effect = serde_yaml_ng::from_str("{ unset: { path: a } }").unwrap();
    assert_eq!(now.after, None);
}

#[test]
fn a_bad_after_condition_is_an_error() {
    for (yaml, words) in [
        ("{ calls: 0, rule: poll }", "calls"),
        ("{ seconds: 0 }", "seconds"),
        ("{ calls: 1 }", "rule"),
        ("{ rule: poll }", "calls"),
        ("{ calls: 1, rule: poll, seconds: 3 }", "either"),
        ("{ minutes: 3 }", "minutes"),
    ] {
        let text = format!("{{ set: {{ path: a, value: 1 }}, after: {yaml} }}");
        let error = serde_yaml_ng::from_str::<Effect>(&text)
            .unwrap_err()
            .to_string();
        assert!(error.contains(words), "{yaml}: {error}");
    }
}

#[test]
fn a_deferred_use_applies_after_the_nth_later_call_of_its_rule_on_its_host() {
    let mut f = Fixture::new();
    assert_eq!(f.exec("node01", &["start"], secs(0)), "starting\n");
    assert_eq!(f.host("node01", "state"), "starting");
    assert_eq!(f.pending.len(), 1);
    // A call on another host does not count.
    assert_eq!(f.exec("node02", &["poll"], secs(0)), "idle");
    assert_eq!(f.exec("node01", &["poll"], secs(0)), "starting");
    // The second call answers as before, then the effect applies.
    assert_eq!(f.exec("node01", &["poll"], secs(0)), "starting");
    assert_eq!(f.host("node01", "state"), "running");
    assert_eq!(f.exec("node01", &["poll"], secs(0)), "running");
    assert!(f.pending.is_empty());
}

#[test]
fn deferred_library_patches_apply_after_their_seconds() {
    let mut f = Fixture::new();
    f.exec("node02", &["reboot"], secs(100));
    assert_eq!(f.host("node02", "down"), false);
    assert_eq!(f.pending.len(), 2);
    assert_eq!(f.pending.next_due(), Some(secs(110)));
    f.tick(secs(109));
    assert_eq!(f.host("node02", "down"), false);
    f.tick(secs(110));
    assert_eq!(f.host("node02", "down"), true);
    assert_eq!(f.pending.next_due(), Some(secs(130)));
    f.tick(secs(130));
    assert_eq!(f.host("node02", "down"), false);
    assert!(f.pending.is_empty());
    assert_eq!(f.pending.next_due(), None);
}

#[test]
fn a_deferred_library_patch_reads_the_model_when_it_applies() {
    let mut f = Fixture::new();
    f.exec("node02", &["reboot"], secs(0));
    let cancel = Patch::Set {
        path: "hosts[name=node02].cancelled".into(),
        value: json!(true),
    };
    barbecue_core::patch::apply(&mut f.model, &cancel).unwrap();
    f.tick(secs(10));
    assert_eq!(f.host("node02", "down"), false);
}

#[test]
fn a_deferred_patch_of_a_rule_applies_as_written() {
    let mut f = Fixture::new();
    f.exec("node02", &["stop"], secs(0));
    assert_eq!(f.host("node01", "state"), "idle");
    f.tick(secs(5));
    assert_eq!(f.host("node01", "state"), "stopped");
}

#[test]
fn the_pending_view_shows_what_is_left() {
    let mut f = Fixture::new();
    f.exec("node01", &["start"], secs(0));
    f.exec("node02", &["reboot"], secs(1));
    let view = f.pending.view(secs(4));
    assert_eq!(view.len(), 3);
    assert_eq!(view[0].source, "rule start");
    assert_eq!(view[0].host.as_deref(), Some("node01"));
    assert_eq!(view[0].calls_left, Some(2));
    assert_eq!(view[0].due_in_ms, None);
    assert_eq!(view[1].source, "rule reboot: library action go-down");
    assert_eq!(view[1].due_in_ms, Some(7000));
    assert_eq!(view[2].due_in_ms, Some(27000));
    let json = serde_json::to_value(&view[0]).unwrap();
    assert_eq!(json["after"], json!({"calls": 2, "rule": "poll"}));
    assert_eq!(json["effect"]["use"], "set-state");
    assert_eq!(json["effect"]["with"]["host"], "node01");
    let back: barbecue_core::api::PendingEffect = serde_json::from_value(json).unwrap();
    assert_eq!(back, view[0]);
    let library = serde_json::to_value(&view[1]).unwrap();
    assert_eq!(library["effect"]["action"], "go-down");
    assert_eq!(library["effect"]["index"], 1);
    f.pending.clear();
    assert!(f.pending.is_empty());
}

#[test]
fn the_old_apply_effects_refuses_a_deferred_effect() {
    let f = Fixture::new();
    let rule = &f.scenario.rules.commands[0];
    let argv = vec!["start".to_string()];
    let call = Call::Exec {
        argv: &argv,
        user: None,
        stdin: None,
    };
    let error = f
        .world()
        .apply_effects("node01", &call, &rule.effects)
        .unwrap_err();
    assert!(format!("{error:#}").contains("deferred"), "{error:#}");
}

#[test]
fn an_after_must_name_a_rule_that_exists() {
    let rules = RULES.replace("rule: poll", "rule: pol");
    let error = Fixture::with(&rules, LIBRARY).err().unwrap();
    assert!(format!("{error:#}").contains("\"pol\""), "{error:#}");
    let library = format!(
        "{LIBRARY}\nwaits:\n  - set: {{ path: a, value: 1 }}\n    after: {{ calls: 1, rule: nope }}\n"
    );
    let error = Fixture::with(RULES, &library).err().unwrap();
    assert!(format!("{error:#}").contains("\"nope\""), "{error:#}");
}

#[test]
fn a_library_expansion_keeps_the_patches_with_after_for_later() {
    let f = Fixture::new();
    let staged = f
        .scenario
        .library
        .expand_staged(
            "go-down",
            &BTreeMap::from([("host".to_string(), json!("node01"))]),
            &f.model,
        )
        .unwrap();
    assert_eq!(staged.now.len(), 1);
    assert_eq!(staged.later.len(), 2);
    assert_eq!(staged.later[0].0, After::Seconds { seconds: 10 });
}

/// Rules whose deferred effects break: `arm` defers a patch of a host that does not exist,
/// and `broken` fails in its own effects after it deferred one.
const BREAKING: &str = r#"
commands:
  - id: arm
    command: arm
    stdout: ""
    effects:
      - set: { path: "hosts[name=node09].state", value: lost }
        after: { calls: 1, rule: poll }
  - id: wait-for-broken
    command: wait
    stdout: ""
    effects:
      - set: { path: "hosts[name=node01].state", value: waited }
        after: { calls: 1, rule: broken }
  - id: broken
    command: broken
    stdout: ""
    effects:
      - set: { path: "hosts[name=node01].later", value: 1 }
        after: { seconds: 5 }
      - set: { path: "hosts[name=node09].state", value: lost }
  - id: poll
    command: poll
    template: state.j2
"#;

#[test]
fn a_due_effect_fails_and_is_dropped_without_failing_the_call() {
    let mut f = Fixture::with(BREAKING, LIBRARY).unwrap();
    f.exec("node01", &["arm"], secs(0));
    assert_eq!(f.pending.len(), 1);
    let applied = f.exec_applied("node01", &["poll"], secs(0)).unwrap();
    assert_eq!(applied.errors.len(), 1, "{:?}", applied.errors);
    let failure = &applied.errors[0];
    assert_eq!(failure.source, "rule arm");
    assert_eq!(failure.host.as_deref(), Some("node01"));
    assert!(failure.error.contains("node09"), "{failure:?}");
    assert!(f.pending.is_empty(), "the failed effect is dropped");
    assert_eq!(f.host("node01", "state"), "idle");
}

#[test]
fn pending_is_unchanged_when_the_rules_own_effects_fail() {
    let mut f = Fixture::with(BREAKING, LIBRARY).unwrap();
    f.exec("node01", &["wait"], secs(0));
    let before = f.pending.view(secs(0));
    assert_eq!(before.len(), 1);
    assert!(f.exec_applied("node01", &["broken"], secs(0)).is_err());
    // The failed call neither counts for the effect that waits for it nor defers its own.
    assert_eq!(f.pending.view(secs(0)), before);
    assert!(f.host("node01", "later").is_null());
}

#[test]
fn scheduling_past_the_cap_is_refused_and_reported() {
    let mut f = Fixture::new();
    for _ in 0..MAX_PENDING {
        f.exec("node01", &["stop"], secs(0));
    }
    assert_eq!(f.pending.len(), MAX_PENDING);
    let applied = f.exec_applied("node01", &["stop"], secs(0)).unwrap();
    assert_eq!(f.pending.len(), MAX_PENDING);
    assert_eq!(applied.errors.len(), 1, "{:?}", applied.errors);
    assert_eq!(applied.errors[0].source, "rule stop-later");
    assert!(
        applied.errors[0].error.contains("refused"),
        "{:?}",
        applied.errors
    );
}

#[test]
fn an_effect_that_waits_for_calls_expires_and_is_reported() {
    let mut f = Fixture::new();
    f.exec("node01", &["start"], secs(0));
    // The timer of the controller wakes when the wait ends.
    assert_eq!(f.pending.next_due(), Some(CALLS_EXPIRE_AFTER));
    assert_eq!(
        f.pending.view(secs(100))[0].expires_in_ms,
        Some(500_000),
        "{:?}",
        f.pending.view(secs(100))
    );
    assert!(
        f.tick_applied(CALLS_EXPIRE_AFTER - secs(1))
            .errors
            .is_empty()
    );
    assert_eq!(f.pending.len(), 1);
    let applied = f.tick_applied(CALLS_EXPIRE_AFTER);
    assert_eq!(applied.errors.len(), 1, "{:?}", applied.errors);
    assert_eq!(applied.errors[0].source, "rule start");
    assert!(
        applied.errors[0].error.contains("expired"),
        "{:?}",
        applied.errors
    );
    assert!(f.pending.is_empty());
    f.exec("node01", &["poll"], CALLS_EXPIRE_AFTER);
    f.exec("node01", &["poll"], CALLS_EXPIRE_AFTER);
    assert_eq!(f.host("node01", "state"), "starting");
}

/// A call that comes after the wait ended, before the timer ran, does not count for it.
#[test]
fn a_late_call_finds_the_effect_expired() {
    let mut f = Fixture::new();
    f.exec("node01", &["start"], secs(0));
    f.exec("node01", &["poll"], secs(1));
    let applied = f
        .exec_applied("node01", &["poll"], CALLS_EXPIRE_AFTER + secs(1))
        .unwrap();
    assert_eq!(applied.errors.len(), 1, "{:?}", applied.errors);
    assert!(f.pending.is_empty());
    assert_eq!(f.host("node01", "state"), "starting");
}
