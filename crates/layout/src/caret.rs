//! Correspondencia entre posiciones del texto del DOM y coordenadas, para el cursor y la
//! seleccion. Las posiciones son bytes UTF-8 dentro del nodo de texto.

use crate::Layout;
use crate::fragment::{ItemKind, Line, LineItem};
use crate::geom::Rect;
use crate::inline::{InlineContent, Run};
use crate::tree::{NONE, Part, flag::*};
use rsm_dom::{Document, NodeId};
use rsm_text::unicode::segment::grapheme_boundaries;
use std::ops::Range;

/// Posicion dentro de un nodo de texto.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TextPosition {
    pub node: NodeId,
    pub offset: usize,
}

impl InlineContent {
    /// Posicion en el texto preparado de un byte del texto original.
    fn at_dom(&self, bx: u32, dom: usize) -> Option<u32> {
        let dom = dom as u32;
        let mut best = None;
        for (i, m) in self.map.iter().enumerate().filter(|(_, m)| m.bx == bx) {
            if m.dom > dom {
                // El byte pedido se colapso: vale el siguiente que queda.
                return best.or(Some(m.at));
            }
            let end = self.map.get(i + 1).map_or(self.text.len() as u32, |n| n.at);
            best = Some((m.at + (dom - m.dom)).min(end));
        }
        best
    }

    /// Byte del texto original que corresponde a una posicion del preparado.
    fn to_dom(&self, at: u32) -> Option<(u32, usize)> {
        let i = self.map.partition_point(|m| m.at <= at).checked_sub(1)?;
        let m = &self.map[i];
        Some((m.bx, (m.dom + (at - m.at)) as usize))
    }

    /// Texto que cubre un tramo de glifos.
    fn text_range(&self, r: &Run, glyphs: (u32, u32)) -> Range<u32> {
        if glyphs.0 >= glyphs.1 {
            return r.start..r.start;
        }
        let at = |g: u32| r.start + u32::from(self.glyphs[g as usize].cluster);
        let (first, past) = if r.rtl() {
            (at(glyphs.1 - 1), (glyphs.0 > r.glyphs.0).then(|| at(glyphs.0 - 1)))
        } else {
            (at(glyphs.0), (glyphs.1 < r.glyphs.1).then(|| at(glyphs.1)))
        };
        first..past.unwrap_or(r.end)
    }
}

impl Layout {
    /// Ancho de un tramo de glifos con la justificacion de su linea.
    pub(crate) fn advances(&self, c: &InlineContent, r: &Run, glyphs: (u32, u32), justify: f32) -> f32 {
        let g = &c.glyphs[glyphs.0 as usize..glyphs.1 as usize];
        g.iter().map(|g| g.advance + if c.is_space(r, g) { justify } else { 0.0 }).sum()
    }

    /// Grupos de caracteres de un elemento de texto: (texto, borde izquierdo, ancho).
    fn clusters(&self, c: &InlineContent, it: &LineItem, justify: f32) -> Vec<(Range<u32>, f32, f32)> {
        let ItemKind::Text { run, start, end } = it.kind else {
            return Vec::new();
        };
        let r = &c.runs[run as usize];
        let all = c.text_range(r, (start, end));
        let mut v: Vec<(u32, f32, f32)> = Vec::new();
        let mut x = it.rect.x;
        for g in &c.glyphs[start as usize..end as usize] {
            let at = r.start + u32::from(g.cluster);
            let w = g.advance + if c.is_space(r, g) { justify } else { 0.0 };
            match v.last_mut() {
                Some(l) if l.0 == at => l.2 += w,
                _ => v.push((at, x, w)),
            }
            x += w;
        }
        let n = v.len();
        (0..n)
            .map(|i| {
                let next = if r.rtl() { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < n) };
                let end = next.map_or(all.end, |j| v[j].0).max(v[i].0);
                (v[i].0..end, v[i].1, v[i].2)
            })
            .collect()
    }

    /// Coordenada horizontal de una posicion del texto preparado dentro de un elemento.
    fn x_at(&self, c: &InlineContent, it: &LineItem, justify: f32, at: u32) -> Option<f32> {
        let ItemKind::Text { run, start, end } = it.kind else {
            return None;
        };
        let r = &c.runs[run as usize];
        let range = c.text_range(r, (start, end));
        if at < range.start || at > range.end {
            return None;
        }
        if at == range.end {
            return Some(if r.rtl() { it.rect.x } else { it.rect.right() });
        }
        for (text, x, w) in self.clusters(c, it, justify) {
            if !text.contains(&at) {
                continue;
            }
            // Dentro de una ligadura se reparte el ancho entre sus grafemas.
            let s = c.text.get(text.start as usize..text.end as usize).unwrap_or("");
            let b = grapheme_boundaries(s);
            let k = b.partition_point(|p| (*p as u32) < at - text.start);
            let part = w * k as f32 / (b.len().max(2) - 1) as f32;
            return Some(if r.rtl() { x + w - part } else { x + part });
        }
        None
    }

    /// Rectangulo del cursor en una posicion de un nodo de texto, en el viewport.
    pub fn caret_rect(&self, pos: TextPosition) -> Option<Rect> {
        let b = self.tree.box_of(pos.node).filter(|&b| self.tree.b(b).part == Part::Text)?;
        let b = self.piece_at(b, pos.offset);
        // Un texto que no llega a ninguna linea (solo espacios entre bloques) no tiene donde estar.
        let host = Some(self.tree.b(b).host).filter(|&h| h != NONE)?;
        let c = self.tree.b(host).inline.as_ref()?;
        let at = c.at_dom(b, pos.offset)?;
        let mut fallback: Option<(u32, Rect)> = None;
        let g = self.geo_for(&[host]);
        for i in g.fragments(host) {
            let Some(l) = &self.frag_in(g, i).lines else {
                continue;
            };
            for line in &l.lines {
                for it in l.items_of(line).iter().filter(|k| k.bx == b) {
                    let Some(x) = self.x_at(c, it, line.justify, at) else {
                        continue;
                    };
                    let r = Rect::new(x, it.rect.y, 0.0, it.rect.h);
                    // Al final de una linea partida, el cursor va al principio de la siguiente.
                    let edge = at == line.text.end && at > line.text.start && !line.forced;
                    if edge || at == c.text.len() as u32 {
                        fallback = Some((i, r));
                        continue;
                    }
                    return Some(self.to_viewport(g, i).bounds(r));
                }
                if line.text.contains(&at) && fallback.is_none() {
                    // Espacio que cuelga al final de la linea.
                    let own = l.items_of(line).iter().rfind(|k| k.bx == b);
                    fallback = own.map(|k| (i, Rect::new(k.rect.right(), k.rect.y, 0.0, k.rect.h)));
                }
            }
        }
        fallback.map(|(i, r)| self.to_viewport(g, i).bounds(r))
    }

    /// Rectangulos de un intervalo de un nodo de texto, uno por linea y tramo.
    pub fn range_rects(&self, node: NodeId, range: Range<usize>) -> Vec<Rect> {
        let mut out = Vec::new();
        let Some(b) = self.tree.box_of(node).filter(|&b| self.tree.b(b).part == Part::Text) else {
            return out;
        };
        if let Some(l) = self.tree.letters.get(&b) {
            self.piece_rects(l.piece, range.clone(), &mut out);
        }
        self.piece_rects(b, range, &mut out);
        out
    }

    /// La caja que tiene un byte de un texto: la suya o la de su primera letra.
    fn piece_at(&self, b: u32, offset: usize) -> u32 {
        let Some(l) = self.tree.letters.get(&b) else { return b };
        let host = self.tree.b(b).host;
        let rest = (host != NONE).then(|| self.tree.b(host).inline.as_ref()).flatten();
        let first = rest.and_then(|c| c.map.iter().find(|m| m.bx == b));
        if first.is_none_or(|m| offset < m.dom as usize) { l.piece } else { b }
    }

    fn piece_rects(&self, b: u32, range: Range<usize>, out: &mut Vec<Rect>) {
        // Un texto que no llega a ninguna linea (solo espacios entre bloques) no tiene donde estar.
        let Some(host) = Some(self.tree.b(b).host).filter(|&h| h != NONE) else {
            return;
        };
        let Some(c) = self.tree.b(host).inline.as_ref() else {
            return;
        };
        let (Some(from), Some(to)) = (c.at_dom(b, range.start), c.at_dom(b, range.end)) else {
            return;
        };
        let g = self.geo_for(&[host]);
        for i in g.fragments(host) {
            let Some(l) = &self.frag_in(g, i).lines else {
                continue;
            };
            let m = self.to_viewport(g, i);
            for line in &l.lines {
                for it in l.items_of(line).iter().filter(|k| k.bx == b) {
                    let ItemKind::Text { run, start, end } = it.kind else {
                        continue;
                    };
                    let t = c.text_range(&c.runs[run as usize], (start, end));
                    let (s, e) = (from.max(t.start), to.min(t.end));
                    if s >= e {
                        continue;
                    }
                    let x = |at| self.x_at(c, it, line.justify, at);
                    if let (Some(a), Some(z)) = (x(s), x(e)) {
                        let r = Rect::new(a.min(z), it.rect.y, (a - z).abs(), it.rect.h);
                        out.push(m.bounds(r));
                    }
                }
            }
        }
    }

    /// Posicion del texto mas cercana a un punto del viewport, dentro de lo que hay debajo.
    pub fn position_at(&self, doc: &Document, x: f32, y: f32) -> Option<TextPosition> {
        let hit = self.hit_test(x, y)?;
        let g = self.geo();
        // Se busca en el bloque apuntado y, si no tiene texto, en los que lo contienen.
        let mut b = self.tree.box_of(hit.node)?;
        while b != NONE {
            let mut x_box = b;
            if self.tree.b(b).is(INLINE_LEVEL) && self.tree.b(b).host != NONE {
                x_box = self.tree.b(b).host;
            }
            if let Some(i) = g.fragments(x_box).next()
                && let Some(p) = self.nearest(doc, i, (x, y))
            {
                return Some(p);
            }
            b = self.tree.b(x_box).host;
        }
        None
    }

    fn nearest(&self, doc: &Document, top: u32, p: (f32, f32)) -> Option<TextPosition> {
        let g = self.geo();
        // (distancia vertical, horizontal) del mejor elemento de texto.
        type Best<'a> = ((f32, f32), u32, &'a Line, &'a LineItem, f32);
        let mut best: Option<Best> = None;
        for i in top..g.subtree_end(top) {
            let f = self.frag(i);
            let Some(l) = &f.lines else { continue };
            let Some(m) = self.to_viewport(g, i).inverse() else {
                continue;
            };
            let (x, y) = m.apply(p.0, p.1);
            for line in &l.lines {
                let dy = (line.rect.y - y).max(y - line.rect.bottom()).max(0.0);
                if best.as_ref().is_some_and(|b| b.0.0 < dy) {
                    continue;
                }
                for it in l.items_of(line) {
                    let text = matches!(it.kind, ItemKind::Text { .. });
                    let b = self.tree.b(it.bx);
                    // La primera letra de un texto tambien; la de un `::before`, no.
                    let letter = b.part == Part::FirstLetter && b.node.is_some_and(|n| doc.get(n).is_some_and(|n| n.as_text().is_some()));
                    if !text || (b.part != Part::Text && !letter) {
                        continue;
                    }
                    let d = (dy, (it.rect.x - x).max(x - it.rect.right()).max(0.0));
                    if best.as_ref().is_none_or(|b| d < b.0) {
                        best = Some((d, i, line, it, x));
                    }
                }
            }
        }
        let (_, i, line, it, x) = best?;
        let host = self.frag(i).bx;
        let c = self.tree.b(host).inline.as_ref()?;
        let ItemKind::Text { run, start, end } = it.kind else {
            return None;
        };
        let r = &c.runs[run as usize];
        let range = c.text_range(r, (start, end));
        let mut at = if (x < it.rect.x) != r.rtl() { range.start } else { range.end };
        for (text, left, w) in self.clusters(c, it, line.justify) {
            if x < left || x >= left + w {
                continue;
            }
            let s = c.text.get(text.start as usize..text.end as usize).unwrap_or("");
            let b = grapheme_boundaries(s);
            let n = (b.len().max(2) - 1) as f32;
            let k = if r.rtl() { left + w - x } else { x - left } / w.max(1e-6) * n;
            let k = (k.round().max(0.0) as usize).min(b.len() - 1);
            at = text.start + b[k] as u32;
            break;
        }
        // El final del tramo puede pertenecer al mapa del nodo siguiente.
        let (bx, offset) = match c.to_dom(at).filter(|d| d.0 == it.bx) {
            Some(d) => d,
            None => {
                let (bx, o) = c.to_dom(at.checked_sub(1)?)?;
                let mut o = o + 1;
                let len = self.tree.b(bx).node.and_then(|n| doc.get(n)?.as_text().map(str::len));
                o = o.min(len.unwrap_or(o));
                (bx, o)
            }
        };
        let node = self.tree.b(bx).node?;
        let text = doc.get(node)?.as_text()?;
        let mut offset = offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset += 1;
        }
        Some(TextPosition { node, offset })
    }
}
