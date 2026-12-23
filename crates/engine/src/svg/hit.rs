//! Punteria dentro de un `<svg>` en linea: que elemento de SVG hay bajo un punto, para que los
//! eventos del raton, `:hover`, el cursor y `elementFromPoint` lleguen a las formas como en los
//! demas navegadores. Sigue el mismo recorrido que el pintado (orden, transformaciones, `viewBox`,
//! `<use>` y recortes) y aplica `pointer-events` de SVG al relleno y al trazo de cada forma:
//! con el valor por defecto (`visiblePainted`) cuenta un relleno o un trazo distinto de `none`,
//! aunque sea `transparent`.
//!
//! Aproximaciones: el trazo es una banda de `stroke-width` sin juntas ni extremos, el texto usa la
//! caja de cada tramo y el destino es el `<text>` (no su `tspan`); lo que muestra un `<use>` va al
//! propio `<use>`, como en el estandar. Las mascaras no se tienen en cuenta.

use super::geometry::flatten;
use super::{Hidden, Ids, Ink, MAX_DEPTH, Renderer, State, fit, view_box};
use crate::limits::MAX_SVG_ITEMS;
use crate::util;
use crate::view::{Shared, View};
use rsm_css::StyleEngine;
use rsm_css::values::{Display, PointerEvents};
use rsm_dom::{Document, Namespace, NodeId};
use rsm_gfx::{Builder, Color, FillRule, Path, Point, Rect};
use rsm_layout::{Hit, Part};
use rsm_text::TextShaper;

/// Afina lo que encontro el layout: si el punto cae en un `<svg>` en linea, el elemento de SVG
/// que hay debajo (o el propio `<svg>` si no hay ninguno).
pub(crate) fn refine(v: &View, doc: &Document, h: Hit) -> Hit {
    if h.scrollbar || h.part != Part::Element || !doc.element(h.element).is_some_and(|e| e.namespace == Namespace::Svg && e.name == *"svg") {
        return h;
    }
    let Some(st) = v.styles.style(h.element) else { return h };
    // El contenido se pinta en la caja de contenido; el punto viene respecto a la de borde.
    // Caja de relleno respecto a la de borde; el relleno (`padding`) sale de la diferencia entre
    // las cajas de relleno y de contenido de una caja cualquiera con ese estilo.
    let pb = v.layout.client_rect(h.element);
    let probe = rsm_layout::Rect::new(0.0, 0.0, pb.w, pb.h);
    let (outer, inner) = (crate::paint::padding_box(&st, probe), crate::paint::content_box(&st, probe));
    let (w, ht) = ((pb.w - (outer.w - inner.w)).max(0.0), (pb.h - (outer.h - inner.h)).max(0.0));
    let (x, y) = (h.x - pb.x - (inner.x - outer.x), h.y - pb.y - (inner.y - outer.y));
    let shaper = v.shared.shaper();
    match hit_test(doc, Some((&v.styles, &v.svg_hidden.1)), &shaper, h.element, w, ht, x, y, Some(&v.shared)) {
        Some(n) => Hit { node: n, element: n, ..h },
        None => h,
    }
}

/// Elemento de SVG bajo (`x`, `y`) en el `<svg>` `node` dibujado en una caja de `w` x `h` px con
/// el origen en (0, 0). `None` si no hay ninguno.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hit_test(
    doc: &Document,
    styles: Option<(&StyleEngine, &Hidden)>,
    shaper: &TextShaper,
    node: NodeId,
    w: f32,
    h: f32,
    x: f32,
    y: f32,
    shared: Option<&Shared>,
) -> Option<NodeId> {
    let (styles, hidden) = (styles.map(|s| s.0), styles.map(|s| s.1));
    let refers = doc.descendants(node).any(|n| doc.element(n).is_some_and(|e| e.name == *"use" || e.attributes.iter().any(|a| a.value.contains("url("))));
    let ids = if refers { Ids::around(doc, node) } else { Ids::None };
    let color = styles.and_then(|s| s.style(node)).map_or(Color::BLACK, |s| util::color(s.resolve_color(&s.text.color)));
    let pics = super::Pictures::default();
    let mut r = Renderer { doc, styles, hidden, shaper, out: Builder::new(), items: 0, ids, view: (w, h), shared, file: None, pics };
    let st = r.state(node, &State::new(color));
    r.hit_viewport(node, &st, w, h, Point::new(x, y), 0)
}

impl Renderer<'_> {
    fn hit_viewport(&mut self, n: NodeId, st: &State, w: f32, h: f32, p: Point, depth: usize) -> Option<NodeId> {
        if !(w > 0.0 && h > 0.0) || !within(Rect::new(0.0, 0.0, w, h), p) {
            return None;
        }
        let vb = view_box(self.doc, n);
        let old = self.view;
        let mut q = p;
        if let Some(vb) = vb {
            q = fit(vb, w, h, self.doc.attr(n, "preserveAspectRatio")).invert()?.apply(p);
            self.view = (vb.w, vb.h);
        } else {
            self.view = (w, h);
        }
        let found = self.hit_children(n, st, q, depth);
        self.view = old;
        found
    }

    /// El ultimo hijo alcanzado: es el que se pinta encima.
    fn hit_children(&mut self, n: NodeId, st: &State, p: Point, depth: usize) -> Option<NodeId> {
        let doc = self.doc;
        let mut found = None;
        for c in doc.children(n) {
            if self.items > MAX_SVG_ITEMS {
                break;
            }
            if let Some(x) = self.hit_element(c, st, p, depth + 1) {
                found = Some(x);
            }
        }
        found
    }

    fn hit_element(&mut self, n: NodeId, up: &State, p: Point, depth: usize) -> Option<NodeId> {
        let doc = self.doc;
        let e = doc.element(n).filter(|e| e.namespace == Namespace::Svg)?;
        if depth > MAX_DEPTH || self.items > MAX_SVG_ITEMS {
            return None;
        }
        self.items += 1;
        let name = e.name.as_str();
        let drawn = matches!(
            &*name,
            "g" | "a" | "svg" | "switch" | "use" | "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "text" | "image"
        );
        if !drawn || self.prop(n, "display").is_some_and(|v| v.trim() == "none") {
            return None;
        }
        let computed = self.styles.and_then(|s| s.style(n));
        if computed.as_ref().is_some_and(|s| s.layout.display == Display::None) {
            return None;
        }
        let st = self.state(n, up);
        let t = self.transform(n, computed.as_deref(), &st);
        let p = if t.is_identity() { p } else { t.invert()?.apply(p) };
        if let Some((clip, rule)) = self.prop(n, "clip-path").and_then(|v| self.clip(&v, n, &st, depth))
            && !inside(&clip, rule, p)
        {
            return None;
        }
        match &*name {
            "g" | "a" | "switch" => self.hit_children(n, &st, p, depth),
            "svg" => {
                let dim = |a: &str, base: f32| self.prop(n, a).and_then(|v| super::length(&v, base, st.font_size)).unwrap_or(base);
                let (w, h) = (dim("width", self.view.0), dim("height", self.view.1));
                let (x, y) = (self.len(n, "x", self.view.0, st.font_size), self.len(n, "y", self.view.1, st.font_size));
                self.hit_viewport(n, &st, w, h, Point::new(p.x - x, p.y - y), depth)
            }
            "use" => self.hit_reference(n, &st, p, depth).then_some(n),
            "text" => self.hit_text(n, &st, p).then_some(n),
            // Toda su caja, tambien donde la proporcion deja hueco.
            "image" => {
                let b = self.own_box(n, &st)?;
                (mode(&st).is_some() && p.x >= b.x && p.y >= b.y && p.x < b.x + b.w && p.y < b.y + b.h).then_some(n)
            }
            _ => {
                let shape = self.shape(n, &st)?;
                hits(&shape, &st, p).then_some(n)
            }
        }
    }

    /// Algo de lo que muestra el `<use>` esta bajo el punto.
    fn hit_reference(&mut self, n: NodeId, st: &State, p: Point, depth: usize) -> bool {
        let dim = |s: &Self, a: &str, base: f32| s.prop(n, a).and_then(|v| super::length(&v, base, st.font_size));
        let size = (dim(self, "width", self.view.0), dim(self, "height", self.view.1));
        let (x, y) = (self.len(n, "x", self.view.0, st.font_size), self.len(n, "y", self.view.1, st.font_size));
        let p = Point::new(p.x - x, p.y - y);
        if let Some(target) = self.href(n) {
            return self.hit_instance(target, st, size, p, depth).is_some();
        }
        let Some((sprite, id)) = self.external(n) else { return false };
        let mut r = Renderer {
            doc: &sprite.doc,
            styles: sprite.styles.as_ref().map(|s| &s.0),
            hidden: sprite.styles.as_ref().map(|s| &s.1),
            shaper: self.shaper,
            out: Builder::new(),
            items: self.items,
            ids: Ids::Doc(&sprite.doc),
            view: self.view,
            shared: None,
            file: self.shared.map(|s| (s, sprite.url.clone())),
            pics: Default::default(),
        };
        let found = r.ids.get(id).and_then(|target| r.hit_instance(target, st, size, p, depth));
        self.items = r.items;
        found.is_some()
    }

    fn hit_instance(&mut self, target: NodeId, st: &State, size: (Option<f32>, Option<f32>), p: Point, depth: usize) -> Option<NodeId> {
        let sized = self.doc.element(target).is_some_and(|e| e.name == *"symbol" || e.name == *"svg");
        if sized && depth < MAX_DEPTH {
            let s = self.state(target, st);
            let dim =
                |own: Option<f32>, a: &str, base: f32| own.or_else(|| self.prop(target, a).and_then(|v| super::length(&v, base, st.font_size))).unwrap_or(base);
            let (w, h) = (dim(size.0, "width", self.view.0), dim(size.1, "height", self.view.1));
            self.hit_viewport(target, &s, w, h, p, depth + 1)
        } else {
            self.hit_element(target, st, p, depth + 1)
        }
    }

    fn hit_text(&self, n: NodeId, st: &State, p: Point) -> bool {
        // Sin colocar el texto si no puede recibir el puntero (los rotulos suelen ir con `none`).
        if mode(st).is_none() {
            return false;
        }
        self.layout_text(n, st).hit(p, |s| mode(s).is_some_and(|m| m.fill || m.stroke || painted(&s.fill) || painted(&s.stroke)))
    }
}

/// Que partes de una forma reciben el puntero segun `pointer-events`.
struct Mode {
    /// El relleno cuenta aunque sea `none`.
    fill: bool,
    stroke: bool,
    /// Solo cuentan el relleno o el trazo pintados.
    painted: bool,
    bbox: bool,
}

/// `None`: la forma no recibe el puntero.
fn mode(st: &State) -> Option<Mode> {
    use PointerEvents as P;
    let visible = match st.pointer {
        P::None => return None,
        P::Auto | P::VisiblePainted | P::VisibleFill | P::VisibleStroke | P::Visible | P::BoundingBox => true,
        P::Painted | P::Fill | P::Stroke | P::All => false,
    };
    if visible && !st.visible {
        return None;
    }
    let m = |fill, stroke, painted| Mode { fill, stroke, painted, bbox: false };
    Some(match st.pointer {
        P::VisibleFill | P::Fill => m(true, false, false),
        P::VisibleStroke | P::Stroke => m(false, true, false),
        P::Visible | P::All => m(true, true, false),
        P::BoundingBox => Mode { fill: true, stroke: true, painted: false, bbox: true },
        _ => m(false, false, true),
    })
}

pub(super) fn within(r: Rect, p: Point) -> bool {
    p.x >= r.x && p.y >= r.y && p.x <= r.x + r.w && p.y <= r.y + r.h
}

fn painted(i: &Ink) -> bool {
    !matches!(i, Ink::None)
}

/// La forma `p` (en su espacio) esta bajo el punto.
fn hits(p: &Path, st: &State, at: Point) -> bool {
    let Some(m) = mode(st) else { return false };
    if m.bbox {
        return within(p.bounds(), at);
    }
    let fill = m.fill || (m.painted && painted(&st.fill));
    let stroke = (m.stroke || (m.painted && painted(&st.stroke))) && st.width > 0.0;
    let rule = if st.even_odd { FillRule::EvenOdd } else { FillRule::NonZero };
    (fill && inside(p, rule, at)) || (stroke && near(p, st.width / 2.0, at))
}

/// El punto esta dentro del relleno, con la regla dada. Los subtrazados abiertos se cierran.
fn inside(p: &Path, rule: FillRule, at: Point) -> bool {
    let mut winding = 0i32;
    for line in flatten(p) {
        let Some(&first) = line.first() else { continue };
        let closing = [*line.last().unwrap_or(&first), first];
        for w in line.windows(2).chain(std::iter::once(&closing[..])) {
            let (a, b) = (w[0], w[1]);
            if (a.y <= at.y) != (b.y <= at.y) {
                let x = a.x + (at.y - a.y) / (b.y - a.y) * (b.x - a.x);
                if x > at.x {
                    winding += if b.y > a.y { 1 } else { -1 };
                }
            }
        }
    }
    match rule {
        FillRule::EvenOdd => winding % 2 != 0,
        _ => winding != 0,
    }
}

/// El punto esta a `half` o menos del trazado.
fn near(p: &Path, half: f32, at: Point) -> bool {
    let close = |a: Point, b: Point| {
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let len = dx * dx + dy * dy;
        let t = if len > 0.0 { (((at.x - a.x) * dx + (at.y - a.y) * dy) / len).clamp(0.0, 1.0) } else { 0.0 };
        let (cx, cy) = (a.x + t * dx - at.x, a.y + t * dy - at.y);
        cx * cx + cy * cy <= half * half
    };
    flatten(p).iter().any(|l| l.windows(2).any(|w| close(w[0], w[1])) || (l.len() == 1 && close(l[0], l[0])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square() -> Path {
        let mut p = Path::new();
        p.move_to(0.0, 0.0).line_to(10.0, 0.0).line_to(10.0, 10.0).line_to(0.0, 10.0).close();
        p
    }

    #[test]
    fn relleno_y_trazo() {
        let p = square();
        assert!(inside(&p, FillRule::NonZero, Point::new(5.0, 5.0)));
        assert!(!inside(&p, FillRule::NonZero, Point::new(15.0, 5.0)));
        assert!(near(&p, 1.0, Point::new(10.5, 5.0)));
        assert!(!near(&p, 1.0, Point::new(5.0, 5.0)));
    }

    #[test]
    fn transparente_cuenta_y_none_no() {
        let mut st = State::new(Color::BLACK);
        st.fill = Ink::Color(Color::TRANSPARENT);
        assert!(hits(&square(), &st, Point::new(5.0, 5.0)));
        st.fill = Ink::None;
        assert!(!hits(&square(), &st, Point::new(5.0, 5.0)));
        st.pointer = PointerEvents::Fill;
        assert!(hits(&square(), &st, Point::new(5.0, 5.0)));
        st.pointer = PointerEvents::None;
        st.fill = Ink::Color(Color::BLACK);
        assert!(!hits(&square(), &st, Point::new(5.0, 5.0)));
    }
}
