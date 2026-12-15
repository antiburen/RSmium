//! Utilidades compartidas por las pruebas: un lector minimo de marcado para montar arboles
//! y un motor ya preparado. No es un parser de HTML.
#![allow(dead_code)]

use rsm_css::*;
use rsm_dom::{Document, Element, Namespace, NodeData, NodeId};
use std::collections::HashMap;
use std::rc::Rc;

/// Monta un documento a partir de marcado sencillo: etiquetas con atributos entre comillas
/// o sin ellas, texto y cierre explicito (salvo en los elementos vacios de HTML o con `/>`).
pub fn dom(markup: &str) -> Document {
    let mut doc = Document::new();
    let mut stack = vec![doc.root()];
    let mut rest = markup;
    while !rest.is_empty() {
        let Some(open) = rest.find('<') else {
            let t = doc.create_text(rest);
            doc.append(*stack.last().unwrap(), t).unwrap();
            break;
        };
        if open > 0 {
            let t = doc.create_text(&rest[..open]);
            doc.append(*stack.last().unwrap(), t).unwrap();
        }
        let close = rest[open..].find('>').expect("etiqueta sin cerrar") + open;
        let tag = &rest[open + 1..close];
        rest = &rest[close + 1..];
        if tag.starts_with('/') {
            stack.pop();
            continue;
        }
        let self_closing = tag.ends_with('/');
        let tag = tag.trim_end_matches('/');
        let (name, attrs) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        let (ns, name) = match name.split_once(':') {
            Some(("svg", n)) => (Namespace::Svg, n),
            Some(("math", n)) => (Namespace::MathMl, n),
            _ => (Namespace::Html, name),
        };
        let node = doc.create(NodeData::Element(Element::new(ns, name)));
        let mut a = attrs.trim();
        while !a.is_empty() {
            let end = a.find(|c: char| c == '=' || c.is_whitespace()).unwrap_or(a.len());
            let key = &a[..end];
            a = a[end..].trim_start();
            let mut value = "";
            if let Some(v) = a.strip_prefix('=') {
                let v = v.trim_start();
                if let Some(q) = v.chars().next().filter(|c| *c == '"' || *c == '\'') {
                    let stop = v[1..].find(q).expect("comilla sin cerrar") + 1;
                    value = &v[1..stop];
                    a = v[stop + 1..].trim_start();
                } else {
                    let stop = v.find(char::is_whitespace).unwrap_or(v.len());
                    value = &v[..stop];
                    a = v[stop..].trim_start();
                }
            }
            doc.set_attr(node, key, value);
        }
        doc.append(*stack.last().unwrap(), node).unwrap();
        let void = ns == Namespace::Html
            && [
                "area", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "wbr",
            ]
            .contains(&name);
        if !self_closing && !void {
            stack.push(node);
        }
    }
    doc
}

pub fn by_id(doc: &Document, id: &str) -> NodeId {
    doc.element_by_id(id).unwrap_or_else(|| panic!("no hay elemento #{id}"))
}

/// Estado de elementos configurable desde las pruebas.
#[derive(Default)]
pub struct States(pub HashMap<NodeId, StateFlags>);

impl ElementState for States {
    fn state(&self, node: NodeId) -> StateFlags {
        self.0.get(&node).copied().unwrap_or_default()
    }
}

pub fn sheet(css: &str) -> Rc<StyleSheet> {
    Rc::new(StyleSheet::parse(css, ParseOptions::default()))
}

/// Motor con una hoja de autor y los estilos ya calculados.
pub fn styled(markup: &str, css: &str) -> (Document, StyleEngine) {
    let doc = dom(markup);
    let mut engine = StyleEngine::new(Device::default());
    engine.add_sheet(sheet(css), Origin::Author);
    engine.restyle(&doc, &NoState);
    (doc, engine)
}

/// Valor computado serializado de una propiedad del elemento con ese id.
pub fn value(doc: &Document, engine: &StyleEngine, id: &str, property: &str) -> String {
    let node = by_id(doc, id);
    engine.style(node).unwrap_or_else(|| panic!("#{id} no tiene estilo")).property_value(property)
}

/// Estilo de un unico `<div id=t>` hijo de `<body>` con las declaraciones dadas.
pub fn computed(declarations: &str, property: &str) -> String {
    let css = format!("#t {{ {declarations} }}");
    let (doc, engine) = styled("<html><body><div id=t></div></body></html>", &css);
    value(&doc, &engine, "t", property)
}
