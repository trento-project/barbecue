// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The exit codes of the fleet commands (`act`, `agent`, later `reset`): 0 for success, 1 for
//! a refusal before any change, 2 for any other error.
//!
//! A command returns a [`Refusal`] (or an error that wraps one) for a request that it refused
//! before it changed anything: an unknown host, an unknown action, a catalog error. A
//! missing stack ([`NoStack`]) is a refusal too. Every other error, such as a controller
//! that is down, a timeout or a bad stack file, is a failure.

use crate::stack::NoStack;

use anyhow::Result;

/// A request that was refused before any change.
#[derive(Debug)]
pub struct Refusal(pub String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

/// The exit code of a command result. Prints the error to stderr.
pub fn code_of(result: Result<()>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("barbecue: {error:#}");
            if error
                .chain()
                .any(|cause| cause.is::<Refusal>() || cause.is::<NoStack>())
            {
                1
            } else {
                2
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[test]
    fn the_code_follows_the_kind_of_the_error() {
        assert_eq!(code_of(Ok(())), 0);
        assert_eq!(code_of(Err(Refusal("no".into()).into())), 1);
        let wrapped: Result<()> = Err(Refusal("no".into())).context("acting");
        assert_eq!(code_of(wrapped), 1);
        assert_eq!(code_of(Err(anyhow::anyhow!("down"))), 2);
    }

    /// A missing stack is refused before any change.
    #[test]
    fn a_missing_stack_exits_1() {
        let missing = || NoStack {
            project: "default".into(),
            root: "/tmp/state".into(),
        };
        assert_eq!(code_of(Err(missing().into())), 1);
        let wrapped: Result<()> = Err(missing()).context("acting");
        assert_eq!(code_of(wrapped), 1);
    }
}
