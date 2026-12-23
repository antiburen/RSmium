//! Serializacion HTML y XML, analizador XML propio, `DOMParser` y
//! `XMLSerializer`.

use rsm_dom::{Atom, Attribute, Document, Element, Namespace, NodeData, NodeId, ShadowRoot};
use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::domcore;
use rsm_webapi_core::element::{HTML_NS, MATHML_NS, SVG_NS};
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::obj::{DocInfo, ObjData};
use std::rc::Rc;

/// Profundidad maxima del analizador XML.
pub const MAX_XML_DEPTH: usize = 512;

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

// ---- analizador XML ----

struct XmlErr;

fn decode_entities(s: &str) -> Result<String, XmlErr> {
    if !s.contains('&') {
        return Ok(s.to_string());
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let end = after.find(';').ok_or(XmlErr)?;
        let ent = &after[..end];
        match ent {
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "amp" => out.push('&'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => {
                let code = if let Some(h) = ent.strip_prefix("#x") {
                    u32::from_str_radix(h, 16).map_err(|_| XmlErr)?
                } else if let Some(dd) = ent.strip_prefix('#') {
                    dd.parse::<u32>().map_err(|_| XmlErr)?
                } else {
                    return Err(XmlErr);
                };
                out.push(char::from_u32(code).filter(|&c| c != '\0').ok_or(XmlErr)?);
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn name_end(s: &str) -> usize {
    s.find(|c: char| c.is_whitespace() || matches!(c, '>' | '/' | '=' | '?')).unwrap_or(s.len())
}

/// Analiza XML dentro de `parent` (documento o fragmento). `scopes` son los
/// espacios de nombres heredados: (prefijo, uri).
fn parse_xml_into(
    cx: &Cx,
    d: &mut Document,
    parent: NodeId,
    src: &str,
    inherited: Vec<(String, String)>,
    is_document: bool,
) -> Result<Vec<(NodeId, Option<Rc<str>>, Option<Rc<str>>)>, XmlErr> {
    let mut extras = Vec::new();
    let mut stack: Vec<(NodeId, String, Vec<(String, String)>)> = vec![(parent, String::new(), inherited)];
    let mut s = src;
    let mut seen_root = false;
    let _ = cx;
    while !s.is_empty() {
        if let Some(rest) = s.strip_prefix("<!--") {
            let end = rest.find("-->").ok_or(XmlErr)?;
            let c = d.create(NodeData::Comment(rest[..end].to_string()));
            d.append(stack.last().ok_or(XmlErr)?.0, c).map_err(|_| XmlErr)?;
            s = &rest[end + 3..];
        } else if let Some(rest) = s.strip_prefix("<![CDATA[") {
            if stack.len() == 1 && is_document {
                return Err(XmlErr);
            }
            let end = rest.find("]]>").ok_or(XmlErr)?;
            let t = d.create(NodeData::Text(rest[..end].to_string()));
            d.append(stack.last().ok_or(XmlErr)?.0, t).map_err(|_| XmlErr)?;
            s = &rest[end + 3..];
        } else if let Some(rest) = s.strip_prefix("<!DOCTYPE") {
            // Se ignora el subconjunto interno; solo se guarda el nombre.
            let mut depth = 0i32;
            let mut end = None;
            for (i, ch) in rest.char_indices() {
                match ch {
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    '>' if depth <= 0 => {
                        end = Some(i);
                        break;
                    }
                    _ => {}
                }
            }
            let end = end.ok_or(XmlErr)?;
            let body = rest[..end].trim();
            let name = &body[..name_end(body)];
            let dt = d.create(NodeData::Doctype { name: name.into(), public_id: "".into(), system_id: "".into() });
            d.append(parent, dt).map_err(|_| XmlErr)?;
            s = &rest[end + 1..];
        } else if let Some(rest) = s.strip_prefix("<?") {
            let end = rest.find("?>").ok_or(XmlErr)?;
            let body = &rest[..end];
            let target = &body[..name_end(body)];
            if !target.eq_ignore_ascii_case("xml") {
                let pi = d.create(NodeData::ProcessingInstruction { target: target.into(), data: body[target.len()..].trim_start().into() });
                d.append(stack.last().ok_or(XmlErr)?.0, pi).map_err(|_| XmlErr)?;
            }
            s = &rest[end + 2..];
        } else if let Some(rest) = s.strip_prefix("</") {
            let end = rest.find('>').ok_or(XmlErr)?;
            let name = rest[..end].trim();
            let (_, open, _) = stack.pop().ok_or(XmlErr)?;
            if stack.is_empty() || open != name {
                return Err(XmlErr);
            }
            s = &rest[end + 1..];
        } else if let Some(rest) = s.strip_prefix('<') {
            if stack.len() > MAX_XML_DEPTH {
                return Err(XmlErr);
            }
            if stack.len() == 1 && is_document {
                if seen_root {
                    return Err(XmlErr);
                }
                seen_root = true;
            }
            let ne = name_end(rest);
            let qname = &rest[..ne];
            if qname.is_empty() {
                return Err(XmlErr);
            }
            let mut r = &rest[ne..];
            let mut attrs: Vec<(String, String)> = Vec::new();
            let self_close;
            loop {
                r = r.trim_start();
                if let Some(x) = r.strip_prefix("/>") {
                    self_close = true;
                    r = x;
                    break;
                }
                if let Some(x) = r.strip_prefix('>') {
                    self_close = false;
                    r = x;
                    break;
                }
                let an_end = name_end(r);
                let an = &r[..an_end];
                if an.is_empty() {
                    return Err(XmlErr);
                }
                let x = r[an_end..].trim_start().strip_prefix('=').ok_or(XmlErr)?.trim_start();
                let q = x.chars().next().ok_or(XmlErr)?;
                if q != '"' && q != '\'' {
                    return Err(XmlErr);
                }
                let close = x[1..].find(q).ok_or(XmlErr)?;
                let raw = &x[1..1 + close];
                if raw.contains('<') || attrs.iter().any(|a| a.0 == an) {
                    return Err(XmlErr);
                }
                attrs.push((an.to_string(), decode_entities(raw)?));
                r = &x[close + 2..];
            }
            let mut scope = stack.last().map(|x| x.2.clone()).unwrap_or_default();
            for (k, v) in &attrs {
                if k == "xmlns" {
                    scope.push((String::new(), v.clone()));
                } else if let Some(p) = k.strip_prefix("xmlns:") {
                    scope.push((p.to_string(), v.clone()));
                }
            }
            let lookup = |p: &str| -> Option<String> { scope.iter().rev().find(|x| x.0 == p).map(|x| x.1.clone()).filter(|u| !u.is_empty()) };
            let (prefix, local) = match qname.split_once(':') {
                Some((p, l)) => (Some(p), l),
                None => (None, qname),
            };
            let ns = match prefix {
                Some("xml") => Some(rsm_dom::XML_NAMESPACE.to_string()),
                Some(p) => Some(lookup(p).ok_or(XmlErr)?),
                None => lookup(""),
            };
            let (space, other) = match ns.as_deref() {
                Some(HTML_NS) => (Namespace::Html, None),
                Some(SVG_NS) => (Namespace::Svg, None),
                Some(MATHML_NS) => (Namespace::MathMl, None),
                Some(o) => (Namespace::Html, Some(Rc::<str>::from(o))),
                None => (Namespace::Html, Some(Rc::<str>::from(""))),
            };
            let mut el = Element::new(space, local);
            for (k, v) in &attrs {
                let (ap, al) = match k.split_once(':') {
                    Some((p, l)) => (Some(p), l),
                    None => (None, k.as_str()),
                };
                let ans = match ap {
                    Some("xmlns") => Some(rsm_dom::XMLNS_NAMESPACE.to_string()),
                    None if al == "xmlns" => Some(rsm_dom::XMLNS_NAMESPACE.to_string()),
                    Some("xml") => Some(rsm_dom::XML_NAMESPACE.to_string()),
                    Some(p) => Some(lookup(p).ok_or(XmlErr)?),
                    None => None,
                };
                el.attributes.push(Attribute {
                    namespace: ans.as_deref().map(Atom::new),
                    prefix: ap.map(Atom::new),
                    name: Atom::new(al),
                    value: v.as_str().into(),
                });
            }
            let id = d.create(NodeData::Element(el));
            if other.is_some() || prefix.is_some() {
                extras.push((id, other, prefix.map(Rc::from)));
            }
            d.append(stack.last().ok_or(XmlErr)?.0, id).map_err(|_| XmlErr)?;
            if !self_close {
                stack.push((id, qname.to_string(), scope));
            }
            s = r;
        } else {
            let end = s.find('<').unwrap_or(s.len());
            let text = &s[..end];
            if stack.len() == 1 && is_document {
                if !text.trim().is_empty() {
                    return Err(XmlErr);
                }
            } else if !text.is_empty() {
                let t = d.create(NodeData::Text(decode_entities(text)?));
                d.append(stack.last().ok_or(XmlErr)?.0, t).map_err(|_| XmlErr)?;
            }
            s = &s[end..];
        }
    }
    if stack.len() != 1 || (is_document && !seen_root) {
        return Err(XmlErr);
    }
    Ok(extras)
}

fn apply_extras(cx: &Cx, extras: Vec<(NodeId, Option<Rc<str>>, Option<Rc<str>>)>) {
    let mut s = cx.s.borrow_mut();
    for (n, ns, p) in extras {
        let x = s.node_extra.entry(n).or_default();
        x.other_ns = ns;
        x.prefix = p;
    }
}

/// Fragmento XML para `innerHTML` en documentos XML.
pub fn parse_xml_fragment(cx: &Cx, rt: &mut Runtime, context: NodeId, markup: &str) -> Res<NodeId> {
    let mut scope = Vec::new();
    if let Some(ns) = rsm_webapi_core::element::namespace_uri(cx, &cx.doc(), context) {
        scope.push((String::new(), ns));
    }
    let frag = cx.doc_mut().create(NodeData::DocumentFragment);
    let r = {
        let mut d = cx.doc_mut();
        parse_xml_into(cx, &mut d, frag, markup, scope, false)
    };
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
    let mut d = cx.doc_mut();
    let doc = d.create(NodeData::Document);
    let mut templates = Vec::new();
    let mut stack = vec![(src.root(), doc)];
    while let Some((s, t)) = stack.pop() {
        let kids: Vec<NodeId> = src.children(s).collect();
        for k in kids {
            let mut data = src.get(k).map(|x| x.data.clone()).unwrap_or(NodeData::DocumentFragment);
            let tc = if let NodeData::Element(e) = &mut data { e.template_contents.take() } else { None };
            let c = d.create(data);
            let _ = d.append(t, c);
            // Las raices de sombra declarativas (`parseHTMLUnsafe`).
            if let Some(from) = src.shadow_root(k)
                && let Some(i) = src.shadow_info(from)
            {
                let mut info = ShadowRoot::new(c, i.mode);
                (info.delegates_focus, info.manual, info.clonable, info.serializable, info.declarative) =
                    (i.delegates_focus, i.manual, i.clonable, i.serializable, i.declarative);
                if let Some(to) = d.attach_shadow(c, info) {
                    stack.push((from, to));
                }
            }
            if let Some(content) = tc {
                let f = d.create(NodeData::DocumentFragment);
                if let Some(e) = d.element_mut(c) {
                    e.template_contents = Some(f);
                }
                templates.push((f, c));
                stack.push((content, f));
            }
            stack.push((k, c));
        }
    }
    drop(d);
    let mut s = cx.s.borrow_mut();
    for (f, t) in templates {
        s.template_of.insert(f, t);
    }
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

fn parse_from_string(cx: &Cx, rt: &mut Runtime, text: &str, ty: &str) -> Res<NodeId> {
    if text.len() > rsm_webapi_core::limits::MAX_MARKUP_BYTES {
        return Err(dom_err(cx, rt, "QuotaExceededError", "Markup too large."));
    }
    domcore::check_capacity(cx, rt, text.len() / 2 + 8)?;
    let url = cx.page.borrow().url.as_str().to_string();
    match ty {
        "text/html" => Ok(parse_html(cx, text, url, false)),
        "text/xml" | "application/xml" | "application/xhtml+xml" | "image/svg+xml" => {
            let doc = rsm_webapi_core::document::new_document(cx, rt, DocInfo { html: false, content_type: ty.into(), url: url.into(), quirks: false })?;
            let r = {
                let mut d = cx.doc_mut();
                parse_xml_into(cx, &mut d, doc, text, Vec::new(), true)
            };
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
            let text = arg_str(cx, rt, call, 0)?;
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
