// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Loading a scenario folder.

use crate::actions::{self, ActionDef, ActionLibrary, Staged};
use crate::identity::{authkey, landscape_id, machine_id};
use crate::model::{After, Change, Patch, Rules, Scenario};
use crate::render::{self, RenderContext};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

impl Scenario {
    /// Reads `scenario.yaml`, the optional `actions.yaml`, and the rules of the library
    /// merged with the rules of the scenario. The library rules are `templates_dir/rules.yaml`
    /// followed by `templates_dir/rules/*.yaml` in file name order; two rules with the same
    /// id there are an error. Library actions (`templates_dir/actions/library/*.yaml`) used
    /// by `actions.yaml` are expanded here. The salt for the generated identities defaults
    /// to the scenario name. The baselines that `scenario.yaml` lists (`baselines: [kvm]`)
    /// merge under the scenario's own values, see [`apply_baselines`].
    pub fn load(scenario_dir: &Path, templates_dir: &Path, salt: Option<&str>) -> Result<Scenario> {
        let mut model: Value = read_yaml(&scenario_dir.join("scenario.yaml"))?
            .context("scenario.yaml is missing or empty")?;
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
        let actions_file = scenario_dir.join("actions.yaml");
        let definitions: BTreeMap<String, ActionDef> =
            read_yaml(&actions_file)?.unwrap_or_default();
        let action_library = ActionLibrary::load(templates_dir)?;

        let library = library_rules(templates_dir)?;
        let own: Rules = read_yaml(&scenario_dir.join("rules.yaml"))?.unwrap_or_default();
        let rules = merge_rules(library, own);
        rules.validate()?;

        apply_baselines(&mut model, templates_dir)?;
        validate_sap_instances(&model)?;
        crate::agent::validate(&model)?;
        fill_identities(&mut model, salt.unwrap_or(&name))?;

        for (action, definition) in &definitions {
            if let ActionDef::Use(use_action) = definition {
                action_library
                    .check_use(use_action)
                    .with_context(|| format!("action {action:?} in {}", actions_file.display()))?;
            }
        }
        check_effects(&rules, &action_library)?;

        Ok(Scenario {
            name,
            dir: scenario_dir.to_path_buf(),
            library: action_library,
            actions: definitions,
            model,
            rules,
        })
    }

    /// Like [`Scenario::action_patches`], and keeps the library patches with `after` for
    /// later (see [`crate::deferred`]).
    pub fn action_staged(&self, name: &str, model: &Value) -> Result<Option<Staged>> {
        match self.actions.get(name) {
            None => Ok(None),
            Some(ActionDef::Patches(patches)) => Ok(Some(Staged {
                now: patches.clone(),
                later: Vec::new(),
            })),
            Some(ActionDef::Use(use_action)) => self
                .library
                .expand_staged(&use_action.action, &use_action.with, model)
                .map(Some),
        }
    }

    /// The patches of the named action, expanded against `model` when it uses the library.
    /// `None` when the scenario has no action with that name.
    pub fn action_patches(&self, name: &str, model: &Value) -> Result<Option<Vec<Patch>>> {
        match self.actions.get(name) {
            None => Ok(None),
            Some(ActionDef::Patches(patches)) => Ok(Some(patches.clone())),
            Some(ActionDef::Use(use_action)) => self
                .library
                .expand(&use_action.action, &use_action.with, model)
                .map(Some),
        }
    }
}

/// The uses of the library in rule effects: each names a library action, gives exactly its
/// parameters, and has `with` templates that compile. Every `after` that waits for calls,
/// in a rule effect or a library patch, names a command or SOAP rule.
fn check_effects(rules: &Rules, library: &ActionLibrary) -> Result<()> {
    let commands = rules.commands.iter().map(|r| (&r.id, &r.effects));
    let soap = rules.soap.iter().map(|r| (&r.id, &r.effects));
    let known = |rule: &str| {
        rules.commands.iter().any(|r| r.id == rule) || rules.soap.iter().any(|r| r.id == rule)
    };
    for (id, effects) in commands.chain(soap) {
        for effect in effects {
            if let Change::Use(use_action) = &effect.change {
                library
                    .check_use(use_action)
                    .and_then(|()| {
                        use_action
                            .with
                            .values()
                            .try_for_each(actions::check_templates)
                    })
                    .with_context(|| format!("rule {id:?}: an effect"))?;
            }
            if let Some(After::Calls { rule, .. }) = &effect.after
                && !known(rule)
            {
                bail!(
                    "rule {id:?}: an effect waits for calls of {rule:?}, which is no command or SOAP rule"
                );
            }
        }
    }
    for (action, rule) in library.after_rules() {
        if !known(rule) {
            bail!(
                "library action {action:?}: a patch waits for calls of {rule:?}, which is no command or SOAP rule"
            );
        }
    }
    Ok(())
}

/// `None` for a missing file, and for an empty one (comments only), so that a new rules
/// file can start with just its header.
pub(crate) fn read_yaml<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_yaml_ng::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// The `*.yaml` files of `dir` in file name order, without dotfiles. A missing folder has
/// none.
pub(crate) fn yaml_files(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        let visible = !entry.file_name().to_string_lossy().starts_with('.');
        if visible && path.is_file() && path.extension().is_some_and(|ext| ext == "yaml") {
            files.push(path);
        }
    }
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    Ok(files)
}

/// `templates_dir/rules.yaml` if it exists, then `templates_dir/rules/*.yaml` in file name
/// order. A rule id is unique across all of them, whatever the kind of rule (commands,
/// files, SOAP and metadata).
fn library_rules(templates_dir: &Path) -> Result<Rules> {
    let mut files = Vec::new();
    let single = templates_dir.join("rules.yaml");
    if single.exists() {
        files.push(single);
    }
    files.extend(yaml_files(&templates_dir.join("rules"))?);

    let mut merged = Rules::default();
    let mut seen: BTreeMap<String, PathBuf> = BTreeMap::new();
    for file in files {
        let rules: Rules = read_yaml(&file)?.unwrap_or_default();
        let ids = rules
            .commands
            .iter()
            .map(|r| &r.id)
            .chain(rules.files.iter().map(|r| &r.id))
            .chain(rules.soap.iter().map(|r| &r.id))
            .chain(rules.metadata.iter().map(|r| &r.id));
        for id in ids {
            if let Some(first) = seen.insert(id.clone(), file.clone()) {
                if first == file {
                    bail!("rule id {id:?} appears twice in {}", file.display());
                }
                bail!(
                    "rule id {id:?} is in both {} and {}",
                    first.display(),
                    file.display()
                );
            }
        }
        merged.commands.extend(rules.commands);
        merged.files.extend(rules.files);
        merged.soap.extend(rules.soap);
        merged.metadata.extend(rules.metadata);
    }
    Ok(merged)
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

/// A model fragment with the best-practice values of one environment, in
/// `templates_dir/baselines/<name>.yaml`: `host` merges into every host of the scenario,
/// `cluster` into every cluster.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    host: Option<Value>,
    cluster: Option<Value>,
}

/// Merges the baselines that the model lists under `baselines`, then removes that list.
///
/// A baseline describes a cluster type or the provider of a cluster: its `host` fragment
/// goes to each host that is a node of a cluster, its `cluster` fragment to each cluster.
/// For each of them, the fragments merge in list order, a later one wins, and the scenario
/// wins over all of them. Maps merge deeply, any other value replaces. Text values are
/// templates, rendered for each host with `host` (the host as the scenario writes it),
/// `cluster` and `model`, and for each cluster with `cluster` and `model`. A text that is a
/// single expression keeps the type of its value.
fn apply_baselines(model: &mut Value, templates_dir: &Path) -> Result<()> {
    let Some(list) = model.as_object_mut().and_then(|m| m.remove("baselines")) else {
        return Ok(());
    };
    let names: Vec<String> =
        serde_json::from_value(list).context("`baselines` must be a list of names")?;
    let mut baselines = Vec::new();
    for name in names {
        let safe = !name.starts_with('.')
            && !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
        if !safe {
            bail!("baseline {name:?}: a name has only letters, digits, `.`, `_` and `-`");
        }
        let path = templates_dir.join("baselines").join(format!("{name}.yaml"));
        let baseline: Baseline = read_yaml(&path)
            .with_context(|| format!("baseline {name:?}"))?
            .with_context(|| format!("unknown baseline {name:?}: {} is missing", path.display()))?;
        baselines.push((name, baseline));
    }
    if baselines.is_empty() {
        return Ok(());
    }
    let env = render::environment()?;
    let scenario = model.clone();
    let counters = BTreeMap::new();
    let nodes: Vec<&str> = scenario
        .get("clusters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| c.get("nodes").and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if let Some(hosts) = model.get_mut("hosts").and_then(Value::as_array_mut) {
        for host in hosts.iter_mut() {
            let label = host
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_string();
            if !nodes.contains(&label.as_str()) {
                continue;
            }
            let ctx = render::template_context(&RenderContext {
                model: &scenario,
                host,
                args: &[],
                counters: &counters,
                extra: Value::Null,
            });
            let fragments = baselines.iter().filter_map(|(name, b)| {
                b.host.as_ref().map(|fragment| {
                    actions::render_tree(&env, fragment, &ctx)
                        .with_context(|| format!("baseline {name:?}, host {label:?}"))
                })
            });
            *host = layered(fragments, host.clone())?;
        }
    }
    if let Some(clusters) = model.get_mut("clusters").and_then(Value::as_array_mut) {
        for cluster in clusters.iter_mut() {
            let label = cluster
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_string();
            let ctx = render::cluster_context(&scenario, cluster);
            let fragments = baselines.iter().filter_map(|(name, b)| {
                b.cluster.as_ref().map(|fragment| {
                    actions::render_tree(&env, fragment, &ctx)
                        .with_context(|| format!("baseline {name:?}, cluster {label:?}"))
                })
            });
            *cluster = layered(fragments, cluster.clone())?;
        }
    }
    Ok(())
}

/// The fragments merged in order, then `top` merged over them.
fn layered(fragments: impl Iterator<Item = Result<Value>>, top: Value) -> Result<Value> {
    let mut merged = Value::Object(serde_json::Map::new());
    for fragment in fragments {
        merge_into(&mut merged, fragment?);
    }
    merge_into(&mut merged, top);
    Ok(merged)
}

/// Deep merge: maps merge key by key, anything else replaces.
fn merge_into(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) => {
            for (key, value) in over {
                match base.get_mut(&key) {
                    Some(slot) => merge_into(slot, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (slot, over) => *slot = over,
    }
}

/// Fills what the scenario does not pin: each host's `machine_id`, each cluster's
/// `authkey_hex`, and the `landscape_id` of each host's HANA database (`sap.hana`).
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
            // Web keys a HANA database by its landscape id. Without a pinned one, every salt
            // gets its own database, so a spec that stops an instance does not change another
            // spec's database health. The hosts of one database share the id through the sid.
            if let Some(hana) = host.get_mut("sap").and_then(|sap| sap.get_mut("hana")) {
                if !hana.is_object() {
                    bail!("host {name}: sap.hana must be a map");
                }
                if hana.get("landscape_id").is_none() {
                    let sid = hana
                        .get("sid")
                        .and_then(Value::as_str)
                        .with_context(|| {
                            format!("host {name}: sap.hana has no sid and no landscape_id")
                        })?
                        .to_string();
                    hana["landscape_id"] = Value::from(landscape_id(salt, &sid));
                }
            }
        }
    }
    if let Some(clusters) = model.get_mut("clusters") {
        let clusters = clusters.as_array_mut().context("clusters must be a list")?;
        for cluster in clusters {
            if !cluster.is_object() {
                bail!("each cluster must be a map");
            }
            if cluster.get("authkey_hex").is_none() {
                let name = cluster
                    .get("name")
                    .and_then(Value::as_str)
                    .context("a cluster has no name")?
                    .to_string();
                cluster["authkey_hex"] = Value::from(hex::encode(authkey(salt, &name)));
            }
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
