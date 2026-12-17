//! Nodos que pasan de una ventana a otra del mismo runtime: el documento en blanco de un marco y
//! quien lo contiene (ver `blank.rs`), que comparten origen.
//!
//! Cada ventana tiene su propio arbol, asi que el nodo se copia en el arbol de destino y su
//! envoltorio JS pasa a ser el de la copia: el mismo objeto, con su prototipo de origen y sus
//! propiedades, como en los navegadores. En la ventana de origen el nodo sale de su padre (con su
//! registro de mutacion) y se libera.
//!
//! No soportado (se lanza `NotSupportedError`): nodos con oyentes de eventos, raices de sombra,
//! elementos personalizados, controles de formulario, scripts, plantillas y elementos con estado
//! propio (marcos, lienzos, video y audio). Ver docs/estado/marcos.md.

use crate::cx::{Cx, Res};
use crate::exc::dom_err;
use rsm_dom::NodeId;
use rsm_js::{Runtime, Value};

/// Elementos cuyo estado vive fuera del arbol y no se traslada.
const KEEPS_STATE: &[&str] = &[
    "script", "template", "slot", "iframe", "frame", "object", "embed", "canvas", "video", "audio", "input", "textarea", "select", "option", "button", "form",
    "dialog",
];

/// Si `v` es un nodo de otra ventana del mismo runtime y origen, lo trae a esta y devuelve la
/// copia (una raiz separada, con el envoltorio de `v`). `None` si no es un nodo de otra ventana.
pub(crate) fn foreign(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<NodeId>> {
    let Some((owner, realm)) = crate::blank::owner_of(cx, rt, v) else { return Ok(None) };
    let Some(n) = owner.node_of(rt, v) else { return Ok(None) };
    if !owner.page.borrow().origin().same_origin(&cx.page.borrow().origin()) {
        return Ok(None);
    }
    let count = {
        let d = owner.doc();
        if d.get(n).is_none() {
            return Ok(None);
        }
        if crate::domcore::is_document(&d, n) {
            return Err(dom_err(cx, rt, "HierarchyRequestError", "A document cannot be inserted into another document."));
        }
        let mut count = 0usize;
        for x in std::iter::once(n).chain(d.descendants(n)) {
            count += 1;
            let listens = owner
                .existing_wrapper(rt, x)
                .and_then(|w| rt.host_data(w))
                .is_some_and(|(_, data)| owner.s.borrow().listeners.get(&data).is_some_and(|l| !l.is_empty()));
            let stateful = d.element(x).is_some_and(|e| e.attr("is").is_some() || e.name.as_str().contains('-') || KEEPS_STATE.iter().any(|t| e.is_html(t)));
            if listens || stateful || d.shadow_root(x).is_some() || d.is_shadow_root(x) {
                drop(d);
                return Err(dom_err(cx, rt, "NotSupportedError", "This node cannot be moved to the document of another frame yet."));
            }
        }
        count
    };
    crate::domcore::check_capacity(cx, rt, count)?;
    // Sale de su ventana, con sus registros de mutacion alli.
    if owner.doc().get(n).and_then(|x| x.parent()).is_some() {
        crate::blank::in_realm(rt, realm, |rt| crate::domcore::remove(&owner, rt, n, false))?;
    }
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
    let root = pairs[0].1;
    for &(from, to) in &pairs {
        let Some(w) = owner.existing_wrapper(rt, from) else { continue };
        owner.forget_wrapper(from);
        if !cx.rehome_wrapper(rt, to, w)? {
            return Err(dom_err(cx, rt, "NotSupportedError", "This node cannot be moved to the document of another frame."));
        }
    }
    owner.s.borrow_mut().pending_free.push(n);
    cx.s.borrow_mut().pending_free.push(root);
    Ok(Some(root))
}

/// `v` es un elemento de otra ventana del mismo runtime.
pub(crate) fn is_foreign_element(cx: &Cx, rt: &mut Runtime, v: Value) -> bool {
    let Some((owner, _)) = crate::blank::owner_of(cx, rt, v) else { return false };
    owner.node_of(rt, v).is_some_and(|n| owner.doc().element(n).is_some())
}
