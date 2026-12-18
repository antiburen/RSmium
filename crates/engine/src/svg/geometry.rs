//! Geometria de los elementos de SVG para los scripts (`getBBox`, `getTotalLength`,
//! `getPointAtLength`), en las unidades de usuario del elemento: sin su propio `transform`, con
//! los de sus descendientes.
//!
//! Las curvas se miden sobre una poligonal fina, asi que las longitudes y las cajas de las curvas
//! son aproximadas (diferencias por debajo de la milesima). No soportado: el texto (su caja queda
//! vacia), `use` y lo que dibuja `<image>`.

use super::{MAX_DEPTH, Renderer, State, view_box};
use crate::limits::MAX_SVG_ITEMS;
use crate::util;
use rsm_css::StyleEngine;
use rsm_dom::{Document, Namespace, NodeId};
use rsm_gfx::path::Verb;
use rsm_gfx::{Builder, Color, Path, Point, Rect, Transform};
use rsm_text::TextShaper;
use std::collections::HashMap;

/// Tramos en que se parte cada curva para medirla.
const STEPS_QUAD: usize = 16;
const STEPS_CUBIC: usize = 32;

pub(crate) struct Geometry {
    /// `None`: no hay nada que medir (la caja es vacia).
    pub bbox: Option<Rect>,
    pub length: f32,
    pub point: Option<Point>,
}

/// Geometria de `node`. `viewport` es el tamano del `<svg>` mas externo, para los porcentajes
/// sin `viewBox`.
pub(crate) fn geometry(
    doc: &Document,
    styles: Option<(&StyleEngine, &super::Hidden)>,
    shaper: &TextShaper,
    node: NodeId,
    viewport: (f32, f32),
    at: Option<f32>,
) -> Option<Geometry> {
    doc.element(node).filter(|e| e.namespace == Namespace::Svg)?;
    let mut chain = vec![node];
    let mut cur = node;
    while let Some(p) = doc.get(cur).and_then(|x| x.parent()) {
        if !doc.element(p).is_some_and(|e| e.namespace == Namespace::Svg) || chain.len() > MAX_DEPTH {
            break;
        }
        chain.push(p);
        cur = p;
    }
    chain.reverse();
    let (styles, hidden) = (styles.map(|s| s.0), styles.map(|s| s.1));
    let color = styles.and_then(|s| s.style(chain[0])).map_or(Color::BLACK, |s| util::color(s.resolve_color(&s.text.color)));
    let mut r = Renderer { doc, styles, hidden, shaper, out: Builder::new(), items: 0, ids: HashMap::new(), view: viewport, shared: None };
    let mut st = State::new(color);
    for &a in &chain {
        st = r.state(a, &st);
        if doc.element(a).is_some_and(|e| e.name == *"svg")
            && let Some(vb) = view_box(doc, a)
        {
            r.view = (vb.w, vb.h);
        }
    }
    if let Some(p) = r.shape(node, &st) {
        let lines = flatten(&p);
        let length = lines.iter().map(|l| polyline_length(l)).sum();
        let point = at.and_then(|d| point_at(&lines, d));
        return Some(Geometry { bbox: bounds(lines.iter().flatten().copied(), None), length, point });
    }
    let mut bbox = None;
    collect(&mut r, node, &st, Transform::IDENTITY, 0, &mut bbox);
    Some(Geometry { bbox, length: 0.0, point: None })
}

/// Une las cajas de los descendientes dibujables de `n`, llevadas a su espacio.
fn collect(r: &mut Renderer, n: NodeId, st: &State, t: Transform, depth: usize, out: &mut Option<Rect>) {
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
            _ => {
                if let Some(p) = r.shape(c, &st) {
                    let pts = flatten(&p).into_iter().flatten().map(|q| tc.apply(q));
                    *out = bounds(pts, *out);
                }
            }
        }
    }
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
