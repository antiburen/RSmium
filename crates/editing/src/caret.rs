//! Las paradas del cursor: los sitios visibles distintos de un subarbol, en orden, y lo que hay
//! entre cada dos (un caracter, una imagen, un salto, el borde de un bloque). El cursor se mueve
//! y borra sobre ellas, asi los espacios que se colapsan, los `<br>` de relleno, las imagenes y
//! los limites entre bloques se tratan en un solo sitio.
//!
//! No soportado: el texto bidireccional se recorre en orden logico y los arboles de sombra no se
//! recorren.

use crate::edit::{word_left, word_right};
use crate::limits::MAX_CARET_UNITS;
use crate::point::{Point, compare, length};
use rsm_css::StyleEngine;
use rsm_css::values::{Display, Visibility, WhiteSpaceCollapse};
use rsm_dom::{Document, NodeId};
use rsm_layout::{Layout, Rect};
use rsm_text::unicode::segment::grapheme_boundaries;
use std::cmp::Ordering;

/// Lo que hay entre una parada y la siguiente.
#[derive(Clone, Copy, PartialEq, Debug)]
#[doc(hidden)] // interno de rsm-engine
pub enum Next {
    /// Un caracter o un elemento suelto (`U+FFFC`), de `start` a `end`.
    Unit {
        ch: char,
        start: Point,
        end: Point,
    },
    /// Un salto de linea (`<br>` o `\n` conservado).
    Break {
        start: Point,
        end: Point,
    },
    /// El borde entre dos bloques.
    Block,
    End,
}

#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-engine
pub struct Stop {
    pub at: Point,
    pub next: Next,
}

enum Unit {
    Text { node: NodeId, from: usize, to: usize, ch: char, collapsible: bool },
    Object(NodeId),
    Br(NodeId),
    Newline { node: NodeId, from: usize },
    Block,
}

/// El elemento no se recorre: es una pieza entera para el cursor.
fn atomic(doc: &Document, n: NodeId) -> bool {
    let Some(e) = doc.element(n) else { return false };
    matches!(
        &*e.name.as_str(),
        "img" | "input" | "select" | "textarea" | "button" | "video" | "audio" | "canvas" | "iframe" | "svg" | "embed" | "object" | "hr"
    ) || e.attr("contenteditable").is_some_and(|v| v.eq_ignore_ascii_case("false"))
        // Un componente que solo pinta su sombra (una mencion, una ficha) es una pieza.
        || doc.shadow_root(n).is_some() && doc.get(n).is_some_and(|x| x.first_child().is_none())
}

struct Collect<'a> {
    doc: &'a Document,
    styles: &'a StyleEngine,
    layout: &'a Layout,
    units: Vec<Unit>,
}

impl Collect<'_> {
    fn element(&mut self, n: NodeId, root: bool) {
        let Some(st) = self.styles.style(n) else { return };
        if st.layout.display == Display::None || self.units.len() >= MAX_CARET_UNITS {
            return;
        }
        let shown = st.inherited.visibility == Visibility::Visible;
        if !root && self.doc.element(n).is_some_and(|e| e.is_html("br")) {
            if self.layout.has_box(n) {
                self.units.push(Unit::Br(n));
            }
            return;
        }
        let block = !st.layout.display.is_inline_level() && st.layout.display != Display::Contents;
        if block {
            self.units.push(Unit::Block);
        }
        if !root && atomic(self.doc, n) {
            if shown && self.layout.has_box(n) {
                self.units.push(Unit::Object(n));
            }
        } else {
            let mut child = self.doc.get(n).and_then(|x| x.first_child());
            while let Some(c) = child {
                if self.doc.element(c).is_some() {
                    self.element(c, false);
                } else {
                    self.text(c, &st);
                }
                child = self.doc.get(c).and_then(|x| x.next_sibling());
            }
        }
        if block {
            self.units.push(Unit::Block);
        }
    }

    fn text(&mut self, n: NodeId, parent: &rsm_css::ComputedStyle) {
        let Some(t) = self.doc.get(n).and_then(|x| x.as_text()) else { return };
        if parent.inherited.visibility != Visibility::Visible || !self.layout.has_box(n) {
            return;
        }
        use WhiteSpaceCollapse as W;
        let ws = parent.text.white_space_collapse;
        let breaks = ws != W::Collapse;
        let collapse = matches!(ws, W::Collapse | W::PreserveBreaks);
        let bounds = grapheme_boundaries(t);
        for w in bounds.windows(2) {
            let (from, to) = (w[0], w[1]);
            let Some(ch) = t[from..to].chars().next() else { continue };
            if self.units.len() >= MAX_CARET_UNITS {
                return;
            }
            // `\r\n` es un solo grafema.
            if breaks && (ch == '\n' || t[from..to].ends_with('\n')) {
                self.units.push(Unit::Newline { node: n, from });
                continue;
            }
            let collapsible = collapse && matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c');
            self.units.push(Unit::Text { node: n, from, to, ch: if collapsible { ' ' } else { ch }, collapsible });
        }
    }
}

/// Quita los espacios que CSS no muestra: los repetidos y los del principio y el final de linea.
fn collapse(units: Vec<Unit>) -> Vec<Unit> {
    let mut out: Vec<Unit> = Vec::with_capacity(units.len());
    // La linea no tiene nada aun, o lo ultimo es un espacio que se colapsa.
    let (mut empty, mut space) = (true, false);
    let trim = |out: &mut Vec<Unit>| {
        if let Some(i) = out.iter().rposition(|u| !matches!(u, Unit::Block))
            && matches!(out[i], Unit::Text { collapsible: true, .. })
        {
            out.remove(i);
        }
    };
    for u in units {
        match u {
            Unit::Text { collapsible: true, .. } => {
                if empty || space {
                    continue;
                }
                space = true;
            }
            Unit::Text { .. } | Unit::Object(_) => (empty, space) = (false, false),
            Unit::Br(_) | Unit::Newline { .. } | Unit::Block => {
                if space {
                    trim(&mut out);
                }
                (empty, space) = (true, false);
            }
        }
        out.push(u);
    }
    if space {
        trim(&mut out);
    }
    out
}

/// Las paradas de un subarbol.
#[doc(hidden)] // interno de rsm-engine
pub struct Stops {
    pub root: NodeId,
    list: Vec<Stop>,
}

impl Stops {
    pub fn collect(doc: &Document, styles: &StyleEngine, layout: &Layout, root: NodeId) -> Stops {
        let mut c = Collect { doc, styles, layout, units: Vec::new() };
        c.element(root, true);
        let units = collapse(c.units);
        let mut list: Vec<Stop> = Vec::new();
        let mut line: Vec<&Unit> = Vec::new();
        let mut i = 0;
        while i <= units.len() {
            let u = units.get(i);
            i += 1;
            // Un `<br>` al final de su bloque solo da altura a la linea.
            let filler = matches!(u, Some(Unit::Br(_))) && matches!(units.get(i), None | Some(Unit::Block));
            match u {
                Some(u @ (Unit::Text { .. } | Unit::Object(_))) => line.push(u),
                Some(Unit::Br(n)) => {
                    let end = if filler { None } else { Point::before(doc, *n).zip(Point::after(doc, *n)) };
                    push_line(doc, &mut list, &line, end, Some(*n));
                    line.clear();
                }
                Some(Unit::Newline { node, from }) => {
                    let start = Point::text(doc, *node, *from);
                    let end = Some((start, Point::new(*node, start.offset + 1)));
                    if line.is_empty() {
                        list.push(Stop { at: start, next: end.map_or(Next::Block, |(start, end)| Next::Break { start, end }) });
                    } else {
                        push_line(doc, &mut list, &line, end, None);
                    }
                    line.clear();
                }
                Some(Unit::Block) | None => {
                    if !line.is_empty() {
                        push_line(doc, &mut list, &line, None, None);
                        line.clear();
                    }
                }
            }
        }
        match list.last_mut() {
            Some(last) => last.next = Next::End,
            None => list.push(Stop { at: Point::new(root, 0), next: Next::End }),
        }
        Stops { root, list }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn at(&self, i: usize) -> Point {
        self.list[i.min(self.list.len() - 1)].at
    }

    /// Caracter entre la parada `i` y la siguiente (`\n` en un salto o un borde de bloque).
    pub fn ch(&self, i: usize) -> Option<char> {
        match self.list.get(i)?.next {
            Next::Unit { ch, .. } => Some(ch),
            Next::Break { .. } | Next::Block => Some('\n'),
            Next::End => None,
        }
    }

    /// La parada que corresponde a un punto cualquiera del subarbol.
    pub fn index_of(&self, doc: &Document, p: Point) -> usize {
        let k = self.list.partition_point(|s| compare(doc, s.at, p) != Ordering::Greater).saturating_sub(1);
        let Some(next) = self.list.get(k + 1) else { return k };
        let s = self.list[k];
        if s.at == p {
            return k;
        }
        match s.next {
            Next::Unit { end, .. } | Next::Break { end, .. } if compare(doc, end, p) != Ordering::Greater => k + 1,
            // Entre dos bloques: el punto esta en el de despues.
            Next::Block => {
                let holds = |n: NodeId| n == p.node || doc.ancestors(n).any(|a| a == p.node);
                if holds(next.at.node) && !holds(s.at.node) { k + 1 } else { k }
            }
            _ => k,
        }
    }

    /// Lo que borra Retroceso (`back`) o Suprimir en la parada `i`.
    pub fn delete_range(&self, i: usize, back: bool) -> Option<(Point, Point)> {
        let i = if back { i.checked_sub(1)? } else { i };
        match self.list.get(i)?.next {
            Next::Unit { start, end, .. } | Next::Break { start, end } => Some((start, end)),
            Next::Block => Some((self.list[i].at, self.list.get(i + 1)?.at)),
            Next::End => None,
        }
    }

    /// Parada de la palabra anterior o siguiente (Ctrl+flecha).
    pub fn word(&self, i: usize, forward: bool) -> usize {
        // Solo lo cercano: una palabra no llega tan lejos.
        let from = i.saturating_sub(WORD_WINDOW);
        let to = (i + WORD_WINDOW).min(self.list.len());
        let mut text = String::new();
        let mut at = Vec::with_capacity(to - from);
        for k in from..to {
            at.push(text.len());
            if let Some(c) = self.ch(k) {
                text.push(c);
            }
        }
        let here = at.get(i - from).copied().unwrap_or(text.len());
        let byte = if forward { word_right(&text, here) } else { word_left(&text, here) };
        from + at.partition_point(|b| *b < byte).min(at.len() - 1)
    }

    /// Caja del cursor en la parada `i`, en el viewport.
    pub fn rect(&self, doc: &Document, layout: &Layout, i: usize) -> Option<Rect> {
        caret_rect(doc, layout, self.list.get(i)?.at)
    }

    /// Principio (`end` falso) o final de la linea visual de la parada `i`.
    pub fn line_edge(&self, doc: &Document, layout: &Layout, i: usize, end: bool) -> usize {
        let Some(here) = self.rect(doc, layout, i) else { return i };
        let mut j = i;
        loop {
            let (next, joined) = if end {
                (j + 1, matches!(self.list[j].next, Next::Unit { .. }))
            } else {
                let Some(p) = j.checked_sub(1) else { break };
                (p, matches!(self.list[p].next, Next::Unit { .. }))
            };
            if !joined || !self.rect(doc, layout, next).is_some_and(|r| same_line(r, here)) {
                break;
            }
            j = next;
        }
        j
    }

    /// La parada de la linea de abajo o de arriba mas cercana a la columna `x`.
    pub fn vertical(&self, doc: &Document, layout: &Layout, i: usize, x: f32, down: bool) -> Option<usize> {
        let mut line = self.rect(doc, layout, i)?;
        let mut best: Option<(f32, usize)> = None;
        let mut j = i;
        let mut steps = 0;
        loop {
            j = if down {
                j + 1
            } else {
                let Some(p) = j.checked_sub(1) else { break };
                p
            };
            steps += 1;
            if j >= self.list.len() || steps > 2 * WORD_WINDOW {
                break;
            }
            let Some(r) = self.rect(doc, layout, j) else { continue };
            let other = !same_line(r, line);
            if best.is_none() {
                if other && (r.y > line.y) == down {
                    line = r;
                } else {
                    continue;
                }
            } else if other {
                break;
            }
            let d = (r.x - x).abs();
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, j));
            }
        }
        best.map(|b| b.1)
    }

    /// La parada mas cercana a un punto del viewport: primero la linea y luego la columna.
    pub fn nearest(&self, doc: &Document, layout: &Layout, x: f32, y: f32) -> Option<usize> {
        let mut best: Option<((f32, f32), usize)> = None;
        for i in 0..self.list.len().min(MAX_HIT_STOPS) {
            let Some(r) = self.rect(doc, layout, i) else { continue };
            let d = ((r.y - y).max(y - r.bottom()).max(0.0), (r.x - x).abs());
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, i));
            }
        }
        best.map(|b| b.1)
    }
}

/// Paradas que se miran alrededor del cursor para una palabra o una linea.
const WORD_WINDOW: usize = 4096;
/// Paradas que se miden al pulsar con el raton.
const MAX_HIT_STOPS: usize = 20_000;

/// Las paradas de una linea; `end` es el salto que la termina y `br` el `<br>` que la cierra.
fn push_line(doc: &Document, list: &mut Vec<Stop>, line: &[&Unit], end: Option<(Point, Point)>, br: Option<NodeId>) {
    // El punto antes y despues de una pieza, y su caracter.
    let parts = |u: &Unit| match *u {
        Unit::Text { node, from, to, ch, .. } => Some((Point::text(doc, node, from), Point::text(doc, node, to), ch, true)),
        Unit::Object(n) => Some((Point::before(doc, n)?, Point::after(doc, n)?, '\u{fffc}', false)),
        _ => None,
    };
    let last = end.map_or(Next::Block, |(start, end)| Next::Break { start, end });
    let mut previous: Option<(Point, Point, char, bool)> = None;
    for u in line {
        let Some(p) = parts(u) else { continue };
        // Tras un texto, el cursor se queda al final de el; si no, al principio de lo que sigue.
        let at = match previous {
            Some((_, end, _, true)) => end,
            Some((_, end, _, false)) => {
                if p.3 {
                    p.0
                } else {
                    end
                }
            }
            None => p.0,
        };
        list.push(Stop { at, next: Next::Unit { ch: p.2, start: p.0, end: p.1 } });
        previous = Some(p);
    }
    let at = match previous {
        Some(p) => Some(p.1),
        None => br.and_then(|n| Point::before(doc, n)),
    };
    if let Some(at) = at {
        list.push(Stop { at, next: last });
    }
}

/// Dos cajas del cursor estan en la misma linea.
#[doc(hidden)] // interno de rsm-engine
pub fn same_line(a: Rect, b: Rect) -> bool {
    let mid = |r: Rect| r.y + r.h / 2.0;
    (mid(a) >= b.y && mid(a) <= b.bottom()) || (mid(b) >= a.y && mid(b) <= a.bottom())
}

/// Caja del cursor en un punto del DOM, en el viewport.
#[doc(hidden)] // interno de rsm-engine
pub fn caret_rect(doc: &Document, layout: &Layout, p: Point) -> Option<Rect> {
    if let Some(t) = p.position(doc) {
        return layout.caret_rect(t);
    }
    let mut child = doc.get(p.node).and_then(|x| x.first_child());
    let mut before = None;
    for _ in 0..p.offset.min(length(doc, p.node)) {
        before = child;
        child = child.and_then(|c| doc.get(c)).and_then(|x| x.next_sibling());
    }
    if let Some(r) = child.and_then(|c| layout.bounding_client_rect(c)) {
        return Some(Rect::new(r.x, r.y, 0.0, r.h));
    }
    if let Some(r) = before.and_then(|c| layout.bounding_client_rect(c)) {
        return Some(Rect::new(r.right(), r.y, 0.0, r.h));
    }
    let r = layout.bounding_client_rect(p.node)?;
    Some(Rect::new(r.x, r.y, 0.0, r.h.clamp(1.0, 40.0)))
}
