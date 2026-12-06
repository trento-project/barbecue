// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! XML documents kept in the model as JSON trees, for example the pacemaker CIB.
//!
//! An element is `{"tag": "<name>", "attrs": {"<k>": "<v>"}, "children": [<element>...],
//! "text": "<text>"}`. Child order is kept. `tree_from_xml` always writes `tag`, `attrs`
//! and `children`, and writes `text` only when the element has text.
//!
//! The root element can carry the XML declaration as
//! `"declaration": {"version": "1.0", "encoding": "UTF-8", "standalone": "yes"}`. Each key
//! is optional, and `version` defaults to `1.0`. Without `declaration`, `xml_from_tree`
//! writes no declaration. `tree_from_xml` fills it from the document.
//!
//! Limits: comments, processing instructions and the DOCTYPE are dropped. Whitespace-only
//! text between elements is dropped. An element keeps one `text`: with mixed content, the
//! text pieces are joined and written before the children. Both directions refuse an
//! element nesting deeper than [`MAX_DEPTH`].

use anyhow::{Context, Result, bail};
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesDecl, BytesRef, BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use serde_json::{Map, Value};

pub(crate) const FIELDS: [&str; 5] = ["tag", "attrs", "children", "text", "declaration"];
const DECLARATION_KEYS: [&str; 3] = ["version", "encoding", "standalone"];
const INDENT: &str = "  ";

/// The deepest element nesting that `tree_from_xml` reads and `xml_from_tree` writes. The
/// root element is level 1. A CIB or a `crm_mon` document nests fewer than 15 levels.
pub const MAX_DEPTH: usize = 64;

/// True when `value` has the shape of an XML element: a map with a text `tag` and no keys
/// other than `tag`, `attrs`, `children`, `text` and `declaration`.
pub fn is_element(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.get("tag").is_some_and(Value::is_string)
            && map.keys().all(|key| FIELDS.contains(&key.as_str()))
    })
}

/// Writes the tree as XML, indented by two spaces, with no newline at the end.
/// Attributes are sorted by name. Text and attribute values are escaped. Numbers and
/// booleans in `attrs` and `text` are written as text.
pub fn xml_from_tree(tree: &Value) -> Result<String> {
    let mut out = String::new();
    if let Some(declaration) = tree.get("declaration") {
        write_declaration(&mut out, declaration)?;
        out.push('\n');
    }
    write_element(&mut out, tree, Layout::Indented(0), 1)?;
    Ok(out)
}

#[derive(Clone, Copy)]
enum Layout {
    /// One element per line, at this depth.
    Indented(usize),
    /// Inside mixed content, where added whitespace would change the text.
    Compact,
}

fn write_declaration(out: &mut String, declaration: &Value) -> Result<()> {
    let map = declaration
        .as_object()
        .context("the XML declaration must be a map")?;
    if let Some(key) = map
        .keys()
        .find(|key| !DECLARATION_KEYS.contains(&key.as_str()))
    {
        bail!("unknown key {key:?} in the XML declaration");
    }
    let version = match map.get("version") {
        Some(value) => value
            .as_str()
            .context("the XML declaration version must be text")?,
        None => "1.0",
    };
    out.push_str(&format!("<?xml version=\"{}\"", escape(version, true)));
    for key in ["encoding", "standalone"] {
        if let Some(value) = map.get(key) {
            let value = value
                .as_str()
                .with_context(|| format!("the XML declaration {key} must be text"))?;
            out.push_str(&format!(" {key}=\"{}\"", escape(value, true)));
        }
    }
    out.push_str("?>");
    Ok(())
}

/// Writes one element at nesting `level`, where the root is level 1.
fn write_element(out: &mut String, element: &Value, layout: Layout, level: usize) -> Result<()> {
    if level > MAX_DEPTH {
        bail!("the XML tree nests deeper than {MAX_DEPTH} levels");
    }
    let map = element
        .as_object()
        .with_context(|| format!("an XML element must be a map, got {element}"))?;
    let tag = map
        .get("tag")
        .and_then(Value::as_str)
        .filter(|tag| !tag.is_empty())
        .with_context(|| format!("an XML element needs a text tag, got {element}"))?;
    if let Some(key) = map.keys().find(|key| !FIELDS.contains(&key.as_str())) {
        bail!("<{tag}>: unknown key {key:?}");
    }
    if level > 1 && map.contains_key("declaration") {
        bail!("<{tag}>: only the root element can carry a declaration");
    }
    let empty = Map::new();
    let attrs = match map.get("attrs") {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(attrs)) => attrs,
        Some(_) => bail!("<{tag}>: attrs must be a map"),
    };
    let children: &[Value] = match map.get("children") {
        None | Some(Value::Null) => &[],
        Some(Value::Array(children)) => children,
        Some(_) => bail!("<{tag}>: children must be a list"),
    };
    let text = match map.get("text") {
        None | Some(Value::Null) => None,
        Some(value) => Some(scalar_text(value).with_context(|| format!("<{tag}>: text"))?),
    };

    if let Layout::Indented(depth) = layout {
        out.push_str(&INDENT.repeat(depth));
    }
    out.push('<');
    out.push_str(tag);
    let mut names: Vec<&String> = attrs.keys().collect();
    names.sort();
    for name in names {
        let value =
            scalar_text(&attrs[name]).with_context(|| format!("<{tag}>: attribute {name:?}"))?;
        out.push_str(&format!(" {name}=\"{}\"", escape(&value, true)));
    }
    match (text, layout) {
        (None, _) if children.is_empty() => out.push_str("/>"),
        (None, Layout::Indented(depth)) => {
            out.push_str(">\n");
            for child in children {
                write_element(out, child, Layout::Indented(depth + 1), level + 1)?;
                out.push('\n');
            }
            out.push_str(&INDENT.repeat(depth));
            out.push_str(&format!("</{tag}>"));
        }
        (text, _) => {
            out.push('>');
            out.push_str(&escape(text.as_deref().unwrap_or_default(), false));
            for child in children {
                write_element(out, child, Layout::Compact, level + 1)?;
            }
            out.push_str(&format!("</{tag}>"));
        }
    }
    Ok(())
}

fn scalar_text(value: &Value) -> Result<String> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(flag) => Ok(flag.to_string()),
        other => bail!("must be text, a number or a boolean, got {other}"),
    }
}

/// Escapes the markup characters. Carriage returns, and in attributes also newlines and
/// tabs, become character references, so that a reader does not normalize them away.
fn escape(text: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            '"' if attribute => out.push_str("&quot;"),
            '\'' if attribute => out.push_str("&apos;"),
            '\n' if attribute => out.push_str("&#10;"),
            '\t' if attribute => out.push_str("&#9;"),
            c => out.push(c),
        }
    }
    out
}

/// An element whose end tag has not been read yet.
struct Open {
    tag: String,
    attrs: Map<String, Value>,
    children: Vec<Value>,
    text: String,
    /// The text since the last tag. It is dropped if it is whitespace only.
    run: String,
}

impl Open {
    fn new(start: &BytesStart) -> Result<Open> {
        let tag = start.name().into_inner().to_string();
        let mut attrs = Map::new();
        for attr in start.attributes() {
            let attr = attr.with_context(|| format!("<{tag}>: bad attribute"))?;
            let value = attr
                .normalized_value(XmlVersion::Implicit1_0)
                .with_context(|| format!("<{tag}>: bad attribute value"))?;
            attrs.insert(
                attr.key.into_inner().to_string(),
                Value::from(value.into_owned()),
            );
        }
        Ok(Open {
            tag,
            attrs,
            children: Vec::new(),
            text: String::new(),
            run: String::new(),
        })
    }

    fn flush_run(&mut self) {
        let run = std::mem::take(&mut self.run);
        if !run.trim().is_empty() {
            self.text.push_str(&run);
        }
    }

    fn finish(mut self) -> Value {
        self.flush_run();
        let mut element = Map::new();
        element.insert("tag".into(), Value::from(self.tag));
        element.insert("attrs".into(), Value::Object(self.attrs));
        element.insert("children".into(), Value::Array(self.children));
        if !self.text.is_empty() {
            element.insert("text".into(), Value::from(self.text));
        }
        Value::Object(element)
    }
}

/// Reads an XML document into a tree. See the module docs for the shape.
pub fn tree_from_xml(xml: &str) -> Result<Value> {
    let mut reader = Reader::from_str(xml);
    let mut stack: Vec<Open> = Vec::new();
    let mut root: Option<Value> = None;
    let mut declaration: Option<Value> = None;
    loop {
        let event = reader
            .read_event()
            .with_context(|| format!("reading XML at byte {}", reader.error_position()))?;
        match event {
            Event::Decl(decl) => declaration = Some(read_declaration(&decl)?),
            Event::Start(start) => {
                check_depth(&stack)?;
                if let Some(parent) = stack.last_mut() {
                    parent.flush_run();
                }
                stack.push(Open::new(&start)?);
            }
            Event::Empty(start) => {
                check_depth(&stack)?;
                if let Some(parent) = stack.last_mut() {
                    parent.flush_run();
                }
                attach(&mut stack, &mut root, Open::new(&start)?.finish())?;
            }
            Event::End(_) => {
                let open = stack.pop().context("an end tag without a start tag")?;
                attach(&mut stack, &mut root, open.finish())?;
            }
            Event::Text(text) => push_text(&mut stack, &text.xml10_content())?,
            Event::CData(data) => push_text(&mut stack, &data.xml10_content())?,
            Event::GeneralRef(reference) => push_text(&mut stack, &resolve(&reference)?)?,
            Event::Comment(_) | Event::PI(_) | Event::DocType(_) => {}
            Event::Eof => break,
        }
    }
    if let Some(open) = stack.last() {
        bail!("the XML ends inside <{}>", open.tag);
    }
    let mut root = root.context("the XML has no root element")?;
    if let (Some(declaration), Some(map)) = (declaration, root.as_object_mut()) {
        map.insert("declaration".into(), declaration);
    }
    Ok(root)
}

/// A new element inside the open ones must stay within [`MAX_DEPTH`]. Deeper trees would
/// overflow the stack of the code that walks them, and the input can be untrusted.
fn check_depth(open: &[Open]) -> Result<()> {
    if open.len() >= MAX_DEPTH {
        bail!("the XML nests deeper than {MAX_DEPTH} levels");
    }
    Ok(())
}

fn attach(stack: &mut [Open], root: &mut Option<Value>, element: Value) -> Result<()> {
    match stack.last_mut() {
        Some(parent) => parent.children.push(element),
        None if root.is_some() => bail!("the XML has more than one root element"),
        None => *root = Some(element),
    }
    Ok(())
}

fn push_text(stack: &mut [Open], text: &str) -> Result<()> {
    match stack.last_mut() {
        Some(open) => open.run.push_str(text),
        None if text.trim().is_empty() => {}
        None => bail!("the XML has text outside the root element: {text:?}"),
    }
    Ok(())
}

fn resolve(reference: &BytesRef) -> Result<String> {
    if let Some(c) = reference
        .resolve_char_ref()
        .with_context(|| format!("bad character reference &{};", &**reference))?
    {
        return Ok(c.to_string());
    }
    resolve_predefined_entity(reference)
        .map(str::to_string)
        .with_context(|| format!("unknown entity &{};", &**reference))
}

fn read_declaration(decl: &BytesDecl) -> Result<Value> {
    let mut map = Map::new();
    map.insert(
        "version".into(),
        Value::from(decl.version().context("bad XML declaration")?.into_owned()),
    );
    if let Some(encoding) = decl.encoding() {
        let encoding = encoding.context("bad XML declaration encoding")?;
        map.insert("encoding".into(), Value::from(encoding.into_owned()));
    }
    if let Some(standalone) = decl.standalone() {
        let standalone = standalone.context("bad XML declaration standalone")?;
        map.insert("standalone".into(), Value::from(standalone.into_owned()));
    }
    Ok(Value::Object(map))
}
