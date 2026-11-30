// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue import --photofinish`: every photofinish entry of web 3.2.0 as a scenario or a
//! named action on one.
//!
//! The input is `photofinish.yaml` in the fixture root, the entries of `.photofinish.toml`
//! as `scripts/import_photofinish.py` copies them: an entry loads whole folders
//! (`directories`) or single files (`files`).
//!
//! - An entry that loads one folder is the scenario of that folder. `demo` loads eight, and
//!   gets one scenario that includes the scenarios of the eight folders.
//! - An entry that loads files is a named action on the scenario that holds their hosts
//!   (healthy-27-node-SAP-cluster when it is one of them): the model difference between
//!   that landscape and the same landscape with the entry's payloads in place, written as
//!   patches. `revert-<entry>` is the difference back.
//!
//! The output is the scenario folders, `photofinish.yaml` (the catalog that `barbecue
//! photofinish` reads: the base scenarios, the action and the regions of each entry), and the
//! specs of specs/photofinish: one per entry, one per transition between two entries on the
//! same payloads, and one per restore entry on a stack with a Trento server.

use super::cluster::dc_of;
use super::ids::{self, IdTables};
use super::patches::model_patches;
use super::{Import, Imported, Options, SPDX, import_with};
use crate::roundtrip::{self, Expected, Fixture};
use anyhow::{Context, Result, bail, ensure};
use barbecue_core::model::Patch;
use barbecue_core::patch;
use barbecue_core::scenario::with_baselines;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

/// The entries of `.photofinish.toml`, in the fixture root.
pub const SOURCE: &str = "photofinish.yaml";
/// The catalog that `barbecue photofinish` reads, in the scenarios root.
pub const CATALOG: &str = "photofinish.yaml";
/// The landscape that the web e2e tests load first: entries prefer it.
const PREFERRED_BASE: &str = "healthy-27-node-SAP-cluster";
/// How long an entry spec waits for the payloads.
const WITHIN: &str = "120s";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceEntry {
    #[serde(default)]
    directories: Vec<String>,
    #[serde(default)]
    files: Vec<String>,
}

/// The catalog of `scenarios/photofinish/photofinish.yaml`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub entries: BTreeMap<String, Entry>,
}

/// One photofinish entry.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// The scenarios whose stack runs the entry. The first one is its own landscape.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bases: Vec<String>,
    /// The named action of the entry, in each base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// The named action that undoes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revert: Option<String>,
    /// The payloads that the entry sets: `<host>:<discovery type>`, `<host>:*` for every
    /// payload of a host, `cluster:<name>` for the payloads of a cluster. An entry replaces an
    /// applied entry that shares a region, as a photofinish file replaces the last payload.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<String>,
    /// The fixture folders that the entry loads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directories: Vec<String>,
    /// The fixture files that the entry loads, relative to the fixture root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Base files that the specs compare too, relative to the fixture root: the payloads that
    /// the entry gives back beyond its own files (`<x>-revert-<y>` gives back those of
    /// `<x>-<y>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    /// What the fake hosts do besides the payloads of the entry, and approximations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Why the entry has no action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_reproducible: Option<String>,
    /// Why web shows no change for the entry although it has an action: agent 3.2.0 does
    /// not report what it changes. `barbecue photofinish` refuses it with this reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_visible: Option<String>,
}

/// What `barbecue photofinish <entry>` does on a stack (see [`Catalog::plan`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The stack resets first: the entry is a whole fleet on its own landscape.
    pub reset: bool,
    /// The patches that give the regions of the entry their base values.
    pub restore: Vec<Patch>,
    /// The named action of the entry.
    pub action: String,
}

impl Catalog {
    pub fn load(path: &Path) -> Result<Catalog> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_yaml_ng::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// The steps of `entry` on a stack of `scenario`, whose model is `live` now and was
    /// `base` after its last reset: the patches that give the regions of the entry their base
    /// values, then the action. What earlier entries set in other regions stays, as with
    /// photofinish, where a file replaces only the last payload of its host and type. The
    /// agents stay as they are: the action starts the agents of its hosts.
    ///
    /// A whole fleet (an entry with `directories`) on its own landscape resets the stack
    /// instead of the patches, and so does a stack whose identities are not the fixture ones.
    pub fn plan(&self, entry: &str, scenario: &str, base: &Value, live: &Value) -> Result<Plan> {
        let found = self
            .entries
            .get(entry)
            .with_context(|| format!("the catalog has no photofinish entry {entry:?}"))?;
        let notes = if found.notes.is_empty() {
            String::new()
        } else {
            format!(" (notes: {})", found.notes.join("; "))
        };
        let Some(action) = &found.action else {
            bail!(
                "entry {entry} is not reproduced, it has no action: {}{notes}",
                found
                    .not_reproducible
                    .as_deref()
                    .unwrap_or("the catalog gives no reason")
            );
        };
        if let Some(reason) = &found.not_visible {
            bail!("entry {entry} is not reproduced, web shows no change: {reason}{notes}");
        }
        if !found.bases.iter().any(|b| b == scenario) {
            bail!(
                "entry {entry} runs on {}, and the stack runs {scenario}: start a stack with \
                 `barbecue up --scenario scenarios/photofinish/{}`",
                found.bases.join(" or "),
                found.bases.first().map_or("", String::as_str)
            );
        }
        // A whole fleet on its own landscape: a reset gives every value its base value. On a
        // landscape that holds other fleets (demo), a reset would pause them too. A stack
        // whose identities are not the fixture ones (a spec with salted identities ran on it)
        // resets as well: the entries need the fixture IDs.
        let fleet = !found.directories.is_empty()
            && found.bases.first().map(String::as_str) == Some(scenario);
        if fleet || identities(live) != identities(base) {
            return Ok(Plan {
                reset: true,
                restore: Vec::new(),
                action: action.clone(),
            });
        }
        let restore = model_patches(live, base)?
            .into_iter()
            .filter(|p| {
                region_of(p)
                    .is_some_and(|r| found.regions.iter().any(|mine| region_overlap(mine, &r)))
            })
            .collect();
        Ok(Plan {
            reset: false,
            restore,
            action: action.clone(),
        })
    }
}

impl Entry {
    /// Whether two entries set one payload: then the later one replaces the earlier one.
    pub fn overlaps(&self, other: &Entry) -> bool {
        self.regions
            .iter()
            .any(|a| other.regions.iter().any(|b| region_overlap(a, b)))
    }
}

/// The values of a model that the agents hash into IDs: the forced agent ID and the machine
/// ID of each host, the authkey of each cluster.
fn identities(model: &Value) -> Vec<Option<&Value>> {
    let list = |key: &str| {
        model
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    };
    list("hosts")
        .flat_map(|h| [h.pointer("/agent/force_id"), h.get("machine_id")])
        .chain(list("clusters").map(|c| c.get("authkey_hex")))
        .collect()
}

fn region_overlap(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    // `cluster:<name>` is the one region that does not start with a host name.
    let host_wide = |wide: &str, narrow: &str| {
        wide.strip_suffix(":*").is_some_and(|host| {
            host != "cluster"
                && narrow
                    .strip_prefix(host)
                    .is_some_and(|rest| rest.starts_with(':'))
        })
    };
    host_wide(a, b) || host_wide(b, a)
}

/// Everything that `barbecue import --photofinish` writes.
#[derive(Debug)]
pub struct Generated {
    /// Scenario name and its files.
    pub scenarios: Vec<(String, Imported)>,
    /// `photofinish.yaml` of the scenarios root.
    pub catalog: String,
    /// Spec files, relative to the specs root.
    pub specs: Vec<(PathBuf, String)>,
}

/// One base scenario: a folder, or the folders of `demo`.
struct Base {
    name: String,
    folders: Vec<String>,
    fixtures: Vec<Fixture>,
    import: Import,
    /// Fixture agent ID to model host name.
    host_of_agent: BTreeMap<String, String>,
    /// Fixture agent ID to the host name of its payload (what crm_mon calls the node).
    hostname_of_agent: BTreeMap<String, String>,
    /// Fixture cluster `Id` to model cluster name.
    cluster_names: BTreeMap<String, String>,
    tables: IdTables,
    /// The model with its baselines, as a stack loads it: the actions are its differences.
    baselined: Value,
    /// The template library, for the baselines.
    templates: PathBuf,
    /// SAP instance numbers per host that entries add: their sockets exist from the start.
    extra_instances: BTreeMap<String, BTreeSet<String>>,
    entries: BTreeMap<String, Vec<Expected>>,
    /// `(action name, comment, patches)`.
    actions: Vec<(String, String, Vec<Patch>)>,
}

impl Base {
    /// A landscape of several folders (demo) starts with every agent paused: an entry starts
    /// the agents of its hosts, so web sees only the hosts of the entries loaded so far.
    fn new(
        name: &str,
        folders: Vec<String>,
        fixtures: Vec<Fixture>,
        templates: &Path,
    ) -> Result<Base> {
        let options = Options {
            paused: folders.len() > 1,
            ..Options::default()
        };
        let import = import_with(&fixtures, &folders.join(", "), name, &options)?;
        let mut host_of_agent = BTreeMap::new();
        for host in import.model["hosts"].as_array().into_iter().flatten() {
            if let (Some(agent), Some(name)) = (
                host.pointer("/agent/force_id").and_then(Value::as_str),
                host.get("name").and_then(Value::as_str),
            ) {
                host_of_agent.insert(agent.to_string(), name.to_string());
            }
        }
        let hostname_of_agent = fixtures
            .iter()
            .filter(|f| f.discovery_type == "host_discovery")
            .filter_map(|f| {
                let name = f.payload.get("hostname")?.as_str()?;
                Some((f.agent_id.clone(), name.to_string()))
            })
            .collect();
        let mut cluster_names = BTreeMap::new();
        for cluster in import.model["clusters"].as_array().into_iter().flatten() {
            let nodes: Vec<&str> = cluster["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let id = fixtures
                .iter()
                .filter(|f| f.discovery_type == "ha_cluster_discovery")
                .find(|f| {
                    host_of_agent
                        .get(&f.agent_id)
                        .is_some_and(|h| nodes.contains(&h.as_str()))
                        && f.payload.get("Id").is_some()
                })
                .and_then(|f| f.payload["Id"].as_str());
            if let (Some(id), Some(name)) = (id, cluster["name"].as_str()) {
                cluster_names.insert(id.to_string(), name.to_string());
            }
        }
        let mut tables = IdTables::default();
        let conflicts = tables.add(&fixtures, &import.model)?;
        if let Some(conflict) = conflicts.first() {
            bail!("{name}: {conflict}");
        }
        let baselined = with_baselines(&import.model, templates)
            .with_context(|| format!("the baselines of {name}"))?;
        Ok(Base {
            name: name.to_string(),
            folders,
            fixtures,
            import,
            baselined,
            templates: templates.to_path_buf(),
            host_of_agent,
            hostname_of_agent,
            cluster_names,
            tables,
            extra_instances: BTreeMap::new(),
            entries: BTreeMap::new(),
            actions: Vec::new(),
        })
    }

    /// Imports the landscape again with the SAPControl sockets of every SAP instance that the
    /// files of the entries give its hosts.
    fn provision_instances(&mut self, files: &[Fixture]) -> Result<()> {
        let hostnames = self.hosts();
        let mut extra: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for file in files
            .iter()
            .filter(|f| f.discovery_type == "sap_system_discovery")
        {
            let Some(host) = self.host_of_agent.get(&file.agent_id) else {
                continue;
            };
            // The agent sends one system per SID (see `variant`). A file that cannot import
            // fails later, with its entry in the message.
            let mut payload = file.payload.clone();
            merge_same_sid(&mut payload);
            if let Ok(mapped) = super::sap::sap_system_discovery(&payload, host, &hostnames) {
                extra
                    .entry(host.clone())
                    .or_default()
                    .extend(mapped.instances);
            }
        }
        if extra.is_empty() {
            return Ok(());
        }
        let options = Options {
            paused: self.folders.len() > 1,
            extra_instances: extra.clone(),
            ..Options::default()
        };
        self.import = import_with(
            &self.fixtures,
            &self.folders.join(", "),
            &self.name,
            &options,
        )?;
        self.baselined = with_baselines(&self.import.model, &self.templates)?;
        self.extra_instances = extra;
        Ok(())
    }

    fn hosts(&self) -> Vec<String> {
        self.import.model["hosts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|h| h["name"].as_str().map(str::to_string))
            .collect()
    }

    /// The model cluster that holds `host`.
    fn cluster_of(model: &Value, host: &str) -> Option<String> {
        model["clusters"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| {
                c["nodes"]
                    .as_array()
                    .is_some_and(|n| n.iter().any(|h| h == host))
            })
            .and_then(|c| c["name"].as_str().map(str::to_string))
    }

    /// Every payload of every host, and every cluster.
    fn all_regions(&self) -> Vec<String> {
        let hosts = self.hosts().into_iter().map(|h| format!("{h}:*"));
        let clusters = self.import.model["clusters"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["name"].as_str().map(|n| format!("cluster:{n}")));
        hosts.chain(clusters).collect()
    }
}

/// An entry of `files`, resolved against a base.
struct Variant {
    patches: Vec<Patch>,
    revert: Vec<Patch>,
    expected: Vec<Expected>,
    notes: Vec<String>,
    regions: Vec<String>,
    hosts: Vec<String>,
}

/// Reads the entries and imports everything.
pub fn generate(
    fixtures_root: &Path,
    specs_root: &Path,
    scenarios_root: &Path,
    templates: &Path,
) -> Result<Generated> {
    let source_path = fixtures_root.join(SOURCE);
    let text = std::fs::read_to_string(&source_path)
        .with_context(|| format!("reading {}", source_path.display()))?;
    let source: BTreeMap<String, SourceEntry> = serde_yaml_ng::from_str(&text)
        .with_context(|| format!("parsing {}", source_path.display()))?;

    // The bases: one per folder that an entry loads whole, and one per entry that loads more.
    let mut folders: BTreeMap<String, Vec<Fixture>> = BTreeMap::new();
    for entry in source.values() {
        for folder in &entry.directories {
            if !folders.contains_key(folder) {
                folders.insert(
                    folder.clone(),
                    roundtrip::load_fixtures(&fixtures_root.join(folder))?,
                );
            }
        }
    }
    let mut bases: BTreeMap<String, Base> = BTreeMap::new();
    for (folder, fixtures) in &folders {
        bases.insert(
            folder.clone(),
            Base::new(folder, vec![folder.clone()], fixtures.clone(), templates)?,
        );
    }
    // A multi-folder entry (demo) contains the folders: their entries run on it too.
    let mut containers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, entry) in &source {
        if entry.directories.len() > 1 {
            let fixtures: Vec<Fixture> = entry
                .directories
                .iter()
                .flat_map(|f| folders[f].iter().cloned())
                .collect();
            bases.insert(
                name.clone(),
                Base::new(name, entry.directories.clone(), fixtures, templates)?,
            );
            for folder in &entry.directories {
                containers
                    .entry(folder.clone())
                    .or_default()
                    .push(name.clone());
            }
        }
    }
    // fakehost opens the SAPControl sockets at container start: every landscape gets the
    // sockets of the SAP instances that the files of its entries give its hosts.
    let mut files_of_base: BTreeMap<String, Vec<Fixture>> = BTreeMap::new();
    for entry in source.values() {
        let mut files = Vec::new();
        for file in &entry.files {
            let path = fixtures_root.join(file);
            if path.is_file() {
                files.push((file.clone(), roundtrip::load_fixture(&path)?));
            }
        }
        let Some(primary) = primary_base(&files, &bases) else {
            continue;
        };
        let mut runs_on = vec![primary.clone()];
        runs_on.extend(containers.get(&primary).cloned().unwrap_or_default());
        for base in runs_on {
            let list = files_of_base.entry(base).or_default();
            list.extend(files.iter().map(|(_, f)| f.clone()));
        }
    }
    for (name, files) in &files_of_base {
        bases
            .get_mut(name)
            .context("a base")?
            .provision_instances(files)?;
    }
    let reserved = ["revert-", "agent-stop-", "agent-start-"];
    for name in source.keys() {
        ensure!(
            !reserved.iter().any(|r| name.starts_with(r)),
            "entry {name:?} starts like a generated action name"
        );
    }

    let mut catalog = Catalog::default();
    for (name, src) in &source {
        let entry = if !src.directories.is_empty() {
            directory_entry(name, src, &mut bases, &containers)?
        } else {
            file_entry(name, src, fixtures_root, &mut bases, &containers)?
        };
        catalog.entries.insert(name.clone(), entry);
    }

    // `<x>-revert-<y>` reverts `<x>-<y>`: it sets the payloads of that entry too. The agents
    // send again every 10 s, so without it a moved instance would show on two hosts.
    let names: Vec<String> = catalog.entries.keys().cloned().collect();
    for name in names {
        let Some(target) = name
            .split_once("-revert-")
            .map(|(a, b)| format!("{a}-{b}"))
            .filter(|t| catalog.entries.contains_key(t))
        else {
            continue;
        };
        let extra = catalog.entries[&target].regions.clone();
        let entry = catalog.entries.get_mut(&name).context("an entry")?;
        let mut pairs: Vec<(String, String)> = Vec::new();
        for region in extra {
            if !entry.regions.contains(&region) {
                if let Some((host, kind)) = region.split_once(':')
                    && host != "cluster"
                    && kind != "*"
                {
                    pairs.push((host.to_string(), kind.to_string()));
                }
                entry.regions.push(region);
            }
        }
        entry.regions.sort();
        // The specs compare the payloads that it gives back too, as the base folder has them.
        let primary = entry.bases.first().context("a base")?.clone();
        for (host, kind) in &pairs {
            let base = &bases[&primary];
            let file = base
                .fixtures
                .iter()
                .find(|f| {
                    f.discovery_type == *kind && base.host_of_agent.get(&f.agent_id) == Some(host)
                })
                .and_then(|f| f.file.strip_prefix(fixtures_root).ok())
                .map(|f| f.to_string_lossy().into_owned());
            if let Some(file) = file {
                entry.checks.push(file);
            }
        }
        for base_name in entry.bases.clone() {
            let base = bases.get_mut(&base_name).context("a base")?;
            let mut more = base.import.expected_for(&pairs);
            let list = base.entries.entry(name.clone()).or_default();
            list.append(&mut more);
            list.sort();
            list.dedup();
        }
        entry.notes.push(format!(
            "it reverts {target}, as its name says, so it replaces {target} where it applies: \
             the agents send again every 10 s, and the payloads of {target} would stay"
        ));
    }

    for hidden in NOT_VISIBLE {
        let entry = catalog
            .entries
            .get_mut(hidden.entry)
            .with_context(|| format!("no entry {}", hidden.entry))?;
        entry.notes.push(hidden.reason.to_string());
        entry.not_visible = Some(hidden.reason.to_string());
        // ids.yaml lists the difference of the entry with this reason.
        for base_name in &entry.bases {
            let base = bases.get_mut(base_name).context("a base")?;
            let list = base.entries.entry(hidden.entry.to_string()).or_default();
            list.retain(|e| {
                !(e.host == hidden.host
                    && e.discovery_type == hidden.discovery_type
                    && e.path.as_deref() == Some(hidden.path))
            });
            list.push(Expected {
                host: hidden.host.to_string(),
                discovery_type: hidden.discovery_type.to_string(),
                path: Some(hidden.path.to_string()),
                absent: false,
                value: None,
                reason: format!("not reproduced: {}", hidden.reason),
            });
            list.sort();
        }
    }

    // Agent stop and start for every host, before the entries.
    for base in bases.values_mut() {
        let mut agent_actions = Vec::new();
        for host in base.hosts() {
            agent_actions.push((
                format!("agent-stop-{host}"),
                format!("The agent of {host} stops and stays stopped: its heartbeat fails."),
                vec![
                    Patch::Set {
                        path: format!("hosts[name={host}].agent.running"),
                        value: json!(false),
                    },
                    Patch::Set {
                        path: format!("hosts[name={host}].agent.stopped"),
                        value: json!(true),
                    },
                ],
            ));
            agent_actions.push((
                format!("agent-start-{host}"),
                format!("The agent of {host} runs again."),
                vec![
                    agent_start(&host),
                    Patch::Unset {
                        path: format!("hosts[name={host}].agent.stopped"),
                    },
                ],
            ));
        }
        agent_actions.append(&mut base.actions);
        base.actions = agent_actions;
    }

    let mut scenarios = Vec::new();
    for base in bases.values() {
        let ids = base.tables.clone().into_ids(
            &base.name,
            base.import.expected(),
            base.entries.clone(),
        )?;
        let scenario = if base.folders.len() > 1 {
            include_yaml(base)
        } else {
            base.import.scenario.clone()
        };
        scenarios.push((
            base.name.clone(),
            Imported {
                scenario,
                actions: actions_yaml(base)?,
                tui: base.import.tui.clone(),
                ids: ids::ids_yaml(&ids)?,
            },
        ));
    }

    let specs = specs(&catalog, &bases, fixtures_root, specs_root, scenarios_root)?;
    Ok(Generated {
        scenarios,
        catalog: catalog_yaml(&catalog)?,
        specs,
    })
}

fn agent_start(host: &str) -> Patch {
    Patch::Unset {
        path: format!("hosts[name={host}].agent.running"),
    }
}

fn directory_entry(
    name: &str,
    src: &SourceEntry,
    bases: &mut BTreeMap<String, Base>,
    containers: &BTreeMap<String, Vec<String>>,
) -> Result<Entry> {
    let own = if src.directories.len() == 1 {
        src.directories[0].clone()
    } else {
        name.to_string()
    };
    let mut entry_bases = vec![own.clone()];
    if src.directories.len() == 1 {
        entry_bases.extend(containers.get(&own).cloned().unwrap_or_default());
    }
    let regions = bases[&own].all_regions();
    for base_name in &entry_bases {
        let base = bases.get_mut(base_name).context("a base")?;
        let hosts: Vec<String> = bases_hosts_of(base, &src.directories, &own);
        let patches: Vec<Patch> = hosts.iter().map(|h| agent_start(h)).collect();
        base.actions.push((
            name.to_string(),
            format!(
                "Entry {name}: the landscape of {} as imported. Every agent of it runs.",
                src.directories.join(", ")
            ),
            patches,
        ));
    }
    Ok(Entry {
        bases: entry_bases,
        action: Some(name.to_string()),
        revert: None,
        regions,
        directories: src.directories.clone(),
        ..Entry::default()
    })
}

/// The hosts of `folders` in a base: all hosts when the base is the entry's own.
fn bases_hosts_of(base: &Base, folders: &[String], own: &str) -> Vec<String> {
    if base.name == own {
        return base.hosts();
    }
    let agents: BTreeSet<&str> = base
        .fixtures
        .iter()
        .filter(|f| f.discovery_type == "host_discovery")
        .filter(|f| {
            f.file
                .parent()
                .and_then(|p| p.file_name())
                .is_some_and(|n| folders.iter().any(|folder| n == folder.as_str()))
        })
        .map(|f| f.agent_id.as_str())
        .collect();
    base.hosts()
        .into_iter()
        .filter(|h| {
            base.host_of_agent
                .iter()
                .any(|(a, n)| n == h && agents.contains(a.as_str()))
        })
        .collect()
}

/// The landscape of an entry of files: the single-folder landscape that holds every agent
/// of the files, the folder of a file first, then healthy-27-node-SAP-cluster.
fn primary_base(files: &[(String, Fixture)], bases: &BTreeMap<String, Base>) -> Option<String> {
    let candidates: Vec<String> = bases
        .values()
        .filter(|b| b.folders.len() == 1)
        .filter(|b| {
            files
                .iter()
                .all(|(_, f)| b.host_of_agent.contains_key(&f.agent_id))
        })
        .map(|b| b.name.clone())
        .collect();
    let own_folder = files.iter().find_map(|(file, _)| {
        let folder = file.split('/').next()?;
        candidates.iter().find(|c| *c == folder).cloned()
    });
    own_folder.or_else(|| {
        candidates
            .iter()
            .find(|c| *c == PREFERRED_BASE)
            .or(candidates.first())
            .cloned()
    })
}

fn file_entry(
    name: &str,
    src: &SourceEntry,
    fixtures_root: &Path,
    bases: &mut BTreeMap<String, Base>,
    containers: &BTreeMap<String, Vec<String>>,
) -> Result<Entry> {
    let mut notes = Vec::new();
    let mut files = Vec::new();
    for file in &src.files {
        let path = fixtures_root.join(file);
        if path.is_file() {
            files.push((file.clone(), roundtrip::load_fixture(&path)?));
        } else {
            notes.push(format!(
                "web 3.2.0 does not hold {file}, which .photofinish.toml names, so the entry \
                 leaves it out"
            ));
        }
    }
    let mut entry = Entry {
        files: files.iter().map(|(f, _)| f.clone()).collect(),
        ..Entry::default()
    };
    let primary = primary_base(&files, bases);
    let Some(primary) = primary else {
        let agents: BTreeSet<&str> = files.iter().map(|(_, f)| f.agent_id.as_str()).collect();
        let reason = format!(
            "no landscape holds a host of agent {}: a fake host needs the host payload of its \
             agent, and the real agent would send it, so web would show a host that photofinish \
             never registers",
            agents.into_iter().collect::<Vec<_>>().join(", ")
        );
        // The landscapes that web's e2e tests load it on list its payloads as absent, by
        // agent ID, so the round-trip of the entry passes with the reason.
        let mut on = vec![PREFERRED_BASE.to_string()];
        on.extend(containers.get(PREFERRED_BASE).cloned().unwrap_or_default());
        for base_name in on {
            if let Some(base) = bases.get_mut(&base_name) {
                let absent = files
                    .iter()
                    .map(|(_, f)| Expected {
                        host: f.agent_id.clone(),
                        discovery_type: f.discovery_type.clone(),
                        path: None,
                        absent: true,
                        value: None,
                        reason: format!("not reproduced: {reason}"),
                    })
                    .collect();
                base.entries.insert(name.to_string(), absent);
            }
        }
        entry.not_reproducible = Some(reason);
        entry.notes = notes;
        return Ok(entry);
    };
    // The landscape of the files, and demo, which holds its hosts too: the web e2e tests load
    // file entries on top of the fleets they loaded before.
    let mut entry_bases = vec![primary.clone()];
    entry_bases.extend(containers.get(&primary).cloned().unwrap_or_default());
    for base_name in &entry_bases {
        let base = bases.get_mut(base_name).context("a base")?;
        let variant = variant(name, base, &files)?;
        if base_name == &primary {
            entry.regions = variant.regions.clone();
            notes.extend(variant.notes.iter().cloned());
        }
        let mut action: Vec<Patch> = variant.hosts.iter().map(|h| agent_start(h)).collect();
        action.extend(variant.patches.iter().cloned());
        let files_text = entry.files.join(", ");
        base.actions.push((
            name.to_string(),
            format!("Entry {name}: {files_text}"),
            action,
        ));
        base.actions.push((
            format!("revert-{name}"),
            format!("Undoes {name}: the payloads of the landscape again. The agents keep running."),
            variant.revert.clone(),
        ));
        base.entries
            .insert(name.to_string(), variant.expected.clone());
    }
    entry.bases = entry_bases;
    entry.action = Some(name.to_string());
    entry.revert = Some(format!("revert-{name}"));
    entry.notes = notes;
    Ok(entry)
}

/// The base with the entry's payloads in place, imported, and its difference to the base.
fn variant(name: &str, base: &mut Base, files: &[(String, Fixture)]) -> Result<Variant> {
    let mut notes = Vec::new();
    let mut expected_extra = Vec::new();
    let mut set = base.fixtures.clone();
    let mut pairs: Vec<(String, String)> = Vec::new();
    let host = |agent: &str| base.host_of_agent.get(agent).cloned().unwrap_or_default();
    for (_, file) in files {
        pairs.push((host(&file.agent_id), file.discovery_type.clone()));
        match set
            .iter_mut()
            .find(|b| b.agent_id == file.agent_id && b.discovery_type == file.discovery_type)
        {
            Some(slot) => {
                let base_payload = slot.payload.clone();
                *slot = file.clone();
                fill_missing(&mut slot.payload, &base_payload);
            }
            None => set.push(file.clone()),
        }
    }
    // Two systems with one SID in a file: the agent finds one folder per SID
    // (sapsystem.go FindSystems), so it sends one system with the instances of both.
    for (_, file) in files {
        if file.discovery_type != "sap_system_discovery" {
            continue;
        }
        let Some(slot) = set
            .iter_mut()
            .find(|f| f.agent_id == file.agent_id && f.discovery_type == file.discovery_type)
        else {
            continue;
        };
        for (sid, path, value) in merge_same_sid(&mut slot.payload) {
            expected_extra.push(Expected {
                host: host(&file.agent_id),
                discovery_type: file.discovery_type.clone(),
                path: Some(path),
                absent: false,
                value,
                reason: format!(
                    "the file lists {sid} twice; the agent finds one folder per SID \
                     (sapsystem.go FindSystems), so it sends one {sid} with the instances \
                     of both, which web registers the same way"
                ),
            });
        }
    }
    let variants: Vec<&Fixture> = files.iter().map(|(_, f)| f).collect();
    // A file that makes its host the DC with a crm_mon that names another: the DC moves for
    // the whole cluster, so the host sends DC true as the file says.
    for file in &variants {
        if file.discovery_type != "ha_cluster_discovery" {
            continue;
        }
        let payload = &file.payload;
        let says_dc = payload.get("DC").and_then(Value::as_bool) == Some(true);
        let online = payload.get("Online").and_then(Value::as_bool) != Some(false);
        let Some(hostname) = base.hostname_of_agent.get(&file.agent_id).cloned() else {
            continue;
        };
        if !says_dc || !online || dc_of(&payload["Crmmon"], &hostname) {
            continue;
        }
        let id = payload.get("Id").cloned();
        for slot in set.iter_mut().filter(|f| {
            f.discovery_type == "ha_cluster_discovery"
                && f.payload.get("Id") == id.as_ref()
                && f.payload.get("Online").and_then(Value::as_bool) != Some(false)
        }) {
            let is_file = slot.agent_id == file.agent_id;
            let nodes = slot
                .payload
                .pointer_mut("/Crmmon/Nodes")
                .and_then(Value::as_array_mut);
            for (i, node) in nodes.into_iter().flatten().enumerate() {
                let dc = node.get("Name").and_then(Value::as_str) == Some(hostname.as_str());
                if node.get("DC").and_then(Value::as_bool) != Some(dc) {
                    node["DC"] = json!(dc);
                    if is_file {
                        expected_extra.push(Expected {
                            host: host(&file.agent_id),
                            discovery_type: file.discovery_type.clone(),
                            path: Some(format!("$.Crmmon.Nodes[{i}].DC")),
                            absent: false,
                            value: Some(json!(dc)),
                            reason: format!(
                                "the file says DC true while its crm_mon names another DC; the \
                                 fake cluster makes {hostname} the DC, so crm_mon names it"
                            ),
                        });
                    }
                }
            }
        }
        notes.push(format!(
            "{} becomes the DC of its cluster, as the file says: the other nodes send DC false",
            host(&file.agent_id)
        ));
    }
    // The cluster provider comes from the cloud probes of the host: a file with another
    // provider makes the host that provider, so its cloud payload changes too.
    for file in &variants {
        if file.discovery_type != "ha_cluster_discovery" {
            continue;
        }
        let Some(provider) = file.payload.get("Provider").and_then(Value::as_str) else {
            continue;
        };
        if !matches!(provider, "kvm" | "vmware" | "nutanix") {
            continue;
        }
        let current = set
            .iter()
            .find(|f| f.agent_id == file.agent_id && f.discovery_type == "cloud_discovery")
            .and_then(|f| f.payload.get("Provider").and_then(Value::as_str))
            .map(str::to_string);
        if current.as_deref() == Some(provider) {
            continue;
        }
        let cloud = json!({ "Provider": provider, "Metadata": null });
        match set
            .iter_mut()
            .find(|f| f.agent_id == file.agent_id && f.discovery_type == "cloud_discovery")
        {
            Some(slot) => slot.payload = cloud,
            None => set.push(Fixture {
                file: file.file.clone(),
                agent_id: file.agent_id.clone(),
                discovery_type: "cloud_discovery".into(),
                payload: cloud,
            }),
        }
        notes.push(format!(
            "{} turns {provider}: the agent finds the cluster provider with the cloud probes of \
             the host, so its cloud payload says {provider} too",
            host(&file.agent_id)
        ));
    }

    let options = Options {
        cluster_names: base.cluster_names.clone(),
        paused: base.folders.len() > 1,
        extra_instances: base.extra_instances.clone(),
    };
    let import = import_with(&set, &base.folders.join(", "), &base.name, &options)
        .with_context(|| format!("entry {name} on {}", base.name))?;
    // The differences of the models with their baselines: a stack holds those, so the
    // action and its revert keep what the baselines add.
    let variant_model = with_baselines(&import.model, &base.templates)
        .with_context(|| format!("entry {name} on {}: the baselines", base.name))?;
    let patches = model_patches(&base.baselined, &variant_model)
        .with_context(|| format!("entry {name} on {}", base.name))?;
    let revert = model_patches(&variant_model, &base.baselined)?;
    check_patches(&base.baselined, &patches, &variant_model)
        .with_context(|| format!("entry {name} on {}: the patches", base.name))?;
    check_patches(&variant_model, &revert, &base.baselined)
        .with_context(|| format!("entry {name} on {}: the revert", base.name))?;

    let conflicts = base.tables.add(&set, &import.model)?;
    let mut expected = import.expected_for(&pairs);
    expected.extend(expected_extra);
    for conflict in conflicts {
        if pairs
            .iter()
            .any(|(h, t)| *h == conflict.host && *t == conflict.discovery_type)
        {
            expected.push(Expected {
                host: conflict.host.clone(),
                discovery_type: conflict.discovery_type.clone(),
                path: Some(conflict.path.clone()),
                absent: false,
                value: None,
                reason: format!(
                    "the entry changes what the agent hashes into this Id: {}",
                    conflict.text
                ),
            });
        }
    }
    expected.sort();
    expected.dedup();

    let mut regions: BTreeSet<String> = BTreeSet::new();
    for (host, kind) in &pairs {
        if kind == "ha_cluster_discovery" {
            match Base::cluster_of(&import.model, host) {
                Some(cluster) => regions.insert(format!("cluster:{cluster}")),
                None => regions.insert(format!("{host}:{kind}")),
            };
        } else {
            regions.insert(format!("{host}:{kind}"));
        }
    }
    for p in &patches {
        if let Some(region) = region_of(p) {
            regions.insert(region);
        }
    }
    let mut hosts: Vec<String> = pairs.iter().map(|(h, _)| h.clone()).collect();
    hosts.sort();
    hosts.dedup();
    Ok(Variant {
        patches,
        revert,
        expected,
        notes,
        regions: regions.into_iter().collect(),
        hosts,
    })
}

/// Merges the systems of a SAP payload that share a SID into the first one, with the
/// instances of all of them in folder name order. Gives `(sid, path, value)` for each payload
/// path that differs from the file: the instances of the first system, with the merged list
/// that the agent sends, and each merged system, which the agent does not send.
fn merge_same_sid(payload: &mut Value) -> Vec<(String, String, Option<Value>)> {
    let Some(systems) = payload.as_array_mut() else {
        return Vec::new();
    };
    let mut merged: Vec<(usize, String)> = Vec::new();
    let mut removed: Vec<(usize, String)> = Vec::new();
    let mut kept: Vec<Value> = Vec::new();
    for (index, system) in systems.drain(..).enumerate() {
        let sid = system.get("SID").cloned();
        match kept.iter().position(|k| k.get("SID") == sid.as_ref()) {
            Some(first) => {
                let mut instances: Vec<Value> = kept[first]["Instances"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                instances.extend(system["Instances"].as_array().cloned().unwrap_or_default());
                instances.sort_by(|a, b| {
                    a["Name"]
                        .as_str()
                        .unwrap_or("")
                        .cmp(b["Name"].as_str().unwrap_or(""))
                });
                kept[first]["Instances"] = Value::Array(instances);
                let sid = sid
                    .and_then(|s| s.as_str().map(str::to_string))
                    .unwrap_or_default();
                if !merged.iter().any(|(f, _)| *f == first) {
                    merged.push((first, sid.clone()));
                }
                removed.push((index, sid));
            }
            None => kept.push(system),
        }
    }
    let mut out: Vec<(String, String, Option<Value>)> = merged
        .into_iter()
        .map(|(first, sid)| {
            let instances = kept[first]["Instances"].clone();
            (sid, format!("$[{first}].Instances"), Some(instances))
        })
        .collect();
    out.extend(
        removed
            .into_iter()
            .map(|(index, sid)| (sid, format!("$[{index}]"), None)),
    );
    *systems = kept;
    out
}

/// The keys that a variant file of an older agent leaves out keep the value of the base
/// payload. An offline cluster payload (`Online: false`) keeps its few keys.
fn fill_missing(variant: &mut Value, base: &Value) {
    if variant.get("Online").and_then(Value::as_bool) == Some(false) {
        return;
    }
    if let (Value::Object(v), Value::Object(b)) = (variant, base) {
        for (key, value) in b {
            v.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
}

/// Applies `patches` to `from` and checks that the result is `to`.
fn check_patches(from: &Value, patches: &[Patch], to: &Value) -> Result<()> {
    let mut model = from.clone();
    for p in patches {
        patch::apply(&mut model, p)?;
    }
    if model != *to {
        bail!(
            "they do not give the variant model: {}",
            first_difference("", &model, to).unwrap_or_default()
        );
    }
    Ok(())
}

/// The path of the first value that differs, for an error message.
fn first_difference(path: &str, a: &Value, b: &Value) -> Option<String> {
    if a == b {
        return None;
    }
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => x
            .keys()
            .chain(y.keys())
            .find_map(|k| {
                first_difference(
                    &format!("{path}/{k}"),
                    x.get(k).unwrap_or(&Value::Null),
                    y.get(k).unwrap_or(&Value::Null),
                )
            })
            .or_else(|| Some(path.to_string())),
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => x
            .iter()
            .zip(y)
            .enumerate()
            .find_map(|(i, (p, q))| first_difference(&format!("{path}/{i}"), p, q)),
        _ => Some(format!("{path}: {a} != {b}")),
    }
}

/// The region of a patch: the payload of a host that the patched model key feeds, or a cluster.
fn region_of(p: &Patch) -> Option<String> {
    let path = match p {
        Patch::Set { path, .. }
        | Patch::Unset { path }
        | Patch::Remove { path }
        | Patch::Increment { path, .. }
        | Patch::Merge { path, .. } => path.as_str(),
        Patch::Append { path, value } if path == "clusters" => {
            return value["name"].as_str().map(|n| format!("cluster:{n}"));
        }
        Patch::Append { path, .. } => path.as_str(),
    };
    if let Some(rest) = path.strip_prefix("clusters[name=") {
        let name = rest.split(']').next()?.trim_matches('"');
        return Some(format!("cluster:{name}"));
    }
    let rest = path.strip_prefix("hosts[name=")?;
    let (host, rest) = rest.split_once(']')?;
    let key = rest.trim_start_matches('.').split(['.', '[']).next()?;
    let kind = match key {
        "agent" => return None,
        "packages" | "saptune" => "saptune_discovery",
        "cloud" => "cloud_discovery",
        "subscription" => "subscription_discovery",
        "sap" | "sap_instances" => "sap_system_discovery",
        _ => "host_discovery",
    };
    Some(format!("{}:{kind}", host.trim_matches('"')))
}

/// `scenario.yaml` of a landscape of several folders (demo): it includes the scenario of each
/// folder, every agent paused. Loaded, it is the model that the import of all the folders
/// gives (`Base::new`): the hosts keep the names and identities of their folder, and the
/// loader numbers their IPs on from folder to folder, as the import does.
fn include_yaml(base: &Base) -> String {
    let mut out = format!(
        "{SPDX}
# Written by `barbecue import --photofinish` for the photofinish entry {entry}, which loads
# the fixture folders below. Import again rather than edit it by hand.
#
# The fleet holds the hosts and clusters of the scenario of each folder, every agent paused:
# an entry starts the agents of its hosts. Each host keeps the identities of its folder. The
# IPs of a folder move up by the number of hosts before it, so the hosts are numbered from
# 172.31.0.11 in folder order.
name: {name}
include:
",
        entry = base.name,
        name = yaml_text(&base.name),
    );
    for folder in &base.folders {
        out.push_str(&format!(
            "- scenario: {}\n  paused: true\n",
            yaml_text(folder)
        ));
    }
    out
}

fn actions_yaml(base: &Base) -> Result<String> {
    let mut out = format!(
        "{SPDX}
# Written by `barbecue import --photofinish`. Import again rather than edit it by hand.
#
# Each photofinish entry of web 3.2.0 that runs on this landscape is a named action: the
# model difference between the landscape and the landscape with the payloads of the entry,
# and it starts the agents of its hosts. revert-<entry> is the difference back.
# `barbecue photofinish <entry>` gives the payloads of the entry their base values, then
# applies the action (scenarios/photofinish/photofinish.yaml). agent-stop-<host> stops the
# agent of a host, so web sees its heartbeat fail and can deregister it, and marks it
# stopped (agent.stopped): barbecue photofinish keeps it stopped, a restore entry starts it.
"
    );
    for (name, comment, patches) in &base.actions {
        out.push('\n');
        out.push_str(&super::comment(comment, "#", "#"));
        let list = patches.iter().map(patch_yaml).collect::<Result<Vec<_>>>()?;
        let one = serde_yaml_ng::Mapping::from_iter([(
            name.as_str().into(),
            serde_yaml_ng::Value::Sequence(list),
        )]);
        out.push_str(&serde_yaml_ng::to_string(&one)?);
    }
    Ok(out)
}

/// A patch as `actions.yaml` writes it: a map with one key, `set: {path, value}`, the path
/// first and the value with the keys of the scenario order.
fn patch_yaml(p: &Patch) -> Result<serde_yaml_ng::Value> {
    use serde_yaml_ng::{Mapping, Value as Yaml};
    let (kind, path, value) = match p {
        Patch::Set { path, value } => ("set", path, Some(value.clone())),
        Patch::Unset { path } => ("unset", path, None),
        Patch::Remove { path } => ("remove", path, None),
        Patch::Append { path, value } => ("append", path, Some(value.clone())),
        Patch::Merge { path, value } => ("merge", path, Some(value.clone())),
        Patch::Increment { path, by } => ("increment", path, Some(json!(by))),
    };
    let mut body = Mapping::new();
    body.insert("path".into(), Yaml::String(path.clone()));
    if let Some(value) = value {
        let key = if kind == "increment" { "by" } else { "value" };
        body.insert(
            key.into(),
            super::in_key_order(serde_yaml_ng::to_value(&value)?),
        );
    }
    Ok(Yaml::Mapping(Mapping::from_iter([(
        kind.into(),
        Yaml::Mapping(body),
    )])))
}

fn catalog_yaml(catalog: &Catalog) -> Result<String> {
    Ok(format!(
        "{SPDX}
# Written by `barbecue import --photofinish`. Import again rather than edit it by hand.
#
# Every entry of .photofinish.toml of web 3.2.0. `barbecue photofinish <entry>` reads it.
# - bases: the scenarios (under scenarios/photofinish/) whose stack runs the entry. The first
#   is its own landscape. demo holds the hosts of eight landscapes, so the entries of those
#   folders run on it too.
# - action: the named action of the entry in each base, revert: the one that undoes it.
# - regions: the payloads that the entry sets (<host>:<discovery type>, <host>:* for all the
#   payloads of a host, cluster:<name>). Like a photofinish file, an entry replaces what the
#   applied entries set in its regions: barbecue photofinish gives the regions their base
#   values first, then applies the action. Other regions keep what earlier entries set.
# - files, directories: what photofinish loads, relative to
#   crates/barbecue/tests/fixtures/photofinish/.
# - notes: what the fake hosts do besides the payloads of the entry.
# - not_reproducible: why the entry has no action.
# - not_visible: why web shows no change although the entry has an action. barbecue
#   photofinish refuses such an entry, and one without action, with the reason.

{}",
        serde_yaml_ng::to_string(catalog)?
    ))
}

/// The relative path from the folder `from` to `to`. Both are absolute, or both relative to
/// the same folder. `..` folds lexically.
fn relative(from: &Path, to: &Path) -> PathBuf {
    fn normal(p: &Path) -> Vec<Component<'_>> {
        let mut out: Vec<Component<'_>> = Vec::new();
        for c in p.components() {
            match c {
                Component::CurDir => {}
                Component::ParentDir if matches!(out.last(), Some(Component::Normal(_))) => {
                    out.pop();
                }
                other => out.push(other),
            }
        }
        out
    }
    let (from, to) = (normal(from), normal(to));
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut out = PathBuf::new();
    for _ in common..from.len() {
        out.push("..");
    }
    for c in &to[common..] {
        out.push(c.as_os_str());
    }
    out
}

fn yaml_text(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// The specs: one per entry with an action, one per transition, one per restore on a stack
/// with a server.
fn specs(
    catalog: &Catalog,
    bases: &BTreeMap<String, Base>,
    fixtures_root: &Path,
    specs_root: &Path,
    scenarios_root: &Path,
) -> Result<Vec<(PathBuf, String)>> {
    let mut out = Vec::new();
    for (name, entry) in &catalog.entries {
        let Some(base) = entry.bases.first() else {
            continue;
        };
        let dir = specs_root.join(base);
        let ids = relative(&dir, &scenarios_root.join(base).join("ids.yaml"));
        let fixture = |file: &str| relative(&dir, &fixtures_root.join(file));
        let header = super::comment(
            &format!(
                "Written by `barbecue import --photofinish`. The photofinish entry {name} on a \
                 stack of {base}: after its action, the agents send the payloads of the entry, \
                 apart from the differences that ids.yaml lists for it."
            ),
            "#",
            "#",
        );
        let mut text = format!(
            "{SPDX}
{header}name: {}
scenario: {base}
stack: collector
when:
  - act: {name}
then:
  - payloads_match:
",
            yaml_text(&format!("photofinish {name}"))
        );
        if entry.directories.is_empty() {
            text.push_str("      files:\n");
            for file in entry.files.iter().chain(&entry.checks) {
                text.push_str(&format!("        - {}\n", fixture(file).display()));
            }
            text.push_str(&format!(
                "      ids: {}\n      entry: {name}\n",
                ids.display()
            ));
        } else if entry.directories.len() == 1 {
            text.push_str(&format!(
                "      fixture: {}\n      ids: {}\n",
                fixture(&entry.directories[0]).display(),
                ids.display()
            ));
        } else {
            text.push_str("      fixtures:\n");
            for folder in &entry.directories {
                text.push_str(&format!("        - {}\n", fixture(folder).display()));
            }
            text.push_str(&format!("      ids: {}\n", ids.display()));
        }
        text.push_str(&format!("      within: {WITHIN}\n"));
        out.push((PathBuf::from(base).join(format!("{name}.yaml")), text));
    }
    for (from, to) in TRANSITIONS {
        let (Some(a), Some(b)) = (catalog.entries.get(*from), catalog.entries.get(*to)) else {
            bail!("transition {from} -> {to}: no such entry");
        };
        let base = a.bases.first().context("a base")?;
        ensure!(
            b.bases.first() == Some(base),
            "transition {from} -> {to}: the entries run on other scenarios"
        );
        ensure!(
            a.overlaps(b),
            "transition {from} -> {to}: the entries set other payloads"
        );
        let dir = specs_root.join(base);
        let ids = relative(&dir, &scenarios_root.join(base).join("ids.yaml"));
        let files = |e: &Entry| -> String {
            e.files
                .iter()
                .chain(&e.checks)
                .map(|f| {
                    format!(
                        "        - {}\n",
                        relative(&dir, &fixtures_root.join(f)).display()
                    )
                })
                .collect()
        };
        let revert = a.revert.clone().context("a revert")?;
        let header = super::comment(
            &format!(
                "Written by `barbecue import --photofinish`. A transition that Trento detects, \
                 on a stack of {base}: from the photofinish entry {from}, through its revert, \
                 to {to}."
            ),
            "#",
            "#",
        );
        let text = format!(
            "{SPDX}
{header}name: {}
scenario: {base}
stack: collector
given:
  - act: {from}
  - payloads_match:
      files:
{}      ids: {}
      entry: {from}
      within: {WITHIN}
when:
  - act: {revert}
  - act: {to}
then:
  - payloads_match:
      files:
{}      ids: {}
      entry: {to}
      within: {WITHIN}
",
            yaml_text(&format!("photofinish transition {from} to {to}")),
            files(a),
            ids.display(),
            files(b),
            ids.display(),
        );
        out.push((
            PathBuf::from(base).join(format!("{from}--to--{to}.yaml")),
            text,
        ));
    }
    for (name, entry) in catalog
        .entries
        .iter()
        .filter(|(n, e)| n.ends_with("-restore") && e.action.is_some())
    {
        let base_name = entry.bases.first().context("a base")?;
        let base = &bases[base_name];
        let first = entry
            .files
            .first()
            .and_then(|f| roundtrip::load_fixture(&fixtures_root.join(f)).ok())
            .and_then(|f| base.host_of_agent.get(&f.agent_id).cloned())
            .context("the host of a restore entry")?;
        let mut hosts: Vec<String> = entry
            .files
            .iter()
            .filter_map(|f| roundtrip::load_fixture(&fixtures_root.join(f)).ok())
            .filter_map(|f| base.host_of_agent.get(&f.agent_id).cloned())
            .collect();
        hosts.sort();
        hosts.dedup();
        let header = super::comment(
            &format!(
                "Written by `barbecue import --photofinish`. Host restore after a \
                 deregistration, on a stack of {base_name} with a Trento server. The agent of \
                 {first} stops, and web deregisters the host. Then the photofinish entry {name} \
                 starts the agent again, and web restores the host."
            ),
            "#",
            "#",
        );
        let mut text = format!(
            "{SPDX}
{header}name: {}
scenario: {base_name}
given:
  - act: agent-stop-{first}
  - host: {{ name: {first}, heartbeat: critical, within: 120s }}
  - deregister_host: {first}
  - host_deregistered: {{ name: {first}, within: 60s }}
when:
  - act: {name}
then:
",
            yaml_text(&format!("photofinish {name} after a deregistration")),
        );
        for host in &hosts {
            text.push_str(&format!(
                "  - host: {{ name: {host}, heartbeat: passing, within: 180s }}\n"
            ));
        }
        out.push((
            PathBuf::from(base_name)
                .join("server")
                .join(format!("{name}.yaml")),
            text,
        ));
    }
    out.sort();
    Ok(out)
}

/// The transitions between two entries on the same payloads that the specs prove.
const TRANSITIONS: &[(&str, &str)] = &[
    (
        "sap-systems-overview-NWD-00-absent",
        "sap-systems-overview-NWD-00-present",
    ),
    (
        "sap-systems-overview-NWD-01-absent",
        "sap-systems-overview-NWD-01-present",
    ),
    (
        "sap-systems-overview-HDD-10-absent",
        "sap-systems-overview-HDD-10-present",
    ),
    (
        "sap-systems-overview-moved",
        "sap-systems-overview-revert-moved",
    ),
    (
        "sap-systems-overview-not-moved",
        "sap-systems-overview-revert-not-moved",
    ),
    ("cluster-1-SOK", "cluster-1-SFAIL"),
    ("cluster-4-SFAIL", "cluster-4-SOK"),
    ("hana-database-detail-GREEN", "hana-database-detail-RED"),
    ("hana-database-detail-RED", "hana-database-detail-YELLOW"),
    ("hana-database-detail-YELLOW", "hana-database-detail-GRAY"),
    ("hana-database-detail-GRAY", "hana-database-detail-GREEN"),
    (
        "hana-database-detail-secondary-stopped",
        "hana-database-detail-all-stopped",
    ),
    ("sap-system-detail-GREEN", "sap-system-detail-RED"),
    ("sap-system-detail-RED", "sap-system-detail-GREEN"),
    (
        "host-vmhdbprd01-saptune-compliant",
        "host-vmhdbprd01-saptune-not-compliant",
    ),
    (
        "host-vmhdbprd01-saptune-not-compliant",
        "host-vmhdbprd01-saptune-not-tuned",
    ),
    (
        "host-vmhdbprd01-saptune-not-tuned",
        "host-vmhdbprd01-saptune-uninstalled",
    ),
    (
        "host-vmhdbprd01-saptune-uninstalled",
        "host-vmhdbprd01-saptune-compliant",
    ),
    (
        "host-vmdrbddev01-saptune-uninstalled",
        "host-vmdrbddev01-saptune-not-tuned",
    ),
    ("cluster-state-idle", "cluster-state-transition-engine"),
    (
        "cluster-state-transition-engine",
        "cluster-state-policy-engine",
    ),
    ("cluster-state-policy-engine", "cluster-state-stopped"),
    ("cluster-state-stopped", "cluster-state-idle"),
];

/// Entries whose action changes a value that agent 3.2.0 does not report, so web shows no
/// change: no transition spec proves them. The catalog gives the reason in `notes`.
const NOT_VISIBLE: &[NotVisible] = &[NotVisible {
    entry: "cluster-sbd-unhealthy",
    host: "vmhdbprd01",
    discovery_type: "ha_cluster_discovery",
    path: "$.SBD.Devices[1]",
    reason: "agent 3.2.0 does not report the change: the unhealthy device \
     /dev/disk/by-id/scsi-SLIO-ORG_IBLOCK_8d286026-c3a6-4404-90ac-f2549b912345 is a device that \
     the fixtures add by hand, it is not in SBD_DEVICE, and the agent asks sbd only for the \
     devices of SBD_DEVICE (internal/core/cluster/sbd.go). Web keeps the SBD of the cluster \
     healthy, so cluster-sbd-unhealthy to cluster-sbd-healthy is no transition here",
}];

/// An entry whose change agent 3.2.0 does not report, and the payload path where it shows.
struct NotVisible {
    entry: &'static str,
    host: &'static str,
    discovery_type: &'static str,
    path: &'static str,
    reason: &'static str,
}

/// Writes the scenario folders, the catalog and the specs. The specs folders lose the spec
/// files that the import does not write any more.
pub fn write(generated: &Generated, scenarios_root: &Path, specs_root: &Path) -> Result<()> {
    for (name, imported) in &generated.scenarios {
        super::write(&scenarios_root.join(name), imported)?;
    }
    let catalog = scenarios_root.join(CATALOG);
    std::fs::write(&catalog, &generated.catalog)
        .with_context(|| format!("writing {}", catalog.display()))?;
    let wanted: BTreeSet<PathBuf> = generated
        .specs
        .iter()
        .map(|(p, _)| specs_root.join(p))
        .collect();
    if specs_root.is_dir() {
        remove_stale(specs_root, &wanted)?;
    }
    for (path, text) in &generated.specs {
        let path = specs_root.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

fn remove_stale(dir: &Path, wanted: &BTreeSet<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            remove_stale(&path, wanted)?;
        } else if path.extension().is_some_and(|e| e == "yaml") && !wanted.contains(&path) {
            std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
    }
    Ok(())
}
