//! `Element`: nombres, atributos, selectores, marcado e insercion adyacente.

use crate::bind::*;
use crate::csp::{Trusted, trusted_text};
use crate::cx::{Cx, Res, UNDEF};
use crate::domcore::{self, get_attr};
use crate::exc::dom_err;
use crate::node::{arg_node, this_node};
use rsm_dom::{Atom, Document, Namespace, NodeData, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::borrow::Cow;
use std::rc::Rc;

pub const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
pub const SVG_NS: &str = "http://www.w3.org/2000/svg";
pub const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";

/// Espacio de nombres del elemento (`None` = nulo).
pub fn namespace_uri(cx: &Cx, d: &Document, n: NodeId) -> Option<String> {
    let e = d.element(n)?;
    if let Ok(s) = cx.s.try_borrow()
        && let Some(x) = s.node_extra.get(&n)
        && let Some(ns) = &x.other_ns
    {
        return if ns.is_empty() { None } else { Some(ns.to_string()) };
    }
    Some(
        match e.namespace {
            Namespace::Html => HTML_NS,
            Namespace::Svg => SVG_NS,
            Namespace::MathMl => MATHML_NS,
            Namespace::Other => return None,
        }
        .to_string(),
    )
}
/// Espacio de nombres y prefijo de un elemento cuando el arbol no los dice (un espacio ajeno o un
/// nombre con prefijo).
#[doc(hidden)] // interno de rsm-webapi
pub fn foreign_names(cx: &Cx, d: &Document, n: NodeId) -> Option<(Option<String>, Option<String>)> {
    if cx.s.try_borrow().ok().and_then(|s| s.node_extra.get(&n).map(|x| x.other_ns.is_some() || x.prefix.is_some())) != Some(true) {
        return None;
    }
    Some((namespace_uri(cx, d, n), prefix_of(cx, d, n)))
}
pub fn prefix_of(cx: &Cx, _d: &Document, n: NodeId) -> Option<String> {
    let s = cx.s.try_borrow().ok()?;
    s.node_extra.get(&n)?.prefix.as_ref().map(|p| p.to_string())
}
/// Es un elemento del espacio de nombres HTML (y no uno ajeno guardado como HTML).
pub(crate) fn is_html_element(cx: &Cx, d: &Document, n: NodeId) -> bool {
    d.element(n).is_some_and(|e| e.namespace == Namespace::Html)
        && cx.s.try_borrow().map_or(true, |s| s.node_extra.get(&n).is_none_or(|x| x.other_ns.is_none()))
}
pub(crate) fn qualified_name(cx: &Cx, d: &Document, n: NodeId) -> String {
    let Some(e) = d.element(n) else { return String::new() };
    match prefix_of(cx, d, n) {
        Some(p) => format!("{p}:{}", e.name),
        None => e.name.as_str().to_string(),
    }
}
pub(crate) fn tag_name(cx: &Cx, d: &Document, n: NodeId) -> String {
    let q = qualified_name(cx, d, n);
    if is_html_element(cx, d, n) && crate::document::is_html_document(cx, d, n) { q.to_ascii_uppercase() } else { q }
}

#[doc(hidden)] // interno de rsm-webapi
pub fn this_element(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<NodeId> {
    let n = this_node(cx, rt, call)?;
    if cx.doc().element(n).is_none() {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    Ok(n)
}

/// Nombre de atributo a buscar: en minusculas para elementos HTML de documentos HTML.
pub(crate) fn attr_lookup_name<'a>(cx: &Cx, n: NodeId, name: &'a str) -> Cow<'a, str> {
    let d = cx.doc();
    let lower = name.bytes().any(|b| b.is_ascii_uppercase()) && is_html_element(cx, &d, n) && crate::document::is_html_document(cx, &d, n);
    if lower { name.to_ascii_lowercase().into() } else { name.into() }
}

/// Texto de un argumento `DOMString`; el ASCII corto, sin reservar memoria.
pub(crate) fn arg_text<'b>(cx: &Cx, rt: &mut Runtime, v: Value, buf: &'b mut [u8; 64]) -> Res<Cow<'b, str>> {
    Ok(if let Some(s) = rt.short_ascii(v, buf) { s.into() } else { to_str(cx, rt, v)?.into() })
}

/// Primer atributo con ese nombre cualificado: (espacio, prefijo, local, valor).
pub(crate) fn find_attr<'d>(d: &'d Document, n: NodeId, qname: &str) -> Option<&'d rsm_dom::Attribute> {
    let e = d.element(n)?;
    e.attributes.iter().find(|a| match a.prefix {
        Some(p) => {
            let ps = p.as_str();
            qname.len() == ps.len() + 1 + a.name.as_str().len()
                && qname.starts_with(&*ps)
                && qname[ps.len()..].starts_with(':')
                && qname[ps.len() + 1..] == *a.name.as_str()
        }
        None => a.name == *qname,
    })
}

/// Nombre valido de atributo o elemento creado por el script.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(|c| matches!(c, '\t' | '\n' | '\u{c}' | '\r' | ' ' | '\0' | '/' | '>' | '='))
}
/// Nombre valido de elemento (`createElement`).
pub(crate) fn valid_element_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else { return false };
    if first.is_ascii_alphabetic() {
        return !name.chars().any(|c| matches!(c, '\t' | '\n' | '\u{c}' | '\r' | ' ' | '\0' | '/' | '>'));
    }
    if first == ':' || first == '_' || !first.is_ascii() {
        return !name.chars().any(|c| matches!(c, '\t' | '\n' | '\u{c}' | '\r' | ' ' | '\0' | '/' | '>'));
    }
    false
}

/// Valida y separa un nombre cualificado con su espacio de nombres.
pub(crate) fn validate_and_extract(cx: &Cx, rt: &mut Runtime, ns: Option<String>, qname: &str, element: bool) -> Res<(Option<String>, Option<String>, String)> {
    let ns = ns.filter(|s| !s.is_empty());
    let (prefix, local) = match qname.split_once(':') {
        Some((p, l)) => (Some(p.to_string()), l.to_string()),
        None => (None, qname.to_string()),
    };
    let ok = if element { valid_element_name(&local) || (prefix.is_some() && valid_name(&local)) } else { valid_name(&local) };
    if !ok || prefix.as_deref().is_some_and(|p| !valid_name(p)) || local.contains(':') {
        return Err(dom_err(cx, rt, "InvalidCharacterError", "The qualified name contains an invalid character."));
    }
    let bad = (prefix.is_some() && ns.is_none())
        || (prefix.as_deref() == Some("xml") && ns.as_deref() != Some(rsm_dom::XML_NAMESPACE))
        || ((qname == "xmlns" || prefix.as_deref() == Some("xmlns")) && ns.as_deref() != Some(rsm_dom::XMLNS_NAMESPACE))
        || (ns.as_deref() == Some(rsm_dom::XMLNS_NAMESPACE) && qname != "xmlns" && prefix.as_deref() != Some("xmlns"));
    if bad {
        return Err(dom_err(cx, rt, "NamespaceError", "The namespace is invalid for that qualified name."));
    }
    Ok((ns, prefix, local))
}

fn get_attribute(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 1, "getAttribute")?;
    let mut buf = [0; 64];
    let name = arg_text(cx, rt, call.arg(0), &mut buf)?;
    let name = attr_lookup_name(cx, n, &name);
    let d = cx.doc();
    match find_attr(&d, n, &name) {
        Some(a) => sv(rt, &a.value),
        None => Ok(Value::NULL),
    }
}

/// `setAttribute` con nombre ya convertido.
pub(crate) fn set_attribute_qualified(cx: &Cx, rt: &mut Runtime, n: NodeId, name: &str, value: &str) -> Res<()> {
    if !valid_name(name) {
        return Err(dom_err(cx, rt, "InvalidCharacterError", &format!("'{}' is not a valid attribute name.", name.chars().take(100).collect::<String>())));
    }
    let name = attr_lookup_name(cx, n, name);
    let existing = find_attr(&cx.doc(), n, &name).map(|a| (a.namespace, a.prefix, a.name));
    match existing {
        Some((ns, prefix, local)) => domcore::set_attribute(cx, rt, n, ns, prefix, &local.as_str(), value),
        None => domcore::set_attribute(cx, rt, n, None, None, &name, value),
    }
}

fn set_attribute(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 2, "setAttribute")?;
    let (mut n_buf, mut v_buf) = ([0; 64], [0; 64]);
    let name = arg_text(cx, rt, call.arg(0), &mut n_buf)?;
    let v = call.arg(1);
    if (v.is_object() || crate::csp::requires_trusted(cx)) && valid_name(&name) {
        let local = attr_lookup_name(cx, n, &name);
        if let Some(value) = crate::csp::trusted_attr(cx, rt, n, None, &local, v)? {
            set_attribute_qualified(cx, rt, n, &name, &value)?;
            return UNDEF;
        }
    }
    let value = arg_text(cx, rt, v, &mut v_buf)?;
    set_attribute_qualified(cx, rt, n, &name, &value)?;
    UNDEF
}
fn ns_arg(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<String>> {
    Ok(to_str_nullable(cx, rt, v)?.filter(|s| !s.is_empty()))
}
fn set_attribute_ns(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 3, "setAttributeNS")?;
    let ns = ns_arg(cx, rt, call.arg(0))?;
    let q = arg_str(cx, rt, call, 1)?;
    let v = call.arg(2);
    // Con Trusted Types de por medio, la cadena se saca despues de validar el nombre.
    let value = if v.is_object() || crate::csp::requires_trusted(cx) { None } else { Some(arg_str(cx, rt, call, 2)?) };
    let (ns, prefix, local) = validate_and_extract(cx, rt, ns, &q, false)?;
    let value = match value {
        Some(value) => value,
        None => match crate::csp::trusted_attr(cx, rt, n, ns.as_deref(), &local, v)? {
            Some(value) => value,
            None => arg_str(cx, rt, call, 2)?,
        },
    };
    domcore::set_attribute(cx, rt, n, ns.as_deref().map(Atom::new), prefix.as_deref().map(Atom::new), &local, &value)?;
    UNDEF
}
fn remove_attribute(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 1, "removeAttribute")?;
    let name = arg_str(cx, rt, call, 0)?;
    let name = attr_lookup_name(cx, n, &name);
    let found = find_attr(&cx.doc(), n, &name).map(|a| (a.namespace, a.name));
    if let Some((ns, local)) = found {
        domcore::remove_attribute(cx, rt, n, ns, &local.as_str())?;
    }
    UNDEF
}
fn remove_attribute_ns(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 2, "removeAttributeNS")?;
    let ns = ns_arg(cx, rt, call.arg(0))?;
    let local = arg_str(cx, rt, call, 1)?;
    domcore::remove_attribute(cx, rt, n, ns.as_deref().map(Atom::new), &local)?;
    UNDEF
}
fn get_attribute_ns(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 2, "getAttributeNS")?;
    let ns = ns_arg(cx, rt, call.arg(0))?;
    let local = arg_str(cx, rt, call, 1)?;
    let v = attr_ns_value(&cx.doc(), n, ns.as_deref(), &local);
    match v {
        Some(s) => sv(rt, &s),
        None => Ok(Value::NULL),
    }
}
pub(crate) fn attr_ns_value(d: &Document, n: NodeId, ns: Option<&str>, local: &str) -> Option<String> {
    let e = d.element(n)?;
    e.attributes
        .iter()
        .find(|a| {
            a.name == *local
                && match (a.namespace, ns) {
                    (None, None) => true,
                    (Some(x), Some(y)) => x == *y,
                    _ => false,
                }
        })
        .map(|a| a.value.to_string())
}
fn has_attribute(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 1, "hasAttribute")?;
    let name = arg_str(cx, rt, call, 0)?;
    let name = attr_lookup_name(cx, n, &name);
    boolean(find_attr(&cx.doc(), n, &name).is_some())
}
fn has_attribute_ns(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let ns = ns_arg(cx, rt, call.arg(0))?;
    let local = arg_str(cx, rt, call, 1)?;
    boolean(attr_ns_value(&cx.doc(), n, ns.as_deref(), &local).is_some())
}
fn toggle_attribute(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 1, "toggleAttribute")?;
    let name = arg_str(cx, rt, call, 0)?;
    if !valid_name(&name) {
        return Err(dom_err(cx, rt, "InvalidCharacterError", "The attribute name is not valid."));
    }
    let force = if call.arg(1).is_undefined() { None } else { Some(to_bool(rt, call.arg(1))) };
    let name = attr_lookup_name(cx, n, &name);
    let existing = find_attr(&cx.doc(), n, &name).map(|a| (a.namespace, a.name));
    match existing {
        None if force != Some(false) => {
            domcore::set_attribute(cx, rt, n, None, None, &name, "")?;
            boolean(true)
        }
        None => boolean(false),
        Some((ns, local)) if force != Some(true) => {
            domcore::remove_attribute(cx, rt, n, ns, &local.as_str())?;
            boolean(false)
        }
        Some(_) => boolean(true),
    }
}
fn get_attribute_names(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let names: Vec<String> = {
        let d = cx.doc();
        d.element(n)
            .map(|e| {
                e.attributes
                    .iter()
                    .map(|a| match a.prefix {
                        Some(p) => format!("{p}:{}", a.name),
                        None => a.name.as_str().to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let vals: Vec<Value> = names.iter().map(|s| rt.string(s)).collect::<Result<_, _>>()?;
    array(rt, &vals)
}
fn has_attributes(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    boolean(cx.doc().element(n).is_some_and(|e| !e.attributes.is_empty()))
}

/// Atributo reflejado como cadena.
pub(crate) fn reflect_str(attr: &'static str) -> (impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult, impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult) {
    (
        move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
            let n = this_element(cx, rt, call)?;
            let v = get_attr(&cx.doc(), n, attr).unwrap_or_default();
            sv(rt, &v)
        },
        move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
            let n = this_element(cx, rt, call)?;
            let v = arg_str(cx, rt, call, 0)?;
            domcore::set_attribute(cx, rt, n, None, None, attr, &v)?;
            UNDEF
        },
    )
}

fn matches_m(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 1, "matches")?;
    let list = crate::node::selector_arg(cx, rt, call, 0)?;
    let r = {
        let d = cx.doc();
        let st = crate::state::StateView::new(cx);
        rsm_css::matches(&d, &st, n, &list)
    };
    boolean(r)
}
fn closest(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 1, "closest")?;
    let list = crate::node::selector_arg(cx, rt, call, 0)?;
    let r = {
        let d = cx.doc();
        let st = crate::state::StateView::new(cx);
        rsm_css::closest(&d, &st, n, &list).filter(|&x| d.element(x).is_some())
    };
    cx.wrap_opt(rt, r)
}

pub(crate) fn by_tag_name(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    need(cx, rt, call, 1, "getElementsByTagName")?;
    let name = arg_str(cx, rt, call, 0)?;
    crate::collections::collection(cx, rt, n, crate::collections::CollKind::Tag(name.into()))
}
pub(crate) fn by_tag_name_ns(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    need(cx, rt, call, 2, "getElementsByTagNameNS")?;
    let ns = ns_arg(cx, rt, call.arg(0))?;
    let local = arg_str(cx, rt, call, 1)?;
    crate::collections::collection(cx, rt, n, crate::collections::CollKind::TagNs(ns.map(Into::into), local.into()))
}
pub(crate) fn by_class_name(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    need(cx, rt, call, 1, "getElementsByClassName")?;
    let names = arg_str(cx, rt, call, 0)?;
    let list: Vec<String> = names.split_ascii_whitespace().map(str::to_string).collect();
    crate::collections::collection(cx, rt, n, crate::collections::CollKind::Class(list.into()))
}

// ---- marcado ----

/// Marca como ya iniciados los scripts de un fragmento analizado (no se ejecutan).
pub fn mark_scripts_started(cx: &Cx, root: NodeId) {
    let d = cx.doc();
    let mut s = cx.s.borrow_mut();
    let mut roots = vec![root];
    while let Some(root) = roots.pop() {
        for n in d.descendants(root) {
            roots.extend(d.shadow_root(n));
            if d.element(n).is_some_and(|e| e.is_script()) {
                s.node_extra.entry(n).or_default().script.already_started = true;
            }
        }
    }
}

/// Analiza `markup` como fragmento con el contexto dado y devuelve el fragmento.
pub(crate) fn parse_fragment(cx: &Cx, rt: &mut Runtime, context: NodeId, markup: &str) -> Res<NodeId> {
    parse_markup(cx, rt, context, markup, false)
}

/// `setHTMLUnsafe`: cambia los hijos de `target` por `markup`, siempre como HTML y con raices de
/// sombra declarativas.
#[doc(hidden)] // interno de rsm-webapi
pub fn set_html_unsafe(cx: &Cx, rt: &mut Runtime, context: NodeId, target: NodeId, markup: &str) -> Res<()> {
    let frag = parse_markup(cx, rt, context, markup, true)?;
    domcore::replace_all(cx, rt, Some(frag), target)?;
    crate::insertion::detached_images(cx, rt, target)
}

fn parse_markup(cx: &Cx, rt: &mut Runtime, context: NodeId, markup: &str, unsafe_html: bool) -> Res<NodeId> {
    if markup.len() > crate::limits::MAX_MARKUP_BYTES {
        return Err(dom_err(cx, rt, "QuotaExceededError", "Markup too large."));
    }
    // Cota previa: cada nodo nuevo necesita un '<' (o es texto entre etiquetas).
    let bound = markup.bytes().filter(|&b| b == b'<').count() + 2;
    domcore::check_capacity(cx, rt, bound)?;
    let xml = !unsafe_html && !crate::document::is_html_document(cx, &cx.doc(), context);
    let frag = if xml {
        (crate::areas::areas().parse_xml_fragment)(cx, rt, context, markup)?
    } else {
        let scripting = true;
        let mut d = cx.doc_mut();
        let parse = if unsafe_html { rsm_html::parse_fragment_with_shadows } else { rsm_html::parse_fragment };
        parse(&mut d, context, markup, scripting)
    };
    mark_scripts_started(cx, frag);
    if cx.doc().len() > domcore::MAX_NODES {
        cx.doc_mut().free_subtree(frag);
        return Err(dom_err(cx, rt, "QuotaExceededError", "Too many nodes."));
    }
    cx.s.borrow_mut().pending_free.push(frag);
    Ok(frag)
}

fn inner_html_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let s = (crate::areas::areas().serialize_children)(cx, n);
    sv(rt, &s)
}
pub(crate) fn inner_html_set(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    // `null` es la cadena vacia antes de que Trusted Types lo mire.
    let v = if call.arg(0).is_null() { rt.string("")? } else { call.arg(0) };
    let sink = if cx.doc().shadow_host(n).is_some() { "ShadowRoot innerHTML" } else { "Element innerHTML" };
    let markup = trusted_text(cx, rt, v, Trusted::Html, sink)?;
    set_inner_html(cx, rt, n, &markup)
}
/// El `innerHTML` de fabrica que usan los guiones internos: su texto no lo pone la pagina, o ya
/// paso por Trusted Types en el sumidero que lo recibio.
#[doc(hidden)] // interno de rsm-webapi
pub fn inner_html_set_unchecked(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let markup = arg_str(cx, rt, call, 0)?;
    set_inner_html(cx, rt, n, &markup)
}
fn set_inner_html(cx: &Cx, rt: &mut Runtime, n: NodeId, markup: &str) -> HostResult {
    let host = cx.doc().shadow_host(n);
    let context = if cx.doc().element(n).is_some() {
        n
    } else if let Some(h) = host {
        h
    } else {
        // Para fragmentos se usa un <body> como contexto.
        let b = domcore::create_element(cx, rt, Namespace::Html, "body")?;
        cx.s.borrow_mut().pending_free.push(b);
        b
    };
    let frag = parse_fragment(cx, rt, context, markup)?;
    let target = cx.doc().element(n).and_then(|e| e.template_contents).unwrap_or(n);
    domcore::replace_all(cx, rt, Some(frag), target)?;
    crate::insertion::detached_images(cx, rt, target)?;
    UNDEF
}
fn outer_html_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let s = (crate::areas::areas().serialize_outer)(cx, n);
    sv(rt, &s)
}
fn outer_html_set(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let v = if call.arg(0).is_null() { rt.string("")? } else { call.arg(0) };
    let markup = trusted_text(cx, rt, v, Trusted::Html, "Element outerHTML")?;
    let Some(parent) = domcore::parent(&cx.doc(), n) else { return UNDEF };
    if domcore::is_document(&cx.doc(), parent) {
        return Err(dom_err(cx, rt, "NoModificationAllowedError", "This element's parent is of type '#document'."));
    }
    let context = if domcore::is_fragment(&cx.doc(), parent) {
        let b = domcore::create_element(cx, rt, Namespace::Html, "body")?;
        cx.s.borrow_mut().pending_free.push(b);
        b
    } else {
        parent
    };
    let frag = parse_fragment(cx, rt, context, &markup)?;
    domcore::replace(cx, rt, n, frag, parent)?;
    UNDEF
}

fn insert_adjacent(cx: &Cx, rt: &mut Runtime, el: NodeId, wh: &str, node: NodeId) -> Res<Option<NodeId>> {
    let parent = domcore::parent(&cx.doc(), el);
    match wh.to_ascii_lowercase().as_str() {
        "beforebegin" => match parent {
            Some(p) => domcore::pre_insert(cx, rt, node, p, Some(el)).map(|_| Some(node)),
            None => Ok(None),
        },
        "afterbegin" => {
            let first = cx.doc().get(el).and_then(|x| x.first_child());
            domcore::pre_insert(cx, rt, node, el, first).map(|_| Some(node))
        }
        "beforeend" => domcore::pre_insert(cx, rt, node, el, None).map(|_| Some(node)),
        "afterend" => match parent {
            Some(p) => {
                let next = cx.doc().get(el).and_then(|x| x.next_sibling());
                domcore::pre_insert(cx, rt, node, p, next).map(|_| Some(node))
            }
            None => Ok(None),
        },
        _ => {
            Err(dom_err(cx, rt, "SyntaxError", &format!("The value provided ('{wh}') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'.")))
        }
    }
}
fn insert_adjacent_element(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 2, "insertAdjacentElement")?;
    let wh = arg_str(cx, rt, call, 0)?;
    let el = arg_node(cx, rt, call, 1, "insertAdjacentElement")?;
    if cx.doc().element(el).is_none() {
        return Err(cx.type_error(rt, "Failed to execute 'insertAdjacentElement' on 'Element': parameter 2 is not of type 'Element'."));
    }
    let r = insert_adjacent(cx, rt, n, &wh, el)?;
    Ok(if r.is_some() { call.arg(1) } else { Value::NULL })
}
fn insert_adjacent_text(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 2, "insertAdjacentText")?;
    let wh = arg_str(cx, rt, call, 0)?;
    let text = arg_str(cx, rt, call, 1)?;
    domcore::check_capacity(cx, rt, 1)?;
    let t = cx.doc_mut().create_text(text);
    cx.s.borrow_mut().pending_free.push(t);
    insert_adjacent(cx, rt, n, &wh, t)?;
    UNDEF
}
fn insert_adjacent_html(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 2, "insertAdjacentHTML")?;
    let wh = arg_str(cx, rt, call, 0)?.to_ascii_lowercase();
    let markup = trusted_text(cx, rt, call.arg(1), Trusted::Html, "Element insertAdjacentHTML")?;
    let context = match wh.as_str() {
        "beforebegin" | "afterend" => {
            let p = domcore::parent(&cx.doc(), n);
            match p {
                Some(p) if !domcore::is_document(&cx.doc(), p) => {
                    if cx.doc().element(p).is_some() {
                        p
                    } else {
                        let b = domcore::create_element(cx, rt, Namespace::Html, "body")?;
                        cx.s.borrow_mut().pending_free.push(b);
                        b
                    }
                }
                _ => return Err(dom_err(cx, rt, "NoModificationAllowedError", "The element has no parent.")),
            }
        }
        "afterbegin" | "beforeend" => n,
        _ => return Err(dom_err(cx, rt, "SyntaxError", "The value provided is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'.")),
    };
    let frag = parse_fragment(cx, rt, context, &markup)?;
    insert_adjacent(cx, rt, n, &wh, frag)?;
    UNDEF
}

fn class_list(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    crate::attrs::token_list(cx, rt, n, "class", "classList")
}

fn element_names(which: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let v = {
            let d = cx.doc();
            match which {
                0 => namespace_uri(cx, &d, n),
                1 => prefix_of(cx, &d, n),
                2 => d.element(n).map(|e| e.name.as_str().to_string()),
                _ => Some(tag_name(cx, &d, n)),
            }
        };
        match v {
            Some(s) => sv(rt, &s),
            None => Ok(Value::NULL),
        }
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let (gid, sid) = reflect_str("id");
    let (gcl, scl) = reflect_str("class");
    let (gslot, sslot) = reflect_str("slot");
    // Con el que una pagina pide la entrada `element` de un elemento (Element Timing).
    let (gtiming, stiming) = reflect_str("elementtiming");
    let c = Cls::new(cx, "Element")
        .parent(reg.get("Node"))
        .getter("namespaceURI", element_names(0))
        .getter("prefix", element_names(1))
        .getter("localName", element_names(2))
        .getter("tagName", element_names(3))
        .accessor("id", gid, sid)
        .accessor("className", gcl, scl)
        .accessor("slot", gslot, sslot)
        .accessor("elementTiming", gtiming, stiming)
        .accessor("classList", class_list, |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let v = arg_str(cx, rt, call, 0)?;
            domcore::set_attribute(cx, rt, n, None, None, "class", &v)?;
            UNDEF
        })
        .method("hasAttributes", 0, has_attributes)
        .getter("attributes", crate::attrs::attributes_get)
        .method("getAttributeNames", 0, get_attribute_names)
        .method("getAttribute", 1, get_attribute)
        .method("getAttributeNS", 2, get_attribute_ns)
        .method("setAttribute", 2, set_attribute)
        .method("setAttributeNS", 3, set_attribute_ns)
        .method("removeAttribute", 1, remove_attribute)
        .method("removeAttributeNS", 2, remove_attribute_ns)
        .method("toggleAttribute", 1, toggle_attribute)
        .method("hasAttribute", 1, has_attribute)
        .method("hasAttributeNS", 2, has_attribute_ns)
        .method("getAttributeNode", 1, crate::attrs::get_attribute_node)
        .method("getAttributeNodeNS", 2, crate::attrs::get_attribute_node_ns)
        .method("setAttributeNode", 1, crate::attrs::set_attribute_node)
        .method("setAttributeNodeNS", 1, crate::attrs::set_attribute_node)
        .method("removeAttributeNode", 1, crate::attrs::remove_attribute_node)
        .method("closest", 1, closest)
        .method("matches", 1, matches_m)
        .method("webkitMatchesSelector", 1, matches_m)
        .method("getElementsByTagName", 1, by_tag_name)
        .method("getElementsByTagNameNS", 2, by_tag_name_ns)
        .method("getElementsByClassName", 1, by_class_name)
        .method("insertAdjacentElement", 2, insert_adjacent_element)
        .method("insertAdjacentText", 2, insert_adjacent_text)
        .method("insertAdjacentHTML", 2, insert_adjacent_html)
        .accessor("innerHTML", inner_html_get, inner_html_set)
        .accessor("outerHTML", outer_html_get, outer_html_set);
    let c = crate::geometry::element_mixin(c);
    let c = crate::node::parent_node_mixin(c);
    let c = crate::node::child_node_mixin(c, true);
    let c = (crate::areas::areas().fullscreen_element)(c);
    let c = crate::pointerlock::element_extras(c);
    let c = (crate::areas::areas().dom_element)(c);
    c.node(rt, reg);
    Ok(())
}

pub(crate) fn _unused(_: NodeData) {}
