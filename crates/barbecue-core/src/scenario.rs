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
    /// merge under the scenario's own values, see [`apply_baselines`]. The sibling folders
    /// that `include` lists add their hosts and clusters, see [`include_bases`].
    pub fn load(scenario_dir: &Path, templates_dir: &Path, salt: Option<&str>) -> Result<Scenario> {
        let scenario_dir = &resolved(scenario_dir);
        let (name, mut model, includes) = read_scenario(scenario_dir)?;
        let actions_file = scenario_dir.join("actions.yaml");
        let definitions: BTreeMap<String, ActionDef> =
            read_yaml(&actions_file)?.unwrap_or_default();
        let action_library = ActionLibrary::load(templates_dir)?;

        let library = library_rules(templates_dir)?;
        let own: Rules = read_yaml(&scenario_dir.join("rules.yaml"))?.unwrap_or_default();
        let rules = merge_rules(library, own);
        rules.validate()?;

        let salt = salt.unwrap_or(&name);
        prepare(&mut model, templates_dir, salt)?;
        include_bases(
            &mut model,
            scenario_dir,
            &name,
            templates_dir,
            salt,
            &includes,
        )?;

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

/// One item of `include` in `scenario.yaml`: a sibling scenario folder whose hosts and
/// clusters join the fleet, with their agents paused unless `paused: false`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Include {
    scenario: String,
    #[serde(default = "paused_by_default")]
    paused: bool,
}

fn paused_by_default() -> bool {
    true
}

/// The absolute path of a scenario folder, so that `.` and a relative path have a parent
/// (the folder of the includes) and a name, as an absolute path does. A path that does not
/// resolve stays as it is: the read of its `scenario.yaml` then fails with it.
fn resolved(dir: &Path) -> PathBuf {
    dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf())
}

/// `scenario.yaml` of a folder: the scenario name (the `name` key, else the folder name),
/// the model without `include`, and the includes.
fn read_scenario(dir: &Path) -> Result<(String, Value, Vec<Include>)> {
    let file = dir.join("scenario.yaml");
    let mut model: Value =
        read_yaml(&file)?.with_context(|| format!("{} is missing or empty", file.display()))?;
    let name = model
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
        .context("the scenario has no name")?;
    let includes = match model.as_object_mut().and_then(|m| m.remove("include")) {
        None => Vec::new(),
        Some(list) => serde_json::from_value(list).with_context(|| {
            format!(
                "{}: `include` must be a list like [{{scenario: <folder>, paused: true}}]",
                file.display()
            )
        })?,
    };
    Ok((name, model, includes))
}

/// The name of the scenario in `scenario_dir` (the salt that its identities default to) and
/// the names of its hosts, then those of the folders that it includes, from the
/// `scenario.yaml` files alone. It reads no template and checks nothing more:
/// [`Scenario::load`] does that.
pub fn host_names(scenario_dir: &Path) -> Result<(String, Vec<String>)> {
    let scenario_dir = &resolved(scenario_dir);
    let names = |model: &Value| -> Vec<String> {
        model
            .get("hosts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|h| h.get("name").and_then(Value::as_str).map(str::to_string))
            .collect()
    };
    let (name, model, includes) = read_scenario(scenario_dir)?;
    let mut hosts = names(&model);
    let parent = scenario_dir.parent().unwrap_or(Path::new(""));
    for include in &includes {
        let (_, included, _) = read_scenario(&parent.join(&include.scenario))
            .with_context(|| format!("include {:?} of {name}", include.scenario))?;
        hosts.extend(names(&included));
    }
    Ok((name, hosts))
}

/// The model of one folder as a stack holds it: baselines merged, checked, and the
/// identities that it does not pin filled from `salt`.
fn prepare(model: &mut Value, templates_dir: &Path, salt: &str) -> Result<()> {
    apply_baselines(model, templates_dir)?;
    validate_sap_instances(model)?;
    crate::agent::validate(model)?;
    fill_identities(model, salt)
}

/// Appends the hosts and clusters of each folder that `include` lists, in list order.
///
/// - An include is a sibling folder of `scenario_dir`. It loads as it does alone, with its
///   own baselines, and its own name as the salt for the identities that it does not pin. A
///   `salt` other than the fleet's name (a spec's salt) gives it `<salt>/<its name>`, so that
///   two specs never share its hosts and two bases never share a generated identity. Its
///   actions, rules and templates stay out of the fleet.
/// - Its hosts get `agent.running: false` unless `paused: false`.
/// - Its host IPs move up by the number of hosts that come before it in the fleet. An
///   imported folder numbers its hosts from 172.31.0.11, so a fleet of imported folders
///   numbers them on, as one import of all the folders does (the `demo` union).
/// - A host name, cluster name or host IP that two scenarios of the fleet hold is an error.
///   So is an include that includes, and a folder listed twice.
fn include_bases(
    model: &mut Value,
    scenario_dir: &Path,
    name: &str,
    templates_dir: &Path,
    salt: &str,
    includes: &[Include],
) -> Result<()> {
    if includes.is_empty() {
        return Ok(());
    }
    let own = scenario_dir
        .file_name()
        .map_or_else(|| name.to_string(), |n| n.to_string_lossy().into_owned());
    let parent = scenario_dir.parent().unwrap_or(Path::new(""));
    let mut seen = FleetNames::default();
    seen.add(&own, model, 0)?;
    let mut listed: Vec<&str> = Vec::new();
    for include in includes {
        let folder = include.scenario.as_str();
        if !plain_name(folder) {
            bail!(
                "include {folder:?} of {own}: name a sibling folder, with only letters, digits, `.`, `_` and `-`"
            );
        }
        if listed.contains(&folder) {
            bail!("{own} lists include {folder:?} twice");
        }
        listed.push(folder);
        let context = || format!("include {folder:?} of {own}");
        let (included_name, mut included, nested) =
            read_scenario(&parent.join(folder)).with_context(context)?;
        if !included.is_object() {
            bail!("include {folder:?} of {own}: its scenario.yaml must be a map");
        }
        if !nested.is_empty() {
            bail!("include {folder:?} of {own} has includes of its own: includes do not nest");
        }
        let included_salt = if salt == name {
            included_name
        } else {
            format!("{salt}/{included_name}")
        };
        prepare(&mut included, templates_dir, &included_salt).with_context(context)?;

        let fleet = model
            .as_object_mut()
            .context("scenario.yaml must be a map")?;
        let before = fleet
            .get("hosts")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let mut hosts = match included.get_mut("hosts").map(Value::take) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(hosts)) => hosts,
            Some(_) => bail!("include {folder:?} of {own}: hosts must be a list"),
        };
        for host in &mut hosts {
            let label = host
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_string();
            if let Some(ip) = host.get("ip").and_then(Value::as_str) {
                host["ip"] = Value::from(
                    moved_ip(ip, before)
                        .with_context(|| format!("include {folder:?} of {own}: host {label}"))?,
                );
            }
            if include.paused {
                let agent = host
                    .as_object_mut()
                    .with_context(|| format!("include {folder:?} of {own}: a host is no map"))?
                    .entry("agent")
                    .or_insert_with(|| Value::Object(serde_json::Map::new()));
                agent
                    .as_object_mut()
                    .with_context(|| {
                        format!("include {folder:?} of {own}: host {label}: agent must be a map")
                    })?
                    .insert("running".into(), Value::Bool(false));
            }
        }
        included["hosts"] = Value::Array(hosts);
        seen.add(folder, &included, before)?;
        for key in ["hosts", "clusters"] {
            let Some(Value::Array(items)) = included.get_mut(key).map(Value::take) else {
                continue;
            };
            let slot = fleet.entry(key).or_insert_with(|| Value::Array(Vec::new()));
            if slot.is_null() {
                *slot = Value::Array(Vec::new());
            }
            slot.as_array_mut()
                .with_context(|| format!("{own}: {key} must be a list"))?
                .extend(items);
        }
    }
    Ok(())
}

/// `ip` moved up by `by` addresses.
fn moved_ip(ip: &str, by: usize) -> Result<String> {
    let addr: std::net::Ipv4Addr = ip
        .parse()
        .with_context(|| format!("ip {ip:?} is not an IPv4 address"))?;
    let moved = u32::try_from(by)
        .ok()
        .and_then(|by| u32::from(addr).checked_add(by))
        .with_context(|| format!("ip {ip} moved up by {by} is past 255.255.255.255"))?;
    Ok(std::net::Ipv4Addr::from(moved).to_string())
}

/// The host names, cluster names and host IPs of a fleet, with the scenario of each.
#[derive(Default)]
struct FleetNames {
    hosts: BTreeMap<String, String>,
    clusters: BTreeMap<String, String>,
    /// IP to scenario and host.
    ips: BTreeMap<String, (String, String)>,
}

impl FleetNames {
    /// Adds the names of `scenario`, whose IPs moved up by `moved`. A value that another
    /// scenario holds is an error. Within one folder the folder's own checks apply.
    fn add(&mut self, scenario: &str, model: &Value, moved: usize) -> Result<()> {
        let items = |key: &str| {
            model
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
        };
        let text =
            |item: &Value, key: &str| item.get(key).and_then(Value::as_str).map(str::to_string);
        for host in items("hosts") {
            let Some(name) = text(host, "name") else {
                continue;
            };
            if let Some(first) = self.hosts.get(&name).filter(|s| *s != scenario) {
                bail!(
                    "host {name:?} is in both scenarios {first:?} and {scenario:?}: a fleet has one host per name"
                );
            }
            self.hosts.insert(name.clone(), scenario.to_string());
            let Some(ip) = text(host, "ip") else {
                continue;
            };
            if let Some((first, other)) = self.ips.get(&ip).filter(|(s, _)| s != scenario) {
                let how = if moved > 0 {
                    format!(
                        ", its IP in {scenario} moved up by the {moved} hosts before it in the fleet"
                    )
                } else {
                    String::new()
                };
                bail!(
                    "IP address {ip} is in both scenarios {first:?} (host {other}) and {scenario:?} (host {name}{how})"
                );
            }
            self.ips.insert(ip, (scenario.to_string(), name));
        }
        for cluster in items("clusters") {
            let Some(name) = text(cluster, "name") else {
                continue;
            };
            if let Some(first) = self.clusters.get(&name).filter(|s| *s != scenario) {
                bail!(
                    "cluster {name:?} is in both scenarios {first:?} and {scenario:?}: a fleet has one cluster per name"
                );
            }
            self.clusters.insert(name, scenario.to_string());
        }
        Ok(())
    }
}

/// A file or folder name with only letters, digits, `.`, `_` and `-`, that does not start
/// with `.`.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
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
/// `cluster` into every cluster. `per_sid` is a host fragment rendered once for each SAP
/// system of the host, see [`host_sids`].
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    host: Option<Value>,
    per_sid: Option<Value>,
    cluster: Option<Value>,
}

/// `model` with its baselines merged, as `Scenario::load` merges them: what a stack holds
/// for a scenario with this model.
pub fn with_baselines(model: &Value, templates_dir: &Path) -> Result<Value> {
    let mut model = model.clone();
    apply_baselines(&mut model, templates_dir)?;
    Ok(model)
}

/// Merges the baselines into the hosts and clusters of the model.
///
/// A scenario that lists `baselines` gets those, in list order, for every cluster and every
/// node of a cluster; the list is removed from the model. A scenario without the list (an
/// imported one) gets, for each cluster with a CIB tree, the baselines of that cluster's
/// environment, see [`environment_baselines`]; they go to that cluster and its nodes.
///
/// A baseline describes a cluster type or the provider of a cluster. For each host or
/// cluster, the fragments merge in list order, a later one wins, and the scenario wins over
/// all of them. Maps merge deeply, any other value replaces. Text values are templates,
/// rendered for each host with `host` (the host as the scenario writes it), `cluster` and
/// `model`, and for each cluster with `cluster` and `model`. A text that is a single
/// expression keeps the type of its value. The `per_sid` fragment also sees `sid`.
fn apply_baselines(model: &mut Value, templates_dir: &Path) -> Result<()> {
    let listed = model.as_object_mut().and_then(|m| m.remove("baselines"));
    let scenario = model.clone();
    let clusters: Vec<&Value> = scenario
        .get("clusters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .collect();
    let mut loaded: BTreeMap<String, Baseline> = BTreeMap::new();
    // For each cluster: the names of its baselines.
    let plan: Vec<Vec<String>> = match listed {
        Some(list) => {
            let names: Vec<String> =
                serde_json::from_value(list).context("`baselines` must be a list of names")?;
            // A listed baseline must load, even with no cluster to merge it into.
            for name in &names {
                if !loaded.contains_key(name) {
                    loaded.insert(name.clone(), load_baseline(templates_dir, name)?);
                }
            }
            vec![names; clusters.len()]
        }
        None => clusters
            .iter()
            .map(|cluster| {
                environment_baselines(&scenario, cluster)
                    .into_iter()
                    .filter(|name| {
                        // A provider without a baseline (bare metal, xen) gets none.
                        templates_dir
                            .join("baselines")
                            .join(format!("{name}.yaml"))
                            .is_file()
                    })
                    .collect()
            })
            .collect(),
    };
    for name in plan.iter().flatten() {
        if !loaded.contains_key(name) {
            loaded.insert(name.clone(), load_baseline(templates_dir, name)?);
        }
    }
    if loaded.is_empty() {
        return Ok(());
    }
    let env = render::environment()?;
    let counters = BTreeMap::new();
    // The baselines of each node: those of its cluster.
    let mut node_plan: BTreeMap<&str, &[String]> = BTreeMap::new();
    for (cluster, names) in clusters.iter().zip(&plan) {
        let nodes = cluster.get("nodes").and_then(Value::as_array);
        for node in nodes.into_iter().flatten().filter_map(Value::as_str) {
            node_plan.entry(node).or_insert(names);
        }
    }
    if let Some(hosts) = model.get_mut("hosts").and_then(Value::as_array_mut) {
        for host in hosts.iter_mut() {
            let label = host
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_string();
            let Some(names) = node_plan.get(label.as_str()) else {
                continue;
            };
            let ctx = render::template_context(&RenderContext {
                model: &scenario,
                converted_model: None,
                host,
                args: &[],
                counters: &counters,
                extra: Value::Null,
            });
            let sids = host_sids(host);
            let fragments = names.iter().map(|name| {
                host_fragment(&env, &loaded[name], &ctx, &sids)
                    .with_context(|| format!("baseline {name:?}, host {label:?}"))
            });
            *host = layered(fragments, host.clone())?;
        }
    }
    if let Some(model_clusters) = model.get_mut("clusters").and_then(Value::as_array_mut) {
        for (cluster, names) in model_clusters.iter_mut().zip(&plan) {
            let label = cluster
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_string();
            let ctx = render::cluster_context(&scenario, cluster);
            let fragments = names.iter().filter_map(|name| {
                loaded[name].cluster.as_ref().map(|fragment| {
                    actions::render_tree(&env, fragment, &ctx)
                        .with_context(|| format!("baseline {name:?}, cluster {label:?}"))
                })
            });
            *cluster = layered(fragments, cluster.clone())?;
        }
    }
    Ok(())
}

fn load_baseline(templates_dir: &Path, name: &str) -> Result<Baseline> {
    if !plain_name(name) {
        bail!("baseline {name:?}: a name has only letters, digits, `.`, `_` and `-`");
    }
    let path = templates_dir.join("baselines").join(format!("{name}.yaml"));
    read_yaml(&path)
        .with_context(|| format!("baseline {name:?}"))?
        .with_context(|| format!("unknown baseline {name:?}: {} is missing", path.display()))
}

/// The host fragment of one baseline: `host`, then the renders of `per_sid` for each SID
/// merged over it. The renders of `per_sid` merge with each other like maps, and their lists
/// join (each item once).
fn host_fragment(
    env: &minijinja::Environment<'static>,
    baseline: &Baseline,
    ctx: &minijinja::Value,
    sids: &[String],
) -> Result<Value> {
    let mut fragment = match &baseline.host {
        Some(host) => actions::render_tree(env, host, ctx)?,
        None => Value::Object(serde_json::Map::new()),
    };
    if let Some(per_sid) = &baseline.per_sid {
        let mut joined = Value::Object(serde_json::Map::new());
        for sid in sids {
            let sid_ctx = minijinja::context! { sid => sid, ..ctx.clone() };
            let rendered = actions::render_tree(env, per_sid, &sid_ctx)
                .with_context(|| format!("per_sid, sid {sid:?}"))?;
            join_into(&mut joined, rendered);
        }
        merge_into(&mut fragment, joined);
    }
    Ok(fragment)
}

/// The SAP systems of a host: `sap.hana.sid`, then each `sap.instances[].sid`, then each
/// `sap.systems[].sid` (an imported host), each SID once.
pub fn host_sids(host: &Value) -> Vec<String> {
    let sap = host.get("sap");
    let hana = sap.and_then(|s| s.pointer("/hana/sid")).into_iter();
    let listed = |key: &str| {
        sap.and_then(|s| s.get(key))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| item.get("sid"))
    };
    let mut sids: Vec<String> = Vec::new();
    for sid in hana
        .chain(listed("instances"))
        .chain(listed("systems"))
        .filter_map(Value::as_str)
    {
        if !sids.iter().any(|s| s == sid) {
            sids.push(sid.to_string());
        }
    }
    sids
}

/// The baselines of the environment of an imported cluster, as web 3.2.0 detects it from
/// the cluster discovery (`lib/trento/discovery/payloads/cluster/cluster_discovery_payload.ex`):
///
/// - the provider: the `cloud.provider` of the first node that has one;
/// - the type, read from the cluster's CIB tree (`cib`): a cluster property ending in
///   `_glob_topology` (SAPHanaSR-angi) gives `hana-scale-up-angi` for `ScaleUp` and
///   `hana-scale-out-angi` for `ScaleOut`. Else a `SAPHanaTopology` primitive with a
///   `SAPHana` primitive gives `hana-scale-up`, with a `SAPHanaController` primitive
///   `hana-scale-out`. Else an even number (two or more) of `SAPInstance` primitives whose
///   id does not hold `HDB` gives `ascs-ers`.
///
/// A cluster without a CIB tree (a hand-made one) has no environment here.
pub fn environment_baselines(model: &Value, cluster: &Value) -> Vec<String> {
    let Some(cib) = cluster.get("cib") else {
        return Vec::new();
    };
    let mut names = Vec::new();
    let nodes: Vec<&str> = cluster
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let provider = model
        .get("hosts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|h| {
            h.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| nodes.contains(&n))
        })
        .find_map(|h| h.pointer("/cloud/provider").and_then(Value::as_str));
    if let Some(provider) = provider {
        names.push(provider.to_string());
    }
    let mut elements = Vec::new();
    tree_elements(cib, &mut elements);
    fn attr<'v>(e: &'v Value, key: &str) -> Option<&'v str> {
        e.get("attrs")?.get(key)?.as_str()
    }
    let topology = elements.iter().find_map(|e| {
        let name = attr(e, "name")?;
        (e.get("tag")? == "nvpair" && name.ends_with("_glob_topology"))
            .then(|| attr(e, "value"))
            .flatten()
    });
    let types: Vec<&str> = elements
        .iter()
        .filter(|e| e.get("tag").and_then(Value::as_str) == Some("primitive"))
        .filter_map(|e| attr(e, "type"))
        .collect();
    let sap_instances = elements
        .iter()
        .filter(|e| {
            e.get("tag").and_then(Value::as_str) == Some("primitive")
                && attr(e, "type") == Some("SAPInstance")
                && attr(e, "id").is_some_and(|id| !id.contains("HDB"))
        })
        .count();
    let has = |t: &str| types.contains(&t);
    let kind = match topology {
        Some("ScaleUp") => Some("hana-scale-up-angi"),
        Some("ScaleOut") => Some("hana-scale-out-angi"),
        _ if has("SAPHanaTopology") && has("SAPHana") => Some("hana-scale-up"),
        _ if has("SAPHanaTopology") && has("SAPHanaController") => Some("hana-scale-out"),
        _ if sap_instances >= 2 && sap_instances % 2 == 0 => Some("ascs-ers"),
        _ => None,
    };
    names.extend(kind.map(str::to_string));
    names
}

/// Every element of an XML tree of the model (`{tag, attrs, children}`), depth first.
fn tree_elements<'v>(tree: &'v Value, out: &mut Vec<&'v Value>) {
    out.push(tree);
    for child in tree
        .get("children")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        tree_elements(child, out);
    }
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

/// Like [`merge_into`], but two lists join: the items of `over` that `base` lacks go after
/// the items of `base`.
fn join_into(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) => {
            for (key, value) in over {
                match base.get_mut(&key) {
                    Some(slot) => join_into(slot, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (Value::Array(base), Value::Array(over)) => {
            for item in over {
                if !base.contains(&item) {
                    base.push(item);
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
