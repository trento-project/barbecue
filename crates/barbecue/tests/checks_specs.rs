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

/// The flip specs, by folder: one folder per landscape, so `barbecue test <folder>` runs on
/// one stack.
const FLIP_FOLDERS: [(&str, &str); 2] = [
    ("specs/checks", "hana-scale-up"),
    ("specs/checks/aws-landscape", "aws-landscape"),
];

fn flip_specs() -> Vec<PathBuf> {
    FLIP_FOLDERS
        .iter()
        .flat_map(|(dir, _)| specs_in(&root().join(dir)))
        .collect()
}

/// `barbecue test` reads one folder without its subfolders, and a stack runs one landscape:
/// every spec of a folder uses the scenario of that folder.
#[test]
fn each_flip_folder_holds_the_specs_of_one_landscape() {
    for (dir, scenario) in FLIP_FOLDERS {
        let specs = specs_in(&root().join(dir));
        assert!(!specs.is_empty(), "{dir} has no spec");
        for path in specs {
            let spec = Spec::load(&path).unwrap();
            assert_eq!(spec.scenario_name(), scenario, "{}", path.display());
        }
    }
}

#[test]
fn every_checks_spec_parses_and_each_gatherer_has_one_flip_or_pending_spec() {
    let flips = flip_specs();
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
        assert!(text.contains("# Pending: "), "{}", path.display());
    }
}

/// The folder of a spec's scenario: a hand-made one in `scenarios/`, or an imported one in
/// `scenarios/photofinish/`.
fn scenario_dir(name: &str) -> PathBuf {
    ["scenarios", "scenarios/photofinish"]
        .iter()
        .map(|dir| root().join(dir).join(name))
        .find(|dir| dir.join("scenario.yaml").is_file())
        .unwrap_or_else(|| panic!("no scenario {name}"))
}

/// What the agent reads on every host: each file, the output of the commands that the flips
/// change, and the HA web methods of each SAP instance.
fn surface(scenario: &Scenario, model: &serde_json::Value) -> BTreeMap<String, String> {
    let renderer = Renderer::new(&root().join("templates"), &scenario.dir).unwrap();
    let counters = BTreeMap::new();
    let world = World {
        rules: &scenario.rules,
        renderer: &renderer,
        library: &scenario.library,
        model,
        converted_model: None,
        counters: &counters,
    };
    let probes: [&[&str]; 3] = [
        &["/usr/bin/sudo", "-l", "-U", "prdadm"],
        &["/usr/sap/hostctrl/exe/saphostctrl", "-function", "Ping"],
        // cibadmin.go and ascsers_cluster.go read the CIB.
        &["/usr/sbin/cibadmin", "--query", "--local"],
    ];
    let mut out = BTreeMap::new();
    for host in model["hosts"].as_array().unwrap() {
        let name = host["name"].as_str().unwrap();
        for file in world.files(name).unwrap() {
            out.insert(format!("{name} file {}", file.path), file.content_b64);
        }
        let sid_users: Vec<String> = barbecue_core::scenario::host_sids(host)
            .iter()
            .map(|sid| format!("{}adm", sid.to_lowercase()))
            .collect();
        let mut runs: Vec<(Vec<String>, Option<&str>)> = probes
            .iter()
            .map(|probe| (probe.iter().map(ToString::to_string).collect(), None))
            .collect();
        // dispwork.go runs disp+work as each <sid>adm.
        for user in &sid_users {
            runs.push((vec!["disp+work".to_string()], Some(user.as_str())));
        }
        for (argv, user) in runs {
            if let Some(rule) = world.find_command(name, &argv, user, None).unwrap() {
                let stdout = world.command(rule, name, &argv, user, None).unwrap();
                let who = user.unwrap_or("root");
                out.insert(format!("{name} run {} as {who}", argv.join(" ")), stdout);
            }
        }
        // The instances of a hand-made host (`sap.instances`) and of an imported one
        // (`sap_instances`, the numbers of its SAPControl sockets).
        let numbers: Vec<&str> = host
            .pointer("/sap/instances")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|i| i["number"].as_str())
            .chain(
                host["sap_instances"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|n| n.as_str()),
            )
            .collect();
        for number in numbers {
            for operation in ["HACheckConfig", "HAGetFailoverConfig"] {
                if let Some(rule) = world.find_soap(name, number, operation).unwrap() {
                    let answer = match world.soap_fault(rule, name, number, operation).unwrap() {
                        Some(fault) => fault,
                        None => world
                            .soap(rule, name, number, operation)
                            .unwrap_or_else(|e| panic!("{name} {number} {operation}: {e}")),
                    };
                    out.insert(format!("{name} soap {number} {operation}"), answer);
                }
            }
        }
    }
    out
}

#[test]
fn the_patch_of_each_flip_spec_changes_what_the_agent_reads() {
    for path in flip_specs() {
        let spec = Spec::load(&path).unwrap();
        let patches_of = |steps: &[barbecue::spec::model::PlannedStep]| -> Vec<Patch> {
            steps
                .iter()
                .filter_map(|s| match &s.step {
                    Step::Patch(p) => Some(p.clone()),
                    _ => None,
                })
                .flatten()
                .collect()
        };
        let patches = patches_of(&spec.when);
        assert!(!patches.is_empty(), "{}: no patch", path.display());
        let scenario = Scenario::load(
            &scenario_dir(&spec.scenario_name()),
            &root().join("templates"),
            Some(&spec.salt()),
        )
        .unwrap();
        // The patches of the given part apply first.
        let mut start = scenario.model.clone();
        for patch in patches_of(&spec.given) {
            apply(&mut start, &patch).unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
        }
        for patch in &patches {
            if let Patch::Set { path: target, .. } = patch {
                let found = barbecue_core::patch::get(&start, target).unwrap();
                assert!(
                    found.is_some(),
                    "{}: {target} is not in the model",
                    path.display()
                );
            }
        }
        let before = surface(&scenario, &start);
        let mut model = start.clone();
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
