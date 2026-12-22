//! Colocacion del texto de SVG: cada grupo de glifos con su posicion, giro y avance. La usan el
//! pintado, la punteria, las cajas y las medidas que piden los scripts, para que coincidan.
//!
//! No soportado: `textPath` (no se dibuja ni se mide), `baseline-shift`, texto vertical y el trazo
//! de los glifos.

use super::hit::within;
use super::{MAX_DEPTH, Renderer, State, baseline_offset};
use rsm_css::values::{Direction, WhiteSpaceCollapse};
use rsm_dom::{Namespace, NodeId};
use rsm_gfx::{Color, Paint, Point, Rect, Transform};
use rsm_text::{ShapedRun, TextStyle, VMetrics};
use std::ops::Range;
use std::rc::Rc;

/// Caracteres de un `<text>` y valores de una lista de posiciones como maximo.
const MAX_CHARS: usize = 1 << 16;

/// Grupo de glifos que no se puede partir (normalmente, un caracter).
pub(super) struct Cluster {
    run: Rc<ShapedRun>,
    glyphs: Range<usize>,
    /// Caracteres que cubre.
    chars: Range<usize>,
    /// Punto de alineacion (linea base pedida, antes de `dominant-baseline`).
    x: f32,
    y: f32,
    advance: f32,
    /// Escala horizontal de `lengthAdjust="spacingAndGlyphs"`.
    scale: f32,
    /// Grados.
    rotate: f32,
    element: usize,
}

struct Element {
    node: NodeId,
    state: State,
    /// Metricas de su primera fuente: las celdas no cambian de alto con las de reserva.
    metrics: VMetrics,
    parent: usize,
    chars: Range<usize>,
    x: Vec<f32>,
    y: Vec<f32>,
    dx: Vec<f32>,
    dy: Vec<f32>,
    rotate: Vec<f32>,
    length: Option<f32>,
    stretch: bool,
    preserve: bool,
    rtl: bool,
}

pub(super) struct TextLayout {
    clusters: Vec<Cluster>,
    elements: Vec<Element>,
    /// Caracter y elemento que lo contiene.
    chars: Vec<(char, usize, bool)>,
}

/// Un caracter para los scripts, en unidades UTF-16.
pub(crate) struct CharBox {
    pub start: Point,
    pub end: Point,
    pub extent: Rect,
    pub rotate: f32,
    pub advance: f32,
    /// Segunda unidad de un par sustituto: repite la anterior.
    pub trailing: bool,
}

impl Cluster {
    /// Punto local (relativo al de alineacion, sin girar) en coordenadas del texto.
    fn world(&self, lx: f32, ly: f32) -> Point {
        if self.rotate == 0.0 {
            return Point::new(self.x + lx, self.y + ly);
        }
        let (s, c) = self.rotate.to_radians().sin_cos();
        Point::new(self.x + c * lx - s * ly, self.y + s * lx + c * ly)
    }

    fn width(&self) -> f32 {
        self.advance * self.scale
    }

    /// Esquinas de la celda entre `from` y `from + w`, con la linea base bajada `shift`.
    fn quad(&self, m: &VMetrics, shift: f32, from: f32, w: f32) -> [Point; 4] {
        let (top, bottom) = (shift - m.ascent, shift + m.descent);
        [self.world(from, top), self.world(from + w, top), self.world(from + w, bottom), self.world(from, bottom)]
    }
}

fn bounds(pts: &[Point]) -> Rect {
    let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in pts {
        b = (b.0.min(p.x), b.1.min(p.y), b.2.max(p.x), b.3.max(p.y));
    }
    Rect::new(b.0, b.1, (b.2 - b.0).max(0.0), (b.3 - b.1).max(0.0))
}

impl TextLayout {
    fn shift(&self, c: &Cluster) -> f32 {
        let e = &self.elements[c.element];
        baseline_offset(e.state.baseline, &e.metrics)
    }

    fn quad(&self, c: &Cluster, from: f32, w: f32) -> [Point; 4] {
        c.quad(&self.elements[c.element].metrics, self.shift(c), from, w)
    }

    fn range_of(&self, node: NodeId) -> Range<usize> {
        self.elements.iter().find(|e| e.node == node).map_or(0..0, |e| e.chars.clone())
    }

    /// Esquinas de las celdas de los caracteres de `node`.
    pub(super) fn corners(&self, node: NodeId) -> impl Iterator<Item = Point> {
        let r = self.range_of(node);
        self.clusters.iter().filter(move |c| r.contains(&c.chars.start)).flat_map(|c| self.quad(c, 0.0, c.width()))
    }

    /// Caja de todo el texto, para los gradientes.
    fn bbox(&self) -> Rect {
        let Some(root) = self.elements.first() else { return Rect::default() };
        let pts: Vec<Point> = self.corners(root.node).collect();
        if pts.is_empty() { Rect::default() } else { bounds(&pts) }
    }

    /// Los caracteres de `node` en unidades UTF-16.
    pub(crate) fn char_boxes(&self, node: NodeId) -> Vec<CharBox> {
        let range = self.range_of(node);
        let mut out = Vec::new();
        for c in self.clusters.iter().filter(|c| range.contains(&c.chars.start)) {
            let n = c.chars.len().max(1);
            let w = c.width() / n as f32;
            for j in 0..n {
                let from = w * j as f32;
                let units = self.chars.get(c.chars.start + j).map_or(1, |k| k.0.len_utf16());
                for u in 0..units {
                    out.push(CharBox {
                        start: c.world(from, 0.0),
                        end: c.world(from + w, 0.0),
                        extent: bounds(&self.quad(c, from, w)),
                        rotate: c.rotate,
                        advance: w,
                        trailing: u > 0,
                    });
                }
            }
        }
        out
    }

    /// El primer estado de `states` cuya celda contiene `p` y que `accepts` admite.
    pub(super) fn hit(&self, p: Point, accepts: impl Fn(&State) -> bool) -> bool {
        self.clusters.iter().any(|c| {
            // Se deshace el giro del punto y se compara con la celda recta.
            let (s, k) = (-c.rotate).to_radians().sin_cos();
            let (dx, dy) = (p.x - c.x, p.y - c.y);
            let q = Point::new(k * dx - s * dy, s * dx + k * dy);
            let (shift, m) = (self.shift(c), &self.elements[c.element].metrics);
            let cell = Rect::new(0.0, shift - m.ascent, c.width(), m.ascent + m.descent);
            within(cell, q) && accepts(&self.elements[c.element].state)
        })
    }
}

impl Renderer<'_> {
    fn text_element(&self, n: NodeId, state: State, parent: usize, preserve: bool, start: usize) -> Element {
        let (vw, vh) = self.view;
        let em = state.font_size;
        let list = |name: &str, base: f32| -> Vec<f32> {
            let Some(v) = self.doc.attr(n, name) else { return Vec::new() };
            let words = v.split(|c: char| c == ',' || c.is_ascii_whitespace()).filter(|s| !s.is_empty()).take(MAX_CHARS);
            words.map_while(|w| super::length(w, base, em)).collect()
        };
        let rotate = self.doc.attr(n, "rotate").map_or_else(Vec::new, |v| {
            let words = v.split(|c: char| c == ',' || c.is_ascii_whitespace()).filter(|s| !s.is_empty()).take(MAX_CHARS);
            words.map_while(|w| w.parse::<f32>().ok().filter(|v| v.is_finite())).collect()
        });
        let computed = self.computed(n);
        let xml_space = self.doc.element(n).and_then(|e| e.attributes.iter().find(|a| a.name == *"space" && a.prefix.is_some_and(|p| p == *"xml")));
        let collapse = computed.as_ref().map(|s| s.text.white_space_collapse);
        let preserve = preserve
            || xml_space.is_some_and(|a| &*a.value == "preserve")
            || matches!(collapse, Some(WhiteSpaceCollapse::Preserve | WhiteSpaceCollapse::PreserveBreaks | WhiteSpaceCollapse::BreakSpaces));
        let rtl = self.prop(n, "direction").map_or_else(|| computed.as_ref().is_some_and(|s| s.text.direction == Direction::Rtl), |v| v.trim() == "rtl");
        Element {
            node: n,
            parent,
            chars: start..start,
            x: list("x", vw),
            y: list("y", vh),
            dx: list("dx", vw),
            dy: list("dy", vh),
            rotate,
            length: self.doc.attr(n, "textLength").and_then(|v| super::length(v, vw, em)).filter(|v| *v >= 0.0),
            stretch: self.doc.attr(n, "lengthAdjust") == Some("spacingAndGlyphs"),
            preserve,
            rtl,
            metrics: self.shaper.metrics(&state.text_style()),
            state,
        }
    }

    /// Caracteres de `e` y sus `tspan`, con los espacios ya tratados.
    fn collect_text(&self, e: usize, t: &mut TextLayout, depth: usize) {
        let doc = self.doc;
        for c in doc.children(t.elements[e].node) {
            let Some(node) = doc.get(c) else { continue };
            if let Some(text) = node.as_text() {
                let preserve = t.elements[e].preserve;
                for ch in text.chars().take(MAX_CHARS.saturating_sub(t.chars.len())) {
                    let space = matches!(ch, ' ' | '\n' | '\t' | '\r' | '\x0c');
                    if space && !preserve && t.chars.last().is_none_or(|l| l.0 == ' ') {
                        continue;
                    }
                    t.chars.push((if space { ' ' } else { ch }, e, preserve));
                }
                continue;
            }
            let span = node.as_element().is_some_and(|x| x.namespace == Namespace::Svg && (x.name == *"tspan" || x.name == *"a"));
            if !span || depth >= MAX_DEPTH || t.elements.len() >= MAX_CHARS || self.prop(c, "display").is_some_and(|v| v.trim() == "none") {
                continue;
            }
            let state = self.state(c, &t.elements[e].state);
            let child = self.text_element(c, state, e, t.elements[e].preserve, t.chars.len());
            t.elements.push(child);
            let i = t.elements.len() - 1;
            self.collect_text(i, t, depth + 1);
            t.elements[i].chars.end = t.chars.len();
        }
    }

    /// Coloca el texto de `n`, un `<text>` con el estado `st`.
    pub(super) fn layout_text(&self, n: NodeId, st: &State) -> TextLayout {
        let root = self.text_element(n, st.clone(), 0, false, 0);
        let mut t = TextLayout { clusters: Vec::new(), elements: vec![root], chars: Vec::new() };
        self.collect_text(0, &mut t, 0);
        if t.chars.last().is_some_and(|l| l.0 == ' ' && !l.2) {
            t.chars.pop();
        }
        let len = t.chars.len();
        t.elements[0].chars.end = len;
        for e in &mut t.elements {
            e.chars = e.chars.start.min(len)..e.chars.end.min(len);
        }
        let chunks = self.place(&mut t);
        fit_lengths(&mut t, &chunks);
        anchor(&mut t, &chunks);
        t
    }

    /// Pone cada grupo en su sitio antes de `textLength` y `text-anchor`. Devuelve el comienzo de
    /// cada tramo de anclaje: primer grupo y abscisa de partida.
    fn place(&self, t: &mut TextLayout) -> Vec<(usize, f32)> {
        let mut chunks = Vec::new();
        let (mut x, mut y) = (0.0, 0.0);
        let mut i = 0;
        while i < t.chars.len() {
            let e = t.chars[i].1;
            let at = |f: fn(&Element) -> &Vec<f32>, i: usize| lookup(&t.elements, t.chars[i].1, i, f);
            let (ax, ay) = (at(|e| &e.x, i), at(|e| &e.y, i));
            if i == 0 || ax.is_some() || ay.is_some() {
                x = ax.unwrap_or(x);
                y = ay.unwrap_or(y);
            }
            x += at(|e| &e.dx, i).unwrap_or(0.0);
            y += at(|e| &e.dy, i).unwrap_or(0.0);
            if i == 0 || ax.is_some() || ay.is_some() {
                chunks.push((t.clusters.len(), x));
            }
            // El tramo que se compone de una vez acaba donde cambia el elemento o se fija posicion.
            let mut j = i + 1;
            while j < t.chars.len()
                && t.chars[j].1 == e
                && at(|e| &e.x, j).is_none()
                && at(|e| &e.y, j).is_none()
                && at(|e| &e.dx, j).is_none()
                && at(|e| &e.dy, j).is_none()
            {
                j += 1;
            }
            let text: String = t.chars[i..j].iter().map(|c| c.0).collect();
            let element = &t.elements[e];
            let (_, runs) = self.shaper.shape_paragraph(&text, &element.state.text_style(), element.rtl.then_some(1));
            let mut index = vec![0usize; text.len() + 1];
            for (k, (byte, c)) in text.char_indices().enumerate() {
                index[byte..byte + c.len_utf8()].fill(k);
            }
            index[text.len()] = j - i;
            let mut width = 0.0;
            for run in runs {
                let run = Rc::new(run);
                // Grupos en orden visual: byte, glifos, abscisa dentro del tramo y ancho.
                let mut groups: Vec<(usize, Range<usize>, f32, f32)> = Vec::new();
                let mut off = 0.0;
                for (g, glyph) in run.glyphs.iter().enumerate() {
                    let byte = (glyph.cluster as usize).min(text.len());
                    match groups.last_mut() {
                        Some(last) if last.0 == byte => {
                            last.1.end = g + 1;
                            last.3 += glyph.x_advance;
                        }
                        _ => groups.push((byte, g..g + 1, off, glyph.x_advance)),
                    }
                    off += glyph.x_advance;
                }
                groups.sort_by_key(|g| g.0);
                let end = run.range.end.min(text.len());
                let mut from = run.range.start.min(end);
                for k in 0..groups.len() {
                    let next = groups.get(k + 1).map_or(end, |g| g.0);
                    let (_, glyphs, off, advance) = groups[k].clone();
                    let chars = i + index[from]..i + index[next.max(from)];
                    from = next;
                    let rotate = rotation(&t.elements, t.chars.get(chars.start).map_or(e, |c| c.1), chars.start);
                    t.clusters.push(Cluster { run: run.clone(), glyphs, chars, x: x + width + off, y, advance, scale: 1.0, rotate, element: e });
                }
                width += run.width;
            }
            x += width;
            i = j;
        }
        chunks
    }

    /// Dibuja el `<text>` `n`.
    pub(super) fn text(&mut self, n: NodeId, st: &State) {
        let t = self.layout_text(n, st);
        let bbox = t.bbox();
        let mut i = 0;
        while i < t.clusters.len() {
            let c = &t.clusters[i];
            let (mut lo, mut hi) = (c.glyphs.start, c.glyphs.end);
            let (mut left, mut right) = (c.x, c.x + c.width());
            let mut j = i + 1;
            // Los grupos seguidos del mismo tramo se dibujan de una vez.
            while let Some(d) = t.clusters.get(j).filter(|d| {
                c.rotate == 0.0 && c.scale == 1.0 && d.rotate == 0.0 && d.scale == 1.0 && d.element == c.element && d.y == c.y && Rc::ptr_eq(&d.run, &c.run)
            }) {
                if d.glyphs.start == hi && (d.x - right).abs() < 0.01 {
                    (hi, right) = (d.glyphs.end, right + d.width());
                } else if d.glyphs.end == lo && (d.x + d.width() - left).abs() < 0.01 {
                    (lo, left) = (d.glyphs.start, d.x);
                } else {
                    break;
                }
                j += 1;
            }
            i = j;
            let s = &t.elements[c.element].state;
            let color = match self.ink(&s.fill, s.fill_opacity, bbox) {
                Some(Paint::Solid(c)) => c,
                Some(Paint::Gradient(g)) => g.stops.first().map_or(Color::BLACK, |s| s.1),
                None => continue,
            };
            if !s.visible {
                continue;
            }
            let part;
            let run = if lo == 0 && hi == c.run.glyphs.len() {
                &*c.run
            } else {
                part = ShapedRun { glyphs: c.run.glyphs[lo..hi].to_vec(), width: right - left, ..(*c.run).clone() };
                &part
            };
            let y = c.y + t.shift(c);
            if c.rotate != 0.0 {
                let (sin, cos) = c.rotate.to_radians().sin_cos();
                self.out.push_transform(Transform::new(cos, sin, -sin, cos, c.x - cos * c.x + sin * c.y, c.y - sin * c.x - cos * c.y));
            } else if c.scale != 1.0 {
                self.out.push_transform(Transform::new(c.scale, 0.0, 0.0, 1.0, c.x - c.scale * c.x, 0.0));
            }
            self.out.shaped_run(run, Point::new(left, y), color);
            if c.rotate != 0.0 || c.scale != 1.0 {
                self.out.pop_transform();
            }
        }
    }
}

/// Valor de una lista de posiciones para el caracter `i`: el del elemento mas interno que llegue.
fn lookup(elements: &[Element], mut e: usize, i: usize, list: fn(&Element) -> &Vec<f32>) -> Option<f32> {
    loop {
        let el = elements.get(e)?;
        if let Some(v) = i.checked_sub(el.chars.start).and_then(|k| list(el).get(k)) {
            return Some(*v);
        }
        if e == 0 {
            return None;
        }
        e = el.parent;
    }
}

/// Giro del caracter `i`: el ultimo valor de `rotate` se repite.
fn rotation(elements: &[Element], mut e: usize, i: usize) -> f32 {
    while let Some(el) = elements.get(e) {
        if let Some(last) = el.rotate.last() {
            return i.checked_sub(el.chars.start).and_then(|k| el.rotate.get(k)).copied().unwrap_or(*last);
        }
        if e == 0 {
            break;
        }
        e = el.parent;
    }
    0.0
}

/// `textLength`: reparte la diferencia entre los huecos o escala los glifos. Primero los de dentro.
fn fit_lengths(t: &mut TextLayout, chunks: &[(usize, f32)]) {
    for e in (0..t.elements.len()).rev() {
        let Some(length) = t.elements[e].length else { continue };
        let range = t.elements[e].chars.clone();
        let first = t.clusters.partition_point(|c| c.chars.start < range.start);
        let last = t.clusters.partition_point(|c| c.chars.start < range.end);
        if first >= last {
            continue;
        }
        let dx: f32 = (range.start + 1..range.end).filter_map(|i| lookup(&t.elements, t.chars[i].1, i, |e| &e.dx)).sum();
        let natural = t.clusters[first..last].iter().map(Cluster::width).sum::<f32>() + dx;
        let n = last - first;
        let delta = if t.elements[e].stretch {
            if natural <= 0.0 {
                continue;
            }
            let (factor, x0) = (length / natural, t.clusters[first].x);
            for c in &mut t.clusters[first..last] {
                c.x = x0 + (c.x - x0) * factor;
                c.scale *= factor;
            }
            length - natural
        } else {
            if n < 2 {
                continue;
            }
            let delta = length - natural;
            for (k, c) in t.clusters[first..last].iter_mut().enumerate() {
                c.x += delta * k as f32 / (n - 1) as f32;
            }
            delta
        };
        // Lo que sigue en el mismo tramo de anclaje se corre.
        let end = chunks.iter().map(|c| c.0).find(|&k| k >= last).unwrap_or(t.clusters.len());
        for c in &mut t.clusters[last..end.max(last)] {
            c.x += delta;
        }
    }
}

/// `text-anchor`, por tramos.
fn anchor(t: &mut TextLayout, chunks: &[(usize, f32)]) {
    for (k, &(first, origin)) in chunks.iter().enumerate() {
        let last = chunks.get(k + 1).map_or(t.clusters.len(), |c| c.0);
        let Some(head) = t.clusters.get(first).filter(|_| first < last) else { continue };
        let element = &t.elements[head.element];
        let part = f32::from(element.state.anchor) / 2.0;
        let part = if element.rtl { 1.0 - part } else { part };
        if part == 0.0 {
            continue;
        }
        let end = t.clusters[first..last].iter().map(|c| c.x + c.width()).fold(origin, f32::max);
        let shift = (end - origin) * part;
        for c in &mut t.clusters[first..last] {
            c.x -= shift;
        }
    }
}

impl State {
    /// Estilo con el que se compone el texto.
    fn text_style(&self) -> TextStyle {
        let mut style = self.font.as_deref().cloned().unwrap_or_default();
        style.families = self.families.to_vec();
        style.size = self.font_size;
        style.query.weight = self.weight;
        style.query.style = if self.italic { rsm_text::FontStyle::Italic } else { rsm_text::FontStyle::Normal };
        style.letter_spacing = self.letter_spacing;
        style.word_spacing = self.word_spacing;
        style
    }
}
