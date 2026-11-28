// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue --version`: a released CLI names its version and revision, a local build keeps
//! the package version.

use barbecue::release;
use std::process::Command;

#[test]
fn a_released_cli_reports_its_version_and_revision() {
    assert_eq!(
        release::version_text(Some("0.1.0"), Some("06be2c2")),
        "0.1.0 (revision 06be2c2)"
    );
    assert_eq!(
        release::version_text(Some("0.1.0-rc.1"), None),
        "0.1.0-rc.1 (revision unknown)"
    );
}

#[test]
fn a_local_build_reports_the_package_version() {
    assert_eq!(release::version_text(None, None), env!("CARGO_PKG_VERSION"));
    assert_eq!(
        release::version_text(None, Some("06be2c2")),
        env!("CARGO_PKG_VERSION")
    );
}

/// The test binary is a local build.
#[test]
fn version_flag_prints_the_version_text() {
    let output = Command::new(env!("CARGO_BIN_EXE_barbecue"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim_end(),
        format!("barbecue {}", release::version())
    );
    assert_eq!(
        release::version(),
        release::version_text(release::VERSION, release::REVISION)
    );
}
