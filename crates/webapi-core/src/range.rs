//! `Range` (vivos, con su ajuste en cada mutacion), `StaticRange` y `Selection`.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::domcore::{self, child_count, index_of, is_inclusive_ancestor, node_length, root_of};
use crate::exc::dom_err;
use crate::node::{arg_node, compare_position, this_node};
use crate::obj::ObjData;
use rsm_dom::{Document, NodeData, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::cmp::Ordering;
use std::rc::Rc;

/// Profundidad maxima que recorren `extractContents` y `cloneContents`.
pub const MAX_RANGE_DEPTH: usize = 512;

#[derive(Clone, Copy)]
#[doc(hidden)] // interno de rsm-webapi
pub struct RangeData {
    pub start: (NodeId, u32),
    pub end: (NodeId, u32),
}

pub(crate) fn ranges(cx: &Cx) -> Vec<u64> {
    let mut p = cx.page.borrow_mut();
    let s = cx.s.borrow();
    p.ev.live_ranges.retain(|&d| matches!(s.objs.get(d), Some(ObjData::Range(_))));
    p.ev.live_ranges.clone()
}
fn update(cx: &Cx, f: impl Fn(&Document, &mut RangeData)) {
    let list = ranges(cx);
    if list.is_empty() {
        return;
    }
    let d = cx.doc();
    let mut s = cx.s.borrow_mut();
    for r in list {
        if let Some(ObjData::Range(x)) = s.objs.get_mut(r) {
            f(&d, x);
        }
    }
}

pub(crate) fn has_live(cx: &Cx) -> bool {
    !cx.page.borrow().ev.live_ranges.is_empty()
}

pub(crate) fn on_insert(cx: &Cx, parent: NodeId, child: Option<NodeId>, count: u32) {
    if !has_live(cx) {
        return;
    }
    // El indice solo se calcula si algun extremo esta en `parent`.
    let idx = std::cell::Cell::new(None::<u32>);
    update(cx, |d, r| {
        for b in [&mut r.start, &mut r.end] {
            if b.0 != parent {
                continue;
            }
            let i = match idx.get() {
                Some(i) => i,
                None => {
                    let i = match child {
                        Some(c) => index_of(d, c),
                        None => child_count(d, parent),
                    };
                    idx.set(Some(i));
                    i
                }
            };
            if b.1 > i {
                b.1 += count;
            }
        }
    });
}
pub(crate) fn on_remove(cx: &Cx, node: NodeId, parent: NodeId, idx: u32) {
    update(cx, |d, r| {
        for b in [&mut r.start, &mut r.end] {
            if is_inclusive_ancestor(d, node, b.0) {
                *b = (parent, idx);
            } else if b.0 == parent && b.1 > idx {
                b.1 -= 1;
            }
        }
    });
    // La seleccion tambien es un rango vivo; no hace falta mas.
}
pub(crate) fn on_replace_data(cx: &Cx, node: NodeId, offset: u32, count: u32, len: u32) {
    update(cx, |_, r| {
        for b in [&mut r.start, &mut r.end] {
            if b.0 != node {
                continue;
            }
            if b.1 > offset && b.1 <= offset + count {
                b.1 = offset;
            } else if b.1 > offset + count {
                b.1 = b.1 + len - count;
            }
        }
    });
}
pub(crate) fn on_split(cx: &Cx, old: NodeId, new: NodeId, offset: u32, parent: NodeId) {
    update(cx, |d, r| {
        let oi = index_of(d, old);
        for b in [&mut r.start, &mut r.end] {
            if b.0 == old && b.1 > offset {
                *b = (new, b.1 - offset);
            } else if b.0 == parent && b.1 == oi + 1 {
                b.1 += 1;
            }
        }
    });
}
pub(crate) fn on_merge(cx: &Cx, into: NodeId, from: NodeId, offset: u32) {
    update(cx, |d, r| {
        let parent = d.get(from).and_then(|x| x.parent());
        let fi = index_of(d, from);
        for b in [&mut r.start, &mut r.end] {
            if b.0 == from {
                *b = (into, offset + b.1);
            } else if Some(b.0) == parent && b.1 == fi {
                *b = (into, offset);
            }
        }
    });
}

/// Compara dos puntos frontera del mismo arbol.
pub(crate) fn cmp_points(d: &Document, a: (NodeId, u32), b: (NodeId, u32)) -> Ordering {
    if a.0 == b.0 {
        return a.1.cmp(&b.1);
    }
    let pos = compare_position(d, a.0, b.0);
    if pos & crate::node::FOLLOWING == 0 && pos & crate::node::CONTAINED_BY == 0 {
        // b precede a: se invierte.
        return cmp_points(d, b, a).reverse();
    }
    if pos & crate::node::CONTAINED_BY != 0 {
        // a.0 es antepasado de b.0.
        let mut child = b.0;
        while let Some(p) = d.get(child).and_then(|x| x.parent()) {
            if p == a.0 {
                break;
            }
            child = p;
        }
        if index_of(d, child) < a.1 {
            return Ordering::Greater;
        }
    }
    Ordering::Less
}

fn range_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<(u64, RangeData)> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Range(r)) => Some((d, **r)),
        _ => None,
    }
}
fn this_range(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<(u64, RangeData)> {
    match range_of(cx, rt, call.this) {
        Some(x) => Ok(x),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn store(cx: &Cx, rt: &mut Runtime, v: Value, d: u64, r: RangeData) -> Res<()> {
    if let Some(ObjData::Range(x)) = cx.s.borrow_mut().objs.get_mut(d) {
        **x = r;
    }
    pin_ends(cx, rt, v, r)?;
    if cx.page.borrow().ev.selection_range == Some(d) {
        cx.with_host(|h, doc| h.selection_changed(doc));
    }
    Ok(())
}

/// El rango `v` mantiene vivos los arboles de sus extremos.
pub(crate) fn pin_ends(cx: &Cx, rt: &mut Runtime, v: Value, r: RangeData) -> Res<()> {
    let ks = {
        let root = cx.tree_root(r.start.0);
        cx.keeper_for(rt, root)?
    };
    cx.slot_set(rt, v, "ks", ks)?;
    let ke = {
        let root = cx.tree_root(r.end.0);
        cx.keeper_for(rt, root)?
    };
    cx.slot_set(rt, v, "ke", ke)?;
    Ok(())
}

/// Crea un rango (vivo) con los extremos dados.
#[doc(hidden)] // interno de rsm-webapi
pub fn new_range(cx: &Cx, rt: &mut Runtime, start: (NodeId, u32), end: (NodeId, u32)) -> Res<Value> {
    let c = cx.c().get("Range");
    let r = RangeData { start, end };
    let v = cx.new_obj(rt, c, ObjData::Range(Box::new(r)))?;
    let d = cx.obj_data(rt, v).unwrap_or(0);
    cx.page.borrow_mut().ev.live_ranges.push(d);
    cx.s.borrow_mut().holds.ranges.insert(d, v);
    store(cx, rt, v, d, r)?;
    Ok(v)
}

pub(crate) fn create_range(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = this_node(cx, rt, call)?;
    new_range(cx, rt, (doc, 0), (doc, 0))
}

fn check_point(cx: &Cx, rt: &mut Runtime, n: NodeId, off: u32) -> Res<()> {
    let d = cx.doc();
    if matches!(d.get(n).map(|x| &x.data), Some(NodeData::Doctype { .. })) {
        drop(d);
        return Err(dom_err(cx, rt, "InvalidNodeTypeError", "The node provided is of type 'DocumentType'."));
    }
    if off > node_length(&d, n) {
        drop(d);
        return Err(dom_err(cx, rt, "IndexSizeError", "The offset is larger than the node's length."));
    }
    Ok(())
}
fn set_boundary(cx: &Cx, rt: &mut Runtime, call: &CallInfo, p: (NodeId, u32), start: bool) -> HostResult {
    let (d, mut r) = this_range(cx, rt, call)?;
    check_point(cx, rt, p.0, p.1)?;
    {
        let doc = cx.doc();
        if start {
            if root_of(&doc, r.start.0) != root_of(&doc, p.0) || cmp_points(&doc, p, r.end) == Ordering::Greater {
                r.end = p;
            }
            r.start = p;
        } else {
            if root_of(&doc, r.start.0) != root_of(&doc, p.0) || cmp_points(&doc, p, r.start) == Ordering::Less {
                r.start = p;
            }
            r.end = p;
        }
    }
    store(cx, rt, call.this, d, r)?;
    UNDEF
}
fn node_pos(cx: &Cx, rt: &mut Runtime, n: NodeId, after: bool) -> Res<(NodeId, u32)> {
    let p = domcore::parent(&cx.doc(), n);
    match p {
        Some(p) => Ok((p, index_of(&cx.doc(), n) + after as u32)),
        None => Err(dom_err(cx, rt, "InvalidNodeTypeError", "The node provided has no parent.")),
    }
}

fn contains_node(d: &Document, r: &RangeData, n: NodeId) -> bool {
    // Contenido del todo: (n, 0) tras el inicio y (n, len) antes del final.
    root_of(d, n) == root_of(d, r.start.0)
        && cmp_points(d, (n, 0), r.start) == Ordering::Greater
        && cmp_points(d, (n, node_length(d, n)), r.end) == Ordering::Less
}
fn partially_contained(d: &Document, r: &RangeData, n: NodeId) -> bool {
    is_inclusive_ancestor(d, n, r.start.0) != is_inclusive_ancestor(d, n, r.end.0)
}
fn common_ancestor(d: &Document, a: NodeId, b: NodeId) -> NodeId {
    let mut c = a;
    loop {
        if is_inclusive_ancestor(d, c, b) {
            return c;
        }
        match d.get(c).and_then(|x| x.parent()) {
            Some(p) => c = p,
            None => return c,
        }
    }
}
fn is_chardata(d: &Document, n: NodeId) -> bool {
    domcore::is_chardata(d, n)
}

/// "extract" (clone=false) o "clone the contents" (clone=true).
fn extract(cx: &Cx, rt: &mut Runtime, r: RangeData, clone: bool, depth: usize) -> Res<NodeId> {
    if depth > MAX_RANGE_DEPTH {
        return Err(dom_err(cx, rt, "NotSupportedError", "The range spans a tree that is too deep."));
    }
    domcore::check_capacity(cx, rt, 1)?;
    let frag = cx.doc_mut().create(NodeData::DocumentFragment);
    cx.s.borrow_mut().pending_free.push(frag);
    if r.start == r.end {
        return Ok(frag);
    }
    let (sn, so) = r.start;
    let (en, eo) = r.end;
    if sn == en && is_chardata(&cx.doc(), sn) {
        let c = domcore::clone_node(cx, rt, sn, false)?;
        let data = domcore::char_data(&cx.doc(), sn).unwrap_or_default();
        let sub: String = String::from_utf16_lossy(&data.encode_utf16().skip(so as usize).take((eo - so) as usize).collect::<Vec<_>>());
        domcore::set_char_data(cx, c, sub);
        domcore::append(cx, rt, c, frag)?;
        if !clone {
            domcore::replace_data(cx, rt, sn, so, eo - so, "")?;
        }
        return Ok(frag);
    }
    let (common, first_partial, last_partial, contained) = {
        let d = cx.doc();
        let common = common_ancestor(&d, sn, en);
        let kids: Vec<NodeId> = d.children(common).collect();
        let first_partial = if is_inclusive_ancestor(&d, sn, en) { None } else { kids.iter().copied().find(|&c| partially_contained(&d, &r, c)) };
        let last_partial = if is_inclusive_ancestor(&d, en, sn) { None } else { kids.iter().rev().copied().find(|&c| partially_contained(&d, &r, c)) };
        let contained: Vec<NodeId> = kids.iter().copied().filter(|&c| contains_node(&d, &r, c)).collect();
        if contained.iter().any(|&c| matches!(d.get(c).map(|x| &x.data), Some(NodeData::Doctype { .. }))) {
            drop(d);
            return Err(dom_err(cx, rt, "HierarchyRequestError", "The range contains a doctype."));
        }
        (common, first_partial, last_partial, contained)
    };
    let (new_node, new_off) = if clone || is_inclusive_ancestor(&cx.doc(), sn, en) {
        (sn, so)
    } else {
        let d = cx.doc();
        let mut reference = sn;
        while let Some(p) = d.get(reference).and_then(|x| x.parent()) {
            if is_inclusive_ancestor(&d, p, en) {
                break;
            }
            reference = p;
        }
        let p = d.get(reference).and_then(|x| x.parent()).unwrap_or(common);
        (p, index_of(&d, reference) + 1)
    };
    if let Some(fp) = first_partial {
        if is_chardata(&cx.doc(), fp) {
            let c = domcore::clone_node(cx, rt, fp, false)?;
            let data = domcore::char_data(&cx.doc(), sn).unwrap_or_default();
            let len = domcore::utf16_len(&data);
            let sub: String = String::from_utf16_lossy(&data.encode_utf16().skip(so as usize).collect::<Vec<_>>());
            domcore::set_char_data(cx, c, sub);
            domcore::append(cx, rt, c, frag)?;
            if !clone {
                domcore::replace_data(cx, rt, sn, so, len - so, "")?;
            }
        } else {
            let c = domcore::clone_node(cx, rt, fp, false)?;
            domcore::append(cx, rt, c, frag)?;
            let len = node_length(&cx.doc(), fp);
            let sub = RangeData { start: (sn, so), end: (fp, len) };
            let inner = extract(cx, rt, sub, clone, depth + 1)?;
            domcore::append(cx, rt, inner, c)?;
        }
    }
    for c in contained {
        if clone {
            let k = domcore::clone_node(cx, rt, c, true)?;
            domcore::append(cx, rt, k, frag)?;
        } else {
            domcore::append(cx, rt, c, frag)?;
        }
    }
    if let Some(lp) = last_partial {
        if is_chardata(&cx.doc(), lp) {
            let c = domcore::clone_node(cx, rt, lp, false)?;
            let data = domcore::char_data(&cx.doc(), en).unwrap_or_default();
            let sub: String = String::from_utf16_lossy(&data.encode_utf16().take(eo as usize).collect::<Vec<_>>());
            domcore::set_char_data(cx, c, sub);
            domcore::append(cx, rt, c, frag)?;
            if !clone {
                domcore::replace_data(cx, rt, en, 0, eo, "")?;
            }
        } else {
            let c = domcore::clone_node(cx, rt, lp, false)?;
            domcore::append(cx, rt, c, frag)?;
            let sub = RangeData { start: (lp, 0), end: (en, eo) };
            let inner = extract(cx, rt, sub, clone, depth + 1)?;
            domcore::append(cx, rt, inner, c)?;
        }
    }
    if !clone {
        cx.s.borrow_mut().pending_free.push(frag);
        let _ = (new_node, new_off);
    }
    Ok(frag)
}

fn delete_contents(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (d, r) = this_range(cx, rt, call)?;
    if r.start == r.end {
        return UNDEF;
    }
    let (new_node, new_off) = {
        let doc = cx.doc();
        let (sn, so) = r.start;
        if is_inclusive_ancestor(&doc, sn, r.end.0) {
            (sn, so)
        } else {
            let mut reference = sn;
            while let Some(p) = doc.get(reference).and_then(|x| x.parent()) {
                if is_inclusive_ancestor(&doc, p, r.end.0) {
                    break;
                }
                reference = p;
            }
            (doc.get(reference).and_then(|x| x.parent()).unwrap_or(sn), index_of(&doc, reference) + 1)
        }
    };
    extract(cx, rt, r, false, 0)?;
    let mut nr = range_of(cx, rt, call.this).map(|x| x.1).unwrap_or(r);
    if cx.doc().get(new_node).is_some() {
        let off = new_off.min(node_length(&cx.doc(), new_node));
        nr.start = (new_node, off);
        nr.end = (new_node, off);
    }
    store(cx, rt, call.this, d, nr)?;
    UNDEF
}
fn extract_contents(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (d, r) = this_range(cx, rt, call)?;
    let frag = extract(cx, rt, r, false, 0)?;
    // Los rangos vivos ya se ajustaron; se colapsa al inicio.
    if let Some((_, mut nr)) = range_of(cx, rt, call.this) {
        nr.end = nr.start;
        store(cx, rt, call.this, d, nr)?;
    }
    cx.wrap(rt, frag)
}
fn clone_contents(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (_, r) = this_range(cx, rt, call)?;
    let frag = extract(cx, rt, r, true, 0)?;
    cx.wrap(rt, frag)
}

pub(crate) fn insert_node(cx: &Cx, rt: &mut Runtime, range: Value, node: NodeId) -> Res<()> {
    let Some((d, r)) = range_of(cx, rt, range) else { return Ok(()) };
    let (sn, so) = r.start;
    {
        let doc = cx.doc();
        let bad = matches!(doc.get(sn).map(|x| &x.data), Some(NodeData::ProcessingInstruction { .. } | NodeData::Comment(_)))
            || (matches!(doc.get(sn).map(|x| &x.data), Some(NodeData::Text(_))) && doc.get(sn).and_then(|x| x.parent()).is_none())
            || sn == node;
        if bad {
            drop(doc);
            return Err(dom_err(cx, rt, "HierarchyRequestError", "The node cannot be inserted at this position."));
        }
    }
    let is_text = matches!(cx.doc().get(sn).map(|x| &x.data), Some(NodeData::Text(_)));
    let (parent, mut reference) = if is_text { (domcore::parent(&cx.doc(), sn).unwrap_or(sn), Some(sn)) } else { (sn, cx.doc().children(sn).nth(so as usize)) };
    domcore::check_pre_insert(cx, rt, node, parent, reference)?;
    if is_text {
        reference = Some(crate::node::split_text(cx, rt, sn, so)?);
    }
    if reference == Some(node) {
        reference = cx.doc().get(node).and_then(|x| x.next_sibling());
    }
    if domcore::parent(&cx.doc(), node).is_some() {
        domcore::remove(cx, rt, node, false)?;
    }
    let new_off = match reference {
        Some(rf) => index_of(&cx.doc(), rf),
        None => child_count(&cx.doc(), parent),
    };
    let added = if domcore::is_fragment(&cx.doc(), node) { child_count(&cx.doc(), node) } else { 1 };
    domcore::pre_insert(cx, rt, node, parent, reference)?;
    if let Some((_, mut nr)) = range_of(cx, rt, range)
        && nr.start == nr.end
    {
        nr.end = (parent, new_off + added);
        store(cx, rt, range, d, nr)?;
    }
    Ok(())
}

/// El texto de `r`; con `lines` (el de `Selection`), tambien los `<br>` con algo detras, como Chrome.
fn to_string(cx: &Cx, r: &RangeData, lines: bool) -> String {
    let (d, (sn, so), (en, eo)) = (cx.doc(), r.start, r.end);
    let sub = |n: NodeId, a: u32, b: Option<u32>| -> String {
        let t = d.get(n).and_then(|x| x.as_text()).unwrap_or("");
        let u: Vec<u16> = t.encode_utf16().collect();
        let b = b.unwrap_or(u.len() as u32).min(u.len() as u32);
        String::from_utf16_lossy(&u[a.min(b) as usize..b as usize])
    };
    if sn == en && d.get(sn).and_then(|x| x.as_text()).is_some() {
        return sub(sn, so, Some(eo));
    }
    let mut out = String::new();
    if d.get(sn).and_then(|x| x.as_text()).is_some() {
        out.push_str(&sub(sn, so, None));
    }
    let root = root_of(&d, sn);
    for n in d.descendants(root) {
        let br = lines && d.element(n).is_some_and(|e| e.is_html("br")) && d.get(n).is_some_and(|x| x.next_sibling().is_some());
        if let Some(t) = d.get(n).and_then(|x| x.as_text()).or(br.then_some("\n")).filter(|_| contains_node(&d, r, n)) {
            out.push_str(t);
        }
    }
    if d.get(en).and_then(|x| x.as_text()).is_some() {
        out.push_str(&sub(en, 0, Some(eo)));
    }
    out
}

fn range_getter(which: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let (_, r) = this_range(cx, rt, call)?;
        match which {
            0 => cx.wrap(rt, r.start.0),
            1 => num(r.start.1 as f64),
            2 => cx.wrap(rt, r.end.0),
            3 => num(r.end.1 as f64),
            4 => boolean(r.start == r.end),
            _ => {
                let c = common_ancestor(&cx.doc(), r.start.0, r.end.0);
                cx.wrap(rt, c)
            }
        }
    }
}

fn arg_range(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<(u64, RangeData)> {
    match range_of(cx, rt, v) {
        Some(x) => Ok(x),
        None => Err(cx.type_error(rt, "parameter is not of type 'Range'.")),
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let abs = Cls::new(cx, "AbstractRange")
        .getter("startContainer", range_getter(0))
        .getter("startOffset", range_getter(1))
        .getter("endContainer", range_getter(2))
        .getter("endOffset", range_getter(3))
        .getter("collapsed", range_getter(4))
        .plain(rt, reg);
    Cls::new(cx, "StaticRange")
        .parent(abs)
        .ctor(|cx, rt, call| {
            let init = call.arg(0);
            let sc = dict_get(cx, rt, init, "startContainer")?;
            let ec = dict_get(cx, rt, init, "endContainer")?;
            let (Some(s), Some(e)) = (cx.node_of(rt, sc), cx.node_of(rt, ec)) else {
                return Err(cx.type_error(rt, "Failed to construct 'StaticRange': required member is not of type 'Node'."));
            };
            if domcore::is_doctype(&cx.doc(), s) || domcore::is_doctype(&cx.doc(), e) {
                return Err(dom_err(cx, rt, "InvalidNodeTypeError", "The node provided is of type 'DocumentType'."));
            }
            let so = dict_get(cx, rt, init, "startOffset")?;
            let so = to_u32(cx, rt, so)?;
            let eo = dict_get(cx, rt, init, "endOffset")?;
            let eo = to_u32(cx, rt, eo)?;
            let c = cx.c().get("StaticRange");
            let v = cx.new_obj_for(rt, call, c, ObjData::Range(Box::new(RangeData { start: (s, so), end: (e, eo) })))?;
            let sw = cx.wrap(rt, s)?;
            let ew = cx.wrap(rt, e)?;
            cx.slot_set(rt, v, "ks", sw)?;
            cx.slot_set(rt, v, "ke", ew)?;
            Ok(v)
        })
        .obj(rt, reg);
    let range = Cls::new(cx, "Range")
        .parent(abs)
        .ctor(|cx, rt, call| {
            let root = cx.doc().root();
            let v = new_range(cx, rt, (root, 0), (root, 0))?;
            if let Some(nt) = call.new_target {
                let p = rt.get_property(nt, "prototype").map_err(|e| cx.jerr(e))?;
                if p.is_object() {
                    let f = cx.misc(rt, "setProto");
                    crate::bind::call(cx, rt, f, Value::UNDEFINED, &[v, p])?;
                }
            }
            Ok(v)
        })
        .getter("commonAncestorContainer", range_getter(5))
        .method("setStart", 2, |cx, rt, call| {
            need(cx, rt, call, 2, "setStart")?;
            let n = arg_node(cx, rt, call, 0, "setStart")?;
            let o = to_u32(cx, rt, call.arg(1))?;
            set_boundary(cx, rt, call, (n, o), true)
        })
        .method("setEnd", 2, |cx, rt, call| {
            need(cx, rt, call, 2, "setEnd")?;
            let n = arg_node(cx, rt, call, 0, "setEnd")?;
            let o = to_u32(cx, rt, call.arg(1))?;
            set_boundary(cx, rt, call, (n, o), false)
        })
        .method("setStartBefore", 1, |cx, rt, call| {
            let n = arg_node(cx, rt, call, 0, "setStartBefore")?;
            let p = node_pos(cx, rt, n, false)?;
            set_boundary(cx, rt, call, p, true)
        })
        .method("setStartAfter", 1, |cx, rt, call| {
            let n = arg_node(cx, rt, call, 0, "setStartAfter")?;
            let p = node_pos(cx, rt, n, true)?;
            set_boundary(cx, rt, call, p, true)
        })
        .method("setEndBefore", 1, |cx, rt, call| {
            let n = arg_node(cx, rt, call, 0, "setEndBefore")?;
            let p = node_pos(cx, rt, n, false)?;
            set_boundary(cx, rt, call, p, false)
        })
        .method("setEndAfter", 1, |cx, rt, call| {
            let n = arg_node(cx, rt, call, 0, "setEndAfter")?;
            let p = node_pos(cx, rt, n, true)?;
            set_boundary(cx, rt, call, p, false)
        })
        .method("collapse", 0, |cx, rt, call| {
            let (d, mut r) = this_range(cx, rt, call)?;
            if to_bool(rt, call.arg(0)) {
                r.end = r.start;
            } else {
                r.start = r.end;
            }
            store(cx, rt, call.this, d, r)?;
            UNDEF
        })
        .method("selectNode", 1, |cx, rt, call| {
            let (d, mut r) = this_range(cx, rt, call)?;
            let n = arg_node(cx, rt, call, 0, "selectNode")?;
            let p = node_pos(cx, rt, n, false)?;
            r.start = p;
            r.end = (p.0, p.1 + 1);
            store(cx, rt, call.this, d, r)?;
            UNDEF
        })
        .method("selectNodeContents", 1, |cx, rt, call| {
            let (d, mut r) = this_range(cx, rt, call)?;
            let n = arg_node(cx, rt, call, 0, "selectNodeContents")?;
            if domcore::is_doctype(&cx.doc(), n) {
                return Err(dom_err(cx, rt, "InvalidNodeTypeError", "The node provided is of type 'DocumentType'."));
            }
            let len = node_length(&cx.doc(), n);
            r.start = (n, 0);
            r.end = (n, len);
            store(cx, rt, call.this, d, r)?;
            UNDEF
        })
        .method("compareBoundaryPoints", 2, |cx, rt, call| {
            let (_, r) = this_range(cx, rt, call)?;
            let how = to_u16(cx, rt, call.arg(0))?;
            let (_, o) = arg_range(cx, rt, call.arg(1))?;
            if how > 3 {
                return Err(dom_err(
                    cx,
                    rt,
                    "NotSupportedError",
                    "The comparison method provided must be one of 'START_TO_START', 'START_TO_END', 'END_TO_END', or 'END_TO_START'.",
                ));
            }
            let d = cx.doc();
            if root_of(&d, r.start.0) != root_of(&d, o.start.0) {
                drop(d);
                return Err(dom_err(cx, rt, "WrongDocumentError", "The two Ranges are not in the same tree."));
            }
            let (a, b) = match how {
                0 => (r.start, o.start),
                1 => (r.end, o.start),
                2 => (r.end, o.end),
                _ => (r.start, o.end),
            };
            num(match cmp_points(&d, a, b) {
                Ordering::Less => -1.0,
                Ordering::Equal => 0.0,
                Ordering::Greater => 1.0,
            })
        })
        .method("deleteContents", 0, delete_contents)
        .method("extractContents", 0, extract_contents)
        .method("cloneContents", 0, clone_contents)
        .method("insertNode", 1, |cx, rt, call| {
            this_range(cx, rt, call)?;
            let n = arg_node(cx, rt, call, 0, "insertNode")?;
            insert_node(cx, rt, call.this, n)?;
            UNDEF
        })
        .method("surroundContents", 1, |cx, rt, call| {
            let (d, r) = this_range(cx, rt, call)?;
            let n = arg_node(cx, rt, call, 0, "surroundContents")?;
            {
                let doc = cx.doc();
                let bad = doc.descendants(root_of(&doc, r.start.0)).any(|x| !domcore::is_chardata(&doc, x) && partially_contained(&doc, &r, x));
                if bad {
                    drop(doc);
                    return Err(dom_err(cx, rt, "InvalidStateError", "The Range has partially selected a non-Text node."));
                }
                if matches!(doc.get(n).map(|x| &x.data), Some(NodeData::Document | NodeData::Doctype { .. } | NodeData::DocumentFragment)) {
                    drop(doc);
                    return Err(dom_err(cx, rt, "InvalidNodeTypeError", "The node provided is not valid here."));
                }
            }
            let frag = extract(cx, rt, r, false, 0)?;
            domcore::replace_all(cx, rt, None, n)?;
            insert_node(cx, rt, call.this, n)?;
            domcore::append(cx, rt, frag, n)?;
            let p = node_pos(cx, rt, n, false)?;
            let nr = RangeData { start: p, end: (p.0, p.1 + 1) };
            store(cx, rt, call.this, d, nr)?;
            UNDEF
        })
        .method("cloneRange", 0, |cx, rt, call| {
            let (_, r) = this_range(cx, rt, call)?;
            new_range(cx, rt, r.start, r.end)
        })
        .method("detach", 0, |_, _, _| UNDEF)
        .method("isPointInRange", 2, |cx, rt, call| {
            let (_, r) = this_range(cx, rt, call)?;
            let n = arg_node(cx, rt, call, 0, "isPointInRange")?;
            let o = to_u32(cx, rt, call.arg(1))?;
            if root_of(&cx.doc(), n) != root_of(&cx.doc(), r.start.0) {
                return boolean(false);
            }
            check_point(cx, rt, n, o)?;
            let d = cx.doc();
            boolean(cmp_points(&d, (n, o), r.start) != Ordering::Less && cmp_points(&d, (n, o), r.end) != Ordering::Greater)
        })
        .method("comparePoint", 2, |cx, rt, call| {
            let (_, r) = this_range(cx, rt, call)?;
            let n = arg_node(cx, rt, call, 0, "comparePoint")?;
            let o = to_u32(cx, rt, call.arg(1))?;
            if root_of(&cx.doc(), n) != root_of(&cx.doc(), r.start.0) {
                return Err(dom_err(cx, rt, "WrongDocumentError", "The node provided and the Range are not in the same tree."));
            }
            check_point(cx, rt, n, o)?;
            let d = cx.doc();
            num(if cmp_points(&d, (n, o), r.start) == Ordering::Less {
                -1.0
            } else if cmp_points(&d, (n, o), r.end) == Ordering::Greater {
                1.0
            } else {
                0.0
            })
        })
        .method("intersectsNode", 1, |cx, rt, call| {
            let (_, r) = this_range(cx, rt, call)?;
            let n = arg_node(cx, rt, call, 0, "intersectsNode")?;
            let d = cx.doc();
            if root_of(&d, n) != root_of(&d, r.start.0) {
                return boolean(false);
            }
            let Some(p) = d.get(n).and_then(|x| x.parent()) else { return boolean(true) };
            let o = index_of(&d, n);
            boolean(cmp_points(&d, (p, o), r.end) == Ordering::Less && cmp_points(&d, (p, o + 1), r.start) == Ordering::Greater)
        })
        .method("toString", 0, |cx, rt, call| {
            let (_, r) = this_range(cx, rt, call)?;
            let s = to_string(cx, &r, false);
            sv(rt, &s)
        })
        .method("createContextualFragment", 1, |cx, rt, call| {
            let (_, r) = this_range(cx, rt, call)?;
            let markup = crate::csp::trusted_text(cx, rt, call.arg(0), crate::csp::Trusted::Html, "Range createContextualFragment")?;
            let ctx = {
                let d = cx.doc();
                let n = r.start.0;
                if d.element(n).is_some() { Some(n) } else { d.get(n).and_then(|x| x.parent()).filter(|&p| d.element(p).is_some()) }
            };
            let ctx = match ctx {
                Some(c) => c,
                None => {
                    let b = domcore::create_element(cx, rt, rsm_dom::Namespace::Html, "body")?;
                    cx.s.borrow_mut().pending_free.push(b);
                    b
                }
            };
            let frag = crate::element::parse_fragment(cx, rt, ctx, &markup)?;
            // Aqui los scripts si se pueden ejecutar al insertarse.
            {
                let d = cx.doc();
                let mut s = cx.s.borrow_mut();
                for x in d.descendants(frag) {
                    if let Some(e) = s.node_extra.get_mut(&x) {
                        e.script.already_started = false;
                    }
                }
            }
            cx.wrap(rt, frag)
        })
        .method("getClientRects", 0, |cx, rt, call| {
            let (_, r) = this_range(cx, rt, call)?;
            let rects = cx.with_host(|h, d| h.range_rects(d, r.start, r.end));
            crate::geometry::rect_list(cx, rt, &rects)
        })
        .method("getBoundingClientRect", 0, |cx, rt, call| {
            let (_, r) = this_range(cx, rt, call)?;
            let rects = cx.with_host(|h, d| h.range_rects(d, r.start, r.end));
            crate::geometry::dom_rect(cx, rt, crate::geometry::union(&rects))
        })
        .obj(rt, reg);
    crate::classes::constants(rt, range, &[("START_TO_START", 0), ("START_TO_END", 1), ("END_TO_END", 2), ("END_TO_START", 3)])?;
    register_selection(cx, rt, reg)
}

// ---- Selection ----

fn selection_range(cx: &Cx, rt: &mut Runtime) -> Res<Option<(Value, u64, RangeData)>> {
    let g = rt.global_object();
    let r = cx.slot_get(rt, g, "selRange")?;
    match range_of(cx, rt, r) {
        Some((d, rd)) => {
            let d_ok = cx.doc();
            if d_ok.get(rd.start.0).is_some() && d_ok.get(rd.end.0).is_some() && d_ok.is_connected(rd.start.0) { Ok(Some((r, d, rd))) } else { Ok(None) }
        }
        None => Ok(None),
    }
}
fn set_selection_range(cx: &Cx, rt: &mut Runtime, r: Option<Value>) -> Res<()> {
    store_selection_range(cx, rt, r)?;
    // Como Chrome, una seleccion puesta por un script dentro de un editable le da el foco.
    let Some((_, _, r)) = selection_range(cx, rt)? else { return Ok(()) };
    let host = crate::elements::editing_host_of(&cx.doc(), r.start.0);
    match host {
        Some(h) if cx.page.borrow().focused != Some(h) => crate::focus::set_focus(cx, rt, Some(h), false),
        _ => Ok(()),
    }
}

fn store_selection_range(cx: &Cx, rt: &mut Runtime, r: Option<Value>) -> Res<()> {
    let g = rt.global_object();
    let v = r.unwrap_or(Value::UNDEFINED);
    cx.slot_set(rt, g, "selRange", v)?;
    let d = r.and_then(|x| cx.obj_data(rt, x));
    cx.page.borrow_mut().ev.selection_range = d;
    cx.page.borrow_mut().ev.selection_backward = false;
    cx.with_host(|h, doc| h.selection_changed(doc));
    let root = cx.doc().root();
    crate::eventloop::queue_fire(cx, rt, crate::events::Tgt::Node(root), "selectionchange", false, false)?;
    Ok(())
}

pub(crate) fn get_selection(cx: &Cx, rt: &mut Runtime, _call: &CallInfo) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "selection")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("Selection");
    let s = cx.new_obj(rt, c, ObjData::Selection)?;
    cx.slot_set(rt, g, "selection", s)?;
    Ok(s)
}

fn anchor_focus(cx: &Cx, rt: &mut Runtime) -> Res<Option<((NodeId, u32), (NodeId, u32))>> {
    let Some((_, _, r)) = selection_range(cx, rt)? else { return Ok(None) };
    let back = cx.page.borrow().ev.selection_backward;
    Ok(Some(if back { (r.end, r.start) } else { (r.start, r.end) }))
}

fn register_selection(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let point = |which: u8| {
        move |cx: &Cx, rt: &mut Runtime, _call: &CallInfo| -> HostResult {
            let af = anchor_focus(cx, rt)?;
            match (af, which) {
                (None, 0 | 2) => Ok(Value::NULL),
                (None, _) => num(0.0),
                (Some((a, _)), 0) => cx.wrap(rt, a.0),
                (Some((a, _)), 1) => num(a.1 as f64),
                (Some((_, f)), 2) => cx.wrap(rt, f.0),
                (Some((_, f)), _) => num(f.1 as f64),
            }
        }
    };
    let collapse = |cx: &Cx, rt: &mut Runtime, call: &CallInfo| -> HostResult {
        if call.arg(0).is_null() {
            set_selection_range(cx, rt, None)?;
            return UNDEF;
        }
        let n = arg_node(cx, rt, call, 0, "collapse")?;
        let o = to_u32(cx, rt, call.arg(1))?;
        check_point(cx, rt, n, o)?;
        if !cx.doc().is_connected(n) {
            return UNDEF;
        }
        let r = new_range(cx, rt, (n, o), (n, o))?;
        set_selection_range(cx, rt, Some(r))?;
        UNDEF
    };
    (crate::areas::areas().dom_members)("Selection", Cls::new(cx, "Selection"))
        .getter("anchorNode", point(0))
        .getter("anchorOffset", point(1))
        .getter("focusNode", point(2))
        .getter("focusOffset", point(3))
        .getter("isCollapsed", |cx, rt, _| {
            let r = selection_range(cx, rt)?;
            boolean(r.is_none_or(|x| x.2.start == x.2.end))
        })
        .getter("rangeCount", |cx, rt, _| num(if selection_range(cx, rt)?.is_some() { 1.0 } else { 0.0 }))
        .getter("type", |cx, rt, _| {
            let r = selection_range(cx, rt)?;
            sv(
                rt,
                match r {
                    None => "None",
                    Some(x) if x.2.start == x.2.end => "Caret",
                    Some(_) => "Range",
                },
            )
        })
        .getter("direction", |cx, rt, _| {
            let r = selection_range(cx, rt)?;
            let back = cx.page.borrow().ev.selection_backward;
            sv(
                rt,
                match r {
                    Some(x) if x.2.start != x.2.end => {
                        if back {
                            "backward"
                        } else {
                            "forward"
                        }
                    }
                    _ => "none",
                },
            )
        })
        .method("getRangeAt", 1, |cx, rt, call| {
            let i = to_u32(cx, rt, call.arg(0))?;
            match selection_range(cx, rt)? {
                Some((v, _, _)) if i == 0 => Ok(v),
                _ => Err(dom_err(cx, rt, "IndexSizeError", "The index provided is not a valid range index.")),
            }
        })
        .method("addRange", 1, |cx, rt, call| {
            let (_, r) = arg_range(cx, rt, call.arg(0))?;
            if selection_range(cx, rt)?.is_none() && cx.doc().is_connected(r.start.0) {
                set_selection_range(cx, rt, Some(call.arg(0)))?;
            }
            UNDEF
        })
        .method("removeRange", 1, |cx, rt, call| {
            let cur = selection_range(cx, rt)?;
            match cur {
                Some((v, _, _)) if rt.strict_equals(v, call.arg(0)) => {
                    set_selection_range(cx, rt, None)?;
                    UNDEF
                }
                _ => Err(dom_err(cx, rt, "NotFoundError", "The given range isn't in document.")),
            }
        })
        .method("removeAllRanges", 0, |cx, rt, _| {
            set_selection_range(cx, rt, None)?;
            UNDEF
        })
        .method("empty", 0, |cx, rt, _| {
            set_selection_range(cx, rt, None)?;
            UNDEF
        })
        .method("collapse", 1, collapse)
        .method("setPosition", 1, collapse)
        .method("collapseToStart", 0, |cx, rt, _| {
            let Some((_, _, r)) = selection_range(cx, rt)? else { return Err(dom_err(cx, rt, "InvalidStateError", "There is no selection to collapse.")) };
            let nr = new_range(cx, rt, r.start, r.start)?;
            set_selection_range(cx, rt, Some(nr))?;
            UNDEF
        })
        .method("collapseToEnd", 0, |cx, rt, _| {
            let Some((_, _, r)) = selection_range(cx, rt)? else { return Err(dom_err(cx, rt, "InvalidStateError", "There is no selection to collapse.")) };
            let nr = new_range(cx, rt, r.end, r.end)?;
            set_selection_range(cx, rt, Some(nr))?;
            UNDEF
        })
        .method("extend", 1, |cx, rt, call| {
            let n = arg_node(cx, rt, call, 0, "extend")?;
            let o = to_u32(cx, rt, call.arg(1))?;
            check_point(cx, rt, n, o)?;
            let Some(((a, _), _)) = anchor_focus(cx, rt)?.map(|x| (x.0, x.1)) else {
                return Err(dom_err(cx, rt, "InvalidStateError", "This Selection object doesn't have any Ranges."));
            };
            let anchor = anchor_focus(cx, rt)?.map(|x| x.0).unwrap_or((a, 0));
            let back = cmp_points(&cx.doc(), (n, o), anchor) == Ordering::Less;
            let nr = if back { new_range(cx, rt, (n, o), anchor)? } else { new_range(cx, rt, anchor, (n, o))? };
            set_selection_range(cx, rt, Some(nr))?;
            cx.page.borrow_mut().ev.selection_backward = back;
            UNDEF
        })
        .method("setBaseAndExtent", 4, |cx, rt, call| {
            need(cx, rt, call, 4, "setBaseAndExtent")?;
            let a = arg_node(cx, rt, call, 0, "setBaseAndExtent")?;
            let ao = to_u32(cx, rt, call.arg(1))?;
            let f = arg_node(cx, rt, call, 2, "setBaseAndExtent")?;
            let fo = to_u32(cx, rt, call.arg(3))?;
            check_point(cx, rt, a, ao)?;
            check_point(cx, rt, f, fo)?;
            let back = root_of(&cx.doc(), a) == root_of(&cx.doc(), f) && cmp_points(&cx.doc(), (f, fo), (a, ao)) == Ordering::Less;
            let nr = if back { new_range(cx, rt, (f, fo), (a, ao))? } else { new_range(cx, rt, (a, ao), (f, fo))? };
            set_selection_range(cx, rt, Some(nr))?;
            cx.page.borrow_mut().ev.selection_backward = back;
            UNDEF
        })
        .method("selectAllChildren", 1, |cx, rt, call| {
            let n = arg_node(cx, rt, call, 0, "selectAllChildren")?;
            if domcore::is_doctype(&cx.doc(), n) {
                return Err(dom_err(cx, rt, "InvalidNodeTypeError", "The node provided is of type 'DocumentType'."));
            }
            let len = child_count(&cx.doc(), n);
            let nr = new_range(cx, rt, (n, 0), (n, len))?;
            set_selection_range(cx, rt, Some(nr))?;
            UNDEF
        })
        .method("deleteFromDocument", 0, |cx, rt, _| {
            if let Some((v, _, _)) = selection_range(cx, rt)? {
                let f = crate::bind::get(cx, rt, v, "deleteContents")?;
                crate::bind::call(cx, rt, f, v, &[])?;
            }
            UNDEF
        })
        .method("containsNode", 1, |cx, rt, call| {
            let n = arg_node(cx, rt, call, 0, "containsNode")?;
            let partial = to_bool(rt, call.arg(1));
            let Some((_, _, r)) = selection_range(cx, rt)? else { return boolean(false) };
            let d = cx.doc();
            if root_of(&d, n) != root_of(&d, r.start.0) {
                return boolean(false);
            }
            let Some(p) = d.get(n).and_then(|x| x.parent()) else { return boolean(false) };
            let o = index_of(&d, n);
            let len = node_length(&d, n);
            let start_in = cmp_points(&d, r.start, (n, 0)) != Ordering::Greater;
            let end_in = cmp_points(&d, r.end, (n, len)) != Ordering::Less;
            let _ = (p, o);
            if partial {
                boolean(cmp_points(&d, r.start, (n, len)) != Ordering::Greater && cmp_points(&d, r.end, (n, 0)) != Ordering::Less)
            } else {
                boolean(start_in && end_in)
            }
        })
        .method("toString", 0, |cx, rt, _| {
            let s = match selection_range(cx, rt)? {
                Some((_, _, r)) => to_string(cx, &r, true),
                None => String::new(),
            };
            sv(rt, &s)
        })
        .obj(rt, reg);
    Ok(())
}

/// Seleccion actual (anclaje, foco).
#[doc(hidden)] // interno de rsm-webapi
pub fn selection_points(cx: &Cx) -> Option<((NodeId, u32), (NodeId, u32))> {
    let d = cx.page.borrow().ev.selection_range?;
    let back = cx.page.borrow().ev.selection_backward;
    let r = match cx.s.borrow().objs.get(d) {
        Some(ObjData::Range(r)) => **r,
        _ => return None,
    };
    Some(if back { (r.end, r.start) } else { (r.start, r.end) })
}
/// Seleccion fijada por el integrador.
#[doc(hidden)] // interno de rsm-webapi
pub fn set_selection_points(cx: &Cx, rt: &mut Runtime, anchor: (NodeId, u32), focus: (NodeId, u32)) -> Res<()> {
    let back = cmp_points(&cx.doc(), focus, anchor) == Ordering::Less;
    let r = if back { new_range(cx, rt, focus, anchor)? } else { new_range(cx, rt, anchor, focus)? };
    store_selection_range(cx, rt, Some(r))?;
    cx.page.borrow_mut().ev.selection_backward = back;
    Ok(())
}

/// El usuario quito la seleccion.
#[doc(hidden)] // interno de rsm-webapi
pub fn clear_selection_points(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    if cx.page.borrow().ev.selection_range.is_none() {
        return Ok(());
    }
    store_selection_range(cx, rt, None)
}

/// La seleccion esta dentro de `host`.
pub(crate) fn selection_inside(cx: &Cx, host: NodeId) -> bool {
    let d = cx.doc();
    let Some(data) = cx.page.borrow().ev.selection_range else { return false };
    let start = match cx.s.borrow().objs.get(data) {
        Some(ObjData::Range(r)) => r.start.0,
        _ => return false,
    };
    start == host || d.ancestors(start).any(|a| a == host)
}

/// Pone el cursor al principio de `host`, si la seleccion no esta ya dentro.
pub(crate) fn caret_into(cx: &Cx, rt: &mut Runtime, host: NodeId) -> Res<()> {
    if selection_inside(cx, host) {
        return Ok(());
    }
    let start = {
        let d = cx.doc();
        let (mut at, mut offset) = (host, 0);
        let mut n = d.get(host).and_then(|x| x.first_child());
        let mut index = 0;
        // Bajando por los primeros hijos hasta el primer texto visible o algo sin contenido.
        while let Some(c) = n {
            if let Some(t) = d.get(c).and_then(|x| x.as_text()) {
                if !t.chars().all(|c| c.is_ascii_whitespace()) {
                    (at, offset) = (c, 0);
                    break;
                }
                n = d.get(c).and_then(|x| x.next_sibling());
                index += 1;
                continue;
            }
            let Some(e) = d.element(c) else {
                n = d.get(c).and_then(|x| x.next_sibling());
                index += 1;
                continue;
            };
            let atomic = matches!(
                &*e.name.as_str(),
                "br" | "img" | "input" | "select" | "textarea" | "button" | "video" | "audio" | "canvas" | "iframe" | "svg" | "hr" | "table"
            ) || e.attr("contenteditable").is_some_and(|v| v.eq_ignore_ascii_case("false"));
            if atomic {
                offset = index;
                break;
            }
            (at, offset, index) = (c, 0, 0);
            n = d.get(c).and_then(|x| x.first_child());
        }
        (at, offset)
    };
    let r = new_range(cx, rt, start, start)?;
    store_selection_range(cx, rt, Some(r))
}
