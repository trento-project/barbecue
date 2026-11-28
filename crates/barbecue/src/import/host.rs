// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `host_discovery` (agent v3.2.0 internal/discovery/host.go) back to the host inputs.

use super::{Mapped, Note};
use anyhow::{Context, Result};
use serde_json::{Map, Value, json};
use std::net::IpAddr;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// What uname reports in a fake host: the images are linux/amd64.
const STACK_ARCH: &str = "x86_64";

/// The address of the hosts entry when the fixture has no address to give it, as Debian-style
/// systems write for their own name.
const SELF_ADDRESS: &str = "127.0.1.1";

/// The host model of one host payload:
///
/// - `name` from `hostname` (the container hostname).
/// - `hardware` from `cpu_count`, `socket_count`, `total_memory_mb` and `last_boot_timestamp`:
///   the fake /proc files that gopsutil reads through HOST_PROC.
/// - `os.release` from `os_version`: gopsutil reports `VERSION` of /etc/os-release.
/// - `network.addresses` from `ip_addresses` and `netmasks`, without the loopback, link-local
///   and invalid entries, which the round-trip drops on both sides (ignore.yaml).
/// - `network.hosts`: the /etc/hosts entry that go-fqdn reads first, with the FQDN as the
///   canonical name.
/// - `units` from `systemd_units`: `unknown` is a unit without a unit file.
/// - `agent.prometheus` from `prometheus_targets` (the agent flags).
pub fn host_discovery(payload: &Value) -> Result<Mapped> {
    let mut host = Map::new();
    let mut notes = Vec::new();
    let hostname = payload
        .get("hostname")
        .and_then(Value::as_str)
        .filter(|h| !h.is_empty())
        .context("the host payload has no hostname")?;
    host.insert("name".into(), json!(hostname));

    if let Some(prometheus) = prometheus(payload, &mut notes) {
        host.insert("agent".into(), json!({ "prometheus": prometheus }));
    }
    let hardware = hardware(payload)?;
    if !hardware.is_empty() {
        host.insert("hardware".into(), Value::Object(hardware));
    }
    if let Some(version) = payload.get("os_version").and_then(Value::as_str) {
        host.insert("os".into(), json!({ "release": os_release(version) }));
    }
    host.insert("network".into(), network(payload, hostname));
    let addresses = kept_addresses(payload);
    if kernel_order(&addresses) != addresses {
        notes.push(Note {
            path: "$.ip_addresses".into(),
            reason: "fakehost puts every address on eth0, where the kernel lists an address \
                     of a subnet that has one already (a secondary) after the others, and the \
                     IPv6 addresses after the IPv4 ones; the fixture host had more interfaces"
                .into(),
        });
    }
    if let Some(arch) = payload.get("arch").and_then(Value::as_str)
        && arch != STACK_ARCH
    {
        notes.push(Note {
            path: "$.arch".into(),
            reason: format!(
                "the agent reads the machine of uname, and the fake hosts run linux/amd64 \
                 images, so it reports {STACK_ARCH}"
            ),
        });
    }
    match payload.get("systemd_units") {
        Some(Value::Array(units)) if units.is_empty() => notes.push(Note {
            path: "$.systemd_units".into(),
            reason: "an empty list means that the agent could not reach D-Bus \
                     (internal/core/systemd/systemd.go); fakehost always serves it"
                .into(),
        }),
        Some(Value::Array(units)) => {
            host.insert("units".into(), Value::Object(units_model(units)));
        }
        _ => {}
    }
    Ok(Mapped { host, notes })
}

/// `{exporter_name, target}` from the one entry of `prometheus_targets`.
fn prometheus(payload: &Value, notes: &mut Vec<Note>) -> Option<Value> {
    let targets = payload.get("prometheus_targets")?.as_object()?;
    match targets.iter().next() {
        Some((name, Value::String(target))) if targets.len() == 1 => {
            Some(json!({ "exporter_name": name, "target": target }))
        }
        None => None,
        _ => {
            notes.push(Note {
                path: "$.prometheus_targets".into(),
                reason: "agent 3.2.0 reports exactly one exporter with a text target \
                         (internal/discovery/host.go getPrometheusTargets)"
                    .into(),
            });
            None
        }
    }
}

fn hardware(payload: &Value) -> Result<Map<String, Value>> {
    let mut hardware = Map::new();
    for (from, to) in [
        ("cpu_count", "cpus"),
        ("socket_count", "sockets"),
        ("total_memory_mb", "memory_mb"),
    ] {
        if let Some(n) = payload.get(from).and_then(Value::as_u64) {
            hardware.insert(to.into(), json!(n));
        }
    }
    if let Some(stamp) = payload.get("last_boot_timestamp").and_then(Value::as_str) {
        let boot = OffsetDateTime::parse(stamp, &Rfc3339)
            .with_context(|| format!("last_boot_timestamp {stamp:?} is not RFC 3339"))?;
        hardware.insert("boot_time".into(), json!(boot.unix_timestamp()));
    }
    Ok(hardware)
}

/// The /etc/os-release keys of a SLES host whose `VERSION` is `version`, such as `15-SP5`.
fn os_release(version: &str) -> Value {
    let service_pack = version
        .split_once("-SP")
        .filter(|(major, sp)| is_number(major) && is_number(sp));
    let (version_id, pretty, cpe) = match service_pack {
        Some((major, sp)) => (
            format!("{major}.{sp}"),
            format!("{major} SP{sp}"),
            format!("{major}:sp{sp}"),
        ),
        None => (version.into(), version.into(), version.into()),
    };
    json!({
        "NAME": "SLES",
        "VERSION": version,
        "VERSION_ID": version_id,
        "PRETTY_NAME": format!("SUSE Linux Enterprise Server {pretty}"),
        "ID": "sles",
        "ID_LIKE": "suse",
        "CPE_NAME": format!("cpe:/o:suse:sles:{cpe}"),
    })
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// Whether the round-trip drops the address (ignore.yaml `drop_address`), so the model
/// leaves it out: loopback, link-local and entries that are not an IP address.
pub(crate) fn dropped(ip: Option<IpAddr>) -> bool {
    match ip {
        None => true,
        Some(IpAddr::V4(v4)) => v4.is_loopback() || v4.is_link_local(),
        Some(IpAddr::V6(v6)) => v6.is_loopback() || v6.segments()[0] & 0xffc0 == 0xfe80,
    }
}

/// The addresses of the payload that the round-trip compares, with their prefix lengths, in
/// payload order: no loopback, link-local or invalid entry (see `dropped`).
fn kept_addresses(payload: &Value) -> Vec<(IpAddr, u8)> {
    let ips = payload.get("ip_addresses").and_then(Value::as_array);
    let netmasks = payload.get("netmasks").and_then(Value::as_array);
    let mut addresses: Vec<(IpAddr, u8)> = Vec::new();
    for (i, entry) in ips.into_iter().flatten().enumerate() {
        let ip = entry.as_str().and_then(|s| s.parse::<IpAddr>().ok());
        if dropped(ip) {
            continue;
        }
        let Some(ip) = ip else { continue };
        let max = if ip.is_ipv4() { 32 } else { 128 };
        // Fixtures before agent 3.0.0 hold the netmasks as text.
        let prefix = netmasks
            .and_then(|n| n.get(i))
            .and_then(|n| match n {
                Value::String(s) => s.parse::<u8>().ok(),
                other => other.as_u64().and_then(|n| u8::try_from(n).ok()),
            })
            .filter(|p| *p <= max)
            .unwrap_or(max);
        addresses.push((ip, prefix));
    }
    addresses
}

/// The order in which the agent lists addresses that fakehost adds to one interface in this
/// order: the kernel lists an IPv4 address whose subnet and prefix length an earlier one has
/// (a secondary) after the others, and Go lists the IPv4 addresses before the IPv6 ones.
pub(crate) fn kernel_order(addresses: &[(IpAddr, u8)]) -> Vec<(IpAddr, u8)> {
    let network = |ip: &IpAddr, prefix: u8| match ip {
        IpAddr::V4(v4) => {
            let bits = u32::from(*v4);
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - u32::from(prefix))
            };
            Some(bits & mask)
        }
        IpAddr::V6(_) => None,
    };
    let mut primaries: Vec<(IpAddr, u8)> = Vec::new();
    let mut secondaries = Vec::new();
    let mut v6 = Vec::new();
    for (ip, prefix) in addresses {
        if ip.is_ipv6() {
            v6.push((*ip, *prefix));
        } else if primaries
            .iter()
            .any(|(p, len)| len == prefix && network(p, *len) == network(ip, *prefix))
        {
            secondaries.push((*ip, *prefix));
        } else {
            primaries.push((*ip, *prefix));
        }
    }
    primaries.into_iter().chain(secondaries).chain(v6).collect()
}

fn network(payload: &Value, hostname: &str) -> Value {
    let addresses = kept_addresses(payload);
    let entry_ip = addresses
        .iter()
        .find(|(ip, _)| ip.is_ipv4())
        .or(addresses.first())
        .map_or_else(|| SELF_ADDRESS.to_string(), |(ip, _)| ip.to_string());
    let fqdn = payload
        .get("fully_qualified_domain_name")
        .and_then(Value::as_str)
        .filter(|f| !f.is_empty() && *f != hostname);
    let names: Vec<&str> = fqdn.into_iter().chain([hostname]).collect();
    let mut network = Map::new();
    if !addresses.is_empty() {
        network.insert(
            "addresses".into(),
            addresses
                .iter()
                .map(|(ip, prefix)| json!(format!("{ip}/{prefix}")))
                .collect(),
        );
    }
    network.insert("hosts".into(), json!([{ "ip": entry_ip, "names": names }]));
    Value::Object(network)
}

fn units_model(units: &[Value]) -> Map<String, Value> {
    let mut model = Map::new();
    for unit in units {
        let (Some(name), Some(state)) = (
            unit.get("name").and_then(Value::as_str),
            unit.get("unit_file_state").and_then(Value::as_str),
        ) else {
            continue;
        };
        // The agent reports `unknown` when the unit is not loaded or has no state
        // (internal/core/systemd/systemd.go): a model without the unit gives that.
        if state != "unknown" {
            model.insert(name.into(), json!({ "unit_file_state": state }));
        }
    }
    model
}
