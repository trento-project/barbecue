// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue coverage`: the checks catalog, the matrix and the exit codes, with a fake
//! executor in place of `docker compose exec`.

use barbecue::cli::coverage::{
    Check, Fact, Gatherer, Outcome, agent_outcome, gather_argv, image_catalog_source, load_catalog,
    matrix,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

fn fixtures() -> &'static Path {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/checks"
    ))
}

#[test]
fn the_catalog_parses_two_real_checks_of_1_4_0() {
    let checks = load_catalog(fixtures()).unwrap();
    let ids: Vec<&str> = checks.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["33B87B", "3AA324"]);

    let package = &checks[0];
    assert_eq!(
        package.facts,
        [Fact {
            name: "compare_supportutils_plugin_ha_sap".into(),
            gatherer: "package_version".into(),
            argument: Some("supportutils-plugin-ha-sap,0.0.1".into()),
        }]
    );
    assert_eq!(package.when, None);
    assert_eq!(package.metadata["cluster_type"], "ascs_ers");
    assert_eq!(package.metadata["target_type"], "cluster");

    let systemd = &checks[1];
    assert_eq!(
        systemd.facts,
        [
            Fact {
                name: "cluster_sids".into(),
                gatherer: "ascsers_cluster@v1".into(),
                argument: None,
            },
            Fact {
                name: "service_sapping".into(),
                gatherer: "systemd@v2".into(),
                argument: Some("sapping.service".into()),
            },
            Fact {
                name: "service_sappong".into(),
                gatherer: "systemd@v2".into(),
                argument: Some("sappong.service".into()),
            },
        ]
    );
    assert_eq!(
        systemd.metadata["filesystem_type"],
        serde_json::json!(["simple_mount", "mixed_fs_types"])
    );
}

#[test]
fn a_check_level_when_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("AAAAAA.yaml"),
        "id: AAAAAA\nwhen: env.provider == \"azure\"\nfacts:\n  - name: n\n    gatherer: sysctl@v1\n    argument: vm.swappiness\n",
    )
    .unwrap();
    let checks = load_catalog(dir.path()).unwrap();
    assert_eq!(checks[0].when.as_deref(), Some("env.provider == \"azure\""));
    assert!(checks[0].metadata.is_empty());
}

#[test]
fn a_broken_check_file_is_an_error_that_names_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("BROKEN.yaml"), "id: [unclosed\n").unwrap();
    let error = load_catalog(dir.path()).unwrap_err();
    assert!(format!("{error:#}").contains("BROKEN.yaml"), "{error:#}");
    let empty = tempfile::tempdir().unwrap();
    assert!(load_catalog(empty.path()).is_err(), "an empty catalog");
}

/// Answers from a table keyed by `host gatherer argument`, and counts the calls.
#[derive(Default)]
struct Fake {
    errors: BTreeMap<String, String>,
    no_value: Vec<String>,
    broken: bool,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn failing(mut self, key: &str, message: &str) -> Fake {
        self.errors.insert(key.into(), message.into());
        self
    }

    /// The agent exits 0 but logs "No value gathered" for this fact.
    fn empty(mut self, key: &str) -> Fake {
        self.no_value.push(key.into());
        self
    }
}

impl Gatherer for Fake {
    fn gather(
        &self,
        host: &str,
        gatherer: &str,
        argument: Option<&str>,
    ) -> anyhow::Result<Outcome> {
        anyhow::ensure!(!self.broken, "docker is not running");
        let key = format!("{host} {gatherer} {}", argument.unwrap_or("-"));
        self.calls.lock().unwrap().push(key.clone());
        if self.no_value.contains(&key) {
            return Ok(Outcome::NoValue);
        }
        Ok(match self.errors.get(&key) {
            Some(message) => Outcome::Error(message.clone()),
            None => Outcome::Ok,
        })
    }
}

fn check(id: &str, facts: &[(&str, &str, Option<&str>)]) -> Check {
    Check {
        id: id.into(),
        facts: facts
            .iter()
            .map(|(name, gatherer, argument)| Fact {
                name: (*name).into(),
                gatherer: (*gatherer).into(),
                argument: argument.map(Into::into),
            })
            .collect(),
        when: None,
        metadata: BTreeMap::new(),
    }
}

/// check, host, gatherers, facts ok, facts with errors, first error
type RowTuple = (String, String, Vec<String>, usize, usize, Option<String>);

fn hosts() -> Vec<String> {
    vec!["node01".into(), "node02".into()]
}

#[test]
fn the_matrix_has_one_row_per_check_and_host() {
    let checks = [
        check(
            "AAA111",
            &[
                ("a", "package_version@v1", Some("pacemaker")),
                ("b", "systemd@v2", Some("pacemaker.service")),
            ],
        ),
        check("BBB222", &[("c", "cibadmin@v1", None)]),
    ];
    let fake = Fake::default().failing(
        "node02 package_version@v1 pacemaker",
        "package pacemaker is not installed",
    );
    let report = matrix(&checks, &hosts(), &fake).unwrap();
    let rows: Vec<RowTuple> = report
        .rows
        .iter()
        .map(|r| {
            (
                r.check.clone(),
                r.host.clone(),
                r.gatherers.clone(),
                r.facts_ok,
                r.facts_with_errors,
                r.first_error.clone(),
            )
        })
        .collect();
    let gatherers = vec!["package_version@v1".to_string(), "systemd@v2".to_string()];
    assert_eq!(
        rows,
        [
            (
                "AAA111".into(),
                "node01".into(),
                gatherers.clone(),
                2,
                0,
                None
            ),
            (
                "AAA111".into(),
                "node02".into(),
                gatherers,
                1,
                1,
                Some("a: package pacemaker is not installed".into())
            ),
            (
                "BBB222".into(),
                "node01".into(),
                vec!["cibadmin@v1".into()],
                1,
                0,
                None
            ),
            (
                "BBB222".into(),
                "node02".into(),
                vec!["cibadmin@v1".into()],
                1,
                0,
                None
            ),
        ]
    );
    assert_eq!((report.checks, report.covered), (2, 2));
    assert!(report.uncovered.is_empty());
    assert_eq!(report.exit_code(), 0);
    let text = report.text();
    assert!(
        text.contains(
            "2 of 2 checks have a host with zero gathering errors and zero facts without value"
        ),
        "{text}"
    );
    assert!(
        text.contains("a: package pacemaker is not installed"),
        "{text}"
    );
}

#[test]
fn a_check_that_fails_on_every_host_exits_1() {
    let checks = [
        check("AAA111", &[("a", "sysctl@v1", Some("vm.swappiness"))]),
        check("BBB222", &[("b", "hosts@v1", Some("node01"))]),
    ];
    let fake = Fake::default()
        .failing("node01 hosts@v1 node01", "no hosts entry")
        .failing("node02 hosts@v1 node01", "no hosts entry");
    let report = matrix(&checks, &hosts(), &fake).unwrap();
    assert_eq!((report.checks, report.covered), (2, 1));
    assert_eq!(report.uncovered, ["BBB222"]);
    assert_eq!(report.exit_code(), 1);
    assert!(report.text().contains(
        "1 of 2 checks have a host with zero gathering errors and zero facts without value"
    ));
}

#[test]
fn no_value_has_its_own_column_and_fails_the_gate_like_an_error() {
    let checks = [
        check(
            "AAA111",
            &[("a", "sudoers@v1", None), ("b", "hosts@v1", None)],
        ),
        check("BBB222", &[("c", "sysctl@v1", Some("vm.swappiness"))]),
    ];
    let fake = Fake::default()
        .empty("node01 sudoers@v1 -")
        .empty("node02 sudoers@v1 -")
        .empty("node01 sysctl@v1 vm.swappiness");
    let report = matrix(&checks, &hosts(), &fake).unwrap();
    let counts: Vec<(&str, &str, usize, usize, usize)> = report
        .rows
        .iter()
        .map(|r| {
            (
                r.check.as_str(),
                r.host.as_str(),
                r.facts_ok,
                r.facts_with_errors,
                r.facts_no_value,
            )
        })
        .collect();
    assert_eq!(
        counts,
        [
            ("AAA111", "node01", 1, 0, 1),
            ("AAA111", "node02", 1, 0, 1),
            ("BBB222", "node01", 0, 0, 1),
            ("BBB222", "node02", 1, 0, 0),
        ]
    );
    assert_eq!(report.uncovered, ["AAA111"]);
    assert_eq!(report.exit_code(), 1);
    let text = report.text();
    assert!(text.contains("NO VALUE"), "{text}");
    assert!(
        text.contains(
            "1 of 2 checks have a host with zero gathering errors and zero facts without value"
        ),
        "{text}"
    );
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["rows"][0]["facts_no_value"], 1);
}

#[test]
fn a_setup_error_stops_the_matrix() {
    let checks = [check("AAA111", &[("a", "sysctl@v1", None)])];
    let fake = Fake {
        broken: true,
        ..Fake::default()
    };
    let error = matrix(&checks, &hosts(), &fake).unwrap_err();
    assert!(format!("{error:#}").contains("docker is not running"));
    assert!(matrix(&checks, &[], &Fake::default()).is_err(), "no hosts");
}

#[test]
fn gatherer_versions_pass_as_written_and_each_fact_runs_once_per_host() {
    let checks = [
        check("AAA111", &[("a", "package_version", Some("sbd,1.4.0"))]),
        check("BBB222", &[("b", "package_version", Some("sbd,1.4.0"))]),
        check("CCC333", &[("c", "systemd@v2", Some("sbd.service"))]),
    ];
    let fake = Fake::default();
    matrix(&checks, &hosts(), &fake).unwrap();
    let mut calls = fake.calls.lock().unwrap().clone();
    calls.sort();
    assert_eq!(
        calls,
        [
            "node01 package_version sbd,1.4.0",
            "node01 systemd@v2 sbd.service",
            "node02 package_version sbd,1.4.0",
            "node02 systemd@v2 sbd.service",
        ]
    );
}

#[test]
fn the_agent_output_gives_the_outcome() {
    let ok = "2026-11-27 18:00:00 INFO Starting facts gathering process gatherer=systemd version=v2\n2026-11-27 18:00:00 INFO Gathered fact gatherer=systemd@v2 argument=pacemaker.service\n2026-11-27 18:00:00 INFO {\"active_state\": \"active\"}\n";
    assert_eq!(agent_outcome(Some(0), ok, "").unwrap(), Outcome::Ok);

    let failed = "2026-11-27 18:00:00 INFO Starting facts gathering process gatherer=package_version\n2026-11-27 18:00:00 ERROR Error while fetching package version error=fact gathering error: x\n2026-11-27 18:00:00 ERROR Error gathering fact gatherer=package_version@v1 argument=pacemaker\n2026-11-27 18:00:00 ERROR fact gathering error: package-version-rpm-cmd-error - error while fetching package version: package pacemaker is not installed\nexit status 1\n";
    assert_eq!(
        agent_outcome(Some(1), failed, "").unwrap(),
        Outcome::Error(
            "fact gathering error: package-version-rpm-cmd-error - error while fetching package version: package pacemaker is not installed exit status 1".into()
        )
    );

    // Agent v3.2.0 cmd/facts.go: a gatherer that returns no fact exits 0 with this line.
    let empty = "2026-11-27 18:00:00 INFO Starting facts gathering process gatherer=sudoers\n2026-11-27 18:00:00 INFO Requested facts gathered gatherer=sudoers\n2026-11-27 18:00:00 INFO No value gathered gatherer=sudoers argument=\n";
    assert_eq!(agent_outcome(Some(0), empty, "").unwrap(), Outcome::NoValue);

    // docker itself failed: no agent log line, so it is a setup error.
    let error = agent_outcome(Some(1), "", "service \"node03\" is not running\n").unwrap_err();
    assert!(format!("{error:#}").contains("node03"), "{error:#}");
    assert!(agent_outcome(None, "", "").is_err(), "killed by a signal");
}

#[test]
fn gather_runs_the_agent_through_compose_exec() {
    assert_eq!(
        gather_argv(
            "barbecue-c1",
            "node01",
            "package_version@v1",
            Some("pacemaker")
        ),
        [
            "compose",
            "-p",
            "barbecue-c1",
            "exec",
            "-T",
            "node01",
            "trento-agent",
            "facts",
            "gather",
            "--gatherer",
            "package_version@v1",
            "--argument",
            "pacemaker",
        ]
    );
    let without = gather_argv("barbecue-c1", "node02", "ascsers_cluster@v1", None);
    assert_eq!(
        without.last().map(String::as_str),
        Some("ascsers_cluster@v1")
    );
}

#[test]
fn the_catalog_of_a_checks_image_comes_from_its_virtual_root() {
    // trento-checks 1.4.0 keeps the catalog in /virtualroot/usr/share/trento/checks. Its
    // entrypoint, trento-install-checks, copies it to /usr/share/trento/checks, which does
    // not exist in the image itself.
    assert_eq!(
        image_catalog_source("c0ffee"),
        "c0ffee:/virtualroot/usr/share/trento/checks/."
    );
}

#[test]
fn the_scratch_folder_is_private_unique_and_removed_on_drop() {
    use std::os::unix::fs::PermissionsExt;
    let a = barbecue::cli::coverage::scratch_dir().unwrap();
    let b = barbecue::cli::coverage::scratch_dir().unwrap();
    assert_ne!(a.path(), b.path());
    for dir in [&a, &b] {
        let name = dir
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with("barbecue-checks-"), "{name}");
        let mode = std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{}", dir.path().display());
    }
    let (path_a, path_b) = (a.path().to_path_buf(), b.path().to_path_buf());
    drop(a);
    assert!(!path_a.exists());
    assert!(path_b.exists());
    drop(b);
    assert!(!path_b.exists());
}

// Where a check applies: the environment that web 3.2.0 sends to wanda 2.2.0 for each target,
// with `target_type`, and wanda's metadata match (`Wanda.Catalog.match_metadata`).

use barbecue::cli::coverage::{
    Env, Report, applies, expected_app_instances, host_envs, load_allowlist, matrix_where,
    missing_app_instances, missing_envs, union,
};
use serde_json::json;
use std::collections::BTreeSet;

fn env(pairs: &[(&str, &str)]) -> Env {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn with_metadata(id: &str, metadata: serde_json::Value) -> Check {
    let mut c = check(id, &[("a", "sysctl@v1", None)]);
    c.metadata = serde_json::from_value(metadata).unwrap();
    c
}

#[test]
fn a_check_applies_when_each_key_of_the_env_matches_its_metadata() {
    let scale_up = env(&[
        ("target_type", "cluster"),
        ("cluster_type", "hana_scale_up"),
        ("provider", "aws"),
        ("architecture_type", "classic"),
        ("hana_scenario", "performance_optimized"),
    ]);
    // A list matches any of its items, a text only itself.
    let listed = with_metadata(
        "AAA111",
        json!({"target_type": "cluster", "cluster_type": ["hana_scale_up", "ascs_ers"],
               "architecture_type": ["angi", "classic"]}),
    );
    assert!(applies(&listed, &scale_up));
    let angi = with_metadata(
        "BBB222",
        json!({"target_type": "cluster", "cluster_type": "hana_scale_up", "architecture_type": "angi"}),
    );
    assert!(!applies(&angi, &scale_up));
    // A metadata key that the env does not have does not matter (ensa_version on HANA), and
    // an env key that the metadata does not have matches anything (provider).
    let ascs_keys = with_metadata(
        "CCC333",
        json!({"target_type": "cluster", "cluster_type": ["hana_scale_up"], "ensa_version": ["ensa2"]}),
    );
    assert!(applies(&ascs_keys, &scale_up));
    let azure = with_metadata(
        "DDD444",
        json!({"target_type": "cluster", "provider": ["azure", "kvm"]}),
    );
    assert!(!applies(&azure, &scale_up));
    // A host check does not apply to a cluster target, a cluster check not to a host.
    let host_check = with_metadata("EEE555", json!({"target_type": "host"}));
    assert!(!applies(&host_check, &scale_up));
    let host = env(&[("target_type", "host"), ("provider", "aws")]);
    assert!(applies(&host_check, &host));
    assert!(!applies(&listed, &host));
    // A check without metadata applies everywhere.
    assert!(applies(&check("FFF666", &[]), &host));
}

/// Web 3.2.0 answers for a landscape with a classic HANA scale-up cluster, an ASCS/ERS
/// cluster, and an application server outside every cluster.
fn web_landscape() -> (
    Vec<serde_json::Value>,
    Vec<serde_json::Value>,
    Vec<serde_json::Value>,
) {
    let hosts = vec![
        json!({"id": "h1", "hostname": "vmhdb01", "cluster_id": "c-hana", "provider": "aws", "arch": "x86_64"}),
        json!({"id": "h2", "hostname": "vmhdb02", "cluster_id": "c-hana", "provider": "aws", "arch": "x86_64"}),
        json!({"id": "n1", "hostname": "vmnw01", "cluster_id": "c-nw", "provider": "aws", "arch": "x86_64"}),
        json!({"id": "n2", "hostname": "vmnw02", "cluster_id": "c-nw", "provider": "aws", "arch": "x86_64"}),
        json!({"id": "a1", "hostname": "vmapp01", "cluster_id": null, "provider": "aws", "arch": "x86_64"}),
    ];
    let clusters = vec![
        json!({"id": "c-hana", "name": "hana", "type": "hana_scale_up", "provider": "aws",
               "details": {"architecture_type": "classic", "hana_scenario": "performance_optimized"},
               "sap_instances": [{"sid": "HDD", "instance_number": "10"}], "additional_sids": []}),
        json!({"id": "c-nw", "name": "nw", "type": "ascs_ers", "provider": "aws",
               "details": {"sap_systems": [{"sid": "NWD", "filesystem_resource_based": true}]},
               "sap_instances": [{"sid": "NWD", "instance_number": "00"}, {"sid": "NWD", "instance_number": "10"}],
               "additional_sids": ["NWD"]}),
    ];
    let sap_systems = vec![json!({"id": "s1", "sid": "NWD", "ensa_version": "ensa1",
    "application_instances": [
        {"host_id": "n1", "sid": "NWD", "instance_number": "00"},
        {"host_id": "n2", "sid": "NWD", "instance_number": "10"},
        {"host_id": "a1", "sid": "NWD", "instance_number": "01"}
    ]})];
    (hosts, clusters, sap_systems)
}

#[test]
fn each_host_gets_the_env_of_its_cluster_and_its_own_host_env() {
    let (hosts, clusters, sap_systems) = web_landscape();
    let envs = host_envs(&hosts, &clusters, &sap_systems);
    let host_env = env(&[
        ("target_type", "host"),
        ("arch", "x86_64"),
        ("provider", "aws"),
    ]);
    assert_eq!(
        envs["vmhdb01"],
        [
            env(&[
                ("target_type", "cluster"),
                ("cluster_type", "hana_scale_up"),
                ("provider", "aws"),
                ("architecture_type", "classic"),
                ("hana_scenario", "performance_optimized"),
            ]),
            host_env.clone(),
        ]
    );
    assert_eq!(
        envs["vmnw02"],
        [
            env(&[
                ("target_type", "cluster"),
                ("cluster_type", "ascs_ers"),
                ("provider", "aws"),
                ("ensa_version", "ensa1"),
                ("filesystem_type", "resource_managed"),
            ]),
            host_env.clone(),
        ]
    );
    assert_eq!(envs["vmapp01"], [host_env]);
}

#[test]
fn the_cluster_env_follows_the_rules_of_web() {
    let (hosts, mut clusters, mut sap_systems) = web_landscape();
    // No architecture: classic. No scenario: unknown.
    clusters[0]["details"] = json!({});
    // Two file system types: mixed. Two ENSA versions among the clustered instances: mixed.
    clusters[1]["details"]["sap_systems"] = json!([
        {"sid": "NWD", "filesystem_resource_based": true},
        {"sid": "NWE", "filesystem_resource_based": false}
    ]);
    sap_systems.push(json!({"id": "s2", "sid": "NWD", "ensa_version": "ensa2",
        "application_instances": [{"host_id": "n2", "sid": "NWD", "instance_number": "10"}]}));
    // An ENSA version of an instance that the cluster does not hold does not count.
    sap_systems.push(json!({"id": "s3", "sid": "NWD", "ensa_version": "no_ensa",
        "application_instances": [{"host_id": "a1", "sid": "NWD", "instance_number": "01"}]}));
    let envs = host_envs(&hosts, &clusters, &sap_systems);
    assert_eq!(envs["vmhdb02"][0]["architecture_type"], "classic");
    assert_eq!(envs["vmhdb02"][0]["hana_scenario"], "unknown");
    assert_eq!(envs["vmnw01"][0]["filesystem_type"], "mixed_fs_types");
    assert_eq!(envs["vmnw01"][0]["ensa_version"], "mixed_versions");

    // A scale-out cluster has no scenario in its env. No clustered SAP system: unknown ENSA.
    clusters[0]["type"] = json!("hana_scale_out");
    clusters[0]["details"] =
        json!({"architecture_type": "angi", "hana_scenario": "performance_optimized"});
    let envs = host_envs(&hosts, &clusters, &[]);
    assert_eq!(
        envs["vmhdb01"][0],
        env(&[
            ("target_type", "cluster"),
            ("cluster_type", "hana_scale_out"),
            ("provider", "aws"),
            ("architecture_type", "angi"),
        ])
    );
    assert_eq!(envs["vmnw01"][0]["ensa_version"], "unknown");
}

fn scale_up_envs() -> BTreeMap<String, Vec<Env>> {
    let cluster = env(&[
        ("target_type", "cluster"),
        ("cluster_type", "hana_scale_up"),
        ("provider", "kvm"),
        ("architecture_type", "classic"),
        ("hana_scenario", "performance_optimized"),
    ]);
    let host = env(&[("target_type", "host"), ("provider", "kvm")]);
    BTreeMap::from([
        ("node01".to_string(), vec![cluster.clone(), host.clone()]),
        ("node02".to_string(), vec![host]),
    ])
}

/// A check counts as covered only on a host where it applies. A check that applies to no host
/// of the landscape is listed apart. It fails the run unless the allowlist names it.
#[test]
fn the_matrix_counts_a_check_only_where_it_applies() {
    let mut classic = check("AAA111", &[("a", "sbd_dump@v1", None)]);
    classic.metadata = serde_json::from_value(
        json!({"target_type": "cluster", "cluster_type": "hana_scale_up", "architecture_type": "classic"}),
    )
    .unwrap();
    let mut angi = check("BBB222", &[("b", "sysctl@v1", None)]);
    angi.metadata = serde_json::from_value(
        json!({"target_type": "cluster", "cluster_type": "hana_scale_up", "architecture_type": "angi"}),
    )
    .unwrap();
    let mut host_check = check("CCC333", &[("c", "saptune@v1", Some("status"))]);
    host_check.metadata = serde_json::from_value(json!({"target_type": "host"})).unwrap();
    let checks = [classic, angi, host_check];
    // AAA111 is clean only on node02, where it does not apply.
    let fake = Fake::default().failing("node01 sbd_dump@v1 -", "no sbd device");
    let report = matrix_where(&checks, &hosts(), Some(&scale_up_envs()), &fake).unwrap();
    let applies: Vec<(&str, &str, Option<bool>)> = report
        .rows
        .iter()
        .map(|r| (r.check.as_str(), r.host.as_str(), r.applies))
        .collect();
    assert_eq!(
        applies,
        [
            ("AAA111", "node01", Some(true)),
            ("AAA111", "node02", Some(false)),
            ("BBB222", "node01", Some(false)),
            ("BBB222", "node02", Some(false)),
            ("CCC333", "node01", Some(true)),
            ("CCC333", "node02", Some(true)),
        ]
    );
    assert_eq!(report.uncovered, ["AAA111"]);
    assert_eq!(report.not_applicable, ["BBB222"]);
    assert_eq!((report.checks, report.covered), (3, 1));
    assert_eq!(report.exit_code(), 1);
    assert!(
        report.summary().contains("1 of 2 checks that apply here"),
        "{}",
        report.summary()
    );
    assert!(
        report.summary().contains("1 check applies to no host"),
        "{}",
        report.summary()
    );
    let mut fixed =
        matrix_where(&checks, &hosts(), Some(&scale_up_envs()), &Fake::default()).unwrap();
    assert_eq!(fixed.exit_code(), 1, "BBB222 applies to no host");
    assert_eq!(fixed.unexpected_not_applicable(), ["BBB222"]);
    assert!(fixed.summary().contains("BBB222"), "{}", fixed.summary());
    fixed.allow_not_applicable(&BTreeSet::from(["BBB222".to_string()]));
    assert_eq!(fixed.exit_code(), 0, "the allowlist names BBB222");
    // Without envs every row may count, as before.
    let unknown = matrix_where(&checks, &hosts(), None, &fake).unwrap();
    assert!(unknown.rows.iter().all(|r| r.applies.is_none()));
    assert!(unknown.not_applicable.is_empty());
    assert_eq!(unknown.covered, 3);
}

fn report(landscape: &str, rows: &[(&str, &str, bool, usize)]) -> Report {
    let json_rows: Vec<serde_json::Value> = rows
        .iter()
        .map(|(check, host, applies, errors)| {
            json!({"check": check, "host": host, "gatherers": ["x@v1"], "applies": applies,
                   "facts_ok": 1, "facts_with_errors": errors, "facts_no_value": 0, "first_error": null})
        })
        .collect();
    serde_json::from_value(
        json!({"landscape": landscape, "rows": json_rows, "checks": 0,
        "covered": 0, "uncovered": [], "not_applicable": []}),
    )
    .unwrap()
}

/// The union of the reports of several landscapes: a check is covered when one landscape has a
/// clean host where it applies.
#[test]
fn the_union_covers_a_check_clean_on_one_landscape_where_it_applies() {
    let aws = report(
        "aws-landscape",
        &[
            ("AAA111", "vmhdb01", true, 1),
            ("BBB222", "vmhdb01", true, 1),
            ("CCC333", "vmhdb01", false, 0),
            ("DDD444", "vmhdb01", false, 0),
        ],
    );
    let angi = report(
        "hana-scale-up-angi",
        &[
            ("AAA111", "vmangi01", true, 0),
            ("BBB222", "vmangi01", false, 0),
            ("CCC333", "vmangi01", true, 0),
            ("DDD444", "vmangi01", false, 0),
        ],
    );
    let all = union(
        &[aws, angi],
        &ids(&["AAA111", "BBB222", "CCC333", "DDD444"]),
        &BTreeSet::new(),
    )
    .unwrap();
    let rows: Vec<(&str, Vec<&str>, Vec<&str>)> = all
        .checks
        .iter()
        .map(|c| {
            (
                c.check.as_str(),
                c.applies_on.iter().map(String::as_str).collect(),
                c.clean_on.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                "AAA111",
                vec!["aws-landscape", "hana-scale-up-angi"],
                vec!["hana-scale-up-angi/vmangi01"]
            ),
            ("BBB222", vec!["aws-landscape"], vec![]),
            (
                "CCC333",
                vec!["hana-scale-up-angi"],
                vec!["hana-scale-up-angi/vmangi01"]
            ),
            ("DDD444", vec![], vec![]),
        ]
    );
    assert_eq!(all.covered, ["AAA111", "CCC333"]);
    assert_eq!(all.uncovered, ["BBB222"]);
    assert_eq!(all.not_applicable, ["DDD444"]);
    assert_eq!(all.unexpected_not_applicable, ["DDD444"]);
    assert_eq!(all.exit_code(), 1);
    let text = all.text();
    assert!(text.contains("aws-landscape, hana-scale-up-angi"), "{text}");
    assert!(
        text.contains("2 of 3 checks that apply to a landscape have a clean host there"),
        "{text}"
    );
    // A report without envs cannot say where a check applies.
    let mut blind = report("x", &[("AAA111", "h", true, 0)]);
    blind.rows[0].applies = None;
    assert!(union(&[blind], &ids(&["AAA111"]), &BTreeSet::new()).is_err());
}

/// `barbecue coverage --merge <report.json>...` prints the union of saved `--json` reports
/// without a stack, and exits 1 while a check that applies somewhere has no clean host.
#[test]
fn the_cli_merges_saved_reports() {
    let dir = tempfile::tempdir().unwrap();
    let aws = report(
        "aws-landscape",
        &[("33B87B", "vmnw01", true, 1), ("3AA324", "vmnw01", true, 0)],
    );
    let angi = report(
        "hana-scale-up-angi",
        &[
            ("33B87B", "vmangi01", true, 0),
            ("3AA324", "vmangi01", false, 0),
        ],
    );
    let paths: Vec<std::path::PathBuf> = [("aws.json", &aws), ("angi.json", &angi)]
        .iter()
        .map(|(name, r)| {
            let path = dir.path().join(name);
            std::fs::write(&path, serde_json::to_string(r).unwrap()).unwrap();
            path
        })
        .collect();
    let allow = dir.path().join("allow.yaml");
    std::fs::write(&allow, "not_applicable: []\n").unwrap();
    let run = |files: &[&std::path::Path], json: bool| {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_barbecue"));
        cmd.arg("coverage")
            .arg("--allow-not-applicable")
            .arg(&allow)
            .arg("--checks")
            .arg(fixtures());
        cmd.arg("--merge").args(files);
        if json {
            cmd.arg("--json");
        }
        cmd.output().unwrap()
    };
    let both = run(&[&paths[0], &paths[1]], false);
    let text = String::from_utf8_lossy(&both.stdout);
    assert_eq!(both.status.code(), Some(0), "{text}");
    assert!(text.contains("hana-scale-up-angi/vmangi01"), "{text}");
    // A report of another catalog is a setup error.
    let other = report("other", &[("33B87B", "h", true, 0)]);
    let other_path = dir.path().join("other.json");
    std::fs::write(&other_path, serde_json::to_string(&other).unwrap()).unwrap();
    assert_eq!(run(&[&paths[0], &other_path], false).status.code(), Some(2));
    let json = run(&[&paths[0]], true);
    assert_eq!(json.status.code(), Some(1));
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["uncovered"], json!(["33B87B"]));
    // A file that is not a report is a setup error.
    std::fs::write(dir.path().join("bad.json"), "{}").unwrap();
    let bad = run(&[&dir.path().join("bad.json")], false);
    assert_eq!(bad.status.code(), Some(2));
}

/// A host of a cluster in the model that web gives no cluster env, or a host that web does not
/// know, would make every cluster check "apply to no host". Such hosts are listed and fail the
/// run.
#[test]
fn a_clustered_host_without_a_cluster_env_is_listed() {
    let envs = scale_up_envs();
    let hosts = vec![
        "node01".to_string(),
        "node02".to_string(),
        "node03".to_string(),
    ];
    let clustered = BTreeSet::from(["node01".to_string(), "node02".to_string()]);
    let missing = missing_envs(&hosts, &clustered, &envs);
    assert_eq!(missing.len(), 2, "{missing:?}");
    assert!(
        missing[0].starts_with("node02: ") && missing[0].contains("cluster"),
        "{missing:?}"
    );
    assert!(
        missing[1].starts_with("node03: ") && missing[1].contains("web"),
        "{missing:?}"
    );
    // A host outside every cluster needs its host env only.
    let lone = BTreeSet::from(["node01".to_string()]);
    assert!(missing_envs(&hosts[..2], &lone, &envs).is_empty());

    let checks = [check("AAA111", &[("a", "sysctl@v1", None)])];
    let mut report = matrix_where(&checks, &hosts[..2], Some(&envs), &Fake::default()).unwrap();
    assert_eq!(report.exit_code(), 0);
    report.missing_envs = missing;
    assert_eq!(report.exit_code(), 1);
    assert!(report.summary().contains("node02"), "{}", report.summary());
}

/// The allowlist of checks that may apply to no landscape: each entry has an id and a reason.
#[test]
fn the_allowlist_needs_a_reason_for_each_check() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("allow.yaml");
    std::fs::write(
        &path,
        "not_applicable:\n  - { id: 0D636F, reason: needs ENSA2 }\n  - { id: \"1E91FF\", reason: needs simple mounts }\n",
    )
    .unwrap();
    let allow = load_allowlist(&path).unwrap();
    assert_eq!(
        allow.ids(),
        BTreeSet::from(["0D636F".to_string(), "1E91FF".to_string()])
    );
    std::fs::write(&path, "not_applicable: []\n").unwrap();
    assert!(load_allowlist(&path).unwrap().ids().is_empty());
    for bad in [
        "not_applicable:\n  - { id: 0D636F, reason: \"\" }\n",
        "not_applicable:\n  - { id: 0D636F }\n",
        "not_applicable:\n  - { id: 0D636F, reason: a }\n  - { id: 0D636F, reason: b }\n",
        "allowed: []\n",
    ] {
        std::fs::write(&path, bad).unwrap();
        assert!(load_allowlist(&path).is_err(), "{bad}");
    }
    assert!(load_allowlist(&dir.path().join("missing.yaml")).is_err());
}

/// The union fails on a check that applies to no landscape unless the allowlist names it, and
/// on an allowlist entry that applies after all: the list must stay true.
#[test]
fn the_union_checks_the_allowlist_both_ways() {
    let aws = report(
        "aws-landscape",
        &[
            ("AAA111", "vmhdb01", true, 0),
            ("DDD444", "vmhdb01", false, 0),
        ],
    );
    let none = BTreeSet::new();
    let two = ids(&["AAA111", "DDD444"]);
    let strict = union(std::slice::from_ref(&aws), &two, &none).unwrap();
    assert_eq!(strict.unexpected_not_applicable, ["DDD444"]);
    assert_eq!(strict.exit_code(), 1);
    assert!(strict.summary().contains("DDD444"), "{}", strict.summary());
    let allowed = BTreeSet::from(["DDD444".to_string()]);
    let ok = union(std::slice::from_ref(&aws), &two, &allowed).unwrap();
    assert!(ok.unexpected_not_applicable.is_empty());
    assert_eq!(ok.exit_code(), 0, "{}", ok.summary());
    let stale = BTreeSet::from(["DDD444".to_string(), "AAA111".to_string()]);
    let stale = union(std::slice::from_ref(&aws), &two, &stale).unwrap();
    assert_eq!(stale.stale_allowed, ["AAA111"]);
    assert_eq!(stale.exit_code(), 1);
    assert!(stale.summary().contains("AAA111"), "{}", stale.summary());
    // A report with hosts that had no envs cannot count.
    let mut half = aws;
    half.missing_envs = vec!["vmhdb02: no cluster env".into()];
    let error = union(&[half], &two, &allowed).unwrap_err();
    assert!(format!("{error:#}").contains("vmhdb02"), "{error:#}");
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

/// The union needs the catalog: every report must carry exactly its checks, so a report of
/// another catalog, or one that lost checks, is refused, and a check that no report has
/// cannot go unnoticed.
#[test]
fn the_union_checks_the_reports_against_the_catalog() {
    let full = report(
        "aws-landscape",
        &[
            ("AAA111", "vmhdb01", true, 0),
            ("BBB222", "vmhdb01", true, 0),
        ],
    );
    let catalog = ids(&["AAA111", "BBB222"]);
    let none = BTreeSet::new();
    let all = union(std::slice::from_ref(&full), &catalog, &none).unwrap();
    assert_eq!(all.covered, ["AAA111", "BBB222"]);
    // The catalog has a check that the report lacks.
    let bigger = ids(&["AAA111", "BBB222", "CCC333"]);
    let error = union(std::slice::from_ref(&full), &bigger, &none).unwrap_err();
    assert!(format!("{error:#}").contains("CCC333"), "{error:#}");
    // The report has a check that the catalog lacks.
    let smaller = ids(&["AAA111"]);
    let error = union(std::slice::from_ref(&full), &smaller, &none).unwrap_err();
    assert!(format!("{error:#}").contains("BBB222"), "{error:#}");
    // The catalog that the report names wins over its rows.
    let mut named = full;
    named.catalog = ids(&["AAA111", "BBB222", "CCC333"]);
    assert!(union(&[named], &catalog, &none).is_err());
}

/// A run records its catalog, so `--merge` can compare it.
#[test]
fn a_report_names_its_catalog() {
    let checks = [
        check("BBB222", &[("b", "sysctl@v1", None)]),
        check("AAA111", &[("a", "sysctl@v1", None)]),
    ];
    let report = matrix(&checks, &hosts(), &Fake::default()).unwrap();
    assert_eq!(report.catalog, ["BBB222", "AAA111"]);
}

/// Web gives an ASCS/ERS cluster its ENSA version from the SAP systems with an application
/// instance on its nodes. Those register from other payloads than the cluster, often later:
/// in CI run 46184881512 coverage read the env of netweaver_cluster 3 s after the hosts
/// registered, the ENSA version was still `unknown`, and no ASCS/ERS check applied. So a run
/// also waits until web lists every application instance that the model puts on a node of a
/// cluster. HANA instances do not count: no env reads them.
#[test]
fn the_application_instances_of_the_cluster_nodes_come_from_the_model() {
    // An imported instance has the features of its row in GetSystemInstanceList whose host is
    // its SAPLOCALHOST, as agent 3.2.0 detects the type (sapinstance.go detectType). A HANA
    // instance may be named <SID><nr>, like HDC10 of hana-scale-up-cost-opt.
    let imported = |name: &str, host: &str, features: &str| {
        json!({"name": name,
        "properties": [{"property": "SAPLOCALHOST", "propertytype": "Attribute", "value": host}],
        "system_instances": [
            {"hostname": "other", "instanceNr": 99, "features": "ABAP|GATEWAY"},
            {"hostname": host, "instanceNr": 0, "features": features}
        ]})
    };
    let model = json!({
        "hosts": [
            {"name": "nw1", "sap": {"systems": [{"sid": "NWD", "instances": [imported("ASCS00", "sapnwdas", "MESSAGESERVER|ENQUE")]}]}},
            {"name": "nw2", "sap": {"systems": [
                {"sid": "NWD", "instances": [imported("ERS10", "sapnwder", "ENQREP"), imported("HDB20", "nw2", "HDB|HDB_WORKER")]},
                {"sid": "QAS", "instances": [imported("QAS30", "nw2", "HDB|HDB_WORKER")]}
            ]}},
            {"name": "app", "sap": {"systems": [{"sid": "NWD", "instances": [imported("D01", "sapnwdpas", "ABAP|GATEWAY|ICMAN|IGS")]}]}},
            {"name": "hana", "sap": {"instances": [{"sid": "PRD", "number": "00", "features": "HDB|HDB_WORKER"}]}},
            {"name": "ha2", "sap": {"instances": [{"sid": "HA1", "number": "01", "features": "MESSAGESERVER|ENQUE"}]}}
        ],
        "clusters": [
            {"name": "nw", "nodes": ["nw1", "nw2"]},
            {"name": "hana", "nodes": ["hana", "ha2"]}
        ]
    });
    let expected = expected_app_instances(&model);
    let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    };
    assert_eq!(
        expected,
        BTreeMap::from([
            ("ha2".to_string(), pairs(&[("HA1", "01")])),
            ("nw1".to_string(), pairs(&[("NWD", "00")])),
            ("nw2".to_string(), pairs(&[("NWD", "10")])),
        ])
    );
}

#[test]
fn an_application_instance_that_web_does_not_list_yet_is_missing() {
    let expected = BTreeMap::from([
        (
            "nw1".to_string(),
            vec![("NWD".to_string(), "00".to_string())],
        ),
        (
            "nw2".to_string(),
            vec![("NWD".to_string(), "10".to_string())],
        ),
    ]);
    let hosts = vec![
        json!({"id": "id-nw1", "hostname": "nw1"}),
        json!({"id": "id-nw2", "hostname": "nw2"}),
    ];
    let systems = |instances: serde_json::Value| {
        vec![json!({"sid": "NWD", "application_instances": instances})]
    };
    // Web lists no SAP system yet.
    let missing = missing_app_instances(&expected, &hosts, &[]);
    assert_eq!(missing.len(), 2, "{missing:?}");
    assert!(
        missing[0].starts_with("nw1: ") && missing[0].contains("NWD") && missing[0].contains("00"),
        "{missing:?}"
    );
    // Instance 10 on the wrong host does not count.
    let wrong = systems(json!([
        {"host_id": "id-nw1", "sid": "NWD", "instance_number": "00"},
        {"host_id": "id-nw1", "sid": "NWD", "instance_number": "10"}
    ]));
    assert_eq!(missing_app_instances(&expected, &hosts, &wrong).len(), 1);
    let all = systems(json!([
        {"host_id": "id-nw1", "sid": "NWD", "instance_number": "00"},
        {"host_id": "id-nw2", "sid": "NWD", "instance_number": "10"}
    ]));
    assert!(missing_app_instances(&expected, &hosts, &all).is_empty());
    // A host that web does not know cannot have its instances listed.
    assert_eq!(missing_app_instances(&expected, &hosts[..1], &all).len(), 1);
}

/// The report keeps the envs that decided where each check applies.
#[test]
fn a_report_records_the_envs_it_used() {
    let checks = [check("AAA111", &[("a", "sysctl@v1", None)])];
    let envs = scale_up_envs();
    let report = matrix_where(&checks, &hosts(), Some(&envs), &Fake::default()).unwrap();
    assert_eq!(report.envs, envs);
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["envs"]["node01"][0]["cluster_type"], "hana_scale_up");
    let without = matrix_where(&checks, &hosts(), None, &Fake::default()).unwrap();
    assert!(
        serde_json::to_value(&without)
            .unwrap()
            .get("envs")
            .is_none()
    );
}

/// The instances a run waits for on the real landscapes: the ASCS and ERS of aws-landscape,
/// and none on hana-scale-up, whose only instance is HANA.
#[test]
fn the_landscapes_wait_for_their_ascs_and_ers_instances() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let load = |dir: &str| {
        barbecue_core::model::Scenario::load(&root.join(dir), &root.join("templates"), None)
            .unwrap()
            .model
    };
    let aws = expected_app_instances(&load("scenarios/photofinish/aws-landscape"));
    assert_eq!(
        aws,
        BTreeMap::from([
            (
                "vmnwdev01".to_string(),
                vec![("NWD".to_string(), "00".to_string())]
            ),
            (
                "vmnwdev02".to_string(),
                vec![("NWD".to_string(), "10".to_string())]
            ),
        ])
    );
    assert!(expected_app_instances(&load("scenarios/hana-scale-up")).is_empty());
    // CI run 46187459187: the HANA instances HDC10 and HDC20 of the cost-optimized landscape
    // are not named HDB, and web never lists them as application instances.
    assert!(
        expected_app_instances(&load("scenarios/photofinish/hana-scale-up-cost-opt")).is_empty()
    );
}
