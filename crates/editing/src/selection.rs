//! Seleccion del documento (entre dos puntos del DOM, los que ven los scripts) y busqueda en la
//! pagina.

use crate::limits::{MAX_COPY, MAX_MATCHES};
use crate::point::{Point, compare};
use rsm_css::StyleEngine;
use rsm_css::values::{Display, UserSelect, Visibility, WhiteSpaceCollapse};
use rsm_dom::{Document, NodeId};
use rsm_layout::TextPosition;
use std::ops::Range;

/// Trozos de nodos de texto, en orden de documento.
#[doc(hidden)] // interno de rsm-engine
pub type Ranges = Vec<(NodeId, Range<usize>)>;

#[derive(Clone, Copy, PartialEq, Debug)]
#[doc(hidden)] // interno de rsm-engine
pub struct Selection {
    pub anchor: Point,
    pub focus: Point,
}

/// Ancestro mas cercano que no es una caja en linea.
fn block_of(doc: &Document, styles: &StyleEngine, n: NodeId) -> Option<NodeId> {
    doc.ancestors(n).take(512).find(|a| styles.style(*a).is_none_or(|s| s.layout.display != Display::Inline))
}

/// El texto del nodo se muestra.
fn shown(doc: &Document, styles: &StyleEngine, n: NodeId) -> bool {
    let parent = doc.get(n).and_then(|x| x.parent());
    parent.and_then(|p| styles.style(p)).is_some_and(|s| s.inherited.visibility == Visibility::Visible && s.layout.display != Display::None)
}

/// `n` es un `<br>` que se ve.
fn breaks(doc: &Document, styles: &StyleEngine, n: NodeId) -> bool {
    doc.element(n).is_some_and(|e| e.is_html("br"))
        && styles.style(n).is_some_and(|s| s.inherited.visibility == Visibility::Visible)
        && !std::iter::once(n).chain(doc.ancestors(n)).take(512).any(|a| styles.style(a).is_some_and(|s| s.layout.display == Display::None))
}

/// `n` es un elemento que se ve sin texto: un `<br>`, una imagen o un control.
fn replaced(doc: &Document, n: NodeId) -> bool {
    doc.element(n).is_some_and(|e| ["br", "img", "input", "textarea", "select", "button", "video", "canvas", "iframe"].iter().any(|t| e.is_html(t)))
}

/// Detras de `n`, hasta el final de su bloque, no hay nada que ver: es el `<br>` que solo sujeta
/// la linea.
fn ends_block(doc: &Document, styles: &StyleEngine, n: NodeId) -> bool {
    let block = block_of(doc, styles, n);
    let content = |x: NodeId| match doc.get(x).and_then(|y| y.as_text()) {
        Some(t) => !t.trim_ascii().is_empty(),
        None => replaced(doc, x),
    };
    let mut x = n;
    for _ in 0..512 {
        let mut next = doc.get(x).and_then(|y| y.next_sibling());
        while let Some(s) = next {
            if content(s) || doc.descendants(s).take(512).any(content) {
                return false;
            }
            next = doc.get(s).and_then(|y| y.next_sibling());
        }
        match doc.get(x).and_then(|y| y.parent()) {
            Some(p) if Some(p) != block => x = p,
            _ => break,
        }
    }
    true
}

/// El `<p>` de bloque que contiene a `n`: como Chrome, al salir de el se deja una linea en blanco.
fn paragraph_of(doc: &Document, styles: &StyleEngine, n: NodeId) -> Option<NodeId> {
    doc.ancestors(n).take(512).find(|&a| {
        doc.element(a).is_some_and(|e| e.is_html("p")) && styles.style(a).is_some_and(|s| !matches!(s.layout.display, Display::Inline | Display::InlineBlock))
    })
}

/// Acaba la linea de lo copiado: sin los espacios que se colapsan y con un salto, si no lo tiene.
fn end_line(out: &mut String, collapsed: bool) {
    while collapsed && out.ends_with(' ') {
        out.pop();
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

/// Lo seleccionado sigue mas alla del final del bloque `b`: no contiene el extremo `end` y, como en
/// Chrome, detras hay algo que se ve y se puede seleccionar (`end` es el nodo del extremo).
fn goes_on(doc: &Document, styles: &StyleEngine, b: NodeId, end: NodeId) -> bool {
    let up = |n: NodeId| std::iter::once(n).chain(doc.ancestors(n)).take(512);
    let seen = |n: NodeId| {
        let text = doc.get(n).and_then(|x| x.as_text());
        let owner = if text.is_some() { doc.get(n).and_then(|x| x.parent()) } else { Some(n) };
        text.map_or_else(|| replaced(doc, n), |t| !t.trim_ascii().is_empty())
            && owner.and_then(|x| styles.style(x)).is_some_and(|s| s.inherited.visibility == Visibility::Visible && s.misc.user_select != UserSelect::None)
            && !up(n).any(|a| styles.style(a).is_some_and(|s| s.layout.display == Display::None))
    };
    // No se mira fuera de lo que contiene a la vez el bloque y el extremo.
    let Some(limit) = up(end).find(|&a| up(b).any(|x| x == a)) else { return false };
    limit != b
        && !up(end).any(|a| a == b)
        && std::iter::successors(following(doc, b), |&n| doc.children(n).next().or_else(|| following(doc, n)))
            .take(512)
            .take_while(|&n| up(n).any(|a| a == limit))
            .any(seen)
}

/// El `display` de `n`, si es un elemento que se pinta.
fn display_of(doc: &Document, styles: &StyleEngine, n: NodeId) -> Option<Display> {
    doc.element(n)?;
    let gone = std::iter::once(n).chain(doc.ancestors(n)).take(512).any(|a| styles.style(a).is_some_and(|s| s.layout.display == Display::None));
    styles.style(n).map(|s| s.layout.display).filter(|_| !gone)
}

/// La celda que hay antes de la celda `n` en su fila.
fn previous_cell(doc: &Document, styles: &StyleEngine, n: NodeId) -> Option<NodeId> {
    std::iter::successors(doc.get(n)?.prev_sibling(), |&x| doc.get(x)?.prev_sibling())
        .take(512)
        .find(|&x| display_of(doc, styles, x) == Some(Display::TableCell))
}

/// El nodo siguiente a `n` y a todo lo que contiene.
fn following(doc: &Document, mut n: NodeId) -> Option<NodeId> {
    loop {
        let node = doc.get(n)?;
        if let Some(s) = node.next_sibling() {
            return Some(s);
        }
        n = node.parent()?;
    }
}

/// El primer nodo de texto que empieza en `p` o despues (el propio, si `p` esta en un texto).
fn node_at(doc: &Document, p: Point) -> Option<NodeId> {
    if doc.get(p.node)?.as_text().is_some() {
        return Some(p.node);
    }
    doc.children(p.node).nth(p.offset as usize).or_else(|| following(doc, p.node))
}

impl Selection {
    pub fn caret(p: Point) -> Self {
        Self { anchor: p, focus: p }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }

    /// Los dos extremos en orden de documento.
    pub fn ordered(&self, doc: &Document) -> (Point, Point) {
        let (a, f) = (self.anchor, self.focus);
        if compare(doc, a, f) == std::cmp::Ordering::Greater { (f, a) } else { (a, f) }
    }

    pub fn ranges(&self, doc: &Document) -> Ranges {
        let mut out = Vec::new();
        let nodes = self.nodes(doc);
        if nodes.is_empty() {
            return out;
        }
        let (a, z) = self.ordered(doc);
        for x in nodes {
            if let Some(t) = doc.get(x).and_then(|y| y.as_text()) {
                let from = if x == a.node { a.position(doc).map_or(0, |p| p.offset) } else { 0 };
                let to = if x == z.node { z.position(doc).map_or(t.len(), |p| p.offset) } else { t.len() };
                if from < to {
                    out.push((x, from..to));
                }
            }
        }
        out
    }

    /// Los nodos que empiezan dentro de lo seleccionado, y los de los extremos, en orden de
    /// documento.
    pub fn nodes(&self, doc: &Document) -> Vec<NodeId> {
        let mut out = Vec::new();
        if self.is_empty() || !self.anchor.valid(doc) || !self.focus.valid(doc) {
            return out;
        }
        let (a, z) = self.ordered(doc);
        // De un arbol a otro (el documento y una sombra) no hay recorrido: nada.
        if doc.root_of(a.node) != doc.root_of(z.node) {
            return out;
        }
        let Some(first) = node_at(doc, a) else { return out };
        let inside = doc.get(z.node).is_some_and(|n| n.as_text().is_some());
        // El primer nodo que ya no entra.
        let stop = if inside { following(doc, z.node) } else { node_at(doc, z) };
        let mut n = Some(first);
        while let Some(x) = n {
            if Some(x) == stop {
                break;
            }
            out.push(x);
            n = doc.get(x).and_then(|y| y.first_child()).or_else(|| following(doc, x));
        }
        out
    }

    /// Texto seleccionado, con un salto de linea entre bloques y una linea en blanco tras cada `<p>`.
    pub fn text(&self, doc: &Document, styles: &StyleEngine) -> String {
        let mut out = String::new();
        let mut block = None;
        // El `<p>` de lo ultimo escrito, y si sus espacios se colapsan.
        let (mut paragraph, mut collapsed) = (None, true);
        // Lo ultimo escrito es el salto de un `<br>` que solo sujeta su linea.
        let mut holds = false;
        // Ya se ha pasado por algun texto que se ve: desde ahi las celdas se separan.
        let mut texts = false;
        let ranges = self.ranges(doc);
        let mut ranges = ranges.iter().peekable();
        // Los nodos de texto van con su trozo; los `<br>` de en medio, como salto de linea.
        for n in self.nodes(doc) {
            if breaks(doc, styles, n) && out.len() < MAX_COPY {
                let p = paragraph_of(doc, styles, n);
                if paragraph.is_some() && paragraph != p {
                    end_line(&mut out, collapsed);
                    out.push('\n');
                }
                paragraph = p;
                if block_of(doc, styles, n) != block && block.is_some() && !out.ends_with('\n') {
                    out.push('\n');
                }
                block = block_of(doc, styles, n);
                out.push('\n');
                holds = ends_block(doc, styles, n);
                continue;
            }
            // Tablas, como Chrome: cada fila en su linea y un tabulador entre sus celdas, salvo tras
            // un salto (una celda vacia al empezar la fila, o un bloque al final de la anterior).
            match display_of(doc, styles, n) {
                Some(Display::Table | Display::TableRow) => {
                    end_line(&mut out, collapsed);
                    block = Some(n);
                }
                Some(Display::TableCell) => {
                    if let Some(prev) = previous_cell(doc, styles, n) {
                        if block.is_some_and(|b| b != prev && Some(b) != doc.get(n).and_then(|x| x.parent())) {
                            end_line(&mut out, collapsed);
                        }
                        if paragraph.is_some() && paragraph != paragraph_of(doc, styles, n) {
                            end_line(&mut out, collapsed);
                            out.push('\n');
                            paragraph = None;
                        }
                        while collapsed && out.ends_with(' ') {
                            out.pop();
                        }
                        if texts && !out.ends_with('\n') && out.len() < MAX_COPY {
                            out.push('\t');
                        }
                    }
                    block = Some(n);
                }
                _ => {}
            }
            texts |= doc.get(n).and_then(|x| x.as_text()).is_some_and(|t| !t.trim_ascii().is_empty()) && shown(doc, styles, n);
            let Some((_, r)) = ranges.next_if(|(x, _)| *x == n) else { continue };
            let Some(t) = doc.get(n).and_then(|x| x.as_text()).and_then(|t| t.get(r.clone())) else { continue };
            let parent = doc.get(n).and_then(|x| x.parent());
            let Some(st) = parent.and_then(|p| styles.style(p)) else { continue };
            // Como Chrome, lo que no se ve no se copia.
            let gone = doc.ancestors(n).take(512).any(|a| styles.style(a).is_some_and(|s| s.layout.display == Display::None));
            if gone || st.inherited.visibility != Visibility::Visible || st.misc.user_select == UserSelect::None || out.len() + t.len() > MAX_COPY {
                continue;
            }
            let collapse = st.text.white_space_collapse == WhiteSpaceCollapse::Collapse;
            let b = block_of(doc, styles, n);
            // El blanco entre bloques no se ve: ni se copia ni separa nada.
            if collapse && block.is_some() && block != b && t.trim_ascii().is_empty() {
                continue;
            }
            holds &= t.trim_ascii().is_empty();
            let p = paragraph_of(doc, styles, n);
            if paragraph.is_some() && paragraph != p {
                end_line(&mut out, collapsed);
                out.push('\n');
            }
            if block.is_some() && block != b {
                end_line(&mut out, collapsed);
            }
            (paragraph, collapsed, block) = (p, collapse, b);
            if collapse {
                let mut space = out.ends_with([' ', '\n', '\t']) || out.is_empty();
                for c in t.chars() {
                    let w = c.is_ascii_whitespace();
                    if !(w && space) {
                        out.push(if w { ' ' } else { c });
                    }
                    space = w;
                }
            } else {
                out.push_str(t);
            }
        }
        // Como Chrome, al final de lo copiado ese `<br>` no anade linea.
        if holds && out.ends_with('\n') {
            out.pop();
        }
        // Y si se sigue mas alla del ultimo bloque, su salto (y el de su parrafo) si salen.
        let end = self.ordered(doc).1.node;
        if let Some(b) = block
            && goes_on(doc, styles, b, end)
        {
            end_line(&mut out, collapsed);
            if paragraph.is_some_and(|p| goes_on(doc, styles, p, end)) {
                out.push('\n');
            }
        }
        out.trim_end_matches(' ').to_string()
    }
}

/// Primera o ultima posicion de texto visible del documento.
#[doc(hidden)] // interno de rsm-engine
pub fn edge(doc: &Document, styles: &StyleEngine, last: bool) -> Option<TextPosition> {
    let mut found = None;
    for n in doc.descendants(doc.root()) {
        if let Some(t) = doc.get(n).and_then(|x| x.as_text())
            && shown(doc, styles, n)
        {
            found = Some(TextPosition { node: n, offset: if last { t.len() } else { 0 } });
            if !last {
                break;
            }
        }
    }
    found
}

#[derive(Default)]
#[doc(hidden)] // interno de rsm-engine
pub struct Find {
    query: String,
    case: bool,
    matches: Vec<Ranges>,
    pub active: Option<usize>,
}

impl Find {
    pub fn count(&self) -> usize {
        self.matches.len()
    }

    pub fn get(&self, i: usize) -> Option<&Ranges> {
        self.matches.get(i)
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn same(&self, query: &str, case: bool) -> bool {
        self.query == query && self.case == case && !self.matches.is_empty()
    }

    /// Coincidencias que se resaltan: las mas cercanas a la activa.
    pub fn marks(&self) -> impl Iterator<Item = (&Ranges, bool)> {
        let a = self.active.unwrap_or(0);
        let from = a.saturating_sub(500);
        self.matches.iter().enumerate().skip(from).take(1000).map(move |(i, m)| (m, Some(i) == self.active))
    }

    /// Busca en el texto visible, sin distinguir entre clases de espacios.
    pub fn search(&mut self, doc: &Document, styles: &StyleEngine, query: &str, case: bool) {
        self.clear();
        (self.query, self.case) = (query.to_string(), case);
        let fold = |c: char, out: &mut Vec<char>| {
            if case {
                out.push(c);
            } else {
                out.extend(c.to_lowercase());
            }
        };
        let mut needle = Vec::new();
        let mut gap = true;
        for c in query.chars() {
            let w = c.is_whitespace();
            if !(w && gap) {
                fold(if w { ' ' } else { c }, &mut needle);
            }
            gap = w;
        }
        while needle.last() == Some(&' ') && needle.len() > 1 {
            needle.pop();
        }
        if needle.is_empty() {
            return;
        }
        // Texto plegado y, por cada caracter, de donde sale: (nodo, byte inicial, byte final).
        let mut hay: Vec<char> = Vec::new();
        let mut from: Vec<(u32, u32, u32)> = Vec::new();
        let mut nodes: Vec<NodeId> = Vec::new();
        let mut block = None;
        let mut space = true;
        for n in doc.descendants(doc.root()) {
            let Some(t) = doc.get(n).and_then(|x| x.as_text()) else { continue };
            if !shown(doc, styles, n) {
                continue;
            }
            let b = block_of(doc, styles, n);
            if b != block {
                // Nada coincide a caballo entre dos bloques.
                hay.push('\n');
                from.push((u32::MAX, 0, 0));
                (block, space) = (b, true);
            }
            let id = nodes.len() as u32;
            nodes.push(n);
            for (i, c) in t.char_indices() {
                let w = c.is_whitespace();
                if w && space {
                    continue;
                }
                space = w;
                let len = hay.len();
                fold(if w { ' ' } else { c }, &mut hay);
                from.resize(hay.len(), (id, i as u32, (i + c.len_utf8()) as u32));
                debug_assert!(hay.len() > len || !w);
            }
        }
        let mut i = 0;
        while i + needle.len() <= hay.len() && self.matches.len() < MAX_MATCHES {
            if hay[i] != needle[0] || hay[i..i + needle.len()] != needle[..] {
                i += 1;
                continue;
            }
            let mut m: Ranges = Vec::new();
            for &(id, a, z) in &from[i..i + needle.len()] {
                let Some(&node) = nodes.get(id as usize) else { continue };
                match m.last_mut() {
                    Some(l) if l.0 == node => l.1.end = z as usize,
                    _ => m.push((node, a as usize..z as usize)),
                }
            }
            self.matches.push(m);
            i += needle.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_css::{Device, NoState};

    fn setup(html: &str) -> (Document, StyleEngine) {
        let doc = rsm_html::parse_document(html, rsm_html::ParserOptions::default());
        let mut s = StyleEngine::new(Device::default());
        s.restyle(&doc, &NoState);
        (doc, s)
    }

    #[test]
    fn finds_across_inline_elements_only() {
        let (doc, s) = setup("<p>Hola  <b>Mun</b>do</p><p>hola</p><div>mun</div><div>do</div><script>hola mundo</script><p hidden>hola mundo");
        let mut f = Find::default();
        f.search(&doc, &s, "hola MUNDO", false);
        assert_eq!(f.count(), 1);
        assert_eq!(f.get(0).unwrap().len(), 3);
        f.search(&doc, &s, "hola", false);
        assert_eq!(f.count(), 2);
        f.search(&doc, &s, "hola", true);
        assert_eq!(f.count(), 1);
        f.search(&doc, &s, "   ", false);
        assert_eq!(f.count(), 0);
    }

    #[test]
    fn selection_text() {
        let (doc, s) = setup("<p>uno <i>dos</i></p><p>tres\n cuatro</p>");
        let a = edge(&doc, &s, false).unwrap();
        let z = edge(&doc, &s, true).unwrap();
        let point = |p: TextPosition| Point::from_position(&doc, p);
        let sel = Selection { anchor: point(z), focus: point(TextPosition { offset: 1, ..a }) };
        assert_eq!(sel.text(&doc, &s), "no dos\n\ntres cuatro");
        let ranges = sel.ranges(&doc);
        assert_eq!((ranges.len(), ranges[0].clone()), (3, (a.node, 1..4)));
        // Con extremos entre elementos: los dos parrafos enteros.
        let body = doc.descendants(doc.root()).find(|n| doc.element(*n).is_some_and(|e| e.is_html("body"))).unwrap();
        let all = Selection { anchor: Point::new(body, 0), focus: Point::new(body, 2) };
        assert_eq!(all.text(&doc, &s), "uno dos\n\ntres cuatro");
    }
}
