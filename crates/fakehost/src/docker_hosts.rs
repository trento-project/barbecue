// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Keeps docker's `/etc/hosts` lines for the names of a Trento server on the docker host.
//!
//! compose maps such a name with `extra_hosts: <name>:host-gateway`, and docker writes the
//! address into `/etc/hosts`. The file sync then writes the `/etc/hosts` of the model over
//! it, and the agent would resolve the name through DNS again (to 127.0.0.1 for a name such
//! as trento.127.0.0.1.sslip.io). So fakehost copies docker's lines for the names in
//! `BARBECUE_KEEP_HOSTS` at its start, and appends them to every `/etc/hosts` it writes.

use crate::ctl::under;
use anyhow::{Context, Result};
use std::path::Path;

const HOSTS: &str = "/etc/hosts";
/// docker's lines, kept across a restart of fakehost in the same container.
const KEPT: &str = "/var/lib/barbecue/docker-hosts";

/// Copies the lines of `/etc/hosts` that name one of `BARBECUE_KEEP_HOSTS`. Returns how many.
/// When the file has none of them any more (fakehost restarted after a sync), the earlier
/// copy stays.
pub fn capture_from_env(root: &Path) -> Result<usize> {
    let names: Vec<String> = std::env::var("BARBECUE_KEEP_HOSTS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .collect();
    if names.is_empty() {
        return Ok(0);
    }
    let current = std::fs::read_to_string(under(root, HOSTS)).unwrap_or_default();
    let lines: Vec<&str> = current
        .lines()
        .filter(|line| {
            let mut fields = line.split_whitespace();
            let ip = fields.next().filter(|f| !f.starts_with('#'));
            ip.is_some() && fields.any(|name| names.iter().any(|n| n == name))
        })
        .collect();
    if lines.is_empty() {
        return Ok(std::fs::read_to_string(under(root, KEPT))
            .map(|t| t.lines().count())
            .unwrap_or(0));
    }
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    crate::sync::write_file(&under(root, KEPT), text.as_bytes(), 0o644)
        .with_context(|| format!("keeping docker's lines in {KEPT}"))?;
    Ok(lines.len())
}

/// The content of a synced file. For `/etc/hosts`, docker's kept lines follow the model's.
pub fn amend(root: &Path, path: &str, content: Vec<u8>) -> Vec<u8> {
    if path != HOSTS {
        return content;
    }
    let Ok(kept) = std::fs::read_to_string(under(root, KEPT)) else {
        return content;
    };
    let mut text = String::from_utf8_lossy(&content).into_owned();
    for line in kept.lines() {
        if text.lines().any(|l| l == line) {
            continue;
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(line);
        text.push('\n');
    }
    text.into_bytes()
}
