// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The arguments and the environment of `trento-agent start`, from the launch settings of
//! the host info (`HostInfo::agent`).

use crate::ctl::under;
use barbecue_core::api::AgentLaunch;
use std::path::Path;

/// The fake /proc files that the rules of `host.yaml` write. gopsutil v3.21.11 (the version
/// of agent v3.2.0) reads `cpuinfo` (cpu.Counts, cpu.Info), `meminfo` (mem.VirtualMemory)
/// and `stat` (`btime`, host.BootTime). Without `stat` host.Info() fails, and agent v3.2.0
/// then dereferences the nil result (internal/discovery/host.go, getOSVersion). `uptime`
/// is what BootTime reads in a container that gopsutil detects as one.
pub const PROC_FILES: &[&str] = &["cpuinfo", "meminfo", "stat", "uptime"];

/// How to start the agent: `<bin> <args>` with `env` added to the environment of fakehost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl Default for Launch {
    fn default() -> Launch {
        Launch {
            args: vec!["start".to_string()],
            env: Vec::new(),
        }
    }
}

/// The launch of the agent, and a warning when the fake /proc folder is incomplete. Then the
/// agent keeps the real /proc.
pub fn launch(agent: &AgentLaunch, root: &Path) -> (Launch, Option<String>) {
    let mut launch = Launch::default();
    let flags = [
        ("--force-agent-id", &agent.force_id),
        (
            "--prometheus-node-exporter-target",
            &agent.prometheus_target,
        ),
        (
            "--prometheus-exporter-name",
            &agent.prometheus_exporter_name,
        ),
    ];
    for (flag, value) in flags {
        if let Some(value) = value {
            launch.args.extend([flag.to_string(), value.clone()]);
        }
    }
    let mut warning = None;
    if let Some(dir) = &agent.host_proc {
        let dir = under(root, dir);
        match PROC_FILES.iter().find(|name| !dir.join(name).is_file()) {
            None => launch
                .env
                .push(("HOST_PROC".to_string(), dir.display().to_string())),
            Some(name) => {
                warning = Some(format!(
                    "{} has no {name}, so the agent reads the real /proc",
                    dir.display()
                ));
            }
        }
    }
    (launch, warning)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_proc(root: &Path, dir: &str) {
        let dir = under(root, dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in PROC_FILES {
            std::fs::write(dir.join(name), "x\n").unwrap();
        }
    }

    #[test]
    fn a_plain_launch_is_start() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            launch(&AgentLaunch::default(), root.path()),
            (Launch::default(), None)
        );
    }

    #[test]
    fn the_flags_follow_the_settings() {
        let root = tempfile::tempdir().unwrap();
        let agent = AgentLaunch {
            force_id: Some("id-1".into()),
            prometheus_target: Some("t:9100".into()),
            prometheus_exporter_name: Some("node_exporter".into()),
            ..AgentLaunch::default()
        };
        let (launch, warning) = launch(&agent, root.path());
        assert_eq!(
            launch.args,
            [
                "start",
                "--force-agent-id",
                "id-1",
                "--prometheus-node-exporter-target",
                "t:9100",
                "--prometheus-exporter-name",
                "node_exporter"
            ]
        );
        assert!(launch.env.is_empty());
        assert_eq!(warning, None);
    }

    #[test]
    fn host_proc_points_at_a_complete_folder_under_the_root() {
        let root = tempfile::tempdir().unwrap();
        write_proc(root.path(), "/var/lib/barbecue/proc");
        let agent = AgentLaunch {
            host_proc: Some("/var/lib/barbecue/proc".into()),
            ..AgentLaunch::default()
        };
        let (launch, warning) = launch(&agent, root.path());
        let dir = root.path().join("var/lib/barbecue/proc");
        assert_eq!(
            launch.env,
            [("HOST_PROC".to_string(), dir.display().to_string())]
        );
        assert_eq!(launch.args, ["start"]);
        assert_eq!(warning, None);
    }

    #[test]
    fn an_incomplete_proc_folder_is_not_used() {
        let root = tempfile::tempdir().unwrap();
        write_proc(root.path(), "/var/lib/barbecue/proc");
        std::fs::remove_file(root.path().join("var/lib/barbecue/proc/stat")).unwrap();
        let agent = AgentLaunch {
            host_proc: Some("/var/lib/barbecue/proc".into()),
            ..AgentLaunch::default()
        };
        let (launch, warning) = launch(&agent, root.path());
        assert!(launch.env.is_empty());
        let warning = warning.unwrap();
        assert!(warning.contains("stat"), "{warning}");
    }
}
