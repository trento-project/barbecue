// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Rendering the fake surface of one host: files, command output and SOAP elements.
//! The controller and `barbecue render` both call this, so they never disagree.

use crate::api::RenderedFile;
use crate::identity::agent_id;
use crate::model::{CommandRule, FileEncoding, Rules, SoapRule};
use crate::render::{RenderContext, Renderer};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

/// A template or expression that failed, with the name that the caller can show.
#[derive(Debug)]
pub struct RenderError {
    pub template: String,
    pub error: anyhow::Error,
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {:#}", self.template, self.error)
    }
}

impl std::error::Error for RenderError {}

fn fail(template: &str, error: anyhow::Error) -> RenderError {
    RenderError {
        template: template.to_string(),
        error,
    }
}

/// Everything a template can see, except the host and the request.
pub struct World<'a> {
    pub rules: &'a Rules,
    pub renderer: &'a Renderer,
    pub model: &'a Value,
    pub counters: &'a BTreeMap<String, u64>,
}

impl World<'_> {
    /// The model's host object plus its `agent_id`, as templates see it.
    pub fn host(&self, name: &str) -> Option<Value> {
        let mut host = self
            .model
            .get("hosts")?
            .as_array()?
            .iter()
            .find(|h| h.get("name").and_then(Value::as_str) == Some(name))?
            .clone();
        let machine_id = host
            .get("machine_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        host["agent_id"] = Value::from(agent_id(machine_id));
        Some(host)
    }

    fn context<'c>(
        &'c self,
        host: &'c Value,
        args: &'c [String],
        extra: Value,
    ) -> RenderContext<'c> {
        RenderContext {
            model: self.model,
            host,
            args,
            counters: self.counters,
            extra,
        }
    }

    fn host_or_fail(&self, name: &str) -> Result<Value, RenderError> {
        self.host(name)
            .ok_or_else(|| fail("host", anyhow::anyhow!("no host named {name:?}")))
    }

    /// Every file the host has now. File templates must not read `counters`.
    pub fn files(&self, host: &str) -> Result<Vec<RenderedFile>, RenderError> {
        let host_value = self.host_or_fail(host)?;
        let ctx = self.context(&host_value, &[], Value::Null);
        let mut files = Vec::new();
        for rule in &self.rules.files {
            if rule
                .hosts
                .as_ref()
                .is_some_and(|hosts| !hosts.iter().any(|h| h == host))
            {
                continue;
            }
            if let Some(when) = &rule.when {
                let on = self
                    .renderer
                    .eval_when(when, &ctx)
                    .map_err(|e| fail(&format!("{}:when", rule.id), e))?;
                if !on {
                    continue;
                }
            }
            let path = self
                .renderer
                .render_str(&rule.path, &ctx)
                .map_err(|e| fail(&format!("{}:path", rule.id), e))?;
            let text = self
                .renderer
                .render(&rule.template, &ctx)
                .map_err(|e| fail(&rule.template, e))?;
            let content = match rule.encoding {
                FileEncoding::Text => text.into_bytes(),
                FileEncoding::Hex => hex::decode(text.trim()).map_err(|e| {
                    fail(
                        &rule.template,
                        anyhow::anyhow!("rule {}: the text is not hex: {e}", rule.id),
                    )
                })?,
            };
            files.push(RenderedFile {
                path,
                content_b64: STANDARD.encode(content),
                mode: rule.mode,
            });
        }
        Ok(files)
    }

    /// The stdout of a command rule. A rule with an inline `stdout` needs no template.
    pub fn command(
        &self,
        rule: &CommandRule,
        host: &str,
        argv: &[String],
        user: Option<&str>,
        stdin: Option<&str>,
    ) -> Result<String, RenderError> {
        match (&rule.template, &rule.stdout) {
            (Some(template), _) => {
                let host_value = self.host_or_fail(host)?;
                let args = argv.get(1..).unwrap_or_default();
                let ctx = self.context(
                    &host_value,
                    args,
                    serde_json::json!({"user": user, "stdin": stdin}),
                );
                self.renderer
                    .render(template, &ctx)
                    .map_err(|e| fail(template, e))
            }
            (None, Some(stdout)) => Ok(stdout.clone()),
            (None, None) => Ok(String::new()),
        }
    }

    /// The response element of a SOAP rule, before the envelope.
    pub fn soap(
        &self,
        rule: &SoapRule,
        host: &str,
        instance: &str,
        operation: &str,
    ) -> Result<String, RenderError> {
        let host_value = self.host_or_fail(host)?;
        let ctx = self.context(
            &host_value,
            &[],
            serde_json::json!({"instance": instance, "operation": operation}),
        );
        self.renderer
            .render(&rule.template, &ctx)
            .map_err(|e| fail(&rule.template, e))
    }

    /// The exit code of a command rule: its `exit_code_expr` evaluated with the template
    /// context, or else its fixed `exit_code`. A result that is not an integer is an error
    /// named `<rule id>:exit_code_expr`.
    pub fn exit_code(
        &self,
        rule: &CommandRule,
        host: &str,
        argv: &[String],
        user: Option<&str>,
        stdin: Option<&str>,
    ) -> Result<i32, RenderError> {
        let Some(expr) = &rule.exit_code_expr else {
            return Ok(rule.exit_code);
        };
        let name = format!("{}:exit_code_expr", rule.id);
        let host_value = self.host_or_fail(host)?;
        let args = argv.get(1..).unwrap_or_default();
        let ctx = self.context(
            &host_value,
            args,
            serde_json::json!({"user": user, "stdin": stdin}),
        );
        let text = self
            .renderer
            .render_str(&format!("{{{{ {expr} }}}}"), &ctx)
            .map_err(|e| fail(&name, e))?;
        text.trim().parse().map_err(|_| {
            fail(
                &name,
                anyhow::anyhow!("rule {}: {expr:?} gave {text:?}, not an integer", rule.id),
            )
        })
    }
}
