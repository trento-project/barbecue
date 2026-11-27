// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Template rendering with minijinja. Scenario templates override library templates by name.

use anyhow::{Context, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use md5::{Digest, Md5};
use minijinja::syntax::SyntaxConfig;
use minijinja::value::{Serde, Value};
use minijinja::{Environment, UndefinedBehavior, context};
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub struct Renderer {
    env: Environment<'static>,
}

pub struct RenderContext<'a> {
    pub model: &'a Json,
    pub host: &'a Json,
    pub args: &'a [String],
    pub counters: &'a BTreeMap<String, u64>,
    pub extra: Json,
}

impl Renderer {
    /// Loads every `.j2` file under `templates_dir`, then under
    /// `scenario_dir/templates` (a missing folder is fine there). Template names are the
    /// relative paths with `/`. Dotfiles, dot-folders and other extensions are ignored.
    pub fn new(templates_dir: &Path, scenario_dir: &Path) -> Result<Renderer> {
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

fn template_context(ctx: &RenderContext) -> Value {
    context! {
        model => ser(ctx.model),
        host => ser(ctx.host),
        args => ser(ctx.args),
        counters => ser(ctx.counters),
        extra => ser(&ctx.extra),
    }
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
