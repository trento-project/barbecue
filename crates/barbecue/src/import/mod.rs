// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue import`: photofinish fixtures (discovery payloads of web 3.2.0) back to a
//! scenario whose agent inputs make the real agent 3.2.0 send the same payloads again.
//!
//! Each mapping follows `.superpowers/sdd/fake-agents/research-payload-map.md`, checked
//! against the agent sources. Where the agent transforms a value, the model holds an input
//! that gives the same output. A value that no input can give is a [`Note`].

mod cloud;
mod cluster;
mod host;
mod ids;
mod packages;
mod patches;
pub mod photofinish;
mod sap;

pub use cloud::{NO_CLOUD, NO_PROVIDER, cloud_discovery};
pub use cluster::{cib_tree, crm_mon_tree};
pub use host::host_discovery;
pub use packages::{saptune_discovery, subscription_discovery};
pub use patches::model_patches;
pub use sap::sappfpar_output;

use crate::roundtrip::{self, Fixture};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use serde_yaml_ng::Mapping;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// A payload value that no input of the model reproduces, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// The path in the payload, as the round-trip report writes it.
    pub path: String,
    pub reason: String,
}

/// What one payload adds to its host model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mapped {
    /// Top-level keys of the host.
    pub host: Map<String, Value>,
    pub notes: Vec<Note>,
}

/// The first host IP: hosts take the lower half of the default stack subnet in file order,
/// as in `scenarios/hana-scale-up`. The controller moves them into the subnet of the stack.
const FIRST_HOST_IP: [u8; 4] = [172, 31, 0, 11];

/// The order of the keys of an imported host.
const HOST_KEYS: &[&str] = &[
    "name",
    "ip",
    "machine_id",
    "sap_instances",
    "agent",
    "hardware",
    "os",
    "network",
    "units",
    "cloud",
    "subscription",
    "packages",
    "saptune",
    "sap",
];

const SPDX: &str =
    "# SPDX-FileCopyrightText: SUSE LLC\n# SPDX-License-Identifier: GPL-3.0-or-later\n";

/// The files of an imported scenario folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub scenario: String,
    pub actions: String,
    pub tui: String,
    /// `ids.yaml`: the fixture IDs, the IDs of the fake hosts, and the expected differences.
    pub ids: String,
}

/// Values that agent 3.2.0 derives with MD5 from inputs that no payload carries. The
/// round-trip ignores them (`ignore.yaml`), and the header lists those of the folder.
const NOT_INVERTIBLE: &[(&str, &str)] = &[
    (
        "ha_cluster_discovery",
        "$.Id: the MD5 of /etc/corosync/authkey (internal/core/cluster/cluster.go). The nodes \
         of one fixture cluster share one model cluster and one authkey, which holds the \
         fixture Id as text (authkey_hex), so the fake cluster sends the MD5 of the fixture Id.",
    ),
    (
        "sap_system_discovery",
        "$[*].Id of a database: the MD5 of the landscape id in nameserver.ini \
         (internal/core/sapsystem/sapsystem.go getUniqueIDHana). The import writes the fixture \
         Id as the landscape id, so the hosts of one database share one Id.",
    ),
    (
        "sap_system_discovery",
        "$[*].Id of an application: the MD5 of the sappfpar output. sappfpar prints the \
         eight profile values of DEFAULT.PFL; the Ids that it does not give are listed below.",
    ),
];

/// The pinned machine ID of an imported host: its fixture agent ID without the dashes. The
/// agent ID itself comes from `agent.force_id`; the machine ID is what the agent hashes for
/// the ID of a diagnostics agent system (sapsystem.go getUniqueIDDiagnostics), so it is a
/// constant of the scenario too.
pub fn machine_id(agent_id: &str) -> String {
    agent_id.chars().filter(|c| *c != '-').collect()
}

/// A fixture that this import does not map yet.
struct Skipped {
    file: String,
    discovery_type: String,
}

fn file_name(fixture: &Fixture) -> String {
    fixture
        .file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Imports every fixture of `dir`. The scenario name is `name`, or else the folder name.
pub fn import_dir(dir: &Path, name: Option<&str>) -> Result<Imported> {
    let fixtures = roundtrip::load_fixtures(dir)?;
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = name.map_or_else(|| folder.clone(), str::to_string);
    ensure!(!name.is_empty(), "the scenario needs a name: use --name");
    import_fixtures(&fixtures, &folder, &name)
}

/// Imports the host-level payloads of `fixtures`, one host per agent with a host payload, in
/// file order. `source` names the fixture folder in the header.
pub fn import_fixtures(fixtures: &[Fixture], source: &str, name: &str) -> Result<Imported> {
    let import = import_with(fixtures, source, name, &Options::default())?;
    let mut tables = ids::IdTables::default();
    let conflicts = tables.add(fixtures, &import.model)?;
    if let Some(conflict) = conflicts.first() {
        bail!("{conflict}");
    }
    let id_map = tables.into_ids(name, import.expected(), BTreeMap::new())?;
    Ok(Imported {
        scenario: import.scenario,
        actions: format!(
            "{SPDX}\n# Named patches of this scenario (see scenarios/hana-scale-up/actions.yaml).\n\
             # `barbecue import` writes none yet.\n"
        ),
        tui: import.tui,
        ids: ids::ids_yaml(&id_map)?,
    })
}

/// What `import_with` changes in a plain import.
#[derive(Debug, Default)]
pub(crate) struct Options {
    /// Fixture cluster `Id` to model name: a photofinish variant keeps the names of its base.
    pub cluster_names: BTreeMap<String, String>,
    /// Every agent starts paused (`agent.running: false`): the host has its container, and
    /// web sees it only when an entry starts its agent.
    pub paused: bool,
    /// More SAP instance numbers per host name for `sap_instances`: fakehost opens the
    /// SAPControl sockets when the container starts, so a host has the sockets of every
    /// instance that an entry of its landscape can give it.
    pub extra_instances: BTreeMap<String, BTreeSet<String>>,
}

/// One import, before it becomes files.
pub(crate) struct Import {
    /// `{name, hosts, clusters}`, as `scenario.yaml` holds it.
    pub model: Value,
    pub scenario: String,
    pub tui: String,
    notes: Vec<NoteLine>,
}

impl Import {
    /// The expected differences of all the notes.
    pub(crate) fn expected(&self) -> Vec<crate::roundtrip::Expected> {
        let notes: Vec<ids::HostNote> = self.notes.iter().map(NoteLine::host_note).collect();
        ids::expected_of(&notes)
    }

    /// The expected differences of the notes of these hosts and discovery types.
    pub(crate) fn expected_for(
        &self,
        pairs: &[(String, String)],
    ) -> Vec<crate::roundtrip::Expected> {
        let notes: Vec<ids::HostNote> = self
            .notes
            .iter()
            .filter(|n| {
                pairs
                    .iter()
                    .any(|(h, t)| *h == n.host && *t == n.discovery_type)
            })
            .map(NoteLine::host_note)
            .collect();
        ids::expected_of(&notes)
    }
}

pub(crate) fn import_with(
    fixtures: &[Fixture],
    source: &str,
    name: &str,
    options: &Options,
) -> Result<Import> {
    let mut hosts: Vec<Map<String, Value>> = Vec::new();
    let mut host_of_agent: BTreeMap<&str, (usize, String)> = BTreeMap::new();
    let mut notes: Vec<NoteLine> = Vec::new();
    let mut skipped: Vec<Skipped> = Vec::new();

    for fixture in fixtures
        .iter()
        .filter(|f| f.discovery_type == "host_discovery")
    {
        let mut mapped = host_discovery(&fixture.payload)
            .with_context(|| format!("importing {}", fixture.file.display()))?;
        let fixture_name = mapped.host["name"].as_str().unwrap_or_default().to_string();
        // One container per host name: a second host with a name gets a suffix, and the
        // round-trip finds it through its forced agent ID (healthy-27 has three vmiscsi01).
        let mut hostname = fixture_name.clone();
        let mut n = 2;
        while host_of_agent.values().any(|(_, h)| *h == hostname) {
            hostname = format!("{fixture_name}-{n}");
            n += 1;
        }
        if hostname != fixture_name {
            rename_host(&mut mapped.host, &fixture_name, &hostname);
            mapped.notes.push(Note {
                path: "$.hostname".into(),
                reason: format!(
                    "another host of the folder is named {fixture_name} too, and the stack has \
                     one container per host name"
                ),
            });
        }
        let index = hosts.len();
        let last = u8::try_from(usize::from(FIRST_HOST_IP[3]) + index)
            .ok()
            .filter(|n| *n < 128)
            .context("too many hosts for the lower half of the stack subnet")?;
        let ip = format!(
            "{}.{}.{}.{last}",
            FIRST_HOST_IP[0], FIRST_HOST_IP[1], FIRST_HOST_IP[2]
        );
        let mut host = mapped.host;
        host.insert("ip".into(), json!(ip));
        host.insert("machine_id".into(), json!(machine_id(&fixture.agent_id)));
        let agent = host
            .entry("agent")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .context("agent is a map")?;
        agent.insert("force_id".into(), json!(fixture.agent_id));
        if options.paused {
            agent.insert("running".into(), json!(false));
        }
        notes.extend(note_lines(
            &hostname,
            &fixture.discovery_type,
            &mapped.notes,
        ));
        hosts.push(host);
        host_of_agent.insert(&fixture.agent_id, (index, hostname));
    }

    let mut cluster_payloads: Vec<(usize, &Value)> = Vec::new();
    let mut sap_payloads: Vec<(usize, &Value)> = Vec::new();
    for fixture in fixtures
        .iter()
        .filter(|f| f.discovery_type != "host_discovery")
    {
        let mapping: Option<fn(&Value) -> Result<Mapped>> = match fixture.discovery_type.as_str() {
            "cloud_discovery" => Some(cloud_discovery),
            "subscription_discovery" => Some(subscription_discovery),
            "saptune_discovery" => Some(saptune_discovery),
            _ => None,
        };
        let Some((index, hostname)) = host_of_agent.get(fixture.agent_id.as_str()) else {
            bail!(
                "agent {} ({}) has no host_discovery file: the import takes the host name from it",
                fixture.agent_id,
                fixture.file.display()
            );
        };
        if fixture.discovery_type == "ha_cluster_discovery" {
            cluster_payloads.push((*index, &fixture.payload));
            continue;
        }
        if fixture.discovery_type == "sap_system_discovery" {
            sap_payloads.push((*index, &fixture.payload));
            continue;
        }
        let Some(mapping) = mapping else {
            skipped.push(Skipped {
                file: file_name(fixture),
                discovery_type: fixture.discovery_type.clone(),
            });
            continue;
        };
        let mapped = mapping(&fixture.payload)
            .with_context(|| format!("importing {}", fixture.file.display()))?;
        notes.extend(note_lines(hostname, &fixture.discovery_type, &mapped.notes));
        hosts[*index].extend(mapped.host);
    }

    let hostnames: Vec<String> = hosts
        .iter()
        .map(|h| h["name"].as_str().unwrap_or_default().to_string())
        .collect();
    sap_payloads.sort_by_key(|(index, _)| *index);
    for (index, payload) in sap_payloads {
        let hostname = hostnames[index].clone();
        let mapped = sap::sap_system_discovery(payload, &hostname, &hostnames)
            .with_context(|| format!("importing the SAP systems of {hostname}"))?;
        notes.extend(note_lines(&hostname, "sap_system_discovery", &mapped.notes));
        let host = &mut hosts[index];
        if !mapped.instances.is_empty() {
            host.insert("sap_instances".into(), json!(mapped.instances));
        }
        if let Some(sap) = mapped.sap {
            host.insert("sap".into(), sap);
        }
        if let Some(entries) = host
            .get_mut("network")
            .and_then(|n| n.get_mut("hosts"))
            .and_then(Value::as_array_mut)
        {
            for entry in mapped.hosts_entries {
                if !entries.contains(&entry) {
                    entries.push(entry);
                }
            }
        }
    }

    cluster_payloads.sort_by_key(|(index, _)| *index);
    let nodes: Vec<cluster::NodePayload> = cluster_payloads
        .iter()
        .map(|(index, payload)| cluster::NodePayload {
            host: hosts[*index]["name"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            provider: hosts[*index]
                .get("cloud")
                .and_then(|c| c.get("provider"))
                .and_then(Value::as_str)
                .map(str::to_string),
            payload,
        })
        .collect();
    for host in &mut hosts {
        let name = host["name"].as_str().unwrap_or_default().to_string();
        let Some(extra) = options.extra_instances.get(&name) else {
            continue;
        };
        let mut numbers: BTreeSet<String> = host
            .get("sap_instances")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        numbers.extend(extra.iter().cloned());
        host.insert("sap_instances".into(), json!(numbers));
    }
    let clusters = cluster::import_clusters(&nodes, &options.cluster_names);
    for (host, provider) in &clusters.providers {
        if let Some(model) = hosts.iter_mut().find(|h| h["name"] == host.as_str()) {
            model.insert("cloud".into(), json!({ "provider": provider }));
        }
    }
    // A folder without a saptune or cloud payload for a host. The host answers "saptune is
    // not installed", so every probe of the agent has a rule (the saptune payload that the
    // agent then sends has no file to compare with). Without a cloud payload the host is bare
    // metal, where provider identification fails, so the agent sends no cloud payload either.
    for host in &mut hosts {
        host.entry("packages").or_insert_with(|| json!({}));
        host.entry("cloud")
            .or_insert_with(|| json!({ "provider": NO_CLOUD }));
    }
    for (host, note) in &clusters.notes {
        notes.extend(note_lines(
            host,
            "ha_cluster_discovery",
            std::slice::from_ref(note),
        ));
    }

    let mut model = Mapping::new();
    model.insert("name".into(), name.into());
    let ordered_hosts = hosts
        .iter()
        .cloned()
        .map(|h| ordered(h).map(serde_yaml_ng::Value::Mapping))
        .collect::<Result<Vec<_>>>()?;
    model.insert(
        "hosts".into(),
        serde_yaml_ng::Value::Sequence(ordered_hosts),
    );
    if !clusters.clusters.is_empty() {
        model.insert(
            "clusters".into(),
            in_key_order(serde_yaml_ng::to_value(&clusters.clusters)?),
        );
    }
    let types: Vec<&str> = fixtures.iter().map(|f| f.discovery_type.as_str()).collect();
    let scenario = format!(
        "{}{}",
        header(source, &types, &skipped, &notes),
        serde_yaml_ng::to_string(&model)?
    );
    let mut json_model = json!({ "name": name, "hosts": hosts });
    if !clusters.clusters.is_empty() {
        json_model["clusters"] = json!(clusters.clusters);
    }
    Ok(Import {
        model: json_model,
        scenario,
        tui: tui_rows(&hosts)?,
        notes,
    })
}

/// Gives a host model another name, in `name` and in the names of its hosts entries.
fn rename_host(host: &mut Map<String, Value>, from: &str, to: &str) {
    host.insert("name".into(), json!(to));
    let entries = host
        .get_mut("network")
        .and_then(|n| n.get_mut("hosts"))
        .and_then(Value::as_array_mut);
    for entry in entries.into_iter().flatten() {
        for name in entry
            .get_mut("names")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if name == from {
                *name = json!(to);
            }
        }
    }
}

/// The host keys in `HOST_KEYS` order, then any other key in name order.
fn ordered(mut host: Map<String, Value>) -> Result<Mapping> {
    let mut out = Mapping::new();
    for key in HOST_KEYS {
        if let Some(value) = host.remove(*key) {
            out.insert((*key).into(), serde_yaml_ng::to_value(&value)?);
        }
    }
    for (key, value) in host {
        out.insert(key.into(), serde_yaml_ng::to_value(&value)?);
    }
    for value in out.values_mut() {
        *value = in_key_order(std::mem::take(value));
    }
    Ok(out)
}

/// The keys that come first in a map of the model, in this order: names, then the inputs,
/// then the large trees and lists. Other keys follow in name order.
const KEY_ORDER: &[&str] = &[
    "name",
    "authkey_hex",
    "sid",
    "tag",
    "attrs",
    "children",
    "text",
    "nodes",
    "corosync",
    "state",
    "sbd",
    "config",
    "devices",
    "per_node",
    "cib",
    "crm_mon",
    "profile",
    "landscape_id",
    "databases",
    "instances",
    "properties",
    "processes",
    "system_instances",
    "system_replication",
    "host_configuration",
    "sr_state",
    "systems",
    "sapservices",
];

fn in_key_order(value: serde_yaml_ng::Value) -> serde_yaml_ng::Value {
    use serde_yaml_ng::Value as Yaml;
    match value {
        Yaml::Mapping(map) => {
            let mut entries: Vec<(Yaml, Yaml)> = map.into_iter().collect();
            let rank = |key: &Yaml| {
                key.as_str()
                    .and_then(|k| KEY_ORDER.iter().position(|o| *o == k))
                    .unwrap_or(KEY_ORDER.len())
            };
            entries.sort_by(|(a, _), (b, _)| {
                rank(a)
                    .cmp(&rank(b))
                    .then_with(|| a.as_str().cmp(&b.as_str()))
            });
            Yaml::Mapping(
                entries
                    .into_iter()
                    .map(|(k, v)| (k, in_key_order(v)))
                    .collect(),
            )
        }
        Yaml::Sequence(items) => Yaml::Sequence(items.into_iter().map(in_key_order).collect()),
        other => other,
    }
}

/// A note of one host and discovery type, for the header and `ids.yaml`.
struct NoteLine {
    host: String,
    discovery_type: String,
    path: String,
    reason: String,
    text: String,
}

fn note_lines(host: &str, discovery_type: &str, notes: &[Note]) -> Vec<NoteLine> {
    notes
        .iter()
        .map(|n| NoteLine {
            host: host.to_string(),
            discovery_type: discovery_type.to_string(),
            path: n.path.clone(),
            reason: n.reason.clone(),
            text: format!("{host} {discovery_type} {}: {}", n.path, n.reason),
        })
        .collect()
}

impl NoteLine {
    fn host_note(&self) -> ids::HostNote {
        ids::HostNote {
            host: self.host.clone(),
            discovery_type: self.discovery_type.clone(),
            path: self.path.clone(),
            reason: self.reason.clone(),
        }
    }
}

/// Comment lines of at most about 96 columns: `first` starts the first line, `rest` the
/// others.
fn comment(text: &str, first: &str, rest: &str) -> String {
    comment_keeping(text, first, rest, 0)
}

/// A note of the header: its host, discovery type and path stay on the first line, so a
/// reader (and the photofinish tests) find them there.
fn note_comment(text: &str) -> String {
    comment_keeping(text, "# -", "#  ", 3)
}

/// `comment`, where the first `keep` words never wrap.
fn comment_keeping(text: &str, first: &str, rest: &str, keep: usize) -> String {
    let mut out = String::new();
    let mut line = first.to_string();
    for (index, word) in text.split_whitespace().enumerate() {
        if index >= keep
            && line.len() + word.len() + 1 > 96
            && line.trim_end().len() > rest.trim_end().len()
        {
            out.push_str(line.trim_end());
            out.push('\n');
            line = rest.to_string();
        }
        if !line.ends_with(' ') {
            line.push(' ');
        }
        line.push_str(word);
    }
    out.push_str(line.trim_end());
    out.push('\n');
    out
}

fn header(source: &str, types: &[&str], skipped: &[Skipped], notes: &[NoteLine]) -> String {
    let mut out = format!("{SPDX}\n");
    out.push_str(&comment(
        &format!(
            "Imported by `barbecue import` from the photofinish fixture folder {source}. \
             Import it again rather than edit it by hand."
        ),
        "#",
        "#",
    ));
    out.push_str("#\n");
    out.push_str(&comment(
        "Each host keeps the agent ID of its fixture (agent.force_id) and holds the inputs \
         that agent 3.2.0 reads. `barbecue roundtrip --fixture <folder>` compares the payloads \
         of the real agent with the fixtures.",
        "#",
        "#",
    ));
    out.push_str("#\n");
    out.push_str(&comment(
        "The identities are pinned: the scenario holds every value that the agent hashes into \
         an ID (agent.force_id and machine_id of each host, authkey_hex of each cluster, the \
         landscape_id and the profile of each SAP system). barbecue up, barbecue photofinish \
         and collector specs keep them, and ids.yaml maps each fixture ID to the ID that the \
         fake hosts send and web shows, and lists the differences that the round-trip \
         expects. A spec on a Trento server gets identities from its salt instead, unless it \
         says identities: fixed.",
        "#",
        "#",
    ));
    if !skipped.is_empty() {
        out.push_str("#\n# TODO: payloads of a type that this import does not know:\n");
        for s in skipped {
            out.push_str(&format!("# - {} ({})\n", s.file, s.discovery_type));
        }
    }
    // A note on a path that the round-trip ignores is not a difference, and neither is one on
    // an ID that ids.yaml maps.
    let rules = roundtrip::Rules::shipped();
    let (ignored, differences): (Vec<&NoteLine>, Vec<&NoteLine>) = notes
        .iter()
        .filter(|n| n.path != "$")
        .partition(|n| rules.ignores(&n.discovery_type, &n.path));
    let (mapped, ignored): (Vec<&NoteLine>, Vec<&NoteLine>) = ignored
        .into_iter()
        .partition(|n| !rules.ignores_unmapped(&n.discovery_type, &n.path));
    let derived: Vec<String> = NOT_INVERTIBLE
        .iter()
        .filter(|(t, _)| types.contains(t))
        .map(|(t, text)| format!("{t} {text}"))
        .chain(mapped.iter().map(|n| n.text.clone()))
        .collect();
    if !derived.is_empty() {
        out.push_str(
            "#\n# Not invertible, so ids.yaml maps them and the round-trip compares them through it:\n",
        );
        for line in &derived {
            out.push_str(&note_comment(line));
        }
    }
    if !ignored.is_empty() {
        out.push_str("#\n# Ignored by the round-trip (ignore.yaml):\n");
        for note in ignored {
            out.push_str(&note_comment(&note.text));
        }
    }
    let absent: Vec<&NoteLine> = notes.iter().filter(|n| n.path == "$").collect();
    if !differences.is_empty() || !absent.is_empty() {
        out.push_str("#\n# Not reproducible, so ids.yaml lists them as expected differences:\n");
        for note in absent.into_iter().chain(differences) {
            out.push_str(&note_comment(&note.text));
        }
    }
    out.push('\n');
    out
}

/// The key state rows of `barbecue tui`: the provider and the saptune version of each host.
fn tui_rows(hosts: &[Map<String, Value>]) -> Result<String> {
    let mut rows = Vec::new();
    for host in hosts {
        let name = host.get("name").and_then(Value::as_str).unwrap_or_default();
        if host.contains_key("cloud") {
            rows.push(json!({ "label": format!("{name} provider"), "path": format!("hosts[name={name}].cloud.provider") }));
        }
        let saptune = host
            .get("packages")
            .and_then(|p| p.get("saptune"))
            .is_some();
        if saptune {
            rows.push(json!({ "label": format!("{name} saptune"), "path": format!("hosts[name={name}].packages.saptune.version") }));
        }
    }
    let mut out = format!(
        "{SPDX}\n# The rows of the key state panel of `barbecue tui`: a label and a path into the model.\n"
    );
    if !rows.is_empty() {
        out.push_str(&serde_yaml_ng::to_string(&rows)?);
    }
    Ok(out)
}

/// Writes the files into `out`, which may exist.
pub fn write(out: &Path, imported: &Imported) -> Result<()> {
    std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    for (file, text) in [
        ("scenario.yaml", &imported.scenario),
        ("actions.yaml", &imported.actions),
        ("tui.yaml", &imported.tui),
        ("ids.yaml", &imported.ids),
    ] {
        let path = out.join(file);
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}
