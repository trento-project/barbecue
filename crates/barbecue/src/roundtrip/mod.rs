// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The round-trip comparator: the payloads that the real agent sends from the fake hosts,
//! against photofinish fixtures (`<agent_id>_<discovery_type>.json`, each one
//! `{agent_id, discovery_type, payload}`).
//!
//! What the comparison leaves out lives in `ignore.yaml`, with a reason per entry.

use anyhow::{Context, Result, bail, ensure};
use barbecue_core::api::{CollectedPayload, HostInfo};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

mod ids;
pub use ids::{ClusterIds, DatabaseIds, Expectations, Expected, HostIds, Ids, SapSystemIds};

/// The rules that ship with barbecue.
const SHIPPED_RULES: &str = include_str!("ignore.yaml");

/// The discovery type whose `hostname` maps a fixture agent to a fake host.
const HOST_DISCOVERY: &str = "host_discovery";

/// One fixture file.
#[derive(Debug, Clone)]
pub struct Fixture {
    pub file: PathBuf,
    pub agent_id: String,
    pub discovery_type: String,
    pub payload: Value,
}

/// The discovery types of agent 3.2.0 (internal/agent/agent.go).
pub const DISCOVERY_TYPES: &[&str] = &[
    "host_discovery",
    "cloud_discovery",
    "subscription_discovery",
    "saptune_discovery",
    "ha_cluster_discovery",
    "sap_system_discovery",
];

/// Reads one fixture file. The agent ID and the discovery type come from the file content,
/// so a file name with a truncated agent ID (web 3.2.0 hana-scale-out) does not matter.
/// One file of web 3.2.0 (hana-scale-up-cost-opt, a saptune payload) has a broken wrapper:
/// the root holds only `payload`, with `agent_id` and `discovery_type` inside it. Then the
/// type comes from the file name, `<agent_id>_<type>[_<variant>].json`, the agent ID from
/// the payload or the name, and the two keys leave the payload.
fn parse_fixture(file: &Path, text: &str) -> Result<(String, String, Value)> {
    let not_a_payload = || {
        format!(
            "{} is not a discovery payload ({{agent_id, discovery_type, payload}})",
            file.display()
        )
    };
    let mut root: Value = serde_json::from_str(text).with_context(not_a_payload)?;
    let text_of = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
    if let (Some(agent_id), Some(discovery_type), Some(_)) = (
        text_of(&root, "agent_id"),
        text_of(&root, "discovery_type"),
        root.get("payload"),
    ) {
        return Ok((agent_id, discovery_type, root["payload"].take()));
    }
    let only_payload = root.as_object().is_some_and(|o| o.len() == 1);
    let mut payload = root
        .get_mut("payload")
        .filter(|_| only_payload)
        .map(Value::take)
        .with_context(not_a_payload)?;
    let name = file
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (name_agent, rest) = name.split_once('_').with_context(not_a_payload)?;
    let discovery_type = DISCOVERY_TYPES
        .iter()
        .find(|t| rest == **t || rest.starts_with(&format!("{t}_")))
        .with_context(not_a_payload)?
        .to_string();
    let inner = payload.as_object_mut().with_context(not_a_payload)?;
    let agent_id = inner
        .remove("agent_id")
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| name_agent.to_string());
    inner.remove("discovery_type");
    Ok((agent_id, discovery_type, payload))
}

/// Reads one fixture file (see `parse_fixture`).
pub fn load_fixture(file: &Path) -> Result<Fixture> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let (agent_id, discovery_type, payload) = parse_fixture(file, &text)?;
    Ok(Fixture {
        file: file.to_path_buf(),
        agent_id,
        discovery_type,
        payload,
    })
}

/// Reads every `*.json` file of a fixture folder, sorted by name (see `parse_fixture`). Two
/// files of one agent and type are an error: the comparison would not know which one the
/// agent should match.
pub fn load_fixtures(dir: &Path) -> Result<Vec<Fixture>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("reading the fixture folder {}", dir.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<_>>()
        .with_context(|| format!("reading the fixture folder {}", dir.display()))?;
    files.retain(|p| p.is_file() && p.extension().is_some_and(|e| e == "json"));
    files.sort();
    ensure!(
        !files.is_empty(),
        "the fixture folder {} has no *.json files",
        dir.display()
    );
    let mut fixtures: Vec<Fixture> = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file)
            .with_context(|| format!("reading {}", file.display()))?;
        let (agent_id, discovery_type, payload) = parse_fixture(&file, &text)?;
        if let Some(other) = fixtures
            .iter()
            .find(|f| f.agent_id == agent_id && f.discovery_type == discovery_type)
        {
            bail!(
                "{} and {} both hold {} of agent {}",
                other.file.display(),
                file.display(),
                discovery_type,
                agent_id
            );
        }
        fixtures.push(Fixture {
            file,
            agent_id,
            discovery_type,
            payload,
        });
    }
    Ok(fixtures)
}

/// Fails on a name that is not a discovery type of agent 3.2.0, so a typo does not compare
/// nothing.
pub fn check_types(types: &[String]) -> Result<()> {
    if let Some(unknown) = types
        .iter()
        .find(|t| !DISCOVERY_TYPES.contains(&t.as_str()))
    {
        bail!(
            "{unknown:?} is not a discovery type; the types are {}",
            DISCOVERY_TYPES.join(", ")
        );
    }
    Ok(())
}

/// `map_to_hosts`, then only the fixtures of `types` (all when `types` is empty). The host
/// files map the agents to hosts also when their type is not compared.
pub fn map_types_to_hosts<'a>(
    fixtures: &'a [Fixture],
    hosts: &[HostInfo],
    types: &[String],
) -> Result<Vec<(String, &'a Fixture)>> {
    check_types(types)?;
    let mut mapping = map_to_hosts(fixtures, hosts)?;
    if !types.is_empty() {
        mapping.retain(|(_, f)| types.contains(&f.discovery_type));
    }
    ensure!(
        !mapping.is_empty(),
        "the fixture folder has no file of the types {}",
        types.join(", ")
    );
    Ok(mapping)
}

/// Maps each fixture to a fake host. A host whose agent ID is the fixture agent ID (an
/// imported host forces it) takes the files of that agent, with or without a host discovery
/// file. Otherwise the host discovery of a fixture agent names its host. The other files of
/// that agent (cluster, SAP system, cloud, subscription, saptune) follow their agent ID to
/// the same host.
pub fn map_to_hosts<'a>(
    fixtures: &'a [Fixture],
    hosts: &[HostInfo],
) -> Result<Vec<(String, &'a Fixture)>> {
    let mut host_of_agent: BTreeMap<&str, String> = BTreeMap::new();
    for fixture in fixtures
        .iter()
        .filter(|f| f.discovery_type == HOST_DISCOVERY)
    {
        if let Some(host) = hosts.iter().find(|h| h.agent_id == fixture.agent_id) {
            host_of_agent.insert(&fixture.agent_id, host.name.clone());
            continue;
        }
        let name = fixture
            .payload
            .get("hostname")
            .and_then(Value::as_str)
            .with_context(|| format!("{} has no payload.hostname", fixture.file.display()))?;
        ensure!(
            hosts.iter().any(|h| h.name == name),
            "fixture host {name:?} ({}) is not a host of the stack; the stack has {:?}",
            fixture.file.display(),
            hosts.iter().map(|h| h.name.as_str()).collect::<Vec<_>>()
        );
        host_of_agent.insert(&fixture.agent_id, name.to_string());
    }
    // A file of an agent without host discovery beside it (a photofinish entry of single
    // files) goes to the host that forces its agent ID.
    for fixture in fixtures {
        if let Some(host) = hosts.iter().find(|h| h.agent_id == fixture.agent_id) {
            host_of_agent
                .entry(&fixture.agent_id)
                .or_insert_with(|| host.name.clone());
        }
    }
    fixtures
        .iter()
        .map(|fixture| {
            let host = host_of_agent
                .get(fixture.agent_id.as_str())
                .with_context(|| {
                    format!(
                        "fixture agent {} ({}) has no {HOST_DISCOVERY} file, so no host name",
                        fixture.agent_id,
                        fixture.file.display()
                    )
                })?;
            Ok((host.clone(), fixture))
        })
        .collect()
}

/// The host and discovery type pairs that the controller must hold before a comparison.
pub fn wanted(mapping: &[(String, &Fixture)]) -> BTreeSet<(String, String)> {
    wanted_expecting(mapping, &Expectations::default())
}

/// `wanted`, without the pairs that the expectations list as absent: the agent never sends
/// them.
pub fn wanted_expecting(
    mapping: &[(String, &Fixture)],
    expectations: &Expectations,
) -> BTreeSet<(String, String)> {
    mapping
        .iter()
        .filter(|(host, f)| !expectations.absent(host, &f.discovery_type))
        .map(|(host, f)| (host.clone(), f.discovery_type.clone()))
        .collect()
}

/// The pairs of `wanted` that `collected` does not hold yet.
pub fn missing(
    wanted: &BTreeSet<(String, String)>,
    collected: &[CollectedPayload],
) -> Vec<(String, String)> {
    let have: BTreeSet<(String, String)> = collected
        .iter()
        .filter_map(|c| Some((c.host.clone()?, c.discovery_type.clone())))
        .collect();
    wanted.difference(&have).cloned().collect()
}

/// The comparison rules: see `ignore.yaml` for the meaning of each list.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    #[serde(default)]
    pub ignore: Vec<PathRule>,
    #[serde(default)]
    pub unordered: Vec<PathRule>,
    #[serde(default)]
    pub text: Vec<PathRule>,
    #[serde(default)]
    pub stack_address: Vec<StackAddressRule>,
    #[serde(default)]
    pub drop_address: Vec<DropAddressRule>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathRule {
    /// A discovery type, or `*` for every type.
    pub discovery_type: String,
    pub path: Pattern,
    pub reason: String,
    /// An ID that `ids.yaml` maps: with an ID map, the rule gives way and the fixture value
    /// is replaced by the ID that the fake hosts send, so the IDs compare.
    #[serde(default)]
    pub mapped: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackAddressRule {
    pub discovery_type: String,
    /// The list of addresses.
    pub list: Pattern,
    /// Lists whose items pair with the addresses by index, such as the netmasks.
    #[serde(default)]
    pub parallel: Vec<Pattern>,
    pub reason: String,
}

/// Addresses of one kind that both sides lose before the comparison, with the items at the
/// same index of the parallel lists.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DropAddressRule {
    pub discovery_type: String,
    pub list: Pattern,
    #[serde(default)]
    pub parallel: Vec<Pattern>,
    pub kind: AddressKind,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressKind {
    /// 127.0.0.0/8 and ::1.
    Loopback,
    /// 169.254.0.0/16 and fe80::/10.
    LinkLocal,
    /// A value that is not an IP address.
    Invalid,
}

impl AddressKind {
    fn matches(self, value: &Value) -> bool {
        let ip = value
            .as_str()
            .and_then(|s| s.parse::<std::net::IpAddr>().ok());
        match (self, ip) {
            (AddressKind::Invalid, ip) => ip.is_none(),
            (AddressKind::Loopback, Some(ip)) => ip.is_loopback(),
            (AddressKind::LinkLocal, Some(std::net::IpAddr::V4(v4))) => v4.is_link_local(),
            (AddressKind::LinkLocal, Some(std::net::IpAddr::V6(v6))) => {
                v6.segments()[0] & 0xffc0 == 0xfe80
            }
            _ => false,
        }
    }
}

impl Rules {
    /// The rules of `ignore.yaml`.
    pub fn shipped() -> Rules {
        Rules::from_yaml(SHIPPED_RULES).expect("the shipped ignore.yaml is valid")
    }

    pub fn from_yaml(text: &str) -> Result<Rules> {
        serde_yaml_ng::from_str(text).context("parsing the round-trip rules")
    }

    /// Whether the comparison skips `path` (written like a report path, `$.a[0].b`) of a
    /// payload of `discovery_type`, because an `ignore` rule matches it or a path above it.
    pub fn ignores(&self, discovery_type: &str, path: &str) -> bool {
        let Ok(pattern) = path.parse::<Pattern>() else {
            return false;
        };
        let segments: Option<Vec<Segment>> = pattern
            .0
            .into_iter()
            .map(|s| match s {
                PatternSegment::Key(k) => Some(Segment::Key(k)),
                PatternSegment::Index(i) => Some(Segment::Index(i)),
                PatternSegment::AnyKey | PatternSegment::AnyIndex => None,
            })
            .collect();
        let Some(segments) = segments else {
            return false;
        };
        (0..=segments.len()).any(|n| Rules::matches(&self.ignore, discovery_type, &segments[..n]))
    }

    /// `ignores`, with the rules marked `mapped` left out: whether a path stays ignored when
    /// the comparison has an ID map.
    pub fn ignores_unmapped(&self, discovery_type: &str, path: &str) -> bool {
        Rules {
            ignore: self.ignore.iter().filter(|r| !r.mapped).cloned().collect(),
            ..Rules::default()
        }
        .ignores(discovery_type, path)
    }

    fn matches(rules: &[PathRule], discovery_type: &str, path: &[Segment]) -> bool {
        rules.iter().any(|r| {
            (r.discovery_type == "*" || r.discovery_type == discovery_type) && r.path.matches(path)
        })
    }
}

/// One step of a path into a payload.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Key(String),
    Index(usize),
}

/// Writes a path the way the report and `ignore.yaml` spell it: `$.a[0]["b c"]`.
fn path_text(path: &[Segment]) -> String {
    let mut out = String::from("$");
    for segment in path {
        match segment {
            Segment::Key(key) if plain_name(key) => {
                out.push('.');
                out.push_str(key);
            }
            Segment::Key(key) => {
                out.push('[');
                out.push_str(&serde_json::to_string(key).unwrap_or_default());
                out.push(']');
            }
            Segment::Index(i) => out.push_str(&format!("[{i}]")),
        }
    }
    out
}

/// The path of `key` below `base`, written like the report: `$.a.b`, or `$.a["b c"]` for a
/// key that is not a plain name.
pub fn key_path(base: &str, key: &str) -> String {
    if plain_name(key) {
        format!("{base}.{key}")
    } else {
        format!("{base}[{}]", serde_json::to_string(key).unwrap_or_default())
    }
}

fn plain_name(key: &str) -> bool {
    key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A path with wildcards: `[*]` matches any index, `.*` any key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern(Vec<PatternSegment>);

#[derive(Debug, Clone, PartialEq, Eq)]
enum PatternSegment {
    Key(String),
    Index(usize),
    AnyKey,
    AnyIndex,
}

impl Pattern {
    fn matches(&self, path: &[Segment]) -> bool {
        self.0.len() == path.len()
            && self.0.iter().zip(path).all(|(p, s)| match (p, s) {
                (PatternSegment::Key(a), Segment::Key(b)) => a == b,
                (PatternSegment::Index(a), Segment::Index(b)) => a == b,
                (PatternSegment::AnyKey, Segment::Key(_))
                | (PatternSegment::AnyIndex, Segment::Index(_)) => true,
                _ => false,
            })
    }
}

impl std::str::FromStr for Pattern {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Pattern> {
        let rest = text
            .strip_prefix('$')
            .with_context(|| format!("path {text:?} must start with $"))?;
        let chars: Vec<char> = rest.chars().collect();
        let mut segments = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            match chars[i] {
                '.' => {
                    let start = i + 1;
                    let mut end = start;
                    while end < chars.len() && chars[end] != '.' && chars[end] != '[' {
                        end += 1;
                    }
                    let name: String = chars[start..end].iter().collect();
                    ensure!(!name.is_empty(), "path {text:?} has an empty key");
                    segments.push(if name == "*" {
                        PatternSegment::AnyKey
                    } else {
                        PatternSegment::Key(name)
                    });
                    i = end;
                }
                '[' => {
                    let close = chars[i..]
                        .iter()
                        .position(|&c| c == ']')
                        .map(|p| p + i)
                        .with_context(|| format!("path {text:?} has an unclosed ["))?;
                    let inner: String = chars[i + 1..close].iter().collect();
                    segments.push(if inner == "*" {
                        PatternSegment::AnyIndex
                    } else if inner.starts_with('"') {
                        PatternSegment::Key(
                            serde_json::from_str(&inner)
                                .with_context(|| format!("path {text:?}: bad quoted key"))?,
                        )
                    } else {
                        PatternSegment::Index(
                            inner
                                .parse()
                                .with_context(|| format!("path {text:?}: bad index {inner:?}"))?,
                        )
                    });
                    i = close + 1;
                }
                other => bail!("path {text:?}: unexpected {other:?}"),
            }
        }
        Ok(Pattern(segments))
    }
}

impl<'de> Deserialize<'de> for Pattern {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Pattern, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// One value that differs. `None` means that the side has no value there.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Difference {
    pub path: String,
    pub fixture: Option<Value>,
    pub collected: Option<Value>,
}

/// The comparison of one fixture file with the payload of its host.
#[derive(Debug, Clone, Serialize)]
pub struct PayloadReport {
    pub host: String,
    pub discovery_type: String,
    pub fixture_agent_id: String,
    pub fixture_file: PathBuf,
    /// The differences that no expectation lists.
    pub differences: Vec<Difference>,
    /// The differences that `ids.yaml` lists.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub expected: Vec<Difference>,
    /// The agent never sends this payload, as `ids.yaml` says: it is not compared.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub absent: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// The number of differences over all payloads.
    pub differences: usize,
    pub payloads: Vec<PayloadReport>,
}

impl Report {
    /// 0: no differences. 1: differences.
    pub fn exit_code(&self) -> i32 {
        i32::from(self.differences > 0)
    }

    /// The report for people: the differences per host and discovery type.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for payload in &self.payloads {
            let file = payload
                .fixture_file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if payload.absent {
                out.push_str(&format!(
                    "{} {}: absent, as expected ({file})\n",
                    payload.host, payload.discovery_type
                ));
                continue;
            }
            let expected = if payload.expected.is_empty() {
                String::new()
            } else {
                format!(", {}", count(payload.expected.len(), "expected difference"))
            };
            if payload.differences.is_empty() {
                out.push_str(&format!(
                    "{} {}: equal{expected} ({file})\n",
                    payload.host, payload.discovery_type
                ));
                continue;
            }
            out.push_str(&format!(
                "{} {}: {}{expected} ({file})\n",
                payload.host,
                payload.discovery_type,
                count(payload.differences.len(), "difference")
            ));
            for d in &payload.differences {
                out.push_str(&format!(
                    "  {}: fixture {}, collected {}\n",
                    d.path,
                    side(d.fixture.as_ref()),
                    side(d.collected.as_ref())
                ));
            }
        }
        let differing = self
            .payloads
            .iter()
            .filter(|p| !p.differences.is_empty())
            .count();
        if self.differences == 0 {
            out.push_str(&format!(
                "{} payloads, no differences\n",
                self.payloads.len()
            ));
        } else {
            out.push_str(&format!(
                "{} in {differing} of {} payloads\n",
                count(self.differences, "difference"),
                self.payloads.len()
            ));
        }
        out
    }
}

/// "1 difference", "2 differences".
fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// A value as the text report shows it: compact JSON, cut after 120 characters.
fn side(value: Option<&Value>) -> String {
    match value {
        None => "missing".to_string(),
        Some(value) => {
            let text = value.to_string();
            if text.chars().count() > 120 {
                format!("{}...", text.chars().take(117).collect::<String>())
            } else {
                text
            }
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text())
    }
}

/// Compares every fixture with the payload that the controller holds for its host and
/// discovery type. A pair without a payload is an error: the caller waits for them first.
pub fn compare(
    rules: &Rules,
    fixtures: &[Fixture],
    hosts: &[HostInfo],
    collected: &[CollectedPayload],
) -> Result<Report> {
    compare_types(rules, fixtures, &[], hosts, collected)
}

/// `compare` for the fixtures of `types` only (see `map_types_to_hosts`).
pub fn compare_types(
    rules: &Rules,
    fixtures: &[Fixture],
    types: &[String],
    hosts: &[HostInfo],
    collected: &[CollectedPayload],
) -> Result<Report> {
    compare_expecting(
        rules,
        fixtures,
        types,
        hosts,
        collected,
        &Expectations::default(),
    )
}

/// `compare_types` with the expectations of an `ids.yaml`: the fixture IDs map to the IDs of
/// the fake hosts and compare, a listed difference does not count, and an absent payload is
/// not compared.
pub fn compare_expecting(
    rules: &Rules,
    fixtures: &[Fixture],
    types: &[String],
    hosts: &[HostInfo],
    collected: &[CollectedPayload],
    expectations: &Expectations,
) -> Result<Report> {
    // The payloads of an agent that no fake host runs are absent by agent ID.
    let present = expectations.present(fixtures);
    let mapping = if present.is_empty() {
        Vec::new()
    } else {
        map_types_to_hosts(&present, hosts, types)?
    };
    // The ID rules give way to the map: the fixture IDs at their paths become the IDs of the
    // fake hosts.
    let mapped: Vec<PathRule> = if expectations.payload_ids.is_empty() {
        Vec::new()
    } else {
        rules.ignore.iter().filter(|r| r.mapped).cloned().collect()
    };
    let mapped_rules;
    let rules = if expectations.payload_ids.is_empty() {
        rules
    } else {
        mapped_rules = Rules {
            ignore: rules.ignore.iter().filter(|r| !r.mapped).cloned().collect(),
            ..rules.clone()
        };
        &mapped_rules
    };
    let mut payloads: Vec<PayloadReport> = fixtures
        .iter()
        .filter(|f| expectations.absent(&f.agent_id, &f.discovery_type))
        .map(|f| PayloadReport {
            host: f.agent_id.clone(),
            discovery_type: f.discovery_type.clone(),
            fixture_agent_id: f.agent_id.clone(),
            fixture_file: f.file.clone(),
            differences: Vec::new(),
            expected: Vec::new(),
            absent: true,
        })
        .collect();
    for (host, fixture) in mapping {
        if expectations.absent(&host, &fixture.discovery_type) {
            payloads.push(PayloadReport {
                host,
                discovery_type: fixture.discovery_type.clone(),
                fixture_agent_id: fixture.agent_id.clone(),
                fixture_file: fixture.file.clone(),
                differences: Vec::new(),
                expected: Vec::new(),
                absent: true,
            });
            continue;
        }
        let found = collected
            .iter()
            .find(|c| {
                c.host.as_deref() == Some(host.as_str())
                    && c.discovery_type == fixture.discovery_type
            })
            .with_context(|| {
                format!(
                    "the controller holds no {} payload of {host}",
                    fixture.discovery_type
                )
            })?;
        let stack_ip = hosts
            .iter()
            .find(|h| h.name == host)
            .map(|h| h.ip.clone())
            .unwrap_or_default();
        let mut payload = found.payload.clone();
        drop_stack_address(rules, &fixture.discovery_type, &mut payload, &stack_ip);
        drop_addresses(rules, &fixture.discovery_type, &mut payload);
        let mut wanted = fixture.payload.clone();
        drop_addresses(rules, &fixture.discovery_type, &mut wanted);
        map_ids(
            &mapped,
            &fixture.discovery_type,
            &mut wanted,
            &expectations.payload_ids,
        );
        // An expected value is what the agent sends there: it replaces the fixture value.
        for (path, value) in expectations.values(&host, &fixture.discovery_type) {
            let pattern: Pattern = path
                .parse()
                .with_context(|| format!("the expected value of {host} at {path}"))?;
            match at_mut(&mut wanted, &pattern) {
                Some(slot) => *slot = value.clone(),
                None => bail!(
                    "{host} {}: ids.yaml expects a value at {path}, and the fixture has no {path}",
                    fixture.discovery_type
                ),
            }
        }
        let mut differences = Vec::new();
        Comparison {
            rules,
            discovery_type: &fixture.discovery_type,
            out: &mut differences,
        }
        .diff(&mut Vec::new(), Some(&wanted), Some(&payload));
        let (expected, differences): (Vec<Difference>, Vec<Difference>) = differences
            .into_iter()
            .partition(|d| expectations.covers(&host, &fixture.discovery_type, &d.path));
        payloads.push(PayloadReport {
            host,
            discovery_type: fixture.discovery_type.clone(),
            fixture_agent_id: fixture.agent_id.clone(),
            fixture_file: fixture.file.clone(),
            differences,
            expected,
            absent: false,
        });
    }
    payloads.sort_by(|a, b| (&a.host, &a.discovery_type).cmp(&(&b.host, &b.discovery_type)));
    let differences = payloads.iter().map(|p| p.differences.len()).sum();
    Ok(Report {
        differences,
        payloads,
    })
}

/// Replaces each fixture ID at the paths of the `mapped` rules with the ID that the fake
/// hosts send. An ID that the map does not hold stays, and so differs.
fn map_ids(
    mapped: &[PathRule],
    discovery_type: &str,
    payload: &mut Value,
    ids: &BTreeMap<String, String>,
) {
    for rule in mapped
        .iter()
        .filter(|r| r.discovery_type == "*" || r.discovery_type == discovery_type)
    {
        for_each_at(payload, &rule.path.0, &mut |value| {
            if let Some(id) = value.as_str().and_then(|v| ids.get(v)) {
                *value = Value::String(id.clone());
            }
        });
    }
}

/// Calls `f` on every value at a pattern, wildcards included.
fn for_each_at(value: &mut Value, pattern: &[PatternSegment], f: &mut dyn FnMut(&mut Value)) {
    let Some((first, rest)) = pattern.split_first() else {
        f(value);
        return;
    };
    match (first, value) {
        (PatternSegment::Key(key), Value::Object(map)) => {
            if let Some(next) = map.get_mut(key) {
                for_each_at(next, rest, f);
            }
        }
        (PatternSegment::AnyKey, Value::Object(map)) => {
            for next in map.values_mut() {
                for_each_at(next, rest, f);
            }
        }
        (PatternSegment::Index(i), Value::Array(items)) => {
            if let Some(next) = items.get_mut(*i) {
                for_each_at(next, rest, f);
            }
        }
        (PatternSegment::AnyIndex, Value::Array(items)) => {
            for next in items {
                for_each_at(next, rest, f);
            }
        }
        _ => {}
    }
}

/// The value at a pattern without wildcards.
fn at_mut<'a>(value: &'a mut Value, pattern: &Pattern) -> Option<&'a mut Value> {
    let mut current = value;
    for segment in &pattern.0 {
        current = match segment {
            PatternSegment::Key(key) => current.get_mut(key.as_str())?,
            PatternSegment::Index(i) => current.get_mut(*i)?,
            PatternSegment::AnyKey | PatternSegment::AnyIndex => return None,
        };
    }
    Some(current)
}

/// Removes the stack IP of the host from the address list, and the items at its index from
/// the parallel lists.
fn drop_stack_address(rules: &Rules, discovery_type: &str, payload: &mut Value, stack_ip: &str) {
    if stack_ip.is_empty() {
        return;
    }
    for rule in rules
        .stack_address
        .iter()
        .filter(|r| r.discovery_type == "*" || r.discovery_type == discovery_type)
    {
        let Some(index) = at_mut(payload, &rule.list)
            .and_then(Value::as_array_mut)
            .and_then(|items| {
                let index = items.iter().position(|v| v.as_str() == Some(stack_ip))?;
                items.remove(index);
                Some(index)
            })
        else {
            continue;
        };
        for parallel in &rule.parallel {
            if let Some(items) = at_mut(payload, parallel).and_then(Value::as_array_mut)
                && index < items.len()
            {
                items.remove(index);
            }
        }
    }
}

/// Removes the addresses of the `drop_address` kinds from the list, and the items at their
/// indexes from the parallel lists.
fn drop_addresses(rules: &Rules, discovery_type: &str, payload: &mut Value) {
    for rule in rules
        .drop_address
        .iter()
        .filter(|r| r.discovery_type == "*" || r.discovery_type == discovery_type)
    {
        let Some(items) = at_mut(payload, &rule.list).and_then(Value::as_array_mut) else {
            continue;
        };
        let indexes: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, v)| rule.kind.matches(v))
            .map(|(i, _)| i)
            .collect();
        for &i in indexes.iter().rev() {
            items.remove(i);
        }
        for parallel in &rule.parallel {
            if let Some(items) = at_mut(payload, parallel).and_then(Value::as_array_mut) {
                for &i in indexes.iter().rev() {
                    if i < items.len() {
                        items.remove(i);
                    }
                }
            }
        }
    }
}

struct Comparison<'a> {
    rules: &'a Rules,
    discovery_type: &'a str,
    out: &'a mut Vec<Difference>,
}

/// Null and a missing key both mean "no value".
fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

/// An empty list, map or string.
fn is_empty(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        Value::String(text) => text.is_empty(),
        _ => false,
    }
}

/// The text a scalar compares as, for the `text` rules.
fn as_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn scalars_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x == y || x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

impl Comparison<'_> {
    fn push(&mut self, path: &[Segment], fixture: Option<&Value>, collected: Option<&Value>) {
        self.out.push(Difference {
            path: path_text(path),
            fixture: fixture.cloned(),
            collected: collected.cloned(),
        });
    }

    fn diff(
        &mut self,
        path: &mut Vec<Segment>,
        fixture: Option<&Value>,
        collected: Option<&Value>,
    ) {
        if Rules::matches(&self.rules.ignore, self.discovery_type, path) {
            return;
        }
        let (fixture, collected) = (present(fixture), present(collected));
        match (fixture, collected) {
            (None, None) => {}
            // Go writes a nil slice or map as null; an older agent may send [] or {}. A string
            // field sends "" or no key at all, as its omitempty tag says.
            (None, Some(value)) | (Some(value), None) if is_empty(value) => {}
            (Some(Value::Object(f)), Some(Value::Object(c))) => {
                // Keys that only the collected payload has are newer agent fields.
                for (key, value) in f {
                    path.push(Segment::Key(key.clone()));
                    self.diff(path, Some(value), c.get(key));
                    path.pop();
                }
            }
            (Some(Value::Array(f)), Some(Value::Array(c))) => {
                let (f, c) = if Rules::matches(&self.rules.unordered, self.discovery_type, path) {
                    (sorted(f), sorted(c))
                } else {
                    (f.clone(), c.clone())
                };
                for i in 0..f.len().max(c.len()) {
                    path.push(Segment::Index(i));
                    match (f.get(i), c.get(i)) {
                        (Some(a), Some(b)) => self.diff(path, Some(a), Some(b)),
                        // An item that only one list has: the lengths differ, whatever the
                        // item is.
                        (a, b) => {
                            if !Rules::matches(&self.rules.ignore, self.discovery_type, path) {
                                self.push(path, a, b);
                            }
                        }
                    }
                    path.pop();
                }
            }
            (Some(f), Some(c)) if !f.is_object() && !f.is_array() => {
                let equal = if Rules::matches(&self.rules.text, self.discovery_type, path) {
                    !c.is_object() && !c.is_array() && as_text(f) == as_text(c)
                } else {
                    scalars_equal(f, c)
                };
                if !equal {
                    self.push(path, Some(f), Some(c));
                }
            }
            (f, c) => self.push(path, f, c),
        }
    }
}

/// A list sorted by the canonical JSON of its items.
fn sorted(items: &[Value]) -> Vec<Value> {
    let mut items = items.to_vec();
    items.sort_by_cached_key(Value::to_string);
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_parse_keys_indexes_and_wildcards() {
        let pattern: Pattern = r#"$[*].Instances[0].a.*["publish time"]"#.parse().unwrap();
        assert_eq!(
            pattern.0,
            [
                PatternSegment::AnyIndex,
                PatternSegment::Key("Instances".into()),
                PatternSegment::Index(0),
                PatternSegment::Key("a".into()),
                PatternSegment::AnyKey,
                PatternSegment::Key("publish time".into()),
            ]
        );
        assert!("Instances".parse::<Pattern>().is_err());
        assert!("$.a[".parse::<Pattern>().is_err());
        assert!("$.a..b".parse::<Pattern>().is_err());
    }

    #[test]
    fn paths_print_like_patterns() {
        let path = [
            Segment::Index(0),
            Segment::Key("SAPControl".into()),
            Segment::Key("publish time".into()),
        ];
        let text = path_text(&path);
        assert_eq!(text, r#"$[0].SAPControl["publish time"]"#);
        assert!(text.parse::<Pattern>().unwrap().matches(&path));
    }
}
