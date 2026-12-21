//! `MutationObserver` y `MutationRecord`.
//!
//! Los registros de cada nodo viven en Rust; el observador queda vivo mientras
//! lo este algun nodo observado (se guarda en una ranura privada del nodo) o
//! mientras tenga registros pendientes (raiz temporal hasta la entrega).

use crate::bind::{Cls, Reg, array, dict_bool, dict_get, is_callable, list_from, need, to_str};
use crate::cx::{Cx, Res, UNDEF};
use crate::obj::ObjData;
use rsm_dom::{Atom, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::collections::HashMap;
use std::rc::Rc;

/// Registros pendientes maximos por observador antes de descartar los nuevos.
pub const MAX_PENDING_RECORDS: usize = 1 << 20;

#[derive(Clone, Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Options {
    pub child_list: bool,
    pub attributes: bool,
    pub character_data: bool,
    pub subtree: bool,
    pub attribute_old_value: bool,
    pub character_data_old_value: bool,
    pub attribute_filter: Option<Rc<[String]>>,
}

#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Registration {
    pub observer: u64,
    pub options: Options,
    /// Registro transitorio: nodo del que procede.
    pub source: Option<NodeId>,
}

#[doc(hidden)] // interno de rsm-webapi
pub struct ObserverData {
    pub nodes: Vec<NodeId>,
    pub pending: usize,
}

#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct MoState {
    pub regs: HashMap<NodeId, Vec<Registration>>,
    /// Observadores con registros pendientes, en orden.
    pub pending: Vec<(u64, rsm_js::Rooted)>,
    pub microtask_queued: bool,
}

fn observer_data(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::MutationObserver(_))).then_some(d)
}

enum Kind<'a> {
    ChildList { added: &'a [NodeId], removed: &'a [NodeId], prev: Option<NodeId>, next: Option<NodeId> },
    Attributes { name: &'a str, ns: Option<Atom>, old: Option<&'a str> },
    CharacterData { old: &'a str },
}

fn queue(cx: &Cx, rt: &mut Runtime, target: NodeId, kind: Kind<'_>) -> Res<()> {
    if cx.page.borrow().mo.regs.is_empty() {
        return Ok(());
    }
    // Observadores interesados y si quieren el valor anterior.
    let mut interested: Vec<(u64, bool)> = Vec::new();
    {
        let d = cx.doc();
        let page = cx.page.borrow();
        let chain = std::iter::once(target).chain(d.ancestors(target));
        for node in chain {
            let Some(regs) = page.mo.regs.get(&node) else { continue };
            for r in regs {
                let o = &r.options;
                if node != target && !o.subtree {
                    continue;
                }
                let (ok, old) = match &kind {
                    Kind::ChildList { .. } => (o.child_list, false),
                    Kind::Attributes { name, ns, .. } => {
                        let filtered = match &o.attribute_filter {
                            Some(f) => ns.is_some() || !f.iter().any(|x| x == name),
                            None => false,
                        };
                        (o.attributes && !filtered, o.attribute_old_value)
                    }
                    Kind::CharacterData { .. } => (o.character_data, o.character_data_old_value),
                };
                if !ok {
                    continue;
                }
                match interested.iter_mut().find(|x| x.0 == r.observer) {
                    Some(x) => x.1 |= old,
                    None => interested.push((r.observer, old)),
                }
            }
        }
    }
    if interested.is_empty() {
        return Ok(());
    }
    for (obs, want_old) in interested {
        let rec = make_record(cx, rt, target, &kind, want_old)?;
        enqueue_record(cx, rt, obs, rec)?;
    }
    Ok(())
}

fn make_record(cx: &Cx, rt: &mut Runtime, target: NodeId, kind: &Kind<'_>, want_old: bool) -> Res<Value> {
    let c = cx.c().get("MutationRecord");
    let rec = cx.new_obj(rt, c, ObjData::MutationRecord)?;
    let t = cx.wrap(rt, target)?;
    cx.slot_set(rt, rec, "target", t)?;
    let (ty, added, removed, prev, next) = match kind {
        Kind::ChildList { added, removed, prev, next } => ("childList", added.to_vec(), removed.to_vec(), *prev, *next),
        Kind::Attributes { name, ns, old } => {
            let n = rt.string(name)?;
            cx.slot_set(rt, rec, "attributeName", n)?;
            if let Some(ns) = ns {
                let n = rt.string(&ns.as_str())?;
                cx.slot_set(rt, rec, "attributeNamespace", n)?;
            }
            if want_old && let Some(o) = old {
                let v = rt.string(o)?;
                cx.slot_set(rt, rec, "oldValue", v)?;
            }
            ("attributes", Vec::new(), Vec::new(), None, None)
        }
        Kind::CharacterData { old } => {
            if want_old {
                let v = rt.string(old)?;
                cx.slot_set(rt, rec, "oldValue", v)?;
            }
            ("characterData", Vec::new(), Vec::new(), None, None)
        }
    };
    let tv = rt.string(ty)?;
    cx.slot_set(rt, rec, "type", tv)?;
    let a = crate::collections::static_list(cx, rt, &added)?;
    cx.slot_set(rt, rec, "addedNodes", a)?;
    let r = crate::collections::static_list(cx, rt, &removed)?;
    cx.slot_set(rt, rec, "removedNodes", r)?;
    // Los nodos quitados deben seguir vivos mientras viva el registro.
    for &n in &removed {
        let w = cx.wrap(rt, n)?;
        let keep = cx.slot_obj(rt, rec, "keep")?;
        crate::bind::define(cx, rt, keep, &format!("{}", n.index()), w)?;
    }
    let p = cx.wrap_opt(rt, prev)?;
    cx.slot_set(rt, rec, "previousSibling", p)?;
    let n = cx.wrap_opt(rt, next)?;
    cx.slot_set(rt, rec, "nextSibling", n)?;
    Ok(rec)
}

fn observer_value(cx: &Cx, rt: &mut Runtime, obs: u64) -> Res<Option<Value>> {
    // El observador esta vivo: lo alcanza el nodo observado. Se busca en su lista.
    let page = cx.page.borrow();
    if let Some((_, r)) = page.mo.pending.iter().find(|x| x.0 == obs) {
        return Ok(Some(r.get(rt)));
    }
    drop(page);
    let nodes = match cx.s.borrow().objs.get(obs) {
        Some(ObjData::MutationObserver(o)) => o.nodes.clone(),
        _ => return Ok(None),
    };
    for n in nodes {
        if let Some(w) = cx.existing_wrapper(rt, n) {
            let m = cx.slot_get(rt, w, "mo")?;
            if m.is_object() {
                let v = crate::bind::get(cx, rt, m, &obs.to_string())?;
                if v.is_object() {
                    return Ok(Some(v));
                }
            }
        }
    }
    Ok(None)
}

fn enqueue_record(cx: &Cx, rt: &mut Runtime, obs: u64, rec: Value) -> Res<()> {
    let Some(ov) = observer_value(cx, rt, obs)? else { return Ok(()) };
    {
        let mut s = cx.s.borrow_mut();
        if let Some(ObjData::MutationObserver(o)) = s.objs.get_mut(obs) {
            if o.pending >= MAX_PENDING_RECORDS {
                return Ok(());
            }
            o.pending += 1;
        }
    }
    let q = cx.slot_get(rt, ov, "q")?;
    let len = crate::bind::get(cx, rt, q, "length")?.as_number().unwrap_or(0.0) as u32;
    rt.define_property(q, &len.to_string(), rec, true).map_err(|e| cx.jerr(e))?;
    let need_root = !cx.page.borrow().mo.pending.iter().any(|x| x.0 == obs);
    if need_root {
        let r = rt.root(ov);
        cx.page.borrow_mut().mo.pending.push((obs, r));
    }
    if !cx.page.borrow().mo.microtask_queued {
        cx.page.borrow_mut().mo.microtask_queued = true;
        let f = cx.misc(rt, "moNotify");
        rt.enqueue_microtask(f);
    }
    Ok(())
}

pub(crate) fn queue_child_list(
    cx: &Cx,
    rt: &mut Runtime,
    target: NodeId,
    added: &[NodeId],
    removed: &[NodeId],
    prev: Option<NodeId>,
    next: Option<NodeId>,
) -> Res<()> {
    if added.is_empty() && removed.is_empty() {
        return Ok(());
    }
    queue(cx, rt, target, Kind::ChildList { added, removed, prev, next })
}
/// Hay algun observador registrado (si no, el parser no necesita anotar sus inserciones).
#[doc(hidden)] // interno de rsm-webapi
pub fn any_observer(cx: &Cx) -> bool {
    !cx.page.borrow().mo.regs.is_empty()
}

/// Nodos que inserto el parser: un registro `childList` por nodo, con los hermanos que tenia al
/// insertarse. Se entregan en el siguiente punto de control de microtareas.
#[doc(hidden)] // interno de rsm-webapi
pub fn parser_inserted(cx: &Cx, rt: &mut Runtime, list: &[(NodeId, NodeId, Option<NodeId>, Option<NodeId>)]) -> Res<()> {
    for &(parent, node, prev, next) in list {
        queue_child_list(cx, rt, parent, &[node], &[], prev, next)?;
    }
    Ok(())
}
pub(crate) fn queue_attribute(cx: &Cx, rt: &mut Runtime, target: NodeId, name: &str, ns: Option<Atom>, old: Option<&str>) -> Res<()> {
    queue(cx, rt, target, Kind::Attributes { name, ns, old })
}
pub(crate) fn queue_char_data(cx: &Cx, rt: &mut Runtime, target: NodeId, old: &str) -> Res<()> {
    queue(cx, rt, target, Kind::CharacterData { old })
}

/// Registros transitorios al quitar `node` de `parent`.
pub(crate) fn add_transient(cx: &Cx, rt: &mut Runtime, parent: NodeId, node: NodeId) -> Res<()> {
    let _ = rt;
    if cx.page.borrow().mo.regs.is_empty() {
        return Ok(());
    }
    let mut add = Vec::new();
    {
        let d = cx.doc();
        let page = cx.page.borrow();
        for a in std::iter::once(parent).chain(d.ancestors(parent)) {
            if let Some(regs) = page.mo.regs.get(&a) {
                for r in regs {
                    if r.options.subtree {
                        add.push(Registration { observer: r.observer, options: r.options.clone(), source: Some(a) });
                    }
                }
            }
        }
    }
    if !add.is_empty() {
        let mut page = cx.page.borrow_mut();
        let list = page.mo.regs.entry(node).or_default();
        list.extend(add.iter().cloned());
        drop(page);
        let mut s = cx.s.borrow_mut();
        for r in add {
            if let Some(ObjData::MutationObserver(o)) = s.objs.get_mut(r.observer)
                && !o.nodes.contains(&node)
            {
                o.nodes.push(node);
            }
        }
    }
    Ok(())
}

/// Microtarea "notify mutation observers".
pub(crate) fn notify(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    cx.page.borrow_mut().mo.microtask_queued = false;
    let pending = std::mem::take(&mut cx.page.borrow_mut().mo.pending);
    // Se retiran los registros transitorios de todos los observadores.
    {
        let mut page = cx.page.borrow_mut();
        for regs in page.mo.regs.values_mut() {
            regs.retain(|r| r.source.is_none());
        }
        page.mo.regs.retain(|_, v| !v.is_empty());
    }
    for (obs, root) in pending {
        let ov = root.get(rt);
        let q = cx.slot_get(rt, ov, "q")?;
        let empty = array(rt, &[])?;
        cx.slot_set(rt, ov, "q", empty)?;
        if let Some(ObjData::MutationObserver(o)) = cx.s.borrow_mut().objs.get_mut(obs) {
            o.pending = 0;
        }
        let len = crate::bind::get(cx, rt, q, "length")?.as_number().unwrap_or(0.0);
        if len > 0.0 {
            let cb = cx.slot_get(rt, ov, "cb")?;
            cx.invoke(rt, cb, ov, &[q, ov])?;
        }
        drop(root);
    }
    Ok(())
}

fn this_obs(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match observer_data(cx, rt, call.this) {
        Some(d) => Ok(d),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn observe(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let obs = this_obs(cx, rt, call)?;
    need(cx, rt, call, 1, "observe")?;
    let Some(target) = cx.node_of(rt, call.arg(0)) else {
        return Err(cx.type_error(rt, "Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'."));
    };
    let opts = call.arg(1);
    let mut o = Options { child_list: dict_bool(cx, rt, opts, "childList", false)?, subtree: dict_bool(cx, rt, opts, "subtree", false)?, ..Options::default() };
    let attrs = dict_get(cx, rt, opts, "attributes")?;
    let cdata = dict_get(cx, rt, opts, "characterData")?;
    let aov = dict_get(cx, rt, opts, "attributeOldValue")?;
    let cov = dict_get(cx, rt, opts, "characterDataOldValue")?;
    let filter = dict_get(cx, rt, opts, "attributeFilter")?;
    o.attribute_old_value = rt.to_boolean(aov);
    o.character_data_old_value = rt.to_boolean(cov);
    if !filter.is_undefined() {
        let items = list_from(cx, rt, filter, 1 << 16)?;
        let mut names = Vec::new();
        for v in items {
            names.push(to_str(cx, rt, v)?);
        }
        o.attribute_filter = Some(names.into());
    }
    o.attributes = if attrs.is_undefined() { o.attribute_old_value || o.attribute_filter.is_some() } else { rt.to_boolean(attrs) };
    o.character_data = if cdata.is_undefined() { o.character_data_old_value } else { rt.to_boolean(cdata) };
    if !o.child_list && !o.attributes && !o.character_data {
        return Err(cx.type_error(rt, "The options object must set at least one of 'attributes', 'characterData', or 'childList' to true."));
    }
    if o.attribute_old_value && !o.attributes {
        return Err(cx.type_error(rt, "The options object may only set 'attributeOldValue' to true when 'attributes' is true or not present."));
    }
    if o.attribute_filter.is_some() && !o.attributes {
        return Err(cx.type_error(rt, "The options object may only set 'attributeFilter' when 'attributes' is true or not present."));
    }
    if o.character_data_old_value && !o.character_data {
        return Err(cx.type_error(rt, "The options object may only set 'characterDataOldValue' to true when 'characterData' is true or not present."));
    }
    // El nodo mantiene vivo al observador.
    let w = cx.wrap(rt, target)?;
    let m = cx.slot_obj(rt, w, "mo")?;
    crate::bind::define(cx, rt, m, &obs.to_string(), call.this)?;
    {
        let mut page = cx.page.borrow_mut();
        let list = page.mo.regs.entry(target).or_default();
        if let Some(r) = list.iter_mut().find(|r| r.observer == obs && r.source.is_none()) {
            r.options = o;
            // Los transitorios de este observador cuyo origen es el nodo desaparecen.
            for regs in page.mo.regs.values_mut() {
                regs.retain(|r| !(r.observer == obs && r.source == Some(target)));
            }
        } else {
            list.push(Registration { observer: obs, options: o, source: None });
        }
    }
    if let Some(ObjData::MutationObserver(od)) = cx.s.borrow_mut().objs.get_mut(obs)
        && !od.nodes.contains(&target)
    {
        od.nodes.push(target);
    }
    UNDEF
}

fn disconnect(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let obs = this_obs(cx, rt, call)?;
    let nodes = match cx.s.borrow_mut().objs.get_mut(obs) {
        Some(ObjData::MutationObserver(o)) => {
            o.pending = 0;
            std::mem::take(&mut o.nodes)
        }
        _ => Vec::new(),
    };
    {
        let mut page = cx.page.borrow_mut();
        for n in &nodes {
            if let Some(list) = page.mo.regs.get_mut(n) {
                list.retain(|r| r.observer != obs);
                if list.is_empty() {
                    page.mo.regs.remove(n);
                }
            }
        }
        page.mo.pending.retain(|x| x.0 != obs);
    }
    for n in nodes {
        if let Some(w) = cx.existing_wrapper(rt, n) {
            let m = cx.slot_get(rt, w, "mo")?;
            if m.is_object() {
                rt.delete_property(m, &obs.to_string()).map_err(|e| cx.jerr(e))?;
            }
        }
    }
    let empty = array(rt, &[])?;
    cx.slot_set(rt, call.this, "q", empty)?;
    UNDEF
}

fn take_records(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let obs = this_obs(cx, rt, call)?;
    let q = cx.slot_get(rt, call.this, "q")?;
    let empty = array(rt, &[])?;
    cx.slot_set(rt, call.this, "q", empty)?;
    if let Some(ObjData::MutationObserver(o)) = cx.s.borrow_mut().objs.get_mut(obs) {
        o.pending = 0;
    }
    cx.page.borrow_mut().mo.pending.retain(|x| x.0 != obs);
    Ok(q)
}

fn rec_slot(name: &'static str, default_null: bool) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let v = cx.slot_get(rt, call.this, name)?;
        Ok(if v.is_undefined() && default_null { Value::NULL } else { v })
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "MutationObserver")
        .ctor(|cx, rt, call| {
            if call.new_target.is_none() {
                return Err(cx.type_error(rt, "Failed to construct 'MutationObserver': Please use the 'new' operator."));
            }
            if !is_callable(rt, call.arg(0)) {
                return Err(cx.type_error(rt, "Failed to construct 'MutationObserver': parameter 1 is not of type 'MutationCallback'."));
            }
            let c = cx.c().get("MutationObserver");
            let v = cx.new_obj_for(rt, call, c, ObjData::MutationObserver(Box::new(ObserverData { nodes: Vec::new(), pending: 0 })))?;
            cx.slot_set(rt, v, "cb", call.arg(0))?;
            let q = array(rt, &[])?;
            cx.slot_set(rt, v, "q", q)?;
            Ok(v)
        })
        .method("observe", 1, observe)
        .method("disconnect", 0, disconnect)
        .method("takeRecords", 0, take_records)
        .obj(rt, reg);
    Cls::new(cx, "MutationRecord")
        .getter("type", rec_slot("type", false))
        .getter("target", rec_slot("target", true))
        .getter("addedNodes", rec_slot("addedNodes", true))
        .getter("removedNodes", rec_slot("removedNodes", true))
        .getter("previousSibling", rec_slot("previousSibling", true))
        .getter("nextSibling", rec_slot("nextSibling", true))
        .getter("attributeName", rec_slot("attributeName", true))
        .getter("attributeNamespace", rec_slot("attributeNamespace", true))
        .getter("oldValue", rec_slot("oldValue", true))
        .obj(rt, reg);
    Ok(())
}

/// Crea la funcion interna de la microtarea.
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) {
    let c = cx.clone();
    let f = rt.new_function("", 0, move |rt, _| {
        notify(&c, rt)?;
        UNDEF
    });
    cx.set_misc(rt, "moNotify", f);
}
