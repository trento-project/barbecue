// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `subscription_discovery` and `saptune_discovery` back to what `SUSEConnect`, `rpm` and
//! `saptune` print.

use super::{Mapped, Note};
use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

/// `SUSEConnect -s` prints the list (internal/core/subscription): the agent keeps its keys.
pub fn subscription_discovery(payload: &Value) -> Result<Mapped> {
    Ok(Mapped {
        host: Map::from_iter([("subscription".to_string(), json!({ "products": payload }))]),
        notes: Vec::new(),
    })
}

/// A version as golang.org/x/mod/semver sees `v<version>`: major, minor, patch and whether it
/// has a prerelease. `None` when it is not valid, which semver sorts below every valid one.
fn semver(version: &str) -> Option<(u64, u64, u64, bool)> {
    let version = version.trim();
    let version = version.split_once('+').map_or(version, |(v, _)| v);
    let (core, prerelease) = match version.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, true),
        Some(_) => return None,
        None => (version, false),
    };
    let parts: Vec<u64> = core
        .split('.')
        .map(|p| p.parse::<u64>().ok())
        .collect::<Option<_>>()?;
    match parts.as_slice() {
        // semver allows the shorthands v3 and v3.1, but not with a prerelease.
        [major] if !prerelease => Some((*major, 0, 0, false)),
        [major, minor] if !prerelease => Some((*major, *minor, 0, false)),
        [major, minor, patch] => Some((*major, *minor, *patch, prerelease)),
        _ => None,
    }
}

/// Whether agent 3.2.0 asks saptune for its status: `semver.Compare("v3.1.0", "v"+version)
/// != 1` (internal/core/saptune/saptune.go).
fn reads_status(version: &str) -> bool {
    match semver(version) {
        None => false,
        Some((major, minor, patch, prerelease)) => {
            (major, minor, patch) > (3, 1, 0) || ((major, minor, patch) == (3, 1, 0) && !prerelease)
        }
    }
}

/// `rpm -q --qf %{VERSION} saptune` prints `package_version` (or fails when saptune is not
/// installed), and `saptune --format json status` prints `status` as it is.
pub fn saptune_discovery(payload: &Value) -> Result<Mapped> {
    let installed = payload
        .get("saptune_installed")
        .and_then(Value::as_bool)
        .context("the saptune payload has no saptune_installed")?;
    let version = payload
        .get("package_version")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let status = payload.get("status").cloned().unwrap_or(Value::Null);
    let mut host = Map::new();
    let mut notes = Vec::new();
    if !installed {
        // A host model with `packages` and no saptune in it answers like rpm for a package that
        // is not there.
        host.insert("packages".into(), json!({}));
        return Ok(Mapped { host, notes });
    }
    host.insert(
        "packages".into(),
        json!({ "saptune": { "version": version } }),
    );
    if reads_status(version) {
        host.insert("saptune".into(), json!({ "status": status }));
    } else if !status.is_null() {
        notes.push(Note {
            path: "$.status".into(),
            reason: format!(
                "agent 3.2.0 does not ask saptune {version} for its status (older than 3.1.0, \
                 internal/core/saptune/saptune.go), so it sends null"
            ),
        });
    }
    Ok(Mapped { host, notes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_is_read_from_saptune_3_1_0_on() {
        for (version, wanted) in [
            ("3.0.0", false),
            ("3.1.0", true),
            ("3.1.2", true),
            ("3.2.1\n", true),
            ("3.1.0-rc1", false),
            ("3.1", true),
            ("4", true),
            ("", false),
            ("x.y", false),
        ] {
            assert_eq!(reads_status(version), wanted, "{version:?}");
        }
    }
}
