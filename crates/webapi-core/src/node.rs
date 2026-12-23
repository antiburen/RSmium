//! `Node`, `CharacterData`, `Text`, `Comment`, `ProcessingInstruction`,
//! `DocumentType`, `DocumentFragment` y las mezclas `ParentNode` y `ChildNode`.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF, node_type};
use crate::domcore::{self, char_data, is_document, utf16_len};
use crate::exc::dom_err;
use crate::obj::NodeListData;
use rsm_dom::{Document, NodeData, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

/// Nodo de `this`, o TypeError.
#[doc(hidden)] // interno de rsm-webapi
pub fn this_node(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<NodeId> {
    match cx.node_of(rt, call.this) {
        Some(n) if cx.doc().get(n).is_some() => Ok(n),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
/// `v` es un nodo de otra ventana.
#[doc(hidden)] // interno de rsm-webapi
pub fn is_foreign_node(cx: &Cx, rt: &mut Runtime, v: Value) -> bool {
    crate::blank::owner_of(cx, rt, v).is_some_and(|(owner, _)| owner.node_of(rt, v).is_some())
}
/// Argumento que debe ser un `Node`.
pub fn arg_node(cx: &Cx, rt: &mut Runtime, call: &CallInfo, i: usize, what: &str) -> Res<NodeId> {
    match cx.node_of(rt, call.arg(i)) {
        Some(n) if cx.doc().get(n).is_some() => Ok(n),
        _ => Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'Node': parameter {} is not of type 'Node'.", i + 1))),
    }
}
/// Nodo que se va a insertar: uno de otra ventana del mismo runtime se trae a esta, pero solo
/// si `check` (las comprobaciones de la insercion, hechas sobre la copia) lo deja.
pub(crate) fn arg_node_moving(
    cx: &Cx,
    rt: &mut Runtime,
    call: &CallInfo,
    i: usize,
    what: &str,
    check: impl FnOnce(&Cx, &mut Runtime, NodeId) -> Res<()>,
) -> Res<NodeId> {
    if cx.node_of(rt, call.arg(i)).is_none()
        && let Some(plan) = crate::transplant::prepare(cx, rt, call.arg(i))?
    {
        check(cx, rt, plan.root())?;
        return crate::transplant::commit(cx, rt, plan);
    }
    arg_node(cx, rt, call, i, what)
}
pub(crate) fn arg_node_opt(cx: &Cx, rt: &mut Runtime, call: &CallInfo, i: usize, what: &str) -> Res<Option<NodeId>> {
    if call.arg(i).is_nullish() {
        return Ok(None);
    }
    arg_node(cx, rt, call, i, what).map(Some)
}

/// `nodeName`.
pub(crate) fn node_name(cx: &Cx, d: &Document, n: NodeId) -> String {
    match d.get(n).map(|x| &x.data) {
        Some(NodeData::Element(_)) => crate::element::tag_name(cx, d, n),
        Some(NodeData::Text(_)) => "#text".into(),
        Some(NodeData::Comment(_)) => "#comment".into(),
        Some(NodeData::Document) => "#document".into(),
        Some(NodeData::DocumentFragment) => "#document-fragment".into(),
        Some(NodeData::Doctype { name, .. }) => name.to_string(),
        Some(NodeData::ProcessingInstruction { target, .. }) => target.to_string(),
        None => String::new(),
    }
}

/// `textContent` (getter): `None` para documentos y doctypes.
pub(crate) fn text_content(d: &Document, n: NodeId) -> Option<String> {
    match d.get(n).map(|x| &x.data) {
        Some(NodeData::Element(_) | NodeData::DocumentFragment) => Some(d.text_content(n)),
        Some(NodeData::Text(t) | NodeData::Comment(t)) => Some(t.clone()),
        Some(NodeData::ProcessingInstruction { data, .. }) => Some(data.to_string()),
        _ => None,
    }
}

pub(crate) fn set_text_content(cx: &Cx, rt: &mut Runtime, n: NodeId, v: Value) -> Res<()> {
    let text = if v.is_nullish() { String::new() } else { to_str(cx, rt, v)? };
    let kind = cx.doc().get(n).map(|x| matches!(x.data, NodeData::Element(_) | NodeData::DocumentFragment));
    match kind {
        Some(true) => domcore::string_replace_all(cx, rt, n, &text),
        Some(false) if domcore::is_chardata(&cx.doc(), n) => {
            let len = domcore::node_length(&cx.doc(), n);
            domcore::replace_data(cx, rt, n, 0, len, &text)
        }
        _ => Ok(()),
    }
}

/// Documento propietario.
pub(crate) fn owner_document(cx: &Cx, n: NodeId) -> NodeId {
    let root = cx.tree_root(n);
    let d = cx.doc();
    if is_document(&d, root) {
        return root;
    }
    cx.s.borrow().owner_doc.get(&root).copied().filter(|&o| d.get(o).is_some()).unwrap_or_else(|| d.root())
}

fn get_owner_document(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if let Some(a) = crate::attrs::attr_of(cx, rt, call.this) {
        let o = crate::attrs::attr_owner(cx, a);
        let doc = o.map(|e| owner_document(cx, e)).unwrap_or_else(|| cx.doc().root());
        return cx.wrap(rt, doc);
    }
    let n = this_node(cx, rt, call)?;
    if is_document(&cx.doc(), n) {
        return Ok(Value::NULL);
    }
    let o = owner_document(cx, n);
    cx.wrap(rt, o)
}

/// "convert nodes into a node" de las mezclas `ParentNode`/`ChildNode`.
/// "convert nodes into a node". Con un solo nodo, de otra ventana, `check` (la validez de la
/// insercion) se hace antes de traerlo; con varios, como en los navegadores, van saliendo de
/// donde estaban al juntarse.
fn convert_nodes(cx: &Cx, rt: &mut Runtime, args: &[Value], check: impl Fn(&Cx, &mut Runtime, NodeId) -> Res<()>) -> Res<Option<NodeId>> {
    // Primero los textos, que pueden correr JS; los nodos de otra ventana se traen despues,
    // cuando ya nada puede cambiarlos.
    let mut items: Vec<Result<Value, NodeId>> = Vec::with_capacity(args.len());
    for &a in args {
        if cx.node_of(rt, a).is_some() || crate::transplant::is_foreign_node(cx, rt, a) {
            items.push(Ok(a));
            continue;
        }
        let t = to_str(cx, rt, a)?;
        domcore::check_capacity(cx, rt, 1)?;
        let n = cx.doc_mut().create_text(t);
        cx.s.borrow_mut().pending_free.push(n);
        items.push(Err(n));
    }
    let single = items.len() == 1;
    let mut nodes = Vec::with_capacity(items.len());
    for it in items {
        match it {
            Err(n) => nodes.push(n),
            Ok(a) => match cx.node_of(rt, a) {
                Some(n) => nodes.push(n),
                None => match crate::transplant::prepare(cx, rt, a)? {
                    Some(plan) => {
                        if single {
                            check(cx, rt, plan.root())?;
                        }
                        nodes.push(crate::transplant::commit(cx, rt, plan)?);
                    }
                    None => return Err(cx.type_error(rt, "The node provided belongs to a window that is no longer available.")),
                },
            },
        }
    }
    if nodes.len() == 1 {
        return Ok(Some(nodes[0]));
    }
    if nodes.is_empty() {
        return Ok(None);
    }
    domcore::check_capacity(cx, rt, 1)?;
    let frag = cx.doc_mut().create(NodeData::DocumentFragment);
    cx.s.borrow_mut().pending_free.push(frag);
    for n in nodes {
        domcore::append(cx, rt, n, frag)?;
    }
    Ok(Some(frag))
}

// ---- Node ----

fn node_type_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if crate::attrs::attr_of(cx, rt, call.this).is_some() {
        return num(2.0);
    }
    let n = this_node(cx, rt, call)?;
    num(node_type(&cx.doc(), n) as f64)
}
fn node_name_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if let Some(a) = crate::attrs::attr_of(cx, rt, call.this) {
        let q = crate::attrs::attr_qname(cx, a);
        return sv(rt, &q);
    }
    let n = this_node(cx, rt, call)?;
    let name = node_name(cx, &cx.doc(), n);
    sv(rt, &name)
}
fn node_value_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if let Some(a) = crate::attrs::attr_of(cx, rt, call.this) {
        let v = crate::attrs::attr_value(cx, a);
        return sv(rt, &v);
    }
    let n = this_node(cx, rt, call)?;
    let v = char_data(&cx.doc(), n);
    match v {
        Some(s) => sv(rt, &s),
        None => Ok(Value::NULL),
    }
}
fn node_value_set(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if let Some(a) = crate::attrs::attr_of(cx, rt, call.this) {
        let v = if call.arg(0).is_null() { String::new() } else { arg_str(cx, rt, call, 0)? };
        crate::attrs::set_attr_value(cx, rt, a, &v)?;
        return UNDEF;
    }
    let n = this_node(cx, rt, call)?;
    if domcore::is_chardata(&cx.doc(), n) {
        set_text_content(cx, rt, n, call.arg(0))?;
    }
    UNDEF
}
fn text_content_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if let Some(a) = crate::attrs::attr_of(cx, rt, call.this) {
        let v = crate::attrs::attr_value(cx, a);
        return sv(rt, &v);
    }
    let n = this_node(cx, rt, call)?;
    let t = text_content(&cx.doc(), n);
    match t {
        Some(s) => sv(rt, &s),
        None => Ok(Value::NULL),
    }
}
fn text_content_set(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if let Some(a) = crate::attrs::attr_of(cx, rt, call.this) {
        let v = if call.arg(0).is_null() { String::new() } else { arg_str(cx, rt, call, 0)? };
        crate::attrs::set_attr_value(cx, rt, a, &v)?;
        return UNDEF;
    }
    let n = this_node(cx, rt, call)?;
    set_text_content(cx, rt, n, call.arg(0))?;
    UNDEF
}

fn rel(f: fn(&rsm_dom::Node) -> Option<NodeId>) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        if crate::attrs::attr_of(cx, rt, call.this).is_some() {
            return Ok(Value::NULL);
        }
        let n = this_node(cx, rt, call)?;
        let r = cx.doc().get(n).and_then(f);
        cx.wrap_opt(rt, r)
    }
}

fn parent_element(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if crate::attrs::attr_of(cx, rt, call.this).is_some() {
        return Ok(Value::NULL);
    }
    let n = this_node(cx, rt, call)?;
    let p = {
        let d = cx.doc();
        d.get(n).and_then(|x| x.parent()).filter(|&p| d.element(p).is_some())
    };
    cx.wrap_opt(rt, p)
}

fn child_nodes(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if crate::attrs::attr_of(cx, rt, call.this).is_some() {
        let c = cx.c().get("NodeList");
        return cx.new_obj(rt, c, crate::obj::ObjData::NodeList(NodeListData::Empty));
    }
    let n = this_node(cx, rt, call)?;
    let v = cx.slot_get(rt, call.this, "childNodes")?;
    if v.is_object() {
        return Ok(v);
    }
    let l = crate::collections::live_list(cx, rt, n, crate::collections::CollKind::ChildNodes)?;
    cx.slot_set(rt, call.this, "childNodes", l)?;
    Ok(l)
}

fn has_child_nodes(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if crate::attrs::attr_of(cx, rt, call.this).is_some() {
        return boolean(false);
    }
    let n = this_node(cx, rt, call)?;
    boolean(cx.doc().get(n).and_then(|x| x.first_child()).is_some())
}

fn is_connected(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if crate::attrs::attr_of(cx, rt, call.this).is_some() {
        return boolean(false);
    }
    let n = this_node(cx, rt, call)?;
    boolean(cx.doc().is_connected(n))
}

fn base_uri(cx: &Cx, rt: &mut Runtime, _call: &CallInfo) -> HostResult {
    let b = crate::page::base_url(cx);
    sv(rt, b.as_str())
}

fn get_root_node(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if crate::attrs::attr_of(cx, rt, call.this).is_some() {
        return Ok(call.this);
    }
    let n = this_node(cx, rt, call)?;
    let composed = dict_bool(cx, rt, call.arg(0), "composed", false)?;
    let r = crate::shadow::root_node(cx, n, composed);
    cx.wrap(rt, r)
}

fn normalize(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let texts: Vec<NodeId> = {
        let d = cx.doc();
        d.descendants(n).filter(|&x| matches!(d.get(x).map(|y| &y.data), Some(NodeData::Text(_)))).collect()
    };
    for t in texts {
        let (alive, len) = {
            let d = cx.doc();
            (d.get(t).is_some() && d.get(t).and_then(|x| x.parent()).is_some(), domcore::node_length(&d, t))
        };
        if !alive {
            continue;
        }
        if len == 0 {
            domcore::remove(cx, rt, t, false)?;
            continue;
        }
        // Se juntan los Text contiguos siguientes.
        let mut data = String::new();
        let mut followers = Vec::new();
        {
            let d = cx.doc();
            let mut cur = d.get(t).and_then(|x| x.next_sibling());
            while let Some(c) = cur {
                match d.get(c).map(|x| &x.data) {
                    Some(NodeData::Text(s)) => {
                        data.push_str(s);
                        followers.push(c);
                    }
                    _ => break,
                }
                cur = d.get(c).and_then(|x| x.next_sibling());
            }
        }
        if followers.is_empty() {
            continue;
        }
        domcore::replace_data(cx, rt, t, len, 0, &data)?;
        let mut offset = len;
        for f in followers {
            let flen = domcore::node_length(&cx.doc(), f);
            crate::range::on_merge(cx, t, f, offset);
            offset += flen;
            domcore::remove(cx, rt, f, false)?;
        }
    }
    UNDEF
}

fn clone_node(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if let Some(a) = crate::attrs::attr_of(cx, rt, call.this) {
        return crate::attrs::clone_attr(cx, rt, a);
    }
    let n = this_node(cx, rt, call)?;
    let deep = to_bool(rt, call.arg(0));
    let c = domcore::clone_node(cx, rt, n, deep)?;
    let w = cx.wrap(rt, c)?;
    crate::insertion::detached_images(cx, rt, c)?;
    Ok(w)
}

/// "equals" del DOM Standard, iterativo.
pub(crate) fn nodes_equal(cx: &Cx, d: &Document, a: NodeId, b: NodeId) -> bool {
    let mut stack = vec![(a, b)];
    while let Some((x, y)) = stack.pop() {
        let (Some(nx), Some(ny)) = (d.get(x), d.get(y)) else { return false };
        let same = match (&nx.data, &ny.data) {
            (NodeData::Element(ex), NodeData::Element(ey)) => {
                crate::element::namespace_uri(cx, d, x) == crate::element::namespace_uri(cx, d, y)
                    && ex.name == ey.name
                    && crate::element::prefix_of(cx, d, x) == crate::element::prefix_of(cx, d, y)
                    && ex.attributes.len() == ey.attributes.len()
                    && ex.attributes.iter().all(|a| ey.attributes.iter().any(|b| a.name == b.name && a.namespace == b.namespace && a.value == b.value))
            }
            (NodeData::Text(p), NodeData::Text(q)) | (NodeData::Comment(p), NodeData::Comment(q)) => p == q,
            (NodeData::ProcessingInstruction { target: t1, data: d1 }, NodeData::ProcessingInstruction { target: t2, data: d2 }) => t1 == t2 && d1 == d2,
            (NodeData::Doctype { name: n1, public_id: p1, system_id: s1 }, NodeData::Doctype { name: n2, public_id: p2, system_id: s2 }) => {
                n1 == n2 && p1 == p2 && s1 == s2
            }
            (NodeData::Document, NodeData::Document) | (NodeData::DocumentFragment, NodeData::DocumentFragment) => true,
            _ => false,
        };
        if !same {
            return false;
        }
        let cx_: Vec<NodeId> = d.children(x).collect();
        let cy: Vec<NodeId> = d.children(y).collect();
        if cx_.len() != cy.len() {
            return false;
        }
        stack.extend(cx_.into_iter().zip(cy));
    }
    true
}

fn is_equal_node(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if let Some(a) = crate::attrs::attr_of(cx, rt, call.this) {
        let Some(b) = crate::attrs::attr_of(cx, rt, call.arg(0)) else { return boolean(false) };
        return boolean(crate::attrs::attrs_equal(cx, a, b));
    }
    let n = this_node(cx, rt, call)?;
    if call.arg(0).is_nullish() {
        return boolean(false);
    }
    let Some(o) = cx.node_of(rt, call.arg(0)) else {
        if crate::attrs::attr_of(cx, rt, call.arg(0)).is_some() {
            return boolean(false);
        }
        return Err(cx.type_error(rt, "Failed to execute 'isEqualNode' on 'Node': parameter 1 is not of type 'Node'."));
    };
    boolean(nodes_equal(cx, &cx.doc(), n, o))
}

fn is_same_node(_cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let a = call.this;
    let b = call.arg(0);
    boolean(rt.strict_equals(a, b))
}

pub(crate) const DISCONNECTED: u16 = 0x01;
pub(crate) const PRECEDING: u16 = 0x02;
pub(crate) const FOLLOWING: u16 = 0x04;
pub(crate) const CONTAINS: u16 = 0x08;
pub(crate) const CONTAINED_BY: u16 = 0x10;
pub(crate) const IMPL_SPECIFIC: u16 = 0x20;

/// Orden de documento: `true` si `a` precede a `b` (mismo arbol).
pub(crate) fn precedes(d: &Document, a: NodeId, b: NodeId) -> bool {
    if a == b {
        return false;
    }
    let pa: Vec<NodeId> = std::iter::once(a).chain(d.ancestors(a)).collect();
    let pb: Vec<NodeId> = std::iter::once(b).chain(d.ancestors(b)).collect();
    // Antepasado comun.
    let (mut i, mut j) = (pa.len(), pb.len());
    while i > 0 && j > 0 && pa[i - 1] == pb[j - 1] {
        i -= 1;
        j -= 1;
    }
    if i == 0 {
        return true; // a es antepasado de b
    }
    if j == 0 {
        return false;
    }
    let (ca, cb) = (pa[i - 1], pb[j - 1]);
    let mut cur = d.get(ca).and_then(|x| x.next_sibling());
    while let Some(c) = cur {
        if c == cb {
            return true;
        }
        cur = d.get(c).and_then(|x| x.next_sibling());
    }
    false
}

pub(crate) fn compare_position(d: &Document, this: NodeId, other: NodeId) -> u16 {
    if this == other {
        return 0;
    }
    if domcore::root_of(d, this) != domcore::root_of(d, other) {
        let base = DISCONNECTED | IMPL_SPECIFIC;
        return base | if other.index() < this.index() { PRECEDING } else { FOLLOWING };
    }
    if d.ancestors(this).any(|a| a == other) {
        return CONTAINS | PRECEDING;
    }
    if d.ancestors(other).any(|a| a == this) {
        return CONTAINED_BY | FOLLOWING;
    }
    if precedes(d, other, this) { PRECEDING } else { FOLLOWING }
}

fn compare_document_position(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let this_attr = crate::attrs::attr_of(cx, rt, call.this);
    let other_attr = crate::attrs::attr_of(cx, rt, call.arg(0));
    let other_node = cx.node_of(rt, call.arg(0));
    if other_attr.is_none() && other_node.is_none() {
        return Err(cx.type_error(rt, "Failed to execute 'compareDocumentPosition' on 'Node': parameter 1 is not of type 'Node'."));
    }
    if this_attr.is_some() || other_attr.is_some() {
        if rt.strict_equals(call.this, call.arg(0)) {
            return num(0.0);
        }
        // Atributos: se comparan por su elemento.
        let n1 = match this_attr {
            Some(a) => crate::attrs::attr_owner(cx, a),
            None => cx.node_of(rt, call.this),
        };
        let n2 = match other_attr {
            Some(a) => crate::attrs::attr_owner(cx, a),
            None => other_node,
        };
        let (Some(n1), Some(n2)) = (n1, n2) else { return num((DISCONNECTED | IMPL_SPECIFIC | PRECEDING) as f64) };
        if n1 == n2 {
            if let (Some(_), Some(_)) = (this_attr, other_attr) {
                return num((IMPL_SPECIFIC | PRECEDING) as f64);
            }
            return num(if this_attr.is_some() { (CONTAINS | PRECEDING) as f64 } else { (CONTAINED_BY | FOLLOWING) as f64 });
        }
        let r = compare_position(&cx.doc(), n1, n2);
        return num(r as f64);
    }
    let n = this_node(cx, rt, call)?;
    let o = other_node.unwrap_or(n);
    num(compare_position(&cx.doc(), n, o) as f64)
}

fn contains(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if crate::attrs::attr_of(cx, rt, call.this).is_some() {
        return boolean(rt.strict_equals(call.this, call.arg(0)));
    }
    let n = this_node(cx, rt, call)?;
    if call.arg(0).is_nullish() {
        return boolean(false);
    }
    let Some(o) = cx.node_of(rt, call.arg(0)) else {
        if crate::attrs::attr_of(cx, rt, call.arg(0)).is_some() {
            return boolean(false);
        }
        // Un nodo de otra ventana del runtime nunca esta dentro de este.
        if let Some((owner, _)) = crate::blank::owner_of(cx, rt, call.arg(0))
            && owner.node_of(rt, call.arg(0)).is_some()
        {
            return boolean(false);
        }
        return Err(cx.type_error(rt, "Failed to execute 'contains' on 'Node': parameter 1 is not of type 'Node'."));
    };
    boolean(domcore::is_inclusive_ancestor(&cx.doc(), n, o))
}

fn insert_before(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let p = this_node(cx, rt, call)?;
    need(cx, rt, call, 2, "insertBefore")?;
    let child = arg_node_opt(cx, rt, call, 1, "insertBefore")?;
    let node = arg_node_moving(cx, rt, call, 0, "insertBefore", |cx, rt, n| domcore::check_pre_insert(cx, rt, n, p, child))?;
    domcore::pre_insert(cx, rt, node, p, child)?;
    Ok(call.arg(0))
}
fn append_child(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let p = this_node(cx, rt, call)?;
    let node = arg_node_moving(cx, rt, call, 0, "appendChild", |cx, rt, n| domcore::check_pre_insert(cx, rt, n, p, None))?;
    domcore::append(cx, rt, node, p)?;
    Ok(call.arg(0))
}
fn replace_child(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let p = this_node(cx, rt, call)?;
    need(cx, rt, call, 2, "replaceChild")?;
    let child = arg_node(cx, rt, call, 1, "replaceChild")?;
    let node = arg_node_moving(cx, rt, call, 0, "replaceChild", |cx, rt, n| domcore::check_replace(cx, rt, child, n, p))?;
    domcore::replace(cx, rt, child, node, p)?;
    Ok(call.arg(1))
}
fn remove_child(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let p = this_node(cx, rt, call)?;
    let child = arg_node(cx, rt, call, 0, "removeChild")?;
    domcore::pre_remove(cx, rt, child, p)?;
    Ok(call.arg(0))
}

fn lookup_ns(cx: &Cx, d: &Document, n: NodeId, prefix: Option<&str>) -> Option<String> {
    // "locate a namespace".
    let el = match d.get(n).map(|x| &x.data) {
        Some(NodeData::Element(_)) => Some(n),
        Some(NodeData::Document) => d.children(n).find(|&c| d.element(c).is_some()),
        Some(NodeData::Doctype { .. } | NodeData::DocumentFragment) => None,
        _ => d.get(n).and_then(|x| x.parent()).filter(|&p| d.element(p).is_some()),
    };
    let mut cur = el;
    // `xml` y `xmlns` solo existen si hay un elemento desde el que buscar.
    if cur.is_some() {
        match prefix {
            Some("xml") => return Some(rsm_dom::XML_NAMESPACE.into()),
            Some("xmlns") => return Some(rsm_dom::XMLNS_NAMESPACE.into()),
            _ => {}
        }
    }
    while let Some(e) = cur {
        let ns = crate::element::namespace_uri(cx, d, e);
        let pre = crate::element::prefix_of(cx, d, e);
        if ns.is_some() && pre.as_deref() == prefix {
            return ns;
        }
        if let Some(el) = d.element(e) {
            for a in &el.attributes {
                let is_xmlns = a.namespace.is_some_and(|x| x == *rsm_dom::XMLNS_NAMESPACE);
                if !is_xmlns {
                    continue;
                }
                let matches = match prefix {
                    Some(p) => a.prefix.is_some_and(|x| x == *"xmlns") && a.name == *p,
                    None => a.prefix.is_none() && a.name == *"xmlns",
                };
                if matches {
                    return if a.value.is_empty() { None } else { Some(a.value.to_string()) };
                }
            }
        }
        cur = d.get(e).and_then(|x| x.parent()).filter(|&p| d.element(p).is_some());
    }
    None
}

fn lookup_namespace_uri(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let p = to_str_nullable(cx, rt, call.arg(0))?.filter(|p| !p.is_empty());
    let r = lookup_ns(cx, &cx.doc(), n, p.as_deref());
    match r {
        Some(s) => sv(rt, &s),
        None => Ok(Value::NULL),
    }
}
fn lookup_prefix(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let Some(ns) = to_str_nullable(cx, rt, call.arg(0))?.filter(|p| !p.is_empty()) else { return Ok(Value::NULL) };
    let found = {
        let d = cx.doc();
        let mut cur = match d.get(n).map(|x| &x.data) {
            Some(NodeData::Element(_)) => Some(n),
            Some(NodeData::Document) => d.children(n).find(|&c| d.element(c).is_some()),
            Some(NodeData::Doctype { .. } | NodeData::DocumentFragment) => None,
            _ => d.get(n).and_then(|x| x.parent()).filter(|&p| d.element(p).is_some()),
        };
        let mut out = None;
        while let Some(e) = cur {
            if crate::element::namespace_uri(cx, &d, e).as_deref() == Some(&*ns)
                && let Some(p) = crate::element::prefix_of(cx, &d, e)
            {
                out = Some(p.to_string());
                break;
            }
            if let Some(el) = d.element(e)
                && let Some(a) = el.attributes.iter().find(|a| a.prefix.is_some_and(|x| x == *"xmlns") && *a.value == *ns)
            {
                out = Some(a.name.as_str().to_string());
                break;
            }
            cur = d.get(e).and_then(|x| x.parent()).filter(|&p| d.element(p).is_some());
        }
        out
    };
    match found {
        Some(s) => sv(rt, &s),
        None => Ok(Value::NULL),
    }
}
fn is_default_namespace(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let ns = to_str_nullable(cx, rt, call.arg(0))?.filter(|p| !p.is_empty());
    let r = lookup_ns(cx, &cx.doc(), n, None);
    boolean(r == ns)
}

// ---- ParentNode ----

fn children(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    crate::collections::cached_collection(cx, rt, n, "children", crate::collections::CollKind::Children)
}
fn first_element_child(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let c = {
        let d = cx.doc();
        d.children(n).find(|&c| d.element(c).is_some())
    };
    cx.wrap_opt(rt, c)
}
fn last_element_child(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let c = {
        let d = cx.doc();
        let mut cur = d.get(n).and_then(|x| x.last_child());
        while let Some(c) = cur {
            if d.element(c).is_some() {
                break;
            }
            cur = d.get(c).and_then(|x| x.prev_sibling());
        }
        cur
    };
    cx.wrap_opt(rt, c)
}
fn child_element_count(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let d = cx.doc();
    num(d.children(n).filter(|&c| d.element(c).is_some()).count() as f64)
}
fn prepend(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let p = this_node(cx, rt, call)?;
    if let Some(node) = convert_nodes(cx, rt, &call.args, |cx, rt, n| domcore::check_pre_insert(cx, rt, n, p, None))? {
        let first = cx.doc().get(p).and_then(|x| x.first_child());
        domcore::pre_insert(cx, rt, node, p, first)?;
    }
    UNDEF
}
fn append(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let p = this_node(cx, rt, call)?;
    if let Some(node) = convert_nodes(cx, rt, &call.args, |cx, rt, n| domcore::check_pre_insert(cx, rt, n, p, None))? {
        domcore::append(cx, rt, node, p)?;
    }
    UNDEF
}
fn replace_children(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let p = this_node(cx, rt, call)?;
    let node = convert_nodes(cx, rt, &call.args, |cx, rt, n| domcore::check_pre_insert(cx, rt, n, p, None))?;
    if let Some(n) = node {
        domcore::check_pre_insert(cx, rt, n, p, None)?;
    }
    domcore::replace_all(cx, rt, node, p)?;
    UNDEF
}

/// El argumento `i`, ya compilado como lista de selectores. Las cadenas cortas, lo habitual,
/// se buscan en el cache sin copiarlas a una `String`.
pub(crate) fn selector_arg(cx: &Cx, rt: &mut Runtime, call: &CallInfo, i: usize) -> Res<Rc<rsm_css::SelectorList>> {
    let mut buf = [0u8; 128];
    match rt.short_ascii(call.arg(i), &mut buf) {
        Some(s) => parse_selectors(cx, rt, s),
        None => {
            let s = arg_str(cx, rt, call, i)?;
            parse_selectors(cx, rt, &s)
        }
    }
}

pub(crate) fn parse_selectors(cx: &Cx, rt: &mut Runtime, text: &str) -> Res<Rc<rsm_css::SelectorList>> {
    if text.len() > crate::limits::MAX_SELECTOR_BYTES {
        return Err(dom_err(cx, rt, "SyntaxError", "Selector too long."));
    }
    let cached = cx.ex.selectors.borrow().get(text).cloned();
    let parsed = match cached {
        Some(p) => p,
        None => {
            let p = rsm_css::parse_selector_list(text).map(Rc::new);
            if text.len() <= crate::limits::MAX_CACHED_SELECTOR_BYTES {
                let mut c = cx.ex.selectors.borrow_mut();
                if c.len() >= crate::limits::MAX_CACHED_SELECTORS {
                    c.clear();
                }
                c.insert(text.into(), p.clone());
            }
            p
        }
    };
    match parsed {
        Some(l) => Ok(l),
        None => Err(dom_err(cx, rt, "SyntaxError", &format!("'{}' is not a valid selector.", text.chars().take(200).collect::<String>()))),
    }
}

fn query_selector(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    need(cx, rt, call, 1, "querySelector")?;
    let list = selector_arg(cx, rt, call, 0)?;
    let r = {
        let d = cx.doc();
        let st = crate::state::StateView::new(cx);
        rsm_css::query_selector(&d, &st, n, &list)
    };
    cx.wrap_opt(rt, r)
}
fn query_selector_all(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    need(cx, rt, call, 1, "querySelectorAll")?;
    let list = selector_arg(cx, rt, call, 0)?;
    let r = {
        let d = cx.doc();
        let st = crate::state::StateView::new(cx);
        rsm_css::query_selector_all(&d, &st, n, &list)
    };
    crate::collections::static_list_pinned(cx, rt, &r, Some(n))
}

pub(crate) fn parent_node_mixin(c: Cls) -> Cls {
    c.getter("children", children)
        .getter("firstElementChild", first_element_child)
        .getter("lastElementChild", last_element_child)
        .getter("childElementCount", child_element_count)
        .method("prepend", 0, prepend)
        .method("append", 0, append)
        .method("replaceChildren", 0, replace_children)
        .method("querySelector", 1, query_selector)
        .method("querySelectorAll", 1, query_selector_all)
}

// ---- ChildNode ----

fn viable_sibling(d: &Document, n: NodeId, excluded: &[NodeId], forward: bool) -> Option<NodeId> {
    let mut cur = if forward { d.get(n).and_then(|x| x.next_sibling()) } else { d.get(n).and_then(|x| x.prev_sibling()) };
    while let Some(c) = cur {
        if !excluded.contains(&c) {
            return Some(c);
        }
        cur = if forward { d.get(c).and_then(|x| x.next_sibling()) } else { d.get(c).and_then(|x| x.prev_sibling()) };
    }
    None
}
fn arg_nodes(cx: &Cx, rt: &Runtime, args: &[Value]) -> Vec<NodeId> {
    args.iter().filter_map(|&a| cx.node_of(rt, a)).collect()
}
fn before(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let Some(parent) = domcore::parent(&cx.doc(), n) else { return UNDEF };
    let excluded = arg_nodes(cx, rt, &call.args);
    let prev = viable_sibling(&cx.doc(), n, &excluded, false);
    if let Some(node) = convert_nodes(cx, rt, &call.args, |cx, rt, x| domcore::check_pre_insert(cx, rt, x, parent, None))? {
        let reference = match prev {
            Some(p) => cx.doc().get(p).and_then(|x| x.next_sibling()),
            None => cx.doc().get(parent).and_then(|x| x.first_child()),
        };
        domcore::pre_insert(cx, rt, node, parent, reference)?;
    }
    UNDEF
}
fn after(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let Some(parent) = domcore::parent(&cx.doc(), n) else { return UNDEF };
    let excluded = arg_nodes(cx, rt, &call.args);
    let next = viable_sibling(&cx.doc(), n, &excluded, true);
    if let Some(node) = convert_nodes(cx, rt, &call.args, |cx, rt, x| domcore::check_pre_insert(cx, rt, x, parent, None))? {
        domcore::pre_insert(cx, rt, node, parent, next)?;
    }
    UNDEF
}
fn replace_with(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let Some(parent) = domcore::parent(&cx.doc(), n) else { return UNDEF };
    let excluded = arg_nodes(cx, rt, &call.args);
    let next = viable_sibling(&cx.doc(), n, &excluded, true);
    let node = convert_nodes(cx, rt, &call.args, |cx, rt, x| domcore::check_replace(cx, rt, n, x, parent))?;
    if domcore::parent(&cx.doc(), n) == Some(parent) {
        match node {
            Some(x) => domcore::replace(cx, rt, n, x, parent)?,
            None => domcore::remove(cx, rt, n, false)?,
        }
    } else if let Some(x) = node {
        domcore::pre_insert(cx, rt, x, parent, next)?;
    }
    UNDEF
}
fn remove(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    domcore::remove(cx, rt, n, false)?;
    UNDEF
}
fn prev_element_sibling(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let r = {
        let d = cx.doc();
        let mut cur = d.get(n).and_then(|x| x.prev_sibling());
        while let Some(c) = cur {
            if d.element(c).is_some() {
                break;
            }
            cur = d.get(c).and_then(|x| x.prev_sibling());
        }
        cur
    };
    cx.wrap_opt(rt, r)
}
fn next_element_sibling(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let r = {
        let d = cx.doc();
        let mut cur = d.get(n).and_then(|x| x.next_sibling());
        while let Some(c) = cur {
            if d.element(c).is_some() {
                break;
            }
            cur = d.get(c).and_then(|x| x.next_sibling());
        }
        cur
    };
    cx.wrap_opt(rt, r)
}

pub(crate) fn child_node_mixin(c: Cls, element_siblings: bool) -> Cls {
    let c = c.method("before", 0, before).method("after", 0, after).method("replaceWith", 0, replace_with).method("remove", 0, remove);
    if element_siblings { c.getter("previousElementSibling", prev_element_sibling).getter("nextElementSibling", next_element_sibling) } else { c }
}

// ---- CharacterData ----

fn this_chardata(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<(NodeId, String)> {
    let n = this_node(cx, rt, call)?;
    let d = char_data(&cx.doc(), n);
    match d {
        Some(s) => Ok((n, s)),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn substring_units(s: &str, offset: u32, count: u32) -> Option<String> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let len = units.len() as u32;
    if offset > len {
        return None;
    }
    let end = offset.saturating_add(count).min(len);
    Some(String::from_utf16_lossy(&units[offset as usize..end as usize]))
}
fn data_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (_, s) = this_chardata(cx, rt, call)?;
    sv(rt, &s)
}
fn data_set(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (n, s) = this_chardata(cx, rt, call)?;
    let v = if call.arg(0).is_null() { String::new() } else { arg_str(cx, rt, call, 0)? };
    domcore::replace_data(cx, rt, n, 0, utf16_len(&s), &v)?;
    UNDEF
}
fn length_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (_, s) = this_chardata(cx, rt, call)?;
    num(utf16_len(&s) as f64)
}
fn substring_data(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (_, s) = this_chardata(cx, rt, call)?;
    need(cx, rt, call, 2, "substringData")?;
    let off = to_u32(cx, rt, call.arg(0))?;
    let count = to_u32(cx, rt, call.arg(1))?;
    match substring_units(&s, off, count) {
        Some(r) => sv(rt, &r),
        None => Err(dom_err(cx, rt, "IndexSizeError", "The offset is greater than the node's length.")),
    }
}
fn append_data(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (n, s) = this_chardata(cx, rt, call)?;
    need(cx, rt, call, 1, "appendData")?;
    let v = arg_str(cx, rt, call, 0)?;
    domcore::replace_data(cx, rt, n, utf16_len(&s), 0, &v)?;
    UNDEF
}
fn insert_data(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (n, _) = this_chardata(cx, rt, call)?;
    need(cx, rt, call, 2, "insertData")?;
    let off = to_u32(cx, rt, call.arg(0))?;
    let v = arg_str(cx, rt, call, 1)?;
    domcore::replace_data(cx, rt, n, off, 0, &v)?;
    UNDEF
}
fn delete_data(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (n, _) = this_chardata(cx, rt, call)?;
    need(cx, rt, call, 2, "deleteData")?;
    let off = to_u32(cx, rt, call.arg(0))?;
    let count = to_u32(cx, rt, call.arg(1))?;
    domcore::replace_data(cx, rt, n, off, count, "")?;
    UNDEF
}
fn replace_data(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (n, _) = this_chardata(cx, rt, call)?;
    need(cx, rt, call, 3, "replaceData")?;
    let off = to_u32(cx, rt, call.arg(0))?;
    let count = to_u32(cx, rt, call.arg(1))?;
    let v = arg_str(cx, rt, call, 2)?;
    domcore::replace_data(cx, rt, n, off, count, &v)?;
    UNDEF
}

// ---- Text ----

pub(crate) fn split_text(cx: &Cx, rt: &mut Runtime, n: NodeId, offset: u32) -> Res<NodeId> {
    let s = char_data(&cx.doc(), n).unwrap_or_default();
    let len = utf16_len(&s);
    if offset > len {
        return Err(dom_err(cx, rt, "IndexSizeError", "The offset is greater than the Text node's length."));
    }
    let count = len - offset;
    let new_data = substring_units(&s, offset, count).unwrap_or_default();
    domcore::check_capacity(cx, rt, 1)?;
    let new_node = cx.doc_mut().create_text(new_data);
    let parent = domcore::parent(&cx.doc(), n);
    if let Some(p) = parent {
        let next = cx.doc().get(n).and_then(|x| x.next_sibling());
        domcore::insert(cx, rt, new_node, p, next, false)?;
        crate::range::on_split(cx, n, new_node, offset, p);
    } else {
        cx.s.borrow_mut().pending_free.push(new_node);
    }
    domcore::replace_data(cx, rt, n, offset, count, "")?;
    Ok(new_node)
}
fn split_text_m(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let off = to_u32(cx, rt, call.arg(0))?;
    let r = split_text(cx, rt, n, off)?;
    cx.wrap(rt, r)
}
fn whole_text(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_node(cx, rt, call)?;
    let s = {
        let d = cx.doc();
        let is_text = |x: NodeId| matches!(d.get(x).map(|y| &y.data), Some(NodeData::Text(_)));
        let mut first = n;
        while let Some(p) = d.get(first).and_then(|x| x.prev_sibling()).filter(|&p| is_text(p)) {
            first = p;
        }
        let mut out = String::new();
        let mut cur = Some(first);
        while let Some(c) = cur.filter(|&c| is_text(c)) {
            out.push_str(d.get(c).and_then(|x| x.as_text()).unwrap_or(""));
            cur = d.get(c).and_then(|x| x.next_sibling());
        }
        out
    };
    sv(rt, &s)
}

fn doctype_field(which: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_node(cx, rt, call)?;
        let v = match cx.doc().get(n).map(|x| &x.data) {
            Some(NodeData::Doctype { name, public_id, system_id }) => match which {
                0 => name.to_string(),
                1 => public_id.to_string(),
                _ => system_id.to_string(),
            },
            _ => String::new(),
        };
        sv(rt, &v)
    }
}

fn new_chardata(cx: &Cx, rt: &mut Runtime, call: &CallInfo, class: &str, mk: fn(String) -> NodeData) -> HostResult {
    let text = opt_str(cx, rt, call.arg(0))?.unwrap_or_default();
    domcore::check_capacity(cx, rt, 1)?;
    let n = cx.doc_mut().create(mk(text));
    let w = cx.wrap(rt, n)?;
    if let Some(nt) = call.new_target {
        // Subclases del script: prototipo de new.target.
        let p = rt.get_property(nt, "prototype").map_err(|e| cx.jerr(e))?;
        let base = rt.class_prototype(cx.c().get(class));
        if p.is_object() && !rt.strict_equals(p, base) {
            let f = cx.misc(rt, "setProto");
            call_fn(cx, rt, f, &[w, p])?;
        }
    }
    cx.s.borrow_mut().pending_free.push(n);
    Ok(w)
}
fn call_fn(cx: &Cx, rt: &mut Runtime, f: Value, args: &[Value]) -> Res<Value> {
    crate::bind::call(cx, rt, f, Value::UNDEFINED, args)
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let et = reg.get("EventTarget");
    let node = Cls::new(cx, "Node")
        .parent(et)
        .getter("nodeType", node_type_get)
        .getter("nodeName", node_name_get)
        .getter("baseURI", base_uri)
        .getter("isConnected", is_connected)
        .getter("ownerDocument", get_owner_document)
        .method("getRootNode", 0, get_root_node)
        .getter("parentNode", rel(|n| n.parent()))
        .getter("parentElement", parent_element)
        .method("hasChildNodes", 0, has_child_nodes)
        .getter("childNodes", child_nodes)
        .getter("firstChild", rel(|n| n.first_child()))
        .getter("lastChild", rel(|n| n.last_child()))
        .getter("previousSibling", rel(|n| n.prev_sibling()))
        .getter("nextSibling", rel(|n| n.next_sibling()))
        .accessor("nodeValue", node_value_get, node_value_set)
        .accessor("textContent", text_content_get, text_content_set)
        .method("normalize", 0, normalize)
        .method("cloneNode", 0, clone_node)
        .method("isEqualNode", 1, is_equal_node)
        .method("isSameNode", 1, is_same_node)
        .method("compareDocumentPosition", 1, compare_document_position)
        .method("contains", 1, contains)
        .method("lookupPrefix", 1, lookup_prefix)
        .method("lookupNamespaceURI", 1, lookup_namespace_uri)
        .method("isDefaultNamespace", 1, is_default_namespace)
        .method("insertBefore", 2, insert_before)
        .method("appendChild", 1, append_child)
        .method("replaceChild", 2, replace_child)
        .method("removeChild", 1, remove_child);
    let node = node.node(rt, reg);
    let consts: &[(&str, u16)] = &[
        ("ELEMENT_NODE", 1),
        ("ATTRIBUTE_NODE", 2),
        ("TEXT_NODE", 3),
        ("CDATA_SECTION_NODE", 4),
        ("ENTITY_REFERENCE_NODE", 5),
        ("ENTITY_NODE", 6),
        ("PROCESSING_INSTRUCTION_NODE", 7),
        ("COMMENT_NODE", 8),
        ("DOCUMENT_NODE", 9),
        ("DOCUMENT_TYPE_NODE", 10),
        ("DOCUMENT_FRAGMENT_NODE", 11),
        ("NOTATION_NODE", 12),
        ("DOCUMENT_POSITION_DISCONNECTED", DISCONNECTED),
        ("DOCUMENT_POSITION_PRECEDING", PRECEDING),
        ("DOCUMENT_POSITION_FOLLOWING", FOLLOWING),
        ("DOCUMENT_POSITION_CONTAINS", CONTAINS),
        ("DOCUMENT_POSITION_CONTAINED_BY", CONTAINED_BY),
        ("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", IMPL_SPECIFIC),
    ];
    crate::classes::constants(rt, node, consts)?;

    let cd = Cls::new(cx, "CharacterData")
        .parent(node)
        .accessor("data", data_get, data_set)
        .getter("length", length_get)
        .method("substringData", 2, substring_data)
        .method("appendData", 1, append_data)
        .method("insertData", 2, insert_data)
        .method("deleteData", 2, delete_data)
        .method("replaceData", 3, replace_data);
    let cd = child_node_mixin(cd, true).node(rt, reg);
    let text = Cls::new(cx, "Text")
        .parent(cd)
        .ctor(|cx, rt, call| new_chardata(cx, rt, call, "Text", NodeData::Text))
        .method("splitText", 1, split_text_m)
        .getter("wholeText", whole_text)
        .getter("assignedSlot", |_, _, _| Ok(Value::NULL))
        .node(rt, reg);
    Cls::new(cx, "CDATASection").parent(text).node(rt, reg);
    Cls::new(cx, "Comment").parent(cd).ctor(|cx, rt, call| new_chardata(cx, rt, call, "Comment", NodeData::Comment)).node(rt, reg);
    Cls::new(cx, "ProcessingInstruction")
        .parent(cd)
        .getter("target", |cx, rt, call| {
            let n = this_node(cx, rt, call)?;
            let t = match cx.doc().get(n).map(|x| &x.data) {
                Some(NodeData::ProcessingInstruction { target, .. }) => target.to_string(),
                _ => String::new(),
            };
            sv(rt, &t)
        })
        .node(rt, reg);
    let dt =
        Cls::new(cx, "DocumentType").parent(node).getter("name", doctype_field(0)).getter("publicId", doctype_field(1)).getter("systemId", doctype_field(2));
    child_node_mixin(dt, false).node(rt, reg);
    let frag = Cls::new(cx, "DocumentFragment")
        .parent(node)
        .ctor(|cx, rt, call| {
            domcore::check_capacity(cx, rt, 1)?;
            let n = cx.doc_mut().create(NodeData::DocumentFragment);
            let w = cx.wrap(rt, n)?;
            if let Some(nt) = call.new_target {
                let p = rt.get_property(nt, "prototype").map_err(|e| cx.jerr(e))?;
                let base = rt.class_prototype(cx.c().get("DocumentFragment"));
                if p.is_object() && !rt.strict_equals(p, base) {
                    let f = cx.misc(rt, "setProto");
                    call_fn(cx, rt, f, &[w, p])?;
                }
            }
            Ok(w)
        })
        .method("getElementById", 1, |cx, rt, call| {
            let n = this_node(cx, rt, call)?;
            let id = arg_str(cx, rt, call, 0)?;
            let r = {
                let d = cx.doc();
                if id.is_empty() {
                    None
                } else if d.get(n).is_some_and(|x| x.parent().is_none()) {
                    d.element_by_id_in(n, &id)
                } else {
                    d.descendants(n).find(|&x| d.element(x).and_then(|e| e.attr("id")) == Some(&id))
                }
            };
            cx.wrap_opt(rt, r)
        });
    (crate::areas::areas().dom_members)("DocumentFragment", parent_node_mixin(frag)).node(rt, reg);
    Ok(())
}
