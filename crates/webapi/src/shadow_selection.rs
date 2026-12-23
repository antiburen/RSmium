//! Lo que se ve de un arbol de sombra desde fuera, como en Chrome: `document.getSelection()` y
//! `shadowRoot.getSelection()` ensenan el anfitrion en lugar de lo que no pueden ver,
//! `getComposedRanges` solo entra en las raices que se le pasan, y `relatedTarget` se mira desde
//! quien escucha. Las funciones que se sustituyen se guardan
//! antes de que corra la pagina: ningun nodo de dentro pasa por codigo suyo.

use crate::clipboard::native;
use rsm_dom::{Document, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::range;
use std::rc::Rc;

/// Saltos de arbol que se suben como mucho.
const MAX_HOPS: usize = 4096;
/// Raices que se miran de `getComposedRanges({ shadowRoots })`.
const MAX_ROOTS: u32 = 1024;

/// `root` es `n` o un ancestro suyo, cruzando sombras.
fn within(doc: &Document, n: NodeId, root: NodeId) -> bool {
    std::iter::successors(Some(n), |&x| doc.shadow_including_parent(x)).take(MAX_HOPS).any(|x| x == root)
}

/// `n` visto desde `from` ("retarget" del DOM): el anfitrion si `n` esta en una sombra que no
/// contiene a `from`.
pub(crate) fn retarget(doc: &Document, mut n: NodeId, from: NodeId) -> NodeId {
    for _ in 0..MAX_HOPS {
        let root = doc.root_of(n);
        if !doc.is_shadow_root(root) || within(doc, from, root) {
            break;
        }
        let Some(host) = doc.shadow_host(root) else { break };
        n = host;
    }
    n
}

/// El punto delante de `n` en su padre, o detras con `after`.
fn beside(doc: &Document, n: NodeId, after: bool) -> (NodeId, u32) {
    let Some(parent) = doc.get(n).and_then(|x| x.parent()) else { return (n, 0) };
    let index = doc.children(parent).position(|c| c == n).unwrap_or(0) as u32;
    (parent, index + u32::from(after))
}

type Point = (NodeId, u32);

/// La seleccion, si hay y sus nodos siguen en el documento.
fn selected(cx: &Cx) -> Option<(Point, Point)> {
    let (anchor, focus) = range::selection_points(cx)?;
    let doc = cx.doc();
    (doc.is_connected(anchor.0) && doc.is_connected(focus.0)).then_some((anchor, focus))
}

/// La seleccion vista desde un arbol: (anclaje, foco, algun extremo no es el de verdad).
fn view(cx: &Cx, scope: NodeId) -> Option<(Point, Point, bool)> {
    let (anchor, focus) = selected(cx)?;
    let doc = cx.doc();
    let see = |p: Point| {
        let n = retarget(&doc, p.0, scope);
        if n == p.0 { p } else { beside(&doc, n, false) }
    };
    let (a, f) = (see(anchor), see(focus));
    // Desde una raiz de sombra, lo que queda fuera de ella no esta.
    (doc.root_of(a.0) == scope && doc.root_of(f.0) == scope).then_some((a, f, a != anchor || f != focus))
}

/// La raiz de sombra de un `shadowRoot.getSelection()`; `None` en la del documento.
fn scope_of(cx: &Cx, rt: &mut Runtime, selection: Value) -> Res<Option<NodeId>> {
    let root = cx.slot_get(rt, selection, "scope")?;
    Ok(cx.node_of(rt, root))
}

/// Llama a una funcion guardada al instalar.
fn kept(cx: &Cx, rt: &mut Runtime, name: &'static str, this: Value, args: &[Value]) -> Res<Value> {
    let f = cx.misc(rt, name);
    call(cx, rt, f, this, args)
}

/// (propiedad de `Selection`, donde se guarda la original).
const GETTERS: &[(&str, &str)] = &[
    ("anchorNode", "sel.anchorNode"),
    ("anchorOffset", "sel.anchorOffset"),
    ("focusNode", "sel.focusNode"),
    ("focusOffset", "sel.focusOffset"),
    ("isCollapsed", "sel.isCollapsed"),
    ("rangeCount", "sel.rangeCount"),
    ("type", "sel.type"),
    ("direction", "sel.direction"),
];

fn getter(cx: &Cx, rt: &mut Runtime, c: &CallInfo, which: usize) -> HostResult {
    let original = GETTERS[which].1;
    let shadow = scope_of(cx, rt, c.this)?;
    if shadow.is_none() && !cx.doc().has_shadow_trees() {
        return kept(cx, rt, original, c.this, &[]);
    }
    let root = cx.doc().root();
    match view(cx, shadow.unwrap_or(root)) {
        Some((_, _, false)) if shadow.is_none() => kept(cx, rt, original, c.this, &[]),
        Some((a, f, _)) => match which {
            0 => cx.wrap(rt, a.0),
            1 => num(f64::from(a.1)),
            2 => cx.wrap(rt, f.0),
            3 => num(f64::from(f.1)),
            4 => boolean(a == f),
            5 => num(1.0),
            // El tipo y la direccion son los de verdad.
            _ => kept(cx, rt, original, c.this, &[]),
        },
        None if shadow.is_none() => kept(cx, rt, original, c.this, &[]),
        None => match which {
            0 | 2 => Ok(Value::NULL),
            1 | 3 | 5 => num(0.0),
            4 => boolean(true),
            6 => sv(rt, "None"),
            _ => sv(rt, "none"),
        },
    }
}

/// Anclaje y foco en orden de documento.
fn ordered(cx: &Cx, rt: &mut Runtime, selection: Value, a: Point, f: Point) -> Res<(Point, Point)> {
    let direction = kept(cx, rt, "sel.direction", selection, &[])?;
    let backward = rt.value_to_string(direction).map_err(|e| cx.jerr(e))? == "backward";
    Ok(if backward { (f, a) } else { (a, f) })
}

/// Extremos de un `Range` propio, sin pasar por sus propiedades.
fn boundaries(cx: &Cx, rt: &Runtime, v: Value) -> Option<(Point, Point)> {
    let data = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(data) {
        Some(rsm_webapi_core::obj::ObjData::Range(r)) => Some((r.start, r.end)),
        _ => None,
    }
}

fn get_range_at(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let shadow = scope_of(cx, rt, c.this)?;
    let root = cx.doc().root();
    let seen = if shadow.is_some() || cx.doc().has_shadow_trees() { view(cx, shadow.unwrap_or(root)) } else { None };
    let (a, f) = match seen {
        Some((a, f, hidden)) if hidden || shadow.is_some() => (a, f),
        None if shadow.is_some() => return Err(dom_err(cx, rt, "IndexSizeError", "The index provided is not a valid range index.")),
        _ => return kept(cx, rt, "sel.getRangeAt", c.this, &[c.arg(0)]),
    };
    if to_u32(cx, rt, c.arg(0))? != 0 {
        return Err(dom_err(cx, rt, "IndexSizeError", "The index provided is not a valid range index."));
    }
    let (start, end) = ordered(cx, rt, c.this, a, f)?;
    // El mismo objeto mientras diga lo mismo.
    let last = cx.slot_get(rt, c.this, "seen")?;
    if boundaries(cx, rt, last) == Some((start, end)) {
        return Ok(last);
    }
    let class = cx.misc(rt, "sel.Range");
    let r = rt.construct_object(class, &[]).map_err(|e| cx.jerr(e))?;
    let keep = rt.root(r);
    for (method, p) in [("sel.setStart", start), ("sel.setEnd", end)] {
        let node = cx.wrap(rt, p.0)?;
        kept(cx, rt, method, r, &[node, Value::number(f64::from(p.1))])?;
    }
    cx.slot_set(rt, c.this, "seen", r)?;
    drop(keep);
    Ok(r)
}

fn remove_range(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let last = cx.slot_get(rt, c.this, "seen")?;
    // El rango redirigido vale por la seleccion.
    if last.is_object() && rt.strict_equals(last, c.arg(0)) && view(cx, scope_of(cx, rt, c.this)?.unwrap_or_else(|| cx.doc().root())).is_some() {
        return kept(cx, rt, "sel.removeAllRanges", c.this, &[]);
    }
    kept(cx, rt, "sel.removeRange", c.this, &[c.arg(0)])
}

fn composed_ranges(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let mut roots = Vec::new();
    if c.arg(0).is_object() {
        let list = get(cx, rt, c.arg(0), "shadowRoots")?;
        if list.is_object() {
            let len = get(cx, rt, list, "length")?;
            for i in 0..to_u32(cx, rt, len)?.min(MAX_ROOTS) {
                let item = rt.get_index(list, i).map_err(|e| cx.jerr(e))?;
                let root = cx.node_of(rt, item).filter(|&n| cx.doc().is_shadow_root(n));
                let Some(root) = root else {
                    return Err(cx.type_error(rt, "Failed to execute 'getComposedRanges' on 'Selection': Failed to convert value to 'ShadowRoot'."));
                };
                roots.push(root);
            }
        }
    }
    let Some((a, f)) = selected(cx) else { return rt.array(&[]).map_err(|e| cx.jerr(e)) };
    let (start, end) = ordered(cx, rt, c.this, a, f)?;
    // Se sale de cada sombra que no contenga a alguna de las raices pedidas.
    let out = |mut p: Point, after: bool| {
        let doc = cx.doc();
        for _ in 0..MAX_HOPS {
            let root = doc.root_of(p.0);
            if !doc.is_shadow_root(root) || roots.iter().any(|&r| within(&doc, r, root)) {
                break;
            }
            let Some(host) = doc.shadow_host(root) else { break };
            p = beside(&doc, host, after);
        }
        p
    };
    let (start, end) = (out(start, false), out(end, true));
    let init = rt.object();
    let keep = rt.root(init);
    for (node, offset, p) in [("startContainer", "startOffset", start), ("endContainer", "endOffset", end)] {
        let w = cx.wrap(rt, p.0)?;
        rt.define_property(init, node, w, true).map_err(|e| cx.jerr(e))?;
        rt.define_property(init, offset, Value::number(f64::from(p.1)), true).map_err(|e| cx.jerr(e))?;
    }
    let class = cx.misc(rt, "sel.StaticRange");
    let r = rt.construct_object(class, &[init]).map_err(|e| cx.jerr(e))?;
    drop(keep);
    rt.array(&[r]).map_err(|e| cx.jerr(e))
}

/// `shadowRoot.getSelection()`: un objeto `Selection` por raiz.
fn shadow_selection(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    if !cx.node_of(rt, c.this).is_some_and(|n| cx.doc().is_shadow_root(n)) {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    let made = cx.slot_get(rt, c.this, "selection")?;
    if made.is_object() {
        return Ok(made);
    }
    let class = cx.c().get("Selection");
    let s = cx.new_obj(rt, class, rsm_webapi_core::obj::ObjData::Selection)?;
    let keep = rt.root(s);
    cx.slot_set(rt, s, "scope", c.this)?;
    cx.slot_set(rt, c.this, "selection", s)?;
    drop(keep);
    Ok(s)
}

/// El nodo de `relatedTarget`, visto desde quien escucha.
fn event_node(cx: &Cx, rt: &mut Runtime, c: &CallInfo, original: &'static str) -> HostResult {
    let v = kept(cx, rt, original, c.this, &[])?;
    let Some(n) = cx.node_of(rt, v) else { return Ok(v) };
    if !cx.doc().has_shadow_trees() {
        return Ok(v);
    }
    let current = cx.slot_get(rt, c.this, "currentTarget")?;
    let from = cx.node_of(rt, current).unwrap_or_else(|| cx.doc().root());
    let seen = retarget(&cx.doc(), n, from);
    if seen == n { Ok(v) } else { cx.wrap(rt, seen) }
}

/// El prototipo de una clase de la ventana.
fn prototype(cx: &Cx, rt: &mut Runtime, class: &str) -> Res<Value> {
    let g = rt.global_object();
    let class = get(cx, rt, g, class)?;
    if class.is_object() { get(cx, rt, class, "prototype") } else { Ok(Value::UNDEFINED) }
}

/// Cambia el metodo o lector `name` de `proto`, guardando el que habia.
fn replace(
    cx: &Rc<Cx>,
    rt: &mut Runtime,
    proto: Value,
    name: &str,
    original: &'static str,
    accessor: bool,
    f: impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult + 'static,
) -> Res<()> {
    // Lee y cambia la descripcion antes de que la pagina pueda tocar `Object`.
    const SWAP: &str = "((p, n, f, a) => { const d = Object.getOwnPropertyDescriptor(p, n); if (a) { const old = d.get; d.get = f; Object.defineProperty(p, n, d); return old; } const old = d.value; Object.defineProperty(f, 'length', { value: old.length, configurable: true }); d.value = f; Object.defineProperty(p, n, d); return old; })";
    let c = cx.clone();
    let label = if accessor { format!("get {name}") } else { name.to_string() };
    let f = rt.new_function(&label, 0, move |rt, call_| f(&c, rt, call_));
    let keep = rt.root(f);
    let swap = rt.eval(SWAP, "rsm:editing").map_err(|e| cx.jerr(e))?;
    let key = rt.string(name).map_err(|e| cx.jerr(e))?;
    let old = call(cx, rt, swap, Value::UNDEFINED, &[proto, key, f, Value::from(accessor)])?;
    cx.set_misc(rt, original, old);
    drop(keep);
    Ok(())
}

/// Instala todo (solo en ventanas, antes de que corra la pagina).
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let selection = prototype(cx, rt, "Selection")?;
    let shadow = prototype(cx, rt, "ShadowRoot")?;
    if !selection.is_object() || !shadow.is_object() {
        return Ok(());
    }
    for (which, &(name, original)) in GETTERS.iter().enumerate() {
        replace(cx, rt, selection, name, original, true, move |cx, rt, c| getter(cx, rt, c, which))?;
    }
    replace(cx, rt, selection, "getRangeAt", "sel.getRangeAt", false, get_range_at)?;
    replace(cx, rt, selection, "removeRange", "sel.removeRange", false, remove_range)?;
    let all = get(cx, rt, selection, "removeAllRanges")?;
    cx.set_misc(rt, "sel.removeAllRanges", all);
    let g = rt.global_object();
    for (class, name) in [("Range", "sel.Range"), ("StaticRange", "sel.StaticRange")] {
        let v = get(cx, rt, g, class)?;
        cx.set_misc(rt, name, v);
    }
    let range = prototype(cx, rt, "Range")?;
    for (method, name) in [("setStart", "sel.setStart"), ("setEnd", "sel.setEnd")] {
        let v = get(cx, rt, range, method)?;
        cx.set_misc(rt, name, v);
    }
    native(cx, rt, selection, "getComposedRanges", 0, composed_ranges)?;
    native(cx, rt, shadow, "getSelection", 0, shadow_selection)?;
    for (class, original) in [("MouseEvent", "ev.mouse"), ("FocusEvent", "ev.focus")] {
        let proto = prototype(cx, rt, class)?;
        if proto.is_object() {
            replace(cx, rt, proto, "relatedTarget", original, true, move |cx, rt, c| event_node(cx, rt, c, original))?;
        }
    }
    Ok(())
}

/// El `getRangeAt` sin redirigir, para las ordenes de edicion.
pub(crate) fn raw_get_range_at(cx: &Cx, rt: &Runtime) -> Value {
    cx.misc(rt, "sel.getRangeAt")
}
