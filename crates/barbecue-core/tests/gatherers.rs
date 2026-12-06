// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The inputs of the checks gatherers of agent v3.2.0
//! (`internal/factsengine/gatherers/`), rendered for the hosts of `hana-scale-up` and parsed
//! the way the agent parses them. Where the agent's parsing is small, these tests copy it.

use barbecue_core::crypt::sha512_crypt;
use barbecue_core::model::{Patch, Scenario};
use barbecue_core::patch::apply;
use barbecue_core::render::Renderer;
use barbecue_core::surface::World;
use base64::Engine as _;
use regex::Regex;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Fixture {
    scenario: Scenario,
    renderer: Renderer,
    model: serde_json::Value,
    counters: BTreeMap<String, u64>,
}

struct Answer {
    rule: String,
    stdout: String,
    exit_code: i32,
}

impl Fixture {
    fn new() -> Fixture {
        let dir = root().join("scenarios/hana-scale-up");
        let templates = root().join("templates");
        let scenario = Scenario::load(&dir, &templates, None).unwrap();
        let renderer = Renderer::new(&templates, &dir).unwrap();
        let model = scenario.model.clone();
        Fixture {
            scenario,
            renderer,
            model,
            counters: BTreeMap::new(),
        }
    }

    /// An imported landscape of `scenarios/photofinish/`, with the baselines of its
    /// environment.
    fn imported(folder: &str) -> Fixture {
        let dir = root().join("scenarios/photofinish").join(folder);
        let templates = root().join("templates");
        let scenario = Scenario::load(&dir, &templates, None).unwrap();
        let renderer = Renderer::new(&templates, &dir).unwrap();
        let model = scenario.model.clone();
        Fixture {
            scenario,
            renderer,
            model,
            counters: BTreeMap::new(),
        }
    }

    /// A hand-made variant of `scenarios/variants/`.
    fn variant(folder: &str) -> Fixture {
        let dir = root().join("scenarios/variants").join(folder);
        let templates = root().join("templates");
        let scenario = Scenario::load(&dir, &templates, None).unwrap();
        let renderer = Renderer::new(&templates, &dir).unwrap();
        let model = scenario.model.clone();
        Fixture {
            scenario,
            renderer,
            model,
            counters: BTreeMap::new(),
        }
    }

    fn patched(mut self, patches: &[Patch]) -> Fixture {
        for p in patches {
            apply(&mut self.model, p).unwrap();
        }
        self
    }

    fn world(&self) -> World<'_> {
        World {
            rules: &self.scenario.rules,
            renderer: &self.renderer,
            library: &self.scenario.library,
            model: &self.model,
            converted_model: None,
            counters: &self.counters,
        }
    }

    /// The answer of the rule that matches, or `None` when no rule matches.
    fn try_run(&self, host: &str, argv: &[&str], user: Option<&str>) -> Option<Answer> {
        let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
        let world = self.world();
        let rule = world.find_command(host, &argv, user, None).unwrap()?;
        Some(Answer {
            rule: rule.id.clone(),
            stdout: world.command(rule, host, &argv, user, None).unwrap(),
            exit_code: world.exit_code(rule, host, &argv, user, None).unwrap(),
        })
    }

    fn run(&self, host: &str, argv: &[&str]) -> Answer {
        self.try_run(host, argv, None)
            .unwrap_or_else(|| panic!("no rule for {argv:?} on {host}"))
    }

    fn files(&self, host: &str) -> BTreeMap<String, barbecue_core::api::RenderedFile> {
        self.world()
            .files(host)
            .unwrap()
            .into_iter()
            .map(|f| (f.path.clone(), f))
            .collect()
    }

    fn try_file(&self, host: &str, path: &str) -> Option<String> {
        let file = self.files(host).remove(path)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&file.content_b64)
            .unwrap();
        Some(String::from_utf8(bytes).unwrap())
    }

    fn file(&self, host: &str, path: &str) -> String {
        self.try_file(host, path)
            .unwrap_or_else(|| panic!("{host} has no {path}"))
    }

    /// The rule id and the fault text of a SOAP operation whose rule answers a fault.
    fn soap_fault(&self, host: &str, instance: &str, operation: &str) -> Option<(String, String)> {
        let world = self.world();
        let rule = world.find_soap(host, instance, operation).unwrap()?;
        let text = world.soap_fault(rule, host, instance, operation).unwrap()?;
        Some((rule.id.clone(), text))
    }

    /// The response element of a SOAP operation, or `None` for the SOAP fault.
    fn soap(&self, host: &str, instance: &str, operation: &str) -> Option<String> {
        let world = self.world();
        let rule = world.find_soap(host, instance, operation).unwrap()?;
        if rule.fault.is_some() {
            return None;
        }
        Some(world.soap(rule, host, instance, operation).unwrap())
    }
}

fn set(path: &str, value: serde_json::Value) -> Patch {
    Patch::Set {
        path: path.into(),
        value,
    }
}

/// A host with a name and nothing else, in no cluster: the new rules must leave it alone.
fn bare() -> Fixture {
    Fixture::new().patched(&[
        set(
            "hosts",
            json!([{"name": "node01", "ip": "172.31.0.11", "machine_id": "0"}]),
        ),
        set("clusters", json!([])),
    ])
}

// hosts@v1 (hostsfile.go): the lines of /etc/hosts without comments and blank lines, each
// matched by `(\S+)\s+(.+)`. Every name maps to the list of its addresses.

fn hosts_map(text: &str) -> BTreeMap<String, Vec<String>> {
    let re = Regex::new(r"(?m)(?P<ip>\S+)\s+(?P<hostnames>.+)").unwrap();
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in text.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let m = re.captures(line).expect("invalid hosts file structure");
        for name in m["hostnames"].split_whitespace() {
            map.entry(name.to_string())
                .or_default()
                .push(m["ip"].to_string());
        }
    }
    map
}

/// Like the file that compose writes, /etc/hosts names every host of the model with its
/// stack address, and the GCP metadata name.
#[test]
fn hosts_lists_every_cluster_node_with_the_same_address_on_both_nodes() {
    let f = Fixture::new();
    let maps: Vec<_> = ["node01", "node02"]
        .iter()
        .map(|h| hosts_map(&f.file(h, "/etc/hosts")))
        .collect();
    assert_eq!(maps[0]["node01"], ["172.31.0.11"]);
    assert_eq!(maps[0]["node02"], ["172.31.0.12"]);
    assert_eq!(maps[0]["localhost"], ["127.0.0.1", "::1"]);
    assert_eq!(maps[0]["metadata.google.internal"], ["169.254.169.254"]);
    // Check 438525 compares the addresses of the cluster nodes across the nodes.
    assert_eq!(maps[0], maps[1]);
}

/// An entry of `network.hosts` comes first and replaces the line of a host it names, so an
/// FQDN line wins (go-fqdn takes the first line that holds the host name).
#[test]
fn a_network_hosts_entry_comes_first_and_replaces_the_line_of_the_host_it_names() {
    let f = Fixture::new().patched(&[set(
        "hosts[name=node02].network.hosts",
        json!([{"ip": "172.31.0.111", "names": ["node01.example.com", "node01"]}]),
    )]);
    let text = f.file("node02", "/etc/hosts");
    let map = hosts_map(&text);
    assert_eq!(map["node01"], ["172.31.0.111"]);
    assert_eq!(map["node01.example.com"], ["172.31.0.111"]);
    assert_eq!(map["node02"], ["172.31.0.12"]);
    let first = text.lines().position(|l| l.contains("node01")).unwrap();
    let second = text.lines().position(|l| l.contains("node02")).unwrap();
    assert!(first < second, "{text}");
}

#[test]
fn a_host_without_network_hosts_keeps_the_hosts_file_of_its_container() {
    assert!(bare().try_file("node01", "/etc/hosts").is_none());
}

// passwd@v1 (passwd.go): every line of /etc/passwd has 7 fields. groups@v1 (groups.go): every
// line of /etc/group has 4 fields and a numeric group id.

/// The rendered account files hold the model's accounts only. fakehost puts them over the
/// image's own accounts (crates/fakehost/src/sync.rs), so the image keeps root, messagebus
/// and the others with their real ids.
#[test]
fn passwd_has_the_sap_and_cluster_users_and_leaves_the_image_accounts_to_fakehost() {
    let f = Fixture::new();
    let text = f.file("node01", "/etc/passwd");
    let users: BTreeMap<String, Vec<String>> = text
        .lines()
        .map(|line| {
            let fields: Vec<String> = line.split(':').map(str::to_string).collect();
            assert_eq!(fields.len(), 7, "invalid passwd line {line:?}");
            (fields[0].clone(), fields)
        })
        .collect();
    assert_eq!(
        users.keys().map(String::as_str).collect::<Vec<_>>(),
        ["hacluster", "prdadm"]
    );
    assert_eq!(
        users["prdadm"][2..],
        [
            "1001",
            "79",
            "SAP System Administrator",
            "/home/prdadm",
            "/bin/sh"
        ]
    );
    assert_eq!(users["hacluster"][3], "90");
}

#[test]
fn group_has_the_sap_and_cluster_groups_with_their_members() {
    let f = Fixture::new();
    let text = f.file("node02", "/etc/group");
    let groups: BTreeMap<String, (u64, Vec<String>)> = text
        .lines()
        .map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            assert_eq!(fields.len(), 4, "invalid group line {line:?}");
            let gid: u64 = fields[2].parse().expect("numeric gid");
            let users: Vec<String> = fields[3]
                .split(',')
                .filter(|u| !u.is_empty())
                .map(str::to_string)
                .collect();
            (fields[0].to_string(), (gid, users))
        })
        .collect();
    assert_eq!(groups["sapsys"].0, 79);
    assert_eq!(groups["haclient"], (90, vec!["hacluster".to_string()]));
    assert_eq!(
        groups.keys().map(String::as_str).collect::<Vec<_>>(),
        ["haclient", "sapinst", "sapsys"]
    );
}

#[test]
fn a_host_without_users_keeps_the_account_files_of_its_container() {
    let f = bare();
    for path in ["/etc/passwd", "/etc/group", "/etc/shadow"] {
        assert!(f.try_file("node01", path).is_none(), "{path}");
    }
}

// verify_password@v1 (verifypassword.go) runs the image's real `getent shadow hacluster`,
// which reads /etc/shadow. It wants 9 fields, a hash without `!*:;\`, and checks the hash
// against the unsafe password `linux`.

fn shadow_hash(text: &str, user: &str) -> String {
    let line = text
        .lines()
        .find(|l| l.starts_with(&format!("{user}:")))
        .unwrap_or_else(|| panic!("{user} missing from shadow"));
    let fields: Vec<&str> = line.split(':').collect();
    assert_eq!(
        fields.len(),
        9,
        "shadow output does not have 9 fields: {line}"
    );
    fields[1].to_string()
}

#[test]
fn shadow_holds_a_test_password_for_hacluster_that_is_not_linux() {
    let f = Fixture::new();
    let hash = shadow_hash(&f.file("node01", "/etc/shadow"), "hacluster");
    assert!(hash.starts_with("$6$barbecue$"), "{hash}");
    assert!(!hash.contains(['!', '*', ':', ';', '\\']), "{hash}");
    assert_ne!(hash, sha512_crypt("linux", "barbecue").unwrap());
    assert_eq!(
        hash,
        sha512_crypt("barbecue-test-only", "barbecue").unwrap()
    );
    // Accounts without a password are locked. The image accounts come from fakehost.
    let shadow = f.file("node01", "/etc/shadow");
    assert_eq!(shadow_hash(&shadow, "prdadm"), "!");
    let names: Vec<&str> = shadow.lines().filter_map(|l| l.split(':').next()).collect();
    assert_eq!(names, ["hacluster", "prdadm"]);
    assert_eq!(f.files("node01")["/etc/shadow"].mode, 0o640);
}

#[test]
fn shadow_with_the_password_linux_is_what_the_agent_calls_unsafe() {
    let f = Fixture::new().patched(&[set(
        "hosts[name=node01].os.users.hacluster.password",
        json!("linux"),
    )]);
    let hash = shadow_hash(&f.file("node01", "/etc/shadow"), "hacluster");
    assert_eq!(hash, sha512_crypt("linux", "barbecue").unwrap());
}

// sudoers@v1 (sudoers.go) runs `/usr/bin/sudo -l -U <sid>adm` for each SAP system folder.

#[derive(Debug, PartialEq)]
struct Privilege {
    run_as_user: String,
    run_as_group: String,
    no_password: bool,
    commands: Vec<String>,
}

/// `parseUserPrivileges` of the agent. `None` is the agent's parse error.
fn parse_sudo(output: &str) -> Option<Vec<Privilege>> {
    let start = Regex::new(r"^User\s+\S+\s+may run the following commands on").unwrap();
    let entry = Regex::new(r"^\s*\(([^)]+)\)\s*(?:(([A-Z]+:)+)\s*)?(.*)$").unwrap();
    let mut inside = false;
    let mut privileges = Vec::new();
    for line in output.lines() {
        if start.is_match(line) {
            inside = true;
            continue;
        }
        if !inside || line.trim().is_empty() {
            continue;
        }
        let Some(m) = entry.captures(line) else {
            continue;
        };
        let parts: Vec<&str> = m[1].split(':').collect();
        let flags = m.get(2).map_or("", |f| f.as_str());
        privileges.push(Privilege {
            run_as_user: parts[0].trim().to_string(),
            run_as_group: parts.get(1).map_or("", |g| g.trim()).to_string(),
            no_password: flags.split(':').any(|f| f.trim() == "NOPASSWD"),
            commands: m[4]
                .split(',')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_string)
                .collect(),
        });
    }
    inside.then_some(privileges)
}

#[test]
fn sudo_lists_the_hook_commands_of_the_sid_admin_that_checks_8f6362_and_8f6363_want() {
    let f = Fixture::new();
    let answer = f.run("node01", &["/usr/bin/sudo", "-l", "-U", "prdadm"]);
    assert_eq!(answer.rule, "sudo-list");
    assert_eq!(answer.exit_code, 0);
    let privileges = parse_sudo(&answer.stdout).expect("a privileges section");
    let commands: Vec<&str> = privileges
        .iter()
        .flat_map(|p| p.commands.iter().map(String::as_str))
        .collect();
    assert_eq!(
        commands,
        [
            "/usr/sbin/crm_attribute -n hana_prd_site_srHook_*",
            r"/usr/sbin/SAPHanaSR-hookHelper --sid\=PRD --case\=checkTakeover",
        ]
    );
    assert!(
        privileges
            .iter()
            .all(|p| p.no_password && p.run_as_user == "ALL")
    );
    assert!(privileges.iter().all(|p| p.run_as_group.is_empty()));
}

#[test]
fn sudo_for_a_user_without_privileges_is_a_parse_error_for_the_agent() {
    let f = Fixture::new().patched(&[set("hosts[name=node01].os.sudoers.prdadm", json!([]))]);
    let answer = f.run("node01", &["/usr/bin/sudo", "-l", "-U", "prdadm"]);
    assert_eq!(parse_sudo(&answer.stdout), None, "{}", answer.stdout);
    let other = f.run("node01", &["/usr/bin/sudo", "-l", "-U", "nobody"]);
    assert_eq!(parse_sudo(&other.stdout), None, "{}", other.stdout);
}

#[test]
fn a_host_without_sudoers_has_no_sudo() {
    assert!(
        bare()
            .try_run("node01", &["/usr/bin/sudo", "-l", "-U", "prdadm"], None)
            .is_none()
    );
}

// ini_files@v1 (ini_files.go) reads global.ini of every SAP system with go-ini, which is case
// sensitive.

fn parse_ini(text: &str) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut current = String::from("DEFAULT");
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = name.to_string();
            continue;
        }
        let (k, v) = line.split_once('=').expect("key = value");
        sections
            .entry(current.clone())
            .or_default()
            .insert(k.trim().to_string(), v.trim().to_string());
    }
    sections
}

#[test]
fn global_ini_has_the_classic_sr_hooks_of_checks_2a4bee_2a4bef_and_2a4bf0() {
    let f = Fixture::new();
    for host in ["node01", "node02"] {
        let ini = parse_ini(&f.file(host, "/usr/sap/PRD/SYS/global/hdb/custom/config/global.ini"));
        for (section, provider, order) in [
            ("ha_dr_provider_saphanasr", "SAPHanaSR", "1"),
            ("ha_dr_provider_sustkover", "susTkOver", "2"),
            ("ha_dr_provider_suschksrv", "susChkSrv", "3"),
        ] {
            let s = &ini[section];
            assert_eq!(s["provider"], provider, "{host} {section}");
            assert_eq!(s["path"], "/usr/share/SAPHanaSR", "{host} {section}");
            assert_eq!(s["execution_order"], order, "{host} {section}");
        }
        assert!(ini["system_replication"].contains_key("site_name"));
    }
}

// os-release@v1 (osrelease.go) parses /etc/os-release with go-envparse.

fn parse_env(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (k, v) = l.split_once('=').expect("KEY=value");
            let v = v
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(v);
            (k.to_string(), v.replace("\\\"", "\""))
        })
        .collect()
}

#[test]
fn os_release_comes_from_the_model() {
    let f = Fixture::new();
    let release = parse_env(&f.file("node01", "/etc/os-release"));
    assert_eq!(release["NAME"], "SLES");
    assert_eq!(release["VERSION"], "16.0");
    assert_eq!(release["VERSION_ID"], "16.0");
    assert_eq!(release["ID"], "sles");
    assert!(bare().try_file("node01", "/etc/os-release").is_none());
}

// sysctl@v1 (sysctl.go) runs `/sbin/sysctl -a` and splits each line at the first `=`.

#[test]
fn sysctl_prints_the_kernel_parameters_of_the_model() {
    let f = Fixture::new();
    let answer = f.run("node01", &["/sbin/sysctl", "-a"]);
    assert_eq!(answer.rule, "sysctl-all");
    let values: BTreeMap<&str, &str> = answer
        .stdout
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect();
    assert_eq!(values["kernel.numa_balancing"], "0");
    assert_eq!(values["vm.max_map_count"], "2147483647");
    assert!(
        bare()
            .try_run("node01", &["/sbin/sysctl", "-a"], None)
            .is_none()
    );
}

// fs_usage@v1 (fs_usage.go) runs `/usr/bin/df -k -P -- [path]`. The first line can be the
// header, every other line must match the agent's expression.

fn parse_df(output: &str) -> Vec<(String, u64, u64, i64, u64, String)> {
    let re = Regex::new(r"^(.*?) +(\d+) +(\d+) +(-?\d+) +(\d+)% +(.*)$").unwrap();
    let mut rows = Vec::new();
    for (i, line) in output.split('\n').enumerate() {
        let line = line.trim();
        let m = re.captures(line);
        if (m.is_none() && i == 0) || line.is_empty() {
            continue;
        }
        let m = m.unwrap_or_else(|| panic!("parse df: unexpected format: {line:?}"));
        rows.push((
            m[1].trim().to_string(),
            m[2].parse().unwrap(),
            m[3].parse().unwrap(),
            m[4].parse().unwrap(),
            m[5].parse().unwrap(),
            m[6].trim().to_string(),
        ));
    }
    rows
}

#[test]
fn df_prints_every_file_system_or_the_one_that_holds_a_path() {
    let f = Fixture::new();
    let all = parse_df(&f.run("node01", &["/usr/bin/df", "-k", "-P", "--"]).stdout);
    let mounts: Vec<&str> = all.iter().map(|r| r.5.as_str()).collect();
    assert_eq!(mounts, ["/", "/hana/data", "/hana/log", "/hana/shared"]);
    let one = parse_df(
        &f.run(
            "node01",
            &["/usr/bin/df", "-k", "-P", "--", "/hana/data/PRD/mnt00001"],
        )
        .stdout,
    );
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].5, "/hana/data");
    let root = parse_df(
        &f.run("node01", &["/usr/bin/df", "-k", "-P", "--", "/usr/sap"])
            .stdout,
    );
    assert_eq!(root[0].5, "/");
    assert!(
        bare()
            .try_run("node01", &["/usr/bin/df", "-k", "-P", "--"], None)
            .is_none()
    );
}

// fstab@v1 (fstab.go) parses /etc/fstab with go-fstab: six fields per line.

#[test]
fn fstab_lists_the_mounts_of_the_model() {
    let f = Fixture::new();
    let text = f.file("node01", "/etc/fstab");
    let rows: Vec<Vec<&str>> = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(|l| l.split_whitespace().collect())
        .collect();
    assert!(rows.iter().all(|r| r.len() == 6), "{text}");
    let hana_data = rows.iter().find(|r| r[1] == "/hana/data").unwrap();
    assert_eq!(hana_data[2], "xfs");
    assert_eq!(hana_data[3].split(',').collect::<Vec<_>>(), ["defaults"]);
}

// products@v1 (products.go) parses every file of /etc/products.d/ as XML.

#[test]
fn products_writes_one_xml_file_per_product_of_the_model() {
    let f = Fixture::new();
    let text = f.file("node01", "/etc/products.d/SLES_SAP.prod");
    let tree = barbecue_core::xml::tree_from_xml(&text).unwrap();
    assert_eq!(tree["tag"], "product");
    let child = |tag: &str| {
        tree["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["tag"] == tag)
            .unwrap()["text"]
            .clone()
    };
    assert_eq!(child("name"), "SLES_SAP");
    assert_eq!(child("version"), "16.0");
}

// saphostctrl@v1 (saphostctrl.go) runs `saphostctrl -function Ping|ListInstances`.

#[test]
fn saphostctrl_answers_ping_and_list_instances_from_the_model() {
    let f = Fixture::new();
    let ping = f.run(
        "node01",
        &["/usr/sap/hostctrl/exe/saphostctrl", "-function", "Ping"],
    );
    let re = Regex::new(r"(SUCCESS|FAILED) \( *(\d+) usec\)").unwrap();
    let m = re.captures(&ping.stdout).expect(&ping.stdout);
    assert_eq!(&m[1], "SUCCESS");

    let list = f.run(
        "node01",
        &[
            "/usr/sap/hostctrl/exe/saphostctrl",
            "-function",
            "ListInstances",
        ],
    );
    let re = Regex::new(
        r"^\s+Inst Info\s*:\s*([^-]+?)\s*-\s*(\d+)\s*-\s*([^,]+?)\s*-\s*(\d+),\s*patch\s*(\d+),\s*changelist\s*(\d+)$",
    )
    .unwrap();
    let instances: Vec<Vec<String>> = list
        .stdout
        .split('\n')
        .filter_map(|l| re.captures(l))
        .map(|c| (1..=6).map(|i| c[i].to_string()).collect())
        .collect();
    assert_eq!(
        instances,
        [["PRD", "00", "node01", "793", "400", "2103456"]]
    );

    let failed = Fixture::new()
        .patched(&[set("hosts[name=node01].sap.hostctrl.ping", json!("FAILED"))])
        .run(
            "node01",
            &["/usr/sap/hostctrl/exe/saphostctrl", "-function", "Ping"],
        );
    assert_eq!(&re_ping(&failed.stdout), "FAILED");
}

fn re_ping(stdout: &str) -> String {
    Regex::new(r"(SUCCESS|FAILED) \( *(\d+) usec\)")
        .unwrap()
        .captures(stdout)
        .expect(stdout)[1]
        .to_string()
}

// disp+work@v1 (dispwork.go) runs `/usr/bin/su - <sid>adm -c "\"disp+work\""` per SAP
// system. fakehost's su shim sends argv ["disp+work"] with the user.

fn disp_work_fields(output: &str) -> BTreeMap<String, String> {
    let re = Regex::new(
        r"(?m)^kernel release\s+(?P<kernel_release>.*)$|^compilation mode\s+(?P<compilation_mode>.*)$|^patch number\s+(?P<patch_number>.*)$",
    )
    .unwrap();
    let mut out = BTreeMap::new();
    for c in re.captures_iter(output) {
        for name in ["kernel_release", "compilation_mode", "patch_number"] {
            if let Some(m) = c.name(name) {
                out.entry(name.to_string())
                    .or_insert(m.as_str().to_string());
            }
        }
    }
    out
}

#[test]
fn disp_work_is_missing_on_a_hana_host_and_answers_from_the_model_on_others() {
    let f = Fixture::new();
    let hana = f
        .try_run("node01", &["disp+work"], Some("prdadm"))
        .expect("a rule");
    assert_eq!(hana.exit_code, 127);
    assert!(disp_work_fields(&hana.stdout).is_empty());

    let f = Fixture::new().patched(&[set(
        "hosts[name=node01].sap.disp_work",
        json!({"PRD": {"kernel_release": "793", "compilation_mode": "UNICODE", "patch_number": "400"}}),
    )]);
    let app = f
        .try_run("node01", &["disp+work"], Some("prdadm"))
        .expect("a rule");
    assert_eq!(app.exit_code, 0);
    let fields = disp_work_fields(&app.stdout);
    assert_eq!(fields["kernel_release"], "793");
    assert_eq!(fields["compilation_mode"], "UNICODE");
    assert_eq!(fields["patch_number"], "400");
}

// sapcontrol@v1 (sapcontrol.go) calls five SAPControl web methods. GetProcessList and
// GetSystemInstanceList have rules in sap.yaml. A web method without a rule is a SOAP fault:
// the agent logs it and leaves the instance out.

#[test]
fn sapcontrol_get_version_info_reads_the_kernel_of_the_instance() {
    let f = Fixture::new();
    let xml = f.soap("node01", "00", "GetVersionInfo").expect("a rule");
    let tree = barbecue_core::xml::tree_from_xml(&xml).unwrap();
    assert_eq!(tree["tag"], "GetVersionInfoResponse");
    let item = &tree["children"][0]["children"][0];
    let field = |tag: &str| {
        item["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["tag"] == tag)
            .unwrap()["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let re = Regex::new(
        r"^(\d+), patch (\d+), changelist (\d+), RKS compatibility level (\d+), (.*), (.*)$",
    )
    .unwrap();
    let version = field("VersionInfo");
    let m = re.captures(&version).expect("7 fields");
    assert_eq!((&m[1], &m[2], &m[3]), ("793", "400", "2103456"));
    assert!(field("Filename").ends_with("sapstartsrv"));
}

#[test]
fn sapcontrol_ha_methods_answer_only_for_an_instance_with_the_ha_interface() {
    let f = Fixture::new();
    for operation in ["HACheckConfig", "HAGetFailoverConfig"] {
        // The HANA instance answers with a SOAP fault of its own rule.
        assert!(
            f.soap_fault("node01", "00", operation).is_some(),
            "{operation}"
        );
    }

    let f = Fixture::new().patched(&[
        set(
            "hosts[name=node01].sap.instances[number=00].ha_check_config",
            json!([{"state": "SAPControl-HA-SUCCESS", "category": "SAPControl-SAP-CONFIGURATION", "description": "Redundant ABAP instance configuration", "comment": "0 ABAP instances detected"}]),
        ),
        set(
            "hosts[name=node01].sap.instances[number=00].ha_failover_config",
            json!({"ha_active": true, "ha_product_version": "SUSE Linux Enterprise Server for SAP Applications 16.0", "ha_sap_interface_version": "sap_suse_cluster_connector 3.1.3", "ha_documentation": "https://www.suse.com/products/sles-for-sap/resource-library/sap-best-practices/", "ha_active_nodes": "", "ha_nodes": ["node01", "node02"]}),
        ),
    ]);
    let check =
        barbecue_core::xml::tree_from_xml(&f.soap("node01", "00", "HACheckConfig").unwrap())
            .unwrap();
    assert_eq!(check["tag"], "HACheckConfigResponse");
    let item = &check["children"][0]["children"][0];
    assert_eq!(item["children"][0]["tag"], "state");
    assert_eq!(item["children"][0]["text"], "SAPControl-HA-SUCCESS");

    let failover = f.soap("node01", "00", "HAGetFailoverConfig").unwrap();
    let tree = barbecue_core::xml::tree_from_xml(&failover).unwrap();
    let field = |tag: &str| {
        tree["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["tag"] == tag)
            .unwrap()
            .clone()
    };
    assert_eq!(field("HAActive")["text"], "true");
    let ha_nodes = field("HANodes");
    let nodes: Vec<&str> = ha_nodes["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["text"].as_str().unwrap())
        .collect();
    assert_eq!(nodes, ["node01", "node02"]);
}

// sap_profiles@v1 (sapprofiles.go) reads /sapmnt/<SID>/profile/ for each SAP system: the
// names that match `^(DEFAULT\.PFL|[^.]*)$`, each split at the first `=`.

#[test]
fn sap_profiles_writes_the_profiles_of_the_model_under_sapmnt() {
    let f = Fixture::new();
    let name = Regex::new(r"^(DEFAULT\.PFL|[^.]*)$").unwrap();
    let files = f.files("node01");
    let profiles: Vec<&str> = files
        .keys()
        .filter_map(|p| p.strip_prefix("/sapmnt/PRD/profile/"))
        .collect();
    assert_eq!(profiles, ["DEFAULT.PFL", "PRD_HDB00_node01"]);
    assert!(profiles.iter().all(|p| name.is_match(p)));
    let text = f.file("node01", "/sapmnt/PRD/profile/DEFAULT.PFL");
    let content: BTreeMap<&str, &str> = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(|l| {
            let (k, v) = l.split_once('=').unwrap();
            (k.trim(), v.trim())
        })
        .collect();
    assert_eq!(content["SAPSYSTEMNAME"], "PRD");
}

// sapservices@v1 (sapservices.go) reads /usr/sap/sapservices and extracts the SID and the
// instance number of each sapstartsrv or systemctl line.

#[test]
fn sapservices_derives_the_hana_line_or_takes_the_lines_of_the_model() {
    let sapstart = Regex::new(r"(?s)pf=[^[:space:]]+/(.*?)_(.*(\d{2}))_.*").unwrap();
    let systemd = Regex::new(r"(?s)start SAP(.*?)_(\d{2})").unwrap();
    let f = Fixture::new();
    let text = f.file("node01", "/usr/sap/sapservices");
    let line = text.lines().find(|l| l.contains("sapstartsrv")).unwrap();
    let m = sapstart.captures(line).unwrap();
    assert_eq!((&m[1], &m[3]), ("PRD", "00"));

    let f = Fixture::new().patched(&[set(
        "hosts[name=node01].sap.sapservices",
        json!(["systemctl --no-ask-password start SAPPRD_00 # sapstartsrv pf=/usr/sap/PRD/SYS/profile/PRD_HDB00_node01"]),
    )]);
    let text = f.file("node01", "/usr/sap/sapservices");
    let m = systemd.captures(text.lines().next().unwrap()).unwrap();
    assert_eq!((&m[1], &m[2]), ("PRD", "00"));
}

// dir_scan@v1 (dir_scan.go) globs a path and reads the owner and the group of each match.
// `host.files` writes any file with an owner, a group and a mode from the model.

#[test]
fn host_files_carry_their_owner_group_and_mode() {
    let f = Fixture::new().patched(&[set(
        "hosts[name=node01].files",
        json!({"/etc/polkit-1/rules.d/10-SAPPRD-00.rules": {"content": "polkit.addRule(function(action, subject) {});\n", "owner": "root", "group": "sapsys", "mode": "0640"}}),
    )]);
    let files = f.files("node01");
    let file = &files["/etc/polkit-1/rules.d/10-SAPPRD-00.rules"];
    assert_eq!(file.owner.as_deref(), Some("root"));
    assert_eq!(file.group.as_deref(), Some("sapsys"));
    assert_eq!(file.mode, 0o640);
    assert!(
        !Fixture::new()
            .files("node02")
            .keys()
            .any(|p| p.starts_with("/etc/polkit-1"))
    );
}

// ascsers_cluster@v1 (ascsers_cluster.go) reads `cibadmin --query --local` and calls
// GetProcessList on the instances it finds there. Both answer from the model already.

#[test]
fn ascsers_cluster_inputs_answer_from_the_model() {
    let f = Fixture::new();
    assert_eq!(
        f.run("node01", &["/usr/sbin/cibadmin", "--query", "--local"])
            .rule,
        "cibadmin-query"
    );
    assert!(f.soap("node01", "00", "GetProcessList").is_some());
}

// Baselines (templates/baselines/): every file loads, and each one carries the values of the
// checks catalog 1.4.0 for its environment.

/// `hana-scale-up` with other baselines in place of `kvm, hana-scale-up, saptune-hana`.
fn with_baselines(list: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(root().join("scenarios/hana-scale-up/scenario.yaml"))
        .unwrap()
        .replace(
            "baselines: [kvm, hana-scale-up, saptune-hana]",
            &format!("baselines: [{list}]"),
        );
    assert!(text.contains(&format!("baselines: [{list}]")));
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("scenario.yaml"), text).unwrap();
    Scenario::load(dir.path(), &root().join("templates"), None)
        .unwrap()
        .model
}

#[test]
fn each_provider_baseline_has_the_corosync_and_sbd_values_of_its_provider() {
    for (provider, token, consensus, retransmits, sbd) in [
        ("kvm", 5000, 6000, 10, Some((15, "clean"))),
        ("vmware", 5000, 6000, 10, Some((15, "clean"))),
        ("nutanix", 5000, 6000, 10, Some((15, "clean"))),
        ("azure", 30000, 36000, 10, Some((60, "always"))),
        ("aws", 30000, 36000, 6, None),
        ("gcp", 20000, 24000, 10, None),
    ] {
        let model = with_baselines(&format!("{provider}, hana-scale-up"));
        let cluster = &model["clusters"][0];
        let c = &cluster["corosync"];
        assert_eq!(
            (c["token"].as_u64(), c["consensus"].as_u64()),
            (Some(token), Some(consensus)),
            "{provider}"
        );
        assert_eq!(
            c["token_retransmits_before_loss_const"], retransmits,
            "{provider}"
        );
        assert_eq!(
            (c["join"].as_u64(), c["max_messages"].as_u64()),
            (Some(60), Some(20))
        );
        match sbd {
            Some((watchdog, startmode)) => {
                let s = &cluster["sbd"];
                assert_eq!(s["watchdog_timeout"], watchdog, "{provider}");
                assert!(
                    s["msgwait_timeout"].as_u64() >= Some(2 * watchdog),
                    "{provider}"
                );
                assert_eq!(s["startmode"], startmode, "{provider}");
                let unit = &model["hosts"][0]["units"]["sbd.service"];
                assert_eq!(unit["active_state"], "active", "{provider}");
                assert!(
                    model["hosts"][0]["packages"]["sbd"].is_object(),
                    "{provider}"
                );
            }
            None => assert!(cluster["sbd"].get("startmode").is_none(), "{provider}"),
        }
        // The scenario keeps its own values.
        assert_eq!(cluster["sbd"]["devices"], json!(["/dev/vdb"]));
    }
}

#[test]
fn the_cluster_type_baselines_render_for_the_hosts_of_a_cluster() {
    let out = with_baselines("kvm, hana-scale-out-angi");
    assert!(out["hosts"][0]["packages"]["SAPHanaSR-angi"].is_object());
    assert!(out["hosts"][0]["packages"].get("SAPHanaSR").is_none());
    let classic = with_baselines("kvm, hana-scale-out");
    assert!(classic["hosts"][0]["packages"]["SAPHanaSR-ScaleOut"].is_object());
    assert!(
        classic["hosts"][0]["packages"]
            .get("SAPHanaSR-angi")
            .is_none()
    );
    let angi = with_baselines("kvm, hana-scale-up-angi");
    assert!(angi["hosts"][0]["packages"]["SAPHanaSR-angi"].is_object());
    assert_eq!(
        angi["hosts"][0]["sap"]["global_ini"]["ha_dr_provider_sushanasr"]["provider"],
        "susHanaSR"
    );

    let ascs = with_baselines("kvm, ascs-ers");
    let host = &ascs["hosts"][1];
    assert!(host["os"]["users"]["prdadm"].is_object());
    assert!(host["os"]["users"]["sapadm"].is_object());
    assert_eq!(
        host["os"]["groups"]["sapinst"]["users"],
        json!(["root", "prdadm"])
    );
    assert_eq!(
        host["os"]["groups"]["haclient"]["users"],
        json!(["hacluster", "prdadm"])
    );
    assert_eq!(host["sap"]["disp_work"]["PRD"]["kernel_release"], "793");
    assert_eq!(
        host["units"]["sapinit.service"]["unit_file_state"],
        "generated"
    );
}

// saptune@v1 with the argument note-verify (agent v3.2.0 gatherers/saptune.go) runs
// `saptune --format json note verify` and reads the JSON whatever the exit code. Check 3A9890
// compares the override values of `result.verifications` across the nodes.

#[test]
fn saptune_note_verify_lists_the_verifications_of_the_model() {
    let f = Fixture::new();
    let answer = f.run("node01", &["saptune", "--format", "json", "note", "verify"]);
    assert_eq!(answer.rule, "saptune-note-verify");
    let json: serde_json::Value = serde_json::from_str(&answer.stdout).unwrap();
    assert_eq!(json["command"], "note verify");
    let result = &json["result"];
    assert_eq!(
        result["Notes enabled"],
        json!(["941735", "1771258", "2684254", "1680803"])
    );
    assert_eq!(result["system compliance"], true);
    let verifications = result["verifications"].as_array().unwrap();
    assert!(!verifications.is_empty());
    for v in verifications {
        for key in [
            "Note ID",
            "Note version",
            "parameter",
            "compliant",
            "expected value",
            "actual value",
        ] {
            assert!(v.get(key).is_some(), "{key} missing in {v}");
        }
        assert!(
            v.get("override value").is_none(),
            "the baseline has no override: {v}"
        );
    }
    let other = f.run("node02", &["saptune", "--format", "json", "note", "verify"]);
    let other: serde_json::Value = serde_json::from_str(&other.stdout).unwrap();
    assert_eq!(other["result"]["verifications"], result["verifications"]);
}

#[test]
fn saptune_note_verify_shows_an_override_of_the_model() {
    let f = Fixture::new().patched(&[set(
        "hosts[name=node01].saptune.verifications",
        json!([{"note_id": "2684254", "note_version": "26", "parameter": "vm.swappiness", "compliant": true, "expected_value": "10", "actual_value": "30", "override_value": "30"}]),
    )]);
    let answer = f.run("node01", &["saptune", "--format", "json", "note", "verify"]);
    let json: serde_json::Value = serde_json::from_str(&answer.stdout).unwrap();
    let v = &json["result"]["verifications"][0];
    assert_eq!(v["override value"], "30");
    assert_eq!(v["parameter"], "vm.swappiness");
}

// Imported scenarios (`barbecue import`) write `network.hosts` (FQDN first) and `os.release`.
// Host discovery of agent 3.2.0 reads the FQDN with go-fqdn 1.0.0 and the OS version with
// gopsutil 3.21.11 from the files these rules write.

/// go-fqdn 1.0.0 `fromHosts`: the canonical (first) name of the first line where `host` is
/// the canonical name or an alias. `#` ends a line.
fn go_fqdn(hosts: &str, host: &str) -> Option<String> {
    hosts.lines().find_map(|line| {
        let line = line.split('#').next().unwrap_or_default();
        let mut words = line.split([' ', '\t']).filter(|w| !w.is_empty()).skip(1);
        let canon = words.next()?;
        (canon == host || words.any(|alias| alias == host)).then(|| canon.to_string())
    })
}

/// gopsutil 3.21.11 `GetOSRelease`: the `VERSION` line split at `=`, quotes trimmed. It is
/// `os_version` of host discovery.
fn gopsutil_os_version(os_release: &str) -> Option<String> {
    os_release.lines().find_map(|line| {
        let fields: Vec<&str> = line.split('=').collect();
        (fields.len() >= 2 && fields[0] == "VERSION").then(|| {
            let v = fields[1];
            v.strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(v)
                .to_string()
        })
    })
}

#[test]
fn an_imported_host_gets_the_fqdn_and_the_os_version_of_its_fixture() {
    let dir = root().join("scenarios/photofinish/sap-system-java");
    let templates = root().join("templates");
    let scenario = Scenario::load(&dir, &templates, None).unwrap();
    let renderer = Renderer::new(&templates, &dir).unwrap();
    let f = Fixture {
        model: scenario.model.clone(),
        scenario,
        renderer,
        counters: BTreeMap::new(),
    };
    let fixture = root().join(
        "crates/barbecue/tests/fixtures/photofinish/sap-system-java/a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_host_discovery.json",
    );
    let fixture: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture).unwrap()).unwrap();
    let payload = &fixture["payload"];
    let hostname = payload["hostname"].as_str().unwrap();
    assert_eq!(hostname, "vmnwjava01");

    let hosts = f.file(hostname, "/etc/hosts");
    assert_eq!(
        go_fqdn(&hosts, hostname).as_deref(),
        payload["fully_qualified_domain_name"].as_str(),
        "{hosts}"
    );
    let os_release = f.file(hostname, "/etc/os-release");
    assert_eq!(
        gopsutil_os_version(&os_release).as_deref(),
        payload["os_version"].as_str(),
        "{os_release}"
    );
}

/// The query format of the package_version gatherer (agent v3.2.0 packageversion.go).
const RPM_QF: &str = "VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n";

// Imported landscapes (scenarios/photofinish/) list no baselines: the loader gives each
// imported cluster the baselines of its environment. The fixture's own values win.

/// A cluster name and the names of its baselines.
type ClusterBaselines = (&'static str, &'static [&'static str]);

/// The cluster names and their detected baselines, for every imported landscape. For the
/// live landscapes (aws-landscape, hana-scale-up-angi), web 3.2.0 reports the same provider,
/// type and architecture: docs/evidence/checks-phase2b.md.
#[test]
fn every_imported_cluster_gets_the_baselines_of_its_environment() {
    let expected: &[(&str, &[ClusterBaselines])] = &[
        (
            "aws-landscape",
            &[
                ("hana_cluster_1", &["aws", "hana-scale-up"]),
                ("netweaver_cluster", &["aws", "ascs-ers"]),
            ],
        ),
        (
            "gcp-landscape",
            &[
                ("netweaver_cluster", &["gcp", "ascs-ers"]),
                ("hana_cluster_1", &["gcp", "hana-scale-up"]),
            ],
        ),
        (
            "hana-diskless-sbd",
            &[("hana_diskless_sbd", &["vmware", "hana-scale-up"])],
        ),
        (
            "hana-scale-out",
            &[("hana_scale_out_cluster", &["azure", "hana-scale-out"])],
        ),
        (
            "hana-scale-up-angi",
            &[("hana_angi", &["azure", "hana-scale-up-angi"])],
        ),
        (
            "hana-scale-up-cost-opt",
            &[("hana_cost_opt", &["azure", "hana-scale-up"])],
        ),
        (
            "hana-scale-up-multi-tier",
            &[("hacluster", &["vmware", "hana-scale-up-angi"])],
        ),
        (
            "healthy-27-node-SAP-cluster",
            &[
                ("hana_cluster_1", &["azure", "hana-scale-up"]),
                ("netweaver_cluster", &["azure", "ascs-ers"]),
                ("drbd_cluster", &["azure"]),
                ("netweaver_cluster_2", &["azure", "ascs-ers"]),
                ("drbd_cluster_2", &["azure"]),
                ("netweaver_cluster_3", &["azure", "ascs-ers"]),
                ("drbd_cluster_3", &["azure"]),
                ("hana_cluster_2", &["azure", "hana-scale-up"]),
                ("hana_cluster_3", &["azure", "hana-scale-up"]),
            ],
        ),
        ("multi-tenant", &[]),
        ("sap-system-java", &[]),
        ("single-hana-single-app", &[]),
    ];
    for (folder, clusters) in expected {
        let text = std::fs::read_to_string(
            root()
                .join("scenarios/photofinish")
                .join(folder)
                .join("scenario.yaml"),
        )
        .unwrap();
        let model: serde_json::Value = serde_yaml_ng::from_str(&text).unwrap();
        assert!(model.get("baselines").is_none(), "{folder} lists baselines");
        let found: Vec<(String, Vec<String>)> = model["clusters"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                (
                    c["name"].as_str().unwrap().to_string(),
                    barbecue_core::scenario::environment_baselines(&model, c),
                )
            })
            .collect();
        let want: Vec<(String, Vec<String>)> = clusters
            .iter()
            .map(|(n, b)| (n.to_string(), b.iter().map(|s| s.to_string()).collect()))
            .collect();
        assert_eq!(found, want, "{folder}");
        for (_, names) in &want {
            for name in names {
                assert!(
                    root()
                        .join("templates/baselines")
                        .join(format!("{name}.yaml"))
                        .is_file(),
                    "{folder}: no baseline {name}"
                );
            }
        }
    }
}

/// The imported landscapes of `scenarios/photofinish/`.
const IMPORTED: &[&str] = &[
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

/// Every value of `raw` is in `loaded`, unchanged: map keys one by one, lists and other
/// values as a whole. `loaded` may have more keys.
fn assert_kept(raw: &serde_json::Value, loaded: Option<&serde_json::Value>, path: &str) {
    let loaded = loaded.unwrap_or_else(|| panic!("{path} is gone"));
    match raw.as_object() {
        Some(map) => {
            for (key, value) in map {
                assert_kept(value, loaded.get(key), &format!("{path}.{key}"));
            }
        }
        None => assert_eq!(raw, loaded, "{path} changed"),
    }
}

/// Imported values win: each value that an imported scenario file carries is still in the
/// model after the baselines of its environment merged under it. A baseline adds keys only.
#[test]
fn no_baseline_hides_a_value_of_an_imported_scenario() {
    for folder in IMPORTED {
        let text = std::fs::read_to_string(
            root()
                .join("scenarios/photofinish")
                .join(folder)
                .join("scenario.yaml"),
        )
        .unwrap();
        let raw: serde_json::Value = serde_yaml_ng::from_str(&text).unwrap();
        let loaded = Fixture::imported(folder).model;
        for section in ["hosts", "clusters"] {
            let items = raw[section].as_array().into_iter().flatten();
            for (i, item) in items.enumerate() {
                assert_kept(
                    item,
                    loaded[section].get(i),
                    &format!("{folder} {section}[{i}]"),
                );
            }
        }
    }
}

#[test]
fn an_imported_hana_node_gets_the_packages_users_and_host_agent_of_its_environment() {
    let f = Fixture::imported("aws-landscape");
    let rpm = |host: &str, package: &str| f.run(host, &["rpm", "-q", "--qf", RPM_QF, package]);
    for package in [
        "pacemaker",
        "corosync",
        "SAPHanaSR",
        "python3",
        "SLES_SAP-release",
    ] {
        let answer = rpm("vmhdbdev01", package);
        assert_eq!(answer.exit_code, 0, "{package}: {}", answer.stdout);
    }
    assert_ne!(rpm("vmhdbdev01", "SAPHanaSR-angi").exit_code, 0);
    // The fixture says that saptune is not installed: no baseline hides that. The saptune
    // discovery asks rpm for the version.
    assert_ne!(rpm("vmhdbdev01", "saptune").exit_code, 0);
    let saptune = f.run(
        "vmhdbdev01",
        &["rpm", "-q", "--qf", "%{VERSION}", "saptune"],
    );
    assert_ne!(saptune.exit_code, 0, "{}", saptune.stdout);
    assert!(f.model["hosts"][1].get("saptune").is_none());
    // verify_password reads the hash of hacluster through getent.
    let shadow = f.file("vmhdbdev01", "/etc/shadow");
    assert!(
        shadow.lines().any(|l| l.starts_with("hacluster:$6$")),
        "{shadow}"
    );
    let ping = f.run("vmhdbdev01", &["saphostctrl", "-function", "Ping"]);
    assert!(ping.stdout.contains("SUCCESS"), "{}", ping.stdout);
    // The imported cluster keeps its own corosync values (aws).
    let hana = f.model["clusters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "hana_cluster_1")
        .unwrap();
    assert_eq!(hana["corosync"]["token"], 30000);
    assert_eq!(hana["corosync"]["token_retransmits_before_loss_const"], 6);
    // A host outside every cluster gets no baseline.
    assert_ne!(rpm("vmnwdev03", "pacemaker").exit_code, 0);
}

#[test]
fn an_imported_hana_system_gets_a_global_ini_with_its_sr_site_and_the_classic_hooks() {
    let f = Fixture::imported("aws-landscape");
    let ini = parse_ini(&f.file(
        "vmhdbdev01",
        "/usr/sap/HDD/SYS/global/hdb/custom/config/global.ini",
    ));
    assert_eq!(ini["system_replication"]["site_name"], "NBG");
    for (section, provider, order) in [
        ("ha_dr_provider_saphanasr", "SAPHanaSR", "1"),
        ("ha_dr_provider_sustkover", "susTkOver", "2"),
        ("ha_dr_provider_suschksrv", "susChkSrv", "3"),
    ] {
        assert_eq!(ini[section]["provider"], provider, "{section}");
        assert_eq!(ini[section]["path"], "/usr/share/SAPHanaSR", "{section}");
        assert_eq!(ini[section]["execution_order"], order, "{section}");
    }
    let sudo = f.run("vmhdbdev01", &["/usr/bin/sudo", "-l", "-U", "hddadm"]);
    assert!(
        sudo.stdout
            .contains("/usr/sbin/crm_attribute -n hana_hdd_site_srHook_*"),
        "{}",
        sudo.stdout
    );
    // An ASCS host has no HANA system and gets no global.ini.
    assert!(
        f.try_file(
            "vmnwdev01",
            "/usr/sap/NWD/SYS/global/hdb/custom/config/global.ini"
        )
        .is_none()
    );
}

#[test]
fn an_imported_angi_system_gets_the_angi_hooks_and_package() {
    let f = Fixture::imported("hana-scale-up-angi");
    let ini = parse_ini(&f.file(
        "vmangi01",
        "/usr/sap/HN9/SYS/global/hdb/custom/config/global.ini",
    ));
    assert_eq!(ini["ha_dr_provider_sushanasr"]["provider"], "susHanaSR");
    assert_eq!(
        ini["ha_dr_provider_sushanasr"]["path"],
        "/usr/share/SAPHanaSR-angi"
    );
    let rpm = f.run("vmangi01", &["rpm", "-q", "--qf", RPM_QF, "SAPHanaSR-angi"]);
    assert_eq!(rpm.exit_code, 0, "{}", rpm.stdout);
}

#[test]
fn an_imported_ascs_node_gets_the_accounts_fstab_and_kernel_of_its_sid() {
    let f = Fixture::imported("aws-landscape");
    for host in ["vmnwdev01", "vmnwdev02"] {
        let passwd = f.file(host, "/etc/passwd");
        for user in ["nwdadm", "sapadm", "hacluster"] {
            assert!(
                passwd.lines().any(|l| l.starts_with(&format!("{user}:"))),
                "{host} {user}: {passwd}"
            );
        }
        let group = f.file(host, "/etc/group");
        let sapsys = group.lines().find(|l| l.starts_with("sapsys:")).unwrap();
        assert!(sapsys.ends_with("nwdadm"), "{host}: {sapsys}");
        let fstab = f.file(host, "/etc/fstab");
        assert!(fstab.lines().any(|l| l.contains(" / ")), "{host}: {fstab}");
        assert!(
            !fstab
                .lines()
                .any(|l| l.contains("/usr/sap ") && l.contains("nfs")),
            "{host}: {fstab}"
        );
        let kernel = f
            .try_run(host, &["disp+work"], Some("nwdadm"))
            .expect("a rule");
        assert_eq!(kernel.rule, "disp-work", "{host}");
        assert_eq!(disp_work_fields(&kernel.stdout)["kernel_release"], "793");
    }
}

/// The ASCS and ERS profiles that the CIB names (START_PROFILE of each SAPInstance), on every
/// node of the cluster, as /sapmnt holds them on a shared file system.
#[test]
fn an_imported_ascs_cluster_gets_the_ha_profiles_of_its_instances() {
    let f = Fixture::imported("aws-landscape");
    for host in ["vmnwdev01", "vmnwdev02"] {
        let files = f.files(host);
        let mut profiles: Vec<&str> = files
            .keys()
            .filter_map(|p| p.strip_prefix("/sapmnt/NWD/profile/"))
            .collect();
        profiles.sort();
        assert!(
            profiles.contains(&"NWD_ASCS00_sapnwdas"),
            "{host}: {profiles:?}"
        );
        assert!(
            profiles.contains(&"NWD_ERS10_sapnwder"),
            "{host}: {profiles:?}"
        );
        let content = |name: &str| -> BTreeMap<String, String> {
            f.file(host, &format!("/sapmnt/NWD/profile/{name}"))
                .lines()
                .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
                .map(|l| {
                    let (k, v) = l.split_once('=').unwrap();
                    (k.trim().to_string(), v.trim().to_string())
                })
                .collect()
        };
        let ascs = content("NWD_ASCS00_sapnwdas");
        assert_eq!(ascs["INSTANCE_NAME"], "ASCS00");
        assert_eq!(ascs["service/halib"], "$(DIR_CT_RUN)/saphascriptco.so");
        assert!(ascs.contains_key("Restart_Program_00"));
        // ENSA1: the enqueue server starts, it does not restart.
        assert!(ascs.contains_key("Start_Program_01"));
        assert!(!ascs.contains_key("Restart_Program_01"));
        let ers = content("NWD_ERS10_sapnwder");
        assert_eq!(ers["INSTANCE_NAME"], "ERS10");
        assert!(ers.contains_key("Start_Program_00"));
        assert!(!ers.contains_key("Restart_Program_00"));
    }
}

#[test]
fn imported_ascs_and_ers_instances_answer_the_ha_web_methods() {
    let f = Fixture::imported("aws-landscape");
    for (host, instance) in [("vmnwdev01", "00"), ("vmnwdev02", "10")] {
        let check = barbecue_core::xml::tree_from_xml(
            &f.soap(host, instance, "HACheckConfig").expect("a rule"),
        )
        .unwrap();
        let items = check["children"][0]["children"].as_array().unwrap();
        assert!(!items.is_empty());
        for item in items {
            assert_eq!(
                item["children"][0]["text"], "SAPControl-HA-SUCCESS",
                "{host}"
            );
        }
        let failover = barbecue_core::xml::tree_from_xml(
            &f.soap(host, instance, "HAGetFailoverConfig")
                .expect("a rule"),
        )
        .unwrap();
        let field = |tag: &str| {
            failover["children"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["tag"] == tag)
                .unwrap()
                .clone()
        };
        assert_eq!(field("HAActive")["text"], "true");
        let ha_nodes = field("HANodes");
        let nodes: Vec<&str> = ha_nodes["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["text"].as_str().unwrap())
            .collect();
        assert_eq!(nodes, ["vmnwdev01", "vmnwdev02"], "{host}");
    }
}

/// A HANA instance has no HA connector: sapstartsrv answers its HA web methods with a SOAP
/// fault, and agent v3.2.0 (gatherers/sapcontrol.go) logs it and leaves the instance out. The
/// rule makes that fault an answer of its own, so it is no unmatched call.
#[test]
fn a_hana_instance_answers_the_ha_web_methods_with_a_fault() {
    let handmade = Fixture::new();
    let imported = Fixture::imported("aws-landscape");
    for (f, host, instance) in [(&handmade, "node01", "00"), (&imported, "vmhdbdev01", "10")] {
        for (operation, id) in [
            ("HACheckConfig", "ha-check-config-hana"),
            ("HAGetFailoverConfig", "ha-get-failover-config-hana"),
        ] {
            let (rule, text) = f
                .soap_fault(host, instance, operation)
                .unwrap_or_else(|| panic!("{host} {operation}: no fault rule"));
            assert_eq!(rule, id, "{host} {operation}");
            assert!(text.contains("HA"), "{text}");
        }
    }
}

/// An application server instance without an HA connector (no `service/halib`) answers the
/// HA web methods like a HANA instance: with a SOAP fault. vmnwdev03 (D01) and vmnwdev04
/// (D02) of aws-landscape are in no cluster, so no baseline gives them HA data.
#[test]
fn an_imported_instance_without_ha_data_answers_the_ha_web_methods_with_a_fault() {
    let f = Fixture::imported("aws-landscape");
    for (host, instance) in [("vmnwdev03", "01"), ("vmnwdev04", "02")] {
        for (operation, id) in [
            ("HACheckConfig", "ha-check-config-no-ha"),
            ("HAGetFailoverConfig", "ha-get-failover-config-no-ha"),
        ] {
            let (rule, text) = f
                .soap_fault(host, instance, operation)
                .unwrap_or_else(|| panic!("{host} {operation}: no fault rule"));
            assert_eq!(rule, id, "{host} {operation}");
            assert!(text.contains(instance), "{text}");
        }
    }
    // The ASCS instance of a cluster node still answers with the HA data of its baseline.
    assert!(f.soap("vmnwdev01", "00", "HACheckConfig").is_some());
    // A number without an instance stays without a rule: no socket answers there.
    assert!(f.soap_fault("vmnwdev03", "77", "HACheckConfig").is_none());
}

/// sudo on an ASCS/ERS node: the sudoers gatherer asks for each <sid>adm, and the node has no
/// sudoers entries for it, so sudo says that the user may not run sudo.
#[test]
fn an_imported_ascs_node_answers_sudo_for_its_sid_user() {
    let f = Fixture::imported("aws-landscape");
    for host in ["vmnwdev01", "vmnwdev02"] {
        let answer = f.run(host, &["/usr/bin/sudo", "-l", "-U", "nwdadm"]);
        assert_eq!(answer.rule, "sudo-list", "{host}");
        assert!(
            answer
                .stdout
                .contains("User nwdadm is not allowed to run sudo"),
            "{host}: {}",
            answer.stdout
        );
    }
}

/// The texts of every element with this tag in an XML tree of the model or of a SOAP answer.
fn texts_of(tree: &serde_json::Value, tag: &str, out: &mut Vec<String>) {
    if tree["tag"] == tag
        && let Some(text) = tree["text"].as_str()
    {
        out.push(text.to_string());
    }
    for child in tree["children"].as_array().into_iter().flatten() {
        texts_of(child, tag, out);
    }
}

/// The ASCS/ERS variant reaches the checks that no imported landscape reaches: web 3.2.0
/// reads ENSA2 from the enqueue processes (`sap_system_policy.ex` parse_ensa_version) and
/// simple mounts from the resource groups of the SID (`cluster_policy.ex`: two Filesystem
/// resources mean resource managed).
#[test]
fn the_ascs_ers_variant_runs_ensa2_with_simple_mounts() {
    let f = Fixture::variant("aws-ensa2-simple-mount");
    let nw = f.model["clusters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "netweaver_cluster")
        .unwrap();
    assert_eq!(
        barbecue_core::scenario::environment_baselines(&f.model, nw),
        ["aws", "ascs-ers"]
    );
    // The groups of NWD: no Filesystem resource, and a SAPStartSrv resource for the same
    // instance as the SAPInstance resource.
    let groups: Vec<&serde_json::Value> = nw["cib"]["children"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["tag"] == "configuration")
        .flat_map(|c| c["children"].as_array().unwrap())
        .filter(|c| c["tag"] == "resources")
        .flat_map(|c| c["children"].as_array().unwrap())
        .filter(|c| c["tag"] == "group")
        .collect();
    assert_eq!(groups.len(), 2);
    for group in groups {
        let primitives: Vec<&serde_json::Value> = group["children"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["tag"] == "primitive")
            .collect();
        let types: Vec<&str> = primitives
            .iter()
            .map(|p| p["attrs"]["type"].as_str().unwrap())
            .collect();
        assert!(!types.contains(&"Filesystem"), "{types:?}");
        let names = |kind: &str| -> Vec<String> {
            let mut out = Vec::new();
            for p in primitives.iter().filter(|p| p["attrs"]["type"] == kind) {
                for set in p["children"].as_array().into_iter().flatten() {
                    for nv in set["children"].as_array().into_iter().flatten() {
                        if nv["attrs"]["name"] == "InstanceName" {
                            out.push(nv["attrs"]["value"].as_str().unwrap().to_string());
                        }
                    }
                }
            }
            out
        };
        let instance = names("SAPInstance");
        assert_eq!(instance.len(), 1, "{types:?}");
        assert!(instance[0].starts_with("NWD_"), "{instance:?}");
        assert_eq!(names("SAPStartSrv"), instance, "{types:?}");
    }
    // The ASCS runs enq_server and the ERS enq_replicator: ENSA2.
    for (host, number, process) in [
        ("vmnwdev01", "00", "enq_server"),
        ("vmnwdev02", "10", "enq_replicator"),
    ] {
        let answer = f.soap(host, number, "GetProcessList").expect("a rule");
        let tree = barbecue_core::xml::tree_from_xml(&answer).unwrap();
        let mut processes = Vec::new();
        texts_of(&tree, "name", &mut processes);
        assert!(
            processes.iter().any(|p| p == process),
            "{host}: {processes:?}"
        );
        assert!(
            !processes
                .iter()
                .any(|p| p == "enserver" || p == "enrepserver"),
            "{host}: {processes:?}"
        );
    }
    // Its hosts are not the hosts of aws-landscape: no forced agent ID. Every file renders.
    for host in f.model["hosts"].as_array().unwrap() {
        assert!(
            host.pointer("/agent/force_id").is_none(),
            "{}",
            host["name"]
        );
        assert!(!f.files(host["name"].as_str().unwrap()).is_empty());
    }
}
