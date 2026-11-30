// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The stack commands: `up`, `down`, `status`, `act`, `set`, `reset`, `photofinish`,
//! `agent`, `calls`, `test`, `roundtrip` and `trento`, and `import`, which needs no stack.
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
pub mod set;
pub mod status;
pub mod test;
pub mod trento;
pub mod up;
pub mod wait;

use crate::spec::model::parse_duration;
use crate::stack::DEFAULT_PROJECT;
use clap::Args;
use serde::Serialize;
use std::time::Duration;

#[derive(Args, Debug, Clone)]
pub struct ProjectArg {
    /// The stack name. Its state lives in `<project>/` of `BARBECUE_STATE_DIR`, else of
    /// `.barbecue/` in the current folder. Its compose project is `barbecue-<project>`.
    #[arg(long, env = "BARBECUE_PROJECT", default_value = DEFAULT_PROJECT)]
    pub project: String,
}

/// The default bound of `--wait`: web's e2e tests give `loadScenario` 60 s.
pub const DEFAULT_WAIT: &str = "50s";

/// `--wait[=<timeout>]` and `--no-wait` of the fleet commands that wait for web by default
/// (`act`, `set`, `agent`).
#[derive(Args, Debug, Clone)]
pub struct WaitArgs {
    /// Wait until web shows the change, at most this long (default 50s). The help of the
    /// command says what it waits for.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = DEFAULT_WAIT, value_name = "TIMEOUT")]
    pub wait: Option<String>,
    /// Do not wait.
    #[arg(long, conflicts_with = "wait")]
    pub no_wait: bool,
}

impl WaitArgs {
    /// The bound of the wait, the default without a flag. `None`: `--no-wait`. A timeout that
    /// does not parse is refused.
    pub fn bound(&self) -> anyhow::Result<Option<Duration>> {
        if self.no_wait {
            return Ok(None);
        }
        let text = self.wait.as_deref().unwrap_or(DEFAULT_WAIT);
        parse_duration(text)
            .map(Some)
            .map_err(|e| exit::Refusal(format!("--wait: {e:#}")).into())
    }
}

/// The `waited_s` of the JSON of a command that waits: seconds, `null` when it did not wait.
pub(crate) fn waited_s(waited: Option<Duration>) -> Option<f64> {
    waited.map(|w| w.as_millis() as f64 / 1000.0)
}

/// Prints progress for people. Always on stderr.
pub(crate) fn progress(message: impl std::fmt::Display) {
    eprintln!("barbecue: {message}");
}

pub(crate) fn print_json(value: &impl Serialize) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}
