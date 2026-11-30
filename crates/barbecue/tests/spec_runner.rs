// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The Given/When/Then runner against a mock controller and a mock Trento (web and wanda).

mod common_spec;

use barbecue::spec::model::Spec;
use barbecue::spec::report::Status;
use barbecue_core::identity::{agent_id, authkey, machine_id, web_cluster_id};
use common_spec::{Mock, run_specs, run_specs_sync_timeout};
use serde_json::{Value, json};
use std::time::Duration;

const TWO_HOSTS_UP: &str = "  - hosts_registered: { count: 2, within: 2s, every: 20ms }\n";

fn spec(name: &str, given: &str, when: &str, then: &str) -> String {
    format!(
        "name: {name}\nscenario: hana-scale-up\ngiven:\n{given}when:\n{when}then:\n{then}",
        when = if when.is_empty() { "  []\n" } else { when },
        then = if then.is_empty() { "  []\n" } else { then },
    )
}

#[tokio::test]
async fn given_failure_is_broken_exit_2() {
    let mock = Mock::start().await;
    let text = spec(
        "Broken given",
        "  - hosts_registered: { count: 3, within: 300ms, every: 20ms }\n",
        "  - act: failover\n",
        "  - cluster: { name: hana_cluster, health: passing, within: 300ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 2);
    let result = &report.specs[0];
    assert_eq!(result.status, Status::Broken);
    assert!(
        mock.acts().is_empty(),
        "the when step must not run after a broken given"
    );
    let statuses: Vec<_> = result.steps.iter().map(|s| s.status_name()).collect();
    assert_eq!(statuses, ["passed", "broken", "skipped", "skipped"]);
}

/// A spec on a Trento server gets identities from its salt, also on an imported scenario,
/// unless it says `identities: fixed`.
#[tokio::test]
async fn a_server_spec_resets_with_salted_identities_unless_it_says_fixed() {
    let mock = Mock::start().await;
    let salted = spec("Salted", TWO_HOSTS_UP, "", "");
    let fixed = spec("Fixed", TWO_HOSTS_UP, "", "").replace(
        "scenario: hana-scale-up\n",
        "scenario: hana-scale-up\nidentities: fixed\n",
    );
    assert!(fixed.contains("identities: fixed"), "{fixed}");
    let report = run_specs(&mock, &[&salted, &fixed]).await;
    assert_eq!(report.exit_code(), 0, "{:?}", report.specs);
    let identities: Vec<Value> = mock
        .resets()
        .iter()
        .map(|r| r["identities"].clone())
        .collect();
    assert_eq!(identities, [json!("salted"), json!("fixed")]);
}

/// `deregister_host` deletes a host of the spec in web, `host_deregistered` waits until web
/// lists it no more, as a photofinish restore entry expects before it runs.
#[tokio::test]
async fn a_host_deregisters_through_the_web_api() {
    let mock = Mock::start().await;
    let text = spec(
        "Deregister",
        TWO_HOSTS_UP,
        "  - deregister_host: node02\n",
        "  - host_deregistered: { name: node02, within: 2s, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{:?}", report.specs[0].steps);
    let node02 = agent_id(&machine_id("deregister", "node02"));
    assert_eq!(mock.deregistered(), [node02]);
}

/// A host that web still lists fails `host_deregistered`.
#[tokio::test]
async fn a_registered_host_fails_host_deregistered() {
    let mock = Mock::start().await;
    let text = spec(
        "Still there",
        TWO_HOSTS_UP,
        "",
        "  - host_deregistered: { name: node02, within: 200ms, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 1, "{:?}", report.specs[0].steps);
    let message = report.specs[0]
        .steps
        .last()
        .unwrap()
        .message
        .clone()
        .unwrap();
    assert!(message.contains("node02"), "{message}");
}

/// Salted identities of an imported scenario: the setup deregisters the hosts of the earlier
/// identities that web still lists, once their heartbeat failed. Web finds the database of an
/// application instance by address and tenant and takes one match, so a second database with
/// the same addresses would keep the application instances of the next spec out.
#[tokio::test]
async fn a_salted_spec_deregisters_the_hosts_of_earlier_identities() {
    let mock = Mock::start().await;
    mock.imported_with_stale_critical(true);
    let first = spec("First", TWO_HOSTS_UP, "", "");
    let second = spec("Second", TWO_HOSTS_UP, "", "");
    let report = run_specs(&mock, &[&first, &second]).await;
    assert_eq!(report.exit_code(), 0, "{:?}", report.specs);
    let mut gone = mock.deregistered();
    gone.sort();
    let mut earlier = vec![
        agent_id(&machine_id("first", "node01")),
        agent_id(&machine_id("first", "node02")),
    ];
    earlier.sort();
    assert_eq!(gone, earlier);
}

/// A host of an earlier identity that keeps a passing heartbeat cannot be deregistered: the
/// setup is broken at its bound and names the host.
#[tokio::test]
async fn an_earlier_identity_that_stays_alive_breaks_the_setup() {
    let mock = Mock::start().await;
    mock.imported_with_stale_critical(false);
    mock.add_stale("earlier-alive", "passing");
    let report = run_specs(&mock, &[&spec("Blocked", TWO_HOSTS_UP, "", "")]).await;
    assert_eq!(report.exit_code(), 2, "{:?}", report.specs);
    let message = report.specs[0].steps[0].message.clone().unwrap_or_default();
    assert!(
        message.contains("node01") && message.contains("passing"),
        "{message}"
    );
    assert!(mock.deregistered().is_empty());
}

/// Fixed identities, or a scenario that is not imported: nothing is deregistered.
#[tokio::test]
async fn fixed_identities_and_hand_made_scenarios_deregister_nothing() {
    let mock = Mock::start().await;
    mock.imported_with_stale_critical(true);
    let fixed = |name: &str| {
        spec(name, TWO_HOSTS_UP, "", "").replace(
            "scenario: hana-scale-up\n",
            "scenario: hana-scale-up\nidentities: fixed\n",
        )
    };
    let report = run_specs(&mock, &[&fixed("One"), &fixed("Two")]).await;
    assert_eq!(report.exit_code(), 0, "{:?}", report.specs);
    assert!(mock.deregistered().is_empty());

    let plain = Mock::start().await;
    plain.add_stale("earlier-alive", "critical");
    let report = run_specs(&plain, &[&spec("Plain", TWO_HOSTS_UP, "", "")]).await;
    assert_eq!(report.exit_code(), 0, "{:?}", report.specs);
    assert!(plain.deregistered().is_empty());
}

/// A paused agent (the hosts of demo) never registers: the setup waits for the others.
#[tokio::test]
async fn setup_does_not_wait_for_a_paused_agent() {
    let mock = Mock::start().await;
    mock.pause_node02();
    let text = spec(
        "Paused",
        "  - hosts_registered: { count: 1, within: 2s, every: 20ms }\n",
        "",
        "",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{:?}", report.specs[0].steps);
}

#[tokio::test]
async fn setup_that_never_registers_is_broken() {
    let mock = Mock::start().await;
    mock.set_register(false);
    let text = spec("Never registers", TWO_HOSTS_UP, "", "");
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 2);
    let setup = &report.specs[0].steps[0];
    assert_eq!(setup.status_name(), "broken");
    assert!(
        setup.message.as_deref().unwrap().contains("registered"),
        "{:?}",
        setup.message
    );
}

#[tokio::test]
async fn then_failure_exit_1() {
    let mock = Mock::start().await;
    let text = spec(
        "Failing then",
        TWO_HOSTS_UP,
        "  - act: failover\n",
        "  - cluster: { name: hana_cluster, health: critical, within: 200ms, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 1);
    assert_eq!(report.specs[0].status, Status::Failed);
    let message = report.specs[0]
        .steps
        .iter()
        .find_map(|s| s.message.clone())
        .unwrap();
    assert!(
        message.contains("health")
            && message.contains("\"critical\"")
            && message.contains("\"passing\""),
        "expected and actual are both in the message: {message}"
    );
    assert_eq!(mock.acts(), ["failover"]);
}

#[tokio::test]
async fn eventually_retries_until_pass() {
    let mock = Mock::start().await;
    mock.cluster_health_after(4, "warning");
    let text = spec(
        "Retries",
        TWO_HOSTS_UP,
        "",
        "  - cluster: { name: hana_cluster, health: passing, within: 5s, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    assert!(
        mock.cluster_polls() >= 5,
        "polled {} times",
        mock.cluster_polls()
    );
}

#[tokio::test]
async fn names_resolve_to_derived_ids() {
    let mock = Mock::start().await;
    let salt = "names-resolve";
    let agent = agent_id(&machine_id(salt, "node02"));
    let cluster = web_cluster_id(&authkey(salt, "hana_cluster"));
    let text = spec(
        "Names resolve",
        TWO_HOSTS_UP,
        "",
        &format!(
            "  - host: {{ name: node02, id: \"{agent}\", hostname: node02, within: 1s }}\n  - cluster: {{ name: hana_cluster, id: \"{cluster}\", within: 1s }}\n  - database: {{ sid: PRD, health: passing, within: 1s }}\n"
        ),
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
}

#[tokio::test]
async fn two_specs_on_one_server_never_collide() {
    let mock = Mock::start().await;
    // The server already holds the hosts of a spec that ran before. Its cluster is critical.
    mock.add_stale("earlier-spec", "critical");
    let first = spec(
        "Spec one",
        TWO_HOSTS_UP,
        "",
        "  - cluster: { name: hana_cluster, health: passing, within: 1s }\n  - hosts_registered: { count: 2, within: 1s }\n",
    );
    let second = format!(
        "{}salt: custom-salt\n",
        spec("Spec two", TWO_HOSTS_UP, "", "")
    );
    let report = run_specs(&mock, &[&first, &second]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    let salts: Vec<_> = mock
        .resets()
        .iter()
        .map(|r| r["salt"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(salts, ["spec-one", "custom-salt"]);
    let scenarios: Vec<_> = mock
        .resets()
        .iter()
        .map(|r| r["scenario"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(scenarios, ["hana-scale-up", "hana-scale-up"]);
}

#[tokio::test]
async fn matchers_equal_contains_and_in() {
    let mock = Mock::start().await;
    let text = spec(
        "Matchers",
        TWO_HOSTS_UP,
        "",
        "  - cluster: { name: hana_cluster, details.sr_health_state: \"4\", name_: x, within: 100ms }\n",
    );
    // `name_` does not exist on the cluster: the failure names the field.
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 1);
    let message = report.specs[0]
        .steps
        .last()
        .unwrap()
        .message
        .clone()
        .unwrap();
    assert!(
        message.contains("name_") && message.contains("missing"),
        "{message}"
    );

    let ok = spec(
        "Matchers ok",
        TWO_HOSTS_UP,
        "",
        "  - cluster: { name: hana_cluster, details.sr_health_state: { in: [\"3\", \"4\"] }, details.nodes: { contains: { name: node01 } }, health: { contains: pass }, within: 1s }\n",
    );
    let report = run_specs(&mock, &[&ok]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
}

#[tokio::test]
async fn checks_and_executions_use_the_web_and_wanda_routes() {
    let mock = Mock::start().await;
    mock.set_execution_after_start(json!({
        "execution_id": "exec-new",
        "status": "completed",
        "result": "critical",
        "check_results": [
            { "check_id": "156F64", "result": "critical" },
            { "check_id": "AAAAAA", "result": "passing" }
        ]
    }));
    let cluster = web_cluster_id(&authkey("checks-spec", "hana_cluster"));
    let text = spec(
        "Checks spec",
        TWO_HOSTS_UP,
        "  - select_checks: { cluster: hana_cluster, checks: [156F64, AAAAAA] }\n  - start_checks: { cluster: hana_cluster }\n",
        "  - execution: { cluster: hana_cluster, status: completed, within: 1s, every: 20ms }\n  - check_result: { cluster: hana_cluster, check: 156F64, result: critical, within: 1s }\n  - check_result: { cluster: hana_cluster, check: AAAAAA, result: passing, within: 1s }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    assert_eq!(
        mock.web_posts(),
        [
            (
                format!("/api/v1/clusters/{cluster}/checks"),
                json!({"checks": ["156F64", "AAAAAA"]})
            ),
            (
                format!("/api/v1/clusters/{cluster}/checks/request_execution"),
                json!({})
            ),
            (
                format!("/api/v1/clusters/{cluster}/checks"),
                json!({"checks": []})
            ),
        ]
    );

    let wrong = spec(
        "Checks spec",
        TWO_HOSTS_UP,
        "",
        "  - check_result: { cluster: hana_cluster, check: 156F64, result: critical, within: 100ms }\n",
    );
    let report = run_specs(&mock, &[&wrong]).await;
    assert_eq!(report.exit_code(), 1);
    let message = report.specs[0]
        .steps
        .last()
        .unwrap()
        .message
        .clone()
        .unwrap();
    assert!(
        message.contains("no start_checks for cluster hana_cluster in this spec"),
        "{message}"
    );
}

fn old_execution() -> Value {
    json!({
        "execution_id": "exec-old",
        "status": "completed",
        "result": "critical",
        "check_results": [{ "check_id": "156F64", "result": "critical" }]
    })
}

#[tokio::test]
async fn check_result_ignores_stale_execution() {
    let mock = Mock::start().await;
    mock.set_last_execution(old_execution());
    // The new run never lands: the old, completed run must not satisfy the assertion.
    let text = spec(
        "Stale",
        TWO_HOSTS_UP,
        "  - start_checks: { cluster: hana_cluster }\n",
        "  - check_result: { cluster: hana_cluster, check: 156F64, result: critical, within: 200ms, every: 20ms }\n  - execution: { cluster: hana_cluster, status: completed, within: 200ms, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 1, "{report:#?}");
    let message = report.specs[0]
        .steps
        .iter()
        .find_map(|s| s.message.clone())
        .unwrap();
    assert!(message.contains("earlier execution"), "{message}");

    // A new, still running run does not satisfy it either; a new completed run does.
    mock.set_execution_after_start(json!({
        "execution_id": "exec-new", "status": "completed", "result": "passing",
        "check_results": [{ "check_id": "156F64", "result": "passing" }]
    }));
    let ok = spec(
        "Stale",
        TWO_HOSTS_UP,
        "  - start_checks: { cluster: hana_cluster }\n",
        "  - check_result: { cluster: hana_cluster, check: 156F64, result: passing, within: 1s, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&ok]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
}

#[tokio::test]
async fn running_new_execution_has_no_check_results_yet() {
    let mock = Mock::start().await;
    mock.set_last_execution(old_execution());
    mock.set_execution_after_start(json!({
        "execution_id": "exec-new", "status": "running", "check_results": null
    }));
    let text = spec(
        "Running",
        TWO_HOSTS_UP,
        "  - start_checks: { cluster: hana_cluster }\n",
        "  - check_result: { cluster: hana_cluster, check: 156F64, result: critical, within: 200ms, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 1, "{report:#?}");
}

#[tokio::test]
async fn infrastructure_error_in_then_is_broken_exit_2() {
    let mock = Mock::start().await;
    mock.fail_clusters(true);
    let text = spec(
        "Web down",
        TWO_HOSTS_UP,
        "",
        "  - cluster: { name: hana_cluster, health: passing, within: 200ms, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 2, "{report:#?}");
    assert_eq!(report.specs[0].status, Status::Broken);
    let message = report.specs[0]
        .steps
        .last()
        .unwrap()
        .message
        .clone()
        .unwrap();
    assert!(message.contains("500"), "{message}");
}

#[tokio::test]
async fn a_filter_that_matches_nothing_exits_2() {
    let mock = Mock::start().await;
    let text = spec("Something", TWO_HOSTS_UP, "", "");
    let report = common_spec::run_specs_with(&mock, &[&text], false, Some("nothing like it")).await;
    assert_eq!(report.exit_code(), 2);
    assert!(report.text(false).contains("no spec matched"));
    assert_eq!(
        serde_json::to_value(&report).unwrap()["error"],
        "no spec matched"
    );
    let report = run_specs(&mock, &[]).await;
    assert_eq!(report.exit_code(), 2);
}

#[tokio::test]
async fn calls_before_the_when_step_do_not_satisfy_a_then() {
    let mock = Mock::start().await;
    // An agent call made during discovery, before `act`.
    mock.add_call("node01", "/usr/sbin/crm_mon -X", Some("crm-mon"));
    let early = spec(
        "Early call",
        TWO_HOSTS_UP,
        "  - act: failover\n",
        "  - agent_called: { host: node01, command: crm_mon, within: 200ms, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&early]).await;
    assert_eq!(report.exit_code(), 1, "{report:#?}");

    // A call made after the action does.
    mock.add_call_on_act("node01", "/usr/sbin/crm_mon -X");
    let report = run_specs(&mock, &[&early]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
}

#[test]
fn within_and_every_are_rejected_in_when_steps() {
    let err = Spec::parse("name: x\nscenario: s\nwhen:\n  - host: { name: node01, within: 5s }\n")
        .unwrap_err();
    let text = format!("{err:#}");
    assert!(
        text.contains("when step 1") && text.contains("within") && text.contains("`when`"),
        "{text}"
    );
    let err = Spec::parse("name: x\nscenario: s\nwhen:\n  - cluster: { name: c, every: 1s }\n")
        .unwrap_err();
    assert!(format!("{err:#}").contains("every"));
}

#[tokio::test]
async fn operations_are_requested_on_the_target_and_read_from_wanda() {
    let mock = Mock::start().await;
    mock.set_operation_result("updated");
    let agent = agent_id(&machine_id("ops-spec", "node01"));
    let cluster = web_cluster_id(&authkey("ops-spec", "hana_cluster"));
    let text = spec(
        "Ops spec",
        TWO_HOSTS_UP,
        "  - request_operation: { operation: cluster_maintenance_change, target: { cluster: hana_cluster }, params: { maintenance: true } }\n  - request_operation: { operation: saptune_solution_apply, target: { host: node01 }, params: { solution: HANA } }\n",
        "  - operation: { target: { cluster: hana_cluster }, result: updated, within: 1s, every: 20ms }\n  - operation: { target: { host: node01 }, result: updated, within: 1s }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    let posts = mock.web_posts();
    assert_eq!(
        posts[0],
        (
            format!("/api/v1/clusters/{cluster}/operations/cluster_maintenance_change"),
            json!({"maintenance": true})
        )
    );
    assert_eq!(
        posts[1],
        (
            format!("/api/v1/hosts/{agent}/operations/saptune_solution_apply"),
            json!({"solution": "HANA"})
        )
    );

    mock.set_operation_result("failed");
    let wrong = spec(
        "Ops spec",
        TWO_HOSTS_UP,
        "  - request_operation: { operation: reboot, target: { host: node01 } }\n",
        "  - operation: { target: { host: node01 }, result: updated, within: 100ms }\n",
    );
    let report = run_specs(&mock, &[&wrong]).await;
    assert_eq!(report.exit_code(), 1);
}

/// Pacemaker enable and disable and the cluster start and stop of a host run on one host of a
/// cluster: `POST /api/v1/clusters/:id/hosts/:host_id/operations/<operation>` (web 3.2.0
/// router, `ClusterHostOperations`).
#[tokio::test]
async fn cluster_host_operations_post_to_the_host_of_the_cluster() {
    let mock = Mock::start().await;
    mock.set_operation_result("updated");
    let agent = agent_id(&machine_id("cluster-host-spec", "node02"));
    let cluster = web_cluster_id(&authkey("cluster-host-spec", "hana_cluster"));
    let text = spec(
        "Cluster host spec",
        TWO_HOSTS_UP,
        "  - request_operation: { operation: cluster_host_stop, target: { cluster: hana_cluster, host: node02 } }\n",
        "  - operation: { target: { cluster: hana_cluster, host: node02 }, result: updated, within: 1s, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    assert_eq!(
        mock.web_posts()[0],
        (
            format!("/api/v1/clusters/{cluster}/hosts/{agent}/operations/cluster_host_stop"),
            json!({})
        )
    );
    let err = Spec::parse(
        "name: x\nscenario: s\nwhen:\n  - request_operation: { operation: reboot, target: {} }\n",
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("target needs"), "{err:#}");
}

/// SAP system, SAP instance and database operations post to the web IDs of the system or the
/// database with that SID that has an instance on this spec's hosts (web 3.2.0 router,
/// `SapSystemOperations`, `SapInstanceOperations`, `DatabaseOperations`).
#[tokio::test]
async fn sap_system_instance_and_database_operations_post_to_the_ids_web_lists() {
    let mock = Mock::start().await;
    let salt = "sap-targets-spec";
    let agent = agent_id(&machine_id(salt, "node02"));
    let text = spec(
        "SAP targets spec",
        TWO_HOSTS_UP,
        concat!(
            "  - request_operation: { operation: sap_system_stop, target: { sap_system: HA1 }, params: { instance_type: abap } }\n",
            "  - request_operation: { operation: sap_instance_start, target: { sap_system: HA1, host: node02, instance_number: \"00\" } }\n",
            "  - request_operation: { operation: database_stop, target: { database: PRD } }\n",
        ),
        concat!(
            "  - operation: { target: { sap_system: HA1 }, result: updated, within: 1s, every: 20ms }\n",
            "  - operation: { target: { sap_system: HA1, host: node02, instance_number: \"00\" }, result: updated, within: 1s, every: 20ms }\n",
            "  - operation: { target: { database: PRD }, result: updated, within: 1s, every: 20ms }\n",
        ),
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    assert_eq!(
        mock.web_posts(),
        [
            (
                format!("/api/v1/sap_systems/sys-{salt}/operations/sap_system_stop"),
                json!({ "instance_type": "abap" })
            ),
            (
                format!(
                    "/api/v1/sap_systems/sys-{salt}/hosts/{agent}/instances/00/operations/sap_instance_start"
                ),
                json!({})
            ),
            (
                format!("/api/v1/databases/db-{salt}/operations/database_stop"),
                json!({})
            ),
        ]
    );
    for bad in [
        "{ sap_system: HA1, host: node02 }",
        "{ sap_system: HA1, cluster: c }",
        "{ database: PRD, host: node02 }",
        "{ instance_number: \"00\" }",
    ] {
        let err = Spec::parse(&format!(
            "name: x\nscenario: s\nwhen:\n  - request_operation: {{ operation: o, target: {bad} }}\n"
        ))
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("target needs"),
            "{bad}: {err:#}"
        );
    }
}

/// A SAP system with no instance on this spec's hosts is not this spec's system.
#[tokio::test]
async fn a_sap_system_operation_without_such_a_system_fails() {
    let mock = Mock::start().await;
    let text = spec(
        "No such system",
        TWO_HOSTS_UP,
        "  - request_operation: { operation: sap_system_start, target: { sap_system: NW9 } }\n",
        "",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 2, "{report:#?}");
    assert!(mock.web_posts().is_empty());
}

#[tokio::test]
async fn the_sap_system_step_checks_the_system_that_web_lists() {
    let mock = Mock::start().await;
    let text = spec(
        "SAP system fields",
        TWO_HOSTS_UP,
        "",
        "  - sap_system: { sid: HA1, health: passing, application_instances: { contains: { instance_number: \"00\", status: green } }, within: 1s, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    let text = spec(
        "SAP system wrong field",
        TWO_HOSTS_UP,
        "",
        "  - sap_system: { sid: HA1, application_instances: { contains: { status: gray } }, within: 200ms, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 1, "{report:#?}");
}

/// A SOAP call of the agent is summarized `<instance> <operation>`: `agent_called` with
/// `soap` matches the operation, and `instance` the SAP instance number.
#[tokio::test]
async fn agent_called_matches_a_soap_operation() {
    let mock = Mock::start().await;
    mock.add_soap_call("node01", "01 Stop", Some("sap-stop-imported"));
    let text = spec(
        "SOAP calls",
        TWO_HOSTS_UP,
        "",
        concat!(
            "  - agent_called: { host: node01, soap: Stop, instance: \"01\", within: 1s }\n",
            "  - agent_called: { host: node01, soap: Stop, within: 1s }\n",
        ),
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    for wrong in [
        "{ host: node01, soap: Start }",
        "{ host: node01, soap: Stop, instance: \"00\" }",
        "{ host: node01, command: \"01\" }",
    ] {
        mock.add_soap_call("node01", "01 Stop", Some("sap-stop-imported"));
        let text = spec(
            "SOAP call mismatch",
            TWO_HOSTS_UP,
            "",
            &format!(
                "  - agent_called: {{ {}, within: 200ms }}\n",
                &wrong[2..wrong.len() - 2]
            ),
        );
        let report = run_specs(&mock, &[&text]).await;
        assert_eq!(report.exit_code(), 1, "{wrong}: {report:#?}");
    }
    let err = Spec::parse(
        "name: x\nscenario: s\nthen:\n  - agent_called: { host: a, soap: Stop, command: crm }\n",
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("either"), "{err:#}");
}

#[tokio::test]
async fn agent_calls_and_unmatched_calls_come_from_the_controller() {
    let mock = Mock::start().await;
    mock.add_call("node01", "/usr/sbin/crm_mon -X --inactive", Some("crm-mon"));
    let text = spec(
        "Calls",
        TWO_HOSTS_UP,
        "",
        "  - agent_called: { host: node01, command: crm_mon, args_contain: [\"-X\"], within: 1s }\n  - no_unmatched_calls: true\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");

    mock.add_call("node02", "frobnicate --now", None);
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 1);
    let message = report.specs[0]
        .steps
        .last()
        .unwrap()
        .message
        .clone()
        .unwrap();
    assert!(message.contains("frobnicate"), "{message}");
}

/// Web runs a cluster operation on one node it picks itself, so a spec can ask for a call on
/// any host of the spec.
#[tokio::test]
async fn agent_called_without_a_host_matches_any_host_of_the_spec() {
    let mock = Mock::start().await;
    let text = spec(
        "Any host",
        TWO_HOSTS_UP,
        "",
        "  - agent_called: { command: crm, args_contain: [\"maintenance on\"], within: 200ms, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 1, "{report:#?}");
    let message = report.specs[0]
        .steps
        .last()
        .unwrap()
        .message
        .clone()
        .unwrap();
    assert!(
        message.contains("crm") && message.contains("any host"),
        "{message}"
    );

    mock.add_call("node02", "crm maintenance on", Some("crm-maintenance-on"));
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
}

#[tokio::test]
async fn junit_one_testcase_per_spec() {
    let mock = Mock::start().await;
    let pass = spec("Passes", TWO_HOSTS_UP, "", "");
    let fail = spec(
        "Fails & <more>",
        TWO_HOSTS_UP,
        "",
        "  - cluster: { name: hana_cluster, health: critical, within: 100ms }\n",
    );
    let broken = spec(
        "Breaks",
        "  - hosts_registered: { count: 9, within: 100ms }\n",
        "",
        "",
    );
    let report = run_specs(&mock, &[&pass, &fail, &broken]).await;
    let xml = report.junit();
    assert_eq!(xml.matches("<testcase ").count(), 3, "{xml}");
    assert!(
        xml.contains("tests=\"3\"")
            && xml.contains("failures=\"1\"")
            && xml.contains("errors=\"1\""),
        "{xml}"
    );
    assert_eq!(xml.matches("<failure ").count(), 1);
    assert_eq!(xml.matches("<error ").count(), 1);
    assert!(
        xml.contains("Fails &amp; &lt;more&gt;"),
        "names are escaped: {xml}"
    );
    assert!(xml.starts_with("<?xml"));
}

#[tokio::test]
async fn json_report_shape() {
    let mock = Mock::start().await;
    let text = spec(
        "Shape",
        TWO_HOSTS_UP,
        "  - act: failover\n",
        "  - cluster: { name: hana_cluster, health: critical, within: 100ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    let value: Value = serde_json::to_value(&report).unwrap();
    assert_eq!(value["summary"]["total"], 1);
    assert_eq!(value["summary"]["failed"], 1);
    assert_eq!(value["summary"]["passed"], 0);
    assert_eq!(value["summary"]["broken"], 0);
    let spec = &value["specs"][0];
    assert_eq!(spec["name"], "Shape");
    assert_eq!(spec["salt"], "shape");
    assert_eq!(spec["status"], "failed");
    assert!(spec["duration_ms"].is_u64());
    let steps = spec["steps"].as_array().unwrap();
    assert_eq!(steps[0]["phase"], "given");
    assert_eq!(steps[0]["status"], "passed");
    let last = steps.last().unwrap();
    assert_eq!(last["phase"], "then");
    assert_eq!(last["status"], "failed");
    assert!(last["step"].as_str().unwrap().starts_with("cluster:"));
    assert!(last["message"].as_str().unwrap().contains("critical"));
    assert!(last["duration_ms"].is_u64());
}

#[tokio::test]
async fn fail_fast_stops_after_the_first_bad_spec() {
    let mock = Mock::start().await;
    let fail = spec(
        "First",
        TWO_HOSTS_UP,
        "",
        "  - cluster: { name: hana_cluster, health: critical, within: 100ms }\n",
    );
    let next = spec("Second", TWO_HOSTS_UP, "", "");
    let report = common_spec::run_specs_with(&mock, &[&fail, &next], true, None).await;
    assert_eq!(report.specs.len(), 1);
    let report = common_spec::run_specs_with(&mock, &[&fail, &next], false, Some("second")).await;
    assert_eq!(report.specs.len(), 1);
    assert_eq!(report.specs[0].name, "Second");
}

#[test]
fn unknown_keys_fail_at_load_with_the_place() {
    let err = Spec::parse("name: x\nscenario: s\ngiven:\n  - host_registered: { count: 1 }\n")
        .unwrap_err();
    let text = format!("{err:#}");
    assert!(
        text.contains("given step 1") && text.contains("host_registered"),
        "{text}"
    );

    let err = Spec::parse(
        "name: x\nscenario: s\nthen:\n  - act: a\n  - cluster: { name: c, within: 5x }\n",
    )
    .unwrap_err();
    let text = format!("{err:#}");
    assert!(
        text.contains("then step 2") && text.contains("within"),
        "{text}"
    );

    let err = Spec::parse("name: x\nscenario: s\nextra: 1\n").unwrap_err();
    assert!(format!("{err:#}").contains("extra"), "{err:#}");

    let err = Spec::parse(
        "name: x\nscenario: s\nwhen:\n  - select_checks: { cluster: c, checks: [A], more: 1 }\n",
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("more"), "{err:#}");
}

#[test]
fn the_salt_defaults_to_the_slug_of_the_name() {
    let spec = Spec::parse(
        "name: \"Corosync token drift -> critical!\"\nscenario: scenarios/hana-scale-up\n",
    )
    .unwrap();
    assert_eq!(spec.salt(), "corosync-token-drift-critical");
    assert_eq!(spec.scenario_name(), "hana-scale-up");
}

#[tokio::test]
async fn act_and_patch_wait_until_every_host_synced_the_generation() {
    let mock = Mock::start().await;
    mock.set_synced("node01", Some(9));
    mock.set_synced("node02", Some(12));
    let text = spec(
        "Sync spec",
        TWO_HOSTS_UP,
        "  - act: failover\n  - patch: [{ set: { path: cluster.maintenance, value: true } }]\n",
        "",
    );
    let report = run_specs_sync_timeout(&mock, &[&text], Duration::from_millis(300)).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
}

#[tokio::test]
async fn a_host_that_stays_behind_breaks_the_spec() {
    let mock = Mock::start().await;
    mock.set_synced("node01", Some(9));
    mock.set_synced("node02", Some(8));
    let text = spec(
        "Sync spec",
        TWO_HOSTS_UP,
        "  - act: failover\n",
        "  - cluster: { name: hana_cluster, health: passing, within: 100ms }\n",
    );
    let report = run_specs_sync_timeout(&mock, &[&text], Duration::from_millis(200)).await;
    assert_eq!(report.exit_code(), 2, "{report:#?}");
    let steps = &report.specs[0].steps;
    let act = steps.iter().find(|s| s.phase == "when").unwrap();
    assert_eq!(
        act.message.as_deref(),
        Some("host node02 did not sync generation 9 within 200ms (synced: 8)")
    );
    assert_eq!(steps.last().unwrap().status_name(), "skipped");
}

#[tokio::test]
async fn a_host_that_never_polled_shows_none_in_the_message() {
    let mock = Mock::start().await;
    mock.set_synced("node01", None);
    let text = spec("Sync spec", TWO_HOSTS_UP, "  - act: failover\n", "");
    let report = run_specs_sync_timeout(&mock, &[&text], Duration::from_secs(1)).await;
    assert_eq!(report.exit_code(), 2, "{report:#?}");
    let message = report.specs[0]
        .steps
        .iter()
        .find_map(|s| s.message.clone().filter(|_| s.phase == "when"))
        .unwrap();
    assert_eq!(
        message,
        "host node01 did not sync generation 9 within 1s (synced: none)"
    );
}

fn selecting_spec(name: &str, then: &str) -> String {
    spec(
        name,
        TWO_HOSTS_UP,
        "  - select_checks: { cluster: hana_cluster, checks: [156F64] }\n",
        then,
    )
}

fn selects_of(mock: &Mock, cluster: &str) -> Vec<Value> {
    mock.web_posts()
        .into_iter()
        .filter(|(path, _)| path == &format!("/api/v1/clusters/{cluster}/checks"))
        .map(|(_, body)| body["checks"].clone())
        .collect()
}

#[tokio::test]
async fn a_passing_spec_deselects_its_checks_once_at_the_end() {
    let mock = Mock::start().await;
    let text = selecting_spec("Deselect pass", "");
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    let cluster = web_cluster_id(&authkey("deselect-pass", "hana_cluster"));
    assert_eq!(selects_of(&mock, &cluster), [json!(["156F64"]), json!([])]);
    assert!(report.specs[0].cleanup.is_empty());
}

#[tokio::test]
async fn a_failing_spec_deselects_its_checks_too() {
    let mock = Mock::start().await;
    let text = selecting_spec(
        "Deselect fail",
        "  - cluster: { name: hana_cluster, health: critical, within: 100ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 1, "{report:#?}");
    let cluster = web_cluster_id(&authkey("deselect-fail", "hana_cluster"));
    assert_eq!(selects_of(&mock, &cluster), [json!(["156F64"]), json!([])]);
}

#[tokio::test]
async fn a_spec_without_select_checks_deselects_nothing() {
    let mock = Mock::start().await;
    let text = spec("No select", TWO_HOSTS_UP, "  - act: failover\n", "");
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    assert!(mock.web_posts().is_empty());
}

#[tokio::test]
async fn a_failing_deselect_is_reported_and_keeps_the_status() {
    let mock = Mock::start().await;
    mock.fail_deselect(true);
    let text = selecting_spec("Deselect broken", "");
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    let result = &report.specs[0];
    assert_eq!(result.status, Status::Passed);
    assert_eq!(result.cleanup.len(), 1, "{:?}", result.cleanup);
    assert!(
        result.cleanup[0].contains("hana_cluster") && result.cleanup[0].contains("500"),
        "{:?}",
        result.cleanup
    );

    let text = report.text(false);
    assert!(
        text.contains(&format!("warning: cleanup: {}", result.cleanup[0])),
        "{text}"
    );
    let json: Value = serde_json::to_value(&report).unwrap();
    assert_eq!(json["specs"][0]["cleanup"], json!([result.cleanup[0]]));
    let xml = report.junit();
    assert_eq!(xml.matches("<system-err>").count(), 1, "{xml}");
    assert!(xml.contains("hana_cluster"), "{xml}");
    assert_eq!(xml.matches("<testcase ").count(), 1);
}

#[tokio::test]
async fn a_broken_spec_still_deselects_what_it_selected() {
    let mock = Mock::start().await;
    mock.fail_deselect(true);
    let text = spec(
        "Deselect broken spec",
        TWO_HOSTS_UP,
        "  - select_checks: { cluster: hana_cluster, checks: [156F64] }\n  - act: failover\n",
        "",
    );
    mock.set_synced("node01", None);
    let report = run_specs_sync_timeout(&mock, &[&text], Duration::from_millis(50)).await;
    assert_eq!(report.exit_code(), 2, "{report:#?}");
    assert_eq!(report.specs[0].status, Status::Broken);
    assert_eq!(report.specs[0].cleanup.len(), 1);
}

/// Selects one check and starts the checks on the spec's cluster.
fn select_and_start(name: &str) -> String {
    spec(
        name,
        TWO_HOSTS_UP,
        "  - select_checks: { cluster: hana_cluster, checks: [156F64] }\n  - start_checks: { cluster: hana_cluster }\n",
        "",
    )
}

/// The message of the first step that did not pass.
fn first_problem(report: &barbecue::spec::report::Report) -> String {
    report.specs[0]
        .steps
        .iter()
        .find_map(|s| s.message.clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn select_checks_waits_until_web_reports_the_selection() {
    // Web 3.2.0 stores the selection after it answers the select. Here the selection shows
    // on the second cluster read only, and a start before that answers 422.
    let mock = Mock::start().await;
    mock.set_selection_lag(1);
    mock.start_needs_selection(true);
    let report = run_specs(&mock, &[&select_and_start("Select waits")]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    assert_eq!(
        mock.starts(),
        1,
        "one start, after web showed the selection"
    );
}

#[tokio::test]
async fn a_selection_that_web_never_reports_breaks_the_spec() {
    let mock = Mock::start().await;
    mock.set_selection_lag(u32::MAX);
    let report = run_specs(&mock, &[&select_and_start("Select never stored")]).await;
    assert_eq!(report.exit_code(), 2, "{report:#?}");
    assert_eq!(report.specs[0].status, Status::Broken);
    let message = first_problem(&report);
    assert!(
        message.contains("hana_cluster") && message.contains("156F64"),
        "{message}"
    );
    assert_eq!(mock.starts(), 0, "no start without the selection");
}

#[tokio::test]
async fn start_checks_retries_while_web_says_no_checks_are_selected() {
    let mock = Mock::start().await;
    mock.reject_starts(1);
    let report = run_specs(&mock, &[&select_and_start("Start retries")]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    assert_eq!(mock.starts(), 2, "a 422, then the 202");
}

#[tokio::test]
async fn start_checks_gives_up_with_the_real_message_at_the_bound() {
    let mock = Mock::start().await;
    mock.reject_starts(u32::MAX);
    let report = run_specs(&mock, &[&select_and_start("Start gives up")]).await;
    assert_eq!(report.exit_code(), 2, "{report:#?}");
    assert_eq!(report.specs[0].status, Status::Broken);
    let message = first_problem(&report);
    assert!(
        message.contains("422") && message.contains("No checks were selected for the target."),
        "{message}"
    );
    assert!(mock.starts() > 1, "it retried before it gave up");
}

#[tokio::test]
async fn start_checks_does_not_retry_another_422() {
    let mock = Mock::start().await;
    mock.reject_starts_with(1, "The cluster is not registered.");
    let report = run_specs(&mock, &[&select_and_start("Start other 422")]).await;
    assert_eq!(report.exit_code(), 2, "{report:#?}");
    assert!(
        first_problem(&report).contains("The cluster is not registered."),
        "{report:#?}"
    );
    assert_eq!(mock.starts(), 1);
}

/// Web attaches a node to a new cluster when it handles the cluster payload of that node, and
/// a checks execution runs on the members of that moment. On a fast engine, the first spec
/// after `barbecue up` started checks while node02 was not a member yet, so wanda ran them on
/// node01 alone (trento-project/barbecue run 46177743447). start_checks waits until web lists
/// every node of the model's cluster as a member.
#[tokio::test]
async fn start_checks_waits_until_every_node_of_the_cluster_is_a_member() {
    let mock = Mock::start().await;
    mock.set_membership_lag("node02", 3);
    let report = run_specs(&mock, &[&select_and_start("Start waits for the nodes")]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    assert_eq!(mock.starts(), 1);
    assert_eq!(
        mock.starts_before_members(),
        0,
        "no execution before node02 is a member"
    );
}

#[tokio::test]
async fn a_node_that_never_joins_the_cluster_breaks_the_spec() {
    let mock = Mock::start().await;
    mock.set_membership_lag("node02", u32::MAX);
    let report = run_specs(&mock, &[&select_and_start("Node never joins")]).await;
    assert_eq!(report.exit_code(), 2, "{report:#?}");
    assert_eq!(report.specs[0].status, Status::Broken);
    let message = first_problem(&report);
    assert!(
        message.contains("node02") && message.contains("hana_cluster"),
        "{message}"
    );
    assert_eq!(mock.starts(), 0, "no execution on a part of the cluster");
}

const START_AND_RESULT: &str = "  - select_checks: { cluster: hana_cluster, checks: [156F64] }\n  - start_checks: { cluster: hana_cluster }\n";

fn passing_execution() -> Value {
    json!({
        "execution_id": "exec-new", "status": "completed", "result": "passing",
        "check_results": [{ "check_id": "156F64", "result": "passing" }]
    })
}

/// CI run 46200737670. Web sends `ensa_version: unknown` for an ascs_ers cluster until the SAP
/// system of its nodes is registered, and wanda then selects no check and stores no execution.
/// start_checks waits until web knows the ENSA version.
#[tokio::test]
async fn start_checks_waits_until_web_knows_the_ensa_version_of_an_ascs_ers_cluster() {
    let mock = Mock::start().await;
    mock.set_app_instance_lag(3);
    mock.set_execution_after_start(passing_execution());
    let text = spec(
        "Start waits for the SAP system",
        TWO_HOSTS_UP,
        START_AND_RESULT,
        "  - check_result: { cluster: hana_cluster, check: 156F64, result: passing, within: 200ms, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    assert_eq!(mock.starts(), 1);
    assert_eq!(
        mock.starts_before_app_instances(),
        0,
        "no execution before web lists the SAP system"
    );
}

#[tokio::test]
async fn an_ascs_ers_cluster_without_its_sap_system_breaks_start_checks() {
    let mock = Mock::start().await;
    mock.set_app_instance_lag(u32::MAX);
    let report = run_specs(&mock, &[&select_and_start("SAP system never registers")]).await;
    assert_eq!(report.exit_code(), 2, "{report:#?}");
    assert_eq!(report.specs[0].status, Status::Broken);
    let message = first_problem(&report);
    assert!(
        message.contains("hana_cluster")
            && message.contains("ensa_version")
            && message.contains("unknown")
            && message.contains("sap_systems"),
        "{message}"
    );
    assert_eq!(mock.starts(), 0, "no execution that wanda would drop");
}

#[tokio::test]
async fn a_scenario_the_stack_does_not_serve_tells_how_to_start_one() {
    let mock = Mock::start().await;
    mock.reject_resets_as_unknown_scenario();
    let text = spec("Other scenario", TWO_HOSTS_UP, "", "").replace(
        "hana-scale-up",
        "scenarios/photofinish/single-hana-single-app",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 2);
    let setup = &report.specs[0].steps[0];
    assert_eq!(setup.status_name(), "broken");
    let message = setup.message.as_deref().unwrap();
    assert!(
        message.contains("single-hana-single-app") && message.contains("barbecue up --scenario"),
        "{message}"
    );
}

/// Web 3.2.0 answers a cluster operation with 404 while the cluster does not hold the host
/// (OperationsPolicyPlug). In CI run 46187459187 "Operations pacemaker enable" posted about
/// 10 s after its reset, before web had attached node02, and broke. request_operation on a
/// cluster or a host of a cluster waits until web lists the host(s) as members.
#[tokio::test]
async fn a_cluster_host_operation_waits_until_the_host_is_a_member() {
    let mock = Mock::start().await;
    mock.set_membership_lag("node02", 3);
    let text = spec(
        "Operation waits for the node",
        TWO_HOSTS_UP,
        "  - request_operation: { operation: pacemaker_enable, target: { cluster: hana_cluster, host: node02 } }\n",
        "  - operation: { target: { cluster: hana_cluster, host: node02 }, result: updated, within: 1s, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    assert_eq!(
        mock.operation_404s(),
        0,
        "no post before node02 is a member"
    );
}

/// A 404 of a cluster operation within the bound is tried again: web may answer it a moment
/// after the membership shows.
#[tokio::test]
async fn a_cluster_operation_answered_404_is_tried_again() {
    let mock = Mock::start().await;
    mock.set_membership_lag("node02", 0);
    mock.reject_cluster_operations(2);
    let text = spec(
        "Operation retries 404",
        TWO_HOSTS_UP,
        "  - request_operation: { operation: cluster_maintenance_change, target: { cluster: hana_cluster }, params: { maintenance: true } }\n",
        "  - operation: { target: { cluster: hana_cluster }, result: updated, within: 1s, every: 20ms }\n",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 0, "{report:#?}");
    assert_eq!(mock.operation_404s(), 2);
}

#[tokio::test]
async fn a_cluster_operation_on_a_node_that_never_joins_breaks_the_spec() {
    let mock = Mock::start().await;
    mock.set_membership_lag("node02", u32::MAX);
    let text = spec(
        "Operation node never joins",
        TWO_HOSTS_UP,
        "  - request_operation: { operation: pacemaker_enable, target: { cluster: hana_cluster, host: node02 } }\n",
        "",
    );
    let report = run_specs(&mock, &[&text]).await;
    assert_eq!(report.exit_code(), 2, "{report:#?}");
    let message = first_problem(&report);
    assert!(
        message.contains("node02") && message.contains("hana_cluster"),
        "{message}"
    );
    assert_eq!(
        mock.operation_404s(),
        0,
        "no post on a cluster without the host"
    );
}
