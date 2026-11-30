// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! barbecue runs from any folder: the state of the stacks lives where `BARBECUE_STATE_DIR`
//! says, and the template library comes from a flag, the environment, the folder beside
//! `scenarios/`, or the copy built into barbecue.

use barbecue::controller::{self, Config};
use barbecue::stack::compose::{DEFAULT_SUBNET, Ports};
use barbecue::stack::{StackDir, StackInfo, secrets, write_private};
use barbecue::templates::{self, TemplatesDir};
use barbecue_core::model::Scenario;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

const TOKEN: &str = "controller-token";

const SCENARIO: &str = r#"
name: land
hosts:
  - name: a
    ip: 10.10.0.11
    saptune: { status: { tuning: compliant } }
"#;

fn text(output: &Output) -> String {
    format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Runs barbecue in `cwd` with `BARBECUE_STATE_DIR` set to `state`, or unset.
async fn barbecue(cwd: &Path, state: Option<&Path>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_barbecue"));
    command
        .current_dir(cwd)
        .env_remove("BARBECUE_PROJECT")
        .env_remove("BARBECUE_STATE_DIR")
        .env_remove("BARBECUE_TEMPLATES")
        .args(args);
    if let Some(state) = state {
        command.env("BARBECUE_STATE_DIR", state);
    }
    tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap()
}

/// A controller on `scenario` with `templates`, and its URL.
async fn start_controller(scenario: &Path, templates: &Path) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let config = Config {
        scenario: scenario.to_path_buf(),
        templates: templates.to_path_buf(),
        salt: None,
        listen: addr,
        long_poll: Duration::from_millis(100),
        scenarios_root: scenario.parent().map(Path::to_path_buf),
        token: Some(TOKEN.into()),
        subnet: Some(DEFAULT_SUBNET.parse().unwrap()),
    };
    tokio::spawn(async move { controller::serve(config, listener).await.unwrap() });
    format!("http://{addr}")
}

/// Writes the stack files of `project` below `root` for a controller at `base`.
fn write_stack(root: &Path, scenario: &Path, base: &str) -> StackDir {
    let stack = StackDir::new(root, "default").unwrap();
    write_private(&stack.path(secrets::CONTROLLER_TOKEN), TOKEN.as_bytes()).unwrap();
    let info = StackInfo {
        controller_url: base.to_string(),
        collector: true,
        ..StackInfo::new(
            &stack,
            scenario.to_path_buf(),
            Ports::default(),
            DEFAULT_SUBNET.parse().unwrap(),
        )
    };
    stack.write_info(&info).unwrap();
    stack
}

/// A scenario folder `<dir>/scenarios/land` and an empty template folder beside it.
fn land(dir: &Path) -> (PathBuf, PathBuf) {
    let scenario = dir.join("scenarios/land");
    fs::create_dir_all(&scenario).unwrap();
    fs::write(scenario.join("scenario.yaml"), SCENARIO).unwrap();
    let templates = dir.join("templates");
    fs::create_dir_all(&templates).unwrap();
    (scenario, templates)
}

/// `BARBECUE_STATE_DIR` holds the stacks: a command run from another folder finds them.
#[tokio::test(flavor = "multi_thread")]
async fn the_state_dir_comes_from_the_environment() {
    let tmp = tempfile::tempdir().unwrap();
    let (scenario, templates) = land(&tmp.path().join("fleet"));
    let base = start_controller(&scenario, &templates).await;
    let state = tmp.path().join("state");
    write_stack(&state, &scenario, &base);
    let cwd = tmp.path().join("elsewhere");
    fs::create_dir_all(&cwd).unwrap();

    let output = barbecue(&cwd, Some(&state), &["status", "--json"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let status: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["project"], "default", "{}", text(&output));
    assert_eq!(status["scenario"], "land", "{}", text(&output));
    assert_eq!(status["hosts"][0]["name"], "a", "{}", text(&output));
    assert!(!cwd.join(".barbecue").exists());
}

/// A state folder that others can write is refused by every command that reads a stack,
/// before it uses `stack.json`, and its message names the folder and the fix.
#[tokio::test(flavor = "multi_thread")]
async fn a_state_folder_that_others_can_write_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let (scenario, templates) = land(&tmp.path().join("fleet"));
    let base = start_controller(&scenario, &templates).await;
    let state = tmp.path().join("state");
    let stack = write_stack(&state, &scenario, &base);
    let cwd = tmp.path().join("elsewhere");
    fs::create_dir_all(&cwd).unwrap();
    let folder = stack.dir().to_path_buf();
    let commands: [&[&str]; 3] = [&["status"], &["trento", "get", "/api/v1/hosts"], &["calls"]];

    fs::set_permissions(&folder, fs::Permissions::from_mode(0o777)).unwrap();
    for args in commands {
        let output = barbecue(&cwd, Some(&state), args).await;
        assert_ne!(output.status.code(), Some(0), "{args:?}: {}", text(&output));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&folder.display().to_string())
                && stderr.contains("not private")
                && stderr.contains("mode 777")
                && stderr.contains("chmod 700"),
            "{args:?}: {}",
            text(&output)
        );
    }

    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    let output = barbecue(&cwd, Some(&state), &["status"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));

    let info = folder.join("stack.json");
    fs::set_permissions(&info, fs::Permissions::from_mode(0o666)).unwrap();
    let output = barbecue(&cwd, Some(&state), &["status"]).await;
    assert_ne!(output.status.code(), Some(0), "{}", text(&output));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("chmod 600"),
        "{}",
        text(&output)
    );
}

/// The read commands, and the fleet commands that web calls.
const READ_COMMANDS: [&[&str]; 4] = [
    &["status"],
    &["calls"],
    &["act", "a-extra"],
    &["agent", "stop", "a"],
];

/// Only `up` creates the state folder. A command that reads a stack refuses with exit 1
/// before it creates anything, both below `BARBECUE_STATE_DIR` and below `.barbecue` of the
/// current folder: for the fleet commands, a missing stack is a refusal, not a failure.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_command_does_not_create_the_state_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let cwd = tmp.path().join("elsewhere");
    fs::create_dir_all(&cwd).unwrap();
    for args in READ_COMMANDS {
        let output = barbecue(&cwd, Some(&state), args).await;
        assert_eq!(output.status.code(), Some(1), "{args:?}: {}", text(&output));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("no stack default in {}", state.display())),
            "{args:?}: {}",
            text(&output)
        );
        assert!(
            stderr.contains("BARBECUE_STATE_DIR"),
            "{args:?}: {}",
            text(&output)
        );
        assert!(!state.exists(), "{args:?} created {}", state.display());

        let output = barbecue(&cwd, None, args).await;
        assert_eq!(output.status.code(), Some(1), "{args:?}: {}", text(&output));
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("no stack default in "),
            "{args:?}: {}",
            text(&output)
        );
        assert!(
            !cwd.join(".barbecue").exists(),
            "{args:?} created .barbecue"
        );
    }
}

/// A failed `up` can leave the folder of the project without stack.json. That is no stack
/// either, with the same message and exit code.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_folder_without_stack_json_is_no_stack() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    StackDir::new(&state, "default").unwrap();
    let cwd = tmp.path().join("elsewhere");
    fs::create_dir_all(&cwd).unwrap();
    for args in READ_COMMANDS {
        let output = barbecue(&cwd, Some(&state), args).await;
        assert_eq!(output.status.code(), Some(1), "{args:?}: {}", text(&output));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("no stack default in {}", state.display())),
            "{args:?}: {}",
            text(&output)
        );
        assert!(
            stderr.contains("BARBECUE_STATE_DIR"),
            "{args:?}: {}",
            text(&output)
        );
    }
}

/// The barbecue checkout of this test build.
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// The folder name of the embedded copy in the cache: the version and the revision of
/// this build, and the hash of its templates.
fn embedded_name() -> String {
    format!(
        "{}-{}-{}",
        barbecue::release::VERSION.unwrap_or(env!("CARGO_PKG_VERSION")),
        barbecue::release::REVISION.unwrap_or("unknown"),
        templates::hash()
    )
}

/// `--templates` beats `BARBECUE_TEMPLATES`, which beats `templates/` beside `scenarios/`,
/// which beats the copy built into barbecue. An empty variable counts as unset.
#[test]
fn templates_resolve_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let scenario = tmp.path().join("scenarios/s");
    let sibling = tmp.path().join("templates");
    let flag = tmp.path().join("flag");
    let env = tmp.path().join("env");
    let cache = tmp.path().join("cache");
    for dir in [&scenario, &sibling, &flag, &env] {
        fs::create_dir_all(dir).unwrap();
    }
    let canonical = |dir: &Path| TemplatesDir::Folder(dir.canonicalize().unwrap());
    let resolve = |flag: Option<&Path>, env: Option<&Path>| {
        templates::resolve_with(flag, env, &scenario, Some(&cache)).unwrap()
    };

    assert_eq!(resolve(Some(&flag), Some(&env)), canonical(&flag));
    assert_eq!(resolve(None, Some(&env)), canonical(&env));
    assert_eq!(resolve(None, Some(Path::new(""))), canonical(&sibling));
    assert_eq!(resolve(None, None), canonical(&sibling));
    assert_eq!(
        resolve(None, None).folder(),
        Some(sibling.canonicalize().unwrap().as_path())
    );

    fs::remove_dir(&sibling).unwrap();
    let embedded = resolve(None, None);
    assert_eq!(
        embedded,
        TemplatesDir::Embedded(cache.join("barbecue/templates").join(embedded_name()))
    );
    assert_eq!(embedded.folder(), None);
    assert!(
        embedded
            .path()
            .join("baselines/hana-scale-up.yaml")
            .is_file()
    );
}

/// A folder that a flag or the environment names must exist.
#[test]
fn a_missing_templates_folder_names_itself() {
    let tmp = tempfile::tempdir().unwrap();
    let scenario = tmp.path().join("scenarios/s");
    fs::create_dir_all(&scenario).unwrap();
    let missing = tmp.path().join("no-such-templates");
    for (flag, env) in [
        (Some(missing.as_path()), None),
        (None, Some(missing.as_path())),
    ] {
        let error = format!(
            "{:#}",
            templates::resolve_with(flag, env, &scenario, Some(&tmp.path().join("cache")))
                .unwrap_err()
        );
        assert!(error.contains("no-such-templates"), "{error}");
    }
}

/// The copy is extracted once: a second resolve takes the intact folder that is there (the
/// same folder, not a new one with the same name), and no temporary folder stays behind.
#[test]
fn the_embedded_copy_is_extracted_once() {
    use std::os::unix::fs::MetadataExt;
    let tmp = tempfile::tempdir().unwrap();
    let scenario = tmp.path().join("fleet/s");
    fs::create_dir_all(&scenario).unwrap();
    let cache = tmp.path().join("cache");
    let first = templates::resolve_with(None, None, &scenario, Some(&cache)).unwrap();
    let inode = fs::metadata(first.path()).unwrap().ino();
    let second = templates::resolve_with(None, None, &scenario, Some(&cache)).unwrap();
    assert_eq!(first, second);
    assert_eq!(fs::metadata(second.path()).unwrap().ino(), inode);
    let names: Vec<String> = fs::read_dir(cache.join("barbecue/templates"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [embedded_name()]);
}

/// A scenario folder with no templates nearby loads with the embedded copy, into the same
/// model as with the templates of the checkout.
#[test]
fn embedded_templates_load_a_scenario() {
    let tmp = tempfile::tempdir().unwrap();
    let scenario = tmp.path().join("fleet/hana-scale-up");
    copy_dir(&repo().join("scenarios/hana-scale-up"), &scenario);
    let dir =
        templates::resolve_with(None, None, &scenario, Some(&tmp.path().join("cache"))).unwrap();
    assert!(matches!(dir, TemplatesDir::Embedded(_)), "{dir:?}");

    let loaded = Scenario::load(&scenario, dir.path(), None).unwrap();
    let reference = Scenario::load(
        &repo().join("scenarios/hana-scale-up"),
        &repo().join("templates"),
        None,
    )
    .unwrap();
    assert_eq!(loaded.model, reference.model);
    assert!(!loaded.model["hosts"].as_array().unwrap().is_empty());
}

/// Every file below `dir`, relative to it, with its bytes.
fn files(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let bytes = fs::read(&path).unwrap();
                found.insert(path.strip_prefix(dir).unwrap().to_path_buf(), bytes);
            }
        }
    }
    found
}

/// The embedded copy is the template library of the checkout, file for file: a build sees
/// an added or removed template too, not only a changed one.
#[test]
fn the_embedded_copy_holds_the_template_library() {
    let tmp = tempfile::tempdir().unwrap();
    let scenario = tmp.path().join("fleet/s");
    fs::create_dir_all(&scenario).unwrap();
    let dir =
        templates::resolve_with(None, None, &scenario, Some(&tmp.path().join("cache"))).unwrap();
    let mut embedded = files(dir.path());
    // The marker that says the copy is complete holds the hash of the templates.
    let marker = embedded.remove(Path::new(templates::MARKER));
    assert_eq!(marker, Some(templates::hash().as_bytes().to_vec()));
    let checkout = files(&repo().join("templates"));
    assert_eq!(
        embedded.keys().collect::<Vec<_>>(),
        checkout.keys().collect::<Vec<_>>()
    );
    assert!(embedded == checkout, "a template differs from the checkout");
}

/// A `docker` that answers `docker info` like an amd64 host and fails every other command,
/// so `barbecue up` writes its files and stops at the first `docker compose`.
fn fake_docker(dir: &Path) -> std::ffi::OsString {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let docker = bin.join("docker");
    fs::write(
        &docker,
        "#!/bin/sh\nif [ \"$1\" = info ]; then echo x86_64; exit 0; fi\necho \"fake docker: $*\" >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
    let mut path = bin.into_os_string();
    path.push(":/usr/bin:/bin");
    path
}

/// `barbecue up` with prebuilt images in `cwd`, with the state in `state`, until its first
/// `docker compose`. Returns stack.json and the volumes of the controller service.
async fn up_until_compose(
    tmp: &Path,
    cwd: &Path,
    state: &Path,
    env: &[(&str, &Path)],
    args: &[&str],
) -> (Value, Vec<String>) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_barbecue"));
    command
        .current_dir(cwd)
        .env("PATH", fake_docker(tmp))
        .env("BARBECUE_STATE_DIR", state)
        // The embedded templates go to the cache of the test.
        .env("XDG_CACHE_HOME", tmp.join("cache"))
        .env_remove("BARBECUE_PROJECT")
        .env_remove("BARBECUE_TEMPLATES")
        .env_remove("BARBECUE_IMAGES")
        .env_remove("BARBECUE_IMAGES_TAG")
        .args([
            "up",
            "--with-server",
            "--images",
            "registry.example.com/barbecue",
            "--images-tag",
            "test",
        ])
        .args(args);
    for (name, value) in env {
        command.env(name, value);
    }
    let output = tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("fake docker: compose"),
        "{}",
        text(&output)
    );
    let info: Value =
        serde_json::from_str(&fs::read_to_string(state.join("default/stack.json")).unwrap())
            .unwrap();
    let compose: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(state.join("default/compose.yaml")).unwrap())
            .unwrap();
    let volumes = compose["services"]["controller"]["volumes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    (info, volumes)
}

/// stack.json records the template folder of the stack, absolute, and the controller
/// mounts it. With the embedded copy it records none, and the controller uses the copy in
/// its image.
#[tokio::test(flavor = "multi_thread")]
async fn up_records_the_templates_path_in_stack_json() {
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(
        &repo().join("scenarios/hana-scale-up"),
        &tmp.path().join("fleet/hana-scale-up"),
    );
    let scenario = tmp
        .path()
        .join("fleet/hana-scale-up")
        .canonicalize()
        .unwrap();
    let library = repo().join("templates");
    let flag = library.join("../templates");
    let cwd = tmp.path();
    let state = tmp.path().join("state");

    // A relative scenario, no templates nearby.
    let (info, volumes) = up_until_compose(
        tmp.path(),
        cwd,
        &state,
        &[],
        &["--scenario", "fleet/hana-scale-up"],
    )
    .await;
    assert_eq!(info["templates"], Value::Null, "{info}");
    assert_eq!(info["scenario"], scenario.display().to_string());
    assert!(
        volumes.iter().all(|v| !v.ends_with(":/templates:ro")),
        "{volumes:?}"
    );
    assert!(
        volumes.contains(&format!(
            "{}:/scenarios:ro",
            tmp.path().join("fleet").canonicalize().unwrap().display()
        )),
        "{volumes:?}"
    );

    // --templates, also with `..` in it.
    let scenario_arg = scenario.display().to_string();
    let (info, volumes) = up_until_compose(
        tmp.path(),
        cwd,
        &state,
        &[],
        &[
            "--scenario",
            &scenario_arg,
            "--templates",
            &flag.display().to_string(),
        ],
    )
    .await;
    assert_eq!(info["templates"], library.display().to_string(), "{info}");
    assert!(
        volumes.contains(&format!("{}:/templates:ro", library.display())),
        "{volumes:?}"
    );

    // BARBECUE_TEMPLATES.
    let (info, _) = up_until_compose(
        tmp.path(),
        cwd,
        &state,
        &[("BARBECUE_TEMPLATES", &flag)],
        &["--scenario", &scenario_arg],
    )
    .await;
    assert_eq!(info["templates"], library.display().to_string(), "{info}");
}

/// `barbecue photofinish` loads the scenario on this machine with the templates that
/// stack.json records, not with `templates/` of the current folder. `--templates` still
/// wins.
#[tokio::test(flavor = "multi_thread")]
async fn photofinish_takes_the_templates_of_the_stack() {
    let tmp = tempfile::tempdir().unwrap();
    // A baseline that only this library has: the scenario does not load without it.
    let library = tmp.path().join("library");
    fs::create_dir_all(library.join("baselines")).unwrap();
    fs::write(library.join("baselines/mark.yaml"), "host: {}\n").unwrap();
    let root = tmp.path().join("fleet/scenarios");
    let scenario = root.join("land");
    fs::create_dir_all(&scenario).unwrap();
    fs::write(
        scenario.join("scenario.yaml"),
        format!("{SCENARIO}baselines: [mark]\n"),
    )
    .unwrap();
    fs::write(
        scenario.join("actions.yaml"),
        "a-extra:\n  - set: { path: \"hosts[name=a].saptune.status.extra\", value: 1 }\n",
    )
    .unwrap();
    fs::write(
        root.join("photofinish.yaml"),
        "entries:\n  a-extra:\n    bases: [land]\n    action: a-extra\n    regions: [\"a:saptune_discovery\"]\n",
    )
    .unwrap();
    let base = start_controller(&scenario, &library).await;
    let state = tmp.path().join("state");
    let stack = write_stack(&state, &scenario, &base);
    let info = StackInfo {
        templates: Some(library.canonicalize().unwrap()),
        ..stack.read_info().unwrap()
    };
    stack.write_info(&info).unwrap();
    let cwd = tmp.path().join("elsewhere");
    fs::create_dir_all(&cwd).unwrap();

    let output = barbecue(&cwd, Some(&state), &["photofinish", "a-extra"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let model: Value = reqwest::Client::new()
        .get(format!("{base}/v1/state"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["model"]
        .clone();
    assert_eq!(model["hosts"][0]["saptune"]["status"]["extra"], 1);

    let empty = tmp.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    let output = barbecue(
        &cwd,
        Some(&state),
        &[
            "photofinish",
            "a-extra",
            "--templates",
            &empty.display().to_string(),
        ],
    )
    .await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unknown baseline \"mark\""),
        "{}",
        text(&output)
    );
}

/// `barbecue ids` and `barbecue render` read a scenario folder that has no templates
/// nearby with the copy built into barbecue, and give what they give in the checkout.
#[test]
fn ids_and_render_work_outside_a_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let scenario = tmp.path().join("fleet/hana-scale-up");
    copy_dir(&repo().join("scenarios/hana-scale-up"), &scenario);
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_barbecue"))
            .current_dir(tmp.path())
            .env("XDG_CACHE_HOME", tmp.path().join("cache"))
            .env_remove("BARBECUE_TEMPLATES")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}: {}", text(&output));
        String::from_utf8(output.stdout).unwrap()
    };
    let outside = scenario.display().to_string();
    let inside = repo().join("scenarios/hana-scale-up").display().to_string();

    let ids = run(&["ids", &outside, "--json"]);
    assert!(ids.contains("node01"), "{ids}");
    assert_eq!(ids, run(&["ids", &inside, "--json"]));

    let render = |scenario: &str| {
        run(&[
            "render",
            "--scenario",
            scenario,
            "--host",
            "node01",
            "--files",
        ])
    };
    let rendered = render(&outside);
    assert!(!rendered.is_empty());
    assert_eq!(rendered, render(&inside));
}

/// Without a home and without XDG_CACHE_HOME there is no cache: the command extracts the
/// templates into a private folder of its run and removes it when it ends.
#[test]
fn without_a_cache_a_command_leaves_no_templates_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let scenario = tmp.path().join("fleet/hana-scale-up");
    copy_dir(&repo().join("scenarios/hana-scale-up"), &scenario);
    let temp = tmp.path().join("temp");
    fs::create_dir_all(&temp).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_barbecue"))
        .current_dir(tmp.path())
        .env_remove("HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("BARBECUE_TEMPLATES")
        .env("TMPDIR", &temp)
        .args(["ids", &scenario.display().to_string()])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(String::from_utf8_lossy(&output.stdout).contains("node01"));
    let left: Vec<_> = fs::read_dir(&temp).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}
