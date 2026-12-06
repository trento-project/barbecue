// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Template rendering with minijinja. Scenario templates override library templates by name.

use crate::{crypt, patch, xml};
use anyhow::{Context, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use md5::{Digest, Md5};
use minijinja::syntax::SyntaxConfig;
use minijinja::value::{Serde, Value};
use minijinja::{Environment, ErrorKind, UndefinedBehavior, context};
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub struct Renderer {
    env: Environment<'static>,
}

pub struct RenderContext<'a> {
    pub model: &'a Json,
    /// `model` as a template value, converted before (see [`ConvertedModel`]). Without it,
    /// each render converts the model.
    pub converted_model: Option<&'a ConvertedModel>,
    pub host: &'a Json,
    pub args: &'a [String],
    pub counters: &'a BTreeMap<String, u64>,
    pub extra: Json,
}

/// The model as a template value. Each render needs the whole model, and converting a large
/// model takes long. So convert it once and give it to many renders. A render uses it only
/// for the model that it came from: for another model, the render converts that model.
/// Make a new one when the model changes.
#[derive(Clone)]
pub struct ConvertedModel {
    /// The address of the model that it came from.
    source: usize,
    value: Value,
}

impl ConvertedModel {
    pub fn new(model: &Json) -> ConvertedModel {
        ConvertedModel {
            source: address(model),
            value: ser(model),
        }
    }

    /// The template value, when `model` is the model that it came from.
    fn of(&self, model: &Json) -> Option<Value> {
        (self.source == address(model)).then(|| self.value.clone())
    }
}

fn address(model: &Json) -> usize {
    std::ptr::from_ref(model).addr()
}

impl Renderer {
    /// Loads every `.j2` file under `templates_dir`, then under
    /// `scenario_dir/templates` (a missing folder is fine there). Template names are the
    /// relative paths with `/`. Dotfiles, dot-folders and other extensions are ignored.
    pub fn new(templates_dir: &Path, scenario_dir: &Path) -> Result<Renderer> {
        let mut env = environment()?;
        load_dir(&mut env, templates_dir, templates_dir)?;
        let scenario_templates = scenario_dir.join("templates");
        if scenario_templates.is_dir() {
            load_dir(&mut env, &scenario_templates, &scenario_templates)?;
        }
        Ok(Renderer { env })
    }

    pub fn render(&self, template: &str, ctx: &RenderContext) -> Result<String> {
        let tmpl = self
            .env
            .get_template(template)
            .with_context(|| format!("template {template}"))?;
        tmpl.render(template_context(ctx))
            .with_context(|| format!("rendering template {template}"))
    }

    /// Renders an inline template string, for example a `FileRule.path`.
    pub fn render_str(&self, source: &str, ctx: &RenderContext) -> Result<String> {
        self.env
            .render_str(source, template_context(ctx))
            .with_context(|| format!("rendering {source:?}"))
    }

    /// Evaluates a minijinja expression, for example a `FileRule.each`, to a value.
    pub fn eval(&self, expr: &str, ctx: &RenderContext) -> Result<Json> {
        let value = self
            .env
            .compile_expression(expr)
            .with_context(|| format!("compiling expression {expr:?}"))?
            .eval(template_context(ctx))
            .with_context(|| format!("evaluating expression {expr:?}"))?;
        if value.is_undefined() {
            anyhow::bail!("expression {expr:?} is undefined");
        }
        serde_json::to_value(&value).with_context(|| format!("evaluating expression {expr:?}"))
    }

    /// Evaluates a minijinja expression, for example a `FileRule.when`, to a boolean.
    pub fn eval_when(&self, expr: &str, ctx: &RenderContext) -> Result<bool> {
        let value = self
            .env
            .compile_expression(expr)
            .with_context(|| format!("compiling expression {expr:?}"))?
            .eval(template_context(ctx))
            .with_context(|| format!("evaluating expression {expr:?}"))?;
        if value.is_undefined() {
            anyhow::bail!("expression {expr:?} is undefined");
        }
        Ok(value.is_true())
    }
}

/// The environment of every template and library action: strict about undefined values,
/// friendly to text output, with the barbecue filters (`md5_hex`, `b64`, `hex`, `xml`,
/// `sha512_crypt(salt)`) and the `at(value, "path")` function.
pub(crate) fn environment() -> Result<Environment<'static>> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    // Files and command output are text: block tags leave no blank lines, and a file
    // that ends with a newline keeps it.
    env.set_syntax(
        SyntaxConfig::builder()
            .trim_blocks(true)
            .lstrip_blocks(true)
            .keep_trailing_newline(true)
            .build()?,
    );
    env.add_filter("md5_hex", |s: &str| hex::encode(Md5::digest(s.as_bytes())));
    env.add_filter("b64", |s: &str| STANDARD.encode(s.as_bytes()));
    env.add_filter("hex", |s: &str| hex::encode(s.as_bytes()));
    env.add_filter("xml", xml_filter);
    env.add_filter("sha512_crypt", |password: &str, salt: &str| {
        crypt::sha512_crypt(password, salt).map_err(template_error)
    });
    env.add_function("at", at);
    env.add_function("cib_primitives", cib_primitives);
    Ok(env)
}

/// `cib_primitives(cib, "SAPInstance")`: the primitives of that type in a CIB tree of the
/// model, in document order, wherever they sit (a group, a clone). Each is
/// `{id, type, params}`, `params` the nvpairs of its `instance_attributes`.
fn cib_primitives(cib: Value, kind: &str) -> Result<Value, minijinja::Error> {
    fn walk(tree: &Json, kind: &str, out: &mut Vec<Json>) {
        let attr = |key: &str| tree.get("attrs").and_then(|a| a.get(key)).cloned();
        if tree.get("tag").and_then(Json::as_str) == Some("primitive")
            && attr("type").as_ref().and_then(Json::as_str) == Some(kind)
        {
            let mut params = serde_json::Map::new();
            let children = tree.get("children").and_then(Json::as_array);
            for set in children
                .into_iter()
                .flatten()
                .filter(|c| c.get("tag").and_then(Json::as_str) == Some("instance_attributes"))
            {
                let pairs = set.get("children").and_then(Json::as_array);
                for pair in pairs.into_iter().flatten() {
                    let a = pair.get("attrs");
                    let name = a.and_then(|a| a.get("name")).and_then(Json::as_str);
                    let value = a.and_then(|a| a.get("value")).cloned();
                    if let (Some(name), Some(value)) = (name, value) {
                        params.insert(name.to_string(), value);
                    }
                }
            }
            out.push(serde_json::json!({
                "id": attr("id").unwrap_or(Json::Null),
                "type": kind,
                "params": params,
            }));
        }
        for child in tree
            .get("children")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            walk(child, kind, out);
        }
    }
    if cib.is_undefined() {
        return Err(minijinja::Error::new(
            ErrorKind::UndefinedError,
            "cib_primitives(): the CIB tree is undefined",
        ));
    }
    let mut out = Vec::new();
    walk(&to_json(&cib)?, kind, &mut out);
    Ok(ser(out))
}

/// `{{ tree | xml }}` writes an XML tree of the model. The result is marked safe, so a
/// `.xml.j2` template does not escape it a second time.
fn xml_filter(tree: Value) -> Result<Value, minijinja::Error> {
    let text = xml::xml_from_tree(&to_json(&tree)?).map_err(template_error)?;
    Ok(Value::from_safe_string(text))
}

/// `at(value, "path")` reads a path with the patch syntax, or answers `none` when nothing
/// matches. A `[*]` path answers the list of every match. An undefined `value` is an error,
/// so that a typo before the path does not read as "nothing there". Pass the smallest value
/// that holds the path: the value is copied on each call.
fn at(value: Value, path: &str) -> Result<Value, minijinja::Error> {
    if value.is_undefined() {
        return Err(minijinja::Error::new(
            ErrorKind::UndefinedError,
            format!("at(): the value to read {path:?} from is undefined"),
        ));
    }
    if value.is_none() {
        return Ok(Value::from(()));
    }
    match patch::select(&to_json(&value)?, path).map_err(template_error)? {
        Some(found) => Ok(ser(found)),
        None => Ok(Value::from(())),
    }
}

fn to_json(value: &Value) -> Result<Json, minijinja::Error> {
    serde_json::to_value(value)
        .map_err(|e| minijinja::Error::new(ErrorKind::InvalidOperation, e.to_string()))
}

fn template_error(error: anyhow::Error) -> minijinja::Error {
    minijinja::Error::new(ErrorKind::InvalidOperation, format!("{error:#}"))
}

/// The variables of a template: `model`, `host`, `cluster`, `args`, `counters` and
/// `extra`. `cluster` is the item of `model.clusters` whose `nodes` hold the host's name, or
/// `none`. The counters and the rest are converted for each render, so they are always the
/// current ones. Only the model can come converted (see [`ConvertedModel`]).
pub(crate) fn template_context(ctx: &RenderContext) -> Value {
    let model = ctx
        .converted_model
        .and_then(|converted| converted.of(ctx.model))
        .unwrap_or_else(|| ser(ctx.model));
    context! {
        model => model,
        host => ser(ctx.host),
        cluster => ser(host_cluster(ctx.model, ctx.host)),
        args => ser(ctx.args),
        counters => ser(ctx.counters),
        extra => ser(&ctx.extra),
    }
}

/// The variables of a baseline cluster fragment: `model` and `cluster`.
pub(crate) fn cluster_context(model: &Json, cluster: &Json) -> Value {
    context! {
        model => ser(model),
        cluster => ser(cluster),
    }
}

fn host_cluster<'m>(model: &'m Json, host: &Json) -> Option<&'m Json> {
    let name = host.get("name")?.as_str()?;
    model.get("clusters")?.as_array()?.iter().find(|cluster| {
        cluster
            .get("nodes")
            .and_then(Json::as_array)
            .is_some_and(|nodes| nodes.iter().any(|n| n.as_str() == Some(name)))
    })
}

fn ser<T: serde::Serialize>(value: T) -> Value {
    Value::from(Serde(value))
}

fn load_dir(env: &mut Environment<'static>, root: &Path, dir: &Path) -> Result<()> {
    let mut entries = fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            load_dir(env, root, &path)?;
            continue;
        }
        let relative = path.strip_prefix(root)?;
        if path.extension().is_none_or(|ext| ext != "j2") {
            continue;
        }
        let name = relative
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let source =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        env.add_template_owned(name.clone(), source)
            .with_context(|| format!("compiling template {name}"))?;
    }
    Ok(())
}
