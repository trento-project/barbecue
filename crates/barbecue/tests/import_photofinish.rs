// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The photofinish scenarios under `scenarios/photofinish/`: one per base folder of web 3.2.0,
//! written by `scripts/import_photofinish.py`.

mod common_agent;

use barbecue::controller::{CallFilter, Controller, LONG_POLL};
use barbecue::import;
use barbecue::roundtrip::{self, Rules};
use barbecue_core::api::ExecRequest;
use barbecue_core::model::ArgMatch;
use std::path::{Path, PathBuf};

const BASES: &[&str] = &[
    "aws-landscape",
    "gcp-landscape",
    "hana-diskless-sbd",
    "hana-scale-out",
    "hana-scale-up-angi",
    "hana-scale-up-cost-opt",
    "hana-scale-up-multi-tier",
    "healthy-27-node-SAP-cluster",
    "multi-tenant",
    "sap-system-java",
    "single-hana-single-app",
];

fn photofinish(dir: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/photofinish")
        .join(dir)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn scenario_dir(dir: &str) -> PathBuf {
    repo_root().join("scenarios/photofinish").join(dir)
}

/// The "Not reproducible" notes of a scenario header: (host, discovery type, path).
fn listed_differences(scenario: &str) -> Vec<(String, String, String)> {
    let header: Vec<&str> = scenario
        .lines()
        .take_while(|l| l.starts_with('#') || l.is_empty())
        .collect();
    let Some(start) = header
        .iter()
        .position(|l| l.starts_with("# Not reproducible"))
    else {
        return Vec::new();
    };
    header[start + 1..]
        .iter()
        .filter_map(|l| l.strip_prefix("# - "))
        .map(|l| {
            let mut words = l.splitn(3, ' ');
            let host = words.next().unwrap().to_string();
            let kind = words.next().unwrap().to_string();
            let path = words
                .next()
                .unwrap()
                .split(": ")
                .next()
                .unwrap()
                .to_string();
            (host, kind, path)
        })
        .collect()
}

/// `path` is `note` or a value below it.
fn covers(note: &str, path: &str) -> bool {
    path == note
        || path
            .strip_prefix(note)
            .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
}

#[test]
fn every_base_folder_has_a_fresh_import_under_scenarios_photofinish() {
    let mut folders: Vec<String> = std::fs::read_dir(repo_root().join("scenarios/photofinish"))
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    folders.sort();
    // demo holds the hosts of eight base folders (photofinish_entries.rs checks it).
    let mut wanted_folders: Vec<&str> = BASES.to_vec();
    wanted_folders.push("demo");
    wanted_folders.sort();
    assert_eq!(folders, wanted_folders);
    // actions.yaml and ids.yaml carry the photofinish entries of the folder, and
    // `sap_instances` also opens the sockets of the instances that the entries add: the
    // import of every entry writes them (photofinish_entries.rs checks them).
    for dir in BASES {
        let imported = import::import_dir(&photofinish(dir), None).unwrap();
        let shipped = std::fs::read_to_string(scenario_dir(dir).join("tui.yaml")).unwrap();
        assert_eq!(
            shipped, imported.tui,
            "{dir}/tui.yaml: run scripts/import_photofinish.py --barbecue <binary>"
        );
        let shipped = std::fs::read_to_string(scenario_dir(dir).join("scenario.yaml")).unwrap();
        let (mut shipped, mut plain): (serde_json::Value, serde_json::Value) = (
            serde_yaml_ng::from_str(&shipped).unwrap(),
            serde_yaml_ng::from_str(&imported.scenario).unwrap(),
        );
        let hosts = |model: &mut serde_json::Value| -> Vec<serde_json::Value> {
            model["hosts"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .map(|h| {
                    h.as_object_mut()
                        .unwrap()
                        .remove("sap_instances")
                        .unwrap_or(serde_json::Value::Array(Vec::new()))
                })
                .collect()
        };
        for (more, fewer) in hosts(&mut shipped).iter().zip(hosts(&mut plain)) {
            for number in fewer.as_array().unwrap() {
                assert!(more.as_array().unwrap().contains(number), "{dir}: {number}");
            }
        }
        assert_eq!(
            shipped, plain,
            "{dir}/scenario.yaml: run scripts/import_photofinish.py --barbecue <binary>"
        );
    }
}

/// Calls for the command rules whose arguments are a prefix, a pattern or anything: each such
/// rule without effects matches one of them (`every_rule_has_a_sample_call`). The user is the
/// one that su gives for the SAP tools.
const SAMPLE_CALLS: &[(&[&str], Option<&str>)] = &[
    (&["dmidecode", "-s", "chassis-asset-tag"], None),
    (&["systemd-detect-virt"], None),
    (&["crm_mon", "-1"], None),
    (&["crmadmin", "-qS", "node01"], None),
    (&["sbd", "-d", "/dev/sdb", "dump"], None),
    (&["sbd", "-d", "/dev/sdb", "list"], None),
    (
        &[
            "rpm",
            "-q",
            "--qf",
            "VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n",
            "corosync",
        ],
        None,
    ),
    (&["crm", "resource", "refresh"], None),
    (&["crm", "resource", "refresh", "rsc_ip_HN9_HDB09"], None),
    (
        &[
            "crm",
            "resource",
            "meta",
            "rsc_ip_HN9_HDB09",
            "show",
            "maintenance",
        ],
        None,
    ),
    (
        &[
            "crm",
            "node",
            "attribute",
            "vmangi01",
            "show",
            "maintenance",
        ],
        None,
    ),
    (
        &[
            "sappfpar",
            "SAPSYSTEMNAME",
            "SAPGLOBALHOST",
            "SAPFQDN",
            "SAPDBHOST",
            "dbs/hdb/dbname",
            "dbs/hdb/schema",
            "rdisp/msp/msserv",
            "rdisp/msserv_internal",
            "name=HA1",
        ],
        Some("ha1adm"),
    ),
    (
        &[
            "rpm",
            "-q",
            "--qf",
            "VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n",
            "saptune",
        ],
        None,
    ),
    (&["sudo", "-l", "-U", "hacluster"], None),
    (&["df", "-k", "-P", "--"], None),
    (&["df", "-k", "-P", "--", "/hana/data"], None),
    (&["@systemd", "GetAll", "pacemaker.service"], None),
    (&["saptune", "--format", "json", "status"], None),
    (
        &[
            "saptune",
            "--format",
            "json",
            "status",
            "--non-compliance-check",
        ],
        None,
    ),
    (
        &[
            "python",
            "/usr/sap/HN9/HDB09/exe/python_support/systemReplicationStatus.py",
            "--sapcontrol=1",
        ],
        Some("hn9adm"),
    ),
    (
        &[
            "python",
            "/usr/sap/HN9/HDB09/exe/python_support/landscapeHostConfiguration.py",
            "--sapcontrol=1",
        ],
        Some("hn9adm"),
    ),
];

fn matches_sample(rule: &barbecue_core::model::CommandRule, argv: &[&str]) -> bool {
    let Some((command, args)) = argv.split_first() else {
        return false;
    };
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    rule.command == *command
        && match &rule.args {
            ArgMatch::Exact(exact) => *exact == args,
            ArgMatch::Prefix(prefix) => args.starts_with(prefix),
            ArgMatch::Regex(pattern) => regex::Regex::new(pattern)
                .unwrap()
                .is_match(&args.join(" ")),
            ArgMatch::Any => true,
        }
}

#[test]
fn every_rule_has_a_sample_call() {
    let scenario = barbecue_core::model::Scenario::load(
        &scenario_dir("hana-scale-up-angi"),
        &repo_root().join("templates"),
        None,
    )
    .unwrap();
    for rule in scenario
        .rules
        .commands
        .iter()
        .filter(|r| r.effects.is_empty())
    {
        if matches!(rule.args, ArgMatch::Exact(_)) {
            continue;
        }
        assert!(
            SAMPLE_CALLS
                .iter()
                .any(|(argv, _)| matches_sample(rule, argv)),
            "rule {} ({}) has no sample call in SAMPLE_CALLS",
            rule.id,
            rule.command
        );
    }
}

/// Each scenario loads, and every rule renders for every host: the files, every command rule
/// with exact arguments, the sample calls of the other command rules, every SOAP operation on
/// every SAP instance, and the commands of the six discoveries (through the agent stand-in,
/// which fails on any error). Rules with effects are operations, which change the model, and
/// stay out.
#[tokio::test]
async fn every_scenario_renders_every_rule_for_every_host() {
    for dir in BASES {
        let scenario = barbecue_core::model::Scenario::load(
            &scenario_dir(dir),
            &repo_root().join("templates"),
            None,
        )
        .unwrap();
        let controller = Controller::load(
            &scenario_dir(dir),
            &repo_root().join("templates"),
            None,
            None,
            LONG_POLL,
        )
        .unwrap();
        for host in controller.hosts().await {
            let name = host.name.as_str();
            if let Err(e) = controller.files(name, u64::MAX).await {
                panic!("{dir} {name} files: {e:?}");
            }
            for rule in scenario
                .rules
                .commands
                .iter()
                .filter(|r| r.effects.is_empty())
            {
                // A prefix, a pattern or any arguments need the arguments of a real call:
                // the agent stand-in below makes those of the discoveries.
                let ArgMatch::Exact(args) = &rule.args else {
                    continue;
                };
                let args = args.clone();
                let argv: Vec<String> = std::iter::once(rule.command.clone()).chain(args).collect();
                let request = ExecRequest {
                    argv: argv.clone(),
                    user: rule.user.clone(),
                    stdin: None,
                };
                if let Err(e) = controller.exec(name, request).await {
                    panic!("{dir} {name} {argv:?} ({}): {e:?}", rule.id);
                }
            }
            for (argv, user) in SAMPLE_CALLS {
                let request = ExecRequest {
                    argv: argv.iter().map(ToString::to_string).collect(),
                    user: user.map(str::to_string),
                    stdin: None,
                };
                if let Err(e) = controller.exec(name, request).await {
                    panic!("{dir} {name} {argv:?}: {e:?}");
                }
            }
            for number in &host.sap_instances {
                for rule in scenario.rules.soap.iter().filter(|r| r.effects.is_empty()) {
                    let request = format!(
                        r#"<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><ns:{} xmlns:ns="urn:SAPControl"/></SOAP-ENV:Body></SOAP-ENV:Envelope>"#,
                        rule.operation
                    );
                    if let Err(e) = controller.soap(name, number, &request).await {
                        panic!("{dir} {name} {number} {}: {e:?}", rule.operation);
                    }
                }
            }
        }
        common_agent::collect(&controller).await;
    }
}

/// The agent stand-in sends every payload of every base folder again. Each difference, and
/// each payload that it does not send, is a note of the scenario header, and each note shows.
#[tokio::test]
async fn every_base_folder_comes_back_with_only_its_listed_differences() {
    for dir in BASES {
        let scenario = std::fs::read_to_string(scenario_dir(dir).join("scenario.yaml")).unwrap();
        let listed = listed_differences(&scenario);
        let controller = Controller::load(
            &scenario_dir(dir),
            &repo_root().join("templates"),
            None,
            None,
            LONG_POLL,
        )
        .unwrap();
        let collected = common_agent::collect(&controller).await;
        // Every discovery command has a rule: a host without a saptune or cloud payload
        // answers "not installed" and "no provider".
        let unmatched = controller
            .calls(&CallFilter {
                unmatched: Some(true),
                ..CallFilter::default()
            })
            .await;
        assert!(
            unmatched.is_empty(),
            "{dir}: calls without a rule: {:?}",
            unmatched.iter().map(|c| &c.summary).collect::<Vec<_>>()
        );
        let fixtures = roundtrip::load_fixtures(&photofinish(dir)).unwrap();
        let hosts = controller.hosts().await;
        let mapping = roundtrip::map_to_hosts(&fixtures, &hosts).unwrap();
        // A host whose folder has no cloud payload sends none either (healthy-27 vmnwqas03
        // and vmnwqas04), as a real host where provider identification fails.
        for host in &hosts {
            let has_fixture = mapping
                .iter()
                .any(|(h, f)| *h == host.name && f.discovery_type == "cloud_discovery");
            let sent = collected.iter().any(|c| {
                c.host.as_deref() == Some(host.name.as_str())
                    && c.discovery_type == "cloud_discovery"
            });
            assert!(
                has_fixture || !sent,
                "{dir}: {} sends a cloud payload that its folder does not have",
                host.name
            );
        }
        let missing = roundtrip::missing(&roundtrip::wanted(&mapping), &collected);
        let mut shown: Vec<(String, String, String)> = Vec::new();
        for (host, kind) in &missing {
            shown.push((host.clone(), kind.clone(), "$".into()));
        }
        let sent: Vec<_> = mapping
            .iter()
            .filter(|(host, f)| !missing.contains(&(host.clone(), f.discovery_type.clone())))
            .map(|(_, f)| (*f).clone())
            .collect();
        let report = roundtrip::compare(&Rules::shipped(), &sent, &hosts, &collected).unwrap();
        for payload in &report.payloads {
            for d in &payload.differences {
                shown.push((
                    payload.host.clone(),
                    payload.discovery_type.clone(),
                    d.path.clone(),
                ));
            }
        }
        for (host, kind, path) in &shown {
            assert!(
                listed
                    .iter()
                    .any(|(h, k, p)| h == host && k == kind && (covers(p, path) || path == "$")),
                "{dir}: {host} {kind} {path} differs, and the header does not list it\n{}",
                report.text()
            );
        }
        for (host, kind, path) in &listed {
            assert!(
                shown
                    .iter()
                    .any(|(h, k, p)| h == host && k == kind && (covers(path, p) || p == "$")),
                "{dir}: the header lists {host} {kind} {path}, and it does not differ"
            );
        }
    }
}
