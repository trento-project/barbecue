// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The flip specs of the checks gatherers in `specs/checks/`, offline: every spec parses
//! (the pending ones in `specs/checks/pending/` too), each gatherer has exactly one spec, and
//! the patch of each flip spec sets a value of the model that changes what the agent reads on
//! a host of its scenario.

use barbecue::spec::model::{Spec, Step};
use barbecue_core::model::{Patch, Scenario};
use barbecue_core::patch::apply;
use barbecue_core::render::Renderer;
use barbecue_core::surface::World;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The gatherers of agent v3.2.0 that the checks lane answers in phase 2a.
const GATHERERS: [&str; 19] = [
    "ascsers_cluster",
    "sap_profiles",
    "sapcontrol",
    "ini_files",
    "sapservices",
    "groups",
    "dir_scan",
    "sudoers",
    "fstab",
    "verify_password",
    "saphostctrl",
    "passwd",
    "hosts",
    "disp-work",
    "sysctl",
    "os-release",
    "products",
    "mount_info",
    "fs_usage",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn specs_in(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "yaml"))
        .collect();
    files.sort();
    files
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap().to_string_lossy().into_owned()
}

#[test]
fn every_checks_spec_parses_and_each_gatherer_has_one_flip_or_pending_spec() {
    let flips = specs_in(&root().join("specs/checks"));
    let pending = specs_in(&root().join("specs/checks/pending"));
    for path in flips.iter().chain(&pending) {
        Spec::load(path).unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
    }
    let mut names: Vec<String> = flips.iter().chain(&pending).map(|p| stem(p)).collect();
    names.sort();
    let mut expected: Vec<String> = GATHERERS.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(names, expected);
    for path in &pending {
        let text = std::fs::read_to_string(path).unwrap();
        assert!(
            text.contains("# Pending (phase 2b): "),
            "{}",
            path.display()
        );
    }
}

/// What the agent reads on every host: each file, and the output of the commands that the
/// flips change.
fn surface(scenario: &Scenario, model: &serde_json::Value) -> BTreeMap<String, String> {
    let renderer = Renderer::new(&root().join("templates"), &scenario.dir).unwrap();
    let counters = BTreeMap::new();
    let world = World {
        rules: &scenario.rules,
        renderer: &renderer,
        library: &scenario.library,
        model,
        counters: &counters,
    };
    let probes: [&[&str]; 2] = [
        &["/usr/bin/sudo", "-l", "-U", "prdadm"],
        &["/usr/sap/hostctrl/exe/saphostctrl", "-function", "Ping"],
    ];
    let mut out = BTreeMap::new();
    for host in model["hosts"].as_array().unwrap() {
        let name = host["name"].as_str().unwrap();
        for file in world.files(name).unwrap() {
            out.insert(format!("{name} file {}", file.path), file.content_b64);
        }
        for probe in probes {
            let argv: Vec<String> = probe.iter().map(ToString::to_string).collect();
            if let Some(rule) = world.find_command(name, &argv, None, None).unwrap() {
                let stdout = world.command(rule, name, &argv, None, None).unwrap();
                out.insert(format!("{name} run {}", argv.join(" ")), stdout);
            }
        }
    }
    out
}

#[test]
fn the_patch_of_each_flip_spec_changes_what_the_agent_reads() {
    for path in specs_in(&root().join("specs/checks")) {
        let spec = Spec::load(&path).unwrap();
        let patches: Vec<Patch> = spec
            .when
            .iter()
            .filter_map(|s| match &s.step {
                Step::Patch(p) => Some(p.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(!patches.is_empty(), "{}: no patch", path.display());
        let scenario = Scenario::load(
            &root().join("scenarios").join(spec.scenario_name()),
            &root().join("templates"),
            Some(&spec.salt()),
        )
        .unwrap();
        for patch in &patches {
            if let Patch::Set { path: target, .. } = patch {
                let found = barbecue_core::patch::get(&scenario.model, target).unwrap();
                assert!(
                    found.is_some(),
                    "{}: {target} is not in the model",
                    path.display()
                );
            }
        }
        let before = surface(&scenario, &scenario.model);
        let mut model = scenario.model.clone();
        for patch in &patches {
            apply(&mut model, patch).unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
        }
        let after = surface(&scenario, &model);
        let changed: Vec<&String> = after
            .iter()
            .filter(|(k, v)| before.get(*k) != Some(v))
            .map(|(k, _)| k)
            .collect();
        assert!(
            !changed.is_empty(),
            "{}: the patch changes nothing the agent reads",
            path.display()
        );
    }
}
