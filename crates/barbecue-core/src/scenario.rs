// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Loading a scenario folder.

use crate::identity::{authkey, landscape_id, machine_id};
use crate::model::{Patch, Rules, Scenario};
use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

impl Scenario {
    /// Reads `scenario.yaml`, the optional `actions.yaml`, and the rules of the library
    /// (`templates_dir/rules.yaml`) merged with the rules of the scenario. The salt for the
    /// generated identities defaults to the scenario name.
    pub fn load(scenario_dir: &Path, templates_dir: &Path, salt: Option<&str>) -> Result<Scenario> {
        let mut model: Value =
            read_yaml(&scenario_dir.join("scenario.yaml"))?.context("scenario.yaml is missing")?;
        let name = model
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                scenario_dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .context("the scenario has no name")?;
        let actions: BTreeMap<String, Vec<Patch>> =
            read_yaml(&scenario_dir.join("actions.yaml"))?.unwrap_or_default();

        let library: Rules = read_yaml(&templates_dir.join("rules.yaml"))?.unwrap_or_default();
        let own: Rules = read_yaml(&scenario_dir.join("rules.yaml"))?.unwrap_or_default();
        let rules = merge_rules(library, own);
        rules.validate()?;

        validate_sap_instances(&model)?;
        fill_identities(&mut model, salt.unwrap_or(&name))?;

        Ok(Scenario {
            name,
            dir: scenario_dir.to_path_buf(),
            model,
            actions,
            rules,
        })
    }
}

fn read_yaml<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let value =
        serde_yaml_ng::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(Some(value))
}

/// A scenario rule replaces the library rule with the same id, in place. Other scenario
/// rules go first, so that they can win over a broad library rule.
fn merge_list<T>(library: Vec<T>, own: Vec<T>, id: impl Fn(&T) -> &str) -> Vec<T> {
    let mut replacements = BTreeMap::new();
    let mut merged = Vec::new();
    for rule in own {
        let key = id(&rule).to_string();
        if library.iter().any(|l| id(l) == key) {
            replacements.insert(key, rule);
        } else {
            merged.push(rule);
        }
    }
    for rule in library {
        match replacements.remove(id(&rule)) {
            Some(replacement) => merged.push(replacement),
            None => merged.push(rule),
        }
    }
    merged
}

fn merge_rules(library: Rules, own: Rules) -> Rules {
    Rules {
        commands: merge_list(library.commands, own.commands, |r| &r.id),
        files: merge_list(library.files, own.files, |r| &r.id),
        soap: merge_list(library.soap, own.soap, |r| &r.id),
        metadata: merge_list(library.metadata, own.metadata, |r| &r.id),
    }
}

fn fill_identities(model: &mut Value, salt: &str) -> Result<()> {
    if let Some(hosts) = model.get_mut("hosts").and_then(Value::as_array_mut) {
        for host in hosts {
            let name = host
                .get("name")
                .and_then(Value::as_str)
                .context("a host has no name")?
                .to_string();
            if host.get("machine_id").is_none() {
                host["machine_id"] = Value::from(machine_id(salt, &name));
            }
        }
    }
    if let Some(cluster) = model.get_mut("cluster") {
        if !cluster.is_object() {
            bail!("cluster must be a map");
        }
        if cluster.get("authkey_hex").is_none() {
            let name = cluster
                .get("name")
                .and_then(Value::as_str)
                .context("the cluster has no name")?
                .to_string();
            cluster["authkey_hex"] = Value::from(hex::encode(authkey(salt, &name)));
        }
    }
    // Web keys a HANA database by its landscape id. Without a pinned one, every salt gets
    // its own database, so a spec that stops an instance does not change another spec's
    // database health.
    if let Some(hana) = model.get_mut("hana") {
        if !hana.is_object() {
            bail!("hana must be a map");
        }
        if hana.get("landscape_id").is_none() {
            let sid = hana
                .get("sid")
                .and_then(Value::as_str)
                .context("hana has no sid")?
                .to_string();
            hana["landscape_id"] = Value::from(landscape_id(salt, &sid));
        }
    }
    Ok(())
}

/// `fakehost` builds a socket path from each instance number, so only two digits are allowed.
fn validate_sap_instances(model: &Value) -> Result<()> {
    let hosts = model.get("hosts").and_then(Value::as_array);
    for host in hosts.into_iter().flatten() {
        let Some(instances) = host.get("sap_instances") else {
            continue;
        };
        let name = host.get("name").and_then(Value::as_str).unwrap_or("?");
        let list = instances
            .as_array()
            .with_context(|| format!("host {name}: sap_instances must be a list"))?;
        for instance in list {
            let valid = instance
                .as_str()
                .is_some_and(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit()));
            if !valid {
                bail!(
                    "host {name}: sap_instances must hold two-digit strings like \"00\" (quote them in YAML), got {instance}"
                );
            }
        }
    }
    Ok(())
}
