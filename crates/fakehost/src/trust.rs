// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Puts the CA of `barbecue up --ca-file` into the system trust store. Agent 3.2.0 has no
//! option to skip certificate checks, so a server with a private CA needs this before the
//! agent starts.

use anyhow::{Context, Result, ensure};
use std::path::Path;

/// The anchor file. SUSE reads extra trust anchors from this folder.
pub const ANCHOR: &str = "/etc/pki/trust/anchors/barbecue-ca.pem";
/// Builds the trust store (`/etc/ssl/ca-bundle.pem`, `/var/lib/ca-certificates`) from the anchors.
const UPDATE: &str = "update-ca-certificates";

/// Installs the CA that `BARBECUE_CA_FILE` names, if it is set. Returns whether it did.
pub fn install_from_env(root: &Path) -> Result<bool> {
    match std::env::var_os("BARBECUE_CA_FILE").filter(|v| !v.is_empty()) {
        Some(ca) => install(Path::new(&ca), root).map(|()| true),
        None => Ok(false),
    }
}

/// Copies `ca` into the anchors below `root`. On a real root it then runs
/// `update-ca-certificates`, which writes fixed paths.
pub fn install(ca: &Path, root: &Path) -> Result<()> {
    let pem = std::fs::read(ca).with_context(|| format!("reading the CA {}", ca.display()))?;
    ensure_pem(ca, &pem)?;
    let anchor = crate::ctl::under(root, ANCHOR);
    crate::sync::write_file(&anchor, &pem, 0o644)
        .with_context(|| format!("writing {}", anchor.display()))?;
    if root == Path::new("/") {
        let output = std::process::Command::new(UPDATE)
            .output()
            .with_context(|| format!("running {UPDATE}"))?;
        ensure!(
            output.status.success(),
            "{UPDATE} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// The file must hold a certificate. The error never shows the content: a wrong file may be
/// a private key.
fn ensure_pem(ca: &Path, pem: &[u8]) -> Result<()> {
    let text = String::from_utf8_lossy(pem);
    ensure!(
        text.contains("-----BEGIN CERTIFICATE-----"),
        "{} holds no PEM certificate (-----BEGIN CERTIFICATE-----)",
        ca.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctl::under;
    use std::os::unix::fs::PermissionsExt;

    const PEM: &str =
        "-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIUY2E=\n-----END CERTIFICATE-----\n";

    #[test]
    fn the_ca_lands_in_the_anchors_below_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let ca = tmp.path().join("ca.pem");
        std::fs::write(&ca, PEM).unwrap();
        let root = tmp.path().join("root");

        install(&ca, &root).unwrap();

        let anchor = under(&root, ANCHOR);
        assert_eq!(std::fs::read_to_string(&anchor).unwrap(), PEM);
        let mode = std::fs::metadata(&anchor).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o644,
            "a certificate is public, and other users read the store"
        );
    }

    #[test]
    fn a_file_without_a_certificate_is_refused_by_name() {
        let tmp = tempfile::tempdir().unwrap();
        let ca = tmp.path().join("key.pem");
        std::fs::write(
            &ca,
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
        )
        .unwrap();
        let root = tmp.path().join("root");

        let error = format!("{:#}", install(&ca, &root).unwrap_err());
        assert!(error.contains("key.pem"), "{error}");
        assert!(error.contains("CERTIFICATE"), "{error}");
        // The key must not show up in a log.
        assert!(!error.contains("AAAA"), "{error}");
        assert!(!under(&root, ANCHOR).exists());
    }

    #[test]
    fn a_missing_file_is_named() {
        let tmp = tempfile::tempdir().unwrap();
        let error = format!(
            "{:#}",
            install(&tmp.path().join("nope.pem"), tmp.path()).unwrap_err()
        );
        assert!(error.contains("nope.pem"), "{error}");
    }
}
