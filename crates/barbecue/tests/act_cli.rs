// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue act <name> --param k=v --catalog <file or folder>` and `barbecue set <path>
//! <json>`: the action is expanded on this machine from the catalog and the built-in
//! library, sent as patches, and the command waits for web like `act`. A catalog error
//! refuses before any change.

mod common_fleet;

use common_fleet::{Stack, host, json_of, text};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::time::Duration;

const CATALOG: &str = r#"
saptune-state:
  - set: { path: "hosts[name={{ params.host }}].saptune.solution", value: "{{ params.solution }}" }
typed:
  - set:
      path: "hosts[name=a].typed"
      value: { instance: "{{ params.instance }}", on: "{{ params.on }}", count: "{{ params.count }}" }
later:
  - set: { path: "hosts[name={{ params.host }}].saptune.status.tuning", value: now }
  - set: { path: "hosts[name={{ params.host }}].saptune.status.tuning", value: later }
    after: { seconds: 3600 }
broken:
  - set: { path: "hosts[name=a].saptune.status.tuning", value: half-applied }
  - remove: { path: "hosts[name=a].saptune.status.nothing" }
"#;

/// The keys of a JSON object.
fn keys(value: &Value) -> BTreeSet<String> {
    value.as_object().unwrap().keys().cloned().collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_catalog_action_with_params_patches_the_model() {
    let stack = Stack::start(true).await;
    stack.web_shows("a", "passing").await;
    stack.write("catalog.yaml", CATALOG);
    let (output, _) = stack
        .barbecue(&[
            "act",
            "--discovery-period=0s",
            "saptune-state",
            "--catalog",
            "catalog.yaml",
            "--param",
            "host=a",
            "--param",
            "solution=HANA",
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.model().await;
    assert_eq!(host(&model, "a")["saptune"]["solution"], "HANA");
    assert!(host(&model, "b")["saptune"].get("solution").is_none());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with("Applied saptune-state to land: generation "),
        "{}",
        text(&output)
    );
}

/// `instance=00` stays the text "00", `on=false` is the boolean false, `count=3` is the
/// integer 3.
#[tokio::test(flavor = "multi_thread")]
async fn params_keep_their_types() {
    let stack = Stack::start(false).await;
    stack.write("catalog.yaml", CATALOG);
    let (output, _) = stack
        .barbecue(&[
            "act",
            "--no-wait",
            "typed",
            "--catalog",
            "catalog.yaml",
            "--param",
            "instance=00",
            "--param",
            "on=false",
            "--param",
            "count=3",
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.model().await;
    assert_eq!(
        host(&model, "a")["typed"],
        json!({ "instance": "00", "on": false, "count": 3 })
    );
}

/// web's hosts catalog names its parameters `from` and `to`, which are words of Jinja.
#[tokio::test(flavor = "multi_thread")]
async fn params_named_from_and_to_render() {
    let stack = Stack::start(false).await;
    stack.write(
        "catalog.yaml",
        r#"
move:
  - set: { path: "hosts[name={{ params.from }}].moved_to", value: "{{ params.to }}" }
"#,
    );
    let (output, _) = stack
        .barbecue(&[
            "act",
            "--no-wait",
            "move",
            "--catalog",
            "catalog.yaml",
            "--param",
            "from=a",
            "--param",
            "to=b",
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(host(&stack.model().await, "a")["moved_to"], "b");
}

/// Without a catalog, `--param` takes the action from barbecue's built-in library: the
/// templates that the stack recorded, else the copy built into barbecue.
#[tokio::test(flavor = "multi_thread")]
async fn a_built_in_library_action_runs_with_params() {
    let stack = Stack::start(false).await;
    let (output, _) = stack
        .barbecue(&[
            "act",
            "--no-wait",
            "saptune-solution",
            "--param",
            "host=a",
            "--param",
            "solution=HANA",
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(
        host(&stack.model().await, "a")["saptune"]["solution"],
        "HANA"
    );

    // A recorded template folder replaces the built-in copy.
    let folder = stack
        .write(
            "templates/actions/library/own.yaml",
            "folder-only:\n  - set: { path: \"hosts[name={{ params.host }}].own\", value: 1 }\n",
        )
        .parent()
        .unwrap()
        .join("../..");
    stack.record_templates(Some(&folder));
    let (output, _) = stack
        .barbecue(&["act", "--no-wait", "folder-only", "--param", "host=b"])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(host(&stack.model().await, "b")["own"], 1);
    let (output, _) = stack
        .barbecue(&[
            "act",
            "--no-wait",
            "saptune-solution",
            "--param",
            "host=a",
            "--param",
            "solution=S4",
        ])
        .await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
}

/// `--catalog <folder>` reads every `*.yaml` file directly in the folder, and nothing else. A
/// folder without one is an empty catalog.
#[tokio::test(flavor = "multi_thread")]
async fn a_catalog_folder_skips_non_yaml_and_may_be_empty() {
    let stack = Stack::start(false).await;
    stack.write("actions/hosts.yaml", CATALOG);
    stack.write("actions/README.md", "# not: [yaml\n");
    stack.write("actions/notes.txt", "saptune-state: 1\n");
    stack.write("actions/.draft.yaml", "broken: [\n");
    stack.write("actions/old/hosts.yaml", "broken: [\n");
    let (output, _) = stack
        .barbecue(&[
            "act",
            "--no-wait",
            "saptune-state",
            "--catalog",
            "actions",
            "--param",
            "host=b",
            "--param",
            "solution=HANA",
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(
        host(&stack.model().await, "b")["saptune"]["solution"],
        "HANA"
    );

    stack.write("empty/README.md", "no actions here\n");
    let (output, _) = stack
        .barbecue(&[
            "act",
            "--no-wait",
            "saptune-solution",
            "--catalog",
            "empty",
            "--param",
            "host=a",
            "--param",
            "solution=S4",
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(host(&stack.model().await, "a")["saptune"]["solution"], "S4");
}

/// A name in two files of a catalog folder, or in the catalog and the built-in library, is
/// refused: exit 1, nothing changes, and the message names both places.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_in_two_catalogs_is_refused() {
    let stack = Stack::start(false).await;
    stack.write("actions/one.yaml", CATALOG);
    stack.write(
        "actions/two.yaml",
        "saptune-state:\n  - set: { path: \"hosts[name=a].x\", value: 1 }\n",
    );
    stack.write(
        "library-clash.yaml",
        "saptune-solution:\n  - set: { path: \"hosts[name=a].x\", value: 1 }\n",
    );
    let before = stack.state().await;
    let (output, _) = stack
        .barbecue(&[
            "act",
            "saptune-state",
            "--catalog",
            "actions",
            "--param",
            "host=a",
            "--param",
            "solution=HANA",
        ])
        .await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let message = text(&output);
    assert!(
        message.contains("saptune-state")
            && message.contains("one.yaml")
            && message.contains("two.yaml"),
        "{message}"
    );

    let (output, _) = stack
        .barbecue(&[
            "act",
            "saptune-solution",
            "--catalog",
            "library-clash.yaml",
            "--param",
            "host=a",
            "--param",
            "solution=HANA",
        ])
        .await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let message = text(&output);
    assert!(
        message.contains("saptune-solution")
            && message.contains("library-clash.yaml")
            && message.contains("saptune.yaml"),
        "{message}"
    );
    let after = stack.state().await;
    assert_eq!(after["generation"], before["generation"]);
    assert_eq!(after["model"], before["model"]);
}

/// Every catalog error exits 1 and applies nothing, not even the patches before the one
/// that fails.
#[tokio::test(flavor = "multi_thread")]
async fn catalog_errors_refuse_before_any_change() {
    let stack = Stack::start(false).await;
    stack.write("catalog.yaml", CATALOG);
    let catalog = ["--catalog", "catalog.yaml"];
    let cases: [(&[&str], &str); 7] = [
        (
            &["act", "no-such-action"],
            "no action named \"no-such-action\"",
        ),
        (&["act", "saptune-state", "--param", "host=a"], "solution"),
        (
            &[
                "act",
                "saptune-state",
                "--param",
                "host=a",
                "--param",
                "solution=HANA",
                "--param",
                "extra=1",
            ],
            "extra",
        ),
        (
            &["act", "later", "--param", "host=a"],
            "deferred patches need the scenario's actions.yaml",
        ),
        (&["act", "broken"], "nothing"),
        (&["act", "saptune-state", "--param", "host"], "--param host"),
        (
            &["act", "saptune-state", "--catalog", "nowhere.yaml"],
            "nowhere.yaml",
        ),
    ];
    for (args, named) in cases {
        let before = stack.state().await;
        let mut line = args.to_vec();
        if !line.contains(&"--catalog") {
            line.extend(catalog);
        }
        let (output, _) = stack.barbecue(&line).await;
        assert_eq!(output.status.code(), Some(1), "{line:?}: {}", text(&output));
        assert!(text(&output).contains(named), "{line:?}: {}", text(&output));
        let after = stack.state().await;
        assert_eq!(after["generation"], before["generation"], "{line:?}");
        assert_eq!(after["model"], before["model"], "{line:?}");
        assert_eq!(after["pending"], json!([]), "{line:?}");
    }
}

/// The same action with the same parameters twice leaves the model of once.
#[tokio::test(flavor = "multi_thread")]
async fn act_twice_is_act_once() {
    let stack = Stack::start(false).await;
    stack.write("catalog.yaml", CATALOG);
    let line = [
        "act",
        "--no-wait",
        "saptune-state",
        "--catalog",
        "catalog.yaml",
        "--param",
        "host=a",
        "--param",
        "solution=HANA",
    ];
    let (output, _) = stack.barbecue(&line).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let once = stack.model().await;
    let (output, _) = stack.barbecue(&line).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(stack.model().await, once);
}

/// `set` stores the JSON value as it is: no template rendering.
#[tokio::test(flavor = "multi_thread")]
async fn set_writes_a_literal_value() {
    let stack = Stack::start(false).await;
    let (output, _) = stack
        .barbecue(&["set", "--no-wait", "hosts[name=a].note", r#""{{ x }}""#])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let (output, _) = stack
        .barbecue(&[
            "set",
            "--no-wait",
            "hosts[name=b].saptune.status",
            r#"{"tuning": "not-tuned", "count": 3}"#,
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    // A value that starts with a hyphen is the value, not an option.
    let (output, _) = stack
        .barbecue(&["set", "--no-wait", "hosts[name=a].delta", "-3"])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model = stack.model().await;
    assert_eq!(host(&model, "a")["note"], "{{ x }}");
    assert_eq!(host(&model, "a")["delta"], -3);
    assert_eq!(
        host(&model, "b")["saptune"]["status"],
        json!({ "tuning": "not-tuned", "count": 3 })
    );
}

/// A value that is not JSON, and a patch that the controller refuses, exit 1 and change
/// nothing.
#[tokio::test(flavor = "multi_thread")]
async fn set_refuses_invalid_json() {
    let stack = Stack::start(false).await;
    let before = stack.state().await;
    let (output, _) = stack
        .barbecue(&["set", "hosts[name=a].note", "not json"])
        .await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(text(&output).contains("JSON"), "{}", text(&output));
    let (output, _) = stack.barbecue(&["set", "hosts[name=a", "1"]).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let after = stack.state().await;
    assert_eq!(after["generation"], before["generation"]);
    assert_eq!(after["model"], before["model"]);
}

/// The JSON of `act` and `set`: `waited_s` is the time it waited for web, null without a
/// wait.
#[tokio::test(flavor = "multi_thread")]
async fn act_and_set_print_the_json_shape() {
    let stack = Stack::start(true).await;
    stack
        .web_shows_after(Duration::from_millis(500), "a", "passing")
        .await;
    stack.write("catalog.yaml", CATALOG);
    let act = [
        "act",
        "--json",
        "--discovery-period=0s",
        "saptune-state",
        "--catalog",
        "catalog.yaml",
        "--param",
        "host=a",
        "--param",
        "solution=HANA",
    ];
    let (output, _) = stack.barbecue(&act).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let json = json_of(&output);
    let want: BTreeSet<String> = ["action", "scenario", "generation", "pending", "waited_s"]
        .iter()
        .map(|k| k.to_string())
        .collect();
    assert_eq!(keys(&json), want, "{json}");
    assert_eq!(json["action"], "saptune-state");
    assert_eq!(json["scenario"], "land");
    assert_eq!(json["generation"], stack.state().await["generation"]);
    assert_eq!(json["pending"], 0);
    // The hosts apply the change, then one discovery period (0 s here) and 2 s.
    assert!(json["waited_s"].as_f64().unwrap() >= 2.0, "{json}");

    let (output, _) = stack
        .barbecue(&[
            "set",
            "--json",
            "--discovery-period=0s",
            "hosts[name=a].saptune.solution",
            r#""S4""#,
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let json = json_of(&output);
    let want: BTreeSet<String> = ["path", "generation", "waited_s"]
        .iter()
        .map(|k| k.to_string())
        .collect();
    assert_eq!(keys(&json), want, "{json}");
    assert_eq!(json["path"], "hosts[name=a].saptune.solution");
    assert_eq!(json["generation"], stack.state().await["generation"]);
    assert!(json["waited_s"].as_f64().unwrap() >= 2.0, "{json}");

    // Without a wait: null.
    let (output, _) = stack
        .barbecue(&["act", "--json", "--no-wait", "retune-a"])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(
        json_of(&output)["waited_s"],
        Value::Null,
        "{}",
        text(&output)
    );
    let (output, _) = stack
        .barbecue(&["set", "--json", "--no-wait", "hosts[name=a].note", "1"])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_eq!(
        json_of(&output)["waited_s"],
        Value::Null,
        "{}",
        text(&output)
    );
}

/// Web stops answering its host list. Its client gives up after 30 s, but `act` and `set` end
/// at the bound plus a 5 s grace, with their own message.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_that_does_not_answer_ends_act_and_set_soon_after_the_bound() {
    let stack = Stack::start(true).await;
    stack.write("catalog.yaml", CATALOG);
    stack.hangs.store(true, std::sync::atomic::Ordering::SeqCst);
    let lines: [&[&str]; 2] = [
        &[
            "act",
            "--wait=2s",
            "--discovery-period=0s",
            "saptune-state",
            "--catalog",
            "catalog.yaml",
            "--param",
            "host=a",
            "--param",
            "solution=HANA",
        ],
        &[
            "set",
            "--wait=2s",
            "--discovery-period=0s",
            "hosts[name=a].saptune.solution",
            r#""S4""#,
        ],
    ];
    for line in lines {
        let (output, took) = stack.barbecue(line).await;
        assert_eq!(output.status.code(), Some(2), "{line:?}: {}", text(&output));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("after 2s") && stderr.contains("did not answer"),
            "{line:?}: {stderr}"
        );
        assert!(took < Duration::from_secs(15), "{line:?}: {took:?}");
    }
}

/// A `--wait` value that does not parse is refused before any change.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_wait_value_is_refused() {
    let stack = Stack::start(false).await;
    stack.write("catalog.yaml", CATALOG);
    let before = stack.state().await;
    let lines: [&[&str]; 4] = [
        &["act", "--wait=soon", "retune-a"],
        &[
            "act",
            "--wait=soon",
            "saptune-state",
            "--catalog",
            "catalog.yaml",
            "--param",
            "host=a",
            "--param",
            "solution=HANA",
        ],
        &["set", "--wait=soon", "hosts[name=a].note", "1"],
        &["agent", "stop", "--wait=soon", "a"],
    ];
    for line in lines {
        let (output, _) = stack.barbecue(line).await;
        assert_eq!(output.status.code(), Some(1), "{line:?}: {}", text(&output));
        assert!(
            text(&output).contains("--wait"),
            "{line:?}: {}",
            text(&output)
        );
    }
    let after = stack.state().await;
    assert_eq!(after["generation"], before["generation"]);
}
