//! `Attr`, `NamedNodeMap`, `DOMTokenList` y `DOMStringMap` (`dataset`).

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::domcore::{self, get_attr};
use crate::element::{arg_text, attr_lookup_name, find_attr, this_element};
use crate::exc::dom_err;
use crate::obj::{AttrData, ObjData};
use rsm_dom::{Atom, Document, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

// ---- Attr ----

/// Dato del objeto si es un `Attr`.
pub fn attr_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Attr(_))).then_some(d)
}
fn with_attr<R>(cx: &Cx, a: u64, f: impl FnOnce(&AttrData) -> R) -> Option<R> {
    match cx.s.borrow().objs.get(a) {
        Some(ObjData::Attr(x)) => Some(f(x)),
        _ => None,
    }
}
/// Elemento, espacio de nombres y nombre local de un `Attr` que sigue puesto.
#[doc(hidden)] // interno de rsm-webapi
pub fn attr_place(cx: &Cx, a: u64) -> Option<(NodeId, Option<Atom>, Atom)> {
    let owner = attr_owner(cx, a)?;
    with_attr(cx, a, |x| (owner, x.namespace, x.local))
}
pub(crate) fn attr_owner(cx: &Cx, a: u64) -> Option<NodeId> {
    with_attr(cx, a, |x| x.owner).flatten().filter(|&o| cx.doc().get(o).is_some())
}
pub(crate) fn attr_qname(cx: &Cx, a: u64) -> String {
    with_attr(cx, a, |x| match x.prefix {
        Some(p) => format!("{p}:{}", x.local),
        None => x.local.as_str().to_string(),
    })
    .unwrap_or_default()
}
pub fn attr_value(cx: &Cx, a: u64) -> String {
    let Some((owner, ns, local, own)) = with_attr(cx, a, |x| (x.owner, x.namespace, x.local, x.value.clone())) else { return String::new() };
    if let Some(o) = owner {
        let d = cx.doc();
        if let Some(e) = d.element(o)
            && let Some(at) = e.attributes.iter().find(|at| at.name == local && at.namespace == ns)
        {
            return at.value.to_string();
        }
    }
    own
}
/// El valor `v`, del script, de un `Attr`: puesto en un elemento, pasa antes por Trusted Types.
pub(crate) fn set_attr_value(cx: &Cx, rt: &mut Runtime, a: u64, v: Value) -> Res<()> {
    // `value`, `nodeValue` y `textContent` son DOMString: un valor de confianza pasa antes a cadena.
    let mut v = to_str(cx, rt, v)?;
    if crate::csp::requires_trusted(cx)
        && let Some((o, ns, local)) = attr_place(cx, a)
    {
        let given = rt.string(&v)?;
        if let Some(s) = crate::csp::trusted_attr(cx, rt, o, ns.map(Atom::as_str).as_deref(), &local.as_str(), given)? {
            v = s;
        }
    }
    let v = v.as_str();
    // Despues: la politica `default` puede haber movido el atributo.
    let Some((owner, ns, prefix, local)) = with_attr(cx, a, |x| (x.owner, x.namespace, x.prefix, x.local)) else { return Ok(()) };
    match owner {
        Some(o) if cx.doc().get(o).is_some() => domcore::set_attribute(cx, rt, o, ns, prefix, &local.as_str(), v),
        _ => {
            if let Some(ObjData::Attr(x)) = cx.s.borrow_mut().objs.get_mut(a) {
                x.value = v.to_string();
            }
            Ok(())
        }
    }
}
pub(crate) fn attrs_equal(cx: &Cx, a: u64, b: u64) -> bool {
    let ka = with_attr(cx, a, |x| (x.namespace, x.local));
    let kb = with_attr(cx, b, |x| (x.namespace, x.local));
    ka == kb && attr_value(cx, a) == attr_value(cx, b)
}
pub(crate) fn clone_attr(cx: &Cx, rt: &mut Runtime, a: u64) -> HostResult {
    let Some((ns, prefix, local)) = with_attr(cx, a, |x| (x.namespace, x.prefix, x.local)) else { return Ok(Value::NULL) };
    let value = attr_value(cx, a);
    new_attr(cx, rt, AttrData { owner: None, namespace: ns, prefix, local, value })
}
pub(crate) fn new_attr(cx: &Cx, rt: &mut Runtime, d: AttrData) -> HostResult {
    let c = cx.c().get("Attr");
    cx.new_obj(rt, c, ObjData::Attr(Box::new(d)))
}
fn cache_key(ns: Option<Atom>, local: Atom) -> String {
    match ns {
        Some(n) => format!("{n}|{local}"),
        None => format!("|{local}"),
    }
}
/// Objeto `Attr` (siempre el mismo) de un atributo del elemento.
#[doc(hidden)] // interno de rsm-webapi
pub fn attr_object(cx: &Cx, rt: &mut Runtime, el: NodeId, ns: Option<Atom>, prefix: Option<Atom>, local: Atom) -> HostResult {
    let w = cx.wrap(rt, el)?;
    let cache = cx.slot_obj(rt, w, "attrs")?;
    let key = cache_key(ns, local);
    let v = get(cx, rt, cache, &key)?;
    if v.is_object() && attr_of(cx, rt, v).is_some() {
        return Ok(v);
    }
    let a = new_attr(cx, rt, AttrData { owner: Some(el), namespace: ns, prefix, local, value: String::new() })?;
    cx.slot_set(rt, a, "el", w)?;
    define(cx, rt, cache, &key, a)?;
    Ok(a)
}
/// Al quitar un atributo, su objeto `Attr` (si existe) se queda con el valor y sin propietario.
pub(crate) fn detach_attr_objects(cx: &Cx, rt: &mut Runtime, el: NodeId, local: &str, ns: Option<Atom>, old: &str) -> Res<()> {
    let Some(w) = cx.existing_wrapper(rt, el) else { return Ok(()) };
    let cache = cx.slot_get(rt, w, "attrs")?;
    if !cache.is_object() {
        return Ok(());
    }
    let key = cache_key(ns, Atom::new(local));
    let v = get(cx, rt, cache, &key)?;
    if let Some(a) = attr_of(cx, rt, v) {
        if let Some(ObjData::Attr(x)) = cx.s.borrow_mut().objs.get_mut(a) {
            x.owner = None;
            x.value = old.to_string();
        }
        cx.slot_set(rt, v, "el", Value::UNDEFINED)?;
        rt.delete_property(cache, &key).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

fn this_attr(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match attr_of(cx, rt, call.this) {
        Some(a) => Ok(a),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

pub(crate) fn get_attribute_node(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let name = arg_str(cx, rt, call, 0)?;
    let name = attr_lookup_name(cx, n, &name);
    let found = find_attr(&cx.doc(), n, &name).map(|a| (a.namespace, a.prefix, a.name));
    match found {
        Some((ns, p, l)) => attr_object(cx, rt, n, ns, p, l),
        None => Ok(Value::NULL),
    }
}
pub(crate) fn get_attribute_node_ns(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let ns = to_str_nullable(cx, rt, call.arg(0))?.filter(|s| !s.is_empty());
    let local = arg_str(cx, rt, call, 1)?;
    let found = {
        let d = cx.doc();
        d.element(n).and_then(|e| {
            e.attributes.iter().find(|a| a.name == *local && a.namespace.map(|x| x.as_str().to_string()) == ns).map(|a| (a.namespace, a.prefix, a.name))
        })
    };
    match found {
        Some((ns, p, l)) => attr_object(cx, rt, n, ns, p, l),
        None => Ok(Value::NULL),
    }
}
pub(crate) fn set_attribute_node(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let Some(a) = attr_of(cx, rt, call.arg(0)) else {
        return Err(cx.type_error(rt, "Failed to execute 'setAttributeNode' on 'Element': parameter 1 is not of type 'Attr'."));
    };
    set_attr_node(cx, rt, n, a, call.arg(0))
}
fn set_attr_node(cx: &Cx, rt: &mut Runtime, n: NodeId, a: u64, av: Value) -> HostResult {
    // Trusted Types va antes de mirar el dueno, como el estandar: la politica puede cambiarlo.
    let verified = match with_attr(cx, a, |x| (x.namespace, x.local)) {
        Some((ns, local)) if crate::csp::requires_trusted(cx) => {
            let current = attr_value(cx, a);
            let v = rt.string(&current)?;
            crate::csp::trusted_attr(cx, rt, n, ns.map(Atom::as_str).as_deref(), &local.as_str(), v)?
        }
        _ => None,
    };
    let owner = attr_owner(cx, a);
    if owner.is_some() && owner != Some(n) {
        return Err(dom_err(cx, rt, "InUseAttributeError", "The node provided is an attribute node that is already an attribute of another Element."));
    }
    if owner == Some(n) {
        return Ok(av);
    }
    let Some((ns, prefix, local, value)) = with_attr(cx, a, |x| (x.namespace, x.prefix, x.local, x.value.clone())) else { return Ok(Value::NULL) };
    let old = {
        let d = cx.doc();
        d.element(n).and_then(|e| e.attributes.iter().find(|x| x.name == local && x.namespace == ns).map(|x| (x.prefix, x.value.to_string())))
    };
    let old_obj = match &old {
        Some((p, _)) => attr_object(cx, rt, n, ns, *p, local)?,
        None => Value::NULL,
    };
    if let Some((_, v)) = &old {
        detach_attr_objects(cx, rt, n, &local.as_str(), ns, v)?;
    }
    let value = verified.unwrap_or(value);
    domcore::set_attribute(cx, rt, n, ns, prefix, &local.as_str(), &value)?;
    if let Some(ObjData::Attr(x)) = cx.s.borrow_mut().objs.get_mut(a) {
        x.owner = Some(n);
    }
    let w = cx.wrap(rt, n)?;
    cx.slot_set(rt, av, "el", w)?;
    let cache = cx.slot_obj(rt, w, "attrs")?;
    define(cx, rt, cache, &cache_key(ns, local), av)?;
    Ok(old_obj)
}
pub(crate) fn remove_attribute_node(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let Some(a) = attr_of(cx, rt, call.arg(0)) else {
        return Err(cx.type_error(rt, "Failed to execute 'removeAttributeNode' on 'Element': parameter 1 is not of type 'Attr'."));
    };
    if attr_owner(cx, a) != Some(n) {
        return Err(dom_err(cx, rt, "NotFoundError", "The attribute is not owned by this element."));
    }
    let (ns, local) = with_attr(cx, a, |x| (x.namespace, x.local)).unwrap_or((None, Atom::new("")));
    domcore::remove_attribute(cx, rt, n, ns, &local.as_str())?;
    Ok(call.arg(0))
}

fn attr_field(which: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let a = this_attr(cx, rt, call)?;
        let v = match which {
            0 => with_attr(cx, a, |x| x.namespace.map(|n| n.as_str().to_string())).flatten(),
            1 => with_attr(cx, a, |x| x.prefix.map(|n| n.as_str().to_string())).flatten(),
            2 => with_attr(cx, a, |x| x.local.as_str().to_string()),
            _ => Some(attr_qname(cx, a)),
        };
        match v {
            Some(s) => sv(rt, &s),
            None => Ok(Value::NULL),
        }
    }
}

// ---- NamedNodeMap ----

pub(crate) fn attributes_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let v = cx.slot_get(rt, call.this, "attributes")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("NamedNodeMap");
    let m = cx.new_obj(rt, c, ObjData::Attributes(n))?;
    cx.slot_set(rt, m, "el", call.this)?;
    cx.slot_set(rt, call.this, "attributes", m)?;
    Ok(m)
}
fn map_el(cx: &Cx, data: u64) -> Option<NodeId> {
    match cx.s.borrow().objs.get(data) {
        Some(ObjData::Attributes(n)) => Some(*n),
        _ => None,
    }
}
fn this_map(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<NodeId> {
    match cx.obj_data(rt, call.this).and_then(|d| map_el(cx, d)) {
        Some(n) => Ok(n),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn attr_at(cx: &Cx, n: NodeId, i: u32) -> Option<(Option<Atom>, Option<Atom>, Atom)> {
    let d = cx.doc();
    d.element(n)?.attributes.get(i as usize).map(|a| (a.namespace, a.prefix, a.name))
}
fn map_len(cx: &Cx, n: NodeId) -> u32 {
    cx.doc().element(n).map_or(0, |e| e.attributes.len() as u32)
}
fn map_named(cx: &Cx, rt: &mut Runtime, n: NodeId, name: &str) -> HostResult {
    let name = attr_lookup_name(cx, n, name);
    let found = find_attr(&cx.doc(), n, &name).map(|a| (a.namespace, a.prefix, a.name));
    match found {
        Some((ns, p, l)) => attr_object(cx, rt, n, ns, p, l),
        None => Ok(Value::NULL),
    }
}

// ---- DOMTokenList ----

/// `DOMTokenList` de un atributo, cacheada en una ranura del elemento.
#[doc(hidden)] // interno de rsm-webapi
pub fn token_list(cx: &Cx, rt: &mut Runtime, n: NodeId, attr: &'static str, key: &str) -> HostResult {
    let w = cx.wrap(rt, n)?;
    let v = cx.slot_get(rt, w, key)?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("DOMTokenList");
    let l = cx.new_obj(rt, c, ObjData::TokenList { el: n, attr })?;
    cx.slot_set(rt, l, "el", w)?;
    cx.slot_set(rt, w, key, l)?;
    Ok(l)
}
fn this_tokens(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<(NodeId, &'static str)> {
    let r = cx.obj_data(rt, call.this).and_then(|d| match cx.s.borrow().objs.get(d) {
        Some(ObjData::TokenList { el, attr }) => Some((*el, *attr)),
        _ => None,
    });
    match r {
        Some(x) => Ok(x),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
/// El valor del atributo de la lista, sin copiarlo.
fn token_value<'d>(d: &'d Document, el: NodeId, attr: &str) -> Option<&'d str> {
    d.element(el)?.attributes.iter().find(|a| a.namespace.is_none() && a.name == *attr).map(|a| &*a.value)
}
/// Los tokens de `value`: separados por espacio ASCII, sin repetidos y en orden.
fn token_set(value: Option<&str>) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for t in value.unwrap_or_default().split_ascii_whitespace() {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}
fn token_count(cx: &Cx, el: NodeId, attr: &str) -> usize {
    token_set(token_value(&cx.doc(), el, attr)).len()
}
fn token_at(cx: &Cx, el: NodeId, attr: &str, i: u32) -> Option<String> {
    token_set(token_value(&cx.doc(), el, attr)).get(i as usize).map(|t| t.to_string())
}
/// Aplica `change` a los tokens y escribe el resultado ("update steps"): sin atributo y sin
/// tokens no se escribe nada. Si `change` devuelve `false`, el atributo no se toca. `args` son
/// los tokens que trae la llamada.
fn update_tokens(
    cx: &Cx,
    rt: &mut Runtime,
    el: NodeId,
    attr: &str,
    args: &[String],
    change: impl for<'s> FnOnce(&mut Vec<&'s str>, &'s [String]) -> bool,
) -> Res<()> {
    let value = {
        let d = cx.doc();
        let old = token_value(&d, el, attr);
        let mut list = token_set(old);
        (change(&mut list, args) && (old.is_some() || !list.is_empty())).then(|| list.join(" "))
    };
    match value {
        Some(v) => domcore::set_attribute(cx, rt, el, None, None, attr, &v),
        None => Ok(()),
    }
}
fn check_token(cx: &Cx, rt: &mut Runtime, t: &str) -> Res<()> {
    if t.is_empty() {
        return Err(dom_err(cx, rt, "SyntaxError", "The token provided must not be empty."));
    }
    if t.contains(|c: char| c.is_ascii_whitespace()) {
        return Err(dom_err(cx, rt, "InvalidCharacterError", "The token provided contains HTML space characters, which are not valid in tokens."));
    }
    Ok(())
}
/// Los argumentos de `add` y `remove`: se convierten todos y despues se comprueban.
fn token_args(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Vec<String>> {
    let mut out = Vec::with_capacity(call.args.len());
    for i in 0..call.args.len() {
        out.push(arg_str(cx, rt, call, i)?);
    }
    for t in &out {
        check_token(cx, rt, t)?;
    }
    Ok(out)
}
fn tl_add(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (el, attr) = this_tokens(cx, rt, call)?;
    let new = token_args(cx, rt, call)?;
    update_tokens(cx, rt, el, attr, &new, |list, new| {
        for t in new {
            if !list.contains(&t.as_str()) {
                list.push(t);
            }
        }
        true
    })?;
    UNDEF
}
fn tl_remove(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (el, attr) = this_tokens(cx, rt, call)?;
    let rm = token_args(cx, rt, call)?;
    update_tokens(cx, rt, el, attr, &rm, |list, rm| {
        list.retain(|x| !rm.iter().any(|r| r == x));
        true
    })?;
    UNDEF
}
fn tl_toggle(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (el, attr) = this_tokens(cx, rt, call)?;
    need(cx, rt, call, 1, "toggle")?;
    let t = arg_str(cx, rt, call, 0)?;
    check_token(cx, rt, &t)?;
    let force = if call.arg(1).is_undefined() { None } else { Some(to_bool(rt, call.arg(1))) };
    let mut present = false;
    update_tokens(cx, rt, el, attr, std::slice::from_ref(&t), |list, t| {
        let t = t[0].as_str();
        if list.contains(&t) {
            present = force == Some(true);
            if !present {
                list.retain(|x| *x != t);
            }
            !present
        } else {
            present = force != Some(false);
            if present {
                list.push(t);
            }
            present
        }
    })?;
    boolean(present)
}
fn tl_contains(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (el, attr) = this_tokens(cx, rt, call)?;
    need(cx, rt, call, 1, "contains")?;
    let mut buf = [0; 64];
    let t = arg_text(cx, rt, call.arg(0), &mut buf)?;
    let d = cx.doc();
    boolean(token_value(&d, el, attr).is_some_and(|v| v.split_ascii_whitespace().any(|x| x == t)))
}
fn tl_replace(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (el, attr) = this_tokens(cx, rt, call)?;
    need(cx, rt, call, 2, "replace")?;
    let both = [arg_str(cx, rt, call, 0)?, arg_str(cx, rt, call, 1)?];
    if both.iter().any(|t| t.is_empty()) {
        return Err(dom_err(cx, rt, "SyntaxError", "The token provided must not be empty."));
    }
    check_token(cx, rt, &both[0])?;
    check_token(cx, rt, &both[1])?;
    let mut found = false;
    update_tokens(cx, rt, el, attr, &both, |list, both| {
        let (old, new) = (both[0].as_str(), both[1].as_str());
        let Some(i) = list.iter().position(|x| *x == old) else { return false };
        found = true;
        // El primero de los dos se queda con el nombre nuevo y el otro se va.
        match list.iter().position(|x| *x == new) {
            Some(j) if j != i => {
                list[i.min(j)] = new;
                list.remove(i.max(j));
            }
            _ => list[i] = new,
        }
        true
    })?;
    boolean(found)
}
/// Tokens admitidos por `relList` (para `supports`).
fn supported_tokens(attr: &str) -> Option<&'static [&'static str]> {
    match attr {
        "rel" => Some(&[
            "alternate",
            "stylesheet",
            "icon",
            "preload",
            "modulepreload",
            "prefetch",
            "dns-prefetch",
            "preconnect",
            "noopener",
            "noreferrer",
            "opener",
            "manifest",
            "search",
            "next",
            "prev",
            "canonical",
            "author",
            "help",
            "license",
            "nofollow",
            "tag",
            "bookmark",
            "external",
        ]),
        "sandbox" => Some(&[
            "allow-forms",
            "allow-modals",
            "allow-popups",
            "allow-same-origin",
            "allow-scripts",
            "allow-top-navigation",
            "allow-downloads",
            "allow-popups-to-escape-sandbox",
        ]),
        _ => None,
    }
}

// ---- dataset ----

fn data_attr_name(prop: &str) -> Option<String> {
    // camelCase -> data-kebab-case; '-' seguido de minuscula no se admite.
    let b = prop.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'-' && b.get(i + 1).is_some_and(|c| c.is_ascii_lowercase()) {
            return None;
        }
    }
    let mut out = String::from("data-");
    for c in prop.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    Some(out)
}
fn data_prop_name(attr: &str) -> Option<String> {
    let rest = attr.strip_prefix("data-")?;
    if rest.chars().any(|c| c.is_ascii_uppercase()) {
        return None;
    }
    let mut out = String::new();
    let mut up = false;
    for c in rest.chars() {
        if up && c.is_ascii_lowercase() {
            out.push(c.to_ascii_uppercase());
            up = false;
            continue;
        }
        if up {
            out.push('-');
            up = false;
        }
        if c == '-' {
            up = true;
        } else {
            out.push(c);
        }
    }
    if up {
        out.push('-');
    }
    Some(out)
}
/// `attr` es el atributo que nombra `dataset[prop]` (lo que daria [`data_attr_name`]).
fn is_data_attr(attr: &str, prop: &str) -> bool {
    let Some(rest) = attr.strip_prefix("data-") else { return false };
    let mut rest = rest.bytes();
    prop.bytes().all(|b| if b.is_ascii_uppercase() { rest.next() == Some(b'-') && rest.next() == Some(b.to_ascii_lowercase()) } else { rest.next() == Some(b) })
        && rest.next().is_none()
}
/// El valor de `dataset[prop]`, sin copias: leer `dataset` es frecuente.
fn data_value<'d>(d: &'d Document, el: NodeId, prop: &str) -> Option<&'d str> {
    // '-' seguido de minuscula no nombra ningun atributo.
    if prop.as_bytes().windows(2).any(|w| w[0] == b'-' && w[1].is_ascii_lowercase()) {
        return None;
    }
    d.element(el)?.attributes.iter().find(|a| a.namespace.is_none() && is_data_attr(&a.name.as_str(), prop)).map(|a| &*a.value)
}
fn dataset_el(cx: &Cx, data: u64) -> Option<NodeId> {
    match cx.s.borrow().objs.get(data) {
        Some(ObjData::Dataset(n)) => Some(*n),
        _ => None,
    }
}
pub(crate) fn dataset_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let v = cx.slot_get(rt, call.this, "dataset")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("DOMStringMap");
    let m = cx.new_obj(rt, c, ObjData::Dataset(n))?;
    cx.slot_set(rt, m, "el", call.this)?;
    cx.slot_set(rt, call.this, "dataset", m)?;
    Ok(m)
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "Attr")
        .parent(reg.get("Node"))
        .getter("namespaceURI", attr_field(0))
        .getter("prefix", attr_field(1))
        .getter("localName", attr_field(2))
        .getter("name", attr_field(3))
        .accessor(
            "value",
            |cx, rt, call| {
                let a = this_attr(cx, rt, call)?;
                let v = attr_value(cx, a);
                sv(rt, &v)
            },
            |cx, rt, call| {
                let a = this_attr(cx, rt, call)?;
                set_attr_value(cx, rt, a, call.arg(0))?;
                UNDEF
            },
        )
        .getter("ownerElement", |cx, rt, call| {
            let a = this_attr(cx, rt, call)?;
            let o = attr_owner(cx, a);
            cx.wrap_opt(rt, o)
        })
        .getter("specified", |_, _, _| boolean(true))
        .obj(rt, reg);
    Cls::new(cx, "NamedNodeMap")
        .movable()
        .getter("length", |cx, rt, call| {
            let n = this_map(cx, rt, call)?;
            num(map_len(cx, n) as f64)
        })
        .method("item", 1, |cx, rt, call| {
            let n = this_map(cx, rt, call)?;
            let i = to_u32(cx, rt, call.arg(0))?;
            match attr_at(cx, n, i) {
                Some((ns, p, l)) => attr_object(cx, rt, n, ns, p, l),
                None => Ok(Value::NULL),
            }
        })
        .method("getNamedItem", 1, |cx, rt, call| {
            let n = this_map(cx, rt, call)?;
            let name = arg_str(cx, rt, call, 0)?;
            map_named(cx, rt, n, &name)
        })
        .method("getNamedItemNS", 2, |cx, rt, call| {
            let n = this_map(cx, rt, call)?;
            let ns = to_str_nullable(cx, rt, call.arg(0))?.filter(|s| !s.is_empty());
            let local = arg_str(cx, rt, call, 1)?;
            let found = {
                let d = cx.doc();
                d.element(n).and_then(|e| {
                    e.attributes.iter().find(|a| a.name == *local && a.namespace.map(|x| x.as_str().to_string()) == ns).map(|a| (a.namespace, a.prefix, a.name))
                })
            };
            match found {
                Some((ns, p, l)) => attr_object(cx, rt, n, ns, p, l),
                None => Ok(Value::NULL),
            }
        })
        .method("setNamedItem", 1, |cx, rt, call| {
            let n = this_map(cx, rt, call)?;
            let Some(a) = attr_of(cx, rt, call.arg(0)) else { return Err(cx.type_error(rt, "parameter 1 is not of type 'Attr'.")) };
            set_attr_node(cx, rt, n, a, call.arg(0))
        })
        .method("setNamedItemNS", 1, |cx, rt, call| {
            let n = this_map(cx, rt, call)?;
            let Some(a) = attr_of(cx, rt, call.arg(0)) else { return Err(cx.type_error(rt, "parameter 1 is not of type 'Attr'.")) };
            set_attr_node(cx, rt, n, a, call.arg(0))
        })
        .method("removeNamedItem", 1, |cx, rt, call| {
            let n = this_map(cx, rt, call)?;
            let name = arg_str(cx, rt, call, 0)?;
            let obj = map_named(cx, rt, n, &name)?;
            let Some(a) = attr_of(cx, rt, obj) else { return Err(dom_err(cx, rt, "NotFoundError", "No item with that name was found.")) };
            let (ns, local) = with_attr(cx, a, |x| (x.namespace, x.local)).unwrap_or((None, Atom::new("")));
            domcore::remove_attribute(cx, rt, n, ns, &local.as_str())?;
            Ok(obj)
        })
        .method("removeNamedItemNS", 2, |cx, rt, call| {
            let n = this_map(cx, rt, call)?;
            let ns = to_str_nullable(cx, rt, call.arg(0))?.filter(|s| !s.is_empty());
            let local = arg_str(cx, rt, call, 1)?;
            let found = {
                let d = cx.doc();
                d.element(n).and_then(|e| {
                    e.attributes.iter().find(|a| a.name == *local && a.namespace.map(|x| x.as_str().to_string()) == ns).map(|a| (a.namespace, a.prefix, a.name))
                })
            };
            let Some((ns, p, l)) = found else { return Err(dom_err(cx, rt, "NotFoundError", "No item with that name was found.")) };
            let obj = attr_object(cx, rt, n, ns, p, l)?;
            domcore::remove_attribute(cx, rt, n, ns, &l.as_str())?;
            Ok(obj)
        })
        .indexed(
            |cx, rt, d, i| {
                let Some(n) = map_el(cx, d) else { return Ok(None) };
                match attr_at(cx, n, i) {
                    Some((ns, p, l)) => attr_object(cx, rt, n, ns, p, l).map(Some),
                    None => Ok(None),
                }
            },
            |cx, _, d| map_el(cx, d).map_or(0, |n| map_len(cx, n)),
        )
        .named_getter(|cx, rt, d, name| {
            let Some(n) = map_el(cx, d) else { return Ok(None) };
            let v = map_named(cx, rt, n, name)?;
            Ok(v.is_object().then_some(v))
        })
        .obj(rt, reg);
    Cls::new(cx, "DOMTokenList")
        .movable()
        .getter("length", |cx, rt, call| {
            let (el, attr) = this_tokens(cx, rt, call)?;
            num(token_count(cx, el, attr) as f64)
        })
        .accessor(
            "value",
            |cx, rt, call| {
                let (el, attr) = this_tokens(cx, rt, call)?;
                let v = get_attr(&cx.doc(), el, attr).unwrap_or_default();
                sv(rt, &v)
            },
            |cx, rt, call| {
                let (el, attr) = this_tokens(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                domcore::set_attribute(cx, rt, el, None, None, attr, &v)?;
                UNDEF
            },
        )
        .method("toString", 0, |cx, rt, call| {
            let (el, attr) = this_tokens(cx, rt, call)?;
            let v = get_attr(&cx.doc(), el, attr).unwrap_or_default();
            sv(rt, &v)
        })
        .method("item", 1, |cx, rt, call| {
            let (el, attr) = this_tokens(cx, rt, call)?;
            let i = to_u32(cx, rt, call.arg(0))?;
            match token_at(cx, el, attr, i) {
                Some(t) => sv(rt, &t),
                None => Ok(Value::NULL),
            }
        })
        .method("contains", 1, tl_contains)
        .method("add", 0, tl_add)
        .method("remove", 0, tl_remove)
        .method("toggle", 1, tl_toggle)
        .method("replace", 2, tl_replace)
        .method("supports", 1, |cx, rt, call| {
            let (_, attr) = this_tokens(cx, rt, call)?;
            let t = arg_str(cx, rt, call, 0)?.to_ascii_lowercase();
            match supported_tokens(attr) {
                Some(list) => boolean(list.contains(&t.as_str())),
                None => Err(cx.type_error(rt, &format!("DOMTokenList has no supported tokens for '{attr}'."))),
            }
        })
        .indexed(
            |cx, rt, d, i| {
                let r = match cx.s.borrow().objs.get(d) {
                    Some(ObjData::TokenList { el, attr }) => Some((*el, *attr)),
                    _ => None,
                };
                let Some((el, attr)) = r else { return Ok(None) };
                Ok(token_at(cx, el, attr, i).map(|t| rt.string(&t)).transpose()?)
            },
            |cx, _, d| {
                let r = match cx.s.borrow().objs.get(d) {
                    Some(ObjData::TokenList { el, attr }) => Some((*el, *attr)),
                    _ => None,
                };
                r.map_or(0, |(el, attr)| token_count(cx, el, attr) as u32)
            },
        )
        .obj(rt, reg);
    Cls::new(cx, "DOMStringMap")
        .movable()
        .named_properties_first()
        .named_getter(|cx, rt, d, name| {
            let Some(n) = dataset_el(cx, d) else { return Ok(None) };
            let v = data_value(&cx.doc(), n, name).map(Box::<str>::from);
            Ok(v.map(|s| rt.string(&s)).transpose()?)
        })
        .named_setter(|cx, rt, d, name, v| {
            let Some(n) = dataset_el(cx, d) else { return Ok(false) };
            let Some(attr) = data_attr_name(name) else {
                return Err(dom_err(cx, rt, "SyntaxError", &format!("'{name}' is not a valid property name.")));
            };
            if !crate::element::valid_name(&attr) {
                return Err(dom_err(cx, rt, "InvalidCharacterError", "Invalid attribute name."));
            }
            let s = to_str(cx, rt, v)?;
            domcore::set_attribute(cx, rt, n, None, None, &attr, &s)?;
            Ok(true)
        })
        .named_deleter(|cx, rt, d, name| {
            let Some(n) = dataset_el(cx, d) else { return Ok(true) };
            if let Some(attr) = data_attr_name(name) {
                domcore::remove_attribute(cx, rt, n, None, &attr)?;
            }
            Ok(true)
        })
        .named_enum(|cx, _, d| {
            let Some(n) = dataset_el(cx, d) else { return Vec::new() };
            let doc = cx.doc();
            doc.element(n)
                .map(|e| e.attributes.iter().filter(|a| a.namespace.is_none()).filter_map(|a| data_prop_name(&a.name.as_str())).collect())
                .unwrap_or_default()
        })
        .obj(rt, reg);
    Ok(())
}

/// Iteradores de `DOMTokenList` y `NamedNodeMap`.
pub(crate) fn install(rt: &mut Runtime) -> Result<(), rsm_js::JsError> {
    rt.eval_internal(
        "(() => { const A = Array.prototype, d = (o, k, v) => Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: typeof k === 'string' });\
         const p = DOMTokenList.prototype; d(p, 'forEach', A.forEach); d(p, 'entries', A.entries); d(p, 'keys', A.keys); d(p, 'values', A.values); d(p, Symbol.iterator, A.values);\
         d(NamedNodeMap.prototype, Symbol.iterator, A.values); })()",
        "rsm:atributos",
    )?;
    Ok(())
}
