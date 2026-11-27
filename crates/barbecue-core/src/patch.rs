// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Apply patches to the JSON model.
//!
//! A path is a list of segments joined by dots. Dots inside `[...]` do not split it.
//! A segment is one of:
//!
//! - `name`: an object key. A number indexes a list. On an XML element (see [`crate::xml`]),
//!   the first child with tag `name`. When the element has no such child and `name` is one
//!   of its own fields (`tag`, `attrs`, `children`, `text`, `declaration`), that field.
//! - `name[k=v]`: on the plain list under key `name`, the first map whose field `k` equals
//!   `v`. On an XML element, the first child with tag `name` whose attribute `k` equals `v`.
//! - `name[3]`: item 3 of the plain list under key `name`. On an XML element, the fourth
//!   child with tag `name`.
//! - `@k`: on an XML element, the attribute `k`.
//!
//! Values compare as text, so `[port=22]` matches the number 22.

use crate::model::Patch;
use crate::xml;
use anyhow::{Context, Result, anyhow};
use serde_json::{Map, Value};

pub fn apply(model: &mut Value, patch: &Patch) -> Result<()> {
    match patch {
        Patch::Set { path, value } => set(model, path, value.clone()),
        Patch::Unset { path } => remove(model, path, false),
        Patch::Remove { path } => remove(model, path, true),
        Patch::Increment { path, by } => increment(model, path, *by),
        Patch::Append { path, value } => append(model, path, value.clone()),
        Patch::Merge { path, value } => merge(model, path, value.clone()),
    }
}

/// The value at `path`, or `None` when a segment matches nothing. Only a path that does not
/// parse is an error. Templates reach this through `at(value, "path")`.
pub fn get<'a>(model: &'a Value, path: &str) -> Result<Option<&'a Value>> {
    let path = Path::parse(path)?;
    let mut current = model;
    for segment in &path.segments {
        let Ok(step) = locate(current, &segment.selector) else {
            return Ok(None);
        };
        match follow(current, &step) {
            Some(next) => current = next,
            None => return Ok(None),
        }
    }
    Ok(Some(current))
}

enum Selector<'p> {
    Key(&'p str),
    Find {
        name: &'p str,
        key: &'p str,
        value: &'p str,
    },
    Nth {
        name: &'p str,
        index: usize,
    },
    Attr(&'p str),
}

struct Segment<'p> {
    text: &'p str,
    selector: Selector<'p>,
}

struct Path<'p> {
    text: &'p str,
    segments: Vec<Segment<'p>>,
}

impl<'p> Path<'p> {
    fn parse(text: &'p str) -> Result<Path<'p>> {
        let invalid = |why: &str| anyhow!("invalid patch path {text:?}: {why}");
        let mut pieces = Vec::new();
        let mut start = 0;
        let mut in_brackets = false;
        for (i, c) in text.char_indices() {
            match c {
                '[' if in_brackets => return Err(invalid("a [ inside [...]")),
                '[' => in_brackets = true,
                ']' if !in_brackets => return Err(invalid("a ] without [")),
                ']' => in_brackets = false,
                '.' if !in_brackets => {
                    pieces.push(&text[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        if in_brackets {
            return Err(invalid("a [ without ]"));
        }
        pieces.push(&text[start..]);
        let mut segments = Vec::new();
        for piece in pieces {
            if piece.is_empty() {
                return Err(invalid("an empty segment"));
            }
            let selector = parse_selector(piece)
                .map_err(|why| invalid(&format!("segment {piece:?}: {why}")))?;
            segments.push(Segment {
                text: piece,
                selector,
            });
        }
        Ok(Path { text, segments })
    }

    /// The error for a segment that matches nothing, or that cannot apply.
    fn miss(&self, segment: &Segment, reason: impl std::fmt::Display) -> anyhow::Error {
        anyhow!("path {:?}: segment {:?}: {reason}", self.text, segment.text)
    }

    fn last(&self) -> &Segment<'p> {
        self.segments.last().expect("a parsed path has segments")
    }
}

fn parse_selector(piece: &str) -> Result<Selector<'_>, String> {
    if let Some(attr) = piece.strip_prefix('@') {
        if attr.is_empty() || attr.contains(['[', ']', '@']) {
            return Err("an attribute needs a plain name after @".into());
        }
        return Ok(Selector::Attr(attr));
    }
    let Some(open) = piece.find('[') else {
        return Ok(Selector::Key(piece));
    };
    let name = &piece[..open];
    if name.is_empty() {
        return Err("a selector needs a name before [".into());
    }
    let inner = piece[open + 1..].strip_suffix(']').ok_or("text after ]")?;
    if inner.contains(['[', ']']) {
        return Err("one selector per segment".into());
    }
    if let Some((key, value)) = inner.split_once('=') {
        if key.is_empty() {
            return Err("a selector needs a key before =".into());
        }
        return Ok(Selector::Find { name, key, value });
    }
    match inner.parse() {
        Ok(index) => Ok(Selector::Nth { name, index }),
        Err(_) => Err("a selector is [key=value] or [index]".into()),
    }
}

/// Where a segment leads from the current value.
enum Step {
    /// An object key, maybe absent. Also an own field of an XML element.
    Key(String),
    /// An item of the current list.
    Item(usize),
    /// A child of the current XML element.
    Child(usize),
    /// An attribute of the current XML element, maybe absent.
    Attr(String),
    /// An item of the list under a key of the current map.
    ListItem(String, usize),
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "text",
        Value::Array(_) => "list",
        Value::Object(_) => "map",
    }
}

fn equals_text(value: &Value, text: &str) -> bool {
    match value {
        Value::String(s) => s == text,
        Value::Number(n) => n.to_string() == text,
        Value::Bool(b) => b.to_string() == text,
        _ => false,
    }
}

fn children(element: &Value) -> &[Value] {
    element
        .get("children")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn has_tag(child: &Value, tag: &str) -> bool {
    child.get("tag").and_then(Value::as_str) == Some(tag)
}

/// The list under `name` of a plain map, for the `[...]` selectors.
fn plain_list<'v>(value: &'v Value, name: &str) -> Result<&'v [Value], String> {
    match value {
        Value::Object(map) => match map.get(name) {
            Some(Value::Array(items)) => Ok(items),
            Some(other) => Err(format!("{name:?} is a {}, not a list", kind(other))),
            None => Err(format!("there is no {name:?}")),
        },
        other => Err(format!("a selector needs a map, got a {}", kind(other))),
    }
}

fn out_of_range(index: usize, len: usize) -> String {
    format!("index {index} is out of range (length {len})")
}

fn locate(current: &Value, selector: &Selector) -> Result<Step, String> {
    let is_element = xml::is_element(current);
    match *selector {
        Selector::Key(key) if is_element => {
            if let Some(i) = children(current).iter().position(|c| has_tag(c, key)) {
                Ok(Step::Child(i))
            } else if xml::FIELDS.contains(&key) {
                Ok(Step::Key(key.to_string()))
            } else {
                Err(format!("no child <{key}>"))
            }
        }
        Selector::Key(key) => match current {
            Value::Object(_) => Ok(Step::Key(key.to_string())),
            Value::Array(items) => {
                let i: usize = key
                    .parse()
                    .map_err(|_| format!("{key:?} is not a list index"))?;
                if i < items.len() {
                    Ok(Step::Item(i))
                } else {
                    Err(out_of_range(i, items.len()))
                }
            }
            other => Err(format!("cannot descend into a {}", kind(other))),
        },
        Selector::Find { name, key, value } if is_element => children(current)
            .iter()
            .position(|c| {
                has_tag(c, name)
                    && c.get("attrs")
                        .and_then(|attrs| attrs.get(key))
                        .is_some_and(|v| equals_text(v, value))
            })
            .map(Step::Child)
            .ok_or_else(|| format!("no child <{name}> with {key}={value:?}")),
        Selector::Find { name, key, value } => plain_list(current, name)?
            .iter()
            .position(|item| item.get(key).is_some_and(|v| equals_text(v, value)))
            .map(|i| Step::ListItem(name.to_string(), i))
            .ok_or_else(|| format!("no item with {key}={value:?}")),
        Selector::Nth { name, index } if is_element => children(current)
            .iter()
            .enumerate()
            .filter(|(_, c)| has_tag(c, name))
            .nth(index)
            .map(|(i, _)| Step::Child(i))
            .ok_or_else(|| format!("no child <{name}> at index {index}")),
        Selector::Nth { name, index } => {
            let items = plain_list(current, name)?;
            if index < items.len() {
                Ok(Step::ListItem(name.to_string(), index))
            } else {
                Err(out_of_range(index, items.len()))
            }
        }
        Selector::Attr(attr) if is_element => Ok(Step::Attr(attr.to_string())),
        Selector::Attr(_) => Err(format!(
            "an attribute needs an XML element, got a {}",
            kind(current)
        )),
    }
}

fn follow<'v>(current: &'v Value, step: &Step) -> Option<&'v Value> {
    match step {
        Step::Key(key) => current.get(key),
        Step::Item(i) => current.get(i),
        Step::Child(i) => current.get("children")?.get(i),
        Step::Attr(attr) => current.get("attrs")?.get(attr),
        Step::ListItem(key, i) => current.get(key)?.get(i),
    }
}

/// Like `follow`. With `create`, a missing key or attribute is added as null.
fn follow_mut<'v>(current: &'v mut Value, step: &Step, create: bool) -> Option<&'v mut Value> {
    match step {
        Step::Key(key) if create => {
            Some(current.as_object_mut()?.entry(key).or_insert(Value::Null))
        }
        Step::Key(key) => current.get_mut(key),
        Step::Item(i) => current.get_mut(i),
        Step::Child(i) => current.get_mut("children")?.get_mut(i),
        Step::Attr(attr) if create => {
            let attrs = current
                .as_object_mut()?
                .entry("attrs")
                .or_insert(Value::Null);
            if attrs.is_null() {
                *attrs = Value::Object(Map::new());
            }
            Some(attrs.as_object_mut()?.entry(attr).or_insert(Value::Null))
        }
        Step::Attr(attr) => current.get_mut("attrs")?.get_mut(attr),
        Step::ListItem(key, i) => current.get_mut(key)?.get_mut(i),
    }
}

/// Walks the segments for a change. With `create`, null becomes a map and missing keys and
/// attributes are added, as `set` always did. A selector that matches nothing is an error.
fn walk_mut<'v>(
    model: &'v mut Value,
    path: &Path,
    segments: &[Segment],
    create: bool,
) -> Result<&'v mut Value> {
    let mut current = model;
    for segment in segments {
        if create && current.is_null() {
            *current = Value::Object(Map::new());
        }
        let step = locate(current, &segment.selector).map_err(|why| path.miss(segment, why))?;
        current = follow_mut(current, &step, create)
            .ok_or_else(|| path.miss(segment, "matches nothing"))?;
    }
    Ok(current)
}

fn set(model: &mut Value, path: &str, value: Value) -> Result<()> {
    let path = Path::parse(path)?;
    let last = path.last();
    let value = match (&last.selector, value) {
        // XML attributes hold text.
        (Selector::Attr(_), value @ (Value::Number(_) | Value::Bool(_))) => {
            Value::String(value.to_string())
        }
        (Selector::Attr(_), value @ (Value::Null | Value::Array(_) | Value::Object(_))) => {
            let why = format!("an attribute cannot hold a {}", kind(&value));
            return Err(path.miss(last, why));
        }
        (_, value) => value,
    };
    *walk_mut(model, &path, &path.segments, true)? = value;
    Ok(())
}

/// `remove` (strict) fails when the path matches nothing. `unset` does not, so that an
/// action can run twice.
fn remove(model: &mut Value, path: &str, strict: bool) -> Result<()> {
    let path = Path::parse(path)?;
    let last = path.last();
    let parents = &path.segments[..path.segments.len() - 1];
    let parent = match walk_mut(model, &path, parents, false) {
        Ok(parent) => parent,
        Err(e) if strict => return Err(e),
        Err(_) => return Ok(()),
    };
    let step = match locate(parent, &last.selector) {
        Ok(step) => step,
        Err(why) if strict => return Err(path.miss(last, why)),
        Err(_) => return Ok(()),
    };
    let removed = match &step {
        Step::Key(key) => parent.as_object_mut().and_then(|map| map.remove(key)),
        Step::Item(i) => parent.as_array_mut().map(|items| items.remove(*i)),
        Step::Child(i) => parent
            .get_mut("children")
            .and_then(Value::as_array_mut)
            .map(|items| items.remove(*i)),
        Step::Attr(attr) => parent
            .get_mut("attrs")
            .and_then(Value::as_object_mut)
            .and_then(|attrs| attrs.remove(attr)),
        Step::ListItem(key, i) => parent
            .get_mut(key)
            .and_then(Value::as_array_mut)
            .map(|items| items.remove(*i)),
    };
    if removed.is_none() && strict {
        return Err(path.miss(last, "matches nothing"));
    }
    Ok(())
}

/// Pushes to a list, or adds a child to an XML element. A missing list is created.
fn append(model: &mut Value, path: &str, value: Value) -> Result<()> {
    let path = Path::parse(path)?;
    let last = path.last();
    let target = walk_mut(model, &path, &path.segments, true)?;
    if target.is_null() {
        *target = Value::Array(vec![value]);
    } else if xml::is_element(target) {
        if !xml::is_element(&value) {
            return Err(path.miss(last, "only an XML element can join an XML element"));
        }
        let children = target
            .as_object_mut()
            .expect("an XML element is a map")
            .entry("children")
            .or_insert(Value::Null);
        if children.is_null() {
            *children = Value::Array(Vec::new());
        }
        children
            .as_array_mut()
            .ok_or_else(|| path.miss(last, "the children of the element are not a list"))?
            .push(value);
    } else if let Value::Array(items) = target {
        items.push(value);
    } else {
        let why = format!("cannot append to a {}", kind(target));
        return Err(path.miss(last, why));
    }
    Ok(())
}

/// Deep merges a map: nested maps merge, anything else replaces.
fn merge(model: &mut Value, path: &str, value: Value) -> Result<()> {
    let path = Path::parse(path)?;
    let last = path.last();
    let Value::Object(changes) = value else {
        let why = format!("merge needs a map, got a {}", kind(&value));
        return Err(path.miss(last, why));
    };
    let target = walk_mut(model, &path, &path.segments, true)?;
    match target {
        Value::Null => *target = Value::Object(changes),
        Value::Object(map) => deep_merge(map, changes),
        other => {
            let why = format!("cannot merge into a {}", kind(other));
            return Err(path.miss(last, why));
        }
    }
    Ok(())
}

fn deep_merge(target: &mut Map<String, Value>, changes: Map<String, Value>) {
    for (key, value) in changes {
        match (target.get_mut(&key), value) {
            (Some(Value::Object(inner)), Value::Object(nested)) => deep_merge(inner, nested),
            (_, value) => {
                target.insert(key, value);
            }
        }
    }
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
