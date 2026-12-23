//! `Document`, `HTMLDocument`, `XMLDocument` y `DOMImplementation`.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::domcore::{self, is_document};
use crate::element::arg_text;
use crate::exc::dom_err;
use crate::node::{arg_node, this_node};
use crate::obj::DocInfo;
use rsm_dom::{Document, Namespace, NodeData, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

/// Documento al que pertenece un nodo (el propio si es un documento).
pub(crate) fn doc_of(cx: &Cx, d: &Document, n: NodeId) -> NodeId {
    if is_document(d, n) {
        return n;
    }
    let mut top = n;
    while let Some(p) = d.get(top).and_then(|x| x.parent()) {
        top = p;
    }
    if is_document(d, top) {
        return top;
    }
    if let Ok(s) = cx.s.try_borrow() {
        if let Some(&t) = s.template_of.get(&top) {
            return doc_of_simple(d, &s, t);
        }
        if let Some(&o) = s.owner_doc.get(&top) {
            return o;
        }
    }
    d.root()
}
fn doc_of_simple(d: &Document, s: &crate::cx::State, n: NodeId) -> NodeId {
    let mut top = n;
    while let Some(p) = d.get(top).and_then(|x| x.parent()) {
        top = p;
    }
    if is_document(d, top) {
        return top;
    }
    s.owner_doc.get(&top).copied().unwrap_or_else(|| d.root())
}

/// El nodo pertenece a un documento HTML.
pub fn is_html_document(cx: &Cx, d: &Document, n: NodeId) -> bool {
    let doc = doc_of(cx, d, n);
    if doc == d.root() {
        return cx.page.try_borrow().map_or(true, |p| p.content_type == "text/html" || !p.content_type.contains("xml"));
    }
    cx.s.try_borrow().ok().and_then(|s| s.docs.get(&doc).map(|i| i.html)).unwrap_or(true)
}

/// `document.domain = v`. Los origenes van cada uno en su agente, como en Chrome: se comprueba
/// que se pueda pedir y no se relaja nada.
fn set_domain(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    let value = arg_str(cx, rt, call, 0)?;
    let origin = cx.page.borrow().origin();
    if doc == cx.doc().root() && domain_allows(&origin, &value) {
        return UNDEF;
    }
    let value: String = value.chars().take(64).collect();
    Err(dom_err(cx, rt, "SecurityError", &format!("Failed to set the 'domain' property on 'Document': '{value}' is not a suffix of the document's domain.")))
}

/// `value` es el host de `origin` o un sufijo suyo que aun tiene su dominio registrable
/// (HTML, "is a registrable domain suffix of or is equal to").
fn domain_allows(origin: &rsm_url::Origin, value: &str) -> bool {
    let (Some(own), Ok(given)) = (origin.host(), rsm_url::Host::parse(value, false)) else { return false };
    if *own == given {
        return true;
    }
    let rsm_url::Host::Domain(domain) = &given else { return false };
    let registrable = rsm_url::Url::parse(&format!("http://{domain}/")).ok().and_then(|u| u.origin().registrable_domain().map(str::to_string));
    registrable.is_some() && registrable.as_deref() == origin.registrable_domain() && own.to_string().ends_with(&format!(".{domain}"))
}

#[doc(hidden)] // interno de rsm-webapi
pub fn this_doc(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<NodeId> {
    let n = this_node(cx, rt, call)?;
    if !is_document(&cx.doc(), n) {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    Ok(n)
}

/// Crea un documento secundario vacio.
pub fn new_document(cx: &Cx, rt: &mut Runtime, info: DocInfo) -> Res<NodeId> {
    domcore::check_capacity(cx, rt, 1)?;
    let n = cx.doc_mut().create(NodeData::Document);
    cx.s.borrow_mut().docs.insert(n, info);
    cx.s.borrow_mut().pending_free.push(n);
    Ok(n)
}

fn document_element(d: &Document, doc: NodeId) -> Option<NodeId> {
    d.children(doc).find(|&c| d.element(c).is_some())
}
/// `<body>` o `<frameset>` hijo del `<html>`.
#[doc(hidden)] // interno de rsm-webapi
pub fn body_of(d: &Document, doc: NodeId) -> Option<NodeId> {
    let html = document_element(d, doc).filter(|&h| d.element(h).is_some_and(|e| e.is_html("html")))?;
    d.children(html).find(|&c| d.element(c).is_some_and(|e| e.is_html("body") || e.is_html("frameset")))
}
pub(crate) fn head_of(d: &Document, doc: NodeId) -> Option<NodeId> {
    let html = document_element(d, doc).filter(|&h| d.element(h).is_some_and(|e| e.is_html("html")))?;
    d.children(html).find(|&c| d.element(c).is_some_and(|e| e.is_html("head")))
}

fn is_svg(d: &Document, n: NodeId, name: &str) -> bool {
    d.element(n).is_some_and(|e| e.namespace == Namespace::Svg && *e.name.as_str() == *name)
}

/// `document.title` (getter).
pub(crate) fn title_of(cx: &Cx, d: &Document, doc: NodeId) -> String {
    let t = match document_element(d, doc).filter(|&r| is_svg(d, r, "svg")) {
        Some(r) => d.children(r).find(|&c| is_svg(d, c, "title")),
        None => d.descendants(doc).find(|&n| d.element(n).is_some_and(|e| e.is_html("title")) && crate::element::is_html_element(cx, d, n)),
    };
    let raw = t.map(|t| domcore::child_text(d, t)).unwrap_or_default();
    raw.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

fn set_title(cx: &Cx, rt: &mut Runtime, doc: NodeId, v: &str) -> Res<()> {
    let (el, parent, svg) = {
        let d = cx.doc();
        // En un documento SVG, el titulo es un `<title>` hijo de la raiz.
        match document_element(&d, doc).filter(|&r| is_svg(&d, r, "svg")) {
            Some(r) => (d.children(r).find(|&c| is_svg(&d, c, "title")), Some(r), true),
            None => (d.descendants(doc).find(|&n| d.element(n).is_some_and(|e| e.is_html("title"))), head_of(&d, doc), false),
        }
    };
    let el = match el {
        Some(e) => e,
        None => {
            let Some(p) = parent else { return Ok(()) };
            let t = domcore::create_element(cx, rt, if svg { Namespace::Svg } else { Namespace::Html }, "title")?;
            // En SVG va el primero; en HTML, al final de `<head>`.
            let first = if svg { cx.doc().children(p).next() } else { None };
            domcore::pre_insert(cx, rt, t, p, first)?;
            t
        }
    };
    domcore::string_replace_all(cx, rt, el, v)?;
    if doc == cx.doc().root() {
        cx.host().title_changed(v);
    }
    Ok(())
}

fn create_element(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    need(cx, rt, call, 1, "createElement")?;
    // Un nombre corto y ASCII se usa sin copiarlo a la memoria dinamica.
    let mut short = [0; 32];
    let long;
    let name: &str = match rt.short_ascii(call.arg(0), &mut short) {
        Some(s) => s,
        None => {
            long = arg_str(cx, rt, call, 0)?;
            &long
        }
    };
    if !crate::element::valid_element_name(name) {
        return Err(dom_err(
            cx,
            rt,
            "InvalidCharacterError",
            &format!("The tag name provided ('{}') is not a valid name.", name.chars().take(100).collect::<String>()),
        ));
    }
    let html = is_html_document(cx, &cx.doc(), doc);
    let lower;
    let local: &str = if html && name.bytes().any(|b| b.is_ascii_uppercase()) {
        lower = name.to_ascii_lowercase();
        &lower
    } else {
        name
    };
    let opts = call.arg(1);
    let is = if opts.is_object() { dict_str(cx, rt, opts, "is")? } else { None };
    if let Some(n) = crate::custom::create_for_script(cx, rt, doc, local, is.as_deref())? {
        return cx.wrap(rt, n);
    }
    // En XML solo los documentos XHTML crean elementos HTML; el resto, sin espacio.
    let plain = !html && {
        let ct =
            if doc == cx.doc().root() { Some(cx.page.borrow().content_type.clone()) } else { cx.s.borrow().docs.get(&doc).map(|i| i.content_type.to_string()) };
        ct.as_deref() != Some("application/xhtml+xml")
    };
    let n = domcore::create_element(cx, rt, if plain { Namespace::Other } else { Namespace::Html }, local)?;
    if let Some(is) = &is {
        crate::custom::set_is_value(cx, n, is);
    }
    if plain {
        cx.s.borrow_mut().node_extra.entry(n).or_default().other_ns = Some("".into());
    }
    if doc != cx.doc().root() {
        cx.s.borrow_mut().owner_doc.insert(n, doc);
    }
    cx.s.borrow_mut().pending_free.push(n);
    cx.wrap(rt, n)
}

/// `createElementNS` y `createDocument`.
pub(crate) fn create_element_ns(cx: &Cx, rt: &mut Runtime, doc: NodeId, ns: Option<String>, q: &str) -> Res<NodeId> {
    let (ns, prefix, local) = crate::element::validate_and_extract(cx, rt, ns, q, true)?;
    let (space, other) = match ns.as_deref() {
        Some(crate::element::HTML_NS) => (Namespace::Html, None),
        Some(crate::element::SVG_NS) => (Namespace::Svg, None),
        Some(crate::element::MATHML_NS) => (Namespace::MathMl, None),
        Some(o) => (Namespace::Other, Some(Rc::<str>::from(o))),
        None => (Namespace::Other, Some(Rc::<str>::from(""))),
    };
    let n = domcore::create_element(cx, rt, space, &local)?;
    {
        let mut s = cx.s.borrow_mut();
        if other.is_some() || prefix.is_some() {
            let x = s.node_extra.entry(n).or_default();
            x.other_ns = other;
            x.prefix = prefix.map(Into::into);
        }
        if doc != cx.doc().root() {
            s.owner_doc.insert(n, doc);
        }
        s.pending_free.push(n);
    }
    Ok(n)
}

fn create_simple(cx: &Cx, rt: &mut Runtime, call: &CallInfo, data: NodeData) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    domcore::check_capacity(cx, rt, 1)?;
    let n = cx.doc_mut().create(data);
    if doc != cx.doc().root() {
        cx.s.borrow_mut().owner_doc.insert(n, doc);
    }
    cx.s.borrow_mut().pending_free.push(n);
    cx.wrap(rt, n)
}

fn import_node(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    if let Some(a) = crate::attrs::attr_of(cx, rt, call.arg(0)) {
        return crate::attrs::clone_attr(cx, rt, a);
    }
    let n = arg_node(cx, rt, call, 0, "importNode")?;
    if is_document(&cx.doc(), n) {
        return Err(dom_err(cx, rt, "NotSupportedError", "The node provided is a document, which may not be imported."));
    }
    let deep = to_bool(rt, call.arg(1));
    let c = domcore::clone_node_for(cx, rt, n, deep, true)?;
    if doc != cx.doc().root() {
        cx.s.borrow_mut().owner_doc.insert(c, doc);
    } else {
        cx.s.borrow_mut().owner_doc.remove(&c);
    }
    cx.wrap(rt, c)
}
fn adopt_node(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    if crate::attrs::attr_of(cx, rt, call.arg(0)).is_some() {
        return Ok(call.arg(0));
    }
    let n = crate::node::arg_node_moving(cx, rt, call, 0, "adoptNode", |_, _, _| Ok(()))?;
    if is_document(&cx.doc(), n) {
        return Err(dom_err(cx, rt, "NotSupportedError", "The node provided is a document, which may not be adopted."));
    }
    domcore::adopt(cx, rt, n, doc)?;
    if doc != cx.doc().root() {
        cx.s.borrow_mut().owner_doc.insert(n, doc);
    }
    Ok(call.arg(0))
}

fn get_element_by_id(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    need(cx, rt, call, 1, "getElementById")?;
    let mut buf = [0; 64];
    let id = arg_text(cx, rt, call.arg(0), &mut buf)?;
    let r = {
        let d = cx.doc();
        if id.is_empty() {
            None
        } else if d.get(doc).is_some_and(|x| x.parent().is_none()) {
            d.element_by_id_in(doc, &id)
        } else {
            d.descendants(doc).find(|&n| d.element(n).and_then(|e| e.attr("id")) == Some(&*id))
        }
    };
    cx.wrap_opt(rt, r)
}

fn doc_getter(f: fn(&Cx, &Document, NodeId) -> Option<NodeId>) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let doc = this_doc(cx, rt, call)?;
        let r = f(cx, &cx.doc(), doc);
        cx.wrap_opt(rt, r)
    }
}
fn coll(kind: fn() -> crate::collections::CollKind, key: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let doc = this_doc(cx, rt, call)?;
        crate::collections::cached_collection(cx, rt, doc, key, kind())
    }
}

fn set_body(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    let Some(new) = cx.node_of(rt, call.arg(0)).filter(|&n| cx.doc().element(n).is_some_and(|e| e.is_html("body") || e.is_html("frameset"))) else {
        return Err(dom_err(cx, rt, "HierarchyRequestError", "The new body element is of type 'BODY' or 'FRAMESET'."));
    };
    let (old, root) = {
        let d = cx.doc();
        (body_of(&d, doc), document_element(&d, doc))
    };
    if old == Some(new) {
        return UNDEF;
    }
    match (old, root) {
        (Some(o), _) => {
            let p = domcore::parent(&cx.doc(), o).unwrap_or(doc);
            domcore::replace(cx, rt, o, new, p)?;
        }
        (None, Some(r)) => domcore::append(cx, rt, new, r)?,
        (None, None) => return Err(dom_err(cx, rt, "HierarchyRequestError", "No document element.")),
    }
    UNDEF
}

fn cookie_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    // Con las cookies del sitio bloqueadas, como Chrome: se lee vacio y no se escribe, sin error.
    if cx.page.borrow().data_blocked {
        return sv(rt, "");
    }
    if doc != cx.doc().root() || !crate::page::cookie_allowed(cx) {
        if !crate::page::cookie_allowed(cx) && doc == cx.doc().root() {
            return Err(dom_err(cx, rt, "SecurityError", "Access is denied for this document."));
        }
        return sv(rt, "");
    }
    let c = cx.host().cookie_get();
    sv(rt, &c)
}
/// Promesas de `requestStorageAccess` que esperan a la vez; las demas se rechazan.
const MAX_STORAGE_ACCESS_WAITING: usize = 16;

/// Storage Access API: lo que se sabe sin preguntar al navegador. `None` si hay que preguntar.
fn storage_access_known(cx: &Cx) -> Option<bool> {
    let p = cx.page.borrow();
    if p.origin().is_opaque() {
        return Some(false);
    }
    // El documento de nivel superior siempre tiene acceso a lo suyo.
    (p.frame.depth == 0).then_some(true)
}

/// `document.hasStorageAccess()`.
fn has_storage_access(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    if doc != cx.doc().root() {
        return crate::data::resolved(cx, rt, Ok(Value::boolean(false)));
    }
    let r = storage_access_known(cx).unwrap_or_else(|| cx.host().has_storage_access());
    crate::data::resolved(cx, rt, Ok(Value::boolean(r)))
}

/// `document.requestStorageAccess()`: lo decide el navegador, que pregunta al usuario si
/// hace falta (con un gesto reciente en el marco) y recuerda lo que conteste.
fn request_storage_access(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    let denied = |cx: &Cx, rt: &mut Runtime| {
        let e = dom_err(cx, rt, "NotAllowedError", "Storage access is not allowed.");
        crate::data::resolved(cx, rt, Err(e))
    };
    if doc != cx.doc().root() {
        return denied(cx, rt);
    }
    match storage_access_known(cx) {
        Some(true) => return crate::data::resolved(cx, rt, Ok(Value::UNDEFINED)),
        Some(false) => return denied(cx, rt),
        None => {}
    }
    if cx.page.borrow().storage_access.1.len() >= MAX_STORAGE_ACCESS_WAITING {
        return denied(cx, rt);
    }
    let id = {
        let mut p = cx.page.borrow_mut();
        p.storage_access.0 = p.storage_access.0.wrapping_add(1).max(1);
        p.storage_access.0
    };
    match cx.host().request_storage_access(id) {
        Some(true) => crate::data::resolved(cx, rt, Ok(Value::UNDEFINED)),
        Some(false) => denied(cx, rt),
        None => {
            let p = rt.create_promise();
            let root = rt.root(p);
            cx.page.borrow_mut().storage_access.1.insert(id, root);
            Ok(p)
        }
    }
}

/// Respuesta del navegador a la peticion `id` de `requestStorageAccess`.
#[doc(hidden)] // interno de rsm-webapi
pub fn storage_access_reply(cx: &Cx, id: u32, granted: bool) {
    let Some(p) = cx.page.borrow_mut().storage_access.1.remove(&id) else { return };
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let v = p.get(rt);
            if granted {
                rt.fulfill_promise(v, Value::UNDEFINED).map_err(|e| cx.jerr(e))?;
            } else {
                let e = dom_err(cx, rt, "NotAllowedError", "Storage access is not allowed.");
                rt.reject_promise_with(v, e).map_err(|e| cx.jerr(e))?;
            }
            Ok(())
        }),
    );
}

fn cookie_set(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    let v = arg_str(cx, rt, call, 0)?;
    if doc != cx.doc().root() || cx.page.borrow().data_blocked {
        return UNDEF;
    }
    if !crate::page::cookie_allowed(cx) {
        return Err(dom_err(cx, rt, "SecurityError", "Access is denied for this document."));
    }
    // Se niega lo que ya se sabe invalido; el navegador decide el resto.
    if v.len() <= crate::limits::MAX_COOKIE_BYTES && !v.bytes().any(|b| b < 0x20 && b != b'\t') {
        cx.host().cookie_set(&v);
    }
    UNDEF
}

fn ready_state(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    let s = if doc == cx.doc().root() { cx.page.borrow().ready_state } else { "complete" };
    sv(rt, s)
}

fn doc_url_str(cx: &Cx, doc: NodeId) -> String {
    if doc == cx.doc().root() {
        return cx.page.borrow().url.as_str().to_string();
    }
    cx.s.borrow().docs.get(&doc).map(|i| i.url.to_string()).unwrap_or_else(|| "about:blank".into())
}

fn compat_mode(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    let quirks =
        if doc == cx.doc().root() { cx.doc().quirks_mode == rsm_dom::QuirksMode::Quirks } else { cx.s.borrow().docs.get(&doc).is_some_and(|i| i.quirks) };
    sv(rt, if quirks { "BackCompat" } else { "CSS1Compat" })
}

fn content_type(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_doc(cx, rt, call)?;
    let t = if doc == cx.doc().root() {
        cx.page.borrow().content_type.clone()
    } else {
        cx.s.borrow().docs.get(&doc).map(|i| i.content_type.to_string()).unwrap_or_else(|| "application/xml".into())
    };
    sv(rt, &t)
}

fn implementation(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    this_doc(cx, rt, call)?;
    let v = cx.slot_get(rt, call.this, "impl")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("DOMImplementation");
    let i = cx.new_obj(rt, c, crate::obj::ObjData::Plain)?;
    cx.slot_set(rt, i, "doc", call.this)?;
    cx.slot_set(rt, call.this, "impl", i)?;
    Ok(i)
}

/// `createHTMLDocument`.
pub(crate) fn create_html_document(cx: &Cx, rt: &mut Runtime, title: Option<String>) -> Res<NodeId> {
    let doc = new_document(cx, rt, DocInfo { html: true, content_type: "text/html".into(), url: "about:blank".into(), quirks: false })?;
    domcore::check_capacity(cx, rt, 8)?;
    let dt = cx.doc_mut().create(NodeData::Doctype { name: "html".into(), public_id: "".into(), system_id: "".into() });
    domcore::append(cx, rt, dt, doc)?;
    let html = domcore::create_element(cx, rt, Namespace::Html, "html")?;
    domcore::append(cx, rt, html, doc)?;
    let head = domcore::create_element(cx, rt, Namespace::Html, "head")?;
    domcore::append(cx, rt, head, html)?;
    if let Some(t) = title {
        let te = domcore::create_element(cx, rt, Namespace::Html, "title")?;
        domcore::append(cx, rt, te, head)?;
        let tx = cx.doc_mut().create_text(t);
        domcore::append(cx, rt, tx, te)?;
    }
    let body = domcore::create_element(cx, rt, Namespace::Html, "body")?;
    domcore::append(cx, rt, body, html)?;
    Ok(doc)
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let c = Cls::new(cx, "Document")
        .parent(reg.get("Node"))
        .ctor(|cx, rt, _| {
            let d = new_document(cx, rt, DocInfo { html: false, content_type: "application/xml".into(), url: "about:blank".into(), quirks: false })?;
            cx.wrap(rt, d)
        })
        .getter("implementation", implementation)
        .getter("URL", |cx, rt, call| {
            let doc = this_doc(cx, rt, call)?;
            let u = doc_url_str(cx, doc);
            sv(rt, &u)
        })
        .getter("documentURI", |cx, rt, call| {
            let doc = this_doc(cx, rt, call)?;
            let u = doc_url_str(cx, doc);
            sv(rt, &u)
        })
        .getter("compatMode", compat_mode)
        .getter("characterSet", |cx, rt, _| sv(rt, crate::page::doc_encoding(cx).name()))
        .getter("charset", |cx, rt, _| sv(rt, crate::page::doc_encoding(cx).name()))
        .getter("inputEncoding", |cx, rt, _| sv(rt, crate::page::doc_encoding(cx).name()))
        .getter("contentType", content_type)
        .getter("doctype", doc_getter(|_, d, doc| d.children(doc).find(|&c| domcore::is_doctype(d, c))))
        .getter("documentElement", doc_getter(|_, d, doc| document_element(d, doc)))
        .method("getElementsByTagName", 1, crate::element::by_tag_name)
        .method("getElementsByTagNameNS", 2, crate::element::by_tag_name_ns)
        .method("getElementsByClassName", 1, crate::element::by_class_name)
        .method("getElementById", 1, get_element_by_id)
        .method("createElement", 1, create_element)
        .method("createElementNS", 2, |cx, rt, call| {
            let doc = this_doc(cx, rt, call)?;
            need(cx, rt, call, 2, "createElementNS")?;
            let ns = to_str_nullable(cx, rt, call.arg(0))?;
            let q = arg_str(cx, rt, call, 1)?;
            let n = create_element_ns(cx, rt, doc, ns, &q)?;
            cx.wrap(rt, n)
        })
        .method("createDocumentFragment", 0, |cx, rt, call| create_simple(cx, rt, call, NodeData::DocumentFragment))
        .method("createTextNode", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "createTextNode")?;
            let t = arg_str(cx, rt, call, 0)?;
            create_simple(cx, rt, call, NodeData::Text(t))
        })
        .method("createComment", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "createComment")?;
            let t = arg_str(cx, rt, call, 0)?;
            create_simple(cx, rt, call, NodeData::Comment(t))
        })
        .method("createCDATASection", 1, |cx, rt, call| {
            let doc = this_doc(cx, rt, call)?;
            if is_html_document(cx, &cx.doc(), doc) {
                return Err(dom_err(cx, rt, "NotSupportedError", "This operation is not supported for HTML documents."));
            }
            Err(dom_err(cx, rt, "NotSupportedError", "CDATA sections are not supported."))
        })
        .method("createProcessingInstruction", 2, |cx, rt, call| {
            need(cx, rt, call, 2, "createProcessingInstruction")?;
            let target = arg_str(cx, rt, call, 0)?;
            let data = arg_str(cx, rt, call, 1)?;
            if !crate::element::valid_name(&target) || target.contains(':') && false {
                return Err(dom_err(cx, rt, "InvalidCharacterError", "The target provided is not a valid name."));
            }
            if data.contains("?>") {
                return Err(dom_err(cx, rt, "InvalidCharacterError", "The data provided contains '?>'."));
            }
            create_simple(cx, rt, call, NodeData::ProcessingInstruction { target: target.into(), data: data.into() })
        })
        .method("createAttribute", 1, |cx, rt, call| {
            let doc = this_doc(cx, rt, call)?;
            need(cx, rt, call, 1, "createAttribute")?;
            let name = arg_str(cx, rt, call, 0)?;
            if !crate::element::valid_name(&name) {
                return Err(dom_err(cx, rt, "InvalidCharacterError", "The localName provided is not a valid name."));
            }
            let name = if is_html_document(cx, &cx.doc(), doc) { name.to_ascii_lowercase() } else { name };
            crate::attrs::new_attr(
                cx,
                rt,
                crate::obj::AttrData { owner: None, namespace: None, prefix: None, local: rsm_dom::Atom::new(&name), value: String::new() },
            )
        })
        .method("createAttributeNS", 2, |cx, rt, call| {
            this_doc(cx, rt, call)?;
            need(cx, rt, call, 2, "createAttributeNS")?;
            let ns = to_str_nullable(cx, rt, call.arg(0))?;
            let q = arg_str(cx, rt, call, 1)?;
            let (ns, prefix, local) = crate::element::validate_and_extract(cx, rt, ns, &q, false)?;
            crate::attrs::new_attr(
                cx,
                rt,
                crate::obj::AttrData {
                    owner: None,
                    namespace: ns.as_deref().map(rsm_dom::Atom::new),
                    prefix: prefix.as_deref().map(rsm_dom::Atom::new),
                    local: rsm_dom::Atom::new(&local),
                    value: String::new(),
                },
            )
        })
        .method("importNode", 1, import_node)
        .method("adoptNode", 1, adopt_node)
        .accessor(
            "title",
            |cx, rt, call| {
                let doc = this_doc(cx, rt, call)?;
                let t = title_of(cx, &cx.doc(), doc);
                sv(rt, &t)
            },
            |cx, rt, call| {
                let doc = this_doc(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                set_title(cx, rt, doc, &v)?;
                UNDEF
            },
        )
        .accessor("body", doc_getter(|_, d, doc| body_of(d, doc)), set_body)
        .getter("head", doc_getter(|_, d, doc| head_of(d, doc)))
        .getter("all", |cx, rt, call| {
            let doc = this_doc(cx, rt, call)?;
            crate::collections::all_collection(cx, rt, doc)
        })
        .getter("images", coll(|| crate::collections::CollKind::Images, "images"))
        .getter("embeds", coll(|| crate::collections::CollKind::Embeds, "embeds"))
        .getter("plugins", coll(|| crate::collections::CollKind::Embeds, "embeds"))
        .getter("links", coll(|| crate::collections::CollKind::Links, "links"))
        .getter("forms", coll(|| crate::collections::CollKind::Forms, "forms"))
        .getter("scripts", coll(|| crate::collections::CollKind::Scripts, "scripts"))
        .getter("anchors", coll(|| crate::collections::CollKind::Anchors, "anchors"))
        .method("getElementsByName", 1, |cx, rt, call| {
            let doc = this_doc(cx, rt, call)?;
            let name = arg_str(cx, rt, call, 0)?;
            crate::collections::live_list(cx, rt, doc, crate::collections::CollKind::Name(name.into()))
        })
        .accessor("cookie", cookie_get, cookie_set)
        .method("hasStorageAccess", 0, has_storage_access)
        .method("requestStorageAccess", 0, request_storage_access)
        .getter("readyState", ready_state)
        .getter("referrer", |cx, rt, _| {
            let r = cx.page.borrow().referrer.clone();
            sv(rt, &r)
        })
        .getter("lastModified", |cx, rt, _| {
            let r = cx.page.borrow().last_modified.clone();
            sv(rt, &r)
        })
        // El host del origen: el de quien lo escribio en un `about:`, "" en un origen opaco.
        .accessor(
            "domain",
            |cx, rt, _| {
                let h = cx.page.borrow().origin().host().map(ToString::to_string).unwrap_or_default();
                sv(rt, &h)
            },
            set_domain,
        )
        .accessor(
            "dir",
            |cx, rt, call| {
                let doc = this_doc(cx, rt, call)?;
                let v = document_element(&cx.doc(), doc).and_then(|h| domcore::get_attr(&cx.doc(), h, "dir")).unwrap_or_default().to_ascii_lowercase();
                sv(rt, if v == "ltr" || v == "rtl" || v == "auto" { &v } else { "" })
            },
            |cx, rt, call| {
                let doc = this_doc(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                let h = document_element(&cx.doc(), doc);
                if let Some(h) = h {
                    domcore::set_attribute(cx, rt, h, None, None, "dir", &v)?;
                }
                UNDEF
            },
        )
        .getter("defaultView", |cx, rt, call| {
            let doc = this_doc(cx, rt, call)?;
            Ok(if doc == cx.doc().root() && !cx.dead.get() { rt.global_object() } else { Value::NULL })
        })
        .accessor(
            "location",
            |cx, rt, call| {
                let doc = this_doc(cx, rt, call)?;
                if doc != cx.doc().root() {
                    return Ok(Value::NULL);
                }
                let g = rt.global_object();
                get(cx, rt, g, "location")
            },
            |cx, rt, call| {
                if this_doc(cx, rt, call)? != cx.doc().root() {
                    return UNDEF;
                }
                crate::window_api::loc_set("href")(cx, rt, call)
            },
        )
        .method("hasFocus", 0, |cx, _, _| boolean(cx.host().has_focus()))
        .getter("activeElement", |cx, rt, call| {
            let doc = this_doc(cx, rt, call)?;
            let r = crate::focus::active_element(cx, doc).map(|f| crate::shadow::retarget(&cx.doc(), f, doc));
            cx.wrap_opt(rt, r)
        })
        .getter("visibilityState", |cx, rt, _| {
            let h = cx.page.borrow().hidden;
            sv(rt, if h { "hidden" } else { "visible" })
        })
        .getter("hidden", |cx, _, _| boolean(cx.page.borrow().hidden))
        .getter("scrollingElement", |cx, rt, call| {
            let doc = this_doc(cx, rt, call)?;
            let r = {
                let d = cx.doc();
                if d.quirks_mode == rsm_dom::QuirksMode::Quirks { body_of(&d, doc) } else { document_element(&d, doc) }
            };
            cx.wrap_opt(rt, r)
        })
        .getter("currentScript", crate::scripts::current_script)
        .method("write", 0, crate::scripts::document_write)
        .method("writeln", 0, crate::scripts::document_writeln)
        .method("open", 0, crate::scripts::document_open)
        .method("close", 0, crate::scripts::document_close)
        .method("createEvent", 1, crate::events::create_event)
        .method("createRange", 0, crate::range::create_range)
        .method("createNodeIterator", 1, |cx, rt, c| (crate::areas::areas().create_node_iterator)(cx, rt, c))
        .method("createTreeWalker", 1, |cx, rt, c| (crate::areas::areas().create_tree_walker)(cx, rt, c))
        .method("getSelection", 0, crate::range::get_selection)
        .method("elementFromPoint", 2, crate::geometry::element_from_point)
        .method("elementsFromPoint", 2, crate::geometry::elements_from_point)
        .getter("styleSheets", |cx, rt, c| (crate::areas::areas().style_sheets)(cx, rt, c));
    let c = crate::node::parent_node_mixin(c);
    let c = (crate::areas::areas().fullscreen_document)(c);
    let c = crate::pointerlock::document_extras(c);
    let c = (crate::areas::areas().media_document)(c);
    let c = crate::events::handler_props(c, crate::events::GLOBAL_HANDLERS);
    let c = crate::events::handler_props(c, &["readystatechange", "visibilitychange", "DOMContentLoaded_"]);
    let c = (crate::areas::areas().dom_members)("Document", c);
    let doc_cls = c.node(rt, reg);
    Cls::new(cx, "HTMLDocument")
        .parent(doc_cls)
        .named_getter(|cx, rt, d, name| match crate::forms::node_of_data(cx, rt, d) {
            Some(n) => crate::named::document_named(cx, rt, n, name),
            None => Ok(None),
        })
        .named_enum(|cx, rt, d| crate::forms::node_of_data(cx, rt, d).map_or_else(Vec::new, |n| crate::named::document_name_list(cx, n)))
        .named_as_data()
        .node(rt, reg);
    Cls::new(cx, "XMLDocument").parent(doc_cls).node(rt, reg);
    Cls::new(cx, "DOMImplementation")
        .method("createDocumentType", 3, |cx, rt, call| {
            need(cx, rt, call, 3, "createDocumentType")?;
            let name = arg_str(cx, rt, call, 0)?;
            let public_id = arg_str(cx, rt, call, 1)?;
            let system_id = arg_str(cx, rt, call, 2)?;
            if name.contains(|c: char| c.is_ascii_whitespace() || c == '>' || c == '\0') {
                return Err(dom_err(cx, rt, "InvalidCharacterError", "The qualified name contains an invalid character."));
            }
            domcore::check_capacity(cx, rt, 1)?;
            let n = cx.doc_mut().create(NodeData::Doctype { name: name.into(), public_id: public_id.into(), system_id: system_id.into() });
            cx.s.borrow_mut().pending_free.push(n);
            cx.wrap(rt, n)
        })
        .method("createDocument", 2, |cx, rt, call| {
            need(cx, rt, call, 2, "createDocument")?;
            let ns = to_str_nullable(cx, rt, call.arg(0))?.filter(|s| !s.is_empty());
            let q = if call.arg(1).is_null() { String::new() } else { arg_str(cx, rt, call, 1)? };
            let dt = cx.node_of(rt, call.arg(2));
            let ct = match ns.as_deref() {
                Some(crate::element::HTML_NS) => "application/xhtml+xml",
                Some(crate::element::SVG_NS) => "image/svg+xml",
                _ => "application/xml",
            };
            let doc = new_document(cx, rt, DocInfo { html: false, content_type: ct.into(), url: "about:blank".into(), quirks: false })?;
            if let Some(dt) = dt {
                domcore::append(cx, rt, dt, doc)?;
            }
            if !q.is_empty() {
                let el = create_element_ns(cx, rt, doc, ns, &q)?;
                domcore::append(cx, rt, el, doc)?;
            }
            let w = cx.wrap(rt, doc)?;
            let xml = cx.c().get("XMLDocument");
            let p = rt.class_prototype(xml);
            let f = cx.misc(rt, "setProto");
            crate::bind::call(cx, rt, f, Value::UNDEFINED, &[w, p])?;
            Ok(w)
        })
        .method("createHTMLDocument", 0, |cx, rt, call| {
            let title = opt_str(cx, rt, call.arg(0))?;
            let d = create_html_document(cx, rt, title)?;
            cx.wrap(rt, d)
        })
        .method("hasFeature", 0, |_, _, _| boolean(true))
        .obj(rt, reg);
    Ok(())
}
