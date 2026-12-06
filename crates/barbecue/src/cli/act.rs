// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue act <action>`: apply a named action.
//!
//! Without `--param` and `--catalog`, the controller applies the action of the scenario's
//! `actions.yaml`. With either flag, barbecue expands the action on this machine, against the
//! live model, and sends its patches: the action comes from the catalog (a file, or every
//! `*.yaml` file directly in a folder) and from the built-in library (`actions/library/` of
//! the templates of the stack). A name in two of them is refused. The scenario's
//! `actions.yaml` is not read then.
//!
//! A refusal (exit 1) changes nothing: an unknown action, a catalog error (a missing or an
//! unknown parameter, an action with deferred patches, a file that does not load) and an
//! action whose patches fail to apply (the controller applies them all or none). Any other
//! error exits 2.
//!
//! `--wait` waits for the immediate part of the action only. The hosts to wait for come from
//! the difference between the model read just before the action and the model that the action
//! returns, so a change from another command between the two can widen or narrow them. A
//! deferred effect (`after:`) may fire later or never within the bound, so it is not waited
//! for: the output says how many deferred effects are pending in the whole stack.

use super::exit::Refusal;
use super::wait::{self, Deadline, seconds};
use super::{ProjectArg, WaitArgs, print_json, progress, waited_s};
use crate::spec::model::parse_duration;
use crate::stack::{ControllerClient, StackDir, http_status};
use anyhow::{Context, Result, bail};
use barbecue_core::actions::ActionLibrary;
use barbecue_core::api::StateView;
use barbecue_core::model::Patch;
use clap::Args;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Args, Debug)]
pub struct ActArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// The action name, for example `failover`: from the scenario's `actions.yaml`, or with
    /// `--param` or `--catalog` from the catalog and the built-in library.
    pub action: String,
    /// A parameter of the action, `<name>=<value>`, once per parameter. `true` and `false`
    /// are booleans, an integer without a leading zero is a number, anything else is text
    /// (`instance=00` stays "00"). The action comes from the catalog and the built-in library.
    #[arg(long = "param", value_name = "NAME=VALUE")]
    pub params: Vec<String>,
    /// A catalog of actions in the format of the built-in library (`<name>: [<patch>, ...]`,
    /// parameters read as `{{ params.<name> }}`): a file, or a folder whose `*.yaml` files
    /// are read. A name in two files, or in the catalog and the built-in library, is refused.
    #[arg(long, value_name = "FILE_OR_FOLDER")]
    pub catalog: Option<PathBuf>,
    /// Print the result as JSON: `action`, `scenario`, `generation`, `pending` (the deferred
    /// effects pending in the whole stack) and `waited_s` (null without a wait).
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub wait: WaitArgs,
    /// The discovery period to wait for, instead of the longest period of the discovery
    /// types that the action touches.
    #[arg(long, hide = true)]
    pub discovery_period: Option<String>,
}

/// A `--param`: `<name>=<value>`, the value split at the first `=`. `true` and `false` are
/// booleans, an integer without a leading zero, a `+` or a `-0` is a number, and anything else
/// is text.
pub fn parse_param(s: &str) -> Result<(String, Value)> {
    let Some((name, text)) = s.split_once('=') else {
        bail!("--param {s}: expected <name>=<value>");
    };
    if name.is_empty() {
        bail!("--param {s}: the name is empty, expected <name>=<value>");
    }
    let value = match text {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ => match text.parse::<i64>() {
            // The number reads back as the same text: no leading zero, no `+`, no `-0`.
            Ok(number) if number.to_string() == text => Value::from(number),
            _ => Value::String(text.to_string()),
        },
    };
    Ok((name.to_string(), value))
}

/// An error that refuses the command before any change.
fn refuse(error: anyhow::Error) -> anyhow::Error {
    Refusal(format!("{error:#}")).into()
}

/// A controller answer: a 404 or a 400 refuses (the controller changed nothing).
pub(crate) fn refused(answer: Result<StateView>) -> Result<StateView> {
    match answer {
        Err(e)
            if matches!(
                http_status(&e),
                Some(StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST)
            ) =>
        {
            Err(refuse(e))
        }
        other => other,
    }
}

/// The catalog of `--catalog`: one file, or every `*.yaml` file directly in a folder, in file
/// name order and without dotfiles. A folder without one is an empty catalog.
fn load_catalog(path: &Path) -> Result<ActionLibrary> {
    if !path.is_dir() {
        return ActionLibrary::load_file(path);
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(path).with_context(|| format!("reading {}", path.display()))? {
        let entry = entry?;
        let file = entry.path();
        let visible = !entry.file_name().to_string_lossy().starts_with('.');
        if visible && file.is_file() && file.extension().is_some_and(|ext| ext == "yaml") {
            files.push(file);
        }
    }
    files.sort();
    files
        .iter()
        .try_fold(ActionLibrary::default(), |catalog, file| {
            catalog.merged(ActionLibrary::load_file(file)?)
        })
}

/// The patches of the action of `args`, from the catalog and the built-in library of the
/// stack, rendered with the parameters against `model`. A request that cannot run is a
/// refusal: nothing has changed yet.
fn expand(stack: &StackDir, args: &ActArgs, model: &Value) -> Result<Vec<Patch>> {
    let mut params = BTreeMap::new();
    for text in &args.params {
        let (name, value) = parse_param(text).map_err(refuse)?;
        if params.insert(name.clone(), value).is_some() {
            return Err(Refusal(format!("--param {name} is given twice")).into());
        }
    }
    let catalog = args
        .catalog
        .as_deref()
        .map(load_catalog)
        .transpose()
        .map_err(refuse)?;
    let info = stack.read_info()?;
    let templates = crate::templates::of_stack(None, info.templates.as_deref())?;
    let library = ActionLibrary::load(templates.path())?;
    let library = match catalog {
        Some(catalog) => catalog.merged(library).map_err(refuse)?,
        None => library,
    };
    let name = &args.action;
    if !library.contains(name) {
        let place = match &args.catalog {
            Some(path) => format!("the catalog {} or the built-in library", path.display()),
            None => "the built-in library".to_string(),
        };
        return Err(Refusal(format!(
            "no action named {name:?} in {place} (with --param or --catalog, the scenario's \
             actions.yaml is not read)"
        ))
        .into());
    }
    let staged = library
        .expand_staged(name, &params, model)
        .map_err(refuse)?;
    if !staged.later.is_empty() {
        return Err(Refusal(format!(
            "action {name:?} has deferred patches (`after`): deferred patches need the \
             scenario's actions.yaml"
        ))
        .into());
    }
    Ok(staged.now)
}

/// Waits until web shows what changed from `before` to the model of `state`, until
/// `deadline`. `what` names the change in the progress and in the message of a late end. How
/// long it waited: `None` without a wait or without a running host to wait for.
pub(crate) async fn wait_for_web(
    stack: &StackDir,
    client: &ControllerClient,
    what: &str,
    before: &Value,
    state: &StateView,
    deadline: Option<Deadline>,
    discovery_period: Option<&str>,
) -> Result<Option<Duration>> {
    let Some(deadline) = deadline else {
        return Ok(None);
    };
    let info = stack.read_info()?;
    let regions = wait::regions_of(&changes(before, &state.model), &state.model);
    let period = match discovery_period {
        Some(text) => parse_duration(text).context("--discovery-period")?,
        None => wait::entry_period(&regions),
    };
    let waited = wait::wait_until(
        &info,
        client,
        what,
        &regions,
        state.generation,
        deadline,
        period,
    )
    .await?;
    match waited.waited {
        Some(waited) => progress(format!("{what}: web shows it after {}", seconds(waited))),
        None => progress(format!(
            "{what}: touches no host with a running agent, nothing to wait for"
        )),
    }
    Ok(waited.waited)
}

/// What an action changed, as patches that name the touched areas: the values are not used,
/// only the paths. A host or cluster that appeared or went away is a change of its own item.
fn changes(before: &Value, after: &Value) -> Vec<Patch> {
    let touched = |path: String| Patch::Unset { path };
    let mut out = Vec::new();
    let empty = serde_json::Map::new();
    let (b, a) = (
        before.as_object().unwrap_or(&empty),
        after.as_object().unwrap_or(&empty),
    );
    let keys: BTreeSet<&String> = b.keys().chain(a.keys()).collect();
    for key in keys {
        let (old, new) = (b.get(key), a.get(key));
        if old == new {
            continue;
        }
        let list = |v: Option<&Value>| v.and_then(Value::as_array).cloned().unwrap_or_default();
        let named = |item: &Value| item.get("name").and_then(Value::as_str).map(str::to_string);
        if key != "hosts" && key != "clusters" {
            out.push(touched(key.clone()));
            continue;
        }
        let (old, new) = (list(old), list(new));
        let names: BTreeSet<String> = old.iter().chain(&new).filter_map(named).collect();
        for name in names {
            let find = |items: &[Value]| {
                items
                    .iter()
                    .find(|i| named(i) == Some(name.clone()))
                    .cloned()
            };
            let (o, n) = (find(&old), find(&new));
            if o == n {
                continue;
            }
            match (
                o.as_ref().and_then(Value::as_object),
                n.as_ref().and_then(Value::as_object),
            ) {
                (Some(o), Some(n)) => {
                    let fields: BTreeSet<&String> = o.keys().chain(n.keys()).collect();
                    for field in fields.into_iter().filter(|f| o.get(*f) != n.get(*f)) {
                        out.push(touched(format!("{key}[name={name}].{field}")));
                    }
                }
                _ => out.push(touched(format!("{key}[name={name}]"))),
            }
        }
    }
    out
}

/// `; 1 deferred effect pending in the stack`, empty for none.
fn pending_note(pending: usize) -> String {
    match pending {
        0 => String::new(),
        1 => "; 1 deferred effect pending in the stack".to_string(),
        n => format!("; {n} deferred effects pending in the stack"),
    }
}

pub async fn run(args: ActArgs) -> Result<()> {
    let stack = StackDir::open(&args.project.project)?;
    // The bound starts with the command, and the command ends soon after it.
    let deadline = args.wait.bound()?.map(Deadline::after);
    let client = stack.controller()?;
    let what = format!("act {}", args.action);
    let work = async {
        let before = client.state().await?.model;
        let state = if args.params.is_empty() && args.catalog.is_none() {
            refused(client.action(&args.action).await)?
        } else {
            let patches = expand(&stack, &args, &before)?;
            refused(client.patches(&patches).await)?
        };
        let waited = wait_for_web(
            &stack,
            &client,
            &what,
            &before,
            &state,
            deadline,
            args.discovery_period.as_deref(),
        )
        .await?;
        Ok((state, waited))
    };
    let (state, waited) = wait::within(&what, deadline, work).await?;
    let pending = state.pending.len();
    if args.json {
        return print_json(&json!({
            "action": args.action,
            "scenario": state.scenario,
            "generation": state.generation,
            "pending": pending,
            "waited_s": waited_s(waited),
        }));
    }
    println!(
        "Applied {} to {}: generation {}{}.",
        args.action,
        state.scenario,
        state.generation,
        pending_note(pending)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(s: &str) -> (String, Value) {
        parse_param(s).unwrap()
    }

    #[test]
    fn a_param_keeps_its_type() {
        assert_eq!(param("on=true"), ("on".into(), json!(true)));
        assert_eq!(param("on=false"), ("on".into(), json!(false)));
        assert_eq!(param("count=3"), ("count".into(), json!(3)));
        assert_eq!(param("count=0"), ("count".into(), json!(0)));
        assert_eq!(param("delta=-3"), ("delta".into(), json!(-3)));
        // A leading zero, a sign or a fraction keeps the text.
        assert_eq!(param("instance=00"), ("instance".into(), json!("00")));
        assert_eq!(param("instance=01"), ("instance".into(), json!("01")));
        assert_eq!(param("delta=+3"), ("delta".into(), json!("+3")));
        assert_eq!(param("delta=-0"), ("delta".into(), json!("-0")));
        assert_eq!(param("ratio=1.5"), ("ratio".into(), json!("1.5")));
        assert_eq!(param("on=TRUE"), ("on".into(), json!("TRUE")));
        assert_eq!(
            param("huge=99999999999999999999"),
            ("huge".into(), json!("99999999999999999999"))
        );
        // The value starts after the first `=`.
        assert_eq!(param("query=a=b"), ("query".into(), json!("a=b")));
        assert_eq!(param("empty="), ("empty".into(), json!("")));
    }

    #[test]
    fn a_param_needs_a_name_and_an_equals_sign() {
        assert!(parse_param("host").is_err());
        assert!(parse_param("=a").is_err());
    }
}
