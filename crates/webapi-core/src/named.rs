//! Acceso por nombre, `document[name]` y `window[name]` (HTML, «named access»).
//!
//! Los nombres de `document` se le dicen al motor segun aparecen ([`rsm_js::Runtime::add_named`]):
//! solo para ellos se consulta aqui, y todo lo demas (`createElement`, o lo que no exista) se lee
//! del cache como en cualquier objeto. Tapan lo que `document` hereda (`<img name=body>`). El
//! codigo nativo lee el arbol, no estas propiedades.

use crate::collections::{CollKind, cached_collection};
use crate::cx::{Cx, Res};
use rsm_dom::{NodeId, document_names, window_names};
use rsm_js::{Runtime, Value};
use std::collections::HashSet;
use std::rc::Rc;

/// Nombres mas largos no se buscan.
const MAX_NAME: usize = 1024;

/// Lo que da `document[name]` si `node` es el documento de la ventana (los de `DOMParser` o
/// `createHTMLDocument` no nombran nada, como en Chrome): el elemento, la ventana si es un
/// `<iframe>` o una `HTMLCollection` si hay varios.
pub(crate) fn document_named(cx: &Cx, rt: &mut Runtime, node: NodeId, name: &str) -> Res<Option<Value>> {
    if name.len() > MAX_NAME || node != cx.doc().root() {
        return Ok(None);
    }
    let found = cx.doc().named_in_document(name, |e| document_names(e, name));
    match found {
        (None, _) => Ok(None),
        (Some(_), true) => cached_collection(cx, rt, node, &format!("dn:{name}"), CollKind::DocumentNamed(name.into())).map(Some),
        (Some(n), false) => {
            if cx.doc().element(n).is_some_and(|e| e.is_html("iframe")) {
                let w = (crate::areas::areas().content_window)(cx, rt, n)?;
                if w.is_object() {
                    return Ok(Some(w));
                }
            }
            cx.wrap(rt, n).map(Some)
        }
    }
}

/// Las propiedades con nombre de `document`, en orden de arbol.
pub(crate) fn document_name_list(cx: &Cx, node: NodeId) -> Vec<String> {
    let d = cx.doc();
    let mut names = Vec::new();
    if node != d.root() {
        return names;
    }
    let mut seen = HashSet::new();
    for n in d.descendants(node) {
        let Some(e) = d.element(n) else { continue };
        for v in [e.id(), e.attr("name")].into_iter().flatten() {
            // `location` es del propio documento: no se tapa.
            if v != "location" && document_names(e, v) && seen.insert(v) {
                names.push(v.to_string());
            }
        }
    }
    names
}

/// Lo que da `window[name]`: la ventana del marco que se llame asi y, si no, el elemento o una
/// `HTMLCollection` si hay varios.
pub(crate) fn window_named(cx: &Cx, rt: &mut Runtime, name: &str) -> Res<Option<Value>> {
    if name.is_empty() || name.len() > MAX_NAME {
        return Ok(None);
    }
    let (root, frame, found) = {
        let Ok(d) = cx.doc.try_borrow() else { return Ok(None) };
        let d = d.get();
        let root = d.root();
        (root, d.window_named_in(root, name, true), d.named_in_document(name, |e| window_names(e, name)))
    };
    if let Some(n) = frame {
        return (crate::areas::areas().content_window)(cx, rt, n).map(Some);
    }
    match found {
        (None, _) => Ok(None),
        (Some(_), true) => cached_collection(cx, rt, root, &format!("wn:{name}"), CollKind::WindowNamed(name.into())).map(Some),
        (Some(n), false) => cx.wrap(rt, n).map(Some),
    }
}

/// Sigue los elementos que van estrenando nombres de `document` y se los dice al motor.
pub(crate) fn watch(cx: &Rc<Cx>, rt: &mut Runtime) {
    cx.doc_mut().watch_names(rt.signal());
    let weak = Rc::downgrade(cx);
    rt.on_signal(move |rt| {
        let Some(cx) = weak.upgrade() else { return false };
        add_new_names(&cx, rt);
        true
    });
}

fn add_new_names(cx: &Cx, rt: &mut Runtime) {
    // Con el arbol prestado, a la siguiente.
    let (names, root) = match cx.doc.try_borrow() {
        Ok(d) => (d.get().take_named(), d.get().root()),
        Err(_) => return rt.signal().set(true),
    };
    if names.is_empty() {
        return;
    }
    let Ok(document) = cx.wrap(rt, root) else { return };
    // `location` es del propio documento y no se puede tapar.
    for name in names.iter().filter(|n| *n != "location") {
        rt.add_named(document, name);
    }
}
