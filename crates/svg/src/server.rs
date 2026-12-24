//! Pinturas de SVG: color, gradientes y patrones (`fill="url(#id)"`), con la herencia de
//! atributos y contenido de la plantilla que se cite con `href`.
//!
//! No soportado: patrones en el relleno de texto (se usa el color alternativo, si lo hay).

use super::geometry::flatten;
use super::path::parse_transform;
use super::props::{length, opacity, parse_color_in};
use super::{Ink, MAX_DEPTH, Renderer, State, fit, transformed, view_box};
use crate::limits::MAX_SVG_ITEMS;
use rsm_dom::{Namespace, NodeId};
use rsm_gfx::list::{GradientKind, Spread};
use rsm_gfx::path::stroke_polygons;
use rsm_gfx::{Color, FillRule, Gradient, Paint, Path, Point, Rect, Stroke, Transform};
use std::sync::Arc;

/// Teselas de un patron y ordenes de dibujo que pueden sumar como mucho.
const MAX_TILES: u32 = 1 << 16;
const MAX_TILED_ITEMS: usize = 200_000;
/// Puntos intermedios entre dos paradas al interpolar en RGB lineal.
const LINEAR_STEPS: u32 = 8;

/// sRGB (0 a 1) a lineal y de vuelta.
fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// Paradas intermedias para que la interpolacion en sRGB siga a la de RGB lineal.
fn linear_stops(stops: &[(f32, Color)]) -> Vec<(f32, Color)> {
    let mut out = Vec::with_capacity(stops.len() * LINEAR_STEPS as usize);
    for w in stops.windows(2) {
        let ((a, ca), (b, cb)) = (w[0], w[1]);
        out.push((a, ca));
        for k in 1..LINEAR_STEPS {
            let t = k as f32 / LINEAR_STEPS as f32;
            let mix = |x: u8, y: u8| {
                let (x, y) = (to_linear(f32::from(x) / 255.0), to_linear(f32::from(y) / 255.0));
                (to_srgb(x + (y - x) * t) * 255.0).round() as u8
            };
            let alpha = (f32::from(ca.a) + (f32::from(cb.a) - f32::from(ca.a)) * t).round() as u8;
            out.push((a + (b - a) * t, Color { r: mix(ca.r, cb.r), g: mix(ca.g, cb.g), b: mix(ca.b, cb.b), a: alpha }));
        }
    }
    out.extend(stops.last().copied());
    out
}

impl Renderer<'_> {
    pub(super) fn ink(&self, i: &Ink, alpha: f32, bounds: Rect) -> Option<Paint> {
        let solid = |c: Color| (c.a > 0 && alpha > 0.0).then(|| Paint::Solid(c.with_alpha_f(alpha)));
        match i {
            Ink::None => None,
            Ink::Color(c) => solid(*c),
            Ink::Ref(id, other) => match self.ids.get(id) {
                Some(n) if !self.is_pattern(n) => self.gradient(n, alpha, bounds),
                _ => other.and_then(solid),
            },
        }
    }

    fn is_pattern(&self, n: NodeId) -> bool {
        self.doc.element(n).is_some_and(|e| e.namespace == Namespace::Svg && e.name == *"pattern")
    }

    /// El `<pattern>` al que apunta una pintura.
    pub(super) fn pattern_of(&self, i: &Ink) -> Option<NodeId> {
        let Ink::Ref(id, _) = i else { return None };
        self.ids.get(id).filter(|n| self.is_pattern(*n))
    }

    /// Atributo de una pintura o de la primera de las que referencia.
    fn server_attr(&self, n: NodeId, name: &str) -> Option<String> {
        let mut n = n;
        for _ in 0..8 {
            if let Some(v) = self.doc.attr(n, name) {
                return Some(v.to_string());
            }
            n = self.href(n)?;
        }
        None
    }

    /// `gradientTransform` y `patternTransform`: solo una lista de transformaciones cuenta como
    /// declarada; vacio o invalido se hereda de la plantilla.
    fn server_transform(&self, n: NodeId, name: &str) -> Transform {
        const FUNCTIONS: [&str; 6] = ["matrix", "translate", "scale", "rotate", "skewX", "skewY"];
        let mut n = n;
        for _ in 0..8 {
            if let Some(v) = self.doc.attr(n, name).filter(|v| FUNCTIONS.iter().any(|f| v.trim_start().starts_with(f))) {
                return parse_transform(v);
            }
            let Some(next) = self.href(n) else { break };
            n = next;
        }
        Transform::IDENTITY
    }

    /// El estado de un elemento por la herencia de sus antecesores, no por quien lo referencia.
    pub(super) fn inherited_state(&self, n: NodeId) -> State {
        let mut chain = vec![n];
        let mut cur = n;
        while let Some(p) = self.doc.get(cur).and_then(|x| x.parent()) {
            if !self.doc.element(p).is_some_and(|e| e.namespace == Namespace::Svg) || chain.len() > MAX_DEPTH {
                break;
            }
            chain.push(p);
            cur = p;
        }
        let color = self.computed(cur).map_or(Color::BLACK, |s| crate::util::color(s.resolve_color(&s.text.color)));
        chain.iter().rev().fold(State::new(color), |st, &e| self.state(e, &st))
    }

    fn stops(&self, n: NodeId, alpha: f32) -> Vec<(f32, Color)> {
        let mut n = n;
        for _ in 0..8 {
            let mut v: Vec<(f32, Color)> = Vec::new();
            for s in self.doc.children(n).filter(|c| self.doc.element(*c).is_some_and(|e| e.name == *"stop")).take(256) {
                let at = self.doc.attr(s, "offset").and_then(opacity).unwrap_or(0.0);
                let c = match self.prop(s, "stop-color") {
                    Some(value) => {
                        let current = if value.to_ascii_lowercase().contains("currentcolor") { self.inherited_state(s).color } else { Color::BLACK };
                        parse_color_in(&value, current, false).unwrap_or(Color::BLACK)
                    }
                    None => Color::BLACK,
                };
                let a = self.prop(s, "stop-opacity").and_then(|v| opacity(&v)).unwrap_or(1.0);
                let at = at.max(v.last().map_or(0.0, |l| l.0));
                v.push((at, c.with_alpha_f(a * alpha)));
            }
            if !v.is_empty() {
                return v;
            }
            match self.href(n) {
                Some(next) => n = next,
                None => break,
            }
        }
        Vec::new()
    }

    /// `color-interpolation: linearRGB`, heredada.
    fn linear_rgb(&self, n: NodeId) -> bool {
        let mut n = Some(n);
        for _ in 0..MAX_DEPTH {
            let Some(e) = n else { break };
            if let Some(v) = self.prop(e, "color-interpolation") {
                return v.trim().eq_ignore_ascii_case("linearrgb");
            }
            n = self.doc.get(e).and_then(|x| x.parent());
        }
        false
    }

    fn gradient(&self, n: NodeId, alpha: f32, b: Rect) -> Option<Paint> {
        let name = self.doc.element(n)?.name.as_str();
        let stops = self.stops(n, alpha);
        let last = stops.last()?.1;
        if stops.len() == 1 {
            return Some(Paint::Solid(last));
        }
        let user = self.server_attr(n, "gradientUnits").is_some_and(|u| u == "userSpaceOnUse");
        let (w, h) = if user { self.view } else { (1.0, 1.0) };
        let num = |a: &str, base: f32, d: &str| {
            let v = self.server_attr(n, a);
            length(v.as_deref().unwrap_or(d), base, 16.0).unwrap_or(0.0)
        };
        let diag = (w * w + h * h).sqrt() / std::f32::consts::SQRT_2;
        let kind = match &*name {
            "linearGradient" => {
                GradientKind::Linear { start: Point::new(num("x1", w, "0%"), num("y1", h, "0%")), end: Point::new(num("x2", w, "100%"), num("y2", h, "0%")) }
            }
            "radialGradient" => {
                let c = Point::new(num("cx", w, "50%"), num("cy", h, "50%"));
                let r = num("r", diag, "50%");
                let f = |a: &str, base: f32, d: f32| self.server_attr(n, a).and_then(|v| length(&v, base, 16.0)).unwrap_or(d);
                let c0 = Point::new(f("fx", w, c.x), f("fy", h, c.y));
                let r0 = num("fr", diag, "0%").max(0.0);
                // Sin radio, o con los dos circulos iguales, queda el color de la ultima parada.
                if r <= 0.0 || (c0 == c && r0 >= r) {
                    return Some(Paint::Solid(last));
                }
                GradientKind::Radial { c0, r0, c1: c, r1: r }
            }
            _ => return None,
        };
        let spread = match self.server_attr(n, "spreadMethod").as_deref() {
            Some("repeat") => Spread::Repeat,
            Some("reflect") => Spread::Reflect,
            _ => Spread::Pad,
        };
        let mut t = self.server_transform(n, "gradientTransform");
        if !user {
            if b.w <= 0.0 || b.h <= 0.0 {
                return None;
            }
            t = Transform::new(b.w, 0.0, 0.0, b.h, b.x, b.y).pre(&t);
        }
        let stops = if self.linear_rgb(n) { linear_stops(&stops) } else { stops };
        Some(Paint::Gradient(Arc::new(Gradient { kind, stops, spread, transform: t })))
    }

    /// Rellena `area` (en unidades de usuario, con caja `b`) con el patron `n`: se recorta a ella
    /// y se repite la tesela.
    fn tile(&mut self, n: NodeId, area: Path, rule: FillRule, b: Rect, alpha: f32, depth: usize) {
        if depth >= MAX_DEPTH || alpha <= 0.0 || self.items > MAX_SVG_ITEMS {
            return;
        }
        let user = self.server_attr(n, "patternUnits").is_some_and(|u| u == "userSpaceOnUse");
        let (vw, vh) = self.view;
        let num = |a: &str, base: f32| {
            let v = self.server_attr(n, a);
            let base = if user { base } else { 1.0 };
            v.and_then(|v| length(&v, base, 16.0)).unwrap_or(0.0)
        };
        let (mut x, mut y, mut w, mut h) = (num("x", vw), num("y", vh), num("width", vw), num("height", vh));
        if !user {
            (x, y, w, h) = (b.x + x * b.w, b.y + y * b.h, w * b.w, h * b.h);
        }
        if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
            return;
        }
        let transform = self.server_transform(n, "patternTransform");
        let Some(back) = transform.invert() else { return };
        // Las teselas que tocan la caja, en el espacio del patron.
        let corners = [(b.x, b.y), (b.x + b.w, b.y), (b.x, b.y + b.h), (b.x + b.w, b.y + b.h)].map(|(px, py)| back.apply(Point::new(px, py)));
        let low = |v: [f32; 4]| v.into_iter().fold(f32::MAX, f32::min);
        let high = |v: [f32; 4]| v.into_iter().fold(f32::MIN, f32::max);
        let (xs, ys) = (corners.map(|p| p.x), corners.map(|p| p.y));
        let (i0, i1) = (((low(xs) - x) / w).floor(), ((high(xs) - x) / w).ceil().max(((low(xs) - x) / w).floor() + 1.0));
        let (j0, j1) = (((low(ys) - y) / h).floor(), ((high(ys) - y) / h).ceil().max(((low(ys) - y) / h).floor() + 1.0));
        let (columns, rows) = ((i1 - i0) as u32, (j1 - j0) as u32);
        if columns.checked_mul(rows).is_none_or(|t| t == 0 || t > MAX_TILES) {
            return;
        }
        // El contenido es el de la primera plantilla que tenga.
        let mut content = n;
        for _ in 0..8 {
            if self.doc.children(content).any(|c| self.doc.element(c).is_some()) {
                break;
            }
            let Some(next) = self.href(content) else { break };
            content = next;
        }
        let inner = match self.server_attr(n, "viewBox").and_then(|_| {
            let mut v = n;
            for _ in 0..8 {
                if let Some(vb) = view_box(self.doc, v) {
                    return Some((vb, v));
                }
                v = self.href(v)?;
            }
            None
        }) {
            Some((vb, from)) => fit(vb, w, h, self.doc.attr(from, "preserveAspectRatio")),
            None if self.server_attr(n, "patternContentUnits").is_some_and(|u| u == "objectBoundingBox") => Transform::scale(b.w, b.h),
            None => Transform::IDENTITY,
        };
        let state = self.inherited_state(content);
        self.out.push_clip_path(area, rule);
        if alpha < 1.0 {
            self.out.push_layer(alpha.min(1.0), rsm_gfx::BlendMode::Normal, Vec::new());
        }
        let host = self.host;
        if !transform.is_identity() {
            self.push(transform);
        }
        let mut first: Option<(usize, usize)> = None;
        let zoom = self.pics.enter(&transform.pre(&inner));
        'rows: for j in 0..rows {
            for i in 0..columns {
                let (tx, ty) = (x + (i0 + i as f32) * w, y + (j0 + j as f32) * h);
                let tiles = self.push(Transform::translate(tx, ty));
                self.out.push_clip_rect(Rect::new(0.0, 0.0, w, h));
                match first {
                    // Las demas teselas repiten las ordenes de la primera.
                    Some((from, to)) => self.out.replay(from, to),
                    None => {
                        let from = self.out.mark();
                        let tile = self.push(inner);
                        self.children(content, &state, depth + 1);
                        self.pop(tile);
                        first = Some((from, self.out.mark()));
                    }
                }
                self.out.pop_clip();
                self.pop(tiles);
                if self.out.mark() > MAX_TILED_ITEMS {
                    break 'rows;
                }
            }
        }
        self.pics.zoom = zoom;
        if !transform.is_identity() {
            self.pop(host);
        }
        if alpha < 1.0 {
            self.out.pop_layer();
        }
        self.out.pop_clip();
    }

    /// Relleno de una forma, con color, gradiente o patron.
    pub(super) fn fill(&mut self, p: &Path, st: &State, rule: FillRule, depth: usize) {
        if let Some(n) = self.pattern_of(&st.fill) {
            self.tile(n, p.clone(), rule, p.bounds(), st.fill_opacity, depth);
        } else if let Some(paint) = self.ink(&st.fill, st.fill_opacity, p.bounds()) {
            self.out.fill_path(p.clone(), rule, paint);
        }
    }

    pub(super) fn stroke(&mut self, p: &Path, st: &State, depth: usize) {
        if st.width <= 0.0 || st.width.is_nan() {
            return;
        }
        let style = Stroke { width: st.width, cap: st.cap, join: st.join, miter_limit: st.miter, dashes: st.dashes.to_vec(), dash_offset: st.dash_offset };
        // `non-scaling-stroke`: el contorno se traza en las coordenadas del `<svg>` exterior y
        // vuelve a las del elemento, donde van la pintura y las transformaciones.
        let host = st.non_scaling.then(|| self.host.invert().map(|back| (self.host, back))).flatten();
        let pattern = self.pattern_of(&st.stroke);
        if pattern.is_none() && host.is_none() {
            if let Some(paint) = self.ink(&st.stroke, st.stroke_opacity, p.bounds()) {
                self.out.stroke_path(p.clone(), style, paint);
            }
            return;
        }
        let outline = outline(p, &style, host);
        if outline.verbs.is_empty() {
            return;
        }
        match pattern {
            // Con patron, se recorta al contorno del trazo.
            Some(n) => self.tile(n, outline, FillRule::NonZero, p.bounds(), st.stroke_opacity, depth),
            None => {
                if let Some(paint) = self.ink(&st.stroke, st.stroke_opacity, p.bounds()) {
                    self.out.fill_path(outline, FillRule::NonZero, paint);
                }
            }
        }
    }
}

/// El trazo de `p` como contorno que rellenar. Con `host`, la transformacion al espacio donde
/// se traza y su inversa.
fn outline(p: &Path, style: &Stroke, host: Option<(Transform, Transform)>) -> Path {
    let moved = host.map(|(to, _)| transformed(p, &to));
    let lines: Vec<(Vec<(f32, f32)>, bool)> = flatten(moved.as_ref().unwrap_or(p))
        .into_iter()
        .map(|l| {
            let closed = l.len() > 2 && l.first() == l.last();
            (l.into_iter().map(|q| (q.x, q.y)).collect(), closed)
        })
        .collect();
    let mut outline = Path::new();
    for poly in stroke_polygons(&lines, style, 0.1) {
        let mut points = poly.into_iter().map(|(x, y)| host.map_or((x, y), |(_, back)| back.apply_xy(x, y)));
        let Some((x, y)) = points.next() else { continue };
        outline.move_to(x, y);
        for (x, y) in points {
            outline.line_to(x, y);
        }
        outline.close();
    }
    outline
}
