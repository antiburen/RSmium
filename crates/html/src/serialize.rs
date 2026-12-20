//! Serializacion de fragmentos HTML (13.3): `innerHTML` y `outerHTML`. Iterativa: la
//! profundidad del arbol no esta limitada si lo modifican scripts.

use rsm_dom::{Document, Namespace, NodeData, NodeId};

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

fn serialize_into(doc: &Document, top: NodeId, include_self: bool, scripting: bool, out: &mut String) {
    if !include_self && serializes_as_void(doc, top) {
        return;
    }
    // Recorrido en preorden con pila explicita de nodos abiertos.
    let mut stack: Vec<NodeId> = Vec::new();
    let mut next = if include_self { Some(top) } else { first_child(doc, top) };
    if next.is_none() {
        return;
    }
    while let Some(id) = next {
        crate::work::add(1);
        open(doc, id, scripting, out);
        let child = if doc.element(id).is_some() && !serializes_as_void(doc, id) { first_child(doc, id) } else { None };
        if let Some(c) = child {
            stack.push(id);
            next = Some(c);
            continue;
        }
        close(doc, id, out);
        // Subir hasta encontrar un hermano siguiente.
        let mut cur = id;
        loop {
            if cur == top {
                return;
            }
            if let Some(s) = doc.get(cur).and_then(|n| n.next_sibling()) {
                next = Some(s);
                break;
            }
            match stack.pop() {
                Some(p) => {
                    close(doc, p, out);
                    cur = p;
                }
                None => return,
            }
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
    serialize_into(doc, node, false, scripting, &mut out);
    out
}

/// `outerHTML`: el propio nodo y sus hijos.
pub fn serialize_outer(doc: &Document, node: NodeId) -> String {
    let mut out = String::new();
    serialize_into(doc, node, true, true, &mut out);
    out
}
