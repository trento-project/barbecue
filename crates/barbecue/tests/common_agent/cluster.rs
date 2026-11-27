// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The cluster discovery of agent v3.2.0 (internal/core/cluster) over a loaded controller.
//! The XML part follows encoding/xml as the structs of `cib/data.go` and `crmmon/data.go`
//! use it: a missing attribute is the zero value, `a>b` collects every `b` below every `a`,
//! a slice without items is null, and a struct field takes the first matching element.

use super::{exec, provider, raw_files};
use barbecue::controller::Controller;
use barbecue_core::identity::cluster_id;
use barbecue_core::xml::tree_from_xml;
use regex::Regex;
use serde_json::{Map, Value, json};

fn attr(element: &Value, name: &str) -> Value {
    json!(
        element["attrs"][name]
            .as_str()
            .map(str::to_string)
            .unwrap_or_default()
    )
}

/// strconv.ParseBool for the values that appear; a missing attribute is false.
fn attr_bool(element: &Value, name: &str) -> Value {
    json!(matches!(
        element["attrs"][name].as_str(),
        Some("1" | "t" | "T" | "true" | "TRUE" | "True")
    ))
}

fn attr_int(element: &Value, name: &str) -> Value {
    json!(
        element["attrs"][name]
            .as_str()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0)
    )
}

fn children<'a>(element: &'a Value, tag: &str) -> Vec<&'a Value> {
    element["children"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["tag"] == tag)
        .collect()
}

/// The first child with the tag, or an empty element: a struct field keeps its zero value.
fn first<'a>(element: &'a Value, tag: &str) -> &'a Value {
    static EMPTY: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| json!({}));
    children(element, tag).first().copied().unwrap_or(&EMPTY)
}

/// `xml:"a>b"`: every `b` child of every `a` child.
fn path_all<'a>(element: &'a Value, outer: &str, inner: &str) -> Vec<&'a Value> {
    children(element, outer)
        .into_iter()
        .flat_map(|o| children(o, inner))
        .collect()
}

/// A Go slice in JSON: null without items.
fn slice(items: Vec<Value>) -> Value {
    if items.is_empty() {
        Value::Null
    } else {
        Value::Array(items)
    }
}

fn object(pairs: &[(&str, Value)]) -> Value {
    Value::Object(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect::<Map<_, _>>(),
    )
}

fn nvpair(e: &Value) -> Value {
    object(&[
        ("Id", attr(e, "id")),
        ("Name", attr(e, "name")),
        ("Value", attr(e, "value")),
    ])
}

fn primitive(p: &Value) -> Value {
    object(&[
        ("Id", attr(p, "id")),
        ("Class", attr(p, "class")),
        ("Type", attr(p, "type")),
        ("Provider", attr(p, "provider")),
        (
            "InstanceAttributes",
            slice(
                path_all(p, "instance_attributes", "nvpair")
                    .into_iter()
                    .map(nvpair)
                    .collect(),
            ),
        ),
        (
            "MetaAttributes",
            slice(
                path_all(p, "meta_attributes", "nvpair")
                    .into_iter()
                    .map(nvpair)
                    .collect(),
            ),
        ),
        (
            "Operations",
            slice(
                path_all(p, "operations", "op")
                    .into_iter()
                    .map(|op| {
                        object(&[
                            ("Id", attr(op, "id")),
                            ("Name", attr(op, "name")),
                            ("Role", attr(op, "role")),
                            ("Interval", attr(op, "interval")),
                            ("Timeout", attr(op, "timeout")),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

fn clone(c: &Value) -> Value {
    object(&[
        ("Id", attr(c, "id")),
        (
            "MetaAttributes",
            slice(
                path_all(c, "meta_attributes", "nvpair")
                    .into_iter()
                    .map(nvpair)
                    .collect(),
            ),
        ),
        ("Primitive", primitive(first(c, "primitive"))),
    ])
}

/// cib.Root of `cibadmin --query --local`.
pub fn cib(root: &Value) -> Value {
    let configuration = first(root, "configuration");
    let resources = first(configuration, "resources");
    let all = |tag: &str, f: fn(&Value) -> Value| -> Value {
        slice(children(resources, tag).into_iter().map(f).collect())
    };
    object(&[
        ("CRMFeatureSet", attr(root, "crm_feature_set")),
        (
            "Configuration",
            object(&[
                (
                    "CrmConfig",
                    object(&[(
                        "ClusterProperties",
                        slice(
                            path_all(
                                first(configuration, "crm_config"),
                                "cluster_property_set",
                                "nvpair",
                            )
                            .into_iter()
                            .map(nvpair)
                            .collect(),
                        ),
                    )]),
                ),
                (
                    "Nodes",
                    slice(
                        path_all(configuration, "nodes", "node")
                            .into_iter()
                            .map(|n| {
                                object(&[
                                    ("Id", attr(n, "id")),
                                    ("Uname", attr(n, "uname")),
                                    (
                                        "InstanceAttributes",
                                        slice(
                                            path_all(n, "instance_attributes", "nvpair")
                                                .into_iter()
                                                .map(nvpair)
                                                .collect(),
                                        ),
                                    ),
                                ])
                            })
                            .collect(),
                    ),
                ),
                (
                    "Resources",
                    object(&[
                        ("Primitives", all("primitive", primitive)),
                        ("Masters", all("master", clone)),
                        ("Clones", all("clone", clone)),
                        (
                            "Groups",
                            all("group", |g| {
                                object(&[
                                    ("Id", attr(g, "id")),
                                    (
                                        "Primitives",
                                        slice(
                                            children(g, "primitive")
                                                .into_iter()
                                                .map(primitive)
                                                .collect(),
                                        ),
                                    ),
                                ])
                            }),
                        ),
                    ]),
                ),
                (
                    "Constraints",
                    object(&[(
                        "RscLocations",
                        slice(
                            children(first(configuration, "constraints"), "rsc_location")
                                .into_iter()
                                .map(|l| {
                                    object(&[
                                        ("Id", attr(l, "id")),
                                        ("Node", attr(l, "node")),
                                        ("Resource", attr(l, "rsc")),
                                        ("Role", attr(l, "role")),
                                        ("Score", attr(l, "score")),
                                    ])
                                })
                                .collect(),
                        ),
                    )]),
                ),
            ]),
        ),
    ])
}

fn resource(r: &Value) -> Value {
    let node = children(r, "node").first().map_or(Value::Null, |n| {
        object(&[
            ("Name", attr(n, "name")),
            ("Id", attr(n, "id")),
            ("Cached", attr_bool(n, "cached")),
        ])
    });
    object(&[
        ("Id", attr(r, "id")),
        ("Agent", attr(r, "resource_agent")),
        ("Role", attr(r, "role")),
        ("Active", attr_bool(r, "active")),
        ("Orphaned", attr_bool(r, "orphaned")),
        ("Removed", attr_bool(r, "removed")),
        ("Blocked", attr_bool(r, "blocked")),
        ("Managed", attr_bool(r, "managed")),
        ("Failed", attr_bool(r, "failed")),
        ("FailureIgnored", attr_bool(r, "failure_ignored")),
        ("NodesRunningOn", attr_int(r, "nodes_running_on")),
        ("Node", node),
    ])
}

fn resources(element: &Value) -> Value {
    slice(
        children(element, "resource")
            .into_iter()
            .map(resource)
            .collect(),
    )
}

/// crmmon.Root of `crm_mon -X --inactive`.
pub fn crm_mon(root: &Value) -> Value {
    let summary = first(root, "summary");
    let options = first(summary, "cluster_options");
    let configured = first(summary, "resources_configured");
    object(&[
        ("Version", attr(root, "version")),
        (
            "Summary",
            object(&[
                (
                    "Nodes",
                    object(&[(
                        "Number",
                        attr_int(first(summary, "nodes_configured"), "number"),
                    )]),
                ),
                (
                    "LastChange",
                    object(&[("Time", attr(first(summary, "last_change"), "time"))]),
                ),
                (
                    "Resources",
                    object(&[
                        ("Number", attr_int(configured, "number")),
                        ("Disabled", attr_int(configured, "disabled")),
                        ("Blocked", attr_int(configured, "blocked")),
                    ]),
                ),
                (
                    "ClusterOptions",
                    object(&[
                        ("StonithEnabled", attr_bool(options, "stonith-enabled")),
                        ("FencingEnabled", attr_bool(options, "fencing-enabled")),
                        ("StonithTimeoutMs", attr_int(options, "stonith-timeout-ms")),
                        ("FencingTimeoutMs", attr_int(options, "fencing-timeout-ms")),
                    ]),
                ),
            ]),
        ),
        (
            "Nodes",
            slice(
                path_all(root, "nodes", "node")
                    .into_iter()
                    .map(|n| {
                        object(&[
                            ("Name", attr(n, "name")),
                            ("Id", attr(n, "id")),
                            ("Online", attr_bool(n, "online")),
                            ("Standby", attr_bool(n, "standby")),
                            ("StandbyOnFail", attr_bool(n, "standby_onfail")),
                            ("Maintenance", attr_bool(n, "maintenance")),
                            ("Pending", attr_bool(n, "pending")),
                            ("Unclean", attr_bool(n, "unclean")),
                            ("Shutdown", attr_bool(n, "shutdown")),
                            ("ExpectedUp", attr_bool(n, "expected_up")),
                            ("DC", attr_bool(n, "is_dc")),
                            ("ResourcesRunning", attr_int(n, "resources_running")),
                            ("Type", attr(n, "type")),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "NodeAttributes",
            object(&[(
                "Nodes",
                slice(
                    children(first(root, "node_attributes"), "node")
                        .into_iter()
                        .map(|n| {
                            object(&[
                                ("Name", attr(n, "name")),
                                (
                                    "Attributes",
                                    slice(
                                        children(n, "attribute")
                                            .into_iter()
                                            .map(|a| {
                                                object(&[
                                                    ("Name", attr(a, "name")),
                                                    ("Value", attr(a, "value")),
                                                ])
                                            })
                                            .collect(),
                                    ),
                                ),
                            ])
                        })
                        .collect(),
                ),
            )]),
        ),
        (
            "NodeHistory",
            object(&[(
                "Nodes",
                slice(
                    children(first(root, "node_history"), "node")
                        .into_iter()
                        .map(|n| {
                            object(&[
                                ("Name", attr(n, "name")),
                                (
                                    "ResourceHistory",
                                    slice(
                                        children(n, "resource_history")
                                            .into_iter()
                                            .map(|r| {
                                                object(&[
                                                    ("Name", attr(r, "id")),
                                                    (
                                                        "MigrationThreshold",
                                                        attr_int(r, "migration-threshold"),
                                                    ),
                                                    ("FailCount", attr_int(r, "fail-count")),
                                                    ("Orphan", attr_bool(r, "orphan")),
                                                    ("Removed", attr_bool(r, "removed")),
                                                ])
                                            })
                                            .collect(),
                                    ),
                                ),
                            ])
                        })
                        .collect(),
                ),
            )]),
        ),
        ("Resources", resources(first(root, "resources"))),
        (
            "Clones",
            slice(
                path_all(root, "resources", "clone")
                    .into_iter()
                    .map(|c| {
                        object(&[
                            ("Id", attr(c, "id")),
                            ("MultiState", attr_bool(c, "multi_state")),
                            ("Managed", attr_bool(c, "managed")),
                            ("Failed", attr_bool(c, "failed")),
                            ("FailureIgnored", attr_bool(c, "failure_ignored")),
                            ("Unique", attr_bool(c, "unique")),
                            ("Resources", resources(c)),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "Groups",
            slice(
                path_all(root, "resources", "group")
                    .into_iter()
                    .map(|g| {
                        // UnmarshalXML of Group: managed defaults to true.
                        let managed = if g["attrs"]["managed"].is_null() {
                            json!(true)
                        } else {
                            attr_bool(g, "managed")
                        };
                        object(&[
                            ("Id", attr(g, "id")),
                            ("Managed", managed),
                            ("Resources", resources(g)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

/// envparse of /etc/sysconfig/sbd for the forms that the templates write: `KEY=value` or
/// `KEY="value"` with `\\` and `\"` escapes.
fn sysconfig(text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = match value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            Some(quoted) => quoted.replace("\\\"", "\"").replace("\\\\", "\\"),
            None => value.to_string(),
        };
        out.insert(key.trim().to_string(), json!(value));
    }
    out
}

fn first_match(text: &str, pattern: &str) -> String {
    Regex::new(pattern)
        .unwrap()
        .captures(text)
        .map(|c| c[1].to_string())
        .unwrap_or_default()
}

fn atoi(text: &str) -> i64 {
    text.parse().unwrap_or(0)
}

/// internal/core/cluster/sbd.go NewSBD.
async fn sbd(c: &Controller, host: &str, file: Option<&[u8]>) -> Value {
    let Some(file) = file else {
        return json!({"Devices": null, "Config": null});
    };
    let config = sysconfig(&String::from_utf8_lossy(file));
    let Some(device_list) = config.get("SBD_DEVICE").and_then(Value::as_str) else {
        return json!({"Devices": null, "Config": config});
    };
    let mut devices = Vec::new();
    let slot = Regex::new(r"(\d+)\s+(\S+)\s+(\S+)").unwrap();
    for device in device_list.trim_matches('"').split(';') {
        let dump = exec(c, host, &["/usr/sbin/sbd", "-d", device, "dump"]).await;
        let out = &dump.stdout;
        let list = exec(c, host, &["/usr/sbin/sbd", "-d", device, "list"]).await;
        let slots: Vec<Value> = slot
            .captures_iter(&list.stdout)
            .map(|m| json!({"Id": atoi(&m[1]), "Name": &m[2], "Status": &m[3]}))
            .collect();
        devices.push(json!({
            "Device": device,
            "Status": if dump.exit_code == 0 { "healthy" } else { "unhealthy" },
            "Dump": {
                "Header": first_match(out, r"Header version *: (.*)"),
                "Uuid": first_match(out, r"UUID *: (.*)"),
                "Slots": atoi(&first_match(out, r"Number of slots *: (.*)")),
                "SectorSize": atoi(&first_match(out, r"Sector size *: (.*)")),
                "TimeoutWatchdog": atoi(&first_match(out, r"Timeout \(watchdog\) *: (.*)")),
                "TimeoutAllocate": atoi(&first_match(out, r"Timeout \(allocate\) *: (.*)")),
                "TimeoutLoop": atoi(&first_match(out, r"Timeout \(loop\) *: (.*)")),
                "TimeoutMsgwait": atoi(&first_match(out, r"Timeout \(msgwait\) *: (.*)")),
            },
            "List": slots,
        }));
    }
    json!({"Devices": devices, "Config": config})
}

/// internal/core/cluster/corosync: `totem { cluster_name: <name> }`.
fn cluster_name(conf: &str) -> String {
    let mut section: Vec<String> = Vec::new();
    for line in conf.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_suffix('{') {
            section.push(name.trim().to_string());
        } else if line == "}" {
            section.pop();
        } else if let Some((key, value)) = line.split_once(':')
            && section == ["totem"]
            && key.trim() == "cluster_name"
        {
            return value.trim().to_string();
        }
    }
    String::new()
}

/// internal/core/cluster/cluster.go NewClusterWithDiscoveryTools. `Some(null)` when the host
/// is in no cluster (no authkey or corosync.conf): the agent posts null then.
pub async fn cluster_discovery(c: &Controller, host: &str) -> Option<Value> {
    let files = raw_files(c, host).await;
    let (Some(authkey), Some(conf)) = (
        files.get("/etc/corosync/authkey"),
        files.get("/etc/corosync/corosync.conf"),
    ) else {
        return Some(Value::Null);
    };
    let id = cluster_id(authkey);
    let name = cluster_name(&String::from_utf8_lossy(conf));
    let mut payload = Map::new();
    payload.insert("Id".into(), json!(id));
    if !name.is_empty() {
        payload.insert("Name".into(), json!(name));
    }
    if exec(c, host, &["/usr/sbin/crm_mon", "-1"]).await.exit_code != 0 {
        payload.insert("Cib".into(), cib(&json!({})));
        payload.insert("Crmmon".into(), crm_mon(&json!({})));
        payload.insert("SBD".into(), json!({"Devices": null, "Config": null}));
        payload.insert("DC".into(), json!(false));
        payload.insert("Provider".into(), json!(""));
        payload.insert("Online".into(), json!(false));
        payload.insert("State".into(), json!(""));
        return Some(Value::Object(payload));
    }
    let cib_out = exec(c, host, &["/usr/sbin/cibadmin", "--query", "--local"]).await;
    if cib_out.exit_code != 0 {
        return Some(Value::Null);
    }
    let mon_out = exec(c, host, &["/usr/sbin/crm_mon", "-X", "--inactive"]).await;
    if mon_out.exit_code != 0 {
        return Some(Value::Null);
    }
    let cib = cib(&tree_from_xml(&cib_out.stdout).unwrap());
    let crm_mon = crm_mon(&tree_from_xml(&mon_out.stdout).unwrap());
    let dc_out = exec(c, host, &["/usr/sbin/crmadmin", "-qD"]).await;
    let state = if dc_out.exit_code != 0 {
        "unknown".to_string()
    } else {
        let dc = dc_out.stdout.trim().to_string();
        let state = exec(c, host, &["/usr/sbin/crmadmin", "-qS", &dc]).await;
        if state.exit_code == 0 {
            state.stdout.trim().to_string()
        } else {
            "unknown".to_string()
        }
    };
    let dc = crm_mon["Nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|n| n["Name"] == host)
        .is_some_and(|n| n["DC"] == true);
    let sbd = sbd(c, host, files.get("/etc/sysconfig/sbd").map(Vec::as_slice)).await;
    let provider = provider(c, host).await.unwrap_or_default();
    payload.insert("Cib".into(), cib);
    payload.insert("Crmmon".into(), crm_mon);
    payload.insert("SBD".into(), sbd);
    payload.insert("DC".into(), json!(dc));
    payload.insert("Provider".into(), json!(provider));
    payload.insert("Online".into(), json!(true));
    payload.insert("State".into(), json!(state));
    Some(Value::Object(payload))
}
