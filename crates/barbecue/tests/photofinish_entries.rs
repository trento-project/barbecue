// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Every photofinish entry of web 3.2.0 as a scenario or a named action on one
//! (`barbecue import --photofinish`), checked offline with the agent stand-in: the action
//! applied, the payloads of the entry come back, apart from the differences that ids.yaml
//! lists for it.

mod common_agent;

use barbecue::controller::{CallFilter, Controller, LONG_POLL};
use barbecue::import::photofinish::{self, Catalog, Entry};
use barbecue::roundtrip::{self, Expectations, Fixture, Ids, Rules};
use barbecue_core::model::Scenario;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/photofinish")
}

fn scenarios_root() -> PathBuf {
    repo_root().join("scenarios/photofinish")
}

fn specs_root() -> PathBuf {
    repo_root().join("specs/photofinish")
}

fn templates() -> PathBuf {
    repo_root().join("templates")
}

fn catalog() -> Catalog {
    Catalog::load(&scenarios_root().join(photofinish::CATALOG)).unwrap()
}

/// Every file below `dir`, relative to it.
fn files_below(dir: &Path) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.insert(path.strip_prefix(dir).unwrap().to_path_buf());
            }
        }
    }
    out
}

/// The shipped scenarios and catalog are what the import writes now, and nothing more.
#[test]
fn the_shipped_files_are_a_fresh_import() {
    let generated = photofinish::generate(
        &fixtures_root(),
        &specs_root(),
        &scenarios_root(),
        &templates(),
    )
    .unwrap();
    let mut wanted = BTreeSet::new();
    for (name, imported) in &generated.scenarios {
        for (file, text) in [
            ("scenario.yaml", &imported.scenario),
            ("actions.yaml", &imported.actions),
            ("tui.yaml", &imported.tui),
            ("ids.yaml", &imported.ids),
        ] {
            let path = PathBuf::from(name).join(file);
            let shipped = std::fs::read_to_string(scenarios_root().join(&path))
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(
                &shipped == text,
                "{}: run scripts/import_photofinish.py --barbecue <binary>",
                path.display()
            );
            wanted.insert(path);
        }
    }
    let catalog = std::fs::read_to_string(scenarios_root().join(photofinish::CATALOG)).unwrap();
    assert!(catalog == generated.catalog, "photofinish.yaml is stale");
    wanted.insert(PathBuf::from(photofinish::CATALOG));
    assert_eq!(files_below(&scenarios_root()), wanted);

    let mut specs = BTreeSet::new();
    for (path, text) in &generated.specs {
        let shipped = std::fs::read_to_string(specs_root().join(path))
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(&shipped == text, "{} is stale", path.display());
        specs.insert(path.clone());
    }
    assert_eq!(files_below(&specs_root()), specs);
}

/// Every spec of specs/photofinish loads: its steps fit its stack, and its fixture files and
/// ids.yaml exist. Every entry with an action has its spec on its own landscape.
#[test]
fn every_photofinish_spec_loads() {
    let mut names = BTreeSet::new();
    for path in files_below(&specs_root()) {
        let spec = barbecue::spec::model::Spec::load(&specs_root().join(&path))
            .unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
        let base = path.iter().next().unwrap().to_string_lossy().into_owned();
        assert_eq!(spec.scenario, base, "{}", path.display());
        names.insert(path.file_stem().unwrap().to_string_lossy().into_owned());
    }
    for (name, entry) in &catalog().entries {
        if entry.action.is_some() {
            assert!(names.contains(name), "no spec for {name}");
        }
    }
}

/// 82 entries: twelve load folders, seventy load files. One cannot come back.
#[test]
fn every_entry_is_a_scenario_or_an_action_or_says_why_not() {
    let catalog = catalog();
    assert_eq!(catalog.entries.len(), 82);
    let not: Vec<&str> = catalog
        .entries
        .iter()
        .filter(|(_, e)| e.not_reproducible.is_some())
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(not, ["sap-systems-overview-DAA"]);
    for (name, entry) in &catalog.entries {
        if entry.not_reproducible.is_some() {
            assert!(entry.action.is_none(), "{name}");
            continue;
        }
        let action = entry.action.as_deref().unwrap_or_else(|| panic!("{name}"));
        assert!(!entry.bases.is_empty(), "{name}");
        assert!(!entry.regions.is_empty(), "{name}");
        for base in &entry.bases {
            let scenario = Scenario::load(&scenarios_root().join(base), &templates(), None)
                .unwrap_or_else(|e| panic!("{base}: {e:#}"));
            assert!(
                scenario.actions.contains_key(action),
                "{base} has no {action}"
            );
            if let Some(revert) = &entry.revert {
                assert!(
                    scenario.actions.contains_key(revert),
                    "{base} has no {revert}"
                );
            }
        }
    }
    let java = &catalog.entries["java-system"];
    assert_eq!(java.bases, ["sap-system-java", "demo"]);
    assert_eq!(catalog.entries["demo"].bases, ["demo"]);
    let sok = &catalog.entries["cluster-4-SOK"];
    assert_eq!(sok.bases, ["healthy-27-node-SAP-cluster", "demo"]);
    assert_eq!(sok.regions, ["cluster:hana_cluster_1"]);
}

fn entry<'a>(catalog: &'a Catalog, name: &str) -> &'a Entry {
    &catalog.entries[name]
}

/// An entry replaces an applied entry that sets one of its payloads, as a photofinish file
/// replaces the last payload of its host and type.
#[test]
fn entries_on_one_payload_replace_each_other() {
    let c = catalog();
    assert!(entry(&c, "cluster-4-SOK").overlaps(entry(&c, "cluster-1-SOK")));
    assert!(
        entry(&c, "sap-systems-overview-NWD-00-absent")
            .overlaps(entry(&c, "sap-systems-overview-NWD-00-present"))
    );
    // The web e2e tests expect NWD-00 absent and HDD-10 present at once.
    assert!(
        !entry(&c, "sap-systems-overview-NWD-00-absent")
            .overlaps(entry(&c, "sap-systems-overview-HDD-10-present"))
    );
    assert!(!entry(&c, "cluster-4-SOK").overlaps(entry(&c, "host-vmhdbprd01-saptune-compliant")));
    // A landscape entry sets every payload of its hosts.
    assert!(
        entry(&c, "healthy-27-node-SAP-cluster")
            .overlaps(entry(&c, "host-vmhdbprd01-saptune-compliant"))
    );
    // `<x>-revert-<y>` sets the payloads of `<x>-<y>` too.
    assert!(
        entry(&c, "sap-systems-overview-revert-moved")
            .overlaps(entry(&c, "sap-systems-overview-moved"))
    );
}

/// The files that the specs of an entry compare: its own and its base checks.
fn load_entry_files(entry: &Entry) -> Vec<Fixture> {
    entry
        .files
        .iter()
        .chain(&entry.checks)
        .map(|f| roundtrip::load_fixture(&fixtures_root().join(f)).unwrap())
        .collect()
}

/// The hosts of the files of an entry, in a base.
fn hosts_of(controller_hosts: &[barbecue_core::api::HostInfo], files: &[Fixture]) -> Vec<String> {
    let mut hosts: Vec<String> = files
        .iter()
        .filter_map(|f| {
            controller_hosts
                .iter()
                .find(|h| h.agent_id == f.agent_id)
                .map(|h| h.name.clone())
        })
        .collect();
    hosts.sort();
    hosts.dedup();
    hosts
}

/// Applies `actions` on a fresh controller of `base`, sends the payloads of `hosts` with the
/// agent stand-in, and compares the files of `entry` with the expectations of that entry.
/// Every listed difference must show too, so the lists stay honest.
async fn check_entry(base: &str, actions: &[&str], name: &str, entry: &Entry) {
    let controller = Controller::load(
        &scenarios_root().join(base),
        &templates(),
        None,
        None,
        LONG_POLL,
    )
    .unwrap();
    for action in actions {
        controller
            .action(action)
            .await
            .unwrap_or_else(|e| panic!("{name}: {action}: {e:?}"));
    }
    let files = load_entry_files(entry);
    let hosts = controller.hosts().await;
    let only = hosts_of(&hosts, &files);
    let collected = common_agent::collect_hosts(&controller, Some(&only)).await;
    let unmatched = controller
        .calls(&CallFilter {
            unmatched: Some(true),
            ..CallFilter::default()
        })
        .await;
    assert!(
        unmatched.is_empty(),
        "{name}: calls without a rule: {:?}",
        unmatched.iter().map(|c| &c.summary).collect::<Vec<_>>()
    );
    let ids = Ids::load(&scenarios_root().join(base).join("ids.yaml")).unwrap();
    let expectations = Expectations::from_ids(&ids, Some(name)).unwrap();
    let mapping = roundtrip::map_to_hosts(&files, &hosts).unwrap();
    let missing = roundtrip::missing(
        &roundtrip::wanted_expecting(&mapping, &expectations),
        &collected,
    );
    assert!(
        missing.is_empty(),
        "{name}: the stand-in sent no {missing:?}"
    );
    let report = roundtrip::compare_expecting(
        &Rules::shipped(),
        &files,
        &[],
        &hosts,
        &collected,
        &expectations,
    )
    .unwrap();
    assert_eq!(report.exit_code(), 0, "{name}:\n{}", report.text());
    // A listed difference with a value compares (the agent sends that value): no
    // difference shows for it.
    for listed in expectations.expected.iter().filter(|e| e.value.is_none()) {
        let shown = report.payloads.iter().any(|p| {
            p.host == listed.host
                && p.discovery_type == listed.discovery_type
                && (p.absent
                    || p.expected.iter().any(|d| {
                        listed.path.as_deref().is_some_and(|l| {
                            d.path == l
                                || d.path.starts_with(&format!("{l}."))
                                || d.path.starts_with(&format!("{l}["))
                        })
                    }))
        });
        assert!(
            shown,
            "{name}: ids.yaml lists {} {} {:?}, and it does not differ\n{}",
            listed.host,
            listed.discovery_type,
            listed.path,
            report.text()
        );
    }
}

/// Each entry that loads files, on its own base, through its action.
#[tokio::test]
async fn every_file_entry_comes_back_with_only_its_listed_differences() {
    let catalog = catalog();
    for (name, entry) in &catalog.entries {
        if entry.files.is_empty() || entry.action.is_none() {
            continue;
        }
        let base = &entry.bases[0];
        eprintln!("entry {name} on {base}");
        check_entry(base, &[entry.action.as_deref().unwrap()], name, entry).await;
    }
}

/// The payloads of the first entry of a transition differ from the second entry, with the
/// expectations of the second: a transition spec cannot pass on payloads that did not change.
#[tokio::test]
async fn the_first_entry_of_every_transition_fails_the_second() {
    let catalog = catalog();
    let base = "healthy-27-node-SAP-cluster";
    let ids = Ids::load(&scenarios_root().join(base).join("ids.yaml")).unwrap();
    let mut seen = 0;
    let mut vacuous = Vec::new();
    for spec in std::fs::read_dir(specs_root().join(base)).unwrap() {
        let path = spec.unwrap().path();
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        let Some((from, to)) = stem.split_once("--to--") else {
            continue;
        };
        let controller = Controller::load(
            &scenarios_root().join(base),
            &templates(),
            None,
            None,
            LONG_POLL,
        )
        .unwrap();
        controller
            .action(entry(&catalog, from).action.as_deref().unwrap())
            .await
            .unwrap();
        let files = load_entry_files(entry(&catalog, to));
        let hosts = controller.hosts().await;
        let collected =
            common_agent::collect_hosts(&controller, Some(&hosts_of(&hosts, &files))).await;
        let report = roundtrip::compare_expecting(
            &Rules::shipped(),
            &files,
            &[],
            &hosts,
            &collected,
            &Expectations::from_ids(&ids, Some(to)).unwrap(),
        )
        .unwrap();
        if report.exit_code() != 1 {
            vacuous.push(format!("{from} already passes as {to}:\n{}", report.text()));
        }
        seen += 1;
    }
    assert_eq!(seen, 23);
    assert!(vacuous.is_empty(), "{}", vacuous.join("\n"));
}

/// cluster-sbd-unhealthy changes a device that agent 3.2.0 never reports: the payloads stay
/// those of the landscape, as its catalog note says. When this fails, the change shows, and
/// the note and the missing transition spec are wrong.
#[tokio::test]
async fn cluster_sbd_unhealthy_sends_the_payloads_of_the_landscape() {
    let catalog = catalog();
    let base = "healthy-27-node-SAP-cluster";
    let unhealthy = entry(&catalog, "cluster-sbd-unhealthy");
    assert!(unhealthy.notes.iter().any(|n| n.contains("SBD_DEVICE")));
    assert!(
        unhealthy
            .not_visible
            .as_deref()
            .is_some_and(|r| r.contains("SBD_DEVICE"))
    );
    let controller = Controller::load(
        &scenarios_root().join(base),
        &templates(),
        None,
        None,
        LONG_POLL,
    )
    .unwrap();
    controller.action("cluster-sbd-unhealthy").await.unwrap();
    let healthy = entry(&catalog, "cluster-sbd-healthy");
    let files = load_entry_files(healthy);
    let hosts = controller.hosts().await;
    let collected = common_agent::collect_hosts(&controller, Some(&hosts_of(&hosts, &files))).await;
    let ids = Ids::load(&scenarios_root().join(base).join("ids.yaml")).unwrap();
    let report = roundtrip::compare_expecting(
        &Rules::shipped(),
        &files,
        &[],
        &hosts,
        &collected,
        &Expectations::from_ids(&ids, Some("cluster-sbd-healthy")).unwrap(),
    )
    .unwrap();
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

/// The transitions of the specs: the first entry, its revert, then the second entry.
#[tokio::test]
async fn every_transition_comes_back_as_its_second_entry() {
    let catalog = catalog();
    let dir = specs_root().join("healthy-27-node-SAP-cluster");
    let mut seen = 0;
    for spec in std::fs::read_dir(&dir).unwrap() {
        let path = spec.unwrap().path();
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        let Some((from, to)) = stem.split_once("--to--") else {
            continue;
        };
        let (a, b) = (entry(&catalog, from), entry(&catalog, to));
        let revert = a.revert.as_deref().unwrap();
        eprintln!("transition {from} to {to}");
        check_entry(
            &a.bases[0],
            &[
                a.action.as_deref().unwrap(),
                revert,
                b.action.as_deref().unwrap(),
            ],
            to,
            b,
        )
        .await;
        seen += 1;
    }
    assert_eq!(seen, 23, "{seen} transitions");
}

/// The model without `agent.running`: an entry starts the agents of its hosts, and its revert
/// leaves them running.
fn without_agent_state(model: &serde_json::Value) -> serde_json::Value {
    let mut model = model.clone();
    for host in model["hosts"].as_array_mut().into_iter().flatten() {
        if let Some(agent) = host.get_mut("agent").and_then(|a| a.as_object_mut()) {
            agent.remove("running");
        }
    }
    model
}

fn applied(scenario: &Scenario, model: &serde_json::Value, action: &str) -> serde_json::Value {
    let mut model = model.clone();
    for p in scenario
        .action_patches(action, &model.clone())
        .unwrap()
        .unwrap_or_else(|| panic!("no action {action}"))
    {
        barbecue_core::patch::apply(&mut model, &p).unwrap_or_else(|e| panic!("{action}: {e:#}"));
    }
    model
}

/// Each action applies on each of its bases and its revert gives the base payloads back.
#[test]
fn every_action_and_its_revert_apply_on_every_base() {
    let catalog = catalog();
    let mut scenarios = std::collections::BTreeMap::new();
    for (name, entry) in &catalog.entries {
        let Some(action) = &entry.action else {
            continue;
        };
        for base in &entry.bases {
            let scenario: &Scenario = scenarios.entry(base.clone()).or_insert_with(|| {
                Scenario::load(&scenarios_root().join(base), &templates(), None).unwrap()
            });
            let mut model = applied(scenario, &scenario.model, action);
            if let Some(revert) = &entry.revert {
                model = applied(scenario, &model, revert);
                assert_eq!(
                    without_agent_state(&model),
                    without_agent_state(&scenario.model),
                    "{name} on {base}: the revert"
                );
            }
        }
    }
}

fn running(model: &serde_json::Value, names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|name| {
            model["hosts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|h| h["name"] == name.as_str())
                .unwrap()["agent"]["running"]
                != false
        })
        .cloned()
        .collect()
}

/// fakehost opens the SAPControl sockets of `sap_instances` when the container starts. A
/// host that an entry gives a new SAP instance has its socket from the start, so no action
/// changes `sap_instances`.
#[test]
fn no_action_changes_the_sapcontrol_sockets() {
    let catalog = catalog();
    let mut bases: BTreeSet<&str> = BTreeSet::new();
    for entry in catalog.entries.values() {
        bases.extend(entry.bases.iter().map(String::as_str));
    }
    for base in bases {
        let scenario = Scenario::load(&scenarios_root().join(base), &templates(), None).unwrap();
        for name in scenario.actions.keys() {
            let patches = scenario
                .action_patches(name, &scenario.model)
                .unwrap()
                .unwrap_or_default();
            for patch in patches {
                let text = format!("{patch:?}");
                assert!(
                    !text.contains(".sap_instances"),
                    "{base} {name} changes the sockets: {}",
                    text.chars().take(200).collect::<String>()
                );
            }
        }
    }
    let healthy = Scenario::load(
        &scenarios_root().join("healthy-27-node-SAP-cluster"),
        &templates(),
        None,
    )
    .unwrap();
    let vmnwdev02 = healthy.model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == "vmnwdev02")
        .unwrap();
    assert_eq!(vmnwdev02["sap_instances"], serde_json::json!(["00", "10"]));
}

/// demo holds the hosts of eight fleets with their agents paused, so web sees none of them.
/// A fleet entry starts the agents of its folder, a file entry those of its hosts.
#[test]
fn demo_starts_paused_and_entries_start_their_hosts() {
    let scenario = Scenario::load(&scenarios_root().join("demo"), &templates(), None).unwrap();
    let names: Vec<String> = scenario.model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names.len(), 49);
    assert!(running(&scenario.model, &names).is_empty());

    let fleet = applied(&scenario, &scenario.model, "hana-scale-up-cost-opt");
    assert_eq!(running(&fleet, &names), ["vmhdbcost02", "vmhdbcost01"]);
    let saptune = applied(&scenario, &fleet, "host-vmhdbprd01-saptune-not-compliant");
    assert_eq!(
        running(&saptune, &names),
        ["vmhdbprd01", "vmhdbcost02", "vmhdbcost01"]
    );
    let all = applied(&scenario, &scenario.model, "demo");
    assert_eq!(running(&all, &names), names);
}

/// The fixture folders of the photofinish entry demo, in the order that it loads them.
const DEMO_FOLDERS: [&str; 8] = [
    "healthy-27-node-SAP-cluster",
    "hana-scale-out",
    "hana-diskless-sbd",
    "multi-tenant",
    "hana-scale-up-angi",
    "sap-system-java",
    "hana-scale-up-cost-opt",
    "hana-scale-up-multi-tier",
];

/// demo holds no copy of the hosts of its folders: it includes their scenarios, paused.
#[test]
fn demo_is_a_short_include_list_of_its_folders() {
    let path = scenarios_root().join("demo/scenario.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.len() < 10_000, "{} bytes", text.len());
    let raw: serde_json::Value = serde_yaml_ng::from_str(&text).unwrap();
    assert!(raw.get("hosts").is_none() && raw.get("clusters").is_none());
    let include: Vec<(&str, bool)> = raw["include"]
        .as_array()
        .expect("an include list")
        .iter()
        .map(|i| {
            (
                i["scenario"].as_str().unwrap(),
                i.get("paused").is_none_or(|p| p == true),
            )
        })
        .collect();
    let want: Vec<(&str, bool)> = DEMO_FOLDERS.iter().map(|f| (*f, true)).collect();
    assert_eq!(include, want);
}

/// One import of all eight folders numbered the 49 hosts from 172.31.0.11 in folder order,
/// and each host kept the agent ID of its fixture. The include list keeps both, so web sees
/// the same hosts as with the generated union.
#[test]
fn demo_numbers_its_hosts_as_one_import_of_all_its_folders() {
    let demo = Scenario::load(&scenarios_root().join("demo"), &templates(), None).unwrap();
    let hosts = demo.model["hosts"].as_array().unwrap();
    let ips: Vec<&str> = hosts.iter().map(|h| h["ip"].as_str().unwrap()).collect();
    let want: Vec<String> = (11..=59).map(|n| format!("172.31.0.{n}")).collect();
    assert_eq!(ips, want);

    let mut alone = Vec::new();
    for folder in DEMO_FOLDERS {
        let scenario = Scenario::load(&scenarios_root().join(folder), &templates(), None).unwrap();
        for host in scenario.model["hosts"].as_array().unwrap() {
            alone.push((
                host["name"].as_str().unwrap().to_string(),
                barbecue_core::agent::agent_id_of(host),
            ));
        }
    }
    let composed: Vec<(String, String)> = hosts
        .iter()
        .map(|h| {
            (
                h["name"].as_str().unwrap().to_string(),
                barbecue_core::agent::agent_id_of(h),
            )
        })
        .collect();
    assert_eq!(composed, alone);
}
