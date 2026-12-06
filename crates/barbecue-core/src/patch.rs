// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Apply patches to the JSON model.
//!
//! # Paths
//!
//! A path is a list of segments joined by dots: `hosts[name=node01].saptune.solution`.
//!
//! ```text
//! path     = segment *( "." segment )
//! segment  = name [ bracket ]       a key, then at most one bracket
//!          | quoted-key             a key with any characters: ["sbd.service"]
//!          | "@" name               an attribute of an XML element
//! bracket  = quoted-key | "[" index "]" | "[*]" | "[" term "=" term "]"
//! quoted-key = "[" quoted "]"
//! term     = quoted | word
//! quoted   = '"' text '"'           inside, \" is a quote and \\ a backslash
//! name     = 1*( any character but . [ ] " ), not starting with @
//! word     = 1*( any character but [ ] " = ); in the value of k=v, = is allowed too
//! index    = 1*DIGIT
//! ```
//!
//! What each form selects (see [`crate::xml`] for XML elements):
//!
//! - `name`: an object key. A number indexes a list. On an XML element, the first child with
//!   tag `name`. When the element has no such child and `name` is one of its own fields
//!   (`tag`, `attrs`, `children`, `text`, `declaration`), that field.
//! - `["any.key"]`: the same as `name`, for a key with dots, brackets or quotes. It never
//!   indexes a list. `units["sbd.service"]` is the key `units`, then the key `sbd.service`.
//! - `name[k=v]`: on the plain list under key `name`, the first map whose field `k` equals
//!   `v`. On an XML element, the first child with tag `name` whose attribute `k` equals `v`.
//!   Quote a value that holds `]`, `[` or `"`: `nvpair[name="a]b"]`.
//! - `name[3]`: item 3 of the plain list under key `name`. On an XML element, the fourth
//!   child with tag `name`.
//! - `name[*]`: every item of the plain list under key `name`, or every child with tag
//!   `name`. A missing list has no items. No match is not an error.
//! - `@k`: on an XML element, the attribute `k`.
//!
//! Values compare as text, so `[port=22]` matches the number 22.
//!
//! # Patches
//!
//! A patch applies to every value its path selects. It applies as a unit: when it fails,
//! the model is left as it was.

use crate::model::Patch;
use crate::xml;
use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value};

pub fn apply(model: &mut Value, patch: &Patch) -> Result<()> {
    let mut work = model.clone();
    match patch {
        Patch::Set { path, value } => set(&mut work, path, value),
        Patch::Unset { path } => remove(&mut work, path, false),
        Patch::Remove { path } => remove(&mut work, path, true),
        Patch::Increment { path, by } => increment(&mut work, path, *by),
        Patch::Append { path, value } => append(&mut work, path, value),
        Patch::Merge { path, value } => merge(&mut work, path, value),
    }?;
    *model = work;
    Ok(())
}

/// The value at `path`, or `None` when a segment matches nothing. A path that does not parse
/// is an error, and so is a `[*]` path: use [`get_all`] for those.
pub fn get<'a>(model: &'a Value, path: &str) -> Result<Option<&'a Value>> {
    let path = Path::parse(path)?;
    if path.has_star() {
        bail!("path {:?} selects many values: use get_all", path.text);
    }
    let mut found = Vec::new();
    collect(model, &path.segments, &mut found);
    Ok(found.into_iter().next())
}

/// Every value at `path`, in model order. A branch where a segment matches nothing adds
/// nothing. Only a path that does not parse is an error.
pub fn get_all<'a>(model: &'a Value, path: &str) -> Result<Vec<&'a Value>> {
    let path = Path::parse(path)?;
    let mut found = Vec::new();
    collect(model, &path.segments, &mut found);
    Ok(found)
}

/// What templates read with `at(value, "path")`: the value, `None` when nothing matches, or
/// for a `[*]` path the list of every match (maybe empty).
pub fn select(model: &Value, path: &str) -> Result<Option<Value>> {
    let path = Path::parse(path)?;
    let mut found = Vec::new();
    collect(model, &path.segments, &mut found);
    if path.has_star() {
        return Ok(Some(Value::Array(found.into_iter().cloned().collect())));
    }
    Ok(found.into_iter().next().cloned())
}

#[derive(Debug)]
enum Selector {
    /// A key. A quoted key comes from `["..."]` and never indexes a list.
    Key {
        name: String,
        quoted: bool,
    },
    Find {
        name: String,
        key: String,
        value: String,
    },
    Nth {
        name: String,
        index: usize,
    },
    All {
        name: String,
    },
    Attr(String),
}

struct Segment<'p> {
    text: &'p str,
    selector: Selector,
}

struct Path<'p> {
    text: &'p str,
    segments: Vec<Segment<'p>>,
}

/// Reads a path one character at a time.
struct Cursor<'p> {
    text: &'p str,
    pos: usize,
}

impl Cursor<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        if found {
            self.pos += c.len_utf8();
        }
        found
    }

    fn expect(&mut self, c: char, why: &str) -> Result<(), String> {
        if self.eat(c) { Ok(()) } else { Err(why.into()) }
    }

    /// Characters up to one of `stops` or the end.
    fn word(&mut self, stops: &[char]) -> String {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if stops.contains(&c) {
                break;
            }
            self.pos += c.len_utf8();
        }
        self.text[start..self.pos].to_string()
    }

    /// `"..."` with `\"` and `\\` escapes. The cursor is on the opening quote.
    fn quoted(&mut self) -> Result<String, String> {
        self.expect('"', "a quoted text starts with \"")?;
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Err("a \" without its closing \"".into()),
                Some('"') => return Ok(out),
                Some('\\') => match self.bump() {
                    Some(c @ ('"' | '\\')) => out.push(c),
                    Some(c) => return Err(format!("unknown escape \\{c} in quotes")),
                    None => return Err("a \" without its closing \"".into()),
                },
                Some(c) => out.push(c),
            }
        }
    }

    /// The value of `k=v`: quoted, or a word up to `]`.
    fn term(&mut self) -> Result<String, String> {
        if self.peek() == Some('"') {
            return self.quoted();
        }
        let word = self.word(&[']', '[', '"']);
        match self.peek() {
            Some('[') => Err("a [ inside [...]: quote the value".into()),
            Some('"') => Err("a \" inside a word: quote the whole value".into()),
            _ => Ok(word),
        }
    }
}

impl<'p> Path<'p> {
    fn parse(text: &'p str) -> Result<Path<'p>> {
        let mut cursor = Cursor { text, pos: 0 };
        let mut segments = Vec::new();
        loop {
            let start = cursor.pos;
            parse_segment(&mut cursor, &mut segments).map_err(|why| {
                let piece = &text[start..cursor.pos.max(start)];
                if piece.is_empty() {
                    anyhow!("invalid patch path {text:?}: {why}")
                } else {
                    anyhow!("invalid patch path {text:?}: near {piece:?}: {why}")
                }
            })?;
            match cursor.bump() {
                None => break,
                Some('.') => {}
                Some(c) => bail!(
                    "invalid patch path {text:?}: {c:?} after segment {:?}",
                    &text[start..cursor.pos - c.len_utf8()]
                ),
            }
        }
        Ok(Path { text, segments })
    }

    fn has_star(&self) -> bool {
        self.segments
            .iter()
            .any(|s| matches!(s.selector, Selector::All { .. }))
    }

    /// The error for a segment that matches nothing, or that cannot apply.
    fn miss(&self, segment: &Segment, reason: impl std::fmt::Display) -> anyhow::Error {
        anyhow!("path {:?}: segment {:?}: {reason}", self.text, segment.text)
    }

    fn last(&self) -> &Segment<'p> {
        self.segments.last().expect("a parsed path has segments")
    }
}

/// Reads one segment. `name["key"]` adds two segments: the key `name`, then the key `key`.
fn parse_segment<'p>(
    cursor: &mut Cursor<'p>,
    segments: &mut Vec<Segment<'p>>,
) -> Result<(), String> {
    let text = cursor.text;
    let start = cursor.pos;
    if cursor.eat('@') {
        let name = cursor.word(&['.', '[', ']', '"', '@']);
        if name.is_empty() || matches!(cursor.peek(), Some('[' | ']' | '"' | '@')) {
            return Err("an attribute needs a plain name after @".into());
        }
        segments.push(Segment {
            text: &text[start..cursor.pos],
            selector: Selector::Attr(name),
        });
        return Ok(());
    }
    let name = cursor.word(&['.', '[', ']', '"']);
    match cursor.peek() {
        Some('"') => return Err("a quote outside [...]: write [\"...\"]".into()),
        Some('[') => {}
        _ => {
            if name.is_empty() {
                return Err("an empty segment".into());
            }
            segments.push(Segment {
                text: &text[start..cursor.pos],
                selector: Selector::Key {
                    name,
                    quoted: false,
                },
            });
            return Ok(());
        }
    }
    let bracket = cursor.pos;
    cursor.bump();
    let needs_name = |name: &str| {
        if name.is_empty() {
            Err("a selector needs a name before [".to_string())
        } else {
            Ok(())
        }
    };
    if cursor.peek() == Some('"') {
        let first = cursor.quoted()?;
        if cursor.eat(']') {
            if !name.is_empty() {
                segments.push(Segment {
                    text: &text[start..bracket],
                    selector: Selector::Key {
                        name,
                        quoted: false,
                    },
                });
            }
            segments.push(Segment {
                text: &text[bracket..cursor.pos],
                selector: Selector::Key {
                    name: first,
                    quoted: true,
                },
            });
            return Ok(());
        }
        cursor.expect('=', "a quoted text in [...] is followed by ] or =")?;
        needs_name(&name)?;
        let value = cursor.term()?;
        cursor.expect(']', "a [ without ]")?;
        segments.push(Segment {
            text: &text[start..cursor.pos],
            selector: Selector::Find {
                name,
                key: first,
                value,
            },
        });
        return Ok(());
    }
    let selector = if cursor.eat('*') {
        cursor.expect(']', "[* is followed by ]")?;
        needs_name(&name)?;
        Selector::All { name }
    } else {
        let key = cursor.word(&[']', '=', '[', '"']);
        if cursor.eat('=') {
            needs_name(&name)?;
            if key.is_empty() {
                return Err("a selector needs a key before =".into());
            }
            let value = cursor.term()?;
            cursor.expect(']', "a [ without ]")?;
            Selector::Find { name, key, value }
        } else {
            cursor.expect(']', "a [ without ]")?;
            needs_name(&name)?;
            let index = key
                .parse()
                .map_err(|_| "a selector is [\"key\"], [index], [*] or [key=value]".to_string())?;
            Selector::Nth { name, index }
        }
    };
    segments.push(Segment {
        text: &text[start..cursor.pos],
        selector,
    });
    Ok(())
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

/// The steps a selector takes from `current`. Only `[*]` takes more than one, or none.
fn locate(current: &Value, selector: &Selector) -> Result<Vec<Step>, String> {
    let is_element = xml::is_element(current);
    let one = |step| Ok(vec![step]);
    match selector {
        Selector::Key { name, .. } if is_element => {
            if let Some(i) = children(current).iter().position(|c| has_tag(c, name)) {
                one(Step::Child(i))
            } else if xml::FIELDS.contains(&name.as_str()) {
                one(Step::Key(name.clone()))
            } else {
                Err(format!("no child <{name}>"))
            }
        }
        Selector::Key { name, quoted } => match current {
            Value::Object(_) => one(Step::Key(name.clone())),
            Value::Array(_) if *quoted => Err("a quoted key needs a map, got a list".to_string()),
            Value::Array(items) => {
                let i: usize = name
                    .parse()
                    .map_err(|_| format!("{name:?} is not a list index"))?;
                if i < items.len() {
                    one(Step::Item(i))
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
            .map(|i| vec![Step::Child(i)])
            .ok_or_else(|| format!("no child <{name}> with {key}={value:?}")),
        Selector::Find { name, key, value } => plain_list(current, name)?
            .iter()
            .position(|item| item.get(key).is_some_and(|v| equals_text(v, value)))
            .map(|i| vec![Step::ListItem(name.clone(), i)])
            .ok_or_else(|| format!("no item with {key}={value:?}")),
        Selector::Nth { name, index } if is_element => children(current)
            .iter()
            .enumerate()
            .filter(|(_, c)| has_tag(c, name))
            .nth(*index)
            .map(|(i, _)| vec![Step::Child(i)])
            .ok_or_else(|| format!("no child <{name}> at index {index}")),
        Selector::Nth { name, index } => {
            let items = plain_list(current, name)?;
            if *index < items.len() {
                one(Step::ListItem(name.clone(), *index))
            } else {
                Err(out_of_range(*index, items.len()))
            }
        }
        Selector::All { name } if is_element => Ok(children(current)
            .iter()
            .enumerate()
            .filter(|(_, c)| has_tag(c, name))
            .map(|(i, _)| Step::Child(i))
            .collect()),
        Selector::All { name } => match current {
            Value::Object(map) if matches!(map.get(name), None | Some(Value::Null)) => {
                Ok(Vec::new())
            }
            _ => Ok((0..plain_list(current, name)?.len())
                .map(|i| Step::ListItem(name.clone(), i))
                .collect()),
        },
        Selector::Attr(attr) if is_element => one(Step::Attr(attr.clone())),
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

/// Adds every value that `segments` select under `current`. Misses add nothing.
fn collect<'v>(current: &'v Value, segments: &[Segment], found: &mut Vec<&'v Value>) {
    let Some((segment, rest)) = segments.split_first() else {
        found.push(current);
        return;
    };
    let Ok(steps) = locate(current, &segment.selector) else {
        return;
    };
    for step in &steps {
        if let Some(next) = follow(current, step) {
            collect(next, rest, found);
        }
    }
}

/// What a walk does when a segment matches nothing.
#[derive(Clone, Copy, PartialEq)]
enum Miss {
    Fail,
    Skip,
}

/// Calls `f` on every value that `segments` select under `current`. With `create`, null
/// becomes a map and missing keys and attributes are added, as `set` always did.
fn visit_mut(
    current: &mut Value,
    path: &Path,
    segments: &[Segment],
    create: bool,
    miss: Miss,
    f: &mut dyn FnMut(&mut Value) -> Result<()>,
) -> Result<()> {
    let Some((segment, rest)) = segments.split_first() else {
        return f(current);
    };
    if create && current.is_null() {
        *current = Value::Object(Map::new());
    }
    let steps = match locate(current, &segment.selector) {
        Ok(steps) => steps,
        Err(_) if miss == Miss::Skip => return Ok(()),
        Err(why) => return Err(path.miss(segment, why)),
    };
    for step in &steps {
        match follow_mut(current, step, create) {
            Some(next) => visit_mut(next, path, rest, create, miss, f)?,
            None if miss == Miss::Skip => {}
            None => return Err(path.miss(segment, "matches nothing")),
        }
    }
    Ok(())
}

fn set(model: &mut Value, path: &str, value: &Value) -> Result<()> {
    let path = Path::parse(path)?;
    let last = path.last();
    let value = match (&last.selector, value) {
        // XML attributes hold text.
        (Selector::Attr(_), Value::Number(_) | Value::Bool(_)) => Value::String(value.to_string()),
        (Selector::Attr(_), Value::Null | Value::Array(_) | Value::Object(_)) => {
            let why = format!("an attribute cannot hold a {}", kind(value));
            return Err(path.miss(last, why));
        }
        (_, value) => value.clone(),
    };
    visit_mut(
        model,
        &path,
        &path.segments,
        true,
        Miss::Fail,
        &mut |target| {
            *target = value.clone();
            Ok(())
        },
    )
}

/// `remove` (strict) fails when the path matches nothing, except under `[*]`. `unset` does
/// not, so that an action can run twice.
fn remove(model: &mut Value, path: &str, strict: bool) -> Result<()> {
    let path = Path::parse(path)?;
    let last = path.last();
    let parents = &path.segments[..path.segments.len() - 1];
    let miss = if strict { Miss::Fail } else { Miss::Skip };
    let star = matches!(last.selector, Selector::All { .. });
    visit_mut(model, &path, parents, false, miss, &mut |parent| {
        let steps = match locate(parent, &last.selector) {
            Ok(steps) => steps,
            Err(why) if strict => return Err(path.miss(last, why)),
            Err(_) => return Ok(()),
        };
        // From the last match back, so that the earlier indexes stay valid.
        for step in steps.iter().rev() {
            if remove_step(parent, step).is_none() && strict && !star {
                return Err(path.miss(last, "matches nothing"));
            }
        }
        Ok(())
    })
}

fn remove_step(parent: &mut Value, step: &Step) -> Option<Value> {
    let remove_at = |items: &mut Vec<Value>, i: usize| (i < items.len()).then(|| items.remove(i));
    match step {
        Step::Key(key) => parent.as_object_mut()?.remove(key),
        Step::Item(i) => remove_at(parent.as_array_mut()?, *i),
        Step::Child(i) => remove_at(parent.get_mut("children")?.as_array_mut()?, *i),
        Step::Attr(attr) => parent.get_mut("attrs")?.as_object_mut()?.remove(attr),
        Step::ListItem(key, i) => remove_at(parent.get_mut(key)?.as_array_mut()?, *i),
    }
}

/// Pushes to a list, or adds a child to an XML element. A missing list is created.
fn append(model: &mut Value, path: &str, value: &Value) -> Result<()> {
    let path = Path::parse(path)?;
    let last = path.last();
    visit_mut(
        model,
        &path,
        &path.segments,
        true,
        Miss::Fail,
        &mut |target| {
            if target.is_null() {
                *target = Value::Array(vec![value.clone()]);
            } else if xml::is_element(target) {
                if !xml::is_element(value) {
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
                    .push(value.clone());
            } else if let Value::Array(items) = target {
                items.push(value.clone());
            } else {
                let why = format!("cannot append to a {}", kind(target));
                return Err(path.miss(last, why));
            }
            Ok(())
        },
    )
}

/// Deep merges a map: nested maps merge, anything else replaces.
fn merge(model: &mut Value, path: &str, value: &Value) -> Result<()> {
    let path = Path::parse(path)?;
    let last = path.last();
    let Value::Object(changes) = value else {
        let why = format!("merge needs a map, got a {}", kind(value));
        return Err(path.miss(last, why));
    };
    visit_mut(
        model,
        &path,
        &path.segments,
        true,
        Miss::Fail,
        &mut |target| {
            match target {
                Value::Null => *target = Value::Object(changes.clone()),
                Value::Object(map) => deep_merge(map, changes.clone()),
                other => {
                    let why = format!("cannot merge into a {}", kind(other));
                    return Err(path.miss(last, why));
                }
            }
            Ok(())
        },
    )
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

/// Adds `by` to an integer. A missing value counts as 0. An XML attribute holds the number
/// as text, so it is read and written as text.
fn increment(model: &mut Value, path: &str, by: i64) -> Result<()> {
    let parsed = Path::parse(path)?;
    let attr = matches!(parsed.last().selector, Selector::Attr(_));
    visit_mut(
        model,
        &parsed,
        &parsed.segments,
        true,
        Miss::Fail,
        &mut |target| {
            let current = match &*target {
                Value::Null => Some(0),
                Value::Number(n) => n.as_i64(),
                Value::String(s) if attr => s.parse().ok(),
                _ => None,
            }
            .ok_or_else(|| anyhow!("{path:?} is not an integer"))?;
            let next = current
                .checked_add(by)
                .ok_or_else(|| anyhow!("incrementing {path:?} overflows"))?;
            *target = if attr {
                Value::String(next.to_string())
            } else {
                Value::from(next)
            };
            Ok(())
        },
    )
}
