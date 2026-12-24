//! La geometria de Motion Path: aplana el camino, guarda las longitudes acumuladas y dice en que
//! punto y con que direccion queda lo que ha recorrido una distancia.

use super::{CoordBox, OffsetPath, OffsetPosition, OffsetRotate, PathShape, Ray, RaySize};
use crate::calc::LengthPercentage;
use crate::values::{BasicShape, Extent, PathData, Point, Segment, ShapeRadius};
use std::rc::Rc;

/// Puntos de un camino aplanado, como mucho.
const MAX_POINTS: usize = 65_536;
/// Lo que la poligonal puede separarse de la curva, en pixeles.
const TOLERANCE: f32 = 0.1;
/// Puntos del camino de una elipse.
const ELLIPSE_STEPS: usize = 360;

type P = (f32, f32);

/// Grados de la recta de `a` a `b`, 0 hacia la derecha y en el sentido del reloj.
fn direction(a: P, b: P) -> f32 {
    (b.1 - a.1).atan2(b.0 - a.0).to_degrees()
}

/// Un camino aplanado. Los saltos (`M`) no suman longitud.
#[derive(Debug, Default, PartialEq)]
pub struct Track {
    points: Vec<P>,
    /// Longitud recorrida hasta cada punto.
    lengths: Vec<f32>,
    /// Direccion (grados) al salir y al llegar del tramo que acaba en cada punto: en las curvas es
    /// la de la curva, no la de la cuerda que la aproxima.
    tangents: Vec<(f32, f32)>,
    /// Acaba donde empieza: las distancias dan la vuelta.
    closed: bool,
}

impl Track {
    fn move_to(&mut self, p: P) {
        if self.points.len() < MAX_POINTS {
            let at = self.length();
            self.points.push(p);
            self.lengths.push(at);
            self.tangents.push((0.0, 0.0));
        }
    }

    fn line_to(&mut self, p: P) {
        self.segment_to(p, None);
    }

    /// Un tramo hasta `p`; sin `tangents`, las de la recta.
    fn segment_to(&mut self, p: P, tangents: Option<(f32, f32)>) {
        let Some(&last) = self.points.last() else { return self.move_to(p) };
        let d = (p.0 - last.0).hypot(p.1 - last.1);
        if d > 0.0 && d.is_finite() && self.points.len() < MAX_POINTS {
            let at = self.length() + d;
            self.points.push(p);
            self.lengths.push(at);
            self.tangents.push(tangents.unwrap_or_else(|| (direction(last, p), direction(last, p))));
        }
    }

    fn cubic_to(&mut self, a: P, b: P, to: P) {
        let Some(&from) = self.points.last() else { return self.move_to(to) };
        self.subdivide([from, a, b, to], 0);
    }

    fn subdivide(&mut self, c: [P; 4], depth: u32) {
        // Lo que se separan los puntos de control de donde irian en una recta.
        let off = |p: P, t: f32| (p.0 - (c[0].0 + (c[3].0 - c[0].0) * t)).abs() + (p.1 - (c[0].1 + (c[3].1 - c[0].1) * t)).abs();
        if depth >= 16 || self.points.len() >= MAX_POINTS || off(c[1], 1.0 / 3.0).max(off(c[2], 2.0 / 3.0)) <= TOLERANCE {
            // Un punto de control pegado a su extremo no dice direccion: vale el siguiente.
            let start = [c[1], c[2], c[3]].into_iter().find(|p| *p != c[0]);
            let end = [c[2], c[1], c[0]].into_iter().find(|p| *p != c[3]);
            let tangents = start.zip(end).map(|(s, e)| (direction(c[0], s), direction(e, c[3])));
            return self.segment_to(c[3], tangents);
        }
        let mid = |a: P, b: P| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let (ab, bc, cd) = (mid(c[0], c[1]), mid(c[1], c[2]), mid(c[2], c[3]));
        let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
        let m = mid(abc, bcd);
        self.subdivide([c[0], ab, abc, m], depth + 1);
        self.subdivide([m, bcd, cd, c[3]], depth + 1);
    }

    pub fn length(&self) -> f32 {
        self.lengths.last().copied().unwrap_or(0.0)
    }

    /// Punto y direccion (grados, 0 hacia la derecha) tras recorrer `distance`: un camino cerrado
    /// da la vuelta y uno abierto se queda en sus extremos. `None` sin ningun punto.
    pub fn at(&self, distance: f32) -> Option<(P, f32)> {
        let length = self.length();
        let first = *self.points.first()?;
        if length.is_nan() || length <= 0.0 {
            return Some((first, 0.0));
        }
        let d = if !distance.is_finite() {
            0.0
        } else if self.closed {
            distance.rem_euclid(length)
        } else {
            distance.clamp(0.0, length)
        };
        // El primer punto al que se llega pasada `d`: el tramo anterior a el tiene longitud.
        let i = if d <= 0.0 { self.lengths.partition_point(|&l| l <= 0.0) } else { self.lengths.partition_point(|&l| l < d) };
        let i = i.clamp(1, self.points.len() - 1);
        let (a, b) = (self.points[i - 1], self.points[i]);
        let t = (d - self.lengths[i - 1]) / (self.lengths[i] - self.lengths[i - 1]).max(f32::MIN_POSITIVE);
        let (from, to) = self.tangents[i];
        // Por el lado corto del giro.
        let turn = (to - from + 540.0).rem_euclid(360.0) - 180.0;
        Some(((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t), from + turn * t))
    }

    fn polygon(points: impl IntoIterator<Item = P>, closed: bool) -> Self {
        let mut t = Self { closed, ..Self::default() };
        let mut first = None;
        for p in points {
            first.get_or_insert(p);
            t.line_to(p);
        }
        if let (true, Some(first)) = (closed, first) {
            t.line_to(first);
        }
        t
    }

    /// Desde las tres en punto y en el sentido del reloj, como Chrome.
    fn ellipse(c: P, rx: f32, ry: f32) -> Self {
        let step = std::f32::consts::TAU / ELLIPSE_STEPS as f32;
        let mut t = Self { closed: true, ..Self::default() };
        let mut tangent = 90.0;
        t.move_to((c.0 + rx, c.1));
        for i in 1..=ELLIPSE_STEPS {
            let (s, k) = (i as f32 * step).sin_cos();
            let next = (ry * k).atan2(-rx * s).to_degrees();
            t.segment_to((c.0 + rx * k, c.1 + ry * s), Some((tangent, next)));
            tangent = next;
        }
        t
    }

    /// Un rectangulo de esquinas elipticas (arriba izquierda, arriba derecha, abajo derecha y
    /// abajo izquierda), recorrido desde el principio del lado de arriba.
    fn rounded_rect((x, y, w, h): (f32, f32, f32, f32), radii: [P; 4]) -> Self {
        // Las esquinas que no caben se reducen a la vez, como en `border-radius`.
        let fit = |a: f32, b: f32, side: f32| if a + b > side && a + b > 0.0 { side / (a + b) } else { 1.0 };
        let f = fit(radii[0].0, radii[1].0, w).min(fit(radii[3].0, radii[2].0, w)).min(fit(radii[0].1, radii[3].1, h)).min(fit(radii[1].1, radii[2].1, h));
        let r = radii.map(|(a, b)| if a > 0.0 && b > 0.0 { (a * f, b * f) } else { (0.0, 0.0) });
        let (right, bottom) = (x + w, y + h);
        // Constante de un cuarto de elipse con una curva cubica.
        const K: f32 = 0.552_284_8;
        let mut t = Self { closed: true, ..Self::default() };
        t.move_to((x + r[0].0, y));
        t.line_to((right - r[1].0, y));
        t.cubic_to((right - r[1].0 * (1.0 - K), y), (right, y + r[1].1 * (1.0 - K)), (right, y + r[1].1));
        t.line_to((right, bottom - r[2].1));
        t.cubic_to((right, bottom - r[2].1 * (1.0 - K)), (right - r[2].0 * (1.0 - K), bottom), (right - r[2].0, bottom));
        t.line_to((x + r[3].0, bottom));
        t.cubic_to((x + r[3].0 * (1.0 - K), bottom), (x, bottom - r[3].1 * (1.0 - K)), (x, bottom - r[3].1));
        t.line_to((x, y + r[0].1));
        t.cubic_to((x, y + r[0].1 * (1.0 - K)), (x + r[0].0 * (1.0 - K), y), (x + r[0].0, y));
        t
    }

    /// El trazado de un `path()` o del atributo `d`.
    pub fn from_path(data: &PathData) -> Self {
        let mut t = Self::default();
        let PathData::Path(list) = data.absolute() else { return t };
        let (mut at, mut start) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
        // Ultimo punto de control y si era de una cubica.
        let mut control: Option<(P, bool)> = None;
        for &Segment { command, args: a } in &*list {
            if t.points.len() >= MAX_POINTS {
                break;
            }
            let reflected = |cubic: bool, at: P| match control {
                Some((c, k)) if k == cubic => (2.0 * at.0 - c.0, 2.0 * at.1 - c.1),
                _ => at,
            };
            let mut next = None;
            t.closed = command == b'Z';
            // Tras `Z`, lo que se dibuje parte del principio del subtrazado.
            if command != b'M' && t.points.last() != Some(&at) {
                t.move_to(at);
            }
            match command {
                b'M' => {
                    at = (a[0], a[1]);
                    start = at;
                    t.move_to(at);
                }
                b'L' => {
                    at = (a[0], a[1]);
                    t.line_to(at);
                }
                b'H' => {
                    at.0 = a[0];
                    t.line_to(at);
                }
                b'V' => {
                    at.1 = a[0];
                    t.line_to(at);
                }
                b'C' | b'S' => {
                    let (first, second, to) =
                        if command == b'C' { ((a[0], a[1]), (a[2], a[3]), (a[4], a[5])) } else { (reflected(true, at), (a[0], a[1]), (a[2], a[3])) };
                    t.cubic_to(first, second, to);
                    next = Some((second, true));
                    at = to;
                }
                b'Q' | b'T' => {
                    let (c, to) = if command == b'Q' { ((a[0], a[1]), (a[2], a[3])) } else { (reflected(false, at), (a[0], a[1])) };
                    let lift = |p: P| (p.0 + (c.0 - p.0) * 2.0 / 3.0, p.1 + (c.1 - p.1) * 2.0 / 3.0);
                    t.cubic_to(lift(at), lift(to), to);
                    next = Some((c, false));
                    at = to;
                }
                b'A' => {
                    let to = (a[5], a[6]);
                    match arc_to_cubics(at, (a[0], a[1]), a[2], a[3] != 0.0, a[4] != 0.0, to) {
                        Some(curves) => curves.into_iter().for_each(|[b, c, d]| t.cubic_to(b, c, d)),
                        None => t.line_to(to),
                    }
                    at = to;
                }
                b'Z' => {
                    t.line_to(start);
                    at = start;
                }
                _ => {}
            }
            control = next;
        }
        t
    }

    /// El contorno de una forma SVG, para `offset-path: url(#...)`. `attr` lee sus atributos;
    /// solo valen los numeros sin unidad y en pixeles.
    pub fn from_svg_shape<'a>(name: &str, attr: impl Fn(&str) -> Option<&'a str>) -> Option<Self> {
        let number = |a: &str| attr(a).and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0);
        let points = || {
            let all: Vec<f32> =
                attr("points").unwrap_or("").split(|c: char| c == ',' || c.is_ascii_whitespace()).filter_map(|v| v.parse().ok()).take(2 * MAX_POINTS).collect();
            all.as_chunks::<2>().0.iter().map(|p| (p[0], p[1])).collect::<Vec<_>>()
        };
        Some(match name {
            "path" => Self::from_path(&PathData::from_data(attr("d")?)?),
            "rect" => {
                let (w, h) = (number("width"), number("height"));
                let (rx, ry) = (attr("rx").map(|_| number("rx")), attr("ry").map(|_| number("ry")));
                let r = (rx.or(ry).unwrap_or(0.0).min(w / 2.0), ry.or(rx).unwrap_or(0.0).min(h / 2.0));
                if !(w > 0.0 && h > 0.0) {
                    return None;
                }
                Self::rounded_rect((number("x"), number("y"), w, h), [r; 4])
            }
            "circle" => Self::ellipse((number("cx"), number("cy")), number("r").max(0.0), number("r").max(0.0)),
            "ellipse" => Self::ellipse((number("cx"), number("cy")), number("rx").max(0.0), number("ry").max(0.0)),
            "line" => Self::polygon([(number("x1"), number("y1")), (number("x2"), number("y2"))], false),
            "polyline" => Self::polygon(points(), false),
            "polygon" => Self::polygon(points(), true),
            _ => return None,
        })
    }
}

/// Las curvas cubicas de un arco `A` de SVG; `None` si es una recta.
pub fn arc_to_cubics(from: P, r: P, rotation: f32, large: bool, sweep: bool, to: P) -> Option<Vec<[P; 3]>> {
    let (mut rx, mut ry) = (f64::from(r.0.abs()), f64::from(r.1.abs()));
    if from == to {
        return Some(Vec::new());
    }
    if rx < 1e-9 || ry < 1e-9 {
        return None;
    }
    let (x1, y1, x2, y2) = (f64::from(from.0), f64::from(from.1), f64::from(to.0), f64::from(to.1));
    let (sin, cos) = f64::from(rotation).to_radians().sin_cos();
    let (dx, dy) = ((x1 - x2) / 2.0, (y1 - y2) / 2.0);
    let (xp, yp) = (cos * dx + sin * dy, -sin * dx + cos * dy);
    let l = (xp / rx).powi(2) + (yp / ry).powi(2);
    if l > 1.0 {
        rx *= l.sqrt();
        ry *= l.sqrt();
    }
    let den = (rx * yp).powi(2) + (ry * xp).powi(2);
    let mut k = (((rx * ry).powi(2) - den).max(0.0) / den).sqrt();
    if large == sweep {
        k = -k;
    }
    let (cxp, cyp) = (k * rx * yp / ry, -k * ry * xp / rx);
    let (cx, cy) = (cos * cxp - sin * cyp + (x1 + x2) / 2.0, sin * cxp + cos * cyp + (y1 + y2) / 2.0);
    let a0 = ((yp - cyp) / ry).atan2((xp - cxp) / rx);
    let a1 = ((-yp - cyp) / ry).atan2((-xp - cxp) / rx);
    let mut da = a1 - a0;
    if sweep && da < 0.0 {
        da += std::f64::consts::TAU;
    } else if !sweep && da > 0.0 {
        da -= std::f64::consts::TAU;
    }
    if !da.is_finite() {
        return None;
    }
    let n = (da.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0);
    let step = da / n;
    let h = 4.0 / 3.0 * (step / 4.0).tan();
    let at = |a: f64, d: f64| {
        // Punto a `a` mas `d` veces la tangente.
        let (s, c) = a.sin_cos();
        let (u, v) = (rx * (c - d * s), ry * (s + d * c));
        ((cos * u - sin * v + cx) as f32, (sin * u + cos * v + cy) as f32)
    };
    let count = n as usize;
    let curve = |i: usize| {
        let (b0, b1) = (a0 + step * i as f64, a0 + step * (i + 1) as f64);
        let end = if i + 1 == count { to } else { at(b1, 0.0) };
        [at(b0, h), at(b1, -h), end]
    };
    Some((0..count.min(16)).map(curve).collect())
}

/// La caja contra la que se coloca un elemento sobre su camino.
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    /// La caja de referencia (`coord-box`) del bloque contenedor.
    pub size: (f32, f32),
    /// Los radios de sus esquinas, para un `offset-path` que es solo la caja.
    pub radii: [(f32, f32); 4],
    /// Donde esta la caja de borde del elemento, respecto a la de referencia.
    pub at: (f32, f32),
    /// Tamano de la caja de borde del elemento.
    pub element: (f32, f32),
}

impl OffsetPath {
    /// Punto de la caja de borde del elemento en el que cae su ancla y giro en grados; `None` sin
    /// camino. `url` es el contorno al que apunta un `url()`.
    pub fn locate(
        &self,
        distance: &LengthPercentage,
        rotate: OffsetRotate,
        position: &OffsetPosition,
        frame: &Placement,
        url: Option<&Track>,
    ) -> Option<((f32, f32), f32)> {
        let shape = self.0.as_deref()?;
        let (w, h) = frame.size;
        let start = match position {
            OffsetPosition::Normal => (w / 2.0, h / 2.0),
            OffsetPosition::Auto => frame.at,
            OffsetPosition::At(p) => (p.x.resolve(w), p.y.resolve(h)),
        };
        let (point, direction) = match &shape.shape {
            PathShape::Ray(ray) => ray.locate(distance, start, frame),
            // Lo que no apunta a una forma vale como `path("M 0 0")`.
            PathShape::Url(_) => url.and_then(|t| t.at(distance.resolve(t.length()))).unwrap_or(((0.0, 0.0), 0.0)),
            _ => {
                let t = shape.track(start, frame);
                t.at(distance.resolve(t.length()))?
            }
        };
        // Como en Chrome, `path()` parte de donde esta el elemento; lo demas esta en las
        // coordenadas de la caja de referencia.
        let at = if matches!(shape.shape, PathShape::Data(_)) { (0.0, 0.0) } else { frame.at };
        Some(((point.0 - at.0, point.1 - at.1), rotate.resolve(direction)))
    }
}

impl super::OffsetShape {
    /// El camino aplanado, que se guarda con el valor mientras no cambie lo que lo decide: animar
    /// `offset-distance` solo busca en el.
    fn track(&self, start: P, frame: &Placement) -> Rc<Track> {
        let r = frame.radii;
        // `path()` no depende de la caja: los elementos que comparten la regla comparten el camino.
        let key = match self.shape {
            PathShape::Data(_) => [0; 12],
            _ => [frame.size.0, frame.size.1, start.0, start.1, r[0].0, r[0].1, r[1].0, r[1].1, r[2].0, r[2].1, r[3].0, r[3].1].map(f32::to_bits),
        };
        if let Some((k, t)) = &*self.cache.borrow()
            && *k == key
        {
            return t.clone();
        }
        let t = Rc::new(self.flatten(start, frame));
        *self.cache.borrow_mut() = Some((key, t.clone()));
        t
    }

    fn flatten(&self, start: P, frame: &Placement) -> Track {
        let (w, h) = frame.size;
        match &self.shape {
            PathShape::Data(data) => Track::from_path(data),
            PathShape::Basic { shape, positioned } => basic(shape, *positioned, start, (w, h)),
            PathShape::Box => Track::rounded_rect((0.0, 0.0, w, h), frame.radii),
            PathShape::Ray(_) | PathShape::Url(_) => Track::default(),
        }
    }

    pub fn coord_box(&self) -> CoordBox {
        self.coord
    }
}

fn basic(shape: &BasicShape, positioned: bool, start: P, (w, h): P) -> Track {
    let center = |at: &Point| if positioned { (at.x.resolve(w), at.y.resolve(h)) } else { start };
    // Distancias del centro a los dos lados de un eje.
    let radius = |r: &ShapeRadius, c: f32, side: f32, base: f32| match r {
        ShapeRadius::Length(l) => l.resolve(base).max(0.0),
        ShapeRadius::Extent(Extent::FarthestSide) => c.abs().max((side - c).abs()),
        ShapeRadius::Extent(_) => c.abs().min((side - c).abs()),
    };
    match shape {
        BasicShape::Circle { radius: r, at } => {
            let c = center(at);
            let r = match r {
                ShapeRadius::Length(l) => l.resolve(w.hypot(h) / std::f32::consts::SQRT_2).max(0.0),
                ShapeRadius::Extent(Extent::FarthestSide) => radius(r, c.0, w, 0.0).max(radius(r, c.1, h, 0.0)),
                ShapeRadius::Extent(_) => radius(r, c.0, w, 0.0).min(radius(r, c.1, h, 0.0)),
            };
            Track::ellipse(c, r, r)
        }
        BasicShape::Ellipse { x, y, at } => {
            let c = center(at);
            Track::ellipse(c, radius(x, c.0, w, w), radius(y, c.1, h, h))
        }
        BasicShape::Inset { sides, radii } => {
            let (top, right, bottom, left) = (sides[0].resolve(h), sides[1].resolve(w), sides[2].resolve(h), sides[3].resolve(w));
            let r = radii.as_deref().map_or([(0.0, 0.0); 4], |r| std::array::from_fn(|i| (r[i].x.resolve(w), r[i].y.resolve(h))));
            Track::rounded_rect((left, top, (w - left - right).max(0.0), (h - top - bottom).max(0.0)), r)
        }
        BasicShape::Polygon { points, .. } => Track::polygon(points.iter().map(|(x, y)| (x.resolve(w), y.resolve(h))), true),
    }
}

impl Ray {
    /// Punto y direccion a `distance` del principio del rayo.
    fn locate(&self, distance: &LengthPercentage, start: P, frame: &Placement) -> (P, f32) {
        let (w, h) = frame.size;
        let start = self.at.as_ref().map_or(start, |p| (p.x.resolve(w), p.y.resolve(h)));
        // 0 grados hacia arriba y en el sentido del reloj.
        let (s, c) = self.angle.to_radians().sin_cos();
        let dir = (s, -c);
        let sides = [start.0.abs(), (w - start.0).abs(), start.1.abs(), (h - start.1).abs()];
        let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|(x, y): P| (x - start.0).hypot(y - start.1));
        let least = |v: [f32; 4]| v.into_iter().fold(f32::MAX, f32::min);
        let most = |v: [f32; 4]| v.into_iter().fold(0.0, f32::max);
        let mut length = match self.size {
            RaySize::ClosestSide => least(sides),
            RaySize::FarthestSide => most(sides),
            RaySize::ClosestCorner => least(corners),
            RaySize::FarthestCorner => most(corners),
            RaySize::Sides => {
                // Hasta donde el rayo sale de la caja; nada si no empieza dentro.
                let inside = (0.0..=w).contains(&start.0) && (0.0..=h).contains(&start.1);
                let reach = |from: f32, step: f32, side: f32| {
                    if step > 1e-6 {
                        (side - from) / step
                    } else if step < -1e-6 {
                        -from / step
                    } else {
                        f32::MAX
                    }
                };
                if inside { reach(start.0, dir.0, w).min(reach(start.1, dir.1, h)) } else { 0.0 }
            }
        };
        if self.contain {
            length = (length - frame.element.0.max(frame.element.1) / 2.0).max(0.0);
        }
        let mut d = distance.resolve(length);
        if self.contain {
            d = d.clamp(0.0, length);
        }
        let d = if d.is_finite() { d } else { 0.0 };
        ((start.0 + dir.0 * d, start.1 + dir.1 * d), self.angle - 90.0)
    }
}
