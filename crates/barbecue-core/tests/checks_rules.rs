// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The rules of the template library that answer the checks gatherers: `rpm` for
//! `package_version` and `@systemd` for `systemd@v2`. They read `packages` and `units` of
//! the host model.

use barbecue_core::model::{Patch, Scenario};
use barbecue_core::patch::apply;
use barbecue_core::render::Renderer;
use barbecue_core::surface::World;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The `--qf` argument of the agent v3.2.0 `package_version` gatherer.
const PACKAGE_VERSION_QF: &str = "VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Fixture {
    scenario: Scenario,
    renderer: Renderer,
    model: serde_json::Value,
    counters: BTreeMap<String, u64>,
}

struct Answer {
    rule: String,
    stdout: String,
    exit_code: i32,
}

impl Fixture {
    /// `hana-scale-up` with `packages` and `units` on node01.
    fn new() -> Fixture {
        let dir = root().join("scenarios/hana-scale-up");
        let templates = root().join("templates");
        let scenario = Scenario::load(&dir, &templates, None).unwrap();
        let renderer = Renderer::new(&templates, &dir).unwrap();
        let mut model = scenario.model.clone();
        let patches = [
            Patch::Set {
                path: "hosts.0.packages".into(),
                value: json!({
                    "pacemaker": {"version": "2.1.10+20250718.fdf796ebc8", "installtime": 1767225600},
                    "kernel-default": [
                        {"version": "6.12.0", "installtime": 1767225600},
                        {"version": "6.12.1", "installtime": 1769904000}
                    ]
                }),
            },
            Patch::Set {
                path: "hosts.0.units".into(),
                value: json!({
                    "pacemaker.service": {
                        "description": "Pacemaker High Availability Cluster Manager",
                        "load_state": "loaded",
                        "active_state": "active",
                        "unit_file_state": "enabled",
                        "unit_file_preset": "disabled",
                        "need_daemon_reload": false
                    }
                }),
            },
        ];
        for p in &patches {
            apply(&mut model, p).unwrap();
        }
        Fixture {
            scenario,
            renderer,
            model,
            counters: BTreeMap::new(),
        }
    }

    fn world(&self) -> World<'_> {
        World {
            rules: &self.scenario.rules,
            renderer: &self.renderer,
            model: &self.model,
            counters: &self.counters,
        }
    }

    /// Answers one command like the controller: the matching rule, its stdout and exit code.
    fn run(&self, host: &str, argv: &[&str]) -> Answer {
        let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
        let world = self.world();
        let rule = world
            .rules
            .match_command(host, &argv, None)
            .unwrap_or_else(|| panic!("no rule for {argv:?}"));
        Answer {
            rule: rule.id.clone(),
            stdout: world.command(rule, host, &argv, None, None).unwrap(),
            exit_code: world.exit_code(rule, host, &argv, None, None).unwrap(),
        }
    }

    fn rpm(&self, host: &str, package: &str) -> Answer {
        self.run(
            host,
            &["/usr/bin/rpm", "-q", "--qf", PACKAGE_VERSION_QF, package],
        )
    }
}

/// Splits rpm output the way the agent does: blocks on `\n---\n`, then `KEY=value` lines.
fn rpm_blocks(stdout: &str) -> Vec<BTreeMap<String, String>> {
    stdout
        .split("\n---\n")
        .filter(|block| !block.is_empty())
        .map(|block| {
            block
                .lines()
                .map(|line| {
                    let (k, v) = line.split_once('=').expect("KEY=value");
                    (k.to_string(), v.to_string())
                })
                .collect()
        })
        .collect()
}

#[test]
fn rpm_answers_the_version_and_install_time_of_a_model_package() {
    let f = Fixture::new();
    let answer = f.rpm("node01", "pacemaker");
    assert_eq!(answer.rule, "rpm-query-package-version");
    assert_eq!(answer.exit_code, 0);
    assert_eq!(
        answer.stdout,
        "VERSION=2.1.10+20250718.fdf796ebc8\nINSTALLTIME=1767225600\n---\n"
    );
    let blocks = rpm_blocks(&answer.stdout);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0]["VERSION"], "2.1.10+20250718.fdf796ebc8");
    assert_eq!(blocks[0]["INSTALLTIME"], "1767225600");
}

#[test]
fn rpm_answers_one_block_per_installed_version() {
    let f = Fixture::new();
    let answer = f.rpm("node01", "kernel-default");
    assert_eq!(answer.exit_code, 0);
    let versions: Vec<String> = rpm_blocks(&answer.stdout)
        .into_iter()
        .map(|b| b["VERSION"].clone())
        .collect();
    assert_eq!(versions, ["6.12.0", "6.12.1"]);
}

#[test]
fn rpm_answers_a_missing_package_like_the_real_rpm() {
    let f = Fixture::new();
    for (host, package) in [("node01", "SAPHanaSR"), ("node02", "pacemaker")] {
        let answer = f.rpm(host, package);
        assert_eq!(answer.rule, "rpm-query-package-version");
        assert_eq!(answer.exit_code, 1, "{host} {package}");
        assert_eq!(
            answer.stdout,
            format!("package {package} is not installed\n")
        );
    }
}

#[test]
fn rpm_still_answers_the_saptune_version_by_name() {
    let f = Fixture::new();
    let answer = f.run("node01", &["rpm", "-q", "--qf", "%{VERSION}", "saptune"]);
    assert_eq!(answer.rule, "rpm-saptune-version");
    assert_eq!(answer.stdout, "3.1.2");
    assert_eq!(answer.exit_code, 0);
}
