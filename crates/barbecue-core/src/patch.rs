// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Apply patches to the JSON model.

use crate::model::Patch;
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value};

pub fn apply(model: &mut Value, patch: &Patch) -> Result<()> {
    match patch {
        Patch::Set { path, value } => set(model, path, value.clone()),
        Patch::Unset { path } => unset(model, path),
        Patch::Increment { path, by } => increment(model, path, *by),
    }
}

fn segments(path: &str) -> Result<Vec<&str>> {
    if path.is_empty() || path.split('.').any(str::is_empty) {
        bail!("invalid patch path {path:?}");
    }
    Ok(path.split('.').collect())
}

fn index(segment: &str, len: usize) -> Result<usize> {
    let idx: usize = segment
        .parse()
        .with_context(|| format!("{segment:?} is not an array index"))?;
    if idx >= len {
        bail!("index {idx} is out of range (length {len})");
    }
    Ok(idx)
}

fn set(model: &mut Value, path: &str, value: Value) -> Result<()> {
    let mut current = model;
    for segment in segments(path)? {
        if current.is_null() {
            *current = Value::Object(Map::new());
        }
        current = match current {
            Value::Object(map) => map.entry(segment).or_insert(Value::Null),
            Value::Array(items) => {
                let idx =
                    index(segment, items.len()).with_context(|| format!("in path {path:?}"))?;
                &mut items[idx]
            }
            _ => bail!("cannot descend into a scalar at {segment:?} in path {path:?}"),
        };
    }
    *current = value;
    Ok(())
}

fn get<'a>(model: &'a Value, path: &str) -> Result<Option<&'a Value>> {
    let mut current = model;
    for segment in segments(path)? {
        let next = match current {
            Value::Object(map) => map.get(segment),
            Value::Array(items) => segment.parse::<usize>().ok().and_then(|i| items.get(i)),
            _ => None,
        };
        match next {
            Some(value) => current = value,
            None => return Ok(None),
        }
    }
    Ok(Some(current))
}

/// Removing a key that is not there is not an error, so an action can run twice.
fn unset(model: &mut Value, path: &str) -> Result<()> {
    let segments = segments(path)?;
    let (last, parents) = segments.split_last().expect("segments are never empty");
    let mut current = model;
    for segment in parents {
        let next = match current {
            Value::Object(map) => map.get_mut(*segment),
            Value::Array(items) => segment.parse::<usize>().ok().and_then(|i| items.get_mut(i)),
            _ => None,
        };
        match next {
            Some(value) => current = value,
            None => return Ok(()),
        }
    }
    match current {
        Value::Object(map) => {
            map.remove(*last);
        }
        Value::Array(items) => {
            if let Some(idx) = last.parse::<usize>().ok().filter(|i| *i < items.len()) {
                items.remove(idx);
            }
        }
        _ => {}
    }
    Ok(())
}

fn increment(model: &mut Value, path: &str, by: i64) -> Result<()> {
    let current = match get(model, path)? {
        None | Some(Value::Null) => 0,
        Some(value) => value
            .as_i64()
            .with_context(|| format!("{path:?} is not an integer"))?,
    };
    let next = current
        .checked_add(by)
        .with_context(|| format!("incrementing {path:?} overflows"))?;
    set(model, path, Value::from(next))
}
