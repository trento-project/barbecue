// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Matching commands against rules, and the path of raw output overrides.

use crate::model::{ArgMatch, CommandRule, Rules};
use regex::Regex;
use std::path::{Path, PathBuf};

impl ArgMatch {
    fn matches(&self, args: &[String]) -> bool {
        match self {
            ArgMatch::Exact(expected) => expected == args,
            ArgMatch::Prefix(prefix) => args.starts_with(prefix),
            // An invalid expression never matches. `Scenario::load` rejects it earlier.
            ArgMatch::Regex(pattern) => {
                Regex::new(pattern).is_ok_and(|re| re.is_match(&args.join(" ")))
            }
            ArgMatch::Any => true,
        }
    }
}

impl CommandRule {
    fn matches(&self, host: &str, command: &str, args: &[String], user: Option<&str>) -> bool {
        self.command == command
            && self
                .hosts
                .as_ref()
                .is_none_or(|hosts| hosts.iter().any(|h| h == host))
            && self
                .user
                .as_deref()
                .is_none_or(|expected| Some(expected) == user)
            && self.args.matches(args)
    }
}

impl Rules {
    /// The first rule in file order that matches. `argv[0]` is reduced to its basename.
    pub fn match_command(
        &self,
        host: &str,
        argv: &[String],
        user: Option<&str>,
    ) -> Option<&CommandRule> {
        let (program, args) = argv.split_first()?;
        let command = Path::new(program).file_name()?.to_str()?;
        self.commands
            .iter()
            .find(|rule| rule.matches(host, command, args, user))
    }

    /// Fail early on a regex that does not compile.
    pub fn validate(&self) -> anyhow::Result<()> {
        for rule in &self.commands {
            if let ArgMatch::Regex(pattern) = &rule.args {
                Regex::new(pattern)
                    .map_err(|e| anyhow::anyhow!("rule {}: bad regex {pattern:?}: {e}", rule.id))?;
            }
        }
        Ok(())
    }
}

/// `overrides/<host>/<command>/<args joined by "_", "/" replaced by "%">`
pub fn override_path(scenario_dir: &Path, host: &str, command: &str, args: &[String]) -> PathBuf {
    scenario_dir
        .join("overrides")
        .join(host)
        .join(command)
        .join(args.join("_").replace('/', "%"))
}
