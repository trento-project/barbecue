// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `fakehost preflight --http <url> --tcp <host:port>`: checks, from a fake-host container,
//! that web answers `GET /api/healthz` and that the AMQP port takes a TCP connection.
//! `barbecue up` runs it before the hosts start, so a server the hosts cannot reach fails
//! early, with the URL and the address it resolved to.
//!
//! The web check runs curl, which reads the system trust store like the agent does. So it
//! also tells when the CA of the server is missing.

use anyhow::{Context, Result, bail};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::process::Command;
use std::time::Duration;

pub const USAGE: &str = "usage: fakehost preflight --http <url> --tcp <host:port>";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HTTP_TIMEOUT_SECS: &str = "10";

/// The arguments, or `None` for a usage error.
pub fn parse(args: &[String]) -> Option<(String, String)> {
    match args {
        [a, url, b, address] if a == "--http" && b == "--tcp" => {
            Some((url.clone(), address.clone()))
        }
        [b, address, a, url] if a == "--http" && b == "--tcp" => {
            Some((url.clone(), address.clone()))
        }
        _ => None,
    }
}

/// Runs both checks. Each one prints its result. The error names every check that failed.
pub fn run(url: &str, address: &str) -> Result<()> {
    if crate::trust::install_from_env(&crate::ctl::root())? {
        println!("[preflight] trusting the CA of barbecue up --ca-file");
    }
    let mut failures = Vec::new();
    match check_web(url) {
        Ok(line) => println!("[preflight] {line}"),
        Err(e) => failures.push(format!("{e:#}")),
    }
    match check_broker(address) {
        Ok(line) => println!("[preflight] {line}"),
        Err(e) => failures.push(format!("{e:#}")),
    }
    if failures.is_empty() {
        return Ok(());
    }
    bail!(
        "a fake host cannot reach the Trento server:\n  {}",
        failures.join("\n  ")
    )
}

/// `GET <url>/api/healthz` answers 2xx.
fn check_web(url: &str) -> Result<String> {
    let parsed = reqwest::Url::parse(url).with_context(|| format!("web {url} is not a URL"))?;
    let host = parsed
        .host_str()
        .with_context(|| format!("web {url} has no host"))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let port = parsed
        .port_or_known_default()
        .with_context(|| format!("web {url} has no port"))?;
    let health = format!("{}/api/healthz", url.trim_end_matches('/'));
    let addresses = shown(&resolve(&host, port).with_context(|| format!("web {health}"))?);
    let output = Command::new("curl")
        .args([
            "--silent",
            "--show-error",
            "--output",
            "/dev/null",
            "--max-time",
            HTTP_TIMEOUT_SECS,
            "--write-out",
            "%{http_code}",
            &health,
        ])
        .output()
        .context("running curl")?;
    let code = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() {
        bail!(
            "web {health} does not answer ({host} is {addresses}): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    if !code.starts_with('2') {
        bail!("web {health} answers HTTP {code} ({host} is {addresses})");
    }
    Ok(format!(
        "web {health} answers HTTP {code} ({host} is {addresses})"
    ))
}

/// A TCP connection to `host:port` works.
fn check_broker(address: &str) -> Result<String> {
    let (host, port) = address
        .rsplit_once(':')
        .and_then(|(h, p)| Some((h, p.parse::<u16>().ok()?)))
        .with_context(|| format!("AMQP {address} is not <host>:<port>"))?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let targets = resolve(host, port).with_context(|| format!("AMQP {address}"))?;
    let addresses = shown(&targets);
    // Each address gets its own reason: the IPv6 one may fail for another reason than IPv4.
    let mut reasons: Vec<String> = Vec::new();
    for target in &targets {
        match TcpStream::connect_timeout(target, CONNECT_TIMEOUT) {
            Ok(_) => {
                return Ok(format!(
                    "AMQP {address} takes connections ({host} is {addresses})"
                ));
            }
            Err(e) => {
                let reason = format!("{}: {e}", target.ip());
                if !reasons.contains(&reason) {
                    reasons.push(reason);
                }
            }
        }
    }
    bail!(
        "AMQP {address} takes no connection ({})",
        reasons.join("; ")
    )
}

/// The addresses of `host`. An error when it does not resolve.
fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>> {
    let addresses: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map(Iterator::collect)
        .unwrap_or_default();
    if addresses.is_empty() {
        bail!("{host} does not resolve in a fake host");
    }
    Ok(addresses)
}

/// The IPs of the addresses, each once, for the messages.
fn shown(addresses: &[SocketAddr]) -> String {
    let mut ips: Vec<String> = Vec::new();
    for ip in addresses.iter().map(|a| a.ip().to_string()) {
        if !ips.contains(&ip) {
            ips.push(ip);
        }
    }
    ips.join(", ")
}
