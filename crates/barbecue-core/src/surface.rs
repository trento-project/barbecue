// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Rendering the fake surface of one host: files, command output and SOAP elements, and the
//! effects of the rules that answer. The controller, `barbecue render` and the library tests
//! all call this, so they never disagree.

use crate::actions::{self, ActionLibrary, UseAction};
use crate::agent::agent_id_of;
use crate::api::RenderedFile;
use crate::deferred::{Deferred, Work};
use crate::model::{Change, CommandRule, Effect, FileEncoding, FileRule, Patch, Rules, SoapRule};
use crate::patch;
use crate::render::{self, ConvertedModel, RenderContext, Renderer};
use anyhow::Context as _;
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

/// The `extra` of each file of a rule with `each`: `{key, item}` per entry of a map, in key
/// order, or per item of a list, with the index as the key.
fn each_items(value: Value) -> anyhow::Result<Vec<Value>> {
    match value {
        Value::Object(map) => Ok(map
            .into_iter()
            .map(|(key, item)| serde_json::json!({"key": key, "item": item}))
            .collect()),
        Value::Array(list) => Ok(list
            .into_iter()
            .enumerate()
            .map(|(key, item)| serde_json::json!({"key": key, "item": item}))
            .collect()),
        other => anyhow::bail!("each needs a map or a list, got {other}"),
    }
}

/// Everything a template can see, except the host and the request.
#[derive(Clone, Copy)]
pub struct World<'a> {
    pub rules: &'a Rules,
    pub renderer: &'a Renderer,
    pub library: &'a ActionLibrary,
    pub model: &'a Value,
    /// `model` converted once for many renders, see [`ConvertedModel`].
    pub converted_model: Option<&'a ConvertedModel>,
    pub counters: &'a BTreeMap<String, u64>,
}

/// What effects did: the new model (`None` when nothing changed it), and the effects that
/// wait (see [`crate::deferred`]).
#[derive(Debug, Default)]
pub struct Outcome {
    pub model: Option<Value>,
    pub deferred: Vec<Deferred>,
}

/// The request that a rule answers. Its template and its effects see the same context:
/// `args` (the arguments after the command) and `extra` (`user` and `stdin`, or `instance`,
/// `operation` and `request`, the fields of the SOAP operation).
pub enum Call<'a> {
    Exec {
        argv: &'a [String],
        user: Option<&'a str>,
        stdin: Option<&'a str>,
    },
    Soap {
        instance: &'a str,
        operation: &'a str,
        request: &'a Value,
    },
}

impl Call<'_> {
    fn args(&self) -> &[String] {
        match self {
            Call::Exec { argv, .. } => argv.get(1..).unwrap_or_default(),
            Call::Soap { .. } => &[],
        }
    }

    fn extra(&self) -> Value {
        match self {
            Call::Exec { user, stdin, .. } => serde_json::json!({"user": user, "stdin": stdin}),
            Call::Soap {
                instance,
                operation,
                request,
            } => {
                serde_json::json!({"instance": instance, "operation": operation, "request": request})
            }
        }
    }
}

impl<'a> World<'a> {
    /// The model's host object plus its `agent_id`, as templates see it.
    pub fn host(&self, name: &str) -> Option<Value> {
        let mut host = self
            .model
            .get("hosts")?
            .as_array()?
            .iter()
            .find(|h| h.get("name").and_then(Value::as_str) == Some(name))?
            .clone();
        host["agent_id"] = Value::from(agent_id_of(&host));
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
            converted_model: self.converted_model,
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
            let items = match &rule.each {
                None => vec![Value::Null],
                Some(each) => {
                    let name = format!("{}:each", rule.id);
                    let value = self.renderer.eval(each, &ctx).map_err(|e| fail(&name, e))?;
                    each_items(value).map_err(|e| fail(&name, e))?
                }
            };
            for extra in items {
                let ctx = self.context(&host_value, &[], extra);
                files.push(self.file(rule, &ctx)?);
            }
        }
        Ok(files)
    }

    /// One file of a file rule, in the context of the host and the item.
    fn file(&self, rule: &FileRule, ctx: &RenderContext) -> Result<RenderedFile, RenderError> {
        let path = self
            .renderer
            .render_str(&rule.path, ctx)
            .map_err(|e| fail(&format!("{}:path", rule.id), e))?;
        let text = self
            .renderer
            .render(&rule.template, ctx)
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
        let account = |field: &str, source: &Option<String>| match source {
            None => Ok(None),
            Some(source) => self
                .renderer
                .render_str(source, ctx)
                .map(|text| Some(text.trim().to_string()).filter(|t| !t.is_empty()))
                .map_err(|e| fail(&format!("{}:{field}", rule.id), e)),
        };
        Ok(RenderedFile {
            path,
            content_b64: STANDARD.encode(content),
            mode: self.mode(rule, ctx)?,
            owner: account("owner", &rule.owner)?,
            group: account("group", &rule.group)?,
        })
    }

    /// The mode of a file: its `mode_expr`, or else `mode`. The expression must give an octal
    /// text with a leading `0` or `0o`, like `"0640"` or `"0o640"`. A number is an error: YAML
    /// reads `640` as decimal and `0o640` as 416, so a number cannot say which mode it means.
    fn mode(&self, rule: &FileRule, ctx: &RenderContext) -> Result<u32, RenderError> {
        let Some(expr) = &rule.mode_expr else {
            return Ok(rule.mode);
        };
        let name = format!("{}:mode_expr", rule.id);
        let value = self.renderer.eval(expr, ctx).map_err(|e| fail(&name, e))?;
        let octal = |text: &str| {
            let digits = text.strip_prefix("0o").or_else(|| text.strip_prefix('0'))?;
            let valid = !digits.is_empty() && digits.bytes().all(|b| (b'0'..=b'7').contains(&b));
            valid.then(|| u32::from_str_radix(digits, 8).ok())?
        };
        value
            .as_str()
            .and_then(octal)
            .filter(|m| *m <= 0o7777)
            .ok_or_else(|| {
                fail(
                    &name,
                    anyhow::anyhow!(
                        "rule {}: {expr:?} gave {value}, not a mode: write it as an octal text like \"0640\"",
                        rule.id
                    ),
                )
            })
    }

    /// Whether a rule's `when` holds for `call` on `host`. No `when` holds.
    fn when_holds(
        &self,
        id: &str,
        when: Option<&str>,
        host_value: &Value,
        call: &Call,
    ) -> Result<bool, RenderError> {
        let Some(when) = when else {
            return Ok(true);
        };
        let ctx = self.context(host_value, call.args(), call.extra());
        self.renderer
            .eval_when(when, &ctx)
            .map_err(|e| fail(&format!("{id}:when"), e))
    }

    /// The rule that answers a command on `host`: the first rule in file order whose
    /// command, args, user and hosts match and whose `when` holds. `None` means no rule.
    pub fn find_command(
        &self,
        host: &str,
        argv: &[String],
        user: Option<&str>,
        stdin: Option<&str>,
    ) -> Result<Option<&'a CommandRule>, RenderError> {
        let host_value = self.host_or_fail(host)?;
        let call = Call::Exec { argv, user, stdin };
        let rules: &'a Rules = self.rules;
        for rule in rules.command_candidates(host, argv, user) {
            if self.when_holds(&rule.id, rule.when.as_deref(), &host_value, &call)? {
                return Ok(Some(rule));
            }
        }
        Ok(None)
    }

    /// The rule that answers a SOAP operation on an instance of `host`: the first rule for
    /// the operation whose `when` holds. `None` means the SOAP fault. The request has no
    /// fields: see [`World::find_soap_request`].
    pub fn find_soap(
        &self,
        host: &str,
        instance: &str,
        operation: &str,
    ) -> Result<Option<&'a SoapRule>, RenderError> {
        self.find_soap_request(host, instance, operation, &no_fields())
    }

    /// Like [`World::find_soap`], with the fields of the request as `extra.request`.
    pub fn find_soap_request(
        &self,
        host: &str,
        instance: &str,
        operation: &str,
        request: &Value,
    ) -> Result<Option<&'a SoapRule>, RenderError> {
        let host_value = self.host_or_fail(host)?;
        let call = Call::Soap {
            instance,
            operation,
            request,
        };
        let rules: &'a Rules = self.rules;
        for rule in rules.soap.iter().filter(|r| r.operation == operation) {
            if self.when_holds(&rule.id, rule.when.as_deref(), &host_value, &call)? {
                return Ok(Some(rule));
            }
        }
        Ok(None)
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
                let call = Call::Exec { argv, user, stdin };
                let ctx = self.context(&host_value, call.args(), call.extra());
                self.renderer
                    .render(template, &ctx)
                    .map_err(|e| fail(template, e))
            }
            (None, Some(stdout)) => Ok(stdout.clone()),
            (None, None) => Ok(String::new()),
        }
    }

    /// The response element of a SOAP rule, before the envelope. The request has no fields:
    /// see [`World::soap_request`].
    pub fn soap(
        &self,
        rule: &SoapRule,
        host: &str,
        instance: &str,
        operation: &str,
    ) -> Result<String, RenderError> {
        self.soap_request(rule, host, instance, operation, &no_fields())
    }

    /// Like [`World::soap`], with the fields of the request as `extra.request`.
    pub fn soap_request(
        &self,
        rule: &SoapRule,
        host: &str,
        instance: &str,
        operation: &str,
        request: &Value,
    ) -> Result<String, RenderError> {
        let host_value = self.host_or_fail(host)?;
        let call = Call::Soap {
            instance,
            operation,
            request,
        };
        let ctx = self.context(&host_value, call.args(), call.extra());
        self.renderer
            .render(&rule.template, &ctx)
            .map_err(|e| fail(&rule.template, e))
    }

    /// The fault string of a rule that answers with a SOAP fault, rendered in the context of
    /// the call, or `None` for a rule with a response template.
    pub fn soap_fault(
        &self,
        rule: &SoapRule,
        host: &str,
        instance: &str,
        operation: &str,
    ) -> Result<Option<String>, RenderError> {
        let Some(fault) = &rule.fault else {
            return Ok(None);
        };
        let host_value = self.host_or_fail(host)?;
        let request = no_fields();
        let call = Call::Soap {
            instance,
            operation,
            request: &request,
        };
        let ctx = self.context(&host_value, call.args(), call.extra());
        let name = format!("{}:fault", rule.id);
        self.renderer
            .render_str(fault, &ctx)
            .map(Some)
            .map_err(|e| fail(&name, e))
    }

    /// The model after the effects of a rule that answered `call` on `host`, or `None` when
    /// the rule has no effects. The effects apply in order, each on the result of the one
    /// before. A use of the library renders its `with` templates in the context of the call,
    /// then expands against the model of that moment. Any failure leaves no change. A
    /// deferred effect is an error here: the controller runs those (see
    /// [`World::run_effects`]).
    pub fn apply_effects(
        &self,
        host: &str,
        call: &Call,
        effects: &[Effect],
    ) -> anyhow::Result<Option<Value>> {
        let outcome = self.run_effects(host, "a rule", call, effects)?;
        if let Some(first) = outcome.deferred.first() {
            anyhow::bail!(
                "the effects hold {} deferred change(s), first by {}: use World::run_effects",
                outcome.deferred.len(),
                first.source
            );
        }
        Ok(outcome.model)
    }

    /// Like [`World::apply_effects`], and keeps the deferred effects (`after`) apart, with
    /// `source` and the host, for [`crate::deferred::Pending`]. A deferred `use` renders its
    /// `with` now; a library patch with `after` waits unrendered.
    pub fn run_effects(
        &self,
        host: &str,
        source: &str,
        call: &Call,
        effects: &[Effect],
    ) -> anyhow::Result<Outcome> {
        if effects.is_empty() {
            return Ok(Outcome::default());
        }
        let host_value = self
            .host(host)
            .with_context(|| format!("no host named {host:?}"))?;
        let env = render::environment()?;
        let extra = call.extra();
        let mut model = self.model.clone();
        let mut deferred = Vec::new();
        // Only effects that apply now change the model: deferred ones alone do not.
        let mut changed = false;
        for (i, effect) in effects.iter().enumerate() {
            changed |= effect.after.is_none();
            let where_ = || format!("effect {}", i + 1);
            let render_with = |use_action: &UseAction, model: &Value| -> anyhow::Result<_> {
                let ctx = render::template_context(&RenderContext {
                    model,
                    converted_model: None,
                    host: &host_value,
                    args: call.args(),
                    counters: self.counters,
                    extra: extra.clone(),
                });
                let with = Value::from_iter(use_action.with.clone());
                let params = actions::render_tree(&env, &with, &ctx)
                    .with_context(|| format!("effect {}: rendering `with`", i + 1))?;
                Ok::<BTreeMap<String, Value>, anyhow::Error>(serde_json::from_value(params)?)
            };
            let later = |work: Work, after, source: String| Deferred {
                source,
                host: Some(host.to_string()),
                after,
                work,
            };
            match (&effect.change, &effect.after) {
                (Change::Patch(patch), Some(after)) => deferred.push(later(
                    Work::Patches(vec![patch.clone()]),
                    after.clone(),
                    source.to_string(),
                )),
                (Change::Use(use_action), Some(after)) => {
                    let with = render_with(use_action, &model)?;
                    deferred.push(later(
                        Work::Use(UseAction {
                            action: use_action.action.clone(),
                            with,
                        }),
                        after.clone(),
                        source.to_string(),
                    ));
                }
                (Change::Patch(patch), None) => {
                    patch::apply(&mut model, patch).with_context(where_)?;
                }
                (Change::Use(use_action), None) => {
                    let params = render_with(use_action, &model)?;
                    let staged = self
                        .library
                        .expand_staged(&use_action.action, &params, &model)
                        .with_context(where_)?;
                    apply_all(&mut model, &staged.now).with_context(where_)?;
                    let source = format!("{source}: library action {}", use_action.action);
                    for (after, work) in staged.later {
                        deferred.push(later(work, after, source.clone()));
                    }
                }
            }
        }
        Ok(Outcome {
            model: changed.then_some(model),
            deferred,
        })
    }

    /// Applies the work of a deferred effect to the model. A library action may defer more
    /// patches: they come back in the outcome, with `host`.
    pub fn apply_work(
        &self,
        host: Option<&str>,
        source: &str,
        work: &Work,
    ) -> anyhow::Result<Outcome> {
        let mut model = self.model.clone();
        let mut deferred = Vec::new();
        match work {
            Work::Patches(patches) => apply_all(&mut model, patches)?,
            Work::Use(use_action) => {
                let staged =
                    self.library
                        .expand_staged(&use_action.action, &use_action.with, &model)?;
                apply_all(&mut model, &staged.now)?;
                for (after, work) in staged.later {
                    deferred.push(Deferred {
                        source: source.to_string(),
                        host: host.map(str::to_string),
                        after,
                        work,
                    });
                }
            }
            Work::LibraryPatch {
                action,
                index,
                with,
            } => {
                let patch = self.library.expand_patch(action, *index, with, &model)?;
                patch::apply(&mut model, &patch)?;
            }
        }
        Ok(Outcome {
            model: Some(model),
            deferred,
        })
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
        let call = Call::Exec { argv, user, stdin };
        let ctx = self.context(&host_value, call.args(), call.extra());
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

/// The fields of a SOAP request that has none.
fn no_fields() -> Value {
    Value::Object(serde_json::Map::new())
}

fn apply_all(model: &mut Value, patches: &[Patch]) -> anyhow::Result<()> {
    for patch in patches {
        patch::apply(model, patch)?;
    }
    Ok(())
}
