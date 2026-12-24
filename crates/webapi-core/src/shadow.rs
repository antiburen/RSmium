//! Shadow DOM para los scripts: `attachShadow`, `ShadowRoot`, slots y `slotchange`.
//!
//! El arbol, la asignacion de slots y el arbol aplanado viven en `rsm-dom`; aqui
//! solo estan las API y los eventos.

use crate::cx::{Cx, Res};
use rsm_dom::NodeId;
use rsm_js::Runtime;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// Slots pendientes de `slotchange` y hojas construidas por los scripts.
#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct ShadowState {
    pending: Cell<bool>,
    queue: RefCell<Vec<NodeId>>,
    /// Hojas de `new CSSStyleSheet()`, por id (con [`CONSTRUCTED`]).
    sheets: RefCell<HashMap<u64, Rc<rsm_css::StyleSheet>>>,
    next_sheet: Cell<u64>,
    /// Raiz (documento o raiz de sombra) -> ids de sus hojas adoptadas.
    adopted: RefCell<HashMap<NodeId, Vec<u64>>>,
}

/// Marca de los ids de hojas construidas (las demas las guarda el integrador).
pub const CONSTRUCTED: u64 = 1 << 62;
/// Hojas construidas vivas como maximo.
pub const MAX_CONSTRUCTED_SHEETS: usize = 65_536;
/// Hojas adoptadas por raiz como maximo.
pub const MAX_ADOPTED: usize = 4_096;

/// Cambio el atributo `slot` o `name` de un elemento.
pub(crate) fn slot_attribute_changed(cx: &Cx, rt: &mut Runtime, el: NodeId) -> Res<()> {
    if !cx.doc().has_shadow_trees() {
        return Ok(());
    }
    cx.doc_mut().slot_attribute_changed(el);
    after_mutation(cx, rt);
    Ok(())
}

/// Tras una mutacion: si algun slot cambio de nodos, programa `slotchange`.
pub(crate) fn after_mutation(cx: &Cx, rt: &mut Runtime) {
    if !cx.doc().has_shadow_trees() || cx.sh.pending.get() {
        return;
    }
    let pending = {
        let mut d = cx.doc_mut();
        let ch = d.take_slot_changes();
        if ch.is_empty() {
            return;
        }
        ch
    };
    cx.sh.queue.borrow_mut().extend(pending);
    cx.sh.pending.set(true);
    let f = cx.misc(rt, "slotFlush");
    rt.enqueue_microtask(f);
}

/// Dispara `slotchange` en los slots afectados (una vez por slot y punto de control).
pub(crate) fn flush(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    cx.sh.pending.set(false);
    let mut list = std::mem::take(&mut *cx.sh.queue.borrow_mut());
    list.extend(cx.doc_mut().take_slot_changes());
    let mut seen = Vec::new();
    for s in list {
        if seen.contains(&s) || cx.doc().get(s).is_none() {
            continue;
        }
        seen.push(s);
        crate::events::fire(cx, rt, crate::events::Tgt::Node(s), "slotchange", true, false, true)?;
    }
    Ok(())
}

/// Funciones internas de este modulo.
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) {
    let c2 = cx.clone();
    let f = rt.new_function("", 0, move |rt, _| {
        flush(&c2, rt)?;
        Ok(rsm_js::Value::UNDEFINED)
    });
    cx.set_misc(rt, "slotFlush", f);
}

// ---- eventos ----

/// Tipos de evento de la interfaz que atraviesan los limites de sombra (`composed`).
pub(crate) fn composed_type(ty: &str) -> bool {
    matches!(
        ty,
        "click"
            | "auxclick"
            | "dblclick"
            | "contextmenu"
            | "mousedown"
            | "mouseup"
            | "mousemove"
            | "mouseover"
            | "mouseout"
            | "wheel"
            | "pointerdown"
            | "pointerup"
            | "pointermove"
            | "pointerover"
            | "pointerout"
            | "pointercancel"
            | "keydown"
            | "keyup"
            | "keypress"
            | "input"
            | "beforeinput"
            | "focus"
            | "blur"
            | "focusin"
            | "focusout"
            | "compositionstart"
            | "compositionupdate"
            | "compositionend"
            | "touchstart"
            | "touchend"
            | "touchmove"
            | "touchcancel"
            | "dragstart"
            | "drag"
            | "dragend"
            | "dragenter"
            | "dragleave"
            | "dragover"
            | "drop"
            | "select"
    )
}

/// "get the parent" de un nodo: slot asignado, padre, o anfitrion de la raiz de sombra (si el
/// evento es `composed` o no empezo en ese arbol, el de `start_root`).
fn parent_of(d: &Document, n: NodeId, composed: bool, start_root: NodeId) -> Option<NodeId> {
    d.assigned_slot(n).or_else(|| d.get(n).and_then(|x| x.parent())).or_else(|| d.shadow_host(n).filter(|_| composed || n != start_root))
}

/// Lo que se ve desde un punto del camino de un evento con arboles de sombra (DOM, "dispatch").
/// Se calcula al empezar: mover nodos desde un oyente no lo cambia.
#[derive(Clone, Copy)]
pub(crate) struct Seen {
    /// Objetivo que ven sus oyentes.
    pub target: NodeId,
    /// `relatedTarget` que ven, si es un nodo.
    pub related: Option<NodeId>,
    /// El objetivo redirigido es este punto: fase `AT_TARGET`, burbujee o no el evento.
    pub at_target: bool,
    /// El punto esta dentro de una sombra (sus oyentes no cambian `window.event`).
    pub in_shadow: bool,
    /// El punto es una raiz de sombra cerrada.
    closed_root: bool,
    /// Se llega al punto, un slot de una sombra cerrada, desde un nodo asignado a el.
    closed_slot: bool,
}

/// `related` visto desde fuera de todos los arboles de sombra (la ventana).
fn outside(d: &Document, related: Option<NodeId>) -> Option<NodeId> {
    related.map(|r| retarget(d, r, d.root()))
}

impl Seen {
    /// El punto de la ventana, detras de `last`.
    pub(crate) fn window(d: &Document, last: Seen, related: Option<NodeId>) -> Seen {
        Seen { target: last.target, related: outside(d, related), at_target: false, in_shadow: false, closed_root: false, closed_slot: false }
    }

    /// "clear targets": lo que se veria al acabar esta dentro de una sombra.
    pub(crate) fn inside_shadow(&self, d: &Document) -> bool {
        d.containing_shadow_root(self.target).is_some() || self.related.is_some_and(|r| d.containing_shadow_root(r).is_some())
    }
}

/// Camino de un evento sobre el nodo `target` en un documento con arboles de sombra. Vacio si
/// no hay que despacharlo: `relatedTarget` es otro nodo que, visto desde `target`, es el mismo.
pub(crate) fn event_path(d: &Document, target: NodeId, composed: bool, related: Option<NodeId>) -> Vec<(NodeId, Seen)> {
    let closed = |n: NodeId| d.shadow_info(n).is_some_and(|i| i.mode == ShadowMode::Closed);
    let first = related.map(|r| retarget(d, r, target));
    let mut out = Vec::new();
    if first == Some(target) && related != Some(target) {
        return out;
    }
    let in_shadow = |n: NodeId| d.containing_shadow_root(n).is_some();
    out.push((target, Seen { target, related: first, at_target: true, in_shadow: in_shadow(target), closed_root: closed(target), closed_slot: false }));
    let start_root = d.root_of(target);
    let mut seen_target = target;
    let mut slottable = d.assigned_slot(target).is_some();
    let mut cur = target;
    for _ in 0..crate::limits::MAX_DEPTH * 64 {
        let Some(p) = parent_of(d, cur, composed, start_root) else { break };
        let closed_slot = slottable && closed(d.root_of(p));
        slottable = d.assigned_slot(p).is_some();
        let rel = related.map(|r| retarget(d, r, p));
        let at_target = !shadow_including_inclusive_ancestor(d, d.root_of(seen_target), p);
        if at_target {
            // Al salir a un anfitrion que es a la vez lo que se veria como `relatedTarget`, se corta.
            if rel == Some(p) {
                break;
            }
            seen_target = p;
        }
        out.push((p, Seen { target: seen_target, related: rel, at_target, in_shadow: in_shadow(p), closed_root: closed(p), closed_slot }));
        cur = p;
    }
    out
}

fn shadow_including_inclusive_ancestor(d: &Document, a: NodeId, b: NodeId) -> bool {
    let mut cur = Some(b);
    while let Some(c) = cur {
        if c == a {
            return true;
        }
        cur = d.shadow_including_parent(c);
    }
    false
}

/// "retarget": `a` visto desde `b`.
#[doc(hidden)] // para rsm-webapi-fullscreen
pub fn retarget(d: &Document, mut a: NodeId, b: NodeId) -> NodeId {
    for _ in 0..1024 {
        let r = d.root_of(a);
        if !d.is_shadow_root(r) || shadow_including_inclusive_ancestor(d, r, b) {
            return a;
        }
        match d.shadow_host(r) {
            Some(h) => a = h,
            None => return a,
        }
    }
    a
}

/// `composedPath()`: los puntos del camino que se ven desde el punto `at`. Solo ocultan las
/// sombras cerradas.
pub(crate) fn visible_path<T: Copy>(seen: &[Seen], at: usize, items: &[T]) -> Vec<T> {
    // Cuantas sombras cerradas por dentro del punto actual esta el.
    let mut level = 0i32;
    for i in (0..seen.len()).rev() {
        level += i32::from(seen[i].closed_root);
        if i == at {
            break;
        }
        level -= i32::from(seen[i].closed_slot);
    }
    let mut out = Vec::with_capacity(items.len());
    let (mut cur, mut max) = (level, level);
    for i in (0..at).rev() {
        cur += i32::from(seen[i].closed_root);
        if cur <= max {
            out.push(items[i]);
        }
        if seen[i].closed_slot {
            cur -= 1;
            max = max.min(cur);
        }
    }
    out.reverse();
    out.extend(items.get(at));
    let (mut cur, mut max) = (level, level);
    for i in at + 1..seen.len().min(items.len()) {
        cur += i32::from(seen[i].closed_slot);
        if cur <= max {
            out.push(items[i]);
        }
        if seen[i].closed_root {
            cur -= 1;
            max = max.min(cur);
        }
    }
    out
}

// ---- API ----

use crate::bind::*;
use crate::cx::UNDEF;
use crate::exc::dom_err;
use rsm_dom::{Document, NodeData, ShadowMode, ShadowRoot};
use rsm_js::{CallInfo, HostResult, Value};

fn attach_shadow(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let el = crate::element::this_element(cx, rt, c)?;
    need(cx, rt, c, 1, "attachShadow")?;
    let init = c.arg(0);
    if !init.is_object() {
        return Err(cx.type_error(rt, "Failed to execute 'attachShadow' on 'Element': The provided value is not of type 'ShadowRootInit'."));
    }
    let mode = match dict_str(cx, rt, init, "mode")?.as_deref() {
        Some("open") => ShadowMode::Open,
        Some("closed") => ShadowMode::Closed,
        _ => {
            return Err(
                cx.type_error(rt, "Failed to execute 'attachShadow' on 'Element': The provided value is not a valid enum value of type ShadowRootMode.")
            );
        }
    };
    let delegates = dict_bool(cx, rt, init, "delegatesFocus", false)?;
    let manual = match dict_str(cx, rt, init, "slotAssignment")?.as_deref() {
        None | Some("named") => false,
        Some("manual") => true,
        Some(_) => return Err(cx.type_error(rt, "The provided value is not a valid enum value of type SlotAssignmentMode.")),
    };
    let clonable = dict_bool(cx, rt, init, "clonable", false)?;
    let serializable = dict_bool(cx, rt, init, "serializable", false)?;
    let ok = {
        let d = cx.doc();
        d.element(el).is_some_and(|e| rsm_dom::can_host_shadow(e.namespace, &e.name.as_str()))
    };
    if !ok {
        return Err(dom_err(cx, rt, "NotSupportedError", "This element does not support attachShadow"));
    }
    if crate::custom::shadow_disabled(cx, el) {
        return Err(dom_err(cx, rt, "NotSupportedError", "attachShadow() is disabled by disabledFeatures static field."));
    }
    let existing = cx.doc().shadow_root(el);
    if let Some(r) = existing {
        let reuse = cx.doc().shadow_info(r).is_some_and(|i| i.declarative && i.mode == mode);
        if !reuse {
            return Err(dom_err(cx, rt, "NotSupportedError", "Shadow root cannot be created on a host which already hosts a shadow tree."));
        }
        crate::domcore::replace_all(cx, rt, None, r)?;
        if let Some(i) = cx.doc_mut().shadow_info_mut(r) {
            i.declarative = false;
        }
        return cx.wrap(rt, r);
    }
    crate::domcore::check_capacity(cx, rt, 1)?;
    let mut info = ShadowRoot::new(el, mode);
    info.delegates_focus = delegates;
    info.manual = manual;
    info.clonable = clonable;
    info.serializable = serializable;
    let root = cx.doc_mut().attach_shadow(el, info);
    let Some(root) = root else { return Err(dom_err(cx, rt, "NotSupportedError", "Shadow root cannot be created on this element.")) };
    // El estado de presentacion del anfitrion cambio (su contenido es otro).
    cx.with_host(|h, d| h.attribute_changed(d, el, "", None));
    cx.wrap(rt, root)
}

fn this_root(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> Res<NodeId> {
    let n = crate::node::this_node(cx, rt, c)?;
    if !cx.doc().is_shadow_root(n) {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    Ok(n)
}

fn info_str(cx: &Cx, rt: &mut Runtime, c: &CallInfo, f: impl Fn(&ShadowRoot) -> &'static str) -> HostResult {
    let r = this_root(cx, rt, c)?;
    let s = cx.doc().shadow_info(r).map(&f).unwrap_or("");
    sv(rt, s)
}
fn info_bool(cx: &Cx, rt: &mut Runtime, c: &CallInfo, f: impl Fn(&ShadowRoot) -> bool) -> HostResult {
    let r = this_root(cx, rt, c)?;
    boolean(cx.doc().shadow_info(r).is_some_and(&f))
}

fn is_open_root(d: &Document, r: NodeId) -> bool {
    d.shadow_info(r).is_some_and(|i| i.mode == ShadowMode::Open)
}

/// `assignedSlot`: solo si el arbol del slot es abierto.
fn assigned_slot(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let n = crate::node::this_node(cx, rt, c)?;
    let s = {
        let d = cx.doc();
        d.assigned_slot(n).filter(|&s| d.containing_shadow_root(s).is_some_and(|r| is_open_root(&d, r)))
    };
    cx.wrap_opt(rt, s)
}

fn slottable(d: &Document, n: NodeId) -> bool {
    matches!(d.get(n).map(|x| &x.data), Some(NodeData::Element(_) | NodeData::Text(_)))
}

/// "find flattened slottables".
fn flattened(d: &Document, slot: NodeId, out: &mut Vec<NodeId>, depth: u32) {
    if depth > 256 || out.len() > 1 << 20 {
        return;
    }
    let assigned = d.assigned_nodes(slot);
    let list: Vec<NodeId> = if assigned.is_empty() { d.children(slot).filter(|&c| slottable(d, c)).collect() } else { assigned.to_vec() };
    for n in list {
        let nested = d.element(n).is_some_and(|e| e.is_html("slot")) && d.containing_shadow_root(n).is_some();
        if nested {
            flattened(d, n, out, depth + 1);
        } else {
            out.push(n);
        }
    }
}

fn assigned_list(cx: &Cx, rt: &mut Runtime, c: &CallInfo, elements: bool) -> HostResult {
    let slot = crate::element::this_element(cx, rt, c)?;
    let flatten = dict_bool(cx, rt, c.arg(0), "flatten", false)?;
    let nodes: Vec<NodeId> = {
        let d = cx.doc();
        let mut v = Vec::new();
        if flatten {
            if d.containing_shadow_root(slot).is_some() {
                flattened(&d, slot, &mut v, 0);
            }
        } else {
            v.extend_from_slice(d.assigned_nodes(slot));
        }
        if elements {
            v.retain(|&n| d.element(n).is_some());
        }
        v
    };
    let mut vals = Vec::with_capacity(nodes.len());
    for n in nodes {
        vals.push(cx.wrap(rt, n)?);
    }
    Ok(rt.array(&vals)?)
}

fn slot_assign(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let slot = crate::element::this_element(cx, rt, c)?;
    let mut nodes = Vec::new();
    for i in 0..c.args.len().min(1 << 16) {
        let n = crate::node::arg_node(cx, rt, c, i, "assign")?;
        if !slottable(&cx.doc(), n) {
            return Err(cx.type_error(rt, "Failed to execute 'assign' on 'HTMLSlotElement': The provided value is not of type '(Element or Text)'."));
        }
        if !nodes.contains(&n) {
            nodes.push(n);
        }
    }
    cx.doc_mut().set_manual_assignment(slot, nodes);
    after_mutation(cx, rt);
    UNDEF
}

/// `getRootNode({composed})`.
pub(crate) fn root_node(cx: &Cx, n: NodeId, composed: bool) -> NodeId {
    let d = cx.doc();
    if composed { d.shadow_including_root(n) } else { d.root_of(n) }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let sr = (crate::areas::areas().dom_members)("ShadowRoot", Cls::new(cx, "ShadowRoot"))
        .parent(reg.get("DocumentFragment"))
        .getter("mode", |cx, rt, c| info_str(cx, rt, c, |i| if i.mode == ShadowMode::Open { "open" } else { "closed" }))
        .getter("slotAssignment", |cx, rt, c| info_str(cx, rt, c, |i| if i.manual { "manual" } else { "named" }))
        .getter("delegatesFocus", |cx, rt, c| info_bool(cx, rt, c, |i| i.delegates_focus))
        .getter("clonable", |cx, rt, c| info_bool(cx, rt, c, |i| i.clonable))
        .getter("serializable", |cx, rt, c| info_bool(cx, rt, c, |i| i.serializable))
        .method("elementFromPoint", 2, crate::geometry::element_from_point)
        .method("elementsFromPoint", 2, crate::geometry::elements_from_point)
        .getter("host", |cx, rt, c| {
            let r = this_root(cx, rt, c)?;
            let h = cx.doc().shadow_host(r);
            cx.wrap_opt(rt, h)
        })
        .accessor(
            "fullscreenElement",
            |cx, rt, c| {
                let r = this_root(cx, rt, c)?;
                (crate::areas::areas().fullscreen_shadow_element)(cx, rt, r)
            },
            |_, _, _| UNDEF,
        )
        .getter("pointerLockElement", |cx, rt, c| {
            let r = this_root(cx, rt, c)?;
            crate::pointerlock::shadow_element(cx, rt, r)
        })
        .getter("activeElement", |cx, rt, c| {
            let r = this_root(cx, rt, c)?;
            let focused = cx.page.borrow().focused;
            let Some(f) = focused else { return Ok(Value::NULL) };
            let t = {
                let d = cx.doc();
                let t = retarget(&d, f, r);
                (d.root_of(t) == r).then_some(t)
            };
            cx.wrap_opt(rt, t)
        })
        .accessor(
            "innerHTML",
            |cx, rt, c| {
                let r = this_root(cx, rt, c)?;
                let s = (crate::areas::areas().serialize_children)(cx, r);
                sv(rt, &s)
            },
            |cx, rt, c| {
                this_root(cx, rt, c)?;
                crate::element::inner_html_set(cx, rt, c)
            },
        );
    let sr = crate::events::handler_props(sr, &["slotchange"]);
    let sr = (crate::areas::areas().media_shadow_root)(sr);
    sr.node(rt, reg);
    let slot = Cls::new(cx, "HTMLSlotElement")
        .parent(reg.get("HTMLElement"))
        .ctor(crate::custom::html_ctor)
        .method("assignedNodes", 0, |cx, rt, c| assigned_list(cx, rt, c, false))
        .method("assignedElements", 0, |cx, rt, c| assigned_list(cx, rt, c, true))
        .method("assign", 0, slot_assign);
    let slot = crate::elements::reflect(slot, "name", crate::elements::R::S("name"));
    slot.node(rt, reg);
    Ok(())
}

const HELPERS: &str = r#"(function () {
'use strict';
const defProp = Object.defineProperty;
return (proto, name, get, set) => defProp(proto, name, { __proto__: null, get, set, enumerable: true, configurable: true });
})()"#;

/// Miembros de `Element` y `Text` del Shadow DOM.
pub(crate) fn install_members(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let def = rt.eval_internal(HELPERS, "rsm:shadow").map_err(|e| cx.jerr(e))?;
    let ep = rt.class_prototype(cx.c().get("Element"));
    let c1 = cx.clone();
    let f = rt.new_function("attachShadow", 1, move |rt, call| attach_shadow(&c1, rt, call));
    rt.define_property(ep, "attachShadow", f, false).map_err(|e| cx.jerr(e))?;
    let c2 = cx.clone();
    let g = rt.new_function("get shadowRoot", 0, move |rt, call| {
        let el = crate::element::this_element(&c2, rt, call)?;
        let r = {
            let d = c2.doc();
            d.shadow_root(el).filter(|&r| is_open_root(&d, r))
        };
        c2.wrap_opt(rt, r)
    });
    let k = rt.string("shadowRoot")?;
    call(cx, rt, def, Value::UNDEFINED, &[ep, k, g, Value::UNDEFINED])?;
    for class in ["Element", "Text"] {
        let p = rt.class_prototype(cx.c().get(class));
        let c3 = cx.clone();
        let g = rt.new_function("get assignedSlot", 0, move |rt, call| assigned_slot(&c3, rt, call));
        let k = rt.string("assignedSlot")?;
        call(cx, rt, def, Value::UNDEFINED, &[p, k, g, Value::UNDEFINED])?;
    }
    let c4 = cx.clone();
    let g = rt.new_function("get slot", 0, move |rt, call| {
        let el = crate::element::this_element(&c4, rt, call)?;
        let v = crate::domcore::get_attr(&c4.doc(), el, "slot").unwrap_or_default();
        sv(rt, &v)
    });
    let c5 = cx.clone();
    let s = rt.new_function("set slot", 1, move |rt, call| {
        crate::custom::scoped(&c5, rt, |rt| {
            let el = crate::element::this_element(&c5, rt, call)?;
            let v = arg_str(&c5, rt, call, 0)?;
            crate::domcore::set_attribute(&c5, rt, el, None, None, "slot", &v)?;
            UNDEF
        })
    });
    let k = rt.string("slot")?;
    call(cx, rt, def, Value::UNDEFINED, &[ep, k, g, s])?;
    install_adopted(cx, rt, def)
}

// ---- hojas construidas y adoptadas ----

impl ShadowState {
    /// Se recogieron objetos de hojas construidas: se sueltan las que nadie adopta.
    pub fn forget_sheets(&self, ids: &[u64]) {
        let adopted = self.adopted.borrow();
        let mut map = self.sheets.borrow_mut();
        for id in ids {
            if !adopted.values().any(|v| v.contains(id)) {
                map.remove(id);
            }
        }
    }
    /// Una raiz se libera: sus hojas adoptadas tambien.
    pub fn forget_root(&self, root: NodeId) {
        if self.adopted.borrow().is_empty() {
            return;
        }
        self.adopted.borrow_mut().remove(&root);
    }
}

/// Hoja por id: las construidas las guarda este modulo; el resto, el integrador.
#[doc(hidden)] // interno de rsm-webapi
pub fn style_sheet(cx: &Cx, id: u64) -> Option<Rc<rsm_css::StyleSheet>> {
    if id & CONSTRUCTED != 0 {
        return cx.sh.sheets.borrow().get(&id).cloned();
    }
    cx.host().style_sheet(id)
}

#[doc(hidden)] // interno de rsm-webapi
pub fn modify_style_sheet(cx: &Cx, id: u64, f: &mut dyn FnMut(&mut rsm_css::StyleSheet)) -> bool {
    if id & CONSTRUCTED == 0 {
        return cx.host().modify_style_sheet(id, f);
    }
    {
        let mut map = cx.sh.sheets.borrow_mut();
        // Sin mas duenos (lo normal al insertar reglas una a una) se modifica en su sitio.
        let Some(mut sheet) = map.remove(&id) else { return false };
        f(Rc::make_mut(&mut sheet));
        map.insert(id, sheet);
    }
    publish_users(cx, id);
    true
}

/// Vuelve a entregar al DOM las hojas de las raices que adoptan `id`.
fn publish_users(cx: &Cx, id: u64) {
    let roots: Vec<NodeId> = cx.sh.adopted.borrow().iter().filter(|(_, v)| v.contains(&id)).map(|(r, _)| *r).collect();
    for r in roots {
        publish(cx, r);
    }
}

fn publish(cx: &Cx, root: NodeId) {
    let list: Vec<Rc<dyn std::any::Any>> = {
        let ids = cx.sh.adopted.borrow().get(&root).cloned().unwrap_or_default();
        let map = cx.sh.sheets.borrow();
        ids.iter().filter_map(|i| map.get(i).cloned()).map(|s| s as Rc<dyn std::any::Any>).collect()
    };
    cx.doc_mut().set_adopted_sheets(root, list);
    let host = cx.doc().shadow_host(root).unwrap_or(root);
    cx.with_host(|h, d| h.attribute_changed(d, host, "", None));
}

/// Guarda una hoja nueva de `new CSSStyleSheet()` y devuelve su id (con [`CONSTRUCTED`]).
#[doc(hidden)] // interno de rsm-webapi
pub fn add_constructed_sheet(cx: &Cx, rt: &mut Runtime, sheet: rsm_css::StyleSheet) -> Res<u64> {
    if cx.sh.sheets.borrow().len() >= MAX_CONSTRUCTED_SHEETS {
        crate::cx::Cx::collect(cx, rt);
        if cx.sh.sheets.borrow().len() >= MAX_CONSTRUCTED_SHEETS {
            return Err(dom_err(cx, rt, "QuotaExceededError", "Too many style sheets."));
        }
    }
    let n = cx.sh.next_sheet.get() + 1;
    cx.sh.next_sheet.set(n);
    let id = CONSTRUCTED | n;
    cx.sh.sheets.borrow_mut().insert(id, Rc::new(sheet));
    Ok(id)
}

/// Raiz (documento o raiz de sombra) del objeto `this` de `adoptedStyleSheets`.
fn adopt_root(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> Res<NodeId> {
    let n = crate::node::this_node(cx, rt, c)?;
    let ok = {
        let d = cx.doc();
        d.is_shadow_root(n) || n == d.root()
    };
    if !ok {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    Ok(n)
}

/// Nueva lista de hojas adoptadas (desde el setter o desde el array observable).
fn set_adopted(cx: &Cx, rt: &mut Runtime, root: NodeId, list: Value) -> Res<()> {
    // Siempre es un array nuestro: se lee por indice, sin el iterador de la pagina.
    let len = get(cx, rt, list, "length")?;
    if to_num(cx, rt, len)? > MAX_ADOPTED as f64 {
        return Err(cx.range_error(rt, "Sequence too long"));
    }
    let items = crate::bind::own_list(cx, rt, list)?;
    let mut ids = Vec::with_capacity(items.len());
    for v in items {
        let Some(id) = (crate::areas::areas().sheet_id)(cx, rt, v) else {
            return Err(cx.type_error(rt, "Failed to set the 'adoptedStyleSheets' property: Failed to convert value to 'CSSStyleSheet'."));
        };
        if id & CONSTRUCTED == 0 {
            return Err(dom_err(cx, rt, "NotAllowedError", "Can't adopt non-constructed stylesheets."));
        }
        ids.push(id);
    }
    if ids.is_empty() {
        cx.sh.adopted.borrow_mut().remove(&root);
    } else {
        cx.sh.adopted.borrow_mut().insert(root, ids);
    }
    publish(cx, root);
    Ok(())
}

fn adopted_get(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let root = adopt_root(cx, rt, c)?;
    let w = cx.wrap(rt, root)?;
    let v = cx.slot_get(rt, w, "adopted")?;
    if v.is_object() {
        return Ok(v);
    }
    let mk = cx.misc(rt, "observableArray");
    let c2 = cx.self_rc();
    let on_change = rt.new_function("", 1, move |rt, call| {
        let owner = c2.slot_get(rt, call.callee, "root")?;
        let Some(root) = c2.node_of(rt, owner) else { return UNDEF };
        set_adopted(&c2, rt, root, call.arg(0))?;
        UNDEF
    });
    // La pagina puede guardar el array mas que su raiz: la sujeta por aqui (un cierre no lo ve el
    // recolector).
    cx.slot_set(rt, on_change, "root", w)?;
    let arr = call(cx, rt, mk, Value::UNDEFINED, &[on_change])?;
    cx.slot_set(rt, w, "adopted", arr)?;
    Ok(arr)
}

fn adopted_set(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let root = adopt_root(cx, rt, c)?;
    let items = crate::bind::list_from(cx, rt, c.arg(0), MAX_ADOPTED)?;
    // Se valida antes de tocar nada.
    let tmp = rt.array(&items)?;
    set_adopted(cx, rt, root, tmp)?;
    let arr = adopted_get(cx, rt, c)?;
    let reset = cx.misc(rt, "observableReset");
    call(cx, rt, reset, Value::UNDEFINED, &[arr, tmp])?;
    UNDEF
}

const ARRAY_HELPERS: &str = r#"(function () {
'use strict';
const P = Proxy, rset = Reflect.set, rdef = Reflect.defineProperty, rdel = Reflect.deleteProperty, apply = Reflect.apply;
const quiet = new WeakSet(), has = WeakSet.prototype.has, add = WeakSet.prototype.add, del = WeakSet.prototype.delete;
const targets = new WeakMap(), wget = WeakMap.prototype.get, wset = WeakMap.prototype.set;
return {
  make: onChange => {
    const t = [];
    // Sin prototipo y definiendo: ni las trampas ni los setters heredados de la pagina ven la lista.
    const p = new P(t, {
      __proto__: null,
      set(o, k, v) { const before = o.length; const ok = k === 'length' ? rset(o, k, v) : rdef(o, k, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true }); if (!apply(has, quiet, [o])) { try { onChange(o); } catch (e) { o.length = before; throw e; } } return ok; },
      deleteProperty(o, k) { const ok = rdel(o, k); if (!apply(has, quiet, [o])) onChange(o); return ok; },
    });
    apply(wset, targets, [p, t]);
    return p;
  },
  reset: (p, list) => {
    const t = apply(wget, targets, [p]);
    if (!t) return;
    apply(add, quiet, [t]);
    t.length = 0;
    for (let i = 0; i < list.length; i++) rdef(t, i, { __proto__: null, value: list[i], writable: true, enumerable: true, configurable: true });
    apply(del, quiet, [t]);
  },
};
})()"#;

/// `adoptedStyleSheets` en `Document` y `ShadowRoot`.
pub(crate) fn install_adopted(cx: &Rc<Cx>, rt: &mut Runtime, def: Value) -> Res<()> {
    let h = rt.eval_internal(ARRAY_HELPERS, "rsm:adopted").map_err(|e| cx.jerr(e))?;
    let make = get(cx, rt, h, "make")?;
    let reset = get(cx, rt, h, "reset")?;
    cx.set_misc(rt, "observableArray", make);
    cx.set_misc(rt, "observableReset", reset);
    for class in ["Document", "ShadowRoot"] {
        let p = rt.class_prototype(cx.c().get(class));
        let c1 = cx.clone();
        let g = rt.new_function("get adoptedStyleSheets", 0, move |rt, call| adopted_get(&c1, rt, call));
        let c2 = cx.clone();
        let s = rt.new_function("set adoptedStyleSheets", 1, move |rt, call| adopted_set(&c2, rt, call));
        let k = rt.string("adoptedStyleSheets")?;
        call(cx, rt, def, Value::UNDEFINED, &[p, k, g, s])?;
    }
    Ok(())
}
