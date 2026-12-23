//! Gradientes de CSS convertidos a los del rasterizador.
//!
//! El rasterizador interpola en sRGB premultiplicado; los demas espacios de color se aproximan
//! con paradas intermedias.

use crate::util;
use rsm_css::values::{Extent, Gradient, GradientKind, GradientStop, LinearDirection, RadialSize};
use rsm_css::{AbsColor, ColorSpace};
use rsm_gfx::list::{Gradient as Out, GradientKind as Kind, Spread};
use rsm_gfx::{Paint, Point, Rect, Transform};
use std::sync::Arc;

/// Paradas maximas tras subdividir.
const MAX_STOPS: usize = 256;

/// Gradiente sobre la caja `r` (pixeles fisicos, `s` por px CSS). `None` si no pinta nada.
pub(super) fn build(g: &Gradient, r: Rect, s: f32, current: AbsColor) -> Option<Paint> {
    let (w, h) = (r.w, r.h);
    let c = Point::new(r.x + w / 2.0, r.y + h / 2.0);
    // Geometria con la linea del gradiente de 0 a 1 y su longitud en pixeles.
    enum Geo {
        Linear(Point, Point),
        Radial(Point, f32, f32),
        Conic(Point, f32),
        /// Dos circulos, cada uno con su centro y su radio.
        Cones((Point, f32), (Point, f32)),
    }
    let (geo, len) = match &g.kind {
        GradientKind::Linear(d) => {
            let (dx, dy) = match *d {
                LinearDirection::Angle(a) => (a.to_radians().sin(), -a.to_radians().cos()),
                LinearDirection::Corner { right, bottom } => {
                    let (x, y) = (if right { h } else { -h }, if bottom { w } else { -w });
                    let n = (x * x + y * y).sqrt().max(1e-6);
                    (x / n, y / n)
                }
            };
            let len = (w * dx).abs() + (h * dy).abs();
            let half = Point::new(dx * len / 2.0, dy * len / 2.0);
            (Geo::Linear(Point::new(c.x - half.x, c.y - half.y), Point::new(c.x + half.x, c.y + half.y)), len)
        }
        GradientKind::Radial { size, position } => {
            let p = Point::new(r.x + position.x.resolve(w / s) * s, r.y + position.y.resolve(h / s) * s);
            let (l, rt, t, b) = ((p.x - r.x).abs(), (r.right() - p.x).abs(), (p.y - r.y).abs(), (r.bottom() - p.y).abs());
            let corner = |far: bool| {
                let pick = |a: f32, b: f32| if far { a.max(b) } else { a.min(b) };
                (pick(l, rt), pick(t, b))
            };
            let (rx, ry) = match size {
                RadialSize::Circle(v) => (v * s, v * s),
                RadialSize::Ellipse(x, y) => (x.resolve(w / s) * s, y.resolve(h / s) * s),
                RadialSize::Extent { circle, extent } => {
                    let far = matches!(extent, Extent::FarthestSide | Extent::FarthestCorner);
                    let (x, y) = corner(far);
                    let side = matches!(extent, Extent::ClosestSide | Extent::FarthestSide);
                    match (circle, side) {
                        (true, true) => {
                            let v = if far { x.max(y) } else { x.min(y) };
                            (v, v)
                        }
                        (true, false) => {
                            let v = (x * x + y * y).sqrt();
                            (v, v)
                        }
                        (false, true) => (x, y),
                        (false, false) => (x * std::f32::consts::SQRT_2, y * std::f32::consts::SQRT_2),
                    }
                }
            };
            (Geo::Radial(p, rx.max(0.01), ry.max(0.01)), rx.max(0.01))
        }
        GradientKind::Points { from, to, radii } => {
            let at = |p: &rsm_css::values::Point| Point::new(r.x + p.x.resolve(w / s) * s, r.y + p.y.resolve(h / s) * s);
            let (a, b) = (at(from), at(to));
            // Las posiciones son porcentajes del recorrido, mida lo que mida.
            match radii {
                Some((r0, r1)) => (Geo::Cones((a, r0 * s), (b, r1 * s)), 100.0 * s),
                None => (Geo::Linear(a, b), (b.x - a.x).hypot(b.y - a.y).max(1e-3)),
            }
        }
        GradientKind::Conic { from, position } => {
            let p = Point::new(r.x + position.x.resolve(w / s) * s, r.y + position.y.resolve(h / s) * s);
            // Las posiciones son porcentajes de vuelta: una "longitud" de 100 las deja igual.
            (Geo::Conic(p, *from), 100.0 * s)
        }
    };
    let mut stops = resolve(g, len / s, current);
    let (first, last) = (stops.first()?.0, stops.last()?.0);
    if last - first < 1e-5 {
        if !g.repeating {
            // Todas las paradas coinciden: un corte seco en ese punto.
            let (a, b) = (stops[0].1, stops[stops.len() - 1].1);
            stops = vec![(first - 1e-4, a), (first, a), (first, b), (first + 1e-4, b)];
        } else {
            return Some(Paint::Solid(util::color(stops.last()?.1)));
        }
    }
    let (first, last) = (stops.first()?.0, stops.last()?.0);
    let span = last - first;
    let stops: Vec<(f32, rsm_gfx::Color)> = stops.iter().map(|(p, c)| ((p - first) / span, util::color(*c))).collect();
    let spread = if g.repeating { Spread::Repeat } else { Spread::Pad };
    let at = |a: Point, b: Point, t: f32| Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
    let (kind, transform) = match geo {
        Geo::Linear(a, b) => (Kind::Linear { start: at(a, b, first), end: at(a, b, last) }, Transform::IDENTITY),
        Geo::Radial(p, rx, ry) => {
            let o = Point::new(0.0, 0.0);
            // Los radios negativos no existen: lo anterior al centro toma el primer color.
            let (r0, r1) = ((rx * first).max(0.0), (rx * last).max(0.01));
            (Kind::Radial { c0: o, r0, c1: o, r1 }, Transform::translate(p.x, p.y).pre(&Transform::scale(1.0, ry / rx)))
        }
        Geo::Cones((c0, r0), (c1, r1)) => {
            let radius = |t: f32| (r0 + (r1 - r0) * t).max(0.0);
            (Kind::Radial { c0: at(c0, c1, first), r0: radius(first), c1: at(c0, c1, last), r1: radius(last) }, Transform::IDENTITY)
        }
        Geo::Conic(p, from) => (Kind::Conic { center: p, start_angle: from + 360.0 * first, end_angle: from + 360.0 * last }, Transform::IDENTITY),
    };
    let spread = if matches!(kind, Kind::Conic { .. }) && !g.repeating && span < 1.0 { Spread::Pad } else { spread };
    Some(Paint::Gradient(Arc::new(Out { kind, stops, spread, transform })))
}

/// Paradas con su posicion como fraccion de la linea, en orden.
fn resolve(g: &Gradient, len: f32, current: AbsColor) -> Vec<(f32, AbsColor)> {
    let len = len.max(1e-6);
    // (posicion, color) o pista (posicion).
    let mut raw: Vec<(Option<f32>, Option<AbsColor>)> = Vec::new();
    for s in g.stops.iter().take(MAX_STOPS) {
        match s {
            GradientStop::Color(c, p) => raw.push((p.as_ref().map(|p| p.resolve(len) / len), Some(c.resolve(current)))),
            GradientStop::Hint(p) => raw.push((Some(p.resolve(len) / len), None)),
        }
    }
    let n = raw.len();
    if n == 0 {
        return Vec::new();
    }
    if raw[0].0.is_none() {
        raw[0].0 = Some(0.0);
    }
    if raw[n - 1].0.is_none() {
        raw[n - 1].0 = Some(1.0);
    }
    // Ninguna parada queda antes que la anterior; las que faltan se reparten.
    let mut max = f32::MIN;
    let mut i = 0;
    while i < n {
        match raw[i].0 {
            Some(p) => {
                max = max.max(if p.is_finite() { p } else { 0.0 });
                raw[i].0 = Some(max);
                i += 1;
            }
            None => {
                let j = (i..n).find(|k| raw[*k].0.is_some()).unwrap_or(n - 1);
                let end = raw[j].0.unwrap_or(max).max(max);
                let count = (j - i + 1) as f32;
                for (k, r) in raw[i..j].iter_mut().enumerate() {
                    r.0 = Some(max + (end - max) * (k + 1) as f32 / count);
                }
                i = j;
            }
        }
    }
    let mut out: Vec<(f32, AbsColor)> = Vec::new();
    let srgb = matches!(g.space, ColorSpace::Srgb | ColorSpace::Legacy);
    let mut hint: Option<f32> = None;
    for (p, c) in raw {
        let p = p.unwrap_or(0.0);
        let Some(c) = c else {
            hint = Some(p);
            continue;
        };
        if let Some(&(p0, c0)) = out.last() {
            let span = p - p0;
            let steps = if span > 0.0 && (!srgb || hint.is_some()) && out.len() < MAX_STOPS { 8 } else { 0 };
            // Con una pista, el punto medio de la mezcla se desplaza a su posicion.
            let k = hint.map(|h| ((h - p0) / span.max(1e-6)).clamp(0.001, 0.999));
            for i in 1..steps {
                let t = i as f32 / steps as f32;
                let mixed = match k {
                    Some(k) => t.powf(0.5f32.ln() / k.ln()),
                    None => t,
                };
                out.push((p0 + span * t, c0.mix(c, mixed, g.space, g.hue)));
            }
        }
        hint = None;
        out.push((p, c));
    }
    out
}
