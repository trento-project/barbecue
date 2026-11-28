// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `ha_cluster_discovery` (agent v3.2.0 internal/core/cluster) back to the inputs of a model
//! cluster: the CIB and crm_mon XML trees, the SBD config and the `sbd dump`/`list` answers,
//! the state that `crmadmin -qS` prints, and the corosync cluster name.
//!
//! The agent reads XML with encoding/xml into the structs of `cib/data.go` and
//! `crmmon/data.go`: attributes become fields, a missing attribute is the zero value, and
//! `a>b` lists flatten every `b` below every `a`. The trees below give those structs the
//! fixture values. What the structs drop (set ids, other elements, the order between element
//! kinds) is chosen here, so any choice gives the same payload.

use super::Note;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// A tree element `{tag, attrs, children}` without empty parts.
fn element(tag: &str, attrs: Map<String, Value>, children: Vec<Value>) -> Value {
    let mut out = Map::new();
    out.insert("tag".into(), json!(tag));
    if !attrs.is_empty() {
        out.insert("attrs".into(), Value::Object(attrs));
    }
    if !children.is_empty() {
        out.insert("children".into(), Value::Array(children));
    }
    Value::Object(out)
}

/// An attribute value as Go reads it back: text for strings, numbers and booleans. An empty
/// string or null is no attribute, which Go reads as the zero value too.
fn attr_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// The attributes of `object` for the `(payload key, XML attribute)` pairs.
fn attrs(object: &Value, pairs: &[(&str, &str)]) -> Map<String, Value> {
    pairs
        .iter()
        .filter_map(|(key, attr)| {
            object
                .get(*key)
                .and_then(attr_text)
                .map(|text| ((*attr).to_string(), json!(text)))
        })
        .collect()
}

fn items(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

const NVPAIR: &[(&str, &str)] = &[("Id", "id"), ("Name", "name"), ("Value", "value")];

fn nvpairs(list: Option<&Value>) -> Vec<Value> {
    items(list)
        .iter()
        .map(|a| element("nvpair", attrs(a, NVPAIR), vec![]))
        .collect()
}

/// `<tag id="<id>"><nvpair/>...</tag>`, or nothing for an empty list.
fn nvset(tag: &str, id: String, list: Option<&Value>) -> Option<Value> {
    let pairs = nvpairs(list);
    (!pairs.is_empty())
        .then(|| element(tag, Map::from_iter([("id".to_string(), json!(id))]), pairs))
}

/// The set id of a cluster property: `cib-bootstrap-options-have-watchdog` belongs to
/// `cib-bootstrap-options`, `SAPHanaSR-hana_h4p_site_lpt_TWO` to `SAPHanaSR`.
fn property_set_id(property: &Value) -> String {
    let id = property
        .get("Id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let name = property
        .get("Name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    id.strip_suffix(name)
        .and_then(|prefix| prefix.strip_suffix('-'))
        .filter(|prefix| !prefix.is_empty())
        .unwrap_or("cib-bootstrap-options")
        .to_string()
}

/// `Configuration.CrmConfig.ClusterProperties` flattens every cluster_property_set. Runs of
/// properties with one set id share a set, so the flat order stays.
fn crm_config(properties: Option<&Value>) -> Value {
    let mut sets: Vec<(String, Vec<Value>)> = Vec::new();
    for property in items(properties) {
        let id = property_set_id(property);
        let pair = element("nvpair", attrs(property, NVPAIR), vec![]);
        match sets.last_mut() {
            Some((last, pairs)) if *last == id => pairs.push(pair),
            _ => sets.push((id, vec![pair])),
        }
    }
    element(
        "crm_config",
        Map::new(),
        sets.into_iter()
            .map(|(id, pairs)| {
                element(
                    "cluster_property_set",
                    Map::from_iter([("id".to_string(), json!(id))]),
                    pairs,
                )
            })
            .collect(),
    )
}

const PRIMITIVE: &[(&str, &str)] = &[
    ("Id", "id"),
    ("Class", "class"),
    ("Type", "type"),
    ("Provider", "provider"),
];
const OPERATION: &[(&str, &str)] = &[
    ("Id", "id"),
    ("Name", "name"),
    ("Role", "role"),
    ("Interval", "interval"),
    ("Timeout", "timeout"),
];

fn text_of<'a>(object: &'a Value, key: &str) -> &'a str {
    object.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A primitive, or `None` for the zero value that a clone without a primitive child gives.
fn primitive(p: &Value) -> Option<Value> {
    let mut children = Vec::new();
    let id = text_of(p, "Id");
    children.extend(nvset(
        "instance_attributes",
        format!("{id}-instance_attributes"),
        p.get("InstanceAttributes"),
    ));
    children.extend(nvset(
        "meta_attributes",
        format!("{id}-meta_attributes"),
        p.get("MetaAttributes"),
    ));
    let ops: Vec<Value> = items(p.get("Operations"))
        .iter()
        .map(|op| element("op", attrs(op, OPERATION), vec![]))
        .collect();
    if !ops.is_empty() {
        children.push(element("operations", Map::new(), ops));
    }
    let attrs = attrs(p, PRIMITIVE);
    (!attrs.is_empty() || !children.is_empty()).then(|| element("primitive", attrs, children))
}

/// A master or clone: one meta_attributes set and its only primitive child.
fn clone(tag: &str, c: &Value) -> Value {
    let id = text_of(c, "Id");
    let mut children = Vec::new();
    children.extend(nvset(
        "meta_attributes",
        format!("{id}-meta_attributes"),
        c.get("MetaAttributes"),
    ));
    children.extend(c.get("Primitive").and_then(primitive));
    element(tag, attrs(c, &[("Id", "id")]), children)
}

/// `Cib` back to the tree of `cibadmin --query --local`.
pub fn cib_tree(cib: &Value) -> Value {
    let configuration = cib.get("Configuration").unwrap_or(&Value::Null);
    let nodes: Vec<Value> = items(configuration.get("Nodes"))
        .iter()
        .map(|n| {
            let id = text_of(n, "Id");
            element(
                "node",
                attrs(n, &[("Id", "id"), ("Uname", "uname")]),
                nvset(
                    "instance_attributes",
                    format!("nodes-{id}"),
                    n.get("InstanceAttributes"),
                )
                .into_iter()
                .collect(),
            )
        })
        .collect();
    let resources = configuration.get("Resources").unwrap_or(&Value::Null);
    let mut resource_children: Vec<Value> = items(resources.get("Primitives"))
        .iter()
        .filter_map(primitive)
        .collect();
    resource_children.extend(
        items(resources.get("Masters"))
            .iter()
            .map(|c| clone("master", c)),
    );
    resource_children.extend(
        items(resources.get("Clones"))
            .iter()
            .map(|c| clone("clone", c)),
    );
    resource_children.extend(items(resources.get("Groups")).iter().map(|g| {
        element(
            "group",
            attrs(g, &[("Id", "id")]),
            items(g.get("Primitives"))
                .iter()
                .filter_map(primitive)
                .collect(),
        )
    }));
    let locations: Vec<Value> = configuration
        .get("Constraints")
        .map(|c| items(c.get("RscLocations")))
        .unwrap_or_default()
        .iter()
        .map(|l| {
            element(
                "rsc_location",
                attrs(
                    l,
                    &[
                        ("Id", "id"),
                        ("Node", "node"),
                        ("Resource", "rsc"),
                        ("Role", "role"),
                        ("Score", "score"),
                    ],
                ),
                vec![],
            )
        })
        .collect();
    let crm_config = crm_config(
        configuration
            .get("CrmConfig")
            .and_then(|c| c.get("ClusterProperties")),
    );
    element(
        "cib",
        attrs(cib, &[("CRMFeatureSet", "crm_feature_set")]),
        vec![element(
            "configuration",
            Map::new(),
            vec![
                crm_config,
                element("nodes", Map::new(), nodes),
                element("resources", Map::new(), resource_children),
                element("constraints", Map::new(), locations),
            ],
        )],
    )
}

const NODE: &[(&str, &str)] = &[
    ("Name", "name"),
    ("Id", "id"),
    ("Online", "online"),
    ("Standby", "standby"),
    ("StandbyOnFail", "standby_onfail"),
    ("Maintenance", "maintenance"),
    ("Pending", "pending"),
    ("Unclean", "unclean"),
    ("Shutdown", "shutdown"),
    ("ExpectedUp", "expected_up"),
    ("DC", "is_dc"),
    ("ResourcesRunning", "resources_running"),
    ("Type", "type"),
];
const RESOURCE: &[(&str, &str)] = &[
    ("Id", "id"),
    ("Agent", "resource_agent"),
    ("Role", "role"),
    ("Active", "active"),
    ("Orphaned", "orphaned"),
    ("Removed", "removed"),
    ("Blocked", "blocked"),
    ("Managed", "managed"),
    ("Failed", "failed"),
    ("FailureIgnored", "failure_ignored"),
    ("NodesRunningOn", "nodes_running_on"),
];

/// A crm_mon resource. `Node` is a pointer in the agent: null is no `<node>` child.
fn resource(r: &Value) -> Value {
    let node = r.get("Node").filter(|n| n.is_object()).map(|n| {
        element(
            "node",
            attrs(n, &[("Name", "name"), ("Id", "id"), ("Cached", "cached")]),
            vec![],
        )
    });
    element("resource", attrs(r, RESOURCE), node.into_iter().collect())
}

fn resources_of(list: Option<&Value>) -> Vec<Value> {
    items(list).iter().map(resource).collect()
}

/// `Crmmon` back to the tree of `crm_mon -X --inactive`. The summary also names the DC
/// node in `current_dc`, which the agent does not read: `crmadmin -qD` and `crm_mon -1`
/// answer from it.
pub fn crm_mon_tree(crm_mon: &Value) -> Value {
    let summary = crm_mon.get("Summary").unwrap_or(&Value::Null);
    let part = |key: &str| summary.get(key).unwrap_or(&Value::Null);
    let mut summary_children = Vec::new();
    let dc = items(crm_mon.get("Nodes"))
        .iter()
        .find(|n| n.get("DC").and_then(Value::as_bool) == Some(true));
    if let Some(dc) = dc {
        summary_children.push(element(
            "current_dc",
            attrs(dc, &[("Name", "name"), ("Id", "id")]),
            vec![],
        ));
    }
    summary_children.push(element(
        "nodes_configured",
        attrs(part("Nodes"), &[("Number", "number")]),
        vec![],
    ));
    summary_children.push(element(
        "last_change",
        attrs(part("LastChange"), &[("Time", "time")]),
        vec![],
    ));
    summary_children.push(element(
        "resources_configured",
        attrs(
            part("Resources"),
            &[
                ("Number", "number"),
                ("Disabled", "disabled"),
                ("Blocked", "blocked"),
            ],
        ),
        vec![],
    ));
    summary_children.push(element(
        "cluster_options",
        attrs(
            part("ClusterOptions"),
            &[
                ("StonithEnabled", "stonith-enabled"),
                ("FencingEnabled", "fencing-enabled"),
                ("StonithTimeoutMs", "stonith-timeout-ms"),
                ("FencingTimeoutMs", "fencing-timeout-ms"),
            ],
        ),
        vec![],
    ));
    let nodes: Vec<Value> = items(crm_mon.get("Nodes"))
        .iter()
        .map(|n| element("node", attrs(n, NODE), vec![]))
        .collect();
    let mut resources = resources_of(crm_mon.get("Resources"));
    resources.extend(items(crm_mon.get("Clones")).iter().map(|c| {
        element(
            "clone",
            attrs(
                c,
                &[
                    ("Id", "id"),
                    ("MultiState", "multi_state"),
                    ("Managed", "managed"),
                    ("Failed", "failed"),
                    ("FailureIgnored", "failure_ignored"),
                    ("Unique", "unique"),
                ],
            ),
            resources_of(c.get("Resources")),
        )
    }));
    resources.extend(items(crm_mon.get("Groups")).iter().map(|g| {
        element(
            "group",
            attrs(g, &[("Id", "id"), ("Managed", "managed")]),
            resources_of(g.get("Resources")),
        )
    }));
    let node_attributes: Vec<Value> = crm_mon
        .get("NodeAttributes")
        .map(|a| items(a.get("Nodes")))
        .unwrap_or_default()
        .iter()
        .map(|n| {
            element(
                "node",
                attrs(n, &[("Name", "name")]),
                items(n.get("Attributes"))
                    .iter()
                    .map(|a| {
                        element(
                            "attribute",
                            attrs(a, &[("Name", "name"), ("Value", "value")]),
                            vec![],
                        )
                    })
                    .collect(),
            )
        })
        .collect();
    let node_history: Vec<Value> = crm_mon
        .get("NodeHistory")
        .map(|h| items(h.get("Nodes")))
        .unwrap_or_default()
        .iter()
        .map(|n| {
            element(
                "node",
                attrs(n, &[("Name", "name")]),
                items(n.get("ResourceHistory"))
                    .iter()
                    .map(|r| {
                        element(
                            "resource_history",
                            attrs(
                                r,
                                &[
                                    ("Name", "id"),
                                    ("MigrationThreshold", "migration-threshold"),
                                    ("FailCount", "fail-count"),
                                    ("Orphan", "orphan"),
                                    ("Removed", "removed"),
                                ],
                            ),
                            vec![],
                        )
                    })
                    .collect(),
            )
        })
        .collect();
    element(
        "crm_mon",
        attrs(crm_mon, &[("Version", "version")]),
        vec![
            element("summary", Map::new(), summary_children),
            element("nodes", Map::new(), nodes),
            element("resources", Map::new(), resources),
            element("node_attributes", Map::new(), node_attributes),
            element("node_history", Map::new(), node_history),
        ],
    )
}

/// `SBD` back to the /etc/sysconfig/sbd keys and the answers of `sbd -d <device> dump` and
/// `list` (internal/core/cluster/sbd.go). `config: null` is no file. A device whose status
/// is not `healthy` makes `dump` exit 1.
pub fn sbd_model(sbd: &Value, notes: &mut Vec<Note>) -> Value {
    let config = sbd.get("Config").cloned().unwrap_or(Value::Null);
    if let Some(map) = config.as_object() {
        for (key, value) in map {
            let text = value.as_str().unwrap_or_default();
            if text.contains(['$', '`', '\n']) {
                notes.push(Note {
                    path: crate::roundtrip::key_path("$.SBD.Config", key),
                    reason: "the value holds a character that envparse reads in another way".into(),
                });
            }
        }
    }
    let wanted: Vec<String> = config
        .get("SBD_DEVICE")
        .and_then(Value::as_str)
        .map(|d| d.trim_matches('"').split(';').map(str::to_string).collect())
        .unwrap_or_default();
    let devices: Vec<Value> = items(sbd.get("Devices"))
        .iter()
        .map(|d| {
            let dump = d.get("Dump").unwrap_or(&Value::Null);
            let mut dump_model = Map::new();
            for (from, to) in [
                ("Header", "header_version"),
                ("Uuid", "uuid"),
                ("Slots", "slots"),
                ("SectorSize", "sector_size"),
                ("TimeoutWatchdog", "timeout_watchdog"),
                ("TimeoutAllocate", "timeout_allocate"),
                ("TimeoutLoop", "timeout_loop"),
                ("TimeoutMsgwait", "timeout_msgwait"),
            ] {
                if let Some(value) = dump.get(from).filter(|v| !v.is_null()) {
                    dump_model.insert(to.into(), value.clone());
                }
            }
            let list: Vec<Value> = items(d.get("List"))
                .iter()
                .map(|n| json!({"id": n["Id"], "name": n["Name"], "status": n["Status"]}))
                .collect();
            json!({
                "device": d.get("Device").cloned().unwrap_or(json!("")),
                "status": d.get("Status").cloned().unwrap_or(json!("healthy")),
                "dump": dump_model,
                "list": list,
            })
        })
        .collect();
    for (i, device) in devices.iter().enumerate() {
        let name = device["device"].as_str().unwrap_or_default();
        if !wanted.iter().any(|w| w == name) {
            notes.push(Note {
                path: format!("$.SBD.Devices[{i}]"),
                reason: format!(
                    "device {name} is not in SBD_DEVICE, and the agent asks only for the \
                     devices of SBD_DEVICE (internal/core/cluster/sbd.go)"
                ),
            });
        }
    }
    let mut out = Map::new();
    out.insert("config".into(), config);
    if !devices.is_empty() {
        out.insert("devices".into(), Value::Array(devices));
    }
    Value::Object(out)
}

/// The corosync timings of the checks catalog 1.4.0 per provider (the values of the checks
/// lane's baselines). The payload does not carry them, and the corosync.conf and
/// corosync-cmapctl templates need them.
pub fn corosync_timings(provider: &str) -> Value {
    let (token, consensus, retransmits) = match provider {
        "azure" => (30000, 36000, 10),
        "aws" => (30000, 36000, 6),
        "gcp" => (20000, 24000, 10),
        _ => (5000, 6000, 10),
    };
    json!({
        "token": token,
        "consensus": consensus,
        "join": 60,
        "max_messages": 20,
        "token_retransmits_before_loss_const": retransmits,
    })
}

/// The DC flag that the agent derives for `host`: `is_dc` of the crm_mon node with the host
/// name (internal/core/cluster/cluster.go isDC).
pub fn dc_of(crm_mon: &Value, host: &str) -> bool {
    items(crm_mon.get("Nodes"))
        .iter()
        .find(|n| n.get("Name").and_then(Value::as_str) == Some(host))
        .and_then(|n| n.get("DC"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// `Crmmon` without the values that the round-trip ignores, to tell whether two nodes saw
/// the same cluster.
pub fn comparable_crm_mon(crm_mon: &Value) -> Value {
    let mut out = crm_mon.clone();
    if let Some(change) = out
        .get_mut("Summary")
        .and_then(|s| s.get_mut("LastChange"))
        .and_then(Value::as_object_mut)
    {
        change.remove("Time");
    }
    out
}

/// `SBD` as the agent reports it from a model with this SBD: the devices of SBD_DEVICE only
/// (internal/core/cluster/sbd.go).
fn reported_sbd(payload: &Value) -> Value {
    let mut sbd = payload.get("SBD").cloned().unwrap_or(Value::Null);
    let wanted: Vec<String> = sbd["Config"]["SBD_DEVICE"]
        .as_str()
        .map(|d| d.trim_matches('"').split(';').map(str::to_string).collect())
        .unwrap_or_default();
    if let Some(devices) = sbd.get_mut("Devices").and_then(Value::as_array_mut) {
        devices.retain(|d| {
            d.get("Device")
                .and_then(Value::as_str)
                .is_some_and(|name| wanted.iter().any(|w| w == name))
        });
    }
    sbd
}

/// One `ha_cluster_discovery` payload of a host, in host order.
pub struct NodePayload<'a> {
    pub host: String,
    /// `cloud.provider` of the host model, if it has one.
    pub provider: Option<String>,
    pub payload: &'a Value,
}

/// What the cluster payloads add to the model.
#[derive(Default)]
pub struct Clusters {
    /// The `clusters` list.
    pub clusters: Vec<Value>,
    /// `(host, note)` pairs for the header.
    pub notes: Vec<(String, Note)>,
    /// Hosts without a cloud model whose cluster payload names a provider: they get
    /// `cloud.provider`, so the cluster discovery finds the same provider.
    pub providers: Vec<(String, String)>,
}

fn str_of<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

/// The provider that the agent's probes find for a host model: `xen` answers no probe
/// (super::NO_PROVIDER), and on bare metal (super::NO_CLOUD) identification fails, which the
/// cluster discovery reports as "" too.
fn agent_provider(model_provider: &str) -> &str {
    if model_provider == super::NO_PROVIDER || model_provider == super::NO_CLOUD {
        ""
    } else {
        model_provider
    }
}

/// The pinned authkey of a model cluster: the fixture `Id` as text. The agent reports the MD5
/// of the authkey file (cluster.go getCorosyncAuthkeyMd5), so the fake cluster sends the MD5
/// of the fixture `Id`: a constant of the scenario, whatever the salt.
pub fn authkey_hex(fixture_id: &str) -> String {
    fixture_id.bytes().map(|b| format!("{b:02x}")).collect()
}

/// Groups the payloads by cluster `Id` into model clusters. The `Id` is the MD5 of the
/// authkey (not invertible): the nodes of one model cluster share one authkey, which the
/// import pins to the fixture `Id` ([`authkey_hex`]).
///
/// The trees, the state and SBD come from the first online node. Another node gets its own
/// CIB, crm_mon or state in `per_node` when its payload differs there, and `per_node.<host>
/// .online: false` when `crm_mon -1` failed on it (Online false).
///
/// The cluster of a fixture `Id` in `names` takes that model name: a photofinish variant keeps
/// the names of its base, so its patches find the cluster.
pub fn import_clusters(nodes: &[NodePayload], names: &BTreeMap<String, String>) -> Clusters {
    let mut out = Clusters::default();
    let mut groups: Vec<(String, Vec<&NodePayload>)> = Vec::new();
    for node in nodes.iter().filter(|n| n.payload.is_object()) {
        let id = str_of(node.payload, "Id").unwrap_or_default().to_string();
        match groups.iter_mut().find(|(g, _)| *g == id) {
            Some((_, members)) => members.push(node),
            None => groups.push((id, vec![node])),
        }
    }
    let mut taken: Vec<String> = Vec::new();
    for (id, members) in groups {
        let online =
            |n: &NodePayload| n.payload.get("Online").and_then(Value::as_bool) != Some(false);
        let reference = members.iter().find(|m| online(m)).copied();
        // Web takes the cluster details from the DC (clusters/cluster.ex), so the name comes
        // from the payload of the DC when one says it is the DC.
        let dc = members
            .iter()
            .find(|m| online(m) && m.payload.get("DC").and_then(Value::as_bool) == Some(true))
            .copied();
        let fixture_name = dc
            .or(reference)
            .or(members.first().copied())
            .and_then(|n| str_of(n.payload, "Name"))
            .unwrap_or_default()
            .to_string();
        let base = if fixture_name.is_empty() {
            format!("cluster_{}", id.chars().take(8).collect::<String>())
        } else {
            fixture_name.clone()
        };
        let name = match names.get(&id) {
            Some(name) => name.clone(),
            None => {
                let mut name = base.clone();
                let mut n = 2;
                while taken.contains(&name) {
                    name = format!("{base}_{n}");
                    n += 1;
                }
                name
            }
        };
        taken.push(name.clone());

        let provider = members
            .iter()
            .find_map(|m| m.provider.clone())
            .or_else(|| {
                reference
                    .and_then(|r| str_of(r.payload, "Provider"))
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let mut corosync = corosync_timings(&provider);
        if name != fixture_name {
            corosync["cluster_name"] = json!(fixture_name);
        }

        let mut cluster = Map::new();
        cluster.insert("name".into(), json!(name));
        cluster.insert("authkey_hex".into(), json!(authkey_hex(&id)));
        cluster.insert(
            "nodes".into(),
            members.iter().map(|m| json!(m.host)).collect(),
        );
        cluster.insert("corosync".into(), corosync);
        let mut sbd_notes = Vec::new();
        if let Some(reference) = reference {
            if let Some(state) = str_of(reference.payload, "State") {
                cluster.insert("state".into(), json!(state));
            }
            if let Some(sbd) = reference.payload.get("SBD").filter(|s| s.is_object()) {
                cluster.insert("sbd".into(), sbd_model(sbd, &mut sbd_notes));
            }
        } else {
            // No node online: the agent reads no SBD file after `crm_mon -1` fails, and no
            // payload has SBD values. `config: null` is no /etc/sysconfig/sbd.
            cluster.insert("sbd".into(), json!({ "config": null }));
        }
        for note in sbd_notes {
            out.notes
                .push((reference.map(|r| r.host.clone()).unwrap_or_default(), note));
        }

        let mut per_node = Map::new();
        for member in &members {
            let payload = member.payload;
            let mut view = Map::new();
            if !online(member) {
                view.insert("online".into(), json!(false));
            } else if let Some(reference) = reference.filter(|r| r.host != member.host) {
                let ref_payload = reference.payload;
                if payload.get("Cib") != ref_payload.get("Cib") {
                    view.insert("cib".into(), cib_tree(&payload["Cib"]));
                }
                let crm_mon = &payload["Crmmon"];
                if comparable_crm_mon(crm_mon) != comparable_crm_mon(&ref_payload["Crmmon"]) {
                    view.insert("crm_mon".into(), crm_mon_tree(crm_mon));
                }
                if let Some(state) = str_of(payload, "State")
                    && Some(state) != str_of(ref_payload, "State")
                {
                    view.insert("state".into(), json!(state));
                }
                if reported_sbd(payload) != reported_sbd(ref_payload) {
                    out.notes.push((
                        member.host.clone(),
                        Note {
                            path: "$.SBD".into(),
                            reason: format!(
                                "the nodes of a model cluster share one SBD setup, the one of {}",
                                reference.host
                            ),
                        },
                    ));
                }
            }
            if online(member) {
                let derived = dc_of(&payload["Crmmon"], &member.host);
                if payload.get("DC").and_then(Value::as_bool).unwrap_or(false) != derived {
                    out.notes.push((
                        member.host.clone(),
                        Note {
                            path: "$.DC".into(),
                            reason: format!(
                                "the agent sets DC from is_dc of the crm_mon node named after \
                                 the host (internal/core/cluster/cluster.go), and the crm_mon of \
                                 this payload gives {derived}"
                            ),
                        },
                    ));
                }
            }
            if let Some(own) = str_of(payload, "Name")
                && own != fixture_name
            {
                out.notes.push((
                    member.host.clone(),
                    Note {
                        path: "$.Name".into(),
                        reason: format!(
                            "the nodes of one cluster Id share one corosync.conf, whose \
                             cluster_name is {fixture_name:?}"
                        ),
                    },
                ));
            }
            let fixture_provider = str_of(payload, "Provider").unwrap_or_default();
            match &member.provider {
                None if !fixture_provider.is_empty() => {
                    out.providers
                        .push((member.host.clone(), fixture_provider.to_string()));
                }
                Some(model) if online(member) && agent_provider(model) != fixture_provider => {
                    out.notes.push((
                        member.host.clone(),
                        Note {
                            path: "$.Provider".into(),
                            reason: format!(
                                "the agent runs the cloud probes again (cluster.go), and they \
                                 find {:?} on this host",
                                agent_provider(model)
                            ),
                        },
                    ));
                }
                _ => {}
            }
            if !view.is_empty() {
                per_node.insert(member.host.clone(), Value::Object(view));
            }
        }
        if !per_node.is_empty() {
            cluster.insert("per_node".into(), Value::Object(per_node));
        }
        match reference {
            Some(reference) => {
                cluster.insert("cib".into(), cib_tree(&reference.payload["Cib"]));
                cluster.insert("crm_mon".into(), crm_mon_tree(&reference.payload["Crmmon"]));
            }
            // No node is online: the agent stops after `crm_mon -1`.
            None => {
                cluster.insert("cib".into(), element("cib", Map::new(), vec![]));
                cluster.insert("crm_mon".into(), element("crm_mon", Map::new(), vec![]));
            }
        }
        out.clusters.push(Value::Object(cluster));
    }
    out
}
