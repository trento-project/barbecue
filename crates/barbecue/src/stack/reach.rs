// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! How the fake-host containers reach a Trento server that the CLI reaches on this machine.
//!
//! A URL whose host is a loopback address here (`localhost`, `127.0.0.1`, a name such as
//! `trento.127.0.0.1.sslip.io`) points at the container itself inside a container. A literal
//! loopback host becomes `host.docker.internal` for the agents. A name keeps its spelling, so
//! that TLS certificates still match, and compose maps it to the docker host with
//! `extra_hosts: "<name>:host-gateway"`. The URL the CLI uses does not change.

use anyhow::{Context, Result, bail};
use std::net::{IpAddr, ToSocketAddrs};

/// The name a container uses for the docker host.
pub const DOCKER_HOST: &str = "host.docker.internal";
/// The compose `extra_hosts` value that stands for the docker host.
const HOST_GATEWAY: &str = "host-gateway";

/// A URL as the containers must use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerUrl {
    /// The URL for the agents. It differs from the input only in a rewritten host.
    pub url: String,
    /// The host the containers connect to, without brackets.
    pub host: String,
    /// The port, or the default port of the scheme.
    pub port: u16,
    /// A compose `extra_hosts` entry, `<name>:host-gateway`.
    pub extra_host: Option<String>,
    /// What changed, for people. It never holds the user info of the URL.
    pub note: Option<String>,
}

/// Where a host name points, seen from this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Locality {
    /// `localhost` or a loopback IP: the containers need another host.
    LoopbackLiteral,
    /// A name that points at a loopback address here: map it to the docker host.
    LoopbackName,
    /// Anything else: the containers resolve and reach it on their own.
    Elsewhere,
}

/// The URL for the containers. `resolve` gives the addresses of a name on this machine.
pub fn for_containers(
    url: &str,
    resolve: &dyn Fn(&str, u16) -> Vec<IpAddr>,
) -> Result<ContainerUrl> {
    let split = Split::of(url)?;
    let host = split.bare_host().to_string();
    let port = split.port()?;
    let shown = format!("{}:{port}", split.host);
    let unchanged = ContainerUrl {
        url: url.to_string(),
        host: host.clone(),
        port,
        extra_host: None,
        note: None,
    };
    Ok(match locality(&host, port, resolve) {
        Locality::Elsewhere => unchanged,
        Locality::LoopbackName => ContainerUrl {
            extra_host: Some(format!("{host}:{HOST_GATEWAY}")),
            note: Some(format!(
                "{host} points at this machine: the fake hosts map it to the docker host (extra_hosts {host}:{HOST_GATEWAY})"
            )),
            ..unchanged
        },
        Locality::LoopbackLiteral => ContainerUrl {
            url: format!("{}{DOCKER_HOST}{}", split.before, split.after),
            host: DOCKER_HOST.to_string(),
            extra_host: Some(format!("{DOCKER_HOST}:{HOST_GATEWAY}")),
            note: Some(format!(
                "{shown} is this machine: the fake hosts use {DOCKER_HOST}:{port} instead"
            )),
            ..unchanged
        },
    })
}

fn locality(host: &str, port: u16, resolve: &dyn Fn(&str, u16) -> Vec<IpAddr>) -> Locality {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if ip.is_loopback() {
            Locality::LoopbackLiteral
        } else {
            Locality::Elsewhere
        };
    }
    let name = host.trim_end_matches('.').to_ascii_lowercase();
    if name == "localhost" {
        return Locality::LoopbackLiteral;
    }
    if name.ends_with(".localhost") {
        return Locality::LoopbackName;
    }
    let addresses = resolve(host, port);
    if !addresses.is_empty() && addresses.iter().all(IpAddr::is_loopback) {
        Locality::LoopbackName
    } else {
        Locality::Elsewhere
    }
}

/// A URL cut around its host. `before` and `after` keep every other byte as given.
struct Split<'a> {
    scheme: &'a str,
    before: &'a str,
    host: &'a str,
    after: &'a str,
    port: Option<&'a str>,
}

impl<'a> Split<'a> {
    /// The errors name the scheme and the host only: the URL may hold a password.
    fn of(url: &'a str) -> Result<Split<'a>> {
        let Some((scheme, rest)) = url.split_once("://") else {
            bail!("the URL has no scheme: write it as <scheme>://<host>[:<port>]");
        };
        let start = scheme.len() + 3;
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        // An @ after the end of the authority: an unencoded /, ? or # in the password cut it
        // short, and its first part would pass for the host and the port. No part of the
        // URL goes into the message.
        if rest[authority_end..].contains('@') {
            bail!(
                "the {scheme} URL has an @ after the end of its host part: percent-encode /, ?, # and @ in the user name and the password"
            );
        }
        let authority = &rest[..authority_end];
        let host_start = authority.rfind('@').map_or(0, |at| at + 1);
        let host_port = &authority[host_start..];
        let host_len = if host_port.starts_with('[') {
            host_port
                .find(']')
                .map(|end| end + 1)
                .with_context(|| format!("the {scheme} URL has an unclosed [ in its host"))?
        } else {
            host_port.find(':').unwrap_or(host_port.len())
        };
        let host = &host_port[..host_len];
        if host.is_empty() {
            bail!("the {scheme} URL has no host");
        }
        let port = host_port[host_len..].strip_prefix(':');
        let host_at = start + host_start;
        Ok(Split {
            scheme,
            before: &url[..host_at],
            host,
            after: &url[host_at + host_len..],
            port,
        })
    }

    fn bare_host(&self) -> &'a str {
        self.host.trim_start_matches('[').trim_end_matches(']')
    }

    fn port(&self) -> Result<u16> {
        match self.port {
            // No host and no port in the message: with an unencoded / or @ in the password,
            // they would hold a part of it.
            Some(port) => port.parse().map_err(|_| {
                anyhow::anyhow!(
                    "the {} URL has a port that is not a number (percent-encode /, ?, # and @ in the user name and the password)",
                    self.scheme
                )
            }),
            None => match self.scheme.to_ascii_lowercase().as_str() {
                "http" => Ok(80),
                "https" => Ok(443),
                "amqp" => Ok(5672),
                "amqps" => Ok(5671),
                other => bail!("{other}:// URLs are not supported: use http, https, amqp or amqps"),
            },
        }
    }
}

/// The addresses of a name on this machine. Empty when it does not resolve.
pub fn resolve_here(host: &str, port: u16) -> Vec<IpAddr> {
    (host, port)
        .to_socket_addrs()
        .map(|addrs| addrs.map(|a| a.ip()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nowhere(_: &str, _: u16) -> Vec<IpAddr> {
        Vec::new()
    }

    fn at(ips: &'static [&'static str]) -> impl Fn(&str, u16) -> Vec<IpAddr> {
        move |_, _| ips.iter().map(|ip| ip.parse().unwrap()).collect()
    }

    #[test]
    fn localhost_becomes_the_docker_host_and_the_rest_stays() {
        let c = for_containers("http://localhost:31000", &nowhere).unwrap();
        assert_eq!(c.url, "http://host.docker.internal:31000");
        assert_eq!(c.host, "host.docker.internal");
        assert_eq!(c.port, 31000);
        // Docker Desktop knows the name. A Linux docker engine needs the mapping.
        assert_eq!(
            c.extra_host.as_deref(),
            Some("host.docker.internal:host-gateway")
        );
        assert!(c.note.unwrap().contains("localhost"));
    }

    #[test]
    fn the_user_info_and_the_path_survive_byte_for_byte() {
        let url = "amqp://trento:p%40ss:w0rd@LOCALHOST:31002/my%2Fvhost?heartbeat=10";
        let c = for_containers(url, &nowhere).unwrap();
        assert_eq!(
            c.url,
            "amqp://trento:p%40ss:w0rd@host.docker.internal:31002/my%2Fvhost?heartbeat=10"
        );
        assert_eq!(c.port, 31002);
        // The note is for people: it must not carry the password.
        let note = c.note.unwrap();
        assert!(!note.contains("w0rd"), "{note}");
        assert!(!note.contains("trento:"), "{note}");
    }

    #[test]
    fn loopback_ips_become_the_docker_host() {
        for (url, want) in [
            ("http://127.0.0.1:4000", "http://host.docker.internal:4000"),
            (
                "http://127.1.2.3:4000/",
                "http://host.docker.internal:4000/",
            ),
            ("http://[::1]:4000", "http://host.docker.internal:4000"),
        ] {
            let c = for_containers(url, &nowhere).unwrap();
            assert_eq!(c.url, want, "{url}");
            assert_eq!(c.host, DOCKER_HOST, "{url}");
        }
    }

    #[test]
    fn a_name_on_loopback_keeps_its_spelling_and_gets_mapped() {
        // TLS certificates name the server, so the name must stay.
        let c = for_containers(
            "https://trento.127.0.0.1.sslip.io:31443",
            &at(&["127.0.0.1"]),
        )
        .unwrap();
        assert_eq!(c.url, "https://trento.127.0.0.1.sslip.io:31443");
        assert_eq!(c.host, "trento.127.0.0.1.sslip.io");
        assert_eq!(
            c.extra_host.as_deref(),
            Some("trento.127.0.0.1.sslip.io:host-gateway")
        );
        assert!(c.note.unwrap().contains("trento.127.0.0.1.sslip.io"));
    }

    #[test]
    fn a_localhost_subdomain_is_loopback_without_asking_dns() {
        // RFC 6761: *.localhost is loopback, also where this machine does not resolve it.
        let c = for_containers("http://trento.localhost:4000", &nowhere).unwrap();
        assert_eq!(c.url, "http://trento.localhost:4000");
        assert_eq!(
            c.extra_host.as_deref(),
            Some("trento.localhost:host-gateway")
        );
    }

    #[test]
    fn other_hosts_stay_as_they_are() {
        for (url, resolve) in [
            ("https://trento.example.com", at(&["10.0.0.5"])),
            // Not every address is loopback: the containers may reach the other one.
            ("https://both.example.com", at(&["127.0.0.1", "10.0.0.5"])),
            ("http://192.168.1.20:4000", at(&[])),
            // A name that does not resolve here: the preflight in a container tells.
            ("http://trento.lab:4000", at(&[])),
        ] {
            let c = for_containers(url, &resolve).unwrap();
            assert_eq!(c.url, url);
            assert_eq!(c.extra_host, None, "{url}");
            assert_eq!(c.note, None, "{url}");
        }
    }

    #[test]
    fn ports_default_by_scheme() {
        for (url, port) in [
            ("http://trento.example.com", 80),
            ("https://trento.example.com/", 443),
            ("amqp://u:p@rabbit.example.com", 5672),
            ("amqps://u:p@rabbit.example.com/vhost", 5671),
            ("amqps://u:p@rabbit.example.com:5000", 5000),
        ] {
            let c = for_containers(url, &at(&["10.0.0.5"])).unwrap();
            assert_eq!(c.port, port, "{url}");
            assert!(!c.host.contains('@'), "{url}");
        }
    }

    #[test]
    fn nonsense_is_refused_without_echoing_the_password() {
        for url in [
            "localhost:4000",
            "ftp://trento.example.com",
            "amqp://u:s3cret@",
            "amqp://u:s3cret@rabbit:notaport",
            // An unencoded / ends the authority early, so the password looks like a port.
            "amqp://u:s3cret/x@rabbit:5672",
        ] {
            let error = format!("{:#}", for_containers(url, &nowhere).unwrap_err());
            assert!(!error.contains("s3cret"), "{error}");
        }
    }

    /// An unencoded /, ? or # in the password ends the authority early. With digits before
    /// it, the start of the password parses as a port, and `user:digits` would go into the
    /// compose file and the preflight output. An @ after the authority gives it away.
    #[test]
    fn an_unencoded_separator_in_the_password_is_refused_without_a_trace() {
        for url in [
            "amqp://u:1234/x@host:5672",
            "amqp://u:1234?x@host:5672",
            "amqp://u:1234#x@host:5672",
            "amqps://u:1234/x@host",
            "http://u:1234/x@host:4000",
            "https://u:1234?x@host",
            "https://u:1234#x@host/",
        ] {
            let error = format!(
                "{:#}",
                for_containers(url, &nowhere)
                    .err()
                    .unwrap_or_else(|| panic!("{url} was accepted"))
            );
            assert!(error.contains("percent-encode"), "{url}: {error}");
            assert!(!error.contains("1234"), "{url}: {error}");
            assert!(!error.contains('x'), "{url}: {error}");
        }
    }
}
