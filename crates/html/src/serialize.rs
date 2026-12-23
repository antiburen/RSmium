//! Serializacion de fragmentos HTML (13.3): `innerHTML` y `outerHTML`. Iterativa: la
//! profundidad del arbol no esta limitada si lo modifican scripts.

use rsm_dom::{Document, Namespace, NodeData, NodeId, ShadowMode};

use crate::tags::N;

fn serializes_as_void(doc: &Document, id: NodeId) -> bool {
    doc.element(id).is_some_and(|e| e.namespace == Namespace::Html && N::of(&e.name.as_str()).is_void())
}

fn escape(s: &str, attr: bool, out: &mut String) {
    for c in s.chars() {
        crate::work::add(1);
        match c {
            '&' => out.push_str("&amp;"),
            '\u{A0}' => out.push_str("&nbsp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

/// Hijos a serializar: los de `template` estan en su contenido.
fn first_child(doc: &Document, id: NodeId) -> Option<NodeId> {
    let holder = doc.element(id).and_then(|e| e.template_contents).unwrap_or(id);
    doc.get(holder).and_then(|n| n.first_child())
}

fn raw_text_parent(doc: &Document, id: NodeId, scripting: bool) -> bool {
    let Some(p) = doc.get(id).and_then(|n| n.parent()) else { return false };
    let Some(e) = doc.element(p) else { return false };
    if e.namespace != Namespace::Html {
        return false;
    }
    match N::of(&e.name.as_str()) {
        N::Style | N::Script | N::Xmp | N::Iframe | N::Noembed | N::Noframes | N::Plaintext => true,
        N::Noscript => scripting,
        _ => false,
    }
}

fn open(doc: &Document, id: NodeId, scripting: bool, out: &mut String) {
    let Some(node) = doc.get(id) else { return };
    match &node.data {
        NodeData::Element(e) => {
            let name = e.name.as_str();
            out.push('<');
            out.push_str(&name);
            for a in &e.attributes {
                crate::work::add(1);
                out.push(' ');
                if let Some(p) = a.prefix {
                    out.push_str(&p.as_str());
                    out.push(':');
                }
                out.push_str(&a.name.as_str());
                out.push_str("=\"");
                escape(&a.value, true, out);
                out.push('"');
            }
            out.push('>');
        }
        NodeData::Text(t) => {
            if raw_text_parent(doc, id, scripting) {
                out.push_str(t);
            } else {
                escape(t, false, out);
            }
        }
        NodeData::Comment(c) => {
            out.push_str("<!--");
            out.push_str(c);
            out.push_str("-->");
        }
        NodeData::ProcessingInstruction { target, data } => {
            out.push_str("<?");
            out.push_str(target);
            out.push(' ');
            out.push_str(data);
            out.push_str("?>");
        }
        NodeData::Doctype { name, .. } => {
            out.push_str("<!DOCTYPE ");
            out.push_str(name);
            out.push('>');
        }
        NodeData::Document | NodeData::DocumentFragment => {}
    }
}

fn close(doc: &Document, id: NodeId, out: &mut String) {
    if let Some(e) = doc.element(id)
        && !serializes_as_void(doc, id)
    {
        out.push_str("</");
        out.push_str(&e.name.as_str());
        out.push('>');
    }
}

/// La raiz de sombra de `host` que hay que escribir como `<template shadowrootmode>`.
fn shadow_to_write(doc: &Document, host: NodeId, shadows: Option<&dyn Fn(NodeId) -> bool>) -> Option<NodeId> {
    let include = shadows?;
    doc.shadow_root(host).filter(|&r| include(r))
}

fn open_shadow(doc: &Document, root: NodeId, out: &mut String) {
    let Some(info) = doc.shadow_info(root) else { return };
    out.push_str("<template shadowrootmode=\"");
    out.push_str(if info.mode == ShadowMode::Open { "open" } else { "closed" });
    out.push('"');
    let flags = [
        (info.delegates_focus, " shadowrootdelegatesfocus=\"\""),
        (info.serializable, " shadowrootserializable=\"\""),
        (info.manual, " shadowrootslotassignment=\"manual\""),
        (info.clonable, " shadowrootclonable=\"\""),
    ];
    for (_, text) in flags.iter().filter(|f| f.0) {
        out.push_str(text);
    }
    out.push('>');
}

/// Lo que queda por escribir: un nodo, o el cierre de uno ya abierto.
enum Step {
    Node(NodeId),
    Close(NodeId),
    CloseShadow,
}

/// Apila, para escribirlos en orden, la raiz de sombra y los hijos de `id`.
fn push_contents(doc: &Document, id: NodeId, shadows: Option<&dyn Fn(NodeId) -> bool>, steps: &mut Vec<Step>, out: &mut String) {
    let start = steps.len();
    let mut child = first_child(doc, id);
    while let Some(c) = child {
        crate::work::add(1);
        steps.push(Step::Node(c));
        child = doc.get(c).and_then(|n| n.next_sibling());
    }
    steps[start..].reverse();
    if let Some(root) = shadow_to_write(doc, id, shadows) {
        open_shadow(doc, root, out);
        steps.push(Step::CloseShadow);
        let start = steps.len();
        let mut child = doc.get(root).and_then(|n| n.first_child());
        while let Some(c) = child {
            crate::work::add(1);
            steps.push(Step::Node(c));
            child = doc.get(c).and_then(|n| n.next_sibling());
        }
        steps[start..].reverse();
    }
}

fn serialize_into(doc: &Document, top: NodeId, include_self: bool, scripting: bool, shadows: Option<&dyn Fn(NodeId) -> bool>, out: &mut String) {
    if !include_self && serializes_as_void(doc, top) {
        return;
    }
    // Recorrido en preorden con pila explicita de lo pendiente.
    let mut steps = Vec::new();
    if include_self {
        steps.push(Step::Node(top));
    } else {
        push_contents(doc, top, shadows, &mut steps, out);
    }
    while let Some(step) = steps.pop() {
        crate::work::add(1);
        match step {
            Step::Node(id) => {
                open(doc, id, scripting, out);
                if doc.element(id).is_some() && !serializes_as_void(doc, id) {
                    steps.push(Step::Close(id));
                    push_contents(doc, id, shadows, &mut steps, out);
                }
            }
            Step::Close(id) => close(doc, id, out),
            Step::CloseShadow => out.push_str("</template>"),
        }
    }
}

/// `innerHTML`: serializa los hijos de `node` (o el contenido si es `<template>`).
pub fn serialize(doc: &Document, node: NodeId) -> String {
    serialize_with(doc, node, true)
}

/// Como [`serialize`] indicando si el scripting esta habilitado (afecta a `<noscript>`).
pub fn serialize_with(doc: &Document, node: NodeId, scripting: bool) -> String {
    let mut out = String::new();
    serialize_into(doc, node, false, scripting, None, &mut out);
    out
}

/// `outerHTML`: el propio nodo y sus hijos.
pub fn serialize_outer(doc: &Document, node: NodeId) -> String {
    let mut out = String::new();
    serialize_into(doc, node, true, true, None, &mut out);
    out
}

/// `getHTML`: como [`serialize`], escribiendo tambien las raices de sombra que elija `include`.
pub fn serialize_shadows(doc: &Document, node: NodeId, include: &dyn Fn(NodeId) -> bool) -> String {
    let mut out = String::new();
    serialize_into(doc, node, false, true, Some(include), &mut out);
    out
}
