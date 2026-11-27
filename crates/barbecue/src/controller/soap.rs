// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! SOAP 1.1 helpers for the SAPControl web service.

use anyhow::{Result, bail};
use quick_xml::Reader;
use quick_xml::events::Event;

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

/// The local name of the first element inside the SOAP `Body`.
pub fn operation(xml: &str) -> Result<String> {
    let mut reader = Reader::from_str(xml);
    let mut in_body = false;
    loop {
        match reader.read_event()? {
            Event::Start(e) | Event::Empty(e) => {
                let name = e.local_name().into_inner().to_string();
                if in_body {
                    return Ok(name);
                }
                in_body = name == "Body";
            }
            Event::Eof => bail!("the SOAP request has no operation in its Body"),
            _ => {}
        }
    }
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
        assert_eq!(operation(xml).unwrap(), "Foo");
        let empty = r#"<s:Envelope xmlns:s="x"><s:Body><Bar/></s:Body></s:Envelope>"#;
        assert_eq!(operation(empty).unwrap(), "Bar");
    }

    #[test]
    fn rejects_a_request_without_operation() {
        assert!(operation("<s:Envelope xmlns:s='x'><s:Body/></s:Envelope>").is_err());
        assert!(operation("not xml").is_err());
    }
}
