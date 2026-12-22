//! Puntos frontera del DOM, que son los de la seleccion que ven los scripts: un nodo y un
//! desplazamiento (unidades UTF-16 en un texto, numero de hijo en lo demas). Y su orden.

use rsm_dom::{Document, NodeId};
use rsm_layout::TextPosition;
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-engine
pub struct Point {
    pub node: NodeId,
    pub offset: u32,
}

impl Point {
    pub fn new(node: NodeId, offset: u32) -> Self {
        Self { node, offset }
    }

    /// El punto del byte `byte` del nodo de texto `node`.
    pub fn text(doc: &Document, node: NodeId, byte: usize) -> Self {
        let t = doc.get(node).and_then(|n| n.as_text()).unwrap_or("");
        let offset = t.char_indices().take_while(|(i, _)| *i < byte).map(|(_, c)| c.len_utf16() as u32).sum();
        Self { node, offset }
    }

    pub fn from_position(doc: &Document, p: TextPosition) -> Self {
        Self::text(doc, p.node, p.offset)
    }

    /// La posicion en bytes, si el punto esta en un texto.
    pub fn position(self, doc: &Document) -> Option<TextPosition> {
        let t = doc.get(self.node)?.as_text()?;
        Some(TextPosition { node: self.node, offset: byte_of(t, self.offset) })
    }

    /// El punto justo antes de `n` en su padre.
    pub fn before(doc: &Document, n: NodeId) -> Option<Self> {
        let parent = doc.get(n)?.parent()?;
        Some(Self { node: parent, offset: index_of(doc, n) })
    }

    pub fn after(doc: &Document, n: NodeId) -> Option<Self> {
        Self::before(doc, n).map(|p| Self { offset: p.offset + 1, ..p })
    }

    /// El nodo sigue en el documento y el desplazamiento cabe en el.
    pub fn valid(self, doc: &Document) -> bool {
        doc.get(self.node).is_some() && doc.is_connected(self.node) && self.offset <= length(doc, self.node)
    }
}

/// Byte del texto que corresponde a `units` unidades UTF-16 (en limite de caracter).
#[doc(hidden)] // interno de rsm-engine
pub fn byte_of(t: &str, units: u32) -> usize {
    let mut seen = 0;
    for (i, c) in t.char_indices() {
        if seen >= units {
            return i;
        }
        seen += c.len_utf16() as u32;
    }
    t.len()
}

/// Longitud de un nodo para sus puntos.
#[doc(hidden)] // interno de rsm-engine
pub fn length(doc: &Document, n: NodeId) -> u32 {
    match doc.get(n).and_then(|x| x.as_text()) {
        Some(t) => t.chars().map(|c| c.len_utf16() as u32).sum(),
        None => doc.children(n).count() as u32,
    }
}

/// Numero de hijo de `n` en su padre.
#[doc(hidden)] // interno de rsm-engine
pub fn index_of(doc: &Document, n: NodeId) -> u32 {
    let mut i = 0;
    let mut cur = doc.get(n).and_then(|x| x.prev_sibling());
    while let Some(c) = cur {
        i += 1;
        cur = doc.get(c).and_then(|x| x.prev_sibling());
    }
    i
}

/// Camino desde la raiz: el numero de hijo de cada paso y, al final, el desplazamiento.
fn path(doc: &Document, p: Point) -> Vec<u32> {
    let mut out = vec![p.offset];
    let mut n = p.node;
    while doc.get(n).and_then(|x| x.parent()).is_some() {
        out.push(index_of(doc, n));
        n = doc.get(n).and_then(|x| x.parent()).unwrap_or(n);
    }
    out.reverse();
    out
}

/// Orden de dos puntos del mismo arbol.
#[doc(hidden)] // interno de rsm-engine
pub fn compare(doc: &Document, a: Point, b: Point) -> Ordering {
    if a.node == b.node {
        return a.offset.cmp(&b.offset);
    }
    path(doc, a).cmp(&path(doc, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_points_and_converts_utf16() {
        let doc = rsm_html::parse_document("<div>a\u{1F600}b<i>cd</i>e</div>", rsm_html::ParserOptions::default());
        let text = |s: &str| doc.descendants(doc.root()).find(|n| doc.get(*n).and_then(|x| x.as_text()) == Some(s)).unwrap();
        let (a, cd, e) = (text("a\u{1F600}b"), text("cd"), text("e"));
        assert_eq!(Point::text(&doc, a, 5).offset, 3);
        assert_eq!(Point::new(a, 3).position(&doc).unwrap().offset, 5);
        assert_eq!(length(&doc, a), 4);
        let div = doc.get(a).unwrap().parent().unwrap();
        let i = doc.get(cd).unwrap().parent().unwrap();
        assert_eq!(Point::before(&doc, i), Some(Point::new(div, 1)));
        let order = [Point::new(a, 4), Point::new(div, 1), Point::new(cd, 0), Point::new(cd, 2), Point::new(div, 2), Point::new(e, 0)];
        for w in order.windows(2) {
            assert_eq!(compare(&doc, w[0], w[1]), Ordering::Less, "{w:?}");
            assert_eq!(compare(&doc, w[1], w[0]), Ordering::Greater, "{w:?}");
        }
    }
}
