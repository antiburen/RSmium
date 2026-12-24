//! Paths: construccion, figuras (rectangulos redondeados, elipses, arcos), aplanado,
//! trazado (uniones, extremos) y discontinuo.

use crate::geom::{Point, Rect, Transform};

/// Maximo de puntos de un path tras aplanar.
pub const MAX_FLAT_POINTS: usize = 1 << 22;
/// Maximo de elementos de patron discontinuo.
pub const MAX_DASHES: usize = 64;
/// Maximo de segmentos discontinuos generados.
const MAX_DASH_SEGMENTS: usize = 1 << 18;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Move,
    Line,
    Quad,
    Cubic,
    Close,
}

impl Verb {
    pub fn points(self) -> usize {
        match self {
            Verb::Move | Verb::Line => 1,
            Verb::Quad => 2,
            Verb::Cubic => 3,
            Verb::Close => 0,
        }
    }
}

/// Path vectorial.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Path {
    pub verbs: Vec<Verb>,
    pub points: Vec<Point>,
}

/// Radios de esquina (x, y) en orden: arriba-izq, arriba-der, abajo-der, abajo-izq.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Radii(pub [(f32, f32); 4]);

impl Radii {
    pub fn uniform(r: f32) -> Radii {
        Radii([(r, r); 4])
    }
    pub fn is_zero(&self) -> bool {
        self.0.iter().all(|&(x, y)| x <= 0.0 || y <= 0.0)
    }
    /// Escala los radios para que quepan (CSS Backgrounds 5.5).
    pub fn normalized(&self, r: &Rect) -> Radii {
        let mut v = self.0;
        for c in &mut v {
            c.0 = if c.0.is_finite() { c.0.max(0.0) } else { 0.0 };
            c.1 = if c.1.is_finite() { c.1.max(0.0) } else { 0.0 };
        }
        let ratio = |len: f32, a: f32, b: f32| if a + b > len && a + b > 0.0 { len / (a + b) } else { 1.0 };
        let f = ratio(r.w, v[0].0, v[1].0).min(ratio(r.w, v[3].0, v[2].0)).min(ratio(r.h, v[0].1, v[3].1)).min(ratio(r.h, v[1].1, v[2].1));
        if f < 1.0 {
            for c in &mut v {
                c.0 *= f;
                c.1 *= f;
            }
        }
        Radii(v)
    }
    /// Radios ajustados al encoger/expandir el rectangulo `d` pixeles por lado.
    pub fn adjusted(&self, d: [f32; 4]) -> Radii {
        // d: arriba, derecha, abajo, izquierda (positivo = hacia dentro).
        let [t, r, b, l] = d;
        let f = |v: f32, s: f32| (v - s).max(0.0);
        Radii([
            (f(self.0[0].0, l), f(self.0[0].1, t)),
            (f(self.0[1].0, r), f(self.0[1].1, t)),
            (f(self.0[2].0, r), f(self.0[2].1, b)),
            (f(self.0[3].0, l), f(self.0[3].1, b)),
        ])
    }
}

const KAPPA: f32 = 0.552_284_8;

impl Path {
    pub fn new() -> Path {
        Path::default()
    }
    pub fn is_empty(&self) -> bool {
        self.verbs.is_empty()
    }
    pub fn move_to(&mut self, x: f32, y: f32) -> &mut Self {
        self.verbs.push(Verb::Move);
        self.points.push(Point::new(x, y));
        self
    }
    pub fn line_to(&mut self, x: f32, y: f32) -> &mut Self {
        self.verbs.push(Verb::Line);
        self.points.push(Point::new(x, y));
        self
    }
    pub fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) -> &mut Self {
        self.verbs.push(Verb::Quad);
        self.points.push(Point::new(x1, y1));
        self.points.push(Point::new(x, y));
        self
    }
    pub fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) -> &mut Self {
        self.verbs.push(Verb::Cubic);
        self.points.push(Point::new(x1, y1));
        self.points.push(Point::new(x2, y2));
        self.points.push(Point::new(x, y));
        self
    }
    pub fn close(&mut self) -> &mut Self {
        self.verbs.push(Verb::Close);
        self
    }
    pub fn rect(r: Rect) -> Path {
        let mut p = Path::new();
        p.move_to(r.x, r.y).line_to(r.right(), r.y).line_to(r.right(), r.bottom()).line_to(r.x, r.bottom()).close();
        p
    }
    /// Rectangulo redondeado (los radios se normalizan).
    pub fn rounded_rect(r: Rect, radii: Radii) -> Path {
        let mut p = Path::new();
        p.add_rounded_rect(r, radii, false);
        p
    }
    /// Anade un rectangulo redondeado; `reverse` invierte el sentido (para huecos).
    pub fn add_rounded_rect(&mut self, r: Rect, radii: Radii, reverse: bool) {
        if r.is_empty() {
            return;
        }
        let rd = radii.normalized(&r).0;
        let (l, t, ri, b) = (r.x, r.y, r.right(), r.bottom());
        let k = KAPPA;
        if !reverse {
            self.move_to(l + rd[0].0, t);
            self.line_to(ri - rd[1].0, t);
            if rd[1].0 > 0.0 && rd[1].1 > 0.0 {
                self.cubic_to(ri - rd[1].0 * (1.0 - k), t, ri, t + rd[1].1 * (1.0 - k), ri, t + rd[1].1);
            }
            self.line_to(ri, b - rd[2].1);
            if rd[2].0 > 0.0 && rd[2].1 > 0.0 {
                self.cubic_to(ri, b - rd[2].1 * (1.0 - k), ri - rd[2].0 * (1.0 - k), b, ri - rd[2].0, b);
            }
            self.line_to(l + rd[3].0, b);
            if rd[3].0 > 0.0 && rd[3].1 > 0.0 {
                self.cubic_to(l + rd[3].0 * (1.0 - k), b, l, b - rd[3].1 * (1.0 - k), l, b - rd[3].1);
            }
            self.line_to(l, t + rd[0].1);
            if rd[0].0 > 0.0 && rd[0].1 > 0.0 {
                self.cubic_to(l, t + rd[0].1 * (1.0 - k), l + rd[0].0 * (1.0 - k), t, l + rd[0].0, t);
            }
        } else {
            self.move_to(l + rd[0].0, t);
            if rd[0].0 > 0.0 && rd[0].1 > 0.0 {
                self.cubic_to(l + rd[0].0 * (1.0 - k), t, l, t + rd[0].1 * (1.0 - k), l, t + rd[0].1);
            }
            self.line_to(l, b - rd[3].1);
            if rd[3].0 > 0.0 && rd[3].1 > 0.0 {
                self.cubic_to(l, b - rd[3].1 * (1.0 - k), l + rd[3].0 * (1.0 - k), b, l + rd[3].0, b);
            }
            self.line_to(ri - rd[2].0, b);
            if rd[2].0 > 0.0 && rd[2].1 > 0.0 {
                self.cubic_to(ri - rd[2].0 * (1.0 - k), b, ri, b - rd[2].1 * (1.0 - k), ri, b - rd[2].1);
            }
            self.line_to(ri, t + rd[1].1);
            if rd[1].0 > 0.0 && rd[1].1 > 0.0 {
                self.cubic_to(ri, t + rd[1].1 * (1.0 - k), ri - rd[1].0 * (1.0 - k), t, ri - rd[1].0, t);
            }
            self.line_to(l + rd[0].0, t);
        }
        self.close();
    }
    pub fn ellipse(c: Point, rx: f32, ry: f32) -> Path {
        Path::rounded_rect(Rect::new(c.x - rx, c.y - ry, 2.0 * rx, 2.0 * ry), Radii([(rx, ry); 4]))
    }
    /// Arco de elipse (angulos en radianes, sentido horario en pantalla) como cubicas.
    pub fn arc(&mut self, c: Point, rx: f32, ry: f32, start: f32, sweep: f32, connect: bool) {
        let n = ((sweep.abs() / (std::f32::consts::FRAC_PI_2)).ceil() as usize).clamp(1, 64);
        let step = sweep / n as f32;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let mut a = start;
        let (s, co) = a.sin_cos();
        let p0 = (c.x + rx * co, c.y + ry * s);
        if connect && !self.verbs.is_empty() {
            self.line_to(p0.0, p0.1);
        } else {
            self.move_to(p0.0, p0.1);
        }
        for _ in 0..n {
            let (s0, c0) = a.sin_cos();
            let b = a + step;
            let (s1, c1) = b.sin_cos();
            self.cubic_to(c.x + rx * (c0 - k * s0), c.y + ry * (s0 + k * c0), c.x + rx * (c1 + k * s1), c.y + ry * (s1 - k * c1), c.x + rx * c1, c.y + ry * s1);
            a = b;
        }
    }
    /// Caja de los puntos (incluidos los de control).
    pub fn bounds(&self) -> Rect {
        let mut it = self.points.iter();
        let Some(f) = it.next() else { return Rect::default() };
        let (mut l, mut t, mut r, mut b) = (f.x, f.y, f.x, f.y);
        for p in it {
            l = l.min(p.x);
            t = t.min(p.y);
            r = r.max(p.x);
            b = b.max(p.y);
        }
        Rect::from_ltrb(l, t, r, b)
    }
    /// Comprueba coherencia verbos/puntos y finitud.
    pub fn is_valid(&self) -> bool {
        let need: usize = self.verbs.iter().map(|v| v.points()).sum();
        need == self.points.len() && self.points.iter().all(|p| p.x.is_finite() && p.y.is_finite()) && (self.verbs.is_empty() || self.verbs[0] == Verb::Move)
    }

    /// Aplana a polilineas en el espacio transformado. Devuelve (puntos, cerrada).
    pub fn flatten(&self, t: &Transform, tolerance: f32) -> Vec<(Vec<(f32, f32)>, bool)> {
        let mut out: Vec<(Vec<(f32, f32)>, bool)> = Vec::new();
        let mut cur: Vec<(f32, f32)> = Vec::new();
        // Puntos ya pasados a `out`: el limite cuenta estos mas los de `cur`, cada uno una vez.
        let mut flushed = 0usize;
        let tol = tolerance.max(0.01);
        let mut pi = 0usize;
        let mut last = (0.0f32, 0.0f32);
        let tp = |p: &Point| t.apply_xy(p.x, p.y);
        for v in &self.verbs {
            let n = v.points();
            if pi + n > self.points.len() {
                break;
            }
            let pts = &self.points[pi..pi + n];
            pi += n;
            match v {
                Verb::Move => {
                    if cur.len() > 1 {
                        flushed += cur.len();
                        out.push((std::mem::take(&mut cur), false));
                    }
                    cur.clear();
                    last = tp(&pts[0]);
                    cur.push(last);
                }
                Verb::Line => {
                    last = tp(&pts[0]);
                    cur.push(last);
                }
                Verb::Quad => {
                    let p1 = tp(&pts[0]);
                    let p2 = tp(&pts[1]);
                    let dd = ((last.0 - 2.0 * p1.0 + p2.0).powi(2) + (last.1 - 2.0 * p1.1 + p2.1).powi(2)).sqrt();
                    let k = ((dd / (8.0 * tol)).sqrt().ceil() as usize).clamp(1, 256);
                    let p0 = last;
                    for i in 1..=k {
                        let s = i as f32 / k as f32;
                        let m = 1.0 - s;
                        cur.push((m * m * p0.0 + 2.0 * m * s * p1.0 + s * s * p2.0, m * m * p0.1 + 2.0 * m * s * p1.1 + s * s * p2.1));
                    }
                    last = p2;
                }
                Verb::Cubic => {
                    let p1 = tp(&pts[0]);
                    let p2 = tp(&pts[1]);
                    let p3 = tp(&pts[2]);
                    let p0 = last;
                    let d1 = ((p0.0 - 2.0 * p1.0 + p2.0).powi(2) + (p0.1 - 2.0 * p1.1 + p2.1).powi(2)).sqrt();
                    let d2 = ((p1.0 - 2.0 * p2.0 + p3.0).powi(2) + (p1.1 - 2.0 * p2.1 + p3.1).powi(2)).sqrt();
                    let k = ((0.75 * d1.max(d2) / tol).sqrt().ceil() as usize).clamp(1, 256);
                    for i in 1..=k {
                        let s = i as f32 / k as f32;
                        let m = 1.0 - s;
                        let (a, b, c, d) = (m * m * m, 3.0 * m * m * s, 3.0 * m * s * s, s * s * s);
                        cur.push((a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0, a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1));
                    }
                    last = p3;
                }
                Verb::Close => {
                    if !cur.is_empty() {
                        let start = cur[0];
                        flushed += cur.len();
                        out.push((std::mem::take(&mut cur), true));
                        cur.push(start);
                        last = start;
                    }
                }
            }
            if flushed + cur.len() > MAX_FLAT_POINTS {
                break;
            }
        }
        if cur.len() > 1 {
            out.push((cur, false));
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineCap {
    #[default]
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// Parametros de trazo.
#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f32,
    pub dashes: Vec<f32>,
    pub dash_offset: f32,
}

impl Default for Stroke {
    fn default() -> Self {
        Stroke { width: 1.0, cap: LineCap::Butt, join: LineJoin::Miter, miter_limit: 4.0, dashes: Vec::new(), dash_offset: 0.0 }
    }
}

/// Divide polilineas segun un patron discontinuo.
pub fn dash(polys: &[(Vec<(f32, f32)>, bool)], pattern: &[f32], offset: f32) -> Vec<(Vec<(f32, f32)>, bool)> {
    let pat: Vec<f32> = pattern.iter().take(MAX_DASHES).map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 }).collect();
    let total: f32 = pat.iter().sum();
    if pat.is_empty() || total <= 0.01 {
        return polys.to_vec();
    }
    // Patron impar se duplica (SVG).
    let pat: Vec<f32> = if pat.len() % 2 == 1 { pat.iter().chain(pat.iter()).copied().collect() } else { pat };
    let total: f32 = pat.iter().sum();
    let mut out = Vec::new();
    for (pts, closed) in polys {
        let mut seq = pts.clone();
        if *closed && !pts.is_empty() {
            seq.push(pts[0]);
        }
        let mut idx = 0usize;
        let mut rem = offset.rem_euclid(total);
        while rem >= pat[idx] {
            rem -= pat[idx];
            idx = (idx + 1) % pat.len();
        }
        let mut left = pat[idx] - rem;
        let mut on = idx.is_multiple_of(2);
        let (first, starts_on) = (out.len(), on);
        let mut cur: Vec<(f32, f32)> = Vec::new();
        if on && !seq.is_empty() {
            cur.push(seq[0]);
        }
        for w in seq.windows(2) {
            let (a, b) = (w[0], w[1]);
            let len = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
            let mut pos = 0.0;
            while len - pos > left {
                pos += left;
                let t = pos / len;
                let p = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                if on {
                    cur.push(p);
                    out.push((std::mem::take(&mut cur), false));
                } else {
                    cur.push(p);
                }
                on = !on;
                idx = (idx + 1) % pat.len();
                left = pat[idx];
                if out.len() > MAX_DASH_SEGMENTS {
                    return out;
                }
                if left <= 0.0 {
                    // Segmentos de longitud cero (puntos) se emiten igualmente.
                    if on {
                        out.push((vec![p, p], false));
                    }
                    on = !on;
                    idx = (idx + 1) % pat.len();
                    left = pat[idx];
                    cur.clear();
                    cur.push(p);
                }
            }
            left -= len - pos;
            if on {
                cur.push(b);
            } else {
                cur.clear();
                cur.push(b);
            }
        }
        if on && cur.len() > 1 {
            // En un contorno cerrado que empieza y acaba dentro de un guion, los dos son el mismo
            // y en el punto de cierre hay union, no dos extremos.
            if !(*closed && starts_on) {
                out.push((cur, false));
            } else if let Some(head) = out.get_mut(first) {
                cur.extend_from_slice(&head.0[1..]);
                head.0 = cur;
            } else {
                out.push((pts.clone(), true));
            }
        }
    }
    out
}

fn signed_area(p: &[(f32, f32)]) -> f32 {
    let mut s = 0.0;
    for i in 0..p.len() {
        let a = p[i];
        let b = p[(i + 1) % p.len()];
        s += a.0 * b.1 - b.0 * a.1;
    }
    s * 0.5
}

fn push_poly(out: &mut Vec<Vec<(f32, f32)>>, mut p: Vec<(f32, f32)>) {
    if p.len() < 3 {
        return;
    }
    if signed_area(&p) < 0.0 {
        p.reverse();
    }
    out.push(p);
}

fn circle_poly(c: (f32, f32), r: f32, tol: f32) -> Vec<(f32, f32)> {
    let n = if r <= tol {
        8
    } else {
        let a = (1.0 - tol / r).clamp(-1.0, 1.0).acos();
        ((std::f32::consts::TAU / (2.0 * a)).ceil() as usize).clamp(8, 256)
    };
    (0..n)
        .map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            (c.0 + r * a.cos(), c.1 + r * a.sin())
        })
        .collect()
}

/// Convierte polilineas en poligonos de relleno (todos con orientacion positiva; usar NonZero).
pub fn stroke_polygons(polys: &[(Vec<(f32, f32)>, bool)], s: &Stroke, tol: f32) -> Vec<Vec<(f32, f32)>> {
    let hw = s.width / 2.0;
    let mut out = Vec::new();
    if !(hw > 0.0 && hw.is_finite()) {
        return out;
    }
    let tol = tol.max(0.01);
    let dashed;
    let polys = if s.dashes.is_empty() {
        polys
    } else {
        dashed = dash(polys, &s.dashes, s.dash_offset);
        &dashed[..]
    };
    for (pts, closed) in polys {
        // Elimina puntos repetidos.
        let mut p: Vec<(f32, f32)> = Vec::with_capacity(pts.len());
        for &q in pts {
            if p.last().is_none_or(|l: &(f32, f32)| (l.0 - q.0).abs() > 1e-4 || (l.1 - q.1).abs() > 1e-4) {
                p.push(q);
            }
        }
        let closed = *closed && p.len() > 2;
        if closed && p.len() > 1 && p[0] == p[p.len() - 1] {
            p.pop();
        }
        if p.len() == 1 || (p.len() == 2 && pts.len() >= 2 && p[0] == p[1]) {
            // Punto: solo extremos redondo/cuadrado.
            let c = p[0];
            match s.cap {
                LineCap::Round => push_poly(&mut out, circle_poly(c, hw, tol)),
                LineCap::Square => push_poly(&mut out, vec![(c.0 - hw, c.1 - hw), (c.0 + hw, c.1 - hw), (c.0 + hw, c.1 + hw), (c.0 - hw, c.1 + hw)]),
                LineCap::Butt => {}
            }
            continue;
        }
        if p.len() < 2 {
            continue;
        }
        let n = p.len();
        let seg_count = if closed { n } else { n - 1 };
        let normal = |a: (f32, f32), b: (f32, f32)| {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l = (dx * dx + dy * dy).sqrt().max(1e-12);
            (-dy / l * hw, dx / l * hw)
        };
        for i in 0..seg_count {
            let a = p[i];
            let b = p[(i + 1) % n];
            let nn = normal(a, b);
            push_poly(&mut out, vec![(a.0 + nn.0, a.1 + nn.1), (b.0 + nn.0, b.1 + nn.1), (b.0 - nn.0, b.1 - nn.1), (a.0 - nn.0, a.1 - nn.1)]);
        }
        // Uniones.
        let joins: Vec<usize> = if closed { (0..n).collect() } else { (1..n - 1).collect() };
        for i in joins {
            let prev = p[(i + n - 1) % n];
            let v = p[i];
            let next = p[(i + 1) % n];
            let n0 = normal(prev, v);
            let n1 = normal(v, next);
            let cross = (v.0 - prev.0) * (next.1 - v.1) - (v.1 - prev.1) * (next.0 - v.0);
            if cross.abs() < 1e-9 && (n0.0 * n1.0 + n0.1 * n1.1) > 0.0 {
                continue;
            }
            // Lado exterior: opuesto al giro.
            let sgn = if cross > 0.0 { -1.0 } else { 1.0 };
            let a = (v.0 + n0.0 * sgn, v.1 + n0.1 * sgn);
            let b = (v.0 + n1.0 * sgn, v.1 + n1.1 * sgn);
            match s.join {
                LineJoin::Round => push_poly(&mut out, circle_poly(v, hw, tol)),
                LineJoin::Bevel => push_poly(&mut out, vec![v, a, b]),
                LineJoin::Miter => {
                    let cos = ((n0.0 * n1.0 + n0.1 * n1.1) / (hw * hw)).clamp(-1.0, 1.0);
                    let ratio = (2.0 / (1.0 + cos).max(1e-9)).sqrt();
                    if ratio <= s.miter_limit.max(1.0) {
                        let mid = ((n0.0 + n1.0) * 0.5, (n0.1 + n1.1) * 0.5);
                        let ml = (mid.0 * mid.0 + mid.1 * mid.1).sqrt().max(1e-12);
                        let len = hw * ratio;
                        let m = (v.0 + mid.0 / ml * len * sgn, v.1 + mid.1 / ml * len * sgn);
                        push_poly(&mut out, vec![v, a, m, b]);
                    } else {
                        push_poly(&mut out, vec![v, a, b]);
                    }
                }
            }
        }
        if !closed {
            for (end, other) in [(p[0], p[1]), (p[n - 1], p[n - 2])] {
                match s.cap {
                    LineCap::Butt => {}
                    LineCap::Round => push_poly(&mut out, circle_poly(end, hw, tol)),
                    LineCap::Square => {
                        let (dx, dy) = (end.0 - other.0, end.1 - other.1);
                        let l = (dx * dx + dy * dy).sqrt().max(1e-12);
                        let d = (dx / l * hw, dy / l * hw);
                        let nn = (-d.1, d.0);
                        push_poly(
                            &mut out,
                            vec![
                                (end.0 + nn.0, end.1 + nn.1),
                                (end.0 + nn.0 + d.0, end.1 + nn.1 + d.1),
                                (end.0 - nn.0 + d.0, end.1 - nn.1 + d.1),
                                (end.0 - nn.0, end.1 - nn.1),
                            ],
                        );
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// El limite de puntos aplanados cuenta cada punto una vez. Antes sumaba la longitud de la
    /// polilinea en curso tras cada orden (n²/2): un trazado de unos 2900 segmentos ya se cortaba,
    /// y en un lienzo no se pintaba lo ultimo de una linea de 3000 puntos.
    #[test]
    fn flattening_keeps_every_point_of_a_long_path() {
        let mut p = Path::new();
        p.move_to(0.0, 0.0);
        for i in 0..5000 {
            p.line_to((i % 100) as f32, ((i * 7) % 100) as f32);
        }
        let flat = p.flatten(&Transform::IDENTITY, 0.05);
        assert_eq!(flat.iter().map(|f| f.0.len()).sum::<usize>(), 5001);
    }

    #[test]
    fn a_dash_over_the_closing_point_of_a_contour_is_one() {
        let square = vec![(vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)], true)];
        let dashes = dash(&square, &[10.0, 5.0], 7.0);
        // El guion que cruza (0, 0) va entero: sube por el lado izquierdo y sigue por el de arriba.
        assert_eq!(dashes[0], (vec![(0.0, 2.0), (0.0, 0.0), (3.0, 0.0)], false));
        assert_eq!(dashes.len(), 3);
        // Un guion mas largo que el contorno lo deja cerrado.
        assert_eq!(dash(&square, &[100.0, 5.0], 0.0), square);
    }
}
