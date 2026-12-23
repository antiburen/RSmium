//! Datos de trazado (`d`), listas de puntos y transformaciones de SVG.

use rsm_gfx::{Path, Transform};

/// Puntos maximos de un trazado.
const MAX_POINTS: usize = 1 << 20;

/// Lector de numeros separados por espacios o comas, con la sintaxis compacta de SVG.
pub(crate) struct Numbers<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Numbers<'a> {
    pub fn new(s: &'a str) -> Self {
        Self { s: s.as_bytes(), i: 0 }
    }
    fn skip(&mut self) {
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') {
            self.i += 1;
        }
    }
    fn command(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.s.get(self.i)?;
        c.is_ascii_alphabetic().then(|| {
            self.i += 1;
            c
        })
    }
    fn digits(&mut self) -> usize {
        let a = self.i;
        while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
            self.i += 1;
        }
        self.i - a
    }
    pub fn number(&mut self) -> Option<f32> {
        self.skip();
        let start = self.i;
        if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
            self.i += 1;
        }
        let mut n = self.digits();
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            n += self.digits();
        }
        if n == 0 {
            self.i = start;
            return None;
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            let mark = self.i;
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if self.digits() == 0 {
                self.i = mark;
            }
        }
        let v: f32 = std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok()?;
        v.is_finite().then(|| v.clamp(-1e7, 1e7))
    }
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = *self.s.get(self.i)?;
        self.i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }
    fn pair(&mut self) -> Option<(f32, f32)> {
        Some((self.number()?, self.number()?))
    }
}

/// Trazado del atributo `d`. Ante un error se conserva lo leido hasta ahi.
pub(crate) fn parse_path(d: &str) -> Path {
    parse_with_joints(d, &mut Vec::new())
}

/// Las ordenes de [`parse_path`] que acaban en un punto que no es un vertice del trazado: todas
/// las curvas de un arco menos la ultima.
pub(super) fn path_joints(d: &str) -> Vec<usize> {
    let mut joints = Vec::new();
    parse_with_joints(d, &mut joints);
    joints
}

fn parse_with_joints(d: &str, joints: &mut Vec<usize>) -> Path {
    let mut p = Path::new();
    let mut n = Numbers::new(d);
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    // Ultimo punto de control y si era cubica (`true`) o cuadratica.
    let mut ctrl: Option<(f32, f32, bool)> = None;
    let mut open = false;
    let mut cmd = match n.command() {
        Some(c @ (b'M' | b'm')) => c,
        _ => return p,
    };
    let mut first = true;
    loop {
        if p.points.len() > MAX_POINTS {
            return p;
        }
        if !first {
            match n.command() {
                Some(c) => cmd = c,
                None => {
                    // Repeticion implicita; tras `M` equivale a `L`.
                    cmd = match cmd {
                        b'M' => b'L',
                        b'm' => b'l',
                        b'Z' | b'z' => return p,
                        c => c,
                    };
                }
            }
        }
        first = false;
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
        let up = cmd.to_ascii_uppercase();
        if up != b'M' && up != b'Z' && !open {
            p.move_to(x, y);
            open = true;
        }
        let mut next_ctrl = None;
        let mut step = || -> Option<()> {
            match up {
                b'M' => {
                    let (a, b) = n.pair()?;
                    (x, y) = (ox + a, oy + b);
                    (sx, sy) = (x, y);
                    p.move_to(x, y);
                    open = true;
                }
                b'L' => {
                    let (a, b) = n.pair()?;
                    (x, y) = (ox + a, oy + b);
                    p.line_to(x, y);
                }
                b'H' => {
                    x = ox + n.number()?;
                    p.line_to(x, y);
                }
                b'V' => {
                    y = oy + n.number()?;
                    p.line_to(x, y);
                }
                b'C' => {
                    let (a, b, c) = (n.pair()?, n.pair()?, n.pair()?);
                    p.cubic_to(ox + a.0, oy + a.1, ox + b.0, oy + b.1, ox + c.0, oy + c.1);
                    next_ctrl = Some((ox + b.0, oy + b.1, true));
                    (x, y) = (ox + c.0, oy + c.1);
                }
                b'S' => {
                    let (b, c) = (n.pair()?, n.pair()?);
                    let a = match ctrl {
                        Some((cx, cy, true)) => (2.0 * x - cx, 2.0 * y - cy),
                        _ => (x, y),
                    };
                    p.cubic_to(a.0, a.1, ox + b.0, oy + b.1, ox + c.0, oy + c.1);
                    next_ctrl = Some((ox + b.0, oy + b.1, true));
                    (x, y) = (ox + c.0, oy + c.1);
                }
                b'Q' => {
                    let (a, c) = (n.pair()?, n.pair()?);
                    p.quad_to(ox + a.0, oy + a.1, ox + c.0, oy + c.1);
                    next_ctrl = Some((ox + a.0, oy + a.1, false));
                    (x, y) = (ox + c.0, oy + c.1);
                }
                b'T' => {
                    let c = n.pair()?;
                    let a = match ctrl {
                        Some((cx, cy, false)) => (2.0 * x - cx, 2.0 * y - cy),
                        _ => (x, y),
                    };
                    p.quad_to(a.0, a.1, ox + c.0, oy + c.1);
                    next_ctrl = Some((a.0, a.1, false));
                    (x, y) = (ox + c.0, oy + c.1);
                }
                b'A' => {
                    let (rx, ry) = n.pair()?;
                    let rot = n.number()?;
                    let (large, sweep) = (n.flag()?, n.flag()?);
                    let (a, b) = n.pair()?;
                    let to = (ox + a, oy + b);
                    let before = p.verbs.len();
                    arc(&mut p, (x, y), (rx, ry), rot, large, sweep, to);
                    joints.extend(before..p.verbs.len().saturating_sub(1));
                    (x, y) = to;
                }
                b'Z' => {
                    p.close();
                    (x, y) = (sx, sy);
                    open = false;
                }
                _ => return None,
            }
            Some(())
        };
        if step().is_none() {
            return p;
        }
        ctrl = next_ctrl;
    }
}

/// Arco eliptico con la parametrizacion por extremos de SVG, como curvas cubicas.
fn arc(p: &mut Path, from: (f32, f32), r: (f32, f32), rot: f32, large: bool, sweep: bool, to: (f32, f32)) {
    let (mut rx, mut ry) = (f64::from(r.0.abs()), f64::from(r.1.abs()));
    if from == to {
        return;
    }
    if rx < 1e-9 || ry < 1e-9 {
        p.line_to(to.0, to.1);
        return;
    }
    let (x1, y1, x2, y2) = (f64::from(from.0), f64::from(from.1), f64::from(to.0), f64::from(to.1));
    let (sin, cos) = f64::from(rot).to_radians().sin_cos();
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
        p.line_to(to.0, to.1);
        return;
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
    for i in 0..n as u32 {
        let a = a0 + step * f64::from(i);
        let (c1, c2) = (at(a, h), at(a + step, -h));
        let e = if f64::from(i) + 1.0 >= n { to } else { at(a + step, 0.0) };
        p.cubic_to(c1.0, c1.1, c2.0, c2.1, e.0, e.1);
    }
}

/// Atributo `transform`.
pub(crate) fn parse_transform(s: &str) -> Transform {
    let mut t = Transform::IDENTITY;
    let mut rest = s;
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        let Some(close) = rest[open..].find(')') else { break };
        let mut n = Numbers::new(&rest[open + 1..open + close]);
        let mut v = Vec::new();
        while let Some(x) = n.number() {
            v.push(x);
            if v.len() > 6 {
                break;
            }
        }
        rest = &rest[open + close + 1..];
        let g = |i: usize| v.get(i).copied();
        let m = match (name, v.len()) {
            ("matrix", 6) => Transform::new(v[0], v[1], v[2], v[3], v[4], v[5]),
            ("translate", 1..) => Transform::translate(v[0], g(1).unwrap_or(0.0)),
            ("scale", 1..) => Transform::scale(v[0], g(1).unwrap_or(v[0])),
            ("rotate", 1..) => {
                let (cx, cy) = (g(1).unwrap_or(0.0), g(2).unwrap_or(0.0));
                Transform::translate(cx, cy).pre(&Transform::rotate(v[0].to_radians())).pre(&Transform::translate(-cx, -cy))
            }
            ("skewX", 1..) => Transform::new(1.0, 0.0, v[0].to_radians().tan(), 1.0, 0.0, 0.0),
            ("skewY", 1..) => Transform::new(1.0, v[0].to_radians().tan(), 0.0, 1.0, 0.0, 0.0),
            _ => break,
        };
        t = t.pre(&m);
    }
    if t.is_finite() { t } else { Transform::IDENTITY }
}

/// Copia transformada de un trazado.
pub(crate) fn transformed(p: &Path, t: &Transform) -> Path {
    Path { verbs: p.verbs.clone(), points: p.points.iter().map(|q| t.apply(*q)).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(d: &str) -> (f32, f32, f32, f32) {
        let b = parse_path(d).bounds();
        (b.x, b.y, b.right(), b.bottom())
    }

    #[test]
    fn compact_syntax() {
        assert_eq!(bounds("M10-5.5.5 4z"), (0.5, -5.5, 10.0, 4.0));
        assert_eq!(bounds("m1 1 2 0 0 2h-2z"), (1.0, 1.0, 3.0, 3.0));
        assert_eq!(bounds("M0 0L1e1 1E1"), (0.0, 0.0, 10.0, 10.0));
        // Los indicadores del arco pueden ir pegados.
        let b = bounds("M0 5a5 5 0 1010 0a5 5 0 10-10 0");
        assert!(b.0 > -1.0 && b.2 < 11.0 && b.3 > 9.0, "{b:?}");
    }

    #[test]
    fn errors_keep_prefix() {
        assert_eq!(bounds("M0 0 L5 5 L x"), (0.0, 0.0, 5.0, 5.0));
        assert!(parse_path("L5 5").is_empty());
        assert!(parse_path("").is_empty());
        parse_path("M0 0A1 1 0 0 0 NaN");
    }

    #[test]
    fn transforms() {
        let t = parse_transform("translate(10, 20) scale(2)");
        assert_eq!(t.apply_xy(1.0, 1.0), (12.0, 22.0));
        let r = parse_transform("rotate(90 5 5)").apply_xy(5.0, 0.0);
        assert!((r.0 - 10.0).abs() < 1e-4 && (r.1 - 5.0).abs() < 1e-4);
        assert!(parse_transform("scale(").is_identity());
    }
}
