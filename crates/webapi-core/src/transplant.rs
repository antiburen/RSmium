//! Nodos que pasan de una ventana a otra del mismo runtime: el documento en blanco de un marco y
//! quien lo contiene (ver `blank.rs`), que comparten origen. Las dos ventanas deben seguir
//! abiertas.
//!
//! Cada ventana tiene su propio arbol, asi que el nodo se copia en el arbol de destino y su
//! envoltorio JS pasa a ser el de la copia: el mismo objeto, con su prototipo de origen y sus
//! propiedades, como en los navegadores. En la ventana de origen el nodo sale de su padre (con su
//! registro de mutacion) y se libera.
//!
//! Va en dos pasos para que nada cambie si la operacion no es valida: [`prepare`] comprueba y
//! hace la copia (aun sin uso) y, tras las comprobaciones de la insercion, [`commit`] saca el
//! nodo de su ventana y le pasa los envoltorios. Entre los dos no corre JS.
//!
//! El `style`, `classList`, `dataset`, `attributes`, `children` y `childNodes` de un elemento van
//! con el, como el mismo objeto.
//!
//! Sus oyentes de eventos tambien van con el (un `signal` de los que tuvieran ya no los quita).
//!
//! No soportado (se lanza `NotSupportedError`): raices de sombra, elementos personalizados,
//! controles de formulario, scripts (de cualquier espacio de nombres salvo MathML), plantillas y
//! su contenido, elementos con estado propio (lienzos, marcos que estan en un documento, y video
//! o audio que ya hayan cargado o cambiado algo) y subarboles que tengan objetos vivos que los
//! citen en su ventana (rangos, iteradores, observadores, otras colecciones, un estilo
//! computado...). Ver docs/estado/marcos.md.

use crate::bind::{define, get};
use crate::cx::{Cx, Listener, Res, slot};
use crate::exc::dom_err;
use crate::obj::{NodeListData, ObjData};
use rsm_dom::{Namespace, NodeId};
use rsm_js::{RealmId, Runtime, Value};
use std::collections::HashSet;
use std::rc::Rc;

/// Elementos HTML cuyo estado vive fuera del arbol y no se traslada.
const KEEPS_STATE: &[&str] = &["template", "slot", "frame", "object", "embed", "canvas", "input", "textarea", "select", "option", "button", "form", "dialog"];

/// Traslado comprobado y copiado, pendiente de [`commit`].
pub(crate) struct Plan {
    owner: Rc<Cx>,
    realm: RealmId,
    src: NodeId,
    /// (nodo de origen, copia), la raiz primero.
    pairs: Vec<(NodeId, NodeId)>,
}

impl Plan {
    /// Raiz de la copia, aun separada y sin envoltorio.
    pub(crate) fn root(&self) -> NodeId {
        self.pairs[0].1
    }
}

fn unsupported(cx: &Cx, rt: &mut Runtime) -> Value {
    dom_err(cx, rt, "NotSupportedError", "This node cannot be moved to the document of another frame yet.")
}

/// Si `v` es un nodo de otra ventana abierta del mismo runtime y origen, comprueba que se pueda
/// traer y lo copia en esta. `None` si no es un nodo de otra ventana.
pub(crate) fn prepare(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<Plan>> {
    let Some((owner, realm)) = crate::blank::owner_of(cx, rt, v) else { return Ok(None) };
    let Some(n) = owner.node_of(rt, v) else { return Ok(None) };
    if !owner.page.borrow().origin().same_origin(&cx.page.borrow().origin()) {
        return Ok(None);
    }
    let nodes: Vec<NodeId> = {
        let d = owner.doc();
        if d.get(n).is_none() {
            return Ok(None);
        }
        if crate::domcore::is_document(&d, n) {
            drop(d);
            return Err(dom_err(cx, rt, "HierarchyRequestError", "A document cannot be inserted into another document."));
        }
        std::iter::once(n).chain(d.descendants(n)).collect()
    };
    if !movable(&owner, rt, n, &nodes) {
        return Err(unsupported(cx, rt));
    }
    crate::domcore::check_capacity(cx, rt, nodes.len())?;
    let pairs: Vec<(NodeId, NodeId)> = {
        let src = owner.doc();
        let mut dst = cx.doc_mut();
        let Some(data) = src.get(n).map(|x| x.data.clone()) else { return Ok(None) };
        let root = dst.create(data);
        let mut pairs = vec![(n, root)];
        let mut stack = vec![(n, root)];
        while let Some((from, to)) = stack.pop() {
            for k in src.children(from) {
                let Some(data) = src.get(k).map(|x| x.data.clone()) else { continue };
                let c = dst.create(data);
                let _ = dst.append(to, c);
                pairs.push((k, c));
                stack.push((k, c));
            }
        }
        pairs
    };
    // Si no se llega a usar, la copia se libera con el resto de arboles sueltos.
    cx.s.borrow_mut().pending_free.push(pairs[0].1);
    // Espacios de nombres que no son los del nombre.
    {
        let from = owner.s.borrow();
        let mut to = cx.s.borrow_mut();
        for (a, b) in &pairs {
            if let Some(x) = from.node_extra.get(a) {
                let x2 = crate::obj::NodeExtra { other_ns: x.other_ns.clone(), prefix: x.prefix.clone(), ..Default::default() };
                to.node_extra.insert(*b, x2);
            }
        }
    }
    Ok(Some(Plan { owner, realm, src: n, pairs }))
}

/// Saca el nodo de su ventana y pasa sus envoltorios a la copia. Devuelve la copia.
pub(crate) fn commit(cx: &Cx, rt: &mut Runtime, plan: Plan) -> Res<NodeId> {
    let Plan { owner, realm, src, pairs } = plan;
    // Sin JS desde `prepare`, pero se vuelve a mirar lo barato: las dos ventanas abiertas y el
    // arbol de origen igual.
    let same = {
        let d = owner.doc();
        let now: HashSet<NodeId> = std::iter::once(src).chain(d.descendants(src)).collect();
        now.len() == pairs.len() && pairs.iter().all(|p| now.contains(&p.0))
    };
    let open = cx.realm.get().is_some_and(|r| rt.realm_is_alive(r)) && rt.realm_is_alive(realm);
    if !same || !open {
        return Err(unsupported(cx, rt));
    }
    // Sale de su ventana, con sus registros de mutacion alli.
    if owner.doc().get(src).and_then(|x| x.parent()).is_some() {
        crate::blank::in_realm(rt, realm, |rt| crate::domcore::remove(&owner, rt, src, false))?;
    }
    let wrappers: Vec<(NodeId, NodeId, Value)> = pairs.iter().filter_map(|&(from, to)| owner.existing_wrapper(rt, from).map(|w| (from, to, w))).collect();
    let mut heard = Vec::new();
    for &(_, _, w) in &wrappers {
        heard.extend(unlisten(&owner, rt, w)?);
    }
    let mut mates = Vec::new();
    for &(_, to, w) in &wrappers {
        for m in companions(&owner, rt, w)? {
            mates.push(detach(&owner, rt, m, to, w)?);
        }
    }
    for &(from, _, w) in &wrappers {
        owner.forget_wrapper(rt, from, w)?;
    }
    for &(_, to, w) in &wrappers {
        if !cx.rehome_wrapper(rt, to, w)? {
            return Err(unsupported(cx, rt));
        }
    }
    for m in mates {
        attach(cx, rt, m)?;
    }
    for h in heard {
        listen(cx, rt, h)?;
    }
    owner.s.borrow_mut().pending_free.push(src);
    Ok(pairs[0].1)
}

/// Oyentes de un nodo que se traslada, con sus funciones (que guarda su envoltorio).
struct Heard {
    wrapper: Value,
    list: Vec<(Listener, Value)>,
    /// Los valores de los manejadores `on*`.
    handlers: Value,
}

fn unlisten(owner: &Cx, rt: &mut Runtime, wrapper: Value) -> Res<Option<Heard>> {
    let Some((_, data)) = rt.host_data(wrapper) else { return Ok(None) };
    let list = owner.s.borrow_mut().listeners.remove(&data).unwrap_or_default();
    if list.is_empty() {
        return Ok(None);
    }
    let store = owner.slot_get(rt, wrapper, slot::LISTENERS)?;
    let mut out = Vec::with_capacity(list.len());
    for l in list {
        let f = if l.handler { Value::UNDEFINED } else { get(owner, rt, store, &l.id.to_string())? };
        out.push((l, f));
    }
    let handlers = owner.slot_get(rt, wrapper, slot::HANDLERS)?;
    Ok(Some(Heard { wrapper, list: out, handlers }))
}

/// Los registra en esta ventana, con identificadores suyos.
fn listen(cx: &Cx, rt: &mut Runtime, heard: Heard) -> Res<()> {
    let Some((_, data)) = rt.host_data(heard.wrapper) else { return Ok(()) };
    if heard.handlers.is_object() {
        cx.slot_set(rt, heard.wrapper, slot::HANDLERS, heard.handlers)?;
    }
    let store = cx.slot_obj(rt, heard.wrapper, slot::LISTENERS)?;
    for (mut l, f) in heard.list {
        // El id de un manejador solo lo distingue: no guarda funcion por el.
        if !l.handler {
            l.id = {
                let mut s = cx.s.borrow_mut();
                s.listener_serial += 1;
                s.listener_serial
            };
            define(cx, rt, store, &l.id.to_string(), f)?;
        }
        cx.s.borrow_mut().listeners.entry(data).or_default().push(l);
    }
    Ok(())
}

/// El mismo objeto sobre `n` y su interfaz, si es de los que van con su elemento.
fn moved(o: &ObjData, n: NodeId) -> Option<(ObjData, &'static str)> {
    match o {
        ObjData::TokenList { attr, .. } => Some((ObjData::TokenList { el: n, attr }, "DOMTokenList")),
        ObjData::Dataset(_) => Some((ObjData::Dataset(n), "DOMStringMap")),
        ObjData::Attributes(_) => Some((ObjData::Attributes(n), "NamedNodeMap")),
        ObjData::Collection(c) => c.moved(n),
        o @ ObjData::Area(_) => (crate::areas::areas().moved_to)(o, n),
        _ => None,
    }
}

/// Objeto guardado en una ranura del envoltorio de un nodo, que va con el.
struct Companion {
    key: String,
    value: Value,
    data: u64,
}

fn companions(owner: &Cx, rt: &mut Runtime, wrapper: Value) -> Res<Vec<Companion>> {
    let store = owner.slots(rt, wrapper)?;
    let mut out = Vec::new();
    if !store.is_object() {
        return Ok(out);
    }
    let any = owner.doc().root();
    for key in rt.own_property_names(store).map_err(|e| owner.jerr(e))? {
        let value = rt.get_property(store, &key).map_err(|e| owner.jerr(e))?;
        let Some(data) = value.is_object().then(|| owner.obj_data(rt, value)).flatten() else { continue };
        if owner.s.borrow().objs.get(data).is_some_and(|o| moved(o, any).is_some()) {
            out.push(Companion { key, value, data });
        }
    }
    Ok(out)
}

/// Un [`Companion`] ya fuera de su ventana.
struct Detached {
    mate: Companion,
    state: (ObjData, &'static str),
    wrapper: Value,
    slots: Vec<(String, Value)>,
}

/// Saca el objeto de la ventana de origen, con lo que llevaba en sus ranuras.
fn detach(owner: &Cx, rt: &mut Runtime, mate: Companion, to: NodeId, wrapper: Value) -> Res<Option<Detached>> {
    let Some(state) = owner.s.borrow().objs.get(mate.data).and_then(|o| moved(o, to)) else { return Ok(None) };
    let store = owner.slots(rt, mate.value)?;
    let mut slots = Vec::new();
    if store.is_object() {
        for key in rt.own_property_names(store).map_err(|e| owner.jerr(e))? {
            slots.push((key.clone(), rt.get_property(store, &key).map_err(|e| owner.jerr(e))?));
            rt.delete_property(store, &key).map_err(|e| owner.jerr(e))?;
        }
        rt.drop_private_holding(mate.value, store);
    }
    owner.s.borrow_mut().objs.remove(mate.data);
    Ok(Some(Detached { mate, state, wrapper, slots }))
}

/// Lo hace de esta ventana y lo deja en la ranura de su elemento.
fn attach(cx: &Cx, rt: &mut Runtime, d: Option<Detached>) -> Res<()> {
    let (Some(d), Some(realm)) = (d, cx.realm.get()) else { return Ok(()) };
    let class = cx.c().get(d.state.1);
    let data = cx.s.borrow_mut().objs.insert(d.state.0);
    if !rt.rehome_host_object(d.mate.value, class, data, realm) {
        cx.s.borrow_mut().objs.remove(data);
        return Err(unsupported(cx, rt));
    }
    cx.stamp(rt, d.mate.value)?;
    for (key, value) in d.slots {
        cx.slot_set(rt, d.mate.value, &key, value)?;
    }
    cx.slot_set(rt, d.wrapper, &d.mate.key, d.mate.value)
}

/// Nada del subarbol tiene estado que no se sepa trasladar.
fn movable(owner: &Cx, rt: &mut Runtime, root: NodeId, nodes: &[NodeId]) -> bool {
    let set: HashSet<NodeId> = nodes.iter().copied().collect();
    // Los objetos que van con su elemento no lo retienen en esta ventana.
    let mut goes = HashSet::new();
    for &x in nodes {
        if let Some(w) = owner.existing_wrapper(rt, x) {
            let Ok(mates) = companions(owner, rt, w) else { return false };
            goes.extend(mates.iter().map(|m| m.data));
        }
    }
    {
        let d = owner.doc();
        let s = owner.s.borrow();
        // El contenido de una plantilla es suyo.
        if s.template_of.contains_key(&root) {
            return false;
        }
        for &x in nodes {
            if d.shadow_root(x).is_some() || d.is_shadow_root(x) {
                return false;
            }
            if let Some(e) = d.element(x) {
                let name = e.name.as_str();
                // Los scripts, de cualquier espacio de nombres salvo MathML (como al insertarlos).
                let script = e.namespace != Namespace::MathMl && *name == *"script";
                let custom = e.attr("is").is_some() || name.contains('-');
                if script || custom || KEEPS_STATE.iter().any(|t| e.is_html(t)) {
                    return false;
                }
            }
        }
        if owner.page.borrow().mo.regs.keys().any(|k| set.contains(k)) {
            return false;
        }
        // Objetos vivos de esa ventana que citan nodos del subarbol.
        let cites = |n: &NodeId| set.contains(n);
        for (i, item) in s.objs.items.iter().enumerate() {
            let Some((serial, o)) = item else { continue };
            if goes.contains(&crate::cx::pack(crate::cx::TAG_OBJ, *serial, i as u32)) {
                continue;
            }
            let hit = match o {
                ObjData::Range(r) => cites(&r.start.0) || cites(&r.end.0),
                ObjData::TokenList { el, .. } => cites(el),
                ObjData::Dataset(n) | ObjData::Attributes(n) | ObjData::Validity(n) => cites(n),
                ObjData::Attr(a) => a.owner.as_ref().is_some_and(cites),
                ObjData::NodeList(l) => match l {
                    NodeListData::Static(v) => v.iter().any(cites),
                    NodeListData::Empty => false,
                },
                ObjData::Collection(c) => cites(&c.root),
                ObjData::Observer(ob) => ob.targets.iter().any(|t| cites(&t.node)) || ob.root.as_ref().is_some_and(cites),
                o @ ObjData::Area(_) => (crate::areas::areas().cites_node)(o, &cites),
                _ => false,
            };
            if hit {
                return false;
            }
        }
    }
    // Un <video> o <audio> solo si sigue como recien creado: lo demas lo guarda el integrador.
    let media: Vec<NodeId> = {
        let d = owner.doc();
        nodes.iter().copied().filter(|&x| d.element(x).is_some_and(|e| e.is_html("video") || e.is_html("audio"))).collect()
    };
    if media.iter().any(|&x| owner.with_host(|h, d| h.media_state(d, x)).is_some_and(|m| !untouched(&m))) {
        return false;
    }
    // Un marco solo si no esta en su documento: fuera de el no tiene ventana.
    let marco = nodes.iter().any(|&x| owner.doc().element(x).is_some_and(|e| e.is_html("iframe")));
    !(marco && owner.tree_root(root) == owner.doc().root())
}

/// Nada se ha cargado ni cambiado en el elemento de medios.
fn untouched(m: &crate::host::MediaState) -> bool {
    m.network == 0 && m.current_src.is_empty() && m.error.is_none() && !m.muted && m.volume == 1.0 && m.rate == 1.0 && m.default_rate == 1.0 && !m.varies_pitch
}

/// `v` es un elemento de otra ventana abierta del mismo runtime.
pub(crate) fn is_foreign_element(cx: &Cx, rt: &mut Runtime, v: Value) -> bool {
    let Some((owner, _)) = crate::blank::owner_of(cx, rt, v) else { return false };
    owner.node_of(rt, v).is_some_and(|n| owner.doc().element(n).is_some())
}

/// `v` es un nodo de otra ventana abierta del mismo runtime (sin mirar si se puede traer).
pub(crate) fn is_foreign_node(cx: &Cx, rt: &mut Runtime, v: Value) -> bool {
    let Some((owner, _)) = crate::blank::owner_of(cx, rt, v) else { return false };
    owner.node_of(rt, v).is_some()
}
