// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! An offline stand-in for the host-level discoveries of agent v3.2.0. It asks a loaded
//! controller what the fake host answers (commands, files, addresses, cloud metadata) and
//! builds the payloads the way the agent code does. Each function names the agent file it
//! follows. Two inputs come from the model instead of a file, because the checks rules own
//! those files (`/etc/os-release` from `os.release`, `/etc/hosts` from `network.hosts`).
//!
//! The kernel order of the addresses is an assumption that the live round-trip checks:
//! `lo` first (127.0.0.1, ::1), then `eth0` with the compose address, the IPv4 addresses of
//! `network.addresses` in model order, then the IPv6 ones.

#![allow(dead_code)]

use barbecue::controller::{Controller, MetadataOutcome, MetadataRequest};
use barbecue_core::api::{CollectedPayload, ExecRequest, ExecResponse};
use base64::Engine as _;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::net::IpAddr;

pub const HOST_LEVEL: &[&str] = &[
    "host_discovery",
    "cloud_discovery",
    "subscription_discovery",
    "saptune_discovery",
];

pub mod cluster;
pub mod sap;

pub(crate) async fn exec(c: &Controller, host: &str, argv: &[&str]) -> ExecResponse {
    c.exec(
        host,
        ExecRequest {
            argv: argv.iter().map(ToString::to_string).collect(),
            user: None,
            stdin: None,
        },
    )
    .await
    .unwrap()
}

async fn model_host(c: &Controller, host: &str) -> Value {
    let state = c.state().await;
    state.model["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == host)
        .unwrap()
        .clone()
}

pub(crate) async fn raw_files(c: &Controller, host: &str) -> BTreeMap<String, Vec<u8>> {
    c.files(host, u64::MAX)
        .await
        .unwrap()
        .files
        .into_iter()
        .map(|f| {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&f.content_b64)
                .unwrap();
            (f.path, bytes)
        })
        .collect()
}

async fn files(c: &Controller, host: &str) -> BTreeMap<String, String> {
    raw_files(c, host)
        .await
        .into_iter()
        .map(|(path, bytes)| (path, String::from_utf8_lossy(&bytes).into_owned()))
        .collect()
}

/// gopsutil v3.21.11 cpu.Counts(true): the `processor` lines of cpuinfo.
fn cpu_count(cpuinfo: &str) -> u64 {
    cpuinfo
        .lines()
        .filter(|l| l.starts_with("processor"))
        .count() as u64
}

/// agent getCPUSocketCount over gopsutil cpu.Info: the `physical id` of the last processor
/// block plus one.
fn socket_count(cpuinfo: &str) -> u64 {
    let mut last = None;
    for line in cpuinfo.lines() {
        if let Some((key, value)) = line.split_once(':') {
            match key.trim() {
                "processor" => last = None,
                "physical id" => last = value.trim().parse::<u64>().ok(),
                _ => {}
            }
        }
    }
    last.map_or(0, |id| id + 1)
}

fn meminfo_mb(meminfo: &str) -> u64 {
    let kb: u64 = meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))
        .map(|v| v.trim().trim_end_matches(" kB").parse().unwrap())
        .unwrap();
    kb * 1024 / 1024 / 1024
}

fn btime(stat: &str) -> i64 {
    stat.lines()
        .find_map(|l| l.strip_prefix("btime "))
        .map(|v| v.trim().parse().unwrap())
        .unwrap()
}

/// The IPv4 network of an address, for the secondary rule of the kernel.
fn network_of(ip: &str, prefix: u8) -> u32 {
    let bits = u32::from(ip.parse::<std::net::Ipv4Addr>().unwrap());
    if prefix == 0 {
        0
    } else {
        bits & (u32::MAX << (32 - u32::from(prefix)))
    }
}

/// internal/discovery/host.go getNetworksData over the kernel order of one interface (seen
/// live in docs/evidence/import-phase2b.md): `lo`, then eth0 with the compose address and
/// the model addresses in model order, where an IPv4 address whose subnet and prefix length
/// an earlier one has (a secondary) comes after the others, then the IPv6 addresses.
fn addresses(stack_ip: &str, model: &[String]) -> (Vec<String>, Vec<u8>) {
    let mut v4 = vec![(stack_ip.to_string(), 24u8)];
    let mut secondaries = Vec::new();
    let mut v6 = Vec::new();
    for entry in model {
        let (ip, prefix) = entry.split_once('/').unwrap();
        let parsed: IpAddr = ip.parse().unwrap();
        let item: (String, u8) = (parsed.to_string(), prefix.parse().unwrap());
        if parsed.is_ipv4() {
            let secondary = v4.iter().any(|(p, len)| {
                *len == item.1 && network_of(p, *len) == network_of(&item.0, item.1)
            });
            if secondary {
                secondaries.push(item);
            } else {
                v4.push(item);
            }
        } else {
            v6.push(item);
        }
    }
    v4.extend(secondaries);
    let all: Vec<(String, u8)> = [("127.0.0.1".to_string(), 8), ("::1".to_string(), 128)]
        .into_iter()
        .chain(v4)
        .chain(v6)
        .collect();
    (
        all.iter().map(|(ip, _)| ip.clone()).collect(),
        all.iter().map(|(_, p)| *p).collect(),
    )
}

/// go-fqdn v1.0.0 FqdnHostname: the canonical name of the first /etc/hosts line that names
/// the host. Docker's own `<ip> <hostname>` line comes after the entries of the model.
fn fqdn(network_hosts: &Value, hostname: &str) -> String {
    network_hosts
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|entry| {
            let names: Vec<&str> = entry["names"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            names.contains(&hostname).then(|| names[0].to_string())
        })
        .unwrap_or_else(|| hostname.to_string())
}

/// internal/discovery/host.go.
pub async fn host_discovery(c: &Controller, host: &str) -> Value {
    let info = c.host(host).await.unwrap();
    let model = model_host(c, host).await;
    let network = c.network(host).await.unwrap();
    let (ips, netmasks) = addresses(&info.ip, &network.addresses);
    let mut payload = json!({
        "agent_version": "3.2.0",
        "installation_source": "Suse",
        "arch": "x86_64",
        "hostname": info.name,
        "os_version": model["os"]["release"]["VERSION"],
        "ip_addresses": ips,
        "netmasks": netmasks,
        "fully_qualified_domain_name": fqdn(&model["network"]["hosts"], &info.name),
        "prometheus_mode": "pull",
    });
    // getPrometheusTargets: the flag, or the lowest non-loopback IPv4 with port 9100.
    let exporter = info
        .agent
        .prometheus_exporter_name
        .clone()
        .unwrap_or_else(|| "node_exporter".into());
    let target = info
        .agent
        .prometheus_target
        .clone()
        .unwrap_or_else(|| format!("{}:9100", info.ip));
    payload["prometheus_targets"] = json!({ exporter: target });
    // getSystemdUnitsInfo over D-Bus: `unknown` unless UnitFileState has a value.
    let unit = exec(c, host, &["@systemd", "GetAll", "pacemaker.service"]).await;
    let state = (unit.exit_code == 0)
        .then(|| {
            unit.stdout
                .lines()
                .find_map(|l| l.strip_prefix("UnitFileState="))
                .map(str::to_string)
        })
        .flatten()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into());
    payload["systemd_units"] = json!([{ "name": "pacemaker.service", "unit_file_state": state }]);
    if let Some(dir) = &info.agent.host_proc {
        let files = files(c, host).await;
        let file = |name: &str| files[&format!("{dir}/{name}")].clone();
        payload["cpu_count"] = json!(cpu_count(&file("cpuinfo")));
        payload["socket_count"] = json!(socket_count(&file("cpuinfo")));
        payload["total_memory_mb"] = json!(meminfo_mb(&file("meminfo")));
        let boot = time::OffsetDateTime::from_unix_timestamp(btime(&file("stat"))).unwrap();
        payload["last_boot_timestamp"] = json!(
            boot.format(&time::format_description::well_known::Rfc3339)
                .unwrap()
        );
    }
    payload
}

async fn metadata(
    c: &Controller,
    host: &str,
    method: &str,
    path: &str,
    query: &str,
    headers: &[(&str, &str)],
) -> Result<String, String> {
    let request = MetadataRequest {
        method: method.into(),
        path: path.into(),
        query: query.into(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_lowercase(), v.to_string()))
            .collect(),
    };
    match c.metadata(host, &request).await.unwrap() {
        MetadataOutcome::Answer { body, .. } => Ok(body),
        MetadataOutcome::NotFound(message) => Err(message),
    }
}

/// aws.go buildAWSMetadata and requestMetadata: walk the listings, parse JSON bodies.
async fn aws_walk(c: &Controller, host: &str, url: &str, token: &str) -> Value {
    let mut out = Map::new();
    let listing = metadata(
        c,
        host,
        "GET",
        url,
        "",
        &[("X-aws-ec2-metadata-token", token)],
    )
    .await
    .unwrap_or_else(|e| e);
    for element in listing.split('\n').filter(|e| !e.trim().is_empty()) {
        let path = format!("{url}{element}");
        if element.ends_with('/') {
            out.insert(
                element.trim_matches('/').into(),
                Box::pin(aws_walk(c, host, &path, token)).await,
            );
        } else {
            let body = metadata(
                c,
                host,
                "GET",
                &path,
                "",
                &[("X-aws-ec2-metadata-token", token)],
            )
            .await
            .unwrap_or_else(|e| e);
            let value = serde_json::from_str::<Value>(&body).unwrap_or(Value::String(body));
            out.insert(element.into(), value);
        }
    }
    Value::Object(out)
}

fn last_segment(value: &Value) -> Value {
    json!(
        value
            .as_str()
            .unwrap_or_default()
            .rsplit('/')
            .next()
            .unwrap_or_default()
    )
}

/// The AWS DTO of aws_dto.go, or null when a DTO field is not a string (json.Unmarshal of
/// the tree into AWSMetadata fails, and aws.go swallows the error).
fn aws_dto(tree: &Value) -> Value {
    let strings = [
        &tree["ami-id"],
        &tree["instance-id"],
        &tree["instance-type"],
        &tree["placement"]["availability-zone"],
        &tree["placement"]["region"],
        &tree["identity-credentials"]["ec2"]["info"]["AccountId"],
    ];
    if strings.iter().any(|v| !v.is_string() && !v.is_null()) {
        return Value::Null;
    }
    let disks = tree["block-device-mapping"].as_object().map_or(0, |m| {
        m.keys().filter(|k| *k != "root" && *k != "ami").count()
    });
    let vpc = tree["network"]["interfaces"]["macs"]
        .as_object()
        .and_then(|m| m.values().next())
        .map_or(json!(""), |mac| mac["vpc-id"].clone());
    let text = |v: &Value| json!(v.as_str().unwrap_or_default());
    json!({
        "account_id": text(&tree["identity-credentials"]["ec2"]["info"]["AccountId"]),
        "ami_id": text(&tree["ami-id"]),
        "availability_zone": text(&tree["placement"]["availability-zone"]),
        "data_disk_number": disks,
        "instance_id": text(&tree["instance-id"]),
        "instance_type": text(&tree["instance-type"]),
        "region": text(&tree["placement"]["region"]),
        "vpc_id": vpc,
    })
}

/// internal/core/cloud/metadata.go IdentifyCloudProvider and NewCloudInstance. `None` when
/// the agent publishes no cloud payload.
pub async fn cloud_discovery(c: &Controller, host: &str) -> Option<Value> {
    let provider = provider(c, host).await?;
    let provider = provider.as_str();
    cloud_instance(c, host, provider).await
}

/// IdentifyCloudProvider (internal/core/cloud/metadata.go): `None` when no probe matches and
/// a probe failed, which is an error for the agent.
pub async fn provider(c: &Controller, host: &str) -> Option<String> {
    let mut errors = false;
    let mut probe = async |argv: &[&str]| {
        let r = exec(c, host, argv).await;
        if r.exit_code != 0 {
            errors = true;
            None
        } else {
            Some(r.stdout)
        }
    };
    let mut provider = "";
    if probe(&["dmidecode", "-s", "chassis-asset-tag"])
        .await
        .as_deref()
        .map(str::trim)
        == Some("7783-7084-3265-9085-8269-3286-77")
    {
        provider = "azure";
    }
    if provider.is_empty() {
        for key in ["system-version", "system-manufacturer"] {
            if probe(&["dmidecode", "-s", key])
                .await
                .is_some_and(|o| o.trim().to_lowercase().contains("amazon"))
            {
                provider = "aws";
                break;
            }
        }
    }
    if provider.is_empty()
        && probe(&["dmidecode", "-s", "bios-vendor"])
            .await
            .is_some_and(|o| o.contains("Google"))
    {
        provider = "gcp";
    }
    if provider.is_empty()
        && probe(&["dmidecode"]).await.is_some_and(|o| {
            let lower = o.to_lowercase();
            lower.contains("nutanix") || lower.contains("ahv")
        })
    {
        provider = "nutanix";
    }
    if provider.is_empty() {
        match probe(&["systemd-detect-virt"])
            .await
            .as_deref()
            .map(str::trim)
        {
            Some("kvm") => provider = "kvm",
            Some("vmware") => provider = "vmware",
            _ => {}
        }
    }
    if provider.is_empty() && errors {
        return None;
    }
    Some(provider.to_string())
}

/// NewCloudInstance (internal/core/cloud/metadata.go) for a provider.
async fn cloud_instance(c: &Controller, host: &str, provider: &str) -> Option<Value> {
    let metadata = match provider {
        "azure" => {
            let body = metadata(
                c,
                host,
                "GET",
                "/metadata/instance",
                "api-version=2021-02-01&format=json",
                &[("Metadata", "True")],
            )
            .await
            .ok()?;
            serde_json::from_str::<Value>(&body).ok()?
        }
        "aws" => {
            match metadata(
                c,
                host,
                "PUT",
                "/latest/api/token",
                "",
                &[("X-aws-ec2-metadata-token-ttl-seconds", "120")],
            )
            .await
            {
                Ok(token) => aws_dto(&aws_walk(c, host, "/latest/meta-data/", &token).await),
                Err(_) => Value::Null,
            }
        }
        "gcp" => {
            let body = metadata(
                c,
                host,
                "GET",
                "/computeMetadata/v1/",
                "recursive=true",
                &[("Metadata-Flavor", "Google")],
            )
            .await
            .ok()?;
            let doc: Value = serde_json::from_str(&body).ok()?;
            let instance = &doc["instance"];
            json!({
                "disk_number": instance["disks"].as_array().map_or(0, Vec::len),
                "image": last_segment(&instance["image"]),
                "instance_name": instance["name"].as_str().unwrap_or_default(),
                "machine_type": last_segment(&instance["machineType"]),
                "network": last_segment(&instance["networkInterfaces"][0]["network"]),
                "project_id": doc["project"]["projectId"].as_str().unwrap_or_default(),
                "zone": last_segment(&instance["zone"]),
            })
        }
        _ => Value::Null,
    };
    Some(json!({ "Provider": provider, "Metadata": metadata }))
}

/// internal/core/subscription: `SUSEConnect -s`, the known keys with a value.
pub async fn subscription_discovery(c: &Controller, host: &str) -> Option<Value> {
    let r = exec(c, host, &["SUSEConnect", "-s"]).await;
    if r.exit_code != 0 {
        return None;
    }
    let list: Value = serde_json::from_str(&r.stdout).ok()?;
    let keys = [
        "identifier",
        "version",
        "arch",
        "status",
        "starts_at",
        "expires_at",
        "subscription_status",
        "type",
    ];
    Some(match list {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| {
                    Value::Object(
                        keys.iter()
                            .filter_map(|k| {
                                let v = item.get(*k)?.as_str()?;
                                (!v.is_empty()).then(|| (k.to_string(), json!(v)))
                            })
                            .collect(),
                    )
                })
                .collect(),
        ),
        other => other,
    })
}

/// internal/discovery/saptune.go and internal/core/saptune/saptune.go.
pub async fn saptune_discovery(c: &Controller, host: &str) -> Value {
    let rpm = exec(c, host, &["rpm", "-q", "--qf", "%{VERSION}", "saptune"]).await;
    if rpm.exit_code != 0 {
        return json!({ "package_version": "", "saptune_installed": false, "status": null });
    }
    let version = rpm.stdout;
    let parts: Vec<u64> = version
        .trim()
        .split('.')
        .filter_map(|p| p.parse().ok())
        .collect();
    if parts.len() != 3 || (parts[0], parts[1], parts[2]) < (3, 1, 0) {
        return json!({ "package_version": version, "saptune_installed": true, "status": null });
    }
    let status = exec(c, host, &["saptune", "--format", "json", "status"]).await;
    let status = serde_json::from_str::<Value>(&status.stdout).unwrap_or(Value::Null);
    json!({ "package_version": version, "saptune_installed": true, "status": status })
}

/// The host-level payloads of every host, as the collector would hold them.
pub async fn collect(c: &Controller) -> Vec<CollectedPayload> {
    collect_hosts(c, None).await
}

/// `collect` for the hosts of `only`, or for every host.
pub async fn collect_hosts(c: &Controller, only: Option<&[String]>) -> Vec<CollectedPayload> {
    let mut out = Vec::new();
    for info in c.hosts().await {
        if only.is_some_and(|names| !names.contains(&info.name)) {
            continue;
        }
        let host = info.name.as_str();
        let payloads = [
            ("host_discovery", Some(host_discovery(c, host).await)),
            ("cloud_discovery", cloud_discovery(c, host).await),
            (
                "subscription_discovery",
                subscription_discovery(c, host).await,
            ),
            ("saptune_discovery", Some(saptune_discovery(c, host).await)),
            (
                "ha_cluster_discovery",
                cluster::cluster_discovery(c, host).await,
            ),
            (
                "sap_system_discovery",
                Some(sap::sap_system_discovery(c, host).await),
            ),
        ];
        for (discovery_type, payload) in payloads {
            if let Some(payload) = payload {
                out.push(CollectedPayload {
                    host: Some(info.name.clone()),
                    agent_id: info.agent_id.clone(),
                    discovery_type: discovery_type.into(),
                    count: 1,
                    received_at: "2026-11-27T18:00:00Z".into(),
                    payload,
                });
            }
        }
    }
    out
}
