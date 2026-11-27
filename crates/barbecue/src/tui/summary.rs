// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The key state panel. Which model values it shows comes from a small YAML list, so the
//! model can change without a change here:
//!
//! ```yaml
//! - {label: "DC", path: "clusters.0.crm_mon.summary.current_dc.@name"}
//! - {label: "First host", path: "hosts.0.name"}
//! - {label: "Primary", path: "hosts[name=node01].sap.hana.sr.primary.host"}
//! ```
//!
//! Without a list, the panel shows the scalar leaves of the model.

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::fs;
use std::path::Path;

/// What the panel shows when there is no list.
pub const FALLBACK_LIMIT: usize = 20;
/// The text for a path that does not resolve.
pub const MISSING: &str = "—";

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SummaryRow {
    pub label: String,
    /// A dotted path into the model. Array indexes are numbers: `hosts.0.name`.
    pub path: String,
}

pub fn load(file: &Path) -> Result<Vec<SummaryRow>> {
    let text = fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    serde_yaml_ng::from_str(&text).with_context(|| format!("parsing {}", file.display()))
}

/// The value at a path in the patch syntax (`barbecue_core::patch`), if there is one. A path
/// that does not parse, or that selects many values, shows as missing.
pub fn lookup<'a>(model: &'a Value, path: &str) -> Option<&'a Value> {
    barbecue_core::patch::get(model, path).ok().flatten()
}

fn show(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The lines of the panel.
pub fn lines(model: &Value, rows: Option<&[SummaryRow]>) -> Vec<String> {
    match rows {
        Some(rows) => {
            let width = rows
                .iter()
                .map(|r| r.label.chars().count())
                .max()
                .unwrap_or(0);
            rows.iter()
                .map(|row| {
                    let value = lookup(model, &row.path).map_or_else(|| MISSING.into(), show);
                    format!("{:<width$}  {value}", row.label)
                })
                .collect()
        }
        None => {
            let mut leaves = Vec::new();
            flatten(model, String::new(), &mut leaves);
            leaves.truncate(FALLBACK_LIMIT);
            leaves
        }
    }
}

fn flatten(value: &Value, path: String, out: &mut Vec<String>) {
    if out.len() >= FALLBACK_LIMIT {
        return;
    }
    let child = |key: &str| {
        if path.is_empty() {
            key.to_string()
        } else {
            format!("{path}.{key}")
        }
    };
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                flatten(inner, child(key), out);
            }
        }
        Value::Array(items) => {
            for (index, inner) in items.iter().enumerate() {
                flatten(inner, child(&index.to_string()), out);
            }
        }
        scalar => out.push(format!("{path} = {}", show(scalar))),
    }
}
