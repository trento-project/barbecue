// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The difference between two scenario models as patches in the path grammar of
//! `barbecue_core::patch`. Applied to the first model, the patches give the second.
//!
//! Paths name things the way a person would: hosts and clusters by name, list items by their
//! `name`, `sid` or `id`, XML children by tag and their `id` or `name` attribute, attributes
//! with `@`. A value changes with `set`, a key that goes away with `unset`. When the items of
//! a list or the children of an element change (another count, other names), the whole list
//! is set: a patch never depends on the position of an item that moved.

use anyhow::{Result, bail};
use barbecue_core::model::Patch;
use barbecue_core::xml;
use serde_json::Value;

/// The fields that identify an item of a list of maps, in order of preference.
const ITEM_KEYS: &[&str] = &["name", "sid", "id"];
/// The attributes that identify an XML child among the children with its tag.
const CHILD_KEYS: &[&str] = &["name", "id"];

/// The patches that turn `base` into `variant`. Both are scenario models: `hosts` and
/// `clusters` are lists keyed by name, and the hosts must be the same (they are the
/// containers of a stack).
pub fn model_patches(base: &Value, variant: &Value) -> Result<Vec<Patch>> {
    let names = |model: &Value, list: &str| -> Vec<String> {
        model
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| item.get("name").and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    };
    if names(base, "hosts") != names(variant, "hosts") {
        bail!(
            "the variant has other hosts ({:?}) than the base ({:?}): a host is a container of the stack",
            names(variant, "hosts"),
            names(base, "hosts")
        );
    }
    let mut out = Vec::new();
    for key in ["hosts", "clusters"] {
        let (b, v) = (base.get(key), variant.get(key));
        match (b, v) {
            (None, None) => {}
            (Some(b), Some(v)) if b == v => {}
            (Some(Value::Array(b)), Some(Value::Array(v))) if key == "hosts" => {
                for (bh, vh) in b.iter().zip(v) {
                    let name = text(bh, "name");
                    walk(&format!("hosts[name={}]", term(name)), bh, vh, &mut out);
                }
            }
            (Some(Value::Array(b)), Some(Value::Array(v))) => {
                let bn = names(base, key);
                for item in b {
                    let name = text(item, "name");
                    match v.iter().find(|i| text(i, "name") == name) {
                        Some(other) => walk(
                            &format!("{key}[name={}]", term(name)),
                            item,
                            other,
                            &mut out,
                        ),
                        None => out.push(Patch::Remove {
                            path: format!("{key}[name={}]", term(name)),
                        }),
                    }
                }
                for item in v
                    .iter()
                    .filter(|i| !bn.contains(&text(i, "name").to_string()))
                {
                    out.push(Patch::Append {
                        path: key.to_string(),
                        value: item.clone(),
                    });
                }
            }
            (_, Some(v)) => out.push(Patch::Set {
                path: key.to_string(),
                value: v.clone(),
            }),
            (Some(_), None) => out.push(Patch::Unset {
                path: key.to_string(),
            }),
        }
    }
    Ok(out)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A key as a path segment: plain, or `["..."]` when it holds a character of the grammar.
fn key_segment(key: &str) -> String {
    let plain = !key.is_empty()
        && !key.starts_with('@')
        && !key.chars().any(|c| matches!(c, '.' | '[' | ']' | '"'));
    if plain {
        key.to_string()
    } else {
        format!("[{}]", quoted(key))
    }
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The value of a `[k=v]` selector: a word, or quoted when it holds a bracket or a quote.
fn term(value: &str) -> String {
    if value.is_empty() || value.chars().any(|c| matches!(c, '[' | ']' | '"' | '\\')) {
        quoted(value)
    } else {
        value.to_string()
    }
}

fn join(path: &str, segment: &str) -> String {
    if segment.starts_with('[') {
        format!("{path}{segment}")
    } else {
        format!("{path}.{segment}")
    }
}

fn walk(path: &str, base: &Value, variant: &Value, out: &mut Vec<Patch>) {
    if base == variant {
        return;
    }
    match (base, variant) {
        (b, v) if xml::is_element(b) && xml::is_element(v) => element(path, b, v, out),
        (Value::Object(b), Value::Object(v)) => {
            for (key, value) in b {
                let child = join(path, &key_segment(key));
                match v.get(key) {
                    Some(other) => walk_keyed(&child, key, value, other, out),
                    None => out.push(Patch::Unset { path: child }),
                }
            }
            for (key, value) in v.iter().filter(|(k, _)| !b.contains_key(*k)) {
                out.push(Patch::Set {
                    path: join(path, &key_segment(key)),
                    value: value.clone(),
                });
            }
        }
        _ => out.push(Patch::Set {
            path: path.to_string(),
            value: variant.clone(),
        }),
    }
}

/// `walk` for the value of `key`: a list below a plain key can select its items by a key
/// field (`key[name=x]`).
fn walk_keyed(path: &str, key: &str, base: &Value, variant: &Value, out: &mut Vec<Patch>) {
    let (Value::Array(b), Value::Array(v)) = (base, variant) else {
        return walk(path, base, variant, out);
    };
    if base == variant {
        return;
    }
    let plain = key_segment(key) == key;
    if plain && let Some(field) = item_key(b, v) {
        for (bi, vi) in b.iter().zip(v) {
            let item = format!("{path}[{field}={}]", term(&scalar_text(&bi[field])));
            walk(&item, bi, vi, out);
        }
        return;
    }
    let keyless = b
        .iter()
        .chain(v)
        .all(|i| !i.is_object() || ITEM_KEYS.iter().all(|k| i.get(*k).is_none()));
    if b.len() == v.len() && keyless {
        for (i, (bi, vi)) in b.iter().zip(v).enumerate() {
            walk(&format!("{path}.{i}"), bi, vi, out);
        }
        return;
    }
    out.push(Patch::Set {
        path: path.to_string(),
        value: variant.clone(),
    });
}

fn scalar_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The field that names every item of both lists, uniquely and in the same order.
fn item_key(base: &[Value], variant: &[Value]) -> Option<&'static str> {
    ITEM_KEYS.iter().copied().find(|field| {
        let keys = |items: &[Value]| -> Option<Vec<String>> {
            items
                .iter()
                .map(|i| match i.get(*field) {
                    Some(v @ (Value::String(_) | Value::Number(_) | Value::Bool(_))) => {
                        Some(scalar_text(v))
                    }
                    _ => None,
                })
                .collect()
        };
        let (Some(b), Some(v)) = (keys(base), keys(variant)) else {
            return false;
        };
        let mut unique = b.clone();
        unique.sort();
        unique.dedup();
        b == v && unique.len() == b.len()
    })
}

fn element(path: &str, base: &Value, variant: &Value, out: &mut Vec<Patch>) {
    let field = |e: &Value, f: &str| e.get(f).cloned();
    let has_child = |e: &Value, tag: &str| {
        children(e)
            .iter()
            .any(|c| c.get("tag").and_then(Value::as_str) == Some(tag))
    };
    // `text` and `children` name the fields only when no child has that tag.
    if field(base, "tag") != field(variant, "tag")
        || field(base, "declaration") != field(variant, "declaration")
        || ((field(base, "text") != field(variant, "text")) && has_child(base, "text"))
        || ((children(base) != children(variant)) && has_child(base, "children"))
    {
        out.push(Patch::Set {
            path: path.to_string(),
            value: variant.clone(),
        });
        return;
    }
    let attrs = |e: &Value| e.get("attrs").and_then(Value::as_object).cloned();
    let (ba, va) = (attrs(base), attrs(variant));
    match (&ba, &va) {
        (Some(_), None) => out.push(Patch::Unset {
            path: format!("{path}.attrs"),
        }),
        (None, Some(v)) => out.push(Patch::Set {
            path: format!("{path}.attrs"),
            value: Value::Object(v.clone()),
        }),
        _ => {}
    }
    if let (Some(b), Some(v)) = (ba, va)
        && b != v
    {
        // `@name` for a plain name and a text value, else the key below `attrs`.
        let attr_path = |name: &str, value: Option<&Value>| {
            if plain_attr(name) && value.is_none_or(is_scalar) {
                format!("{path}.@{name}")
            } else {
                join(&format!("{path}.attrs"), &key_segment(name))
            }
        };
        for (name, value) in &b {
            match v.get(name) {
                Some(other) if other == value => {}
                Some(other) => out.push(Patch::Set {
                    path: attr_path(name, Some(other)),
                    value: other.clone(),
                }),
                None => out.push(Patch::Unset {
                    path: attr_path(name, None),
                }),
            }
        }
        for (name, value) in v.iter().filter(|(k, _)| !b.contains_key(*k)) {
            out.push(Patch::Set {
                path: attr_path(name, Some(value)),
                value: value.clone(),
            });
        }
    }
    if field(base, "text") != field(variant, "text") {
        match field(variant, "text") {
            Some(text) => out.push(Patch::Set {
                path: format!("{path}.text"),
                value: text,
            }),
            None => out.push(Patch::Unset {
                path: format!("{path}.text"),
            }),
        }
    }
    match (base.get("children"), variant.get("children")) {
        (Some(_), None) => {
            out.push(Patch::Unset {
                path: format!("{path}.children"),
            });
            return;
        }
        (None, Some(v)) => {
            out.push(Patch::Set {
                path: format!("{path}.children"),
                value: v.clone(),
            });
            return;
        }
        _ => {}
    }
    let (bc, vc) = (children(base), children(variant));
    if bc == vc {
        return;
    }
    let (bs, vs) = (selectors(bc), selectors(vc));
    if bs.is_some() && bs == vs {
        for ((selector, b), v) in bs.unwrap_or_default().iter().zip(bc).zip(vc) {
            walk(&format!("{path}.{selector}"), b, v, out);
        }
    } else {
        out.push(Patch::Set {
            path: format!("{path}.children"),
            value: Value::Array(vc.to_vec()),
        });
    }
}

fn is_scalar(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

fn plain_attr(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| matches!(c, '.' | '[' | ']' | '"' | '@'))
}

fn children(element: &Value) -> &[Value] {
    element
        .get("children")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The selector of each child: `tag` when it is the only child with its tag, else
/// `tag[name=x]` or `tag[id=x]` when that attribute names it among them, else `tag[n]`.
/// `None` when a tag cannot be a path segment.
fn selectors(children: &[Value]) -> Option<Vec<String>> {
    fn tag_of(c: &Value) -> &str {
        c.get("tag").and_then(Value::as_str).unwrap_or_default()
    }
    let mut out = Vec::new();
    for (i, child) in children.iter().enumerate() {
        let tag = tag_of(child);
        if !plain_attr(tag) {
            return None;
        }
        let same: Vec<&Value> = children.iter().filter(|c| tag_of(c) == tag).collect();
        let attr = |c: &Value, k: &str| -> Option<String> {
            c.get("attrs")?
                .get(k)
                .filter(|v| is_scalar(v))
                .map(scalar_text)
        };
        if same.len() == 1 {
            out.push(tag.to_string());
            continue;
        }
        let unique_by = CHILD_KEYS.iter().find_map(|key| {
            let value = attr(child, key)?;
            let count = same
                .iter()
                .filter(|c| attr(c, key).as_deref() == Some(value.as_str()))
                .count();
            (count == 1).then(|| format!("{tag}[{key}={}]", term(&value)))
        });
        out.push(match unique_by {
            Some(selector) => selector,
            None => {
                let nth = children[..i].iter().filter(|c| tag_of(c) == tag).count();
                format!("{tag}[{nth}]")
            }
        });
    }
    Some(out)
}
