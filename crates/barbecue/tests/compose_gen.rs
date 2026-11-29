// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use barbecue::stack::compose::{self, AgentSource, ComposeSpec, External, FakeHost, Ports, Subnet};
use barbecue::stack::images::Images;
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
        ports: Ports::default(),
        hosts: hosts(),
        repo: PathBuf::from("/src/barbecue"),
        scenarios_root: PathBuf::from("/src/barbecue/scenarios"),
        scenario: "hana-scale-up".into(),
        templates: Some(PathBuf::from("/src/barbecue/templates")),
        state_dir: PathBuf::from("/src/barbecue/.barbecue/demo"),
        agent_source: AgentSource::Rpm,
        images: Images::Build,
        with_server,
        collector: false,
        arm64,
        external: None,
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
        // The GCP discovery asks metadata.google.internal, which fakehost serves locally.
        assert_eq!(
            extra,
            [
                "metadata.google.internal:169.254.169.254",
                "node01:172.31.0.11",
                "node02:172.31.0.12"
            ]
        );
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
            "127.0.0.1:24002:5672",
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

/// A stack on the templates built into barbecue mounts none: the controller image carries
/// them at `/templates`.
#[test]
fn without_a_template_folder_the_controller_uses_the_templates_of_its_image() {
    let mut spec = spec(false, false);
    spec.templates = None;
    let compose = generate(&spec);
    let controller = service(&compose, "controller");
    assert_eq!(
        strings(&controller["volumes"]),
        ["/src/barbecue/scenarios:/scenarios:ro"]
    );
    let command = strings(&controller["command"]);
    assert!(
        command
            .windows(2)
            .any(|w| w == ["--templates", "/templates"])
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
    assert_eq!(node["image"], "barbecue/fakehost:git-v3.2.0-demo");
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
    assert_eq!(node["image"], "barbecue/fakehost:rpm-3.2.0-demo");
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

fn published_ports(compose: &Value) -> Vec<u16> {
    let mut ports = Vec::new();
    for s in compose["services"].as_object().unwrap().values() {
        for port in strings(&s["ports"]) {
            // 127.0.0.1:<host>:<container>
            let host = port.split(':').nth(1).unwrap();
            ports.push(host.parse().unwrap());
        }
    }
    ports.sort_unstable();
    ports
}

/// A second stack runs beside the first: another port base, another subnet, the same
/// scenario.
fn second_stack() -> ComposeSpec {
    let subnet: Subnet = "172.31.8.0/24".parse().unwrap();
    let mut s = spec(true, false);
    s.project = "collect".into();
    s.subnet = subnet;
    s.ports = "25000".parse().unwrap();
    s.hosts = compose::relocate_hosts(subnet, &hosts());
    s
}

#[test]
fn two_projects_share_no_port_and_no_subnet() {
    let mut first = spec(true, false);
    first.project = "default".into();
    let first = generate(&first);
    let second = generate(&second_stack());

    let first_ports = published_ports(&first);
    let second_ports = published_ports(&second);
    assert_eq!(first_ports, [24000, 24001, 24002, 24900]);
    assert_eq!(second_ports, [25000, 25001, 25002, 25900]);

    let subnet = |c: &Value| {
        c.pointer("/networks/barbecue/ipam/config/0/subnet")
            .cloned()
    };
    assert_eq!(subnet(&first), Some(Value::from("172.31.0.0/24")));
    assert_eq!(subnet(&second), Some(Value::from("172.31.8.0/24")));
    assert_eq!(
        service(&second, "node01").pointer("/networks/barbecue/ipv4_address"),
        Some(&Value::from("172.31.8.11"))
    );
    assert_ne!(first["name"], second["name"]);
}

#[test]
fn every_published_port_follows_the_port_base() {
    let compose = generate(&second_stack());
    let mut published: Vec<String> = compose["services"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|s| strings(&s["ports"]))
        .collect();
    published.sort();
    assert_eq!(
        published,
        [
            "127.0.0.1:25000:4000",
            "127.0.0.1:25001:4000",
            "127.0.0.1:25002:5672",
            "127.0.0.1:25900:24900"
        ]
    );
    // The browser reaches web and wanda on the published ports.
    let web = service(&compose, "web");
    assert_eq!(
        web.pointer("/environment/CHECKS_SERVICE_BASE_URL"),
        Some(&Value::from("http://localhost:25001"))
    );
    assert_eq!(
        service(&compose, "wanda").pointer("/environment/CORS_ORIGIN"),
        Some(&Value::from("http://localhost:25000"))
    );
}

#[test]
fn port_bases_leave_room_for_every_offset() {
    assert_eq!(Ports::default().web(), 24000);
    assert_eq!(Ports::default().wanda(), 24001);
    assert_eq!(Ports::default().amqp(), 24002);
    assert_eq!(Ports::default().controller(), 24900);
    for bad in ["80", "1023", "64636", "nope"] {
        assert!(bad.parse::<Ports>().is_err(), "{bad} was accepted");
    }
    assert_eq!("64635".parse::<Ports>().unwrap().controller(), 65535);
}

#[test]
fn hosts_take_their_ips_from_the_subnet() {
    let default: Subnet = compose::DEFAULT_SUBNET.parse().unwrap();
    let ip = "172.31.0.11".parse().unwrap();
    // The host part of the model IP stays, the network part comes from the subnet.
    assert_eq!(default.relocate(ip).to_string(), "172.31.0.11");
    let other: Subnet = "172.31.8.0/24".parse().unwrap();
    assert_eq!(other.relocate(ip).to_string(), "172.31.8.11");
    let wide: Subnet = "10.20.0.0/16".parse().unwrap();
    assert_eq!(wide.relocate(ip).to_string(), "10.20.0.11");

    let moved = compose::relocate_hosts(other, &hosts());
    assert_eq!(moved[1].name, "node02");
    assert_eq!(moved[1].ip.to_string(), "172.31.8.12");
}

#[test]
fn the_controller_learns_the_subnet() {
    let compose = generate(&second_stack());
    assert_eq!(
        service(&compose, "controller").pointer("/environment/BARBECUE_SUBNET"),
        Some(&Value::from("172.31.8.0/24"))
    );
}

/// The default stack keeps its image names. Another project builds its own images, so a
/// build from another checkout never replaces the images of a running stack.
#[test]
fn a_second_project_builds_its_own_images() {
    let mut first = spec(false, false);
    first.project = "default".into();
    let first = generate(&first);
    assert_eq!(
        service(&first, "controller")["image"],
        "barbecue/controller:local"
    );
    assert_eq!(
        service(&first, "node01")["image"],
        "barbecue/fakehost:rpm-3.2.0"
    );
    for name in ["controller", "node01"] {
        assert_eq!(
            service(&first, name).pointer("/build/args/CARGO_TARGET_CACHE"),
            None,
            "{name}"
        );
    }

    let second = generate(&second_stack());
    assert_eq!(
        service(&second, "controller")["image"],
        "barbecue/controller:local-collect"
    );
    assert_eq!(
        service(&second, "node01")["image"],
        "barbecue/fakehost:rpm-3.2.0-collect"
    );
    // Cargo decides freshness by file times, so two checkouts must not share a target cache.
    for name in ["controller", "node01"] {
        assert_eq!(
            service(&second, name).pointer("/build/args/CARGO_TARGET_CACHE"),
            Some(&Value::from("barbecue-target-amd64-collect")),
            "{name}"
        );
    }
}

/// Prebuilt images: compose pulls the published names and builds nothing, whatever the
/// project is called.
#[test]
fn prebuilt_images_are_pulled_and_not_built() {
    let mut s = second_stack();
    s.images = Images::Prebuilt {
        registry: "ghcr.io/trento-project".into(),
        tag: "0.1.0".into(),
    };
    let compose = generate(&s);
    let controller = service(&compose, "controller");
    assert_eq!(
        controller["image"],
        "ghcr.io/trento-project/barbecue-controller:0.1.0"
    );
    assert!(controller.get("build").is_none(), "{controller}");
    for host in hosts() {
        let node = service(&compose, &host.name);
        assert_eq!(
            node["image"],
            "ghcr.io/trento-project/barbecue-fakehost:0.1.0-agent-3.2.0"
        );
        assert!(node.get("build").is_none(), "{node}");
        assert_eq!(node["platform"], "linux/amd64");
    }
}

/// Collector mode: the controller takes the agent payloads, so there is no web, wanda or
/// PostgreSQL. RabbitMQ stays, because the agent does not start without it.
#[test]
fn a_collector_stack_runs_the_controller_rabbitmq_and_the_hosts() {
    let mut s = spec(false, false);
    s.collector = true;
    let compose = generate(&s);
    let mut names: Vec<&String> = compose["services"].as_object().unwrap().keys().collect();
    names.sort();
    assert_eq!(names, ["controller", "node01", "node02", "rabbitmq"]);
    assert_eq!(published_ports(&compose), [24900]);
    assert!(compose.pointer("/volumes/rabbitmq-data").is_some());
    assert!(compose.pointer("/volumes/postgres-data").is_none());
}

#[test]
fn a_stack_is_either_a_collector_or_has_a_server() {
    let mut s = spec(true, false);
    s.collector = true;
    let error = compose::render(&s).unwrap_err().to_string();
    assert!(error.contains("collector"), "{error}");
}

/// fakehost adds the model addresses inside the container and routes the metadata address
/// to itself: that needs NET_ADMIN, which stays inside the container network namespace.
#[test]
fn fake_hosts_may_change_their_own_network() {
    let compose = generate(&spec(false, false));
    for host in hosts() {
        assert_eq!(
            strings(&service(&compose, &host.name)["cap_add"]),
            ["NET_ADMIN"],
            "{}",
            host.name
        );
    }
    assert!(service(&compose, "controller").get("cap_add").is_none());
}

/// A stack whose agents talk to a Trento server outside the stack: `up --server-url`.
fn external_stack(ca: bool) -> ComposeSpec {
    let mut s = spec(false, false);
    s.external = Some(External {
        extra_hosts: vec![
            "host.docker.internal:host-gateway".into(),
            "trento.127.0.0.1.sslip.io:host-gateway".into(),
        ],
        ca_file: ca.then(|| PathBuf::from("/src/barbecue/.barbecue/demo/ca.pem")),
        server_url: "https://trento.127.0.0.1.sslip.io:31443".into(),
        amqp_address: "host.docker.internal:31002".into(),
    });
    s
}

/// The agents reach a server on this machine through the names compose maps to the docker
/// host.
#[test]
fn an_external_stack_maps_the_server_names_to_the_docker_host() {
    let compose = generate(&external_stack(false));
    for host in hosts() {
        let extra = strings(&service(&compose, &host.name)["extra_hosts"]);
        for name in [
            "host.docker.internal:host-gateway",
            "trento.127.0.0.1.sslip.io:host-gateway",
            "node01:172.31.0.11",
            "metadata.google.internal:169.254.169.254",
        ] {
            assert!(
                extra.contains(&name.to_string()),
                "{}: {extra:?}",
                host.name
            );
        }
        // fakehost writes the /etc/hosts of the model: it keeps docker's lines for these.
        assert_eq!(
            service(&compose, &host.name).pointer("/environment/BARBECUE_KEEP_HOSTS"),
            Some(&Value::from(
                "host.docker.internal,trento.127.0.0.1.sslip.io"
            )),
            "{}",
            host.name
        );
    }
    let plain = generate(&spec(false, false));
    assert_eq!(
        service(&plain, "node01").pointer("/environment/BARBECUE_KEEP_HOSTS"),
        None
    );
}

/// The CA goes read-only into every fake host, and fakehost puts it in the trust store
/// before the agent starts.
#[test]
fn an_external_stack_with_a_ca_mounts_it_into_every_fake_host() {
    let compose = generate(&external_stack(true));
    for host in hosts() {
        let s = service(&compose, &host.name);
        assert_eq!(
            strings(&s["volumes"]),
            ["/src/barbecue/.barbecue/demo/ca.pem:/run/barbecue/ca.pem:ro"],
            "{}",
            host.name
        );
        assert_eq!(
            s.pointer("/environment/BARBECUE_CA_FILE"),
            Some(&Value::from("/run/barbecue/ca.pem"))
        );
    }
    let without = generate(&external_stack(false));
    let node = service(&without, "node01");
    assert!(node.get("volumes").is_none());
    assert_eq!(node.pointer("/environment/BARBECUE_CA_FILE"), None);
}

/// `up` runs the preflight before the hosts start: the fake-host image, the same names and
/// the same CA, on demand only (a profile), and without a static IP of a host.
#[test]
fn an_external_stack_has_a_preflight_on_demand() {
    let compose = generate(&external_stack(true));
    let preflight = service(&compose, "preflight");
    let node = service(&compose, "node01");
    assert_eq!(preflight["image"], node["image"]);
    assert_eq!(preflight["build"], node["build"]);
    assert_eq!(preflight["platform"], "linux/amd64");
    assert_eq!(strings(&preflight["profiles"]), ["preflight"]);
    assert_eq!(
        strings(&preflight["entrypoint"]),
        ["/usr/local/bin/fakehost", "preflight"]
    );
    assert_eq!(
        strings(&preflight["command"]),
        [
            "--http",
            "https://trento.127.0.0.1.sslip.io:31443",
            "--tcp",
            "host.docker.internal:31002"
        ]
    );
    assert_eq!(preflight["extra_hosts"], node["extra_hosts"]);
    assert_eq!(preflight["volumes"], node["volumes"]);
    assert_eq!(
        preflight.pointer("/environment/BARBECUE_CA_FILE"),
        Some(&Value::from("/run/barbecue/ca.pem"))
    );
    assert_eq!(
        preflight.pointer("/networks/barbecue/ipv4_address"),
        None,
        "a static IP would collide with a running host"
    );
    assert!(preflight.get("ports").is_none());

    // Stacks without an external server have no preflight.
    for s in [spec(false, false), spec(true, false)] {
        assert!(generate(&s).pointer("/services/preflight").is_none());
    }
}

#[test]
fn a_host_may_not_take_the_name_of_the_preflight() {
    let mut s = external_stack(false);
    s.hosts[0].name = "preflight".into();
    let error = compose::render(&s).unwrap_err().to_string();
    assert!(error.contains("preflight"), "{error}");
}

/// `down --deregister` stops the agents first: it reads the fake hosts back from the file.
#[test]
fn the_fake_host_services_come_back_from_the_compose_file() {
    for s in [external_stack(true), spec(true, false)] {
        let text = compose::render(&s).unwrap();
        assert_eq!(
            compose::fake_host_services(&text).unwrap(),
            ["node01", "node02"]
        );
    }
}
