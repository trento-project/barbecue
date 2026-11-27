// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `fakehost` runs inside every fake SAP host container.
//!
//! Started under another name (a symlink such as `crm_mon`), it acts as a shim and asks the
//! controller for the answer. Started as `fakehost run`, it syncs files, serves the SAPControl
//! sockets and supervises the agent. `fakehost install-shims` creates the symlinks.

mod ctl;
mod dbus;
mod install;
mod launch;
mod mask;
mod metadata;
mod net;
mod run;
mod shim;
mod soap;
mod su;
mod supervise;
mod sync;

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args();
    let argv0 = args.next().unwrap_or_default();
    let name = Path::new(&argv0)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let rest: Vec<String> = args.collect();
    if name != "fakehost" {
        return exit_code(shim::run(&name, rest));
    }
    match rest.first().map(String::as_str) {
        Some("run") => match run::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("fakehost: {e:#}");
                ExitCode::FAILURE
            }
        },
        Some("install-shims") => {
            let dir = match rest.as_slice() {
                [_, flag, dir] if flag == "--dir" => dir.as_str(),
                [_] => "/",
                _ => {
                    eprintln!("usage: fakehost install-shims [--dir <root>]");
                    return ExitCode::from(2);
                }
            };
            if install::install(Path::new(dir)) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        _ => {
            eprintln!("usage: fakehost run | fakehost install-shims [--dir <root>]");
            ExitCode::from(2)
        }
    }
}

fn exit_code(code: i32) -> ExitCode {
    // The shell sees the low 8 bits of an exit code, so do the same.
    ExitCode::from((code & 0xff) as u8)
}
