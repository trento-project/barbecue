// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

use barbecue_core::xml::{MAX_DEPTH, tree_from_xml, xml_from_tree};
use serde_json::{Value, json};

fn element(tag: &str, attrs: Value, children: Vec<Value>) -> Value {
    json!({"tag": tag, "attrs": attrs, "children": children})
}

fn with_text(mut element: Value, text: &str) -> Value {
    element["text"] = json!(text);
    element
}

/// A small CIB: two property sets with the same tag, nvpairs, and a status section.
fn cib() -> Value {
    element(
        "cib",
        json!({"epoch": "12", "admin_epoch": "0", "validate-with": "pacemaker-3.9"}),
        vec![
            element(
                "configuration",
                json!({}),
                vec![element(
                    "crm_config",
                    json!({}),
                    vec![
                        element("cluster_property_set", json!({"id": "other"}), vec![]),
                        element(
                            "cluster_property_set",
                            json!({"id": "cib-bootstrap-options"}),
                            vec![
                                element(
                                    "nvpair",
                                    json!({"id": "o1", "name": "stonith-enabled", "value": "true"}),
                                    vec![],
                                ),
                                element(
                                    "nvpair",
                                    json!({"id": "o2", "name": "maintenance-mode", "value": "false"}),
                                    vec![],
                                ),
                            ],
                        ),
                    ],
                )],
            ),
            element("status", json!({}), vec![]),
        ],
    )
}

#[test]
fn xml_from_tree_sorts_attributes_and_escapes_values() {
    let tree = element(
        "cib",
        json!({"z": "1", "a": "x<&>\"'"}),
        vec![element(
            "configuration",
            json!({}),
            vec![
                element("b", json!({}), vec![]),
                with_text(element("a", json!({}), vec![]), "1 < 2 & 3 > 2"),
            ],
        )],
    );
    assert_eq!(
        xml_from_tree(&tree).unwrap(),
        concat!(
            "<cib a=\"x&lt;&amp;&gt;&quot;&apos;\" z=\"1\">\n",
            "  <configuration>\n",
            "    <b/>\n",
            "    <a>1 &lt; 2 &amp; 3 &gt; 2</a>\n",
            "  </configuration>\n",
            "</cib>"
        )
    );
}

#[test]
fn xml_from_tree_keeps_child_order() {
    let xml = xml_from_tree(&cib()).unwrap();
    let other = xml.find(r#"id="other""#).unwrap();
    let bootstrap = xml.find(r#"id="cib-bootstrap-options""#).unwrap();
    let stonith = xml.find("stonith-enabled").unwrap();
    let maintenance = xml.find("maintenance-mode").unwrap();
    let status = xml.find("<status/>").unwrap();
    assert!(
        other < bootstrap && bootstrap < stonith && stonith < maintenance && maintenance < status
    );
}

#[test]
fn xml_from_tree_writes_scalar_attributes_as_text() {
    let tree = json!({"tag": "node", "attrs": {"online": true, "id": 1}});
    assert_eq!(
        xml_from_tree(&tree).unwrap(),
        r#"<node id="1" online="true"/>"#
    );
}

#[test]
fn xml_from_tree_writes_the_declaration_of_the_root() {
    let tree = json!({
        "tag": "pacemaker-result",
        "declaration": {"version": "1.0", "encoding": "UTF-8"},
        "attrs": {"api-version": "2.30"},
        "children": [],
    });
    assert_eq!(
        xml_from_tree(&tree).unwrap(),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<pacemaker-result api-version=\"2.30\"/>"
    );
}

#[test]
fn xml_from_tree_rejects_trees_that_are_not_elements() {
    let cases = [
        json!("text"),
        json!({"attrs": {}}),
        json!({"tag": "a", "children": ["text"]}),
        json!({"tag": "a", "attrs": {"k": {"nested": 1}}}),
        json!({"tag": "a", "attrs": {}, "unknown": 1}),
        json!({"tag": "a", "children": [{"tag": "b", "declaration": {"version": "1.0"}}]}),
    ];
    for tree in cases {
        assert!(xml_from_tree(&tree).is_err(), "{tree}");
    }
}

#[test]
fn tree_from_xml_keeps_child_order_and_unescapes() {
    let xml = r#"<?xml version="1.0"?>
<!-- crm_mon output -->
<crm_mon version="2.1.5">
  <nodes>
    <node name="node02" online="true"/>
    <node name="node01" online="false"></node>
  </nodes>
  <note a="&lt;x&gt; &amp; &quot;y&quot;">5 &lt; 6 &amp;&#32;<![CDATA[<raw>]]></note>
</crm_mon>
"#;
    let expected = json!({
        "tag": "crm_mon",
        "declaration": {"version": "1.0"},
        "attrs": {"version": "2.1.5"},
        "children": [
            {"tag": "nodes", "attrs": {}, "children": [
                {"tag": "node", "attrs": {"name": "node02", "online": "true"}, "children": []},
                {"tag": "node", "attrs": {"name": "node01", "online": "false"}, "children": []},
            ]},
            {"tag": "note", "attrs": {"a": "<x> & \"y\""}, "children": [], "text": "5 < 6 & <raw>"},
        ],
    });
    assert_eq!(tree_from_xml(xml).unwrap(), expected);
}

#[test]
fn tree_from_xml_drops_whitespace_between_elements_only() {
    let tree = tree_from_xml("<a>\n  <b>  keep me  </b>\n  <c>\n  </c>\n</a>").unwrap();
    assert_eq!(
        tree,
        json!({"tag": "a", "attrs": {}, "children": [
            {"tag": "b", "attrs": {}, "children": [], "text": "  keep me  "},
            {"tag": "c", "attrs": {}, "children": []},
        ]})
    );
}

#[test]
fn tree_from_xml_rejects_bad_documents() {
    for xml in ["", "not xml", "<a><b></a>", "<a/><b/>", "<a>", "text<a/>"] {
        assert!(tree_from_xml(xml).is_err(), "{xml:?}");
    }
}

#[test]
fn trees_survive_a_round_trip() {
    let trees = [
        cib(),
        element("empty", json!({}), vec![]),
        json!({
            "tag": "pacemaker-result",
            "declaration": {"version": "1.0", "encoding": "UTF-8", "standalone": "yes"},
            "attrs": {"api-version": "2.30", "request": "crm_mon -X --inactive"},
            "children": [element("summary", json!({}), vec![])],
        }),
        with_text(
            element(
                "SAPControl:GetProcessListResponse",
                json!({"xmlns:SAPControl": "urn:SAPControl"}),
                vec![],
            ),
            "line one\nline two\r\n\ttabbed & <escaped> \"quoted\" 'single' é ✓",
        ),
        element(
            "attrs",
            json!({"multi": "a\nb\tc\r\nd", "quotes": "\"'", "unicode": "ünï ✓", "empty": ""}),
            vec![],
        ),
        with_text(
            element(
                "mixed",
                json!({}),
                vec![with_text(element("b", json!({}), vec![]), "inner")],
            ),
            "  leading text  ",
        ),
    ];
    for tree in trees {
        let xml = xml_from_tree(&tree).unwrap();
        assert_eq!(tree_from_xml(&xml).unwrap(), tree, "{xml}");
    }
}

#[test]
fn documents_survive_a_round_trip_as_trees() {
    let xml = r#"<cib epoch="1"><configuration><nodes><node id="1" uname="node01"/></nodes></configuration><status/></cib>"#;
    let tree = tree_from_xml(xml).unwrap();
    assert_eq!(tree_from_xml(&xml_from_tree(&tree).unwrap()).unwrap(), tree);
}

/// `levels` nested `<a>` elements. The innermost one is empty (`<a/>`) when `empty` is set.
fn nested(levels: usize, empty: bool) -> String {
    if empty {
        format!(
            "{}<a/>{}",
            "<a>".repeat(levels - 1),
            "</a>".repeat(levels - 1)
        )
    } else {
        format!("{}{}", "<a>".repeat(levels), "</a>".repeat(levels))
    }
}

#[test]
fn tree_from_xml_bounds_the_nesting_depth() {
    let limit = format!("{MAX_DEPTH} levels");
    for empty in [false, true] {
        assert!(tree_from_xml(&nested(MAX_DEPTH, empty)).is_ok());
        let error = format!(
            "{:#}",
            tree_from_xml(&nested(MAX_DEPTH + 1, empty)).unwrap_err()
        );
        assert!(error.contains(&limit), "{error}");
    }
    // Untrusted input far deeper than that is an error too, not a stack overflow.
    assert!(tree_from_xml(&nested(200_000, false)).is_err());
}

#[test]
fn xml_from_tree_bounds_the_nesting_depth() {
    let mut tree = json!({"tag": "a"});
    for _ in 1..MAX_DEPTH {
        tree = json!({"tag": "a", "children": [tree]});
    }
    assert!(xml_from_tree(&tree).is_ok());
    let deeper = json!({"tag": "a", "children": [tree]});
    let error = format!("{:#}", xml_from_tree(&deeper).unwrap_err());
    assert!(error.contains(&format!("{MAX_DEPTH} levels")), "{error}");
}
