//! Geometria de los elementos de SVG para los scripts (`getBBox`, `getTotalLength`,
//! `getPointAtLength`), en las unidades de usuario del elemento: sin su propio `transform`, con
//! los de sus descendientes.
//!
//! Las curvas se miden sobre una poligonal fina, asi que las longitudes y las cajas de las curvas
//! son aproximadas (diferencias por debajo de la milesima). La caja de un texto es la de las celdas
//! de sus caracteres. No soportado: `use` y lo que dibuja `<image>`.

use super::text::CharBox;
use super::{Ink, MAX_DEPTH, Renderer, State, fit, view_box};
use crate::Resources;
use crate::limits::MAX_SVG_ITEMS;
use crate::props::length;
use crate::util;
use rsm_css::StyleEngine;
use rsm_css::values::Display;
use rsm_dom::{Document, Namespace, NodeId};
use rsm_gfx::path::{Stroke, Verb, stroke_polygons};
use rsm_gfx::{Builder, Color, Path, Point, Rect, Transform};
use rsm_text::TextShaper;

/// Tramos en que se parte cada curva para medirla.
const STEPS_QUAD: usize = 16;
const STEPS_CUBIC: usize = 32;

pub struct Geometry {
    /// `None`: no hay nada que medir (la caja es vacia).
    pub bbox: Option<Rect>,
    pub length: f32,
    pub point: Option<Point>,
}

/// Los elementos de SVG desde el `<svg>` mas externo hasta `node`, cada uno con su estado y el
/// viewport en el que estan sus hijos, y el renderizador con el que se calculan.
type Chain<'a> = (Renderer<'a>, Vec<(NodeId, State, (f32, f32))>);

/// `viewport` es el tamano del `<svg>` mas externo, para los porcentajes sin `viewBox`.
fn chain<'a>(
    doc: &'a Document,
    styles: Option<(&'a StyleEngine, &'a super::Hidden)>,
    shaper: &'a TextShaper,
    node: NodeId,
    viewport: (f32, f32),
    shared: Option<&'a dyn Resources>,
) -> Option<Chain<'a>> {
    doc.element(node).filter(|e| e.namespace == Namespace::Svg)?;
    let mut nodes = vec![node];
    let mut cur = node;
    while let Some(p) = doc.get(cur).and_then(|x| x.parent()) {
        if !doc.element(p).is_some_and(|e| e.namespace == Namespace::Svg) || nodes.len() > MAX_DEPTH {
            break;
        }
        nodes.push(p);
        cur = p;
    }
    nodes.reverse();
    let (styles, hidden) = (styles.map(|s| s.0), styles.map(|s| s.1));
    let color = styles.and_then(|s| s.style(nodes[0])).map_or(Color::BLACK, |s| util::color(s.resolve_color(&s.text.color)));
    let pics = super::Pictures::default();
    let ids = super::Ids::around(doc, node);
    let mut r =
        Renderer { doc, styles, hidden, shaper, out: Builder::new(), items: 0, ids, view: viewport, shared, file: None, pics, host: Transform::IDENTITY };
    let mut st = State::new(color);
    let mut out = Vec::with_capacity(nodes.len());
    for a in nodes {
        st = r.state(a, &st);
        if doc.element(a).is_some_and(|e| e.name == *"svg")
            && let Some(vb) = view_box(doc, a)
        {
            r.view = (vb.w, vb.h);
        }
        out.push((a, st.clone(), r.view));
    }
    Some((r, out))
}

/// El `<text>` de la cadena y su estado, que falta si no se dibuja (`display: none`).
fn text_root<'c>(r: &Renderer, chain: &'c [(NodeId, State, (f32, f32))]) -> Option<(NodeId, Option<&'c State>)> {
    let (text, st, _) = chain.iter().find(|c| r.doc.element(c.0).is_some_and(|e| e.name == *"text"))?;
    let hidden = chain.iter().any(|c| r.prop(c.0, "display").is_some_and(|v| v.trim() == "none"));
    Some((*text, (!hidden).then_some(st)))
}

/// Geometria de `node`.
pub fn geometry(
    doc: &Document,
    styles: Option<(&StyleEngine, &super::Hidden)>,
    shaper: &TextShaper,
    node: NodeId,
    viewport: (f32, f32),
    at: Option<f32>,
    shared: Option<&dyn Resources>,
) -> Option<Geometry> {
    let (mut r, chain) = chain(doc, styles, shaper, node, viewport, shared)?;
    // Un `<text>` y sus `tspan` se miden sobre el texto ya colocado.
    if let Some((text, st)) = text_root(&r, &chain) {
        let pts: Vec<Point> = st.map_or_else(Vec::new, |st| r.layout_text(text, st).corners(node).collect());
        return Some(Geometry { bbox: bounds(pts.into_iter(), None), length: 0.0, point: None });
    }
    // Con `display: none`, suyo o de lo que lo contiene, no hay caja. Lo que solo se define
    // (`<defs>`, `<symbol>`...) la conserva.
    let off = chain.iter().any(|c| {
        let apart = r.doc.element(c.0).is_some_and(|e| matches!(&*e.name.as_str(), "defs" | "symbol" | "clipPath" | "mask" | "marker" | "pattern"));
        r.prop(c.0, "display").is_some_and(|v| v.trim() == "none") || !apart && r.computed(c.0).is_some_and(|s| s.layout.display == Display::None)
    });
    let st = chain.last()?.1.clone();
    let found = |bbox: Option<Rect>| if off { Some(Rect::default()) } else { bbox };
    if let Some(p) = r.shape(node, &st) {
        let lines = flatten(&p);
        let length = lines.iter().map(|l| polyline_length(l)).sum();
        let point = at.and_then(|d| point_at(&lines, d));
        return Some(Geometry { bbox: found(bounds(lines.iter().flatten().copied(), None)), length, point });
    }
    let bbox = match r.doc.element(node).map(|e| e.name.as_str()).as_deref() {
        Some("image") => r.own_box(node, &st),
        // Lo que muestra, que es lo que el apunta.
        Some("use") => r.object_box(node, &st, 0),
        _ => {
            let mut bbox = None;
            collect(&mut r, node, &st, Transform::IDENTITY, 0, &mut bbox);
            bbox
        }
    };
    Some(Geometry { bbox: found(bbox), length: 0.0, point: None })
}

/// Los caracteres de un `<text>` o `<tspan>`, en unidades de usuario del `<text>`.
pub fn text_chars(
    doc: &Document,
    styles: Option<(&StyleEngine, &super::Hidden)>,
    shaper: &TextShaper,
    node: NodeId,
    viewport: (f32, f32),
) -> Option<Vec<CharBox>> {
    let (r, chain) = chain(doc, styles, shaper, node, viewport, None)?;
    let (text, st) = text_root(&r, &chain)?;
    Some(r.layout_text(text, st?).char_boxes(node))
}

/// Las transformaciones de las unidades de usuario de `node`: a las del viewport mas cercano
/// (`getCTM`) y a la caja de contenido del `<svg>` mas externo, de `viewport` px.
pub fn ctm(
    doc: &Document,
    styles: Option<(&StyleEngine, &super::Hidden)>,
    shaper: &TextShaper,
    node: NodeId,
    viewport: (f32, f32),
) -> Option<(Transform, Transform)> {
    let (mut r, chain) = chain(doc, styles, shaper, node, viewport, None)?;
    let (mut near, mut outer) = (Transform::IDENTITY, Transform::IDENTITY);
    let mut view = viewport;
    // Transformacion del elemento anterior si abre un viewport: debajo se empieza en ella.
    let mut opened = None;
    for (depth, (n, st, inside)) in chain.iter().enumerate() {
        let svg = doc.element(*n).is_some_and(|e| e.name == *"svg");
        r.view = view;
        // El `<svg>` externo parte de su caja de contenido.
        let mut own = if depth == 0 { Transform::IDENTITY } else { r.own_transform(*n) };
        if svg {
            let (w, h) = if depth == 0 {
                viewport
            } else {
                let dim = |a: &str, base: f32| r.prop(*n, a).and_then(|v| super::length(&v, base, st.font_size)).unwrap_or(base);
                own = own.pre(&Transform::translate(r.len(*n, "x", view.0, st.font_size), r.len(*n, "y", view.1, st.font_size)));
                (dim("width", view.0), dim("height", view.1))
            };
            let vb = view_box(doc, *n);
            if let Some(vb) = vb {
                own = own.pre(&fit(vb, w, h, doc.attr(*n, "preserveAspectRatio")));
            }
            view = if vb.is_some() { *inside } else { (w, h) };
        }
        outer = outer.pre(&own);
        near = opened.unwrap_or(near).pre(&own);
        opened = svg.then_some(own);
    }
    Some((near, outer))
}

/// El viewport donde esta `node` (su caja para el `<svg>` mas externo, de `viewport` px) y su
/// tamano de letra.
pub fn viewport_of(
    doc: &Document,
    styles: Option<(&StyleEngine, &super::Hidden)>,
    shaper: &TextShaper,
    node: NodeId,
    viewport: (f32, f32),
) -> Option<((f32, f32), f32)> {
    let (_, chain) = chain(doc, styles, shaper, node, viewport, None)?;
    let size = chain.len().checked_sub(2).map_or(viewport, |i| chain[i].2);
    Some((size, chain.last()?.1.font_size))
}

/// Une las cajas de los descendientes dibujables de `n`, llevadas a su espacio.
pub(super) fn collect(r: &mut Renderer, n: NodeId, st: &State, t: Transform, depth: usize, out: &mut Option<Rect>) {
    let doc = r.doc;
    for c in doc.children(n) {
        if depth > MAX_DEPTH || r.items > MAX_SVG_ITEMS {
            return;
        }
        r.items += 1;
        let Some(e) = doc.element(c).filter(|e| e.namespace == Namespace::Svg) else { continue };
        if r.prop(c, "display").is_some_and(|v| v.trim() == "none") {
            continue;
        }
        let name = e.name.as_str();
        let st = r.state(c, st);
        let mut tc = t.pre(&r.own_transform(c));
        match &*name {
            "g" | "a" | "switch" => collect(r, c, &st, tc, depth + 1, out),
            "svg" => {
                let (x, y) = (r.len(c, "x", r.view.0, st.font_size), r.len(c, "y", r.view.1, st.font_size));
                tc = tc.pre(&Transform::translate(x, y));
                let old = r.view;
                if let Some(vb) = view_box(doc, c) {
                    r.view = (vb.w, vb.h);
                }
                collect(r, c, &st, tc, depth + 1, out);
                r.view = old;
            }
            "text" => {
                let pts: Vec<Point> = r.layout_text(c, &st).corners(c).map(|q| tc.apply(q)).collect();
                *out = bounds(pts.into_iter(), *out);
            }
            "image" => {
                if let Some(b) = r.own_box(c, &st) {
                    let corners = [(b.x, b.y), (b.x + b.w, b.y), (b.x, b.y + b.h), (b.x + b.w, b.y + b.h)];
                    *out = bounds(corners.into_iter().map(|(x, y)| tc.apply(Point::new(x, y))), *out);
                }
            }
            _ => {
                if let Some(p) = r.shape(c, &st) {
                    let pts = flatten(&p).into_iter().flatten().map(|q| tc.apply(q));
                    *out = bounds(pts, *out);
                }
            }
        }
    }
}

impl Renderer<'_> {
    /// La caja de un elemento en sus coordenadas, sin su transformacion, para `transform-box`: la
    /// de su geometria (`fill-box`) o, con `stroked`, la que ocupa ademas su trazo
    /// (`stroke-box`). La de un grupo es la union de las de sus hijos, cada una con la
    /// transformacion del hijo. Cada elemento se mira una vez; `budget` acota cuantos.
    pub(super) fn local_box(&self, n: NodeId, st: &State, stroked: bool, depth: usize, budget: &mut usize) -> Option<Rect> {
        let e = self.doc.element(n).filter(|e| e.namespace == Namespace::Svg)?;
        if depth > MAX_DEPTH || *budget == 0 {
            return None;
        }
        *budget -= 1;
        // Con `non-scaling-stroke`, `stroke-box` es `fill-box` (CSS Transforms).
        let outline = stroked && !st.non_scaling && !matches!(st.stroke, Ink::None) && st.width > 0.0;
        match &*e.name.as_str() {
            "g" | "a" | "switch" | "svg" => self.children_box(n, st, stroked, depth, budget),
            "use" => {
                let target = self.href(n)?;
                let x = self.len(n, "x", self.view.0, st.font_size);
                let y = self.len(n, "y", self.view.1, st.font_size);
                let b = if self.doc.element(target).is_some_and(|t| t.name == *"symbol" || t.name == *"svg") {
                    let size =
                        |a: &str, base: f32| self.prop(n, a).or_else(|| self.prop(target, a)).and_then(|v| length(&v, base, st.font_size)).unwrap_or(base);
                    let (w, h) = (size("width", self.view.0), size("height", self.view.1));
                    let inner = self.children_box(target, &self.state(target, st), stroked, depth + 1, budget)?;
                    match view_box(self.doc, target) {
                        Some(vb) => map(inner, &fit(vb, w, h, self.doc.attr(target, "preserveAspectRatio"))),
                        None => inner,
                    }
                } else {
                    self.placed_box(target, st, stroked, depth + 1, budget)?
                };
                Some(Rect::new(b.x + x, b.y + y, b.w, b.h))
            }
            "text" => {
                let pts: Vec<Point> = self.layout_text(n, st).corners(n).collect();
                let b = bounds(pts.into_iter(), None)?;
                let half = if outline { st.width / 2.0 } else { 0.0 };
                Some(Rect::new(b.x - half, b.y - half, b.w + 2.0 * half, b.h + 2.0 * half))
            }
            "foreignObject" => {
                let (x, y) = (self.len(n, "x", self.view.0, st.font_size), self.len(n, "y", self.view.1, st.font_size));
                let (w, h) = (self.len(n, "width", self.view.0, st.font_size), self.len(n, "height", self.view.1, st.font_size));
                Some(Rect::new(x, y, w, h))
            }
            "image" => self.own_box(n, st),
            _ => {
                let path = self.shape(n, st)?;
                let fill = path.bounds();
                if !outline {
                    return Some(fill);
                }
                // Los guiones no cuentan: la caja es la del trazo seguido.
                let style = Stroke { width: st.width, cap: st.cap, join: st.join, miter_limit: st.miter, dashes: Vec::new(), dash_offset: 0.0 };
                let polys = stroke_polygons(&path.flatten(&Transform::IDENTITY, 0.1), &style, 0.1);
                bounds(polys.into_iter().flatten().map(|(x, y)| Point::new(x, y)), Some(fill))
            }
        }
    }

    fn children_box(&self, n: NodeId, st: &State, stroked: bool, depth: usize, budget: &mut usize) -> Option<Rect> {
        self.doc.children(n).fold(None, |all, c| join(all, self.placed_box(c, st, stroked, depth + 1, budget)))
    }

    /// La caja de un hijo en las coordenadas del padre, cuyo estado es `up`; `None` si no se
    /// dibuja.
    fn placed_box(&self, c: NodeId, up: &State, stroked: bool, depth: usize, budget: &mut usize) -> Option<Rect> {
        let e = self.doc.element(c).filter(|e| e.namespace == Namespace::Svg)?;
        if self.prop(c, "display").is_some_and(|v| v.trim() == "none") {
            return None;
        }
        let st = self.state(c, up);
        let own = self.local_box(c, &st, stroked, depth, budget)?;
        // La transformacion del hijo puede referirse a su caja: ya calculada si es la misma.
        let mut t = self.transform_in(c, &mut |s| if s == stroked { Some(own) } else { self.local_box(c, &st, s, depth, budget) });
        if e.name == *"svg" {
            let (x, y) = (self.len(c, "x", self.view.0, st.font_size), self.len(c, "y", self.view.1, st.font_size));
            t = t.pre(&Transform::translate(x, y));
        }
        Some(map(own, &t))
    }
}

fn join(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
    let corners = |r: Rect| [Point::new(r.x, r.y), Point::new(r.x + r.w, r.y + r.h)];
    bounds(b.into_iter().flat_map(corners), a)
}

/// La caja que envuelve a `r` una vez transformada.
fn map(r: Rect, t: &Transform) -> Rect {
    let corners = [(r.x, r.y), (r.x + r.w, r.y), (r.x, r.y + r.h), (r.x + r.w, r.y + r.h)];
    bounds(corners.into_iter().map(|(x, y)| t.apply(Point::new(x, y))), None).unwrap_or_default()
}

fn bounds(pts: impl Iterator<Item = Point>, start: Option<Rect>) -> Option<Rect> {
    let mut b = start.map(|r| (r.x, r.y, r.x + r.w, r.y + r.h));
    for p in pts {
        if !(p.x.is_finite() && p.y.is_finite()) {
            continue;
        }
        b = Some(match b {
            None => (p.x, p.y, p.x, p.y),
            Some((a, c, d, e)) => (a.min(p.x), c.min(p.y), d.max(p.x), e.max(p.y)),
        });
    }
    b.map(|(x0, y0, x1, y1)| Rect::new(x0, y0, x1 - x0, y1 - y0))
}

/// Subtrazados como poligonales (el cierre vuelve al primer punto).
pub(super) fn flatten(p: &Path) -> Vec<Vec<Point>> {
    let mut out: Vec<Vec<Point>> = Vec::new();
    let mut i = 0;
    let last = |out: &Vec<Vec<Point>>| out.last().and_then(|l| l.last().copied()).unwrap_or(Point::new(0.0, 0.0));
    for v in &p.verbs {
        let pts = &p.points[i.min(p.points.len())..];
        i += v.points();
        match v {
            Verb::Move => {
                let Some(&a) = pts.first() else { break };
                out.push(vec![a]);
            }
            Verb::Line => {
                let Some(&a) = pts.first() else { break };
                if out.is_empty() {
                    out.push(Vec::new());
                }
                if let Some(l) = out.last_mut() {
                    l.push(a);
                }
            }
            Verb::Quad if pts.len() >= 2 => {
                let s = last(&out);
                let (c, e) = (pts[0], pts[1]);
                let Some(l) = out.last_mut() else { break };
                for k in 1..=STEPS_QUAD {
                    let t = k as f32 / STEPS_QUAD as f32;
                    let u = 1.0 - t;
                    l.push(Point::new(u * u * s.x + 2.0 * u * t * c.x + t * t * e.x, u * u * s.y + 2.0 * u * t * c.y + t * t * e.y));
                }
            }
            Verb::Cubic if pts.len() >= 3 => {
                let s = last(&out);
                let (c1, c2, e) = (pts[0], pts[1], pts[2]);
                let Some(l) = out.last_mut() else { break };
                for k in 1..=STEPS_CUBIC {
                    let t = k as f32 / STEPS_CUBIC as f32;
                    let u = 1.0 - t;
                    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                    l.push(Point::new(a * s.x + b * c1.x + c * c2.x + d * e.x, a * s.y + b * c1.y + c * c2.y + d * e.y));
                }
            }
            Verb::Close => {
                if let Some(l) = out.last_mut()
                    && let Some(&f) = l.first()
                {
                    l.push(f);
                    // Lo que siga sin `Move` empieza donde se cerro.
                    out.push(vec![f]);
                }
            }
            _ => break,
        }
    }
    out.retain(|l| !l.is_empty());
    out
}

fn polyline_length(l: &[Point]) -> f32 {
    l.windows(2).map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y)).sum()
}

fn point_at(lines: &[Vec<Point>], d: f32) -> Option<Point> {
    let mut left = d.max(0.0);
    let mut end = None;
    for l in lines {
        if end.is_none() {
            end = l.first().copied();
        }
        for w in l.windows(2) {
            let s = (w[1].x - w[0].x).hypot(w[1].y - w[0].y);
            if s > 0.0 && left <= s {
                let t = left / s;
                return Some(Point::new(w[0].x + (w[1].x - w[0].x) * t, w[0].y + (w[1].y - w[0].y) * t));
            }
            left -= s;
            end = Some(w[1]);
        }
    }
    end
}
