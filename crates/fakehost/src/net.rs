// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The extra addresses of a fake host: `network.addresses` of the model. fakehost adds them
//! to the container interface with `ip addr add` and removes the ones that the model drops.
//! It never touches an address it did not add, such as the compose network address.

use crate::ctl::Ctl;
use barbecue_core::api::HostNetwork;
use std::collections::BTreeSet;
use std::net::IpAddr;

/// The interface of the compose network inside the container.
pub const DEVICE: &str = "eth0";

/// The addresses of the model, checked.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    /// `ip/prefix`, in model order, each once.
    pub addresses: Vec<String>,
    /// The entries that are not an IP address with an optional prefix length.
    pub invalid: Vec<String>,
}

/// Checks each entry and writes it as `ip/prefix`. A bare address is a host address (/32 or
/// /128).
pub fn parse_addresses(raw: &[String]) -> Parsed {
    let mut parsed = Parsed::default();
    for entry in raw {
        let (ip, prefix) = match entry.split_once('/') {
            Some((ip, prefix)) => (ip, Some(prefix)),
            None => (entry.as_str(), None),
        };
        let normalized = ip.parse::<IpAddr>().ok().and_then(|ip| {
            let max = if ip.is_ipv4() { 32 } else { 128 };
            let prefix = match prefix {
                Some(p) => p.parse::<u8>().ok().filter(|p| *p <= max)?,
                None => max,
            };
            Some(format!("{ip}/{prefix}"))
        });
        match normalized {
            Some(address) if !parsed.addresses.contains(&address) => {
                parsed.addresses.push(address);
            }
            Some(_) => {}
            None => parsed.invalid.push(entry.clone()),
        }
    }
    parsed
}

/// What to change so that the added addresses are the wanted ones.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// In model order: the agent lists the addresses of an interface in the order they came.
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

/// The reconcile step as a pure function: `managed` are the addresses fakehost added.
pub fn plan(managed: &BTreeSet<String>, wanted: &[String]) -> Plan {
    Plan {
        add: wanted
            .iter()
            .filter(|a| !managed.contains(*a))
            .cloned()
            .collect(),
        remove: managed
            .iter()
            .filter(|a| !wanted.contains(a))
            .cloned()
            .collect(),
    }
}

/// Keeps the added addresses of one interface in line with the model.
pub struct Reconciler {
    device: String,
    managed: BTreeSet<String>,
}

impl Reconciler {
    pub fn new(device: &str) -> Reconciler {
        Reconciler {
            device: device.to_string(),
            managed: BTreeSet::new(),
        }
    }

    /// The addresses fakehost added and has not removed.
    #[cfg(test)]
    pub fn managed(&self) -> Vec<String> {
        self.managed.iter().cloned().collect()
    }

    /// Runs `ip` (through `run`) for each change. Returns what went wrong; a failed change
    /// is tried again at the next call.
    pub fn apply(
        &mut self,
        wanted: &[String],
        run: &mut impl FnMut(&[String]) -> Result<(), String>,
    ) -> Vec<String> {
        let parsed = parse_addresses(wanted);
        let mut messages: Vec<String> = parsed
            .invalid
            .iter()
            .map(|a| format!("ignoring address {a:?}: use an IP address with a prefix length, like 10.90.1.27/24"))
            .collect();
        let plan = plan(&self.managed, &parsed.addresses);
        for address in plan.remove {
            match run(&self.args("del", &address)) {
                Ok(()) => {
                    self.managed.remove(&address);
                }
                // Gone already.
                Err(e) if e.contains("Cannot assign requested address") => {
                    self.managed.remove(&address);
                }
                Err(e) => messages.push(format!("cannot remove {address}: {e}")),
            }
        }
        for address in plan.add {
            match run(&self.args("add", &address)) {
                Ok(()) => {
                    self.managed.insert(address);
                }
                // There already, for example after a restart of fakehost in this container.
                Err(e) if e.contains("File exists") => {
                    self.managed.insert(address);
                }
                Err(e) => messages.push(format!("cannot add {address}: {e}")),
            }
        }
        messages
    }

    fn args(&self, action: &str, address: &str) -> Vec<String> {
        ["addr", action, address, "dev", &self.device]
            .iter()
            .map(ToString::to_string)
            .collect()
    }
}

/// Runs `ip <args>`. The error is the stderr of `ip`.
pub fn run_ip(args: &[String]) -> Result<(), String> {
    let output = std::process::Command::new("ip")
        .args(args)
        .output()
        .map_err(|e| format!("cannot run ip: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// Fetches the addresses of the host and applies them. A failed fetch is reported once.
pub async fn sync(ctl: &Ctl, reconciler: &mut Reconciler, last_error: &mut Option<String>) {
    let fetched = async {
        let response = ctl
            .http
            .get(ctl.host_url("/network"))
            .send()
            .await?
            .error_for_status()?;
        anyhow::Ok(response.json::<HostNetwork>().await?)
    }
    .await;
    match fetched {
        Ok(network) => {
            *last_error = None;
            for message in reconciler.apply(&network.addresses, &mut run_ip) {
                eprintln!("fakehost: network: {message}");
            }
        }
        Err(e) => {
            let text = format!("{e:#}");
            if last_error.as_deref() != Some(text.as_str()) {
                eprintln!("fakehost: network: {text}");
                *last_error = Some(text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_plan_adds_new_addresses_in_model_order_and_removes_gone_ones() {
        let managed: BTreeSet<String> = ["10.90.1.27/24", "10.90.1.5/24"]
            .iter()
            .map(ToString::to_string)
            .collect();
        let wanted = parse_addresses(&strings(&[
            "10.90.1.100/24",
            "10.90.1.27/24",
            "10.90.1.3/24",
        ]));
        assert!(wanted.invalid.is_empty());
        let plan = plan(&managed, &wanted.addresses);
        assert_eq!(plan.add, ["10.90.1.100/24", "10.90.1.3/24"]);
        assert_eq!(plan.remove, ["10.90.1.5/24"]);
    }

    #[test]
    fn nothing_changes_when_the_model_keeps_its_addresses() {
        let managed: BTreeSet<String> = ["10.90.1.27/24"].iter().map(ToString::to_string).collect();
        let wanted = parse_addresses(&strings(&["10.90.1.27/24"]));
        let plan = plan(&managed, &wanted.addresses);
        assert!(plan.add.is_empty() && plan.remove.is_empty());
    }

    #[test]
    fn addresses_are_checked_and_normalized() {
        let parsed = parse_addresses(&strings(&[
            "10.90.1.27/24",
            "10.90.1.28",
            "fd00::5/64",
            "10.90.1.27/24",
            "10.90.1.300/24",
            "10.90.1.1/33",
            "eth0",
        ]));
        // A bare address is a host address. Duplicates count once.
        assert_eq!(
            parsed.addresses,
            ["10.90.1.27/24", "10.90.1.28/32", "fd00::5/64"]
        );
        assert_eq!(parsed.invalid, ["10.90.1.300/24", "10.90.1.1/33", "eth0"]);
    }

    #[test]
    fn the_reconciler_runs_ip_and_remembers_what_it_added() {
        let mut calls: Vec<String> = Vec::new();
        let mut run = |args: &[String]| -> Result<(), String> {
            calls.push(args.join(" "));
            Ok(())
        };
        let mut reconciler = Reconciler::new("eth0");
        let messages = reconciler.apply(&strings(&["10.90.1.27/24", "10.90.1.100/24"]), &mut run);
        assert!(messages.is_empty(), "{messages:?}");
        let messages = reconciler.apply(&strings(&["10.90.1.27/24"]), &mut run);
        assert!(messages.is_empty(), "{messages:?}");
        assert_eq!(
            calls,
            [
                "addr add 10.90.1.27/24 dev eth0",
                "addr add 10.90.1.100/24 dev eth0",
                "addr del 10.90.1.100/24 dev eth0",
            ]
        );
    }

    /// The address is there already (a fakehost restart in the same container), or gone
    /// already: both are the wanted state.
    #[test]
    fn the_reconciler_accepts_an_address_that_exists_or_is_gone() {
        let mut run = |args: &[String]| -> Result<(), String> {
            match args[1].as_str() {
                "add" => Err("RTNETLINK answers: File exists".into()),
                _ => Err("RTNETLINK answers: Cannot assign requested address".into()),
            }
        };
        let mut reconciler = Reconciler::new("eth0");
        assert!(
            reconciler
                .apply(&strings(&["10.90.1.27/24"]), &mut run)
                .is_empty()
        );
        assert!(reconciler.apply(&[], &mut run).is_empty());
        assert!(reconciler.managed().is_empty());
    }

    /// A failure is reported and retried at the next model change.
    #[test]
    fn the_reconciler_reports_failures_and_retries_them() {
        let mut fail = |_: &[String]| -> Result<(), String> {
            Err("RTNETLINK answers: Operation not permitted".into())
        };
        let mut reconciler = Reconciler::new("eth0");
        let messages = reconciler.apply(&strings(&["10.90.1.27/24", "bad"]), &mut fail);
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert!(
            messages
                .iter()
                .any(|m| m.contains("Operation not permitted")),
            "{messages:?}"
        );
        assert!(messages.iter().any(|m| m.contains("bad")), "{messages:?}");
        assert!(reconciler.managed().is_empty());

        let mut ok = |_: &[String]| -> Result<(), String> { Ok(()) };
        assert!(
            reconciler
                .apply(&strings(&["10.90.1.27/24"]), &mut ok)
                .is_empty()
        );
        assert_eq!(reconciler.managed(), ["10.90.1.27/24"]);
    }
}
