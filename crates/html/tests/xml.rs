//! El analizador XML: nombres, entidades de la DTD y lo que corta los documentos hostiles.

#![forbid(unsafe_code)]

use rsm_dom::{Document, Namespace};
use rsm_html::{MAX_XML_DEPTH, XmlError, XmlParser, parse_xml_into};

fn parse(src: &str) -> Result<Document, XmlError> {
    let mut doc = Document::new();
    let root = doc.root();
    parse_xml_into(&mut doc, XmlParser::document(src, root))?;
    Ok(doc)
}

fn text(src: &str) -> String {
    let doc = parse(src).unwrap();
    let root = doc.document_element().unwrap();
    doc.text_content(root)
}

#[test]
fn internal_entities_of_the_dtd_are_expanded_and_external_ones_are_not_loaded() {
    let dtd = "<!DOCTYPE a [ <!-- <!ENTITY c \"no\"> --> <!ENTITY b \"[&c;]\"> <!ENTITY c \"x&amp;&#33;\"> <!ENTITY e SYSTEM \"file:///etc\"> ]>";
    assert_eq!(text(&format!("{dtd}<a t=\"&c;\">&b;</a>")), "[x&!]");
    assert_eq!(parse(&format!("{dtd}<a>&e;</a>")).err().unwrap().message, "entity not defined");
}

#[test]
fn entities_that_grow_without_end_stop_the_parser() {
    let mut dtd = String::from("<!DOCTYPE a [ <!ENTITY e0 \"0123456789012345678901234567890123456789\">");
    for i in 1..8 {
        dtd.push_str(&format!("<!ENTITY e{i} \"{}\">", format!("&e{};", i - 1).repeat(10)));
    }
    dtd.push_str("<!ENTITY s \"&s;\"> ]>");
    assert_eq!(parse(&format!("{dtd}<a>&e7;</a>")).err().unwrap().message, "entity expansion is too large");
    assert_eq!(parse(&format!("{dtd}<a>&s;</a>")).err().unwrap().message, "entity cannot be expanded");
}

#[test]
fn depth_and_namespaces_are_bounded() {
    let deep = "<a>".repeat(MAX_XML_DEPTH + 1);
    assert_eq!(parse(&deep).err().unwrap().message, "excessive depth");
    let declarations: String = (0..2000).map(|i| format!(" xmlns:p{i}=\"u\"")).collect();
    assert_eq!(parse(&format!("<a{declarations}/>")).err().unwrap().message, "too many namespace declarations");
}

#[test]
fn elements_of_other_namespaces_are_not_html() {
    let doc = parse("<a><script xmlns=\"urn:x\"/><b xmlns=\"http://www.w3.org/1999/xhtml\"/></a>").unwrap();
    let root = doc.document_element().unwrap();
    let kinds: Vec<Namespace> = doc.children(root).map(|n| doc.element(n).unwrap().namespace).collect();
    assert_eq!(kinds, [Namespace::Other, Namespace::Html]);
    assert_eq!(doc.element(root).unwrap().namespace, Namespace::Other);
}

#[test]
fn errors_say_where() {
    let e = parse("<a>\r\n <b></c></a>").err().unwrap();
    assert_eq!((e.line, e.column, e.message), (2, 5, "opening and ending tag mismatch"));
    for bad in ["", "<a>", "<a></a><b/>", "x<a/>", "<a b=1/>", "<a b=\"1\" b=\"2\"/>", "<a b=\"<\"/>", "<p:a/>", "<1/>", "<a>&nbsp;</a>"] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}
