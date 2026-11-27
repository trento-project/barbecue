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
