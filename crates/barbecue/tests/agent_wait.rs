// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue agent stop|start` wait for web by default: a stop until web no longer shows a
//! passing heartbeat of the host (web refuses to deregister a host whose heartbeat is
//! recent), a start until web shows it passing. On a collector stack, until the hosts
//! applied the change.

mod common_fleet;

use common_fleet::{Stack, json_of, text};
use serde_json::Value;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn agent_stop_waits_until_web_shows_the_heartbeat_not_passing() {
    let stack = Stack::start(true).await;
    stack.web_shows("a", "passing").await;
    stack
        .web_shows_after(Duration::from_millis(1500), "a", "critical")
        .await;
    let (output, took) = stack
        .barbecue(&["agent", "stop", "--json", "--wait=20s", "a"])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(took >= Duration::from_millis(1500), "{took:?}");
    let json = json_of(&output);
    assert_eq!(json["stopped"], serde_json::json!(["a"]), "{json}");
    assert!(json["waited_s"].as_f64().unwrap() >= 1.5, "{json}");

    // A host that web does not list has no passing heartbeat either.
    let (output, took) = stack.barbecue(&["agent", "stop", "b"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(took < Duration::from_secs(10), "{took:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_start_waits_until_web_shows_passing() {
    let stack = Stack::start(true).await;
    let (output, _) = stack.barbecue(&["agent", "stop", "--no-wait", "a"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    stack.web_shows("a", "critical").await;
    stack
        .web_shows_after(Duration::from_millis(1500), "a", "passing")
        .await;
    let (output, took) = stack
        .barbecue(&["agent", "start", "--json", "--wait=20s", "a"])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(took >= Duration::from_millis(1500), "{took:?}");
    let json = json_of(&output);
    assert_eq!(json["started"], serde_json::json!(["a"]), "{json}");
    assert!(json["waited_s"].as_f64().unwrap() >= 1.5, "{json}");
}

/// Web keeps showing host a passing: exit 2 at the bound, and the message names the host.
#[tokio::test(flavor = "multi_thread")]
async fn agent_stop_times_out_naming_the_host() {
    let stack = Stack::start(true).await;
    stack.web_shows("a", "passing").await;
    stack.web_shows("b", "critical").await;
    let (output, took) = stack
        .barbecue(&["agent", "stop", "--wait=2s", "a", "b"])
        .await;
    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("2s") && stderr.contains("a (passing)") && !stderr.contains("b ("),
        "{}",
        text(&output)
    );
    assert!(took < Duration::from_secs(10), "{took:?}");

    // A start that web does not show: the same, with what web shows instead.
    let (output, _) = stack.barbecue(&["agent", "start", "--wait=2s", "b"]).await;
    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    assert!(text(&output).contains("b (critical)"), "{}", text(&output));
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_no_wait_returns_at_once() {
    let stack = Stack::start(true).await;
    stack.web_shows("a", "passing").await;
    let (output, took) = stack
        .barbecue(&["agent", "stop", "--json", "--no-wait", "a"])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert_eq!(
        json_of(&output)["waited_s"],
        Value::Null,
        "{}",
        text(&output)
    );
    let model = stack.model().await;
    assert_eq!(common_fleet::host(&model, "a")["agent"]["running"], false);
}

/// On a collector stack there is no web: the command waits until the hosts applied the
/// change.
#[tokio::test(flavor = "multi_thread")]
async fn agent_on_a_collector_stack_waits_for_the_sync() {
    let mut stack = Stack::start_quiet(false).await;
    let (output, _) = stack.barbecue(&["agent", "stop", "--wait=2s", "a"]).await;
    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    assert!(
        text(&output).contains("a did not apply generation"),
        "{}",
        text(&output)
    );
    stack.sync_forever();
    let (output, took) = stack.barbecue(&["agent", "start", "a"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(took < Duration::from_secs(10), "{took:?}");
}

/// Web stops answering its host list. Its client gives up after 30 s, but `agent stop` ends
/// at the bound plus a 5 s grace, with its own message.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_that_does_not_answer_ends_agent_stop_soon_after_the_bound() {
    let stack = Stack::start(true).await;
    stack.hangs.store(true, std::sync::atomic::Ordering::SeqCst);
    let (output, took) = stack.barbecue(&["agent", "stop", "--wait=2s", "a"]).await;
    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("after 2s") && stderr.contains("did not answer"),
        "{stderr}"
    );
    assert!(took < Duration::from_secs(15), "{took:?}");
}
