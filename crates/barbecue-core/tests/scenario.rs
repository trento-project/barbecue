// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use barbecue_core::identity::{authkey, landscape_id, machine_id};
use barbecue_core::model::{Patch, Scenario};
use barbecue_core::patch::apply;
use serde_json::json;
use std::path::{Path, PathBuf};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// The patches of a named action, expanded against the model as loaded.
fn patches(scenario: &Scenario, action: &str) -> Vec<Patch> {
    scenario
        .action_patches(action, &scenario.model)
        .unwrap()
        .unwrap_or_else(|| panic!("no action {action:?}"))
}

fn load(salt: Option<&str>) -> Scenario {
    Scenario::load(
        &fixtures().join("scenario"),
        &fixtures().join("templates"),
        salt,
    )
    .unwrap()
}

#[test]
fn scenario_load_merges_rules() {
    let scenario = load(None);
    assert_eq!(scenario.name, "demo");
    let ids: Vec<&str> = scenario
        .rules
        .commands
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    // scenario-only rules come first, same id replaces the library rule in place
    assert_eq!(ids, ["scenario-only", "crm-mon-xml", "lib-only"]);
    let lib_only = scenario
        .rules
        .commands
        .iter()
        .find(|r| r.id == "lib-only")
        .unwrap();
    assert_eq!(lib_only.stdout.as_deref(), Some("scenario up\n"));
    assert_eq!(scenario.rules.files[0].id, "motd");
    assert_eq!(scenario.rules.soap[0].operation, "GetProcessList");
}

#[test]
fn scenario_load_reads_actions() {
    let scenario = load(None);
    let mut model = scenario.model.clone();
    for patch in &patches(&scenario, "token-drift") {
        apply(&mut model, patch).unwrap();
    }
    assert_eq!(model["clusters"][0]["token"], json!(5000));
    assert_eq!(model["clusters"][0]["nodes"], json!(["node01"]));
    assert_eq!(model["clusters"][0]["drifts"], json!(1));
    assert!(matches!(
        patches(&scenario, "token-drift")[0],
        Patch::Set { .. }
    ));
}

#[test]
fn scenario_load_fills_identity() {
    let scenario = load(None);
    let hosts = scenario.model["hosts"].as_array().unwrap();
    // pinned id stays
    assert_eq!(
        hosts[0]["machine_id"],
        json!("11111111111111111111111111111111")
    );
    // missing id derives from the salt, which defaults to the scenario name
    assert_eq!(hosts[1]["machine_id"], json!(machine_id("demo", "node02")));
    assert_eq!(
        scenario.model["clusters"][0]["authkey_hex"],
        json!(hex::encode(authkey("demo", "hana_cluster")))
    );
    // web keys a HANA database by its landscape id, so each salt gets its own database, and
    // both hosts of one database report the same id
    for host in hosts {
        assert_eq!(
            host["sap"]["hana"]["landscape_id"],
            json!(landscape_id("demo", "PRD"))
        );
    }
}

#[test]
fn scenario_load_keeps_a_pinned_landscape_id() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("scenario.yaml"),
        "name: pinned\nhosts:\n  - name: n1\n    sap: { hana: { landscape_id: fixed-landscape } }\n",
    )
    .unwrap();
    // A pinned landscape id needs no sid.
    let scenario = Scenario::load(dir.path(), &fixtures().join("templates"), Some("x")).unwrap();
    assert_eq!(
        scenario.model["hosts"][0]["sap"]["hana"]["landscape_id"],
        json!("fixed-landscape")
    );
}

#[test]
fn a_hana_database_without_sid_or_landscape_id_fails_to_load() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("scenario.yaml"),
        "name: nosid\nhosts:\n  - name: n1\n    sap: { hana: { instance: \"00\" } }\n",
    )
    .unwrap();
    let message = format!(
        "{:#}",
        Scenario::load(dir.path(), &fixtures().join("templates"), None).unwrap_err()
    );
    assert!(
        message.contains("n1") && message.contains("sid"),
        "{message}"
    );
}

#[test]
fn scenario_load_salt_changes_identity() {
    let a = load(Some("spec-a"));
    let b = load(Some("spec-b"));
    assert_eq!(
        a.model["hosts"][1]["machine_id"],
        json!(machine_id("spec-a", "node02"))
    );
    assert_ne!(
        a.model["hosts"][1]["machine_id"],
        b.model["hosts"][1]["machine_id"]
    );
    assert_ne!(
        a.model["clusters"][0]["authkey_hex"],
        b.model["clusters"][0]["authkey_hex"]
    );
    assert_ne!(
        a.model["hosts"][1]["sap"]["hana"]["landscape_id"],
        b.model["hosts"][1]["sap"]["hana"]["landscape_id"]
    );
    // pinned id is untouched by the salt
    assert_eq!(
        a.model["hosts"][0]["machine_id"],
        b.model["hosts"][0]["machine_id"]
    );
}

#[test]
fn scenario_load_without_optional_files() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("scenario.yaml"), "name: tiny\nhosts: []\n").unwrap();
    let scenario = Scenario::load(dir.path(), &fixtures().join("templates"), None).unwrap();
    assert!(scenario.actions.is_empty());
    assert_eq!(scenario.rules.commands.len(), 2);
    assert!(scenario.model.get("clusters").is_none());
}

#[test]
fn scenario_load_rejects_bad_sap_instances() {
    for bad in [r#""../x""#, r#""1""#, r#""000""#, r#""0a""#, "0"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("scenario.yaml"),
            format!("name: bad\nhosts:\n  - name: node01\n    sap_instances: [{bad}]\n"),
        )
        .unwrap();
        let err = Scenario::load(dir.path(), &fixtures().join("templates"), None)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("node01") && err.contains("sap_instances"),
            "{bad}: {err}"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("scenario.yaml"),
        "name: ok\nhosts:\n  - name: node01\n    sap_instances: [\"00\", \"10\"]\n",
    )
    .unwrap();
    Scenario::load(dir.path(), &fixtures().join("templates"), None).unwrap();
}

// The rules directory and the action library.

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn command_rule(id: &str) -> String {
    format!("commands:\n  - id: {id}\n    command: {id}\n    stdout: \"{id}\\n\"\n")
}

/// A scenario folder with no rules of its own, next to a templates folder.
fn folders(scenario: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let scenario_dir = root.path().join("scenario");
    let templates = root.path().join("templates");
    write(&scenario_dir.join("scenario.yaml"), scenario);
    std::fs::create_dir_all(&templates).unwrap();
    (root, scenario_dir, templates)
}

fn command_ids(scenario: &Scenario) -> Vec<&str> {
    scenario
        .rules
        .commands
        .iter()
        .map(|r| r.id.as_str())
        .collect()
}

#[test]
fn rules_load_from_the_rules_directory_after_rules_yaml_in_file_name_order() {
    let (_root, scenario_dir, templates) = folders("name: dir\nhosts: []\n");
    write(&templates.join("rules.yaml"), &command_rule("single"));
    write(&templates.join("rules/20-host.yaml"), &command_rule("host"));
    write(
        &templates.join("rules/10-cluster.yaml"),
        &format!(
            "{}files:\n  - id: motd\n    path: /etc/motd\n    template: motd.j2\nsoap:\n  - id: plist\n    operation: GetProcessList\n    template: plist.j2\n",
            command_rule("cluster")
        ),
    );
    write(
        &templates.join("rules/30-empty.yaml"),
        "# nothing here yet\n",
    );
    write(&templates.join("rules/.hidden.yaml"), "not: [valid");
    write(&templates.join("rules/notes.txt"), "not yaml");
    let scenario = Scenario::load(&scenario_dir, &templates, None).unwrap();
    assert_eq!(command_ids(&scenario), ["single", "cluster", "host"]);
    assert_eq!(scenario.rules.files[0].id, "motd");
    assert_eq!(scenario.rules.soap[0].id, "plist");
}

#[test]
fn rules_load_from_the_rules_directory_without_rules_yaml() {
    let (_root, scenario_dir, templates) = folders("name: dir\nhosts: []\n");
    write(&templates.join("rules/a.yaml"), &command_rule("a"));
    write(
        &scenario_dir.join("rules.yaml"),
        "commands:\n  - id: a\n    command: a\n    stdout: \"mine\\n\"\n  - id: own\n    command: own\n",
    );
    let scenario = Scenario::load(&scenario_dir, &templates, None).unwrap();
    // The scenario rule with the same id still shadows the library rule in place.
    assert_eq!(command_ids(&scenario), ["own", "a"]);
    assert_eq!(scenario.rules.commands[1].stdout.as_deref(), Some("mine\n"));
}

#[test]
fn duplicate_rule_ids_across_two_files_fail_and_name_both_files() {
    let (_root, scenario_dir, templates) = folders("name: dup\nhosts: []\n");
    write(
        &templates.join("rules/cluster.yaml"),
        &command_rule("crm-mon"),
    );
    write(&templates.join("rules/host.yaml"), &command_rule("crm-mon"));
    let message = format!(
        "{:#}",
        Scenario::load(&scenario_dir, &templates, None).unwrap_err()
    );
    assert!(
        message.contains("crm-mon")
            && message.contains("cluster.yaml")
            && message.contains("host.yaml"),
        "{message}"
    );
}

#[test]
fn a_rule_id_in_rules_yaml_and_the_rules_directory_is_a_duplicate() {
    let (_root, scenario_dir, templates) = folders("name: dup\nhosts: []\n");
    write(&templates.join("rules.yaml"), &command_rule("x"));
    write(
        &templates.join("rules/files.yaml"),
        "files:\n  - id: x\n    path: /x\n    template: x.j2\n",
    );
    let message = format!(
        "{:#}",
        Scenario::load(&scenario_dir, &templates, None).unwrap_err()
    );
    assert!(
        message.contains("\"x\"")
            && message.contains("rules.yaml")
            && message.contains("files.yaml"),
        "{message}"
    );
}

const LIBRARY: &str = r#"
hana-failover:
  - set: { path: hana.primary, value: "{{ params.to }}" }
  - set: { path: "hosts[name={{ params.to }}].role", value: primary }
  - set: { path: cluster.token, value: "{{ params.token }}" }
  - set: { path: cluster.label, value: "{{ model.cluster.name }}-{{ params.to }}" }
  - merge: { path: cluster.seen, value: { "{{ params.to }}": true } }
"#;

const LIBRARY_SCENARIO: &str = "name: lib\nhosts:\n  - name: node01\n  - name: node02\ncluster:\n  name: hana_cluster\nhana:\n  sid: PRD\n";

#[test]
fn a_library_action_with_parameters() {
    let (_root, scenario_dir, templates) = folders(LIBRARY_SCENARIO);
    write(&templates.join("actions/library/hana.yaml"), LIBRARY);
    write(
        &templates.join("actions/library/other.yaml"),
        "sr-sfail:\n  - set: { path: hana.sr_status, value: SFAIL }\n",
    );
    write(
        &scenario_dir.join("actions.yaml"),
        "failover:\n  use: hana-failover\n  with: { to: node02, token: 30000 }\nbroken:\n  use: sr-sfail\nplain:\n  - set: { path: a, value: 1 }\n",
    );
    let scenario = Scenario::load(&scenario_dir, &templates, None).unwrap();
    let set = |path: &str, value: serde_json::Value| Patch::Set {
        path: path.into(),
        value,
    };
    assert_eq!(
        patches(&scenario, "failover"),
        [
            set("hana.primary", json!("node02")),
            set("hosts[name=node02].role", json!("primary")),
            // A string that is one expression keeps the type of its value.
            set("cluster.token", json!(30000)),
            set("cluster.label", json!("hana_cluster-node02")),
            // Map keys are templates too.
            Patch::Merge {
                path: "cluster.seen".into(),
                value: json!({"node02": true}),
            },
        ]
    );
    assert_eq!(
        patches(&scenario, "broken"),
        [set("hana.sr_status", json!("SFAIL"))]
    );
    assert_eq!(patches(&scenario, "plain"), [set("a", json!(1))]);

    let mut model = scenario.model.clone();
    for patch in &patches(&scenario, "failover") {
        apply(&mut model, patch).unwrap();
    }
    assert_eq!(model["hosts"][1]["role"], json!("primary"));
}

#[test]
fn an_unknown_library_action_fails_to_load() {
    let (_root, scenario_dir, templates) = folders(LIBRARY_SCENARIO);
    write(&templates.join("actions/library/hana.yaml"), LIBRARY);
    write(
        &scenario_dir.join("actions.yaml"),
        "failover:\n  use: hana-failovr\n  with: { to: node02, token: 1 }\n",
    );
    let message = format!(
        "{:#}",
        Scenario::load(&scenario_dir, &templates, None).unwrap_err()
    );
    assert!(
        message.contains("failover") && message.contains("hana-failovr"),
        "{message}"
    );
}

#[test]
fn a_missing_parameter_fails_to_load() {
    let (_root, scenario_dir, templates) = folders(LIBRARY_SCENARIO);
    write(&templates.join("actions/library/hana.yaml"), LIBRARY);
    write(
        &scenario_dir.join("actions.yaml"),
        "failover:\n  use: hana-failover\n  with: { to: node02 }\n",
    );
    let message = format!(
        "{:#}",
        Scenario::load(&scenario_dir, &templates, None).unwrap_err()
    );
    assert!(
        message.contains("hana-failover") && message.contains("token"),
        "{message}"
    );
}

#[test]
fn a_library_action_in_two_files_fails_to_load() {
    let (_root, scenario_dir, templates) = folders(LIBRARY_SCENARIO);
    write(&templates.join("actions/library/a.yaml"), LIBRARY);
    write(&templates.join("actions/library/b.yaml"), LIBRARY);
    let message = format!(
        "{:#}",
        Scenario::load(&scenario_dir, &templates, None).unwrap_err()
    );
    assert!(
        message.contains("hana-failover")
            && message.contains("a.yaml")
            && message.contains("b.yaml"),
        "{message}"
    );
}

#[test]
fn a_rule_id_twice_in_one_file_is_a_duplicate() {
    let (_root, scenario_dir, templates) = folders("name: dup\nhosts: []\n");
    write(
        &templates.join("rules/host.yaml"),
        "commands:\n  - id: x\n    command: a\n  - id: x\n    command: b\n",
    );
    let message = format!(
        "{:#}",
        Scenario::load(&scenario_dir, &templates, None).unwrap_err()
    );
    assert!(
        message.contains("\"x\" appears twice in") && message.contains("host.yaml"),
        "{message}"
    );
}

fn load_error(scenario_dir: &Path, templates: &Path) -> String {
    format!(
        "{:#}",
        Scenario::load(scenario_dir, templates, None).unwrap_err()
    )
}

#[test]
fn every_library_action_is_checked_at_load_even_when_unused() {
    let (_root, scenario_dir, templates) = folders(LIBRARY_SCENARIO);
    write(&templates.join("actions/library/hana.yaml"), LIBRARY);
    let bad = templates.join("actions/library/bad.yaml");
    for (body, expected) in [
        ("  - set: { path: a }\n", "value"),
        (
            "  - set: { path: a, value: 1 }\n    unset: { path: a }\n",
            "exactly one",
        ),
        ("  - frobnicate: { path: a }\n", "frobnicate"),
        ("  - increment: { path: a, by: [1] }\n", "by"),
        (
            "  - set: { path: a, value: \"{{ params.x\" }\n",
            "compiling",
        ),
        ("  - set: { path: \"{% if %}\", value: 1 }\n", "compiling"),
    ] {
        write(&bad, &format!("broken:\n{body}"));
        let message = load_error(&scenario_dir, &templates);
        assert!(
            message.contains("broken")
                && message.contains("bad.yaml")
                && message.contains(expected),
            "{body}: {message}"
        );
    }
}

#[test]
fn an_unknown_parameter_fails_to_load() {
    let (_root, scenario_dir, templates) = folders(LIBRARY_SCENARIO);
    write(&templates.join("actions/library/hana.yaml"), LIBRARY);
    write(
        &scenario_dir.join("actions.yaml"),
        "failover:\n  use: hana-failover\n  with: { to: node02, token: 1, tokn: 2 }\n",
    );
    let message = load_error(&scenario_dir, &templates);
    assert!(
        message.contains("hana-failover") && message.contains("tokn"),
        "{message}"
    );
}

#[test]
fn a_rule_effect_that_uses_the_library_is_checked_at_load() {
    let (_root, scenario_dir, templates) = folders(LIBRARY_SCENARIO);
    write(&templates.join("actions/library/hana.yaml"), LIBRARY);
    let rules = templates.join("rules/ops.yaml");
    for (with, expected) in [
        (
            "use: hana-failovr\n        with: { to: node02, token: 1 }",
            "hana-failovr",
        ),
        ("use: hana-failover\n        with: { to: node02 }", "token"),
        (
            "use: hana-failover\n        with: { to: node02, token: 1, x: 2 }",
            "\"x\"",
        ),
        (
            "use: hana-failover\n        with: { to: \"{{ args[0\", token: 1 }",
            "compiling",
        ),
    ] {
        write(
            &rules,
            &format!(
                "commands:\n  - id: takeover\n    command: takeover\n    effects:\n      - {with}\n"
            ),
        );
        let message = load_error(&scenario_dir, &templates);
        assert!(
            message.contains("takeover") && message.contains(expected),
            "{with}: {message}"
        );
    }
    write(
        &rules,
        "commands:\n  - id: takeover\n    command: takeover\n    effects:\n      - use: hana-failover\n        with: { to: \"{{ args[0] }}\", token: 1 }\n      - set: { path: a, value: 1 }\n",
    );
    Scenario::load(&scenario_dir, &templates, None).unwrap();
}

#[test]
fn metadata_rules_load_from_rules_yaml_and_the_rules_directory() {
    let (_root, scenario_dir, templates) = folders("name: meta\nhosts: []\n");
    let metadata =
        |id: &str| format!("metadata:\n  - id: {id}\n    path: '^/{id}$'\n    body: x\n");
    write(&templates.join("rules.yaml"), &metadata("single"));
    write(&templates.join("rules/cloud.yaml"), &metadata("cloud"));
    let scenario = Scenario::load(&scenario_dir, &templates, None).unwrap();
    let ids: Vec<&str> = scenario
        .rules
        .metadata
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(ids, ["single", "cloud"]);
    // A metadata rule id is unique across the files too.
    write(&templates.join("rules/other.yaml"), &metadata("cloud"));
    let message = format!(
        "{:#}",
        Scenario::load(&scenario_dir, &templates, None).unwrap_err()
    );
    assert!(
        message.contains("\"cloud\"") && message.contains("other.yaml"),
        "{message}"
    );
}

// File rules with `each`.

/// The text of every file of `host`, by path.
fn rendered_files(
    scenario_dir: &Path,
    templates: &Path,
    host: &str,
) -> Result<Vec<(String, String)>, String> {
    use base64::Engine as _;
    let scenario = Scenario::load(scenario_dir, templates, None).unwrap();
    let renderer = barbecue_core::render::Renderer::new(templates, scenario_dir).unwrap();
    let counters = std::collections::BTreeMap::new();
    let world = barbecue_core::surface::World {
        rules: &scenario.rules,
        renderer: &renderer,
        library: &scenario.library,
        model: &scenario.model,
        converted_model: None,
        counters: &counters,
    };
    let files = world.files(host).map_err(|e| e.to_string())?;
    Ok(files
        .into_iter()
        .map(|f| {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&f.content_b64)
                .unwrap();
            (f.path, String::from_utf8(bytes).unwrap())
        })
        .collect())
}

#[test]
fn a_file_rule_with_each_writes_one_file_per_item_of_a_map_or_a_list() {
    let (_root, scenario_dir, templates) = folders(
        "name: each\nhosts:\n  - name: n1\n    os:\n      products:\n        b.prod: { v: 2 }\n        a.prod: { v: 1 }\n    dirs: [x, y]\n  - name: n2\n",
    );
    write(
        &templates.join("rules/files.yaml"),
        r#"files:
  - id: products
    when: host.os is defined
    each: host.os.products
    path: "/etc/products.d/{{ extra.key }}"
    template: product.j2
  - id: dirs
    when: host.dirs is defined
    each: host.dirs
    path: "/d/{{ extra.key }}/{{ extra.item }}"
    template: item.j2
"#,
    );
    write(
        &templates.join("product.j2"),
        "{{ extra.key }} v{{ extra.item.v }}\n",
    );
    write(&templates.join("item.j2"), "{{ extra.item }}\n");
    let files = rendered_files(&scenario_dir, &templates, "n1").unwrap();
    assert_eq!(
        files,
        [
            (
                "/etc/products.d/a.prod".to_string(),
                "a.prod v1\n".to_string()
            ),
            (
                "/etc/products.d/b.prod".to_string(),
                "b.prod v2\n".to_string()
            ),
            ("/d/0/x".to_string(), "x\n".to_string()),
            ("/d/1/y".to_string(), "y\n".to_string()),
        ]
    );
    // `when` comes first, so a host without the section has none of these files.
    assert_eq!(rendered_files(&scenario_dir, &templates, "n2").unwrap(), []);
}

#[test]
fn an_each_that_is_not_a_map_or_a_list_is_an_error_that_names_the_rule() {
    let (_root, scenario_dir, templates) =
        folders("name: each\nhosts:\n  - name: n1\n    count: 3\n");
    write(
        &templates.join("rules/files.yaml"),
        "files:\n  - id: counted\n    each: host.count\n    path: /c\n    template: item.j2\n",
    );
    write(&templates.join("item.j2"), "{{ extra.item }}\n");
    let error = rendered_files(&scenario_dir, &templates, "n1").unwrap_err();
    assert!(error.contains("counted:each"), "{error}");
}

/// Every file of `host` as the controller sends it.
fn rendered(
    scenario_dir: &Path,
    templates: &Path,
    host: &str,
) -> Vec<barbecue_core::api::RenderedFile> {
    let scenario = Scenario::load(scenario_dir, templates, None).unwrap();
    let renderer = barbecue_core::render::Renderer::new(templates, scenario_dir).unwrap();
    let counters = std::collections::BTreeMap::new();
    let world = barbecue_core::surface::World {
        rules: &scenario.rules,
        renderer: &renderer,
        library: &scenario.library,
        model: &scenario.model,
        converted_model: None,
        counters: &counters,
    };
    world.files(host).unwrap()
}

/// `owner` and `group` are templates, and `mode_expr` is an expression that gives the mode
/// as an octal text, `"0640"` or `"0o640"`. An empty owner or group leaves the file as
/// fakehost finds it, and so does a rule without them.
#[test]
fn a_file_rule_takes_owner_group_and_mode_from_the_model() {
    let (_root, scenario_dir, templates) = folders(
        r#"name: owned
hosts:
  - name: n1
    files:
      /etc/a: { content: "a\n", owner: prdadm, group: sapsys, mode: "0640" }
      /etc/b: { content: "b\n", mode: "0o600" }
      /etc/c: { content: "c\n" }
"#,
    );
    write(
        &templates.join("rules/files.yaml"),
        r#"files:
  - id: host-files
    when: host.files is defined
    each: host.files
    path: "{{ extra.key }}"
    template: content.j2
    owner: "{{ extra.item.owner | default('') }}"
    group: "{{ extra.item.group | default('') }}"
    mode_expr: "extra.item.mode | default('0644')"
  - id: plain
    path: /etc/plain
    template: content.j2
    when: "false"
"#,
    );
    write(&templates.join("content.j2"), "{{ extra.item.content }}");
    let files = rendered(&scenario_dir, &templates, "n1");
    let summary: Vec<_> = files
        .iter()
        .map(|f| {
            (
                f.path.as_str(),
                f.mode,
                f.owner.as_deref(),
                f.group.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("/etc/a", 0o640, Some("prdadm"), Some("sapsys")),
            ("/etc/b", 0o600, None, None),
            ("/etc/c", 0o644, None, None),
        ]
    );
}

/// A number is no mode: YAML reads `640` as six hundred forty and `0o640` as 416, so a
/// number would give a wrong mode without a word. Only octal texts with a leading `0` or `0o`
/// are modes, and anything else is an error that names the rule.
#[test]
fn a_mode_expr_that_is_not_an_octal_text_is_an_error_that_names_the_rule() {
    for expr in ["'rw-r--r--'", "640", "420", "'640'", "'0o9'", "'01777777'"] {
        let (_root, scenario_dir, templates) = folders("name: bad\nhosts:\n  - name: n1\n");
        write(
            &templates.join("rules/files.yaml"),
            &format!(
                "files:\n  - id: odd\n    path: /etc/odd\n    template: t.j2\n    mode_expr: \"{expr}\"\n"
            ),
        );
        write(&templates.join("t.j2"), "x\n");
        let scenario = Scenario::load(&scenario_dir, &templates, None).unwrap();
        let renderer = barbecue_core::render::Renderer::new(&templates, &scenario_dir).unwrap();
        let counters = std::collections::BTreeMap::new();
        let world = barbecue_core::surface::World {
            rules: &scenario.rules,
            renderer: &renderer,
            library: &scenario.library,
            model: &scenario.model,
            converted_model: None,
            counters: &counters,
        };
        let error = world.files("n1").unwrap_err().to_string();
        assert!(error.contains("odd:mode_expr"), "{expr}: {error}");
        assert!(
            error.contains("\"0640\""),
            "{expr}: the error shows the form: {error}"
        );
    }
}

// Baselines: model fragments in `templates/baselines/<name>.yaml` that a scenario lists.

#[test]
fn baselines_merge_under_the_scenario_in_list_order() {
    let (_root, scenario_dir, templates) = folders(
        r#"name: based
baselines: [first, second]
hosts:
  - name: n1
    os: { sysctl: { y: 9, z: 3 } }
    list: [3]
clusters:
  - name: c1
    nodes: [n1]
    corosync: { consensus: 7 }
"#,
    );
    write(
        &templates.join("baselines/first.yaml"),
        "host:\n  os: { sysctl: { x: 1, y: 1 } }\n  list: [1, 2]\n  packages: { sbd: { version: \"1.5\" } }\ncluster:\n  corosync: { token: 5000, join: 60 }\n",
    );
    write(
        &templates.join("baselines/second.yaml"),
        "host:\n  os: { sysctl: { y: 2 } }\ncluster:\n  corosync: { token: 30000 }\n",
    );
    let scenario = Scenario::load(&scenario_dir, &templates, None).unwrap();
    let host = &scenario.model["hosts"][0];
    // Maps merge deeply, a later baseline wins, and the scenario wins over all of them.
    assert_eq!(host["os"]["sysctl"], json!({"x": 1, "y": 9, "z": 3}));
    // A list replaces the list of a baseline.
    assert_eq!(host["list"], json!([3]));
    assert_eq!(host["packages"]["sbd"]["version"], "1.5");
    assert_eq!(
        scenario.model["clusters"][0]["corosync"],
        json!({"token": 30000, "join": 60, "consensus": 7})
    );
    // The list itself is not part of the model.
    assert!(scenario.model.get("baselines").is_none());
}

/// Text values are templates. A host fragment sees `host` (the host of the scenario) and
/// `model`, a cluster fragment `cluster` and `model`. A text that is one expression keeps the
/// type of its value.
#[test]
fn baseline_texts_are_templates_rendered_per_host_and_per_cluster() {
    let (_root, scenario_dir, templates) = folders(
        r#"name: templated
baselines: [sap]
hosts:
  - { name: n1, sap: { hana: { sid: PRD, instance: "00", landscape_id: x } } }
  - { name: n2, sap: { hana: { sid: QAS, instance: "10", landscape_id: y } } }
clusters:
  - { name: c1, nodes: [n1, n2] }
"#,
    );
    write(
        &templates.join("baselines/sap.yaml"),
        r#"host:
  os:
    users:
      "{{ host.sap.hana.sid | lower }}adm": { uid: 1001, home: "/home/{{ host.sap.hana.sid | lower }}adm" }
    hosts_in_model: "{{ model.hosts | length }}"
cluster:
  label: "{{ cluster.name }}-{{ cluster.nodes | length }}"
"#,
    );
    let scenario = Scenario::load(&scenario_dir, &templates, None).unwrap();
    let users = |i: usize| scenario.model["hosts"][i]["os"]["users"].clone();
    assert_eq!(
        users(0),
        json!({"prdadm": {"uid": 1001, "home": "/home/prdadm"}})
    );
    assert_eq!(
        users(1),
        json!({"qasadm": {"uid": 1001, "home": "/home/qasadm"}})
    );
    assert_eq!(scenario.model["hosts"][0]["os"]["hosts_in_model"], json!(2));
    assert_eq!(scenario.model["clusters"][0]["label"], "c1-2");
}

#[test]
fn an_unknown_baseline_fails_to_load_and_names_it() {
    let (_root, scenario_dir, templates) =
        folders("name: missing\nbaselines: [nowhere]\nhosts:\n  - name: n1\n");
    let error = format!(
        "{:#}",
        Scenario::load(&scenario_dir, &templates, None).unwrap_err()
    );
    assert!(error.contains("nowhere"), "{error}");
}

#[test]
fn a_baseline_that_fails_to_render_names_the_baseline_and_the_host() {
    let (_root, scenario_dir, templates) = folders(
        "name: broken\nbaselines: [sap]\nhosts:\n  - name: plain\nclusters:\n  - { name: c1, nodes: [plain] }\n",
    );
    write(
        &templates.join("baselines/sap.yaml"),
        "host:\n  user: \"{{ host.sap.hana.sid }}\"\n",
    );
    let error = format!(
        "{:#}",
        Scenario::load(&scenario_dir, &templates, None).unwrap_err()
    );
    assert!(error.contains("sap") && error.contains("plain"), "{error}");
}

#[test]
fn a_baseline_with_an_unknown_section_fails_to_load() {
    let (_root, scenario_dir, templates) =
        folders("name: odd\nbaselines: [odd]\nhosts:\n  - name: n1\n");
    write(&templates.join("baselines/odd.yaml"), "hosts:\n  x: 1\n");
    let error = format!(
        "{:#}",
        Scenario::load(&scenario_dir, &templates, None).unwrap_err()
    );
    assert!(error.contains("odd") && error.contains("hosts"), "{error}");
}

/// The baselines describe a cluster type and its provider: the host fragment goes to the
/// nodes of the clusters, so a host outside every cluster keeps its own values only.
#[test]
fn baseline_host_fragments_apply_to_the_nodes_of_the_clusters_only() {
    let (_root, scenario_dir, templates) = folders(
        r#"name: mixed
baselines: [sap]
hosts:
  - { name: n1, sap: { hana: { sid: PRD, instance: "00", landscape_id: x } } }
  - { name: app }
clusters:
  - { name: c1, nodes: [n1] }
"#,
    );
    write(
        &templates.join("baselines/sap.yaml"),
        "host:\n  user: \"{{ host.sap.hana.sid | lower }}adm\"\n",
    );
    let scenario = Scenario::load(&scenario_dir, &templates, None).unwrap();
    assert_eq!(scenario.model["hosts"][0]["user"], "prdadm");
    assert!(scenario.model["hosts"][1].get("user").is_none());
}

/// `per_sid` is a host fragment rendered once for each SAP system of the host, with `sid`.
/// The SIDs come from `sap.hana.sid`, `sap.instances[].sid` and `sap.systems[].sid`, each
/// once. The renders merge like maps, and their lists join, so a group can hold the
/// `<sid>adm` of every system. A host without a SAP system gets no `per_sid` fragment.
#[test]
fn per_sid_renders_once_for_each_sid_of_the_host_and_joins_the_lists() {
    let (_root, scenario_dir, templates) = folders(
        r#"name: sids
baselines: [sap]
hosts:
  - name: n1
    sap:
      hana: { sid: PRD, instance: "00", landscape_id: x }
      instances: [{ sid: PRD, number: "00" }]
      systems: [{ sid: QAS }, { sid: PRD }]
  - { name: mm }
clusters:
  - { name: c1, nodes: [n1, mm] }
"#,
    );
    write(
        &templates.join("baselines/sap.yaml"),
        r#"host:
  os:
    groups:
      sapsys: { gid: 79, users: [] }
per_sid:
  os:
    users:
      "{{ sid | lower }}adm": { uid: 1001 }
    groups:
      sapsys: { users: ["{{ sid | lower }}adm"] }
"#,
    );
    let scenario = Scenario::load(&scenario_dir, &templates, None).unwrap();
    let n1 = &scenario.model["hosts"][0]["os"];
    assert_eq!(
        n1["users"],
        json!({"prdadm": {"uid": 1001}, "qasadm": {"uid": 1001}})
    );
    assert_eq!(
        n1["groups"]["sapsys"],
        json!({"gid": 79, "users": ["prdadm", "qasadm"]})
    );
    let mm = &scenario.model["hosts"][1]["os"];
    assert_eq!(mm["groups"]["sapsys"], json!({"gid": 79, "users": []}));
    assert!(mm.get("users").is_none(), "{mm}");
}

/// A CIB tree of an imported cluster: one primitive per `(type, id)`, and the cluster
/// properties as nvpairs.
fn cib(primitives: &[(&str, &str)], properties: &[(&str, &str)]) -> serde_json::Value {
    let nvpairs: Vec<_> = properties
        .iter()
        .map(|(name, value)| json!({"tag": "nvpair", "attrs": {"name": name, "value": value}}))
        .collect();
    let resources: Vec<_> = primitives
        .iter()
        .map(|(kind, id)| json!({"tag": "primitive", "attrs": {"id": id, "type": kind}}))
        .collect();
    json!({"tag": "cib", "children": [{"tag": "configuration", "children": [
        {"tag": "crm_config", "children": [{"tag": "cluster_property_set", "children": nvpairs}]},
        {"tag": "resources", "children": [{"tag": "clone", "children": resources}]}
    ]}]})
}

/// One marker baseline per name: `host.picked` and `cluster.picked` list the names that
/// applied, in order.
fn marker_baselines(templates: &Path, names: &[&str]) {
    for name in names {
        write(
            &templates.join(format!("baselines/{name}.yaml")),
            &format!(
                "host:\n  marks: {{ {name}: true }}\n  kept: {name}\ncluster:\n  marks: {{ {name}: true }}\n"
            ),
        );
    }
}

fn marks(value: &serde_json::Value) -> Vec<String> {
    value
        .get("marks")
        .and_then(|m| m.as_object())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

/// A scenario without `baselines` (an imported one) gets, for each cluster with a CIB tree,
/// the baseline of its provider (the `cloud.provider` of its nodes, when a baseline of that
/// name exists) and the baseline of its type, read from the CIB like web 3.2.0 does. The
/// host fragments go to the nodes of that cluster only, and the scenario's values win.
#[test]
fn a_scenario_without_baselines_gets_the_baselines_of_each_imported_cluster() {
    let classic = cib(
        &[("SAPHanaTopology", "rsc_top"), ("SAPHana", "rsc_hana")],
        &[],
    );
    let angi = cib(
        &[
            ("SAPHanaTopology", "rsc_top"),
            ("SAPHanaController", "rsc_ctl"),
        ],
        &[("hana_hn9_glob_topology", "ScaleUp")],
    );
    let scale_out = cib(
        &[
            ("SAPHanaTopology", "rsc_top"),
            ("SAPHanaController", "rsc_ctl"),
        ],
        &[],
    );
    let ascs = cib(
        &[
            ("SAPInstance", "rsc_sap_NWD_ASCS00"),
            ("SAPInstance", "rsc_sap_NWD_ERS10"),
            ("Filesystem", "rsc_fs"),
        ],
        &[],
    );
    let drbd = cib(&[("drbd", "rsc_drbd")], &[]);
    let model = json!({
        "name": "imported",
        "hosts": [
            {"name": "h1", "cloud": {"provider": "azure"}, "kept": "scenario"},
            {"name": "h2", "cloud": {"provider": "azure"}},
            {"name": "a1", "cloud": {"provider": "vmware"}},
            {"name": "o1", "cloud": {"provider": "aws"}},
            {"name": "n1", "cloud": {"provider": "aws"}},
            {"name": "d1", "cloud": {"provider": "bare-metal"}},
            {"name": "app", "cloud": {"provider": "azure"}},
            {"name": "plain", "cloud": {"provider": "azure"}}
        ],
        "clusters": [
            {"name": "hana", "nodes": ["h1", "h2"], "cib": classic},
            {"name": "angi", "nodes": ["a1"], "cib": angi},
            {"name": "out", "nodes": ["o1"], "cib": scale_out},
            {"name": "nw", "nodes": ["n1"], "cib": ascs},
            {"name": "drbd", "nodes": ["d1"], "cib": drbd},
            {"name": "handmade", "nodes": ["plain"]}
        ]
    });
    let (_root, scenario_dir, templates) = folders(&serde_yaml_ng::to_string(&model).unwrap());
    marker_baselines(
        &templates,
        &[
            "azure",
            "vmware",
            "aws",
            "hana-scale-up",
            "hana-scale-up-angi",
            "hana-scale-out",
            "hana-scale-out-angi",
            "ascs-ers",
        ],
    );
    let scenario = Scenario::load(&scenario_dir, &templates, None).unwrap();
    let host = |name: &str| {
        scenario.model["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["name"] == name)
            .unwrap()
            .clone()
    };
    let cluster = |name: &str| {
        scenario.model["clusters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(marks(&host("h1")), ["azure", "hana-scale-up"]);
    assert_eq!(marks(&cluster("hana")), ["azure", "hana-scale-up"]);
    assert_eq!(marks(&host("a1")), ["hana-scale-up-angi", "vmware"]);
    assert_eq!(marks(&host("o1")), ["aws", "hana-scale-out"]);
    assert_eq!(marks(&host("n1")), ["ascs-ers", "aws"]);
    assert_eq!(marks(&cluster("nw")), ["ascs-ers", "aws"]);
    // No baseline for bare metal, and a cluster that is not a SAP type gets its provider only.
    assert!(marks(&host("d1")).is_empty());
    assert!(marks(&cluster("drbd")).is_empty());
    // A host outside every cluster and a cluster without a CIB tree get nothing.
    assert!(marks(&host("app")).is_empty());
    assert!(marks(&host("plain")).is_empty());
    assert!(marks(&cluster("handmade")).is_empty());
    // The scenario wins over the baselines, a later baseline over an earlier one.
    assert_eq!(host("h1")["kept"], "scenario");
    assert_eq!(host("h2")["kept"], "hana-scale-up");
    assert_eq!(host("n1")["kept"], "ascs-ers");
}

/// The list of a scenario is all it gets: no detection on top.
#[test]
fn a_scenario_that_lists_baselines_gets_no_detected_ones() {
    let model = json!({
        "name": "listed",
        "baselines": ["aws"],
        "hosts": [{"name": "h1", "cloud": {"provider": "azure"}}],
        "clusters": [{"name": "hana", "nodes": ["h1"], "cib": cib(&[("SAPHanaTopology", "t"), ("SAPHana", "h")], &[])}]
    });
    let (_root, scenario_dir, templates) = folders(&serde_yaml_ng::to_string(&model).unwrap());
    marker_baselines(&templates, &["azure", "aws", "hana-scale-up"]);
    let scenario = Scenario::load(&scenario_dir, &templates, None).unwrap();
    assert_eq!(marks(&scenario.model["hosts"][0]), ["aws"]);
}

/// A SOAP rule answers with its template, or with a SOAP fault whose text is the `fault`
/// template: one of the two, never both and never none.
#[test]
fn a_soap_rule_has_a_template_or_a_fault() {
    for (soap, ok) in [
        ("template: soap/x.j2", true),
        ("fault: \"no HA interface\"", true),
        ("template: soap/x.j2\n    fault: \"both\"", false),
        ("when: \"true\"", false),
    ] {
        let (_root, scenario_dir, templates) = folders("name: soap\nhosts: []\n");
        write(
            &templates.join("rules/soap.yaml"),
            &format!("soap:\n  - id: s1\n    operation: HACheckConfig\n    {soap}\n"),
        );
        let loaded = Scenario::load(&scenario_dir, &templates, None);
        assert_eq!(loaded.is_ok(), ok, "{soap}: {:?}", loaded.err());
        if let Err(error) = loaded {
            assert!(format!("{error:#}").contains("s1"), "{error:#}");
        }
    }
}

/// `with_baselines` gives the model that `Scenario::load` holds for the same scenario: the
/// photofinish import computes its actions on it, so they apply to a loaded model exactly.
#[test]
fn with_baselines_gives_the_model_of_a_load() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let templates = root.join("templates");
    let dir = root.join("scenarios/photofinish/hana-scale-up-angi");
    let loaded = barbecue_core::model::Scenario::load(&dir, &templates, None).unwrap();
    let text = std::fs::read_to_string(dir.join("scenario.yaml")).unwrap();
    let raw: serde_json::Value = serde_yaml_ng::from_str(&text).unwrap();
    assert_ne!(
        raw["hosts"], loaded.model["hosts"],
        "the landscape gets no baseline"
    );
    let baselined = barbecue_core::scenario::with_baselines(&raw, &templates).unwrap();
    assert_eq!(baselined["hosts"], loaded.model["hosts"]);
    assert_eq!(baselined["clusters"], loaded.model["clusters"]);
}
