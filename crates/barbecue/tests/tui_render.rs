// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The TUI against a real controller on a scratch scenario, drawn on a `TestBackend`.

use barbecue::controller::{self, Config};
use barbecue::stack::ControllerClient;
use barbecue::tui::app::{App, Settings};
use barbecue::tui::summary::{self, SummaryRow};
use barbecue::tui::ui;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;

const SCENARIO: &str = r#"
name: demo
hosts:
  - name: node01
    ip: 10.10.0.11
    sap_instances: ["00"]
  - name: node02
    ip: 10.10.0.12
cluster:
  name: hana_cluster
  nodes: [node01, node02]
  dc: node01
  maintenance: false
"#;

const RULES: &str = r#"
commands:
  - id: uptime
    command: uptime
    stdout: "up\n"
"#;

const ACTIONS: &str = r#"
unmaintain:
  - set: { path: cluster.maintenance, value: false }
maintain:
  - set: { path: cluster.maintenance, value: true }
"#;

const TUI: &str = r#"
- {label: "DC", path: "cluster.dc"}
- {label: "Maintenance", path: "cluster.maintenance"}
- {label: "First node", path: "hosts.0.name"}
- {label: "Nothing here", path: "cluster.missing.deeper"}
"#;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

struct Fixture {
    app: App,
    base: String,
    _dir: TempDir,
}

async fn fixture() -> Fixture {
    let dir = TempDir::new().unwrap();
    let scenario = dir.path().join("demo");
    write(&scenario.join("scenario.yaml"), SCENARIO);
    write(&scenario.join("rules.yaml"), RULES);
    write(&scenario.join("actions.yaml"), ACTIONS);
    write(&scenario.join("tui.yaml"), TUI);
    fs::create_dir_all(dir.path().join("templates")).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let config = Config {
        scenario,
        templates: dir.path().join("templates"),
        salt: None,
        listen: addr,
        long_poll: Duration::from_secs(1),
        scenarios_root: None,
        token: None,
        subnet: None,
    };
    tokio::spawn(controller::serve(config, listener));
    let base = format!("http://{addr}");
    let client = ControllerClient::new(&base, None).unwrap();
    client.wait_healthy(Duration::from_secs(5)).await.unwrap();
    let app = App::new(
        client,
        Settings {
            scenarios_root: dir.path().to_path_buf(),
            summary_file: None,
            trento_url: None,
        },
    );
    Fixture {
        app,
        base,
        _dir: dir,
    }
}

impl Fixture {
    /// Calls the controller the way a shim does.
    async fn exec(&self, host: &str, argv: &[&str]) {
        let response = reqwest::Client::new()
            .post(format!("{}/v1/hosts/{host}/exec", self.base))
            .json(&json!({"argv": argv, "user": null, "stdin": null}))
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
    }

    async fn state(&self) -> Value {
        reqwest::get(format!("{}/v1/state", self.base))
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }
}

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn render(app: &App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(150, 36)).unwrap();
    terminal.draw(|frame| ui::draw(frame, app)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn renders_hosts_and_state() {
    let mut f = fixture().await;
    f.exec("node01", &["uptime"]).await;
    f.app.refresh().await;
    let agent = f.app.hosts()[0].agent_id[..8].to_string();
    f.app
        .set_heartbeat(&f.app.hosts()[0].agent_id.clone(), "passing");
    let screen = render(&f.app);
    println!("{screen}");
    for expected in [
        "demo",
        &f.base,
        "no Trento",
        "node01",
        "10.10.0.11",
        "node02",
        "10.10.0.12",
        &agent,
        "passing",
        "DC",
        "Maintenance",
        "First node",
        "unmaintain",
        "maintain",
        "Unmatched calls",
        "uptime",
    ] {
        assert!(
            screen.contains(expected),
            "missing {expected:?} in\n{screen}"
        );
    }
    // A path that does not resolve shows a dash, not an error.
    let line = screen.lines().find(|l| l.contains("Nothing here")).unwrap();
    assert!(line.contains('—'), "{line}");
}

#[tokio::test]
async fn enter_applies_selected_action() {
    let mut f = fixture().await;
    f.app.refresh().await;
    assert_eq!(
        f.state().await["model"]["cluster"]["maintenance"],
        json!(false)
    );
    // The list follows actions.yaml: unmaintain, then maintain.
    f.app.handle_key(press(KeyCode::Down)).await;
    f.app.handle_key(press(KeyCode::Enter)).await;
    let state = f.state().await;
    assert_eq!(state["model"]["cluster"]["maintenance"], json!(true));
    assert_eq!(state["generation"], json!(2));
    let screen = render(&f.app);
    let line = screen.lines().find(|l| l.contains("Maintenance")).unwrap();
    assert!(line.contains("true"), "{line}");
    assert!(screen.contains("Applied maintain"), "{screen}");
}

#[tokio::test]
async fn reset_needs_confirmation() {
    let mut f = fixture().await;
    f.app.refresh().await;
    f.app.handle_key(press(KeyCode::Down)).await;
    f.app.handle_key(press(KeyCode::Enter)).await;
    let before = f.state().await["generation"].as_u64().unwrap();

    f.app.handle_key(press(KeyCode::Char('r'))).await;
    assert!(render(&f.app).contains("Reset"), "no prompt");
    f.app.handle_key(press(KeyCode::Char('n'))).await;
    assert_eq!(f.state().await["generation"].as_u64().unwrap(), before);

    f.app.handle_key(press(KeyCode::Char('r'))).await;
    f.app.handle_key(press(KeyCode::Char('y'))).await;
    let state = f.state().await;
    assert!(state["generation"].as_u64().unwrap() > before);
    assert_eq!(state["model"]["cluster"]["maintenance"], json!(false));
}

#[tokio::test]
async fn unmatched_filter() {
    let mut f = fixture().await;
    f.exec("node01", &["uptime"]).await;
    f.exec("node02", &["frobnicate", "--now"]).await;
    f.app.refresh().await;
    let all = render(&f.app);
    assert!(
        all.contains("uptime") && all.contains("frobnicate"),
        "{all}"
    );
    let count = all.lines().find(|l| l.contains("Unmatched calls")).unwrap();
    assert!(count.contains('1'), "{count}");

    f.app.handle_key(press(KeyCode::Char('u'))).await;
    let only = render(&f.app);
    assert!(only.contains("frobnicate"), "{only}");
    assert!(!only.contains("-> uptime"), "{only}");
    assert!(only.contains("unmatched only"), "{only}");

    f.app.handle_key(press(KeyCode::Char('u'))).await;
    assert!(render(&f.app).contains("-> uptime"));
}

#[tokio::test]
async fn help_and_quit() {
    let mut f = fixture().await;
    f.app.refresh().await;
    f.app.handle_key(press(KeyCode::Char('?'))).await;
    assert!(render(&f.app).contains("Enter"), "help is missing");
    f.app.handle_key(press(KeyCode::Char('x'))).await;
    assert!(!f.app.should_quit());
    f.app.handle_key(press(KeyCode::Char('q'))).await;
    assert!(f.app.should_quit());
}

#[test]
fn summary_rows_from_config_and_fallback() {
    let model = json!({
        "cluster": {"dc": "node01", "maintenance": false},
        "hosts": [{"name": "node01"}, {"name": "node02"}],
    });
    let rows: Vec<SummaryRow> = serde_yaml_ng::from_str(
        "- {label: DC, path: cluster.dc}\n\
         - {label: Second host, path: hosts.1.name}\n\
         - {label: Gone, path: cluster.nope}\n\
         - {label: Out of range, path: hosts.7.name}\n",
    )
    .unwrap();
    assert_eq!(
        summary::lines(&model, Some(&rows)),
        vec![
            "DC            node01",
            "Second host   node02",
            "Gone          —",
            "Out of range  —",
        ]
    );

    // No file: scalar leaves as `path = value`, sorted by the JSON map.
    assert_eq!(
        summary::lines(&model, None),
        vec![
            "cluster.dc = node01",
            "cluster.maintenance = false",
            "hosts.0.name = node01",
            "hosts.1.name = node02",
        ]
    );

    // The fallback stops after 20 leaves.
    let big: Value = (0..30)
        .map(|i| (format!("k{i:02}"), json!(i)))
        .collect::<serde_json::Map<_, _>>()
        .into();
    assert_eq!(summary::lines(&big, None).len(), 20);
}

#[tokio::test]
async fn summary_flag_overrides_the_scenario_file() {
    let mut f = fixture().await;
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("mine.yaml");
    write(&file, "- {label: Cluster, path: cluster.name}\n");
    f.app = App::new(
        ControllerClient::new(&f.base, None).unwrap(),
        Settings {
            scenarios_root: f._dir.path().to_path_buf(),
            summary_file: Some(file),
            trento_url: None,
        },
    );
    f.app.refresh().await;
    let screen = render(&f.app);
    // The override wins over tui.yaml of the scenario, which has a DC row.
    let line = screen.lines().find(|l| l.contains("Cluster  ")).unwrap();
    assert!(line.contains("hana_cluster"), "{line}");
    assert!(!screen.contains("First node"), "{screen}");
}

#[tokio::test]
async fn a_missing_summary_file_is_reported_and_falls_back() {
    let mut f = fixture().await;
    f.app = App::new(
        ControllerClient::new(&f.base, None).unwrap(),
        Settings {
            scenarios_root: f._dir.path().to_path_buf(),
            summary_file: Some(f._dir.path().join("absent.yaml")),
            trento_url: None,
        },
    );
    f.app.refresh().await;
    let screen = render(&f.app);
    assert!(screen.contains("absent.yaml"), "{screen}");
    assert!(screen.contains("cluster.dc = node01"), "{screen}");
}

/// A controller that accepts connections and never answers.
async fn hanging_controller() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn keys_stay_responsive_while_the_controller_hangs() {
    let base = hanging_controller().await;
    let mut app = App::new(
        ControllerClient::new(&base, None).unwrap(),
        Settings {
            scenarios_root: std::env::temp_dir(),
            summary_file: None,
            trento_url: None,
        },
    );
    let mut terminal = Terminal::new(TestBackend::new(150, 36)).unwrap();
    let (keys, events) = tokio::sync::mpsc::unbounded_channel();
    let quit = tokio::spawn(async move {
        // Longer than a tick, so a refresh is in flight when the key arrives.
        tokio::time::sleep(Duration::from_millis(300)).await;
        keys.send(crossterm::event::Event::Key(press(KeyCode::Char('q'))))
            .unwrap();
        keys
    });
    let run = barbecue::tui::run_loop(&mut terminal, &mut app, events, Duration::from_millis(50));
    tokio::time::timeout(Duration::from_secs(2), run)
        .await
        .expect("q was not handled while the refresh hung")
        .unwrap();
    assert!(app.should_quit());
    drop(quit);
}

/// The key state rows use the patch path syntax, so they reach XML trees and dotted keys.
#[test]
fn summary_paths_take_selectors_and_quoted_keys() {
    let model = json!({
        "hosts": [{"name": "a", "ip": "1"}, {"name": "b", "ip": "2"}],
        "units": {"sbd.service": {"active_state": "active"}},
        "crm_mon": {"tag": "crm_mon", "children": [
            {"tag": "current_dc", "attrs": {"name": "node02"}},
        ]},
    });
    assert_eq!(
        summary::lookup(&model, "hosts[name=b].ip"),
        Some(&json!("2"))
    );
    assert_eq!(summary::lookup(&model, "hosts.0.ip"), Some(&json!("1")));
    assert_eq!(
        summary::lookup(&model, r#"units["sbd.service"].active_state"#),
        Some(&json!("active"))
    );
    assert_eq!(
        summary::lookup(&model, "crm_mon.current_dc.@name"),
        Some(&json!("node02"))
    );
    assert_eq!(summary::lookup(&model, "hosts[name=z].ip"), None);
    assert_eq!(summary::lookup(&model, "hosts[name="), None);
}
