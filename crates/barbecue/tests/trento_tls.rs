// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `--ca-file`: barbecue's own client trusts a private CA, for the API key request, the
//! readiness wait, `barbecue test` and `barbecue down --deregister`.
//!
//! The certificates come from the `openssl` command at test time, so they never expire in
//! the repository.

#![cfg(feature = "tls")]

use barbecue::trento::Trento;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};

fn openssl(dir: &Path, args: &[&str]) {
    let output = Command::new("openssl")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("the TLS tests need the openssl command");
    assert!(
        output.status.success(),
        "openssl {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A CA and a server certificate for localhost and 127.0.0.1 that the CA signed.
struct Pki {
    dir: tempfile::TempDir,
}

impl Pki {
    fn new() -> Pki {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        openssl(
            d,
            &[
                "req",
                "-x509",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-keyout",
                "ca.key",
                "-out",
                "ca.pem",
                "-days",
                "2",
                "-subj",
                "/CN=barbecue test CA",
                "-addext",
                "basicConstraints=critical,CA:TRUE",
                "-addext",
                "keyUsage=critical,keyCertSign,cRLSign",
            ],
        );
        openssl(
            d,
            &[
                "req",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-keyout",
                "server.key",
                "-out",
                "server.csr",
                "-subj",
                "/CN=localhost",
            ],
        );
        std::fs::write(
            d.join("server.ext"),
            "subjectAltName=DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n",
        )
        .unwrap();
        openssl(
            d,
            &[
                "x509",
                "-req",
                "-in",
                "server.csr",
                "-CA",
                "ca.pem",
                "-CAkey",
                "ca.key",
                "-CAcreateserial",
                "-out",
                "server.pem",
                "-days",
                "2",
                "-extfile",
                "server.ext",
            ],
        );
        Pki { dir }
    }

    fn ca(&self) -> PathBuf {
        self.dir.path().join("ca.pem")
    }

    /// An HTTPS server that answers every request with 200 and an access token.
    async fn serve(&self) -> String {
        let certs: Vec<CertificateDer<'static>> =
            CertificateDer::pem_file_iter(self.dir.path().join("server.pem"))
                .unwrap()
                .map(Result::unwrap)
                .collect();
        let key = PrivateKeyDer::from_pem_file(self.dir.path().join("server.key")).unwrap();
        let config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let mut buf = [0u8; 4096];
                    let _ = tls.read(&mut buf).await;
                    let _ = tls
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 23\r\nConnection: close\r\n\r\n{\"access_token\":\"tok1\"}",
                        )
                        .await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        format!("https://127.0.0.1:{port}")
    }
}

#[tokio::test]
async fn a_private_ca_is_trusted_only_with_the_ca_file() {
    let pki = Pki::new();
    let url = pki.serve().await;

    let without = Trento::new(&url).unwrap();
    let error = format!("{:#}", without.readiness().await.unwrap_err());
    assert!(error.to_lowercase().contains("certificate"), "{error}");

    let with = Trento::with_ca(&url, Some(&pki.ca())).unwrap();
    with.readiness().await.unwrap();
    assert!(with.ready().await);
}

#[test]
fn a_ca_file_without_a_certificate_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("not-a-ca.pem");
    std::fs::write(&file, "hello\n").unwrap();
    let error = format!(
        "{:#}",
        Trento::with_ca("https://127.0.0.1:1", Some(&file))
            .err()
            .expect("a file without a certificate is refused")
    );
    assert!(error.contains("not-a-ca.pem"), "{error}");

    let missing = dir.path().join("missing.pem");
    let error = format!(
        "{:#}",
        Trento::with_ca("https://127.0.0.1:1", Some(&missing))
            .err()
            .expect("a missing file is refused")
    );
    assert!(error.contains("missing.pem"), "{error}");
}

/// `barbecue test`, `status`, `trento get` and `down --deregister` log in through the stack
/// file, which keeps the CA of `up --ca-file`.
#[tokio::test]
async fn the_stack_logs_in_with_the_ca_of_up() {
    use barbecue::stack::compose::{DEFAULT_SUBNET, Ports};
    use barbecue::stack::{StackDir, StackInfo};
    let pki = Pki::new();
    let url = pki.serve().await;
    let tmp = tempfile::tempdir().unwrap();
    let stack = StackDir::new(tmp.path(), "ext").unwrap();
    let password = tmp.path().join("admin-password");
    std::fs::write(&password, "Pa55wOrdX\n").unwrap();
    let base = StackInfo {
        server_url: Some(url.clone()),
        admin_password_file: Some(password),
        ..StackInfo::new(
            &stack,
            "scenarios/hana-scale-up".into(),
            Ports::default(),
            DEFAULT_SUBNET.parse().unwrap(),
        )
    };
    assert!(
        base.trento().await.is_err(),
        "the private CA is not trusted yet"
    );
    let info = StackInfo {
        ca_file: Some(pki.ca()),
        ..base
    };
    info.trento().await.unwrap();
}
