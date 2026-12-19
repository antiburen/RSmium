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
//! No soportado (se lanza `NotSupportedError`): nodos con oyentes de eventos, raices de sombra,
//! elementos personalizados, controles de formulario, scripts (de cualquier espacio de nombres
//! salvo MathML), plantillas y su contenido, elementos con estado propio (marcos, lienzos, video
//! y audio) y subarboles que tengan objetos vivos que los citen en su ventana (rangos,
//! iteradores, observadores, colecciones, `classList`, `style`...). Ver docs/estado/marcos.md.

use crate::cx::{Cx, Res};
use crate::exc::dom_err;
use crate::obj::{NodeListData, ObjData};
use rsm_dom::{Namespace, NodeId};
use rsm_js::{RealmId, Runtime, Value};
use std::collections::HashSet;
use std::rc::Rc;

/// Elementos HTML cuyo estado vive fuera del arbol y no se traslada.
const KEEPS_STATE: &[&str] = &[
    "template", "slot", "iframe", "frame", "object", "embed", "canvas", "video", "audio", "input", "textarea", "select", "option", "button", "form", "dialog",
];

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
    for &(from, _, w) in &wrappers {
        owner.forget_wrapper(rt, from, w)?;
    }
    for &(_, to, w) in &wrappers {
        if !cx.rehome_wrapper(rt, to, w)? {
            return Err(unsupported(cx, rt));
        }
    }
    owner.s.borrow_mut().pending_free.push(src);
    Ok(pairs[0].1)
}

/// Nada del subarbol tiene estado que no se sepa trasladar.
fn movable(owner: &Cx, rt: &mut Runtime, root: NodeId, nodes: &[NodeId]) -> bool {
    let set: HashSet<NodeId> = nodes.iter().copied().collect();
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
        for (_, o) in s.objs.items.iter().flatten() {
            let hit = match o {
                ObjData::Range(r) => cites(&r.start.0) || cites(&r.end.0),
                ObjData::Walker(w) => cites(&w.root) || cites(&w.current),
                ObjData::TokenList { el, .. } => cites(el),
                ObjData::Dataset(n) | ObjData::Attributes(n) | ObjData::Validity(n) => cites(n),
                ObjData::Attr(a) => a.owner.as_ref().is_some_and(cites),
                ObjData::NodeList(l) => match l {
                    NodeListData::Static(v) => v.iter().any(cites),
                    NodeListData::Children(n) | NodeListData::ByName(n, _) | NodeListData::Labels(n) => cites(n),
                    NodeListData::Empty => false,
                },
                ObjData::Collection(c) => cites(&c.root),
                ObjData::Style(st) => match &**st {
                    crate::cssom::StyleData::Inline(n) => cites(n),
                    crate::cssom::StyleData::Computed { node, .. } => cites(node),
                    crate::cssom::StyleData::Rule { .. } => false,
                },
                ObjData::Observer(ob) => ob.targets.iter().any(|t| cites(&t.node)) || ob.root.as_ref().is_some_and(cites),
                o @ ObjData::Area(_) => (crate::areas::areas().cites_node)(o, &cites),
                _ => false,
            };
            if hit {
                return false;
            }
        }
    }
    // Oyentes de eventos en cualquiera de sus nodos.
    let s = owner.s.borrow();
    !nodes
        .iter()
        .any(|&x| owner.existing_wrapper(rt, x).and_then(|w| rt.host_data(w)).is_some_and(|(_, data)| s.listeners.get(&data).is_some_and(|l| !l.is_empty())))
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
