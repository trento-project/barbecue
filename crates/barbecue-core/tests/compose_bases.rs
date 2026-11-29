// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! A fleet composed from several bases at load time: `include:` in `scenario.yaml` appends the
//! hosts and clusters of sibling scenario folders to the model.

use barbecue_core::agent::agent_id_of;
use barbecue_core::model::Scenario;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A folder of scenario folders, and an empty template library next to them.
struct Bases {
    dir: tempfile::TempDir,
}

impl Bases {
    fn new() -> Bases {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("templates")).unwrap();
        std::fs::create_dir(dir.path().join("scenarios")).unwrap();
        Bases { dir }
    }

    fn write(&self, folder: &str, yaml: &str) -> &Bases {
        let path = self.folder(folder);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("scenario.yaml"), yaml).unwrap();
        self
    }

    fn folder(&self, folder: &str) -> PathBuf {
        self.dir.path().join("scenarios").join(folder)
    }

    fn templates(&self) -> PathBuf {
        self.dir.path().join("templates")
    }

    fn try_load(&self, folder: &str, salt: Option<&str>) -> anyhow::Result<Scenario> {
        Scenario::load(&self.folder(folder), &self.templates(), salt)
    }

    fn load(&self, folder: &str, salt: Option<&str>) -> Scenario {
        self.try_load(folder, salt)
            .unwrap_or_else(|e| panic!("{folder}: {e:#}"))
    }

    fn error(&self, folder: &str) -> String {
        match self.try_load(folder, None) {
            Ok(_) => panic!("{folder} loads"),
            Err(e) => format!("{e:#}"),
        }
    }
}

fn host<'m>(model: &'m Value, name: &str) -> &'m Value {
    model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == name)
        .unwrap_or_else(|| panic!("no host {name}"))
}

fn cluster<'m>(model: &'m Value, name: &str) -> &'m Value {
    model["clusters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no cluster {name}"))
}

fn names(model: &Value) -> Vec<&str> {
    model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["name"].as_str().unwrap())
        .collect()
}

fn ips(model: &Value) -> Vec<&str> {
    model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["ip"].as_str().unwrap())
        .collect()
}

fn paused(host: &Value) -> bool {
    host.pointer("/agent/running") == Some(&json!(false))
}

/// Base `extra` has one hand-made host of a HANA database in a cluster: every identity that
/// the loader fills.
const EXTRA: &str = "
hosts:
  - name: extra01
    ip: 172.31.0.11
    sap: { hana: { sid: PRD, instance: \"00\" } }
clusters:
  - name: extra_cluster
    nodes: [extra01]
";

#[test]
fn an_include_adds_paused_hosts() {
    let bases = Bases::new();
    bases.write("extra", EXTRA).write(
        "base",
        "
hosts:
  - name: base01
    ip: 172.31.0.11
  - name: base02
    ip: 172.31.0.12
include:
  - scenario: extra
",
    );
    let model = bases.load("base", None).model;
    assert_eq!(names(&model), ["base01", "base02", "extra01"]);
    assert!(paused(host(&model, "extra01")));
    assert!(!paused(host(&model, "base01")));
    assert!(!paused(host(&model, "base02")));
    assert_eq!(model["clusters"][0]["name"], "extra_cluster");
    assert!(model.get("include").is_none(), "the model keeps `include`");
}

#[test]
fn an_include_with_paused_false_runs_its_hosts() {
    let bases = Bases::new();
    bases.write("extra", EXTRA).write(
        "base",
        "
hosts:
  - name: base01
    ip: 172.31.0.11
include:
  - scenario: extra
    paused: false
",
    );
    let model = bases.load("base", None).model;
    assert_eq!(names(&model), ["base01", "extra01"]);
    assert!(!paused(host(&model, "extra01")));
}

#[test]
fn included_hosts_keep_their_own_identities() {
    let bases = Bases::new();
    bases
        .write("extra", EXTRA)
        .write(
            "pinned",
            "
hosts:
  - name: pinned01
    ip: 172.31.0.11
    machine_id: 0123456789abcdef0123456789abcdef
    agent: { force_id: 7d2c1b9e-0000-4000-8000-000000000001 }
clusters:
  - name: pinned_cluster
    nodes: [pinned01]
    authkey_hex: 00112233445566778899aabbccddeeff
",
        )
        .write(
            "base",
            "
hosts:
  - name: base01
    ip: 172.31.0.11
    sap: { hana: { sid: PRD, instance: \"00\" } }
include:
  - scenario: extra
  - scenario: pinned
",
        );
    let fleet = bases.load("base", None).model;
    let extra = bases.load("extra", None).model;
    let pinned = bases.load("pinned", None).model;

    let alone = host(&extra, "extra01");
    let included = host(&fleet, "extra01");
    assert_eq!(agent_id_of(included), agent_id_of(alone));
    assert_eq!(included["machine_id"], alone["machine_id"]);
    assert_eq!(
        included.pointer("/sap/hana/landscape_id"),
        alone.pointer("/sap/hana/landscape_id")
    );
    assert_eq!(
        cluster(&fleet, "extra_cluster")["authkey_hex"],
        cluster(&extra, "extra_cluster")["authkey_hex"]
    );
    assert_eq!(
        agent_id_of(host(&fleet, "pinned01")),
        "7d2c1b9e-0000-4000-8000-000000000001"
    );
    assert_eq!(
        cluster(&fleet, "pinned_cluster")["authkey_hex"],
        cluster(&pinned, "pinned_cluster")["authkey_hex"]
    );
    // Two bases with one SID keep two databases in web, as they have when each loads alone.
    assert_ne!(
        host(&fleet, "base01").pointer("/sap/hana/landscape_id"),
        included.pointer("/sap/hana/landscape_id")
    );
}

/// The controller resets with the salt of the last load, which is the scenario name when the
/// stack started without one: a reset must not change an identity.
#[test]
fn a_salt_equal_to_the_scenario_name_changes_no_identity() {
    let bases = Bases::new();
    bases.write("extra", EXTRA).write(
        "base",
        "
name: fleet
hosts:
  - name: base01
    ip: 172.31.0.11
include:
  - scenario: extra
",
    );
    assert_eq!(
        bases.load("base", Some("fleet")).model,
        bases.load("base", None).model
    );
}

/// A spec resets with its own salt, so that two specs on one Trento server never share a
/// host: the hosts of an include get new identities too, and two bases with one SID still
/// keep two databases.
#[test]
fn a_spec_salt_gives_the_included_hosts_their_own_identities() {
    let bases = Bases::new();
    bases.write("extra", EXTRA).write(
        "base",
        "
hosts:
  - name: base01
    ip: 172.31.0.11
    sap: { hana: { sid: PRD, instance: \"00\" } }
include:
  - scenario: extra
",
    );
    let plain = bases.load("base", None).model;
    let spec1 = bases.load("base", Some("spec-1")).model;
    let spec2 = bases.load("base", Some("spec-2")).model;
    let id = |model: &Value| agent_id_of(host(model, "extra01"));
    assert_ne!(id(&spec1), id(&plain));
    assert_ne!(id(&spec1), id(&spec2));
    let authkey = |model: &Value| cluster(model, "extra_cluster")["authkey_hex"].clone();
    assert_ne!(authkey(&spec1), authkey(&plain));
    assert_ne!(authkey(&spec1), authkey(&spec2));
    let landscape = |model: &Value, name: &str| {
        host(model, name)
            .pointer("/sap/hana/landscape_id")
            .unwrap()
            .clone()
    };
    assert_ne!(landscape(&spec1, "extra01"), landscape(&plain, "extra01"));
    assert_ne!(landscape(&spec1, "base01"), landscape(&spec1, "extra01"));
}

/// An imported base numbers its hosts from 172.31.0.11, as does each base that it includes:
/// the hosts of an include move up by the number of hosts that come before them, as one
/// import of all the folders numbers them.
#[test]
fn included_hosts_are_numbered_after_the_hosts_before_them() {
    let bases = Bases::new();
    bases
        .write("one", "hosts:\n  - { name: one01, ip: 172.31.0.11 }\n")
        .write(
            "two",
            "hosts:\n  - { name: two01, ip: 172.31.0.11 }\n  - { name: two02, ip: 172.31.0.12 }\n",
        )
        .write(
            "base",
            "
hosts:
  - { name: base01, ip: 172.31.0.11 }
  - { name: base02, ip: 172.31.0.12 }
include:
  - scenario: one
  - scenario: two
",
        );
    let model = bases.load("base", None).model;
    assert_eq!(
        names(&model),
        ["base01", "base02", "one01", "two01", "two02"]
    );
    assert_eq!(
        ips(&model),
        [
            "172.31.0.11",
            "172.31.0.12",
            "172.31.0.13",
            "172.31.0.14",
            "172.31.0.15"
        ]
    );
}

#[test]
fn duplicates_name_both_scenarios() {
    // A host name.
    let bases = Bases::new();
    bases
        .write(
            "base-fleet",
            "
hosts:
  - { name: vmshared01, ip: 172.31.0.11 }
include:
  - scenario: extra-fleet
",
        )
        .write(
            "extra-fleet",
            "hosts:\n  - { name: vmshared01, ip: 172.31.0.11 }\n",
        );
    let message = bases.error("base-fleet");
    for word in ["base-fleet", "extra-fleet", "vmshared01"] {
        assert!(message.contains(word), "{word}: {message}");
    }

    // A cluster name.
    let bases = Bases::new();
    bases
        .write(
            "base-fleet",
            "
hosts:
  - { name: base01, ip: 172.31.0.11 }
clusters:
  - { name: shared_cluster, nodes: [base01] }
include:
  - scenario: extra-fleet
",
        )
        .write(
            "extra-fleet",
            "
hosts:
  - { name: extra01, ip: 172.31.0.11 }
clusters:
  - { name: shared_cluster, nodes: [extra01] }
",
        );
    let message = bases.error("base-fleet");
    for word in ["base-fleet", "extra-fleet", "shared_cluster"] {
        assert!(message.contains(word), "{word}: {message}");
    }

    // An IP address: extra01 moves up by the two hosts before it, onto the address of base02.
    let bases = Bases::new();
    bases
        .write(
            "base-fleet",
            "
hosts:
  - { name: base01, ip: 172.31.0.11 }
  - { name: base02, ip: 172.31.0.13 }
include:
  - scenario: extra-fleet
",
        )
        .write(
            "extra-fleet",
            "hosts:\n  - { name: extra01, ip: 172.31.0.11 }\n",
        );
    let message = bases.error("base-fleet");
    for word in ["base-fleet", "extra-fleet", "172.31.0.13"] {
        assert!(message.contains(word), "{word}: {message}");
    }

    // Between two includes.
    let bases = Bases::new();
    bases
        .write(
            "base-fleet",
            "include:\n  - scenario: extra-fleet\n  - scenario: other-fleet\n",
        )
        .write(
            "extra-fleet",
            "hosts:\n  - { name: vmshared01, ip: 172.31.0.11 }\n",
        )
        .write(
            "other-fleet",
            "hosts:\n  - { name: vmshared01, ip: 172.31.0.11 }\n",
        );
    let message = bases.error("base-fleet");
    for word in ["extra-fleet", "other-fleet", "vmshared01"] {
        assert!(message.contains(word), "{word}: {message}");
    }
}

#[test]
fn nested_includes_are_refused() {
    let bases = Bases::new();
    bases
        .write("inner", "hosts:\n  - { name: inner01, ip: 172.31.0.11 }\n")
        .write(
            "middle",
            "hosts:\n  - { name: middle01, ip: 172.31.0.11 }\ninclude:\n  - scenario: inner\n",
        )
        .write(
            "outer",
            "hosts:\n  - { name: outer01, ip: 172.31.0.11 }\ninclude:\n  - scenario: middle\n",
        );
    let message = bases.error("outer");
    assert!(message.contains("middle"), "{message}");
    // Loaded alone, the middle one is fine.
    assert_eq!(
        names(&bases.load("middle", None).model),
        ["middle01", "inner01"]
    );
}

#[test]
fn an_include_listed_twice_is_refused() {
    let bases = Bases::new();
    bases.write("extra", EXTRA).write(
        "base",
        "include:\n  - scenario: extra\n  - scenario: extra\n    paused: false\n",
    );
    let message = bases.error("base");
    assert!(message.contains("extra"), "{message}");
}

/// An include names a sibling folder, so that a scenario cannot read outside the folder of
/// scenarios that the controller may load.
#[test]
fn an_include_is_a_sibling_folder() {
    let bases = Bases::new();
    let outside = bases.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(
        outside.join("scenario.yaml"),
        "hosts:\n  - { name: outside01, ip: 172.31.0.11 }\n",
    )
    .unwrap();
    for name in ["../outside", "/tmp", "", "."] {
        bases.write("base", &format!("include:\n  - scenario: {name:?}\n"));
        let message = bases.error("base");
        assert!(message.contains("include"), "{name:?}: {message}");
    }
    assert!(Path::new(&outside).join("scenario.yaml").is_file());
}

#[test]
fn an_unknown_key_in_an_include_is_refused() {
    let bases = Bases::new();
    bases
        .write("extra", EXTRA)
        .write("base", "include:\n  - scenario: extra\n    pause: false\n");
    let message = bases.error("base");
    assert!(message.contains("pause"), "{message}");
}

#[test]
fn an_include_that_is_no_map_is_refused() {
    let bases = Bases::new();
    bases
        .write("extra", "- name: extra01\n")
        .write("base", "include:\n  - scenario: extra\n");
    let message = bases.error("base");
    assert!(message.contains("extra"), "{message}");
}

/// `barbecue reset` checks the hosts of a fleet against the containers of a stack before it
/// asks the controller to load it, with no template library at hand: the names of the fleet,
/// its own hosts and those of its includes, from the `scenario.yaml` files alone.
#[test]
fn the_host_names_of_a_fleet_need_no_templates() {
    let bases = Bases::new();
    bases.write("extra", EXTRA).write(
        "base",
        "
name: the-fleet
hosts:
  - name: base01
    ip: 172.31.0.11
include:
  - scenario: extra
",
    );
    std::fs::remove_dir(bases.templates()).unwrap();

    let (name, hosts) = barbecue_core::scenario::host_names(&bases.folder("base")).unwrap();

    assert_eq!(name, "the-fleet");
    assert_eq!(hosts, ["base01", "extra01"]);
    // Without a `name` key, the folder names the scenario, as for a load.
    let (name, hosts) = barbecue_core::scenario::host_names(&bases.folder("extra")).unwrap();
    assert_eq!(
        (name.as_str(), hosts),
        ("extra", vec!["extra01".to_string()])
    );
    let missing = barbecue_core::scenario::host_names(&bases.folder("nowhere")).unwrap_err();
    assert!(
        format!("{missing:#}").contains("scenario.yaml"),
        "{missing:#}"
    );
}
