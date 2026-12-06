// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The SAP system discovery of agent v3.2.0 (internal/core/sapsystem) over a loaded
//! controller: the folders and files of /usr/sap from the rendered files, SAPControl over
//! the controller's SOAP answers, and the tools that su runs as `<sid>adm`.
//!
//! One input comes from the model instead of a file, because the checks rules own that file:
//! SAPDBHOST resolves through `network.hosts` (written first into /etc/hosts), then through
//! the stack addresses of the hosts, like compose's `extra_hosts`.

use super::raw_files;
use barbecue::controller::{Controller, SoapOutcome};
use barbecue_core::api::ExecRequest;
use barbecue_core::identity::cluster_id;
use barbecue_core::xml::tree_from_xml;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

fn local_name(tag: &str) -> &str {
    tag.rsplit(':').next().unwrap_or(tag)
}

/// The first element with a local name, depth first.
fn find<'a>(element: &'a Value, name: &str) -> Option<&'a Value> {
    if element["tag"].as_str().map(local_name) == Some(name) {
        return Some(element);
    }
    element["children"]
        .as_array()?
        .iter()
        .find_map(|c| find(c, name))
}

fn text_of(element: &Value) -> String {
    element["text"].as_str().unwrap_or_default().to_string()
}

/// The `<item>` children of the list element `list`, each as a map of its fields. `ints`
/// are the int fields of the agent struct (webservice.go). Empty and zero fields are left
/// out, as their omitempty tags do.
fn items(response: &Value, list: &str, ints: &[&str]) -> Vec<Value> {
    let Some(list) = find(response, list) else {
        return Vec::new();
    };
    list["children"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["tag"].as_str().map(local_name) == Some("item"))
        .map(|item| {
            let mut out = Map::new();
            for field in item["children"].as_array().into_iter().flatten() {
                let name = local_name(field["tag"].as_str().unwrap_or_default()).to_string();
                let text = text_of(field);
                if ints.contains(&name.as_str()) {
                    let n: i64 = text.trim().parse().unwrap_or(0);
                    if n != 0 || name == "instanceNr" {
                        out.insert(name, json!(n));
                    }
                } else if !text.is_empty() {
                    out.insert(name, json!(text));
                }
            }
            Value::Object(out)
        })
        .collect()
}

async fn soap(c: &Controller, host: &str, number: &str, operation: &str) -> Option<Value> {
    let request = format!(
        r#"<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><ns:{operation} xmlns:ns="urn:SAPControl"/></SOAP-ENV:Body></SOAP-ENV:Envelope>"#
    );
    match c.soap(host, number, &request).await {
        Ok(SoapOutcome::Response(xml)) => {
            let tree = tree_from_xml(&xml).ok()?;
            find(&tree, "Fault").is_none().then_some(tree)
        }
        _ => None,
    }
}

/// utils.FindMatches.
fn find_matches(pattern: &str, text: &str) -> Value {
    let mut out = Map::new();
    for m in Regex::new(pattern).unwrap().captures_iter(text) {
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
    Value::Object(out)
}

/// `/usr/bin/su -lc "<command>" <user>`, as fakehost's su shim sends it: the inner argv with
/// the base name of the program, and the user.
async fn su(c: &Controller, host: &str, command: &str, user: &str) -> (i32, String) {
    let mut argv: Vec<String> = command.split(' ').map(str::to_string).collect();
    argv[0] = argv[0].rsplit('/').next().unwrap().to_string();
    let reply = c
        .exec(
            host,
            ExecRequest {
                argv,
                user: Some(user.to_string()),
                stdin: None,
            },
        )
        .await
        .unwrap();
    (reply.exit_code, reply.stdout)
}

fn property<'a>(properties: &'a [Value], name: &str) -> Option<&'a str> {
    properties
        .iter()
        .find(|p| p["property"] == name)
        .and_then(|p| p["value"].as_str())
}

/// sapsystem.go parseSAPProfile.
fn profile(text: &str) -> Value {
    let mut out = Map::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().is_empty() {
            continue;
        }
        out.insert(key.trim().to_string(), json!(value.trim()));
    }
    Value::Object(out)
}

fn instance_type(properties: &[Value], items: &[Value]) -> i64 {
    let local = property(properties, "SAPLOCALHOST").unwrap_or_default();
    let Some(features) = items
        .iter()
        .find(|i| i["hostname"] == local)
        .and_then(|i| i["features"].as_str())
    else {
        return 0;
    };
    if Regex::new("HDB").unwrap().is_match(features) {
        1
    } else if Regex::new("MESSAGESERVER|ENQREP|ABAP|J2EE")
        .unwrap()
        .is_match(features)
    {
        2
    } else if features.contains("SMDAGENT") {
        3
    } else {
        0
    }
}

/// DispstatusCodeFromStr (webservice.go).
fn code(dispstatus: &str) -> i64 {
    match dispstatus {
        "SAPControl-GRAY" => 1,
        "SAPControl-GREEN" => 2,
        "SAPControl-YELLOW" => 3,
        "SAPControl-RED" => 4,
        _ => 0,
    }
}

/// The address of a name: `network.hosts` of the host, then the stack hosts.
async fn lookup(c: &Controller, host: &str, name: &str) -> String {
    if name.parse::<std::net::IpAddr>().is_ok() {
        return name.to_string();
    }
    let state = c.state().await;
    let model_host = state.model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == host)
        .unwrap()
        .clone();
    for entry in model_host["network"]["hosts"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if entry["names"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|n| n == name)
        {
            return entry["ip"].as_str().unwrap_or_default().to_string();
        }
    }
    c.hosts()
        .await
        .into_iter()
        .find(|h| h.name == name)
        .map(|h| h.ip)
        .unwrap_or_default()
}

/// internal/core/sapsystem NewSAPSystemsList.
pub async fn sap_system_discovery(c: &Controller, host: &str) -> Value {
    let files: BTreeMap<String, Vec<u8>> = raw_files(c, host).await;
    let text = |path: &str| {
        files
            .get(path)
            .map(|b| String::from_utf8_lossy(b).into_owned())
    };
    let system_dir = Regex::new(r"^[A-Z][A-Z0-9]{2}$").unwrap();
    let instance_dir = Regex::new(r"^[A-Z]+([0-9]{2})$").unwrap();
    let below = |prefix: &str| -> Vec<String> {
        let mut names: Vec<String> = files
            .keys()
            .filter_map(|p| p.strip_prefix(prefix))
            .filter_map(|rest| rest.split_once('/').map(|(dir, _)| dir.to_string()))
            .collect();
        names.sort();
        names.dedup();
        names
    };
    let mut systems = Vec::new();
    for sid in below("/usr/sap/") {
        if !system_dir.is_match(&sid) {
            continue;
        }
        let Some(profile_text) = text(&format!("/usr/sap/{sid}/SYS/profile/DEFAULT.PFL")) else {
            continue;
        };
        let profile = profile(&profile_text);
        let sapcontrol_dir = format!("/usr/sap/{sid}/SYS/global/sapcontrol/");
        let mut instances = Vec::new();
        let mut kind = 0;
        for name in below(&format!("/usr/sap/{sid}/")) {
            let Some(number) = instance_dir.captures(&name).map(|m| m[1].to_string()) else {
                continue;
            };
            let (Some(props), Some(procs), Some(list)) = (
                soap(c, host, &number, "GetInstanceProperties").await,
                soap(c, host, &number, "GetProcessList").await,
                soap(c, host, &number, "GetSystemInstanceList").await,
            ) else {
                continue;
            };
            let properties = items(&props, "properties", &[]);
            let processes = items(&procs, "process", &["pid"]);
            let mut list = items(&list, "instance", &["instanceNr", "httpPort", "httpsPort"]);
            let (Some(nr), Some(local), Some(instance_name), Some(system_name)) = (
                property(&properties, "SAPSYSTEM"),
                property(&properties, "SAPLOCALHOST"),
                property(&properties, "INSTANCE_NAME"),
                property(&properties, "SAPSYSTEMNAME"),
            ) else {
                continue;
            };
            // enrichCurrentInstance: the sapcontrol folder must exist. The agent reads it after
            // the three SOAP calls (sapcontrol.go NewSAPControl), so read it again: an effect of
            // those calls can rename the file of the instance.
            let now = raw_files(c, host).await;
            let control_files: Vec<(&String, &Vec<u8>)> = now
                .iter()
                .filter(|(p, _)| p.starts_with(&sapcontrol_dir))
                .collect();
            if control_files.is_empty() {
                continue;
            }
            for item in &mut list {
                let item_nr = item["instanceNr"].as_i64().unwrap_or(0);
                let mut current = false;
                if format!("{item_nr:02}") == nr && item["hostname"] == local {
                    let pattern = format!(
                        "{}_{}_{}_.*_{}_{:02}_{}",
                        item["startPriority"].as_str().unwrap_or_default(),
                        item["httpPort"].as_i64().unwrap_or(0),
                        item["httpsPort"].as_i64().unwrap_or(0),
                        code(item["dispstatus"].as_str().unwrap_or_default()),
                        item_nr,
                        item["hostname"].as_str().unwrap_or_default(),
                    );
                    let pattern = Regex::new(&pattern).unwrap();
                    current = control_files.iter().any(|(path, content)| {
                        let file = path.rsplit('/').next().unwrap();
                        pattern.is_match(file) && String::from_utf8_lossy(content).contains(host)
                    });
                }
                item["currentInstance"] = json!(current);
            }
            let instance_kind = instance_type(&properties, &list);
            let mut instance = json!({
                "Name": instance_name,
                "Type": instance_kind,
                "Host": host,
                "SAPControl": {"Processes": processes, "Instances": list, "Properties": properties},
                "SystemReplication": null,
                "HostConfiguration": null,
                "HdbnsutilSRstate": null,
            });
            if instance_kind == 1 {
                let user = format!("{}adm", system_name.to_lowercase());
                let base = format!("/usr/sap/{system_name}/{instance_name}/exe");
                let (_, sr) = su(
                    c,
                    host,
                    &format!(
                        "python {base}/python_support/systemReplicationStatus.py --sapcontrol=1"
                    ),
                    &user,
                )
                .await;
                let (_, hc) = su(
                    c,
                    host,
                    &format!(
                        "python {base}/python_support/landscapeHostConfiguration.py --sapcontrol=1"
                    ),
                    &user,
                )
                .await;
                let (_, srstate) = su(
                    c,
                    host,
                    &format!("{base}/hdbnsutil -sr_state -sapcontrol=1"),
                    &user,
                )
                .await;
                instance["SystemReplication"] = find_matches(r"(\S+)=(.*)", &sr);
                instance["HostConfiguration"] = find_matches(r"(\S+)=(.*)", &hc);
                instance["HdbnsutilSRstate"] = find_matches(r"(.+)=(.*)", &srstate);
            }
            kind = instance_kind;
            instances.push(instance);
        }
        let id = match kind {
            1 => {
                let Some(ini) = text(&format!(
                    "/usr/sap/{sid}/SYS/global/hdb/custom/config/nameserver.ini"
                )) else {
                    continue;
                };
                let Some(id) = find_matches(r"([\w\/]+)\s=\s(.+)", &ini)["id"]
                    .as_str()
                    .map(str::to_string)
                else {
                    continue;
                };
                cluster_id(id.as_bytes())
            }
            2 => {
                let (code, out) = su(
                    c,
                    host,
                    &format!(
                        "sappfpar SAPSYSTEMNAME SAPGLOBALHOST SAPFQDN SAPDBHOST dbs/hdb/dbname dbs/hdb/schema rdisp/msp/msserv rdisp/msserv_internal name={sid}"
                    ),
                    &format!("{}adm", sid.to_lowercase()),
                )
                .await;
                if code != 0 {
                    continue;
                }
                cluster_id(out.as_bytes())
            }
            3 => cluster_id(
                text("/etc/machine-id")
                    .unwrap_or_default()
                    .trim()
                    .as_bytes(),
            ),
            _ => "-".to_string(),
        };
        let mut databases = Value::Null;
        let mut address = String::new();
        if kind == 1 {
            if let Some(list) = text(&format!("/usr/sap/{sid}/SYS/global/hdb/mdc/databases.lst")) {
                databases = Value::Array(
                    list.lines()
                        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
                        .filter_map(|l| {
                            let f: Vec<&str> = l.split(':').collect();
                            (f.len() == 9).then(|| {
                                json!({
                                    "Database": f[0], "Container": f[1], "User": f[2],
                                    "Group": f[3], "UserId": f[4], "GroupId": f[5],
                                    "Host": f[6], "SqlPort": f[7], "Active": f[8],
                                })
                            })
                        })
                        .collect(),
                );
            }
        } else if kind == 2
            && let Some(db_host) = profile["SAPDBHOST"].as_str()
        {
            address = lookup(c, host, db_host).await;
        }
        systems.push(json!({
            "Id": id,
            "SID": sid,
            "Type": kind,
            "Profile": profile,
            "Instances": instances,
            "Databases": databases,
            "DBAddress": address,
        }));
    }
    Value::Array(systems)
}
