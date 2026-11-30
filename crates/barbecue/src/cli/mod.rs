// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The stack commands: `up`, `down`, `status`, `act`, `reset`, `photofinish`, `agent`,
//! `calls`, `test`, `roundtrip` and `trento`, and `import`, which needs no stack.
//!
//! Progress goes to stderr. The result goes to stdout: short text for people, one JSON
//! document with `--json`.

pub mod act;
pub mod agent;
pub mod calls;
pub mod coverage;
pub mod down;
pub mod exit;
pub mod ids;
pub mod import;
pub mod photofinish;
pub mod reset;
pub mod roundtrip;
pub mod status;
pub mod test;
pub mod trento;
pub mod up;
pub mod wait;

use crate::stack::DEFAULT_PROJECT;
use clap::Args;
use serde::Serialize;

#[derive(Args, Debug, Clone)]
pub struct ProjectArg {
    /// The stack name. Its state lives in `<project>/` of `BARBECUE_STATE_DIR`, else of
    /// `.barbecue/` in the current folder. Its compose project is `barbecue-<project>`.
    #[arg(long, env = "BARBECUE_PROJECT", default_value = DEFAULT_PROJECT)]
    pub project: String,
}

/// Prints progress for people. Always on stderr.
pub(crate) fn progress(message: impl std::fmt::Display) {
    eprintln!("barbecue: {message}");
}

pub(crate) fn print_json(value: &impl Serialize) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}
