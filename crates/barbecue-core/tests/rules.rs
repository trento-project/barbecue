// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use barbecue_core::model::Rules;
use barbecue_core::rules::override_path;
use std::path::Path;

fn rules(yaml: &str) -> Rules {
    serde_yaml_ng::from_str(yaml).unwrap()
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn rule_exact_match() {
    let rules = rules(
        "commands:\n  - id: a\n    command: crm_mon\n    args: { exact: [\"--inactive\", \"-X\"] }\n",
    );
    let hit = rules.match_command(
        "node01",
        &argv(&["/usr/sbin/crm_mon", "--inactive", "-X"]),
        None,
    );
    assert_eq!(hit.unwrap().id, "a");
    assert!(
        rules
            .match_command("node01", &argv(&["crm_mon", "--inactive"]), None)
            .is_none()
    );
    assert!(
        rules
            .match_command("node01", &argv(&["crm_mon", "--inactive", "-X", "x"]), None)
            .is_none()
    );
}

#[test]
fn rule_prefix_and_any() {
    let rules = rules(
        "commands:\n  - id: p\n    command: rpm\n    args: { prefix: [\"-q\"] }\n  - id: any\n    command: hostname\n",
    );
    assert_eq!(
        rules
            .match_command("h", &argv(&["rpm", "-q", "x"]), None)
            .unwrap()
            .id,
        "p"
    );
    assert!(
        rules
            .match_command("h", &argv(&["rpm", "-i"]), None)
            .is_none()
    );
    assert_eq!(
        rules
            .match_command("h", &argv(&["hostname", "-f"]), None)
            .unwrap()
            .id,
        "any"
    );
}

#[test]
fn rule_regex_match() {
    let rules = rules(
        "commands:\n  - id: r\n    command: zypper\n    args: { regex: \"^versioncmp \\\\d+\" }\n",
    );
    assert!(
        rules
            .match_command("h", &argv(&["zypper", "versioncmp", "12", "13"]), None)
            .is_some()
    );
    assert!(
        rules
            .match_command("h", &argv(&["zypper", "versioncmp", "x"]), None)
            .is_none()
    );
}

#[test]
fn rule_first_match_wins() {
    let rules = rules(
        "commands:\n  - id: first\n    command: saptune\n  - id: second\n    command: saptune\n    args: { exact: [status] }\n",
    );
    assert_eq!(
        rules
            .match_command("h", &argv(&["saptune", "status"]), None)
            .unwrap()
            .id,
        "first"
    );
}

#[test]
fn rule_host_filter() {
    let rules = rules("commands:\n  - id: only01\n    command: uptime\n    hosts: [node01]\n");
    assert!(
        rules
            .match_command("node01", &argv(&["uptime"]), None)
            .is_some()
    );
    assert!(
        rules
            .match_command("node02", &argv(&["uptime"]), None)
            .is_none()
    );
}

#[test]
fn rule_user_filter() {
    let rules = rules("commands:\n  - id: adm\n    command: hdbnsutil\n    user: prdadm\n");
    assert!(
        rules
            .match_command("h", &argv(&["hdbnsutil"]), Some("prdadm"))
            .is_some()
    );
    assert!(
        rules
            .match_command("h", &argv(&["hdbnsutil"]), Some("root"))
            .is_none()
    );
    assert!(
        rules
            .match_command("h", &argv(&["hdbnsutil"]), None)
            .is_none()
    );
}

#[test]
fn rule_defaults() {
    let rules = rules("commands:\n  - id: d\n    command: uptime\n");
    let rule = &rules.commands[0];
    assert_eq!(rule.exit_code, 0);
    assert!(rule.effects.is_empty() && rule.counters.is_empty());
}

#[test]
fn override_path_layout() {
    let path = override_path(
        Path::new("/s"),
        "node01",
        "crm_mon",
        &argv(&["--inactive", "-X"]),
    );
    assert_eq!(path, Path::new("/s/overrides/node01/crm_mon/--inactive_-X"));
    let path = override_path(Path::new("/s"), "n", "cat", &argv(&["/etc/os-release"]));
    assert_eq!(path, Path::new("/s/overrides/n/cat/%etc%os-release"));
}
