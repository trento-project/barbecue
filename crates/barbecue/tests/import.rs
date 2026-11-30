// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue import`: photofinish fixtures of web 3.2.0 (copied to `tests/fixtures/photofinish`)
//! become scenario models whose agent inputs give the same host-level payloads again.

mod common_agent;

use barbecue::controller::{Controller, LONG_POLL};
use barbecue::import::{self, Mapped, Note};
use barbecue::roundtrip::{self, Report, Rules};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn photofinish(dir: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/photofinish")
        .join(dir)
}

#[test]
fn a_broken_wrapper_takes_its_type_and_agent_from_the_file_name() {
    // web 3.2.0 hana-scale-up-cost-opt: the root holds only `payload`, and the agent ID and
    // the type sit inside it.
    let fixtures = roundtrip::load_fixtures(&photofinish("hana-scale-up-cost-opt")).unwrap();
    let fixture = fixtures
        .iter()
        .find(|f| {
            f.file
                .ends_with("fa7a5602-232b-5389-96a6-f5f5de6ff9a2_saptune_discovery.json")
        })
        .unwrap();
    assert_eq!(fixture.agent_id, "fa7a5602-232b-5389-96a6-f5f5de6ff9a2");
    assert_eq!(fixture.discovery_type, "saptune_discovery");
    assert_eq!(fixture.payload["package_version"], "3.1.2");
    assert!(fixture.payload.get("agent_id").is_none());
    assert!(fixture.payload.get("discovery_type").is_none());
}

#[test]
fn the_agent_id_inside_the_file_wins_over_a_truncated_file_name() {
    let fixtures = roundtrip::load_fixtures(&photofinish("hana-scale-out")).unwrap();
    let truncated: Vec<_> = fixtures
        .iter()
        .filter(|f| {
            f.file
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("33ec3a15-103b-453b-b6b2-f3f971582dc_")
        })
        .collect();
    assert_eq!(truncated.len(), 6);
    for fixture in truncated {
        assert_eq!(fixture.agent_id, "33ec3a15-103b-453b-b6b2-f3f971582dc5");
    }
}

/// The only fixture file of `dir` whose name contains `name`. Variant folders such as
/// host-details hold several files of one agent and type, so this reads one file.
fn fixture_file(dir: &str, name: &str) -> PathBuf {
    let found: Vec<PathBuf> = std::fs::read_dir(photofinish(dir))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let file = p.file_name().unwrap().to_string_lossy().into_owned();
            file.ends_with(".json") && file.contains(name)
        })
        .collect();
    assert_eq!(found.len(), 1, "{dir}/{name}: {found:?}");
    found[0].clone()
}

/// The payload of `fixture_file`.
fn payload(dir: &str, name: &str) -> Value {
    let text = std::fs::read_to_string(fixture_file(dir, name)).unwrap();
    serde_json::from_str::<Value>(&text).unwrap()["payload"].clone()
}

/// The host fragment that one payload maps to, as JSON.
fn mapped(mapping: fn(&Value) -> anyhow::Result<Mapped>, payload: &Value) -> (Value, Vec<Note>) {
    let mapped = mapping(payload).unwrap();
    (Value::Object(mapped.host), mapped.notes)
}

#[test]
fn host_discovery_gives_name_hardware_os_addresses_hosts_entry_and_unit() {
    let (host, notes) = mapped(
        import::host_discovery,
        &payload("sap-system-java", "host_discovery"),
    );
    assert_eq!(
        host,
        json!({
            "name": "vmnwjava01",
            "hardware": {"cpus": 2, "sockets": 1, "memory_mb": 7888},
            "os": {"release": {
                "NAME": "SLES",
                "VERSION": "15-SP5",
                "VERSION_ID": "15.5",
                "PRETTY_NAME": "SUSE Linux Enterprise Server 15 SP5",
                "ID": "sles",
                "ID_LIKE": "suse",
                "CPE_NAME": "cpe:/o:suse:sles:15:sp5"
            }},
            // Loopback and link-local addresses stay out: the round-trip drops them.
            "network": {
                "addresses": ["10.23.0.6/24"],
                "hosts": [{"ip": "10.23.0.6", "names": ["vmnwjava01.ax.internal.cloudapp.net", "vmnwjava01"]}]
            },
            "units": {"pacemaker.service": {"unit_file_state": "enabled"}}
        })
    );
    assert_eq!(notes, []);
}

#[test]
fn host_discovery_keeps_the_prometheus_target_and_an_unknown_unit_state() {
    // web 3.2.0 hana-scale-up-multi-tier hana3: an agent 3.0.0 payload with int netmasks.
    let (host, _) = mapped(
        import::host_discovery,
        &payload(
            "hana-scale-up-multi-tier",
            "42f15836-de3e-4bda-936f-1af85f683c08_host",
        ),
    );
    assert_eq!(
        host["agent"],
        json!({"prometheus": {"exporter_name": "node_exporter", "target": "trento.home.com:9100"}})
    );
    // `unknown` is what the agent reports for a unit without a unit file.
    assert_eq!(host["units"], json!({}));
    assert_eq!(host["network"]["addresses"], json!(["192.168.244.135/24"]));
    assert_eq!(
        host["network"]["hosts"][0]["names"],
        json!(["hana3.home.com", "hana3"])
    );
}

#[test]
fn host_discovery_leaves_out_an_address_that_is_not_an_ip() {
    let (host, _) = mapped(
        import::host_discovery,
        &payload(
            "hana-scale-up-angi",
            "4b67842f-ccf7-46a4-a344-9e918648b117_host",
        ),
    );
    assert_eq!(host["network"]["addresses"], json!(["10.70.1.5/24"]));
    // The FQDN equals the host name: one name.
    assert_eq!(
        host["network"]["hosts"],
        json!([{"ip": "10.70.1.5", "names": ["vmangi02"]}])
    );
}

#[test]
fn the_last_boot_timestamp_becomes_the_boot_time() {
    let mut host_payload = payload("sap-system-java", "host_discovery");
    host_payload["last_boot_timestamp"] = json!("2024-05-15T08:12:34Z");
    let (host, _) = mapped(import::host_discovery, &host_payload);
    assert_eq!(host["hardware"]["boot_time"], 1715760754);
}

#[test]
fn azure_metadata_is_served_as_the_instance_document() {
    let cloud_payload = payload("sap-system-java", "cloud_discovery");
    let (host, notes) = mapped(import::cloud_discovery, &cloud_payload);
    assert_eq!(
        host["cloud"],
        json!({"provider": "azure", "metadata": {"/metadata/instance": cloud_payload["Metadata"]}})
    );
    assert_eq!(notes, []);
}

#[test]
fn providers_without_metadata_keep_only_the_provider() {
    for variant in ["kvm", "vmware", "nutanix", "aws_no_metadata"] {
        let (host, notes) = mapped(
            import::cloud_discovery,
            &payload("host-details", &format!("cloud_discovery_{variant}.json")),
        );
        let provider = variant.trim_end_matches("_no_metadata");
        assert_eq!(host["cloud"], json!({"provider": provider}), "{variant}");
        assert_eq!(notes, [], "{variant}");
    }
}

#[test]
fn unknown_provider_becomes_a_provider_that_no_probe_matches() {
    let (host, notes) = mapped(
        import::cloud_discovery,
        &payload("host-details", "cloud_discovery_unknown.json"),
    );
    assert_eq!(host["cloud"], json!({"provider": "xen"}));
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].path, "$.Provider");
    assert!(notes[0].reason.contains("\"\""), "{}", notes[0].reason);
}

#[test]
fn gcp_without_metadata_is_not_reproducible() {
    let (host, notes) = mapped(
        import::cloud_discovery,
        &payload(
            "gcp-landscape",
            "f7012ac4-6f6b-45e6-b6c1-e154d43d0e42_cloud",
        ),
    );
    assert_eq!(host["cloud"], json!({"provider": "gcp"}));
    assert_eq!(notes.len(), 1);
    // The agent sends no cloud payload at all: the note is on the whole payload.
    assert_eq!(notes[0].path, "$");
}

#[test]
fn subscriptions_are_the_suseconnect_list() {
    let subscription_payload = payload("sap-system-java", "subscription_discovery");
    let (host, notes) = mapped(import::subscription_discovery, &subscription_payload);
    assert_eq!(
        host,
        json!({"subscription": {"products": subscription_payload}})
    );
    assert_eq!(notes, []);
}

#[test]
fn saptune_keeps_the_package_version_and_the_raw_status() {
    let saptune_payload = payload("sap-system-java", "saptune_discovery");
    let (host, _) = mapped(import::saptune_discovery, &saptune_payload);
    assert_eq!(
        host,
        json!({
            "packages": {"saptune": {"version": "3.1.2"}},
            "saptune": {"status": saptune_payload["status"]}
        })
    );
}

#[test]
fn saptune_not_installed_and_too_old() {
    let (host, _) = mapped(
        import::saptune_discovery,
        &payload(
            "hosts-overview",
            "9cd46919-5f19-59aa-993e-cf3736c71053_saptune_discovery_uninstalled",
        ),
    );
    assert_eq!(host, json!({"packages": {}}));
    // Agent 3.2.0 asks saptune for its status only from version 3.1.0 on.
    let (host, _) = mapped(
        import::saptune_discovery,
        &payload(
            "hosts-overview",
            "9cd46919-5f19-59aa-993e-cf3736c71053_saptune_discovery_unsupported",
        ),
    );
    assert_eq!(host, json!({"packages": {"saptune": {"version": "3.0.0"}}}));
}

fn model_of(imported: &import::Imported) -> Value {
    serde_yaml_ng::from_str(&imported.scenario).unwrap()
}

/// A fixture folder in a temp dir with the given files: (source dir, file name part, agent ID
/// to write into it, the file name to give it).
fn temp_fixtures(files: &[(&str, &str, &str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (source, name, agent, target) in files {
        let text = std::fs::read_to_string(fixture_file(source, name)).unwrap();
        let mut root: Value = serde_json::from_str(&text).unwrap();
        root["agent_id"] = json!(agent);
        std::fs::write(
            dir.path().join(target),
            serde_json::to_string(&root).unwrap(),
        )
        .unwrap();
    }
    dir
}

const JAVA: &str = "a18a203d-4f2f-4d21-b9a5-e300a9c5eeee";

#[test]
fn a_folder_becomes_one_host_with_its_sections_in_a_fixed_order() {
    let imported = import::import_dir(&photofinish("sap-system-java"), None).unwrap();
    let model = model_of(&imported);
    assert_eq!(model["name"], "sap-system-java");
    let hosts = model["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 1);
    let host = &hosts[0];
    assert_eq!(host["name"], "vmnwjava01");
    // Hosts take IPs from the lower half of the default stack subnet, in file order.
    assert_eq!(host["ip"], "172.31.0.11");
    assert_eq!(host["agent"]["force_id"], JAVA);
    assert_eq!(host["hardware"]["memory_mb"], 7888);
    assert_eq!(host["cloud"]["provider"], "azure");
    assert_eq!(
        host["subscription"]["products"].as_array().unwrap().len(),
        10
    );
    assert_eq!(host["packages"]["saptune"]["version"], "3.1.2");
    assert_eq!(host["saptune"]["status"]["command"], "status");
    // The keys keep a fixed order, the name first.
    let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(&imported.scenario).unwrap();
    let keys: Vec<&str> = yaml["hosts"][0]
        .as_mapping()
        .unwrap()
        .keys()
        .map(|k| k.as_str().unwrap())
        .collect();
    assert_eq!(
        keys,
        [
            "name",
            "ip",
            "machine_id",
            "sap_instances",
            "agent",
            "hardware",
            "os",
            "network",
            "units",
            "cloud",
            "subscription",
            "packages",
            "saptune",
            "sap"
        ]
    );
}

#[test]
fn the_name_option_wins_over_the_folder_name() {
    let imported = import::import_dir(&photofinish("sap-system-java"), Some("java")).unwrap();
    assert_eq!(model_of(&imported)["name"], "java");
}

#[test]
fn the_header_names_the_source_and_a_todo_per_file_of_an_unknown_type() {
    let dir = temp_fixtures(&[(
        "sap-system-java",
        "host_discovery",
        JAVA,
        "a_host_discovery.json",
    )]);
    std::fs::write(
        dir.path().join(format!("{JAVA}_future_discovery.json")),
        serde_json::to_string(
            &json!({"agent_id": JAVA, "discovery_type": "future_discovery", "payload": {}}),
        )
        .unwrap(),
    )
    .unwrap();
    let imported = import::import_dir(dir.path(), Some("sap-system-java")).unwrap();
    let header: Vec<&str> = imported
        .scenario
        .lines()
        .take_while(|l| l.starts_with('#') || l.is_empty())
        .collect();
    let header = header.join("\n");
    assert!(
        header.starts_with("# SPDX-FileCopyrightText: SUSE LLC\n"),
        "{header}"
    );
    assert!(header.contains("TODO"), "{header}");
    assert!(
        header.contains(&format!("{JAVA}_future_discovery.json (future_discovery)")),
        "{header}"
    );
    // Every discovery type of agent 3.2.0 has a mapping.
    let java = import::import_dir(&photofinish("sap-system-java"), None).unwrap();
    assert!(!java.scenario.contains("TODO"), "{}", java.scenario);
    assert!(java.scenario.contains("sap-system-java"));
}

#[test]
fn values_that_cannot_come_back_are_listed_in_the_header() {
    let dir = temp_fixtures(&[
        (
            "sap-system-java",
            "host_discovery",
            JAVA,
            "a_host_discovery.json",
        ),
        (
            "host-details",
            "cloud_discovery_unknown",
            JAVA,
            "a_cloud_discovery.json",
        ),
    ]);
    let imported = import::import_dir(dir.path(), Some("unknown")).unwrap();
    assert!(
        imported
            .scenario
            .contains("# - vmnwjava01 cloud_discovery $.Provider: agent 3.2.0 reports Provider"),
        "{}",
        imported.scenario
    );
    assert_eq!(model_of(&imported)["hosts"][0]["cloud"]["provider"], "xen");
}

#[test]
fn an_agent_without_host_discovery_is_an_error() {
    let dir = temp_fixtures(&[(
        "sap-system-java",
        "cloud_discovery",
        JAVA,
        "a_cloud_discovery.json",
    )]);
    let error = format!("{:#}", import::import_dir(dir.path(), None).unwrap_err());
    assert!(
        error.contains(JAVA) && error.contains("host_discovery"),
        "{error}"
    );
}

#[test]
fn two_imports_give_the_same_bytes() {
    let first = import::import_dir(&photofinish("sap-system-java"), None).unwrap();
    let second = import::import_dir(&photofinish("sap-system-java"), None).unwrap();
    assert_eq!(first.scenario, second.scenario);
    assert_eq!(first.actions, second.actions);
    assert_eq!(first.tui, second.tui);
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn the_written_scenario_loads_with_its_actions_and_tui_rows() {
    let out = tempfile::tempdir().unwrap();
    let scenario_dir = out.path().join("java");
    let imported = import::import_dir(&photofinish("sap-system-java"), Some("java")).unwrap();
    import::write(&scenario_dir, &imported).unwrap();
    let scenario =
        barbecue_core::model::Scenario::load(&scenario_dir, &repo_root().join("templates"), None)
            .unwrap();
    assert_eq!(scenario.name, "java");
    assert!(scenario.actions.is_empty());
    let rows: Vec<serde_json::Map<String, Value>> =
        serde_yaml_ng::from_str(&std::fs::read_to_string(scenario_dir.join("tui.yaml")).unwrap())
            .unwrap();
    assert!(!rows.is_empty());
    for file in ["scenario.yaml", "actions.yaml", "tui.yaml"] {
        let text = std::fs::read_to_string(scenario_dir.join(file)).unwrap();
        assert!(
            text.starts_with("# SPDX-FileCopyrightText: SUSE LLC\n"),
            "{file}"
        );
    }
}

#[test]
fn the_cli_writes_the_scenario_folder() {
    let out = tempfile::tempdir().unwrap();
    let target = out.path().join("java");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_barbecue"))
        .arg("import")
        .arg(photofinish("sap-system-java"))
        .arg("--out")
        .arg(&target)
        .args(["--name", "java"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let model: Value =
        serde_yaml_ng::from_str(&std::fs::read_to_string(target.join("scenario.yaml")).unwrap())
            .unwrap();
    assert_eq!(model["name"], "java");
    assert!(target.join("actions.yaml").is_file());
    assert!(target.join("tui.yaml").is_file());
}

/// Imports `fixtures`, loads the scenario in a controller, lets the agent stand-in build the
/// host-level payloads and compares them with the host-level fixtures.
async fn roundtrip_of(fixtures: &Path) -> Report {
    let out = tempfile::tempdir().unwrap();
    let scenario_dir = out.path().join("imported");
    let imported = import::import_dir(fixtures, Some("imported")).unwrap();
    import::write(&scenario_dir, &imported).unwrap();
    let controller = Controller::load(
        &scenario_dir,
        &repo_root().join("templates"),
        None,
        None,
        LONG_POLL,
    )
    .unwrap();
    let collected = common_agent::collect(&controller).await;
    let mut wanted = roundtrip::load_fixtures(fixtures).unwrap();
    wanted.retain(|f| common_agent::HOST_LEVEL.contains(&f.discovery_type.as_str()));
    roundtrip::compare(
        &Rules::shipped(),
        &wanted,
        &controller.hosts().await,
        &collected,
    )
    .unwrap()
}

#[tokio::test]
async fn sap_system_java_comes_back_without_differences() {
    let report = roundtrip_of(&photofinish("sap-system-java")).await;
    assert_eq!(report.payloads.len(), 4);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

#[tokio::test]
async fn every_reproducible_cloud_variant_comes_back() {
    for variant in ["aws", "aws_no_metadata", "gcp", "kvm", "nutanix", "vmware"] {
        let dir = temp_fixtures(&[
            (
                "sap-system-java",
                "host_discovery",
                JAVA,
                "a_host_discovery.json",
            ),
            (
                "host-details",
                &format!("cloud_discovery_{variant}.json"),
                JAVA,
                "a_cloud_discovery.json",
            ),
        ]);
        let report = roundtrip_of(dir.path()).await;
        assert_eq!(report.payloads.len(), 2, "{variant}");
        assert_eq!(report.exit_code(), 0, "{variant}: {}", report.text());
    }
}

#[tokio::test]
async fn the_unknown_provider_differs_only_in_the_provider() {
    let dir = temp_fixtures(&[
        (
            "sap-system-java",
            "host_discovery",
            JAVA,
            "a_host_discovery.json",
        ),
        (
            "host-details",
            "cloud_discovery_unknown",
            JAVA,
            "a_cloud_discovery.json",
        ),
    ]);
    let report = roundtrip_of(dir.path()).await;
    let differences: Vec<_> = report
        .payloads
        .iter()
        .flat_map(|p| &p.differences)
        .collect();
    assert_eq!(differences.len(), 1, "{}", report.text());
    assert_eq!(differences[0].path, "$.Provider");
    assert_eq!(differences[0].collected, Some(json!("")));
}

#[tokio::test]
async fn every_saptune_variant_comes_back() {
    for variant in ["uninstalled", "unsupported", "not_tuned"] {
        let dir = temp_fixtures(&[
            (
                "sap-system-java",
                "host_discovery",
                JAVA,
                "a_host_discovery.json",
            ),
            (
                "hosts-overview",
                &format!("9cd46919-5f19-59aa-993e-cf3736c71053_saptune_discovery_{variant}"),
                JAVA,
                "a_saptune_discovery.json",
            ),
        ]);
        let report = roundtrip_of(dir.path()).await;
        assert_eq!(report.exit_code(), 0, "{variant}: {}", report.text());
    }
}

#[tokio::test]
async fn hosts_with_a_prometheus_target_and_an_unknown_unit_come_back() {
    let report = roundtrip_of(&photofinish("hana-scale-up-multi-tier")).await;
    assert_eq!(report.payloads.len(), 12);
    assert_eq!(report.exit_code(), 0, "{}", report.text());
}

#[test]
fn the_import_spec_compares_the_payloads_on_a_collector_stack() {
    let spec =
        barbecue::spec::model::Spec::load(&repo_root().join("specs/import/sap-system-java.yaml"))
            .unwrap();
    assert_eq!(spec.stack, barbecue::spec::model::StackKind::Collector);
    assert_eq!(spec.scenario_name(), "sap-system-java");
    match &spec.then[0].step {
        barbecue::spec::model::Step::PayloadsMatch {
            fixtures, types, ..
        } => {
            assert_eq!(fixtures.len(), 1);
            assert_eq!(
                fixtures[0].canonicalize().unwrap(),
                photofinish("sap-system-java").canonicalize().unwrap()
            );
            let mut wanted: Vec<String> = common_agent::HOST_LEVEL
                .iter()
                .map(ToString::to_string)
                .collect();
            wanted.push("sap_system_discovery".into());
            assert_eq!(types, &wanted);
        }
        other => panic!("{other:?}"),
    }
}

/// healthy-27-node-SAP-cluster has three hosts named vmiscsi01 (one per landscape). A stack
/// has one container per host name, so the second and the third get a suffix, and the
/// round-trip finds them through their fixture agent IDs.
#[test]
fn hosts_with_one_name_get_a_suffix_and_keep_their_agent_ids() {
    let dir = photofinish("healthy-27-node-SAP-cluster");
    let imported = import::import_dir(&dir, None).unwrap();
    let model = model_of(&imported);
    let names: Vec<&str> = model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["name"].as_str())
        .filter(|n| n.starts_with("vmiscsi01"))
        .collect();
    assert_eq!(names, ["vmiscsi01", "vmiscsi01-2", "vmiscsi01-3"]);
    assert!(
        imported
            .scenario
            .contains("# - vmiscsi01-2 host_discovery $.hostname:"),
        "{}",
        imported.scenario
    );
    let hosts: Vec<barbecue_core::api::HostInfo> = model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| barbecue_core::api::HostInfo {
            name: h["name"].as_str().unwrap().to_string(),
            ip: h["ip"].as_str().unwrap().to_string(),
            machine_id: String::new(),
            agent_id: h["agent"]["force_id"].as_str().unwrap().to_string(),
            sap_instances: vec![],
            synced_generation: None,
            agent: Default::default(),
        })
        .collect();
    let fixtures = roundtrip::load_fixtures(&dir).unwrap();
    let mapping = roundtrip::map_to_hosts(&fixtures, &hosts).unwrap();
    let host_of = |agent: &str| {
        mapping
            .iter()
            .find(|(_, f)| f.agent_id == agent && f.discovery_type == "host_discovery")
            .map(|(h, _)| h.as_str())
            .unwrap()
    };
    assert_eq!(
        host_of("9a26b6d0-6e72-597c-9fe5-152a6875f214"),
        "vmiscsi01-2"
    );
    assert_eq!(host_of("69f4dcbb-efa2-5a16-8bc8-01df7dbb7384"), "vmiscsi01");
}

/// The stack runs linux/amd64 images, so uname tells the agent x86_64 (hana-scale-up-cost-opt
/// was recorded on ppc64le).
#[test]
fn an_arch_other_than_x86_64_is_listed_as_not_reproducible() {
    let imported = import::import_dir(&photofinish("hana-scale-up-cost-opt"), None).unwrap();
    assert!(
        imported
            .scenario
            .contains("# - vmhdbcost01 host_discovery $.arch:"),
        "{}",
        imported.scenario
    );
    let java = import::import_dir(&photofinish("sap-system-java"), None).unwrap();
    assert!(!java.scenario.contains("$.arch"), "{}", java.scenario);
}

/// The `solution applied` answer of an imported host comes from its raw status document.
#[tokio::test]
async fn an_imported_host_answers_solution_applied_from_its_raw_status() {
    let out = tempfile::tempdir().unwrap();
    let scenario_dir = out.path().join("java");
    import::write(
        &scenario_dir,
        &import::import_dir(&photofinish("sap-system-java"), Some("java")).unwrap(),
    )
    .unwrap();
    let controller = Controller::load(
        &scenario_dir,
        &repo_root().join("templates"),
        None,
        None,
        LONG_POLL,
    )
    .unwrap();
    let reply = controller
        .exec(
            "vmnwjava01",
            barbecue_core::api::ExecRequest {
                argv: ["saptune", "--format", "json", "solution", "applied"]
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                user: None,
                stdin: None,
            },
        )
        .await
        .unwrap();
    let document: Value = serde_json::from_str(&reply.stdout).unwrap();
    assert_eq!(
        document["result"]["Solution applied"],
        json!([{"Solution ID": "NETWEAVER", "applied partially": false}])
    );
}

/// fakehost puts every model address on eth0. The kernel lists a second address of a subnet
/// (a secondary) after the primary addresses, so the fixture order of trento-vmnetweaver01
/// (192.168.1.30 and .31 on one interface, then docker0) cannot come back.
#[test]
fn an_address_order_that_the_kernel_changes_is_listed() {
    let imported = import::import_dir(&photofinish("single-hana-single-app"), None).unwrap();
    assert!(
        imported
            .scenario
            .contains("# - trento-vmnetweaver01 host_discovery $.ip_addresses:"),
        "{}",
        imported.scenario
    );
    assert!(
        !imported
            .scenario
            .contains("trento-hana01 host_discovery $.ip_addresses"),
        "{}",
        imported.scenario
    );
}

/// `note verify` of an imported host comes from its raw status document too: the enabled
/// notes, and the compliance of its tuning state.
#[tokio::test]
async fn an_imported_host_answers_note_verify_from_its_raw_status() {
    let out = tempfile::tempdir().unwrap();
    let scenario_dir = out.path().join("java");
    import::write(
        &scenario_dir,
        &import::import_dir(&photofinish("sap-system-java"), Some("java")).unwrap(),
    )
    .unwrap();
    let controller = Controller::load(
        &scenario_dir,
        &repo_root().join("templates"),
        None,
        None,
        LONG_POLL,
    )
    .unwrap();
    let reply = controller
        .exec(
            "vmnwjava01",
            barbecue_core::api::ExecRequest {
                argv: ["saptune", "--format", "json", "note", "verify"]
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                user: None,
                stdin: None,
            },
        )
        .await
        .unwrap();
    let document: Value = serde_json::from_str(&reply.stdout).unwrap();
    let status = &import::import_dir(&photofinish("sap-system-java"), None)
        .map(|i| serde_yaml_ng::from_str::<Value>(&i.scenario).unwrap())
        .unwrap()["hosts"][0]["saptune"]["status"];
    assert_eq!(
        document["result"]["Notes enabled"],
        status["result"]["Notes enabled"]
    );
    let compliant = status["result"]["tuning state"] == "compliant";
    assert_eq!(document["result"]["system compliance"], compliant);
    assert_eq!(reply.exit_code, if compliant { 0 } else { 1 });
}

/// A folder without a cloud payload for a host (healthy-27 vmnwqas03 and vmnwqas04): a real
/// agent 3.2.0 sends none where provider identification fails, as on bare metal, where
/// systemd-detect-virt prints `none` and exits 1. The host answers like that, so the agent
/// sends no cloud payload, and every probe still has a rule.
#[tokio::test]
async fn a_host_without_a_cloud_payload_is_bare_metal_and_sends_none() {
    let dir = temp_fixtures(&[(
        "sap-system-java",
        "host_discovery",
        JAVA,
        "a_host_discovery.json",
    )]);
    let imported = import::import_dir(dir.path(), Some("metal")).unwrap();
    assert_eq!(
        model_of(&imported)["hosts"][0]["cloud"],
        json!({"provider": "bare-metal"})
    );
    let out = tempfile::tempdir().unwrap();
    let scenario_dir = out.path().join("metal");
    import::write(&scenario_dir, &imported).unwrap();
    let controller = Controller::load(
        &scenario_dir,
        &repo_root().join("templates"),
        None,
        None,
        LONG_POLL,
    )
    .unwrap();
    let virt = controller
        .exec(
            "vmnwjava01",
            barbecue_core::api::ExecRequest {
                argv: vec!["systemd-detect-virt".into()],
                user: None,
                stdin: None,
            },
        )
        .await
        .unwrap();
    assert_eq!((virt.stdout.as_str(), virt.exit_code), ("none\n", 1));
    assert_eq!(
        common_agent::cloud_discovery(&controller, "vmnwjava01").await,
        None
    );
    let unmatched = controller
        .calls(&barbecue::controller::CallFilter {
            unmatched: Some(true),
            ..Default::default()
        })
        .await;
    assert!(unmatched.is_empty(), "{unmatched:?}");
}
