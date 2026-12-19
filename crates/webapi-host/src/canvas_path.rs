//! Trazados de `canvas`: construccion (`CanvasPath` de `CanvasRenderingContext2D` y `Path2D`),
//! arcos, datos de trazado SVG, transformacion y `isPointInPath`.

use crate::canvas_api::{CanvasPath, Matrix, PathVerb};
use std::f64::consts::{PI, TAU};

/// Puntos maximos de un trazado: a partir de ahi se ignoran las ordenes que anaden mas.
pub const MAX_PATH_POINTS: usize = 1 << 22;

#[doc(hidden)] // interno de rsm-webapi
pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

#[doc(hidden)] // interno de rsm-webapi
pub fn apply(m: &Matrix, x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// `a * b`: primero `b`, despues `a`.
#[doc(hidden)] // interno de rsm-webapi
pub fn mul(a: &Matrix, b: &Matrix) -> Matrix {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

#[doc(hidden)] // interno de rsm-webapi
pub fn invert(m: &Matrix) -> Option<Matrix> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(a * m[4] + c * m[5]), -(b * m[4] + d * m[5])])
}

/// Constructor de trazados: los puntos se guardan ya transformados con la matriz del momento.
#[derive(Clone, Debug, Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Builder {
    pub path: CanvasPath,
    /// Hay un subtrazado abierto (tras `moveTo` o un dibujo).
    open: bool,
    /// Primer punto del subtrazado actual (para `closePath`).
    start: [f32; 2],
    /// Ultimo punto, en espacio de usuario no; ya transformado.
    last: [f32; 2],
}

fn finite(v: &[f64]) -> bool {
    v.iter().all(|x| x.is_finite())
}

impl Builder {
    pub fn clear(&mut self) {
        self.path.verbs.clear();
        self.path.points.clear();
        self.open = false;
    }
    fn full(&self, n: usize) -> bool {
        self.path.points.len() + n > MAX_PATH_POINTS
    }
    fn pt(m: &Matrix, x: f64, y: f64) -> [f32; 2] {
        let (x, y) = apply(m, x, y);
        [x as f32, y as f32]
    }
    fn push(&mut self, v: PathVerb, pts: &[[f32; 2]]) {
        if pts.iter().any(|p| !p[0].is_finite() || !p[1].is_finite()) {
            return;
        }
        self.path.verbs.push(v);
        self.path.points.extend_from_slice(pts);
    }
    /// Garantiza un subtrazado (el "ensure there is a subpath" del estandar).
    fn ensure(&mut self, p: [f32; 2]) {
        if !self.open {
            self.move_raw(p);
        }
    }
    fn move_raw(&mut self, p: [f32; 2]) {
        if self.full(1) {
            return;
        }
        // Un moveTo seguido de otro reemplaza al anterior.
        if self.path.verbs.last() == Some(&PathVerb::Move) {
            self.path.verbs.pop();
            self.path.points.pop();
        }
        self.push(PathVerb::Move, &[p]);
        self.open = true;
        self.start = p;
        self.last = p;
    }
    pub fn move_to(&mut self, m: &Matrix, x: f64, y: f64) {
        if finite(&[x, y]) {
            self.move_raw(Self::pt(m, x, y));
        }
    }
    pub fn line_to(&mut self, m: &Matrix, x: f64, y: f64) {
        if !finite(&[x, y]) || self.full(1) {
            return;
        }
        let p = Self::pt(m, x, y);
        if !self.open {
            self.move_raw(p);
            return;
        }
        self.push(PathVerb::Line, &[p]);
        self.last = p;
    }
    pub fn quad_to(&mut self, m: &Matrix, cx: f64, cy: f64, x: f64, y: f64) {
        if !finite(&[cx, cy, x, y]) || self.full(2) {
            return;
        }
        let c = Self::pt(m, cx, cy);
        self.ensure(c);
        let p = Self::pt(m, x, y);
        self.push(PathVerb::Quad, &[c, p]);
        self.last = p;
    }
    pub fn cubic_to(&mut self, m: &Matrix, c1x: f64, c1y: f64, c2x: f64, c2y: f64, x: f64, y: f64) {
        if !finite(&[c1x, c1y, c2x, c2y, x, y]) || self.full(3) {
            return;
        }
        let c1 = Self::pt(m, c1x, c1y);
        self.ensure(c1);
        let c2 = Self::pt(m, c2x, c2y);
        let p = Self::pt(m, x, y);
        self.push(PathVerb::Cubic, &[c1, c2, p]);
        self.last = p;
    }
    pub fn close(&mut self) {
        if !self.open || self.path.verbs.last() == Some(&PathVerb::Close) {
            return;
        }
        self.path.verbs.push(PathVerb::Close);
        // El subtrazado siguiente empieza donde empezo este.
        if !self.full(1) {
            self.path.verbs.push(PathVerb::Move);
            self.path.points.push(self.start);
        }
        self.last = self.start;
    }
    pub fn rect(&mut self, m: &Matrix, x: f64, y: f64, w: f64, h: f64) {
        if !finite(&[x, y, w, h]) || self.full(5) {
            return;
        }
        self.move_to(m, x, y);
        self.line_to(m, x + w, y);
        self.line_to(m, x + w, y + h);
        self.line_to(m, x, y + h);
        self.close();
    }
    /// `roundRect` con radios ya validados: [(rx, ry); 4] en orden arriba-izq, arriba-der,
    /// abajo-der, abajo-izq.
    pub fn round_rect(&mut self, m: &Matrix, x: f64, y: f64, w: f64, h: f64, radii: [(f64, f64); 4]) {
        if !finite(&[x, y, w, h]) || self.full(32) {
            return;
        }
        // Rectangulo con ancho o alto negativos: se recorre igual, invirtiendo los radios.
        let (mut x, mut y, mut w, mut h) = (x, y, w, h);
        let mut r = radii;
        if w < 0.0 {
            x += w;
            w = -w;
            r = [r[1], r[0], r[3], r[2]];
        }
        if h < 0.0 {
            y += h;
            h = -h;
            r = [r[3], r[2], r[1], r[0]];
        }
        // Escala si los radios no caben.
        let mut f: f64 = 1.0;
        let sides = [(r[0].0 + r[1].0, w), (r[3].0 + r[2].0, w), (r[0].1 + r[3].1, h), (r[1].1 + r[2].1, h)];
        for (sum, len) in sides {
            if sum > len && sum > 0.0 {
                f = f.min(len / sum);
            }
        }
        let r: Vec<(f64, f64)> = r.iter().map(|&(a, b)| (a * f, b * f)).collect();
        self.move_to(m, x + r[0].0, y);
        self.line_to(m, x + w - r[1].0, y);
        self.ellipse_raw(m, x + w - r[1].0, y + r[1].1, r[1].0, r[1].1, 0.0, -PI / 2.0, PI / 2.0);
        self.line_to(m, x + w, y + h - r[2].1);
        self.ellipse_raw(m, x + w - r[2].0, y + h - r[2].1, r[2].0, r[2].1, 0.0, 0.0, PI / 2.0);
        self.line_to(m, x + r[3].0, y + h);
        self.ellipse_raw(m, x + r[3].0, y + h - r[3].1, r[3].0, r[3].1, 0.0, PI / 2.0, PI / 2.0);
        self.line_to(m, x, y + r[0].1);
        self.ellipse_raw(m, x + r[0].0, y + r[0].1, r[0].0, r[0].1, 0.0, PI, PI / 2.0);
        self.close();
        self.move_to(m, x, y);
    }
    /// Arco de elipse rotada desde `start` con barrido `sweep` (con signo), como cubicas.
    fn ellipse_raw(&mut self, m: &Matrix, cx: f64, cy: f64, rx: f64, ry: f64, rot: f64, start: f64, sweep: f64) {
        let (sr, cr) = rot.sin_cos();
        let at = |a: f64| {
            let (s, c) = a.sin_cos();
            let (x, y) = (rx * c, ry * s);
            (cx + x * cr - y * sr, cy + x * sr + y * cr)
        };
        let (x0, y0) = at(start);
        if self.open {
            self.line_to(m, x0, y0);
        } else {
            self.move_to(m, x0, y0);
        }
        if rx == 0.0 || ry == 0.0 || sweep == 0.0 {
            return;
        }
        let n = ((sweep.abs() / (PI / 2.0)).ceil() as usize).clamp(1, 8);
        let step = sweep / n as f64;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let mut a = start;
        let deriv = |a: f64| {
            let (s, c) = a.sin_cos();
            let (dx, dy) = (-rx * s, ry * c);
            (dx * cr - dy * sr, dx * sr + dy * cr)
        };
        for _ in 0..n {
            let b = a + step;
            let (p0x, p0y) = at(a);
            let (p1x, p1y) = at(b);
            let (d0x, d0y) = deriv(a);
            let (d1x, d1y) = deriv(b);
            self.cubic_to(m, p0x + k * d0x, p0y + k * d0y, p1x - k * d1x, p1y - k * d1y, p1x, p1y);
            a = b;
        }
    }
    /// `arc` y `ellipse`. Devuelve falso si los radios son negativos (IndexSizeError).
    pub fn ellipse(&mut self, m: &Matrix, x: f64, y: f64, rx: f64, ry: f64, rot: f64, start: f64, end: f64, ccw: bool) -> bool {
        if !finite(&[x, y, rx, ry, rot, start, end]) {
            return true;
        }
        if rx < 0.0 || ry < 0.0 {
            return false;
        }
        let sweep = if !ccw && end - start >= TAU {
            TAU
        } else if ccw && start - end >= TAU {
            -TAU
        } else if !ccw {
            (end - start).rem_euclid(TAU)
        } else {
            -(start - end).rem_euclid(TAU)
        };
        self.ellipse_raw(m, x, y, rx, ry, rot, start, sweep);
        true
    }
    /// `arcTo`. Falso si el radio es negativo.
    pub fn arc_to(&mut self, m: &Matrix, x1: f64, y1: f64, x2: f64, y2: f64, r: f64) -> bool {
        if !finite(&[x1, y1, x2, y2, r]) {
            return true;
        }
        if r < 0.0 {
            return false;
        }
        if !self.open {
            self.move_to(m, x1, y1);
        }
        // El punto actual vuelve al espacio de usuario.
        let Some(inv) = invert(m) else { return true };
        let (x0, y0) = apply(&inv, self.last[0] as f64, self.last[1] as f64);
        let (d0x, d0y) = (x0 - x1, y0 - y1);
        let (d2x, d2y) = (x2 - x1, y2 - y1);
        let cross = d0x * d2y - d0y * d2x;
        if (x0 == x1 && y0 == y1) || (x1 == x2 && y1 == y2) || r == 0.0 || cross.abs() < 1e-12 {
            self.line_to(m, x1, y1);
            return true;
        }
        let l0 = d0x.hypot(d0y);
        let l2 = d2x.hypot(d2y);
        let cos = (d0x * d2x + d0y * d2y) / (l0 * l2);
        let angle = cos.clamp(-1.0, 1.0).acos();
        let dist = r / (angle / 2.0).tan();
        let (t0x, t0y) = (x1 + d0x / l0 * dist, y1 + d0y / l0 * dist);
        let (t2x, t2y) = (x1 + d2x / l2 * dist, y1 + d2y / l2 * dist);
        // Centro: perpendicular a la primera tangente, hacia el lado de la segunda.
        let (nx, ny) = if cross > 0.0 { (-d0y / l0, d0x / l0) } else { (d0y / l0, -d0x / l0) };
        let (cx, cy) = (t0x + nx * r, t0y + ny * r);
        let a0 = (t0y - cy).atan2(t0x - cx);
        let a1 = (t2y - cy).atan2(t2x - cx);
        let ccw = cross > 0.0;
        self.line_to(m, t0x, t0y);
        self.ellipse(m, cx, cy, r, r, 0.0, a0, a1, ccw);
        true
    }
    /// Anade otro trazado (de un `Path2D`) transformado por `t`.
    pub fn add(&mut self, other: &CanvasPath, t: &Matrix) {
        if self.full(other.points.len()) {
            return;
        }
        let mut i = 0;
        for v in &other.verbs {
            let n = match v {
                PathVerb::Move | PathVerb::Line => 1,
                PathVerb::Quad => 2,
                PathVerb::Cubic => 3,
                PathVerb::Close => 0,
            };
            let Some(pts) = other.points.get(i..i + n) else { return };
            let p: Vec<[f32; 2]> = pts.iter().map(|p| Self::pt(t, p[0] as f64, p[1] as f64)).collect();
            i += n;
            match v {
                PathVerb::Move => self.move_raw(p[0]),
                PathVerb::Close => self.close(),
                _ => {
                    if !self.open {
                        self.move_raw(p[0]);
                    }
                    self.push(*v, &p);
                    self.last = p[n - 1];
                }
            }
        }
    }
}

/// Trazado transformado.
#[doc(hidden)] // interno de rsm-webapi
pub fn transformed(p: &CanvasPath, t: &Matrix) -> CanvasPath {
    if *t == IDENTITY {
        return p.clone();
    }
    CanvasPath { verbs: p.verbs.clone(), points: p.points.iter().map(|q| Builder::pt(t, q[0] as f64, q[1] as f64)).collect() }
}

/// Aplana un trazado en poligonos (cerrados implicitamente para rellenar).
#[doc(hidden)] // interno de rsm-webapi
pub fn flatten(p: &CanvasPath, tol: f64) -> Vec<Vec<(f64, f64)>> {
    let mut out: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut cur: Vec<(f64, f64)> = Vec::new();
    let mut i = 0;
    let mut last = (0.0, 0.0);
    let mut total = 0usize;
    for v in &p.verbs {
        let n = match v {
            PathVerb::Move | PathVerb::Line => 1,
            PathVerb::Quad => 2,
            PathVerb::Cubic => 3,
            PathVerb::Close => 0,
        };
        let Some(pts) = p.points.get(i..i + n) else { break };
        let q: Vec<(f64, f64)> = pts.iter().map(|a| (a[0] as f64, a[1] as f64)).collect();
        i += n;
        match v {
            PathVerb::Move => {
                if cur.len() > 1 {
                    out.push(std::mem::take(&mut cur));
                }
                cur.clear();
                cur.push(q[0]);
                last = q[0];
            }
            PathVerb::Line => {
                cur.push(q[0]);
                last = q[0];
            }
            PathVerb::Quad | PathVerb::Cubic => {
                let (c1, c2, e) = if *v == PathVerb::Quad {
                    let c1 = (last.0 + 2.0 / 3.0 * (q[0].0 - last.0), last.1 + 2.0 / 3.0 * (q[0].1 - last.1));
                    let c2 = (q[1].0 + 2.0 / 3.0 * (q[0].0 - q[1].0), q[1].1 + 2.0 / 3.0 * (q[0].1 - q[1].1));
                    (c1, c2, q[1])
                } else {
                    (q[0], q[1], q[2])
                };
                let d = ((c1.0 - last.0).hypot(c1.1 - last.1) + (c2.0 - c1.0).hypot(c2.1 - c1.1) + (e.0 - c2.0).hypot(e.1 - c2.1)).min(1e6);
                let steps = ((d / tol.max(0.05)).sqrt().ceil() as usize).clamp(1, 256);
                for s in 1..=steps {
                    let t = s as f64 / steps as f64;
                    let mt = 1.0 - t;
                    let x = mt * mt * mt * last.0 + 3.0 * mt * mt * t * c1.0 + 3.0 * mt * t * t * c2.0 + t * t * t * e.0;
                    let y = mt * mt * mt * last.1 + 3.0 * mt * mt * t * c1.1 + 3.0 * mt * t * t * c2.1 + t * t * t * e.1;
                    cur.push((x, y));
                }
                total += steps;
                last = e;
            }
            PathVerb::Close => {}
        }
        if total > 1 << 24 {
            break;
        }
    }
    if cur.len() > 1 {
        out.push(cur);
    }
    out
}

/// `isPointInPath`: punto en pixeles del lienzo.
#[doc(hidden)] // interno de rsm-webapi
pub fn contains(p: &CanvasPath, even_odd: bool, x: f64, y: f64) -> bool {
    let polys = flatten(p, 0.1);
    let mut winding = 0i32;
    for poly in &polys {
        let n = poly.len();
        for k in 0..n {
            let (a, b) = (poly[k], poly[(k + 1) % n]);
            // Un punto sobre el borde cuenta como dentro.
            let cross = (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0);
            if cross.abs() < 1e-9 && x >= a.0.min(b.0) - 1e-9 && x <= a.0.max(b.0) + 1e-9 && y >= a.1.min(b.1) - 1e-9 && y <= a.1.max(b.1) + 1e-9 {
                return true;
            }
            if a.1 <= y {
                if b.1 > y && cross > 0.0 {
                    winding += 1;
                }
            } else if b.1 <= y && cross < 0.0 {
                winding -= 1;
            }
        }
    }
    if even_odd { winding % 2 != 0 } else { winding != 0 }
}

/// Datos de trazado SVG (`new Path2D('M 0 0 L 10 10 Z')`). Ante un error se queda con lo
/// leido hasta ahi, como el estandar de SVG.
#[doc(hidden)] // interno de rsm-webapi
pub fn parse_svg(d: &str, b: &mut Builder) {
    let m = &IDENTITY;
    let s = d.as_bytes();
    let mut i = 0;
    let (mut cx, mut cy) = (0.0f64, 0.0f64);
    let (mut sx, mut sy) = (0.0f64, 0.0f64);
    let mut last_ctrl: Option<(f64, f64, u8)> = None;
    let mut cmd = 0u8;
    let skip = |i: &mut usize| {
        while *i < s.len() && (s[*i].is_ascii_whitespace() || s[*i] == b',') {
            *i += 1;
        }
    };
    let number = |i: &mut usize| -> Option<f64> {
        skip(i);
        let st = *i;
        if *i < s.len() && (s[*i] == b'+' || s[*i] == b'-') {
            *i += 1;
        }
        let mut digits = false;
        while *i < s.len() && s[*i].is_ascii_digit() {
            *i += 1;
            digits = true;
        }
        if *i < s.len() && s[*i] == b'.' {
            *i += 1;
            while *i < s.len() && s[*i].is_ascii_digit() {
                *i += 1;
                digits = true;
            }
        }
        if !digits {
            *i = st;
            return None;
        }
        if *i < s.len() && (s[*i] == b'e' || s[*i] == b'E') {
            let save = *i;
            *i += 1;
            if *i < s.len() && (s[*i] == b'+' || s[*i] == b'-') {
                *i += 1;
            }
            let ds = *i;
            while *i < s.len() && s[*i].is_ascii_digit() {
                *i += 1;
            }
            if ds == *i {
                *i = save;
            }
        }
        std::str::from_utf8(&s[st..*i]).ok()?.parse().ok()
    };
    let flag = |i: &mut usize| -> Option<bool> {
        skip(i);
        let c = *s.get(*i)?;
        *i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    };
    let mut count = 0usize;
    loop {
        skip(&mut i);
        if i >= s.len() {
            break;
        }
        count += 1;
        if count > MAX_PATH_POINTS {
            break;
        }
        let c = s[i];
        if c.is_ascii_alphabetic() {
            cmd = c;
            i += 1;
            if c == b'Z' || c == b'z' {
                b.close();
                cx = sx;
                cy = sy;
                last_ctrl = None;
                continue;
            }
        } else if cmd == 0 {
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
        let up = cmd.to_ascii_uppercase();
        macro_rules! num {
            () => {
                match number(&mut i) {
                    Some(v) => v,
                    None => return,
                }
            };
        }
        match up {
            b'M' => {
                let (x, y) = (num!() + ox, num!() + oy);
                b.move_to(m, x, y);
                cx = x;
                cy = y;
                sx = x;
                sy = y;
                cmd = if rel { b'l' } else { b'L' };
                last_ctrl = None;
            }
            b'L' => {
                let (x, y) = (num!() + ox, num!() + oy);
                b.line_to(m, x, y);
                cx = x;
                cy = y;
                last_ctrl = None;
            }
            b'H' => {
                let x = num!() + ox;
                b.line_to(m, x, cy);
                cx = x;
                last_ctrl = None;
            }
            b'V' => {
                let y = num!() + oy;
                b.line_to(m, cx, y);
                cy = y;
                last_ctrl = None;
            }
            b'C' | b'S' => {
                let (x1, y1) = if up == b'C' {
                    (num!() + ox, num!() + oy)
                } else {
                    match last_ctrl {
                        Some((lx, ly, b'C')) => (2.0 * cx - lx, 2.0 * cy - ly),
                        _ => (cx, cy),
                    }
                };
                let (x2, y2, x, y) = (num!() + ox, num!() + oy, num!() + ox, num!() + oy);
                b.cubic_to(m, x1, y1, x2, y2, x, y);
                last_ctrl = Some((x2, y2, b'C'));
                cx = x;
                cy = y;
            }
            b'Q' | b'T' => {
                let (x1, y1) = if up == b'Q' {
                    (num!() + ox, num!() + oy)
                } else {
                    match last_ctrl {
                        Some((lx, ly, b'Q')) => (2.0 * cx - lx, 2.0 * cy - ly),
                        _ => (cx, cy),
                    }
                };
                let (x, y) = (num!() + ox, num!() + oy);
                b.quad_to(m, x1, y1, x, y);
                last_ctrl = Some((x1, y1, b'Q'));
                cx = x;
                cy = y;
            }
            b'A' => {
                let (rx, ry, rot) = (num!().abs(), num!().abs(), num!());
                let (Some(large), Some(sweep)) = (flag(&mut i), flag(&mut i)) else { return };
                let (x, y) = (num!() + ox, num!() + oy);
                svg_arc(b, (cx, cy), rx, ry, rot.to_radians(), large, sweep, (x, y));
                cx = x;
                cy = y;
                last_ctrl = None;
            }
            _ => return,
        }
    }
}

/// Arco de SVG en parametrizacion de extremos (F.6 de SVG 1.1).
fn svg_arc(b: &mut Builder, p0: (f64, f64), mut rx: f64, mut ry: f64, phi: f64, large: bool, sweep: bool, p1: (f64, f64)) {
    let m = &IDENTITY;
    if p0 == p1 {
        return;
    }
    if rx == 0.0 || ry == 0.0 {
        b.line_to(m, p1.0, p1.1);
        return;
    }
    let (sp, cp) = phi.sin_cos();
    let dx = (p0.0 - p1.0) / 2.0;
    let dy = (p0.1 - p1.1) / 2.0;
    let x1 = cp * dx + sp * dy;
    let y1 = -sp * dx + cp * dy;
    let l = x1 * x1 / (rx * rx) + y1 * y1 / (ry * ry);
    if l > 1.0 {
        rx *= l.sqrt();
        ry *= l.sqrt();
    }
    let num = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut co = if den == 0.0 { 0.0 } else { (num / den).sqrt() };
    if large == sweep {
        co = -co;
    }
    let cxp = co * rx * y1 / ry;
    let cyp = -co * ry * x1 / rx;
    let cx = cp * cxp - sp * cyp + (p0.0 + p1.0) / 2.0;
    let cy = sp * cxp + cp * cyp + (p0.1 + p1.1) / 2.0;
    let ang = |ux: f64, uy: f64, vx: f64, vy: f64| {
        let a = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
        if a.is_nan() { 0.0 } else { a }
    };
    let t1 = ang(1.0, 0.0, (x1 - cxp) / rx, (y1 - cyp) / ry);
    let mut dt = ang((x1 - cxp) / rx, (y1 - cyp) / ry, (-x1 - cxp) / rx, (-y1 - cyp) / ry);
    if !sweep && dt > 0.0 {
        dt -= TAU;
    } else if sweep && dt < 0.0 {
        dt += TAU;
    }
    b.ellipse_raw(m, cx, cy, rx, ry, phi, t1, dt);
}
