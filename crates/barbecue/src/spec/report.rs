// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The result of a run, and how it prints: text for people, JSON, JUnit XML.

use serde::Serialize;
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Passed,
    /// A `then` step did not hold.
    Failed,
    /// The `given` or `when` part could not run, or the infrastructure failed.
    Broken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    Passed,
    Failed,
    Broken,
    Skipped,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepResult {
    pub phase: &'static str,
    pub step: String,
    pub status: StepStatus,
    pub duration_ms: u64,
    pub message: Option<String>,
}

impl StepResult {
    pub fn status_name(&self) -> &'static str {
        match self.status {
            StepStatus::Passed => "passed",
            StepStatus::Failed => "failed",
            StepStatus::Broken => "broken",
            StepStatus::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SpecResult {
    pub file: String,
    pub name: String,
    pub scenario: String,
    pub salt: String,
    pub status: Status,
    pub duration_ms: u64,
    pub steps: Vec<StepResult>,
    /// What went wrong while the spec cleaned up after itself. It never changes the status.
    pub cleanup: Vec<String>,
}

impl SpecResult {
    /// The first message that explains why the spec did not pass.
    pub fn problem(&self) -> Option<&StepResult> {
        self.steps.iter().find(|s| {
            matches!(s.status, StepStatus::Failed | StepStatus::Broken) && s.message.is_some()
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub broken: usize,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub summary: Summary,
    pub specs: Vec<SpecResult>,
    /// Why the run is not a result, for example when no spec matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Report {
    pub fn new(specs: Vec<SpecResult>, duration_ms: u64) -> Report {
        let count = |s: Status| specs.iter().filter(|r| r.status == s).count();
        Report {
            summary: Summary {
                total: specs.len(),
                passed: count(Status::Passed),
                failed: count(Status::Failed),
                broken: count(Status::Broken),
                duration_ms,
            },
            specs,
            error: None,
        }
    }

    /// 0 when every spec passed, 1 when a `then` failed, 2 when a spec is broken.
    /// Broken wins over failed: the run could not be trusted.
    pub fn exit_code(&self) -> i32 {
        if self.summary.broken > 0 || self.error.is_some() {
            2
        } else if self.summary.failed > 0 {
            1
        } else {
            0
        }
    }

    /// The report for people. `color` adds ANSI colors, so pass it only for a terminal.
    pub fn text(&self, color: bool) -> String {
        let paint = |code: &str, text: &str| {
            if color {
                format!("\x1b[{code}m{text}\x1b[0m")
            } else {
                text.to_string()
            }
        };
        let mut out = String::new();
        for spec in &self.specs {
            let (word, code) = match spec.status {
                Status::Passed => ("PASS", "32"),
                Status::Failed => ("FAIL", "31"),
                Status::Broken => ("BROKEN", "33"),
            };
            let _ = writeln!(
                out,
                "{} {} ({}, {})",
                paint(code, word),
                spec.name,
                spec.file,
                seconds(spec.duration_ms)
            );
            for step in &spec.steps {
                let (mark, code) = match step.status {
                    StepStatus::Passed => ("ok     ", "32"),
                    StepStatus::Failed => ("FAILED ", "31"),
                    StepStatus::Broken => ("BROKEN ", "33"),
                    StepStatus::Skipped => ("skipped", "2"),
                };
                let _ = writeln!(
                    out,
                    "  {} {:<5} {} ({})",
                    paint(code, mark),
                    step.phase,
                    step.step,
                    seconds(step.duration_ms)
                );
                if let Some(message) = &step.message {
                    for line in message.lines() {
                        let _ = writeln!(out, "          {line}");
                    }
                }
            }
            for warning in &spec.cleanup {
                let _ = writeln!(out, "  {} cleanup: {warning}", paint("33", "warning:"));
            }
        }
        if let Some(error) = &self.error {
            let _ = writeln!(out, "{}", paint("33", error));
        }
        let s = &self.summary;
        let _ = writeln!(
            out,
            "{} specs: {} passed, {} failed, {} broken ({})",
            s.total,
            s.passed,
            s.failed,
            s.broken,
            seconds(s.duration_ms)
        );
        out
    }

    /// JUnit XML with one `<testcase>` per spec. A failed spec has a `<failure>`, a broken
    /// spec has an `<error>`.
    pub fn junit(&self) -> String {
        let s = &self.summary;
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        let _ = writeln!(
            out,
            "<testsuites tests=\"{}\" failures=\"{}\" errors=\"{}\" time=\"{:.3}\">",
            s.total,
            s.failed,
            s.broken,
            s.duration_ms as f64 / 1000.0
        );
        let _ = writeln!(
            out,
            "  <testsuite name=\"barbecue\" tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"0\" time=\"{:.3}\">",
            s.total,
            s.failed,
            s.broken,
            s.duration_ms as f64 / 1000.0
        );
        for spec in &self.specs {
            let _ = write!(
                out,
                "    <testcase classname=\"{}\" name=\"{}\" time=\"{:.3}\"",
                xml(&spec.file),
                xml(&spec.name),
                spec.duration_ms as f64 / 1000.0
            );
            let tag = match spec.status {
                Status::Passed => None,
                Status::Failed => Some("failure"),
                Status::Broken => Some("error"),
            };
            if tag.is_none() && spec.cleanup.is_empty() {
                out.push_str("/>\n");
                continue;
            }
            out.push_str(">\n");
            let Some(tag) = tag else {
                write_system_err(&mut out, &spec.cleanup);
                out.push_str("    </testcase>\n");
                continue;
            };
            let problem = spec.problem();
            let phase = problem.map_or("", |p| p.phase);
            let message = problem
                .and_then(|p| p.message.as_deref())
                .unwrap_or("see the steps");
            let step = problem.map_or("", |p| p.step.as_str());
            let _ = writeln!(
                out,
                "      <{tag} message=\"{}\" type=\"{phase}\">{}: {}</{tag}>",
                xml(first_line(message)),
                xml(step),
                xml(message)
            );
            out.push_str("      <system-out>");
            for step in &spec.steps {
                let _ = writeln!(
                    out,
                    "{} {} {}",
                    step.status_name(),
                    step.phase,
                    xml(&step.step)
                );
            }
            out.push_str("</system-out>\n");
            write_system_err(&mut out, &spec.cleanup);
            out.push_str("    </testcase>\n");
        }
        out.push_str("  </testsuite>\n</testsuites>\n");
        out
    }
}

/// The cleanup warnings of a spec as `<system-err>`, nothing when there are none.
fn write_system_err(out: &mut String, cleanup: &[String]) {
    if cleanup.is_empty() {
        return;
    }
    out.push_str("      <system-err>");
    for warning in cleanup {
        let _ = writeln!(out, "cleanup: {}", xml(warning));
    }
    out.push_str("</system-err>\n");
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

fn seconds(ms: u64) -> String {
    format!("{:.1}s", ms as f64 / 1000.0)
}

fn xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 has no room for most control characters.
            c if (c as u32) < 0x20 && !matches!(c, '\n' | '\t' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}
