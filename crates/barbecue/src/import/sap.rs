// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `sap_system_discovery` (agent v3.2.0 internal/core/sapsystem) back to the SAP inputs of a
//! host: the folders under /usr/sap, DEFAULT.PFL, nameserver.ini, databases.lst, the
//! sapcontrol file of the current instance, the three SAPControl answers of each instance,
//! and the output of the HANA tools that the agent runs as `<sid>adm`.

use super::Note;
use anyhow::{Result, bail};
use barbecue_core::identity::cluster_id;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::net::IpAddr;
use std::sync::LazyLock;

/// The file rules of templates/rules/sap.yaml hold this many systems per host and instances
/// per system. They become one rule each once file rules can repeat over a list.
pub const MAX_SYSTEMS: usize = 2;
pub const MAX_INSTANCES: usize = 2;

/// The profile parameters that the agent passes to `sappfpar` (sapsystem.go sappfparCmd).
const SAPPFPAR_PARAMETERS: &[&str] = &[
    "SAPSYSTEMNAME",
    "SAPGLOBALHOST",
    "SAPFQDN",
    "SAPDBHOST",
    "dbs/hdb/dbname",
    "dbs/hdb/schema",
    "rdisp/msp/msserv",
    "rdisp/msserv_internal",
];

/// FindSystems and FindInstances (sapsystem.go).
static SYSTEM_DIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Z0-9]{2}$").unwrap());
static INSTANCE_DIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z]+([0-9]{2})$").unwrap());

/// What the SAP payload of one host adds to its model.
#[derive(Default)]
pub struct SapHost {
    /// `sap_instances`: the instance numbers, for the SAPControl sockets of fakehost.
    pub instances: Vec<String>,
    /// `sap`, or `None` for a host without SAP systems.
    pub sap: Option<Value>,
    /// Entries for `network.hosts`: the database host of an application system.
    pub hosts_entries: Vec<Value>,
    pub notes: Vec<Note>,
}

fn note(notes: &mut Vec<Note>, path: String, reason: impl Into<String>) {
    notes.push(Note {
        path,
        reason: reason.into(),
    });
}

/// `sappfpar` prints the eight values joined with nothing between them: the MD5 of that
/// text is the fixture Id of NWD, NWP and HA1 (research-payload-map.md 7.3).
pub fn sappfpar_output(profile: &Value) -> String {
    SAPPFPAR_PARAMETERS
        .iter()
        .map(|key| {
            profile
                .get(*key)
                .and_then(Value::as_str)
                .unwrap_or_default()
        })
        .collect()
}

/// The MD5 of a text in hex, as the agent's Md5sum (sapsystem.go).
fn md5_hex(text: &str) -> String {
    cluster_id(text.as_bytes())
}

/// utils.FindMatches: every match of `pattern`, spaces in keys as `_`, repeated keys as lists.
fn find_matches(pattern: &Regex, text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    for m in pattern.captures_iter(text) {
        let key = m[1].replace(' ', "_");
        let value = json!(m[2].to_string());
        match out.get_mut(&key) {
            Some(Value::Array(list)) => list.push(value),
            Some(first) => *first = json!([first.clone(), value]),
            None => {
                out.insert(key, value);
            }
        }
    }
    out
}

/// The `key=value` lines that the HANA tools print for a map of the payload, as the
/// templates write them: a list prints one line per item.
fn tool_lines(map: &Map<String, Value>) -> String {
    let mut out = String::new();
    for (key, value) in map {
        let values: Vec<&Value> = match value {
            Value::Array(items) => items.iter().collect(),
            other => vec![other],
        };
        for v in values {
            let text = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out.push_str(&format!("{key}={text}\n"));
        }
    }
    out
}

/// Notes for the keys that the agent would read back in another way: a value with `=` moves
/// the split (`(\S+)=(.*)` and `(.+)=(.*)` are greedy), and a value that is not text.
fn check_tool_output(map: &Value, pattern: &Regex, path: &str, notes: &mut Vec<Note>) {
    let Some(map) = map.as_object() else {
        return;
    };
    let parsed = find_matches(pattern, &tool_lines(map));
    for (key, value) in map {
        if parsed.get(key) != Some(value) {
            note(
                notes,
                format!("{path}.{key}"),
                "the agent parses `key=value` lines with a greedy pattern \
                 (pkg/utils FindMatches), so this value cannot come back",
            );
        }
    }
}

static PYTHON_MATCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\S+)=(.*)").unwrap());
static HDBNSUTIL_MATCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(.+)=(.*)").unwrap());

fn property<'a>(properties: &'a Value, name: &str) -> Option<&'a str> {
    properties
        .as_array()?
        .iter()
        .find(|p| p.get("property").and_then(Value::as_str) == Some(name))?
        .get("value")?
        .as_str()
}

/// The instance type that detectType (sapinstance.go) finds in the features of the list
/// item whose hostname is SAPLOCALHOST.
fn instance_type(properties: &Value, items: &Value) -> i64 {
    let local = property(properties, "SAPLOCALHOST").unwrap_or_default();
    let Some(features) = items
        .as_array()
        .into_iter()
        .flatten()
        .find(|i| i.get("hostname").and_then(Value::as_str) == Some(local))
        .and_then(|i| i.get("features"))
        .and_then(Value::as_str)
    else {
        return 0;
    };
    if features.contains("HDB") {
        1
    } else if ["MESSAGESERVER", "ENQREP", "ABAP", "J2EE"]
        .iter()
        .any(|f| features.contains(f))
    {
        2
    } else if features.contains("SMDAGENT") {
        3
    } else {
        0
    }
}

fn sorted<'a>(names: impl Iterator<Item = &'a str>) -> bool {
    let names: Vec<&str> = names.collect();
    names.windows(2).all(|w| w[0] <= w[1])
}

fn is_ip(text: &str) -> bool {
    text.parse::<IpAddr>().is_ok()
}

/// The /usr/sap/sapservices line of an instance, in the classic form that the checks read
/// (`sap.sapservices`, the key of the checks rules). The discovery does not read the file.
fn sapservices_line(sid: &str, instance: &Value) -> String {
    let name = instance["name"].as_str().unwrap_or_default();
    let local = property(&instance["properties"], "SAPLOCALHOST").unwrap_or_default();
    let user = format!("{}adm", sid.to_lowercase());
    format!(
        "LD_LIBRARY_PATH=/usr/sap/{sid}/{name}/exe:$LD_LIBRARY_PATH;export LD_LIBRARY_PATH;\
         /usr/sap/{sid}/{name}/exe/sapstartsrv pf=/usr/sap/{sid}/SYS/profile/{sid}_{name}_{local} \
         -D -u {user}"
    )
}

/// One instance of a system. `path` is the payload path of the instance.
fn instance_model(
    instance: &Value,
    hostname: &str,
    path: &str,
    notes: &mut Vec<Note>,
) -> Result<(String, Value, i64)> {
    let name = instance
        .get("Name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let Some(number) = INSTANCE_DIR.captures(&name).map(|c| c[1].to_string()) else {
        bail!(
            "{path}: the instance name {name:?} is not a folder name that the agent finds (^[A-Z]+[0-9]{{2}}$)"
        );
    };
    let control = instance.get("SAPControl").unwrap_or(&Value::Null);
    let properties = control.get("Properties").cloned().unwrap_or(json!([]));
    let items = control.get("Instances").cloned().unwrap_or(json!([]));
    for required in [
        "SAPSYSTEMNAME",
        "SAPSYSTEM",
        "SAPLOCALHOST",
        "INSTANCE_NAME",
    ] {
        if property(&properties, required).is_none() {
            note(
                notes,
                format!("{path}.SAPControl.Properties"),
                format!("without {required} the agent drops the instance (sapcontrol.go)"),
            );
        }
    }
    if instance.get("Host").and_then(Value::as_str) != Some(hostname) {
        note(
            notes,
            format!("{path}.Host"),
            "the agent reports the container hostname (sapinstance.go)",
        );
    }
    let nr = property(&properties, "SAPSYSTEM").unwrap_or_default();
    let local = property(&properties, "SAPLOCALHOST").unwrap_or_default();
    for (k, item) in items.as_array().into_iter().flatten().enumerate() {
        let current = item.get("currentInstance").and_then(Value::as_bool) == Some(true);
        let item_nr = item.get("instanceNr").and_then(Value::as_i64).unwrap_or(0);
        let matches = format!("{item_nr:02}") == nr
            && item.get("hostname").and_then(Value::as_str) == Some(local);
        if current && !matches {
            note(
                notes,
                format!("{path}.SAPControl.Instances[{k}].currentInstance"),
                "only the item with SAPSYSTEM and SAPLOCALHOST can be the current one \
                 (sapcontrol.go enrichCurrentInstance)",
            );
        }
    }
    let kind = instance_type(&properties, &items);
    let mut model = Map::new();
    model.insert("name".into(), json!(name));
    model.insert("properties".into(), properties);
    model.insert(
        "processes".into(),
        control.get("Processes").cloned().unwrap_or(json!([])),
    );
    model.insert("system_instances".into(), items);
    if kind == 1 {
        for (from, to, pattern) in [
            ("SystemReplication", "system_replication", &*PYTHON_MATCH),
            ("HostConfiguration", "host_configuration", &*PYTHON_MATCH),
            ("HdbnsutilSRstate", "sr_state", &*HDBNSUTIL_MATCH),
        ] {
            let value = instance.get(from).cloned().unwrap_or(json!({}));
            check_tool_output(&value, pattern, &format!("{path}.{from}"), notes);
            model.insert(to.into(), value);
        }
    }
    Ok((number, Value::Object(model), kind))
}

/// Maps the SAP payload of `hostname`. `stack_hosts` are the host names of the scenario: a
/// SAPDBHOST among them resolves to its stack address.
pub fn sap_system_discovery(
    payload: &Value,
    hostname: &str,
    stack_hosts: &[String],
) -> Result<SapHost> {
    let mut out = SapHost::default();
    let systems = payload.as_array().map(Vec::as_slice).unwrap_or_default();
    if systems.is_empty() {
        return Ok(out);
    }
    if systems.len() > MAX_SYSTEMS {
        bail!(
            "host {hostname} has {} SAP systems; the file rules of templates/rules/sap.yaml hold {MAX_SYSTEMS}",
            systems.len()
        );
    }
    if !sorted(
        systems
            .iter()
            .map(|s| s["SID"].as_str().unwrap_or_default()),
    ) {
        note(
            &mut out.notes,
            "$".into(),
            "the agent lists the systems in folder name order (FindSystems)",
        );
    }
    let mut numbers: Vec<String> = Vec::new();
    let mut model_systems = Vec::new();
    let mut sapservices: Vec<Value> = Vec::new();
    for (i, system) in systems.iter().enumerate() {
        let path = format!("$[{i}]");
        let sid = system["SID"].as_str().unwrap_or_default().to_string();
        if !SYSTEM_DIR.is_match(&sid) {
            bail!("{hostname} {path}: {sid:?} is not a SID folder that the agent finds");
        }
        if model_systems
            .iter()
            .any(|s: &Value| s["sid"].as_str() == Some(sid.as_str()))
        {
            bail!("{hostname} has two SAP systems {sid}: the agent finds one folder per SID");
        }
        let instances = system["Instances"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if instances.len() > MAX_INSTANCES {
            bail!(
                "{hostname} {sid} has {} instances; the file rules of templates/rules/sap.yaml hold {MAX_INSTANCES} per system",
                instances.len()
            );
        }
        if !sorted(
            instances
                .iter()
                .map(|s| s["Name"].as_str().unwrap_or_default()),
        ) {
            note(
                &mut out.notes,
                format!("{path}.Instances"),
                "the agent lists the instances in folder name order (FindInstances)",
            );
        }
        let profile = system.get("Profile").cloned().unwrap_or(json!({}));
        let mut model_instances = Vec::new();
        let mut kind = 0;
        for (j, instance) in instances.iter().enumerate() {
            let (number, model, instance_kind) = instance_model(
                instance,
                hostname,
                &format!("{path}.Instances[{j}]"),
                &mut out.notes,
            )?;
            if numbers.contains(&number) {
                bail!(
                    "{hostname} has two SAP instances with the number {number}: fakehost serves one SAPControl socket per number"
                );
            }
            numbers.push(number);
            kind = instance_kind;
            sapservices.push(json!(sapservices_line(&sid, &model)));
            model_instances.push(model);
        }
        let fixture_type = system["Type"].as_i64().unwrap_or(0);
        if fixture_type != kind {
            note(
                &mut out.notes,
                format!("{path}.Type"),
                format!(
                    "the agent takes the type of the last instance, which its features make {kind}"
                ),
            );
        }
        let id = system["Id"].as_str().unwrap_or_default();
        let mut model = Map::new();
        model.insert("sid".into(), json!(sid));
        model.insert("profile".into(), profile.clone());
        match kind {
            1 => {
                model.insert("landscape_id".into(), json!(id));
                if let Some(databases) = system.get("Databases").filter(|d| !d.is_null()) {
                    model.insert("databases".into(), databases.clone());
                }
            }
            2 => {
                if md5_hex(&sappfpar_output(&profile)) != id {
                    note(
                        &mut out.notes,
                        format!("{path}.Id"),
                        "the MD5 of the sappfpar output, which used values that DEFAULT.PFL \
                         does not hold, so the preimage is not known",
                    );
                }
                let address = system["DBAddress"].as_str().unwrap_or_default();
                let db_host = profile
                    .get("SAPDBHOST")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !address.is_empty() && !db_host.is_empty() && !is_ip(db_host) {
                    out.hosts_entries
                        .push(json!({"ip": address, "names": [db_host]}));
                } else if address.is_empty() && stack_hosts.iter().any(|h| h == db_host) {
                    note(
                        &mut out.notes,
                        format!("{path}.DBAddress"),
                        format!(
                            "SAPDBHOST {db_host} is a host of the scenario, so it resolves to its \
                             stack address (sapsystem.go GetDBAddress)"
                        ),
                    );
                } else if !address.is_empty() && is_ip(db_host) && db_host != address {
                    note(
                        &mut out.notes,
                        format!("{path}.DBAddress"),
                        format!("SAPDBHOST is the address {db_host}, which resolves to itself"),
                    );
                }
            }
            3 => note(
                &mut out.notes,
                format!("{path}.Id"),
                "the MD5 of /etc/machine-id (getUniqueIDDiagnostics); no machine ID has a \
                 given MD5",
            ),
            _ => {
                if id != "-" {
                    note(
                        &mut out.notes,
                        format!("{path}.Id"),
                        "a system of unknown type has the Id \"-\" (detectSystemID)",
                    );
                }
            }
        }
        model.insert("instances".into(), Value::Array(model_instances));
        model_systems.push(Value::Object(model));
    }
    numbers.sort();
    out.instances = numbers;
    out.sap = Some(json!({ "systems": model_systems, "sapservices": sapservices }));
    Ok(out)
}
