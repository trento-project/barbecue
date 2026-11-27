// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Named actions and the shared action library.
//!
//! An action in a scenario's `actions.yaml` is a list of patches, or a use of a library
//! action: `failover: { use: hana-failover, with: { from: node01, to: node02 } }`. The `with`
//! values of a named action are plain values.
//!
//! Library actions live in `actions/library/*.yaml` under the templates folder, one or more
//! per file: `hana-failover: [<patch>, ...]`. Every string of a library patch, map keys
//! included, is a minijinja template with `params` (the `with` map) and `model`. A string
//! that is one expression, such as `"{{ params.token }}"`, keeps the type of its value, so a
//! number stays a number and a map stays a map. Quote the templates in YAML.
//!
//! The parameters of a library action are the `params.<name>` that its templates read. Each
//! one is required, and a `with` key that is not one of them is an error.
//!
//! A library action is expanded when it runs, against the model of that moment: a named
//! action when it is applied, a rule effect (see [`crate::model::Effect`]) when its rule
//! answers a call. Loading checks everything that can be checked without the model: the
//! shape of every patch of every library action, the syntax of every template, and that
//! each use names a library action and gives exactly its parameters.

use crate::model::Patch;
use crate::render;
use crate::scenario::{read_yaml, yaml_files};
use anyhow::{Context, Result, bail};
use minijinja::value::{Serde, Value as JinjaValue};
use minijinja::{Environment, context};
use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer};
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

/// One entry of `actions.yaml`.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionDef {
    Patches(Vec<Patch>),
    Use(UseAction),
}

/// `{ use: <library action>, with: { <param>: <value> } }`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UseAction {
    #[serde(rename = "use")]
    pub action: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub with: BTreeMap<String, Value>,
}

/// A list is patches and a map is a use, so a bad patch keeps its own error message.
impl<'de> Deserialize<'de> for ActionDef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ActionVisitor;

        impl<'de> Visitor<'de> for ActionVisitor {
            type Value = ActionDef;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a list of patches, or a map with `use` and `with`")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<ActionDef, A::Error> {
                Vec::deserialize(SeqAccessDeserializer::new(seq)).map(ActionDef::Patches)
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<ActionDef, A::Error> {
                UseAction::deserialize(MapAccessDeserializer::new(map)).map(ActionDef::Use)
            }
        }

        deserializer.deserialize_any(ActionVisitor)
    }
}

#[derive(Debug, Clone)]
struct LibraryAction {
    file: PathBuf,
    /// The patches before rendering.
    patches: Vec<Value>,
    /// The `params.<name>` that the templates read.
    params: BTreeSet<String>,
}

/// The parameterized actions of `actions/library/*.yaml`.
#[derive(Debug, Clone, Default)]
pub struct ActionLibrary {
    actions: BTreeMap<String, LibraryAction>,
}

impl ActionLibrary {
    /// Reads `actions/library/*.yaml` under `templates_dir` in file name order. Dotfiles are
    /// skipped. A missing folder is an empty library. A name in two files, a patch of the
    /// wrong shape and a template that does not compile are errors.
    pub fn load(templates_dir: &Path) -> Result<ActionLibrary> {
        let mut library = ActionLibrary::default();
        for file in yaml_files(&templates_dir.join("actions/library"))? {
            let actions: BTreeMap<String, Vec<Value>> = read_yaml(&file)?.unwrap_or_default();
            for (name, patches) in actions {
                if let Some(first) = library.actions.get(&name) {
                    bail!(
                        "library action {name:?} is in both {} and {}",
                        first.file.display(),
                        file.display()
                    );
                }
                let mut params = BTreeSet::new();
                for (i, patch) in patches.iter().enumerate() {
                    check_shape(patch)
                        .and_then(|()| params_of(patch, &mut params))
                        .with_context(|| {
                            format!(
                                "library action {name:?} ({}), patch {}",
                                file.display(),
                                i + 1
                            )
                        })?;
                }
                let file = file.clone();
                library.actions.insert(
                    name,
                    LibraryAction {
                        file,
                        patches,
                        params,
                    },
                );
            }
        }
        Ok(library)
    }

    /// Checks a use: the library action exists, and `with` gives exactly its parameters.
    pub fn check_use(&self, use_action: &UseAction) -> Result<()> {
        let name = &use_action.action;
        let action = self
            .actions
            .get(name)
            .with_context(|| format!("unknown library action {name:?}"))?;
        let missing: Vec<&str> = action
            .params
            .iter()
            .filter(|p| !use_action.with.contains_key(*p))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            bail!(
                "library action {name:?} needs the {} {}",
                plural(missing.len(), "parameter"),
                missing.join(", ")
            );
        }
        let unknown: Vec<String> = use_action
            .with
            .keys()
            .filter(|k| !action.params.contains(*k))
            .map(|k| format!("{k:?}"))
            .collect();
        if !unknown.is_empty() {
            bail!(
                "library action {name:?} has no {} {}",
                plural(unknown.len(), "parameter"),
                unknown.join(", ")
            );
        }
        Ok(())
    }

    /// Renders the library action `name` with `params` and `model` into patches. The checks
    /// of [`ActionLibrary::check_use`] apply.
    pub fn expand(
        &self,
        name: &str,
        params: &BTreeMap<String, Value>,
        model: &Value,
    ) -> Result<Vec<Patch>> {
        self.check_use(&UseAction {
            action: name.to_string(),
            with: params.clone(),
        })?;
        let action = &self.actions[name];
        let where_ = |i: usize| {
            format!(
                "library action {name:?} ({}), patch {}",
                action.file.display(),
                i + 1
            )
        };
        let env = render::environment()?;
        let ctx = context! {
            model => JinjaValue::from(Serde(model)),
            params => JinjaValue::from(Serde(params)),
        };
        let mut patches = Vec::new();
        for (i, raw) in action.patches.iter().enumerate() {
            let rendered = render_tree(&env, raw, &ctx).with_context(|| where_(i))?;
            let patch = serde_json::from_value(rendered).with_context(|| where_(i))?;
            patches.push(patch);
        }
        Ok(patches)
    }
}

fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        word.to_string()
    } else {
        format!("{word}s")
    }
}

/// The operations of a patch and the fields of each.
const OPERATIONS: [(&str, &[&str]); 6] = [
    ("set", &["path", "value"]),
    ("unset", &["path"]),
    ("remove", &["path"]),
    ("increment", &["path", "by"]),
    ("append", &["path", "value"]),
    ("merge", &["path", "value"]),
];

/// The shape of a patch before rendering: one known operation with its fields. A template
/// string can stand for any value, `by` included.
fn check_shape(raw: &Value) -> Result<()> {
    let names = || {
        let names: Vec<&str> = OPERATIONS.iter().map(|(op, _)| *op).collect();
        names.join(", ")
    };
    let map = raw
        .as_object()
        .with_context(|| format!("a patch is a map with one of {}", names()))?;
    let keys: Vec<&String> = map.keys().collect();
    let [op] = keys.as_slice() else {
        bail!(
            "a patch needs exactly one of {}, got {}",
            names(),
            keys.len()
        );
    };
    let Some((_, fields)) = OPERATIONS.iter().find(|(name, _)| name == op) else {
        bail!("unknown patch operation {op:?}: use one of {}", names());
    };
    let body = map[op.as_str()]
        .as_object()
        .with_context(|| format!("{op} needs a map with {}", fields.join(" and ")))?;
    for field in *fields {
        if !body.contains_key(*field) {
            bail!("{op} needs `{field}`");
        }
    }
    if let Some(extra) = body.keys().find(|k| !fields.contains(&k.as_str())) {
        bail!("{op} has no field {extra:?}");
    }
    if !body["path"].is_string() {
        bail!("{op}: `path` is text");
    }
    if *op == "increment" && !(body["by"].is_i64() || body["by"].is_string()) {
        bail!("increment: `by` is an integer or a template");
    }
    Ok(())
}

/// `"{{ expr }}"` with nothing around it.
fn whole_expression(source: &str) -> Option<&str> {
    let inner = source.strip_prefix("{{")?.strip_suffix("}}")?;
    let inner = inner.strip_prefix('-').unwrap_or(inner);
    let inner = inner.strip_suffix('-').unwrap_or(inner).trim();
    let single = !inner.is_empty() && !inner.contains("{{") && !inner.contains("}}");
    single.then_some(inner)
}

/// Every string of the tree, map keys included.
fn strings<'v>(tree: &'v Value, out: &mut Vec<&'v str>) {
    match tree {
        Value::String(s) => out.push(s),
        Value::Array(items) => items.iter().for_each(|item| strings(item, out)),
        Value::Object(map) => {
            for (key, value) in map {
                out.push(key);
                strings(value, out);
            }
        }
        _ => {}
    }
}

/// Compiles every template of `tree`, and adds the `params.<name>` that they read.
fn params_of(tree: &Value, params: &mut BTreeSet<String>) -> Result<()> {
    for variable in variables_of(tree)? {
        if let Some(param) = variable
            .strip_prefix("params.")
            .and_then(|rest| rest.split('.').next())
        {
            params.insert(param.to_string());
        }
    }
    Ok(())
}

/// Compiles every template of `tree`: the check that loading runs on `with` templates.
pub(crate) fn check_templates(tree: &Value) -> Result<()> {
    variables_of(tree).map(|_| ())
}

/// The variables that the templates of `tree` read, after compiling each one.
fn variables_of(tree: &Value) -> Result<BTreeSet<String>> {
    let mut sources = Vec::new();
    strings(tree, &mut sources);
    let mut variables = BTreeSet::new();
    for source in sources {
        // Parsing only: filters and functions are looked up when the template runs.
        let env = Environment::new();
        let found = match whole_expression(source) {
            Some(expr) => env
                .compile_expression(expr)
                .with_context(|| format!("compiling {source:?}"))?
                .undeclared_variables(true),
            None => env
                .template_from_str(source)
                .with_context(|| format!("compiling {source:?}"))?
                .undeclared_variables(true),
        };
        variables.extend(found);
    }
    Ok(variables)
}

/// Renders every string of `tree` as a template (see the module docs).
pub(crate) fn render_tree(
    env: &Environment<'static>,
    tree: &Value,
    ctx: &JinjaValue,
) -> Result<Value> {
    Ok(match tree {
        Value::String(source) => render_string(env, source, ctx)?,
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| render_tree(env, item, ctx))
                .collect::<Result<_>>()?,
        ),
        Value::Object(map) => {
            let mut rendered = serde_json::Map::new();
            for (key, value) in map {
                let key = env
                    .render_str(key, ctx.clone())
                    .with_context(|| format!("rendering {key:?}"))?;
                rendered.insert(key, render_tree(env, value, ctx)?);
            }
            Value::Object(rendered)
        }
        other => other.clone(),
    })
}

fn render_string(env: &Environment<'static>, source: &str, ctx: &JinjaValue) -> Result<Value> {
    if let Some(expr) = whole_expression(source) {
        let value = env
            .compile_expression_owned(expr.to_string())
            .with_context(|| format!("compiling {source:?}"))?
            .eval(ctx.clone())
            .with_context(|| format!("evaluating {source:?}"))?;
        if value.is_undefined() {
            bail!("{source:?} is undefined");
        }
        return serde_json::to_value(&value).with_context(|| format!("evaluating {source:?}"));
    }
    let text = env
        .render_str(source, ctx.clone())
        .with_context(|| format!("rendering {source:?}"))?;
    Ok(Value::String(text))
}
