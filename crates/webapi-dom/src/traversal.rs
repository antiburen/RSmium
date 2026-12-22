//! `TreeWalker`, `NodeIterator` y `NodeFilter`.

use rsm_dom::{Document, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value, ValueType};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res, UNDEF};
use rsm_webapi_core::domcore::is_inclusive_ancestor;
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::node::{arg_node, this_node};
use rsm_webapi_core::obj::ObjData;
use std::rc::Rc;

struct WalkerData {
    pub root: NodeId,
    pub show: u32,
    /// `currentNode` (TreeWalker) o nodo de referencia (NodeIterator).
    pub current: NodeId,
    pub before: bool,
    pub active: bool,
    pub iterator: bool,
}

const ACCEPT: u16 = 1;
const REJECT: u16 = 2;
const SKIP: u16 = 3;

fn data_of(cx: &Cx, rt: &Runtime, v: Value, iterator: bool) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow().objs.get(d).and_then(ObjData::area::<WalkerData>).is_some_and(|w| w.iterator == iterator).then_some(d)
}
fn get_w(cx: &Cx, d: u64) -> Option<(NodeId, u32, NodeId, bool)> {
    cx.s.borrow().objs.get(d).and_then(ObjData::area::<WalkerData>).map(|w| (w.root, w.show, w.current, w.before))
}
fn set_current(cx: &Cx, rt: &mut Runtime, v: Value, d: u64, n: NodeId, before: Option<bool>) -> Res<()> {
    if let Some(w) = cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<WalkerData>) {
        w.current = n;
        if let Some(b) = before {
            w.before = b;
        }
    }
    let wv = cx.wrap(rt, n)?;
    cx.slot_set(rt, v, "cur", wv)
}

fn node_type_bit(d: &Document, n: NodeId) -> u32 {
    let t = rsm_webapi_core::cx::node_type(d, n);
    if t == 0 { 0 } else { 1 << (t - 1) }
}

/// "filter": aplica `whatToShow` y el filtro del script.
fn filter(cx: &Cx, rt: &mut Runtime, v: Value, d: u64, n: NodeId) -> Res<u16> {
    let Some((_, show, _, _)) = get_w(cx, d) else { return Ok(SKIP) };
    if show & node_type_bit(&cx.doc(), n) == 0 {
        return Ok(SKIP);
    }
    let f = cx.slot_get(rt, v, "filter")?;
    if f.is_nullish() {
        return Ok(ACCEPT);
    }
    let active = cx.s.borrow().objs.get(d).and_then(ObjData::area::<WalkerData>).is_some_and(|w| w.active);
    if active {
        return Err(dom_err(cx, rt, "InvalidStateError", "The filter is already running."));
    }
    let set_active = |a: bool| {
        if let Some(w) = cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<WalkerData>) {
            w.active = a;
        }
    };
    set_active(true);
    let nv = cx.wrap(rt, n);
    let r = nv.and_then(|nv| {
        if rt.type_of(f) == ValueType::Function {
            call(cx, rt, f, Value::UNDEFINED, &[nv])
        } else {
            let m = get(cx, rt, f, "acceptNode")?;
            if rt.type_of(m) != ValueType::Function {
                return Err(cx.type_error(rt, "acceptNode is not a function"));
            }
            call(cx, rt, m, f, &[nv])
        }
    });
    set_active(false);
    let r = r?;
    to_u16(cx, rt, r)
}

fn this_walker(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match data_of(cx, rt, call.this, false) {
        Some(d) => Ok(d),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn this_iter(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match data_of(cx, rt, call.this, true) {
        Some(d) => Ok(d),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn rel(d: &Document, n: NodeId, which: u8) -> Option<NodeId> {
    let x = d.get(n)?;
    match which {
        0 => x.first_child(),
        1 => x.last_child(),
        2 => x.prev_sibling(),
        3 => x.next_sibling(),
        _ => x.parent(),
    }
}

/// "traverse children".
fn traverse_children(cx: &Cx, rt: &mut Runtime, v: Value, d: u64, first: bool) -> HostResult {
    let Some((root, _, cur, _)) = get_w(cx, d) else { return Ok(Value::NULL) };
    let mut node = rel(&cx.doc(), cur, if first { 0 } else { 1 });
    while let Some(n) = node {
        let r = filter(cx, rt, v, d, n)?;
        if r == ACCEPT {
            set_current(cx, rt, v, d, n, None)?;
            return cx.wrap(rt, n);
        }
        if r == SKIP
            && let Some(c) = rel(&cx.doc(), n, if first { 0 } else { 1 })
        {
            node = Some(c);
            continue;
        }
        let mut cur_n = n;
        loop {
            let sib = rel(&cx.doc(), cur_n, if first { 3 } else { 2 });
            if let Some(s) = sib {
                node = Some(s);
                break;
            }
            let parent = rel(&cx.doc(), cur_n, 4);
            match parent {
                None => return Ok(Value::NULL),
                Some(p) if p == root || p == cur => return Ok(Value::NULL),
                Some(p) => cur_n = p,
            }
        }
    }
    Ok(Value::NULL)
}
/// "traverse siblings".
fn traverse_siblings(cx: &Cx, rt: &mut Runtime, v: Value, d: u64, next: bool) -> HostResult {
    let Some((root, _, cur, _)) = get_w(cx, d) else { return Ok(Value::NULL) };
    let mut node = cur;
    if node == root {
        return Ok(Value::NULL);
    }
    loop {
        let mut sib = rel(&cx.doc(), node, if next { 3 } else { 2 });
        while let Some(s) = sib {
            node = s;
            let r = filter(cx, rt, v, d, s)?;
            if r == ACCEPT {
                set_current(cx, rt, v, d, s, None)?;
                return cx.wrap(rt, s);
            }
            sib = rel(&cx.doc(), s, if next { 0 } else { 1 });
            if r == REJECT || sib.is_none() {
                sib = rel(&cx.doc(), s, if next { 3 } else { 2 });
            }
        }
        let up = rel(&cx.doc(), node, 4);
        match up {
            None => return Ok(Value::NULL),
            Some(p) if p == root => return Ok(Value::NULL),
            Some(p) => {
                node = p;
                if filter(cx, rt, v, d, p)? == ACCEPT {
                    return Ok(Value::NULL);
                }
            }
        }
    }
}

fn walker_parent(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_walker(cx, rt, call)?;
    let Some((root, _, cur, _)) = get_w(cx, d) else { return Ok(Value::NULL) };
    let mut node = cur;
    while node != root {
        let Some(p) = rel(&cx.doc(), node, 4) else { break };
        node = p;
        if filter(cx, rt, call.this, d, p)? == ACCEPT {
            set_current(cx, rt, call.this, d, p, None)?;
            return cx.wrap(rt, p);
        }
    }
    Ok(Value::NULL)
}
fn walker_previous(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_walker(cx, rt, call)?;
    let Some((root, _, cur, _)) = get_w(cx, d) else { return Ok(Value::NULL) };
    let mut node = cur;
    while node != root {
        let mut sib = rel(&cx.doc(), node, 2);
        while let Some(s) = sib {
            node = s;
            let mut r = filter(cx, rt, call.this, d, s)?;
            loop {
                if r == REJECT {
                    break;
                }
                let lc = rel(&cx.doc(), node, 1);
                let Some(lc) = lc else { break };
                node = lc;
                r = filter(cx, rt, call.this, d, node)?;
            }
            if r == ACCEPT {
                set_current(cx, rt, call.this, d, node, None)?;
                return cx.wrap(rt, node);
            }
            sib = rel(&cx.doc(), node, 2);
        }
        if node == root {
            break;
        }
        let Some(p) = rel(&cx.doc(), node, 4) else { break };
        node = p;
        if filter(cx, rt, call.this, d, node)? == ACCEPT {
            set_current(cx, rt, call.this, d, node, None)?;
            return cx.wrap(rt, node);
        }
    }
    Ok(Value::NULL)
}
fn walker_next(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_walker(cx, rt, call)?;
    let Some((root, _, cur, _)) = get_w(cx, d) else { return Ok(Value::NULL) };
    let mut node = cur;
    let mut r = ACCEPT;
    loop {
        loop {
            if r == REJECT {
                break;
            }
            let c = rel(&cx.doc(), node, 0);
            let Some(c) = c else { break };
            node = c;
            r = filter(cx, rt, call.this, d, node)?;
            if r == ACCEPT {
                set_current(cx, rt, call.this, d, node, None)?;
                return cx.wrap(rt, node);
            }
        }
        let mut sibling = None;
        let mut temp = Some(node);
        while let Some(t) = temp {
            if t == root {
                return Ok(Value::NULL);
            }
            sibling = rel(&cx.doc(), t, 3);
            if sibling.is_some() {
                break;
            }
            temp = rel(&cx.doc(), t, 4);
        }
        let Some(s) = sibling else { return Ok(Value::NULL) };
        node = s;
        r = filter(cx, rt, call.this, d, node)?;
        if r == ACCEPT {
            set_current(cx, rt, call.this, d, node, None)?;
            return cx.wrap(rt, node);
        }
    }
}

/// Siguiente/anterior nodo en orden de documento dentro de `root`.
fn following(d: &Document, n: NodeId, root: NodeId) -> Option<NodeId> {
    if let Some(c) = d.get(n)?.first_child() {
        return Some(c);
    }
    let mut cur = n;
    loop {
        if cur == root {
            return None;
        }
        if let Some(s) = d.get(cur)?.next_sibling() {
            return Some(s);
        }
        cur = d.get(cur)?.parent()?;
    }
}
fn preceding(d: &Document, n: NodeId, root: NodeId) -> Option<NodeId> {
    if n == root {
        return None;
    }
    match d.get(n)?.prev_sibling() {
        Some(mut s) => {
            while let Some(l) = d.get(s)?.last_child() {
                s = l;
            }
            Some(s)
        }
        None => d.get(n)?.parent(),
    }
}

fn iter_traverse(cx: &Cx, rt: &mut Runtime, call: &CallInfo, next: bool) -> HostResult {
    let d = this_iter(cx, rt, call)?;
    let Some((root, _, mut node, mut before)) = get_w(cx, d) else { return Ok(Value::NULL) };
    loop {
        if next {
            if !before {
                let nx = following(&cx.doc(), node, root);
                match nx {
                    Some(n) => node = n,
                    None => return Ok(Value::NULL),
                }
            } else {
                before = false;
            }
        } else if before {
            let pv = preceding(&cx.doc(), node, root);
            match pv {
                Some(n) => node = n,
                None => return Ok(Value::NULL),
            }
        } else {
            before = true;
        }
        if filter(cx, rt, call.this, d, node)? == ACCEPT {
            break;
        }
    }
    set_current(cx, rt, call.this, d, node, Some(before))?;
    cx.wrap(rt, node)
}

/// "NodeIterator pre-removing steps".
pub fn on_remove(cx: &Cx, rt: &mut Runtime, removed: NodeId) -> Res<()> {
    let list: Vec<u64> = {
        let mut p = cx.page.borrow_mut();
        let s = cx.s.borrow();
        p.ev.iterators.retain(|&d| s.objs.get(d).and_then(ObjData::area::<WalkerData>).is_some());
        p.ev.iterators.clone()
    };
    for d in list {
        let Some((root, _, refn, before)) = get_w(cx, d) else { continue };
        let (new_ref, new_before) = {
            let doc = cx.doc();
            if !is_inclusive_ancestor(&doc, removed, refn) || removed == root || !is_inclusive_ancestor(&doc, root, removed) {
                continue;
            }
            if before {
                // El siguiente nodo que no es descendiente del quitado.
                let mut next = None;
                let mut cur = removed;
                loop {
                    if cur == root {
                        break;
                    }
                    if let Some(s) = doc.get(cur).and_then(|x| x.next_sibling()) {
                        next = Some(s);
                        break;
                    }
                    match doc.get(cur).and_then(|x| x.parent()) {
                        Some(p) => cur = p,
                        None => break,
                    }
                }
                match next {
                    Some(n) => (n, true),
                    None => {
                        let p = match doc.get(removed).and_then(|x| x.prev_sibling()) {
                            Some(mut s) => {
                                while let Some(l) = doc.get(s).and_then(|x| x.last_child()) {
                                    s = l;
                                }
                                s
                            }
                            None => doc.get(removed).and_then(|x| x.parent()).unwrap_or(root),
                        };
                        (p, false)
                    }
                }
            } else {
                let p = match doc.get(removed).and_then(|x| x.prev_sibling()) {
                    Some(mut s) => {
                        while let Some(l) = doc.get(s).and_then(|x| x.last_child()) {
                            s = l;
                        }
                        s
                    }
                    None => doc.get(removed).and_then(|x| x.parent()).unwrap_or(root),
                };
                (p, false)
            }
        };
        // El objeto se busca por su ranura en la lista de iteradores de la ventana.
        if let Some(w) = cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<WalkerData>) {
            w.current = new_ref;
            w.before = new_before;
        }
        let g = rt.global_object();
        let iters = cx.slot_obj(rt, g, "iters")?;
        let r = get(cx, rt, iters, &d.to_string())?;
        let deref = cx.misc(rt, "weakDeref");
        let v = if r.is_object() { call_fn(cx, rt, deref, &[r])? } else { Value::UNDEFINED };
        if v.is_object() {
            let wv = cx.wrap(rt, new_ref)?;
            cx.slot_set(rt, v, "cur", wv)?;
        }
    }
    Ok(())
}

fn create(cx: &Cx, rt: &mut Runtime, call: &CallInfo, iterator: bool) -> HostResult {
    this_node(cx, rt, call)?;
    need(cx, rt, call, 1, if iterator { "createNodeIterator" } else { "createTreeWalker" })?;
    let root = arg_node(cx, rt, call, 0, "createTreeWalker")?;
    let show = if call.arg(1).is_undefined() { 0xFFFF_FFFF } else { to_u32(cx, rt, call.arg(1))? };
    let f = call.arg(2);
    let class = cx.c().get(if iterator { "NodeIterator" } else { "TreeWalker" });
    let v = cx.new_obj(rt, class, ObjData::area_new(WalkerData { root, show, current: root, before: true, active: false, iterator }))?;
    let rw = cx.wrap(rt, root)?;
    cx.slot_set(rt, v, "root", rw)?;
    cx.slot_set(rt, v, "cur", rw)?;
    cx.slot_set(rt, v, "filter", if f.is_undefined() { Value::NULL } else { f })?;
    if iterator {
        let d = cx.obj_data(rt, v).unwrap_or(0);
        cx.page.borrow_mut().ev.iterators.push(d);
        // Referencia debil por id para el ajuste al quitar nodos.
        let g = rt.global_object();
        let iters = cx.slot_obj(rt, g, "iters")?;
        let wr = cx.misc(rt, "weakRef");
        let r = call_fn(cx, rt, wr, &[v])?;
        define(cx, rt, iters, &d.to_string(), r)?;
    }
    Ok(v)
}
fn call_fn(cx: &Cx, rt: &mut Runtime, f: Value, args: &[Value]) -> HostResult {
    call(cx, rt, f, Value::UNDEFINED, args)
}
pub fn create_tree_walker(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    create(cx, rt, call, false)
}
pub fn create_node_iterator(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    create(cx, rt, call, true)
}

fn common(c: Cls, iterator: bool) -> Cls {
    c.getter("root", move |cx, rt, call| {
        if data_of(cx, rt, call.this, iterator).is_none() {
            return Err(cx.type_error(rt, "Illegal invocation"));
        }
        cx.slot_get(rt, call.this, "root")
    })
    .getter("whatToShow", move |cx, rt, call| {
        let Some(d) = data_of(cx, rt, call.this, iterator) else { return Err(cx.type_error(rt, "Illegal invocation")) };
        num(get_w(cx, d).map_or(0, |w| w.1) as f64)
    })
    .getter("filter", move |cx, rt, call| {
        if data_of(cx, rt, call.this, iterator).is_none() {
            return Err(cx.type_error(rt, "Illegal invocation"));
        }
        cx.slot_get(rt, call.this, "filter")
    })
}

pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let tw = Cls::new(cx, "TreeWalker")
        .accessor(
            "currentNode",
            |cx, rt, call| {
                let d = this_walker(cx, rt, call)?;
                let c = get_w(cx, d).map(|w| w.2);
                cx.wrap_opt(rt, c)
            },
            |cx, rt, call| {
                let d = this_walker(cx, rt, call)?;
                let n = arg_node(cx, rt, call, 0, "currentNode")?;
                set_current(cx, rt, call.this, d, n, None)?;
                UNDEF
            },
        )
        .method("parentNode", 0, walker_parent)
        .method("firstChild", 0, |cx, rt, call| {
            let d = this_walker(cx, rt, call)?;
            traverse_children(cx, rt, call.this, d, true)
        })
        .method("lastChild", 0, |cx, rt, call| {
            let d = this_walker(cx, rt, call)?;
            traverse_children(cx, rt, call.this, d, false)
        })
        .method("previousSibling", 0, |cx, rt, call| {
            let d = this_walker(cx, rt, call)?;
            traverse_siblings(cx, rt, call.this, d, false)
        })
        .method("nextSibling", 0, |cx, rt, call| {
            let d = this_walker(cx, rt, call)?;
            traverse_siblings(cx, rt, call.this, d, true)
        })
        .method("previousNode", 0, walker_previous)
        .method("nextNode", 0, walker_next);
    common(tw, false).obj(rt, reg);
    let ni = Cls::new(cx, "NodeIterator")
        .getter("referenceNode", |cx, rt, call| {
            let d = this_iter(cx, rt, call)?;
            let c = get_w(cx, d).map(|w| w.2);
            cx.wrap_opt(rt, c)
        })
        .getter("pointerBeforeReferenceNode", |cx, rt, call| {
            let d = this_iter(cx, rt, call)?;
            boolean(get_w(cx, d).is_some_and(|w| w.3))
        })
        .method("nextNode", 0, |cx, rt, call| iter_traverse(cx, rt, call, true))
        .method("previousNode", 0, |cx, rt, call| iter_traverse(cx, rt, call, false))
        .method("detach", 0, |_, _, _| UNDEF);
    common(ni, true).obj(rt, reg);
    let nf = Cls::new(cx, "NodeFilter").plain(rt, reg);
    rsm_webapi_core::classes::constants(
        rt,
        nf,
        &[
            ("FILTER_ACCEPT", 1),
            ("FILTER_REJECT", 2),
            ("FILTER_SKIP", 3),
            ("SHOW_ELEMENT", 0x1),
            ("SHOW_ATTRIBUTE", 0x2),
            ("SHOW_TEXT", 0x4),
            ("SHOW_CDATA_SECTION", 0x8),
            ("SHOW_ENTITY_REFERENCE", 0x10),
            ("SHOW_ENTITY", 0x20),
            ("SHOW_PROCESSING_INSTRUCTION", 0x40),
            ("SHOW_COMMENT", 0x80),
            ("SHOW_DOCUMENT", 0x100),
            ("SHOW_DOCUMENT_TYPE", 0x200),
            ("SHOW_DOCUMENT_FRAGMENT", 0x400),
            ("SHOW_NOTATION", 0x800),
        ],
    )?;
    let ctor = rt.class_constructor(nf);
    rt.define_property(ctor, "SHOW_ALL", Value::number(0xFFFF_FFFFu32 as f64), true).map_err(|e| e.value)?;
    Ok(())
}

/// El estado de un recorrido cita el nodo (para `transplant`).
pub fn cites_node(o: &ObjData, cites: &dyn Fn(&NodeId) -> bool) -> bool {
    o.area::<WalkerData>().is_some_and(|w| cites(&w.root) || cites(&w.current))
}
