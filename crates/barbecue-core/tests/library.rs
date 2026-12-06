// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Golden tests for the shared template library and the `hana-scale-up` scenario.
//! Set `UPDATE_GOLDEN=1` to rewrite the files in `tests/golden/` after a reviewed change.

use barbecue_core::identity::{authkey, cluster_id};
use barbecue_core::model::{Patch, Scenario};
use barbecue_core::patch::apply;
use barbecue_core::render::Renderer;
use barbecue_core::surface::{Call, World};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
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

impl Fixture {
    fn new() -> Fixture {
        Fixture::with_salt(None)
    }

    fn with_salt(salt: Option<&str>) -> Fixture {
        let dir = root().join("scenarios/hana-scale-up");
        let templates = root().join("templates");
        let scenario = Scenario::load(&dir, &templates, salt).unwrap();
        let renderer = Renderer::new(&templates, &dir).unwrap();
        let model = scenario.model.clone();
        Fixture {
            scenario,
            renderer,
            model,
            counters: BTreeMap::new(),
        }
    }

    /// Applies a named action, expanded against the model of now, like the controller.
    fn act(mut self, action: &str) -> Fixture {
        let patches = self
            .scenario
            .action_patches(action, &self.model)
            .unwrap()
            .unwrap_or_else(|| panic!("no action {action:?}"));
        for p in &patches {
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

    /// Runs a command through the rules, like the controller does. `user` is the `su` user.
    fn run(&self, host: &str, argv: &[&str], user: Option<&str>) -> String {
        let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
        let world = self.world();
        let rule = world
            .find_command(host, &argv, user, None)
            .unwrap()
            .unwrap_or_else(|| panic!("no rule for {argv:?} as {user:?}"));
        world.command(rule, host, &argv, user, None).unwrap()
    }

    /// Like `run`, then applies the effects of the rule with the controller's own function
    /// before it answers. The next command sees the change.
    fn exec(&mut self, host: &str, argv: &[&str]) -> String {
        let argv_owned: Vec<String> = argv.iter().map(ToString::to_string).collect();
        let effects = self
            .world()
            .find_command(host, &argv_owned, None, None)
            .unwrap()
            .unwrap_or_else(|| panic!("no rule for {argv:?}"))
            .effects
            .clone();
        let out = self.run(host, argv, None);
        let call = Call::Exec {
            argv: &argv_owned,
            user: None,
            stdin: None,
        };
        if let Some(model) = self.world().apply_effects(host, &call, &effects).unwrap() {
            self.model = model;
        }
        out
    }

    fn patch(mut self, patches: &[Patch]) -> Fixture {
        for p in patches {
            apply(&mut self.model, p).unwrap();
        }
        self
    }

    fn soap(&self, host: &str, operation: &str) -> String {
        let world = self.world();
        let rule = world
            .find_soap(host, "00", operation)
            .unwrap()
            .unwrap_or_else(|| panic!("no rule for {operation}"));
        world.soap(rule, host, "00", operation).unwrap()
    }
}

fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        fs::write(&path, actual).unwrap();
        return;
    }
    let expected = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (run with UPDATE_GOLDEN=1)", path.display()));
    assert_eq!(actual, expected, "golden {name} differs");
}

#[test]
fn golden_node01_crm_mon() {
    let f = Fixture::new();
    golden(
        "node01_crm_mon.xml",
        &f.run("node01", &["/usr/sbin/crm_mon", "-X", "--inactive"], None),
    );
}

#[test]
fn golden_node02_crm_mon_after_failover() {
    let f = Fixture::new().act("failover");
    golden(
        "node02_crm_mon_after_failover.xml",
        &f.run("node02", &["/usr/sbin/crm_mon", "-X", "--inactive"], None),
    );
}

#[test]
fn golden_cib() {
    let f = Fixture::new();
    golden(
        "node01_cib.xml",
        &f.run(
            "node01",
            &["/usr/sbin/cibadmin", "--query", "--local"],
            None,
        ),
    );
}

#[test]
fn golden_soap_process_list() {
    let f = Fixture::new();
    golden(
        "node01_soap_get_process_list.xml",
        &f.soap("node01", "GetProcessList"),
    );
}

#[test]
fn golden_files_node01() {
    let f = Fixture::new();
    let files = f.world().files("node01").unwrap();
    let mut lines = String::new();
    for file in &files {
        let content = STANDARD.decode(&file.content_b64).unwrap();
        lines.push_str(&format!(
            "{} {:04o} {} {}\n",
            file.path,
            file.mode,
            content.len(),
            hex::encode(Sha256::digest(&content))
        ));
    }
    golden("node01_files.txt", &lines);
}

#[test]
fn the_authkey_is_the_raw_key_of_the_cluster() {
    let f = Fixture::new();
    let files = f.world().files("node02").unwrap();
    let key = files
        .iter()
        .find(|file| file.path == "/etc/corosync/authkey")
        .expect("authkey is rendered");
    let bytes = STANDARD.decode(&key.content_b64).unwrap();
    assert_eq!(bytes, authkey("hana-scale-up", "hana_cluster"));
    assert_eq!(bytes.len(), 32);
    assert_eq!(key.mode, 0o400);
    // The agent derives the cluster ID from the MD5 of this file.
    assert_eq!(cluster_id(&bytes).len(), 32);
}

/// The agent reports the MD5 of the landscape id as the database ID, and web keys the database
/// by it. Two specs (two salts) must never share a database: a spec that stops an instance
/// would change the health that another spec asserts.
#[test]
fn each_salt_gets_its_own_database() {
    let landscape = |salt: &str| {
        let f = Fixture::with_salt(Some(salt));
        let ini = file(
            &f,
            "node01",
            "/usr/sap/PRD/SYS/global/hdb/custom/config/nameserver.ini",
        );
        let peer = file(
            &f,
            "node02",
            "/usr/sap/PRD/SYS/global/hdb/custom/config/nameserver.ini",
        );
        let id = |text: &str| pairs(text, "=")["id"].clone();
        assert_eq!(id(&ini), id(&peer), "both hosts report one database");
        id(&ini)
    };
    assert_ne!(landscape("spec-a"), landscape("spec-b"));
}

#[test]
fn failover_swaps_the_sr_roles_and_the_dc() {
    let f = Fixture::new().act("failover");
    let state = f.run(
        "node02",
        &[
            "/usr/sap/PRD/HDB00/exe/hdbnsutil",
            "-sr_state",
            "-sapcontrol=1",
        ],
        Some("prdadm"),
    );
    assert!(state.contains("\nmode=primary\n"), "{state}");
    let dc = f.run("node01", &["crmadmin", "-qD"], None);
    assert_eq!(dc.trim(), "node02");
}

#[test]
fn sr_broken_shows_an_error_on_the_primary() {
    let f = Fixture::new().act("sr-broken");
    let status = f.run(
        "node01",
        &[
            "python",
            "/usr/sap/PRD/HDB00/exe/python_support/systemReplicationStatus.py",
            "--sapcontrol=1",
        ],
        Some("prdadm"),
    );
    assert!(
        status.contains("overall_replication_status=ERROR"),
        "{status}"
    );
    let crm = f.run("node02", &["crm_mon", "-X", "--inactive"], None);
    assert!(
        crm.contains(r#"name="hana_prd_sync_state" value="SFAIL""#),
        "{crm}"
    );
}

#[test]
fn every_command_of_increment_a_has_a_rule() {
    let f = Fixture::new();
    let su = Some("prdadm");
    let calls: Vec<(&[&str], Option<&str>)> = vec![
        (&["crm_mon", "-1"], None),
        (&["crmadmin", "-qD"], None),
        (&["crmadmin", "-qS", "node01"], None),
        (&["sbd", "-d", "/dev/vdb", "dump"], None),
        (&["sbd", "-d", "/dev/vdb", "list"], None),
        (&["dmidecode"], None),
        (&["dmidecode", "-s", "chassis-asset-tag"], None),
        (&["dmidecode", "-s", "system-version"], None),
        (&["dmidecode", "-s", "system-manufacturer"], None),
        (&["dmidecode", "-s", "bios-vendor"], None),
        (&["systemd-detect-virt"], None),
        (&["SUSEConnect", "-s"], None),
        (&["rpm", "-q", "--qf", "%{VERSION}", "saptune"], None),
        (&["saptune", "--format", "json", "status"], None),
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
                "name=PRD",
            ],
            su,
        ),
        (
            &[
                "python",
                "/usr/sap/PRD/HDB00/exe/python_support/landscapeHostConfiguration.py",
                "--sapcontrol=1",
            ],
            su,
        ),
    ];
    for (argv, user) in calls {
        let out = f.run("node01", argv, user);
        assert!(!out.trim().is_empty(), "{argv:?} printed nothing");
    }
}

#[test]
fn xml_answers_are_well_formed() {
    use quick_xml::Reader;
    use quick_xml::events::Event;
    let f = Fixture::new();
    let stopped = Fixture::new().act("hana-stop-node01");
    let docs = [
        f.run("node01", &["crm_mon", "-X", "--inactive"], None),
        f.run("node01", &["cibadmin", "--query", "--local"], None),
        f.soap("node01", "GetInstanceProperties"),
        f.soap("node01", "GetProcessList"),
        f.soap("node01", "GetSystemInstanceList"),
        stopped.soap("node01", "GetProcessList"),
        stopped.soap("node01", "GetSystemInstanceList"),
    ];
    for doc in docs {
        assert!(
            doc.trim_start().starts_with('<'),
            "starts with: {}",
            &doc[..20.min(doc.len())]
        );
        let mut reader = Reader::from_str(&doc);
        loop {
            match reader.read_event() {
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => panic!("not well formed: {e}\n{doc}"),
            }
        }
    }
}

#[test]
fn the_json_answers_parse() {
    let f = Fixture::new();
    for argv in [
        &["SUSEConnect", "-s"][..],
        &["saptune", "--format", "json", "status"][..],
    ] {
        let out = f.run("node01", argv, None);
        serde_json::from_str::<serde_json::Value>(&out).unwrap_or_else(|e| panic!("{e}\n{out}"));
    }
}

#[test]
fn a_hex_file_that_is_not_hex_names_its_template() {
    use barbecue_core::model::FileRule;
    let fixture = Fixture::new();
    let mut rules = fixture.scenario.rules.clone();
    rules.files = vec![FileRule {
        id: "bad".into(),
        path: "/etc/bad".into(),
        template: "files/hostname.j2".into(),
        mode: 0o644,
        mode_expr: None,
        owner: None,
        group: None,
        hosts: None,
        when: None,
        each: None,
        encoding: barbecue_core::model::FileEncoding::Hex,
    }];
    let world = World {
        rules: &rules,
        renderer: &fixture.renderer,
        library: &fixture.scenario.library,
        model: &fixture.model,
        converted_model: None,
        counters: &fixture.counters,
    };
    let error = world.files("node01").unwrap_err();
    assert_eq!(error.template, "files/hostname.j2");
    assert!(error.to_string().contains("not hex"), "{error}");
}

/// The agent keeps the last of two equal keys, and its fixture `hdbnsutil_srstate` lists the
/// secondary mapping first, so the primary's own mapping must come last.
#[test]
fn hdbnsutil_lists_the_primary_mapping_last() {
    for (fixture, primary, secondary) in [
        (Fixture::new(), "node01", "node02"),
        (Fixture::new().act("failover"), "node02", "node01"),
    ] {
        for host in ["node01", "node02"] {
            let out = fixture.run(
                host,
                &[
                    "/usr/sap/PRD/HDB00/exe/hdbnsutil",
                    "-sr_state",
                    "-sapcontrol=1",
                ],
                Some("prdadm"),
            );
            let mappings: Vec<&str> = out.lines().filter(|l| l.starts_with("mapping/")).collect();
            let primary_site = if primary == "node01" {
                "Site1"
            } else {
                "Site2"
            };
            let secondary_site = if primary == "node01" {
                "Site2"
            } else {
                "Site1"
            };
            assert_eq!(
                mappings,
                [
                    format!("mapping/{primary}={secondary_site}/{secondary}"),
                    format!("mapping/{primary}={primary_site}/{primary}"),
                ],
                "{host}"
            );
        }
    }
}

#[test]
fn saptune_virtualization_follows_the_provider() {
    for (provider, expected) in [("kvm", "kvm"), ("vmware", "vmware"), ("azure", "microsoft")] {
        let mut f = Fixture::new();
        f.model["hosts"][0]["cloud"]["provider"] = serde_json::Value::from(provider);
        let out = f.run("node01", &["saptune", "--format", "json", "status"], None);
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(json["result"]["virtualization"], expected, "{provider}");
    }
}

/// Web 3.2.0 rejects a SAP system discovery whose SystemReplication has no `local_site_id`
/// (`sap_system_discovery_payload.ex`). A secondary reports its own site, as in web's fixture
/// `test/fixtures/discovery/sap_system_discovery_database_secondary.json`.
#[test]
fn the_secondary_reports_its_local_site() {
    let script = "/usr/sap/PRD/HDB00/exe/python_support/systemReplicationStatus.py";
    for (fixture, secondary, primary, own, source) in [
        (Fixture::new(), "node02", "node01", "2", "1"),
        (Fixture::new().act("failover"), "node01", "node02", "1", "2"),
    ] {
        let out = fixture.run(
            secondary,
            &["python", script, "--sapcontrol=1"],
            Some("prdadm"),
        );
        let pairs: BTreeMap<&str, &str> = out.lines().filter_map(|l| l.split_once('=')).collect();
        assert_eq!(pairs.get("local_site_id"), Some(&own), "{secondary}: {out}");
        assert_eq!(
            pairs.get(format!("site/{own}/SOURCE_SITE_ID").as_str()),
            Some(&source)
        );
        assert_eq!(
            pairs.get(format!("site/{own}/PRIMARY_MASTERS").as_str()),
            Some(&primary)
        );
        assert_eq!(
            pairs.get(format!("site/{own}/REPLICATION_MODE").as_str()),
            Some(&"SYNC")
        );
        assert!(!pairs.contains_key("overall_replication_status"), "{out}");
    }
}

/// The tier is the place in the replication chain, not the site number: the primary site is
/// tier 1 and its secondary tier 2, also after a failover.
#[test]
fn the_primary_site_is_tier_one() {
    for (fixture, primary_site, secondary_site) in [
        (Fixture::new(), "Site1", "Site2"),
        (Fixture::new().act("failover"), "Site2", "Site1"),
    ] {
        for host in ["node01", "node02"] {
            let out = fixture.run(
                host,
                &[
                    "/usr/sap/PRD/HDB00/exe/hdbnsutil",
                    "-sr_state",
                    "-sapcontrol=1",
                ],
                Some("prdadm"),
            );
            assert!(
                out.contains(&format!("\nsiteTier/{primary_site}=1\n")),
                "{host}: {out}"
            );
            assert!(
                out.contains(&format!("\nsiteTier/{secondary_site}=2\n")),
                "{host}: {out}"
            );
        }
    }
}

// --- Increment B: the checks listed in docs/checks-coverage.md ----------------------------

/// What `corosync-cmapctl -b` prints, split the way agent v3.2.0 splits it
/// (`corosyncCmapctlOutputToMap`): the key is the text before " (", the value the text after "= ".
fn cmapctl(f: &Fixture, host: &str) -> BTreeMap<String, String> {
    let out = f.run(host, &["corosync-cmapctl", "-b"], None);
    out.lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let (key, _) = l
                .split_once(" (")
                .unwrap_or_else(|| panic!("no type: {l:?}"));
            let (_, value) = l
                .split_once("= ")
                .unwrap_or_else(|| panic!("no value: {l:?}"));
            (key.to_string(), value.to_string())
        })
        .collect()
}

#[test]
fn golden_node01_corosync_cmapctl() {
    let f = Fixture::new();
    golden(
        "node01_corosync_cmapctl.txt",
        &f.run("node01", &["corosync-cmapctl", "-b"], None),
    );
}

/// The agent panics on a line without "= ", and on a key that is both a value and the prefix
/// of other keys (its forced type assertion to a map fails).
#[test]
fn corosync_cmapctl_parses_like_the_agent() {
    let f = Fixture::new();
    for host in ["node01", "node02"] {
        let out = f.run(host, &["corosync-cmapctl", "-b"], None);
        let mut keys = Vec::new();
        for line in out.lines() {
            let (key, rest) = line
                .split_once(" (")
                .unwrap_or_else(|| panic!("{host}: no type: {line:?}"));
            assert!(!key.contains(' '), "{host}: space in key {key:?}");
            let (kind, value) = rest
                .split_once(") = ")
                .unwrap_or_else(|| panic!("{host}: no value: {line:?}"));
            assert!(
                ["u8", "u16", "u32", "u64", "str"].contains(&kind),
                "{host}: type {kind:?} in {line:?}"
            );
            assert!(!value.contains("= "), "{host}: the agent cuts {line:?}");
            keys.push(key.to_string());
        }
        for key in &keys {
            let prefix = format!("{key}.");
            assert!(
                !keys.iter().any(|other| other.starts_with(&prefix)),
                "{host}: {key} is a value and a map"
            );
        }
        let mut unique = keys.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), keys.len(), "{host}: a key repeats");
    }
}

#[test]
fn corosync_cmapctl_follows_the_model() {
    let f = Fixture::new();
    let corosync = &f.model["clusters"][0]["corosync"];
    for (host, pos) in [("node01", "0"), ("node02", "1")] {
        let map = cmapctl(&f, host);
        for key in [
            "token",
            "consensus",
            "join",
            "max_messages",
            "token_retransmits_before_loss_const",
        ] {
            assert_eq!(
                map[&format!("runtime.config.totem.{key}")],
                corosync[key].to_string(),
                "{host}: runtime {key}"
            );
            assert_eq!(
                map[&format!("totem.{key}")],
                corosync[key].to_string(),
                "{host}: {key}"
            );
        }
        assert_eq!(map["totem.transport"], "udpu");
        assert_eq!(map["totem.cluster_name"], "hana_cluster");
        assert_eq!(map["nodelist.local_node_pos"], pos, "{host}");
        assert_eq!(map["nodelist.node.0.ring0_addr"], "172.31.0.11");
        assert_eq!(map["nodelist.node.1.ring0_addr"], "172.31.0.12");
        assert_eq!(map["quorum.two_node"], "1");
    }
}

#[test]
fn every_command_of_increment_b_has_a_rule() {
    let f = Fixture::new();
    for argv in [
        &["corosync-cmapctl", "-b"][..],
        &[
            "saptune",
            "--format",
            "json",
            "status",
            "--non-compliance-check",
        ][..],
        &["/usr/sbin/cibadmin", "--query", "--local"][..],
        &["/usr/sbin/sbd", "-d", "/dev/vdb", "dump"][..],
    ] {
        let out = f.run("node01", argv, None);
        assert!(!out.trim().is_empty(), "{argv:?} printed nothing");
    }
}

#[test]
fn the_saptune_gatherer_reads_the_status_json() {
    let f = Fixture::new();
    let argv = [
        "saptune",
        "--format",
        "json",
        "status",
        "--non-compliance-check",
    ];
    let out = f.run("node01", &argv, None);
    let json: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}\n{out}"));
    assert_eq!(json["argv"], argv.join(" "));
    assert_eq!(json["result"]["Solution enabled"][0], "HANA");
}

/// One rendered file of a host, as text.
fn file(f: &Fixture, host: &str, path: &str) -> String {
    let files = f.world().files(host).unwrap();
    let file = files
        .iter()
        .find(|file| file.path == path)
        .unwrap_or_else(|| panic!("{path} is not rendered"));
    String::from_utf8(STANDARD.decode(&file.content_b64).unwrap()).unwrap()
}

/// `section.key` -> value for the keys of corosync.conf, like the agent's `corosync.conf`
/// gatherer flattens it. Keys of repeated sections (`nodelist.node`) keep the last value.
fn corosync_conf(text: &str) -> BTreeMap<String, String> {
    let mut path: Vec<String> = Vec::new();
    let mut map = BTreeMap::new();
    for line in text.lines().map(str::trim) {
        if let Some(section) = line.strip_suffix('{') {
            path.push(section.trim().to_string());
        } else if line == "}" {
            path.pop();
        } else if let Some((key, value)) = line.split_once(':') {
            let mut full = path.clone();
            full.push(key.trim().to_string());
            map.insert(full.join("."), value.trim().to_string());
        }
    }
    map
}

/// `NAME=value` lines without quotes, for `/etc/sysconfig/sbd` and `sbd dump`-like text.
fn pairs(text: &str, separator: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once(separator))
        .map(|(k, v)| (k.trim().to_string(), v.trim().trim_matches('"').to_string()))
        .collect()
}

/// Whether each check of docs/checks-coverage.md passes on what the hosts answer, with the
/// expectation of the check (trento-checks 1.4.0) for provider `kvm`. The live proof is
/// `specs/increment-b`; this keeps the claims of the coverage document honest offline.
fn check_results(f: &Fixture) -> BTreeMap<&'static str, bool> {
    let mut results = BTreeMap::new();
    let saptune = |host: &str| -> serde_json::Value {
        let argv = [
            "saptune",
            "--format",
            "json",
            "status",
            "--non-compliance-check",
        ];
        serde_json::from_str(&f.run(host, &argv, None)).unwrap()
    };
    for host in ["node01", "node02"] {
        let conf_text = file(f, host, "/etc/corosync/corosync.conf");
        let conf = corosync_conf(&conf_text);
        let cmap = cmapctl(f, host);
        let sbd = pairs(&file(f, host, "/etc/sysconfig/sbd"), "=");
        let dump = pairs(&f.run(host, &["sbd", "-d", "/dev/vdb", "dump"], None), ":");
        let cib = f.run(host, &["cibadmin", "--query", "--local"], None);
        let watchdog: u64 = dump["Timeout (watchdog)"].parse().unwrap();
        let msgwait: u64 = dump["Timeout (msgwait)"].parse().unwrap();
        let corosync_nodes = conf_text.matches("ring0_addr:").count();
        let cib_nodes = cib.matches("<node ").count();
        let solution = saptune(host)["result"]["Solution enabled"][0]
            .as_str()
            .unwrap_or("")
            .split('_')
            .next()
            .unwrap()
            .to_string();
        let host_results = [
            ("156F64", conf["totem.token"] == "5000"),
            ("A1244C", conf["totem.consensus"] == "6000"),
            (
                "6E9B82",
                corosync_nodes == cib_nodes
                    && corosync_nodes == 2
                    && conf["quorum.two_node"] == "1",
            ),
            ("822E47", cmap["runtime.config.totem.join"] == "60"),
            ("0B6DB2", sbd["SBD_PACEMAKER"] == "yes"),
            ("68626E", msgwait >= 2 * watchdog),
            ("B089BE", watchdog == 15),
            (
                "205AF7",
                cib.contains(r#"name="stonith-enabled" value="true""#),
            ),
            (
                "3A59DC",
                ["HANA", "S4HANA-DBSERVER", "NETWEAVER+HANA", "S4HANA-APP+DB"]
                    .contains(&solution.as_str()),
            ),
        ];
        for (check, passing) in host_results {
            let all = results.entry(check).or_insert(true);
            *all = *all && passing;
        }
    }
    let (one, two) = (saptune("node01"), saptune("node02"));
    let same = [
        "Solution enabled",
        "Notes enabled",
        "Solution applied",
        "Notes applied",
    ]
    .iter()
    .all(|key| one["result"][key] == two["result"][key]);
    results.insert("3AD734", same);
    results
}

#[test]
fn the_baseline_passes_every_chosen_check() {
    let results = check_results(&Fixture::new());
    assert_eq!(results.len(), 10, "{results:?}");
    let failing: Vec<_> = results.iter().filter(|(_, ok)| !**ok).collect();
    assert!(failing.is_empty(), "failing at baseline: {failing:?}");
}

#[test]
fn corosync_token_drift_fails_only_156f64() {
    let f = Fixture::new().act("corosync-token-drift");
    let conf = corosync_conf(&file(&f, "node01", "/etc/corosync/corosync.conf"));
    assert_eq!(conf["totem.token"], "30000");
    let failing: Vec<_> = check_results(&f)
        .into_iter()
        .filter(|(_, ok)| !ok)
        .map(|(check, _)| check)
        .collect();
    assert_eq!(failing, ["156F64"]);
}

// --- Increment C: operations -------------------------------------------------------------

fn set(path: &str, value: serde_json::Value) -> Patch {
    Patch::Set {
        path: path.to_string(),
        value,
    }
}

/// Agent v3.2.0 `parseStateOutput` (clustermaintenancechange_v1.go): the last line of the
/// trimmed output, read as a Go bool.
fn parse_state_output(out: &str) -> bool {
    match out.trim().lines().last().unwrap_or("") {
        "1" | "t" | "T" | "true" | "TRUE" | "True" => true,
        "0" | "f" | "F" | "false" | "FALSE" | "False" => false,
        other => panic!("the agent cannot read {other:?} as a bool"),
    }
}

/// Agent v3.2.0 `GetAppliedSolution` (internal/core/saptune/saptune.go): gjson path
/// `result.Solution applied.0.Solution ID`, the empty string when it is missing.
fn applied_solution(f: &Fixture, host: &str) -> String {
    let out = f.run(
        host,
        &["saptune", "--format", "json", "solution", "applied"],
        None,
    );
    let json: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}\n{out}"));
    assert_eq!(json["argv"], "saptune --format json solution applied");
    json["result"]["Solution applied"][0]["Solution ID"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

/// What the saptune discovery sends: web reads `Solution applied` (one item or none).
fn status_solution_applied(f: &Fixture, host: &str) -> serde_json::Value {
    let out = f.run(host, &["saptune", "--format", "json", "status"], None);
    let json: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}\n{out}"));
    json["result"]["Solution applied"].clone()
}

const GET_MAINTENANCE: [&str; 5] = ["crm", "configure", "get_property", "-t", "maintenance-mode"];

#[test]
fn every_command_of_increment_c_has_a_rule() {
    let f = Fixture::new();
    for argv in [
        // clustermaintenancechange@v1: IsHostOnline, IsIdle, the state, the change
        &["/usr/sbin/crm_mon", "-1"][..],
        &["/usr/sbin/crmadmin", "-qD"][..],
        &["/usr/sbin/crmadmin", "-qS", "node01"][..],
        &GET_MAINTENANCE[..],
        &["crm", "maintenance", "on"][..],
        &["crm", "maintenance", "off"][..],
        &["/usr/sbin/crm", "resource", "refresh"][..],
        // saptuneapplysolution@v1 and saptunechangesolution@v1, with their rollbacks
        &["rpm", "-q", "--qf", "%{VERSION}", "saptune"][..],
        &["saptune", "--format", "json", "solution", "applied"][..],
        &["saptune", "solution", "apply", "HANA"][..],
        &["saptune", "solution", "revert", "HANA"][..],
        &[
            "saptune",
            "solution",
            "change",
            "--force",
            "S4HANA-DBSERVER",
        ][..],
        &["saptune", "solution", "change", "--force", "HANA"][..],
    ] {
        f.run("node01", argv, None);
    }
}

/// The steps of clustermaintenancechange@v1 on the node web picks, cluster scope.
#[test]
fn cluster_maintenance_on_and_off_pass_the_operator_checks() {
    let mut f = Fixture::new();
    // PLAN: the current state differs from the requested one.
    assert!(!parse_state_output(&f.exec("node02", &GET_MAINTENANCE)));
    // COMMIT
    f.exec("node02", &["crm", "maintenance", "on"]);
    // VERIFY on the same node, and every node reports the new state to web.
    assert!(parse_state_output(&f.exec("node02", &GET_MAINTENANCE)));
    for host in ["node01", "node02"] {
        let cib = f.run(host, &["cibadmin", "--query", "--local"], None);
        assert!(
            cib.contains(r#"name="maintenance-mode" value="true""#),
            "{host}"
        );
    }

    // Off: the operator refreshes the resources first and needs crm's reply.
    assert!(parse_state_output(&f.exec("node01", &GET_MAINTENANCE)));
    let refresh = f.exec("node01", &["/usr/sbin/crm", "resource", "refresh"]);
    assert!(refresh.contains("got reply (done)"), "{refresh}");
    f.exec("node01", &["crm", "maintenance", "off"]);
    assert!(!parse_state_output(&f.exec("node01", &GET_MAINTENANCE)));
    let cib = f.run("node02", &["cibadmin", "--query", "--local"], None);
    assert!(cib.contains(r#"name="maintenance-mode" value="false""#));
}

/// Web allows saptune_solution_apply only when no solution is applied.
#[test]
fn saptune_apply_passes_the_operator_checks() {
    let mut f = Fixture::new().patch(&[set(
        "hosts[name=node01].saptune.solution",
        serde_json::Value::Null,
    )]);
    assert_eq!(status_solution_applied(&f, "node01"), serde_json::json!([]));
    // PLAN: saptune is 3.1.0 or newer, and no solution is applied.
    let version = f.run(
        "node01",
        &["rpm", "-q", "--qf", "%{VERSION}", "saptune"],
        None,
    );
    assert_eq!(version, "3.1.2");
    assert_eq!(applied_solution(&f, "node01"), "");
    // COMMIT, then VERIFY
    f.exec("node01", &["saptune", "solution", "apply", "HANA"]);
    assert_eq!(applied_solution(&f, "node01"), "HANA");
    assert_eq!(
        status_solution_applied(&f, "node01")[0]["Solution ID"],
        "HANA"
    );
    // ROLLBACK
    f.exec("node01", &["saptune", "solution", "revert", "HANA"]);
    assert_eq!(applied_solution(&f, "node01"), "");
}

/// Web allows saptune_solution_change only when a solution is applied, as at baseline.
#[test]
fn saptune_change_passes_the_operator_checks() {
    let mut f = Fixture::new();
    assert_eq!(applied_solution(&f, "node01"), "HANA");
    f.exec(
        "node01",
        &[
            "saptune",
            "solution",
            "change",
            "--force",
            "S4HANA-DBSERVER",
        ],
    );
    assert_eq!(applied_solution(&f, "node01"), "S4HANA-DBSERVER");
    assert_eq!(
        status_solution_applied(&f, "node01")[0]["Solution ID"],
        "S4HANA-DBSERVER"
    );
    // ROLLBACK: the operator changes back to the solution it found.
    f.exec(
        "node01",
        &["saptune", "solution", "change", "--force", "HANA"],
    );
    assert_eq!(applied_solution(&f, "node01"), "HANA");
}

/// Web allows saptune operations only when every instance of the host is stopped. Web takes
/// the instance status from GetSystemInstanceList, for the instance whose sapcontrol file
/// matches (agent v3.2.0 `enrichCurrentInstance`: the file name holds the status code,
/// GRAY = 1, GREEN = 2). The agent's own test for a stopped instance is "every process of
/// GetProcessList is GRAY" (sapinstancestop_v1.go).
#[test]
fn a_stopped_hana_instance_is_gray_on_its_host_only() {
    let f = Fixture::new().act("hana-stop-node01");
    let sapcontrol_file = |host: &str| -> String {
        f.world()
            .files(host)
            .unwrap()
            .into_iter()
            .map(|file| file.path)
            .find(|path| path.starts_with("/usr/sap/PRD/SYS/global/sapcontrol/"))
            .unwrap()
    };
    let processes = f.soap("node01", "GetProcessList");
    assert!(processes.contains("SAPControl-GRAY"), "{processes}");
    assert!(!processes.contains("SAPControl-GREEN"), "{processes}");
    assert!(processes.contains("<textstatus>Stopped</textstatus>"));
    let instances = f.soap("node01", "GetSystemInstanceList");
    assert!(instances.contains("<dispstatus>SAPControl-GRAY</dispstatus>"));
    assert!(sapcontrol_file("node01").ends_with("_HDB|HDB_WORKER_1_00_node01"));

    let processes = f.soap("node02", "GetProcessList");
    assert!(!processes.contains("SAPControl-GRAY"), "{processes}");
    let instances = f.soap("node02", "GetSystemInstanceList");
    assert!(instances.contains("<dispstatus>SAPControl-GREEN</dispstatus>"));
    assert!(sapcontrol_file("node02").ends_with("_HDB|HDB_WORKER_2_00_node02"));
}

/// The saptune solution is per host: an operation on node01 leaves node02 as it was.
#[test]
fn a_saptune_operation_on_one_host_leaves_the_other() {
    let mut f = Fixture::new();
    f.exec(
        "node01",
        &[
            "saptune",
            "solution",
            "change",
            "--force",
            "S4HANA-DBSERVER",
        ],
    );
    assert_eq!(applied_solution(&f, "node01"), "S4HANA-DBSERVER");
    assert_eq!(applied_solution(&f, "node02"), "HANA");
    f.exec(
        "node01",
        &["saptune", "solution", "revert", "S4HANA-DBSERVER"],
    );
    assert_eq!(applied_solution(&f, "node01"), "");
    assert_eq!(
        status_solution_applied(&f, "node02")[0]["Solution ID"],
        "HANA"
    );
    // Any solution name works, from the command line.
    f.exec(
        "node02",
        &["saptune", "solution", "apply", "NETWEAVER+HANA"],
    );
    assert_eq!(applied_solution(&f, "node02"), "NETWEAVER+HANA");
    assert_eq!(applied_solution(&f, "node01"), "");
}

/// A stopped HANA instance stops answering as running everywhere the agent looks on its
/// host: SAPControl, the python scripts, hdbnsutil and the cluster. The other host keeps
/// running.
#[test]
fn a_stopped_hana_stops_answering_as_running() {
    let f = Fixture::new().act("hana-stop-node01");
    let sap = |host: &str, argv: &[&str]| f.run(host, argv, Some("prdadm"));
    let python = |host: &str, script: &str| {
        sap(
            host,
            &[
                "python",
                &format!("/usr/sap/PRD/HDB00/exe/python_support/{script}"),
                "--sapcontrol=1",
            ],
        )
    };
    let hdbnsutil = |host: &str| {
        sap(
            host,
            &[
                "/usr/sap/PRD/HDB00/exe/hdbnsutil",
                "-sr_state",
                "-sapcontrol=1",
            ],
        )
    };
    let landscape = |host: &str| pairs(&python(host, "landscapeHostConfiguration.py"), "=");
    let roles = |host: &str| {
        let crm = f.run("node02", &["crm_mon", "-X", "--inactive"], None);
        let tree = barbecue_core::xml::tree_from_xml(&crm).unwrap();
        barbecue_core::patch::get(
            &tree,
            &format!("node_attributes.node[name={host}].attribute[name=hana_prd_roles].@value"),
        )
        .unwrap()
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
    };

    assert!(hdbnsutil("node01").contains("\nonline=false\n"));
    assert_eq!(landscape("node01")["hostActive"], "no");
    assert_eq!(landscape("node01")["hostStatus"], "error");
    let status = python("node01", "systemReplicationStatus.py");
    assert!(
        status.starts_with("this system is either not running"),
        "{status}"
    );
    assert!(!status.contains("overall_replication_status"), "{status}");
    assert!(roles("node01").starts_with("1:P:"), "{}", roles("node01"));

    assert!(hdbnsutil("node02").contains("\nonline=true\n"));
    assert_eq!(landscape("node02")["hostActive"], "yes");
    assert!(roles("node02").starts_with("4:S:"), "{}", roles("node02"));
}

/// A host without SAP, OS or network data and outside every cluster still gets its own
/// files: the other file rules only apply where the model has their data.
#[test]
fn a_host_without_sap_or_cluster_gets_only_its_own_files() {
    let mut f = Fixture::new();
    for section in ["sap", "os", "network"] {
        f.model["hosts"][1].as_object_mut().unwrap().remove(section);
    }
    f.model["clusters"][0]["nodes"] = serde_json::json!(["node01"]);
    let paths: Vec<String> = f
        .world()
        .files("node02")
        .unwrap()
        .into_iter()
        .map(|file| file.path)
        .collect();
    assert_eq!(paths, ["/etc/hostname", "/etc/machine-id"]);
}

/// The agent finds its instance through the file name, whose status code must match the
/// dispstatus of GetSystemInstanceList: GRAY 1, GREEN 2, YELLOW 3, RED 4 (agent v3.2.0
/// `DispstatusCodeFromStr`). An instance that SAPControl does not list has no file.
#[test]
fn the_sapcontrol_file_covers_every_dispstatus() {
    let sapcontrol_file = |f: &Fixture| -> Option<String> {
        f.world()
            .files("node01")
            .unwrap()
            .into_iter()
            .map(|file| file.path)
            .find(|path| path.starts_with("/usr/sap/PRD/SYS/global/sapcontrol/"))
    };
    for (dispstatus, code) in [
        ("SAPControl-GRAY", 1),
        ("SAPControl-GREEN", 2),
        ("SAPControl-YELLOW", 3),
        ("SAPControl-RED", 4),
    ] {
        let f = Fixture::new().patch(&[set(
            "hosts[name=node01].sap.instances[number=00].dispstatus",
            serde_json::json!(dispstatus),
        )]);
        let file = sapcontrol_file(&f).unwrap();
        assert!(
            file.ends_with(&format!("_HDB|HDB_WORKER_{code}_00_node01")),
            "{file}"
        );
        assert!(
            f.soap("node01", "GetSystemInstanceList")
                .contains(&format!("<dispstatus>{dispstatus}</dispstatus>"))
        );
    }
    let f = Fixture::new().patch(&[set(
        "hosts[name=node01].sap.instances",
        serde_json::json!([]),
    )]);
    assert_eq!(sapcontrol_file(&f), None);
    // The database of an instance that SAPControl does not list does not run.
    let state = f.run(
        "node01",
        &[
            "/usr/sap/PRD/HDB00/exe/hdbnsutil",
            "-sr_state",
            "-sapcontrol=1",
        ],
        Some("prdadm"),
    );
    assert!(state.contains("\nonline=false\n"), "{state}");
}

/// Agent v3.2.0 host discovery asks systemd over D-Bus for pacemaker.service on every host
/// (internal/discovery/host.go). fakehost turns that into `@systemd GetAll`.
#[test]
fn every_cluster_node_reports_pacemaker_running_and_enabled() {
    let f = Fixture::new();
    for host in ["node01", "node02"] {
        let out = f.run(host, &["@systemd", "GetAll", "pacemaker.service"], None);
        let props = pairs(&out, "=");
        assert_eq!(props["LoadState"], "loaded", "{host}: {out}");
        assert_eq!(props["ActiveState"], "active", "{host}: {out}");
        assert_eq!(props["UnitFileState"], "enabled", "{host}: {out}");
    }
}
