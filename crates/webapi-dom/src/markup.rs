//! Serializacion HTML y XML, `DOMParser` y `XMLSerializer`.

use rsm_dom::{Document, Element, Namespace, NodeData, NodeId};
use rsm_html::{XmlExtra, XmlParser, parse_xml_into};
use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::csp::{Trusted, trusted_text};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::domcore;
use rsm_webapi_core::element::HTML_NS;
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::obj::{DocInfo, ObjData};
use std::rc::Rc;

fn is_html_doc(cx: &Cx, n: NodeId) -> bool {
    rsm_webapi_core::document::is_html_document(cx, &cx.doc(), n)
}

/// `innerHTML` (getter).
pub fn serialize_children(cx: &Cx, n: NodeId) -> String {
    if is_html_doc(cx, n) {
        return rsm_html::serialize(&cx.doc(), n);
    }
    let d = cx.doc();
    let holder = d.element(n).and_then(|e| e.template_contents).unwrap_or(n);
    let mut out = String::new();
    for c in d.children(holder) {
        xml_serialize(cx, &d, c, &mut out);
    }
    out
}
/// `outerHTML` (getter).
pub fn serialize_outer(cx: &Cx, n: NodeId) -> String {
    if is_html_doc(cx, n) {
        return rsm_html::serialize_outer(&cx.doc(), n);
    }
    let d = cx.doc();
    let mut out = String::new();
    xml_serialize(cx, &d, n, &mut out);
    out
}

fn esc(s: &str, attr: bool, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            '\t' if attr => out.push_str("&#x9;"),
            '\n' if attr => out.push_str("&#xA;"),
            '\r' if attr => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
}

const VOID: &[&str] =
    &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr", "basefont", "bgsound", "frame", "keygen", "param"];

/// Serializacion XML iterativa con declaraciones de espacio de nombres por defecto.
fn xml_serialize(cx: &Cx, d: &Document, top: NodeId, out: &mut String) {
    enum Step {
        Open(NodeId, Option<String>),
        Close(String),
    }
    let mut stack = vec![Step::Open(top, None)];
    while let Some(step) = stack.pop() {
        match step {
            Step::Close(s) => out.push_str(&s),
            Step::Open(n, inherited) => match d.get(n).map(|x| &x.data) {
                Some(NodeData::Element(e)) => {
                    let ns = rsm_webapi_core::element::namespace_uri(cx, d, n);
                    let prefix = rsm_webapi_core::element::prefix_of(cx, d, n);
                    let q = match &prefix {
                        Some(p) => format!("{p}:{}", e.name),
                        None => e.name.as_str().to_string(),
                    };
                    out.push('<');
                    out.push_str(&q);
                    let declared = e.attributes.iter().any(|a| a.prefix.is_none() && a.name == *"xmlns");
                    if prefix.is_none() && ns != inherited && !declared {
                        out.push_str(" xmlns=\"");
                        esc(ns.as_deref().unwrap_or(""), true, out);
                        out.push('"');
                    }
                    if let Some(p) = &prefix
                        && !e.attributes.iter().any(|a| a.prefix.is_some_and(|x| x == *"xmlns") && a.name == **p)
                    {
                        out.push_str(&format!(" xmlns:{p}=\""));
                        esc(ns.as_deref().unwrap_or(""), true, out);
                        out.push('"');
                    }
                    for a in &e.attributes {
                        out.push(' ');
                        if let Some(p) = a.prefix {
                            out.push_str(&p.as_str());
                            out.push(':');
                        } else if let Some(ans) = a.namespace {
                            let p = if ans == *rsm_dom::XLINK_NAMESPACE {
                                "xlink"
                            } else if ans == *rsm_dom::XML_NAMESPACE {
                                "xml"
                            } else {
                                "ns1"
                            };
                            out.push_str(p);
                            out.push(':');
                        }
                        out.push_str(&a.name.as_str());
                        out.push_str("=\"");
                        esc(&a.value, true, out);
                        out.push('"');
                    }
                    let holder = e.template_contents.unwrap_or(n);
                    let kids: Vec<NodeId> = d.children(holder).collect();
                    let html = ns.as_deref() == Some(HTML_NS);
                    if kids.is_empty() {
                        if html && VOID.contains(&&*e.name.as_str()) {
                            out.push_str(" />");
                        } else if html {
                            out.push_str(&format!("></{q}>"));
                        } else {
                            out.push_str("/>");
                        }
                        continue;
                    }
                    out.push('>');
                    stack.push(Step::Close(format!("</{q}>")));
                    for k in kids.into_iter().rev() {
                        stack.push(Step::Open(k, if prefix.is_none() { ns.clone() } else { inherited.clone() }));
                    }
                }
                Some(NodeData::Text(t)) => esc(t, false, out),
                Some(NodeData::Comment(c)) => {
                    out.push_str("<!--");
                    out.push_str(c);
                    out.push_str("-->");
                }
                Some(NodeData::ProcessingInstruction { target, data }) => {
                    out.push_str("<?");
                    out.push_str(target);
                    out.push(' ');
                    out.push_str(data);
                    out.push_str("?>");
                }
                Some(NodeData::Doctype { name, public_id, system_id }) => {
                    out.push_str("<!DOCTYPE ");
                    out.push_str(name);
                    if !public_id.is_empty() {
                        out.push_str(&format!(" PUBLIC \"{public_id}\""));
                    }
                    if !system_id.is_empty() {
                        if public_id.is_empty() {
                            out.push_str(" SYSTEM");
                        }
                        out.push_str(&format!(" \"{system_id}\""));
                    }
                    out.push('>');
                }
                Some(NodeData::Document | NodeData::DocumentFragment) => {
                    let kids: Vec<NodeId> = d.children(n).collect();
                    for k in kids.into_iter().rev() {
                        stack.push(Step::Open(k, inherited.clone()));
                    }
                }
                None => {}
            },
        }
    }
}

// ---- analizador XML (`rsm_html::XmlParser`) ----

/// Lo que de los elementos analizados no cabe en el arbol.
fn apply_extras(cx: &Cx, extras: Vec<XmlExtra>) {
    let mut s = cx.s.borrow_mut();
    for e in extras {
        let x = s.node_extra.entry(e.node).or_default();
        x.other_ns = e.namespace;
        x.prefix = e.prefix;
    }
}

/// Fragmento XML para `innerHTML` en documentos XML.
pub fn parse_xml_fragment(cx: &Cx, rt: &mut Runtime, context: NodeId, markup: &str) -> Res<NodeId> {
    let ns = rsm_webapi_core::element::namespace_uri(cx, &cx.doc(), context);
    let scope: Vec<(&str, &str)> = ns.iter().map(|ns| ("", ns.as_str())).collect();
    let frag = cx.doc_mut().create(NodeData::DocumentFragment);
    let r = parse_xml_into(&mut cx.doc_mut(), XmlParser::fragment(markup, frag, &scope));
    match r {
        Ok(extras) => {
            apply_extras(cx, extras);
            Ok(frag)
        }
        Err(_) => {
            cx.doc_mut().free_subtree(frag);
            Err(dom_err(cx, rt, "SyntaxError", "The provided markup is invalid XML."))
        }
    }
}

/// Copia un documento analizado aparte dentro del arbol de la ventana.
fn import_document(cx: &Cx, src: &Document, info: DocInfo) -> NodeId {
    let doc = cx.doc_mut().create(NodeData::Document);
    domcore::copy_children(cx, src, doc);
    let mut s = cx.s.borrow_mut();
    s.docs.insert(doc, info);
    s.pending_free.push(doc);
    doc
}

/// Un documento HTML nuevo a partir de `text`; con `shadows`, admite raices de sombra declarativas.
pub(crate) fn parse_html(cx: &Cx, text: &str, url: String, shadows: bool) -> NodeId {
    let options = rsm_html::ParserOptions { scripting: false, declarative_shadow: shadows, ..Default::default() };
    let src = rsm_html::parse_document(text, options);
    let quirks = src.quirks_mode == rsm_dom::QuirksMode::Quirks;
    let doc = import_document(cx, &src, DocInfo { html: true, content_type: "text/html".into(), url: url.into(), quirks });
    // Los scripts de estos documentos nunca se ejecutan.
    rsm_webapi_core::element::mark_scripts_started(cx, doc);
    doc
}

pub fn parse_from_string(cx: &Cx, rt: &mut Runtime, text: &str, ty: &str) -> Res<NodeId> {
    if text.len() > rsm_webapi_core::limits::MAX_MARKUP_BYTES {
        return Err(dom_err(cx, rt, "QuotaExceededError", "Markup too large."));
    }
    domcore::check_capacity(cx, rt, text.len() / 2 + 8)?;
    let url = cx.page.borrow().url.as_str().to_string();
    match ty {
        "text/html" => Ok(parse_html(cx, text, url, false)),
        "text/xml" | "application/xml" | "application/xhtml+xml" | "image/svg+xml" => {
            let doc = rsm_webapi_core::document::new_document(cx, rt, DocInfo { html: false, content_type: ty.into(), url: url.into(), quirks: false })?;
            let r = parse_xml_into(&mut cx.doc_mut(), XmlParser::document(text, doc));
            match r {
                Ok(extras) => apply_extras(cx, extras),
                Err(_) => {
                    // Documento con <parsererror>.
                    let kids: Vec<NodeId> = cx.doc().children(doc).collect();
                    for k in kids {
                        cx.doc_mut().free_subtree(k);
                    }
                    let el = cx.doc_mut().create(NodeData::Element(Element::new(Namespace::Html, "parsererror")));
                    let t = cx.doc_mut().create_text("This page contains the following errors: invalid XML");
                    let _ = cx.doc_mut().append(el, t);
                    let _ = cx.doc_mut().append(doc, el);
                    cx.s.borrow_mut().node_extra.entry(el).or_default().other_ns = Some("http://www.mozilla.org/newlayout/xml/parsererror.xml".into());
                }
            }
            Ok(doc)
        }
        _ => Err(cx.type_error(
            rt,
            &format!("Failed to execute 'parseFromString' on 'DOMParser': The provided value '{ty}' is not a valid enum value of type DOMParserSupportedType."),
        )),
    }
}

pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "DOMParser")
        .ctor(|cx, rt, call| {
            let c = cx.c().get("DOMParser");
            cx.new_obj_for(rt, call, c, ObjData::Plain)
        })
        .method("parseFromString", 2, |cx, rt, call| {
            need(cx, rt, call, 2, "parseFromString")?;
            let text = trusted_text(cx, rt, call.arg(0), Trusted::Html, "DOMParser parseFromString")?;
            let ty = arg_str(cx, rt, call, 1)?;
            let doc = parse_from_string(cx, rt, &text, &ty)?;
            cx.wrap(rt, doc)
        })
        .obj(rt, reg);
    Cls::new(cx, "XMLSerializer")
        .ctor(|cx, rt, call| {
            let c = cx.c().get("XMLSerializer");
            cx.new_obj_for(rt, call, c, ObjData::Plain)
        })
        .method("serializeToString", 1, |cx, rt, call| {
            if let Some(a) = rsm_webapi_core::attrs::attr_of(cx, rt, call.arg(0)) {
                let v = rsm_webapi_core::attrs::attr_value(cx, a);
                let mut out = String::new();
                esc(&v, false, &mut out);
                return sv(rt, &out);
            }
            let n = rsm_webapi_core::node::arg_node(cx, rt, call, 0, "serializeToString")?;
            let d = cx.doc();
            let mut out = String::new();
            // En documentos HTML los elementos HTML heredan el espacio XHTML.
            xml_serialize(cx, &d, n, &mut out);
            drop(d);
            sv(rt, &out)
        })
        .obj(rt, reg);
    let _ = Value::UNDEFINED;
    Ok(())
}
