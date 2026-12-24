//! Marcadores (`marker-start`, `marker-mid`, `marker-end`): una copia del `<marker>` citado en
//! cada vertice de un trazado, linea, polilinea o poligono.

use super::path::path_joints;
use super::props::length;
use super::{MAX_DEPTH, Renderer, State, empty_view_box, fit, view_box};
use crate::limits::MAX_SVG_ITEMS;
use rsm_dom::{Namespace, NodeId};
use rsm_gfx::path::Verb;
use rsm_gfx::{Path, Point, Rect, Transform};
use std::f32::consts::{PI, TAU};
use std::rc::Rc;

/// Punto del trazado donde va un marcador y hacia donde mira alli, en radianes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Vertex {
    at: Point,
    angle: f32,
}

/// Un tramo entre dos vertices, con la direccion de salida y la de llegada.
struct Segment {
    to: Point,
    out: Point,
    in_: Point,
}

fn direction(from: Point, candidates: [Point; 3]) -> Point {
    candidates.into_iter().map(|p| Point::new(p.x - from.x, p.y - from.y)).find(|d| d.x != 0.0 || d.y != 0.0).unwrap_or(Point::new(0.0, 0.0))
}

fn arrival(to: Point, candidates: [Point; 3]) -> Point {
    let d = direction(to, candidates);
    Point::new(-d.x, -d.y)
}

/// La bisectriz de las direcciones de llegada y salida; con una sola, esa.
fn bisector(arrives: Option<Point>, leaves: Option<Point>) -> f32 {
    let angle = |d: Option<Point>| d.filter(|d| d.x != 0.0 || d.y != 0.0).map(|d| d.y.atan2(d.x));
    match (angle(arrives), angle(leaves)) {
        (Some(a), Some(b)) => {
            let b = if (a - b).abs() > PI { b + TAU * (a - b).signum() } else { b };
            (a + b) / 2.0
        }
        (a, b) => a.or(b).unwrap_or(0.0),
    }
}

/// Los vertices de un trazado. `joints` son las ordenes que acaban en un punto que no lo es (las
/// curvas en que se parte un arco).
fn vertices(path: &Path, joints: &[usize]) -> Vec<Vertex> {
    let mut out = Vec::new();
    let mut points = path.points.iter().copied();
    let mut segments: Vec<Segment> = Vec::new();
    let (mut start, mut current) = (Point::new(0.0, 0.0), Point::new(0.0, 0.0));
    let mut joining = false;
    let mut pending = false;
    let mut joints = joints.iter().copied().peekable();
    for (i, verb) in path.verbs.iter().enumerate() {
        if out.len() + segments.len() > MAX_SVG_ITEMS {
            break;
        }
        let mut next = || points.next().unwrap_or_default();
        let segment = match verb {
            Verb::Move => {
                if pending {
                    subpath(&mut out, start, &segments, false);
                }
                segments.clear();
                current = next();
                start = current;
                pending = true;
                joining = false;
                continue;
            }
            Verb::Line => {
                let to = next();
                let d = direction(current, [to; 3]);
                Segment { to, out: d, in_: d }
            }
            Verb::Quad => {
                let (c, to) = (next(), next());
                Segment { to, out: direction(current, [c, to, to]), in_: arrival(to, [c, current, current]) }
            }
            Verb::Cubic => {
                let (a, b, to) = (next(), next(), next());
                Segment { to, out: direction(current, [a, b, to]), in_: arrival(to, [b, a, current]) }
            }
            Verb::Close => {
                let d = direction(current, [start; 3]);
                // Sin longitud, se llega como lo hizo el tramo anterior.
                let in_ = if d.x == 0.0 && d.y == 0.0 { segments.last().map_or(d, |s| s.in_) } else { d };
                segments.push(Segment { to: start, out: d, in_ });
                subpath(&mut out, start, &segments, true);
                segments.clear();
                current = start;
                pending = false;
                joining = false;
                continue;
            }
        };
        current = segment.to;
        pending = true;
        match segments.last_mut().filter(|_| joining) {
            Some(last) => (last.to, last.in_) = (segment.to, segment.in_),
            None => segments.push(segment),
        }
        while joints.peek().is_some_and(|&j| j < i) {
            joints.next();
        }
        joining = joints.peek() == Some(&i);
    }
    if pending {
        subpath(&mut out, start, &segments, false);
    }
    out
}

fn subpath(out: &mut Vec<Vertex>, start: Point, segments: &[Segment], closed: bool) {
    // Un tramo sin longitud toma la direccion del siguiente o del anterior.
    let real = |d: Point| (d.x != 0.0 || d.y != 0.0).then_some(d);
    let leaving = |i: usize| segments.iter().skip(i).find_map(|s| real(s.out));
    let arriving = |i: usize| segments[..i].iter().rev().find_map(|s| real(s.in_));
    let wrap_in = if closed { arriving(segments.len()) } else { None };
    let wrap_out = if closed { leaving(0) } else { None };
    out.push(Vertex { at: start, angle: bisector(wrap_in, leaving(0)) });
    for (i, s) in segments.iter().enumerate() {
        let next = if i + 1 < segments.len() { leaving(i + 1) } else { wrap_out };
        out.push(Vertex { at: s.to, angle: bisector(arriving(i + 1), next) });
    }
}

/// `orient` con un angulo fijo.
fn fixed_angle(v: &str) -> f32 {
    let v = v.trim();
    let split = v.find(|c: char| c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E')).unwrap_or(v.len());
    let n: f32 = v[..split].parse().ok().filter(|n: &f32| n.is_finite()).unwrap_or(0.0);
    match v[split..].to_ascii_lowercase().as_str() {
        "rad" => n,
        "turn" => n * TAU,
        "grad" => n * PI / 200.0,
        _ => n.to_radians(),
    }
}

impl Renderer<'_> {
    /// Los marcadores de una forma, encima de ella.
    pub(super) fn markers(&mut self, n: NodeId, path: &Path, st: &State, depth: usize) {
        if st.markers.iter().all(Option::is_none) || depth >= MAX_DEPTH {
            return;
        }
        let Some(e) = self.doc.element(n) else { return };
        let joints = match &*e.name.as_str() {
            "path" => self.path_data(n).as_deref().map_or_else(Vec::new, path_joints),
            "line" | "polyline" | "polygon" => Vec::new(),
            _ => return,
        };
        let vertices = vertices(path, &joints);
        let last = vertices.len().saturating_sub(1);
        for (i, v) in vertices.iter().enumerate() {
            // Con un solo vertice van el de principio y el de fin.
            let kinds: &[usize] = match (i == 0, i == last) {
                (true, true) => &[0, 2],
                (true, false) => &[0],
                (false, true) => &[2],
                (false, false) => &[1],
            };
            for &kind in kinds {
                if self.items > MAX_SVG_ITEMS {
                    return;
                }
                if let Some(id) = st.markers[kind].clone() {
                    self.marker(&id, *v, kind == 0, st, depth);
                }
            }
        }
    }

    fn marker(&mut self, id: &Rc<str>, v: Vertex, start: bool, st: &State, depth: usize) {
        let Some(m) = self.ids.get(id) else { return };
        if !self.doc.element(m).is_some_and(|e| e.namespace == Namespace::Svg && e.name == *"marker") {
            return;
        }
        self.items += 1;
        let mut state = self.inherited_state(m);
        state.context = Some(Rc::new((st.fill.clone(), st.stroke.clone())));
        let attr = |name: &str| self.doc.attr(m, name).map(str::trim);
        let size = |name: &str, base: f32| attr(name).and_then(|s| length(s, base, state.font_size)).unwrap_or(3.0);
        let (w, h) = (size("markerWidth", self.view.0), size("markerHeight", self.view.1));
        let scale = if attr("markerUnits") == Some("userSpaceOnUse") {
            1.0
        } else if st.non_scaling {
            // El grosor que se ve, en unidades del elemento.
            st.width / self.host.mean_scale().max(1e-6)
        } else {
            st.width
        };
        if !(w > 0.0 && h > 0.0 && scale > 0.0) {
            return;
        }
        let vb = view_box(self.doc, m);
        if vb.is_none() && empty_view_box(self.doc, m) {
            return;
        }
        let content = vb.map_or(Transform::IDENTITY, |vb| fit(vb, w, h, attr("preserveAspectRatio")));
        let area = vb.unwrap_or(Rect::new(0.0, 0.0, w, h));
        let coordinate = |name: &str, from: f32, size: f32, low: &str, high: &str| match attr(name) {
            Some("center") => from + size / 2.0,
            Some(k) if k == low => from,
            Some(k) if k == high => from + size,
            Some(s) => length(s, size, state.font_size).unwrap_or(0.0),
            None => 0.0,
        };
        let anchor = content.apply(Point::new(coordinate("refX", area.x, area.w, "left", "right"), coordinate("refY", area.y, area.h, "top", "bottom")));
        let angle = match attr("orient") {
            Some("auto") => v.angle,
            Some("auto-start-reverse") => v.angle + if start { PI } else { 0.0 },
            Some(a) => fixed_angle(a),
            None => 0.0,
        };
        let place = Transform::translate(v.at.x, v.at.y)
            .pre(&Transform::rotate(angle))
            .pre(&Transform::scale(scale, scale))
            .pre(&Transform::translate(-anchor.x, -anchor.y));
        let visible = matches!(self.prop(m, "overflow").as_deref().map(str::trim), Some("visible" | "auto"));
        let old = self.view;
        self.view = (area.w, area.h);
        let host = self.push(place);
        if !visible {
            self.out.push_clip_rect(Rect::new(0.0, 0.0, w, h));
        }
        let inner = self.push(content);
        self.children(m, &state, depth + 1);
        self.pop(inner);
        if !visible {
            self.out.pop_clip();
        }
        self.pop(host);
        self.view = old;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::parse_path;

    fn angles(d: &str) -> Vec<(f32, f32, f32)> {
        // Los angulos, entre -180 y 180 grados.
        let degrees = |a: f32| 180.0 - (180.0 - a.to_degrees().round()).rem_euclid(360.0);
        vertices(&parse_path(d), &path_joints(d)).iter().map(|v| (v.at.x.round(), v.at.y.round(), degrees(v.angle))).collect()
    }

    #[test]
    fn directions_at_each_vertex() {
        assert_eq!(angles("M0 0H10V10"), [(0.0, 0.0, 0.0), (10.0, 0.0, 45.0), (10.0, 10.0, 90.0)]);
        // Cerrado: el primero y el ultimo miran entre el cierre y el primer tramo.
        assert_eq!(angles("M0 0H10V10H0Z"), [(0.0, 0.0, -45.0), (10.0, 0.0, 45.0), (10.0, 10.0, 135.0), (0.0, 10.0, -135.0), (0.0, 0.0, -45.0)]);
        // Un arco largo se dibuja con varias curvas, pero solo tiene sus dos extremos.
        assert_eq!(angles("M0 0A10 10 0 1 1 10 10").len(), 2);
        // Tramos sin longitud.
        assert_eq!(angles("M0 0L0 0L10 0"), [(0.0, 0.0, 0.0), (0.0, 0.0, 0.0), (10.0, 0.0, 0.0)]);
        assert!(angles("").is_empty());
        assert_eq!(angles("M5 5"), [(5.0, 5.0, 0.0)]);
    }

    #[test]
    fn fixed_orientations() {
        assert_eq!(fixed_angle("90"), PI / 2.0);
        assert_eq!(fixed_angle("0.25turn"), PI / 2.0);
        assert_eq!(fixed_angle("x"), 0.0);
    }
}
