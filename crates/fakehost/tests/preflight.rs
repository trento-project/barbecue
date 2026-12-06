// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `fakehost preflight`: before the hosts start, `barbecue up` checks from a fake-host
//! container that web answers and that the AMQP port takes connections.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output};

/// A web stub that answers every request with `status`, on a thread.
fn web(status: u16) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = "{\"database\":\"pass\"}";
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

/// A port that nothing listens on.
fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A listener that takes connections, like a broker.
fn broker() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    (listener, address)
}

fn preflight(args: &[&str]) -> Output {
    let root = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_fakehost"))
        .arg("preflight")
        .args(args)
        .env("BARBECUE_ROOT", root.path())
        .env_remove("BARBECUE_CA_FILE")
        .env_remove("http_proxy")
        .env_remove("HTTP_PROXY")
        .env_remove("all_proxy")
        .env_remove("ALL_PROXY")
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn preflight_passes_when_web_answers_and_the_broker_listens() {
    let url = web(200);
    let (_listener, amqp) = broker();
    let output = preflight(&["--http", &url, "--tcp", &amqp]);
    let stdout = text(&output.stdout);
    assert!(output.status.success(), "{stdout}{}", text(&output.stderr));
    assert!(stdout.contains(&format!("{url}/api/healthz")), "{stdout}");
    assert!(stdout.contains("200"), "{stdout}");
    assert!(stdout.contains(&amqp), "{stdout}");
}

#[test]
fn preflight_names_the_url_and_the_address_when_web_does_not_answer() {
    let url = format!("http://127.0.0.1:{}", closed_port());
    let (_listener, amqp) = broker();
    let output = preflight(&["--http", &url, "--tcp", &amqp]);
    let stderr = text(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains(&format!("{url}/api/healthz")), "{stderr}");
    assert!(stderr.contains("127.0.0.1"), "{stderr}");
}

#[test]
fn preflight_fails_on_an_error_status() {
    let url = web(503);
    let (_listener, amqp) = broker();
    let output = preflight(&["--http", &url, "--tcp", &amqp]);
    let stderr = text(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("503"), "{stderr}");
}

#[test]
fn preflight_names_the_broker_address_that_refuses() {
    let url = web(200);
    let amqp = format!("127.0.0.1:{}", closed_port());
    let output = preflight(&["--http", &url, "--tcp", &amqp]);
    let stderr = text(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains(&amqp), "{stderr}");
    // Both checks run: the web check passed and says so.
    assert!(text(&output.stdout).contains("200"));
}

#[test]
fn preflight_says_when_a_name_does_not_resolve() {
    let (_listener, amqp) = broker();
    let output = preflight(&[
        "--http",
        "http://barbecue-no-such-host.invalid:4000",
        "--tcp",
        &amqp,
    ]);
    let stderr = text(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("barbecue-no-such-host.invalid"), "{stderr}");
    assert!(stderr.contains("does not resolve"), "{stderr}");
}

/// The preflight trusts the same CA as the hosts, so a TLS check sees what the agent sees.
#[test]
fn preflight_installs_the_ca_first() {
    let url = web(200);
    let (_listener, amqp) = broker();
    let root = tempfile::tempdir().unwrap();
    let ca = root.path().join("ca.pem");
    std::fs::write(
        &ca,
        "-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIUY2E=\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_fakehost"))
        .args(["preflight", "--http", &url, "--tcp", &amqp])
        .env("BARBECUE_ROOT", root.path())
        .env("BARBECUE_CA_FILE", &ca)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(
        root.path()
            .join("etc/pki/trust/anchors/barbecue-ca.pem")
            .is_file()
    );
}

#[test]
fn preflight_without_its_arguments_prints_the_usage() {
    let output = preflight(&["--http", "http://127.0.0.1:1"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("usage: fakehost preflight --http <url> --tcp <host:port>"),
        "{stderr}"
    );
}

/// A broker that takes the connection is enough: the preflight sends nothing.
#[test]
fn preflight_only_connects_to_the_broker() {
    let url = web(200);
    let (listener, amqp) = broker();
    let accepted = std::thread::spawn(move || {
        let (mut stream, _): (TcpStream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut buf = Vec::new();
        let _ = stream.read_to_end(&mut buf);
        buf
    });
    let output = preflight(&["--http", &url, "--tcp", &amqp]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(accepted.join().unwrap().is_empty());
}

/// A name with more than one address: each address gets its own reason. Docker Desktop gives
/// host.docker.internal an IPv4 and an IPv6 address, and the last error alone hid the
/// "connection refused" of IPv4 behind "network is unreachable" of IPv6.
#[test]
fn preflight_names_the_reason_of_every_address_of_the_broker() {
    let port = closed_port();
    let addresses: Vec<String> = std::net::ToSocketAddrs::to_socket_addrs(&("localhost", port))
        .unwrap()
        .map(|a| a.ip().to_string())
        .collect();
    let url = web(200);
    let output = preflight(&["--http", &url, "--tcp", &format!("localhost:{port}")]);
    let stderr = text(&output.stderr);
    assert!(!output.status.success());
    for ip in &addresses {
        assert!(stderr.contains(&format!("{ip}: ")), "{ip}: {stderr}");
    }
}
