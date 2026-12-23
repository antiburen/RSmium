//! Elementos personalizados (custom elements): `customElements`, el constructor
//! de los elementos HTML, la mejora (upgrade) y las reacciones con su pila de
//! colas de elementos y la cola de respaldo, en el orden del estandar.
//!
//! Mientras la pagina no define ningun elemento, nada de esto cuesta: el ambito
//! `[CEReactions]` de cada metodo (ver [`scoped`]) solo mira una bandera.
//!
//! Los elementos que crea el parser no pasan por aqui al crearse: al empezar cada
//! tarea se recorren los nodos creados desde la anterior ([`catch_up`]) y se
//! mejoran los que tengan definicion. Como ningun script corre entre medias, la
//! diferencia con el estandar solo se nota en que los hijos ya estan analizados
//! cuando el constructor corre.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use rsm_dom::{CustomState, Namespace, NodeId, is_valid_custom_element_name};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

/// Definiciones maximas por ventana.
pub const MAX_DEFINITIONS: usize = 16_384;
/// Atributos observados maximos por definicion.
pub const MAX_OBSERVED: usize = 4_096;
/// Reacciones pendientes maximas de un elemento (las que sobran se descartan).
pub const MAX_REACTIONS_PER_ELEMENT: usize = 65_536;

const CALLBACKS: [&str; 9] = [
    "connectedCallback",
    "disconnectedCallback",
    "connectedMoveCallback",
    "adoptedCallback",
    "attributeChangedCallback",
    "formAssociatedCallback",
    "formResetCallback",
    "formDisabledCallback",
    "formStateRestoreCallback",
];
const CONNECTED: usize = 0;
const DISCONNECTED: usize = 1;
const MOVED: usize = 2;
const ADOPTED: usize = 3;
const ATTRIBUTE: usize = 4;

#[doc(hidden)] // interno de rsm-webapi
pub struct Def {
    pub name: String,
    pub local: String,
    pub observed: Vec<String>,
    pub has: [bool; 9],
    pub disable_internals: bool,
    pub disable_shadow: bool,
    /// Pila de construccion: `None` es la marca "ya construido".
    pub stack: Vec<Option<NodeId>>,
}

#[doc(hidden)] // interno de rsm-webapi
pub enum Reaction {
    Upgrade(usize),
    Callback(usize, Vec<Arg>),
}
#[doc(hidden)] // interno de rsm-webapi
pub enum Arg {
    Str(String),
    Null,
    Node(NodeId),
}

#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct CeState {
    pub defs: Vec<Def>,
    pub def_of: HashMap<NodeId, usize>,
    pub is_value: HashMap<NodeId, String>,
    pub queues: HashMap<NodeId, VecDeque<Reaction>>,
    pub stack: Vec<Vec<NodeId>>,
    pub backup: Vec<NodeId>,
    pub backup_scheduled: bool,
    pub defining: bool,
    /// Hueco de la arena a partir del cual [`catch_up`] busca elementos nuevos.
    pub watermark: usize,
    /// Elementos con `ElementInternals`.
    pub internals: HashSet<NodeId>,
    /// Elementos HTML con nombre de elemento personalizado y sin definir, por nombre, con la
    /// version del documento en que se reunieron: varias definiciones seguidas sin cambios en el
    /// documento (cientos al arrancar YouTube) los buscan una sola vez.
    pub undefined: Option<(u64, HashMap<String, Vec<NodeId>>)>,
}

thread_local! {
    /// Veces que [`define`] reunio los candidatos a mejora (para las pruebas).
    static CANDIDATE_SCANS: Cell<u64> = const { Cell::new(0) };
}

/// Veces que `customElements.define` ha tenido que buscar candidatos a mejora en el documento
/// en este hilo.
pub fn candidate_scans() -> u64 {
    CANDIDATE_SCANS.with(Cell::get)
}

/// Elementos conectados (arboles de sombra incluidos) que se llaman `local`, en orden de arbol.
fn upgrade_candidates(cx: &Cx, local: &str) -> Vec<NodeId> {
    let version = cx.doc().version();
    let fresh = cx.ce.st.borrow().undefined.as_ref().is_some_and(|u| u.0 == version);
    if !fresh {
        CANDIDATE_SCANS.with(|c| c.set(c.get() + 1));
        let map = {
            let d = cx.doc();
            let mut map: HashMap<String, Vec<NodeId>> = HashMap::new();
            // Recorrer la arena es mas barato que el arbol; el orden se pone despues.
            for n in (0..d.slot_count()).filter_map(|i| d.node_at(i)) {
                if let Some(e) = d.element(n).filter(|e| e.namespace == Namespace::Html && e.name.as_str().contains('-'))
                    && d.custom_state(n) == CustomState::Undefined
                {
                    map.entry(e.name.to_string()).or_default().push(n);
                }
            }
            map
        };
        cx.ce.st.borrow_mut().undefined = Some((version, map));
    }
    let found = cx.ce.st.borrow().undefined.as_ref().and_then(|u| u.1.get(local).cloned()).unwrap_or_default();
    let d = cx.doc();
    let mut v: Vec<(Vec<i64>, NodeId)> = found.into_iter().filter(|&n| d.is_connected(n)).map(|n| (tree_position(&d, n), n)).collect();
    v.sort();
    v.into_iter().map(|x| x.1).collect()
}

/// Posicion en orden de arbol incluyendo sombras: indices desde la raiz (la raiz de sombra va
/// antes que los hijos de su anfitrion).
fn tree_position(d: &rsm_dom::Document, n: NodeId) -> Vec<i64> {
    let mut path = Vec::new();
    let mut x = n;
    for _ in 0..4096 {
        if let Some(host) = d.shadow_host(x) {
            path.push(-1);
            x = host;
            continue;
        }
        let Some(node) = d.get(x) else { break };
        let Some(parent) = node.parent() else { break };
        let mut i = 0i64;
        let mut s = node.prev_sibling();
        while let Some(p) = s {
            i += 1;
            s = d.get(p).and_then(|q| q.prev_sibling());
        }
        path.push(i);
        x = parent;
    }
    path.reverse();
    path
}

impl CeState {
    fn lookup(&self, local: &str, is: Option<&str>) -> Option<usize> {
        self.defs.iter().position(|d| d.local == local && (d.name == local || is.is_some_and(|i| i == d.name)))
    }
}

/// Estado de los elementos personalizados de una ventana.
#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Ce {
    /// Hay alguna definicion: los ambitos `[CEReactions]` estan activos.
    pub on: Cell<bool>,
    pub st: RefCell<CeState>,
}
impl Ce {
    /// Olvida un nodo liberado.
    pub fn forget(&self, n: NodeId) {
        if !self.on.get() {
            return;
        }
        if let Ok(mut s) = self.st.try_borrow_mut() {
            s.def_of.remove(&n);
            s.is_value.remove(&n);
            s.queues.remove(&n);
            s.internals.remove(&n);
        }
    }
}

// ---- ambito [CEReactions] ----

/// Ejecuta un metodo del DOM dentro de su propia cola de elementos.
#[doc(hidden)] // interno de rsm-webapi
pub fn scoped(cx: &Cx, rt: &mut Runtime, f: impl FnOnce(&mut Runtime) -> HostResult) -> HostResult {
    if !cx.ce.on.get() {
        return f(rt);
    }
    push_queue(cx);
    let r = f(rt);
    let r2 = pop_queue(cx, rt);
    match (r, r2) {
        (_, Err(e)) => Err(e),
        (r, Ok(())) => r,
    }
}

fn push_queue(cx: &Cx) {
    cx.ce.st.borrow_mut().stack.push(Vec::new());
}
fn pop_queue(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let q = cx.ce.st.borrow_mut().stack.pop().unwrap_or_default();
    if q.is_empty() || cx.terminated.get() {
        return Ok(());
    }
    invoke_queue(cx, rt, q)
}

fn enqueue_element(cx: &Cx, rt: &mut Runtime, el: NodeId) {
    let schedule = {
        let mut s = cx.ce.st.borrow_mut();
        if let Some(q) = s.stack.last_mut() {
            q.push(el);
            return;
        }
        s.backup.push(el);
        !std::mem::replace(&mut s.backup_scheduled, true)
    };
    if schedule {
        let f = cx.misc(rt, "ceBackup");
        rt.enqueue_microtask(f);
    }
}

fn enqueue(cx: &Cx, rt: &mut Runtime, el: NodeId, r: Reaction) {
    {
        let mut s = cx.ce.st.borrow_mut();
        let q = s.queues.entry(el).or_default();
        if q.len() >= MAX_REACTIONS_PER_ELEMENT {
            return;
        }
        q.push_back(r);
    }
    enqueue_element(cx, rt, el);
}

/// Encola una devolucion de llamada si la definicion del elemento la tiene.
fn enqueue_callback(cx: &Cx, rt: &mut Runtime, el: NodeId, cb: usize, args: Vec<Arg>) {
    let has = {
        let s = cx.ce.st.borrow();
        s.def_of.get(&el).and_then(|&i| s.defs.get(i)).is_some_and(|d| d.has[cb])
    };
    if has {
        enqueue(cx, rt, el, Reaction::Callback(cb, args));
    }
}

fn invoke_queue(cx: &Cx, rt: &mut Runtime, queue: Vec<NodeId>) -> Res<()> {
    for el in queue {
        loop {
            let r = {
                let mut s = cx.ce.st.borrow_mut();
                match s.queues.get_mut(&el) {
                    Some(q) => match q.pop_front() {
                        Some(r) => Some(r),
                        None => {
                            s.queues.remove(&el);
                            None
                        }
                    },
                    None => None,
                }
            };
            let Some(r) = r else { break };
            match r {
                Reaction::Upgrade(d) => upgrade(cx, rt, el, d)?,
                Reaction::Callback(cb, args) => run_callback(cx, rt, el, cb, args)?,
            }
            if cx.terminated.get() {
                return Err(cx.hp().terminate);
            }
        }
    }
    Ok(())
}

fn process_backup(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let q = {
        let mut s = cx.ce.st.borrow_mut();
        s.backup_scheduled = false;
        std::mem::take(&mut s.backup)
    };
    invoke_queue(cx, rt, q)
}

fn def_value(cx: &Cx, rt: &mut Runtime, idx: usize) -> Res<Value> {
    let reg = cx.misc(rt, "ceRegistry");
    cx.slot_get(rt, reg, &format!("d{idx}"))
}

fn run_callback(cx: &Cx, rt: &mut Runtime, el: NodeId, cb: usize, args: Vec<Arg>) -> Res<()> {
    let Some(idx) = cx.ce.st.borrow().def_of.get(&el).copied() else { return Ok(()) };
    let dv = def_value(cx, rt, idx)?;
    let f = get(cx, rt, dv, CALLBACKS[cb])?;
    if !is_callable(rt, f) {
        return Ok(());
    }
    let this = cx.wrap(rt, el)?;
    let mut vals = Vec::with_capacity(args.len());
    for a in args {
        vals.push(match a {
            Arg::Str(s) => rt.string(&s)?,
            Arg::Null => Value::NULL,
            Arg::Node(n) => cx.wrap(rt, n)?,
        });
    }
    cx.invoke(rt, f, this, &vals)?;
    Ok(())
}

// ---- mejora ----

fn notify_defined(cx: &Cx, el: NodeId) {
    // El estado `:defined` cambio: el integrador lo trata como un cambio de estado.
    cx.with_host(|h, d| h.attribute_changed(d, el, "", None));
}

fn is_value(cx: &Cx, el: NodeId) -> Option<String> {
    if let Some(v) = cx.ce.st.borrow().is_value.get(&el) {
        return Some(v.clone());
    }
    crate::domcore::get_attr(&cx.doc(), el, "is")
}

/// "upgrade an element". Las excepciones se informan, no se propagan.
fn upgrade(cx: &Cx, rt: &mut Runtime, el: NodeId, idx: usize) -> Res<()> {
    let (state, connected, attrs) = {
        let d = cx.doc();
        let Some(e) = d.element(el) else { return Ok(()) };
        let attrs: Vec<(String, String, Option<String>)> =
            e.attributes.iter().map(|a| (a.name.to_string(), a.value.to_string(), a.namespace.as_ref().map(|n| n.to_string()))).collect();
        (d.custom_state(el), d.is_connected(el), attrs)
    };
    if !matches!(state, CustomState::Undefined | CustomState::Uncustomized) {
        return Ok(());
    }
    let observed = {
        let mut s = cx.ce.st.borrow_mut();
        let Some(def) = s.defs.get(idx) else { return Ok(()) };
        let observed = if def.has[ATTRIBUTE] { def.observed.clone() } else { Vec::new() };
        s.def_of.insert(el, idx);
        observed
    };
    cx.doc_mut().set_custom_state(el, CustomState::Failed);
    for (name, value, ns) in attrs {
        if observed.contains(&name) {
            let ns = ns.map_or(Arg::Null, Arg::Str);
            enqueue_callback(cx, rt, el, ATTRIBUTE, vec![Arg::Str(name), Arg::Null, Arg::Str(value), ns]);
        }
    }
    if connected {
        enqueue_callback(cx, rt, el, CONNECTED, Vec::new());
    }
    let r = construct_for_upgrade(cx, rt, el, idx);
    if let Some(d) = cx.ce.st.borrow_mut().defs.get_mut(idx) {
        d.stack.pop();
    }
    match r {
        Ok(()) => {
            cx.doc_mut().set_custom_state(el, CustomState::Custom);
            notify_defined(cx, el);
            Ok(())
        }
        Err(e) => {
            {
                let mut s = cx.ce.st.borrow_mut();
                s.def_of.remove(&el);
                s.queues.remove(&el);
            }
            if cx.is_term(e) {
                return Err(e);
            }
            crate::events::report_exception(cx, rt, e)
        }
    }
}

fn construct_for_upgrade(cx: &Cx, rt: &mut Runtime, el: NodeId, idx: usize) -> Res<()> {
    if let Some(d) = cx.ce.st.borrow_mut().defs.get_mut(idx) {
        d.stack.push(Some(el));
    }
    let disable_shadow = cx.ce.st.borrow().defs.get(idx).is_some_and(|d| d.disable_shadow);
    if disable_shadow && cx.doc().shadow_root(el).is_some() {
        return Err(dom_err(cx, rt, "NotSupportedError", "The element already has a shadow root."));
    }
    cx.doc_mut().set_custom_state(el, CustomState::Precustomized);
    let dv = def_value(cx, rt, idx)?;
    let ctor = get(cx, rt, dv, "ctor")?;
    let construct = cx.misc(rt, "ceConstruct");
    let r = call(cx, rt, construct, Value::UNDEFINED, &[ctor])?;
    let w = cx.wrap(rt, el)?;
    if r != w {
        return Err(cx.type_error(rt, "Custom element constructors must call super() first and must not return a different object."));
    }
    Ok(())
}

/// "try to upgrade an element".
fn try_upgrade(cx: &Cx, rt: &mut Runtime, el: NodeId) {
    let local = {
        let d = cx.doc();
        match d.element(el) {
            Some(e) if e.namespace == Namespace::Html => e.name.to_string(),
            _ => return,
        }
    };
    let is = is_value(cx, el);
    let def = cx.ce.st.borrow().lookup(&local, is.as_deref());
    if let Some(i) = def {
        enqueue(cx, rt, el, Reaction::Upgrade(i));
    }
}

// ---- ganchos del DOM ----

fn tree_elements(cx: &Cx, n: NodeId) -> Vec<NodeId> {
    let d = cx.doc();
    let mut out = Vec::new();
    for x in d.shadow_including_inclusive_descendants(n) {
        if d.element(x).is_some() {
            out.push(x);
        }
    }
    out
}

/// Tras conectar `nodes`: `connectedCallback` o intento de mejora.
pub(crate) fn after_insert(cx: &Cx, rt: &mut Runtime, nodes: &[NodeId]) {
    if !cx.ce.on.get() {
        return;
    }
    for &n in nodes {
        for el in tree_elements(cx, n) {
            if cx.doc().custom_state(el) == CustomState::Custom {
                enqueue_callback(cx, rt, el, CONNECTED, Vec::new());
            } else {
                try_upgrade(cx, rt, el);
            }
        }
    }
}

/// Tras desconectar `node`.
pub(crate) fn after_remove(cx: &Cx, rt: &mut Runtime, node: NodeId) {
    if !cx.ce.on.get() {
        return;
    }
    for el in tree_elements(cx, node) {
        if cx.doc().custom_state(el) == CustomState::Custom {
            enqueue_callback(cx, rt, el, DISCONNECTED, Vec::new());
        }
    }
}

/// Tras mover `node` con `moveBefore` dentro de un arbol: quien no tiene `connectedMoveCallback`
/// se desconecta y se vuelve a conectar.
pub(crate) fn after_move(cx: &Cx, rt: &mut Runtime, node: NodeId) {
    if !cx.ce.on.get() || !cx.doc().is_connected(node) {
        return;
    }
    for el in tree_elements(cx, node) {
        if cx.doc().custom_state(el) != CustomState::Custom {
            continue;
        }
        let moves = {
            let s = cx.ce.st.borrow();
            s.def_of.get(&el).and_then(|&i| s.defs.get(i)).is_some_and(|d| d.has[MOVED])
        };
        if moves {
            enqueue_callback(cx, rt, el, MOVED, Vec::new());
        } else {
            enqueue_callback(cx, rt, el, DISCONNECTED, Vec::new());
            enqueue_callback(cx, rt, el, CONNECTED, Vec::new());
        }
    }
}

/// Tras cambiar un atributo.
pub(crate) fn attribute_changed(cx: &Cx, rt: &mut Runtime, el: NodeId, local: &str, ns: Option<rsm_dom::Atom>, old: Option<&str>) {
    if !cx.ce.on.get() || cx.doc().custom_state(el) != CustomState::Custom {
        return;
    }
    let observed = {
        let s = cx.ce.st.borrow();
        s.def_of.get(&el).and_then(|&i| s.defs.get(i)).is_some_and(|d| d.has[ATTRIBUTE] && d.observed.iter().any(|o| o == local))
    };
    if !observed {
        return;
    }
    let new = {
        let d = cx.doc();
        d.element(el).and_then(|e| e.attributes.iter().find(|a| a.name == *local && a.namespace == ns).map(|a| a.value.to_string()))
    };
    let s = |v: Option<&str>| v.map_or(Arg::Null, |v| Arg::Str(v.to_string()));
    let ns = ns.map(|n| n.as_str().to_string());
    enqueue_callback(cx, rt, el, ATTRIBUTE, vec![Arg::Str(local.to_string()), s(old), s(new.as_deref()), s(ns.as_deref())]);
}

/// Tras cambiar de documento.
pub(crate) fn adopted(cx: &Cx, rt: &mut Runtime, node: NodeId, old_doc: NodeId, new_doc: NodeId) {
    if !cx.ce.on.get() || old_doc == new_doc {
        return;
    }
    for el in tree_elements(cx, node) {
        if cx.doc().custom_state(el) == CustomState::Custom {
            enqueue_callback(cx, rt, el, ADOPTED, vec![Arg::Node(old_doc), Arg::Node(new_doc)]);
        }
    }
}

/// Tras clonar: los clones con definicion se mejoran (de forma asincrona).
pub(crate) fn after_clone(cx: &Cx, rt: &mut Runtime, pairs: &[(NodeId, NodeId)], upgrade: bool) {
    if !cx.ce.on.get() {
        return;
    }
    for &(from, to) in pairs {
        let is = cx.ce.st.borrow().is_value.get(&from).cloned();
        if let Some(is) = is {
            cx.ce.st.borrow_mut().is_value.insert(to, is);
        }
        if upgrade && cx.doc().element(to).is_some() && crate::node::owner_document(cx, to) == cx.doc().root() {
            try_upgrade(cx, rt, to);
        }
    }
}

/// Mejora los elementos creados (por el parser) desde la ultima llamada.
#[doc(hidden)] // interno de rsm-webapi
pub fn catch_up(cx: &Cx, rt: &mut Runtime) {
    if !cx.ce.on.get() {
        return;
    }
    let (start, end) = (cx.ce.st.borrow().watermark, cx.doc().slot_count());
    if start >= end {
        return;
    }
    cx.ce.st.borrow_mut().watermark = end;
    let found: Vec<NodeId> = {
        let d = cx.doc();
        (start..end)
            .filter_map(|i| d.node_at(i))
            .filter(|&n| {
                d.element(n).is_some_and(|e| e.namespace == Namespace::Html)
                    && match d.custom_state(n) {
                        CustomState::Undefined => true,
                        CustomState::Uncustomized => d.attr(n, "is").is_some(),
                        _ => false,
                    }
                    && d.is_connected(n)
            })
            .collect()
    };
    if found.is_empty() {
        return;
    }
    push_queue(cx);
    for n in found {
        try_upgrade(cx, rt, n);
    }
    let _ = pop_queue(cx, rt);
}

// ---- creacion desde scripts ----

/// "create an element" con definicion, para `createElement` (sincrono). `None` si no
/// hay definicion: el llamador crea el elemento corriente.
pub(crate) fn create_for_script(cx: &Cx, rt: &mut Runtime, doc: NodeId, local: &str, is: Option<&str>) -> Res<Option<NodeId>> {
    if !cx.ce.on.get() || doc != cx.doc().root() {
        return Ok(None);
    }
    let def = cx.ce.st.borrow().lookup(local, is);
    let Some(idx) = def else { return Ok(None) };
    let autonomous = cx.ce.st.borrow().defs[idx].name == local;
    if !autonomous {
        let n = crate::domcore::create_element(cx, rt, Namespace::Html, local)?;
        cx.s.borrow_mut().pending_free.push(n);
        if let Some(is) = is {
            cx.ce.st.borrow_mut().is_value.insert(n, is.to_string());
        }
        cx.doc_mut().set_custom_state(n, CustomState::Undefined);
        upgrade(cx, rt, n, idx)?;
        return Ok(Some(n));
    }
    let dv = def_value(cx, rt, idx)?;
    let ctor = get(cx, rt, dv, "ctor")?;
    let construct = cx.misc(rt, "ceConstruct");
    let r = call(cx, rt, construct, Value::UNDEFINED, &[ctor]).and_then(|v| {
        let ok = cx.node_of(rt, v).filter(|&n| {
            let d = cx.doc();
            let e = d.element(n);
            e.is_some_and(|e| e.namespace == Namespace::Html && e.name == *local && e.attributes.is_empty())
                && d.get(n).is_some_and(|x| x.first_child().is_none() && x.parent().is_none())
        });
        match ok {
            Some(n) => Ok(n),
            None => Err(dom_err(cx, rt, "NotSupportedError", "The result of the custom element constructor is not a new, empty element.")),
        }
    });
    match r {
        Ok(n) => Ok(Some(n)),
        Err(e) if cx.is_term(e) => Err(e),
        Err(e) => {
            crate::events::report_exception(cx, rt, e)?;
            let n = crate::domcore::create_element(cx, rt, Namespace::Html, local)?;
            cx.s.borrow_mut().pending_free.push(n);
            cx.doc_mut().set_custom_state(n, CustomState::Failed);
            let w = cx.wrap(rt, n)?;
            let p = rt.class_prototype(cx.c().get("HTMLUnknownElement"));
            let sp = cx.misc(rt, "setProto");
            call(cx, rt, sp, Value::UNDEFINED, &[w, p])?;
            Ok(Some(n))
        }
    }
}

/// La definicion del elemento prohibe `attachShadow` (`disabledFeatures`).
pub(crate) fn shadow_disabled(cx: &Cx, el: NodeId) -> bool {
    if !cx.ce.on.get() {
        return false;
    }
    let local = match cx.doc().element(el) {
        Some(e) if e.namespace == Namespace::Html => e.name.to_string(),
        _ => return false,
    };
    let is = is_value(cx, el);
    let s = cx.ce.st.borrow();
    s.lookup(&local, is.as_deref()).is_some_and(|i| s.defs[i].disable_shadow)
}

/// Registra el valor `is` de un elemento creado sin definicion.
pub(crate) fn set_is_value(cx: &Cx, el: NodeId, is: &str) {
    cx.ce.st.borrow_mut().is_value.insert(el, is.to_string());
    cx.doc_mut().set_custom_state(el, CustomState::Undefined);
}

// ---- constructor de los elementos HTML ----

/// "HTML element constructor" de `HTMLElement` y sus subclases.
pub(crate) fn html_ctor(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(nt) = call.new_target else { return Err(cx.type_error(rt, "Illegal constructor")) };
    if nt == call.callee {
        return Err(cx.type_error(rt, "Illegal constructor"));
    }
    let n_defs = cx.ce.st.borrow().defs.len();
    let mut idx = None;
    for i in 0..n_defs {
        let dv = def_value(cx, rt, i)?;
        let c = get(cx, rt, dv, "ctor")?;
        if c == nt {
            idx = Some(i);
            break;
        }
    }
    let Some(idx) = idx else { return Err(cx.type_error(rt, "Illegal constructor")) };
    let (name, local) = {
        let s = cx.ce.st.borrow();
        (s.defs[idx].name.clone(), s.defs[idx].local.clone())
    };
    let expected = if name == local { cx.c().get("HTMLElement") } else { crate::classes::html_interface(cx, &local) };
    if rt.class_constructor(expected) != call.callee {
        return Err(cx.type_error(rt, "Illegal constructor"));
    }
    let mut proto = get(cx, rt, nt, "prototype")?;
    if !proto.is_object() {
        proto = rt.class_prototype(expected);
    }
    let sp = cx.misc(rt, "setProto");
    let top = cx.ce.st.borrow().defs[idx].stack.last().copied();
    match top {
        None => {
            let n = crate::domcore::create_element(cx, rt, Namespace::Html, &local)?;
            cx.s.borrow_mut().pending_free.push(n);
            {
                let mut s = cx.ce.st.borrow_mut();
                s.def_of.insert(n, idx);
                if name != local {
                    s.is_value.insert(n, name);
                }
            }
            cx.doc_mut().set_custom_state(n, CustomState::Custom);
            let w = cx.wrap(rt, n)?;
            call_fn(cx, rt, sp, &[w, proto])?;
            Ok(w)
        }
        Some(None) => Err(dom_err(cx, rt, "InvalidStateError", "This custom element was already constructed.")),
        Some(Some(el)) => {
            let w = cx.wrap(rt, el)?;
            call_fn(cx, rt, sp, &[w, proto])?;
            if let Some(last) = cx.ce.st.borrow_mut().defs[idx].stack.last_mut() {
                *last = None;
            }
            Ok(w)
        }
    }
}

fn call_fn(cx: &Cx, rt: &mut Runtime, f: Value, args: &[Value]) -> Res<Value> {
    call(cx, rt, f, Value::UNDEFINED, args)
}

// ---- CustomElementRegistry ----

fn registry_define(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    need(cx, rt, c, 2, "define")?;
    let name = arg_str(cx, rt, c, 0)?;
    let ctor = c.arg(1);
    let is_ctor = cx.misc(rt, "ceIsCtor");
    let ok = call_fn(cx, rt, is_ctor, &[ctor])?;
    if !rt.to_boolean(ok) {
        return Err(cx.type_error(rt, "Failed to execute 'define' on 'CustomElementRegistry': parameter 2 is not a constructor."));
    }
    if !is_valid_custom_element_name(&name) {
        return Err(dom_err(cx, rt, "SyntaxError", &format!("\"{}\" is not a valid custom element name", name.chars().take(100).collect::<String>())));
    }
    let n_defs = cx.ce.st.borrow().defs.len();
    if cx.ce.st.borrow().defs.iter().any(|d| d.name == name) {
        return Err(dom_err(cx, rt, "NotSupportedError", &format!("the name \"{name}\" has already been used with this registry")));
    }
    for i in 0..n_defs {
        let dv = def_value(cx, rt, i)?;
        let cv = get(cx, rt, dv, "ctor")?;
        if cv == ctor {
            return Err(dom_err(cx, rt, "NotSupportedError", "this constructor has already been used with this registry"));
        }
    }
    if n_defs >= MAX_DEFINITIONS {
        return Err(dom_err(cx, rt, "NotSupportedError", "Too many custom element definitions."));
    }
    let mut local = name.clone();
    let extends = dict_str(cx, rt, c.arg(2), "extends")?;
    if let Some(ext) = extends {
        if is_valid_custom_element_name(&ext) {
            return Err(dom_err(cx, rt, "NotSupportedError", "A custom element cannot extend another custom element."));
        }
        if crate::classes::html_interface(cx, &ext) == cx.c().get("HTMLUnknownElement") {
            return Err(dom_err(cx, rt, "NotSupportedError", &format!("\"{}\" is not a valid element to extend.", ext.chars().take(100).collect::<String>())));
        }
        local = ext;
    }
    if cx.ce.st.borrow().defining {
        return Err(dom_err(cx, rt, "NotSupportedError", "A custom element definition is already running."));
    }
    cx.ce.st.borrow_mut().defining = true;
    let r = read_definition(cx, rt, ctor);
    cx.ce.st.borrow_mut().defining = false;
    let (dv, def_flags) = r?;
    let (observed, has, _form_associated, disable_internals, disable_shadow) = def_flags;
    let reg = cx.misc(rt, "ceRegistry");
    cx.slot_set(rt, reg, &format!("d{n_defs}"), dv)?;
    let first = !cx.ce.on.get();
    {
        let mut s = cx.ce.st.borrow_mut();
        s.defs.push(Def { name: name.clone(), local: local.clone(), observed, has, disable_internals, disable_shadow, stack: Vec::new() });
        if first {
            s.watermark = cx.doc().slot_count();
        }
    }
    cx.ce.on.set(true);
    // Candidatos a mejora: el documento entero, arboles de sombra incluidos.
    let candidates: Vec<NodeId> = if local == name {
        upgrade_candidates(cx, &local)
    } else {
        let d = cx.doc();
        let root = d.root();
        d.shadow_including_inclusive_descendants(root).filter(|&n| d.element(n).is_some_and(|e| e.namespace == Namespace::Html && e.name == *local)).collect()
    };
    push_queue(cx);
    for el in candidates {
        if local != name && is_value(cx, el).as_deref() != Some(name.as_str()) {
            continue;
        }
        enqueue(cx, rt, el, Reaction::Upgrade(n_defs));
    }
    let wd = cx.slot_obj(rt, reg, "wd")?;
    let p = get(cx, rt, wd, &name)?;
    if p.is_object() {
        rt.delete_property(wd, &name).map_err(|e| cx.jerr(e))?;
        rt.fulfill_promise(p, ctor).map_err(|e| cx.jerr(e))?;
    }
    pop_queue(cx, rt)?;
    UNDEF
}

type DefFlags = (Vec<String>, [bool; 9], bool, bool, bool);

fn read_definition(cx: &Cx, rt: &mut Runtime, ctor: Value) -> Res<(Value, DefFlags)> {
    let proto = get(cx, rt, ctor, "prototype")?;
    if !proto.is_object() {
        return Err(cx.type_error(rt, "The prototype of a custom element constructor must be an object."));
    }
    let dv = cx.nobj(rt)?;
    define(cx, rt, dv, "ctor", ctor)?;
    let mut has = [false; 9];
    for (i, name) in CALLBACKS.iter().enumerate().take(5) {
        let v = get(cx, rt, proto, name)?;
        if v.is_undefined() {
            continue;
        }
        if !is_callable(rt, v) {
            return Err(cx.type_error(rt, &format!("The '{name}' property of the prototype is not a function.")));
        }
        has[i] = true;
        define(cx, rt, dv, name, v)?;
    }
    let mut observed = Vec::new();
    if has[ATTRIBUTE] {
        let v = get(cx, rt, ctor, "observedAttributes")?;
        if !v.is_undefined() {
            for x in list_from(cx, rt, v, MAX_OBSERVED)? {
                observed.push(to_str(cx, rt, x)?);
            }
        }
    }
    let (mut disable_internals, mut disable_shadow) = (false, false);
    let v = get(cx, rt, ctor, "disabledFeatures")?;
    if !v.is_undefined() {
        for x in list_from(cx, rt, v, MAX_OBSERVED)? {
            match to_str(cx, rt, x)?.as_str() {
                "internals" => disable_internals = true,
                "shadow" => disable_shadow = true,
                _ => {}
            }
        }
    }
    let fa = get(cx, rt, ctor, "formAssociated")?;
    let form_associated = rt.to_boolean(fa);
    if form_associated {
        for (i, name) in CALLBACKS.iter().enumerate().skip(5) {
            let v = get(cx, rt, proto, name)?;
            if v.is_undefined() {
                continue;
            }
            if !is_callable(rt, v) {
                return Err(cx.type_error(rt, &format!("The '{name}' property of the prototype is not a function.")));
            }
            has[i] = true;
            define(cx, rt, dv, name, v)?;
        }
    }
    Ok((dv, (observed, has, form_associated, disable_internals, disable_shadow)))
}

fn registry_get(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    need(cx, rt, c, 1, "get")?;
    let name = arg_str(cx, rt, c, 0)?;
    let idx = cx.ce.st.borrow().defs.iter().position(|d| d.name == name);
    match idx {
        Some(i) => {
            let dv = def_value(cx, rt, i)?;
            get(cx, rt, dv, "ctor")
        }
        None => UNDEF,
    }
}

fn registry_get_name(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    need(cx, rt, c, 1, "getName")?;
    let n = cx.ce.st.borrow().defs.len();
    for i in 0..n {
        let dv = def_value(cx, rt, i)?;
        let cv = get(cx, rt, dv, "ctor")?;
        if cv == c.arg(0) {
            let name = cx.ce.st.borrow().defs[i].name.clone();
            return sv(rt, &name);
        }
    }
    Ok(Value::NULL)
}

fn when_defined(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let name = match arg_str(cx, rt, c, 0) {
        Ok(n) => n,
        Err(e) => {
            let p = rt.create_promise();
            rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
            return Ok(p);
        }
    };
    if !is_valid_custom_element_name(&name) {
        let p = rt.create_promise();
        let e = dom_err(cx, rt, "SyntaxError", &format!("\"{}\" is not a valid custom element name", name.chars().take(100).collect::<String>()));
        rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    }
    let idx = cx.ce.st.borrow().defs.iter().position(|d| d.name == name);
    if let Some(i) = idx {
        let dv = def_value(cx, rt, i)?;
        let ctor = get(cx, rt, dv, "ctor")?;
        let p = rt.create_promise();
        rt.fulfill_promise(p, ctor).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    }
    let reg = cx.misc(rt, "ceRegistry");
    let wd = cx.slot_obj(rt, reg, "wd")?;
    let p = get(cx, rt, wd, &name)?;
    if p.is_object() {
        return Ok(p);
    }
    let p = rt.create_promise();
    define(cx, rt, wd, &name, p)?;
    Ok(p)
}

fn registry_upgrade(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let root = crate::node::arg_node(cx, rt, c, 0, "upgrade")?;
    if !cx.ce.on.get() {
        return UNDEF;
    }
    let els = tree_elements(cx, root);
    push_queue(cx);
    for el in els {
        try_upgrade(cx, rt, el);
    }
    pop_queue(cx, rt)?;
    UNDEF
}

// ---- ElementInternals ----

fn attach_internals(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let el = crate::element::this_element(cx, rt, c)?;
    let (local, is) = {
        let d = cx.doc();
        (d.element(el).map(|e| e.name.to_string()).unwrap_or_default(), cx.ce.st.borrow().is_value.get(&el).cloned())
    };
    if is.is_some() {
        return Err(dom_err(cx, rt, "NotSupportedError", "Unable to attach ElementInternals to a customized built-in element."));
    }
    let def = cx.ce.st.borrow().lookup(&local, None);
    let Some(idx) = def else {
        return Err(dom_err(cx, rt, "NotSupportedError", "Unable to attach ElementInternals to non-custom elements."));
    };
    if cx.ce.st.borrow().defs[idx].disable_internals {
        return Err(dom_err(cx, rt, "NotSupportedError", "ElementInternals is disabled by disabledFeatures."));
    }
    if cx.ce.st.borrow().internals.contains(&el) {
        return Err(dom_err(cx, rt, "NotSupportedError", "ElementInternals for the specified element was already attached."));
    }
    if !matches!(cx.doc().custom_state(el), CustomState::Precustomized | CustomState::Custom) {
        return Err(dom_err(cx, rt, "NotSupportedError", "The element is not a custom element."));
    }
    cx.ce.st.borrow_mut().internals.insert(el);
    let o = cx.new_obj(rt, cx.c().get("ElementInternals"), crate::obj::ObjData::Plain)?;
    cx.slot_set(rt, o, "el", c.this)?;
    Ok(o)
}

/// El elemento del `ElementInternals` que es `this`.
#[doc(hidden)] // interno de rsm-webapi
pub fn internals_el(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> Res<NodeId> {
    if cx.obj_data(rt, c.this).is_none() {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    let el = cx.slot_get(rt, c.this, "el")?;
    cx.node_of(rt, el).ok_or_else(|| cx.type_error(rt, "Illegal invocation"))
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "CustomElementRegistry")
        .method("define", 2, registry_define)
        .method("get", 1, registry_get)
        .method("getName", 1, registry_get_name)
        .method("whenDefined", 1, when_defined)
        .method("upgrade", 1, registry_upgrade)
        .obj(rt, reg);
    (crate::areas::areas().aria_internals)(Cls::new(cx, "ElementInternals"))
        .getter("shadowRoot", |cx, rt, c| {
            let el = internals_el(cx, rt, c)?;
            let r = cx.doc().shadow_root(el);
            cx.wrap_opt(rt, r)
        })
        .getter("states", |cx, rt, c| {
            internals_el(cx, rt, c)?;
            let v = cx.slot_get(rt, c.this, "states")?;
            if v.is_object() {
                return Ok(v);
            }
            let mk = cx.misc(rt, "ceStateSet");
            let s = call_fn(cx, rt, mk, &[])?;
            cx.slot_set(rt, c.this, "states", s)?;
            Ok(s)
        })
        .obj(rt, reg);
    Ok(())
}

const HELPERS: &str = r#"(function () {
'use strict';
const construct = Reflect.construct, apply = Reflect.apply, SetC = Set;
function probe() {}
class CustomStateSet extends SetC {}
const proto = CustomStateSet.prototype;
delete proto.constructor;
return {
  isCtor: f => { if (typeof f !== 'function') return false; try { construct(probe, [], f); return true; } catch (e) { return false; } },
  construct: C => construct(C, []),
  stateSet: () => new CustomStateSet(),
};
})()"#;

/// Crea `customElements` y los ayudantes internos.
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let h = rt.eval_internal(HELPERS, "rsm:custom").map_err(|e| cx.jerr(e))?;
    for (k, name) in [("isCtor", "ceIsCtor"), ("construct", "ceConstruct"), ("stateSet", "ceStateSet")] {
        let v = get(cx, rt, h, k)?;
        cx.set_misc(rt, name, v);
    }
    let reg = cx.new_obj(rt, cx.c().get("CustomElementRegistry"), crate::obj::ObjData::Plain)?;
    cx.set_misc(rt, "ceRegistry", reg);
    let c2 = cx.clone();
    let backup = rt.new_function("", 0, move |rt, _| {
        process_backup(&c2, rt)?;
        UNDEF
    });
    cx.set_misc(rt, "ceBackup", backup);
    let g = rt.global_object();
    define(cx, rt, g, "customElements", reg)?;
    let p = rt.class_prototype(cx.c().get("HTMLElement"));
    let c3 = cx.clone();
    let f = rt.new_function("attachInternals", 0, move |rt, call| attach_internals(&c3, rt, call));
    rt.define_property(p, "attachInternals", f, false).map_err(|e| cx.jerr(e))?;
    Ok(())
}
