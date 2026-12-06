// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use barbecue_core::render::{ConvertedModel, RenderContext, Renderer};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

fn fixtures() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn context<'a>(
    model: &'a serde_json::Value,
    host: &'a serde_json::Value,
    args: &'a [String],
    counters: &'a BTreeMap<String, u64>,
) -> RenderContext<'a> {
    RenderContext {
        model,
        converted_model: None,
        host,
        args,
        counters,
        extra: json!({"note": "n"}),
    }
}

#[test]
fn render_library_template() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = json!({"cluster": {"name": "hana"}});
    let host = json!({"name": "node01"});
    let args = vec!["a".to_string(), "b".to_string()];
    let counters = BTreeMap::from([("calls".to_string(), 3)]);
    let out = renderer
        .render("hello.j2", &context(&model, &host, &args, &counters))
        .unwrap();
    assert_eq!(
        out.trim(),
        "library node01 hana a,b 3 n 900150983cd24fb0d6963f7d28e17f72 YWJj 616263"
    );
}

#[test]
fn render_scenario_override_wins() {
    let renderer =
        Renderer::new(&fixtures().join("templates"), &fixtures().join("scenario")).unwrap();
    let model = json!({});
    let host = json!({"name": "node01"});
    let counters = BTreeMap::new();
    let ctx = context(&model, &host, &[], &counters);
    assert_eq!(
        renderer.render("hello.j2", &ctx).unwrap().trim(),
        "scenario node01"
    );
}

#[test]
fn render_missing_key_names_the_template() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = json!({});
    let host = json!({});
    let counters = BTreeMap::new();
    let err = renderer
        .render("shared.j2", &context(&model, &host, &[], &counters))
        .unwrap_err();
    assert!(format!("{err:#}").contains("shared.j2"), "{err:#}");
}

#[test]
fn render_unknown_template_fails() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = json!({});
    let host = json!({});
    let counters = BTreeMap::new();
    assert!(
        renderer
            .render("nope.j2", &context(&model, &host, &[], &counters))
            .is_err()
    );
}

#[test]
fn renderer_ignores_non_template_files() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ok.j2"), "hi {{ host.name }}").unwrap();
    std::fs::write(dir.path().join(".DS_Store"), [0xff, 0xfe, 0x00, 0x80]).unwrap();
    std::fs::write(dir.path().join("README.md"), "{{ unclosed").unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join(".git/notes.j2"), "{{ unclosed").unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub/nested.j2"), "nested").unwrap();

    let renderer = Renderer::new(dir.path(), Path::new("/nonexistent")).unwrap();
    let model = json!({});
    let host = json!({"name": "node01"});
    let counters = BTreeMap::new();
    let ctx = context(&model, &host, &[], &counters);
    assert_eq!(renderer.render("ok.j2", &ctx).unwrap(), "hi node01");
    assert_eq!(renderer.render("sub/nested.j2", &ctx).unwrap(), "nested");
    assert!(renderer.render("README.md", &ctx).is_err());
    assert!(renderer.render(".git/notes.j2", &ctx).is_err());
}

#[test]
fn render_str_renders_an_inline_template() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = json!({"cluster": {"name": "hana"}});
    let host = json!({"name": "node01"});
    let counters = BTreeMap::new();
    let out = renderer
        .render_str(
            "/etc/{{ model.cluster.name }}/{{ host.name }}.conf",
            &context(&model, &host, &[], &counters),
        )
        .unwrap();
    assert_eq!(out, "/etc/hana/node01.conf");
}

#[test]
fn render_str_is_strict_about_missing_keys() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = json!({});
    let host = json!({"name": "node01"});
    let counters = BTreeMap::new();
    let err = renderer
        .render_str("{{ model.nope }}", &context(&model, &host, &[], &counters))
        .unwrap_err();
    assert!(format!("{err:#}").contains("undefined"), "{err:#}");
}

#[test]
fn eval_when_evaluates_expressions() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = json!({"cluster": {"maintenance": true, "dc": "node01"}});
    let host = json!({"name": "node01"});
    let counters = BTreeMap::new();
    let ctx = context(&model, &host, &[], &counters);
    assert!(
        renderer
            .eval_when("model.cluster.maintenance", &ctx)
            .unwrap()
    );
    assert!(
        renderer
            .eval_when("model.cluster.dc == host.name", &ctx)
            .unwrap()
    );
    assert!(
        !renderer
            .eval_when("not model.cluster.maintenance", &ctx)
            .unwrap()
    );
    assert!(renderer.eval_when("model.nope", &ctx).is_err());
}

#[test]
fn booleans_go_out_as_json() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = json!({"on": true, "list": ["a", 1]});
    let host = json!({});
    let counters = BTreeMap::new();
    let ctx = context(&model, &host, &[], &counters);
    let out = renderer.render_str("{{ model | tojson }}", &ctx).unwrap();
    assert_eq!(out, r#"{"list": ["a", 1], "on": true}"#);
}

#[test]
fn blocks_leave_no_blank_lines_and_the_last_newline_stays() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = json!({"items": ["a", "b"]});
    let host = json!({});
    let counters = BTreeMap::new();
    let ctx = context(&model, &host, &[], &counters);
    let out = renderer
        .render_str("{% for i in model.items %}\n  {% if true %}\n{{ i }}\n  {% endif %}\n{% endfor %}\nend\n", &ctx)
        .unwrap();
    assert_eq!(out, "a\nb\nend\n");
}

fn selector_model() -> serde_json::Value {
    json!({
        "hosts": [
            {"name": "node01", "ip": "10.0.0.1"},
            {"name": "node02", "ip": "10.0.0.2"},
        ],
        "cib": {"tag": "cib", "attrs": {"epoch": "3"}, "children": [
            {"tag": "configuration", "attrs": {}, "children": [
                {"tag": "crm_config", "attrs": {}, "children": [
                    {"tag": "cluster_property_set", "attrs": {"id": "cib-bootstrap-options"}, "children": [
                        {"tag": "nvpair", "attrs": {"name": "maintenance-mode", "value": "true"}, "children": []},
                    ]},
                ]},
            ]},
        ]},
    })
}

#[test]
fn at_reads_a_path_in_a_template() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = selector_model();
    let host = json!({"name": "node02"});
    let counters = BTreeMap::new();
    let ctx = context(&model, &host, &[], &counters);
    let out = renderer
        .render_str(
            concat!(
                "{{ at(model, 'hosts[name=' ~ host.name ~ '].ip') }} ",
                "{{ at(model.cib, 'configuration.crm_config.cluster_property_set[id=cib-bootstrap-options].nvpair[name=maintenance-mode].@value') }} ",
                "{% if at(model, 'hosts[name=node09].ip') is none %}missing{% endif %} ",
                "{{ at(model, 'cib.@epoch') | int + 1 }}"
            ),
            &ctx,
        )
        .unwrap();
    assert_eq!(out, "10.0.0.2 true missing 4");
}

#[test]
fn at_with_a_bad_path_is_a_template_error() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = selector_model();
    let host = json!({});
    let counters = BTreeMap::new();
    let ctx = context(&model, &host, &[], &counters);
    assert!(
        renderer
            .render_str("{{ at(model, 'hosts[name=') }}", &ctx)
            .is_err()
    );
}

#[test]
fn the_xml_filter_writes_a_tree_without_escaping_it_twice() {
    let dir = tempfile::tempdir().unwrap();
    // A `.xml.j2` name turns on HTML auto-escaping in minijinja.
    std::fs::write(dir.path().join("cib.xml.j2"), "{{ model.cib | xml }}\n").unwrap();
    let renderer = Renderer::new(dir.path(), Path::new("/nonexistent")).unwrap();
    let model = json!({"cib": {"tag": "cib", "attrs": {"a": "x&y"}, "children": [
        {"tag": "status", "attrs": {}, "children": [], "text": "1 < 2"},
    ]}});
    let host = json!({});
    let counters = BTreeMap::new();
    let out = renderer
        .render("cib.xml.j2", &context(&model, &host, &[], &counters))
        .unwrap();
    assert_eq!(
        out,
        "<cib a=\"x&amp;y\">\n  <status>1 &lt; 2</status>\n</cib>\n"
    );
}

#[test]
fn at_with_an_undefined_value_is_a_template_error() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = selector_model();
    let host = json!({});
    let counters = BTreeMap::new();
    let ctx = context(&model, &host, &[], &counters);
    // A typo before the path must not read as "nothing there".
    let error = renderer
        .render_str("{{ at(model.cbi, 'configuration') }}", &ctx)
        .unwrap_err();
    assert!(format!("{error:#}").contains("undefined"), "{error:#}");
    // `none` itself still answers `none`.
    let out = renderer
        .render_str("{{ at(none, 'a') is none }}", &ctx)
        .unwrap();
    assert_eq!(out.to_lowercase(), "true");
}

#[test]
fn at_with_a_star_returns_a_list_and_reads_quoted_keys() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = json!({
        "hosts": [{"name": "a"}, {"name": "b"}],
        "units": {"sbd.service": {"state": "active"}},
        "none_here": [],
    });
    let host = json!({});
    let counters = BTreeMap::new();
    let ctx = context(&model, &host, &[], &counters);
    let out = renderer
        .render_str(
            concat!(
                "{{ at(model, 'hosts[*].name') | join(',') }} ",
                "{{ at(model, 'units[\"sbd.service\"].state') }} ",
                "{{ at(model, 'none_here[*]') | length }}"
            ),
            &ctx,
        )
        .unwrap();
    assert_eq!(out, "a,b active 0");
}

#[test]
fn the_cluster_variable_is_the_cluster_of_the_host() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = json!({"clusters": [
        {"name": "first", "nodes": ["node01"]},
        {"name": "second", "nodes": ["node02", "node03"]},
    ]});
    let counters = BTreeMap::new();
    let render = |host: serde_json::Value| {
        renderer
            .render_str(
                "{{ cluster.name if cluster is not none else 'no cluster' }}",
                &context(&model, &host, &[], &counters),
            )
            .unwrap()
    };
    assert_eq!(render(json!({"name": "node03"})), "second");
    assert_eq!(render(json!({"name": "node01"})), "first");
    assert_eq!(render(json!({"name": "lonely"})), "no cluster");
}

/// `sha512_crypt(salt)` is crypt(3) SHA-512 with the default 5000 rounds. The vectors are
/// from the SHA-crypt specification, and `openssl passwd -6 -salt <salt>` gives the same.
#[test]
fn the_sha512_crypt_filter_matches_crypt3() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let model = json!({});
    let host = json!({});
    let counters = BTreeMap::new();
    let ctx = context(&model, &host, &[], &counters);
    for (source, expected) in [
        (
            r#"{{ "Hello world!" | sha512_crypt("saltstring") }}"#,
            "$6$saltstring$svn8UoSVapNtMuq1ukKS4tPQd8iKwSMHWjl/O817G3uBnIFNjnQJuesI68u4OTLiBFdcbYEdFCoEOfaS35inz1",
        ),
        // A salt longer than 16 characters is cut to 16.
        (
            r#"{{ "This is just a test" | sha512_crypt("toolongsaltstring") }}"#,
            "$6$toolongsaltstrin$lQ8jolhgVRVhY4b5pZKaysCLi0QBxGoNeKQzQ3glMhwllF7oGDZxUhx1yxdYcz/e1JSbq3y6JMxxl8audkUEm0",
        ),
    ] {
        assert_eq!(renderer.render_str(source, &ctx).unwrap(), expected);
    }
    let bad = renderer.render_str(r#"{{ "x" | sha512_crypt("no$salt") }}"#, &ctx);
    assert!(bad.is_err(), "a salt with `$` cannot be read back");
}

/// `cib_primitives(cib, type)` lists the primitives of a CIB tree of the model with that
/// type, wherever they sit (group, clone), each with its `id`, `type` and the nvpairs of its
/// `instance_attributes` as `params`.
#[test]
fn cib_primitives_lists_the_primitives_of_a_type_with_their_parameters() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let nv = |name: &str, value: &str| json!({"tag": "nvpair", "attrs": {"id": format!("x-{name}"), "name": name, "value": value}});
    let primitive = |id: &str, kind: &str, params: Vec<serde_json::Value>| {
        json!({"tag": "primitive", "attrs": {"id": id, "class": "ocf", "type": kind}, "children": [
            {"tag": "instance_attributes", "attrs": {"id": format!("{id}-ia")}, "children": params},
            {"tag": "meta_attributes", "children": [nv("resource-stickiness", "5000")]}
        ]})
    };
    let cib = json!({"tag": "cib", "children": [{"tag": "configuration", "children": [{"tag": "resources", "children": [
        {"tag": "group", "attrs": {"id": "grp_ASCS"}, "children": [
            primitive("rsc_fs", "Filesystem", vec![nv("directory", "/usr/sap/NWD/ASCS00")]),
            primitive("rsc_sap_NWD_ASCS00", "SAPInstance", vec![nv("InstanceName", "NWD_ASCS00_sapnwdas"), nv("START_PROFILE", "/sapmnt/NWD/profile/NWD_ASCS00_sapnwdas")])
        ]},
        primitive("rsc_sap_NWD_ERS10", "SAPInstance", vec![nv("InstanceName", "NWD_ERS10_sapnwder")])
    ]}]}]});
    let model = json!({});
    let host = json!({"cib": cib});
    let counters = BTreeMap::new();
    let ctx = context(&model, &host, &[], &counters);
    let out = renderer
        .render_str(
            r#"{{ cib_primitives(host.cib, "SAPInstance") | tojson }}"#,
            &ctx,
        )
        .unwrap();
    let list: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        list,
        json!([
            {"id": "rsc_sap_NWD_ASCS00", "type": "SAPInstance", "params": {"InstanceName": "NWD_ASCS00_sapnwdas", "START_PROFILE": "/sapmnt/NWD/profile/NWD_ASCS00_sapnwdas"}},
            {"id": "rsc_sap_NWD_ERS10", "type": "SAPInstance", "params": {"InstanceName": "NWD_ERS10_sapnwder"}}
        ])
    );
    let none = renderer
        .render_str(
            r#"{{ cib_primitives(host.cib, "SAPHana") | length }}"#,
            &ctx,
        )
        .unwrap();
    assert_eq!(none, "0");
}

/// A render with a converted model does not convert the model again. Here the model changes
/// after the conversion, at the same address, so the render shows the model as it was
/// converted. The controller makes a new converted model at each change of the model.
#[test]
fn a_render_reuses_the_converted_model() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let mut model = json!({"flag": "converted"});
    let converted = ConvertedModel::new(&model);
    model["flag"] = json!("changed");
    let host = json!({"name": "node01"});
    let counters = BTreeMap::new();
    let ctx = RenderContext {
        converted_model: Some(&converted),
        ..context(&model, &host, &[], &counters)
    };
    assert_eq!(
        renderer.render_str("{{ model.flag }}", &ctx).unwrap(),
        "converted"
    );
}

/// A converted model belongs to the model that it came from. A render of another model, such
/// as the copy that an effect changes, converts that model.
#[test]
fn a_converted_model_is_not_used_for_another_model() {
    let renderer = Renderer::new(&fixtures().join("templates"), Path::new("/nonexistent")).unwrap();
    let first = json!({"flag": "first"});
    let other = json!({"flag": "other"});
    let converted = ConvertedModel::new(&first);
    let host = json!({"name": "node01"});
    let counters = BTreeMap::new();
    let ctx = RenderContext {
        converted_model: Some(&converted),
        ..context(&other, &host, &[], &counters)
    };
    assert_eq!(
        renderer.render_str("{{ model.flag }}", &ctx).unwrap(),
        "other"
    );
}
