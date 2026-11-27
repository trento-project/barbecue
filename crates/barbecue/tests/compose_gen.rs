// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use barbecue::stack::compose::{self, AgentSource, ComposeSpec, FakeHost, Subnet};
use barbecue_core::model::Scenario;
use serde_json::Value;
use std::path::{Path, PathBuf};

fn hosts() -> Vec<FakeHost> {
    vec![
        FakeHost {
            name: "node01".into(),
            ip: "172.31.0.11".parse().unwrap(),
        },
        FakeHost {
            name: "node02".into(),
            ip: "172.31.0.12".parse().unwrap(),
        },
    ]
}

fn spec(with_server: bool, arm64: bool) -> ComposeSpec {
    ComposeSpec {
        project: "demo".into(),
        subnet: "172.31.0.0/24".parse().unwrap(),
        hosts: hosts(),
        repo: PathBuf::from("/src/barbecue"),
        scenarios_root: PathBuf::from("/src/barbecue/scenarios"),
        scenario: "hana-scale-up".into(),
        templates: PathBuf::from("/src/barbecue/templates"),
        state_dir: PathBuf::from("/src/barbecue/.barbecue/demo"),
        agent_source: AgentSource::Rpm,
        with_server,
        arm64,
    }
}

fn generate(spec: &ComposeSpec) -> Value {
    let text = compose::render(spec).expect("compose renders");
    serde_yaml_ng::from_str(&text).expect("compose is YAML")
}

fn service<'a>(compose: &'a Value, name: &str) -> &'a Value {
    compose
        .pointer(&format!("/services/{name}"))
        .unwrap_or_else(|| panic!("no service {name}"))
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn compose_has_static_ips() {
    let compose = generate(&spec(true, false));
    assert_eq!(compose["name"], "barbecue-demo");
    assert_eq!(
        compose.pointer("/networks/barbecue/ipam/config/0/subnet"),
        Some(&Value::from("172.31.0.0/24"))
    );
    for host in hosts() {
        let s = service(&compose, &host.name);
        assert_eq!(s["hostname"], host.name.as_str());
        assert_eq!(
            s.pointer("/networks/barbecue/ipv4_address"),
            Some(&Value::from(host.ip.to_string())),
            "{}",
            host.name
        );
        assert_eq!(s["platform"], "linux/amd64");
        assert_eq!(s["init"], true);
    }
}

#[test]
fn compose_keeps_dynamic_addresses_away_from_the_static_ones() {
    let compose = generate(&spec(true, false));
    // Services without a static IP take addresses from the upper half only.
    assert_eq!(
        compose.pointer("/networks/barbecue/ipam/config/0/ip_range"),
        Some(&Value::from("172.31.0.128/25"))
    );
}

#[test]
fn compose_extra_hosts_cover_all_hosts() {
    let compose = generate(&spec(false, false));
    for host in hosts() {
        let mut extra = strings(&service(&compose, &host.name)["extra_hosts"]);
        extra.sort();
        assert_eq!(extra, ["node01:172.31.0.11", "node02:172.31.0.12"]);
    }
}

#[test]
fn compose_fake_hosts_reach_the_controller() {
    let compose = generate(&spec(false, false));
    for host in hosts() {
        let s = service(&compose, &host.name);
        assert_eq!(
            s.pointer("/environment/BARBECUE_CONTROLLER"),
            Some(&Value::from("http://controller:24900"))
        );
        assert_eq!(
            s.pointer("/environment/BARBECUE_HOST"),
            Some(&Value::from(host.name.as_str()))
        );
        assert_eq!(
            strings(&s["env_file"]),
            ["/src/barbecue/.barbecue/demo/barbecue.env"]
        );
    }
}

#[test]
fn compose_binds_localhost_only() {
    let compose = generate(&spec(true, false));
    let services = compose["services"].as_object().unwrap();
    let mut published = Vec::new();
    for (name, s) in services {
        for port in strings(&s["ports"]) {
            assert!(
                port.starts_with("127.0.0.1:"),
                "{name} publishes {port} beyond localhost"
            );
            published.push(port);
        }
    }
    published.sort();
    assert_eq!(
        published,
        [
            "127.0.0.1:24000:4000",
            "127.0.0.1:24001:4000",
            "127.0.0.1:24900:24900"
        ]
    );
}

#[test]
fn compose_erl_flags_on_arm64() {
    let arm = generate(&spec(true, true));
    for name in ["web", "wanda"] {
        assert_eq!(
            service(&arm, name).pointer("/environment/ERL_FLAGS"),
            Some(&Value::from("+JMsingle true")),
            "{name}"
        );
    }
    // The rabbitmq image runs OTP 25, which has no +JMsingle and refuses to boot with it.
    assert_eq!(
        service(&arm, "rabbitmq").pointer("/environment/ERL_FLAGS"),
        None
    );
    let amd = generate(&spec(true, false));
    for name in ["web", "wanda", "rabbitmq"] {
        assert_eq!(
            service(&amd, name).pointer("/environment/ERL_FLAGS"),
            None,
            "{name}"
        );
    }
}

#[test]
fn compose_without_server_runs_only_the_controller_and_the_hosts() {
    let compose = generate(&spec(false, false));
    let mut names: Vec<&String> = compose["services"].as_object().unwrap().keys().collect();
    names.sort();
    assert_eq!(names, ["controller", "node01", "node02"]);
}

#[test]
fn compose_mounts_scenarios_and_templates_read_only() {
    let compose = generate(&spec(false, false));
    let controller = service(&compose, "controller");
    let volumes = strings(&controller["volumes"]);
    assert!(volumes.contains(&"/src/barbecue/scenarios:/scenarios:ro".to_string()));
    assert!(volumes.contains(&"/src/barbecue/templates:/templates:ro".to_string()));
    let command = strings(&controller["command"]);
    assert!(
        command
            .windows(2)
            .any(|w| w == ["--scenario", "/scenarios/hana-scale-up"])
    );
}

#[test]
fn compose_wanda_reads_the_checks_volume_read_only() {
    let compose = generate(&spec(true, false));
    assert!(
        strings(&service(&compose, "checks")["volumes"])
            .contains(&"checks:/usr/share/trento/checks".to_string())
    );
    assert!(
        strings(&service(&compose, "wanda")["volumes"])
            .contains(&"checks:/usr/share/trento/checks:ro".to_string())
    );
}

#[test]
fn compose_rejects_a_host_outside_the_subnet() {
    let mut s = spec(false, false);
    s.hosts[1].ip = "10.10.0.12".parse().unwrap();
    let error = compose::render(&s).unwrap_err().to_string();
    assert!(error.contains("node02"), "{error}");
    assert!(error.contains("172.31.0.0/24"), "{error}");
}

#[test]
fn compose_rejects_a_host_on_the_gateway_or_in_the_dynamic_range() {
    for ip in ["172.31.0.1", "172.31.0.200", "172.31.0.0"] {
        let mut s = spec(false, false);
        s.hosts[0].ip = ip.parse().unwrap();
        assert!(compose::render(&s).is_err(), "{ip} was accepted");
    }
}

#[test]
fn compose_builds_the_agent_source_into_the_image() {
    let mut s = spec(false, false);
    s.agent_source = "git:v3.2.0".parse().unwrap();
    let compose = generate(&s);
    let node = service(&compose, "node01");
    assert_eq!(
        node.pointer("/build/args/AGENT_SOURCE"),
        Some(&Value::from("git"))
    );
    assert_eq!(
        node.pointer("/build/args/AGENT_REF"),
        Some(&Value::from("v3.2.0"))
    );
    assert_eq!(node["image"], "barbecue/fakehost:git-v3.2.0");
}

/// The global constraint pins the agent to 3.2.0: the image asks zypper for exactly that
/// version, and the tag names it, so an older floating image is never reused.
#[test]
fn compose_pins_the_agent_rpm_version() {
    let compose = generate(&spec(false, false));
    let node = service(&compose, "node01");
    assert_eq!(
        node.pointer("/build/args/AGENT_SOURCE"),
        Some(&Value::from("rpm"))
    );
    assert_eq!(
        node.pointer("/build/args/AGENT_VERSION"),
        Some(&Value::from("3.2.0"))
    );
    assert_eq!(node["image"], "barbecue/fakehost:rpm-3.2.0");
}

#[test]
fn agent_sources_parse() {
    assert_eq!("rpm".parse::<AgentSource>().unwrap(), AgentSource::Rpm);
    assert_eq!(
        "git:main".parse::<AgentSource>().unwrap(),
        AgentSource::Git("main".into())
    );
    assert_eq!(
        "file:/tmp/trento-agent".parse::<AgentSource>().unwrap(),
        AgentSource::File(PathBuf::from("/tmp/trento-agent"))
    );
    assert!("git:".parse::<AgentSource>().is_err());
    assert!("zip".parse::<AgentSource>().is_err());
}

#[test]
fn subnets_parse_and_reject_nonsense() {
    let subnet: Subnet = "172.31.0.0/24".parse().unwrap();
    assert_eq!(subnet.to_string(), "172.31.0.0/24");
    assert!("172.31.0.5/24".parse::<Subnet>().is_err(), "host bits set");
    assert!("172.31.0.0/30".parse::<Subnet>().is_err(), "too small");
    assert!("172.31.0.0".parse::<Subnet>().is_err(), "no prefix");
}

#[test]
fn the_shipped_scenario_fits_the_default_subnet() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let scenario = Scenario::load(
        &root.join("scenarios/hana-scale-up"),
        &root.join("templates"),
        None,
    )
    .unwrap();
    let mut s = spec(true, false);
    s.subnet = compose::DEFAULT_SUBNET.parse().unwrap();
    s.hosts = compose::fake_hosts(&scenario.model).unwrap();
    assert_eq!(s.hosts.len(), 2);
    compose::render(&s).expect("the shipped scenario fits the default subnet");
}
