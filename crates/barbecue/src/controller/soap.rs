// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! SOAP 1.1 helpers for the SAPControl web service.

use anyhow::{Context, Result};
use barbecue_core::xml::tree_from_xml;
use serde_json::{Map, Value};

const ENVELOPE_OPEN: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8"?>"#,
    r#"<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/""#,
    r#" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/""#,
    r#" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#,
    r#" xmlns:xsd="http://www.w3.org/2001/XMLSchema""#,
    r#" xmlns:SAPControl="urn:SAPControl" xmlns:SAPCCMS="urn:SAPCCMS">"#,
    "<SOAP-ENV:Body>"
);
const ENVELOPE_CLOSE: &str = "</SOAP-ENV:Body></SOAP-ENV:Envelope>";

/// The operation and its fields, for the rules. A leaf child gives its text, and an empty
/// one gives `""`. A child with children gives a map. A repeated name gives a list.
/// Namespace prefixes are dropped, and so are attributes. The body is untrusted:
/// `tree_from_xml` refuses a nesting deeper than `MAX_DEPTH`, which also bounds the recursion
/// of `fields`.
pub fn request(xml: &str) -> Result<(String, Value)> {
    let tree = tree_from_xml(xml)?;
    let element = children(&tree)
        .find(|child| local_name(child) == "Body")
        .and_then(|body| children(body).next())
        .context("the SOAP request has no operation in its Body")?;
    Ok((local_name(element).to_string(), fields(element)))
}

fn children(element: &Value) -> impl Iterator<Item = &Value> {
    element
        .get("children")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn local_name(element: &Value) -> &str {
    let tag = element.get("tag").and_then(Value::as_str).unwrap_or("");
    tag.rsplit(':').next().unwrap_or(tag)
}

fn fields(element: &Value) -> Value {
    let mut map = Map::new();
    for child in children(element) {
        let value = if children(child).next().is_some() {
            fields(child)
        } else {
            child
                .get("text")
                .cloned()
                .unwrap_or_else(|| Value::from(""))
        };
        match map.get_mut(local_name(child)) {
            Some(Value::Array(items)) => items.push(value),
            Some(first) => *first = Value::Array(vec![first.take(), value]),
            None => {
                map.insert(local_name(child).to_string(), value);
            }
        }
    }
    Value::Object(map)
}

/// Wraps a rendered response element in a SOAP 1.1 envelope.
pub fn envelope(element: &str) -> String {
    format!("{ENVELOPE_OPEN}{}{ENVELOPE_CLOSE}", element.trim())
}

pub fn fault(message: &str) -> String {
    let escaped = message
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    envelope(&format!(
        "<SOAP-ENV:Fault><faultcode>SOAP-ENV:Server</faultcode><faultstring>{escaped}</faultstring></SOAP-ENV:Fault>"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_operation() {
        let xml = r#"<s:Envelope xmlns:s="x"><s:Header><h/></s:Header><s:Body><c:Foo xmlns:c="y"><a/></c:Foo></s:Body></s:Envelope>"#;
        assert_eq!(request(xml).unwrap().0, "Foo");
        let empty = r#"<s:Envelope xmlns:s="x"><s:Body><Bar/></s:Body></s:Envelope>"#;
        assert_eq!(request(empty).unwrap().0, "Bar");
    }

    /// Agent v3.2.0 `sapcontrolapi/webservice.go` encodes `StartSystem` like this.
    #[test]
    fn reads_the_fields_of_the_operation() {
        let xml = concat!(
            r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body>"#,
            r#"<StartSystem xmlns="urn:SAPControl"><options>SAPControl-ABAP-INSTANCES</options>"#,
            r#"<waittimeout>300</waittimeout><runlevel></runlevel><note>a &amp; b</note>"#,
            r#"<nested><x>1</x><y/></nested><list>a</list><list>b</list></StartSystem>"#,
            r#"</soap:Body></soap:Envelope>"#
        );
        let (operation, fields) = request(xml).unwrap();
        assert_eq!(operation, "StartSystem");
        assert_eq!(
            fields,
            serde_json::json!({
                "options": "SAPControl-ABAP-INSTANCES",
                "waittimeout": "300",
                "runlevel": "",
                "note": "a & b",
                "nested": {"x": "1", "y": ""},
                "list": ["a", "b"],
            })
        );
        let empty = r#"<s:Envelope xmlns:s="x"><s:Body><Start xmlns="urn:SAPControl"/></s:Body></s:Envelope>"#;
        assert_eq!(
            request(empty).unwrap(),
            ("Start".into(), serde_json::json!({}))
        );
    }

    #[test]
    fn rejects_a_request_without_operation() {
        assert!(request("<s:Envelope xmlns:s='x'><s:Body/></s:Envelope>").is_err());
        assert!(request("not xml").is_err());
    }

    /// The body is untrusted: a deeply nested one is an error, not a stack overflow.
    #[test]
    fn rejects_a_request_nested_too_deep() {
        let depth = 200_000;
        let xml = format!(
            "<s:Envelope xmlns:s='x'><s:Body><Start>{}{}</Start></s:Body></s:Envelope>",
            "<x>".repeat(depth),
            "</x>".repeat(depth)
        );
        assert!(request(&xml).is_err());
    }
}
