// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The fake /proc files that host discovery reads through gopsutil v3.21.11 (the version of
//! agent v3.2.0), from `hardware`. Each test parses the rendered file the way gopsutil does.
//! `/etc/os-release` and `/etc/hosts` belong to the checks rules (`os.release`,
//! `network.hosts`).

use barbecue_core::agent::PROC_DIR;
use barbecue_core::model::{Patch, Scenario};
use barbecue_core::patch::apply;
use barbecue_core::render::Renderer;
use barbecue_core::surface::World;
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The files of node01 of `hana-scale-up` after a merge into the host.
fn files_with(host: Value) -> BTreeMap<String, String> {
    let dir = root().join("scenarios/hana-scale-up");
    let templates = root().join("templates");
    let scenario = Scenario::load(&dir, &templates, None).unwrap();
    let renderer = Renderer::new(&templates, &dir).unwrap();
    let mut model = scenario.model.clone();
    apply(
        &mut model,
        &Patch::Merge {
            path: "hosts.0".into(),
            value: host,
        },
    )
    .unwrap();
    let counters = BTreeMap::new();
    let world = World {
        rules: &scenario.rules,
        renderer: &renderer,
        library: &scenario.library,
        model: &model,
        converted_model: None,
        counters: &counters,
    };
    world
        .files("node01")
        .unwrap()
        .into_iter()
        .map(|f| {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&f.content_b64)
                .unwrap();
            (f.path, String::from_utf8_lossy(&bytes).into_owned())
        })
        .collect()
}

fn proc_file<'a>(files: &'a BTreeMap<String, String>, name: &str) -> &'a str {
    files
        .get(&format!("{PROC_DIR}/{name}"))
        .unwrap_or_else(|| panic!("no {PROC_DIR}/{name}"))
}

/// gopsutil `cpu.CountsWithContext(true)`: the `processor` lines of cpuinfo with a number.
fn logical_cpus(cpuinfo: &str) -> usize {
    cpuinfo
        .lines()
        .map(str::to_lowercase)
        .filter(|l| l.starts_with("processor"))
        .filter(|l| {
            l.split_once(':')
                .is_some_and(|(_, v)| v.trim().parse::<i64>().is_ok())
        })
        .count()
}

/// gopsutil `cpu.InfoWithContext` and agent `getCPUSocketCount`: the `physical id` of the
/// last processor block plus one, 0 without one. The fields that gopsutil parses as numbers
/// must parse, or Info fails and the count is 0.
fn sockets(cpuinfo: &str) -> usize {
    let mut last_physical: Option<String> = None;
    let mut current: Option<String> = None;
    for line in cpuinfo.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "processor" => {
                value.parse::<i64>().expect("processor is a number");
                last_physical = current.take();
                current = Some(String::new());
            }
            "stepping" => {
                value.parse::<i64>().expect("stepping is a number");
            }
            "cache size" => {
                value
                    .replace(" KB", "")
                    .parse::<i64>()
                    .expect("cache size is a number");
            }
            "physical id" => current = Some(value.to_string()),
            _ => {}
        }
    }
    let last = current.or(last_physical).unwrap_or_default();
    if last.is_empty() {
        0
    } else {
        last.parse::<usize>().unwrap() + 1
    }
}

/// gopsutil `mem.VirtualMemory().Total` (MemTotal in kB, times 1024) divided by 1024 twice,
/// as agent `getTotalMemoryMB` does.
fn total_memory_mb(meminfo: &str) -> u64 {
    let kb: u64 = meminfo
        .lines()
        .find_map(|l| {
            let (key, value) = l.split_once(':')?;
            (key.trim() == "MemTotal").then(|| value.trim().replace(" kB", "").parse().unwrap())
        })
        .expect("MemTotal");
    for line in meminfo.lines() {
        let (_, value) = line.split_once(':').expect("key: value");
        value
            .trim()
            .replace(" kB", "")
            .parse::<u64>()
            .expect("every meminfo value is a number");
    }
    kb * 1024 / 1024 / 1024
}

/// gopsutil `BootTimeWithContext` outside a container: `btime` of stat.
fn boot_time(stat: &str) -> i64 {
    stat.lines()
        .find_map(|l| l.strip_prefix("btime"))
        .map(|v| v.trim().parse().unwrap())
        .expect("btime")
}

#[test]
fn a_host_without_hardware_has_no_proc_files() {
    let files = files_with(json!({}));
    assert!(!files.keys().any(|p| p.starts_with(PROC_DIR)), "{files:?}");
}

#[test]
fn proc_files_give_the_hardware_of_the_model() {
    for (cpus, sockets_wanted, memory) in [
        (2u64, 1usize, 7888u64),
        (8, 2, 64302),
        (4, 4, 128),
        (2, 4, 64),
    ] {
        let files = files_with(json!({
            "hardware": {"cpus": cpus, "sockets": sockets_wanted, "memory_mb": memory,
                         "boot_time": 1715760754u64}
        }));
        let cpuinfo = proc_file(&files, "cpuinfo");
        assert_eq!(logical_cpus(cpuinfo), cpus as usize, "{cpuinfo}");
        assert_eq!(sockets(cpuinfo), sockets_wanted, "{cpuinfo}");
        assert_eq!(total_memory_mb(proc_file(&files, "meminfo")), memory);
        assert_eq!(boot_time(proc_file(&files, "stat")), 1715760754);
        let uptime = proc_file(&files, "uptime");
        assert_eq!(uptime.lines().count(), 1);
        uptime
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<f64>()
            .unwrap();
    }
}

#[test]
fn zero_sockets_leave_out_the_physical_id() {
    let files = files_with(json!({"hardware": {"cpus": 2, "sockets": 0, "memory_mb": 1024}}));
    let cpuinfo = proc_file(&files, "cpuinfo");
    assert_eq!(sockets(cpuinfo), 0);
    assert!(!cpuinfo.contains("physical id"), "{cpuinfo}");
    // Without boot_time, btime is a fixed value, so the answer stays deterministic.
    assert_eq!(boot_time(proc_file(&files, "stat")), 1767225600);
}
