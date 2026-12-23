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

/// Datos de un `MutationRecord`. Los envoltorios de los nodos se crean al leerlos;
/// hasta que muere el registro, sus nodos quedan sujetos (`State::pins`).
#[doc(hidden)] // interno de rsm-webapi
pub struct RecData {
    ty: &'static str,
    target: NodeId,
    added: Vec<NodeId>,
    removed: Vec<NodeId>,
    prev: Option<NodeId>,
    next: Option<NodeId>,
    attr: Option<(Text, Option<Text>)>,
    old: Option<Text>,
}

/// Texto de un registro. Los cortos van aqui; los largos, como cadena de JS en una ranura del
/// registro, para que el monton de JS los cuente (un registro sujeta el valor antiguo de un
/// atributo, que puede ser enorme, mientras el script lo guarde).
enum Text {
    Here(String),
    /// En la ranura de su mismo nombre (`oldValue`, `attributeName`, `attributeNamespace`).
    Slot,
}

/// Mas largo que esto, el texto va al monton de JS (lo que queda fuera no llega a duplicar el
/// tamano del propio registro).
const TEXT_HERE: usize = 64;

/// Lo que un registro ocupa fuera del monton de JS ademas de sus textos cortos y sus listas de
/// nodos: la entrada del almacen, `RecData` y su caja, las cuentas de `pins` de sus nodos.
/// Medido: entre 315 y 530 bytes por registro, con textos y nodos incluidos.
const RECORD_BYTES: usize = 256;

impl Text {
    fn bytes(&self) -> usize {
        match self {
            Text::Here(t) => t.capacity(),
            Text::Slot => 0,
        }
    }
}

impl RecData {
    /// Nodos que el registro mantiene vivos.
    pub(crate) fn nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        let ends = [Some(self.target), self.prev, self.next];
        ends.into_iter().flatten().chain(self.added.iter().copied()).chain(self.removed.iter().copied())
    }
}

fn make_record(cx: &Cx, rt: &mut Runtime, target: NodeId, kind: &Kind<'_>, want_old: bool) -> Res<Value> {
    let mut big: Vec<(&'static str, String)> = Vec::new();
    let mut r = RecData { ty: "childList", target, added: Vec::new(), removed: Vec::new(), prev: None, next: None, attr: None, old: None };
    match kind {
        Kind::ChildList { added, removed, prev, next } => {
            (r.added, r.removed, r.prev, r.next) = (added.to_vec(), removed.to_vec(), *prev, *next);
        }
        Kind::Attributes { name, ns, old } => {
            r.ty = "attributes";
            let ns = ns.as_ref().map(|n| n.as_str().to_string());
            r.attr = Some((text(&mut big, "attributeName", name.to_string()), ns.map(|n| text(&mut big, "attributeNamespace", n))));
            r.old = old.filter(|_| want_old).map(|o| text(&mut big, "oldValue", o.to_string()));
        }
        Kind::CharacterData { old } => {
            r.ty = "characterData";
            r.old = want_old.then(|| text(&mut big, "oldValue", old.to_string()));
        }
    }
    {
        let mut s = cx.s.borrow_mut();
        for n in r.nodes() {
            *s.pins.entry(n).or_insert(0) += 1;
        }
    }
    // Lo que el registro sujeta fuera del monton cuenta en el: una pagina que guarda millones de
    // registros llega al limite de su monton en vez de crecer sin tope.
    let texts = r.attr.as_ref().map_or(0, |(n, ns)| n.bytes() + ns.as_ref().map_or(0, Text::bytes)) + r.old.as_ref().map_or(0, Text::bytes);
    let extra = RECORD_BYTES + texts + (r.added.capacity() + r.removed.capacity()) * size_of::<NodeId>();
    // Sin almacen privado: solo lo necesitan las listas, y se crea al leerlas.
    let c = cx.c().get("MutationRecord");
    let data = cx.s.borrow_mut().objs.insert(ObjData::MutationRecord(Box::new(r)));
    let v = rt.new_host_object(c, data);
    // Los datos nativos viven lo que el objeto: se sueltan en su finalizador, asi que no hace
    // falta devolver la cuenta antes.
    rt.set_host_extra_bytes(v, u32::try_from(extra).unwrap_or(u32::MAX));
    for (key, t) in big {
        let js = rt.string(&t).map_err(|e| cx.jerr(e))?;
        cx.slot_set(rt, v, key, js)?;
    }
    Ok(v)
}

/// `t` en el registro si es corto; si no, apartado en `big` para su ranura `key`.
fn text(big: &mut Vec<(&'static str, String)>, key: &'static str, t: String) -> Text {
    if t.len() <= TEXT_HERE {
        return Text::Here(t);
    }
    big.push((key, t));
    Text::Slot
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
    // `pending` es la longitud de la cola "q" (interna: el script no la ve hasta que se le entrega).
    let len = match cx.s.borrow_mut().objs.get_mut(obs) {
        Some(ObjData::MutationObserver(o)) if o.pending < MAX_PENDING_RECORDS => {
            o.pending += 1;
            o.pending - 1
        }
        _ => return Ok(()),
    };
    let q = cx.slot_get(rt, ov, "q")?;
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
pub fn parser_inserted(cx: &Cx, rt: &mut Runtime, list: Vec<rsm_html::Insertion>) -> Res<()> {
    // Los nodos que quito el parser se liberan cuando ya nada los sujete (ni un registro).
    cx.s.borrow_mut().pending_free.extend(list.iter().flat_map(|i| i.removed.iter().copied()));
    for i in list {
        match i.node {
            Some(n) => queue_child_list(cx, rt, i.parent, &[n], &[], i.prev, i.next)?,
            None => queue_child_list(cx, rt, i.parent, &i.added, &i.removed, i.prev, i.next)?,
        }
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

/// Lee un campo del registro: `f` da un valor ya hecho o la lista de nodos.
fn rec_get(cx: &Cx, rt: &mut Runtime, this: Value, f: impl Fn(&RecData) -> Field) -> HostResult {
    let d = cx.obj_data(rt, this).unwrap_or(0);
    let field = match cx.s.borrow().objs.get(d) {
        Some(ObjData::MutationRecord(r)) => f(r),
        _ => return Err(cx.type_error(rt, "Illegal invocation")),
    };
    Ok(match field {
        Field::Str(Some(v)) => rt.string(&v)?,
        Field::Str(None) => Value::NULL,
        Field::Slot(key) => cx.slot_get(rt, this, key)?,
        Field::Node(n) => cx.wrap_opt(rt, n)?,
        Field::List(key, nodes) => {
            let v = cx.slot_get(rt, this, key)?;
            if v.is_object() {
                return Ok(v);
            }
            let l = crate::collections::static_list(cx, rt, &nodes)?;
            cx.slot_set(rt, this, key, l)?;
            l
        }
    })
}

enum Field {
    Str(Option<String>),
    Node(Option<NodeId>),
    List(&'static str, Vec<NodeId>),
    /// Texto largo, en su ranura.
    Slot(&'static str),
}

impl Field {
    fn text(t: Option<&Text>, key: &'static str) -> Field {
        match t {
            Some(Text::Here(s)) => Field::Str(Some(s.clone())),
            Some(Text::Slot) => Field::Slot(key),
            None => Field::Str(None),
        }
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
        .getter("type", |cx, rt, c| rec_get(cx, rt, c.this, |r| Field::Str(Some(r.ty.into()))))
        .getter("target", |cx, rt, c| rec_get(cx, rt, c.this, |r| Field::Node(Some(r.target))))
        .getter("addedNodes", |cx, rt, c| rec_get(cx, rt, c.this, |r| Field::List("addedNodes", r.added.clone())))
        .getter("removedNodes", |cx, rt, c| rec_get(cx, rt, c.this, |r| Field::List("removedNodes", r.removed.clone())))
        .getter("previousSibling", |cx, rt, c| rec_get(cx, rt, c.this, |r| Field::Node(r.prev)))
        .getter("nextSibling", |cx, rt, c| rec_get(cx, rt, c.this, |r| Field::Node(r.next)))
        .getter("attributeName", |cx, rt, c| rec_get(cx, rt, c.this, |r| Field::text(r.attr.as_ref().map(|a| &a.0), "attributeName")))
        .getter("attributeNamespace", |cx, rt, c| rec_get(cx, rt, c.this, |r| Field::text(r.attr.as_ref().and_then(|a| a.1.as_ref()), "attributeNamespace")))
        .getter("oldValue", |cx, rt, c| rec_get(cx, rt, c.this, |r| Field::text(r.old.as_ref(), "oldValue")))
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
