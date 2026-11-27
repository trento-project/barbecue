// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Named actions and the shared action library.
//!
//! An action in a scenario's `actions.yaml` is a list of patches, or a use of a library
//! action: `failover: { use: hana-failover, with: { primary: node02 } }`.
//!
//! Library actions live in `actions/library/*.yaml` under the templates folder, one or more
//! per file: `hana-failover: [<patch>, ...]`. Every string of a library patch is a
//! minijinja template with `params` (the `with` map) and `model`. A string that is one
//! expression, such as `"{{ params.token }}"`, keeps the type of its value, so a number
//! stays a number and a map stays a map. Quote the templates in YAML.
//!
//! The scenario expands its library actions once, when it loads, against the model as
//! loaded (identities filled in).

use crate::model::Patch;
use crate::render;
use crate::scenario::{read_yaml, yaml_files};
use anyhow::{Context, Result, bail};
use minijinja::value::{Serde, Value as JinjaValue};
use minijinja::{Environment, context};
use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer};
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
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
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UseAction {
    #[serde(rename = "use")]
    pub action: String,
    #[serde(default)]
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

impl ActionDef {
    /// The patches of the action. A use is expanded from the library.
    pub fn resolve(self, library: &ActionLibrary, model: &Value) -> Result<Vec<Patch>> {
        match self {
            ActionDef::Patches(patches) => Ok(patches),
            ActionDef::Use(use_action) => {
                library.expand(&use_action.action, &use_action.with, model)
            }
        }
    }
}

struct LibraryAction {
    file: PathBuf,
    /// The patches before rendering.
    patches: Vec<Value>,
}

/// The parameterized actions of `actions/library/*.yaml`.
#[derive(Default)]
pub struct ActionLibrary {
    actions: BTreeMap<String, LibraryAction>,
}

impl ActionLibrary {
    /// Reads `actions/library/*.yaml` under `templates_dir` in file name order. Dotfiles are
    /// skipped. A missing folder is an empty library. A name in two files is an error.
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
                let file = file.clone();
                library
                    .actions
                    .insert(name, LibraryAction { file, patches });
            }
        }
        Ok(library)
    }

    /// Renders the library action `name` with `params` and `model` into patches. An unknown
    /// action, or a `params.<name>` that `params` lacks, is an error.
    pub fn expand(
        &self,
        name: &str,
        params: &BTreeMap<String, Value>,
        model: &Value,
    ) -> Result<Vec<Patch>> {
        let action = self
            .actions
            .get(name)
            .with_context(|| format!("unknown library action {name:?}"))?;
        let where_ = || format!("library action {name:?} ({})", action.file.display());

        let mut missing = BTreeSet::new();
        for patch in &action.patches {
            missing_params(patch, params, &mut missing).with_context(where_)?;
        }
        if !missing.is_empty() {
            let list: Vec<&str> = missing.iter().map(String::as_str).collect();
            let noun = if list.len() == 1 {
                "parameter"
            } else {
                "parameters"
            };
            bail!(
                "library action {name:?} needs the {noun} {}",
                list.join(", ")
            );
        }

        let env = render::environment()?;
        let ctx = context! {
            model => JinjaValue::from(Serde(model)),
            params => JinjaValue::from(Serde(params)),
        };
        let mut patches = Vec::new();
        for (i, raw) in action.patches.iter().enumerate() {
            let rendered = render_tree(&env, raw, &ctx)
                .with_context(|| format!("{}, patch {}", where_(), i + 1))?;
            let patch = serde_json::from_value(rendered)
                .with_context(|| format!("{}, patch {}", where_(), i + 1))?;
            patches.push(patch);
        }
        Ok(patches)
    }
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

/// Adds the `params.<name>` lookups of the templates in `tree` that `params` lacks.
fn missing_params(
    tree: &Value,
    params: &BTreeMap<String, Value>,
    missing: &mut BTreeSet<String>,
) -> Result<()> {
    let mut sources = Vec::new();
    strings(tree, &mut sources);
    for source in sources {
        // Parsing only: filters and functions are looked up when the template runs.
        let env = Environment::new();
        let variables = match whole_expression(source) {
            Some(expr) => env
                .compile_expression(expr)
                .with_context(|| format!("compiling {source:?}"))?
                .undeclared_variables(true),
            None => env
                .template_from_str(source)
                .with_context(|| format!("compiling {source:?}"))?
                .undeclared_variables(true),
        };
        for variable in variables {
            if let Some(param) = variable
                .strip_prefix("params.")
                .and_then(|rest| rest.split('.').next())
                && !params.contains_key(param)
            {
                missing.insert(param.to_string());
            }
        }
    }
    Ok(())
}

fn render_tree(env: &Environment<'static>, tree: &Value, ctx: &JinjaValue) -> Result<Value> {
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
