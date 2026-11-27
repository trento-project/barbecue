// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use barbecue_core::render::{RenderContext, Renderer};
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
