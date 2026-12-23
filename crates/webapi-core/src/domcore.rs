//! Algoritmos de mutacion del DOM Standard: validez de insercion, insertar,
//! quitar, reemplazar, adoptar y clonar. Cada mutacion avisa al `Host`
//! (estilo y layout), a los observadores, a los rangos vivos y a los
//! guardianes de envoltorios.

use crate::cx::{Cx, Res};
use crate::exc::dom_err;
use rsm_dom::{Attribute, Document, Element, Namespace, NodeData, NodeId};
use rsm_js::{Runtime, Value};

/// Nodos maximos por ventana (contando todos sus documentos y nodos separados).
pub const MAX_NODES: usize = 1 << 21;
/// Profundidad maxima que puede crear un script al insertar.
pub const MAX_DEPTH: usize = 1 << 12;

pub(crate) fn is_document(doc: &Document, n: NodeId) -> bool {
    matches!(doc.get(n).map(|x| &x.data), Some(NodeData::Document))
}
pub(crate) fn is_fragment(doc: &Document, n: NodeId) -> bool {
    matches!(doc.get(n).map(|x| &x.data), Some(NodeData::DocumentFragment))
}
pub(crate) fn is_doctype(doc: &Document, n: NodeId) -> bool {
    matches!(doc.get(n).map(|x| &x.data), Some(NodeData::Doctype { .. }))
}
pub(crate) fn is_chardata(doc: &Document, n: NodeId) -> bool {
    matches!(doc.get(n).map(|x| &x.data), Some(NodeData::Text(_) | NodeData::Comment(_) | NodeData::ProcessingInstruction { .. }))
}
pub(crate) fn parent(doc: &Document, n: NodeId) -> Option<NodeId> {
    doc.get(n).and_then(|x| x.parent())
}
pub(crate) fn index_of(doc: &Document, n: NodeId) -> u32 {
    let mut i = 0;
    let mut c = doc.get(n).and_then(|x| x.prev_sibling());
    while let Some(p) = c {
        i += 1;
        c = doc.get(p).and_then(|x| x.prev_sibling());
    }
    i
}
pub(crate) fn child_count(doc: &Document, n: NodeId) -> u32 {
    doc.children(n).count() as u32
}
/// Longitud de un nodo (DOM `length`).
pub(crate) fn node_length(doc: &Document, n: NodeId) -> u32 {
    match doc.get(n).map(|x| &x.data) {
        Some(NodeData::Text(t) | NodeData::Comment(t)) => utf16_len(t),
        Some(NodeData::ProcessingInstruction { data, .. }) => utf16_len(data),
        Some(NodeData::Doctype { .. }) => 0,
        Some(_) => child_count(doc, n),
        None => 0,
    }
}
pub(crate) fn utf16_len(s: &str) -> u32 {
    s.chars().map(|c| c.len_utf16() as u32).sum()
}
pub fn is_inclusive_ancestor(doc: &Document, a: NodeId, n: NodeId) -> bool {
    a == n || doc.ancestors(n).any(|x| x == a)
}
/// Raiz del arbol (sin atravesar plantillas).
pub(crate) fn root_of(doc: &Document, n: NodeId) -> NodeId {
    doc.ancestors(n).last().unwrap_or(n)
}
pub(crate) fn is_connected(doc: &Document, n: NodeId) -> bool {
    doc.is_connected(n)
}
fn depth(doc: &Document, n: NodeId) -> usize {
    doc.ancestors(n).take(MAX_DEPTH + 1).count()
}
fn subtree_height(doc: &Document, n: NodeId, cap: usize) -> usize {
    // Altura del subarbol, acotada para no recorrer arboles enormes dos veces.
    if doc.get(n).is_none_or(|x| x.first_child().is_none()) {
        return 0;
    }
    let mut best = 0usize;
    let mut stack = vec![(n, 0usize)];
    let mut visits = 0usize;
    while let Some((x, d)) = stack.pop() {
        visits += 1;
        if d > best {
            best = d;
        }
        if best >= cap || visits > 1 << 22 {
            return best;
        }
        for c in doc.children(x) {
            stack.push((c, d + 1));
        }
    }
    best
}

/// "ensure pre-insertion validity".
pub(crate) fn check_pre_insert(cx: &Cx, rt: &mut Runtime, node: NodeId, parent: NodeId, child: Option<NodeId>) -> Res<()> {
    let err = {
        let d = cx.doc();
        check_pre_insert_in(&d, node, parent, child, None)
    };
    match err {
        Some((name, msg)) => Err(dom_err(cx, rt, name, msg)),
        None => Ok(()),
    }
}

/// Devuelve el error (nombre, mensaje) si la operacion no es valida. Con
/// `replacing`, comprueba la validez de reemplazar ese hijo.
pub(crate) fn check_pre_insert_in(
    d: &Document,
    node: NodeId,
    parent: NodeId,
    child: Option<NodeId>,
    replacing: Option<NodeId>,
) -> Option<(&'static str, &'static str)> {
    const H: &str = "HierarchyRequestError";
    let pdata = &d.get(parent)?.data;
    if !matches!(pdata, NodeData::Document | NodeData::DocumentFragment | NodeData::Element(_)) {
        return Some((H, "The parent cannot have children."));
    }
    // Tambien a traves de las sombras y los contenidos de plantilla.
    if d.holds(node, parent) {
        return Some((H, "The new child element contains the parent."));
    }
    if let Some(c) = child
        && parent_of_checked(d, c) != Some(parent)
    {
        return Some(("NotFoundError", "The node before which the new node is to be inserted is not a child of this node."));
    }
    let ndata = &d.get(node)?.data;
    match ndata {
        NodeData::Document => return Some((H, "Nodes of type 'Document' may not be inserted.")),
        NodeData::Text(_) if matches!(pdata, NodeData::Document) => {
            return Some((H, "Nodes of type 'Text' may not be inserted inside nodes of type 'Document'."));
        }
        NodeData::Doctype { .. } if !matches!(pdata, NodeData::Document) => {
            return Some((H, "Nodes of type 'DocumentType' may only be inserted inside nodes of type 'Document'."));
        }
        _ => {}
    }
    if !matches!(pdata, NodeData::Document) {
        return None;
    }
    let skip = replacing;
    let has_element_child = d.children(parent).any(|c| Some(c) != skip && d.element(c).is_some());
    let doctype_child = d.children(parent).find(|&c| Some(c) != skip && is_doctype(d, c));
    let element_after = |c: Option<NodeId>| -> bool {
        // Hay un elemento hijo despues de `c` (incluido `c`).
        let mut cur = c;
        while let Some(x) = cur {
            if Some(x) != skip && d.element(x).is_some() {
                return true;
            }
            cur = d.get(x).and_then(|n| n.next_sibling());
        }
        false
    };
    let doctype_after = |c: Option<NodeId>| -> bool {
        let start = match c {
            Some(x) => d.get(x).and_then(|n| n.next_sibling()),
            None => None,
        };
        let mut cur = if replacing.is_some() { start } else { c };
        while let Some(x) = cur {
            if Some(x) != skip && is_doctype(d, x) {
                return true;
            }
            cur = d.get(x).and_then(|n| n.next_sibling());
        }
        false
    };
    let element_before = |c: Option<NodeId>| -> bool {
        let Some(c) = c else { return false };
        let mut cur = d.get(c).and_then(|n| n.prev_sibling());
        while let Some(x) = cur {
            if Some(x) != skip && d.element(x).is_some() {
                return true;
            }
            cur = d.get(x).and_then(|n| n.prev_sibling());
        }
        false
    };
    let elem_after_child = |c: Option<NodeId>| -> bool {
        match c {
            Some(x) if replacing.is_some() => element_after(d.get(x).and_then(|n| n.next_sibling())),
            Some(_) => element_after(c),
            None => false,
        }
    };
    match ndata {
        NodeData::DocumentFragment => {
            let elems = d.children(node).filter(|&c| d.element(c).is_some()).count();
            let has_text = d.children(node).any(|c| matches!(d.get(c).map(|x| &x.data), Some(NodeData::Text(_))));
            if elems > 1 || has_text {
                return Some((H, "Invalid fragment for a document."));
            }
            if elems == 1 && (has_element_child || elem_after_child(child) || (replacing.is_none() && doctype_after(child))) {
                return Some((H, "Document can have only one element child."));
            }
            if elems == 1 && replacing.is_some() && doctype_after(child) {
                return Some((H, "A doctype cannot follow the document element."));
            }
        }
        NodeData::Element(_) => {
            if has_element_child || elem_after_child(child) || doctype_after(child) {
                return Some((H, "Only one element on document allowed."));
            }
        }
        NodeData::Doctype { .. } if (doctype_child.is_some() || element_before(child) || (child.is_none() && has_element_child)) => {
            return Some((H, "Only one doctype on document allowed, before the element."));
        }
        _ => {}
    }
    None
}

fn parent_of_checked(d: &Document, c: NodeId) -> Option<NodeId> {
    d.get(c).and_then(|n| n.parent())
}

/// "pre-insert": valida, ajusta el hijo de referencia e inserta.
pub(crate) fn pre_insert(cx: &Cx, rt: &mut Runtime, node: NodeId, parent: NodeId, child: Option<NodeId>) -> Res<()> {
    check_pre_insert(cx, rt, node, parent, child)?;
    let child = if child == Some(node) { cx.doc().get(node).and_then(|n| n.next_sibling()) } else { child };
    adopt(cx, rt, node, parent)?;
    insert(cx, rt, node, parent, child, false)
}

/// Comprueba los limites de tamano antes de anadir nodos.
#[doc(hidden)] // interno de rsm-webapi
pub fn check_capacity(cx: &Cx, rt: &mut Runtime, extra: usize) -> Res<()> {
    if cx.doc().len().saturating_add(extra) <= MAX_NODES {
        return Ok(());
    }
    cx.collect(rt);
    if cx.doc().len().saturating_add(extra) > MAX_NODES {
        return Err(dom_err(cx, rt, "QuotaExceededError", "Too many nodes."));
    }
    Ok(())
}

/// "adopt": quita el nodo de su padre (y de su documento).
pub(crate) fn adopt(cx: &Cx, rt: &mut Runtime, node: NodeId, into: NodeId) -> Res<()> {
    let docs = cx.ce.on.get().then(|| {
        let new = if is_document(&cx.doc(), into) { into } else { crate::node::owner_document(cx, into) };
        (crate::node::owner_document(cx, node), new)
    });
    if parent(&cx.doc(), node).is_some() {
        remove(cx, rt, node, false)?;
    }
    cx.s.borrow_mut().owner_doc.remove(&node);
    if let Some((old, new)) = docs {
        crate::custom::adopted(cx, rt, node, old, new);
    }
    Ok(())
}

/// "insert": `node` (o los hijos del fragmento) antes de `child` en `parent`.
pub(crate) fn insert(cx: &Cx, rt: &mut Runtime, node: NodeId, parent: NodeId, child: Option<NodeId>, suppress: bool) -> Res<()> {
    {
        let d = cx.doc();
        if depth(&d, parent) + subtree_height(&d, node, MAX_DEPTH) >= MAX_DEPTH {
            drop(d);
            return Err(dom_err(cx, rt, "HierarchyRequestError", "The tree would be too deep."));
        }
    }
    let is_frag = is_fragment(&cx.doc(), node);
    let (one, children): ([NodeId; 1], Vec<NodeId>);
    let nodes: &[NodeId] = if is_frag {
        children = cx.doc().children(node).collect();
        &children
    } else {
        one = [node];
        &one
    };
    if nodes.is_empty() {
        return Ok(());
    }
    // El arbol del que salen los hijos de un fragmento: despues de sacarlos ya no se sabe.
    let frag_root = is_frag.then(|| cx.tree_root(node));
    if is_frag {
        // Los hijos salen del fragmento (registro de mutacion en el fragmento).
        crate::mutation::queue_child_list(cx, rt, node, &[], nodes, None, None)?;
        for &n in nodes {
            // Como cualquier otro quitado, para los rangos y los iteradores; cada vez es el primero.
            crate::range::on_remove(cx, n, node, 0);
            (crate::areas::areas().traversal_on_remove)(cx, rt, n)?;
            cx.doc_mut().detach(n);
        }
    }
    let prev = match child {
        Some(c) => cx.doc().get(c).and_then(|x| x.prev_sibling()),
        None => cx.doc().get(parent).and_then(|x| x.last_child()),
    };
    crate::range::on_insert(cx, parent, child, nodes.len() as u32);
    for &n in nodes {
        let old_root = frag_root.unwrap_or_else(|| cx.tree_root(n));
        if cx.doc_mut().insert_before(parent, n, child).is_err() {
            continue;
        }
        cx.moved(rt, n, old_root)?;
        cx.with_host(|h, d| h.node_inserted(d, n));
    }
    if !suppress {
        crate::mutation::queue_child_list(cx, rt, parent, nodes, &[], prev, child)?;
    }
    crate::insertion::after_insert(cx, rt, parent, nodes)?;
    crate::shadow::after_mutation(cx, rt);
    Ok(())
}

/// Copia los nodos de un documento analizado aparte como hijos de `into`, sin pasos de
/// insercion ni registros de mutacion: es para documentos que no se pintan ni cargan nada.
pub fn copy_children(cx: &Cx, src: &Document, into: NodeId) {
    let mut d = cx.doc_mut();
    let mut templates = Vec::new();
    let mut stack = vec![(src.root(), into)];
    while let Some((s, t)) = stack.pop() {
        let kids: Vec<NodeId> = src.children(s).collect();
        for k in kids {
            let mut data = src.get(k).map(|x| x.data.clone()).unwrap_or(NodeData::DocumentFragment);
            let tc = if let NodeData::Element(e) = &mut data { e.template_contents.take() } else { None };
            let c = d.create(data);
            let _ = d.append(t, c);
            // Las raices de sombra declarativas (`parseHTMLUnsafe`, `document.write`).
            if let Some(from) = src.shadow_root(k)
                && let Some(i) = src.shadow_info(from)
            {
                let mut info = rsm_dom::ShadowRoot::new(c, i.mode);
                (info.delegates_focus, info.manual, info.clonable, info.serializable, info.declarative) =
                    (i.delegates_focus, i.manual, i.clonable, i.serializable, i.declarative);
                if let Some(to) = d.attach_shadow(c, info) {
                    stack.push((from, to));
                }
            }
            if let Some(content) = tc {
                let f = d.create(NodeData::DocumentFragment);
                if let Some(e) = d.element_mut(c) {
                    e.template_contents = Some(f);
                }
                templates.push((f, c));
                stack.push((content, f));
            }
            stack.push((k, c));
        }
    }
    drop(d);
    let mut s = cx.s.borrow_mut();
    for (f, t) in templates {
        s.template_of.insert(f, t);
    }
}

/// "append".
pub fn append(cx: &Cx, rt: &mut Runtime, node: NodeId, parent: NodeId) -> Res<()> {
    pre_insert(cx, rt, node, parent, None)
}

/// "remove".
pub(crate) fn remove(cx: &Cx, rt: &mut Runtime, node: NodeId, suppress: bool) -> Res<()> {
    let (par, prev, next) = {
        let d = cx.doc();
        let Some(n) = d.get(node) else { return Ok(()) };
        let Some(p) = n.parent() else { return Ok(()) };
        (p, n.prev_sibling(), n.next_sibling())
    };
    let old_root = cx.tree_root(par);
    if crate::range::has_live(cx) {
        let idx = index_of(&cx.doc(), node);
        crate::range::on_remove(cx, node, par, idx);
    }
    (crate::areas::areas().traversal_on_remove)(cx, rt, node)?;
    let was_connected = is_connected(&cx.doc(), node);
    cx.doc_mut().detach(node);
    if was_connected {
        (crate::areas::areas().fullscreen_after_remove)(cx);
        crate::pointerlock::after_remove(cx);
    }
    {
        let main_root = cx.doc().root();
        if old_root != main_root && is_document(&cx.doc(), old_root) {
            cx.s.borrow_mut().owner_doc.insert(node, old_root);
        }
    }
    cx.with_host(|h, d| h.node_removed(d, par, node, prev, next));
    if !suppress {
        crate::mutation::queue_child_list(cx, rt, par, &[], &[node], prev, next)?;
    }
    crate::mutation::add_transient(cx, rt, par, node)?;
    crate::insertion::after_remove(cx, rt, node, par, was_connected)?;
    cx.moved(rt, node, old_root)?;
    crate::shadow::after_mutation(cx, rt);
    Ok(())
}

/// "move" (`moveBefore`): cambia `node` de sitio en el mismo arbol sin quitarlo, asi que no
/// pierde el foco ni su documento si es un marco, y sus scripts no vuelven a ejecutarse.
#[doc(hidden)] // interno de rsm-webapi
pub fn move_before(cx: &Cx, rt: &mut Runtime, node: NodeId, parent: NodeId, child: Option<NodeId>) -> Res<()> {
    const INVALID: &str = "State-preserving atomic move cannot be performed on nodes participating in an invalid hierarchy.";
    let checked = {
        let d = cx.doc();
        // Subiendo tambien por los anfitriones de sombra.
        let up = |n: NodeId| d.get(n).and_then(|x| x.parent()).or_else(|| d.shadow_host(n));
        let top = |n: NodeId| std::iter::successors(Some(n), |&x| up(x)).last();
        if top(parent) != top(node) {
            Err(("HierarchyRequestError", INVALID))
        } else if std::iter::successors(Some(parent), |&x| up(x)).any(|x| x == node) {
            Err(("HierarchyRequestError", "The new child element contains the parent."))
        } else if child.is_some_and(|c| parent_of_checked(&d, c) != Some(parent)) {
            Err(("NotFoundError", "The node before which the new node is to be inserted is not a child of this node."))
        } else if d.element(node).is_none() && !is_chardata(&d, node)
            || d.get(node).is_some_and(|x| x.as_text().is_some()) && matches!(d.get(parent).map(|x| &x.data), Some(NodeData::Document))
        {
            Err(("HierarchyRequestError", INVALID))
        } else {
            check_pre_insert_in(&d, node, parent, child, None).map_or(Ok(()), Err)
        }
    };
    if let Err((name, message)) = checked {
        return Err(dom_err(cx, rt, name, message));
    }
    let (old_parent, prev, next) = {
        let d = cx.doc();
        let Some(n) = d.get(node) else { return Ok(()) };
        let Some(p) = n.parent() else { return Ok(()) };
        (p, n.prev_sibling(), n.next_sibling())
    };
    let child = if child == Some(node) { next } else { child };
    let old_root = cx.tree_root(old_parent);
    if crate::range::has_live(cx) {
        let index = index_of(&cx.doc(), node);
        crate::range::on_remove(cx, node, old_parent, index);
    }
    (crate::areas::areas().traversal_on_remove)(cx, rt, node)?;
    cx.doc_mut().detach(node);
    crate::mutation::queue_child_list(cx, rt, old_parent, &[], &[node], prev, next)?;
    let before = match child {
        Some(c) => cx.doc().get(c).and_then(|x| x.prev_sibling()),
        None => cx.doc().get(parent).and_then(|x| x.last_child()),
    };
    crate::range::on_insert(cx, parent, child, 1);
    if cx.doc_mut().insert_before(parent, node, child).is_err() {
        return Ok(());
    }
    cx.moved(rt, node, old_root)?;
    // Despues de insertar: la vista no ve desaparecer el nodo y conserva foco y raton encima.
    cx.with_host(|h, d| {
        h.node_removed(d, old_parent, node, prev, next);
        h.node_inserted(d, node);
    });
    crate::mutation::queue_child_list(cx, rt, parent, &[node], &[], before, child)?;
    crate::forms::options_changed(cx, rt, old_parent, node);
    crate::forms::options_changed(cx, rt, parent, node);
    crate::custom::after_move(cx, rt, node);
    crate::shadow::after_mutation(cx, rt);
    Ok(())
}

/// "replace" (replaceChild).
/// Comprobaciones de "replace".
pub(crate) fn check_replace(cx: &Cx, rt: &mut Runtime, child: NodeId, node: NodeId, parent: NodeId) -> Res<()> {
    let err = {
        let d = cx.doc();
        if parent_of_checked(&d, child) != Some(parent) {
            // El orden de comprobaciones del estandar: primero padre valido y ciclos.
            check_pre_insert_in(&d, node, parent, None, None).or(Some(("NotFoundError", "The node to be replaced is not a child of this node.")))
        } else {
            check_pre_insert_in(&d, node, parent, Some(child), Some(child))
        }
    };
    match err {
        Some((name, msg)) => Err(dom_err(cx, rt, name, msg)),
        None => Ok(()),
    }
}

pub(crate) fn replace(cx: &Cx, rt: &mut Runtime, child: NodeId, node: NodeId, parent: NodeId) -> Res<()> {
    check_replace(cx, rt, child, node, parent)?;
    let mut reference = cx.doc().get(child).and_then(|x| x.next_sibling());
    if reference == Some(node) {
        reference = cx.doc().get(node).and_then(|x| x.next_sibling());
    }
    let prev = cx.doc().get(child).and_then(|x| x.prev_sibling());
    adopt(cx, rt, node, parent)?;
    let mut removed = Vec::new();
    if parent_of_checked(&cx.doc(), child) == Some(parent) {
        removed.push(child);
        remove(cx, rt, child, true)?;
    }
    let nodes: Vec<NodeId> = if is_fragment(&cx.doc(), node) { cx.doc().children(node).collect() } else { vec![node] };
    insert(cx, rt, node, parent, reference, true)?;
    crate::mutation::queue_child_list(cx, rt, parent, &nodes, &removed, prev, reference)?;
    Ok(())
}

/// "replace all" (textContent, innerHTML, replaceChildren).
pub(crate) fn replace_all(cx: &Cx, rt: &mut Runtime, node: Option<NodeId>, parent: NodeId) -> Res<()> {
    if let Some(n) = node {
        adopt(cx, rt, n, parent)?;
    }
    let removed: Vec<NodeId> = cx.doc().children(parent).collect();
    let added: Vec<NodeId> = match node {
        Some(n) if is_fragment(&cx.doc(), n) => cx.doc().children(n).collect(),
        Some(n) => vec![n],
        None => Vec::new(),
    };
    for &c in &removed {
        remove(cx, rt, c, true)?;
    }
    if let Some(n) = node {
        insert(cx, rt, n, parent, None, true)?;
    }
    if !added.is_empty() || !removed.is_empty() {
        crate::mutation::queue_child_list(cx, rt, parent, &added, &removed, None, None)?;
    }
    Ok(())
}

/// "pre-remove".
pub(crate) fn pre_remove(cx: &Cx, rt: &mut Runtime, child: NodeId, parent: NodeId) -> Res<()> {
    if parent_of_checked(&cx.doc(), child) != Some(parent) {
        return Err(dom_err(cx, rt, "NotFoundError", "The node to be removed is not a child of this node."));
    }
    remove(cx, rt, child, false)
}

// ---- atributos ----

/// Cambia (o crea) un atributo con aviso al `Host`, a los observadores y a las reacciones.
#[doc(hidden)] // interno de rsm-webapi
pub fn set_attribute(cx: &Cx, rt: &mut Runtime, el: NodeId, ns: Option<rsm_dom::Atom>, prefix: Option<rsm_dom::Atom>, local: &str, value: &str) -> Res<()> {
    let local_atom = rsm_dom::Atom::new(local);
    // El valor anterior sale del atributo sin copiarlo; los avisos solo necesitan ese.
    let old = {
        let mut d = cx.doc_mut();
        let Some(e) = d.element_attr_mut(el, local) else { return Ok(()) };
        if let Some(a) = e.attributes.iter_mut().find(|a| a.name == local_atom && a.namespace == ns) {
            Some(std::mem::replace(&mut a.value, value.into()))
        } else {
            e.attributes.push(Attribute { namespace: ns, prefix, name: local_atom, value: value.into() });
            None
        }
    };
    crate::mutation::queue_attribute(cx, rt, el, local, ns, old.as_deref())?;
    attribute_changed(cx, rt, el, local, ns, old.as_deref())
}

/// Quita un atributo. Devuelve su valor anterior.
#[doc(hidden)] // interno de rsm-webapi
pub fn remove_attribute(cx: &Cx, rt: &mut Runtime, el: NodeId, ns: Option<rsm_dom::Atom>, local: &str) -> Res<Option<String>> {
    let local_atom = rsm_dom::Atom::new(local);
    let old = {
        let d = cx.doc();
        let Some(e) = d.element(el) else { return Ok(None) };
        e.attributes.iter().find(|a| a.name == local_atom && a.namespace == ns).map(|a| a.value.to_string())
    };
    let Some(old) = old else { return Ok(None) };
    crate::mutation::queue_attribute(cx, rt, el, local, ns, Some(&old))?;
    {
        let mut d = cx.doc_mut();
        if let Some(e) = d.element_attr_mut(el, local)
            && let Some(i) = e.attributes.iter().position(|a| a.name == local_atom && a.namespace == ns)
        {
            e.attributes.remove(i);
        }
    }
    crate::attrs::detach_attr_objects(cx, rt, el, local, ns, &old)?;
    attribute_changed(cx, rt, el, local, ns, Some(&old))?;
    Ok(Some(old))
}

fn attribute_changed(cx: &Cx, rt: &mut Runtime, el: NodeId, local: &str, ns: Option<rsm_dom::Atom>, old: Option<&str>) -> Res<()> {
    if ns.is_none() {
        // Lo primero: lo que rige un marco no cambia con su atributo.
        crate::blank::frame_attribute_changed(cx, el, local, old);
        if local == "style" {
            // Lo analizado de este elemento deja de valer con cualquier escritura del atributo.
            cx.ex.inline_styles.borrow_mut().remove(&el);
        }
        cx.with_host(|h, d| h.attribute_changed(d, el, local, old));
    }
    // El atributo manda sobre los elementos que puso el script (`ariaLabelledByElements`...).
    if ns.is_none()
        && local.starts_with("aria-")
        && let Some(w) = cx.existing_wrapper(rt, el)
    {
        let key = format!("aria!{local}");
        if cx.slot_get(rt, w, &key)?.is_object() {
            cx.slot_set(rt, w, &key, Value::UNDEFINED)?;
        }
    }
    crate::insertion::attribute_steps(cx, rt, el, local, ns, old)
}

/// Valor de un atributo sin espacio de nombres (por nombre local).
#[doc(hidden)] // interno de rsm-webapi
pub fn get_attr(doc: &Document, el: NodeId, name: &str) -> Option<String> {
    doc.element(el)?.attributes.iter().find(|a| a.namespace.is_none() && a.name == *name).map(|a| a.value.to_string())
}
pub(crate) fn has_attr(doc: &Document, el: NodeId, name: &str) -> bool {
    doc.element(el).is_some_and(|e| e.attributes.iter().any(|a| a.namespace.is_none() && a.name == *name))
}

// ---- texto ----

/// Cambia el dato de un nodo de caracteres ("replace data").
pub(crate) fn replace_data(cx: &Cx, rt: &mut Runtime, node: NodeId, offset: u32, count: u32, data: &str) -> Res<()> {
    let old = {
        let d = cx.doc();
        match d.get(node).map(|x| &x.data) {
            Some(NodeData::Text(t) | NodeData::Comment(t)) => t.clone(),
            Some(NodeData::ProcessingInstruction { data, .. }) => data.to_string(),
            _ => return Ok(()),
        }
    };
    let units: Vec<u16> = old.encode_utf16().collect();
    let len = units.len() as u32;
    if offset > len {
        return Err(dom_err(cx, rt, "IndexSizeError", "The offset is greater than the node's length."));
    }
    let count = count.min(len - offset);
    let mut new_units = Vec::with_capacity(units.len() + data.len());
    new_units.extend_from_slice(&units[..offset as usize]);
    new_units.extend(data.encode_utf16());
    new_units.extend_from_slice(&units[(offset + count) as usize..]);
    let new = String::from_utf16_lossy(&new_units);
    crate::mutation::queue_char_data(cx, rt, node, &old)?;
    set_char_data(cx, node, new);
    crate::range::on_replace_data(cx, node, offset, count, crate::domcore::utf16_len(data));
    let par = parent(&cx.doc(), node);
    if let Some(p) = par {
        cx.with_host(|h, d| h.text_changed(d, p));
        crate::insertion::child_text_changed(cx, rt, p)?;
    }
    Ok(())
}

pub(crate) fn set_char_data(cx: &Cx, node: NodeId, new: String) {
    let mut d = cx.doc_mut();
    match d.data_mut(node) {
        Some(NodeData::Text(t) | NodeData::Comment(t)) => *t = new,
        Some(NodeData::ProcessingInstruction { data, .. }) => *data = new.into(),
        _ => {}
    }
}

pub(crate) fn char_data(doc: &Document, n: NodeId) -> Option<String> {
    match doc.get(n).map(|x| &x.data) {
        Some(NodeData::Text(t) | NodeData::Comment(t)) => Some(t.clone()),
        Some(NodeData::ProcessingInstruction { data, .. }) => Some(data.to_string()),
        _ => None,
    }
}

/// `textContent` (setter) y equivalentes: reemplaza los hijos por un texto.
/// Quita todos los hijos del documento (los pasos de `document.open()`).
#[doc(hidden)] // para rsm-webapi-frames
pub fn clear_document(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let root = cx.doc().root();
    replace_all(cx, rt, None, root)
}

pub(crate) fn string_replace_all(cx: &Cx, rt: &mut Runtime, parent: NodeId, text: &str) -> Res<()> {
    let node = if text.is_empty() {
        None
    } else {
        check_capacity(cx, rt, 1)?;
        Some(cx.doc_mut().create_text(text))
    };
    replace_all(cx, rt, node, parent)
}

/// Texto de los hijos `Text` directos.
pub(crate) fn child_text(doc: &Document, n: NodeId) -> String {
    let mut out = String::new();
    for c in doc.children(n) {
        if let Some(t) = doc.get(c).and_then(|x| x.as_text()) {
            out.push_str(t);
        }
    }
    out
}

// ---- clonado ----

/// "clone a node". `into_doc` es el documento propietario del clon (solo
/// cambia algo para los nodos documento).
pub(crate) fn clone_node(cx: &Cx, rt: &mut Runtime, node: NodeId, deep: bool) -> Res<NodeId> {
    // El clon de algo del contenido de un `<template>` es del documento inerte de la plantilla,
    // que no tiene definiciones de elementos personalizados: no se mejora hasta conectarlo.
    let inert = {
        let d = cx.doc();
        let mut top = node;
        while let Some(p) = d.get(top).and_then(|x| x.parent()) {
            top = p;
        }
        cx.s.borrow().template_of.contains_key(&top)
    };
    clone_node_for(cx, rt, node, deep, !inert)
}

/// Como [`clone_node`], para el documento de la ventana (`importNode`): sus elementos
/// personalizados se mejoran al momento si `upgrade`.
pub(crate) fn clone_node_for(cx: &Cx, rt: &mut Runtime, node: NodeId, deep: bool, upgrade: bool) -> Res<NodeId> {
    let count = if deep { cx.doc().descendants(node).count() + 1 } else { 1 };
    check_capacity(cx, rt, count)?;
    let (copy, pairs) = {
        let mut d = cx.doc_mut();
        let s = cx.s.borrow();
        clone_in(&mut d, &s.node_extra, node, deep)
    };
    // Estado lateral que se copia (valores de formularios, espacios de nombres).
    {
        let mut s = cx.s.borrow_mut();
        for (from, to) in &pairs {
            if let Some(x) = s.node_extra.get(from).cloned() {
                let mut x2 = crate::obj::NodeExtra { other_ns: x.other_ns, prefix: x.prefix, ..Default::default() };
                x2.value = x.value;
                x2.dirty_value = x.dirty_value;
                x2.checked = x.checked;
                x2.dirty_checked = x.dirty_checked;
                x2.indeterminate = x.indeterminate;
                x2.script.already_started = x.script.already_started;
                s.node_extra.insert(*to, x2);
            }
            if let Some(info) = s.docs.get(from).cloned() {
                s.docs.insert(*to, info);
            }
        }
        if let Some(o) = s.owner_doc.get(&node).copied() {
            s.owner_doc.insert(copy, o);
        }
        let d = cx.doc();
        for (_, to) in &pairs {
            if let Some(t) = d.element(*to).and_then(|e| e.template_contents) {
                s.template_of.insert(t, *to);
            }
        }
    }
    // El nodo nuevo es una raiz separada sin envoltorios: se libera si nadie lo usa.
    cx.s.borrow_mut().pending_free.push(copy);
    crate::custom::after_clone(cx, rt, &pairs, upgrade);
    Ok(copy)
}

fn clone_in(d: &mut Document, _extra: &rsm_dom::FastMap<NodeId, crate::obj::NodeExtra>, node: NodeId, deep: bool) -> (NodeId, Vec<(NodeId, NodeId)>) {
    let mut pairs = Vec::new();
    let data = match d.get(node) {
        Some(n) => n.data.clone(),
        None => NodeData::DocumentFragment,
    };
    let data = strip_template(data);
    let copy = d.create(data);
    pairs.push((node, copy));
    clone_template_contents(d, node, copy, &mut pairs);
    if deep {
        let mut stack: Vec<(NodeId, NodeId)> = vec![(node, copy)];
        while let Some((src, dst)) = stack.pop() {
            let kids: Vec<NodeId> = d.children(src).collect();
            for k in kids {
                let data = strip_template(d.get(k).map(|n| n.data.clone()).unwrap_or(NodeData::DocumentFragment));
                let c = d.create(data);
                let _ = d.append(dst, c);
                pairs.push((k, c));
                clone_template_contents(d, k, c, &mut pairs);
                stack.push((k, c));
            }
        }
    }
    (copy, pairs)
}

fn strip_template(mut data: NodeData) -> NodeData {
    if let NodeData::Element(e) = &mut data {
        e.template_contents = None;
    }
    data
}

/// El clon de una plantilla tiene su propio contenido (copia profunda del original).
fn clone_template_contents(d: &mut Document, src: NodeId, dst: NodeId, pairs: &mut Vec<(NodeId, NodeId)>) {
    let Some(content) = d.element(src).and_then(|e| e.template_contents) else { return };
    let (copy, more) = clone_in(d, &Default::default(), content, true);
    pairs.extend(more);
    if let Some(e) = d.element_mut(dst) {
        e.template_contents = Some(copy);
    }
}

/// Crea un elemento HTML (o del espacio de nombres dado) separado.
#[doc(hidden)] // interno de rsm-webapi
pub fn create_element(cx: &Cx, rt: &mut Runtime, ns: Namespace, name: &str) -> Res<NodeId> {
    check_capacity(cx, rt, 2)?;
    let mut d = cx.doc_mut();
    let mut el = Element::new(ns, name);
    if ns == Namespace::Html && name == "template" {
        let frag = d.create(NodeData::DocumentFragment);
        el.template_contents = Some(frag);
        let id = d.create(NodeData::Element(el));
        drop(d);
        cx.s.borrow_mut().template_of.insert(frag, id);
        return Ok(id);
    }
    Ok(d.create(NodeData::Element(el)))
}
