//! Sombras, transformaciones, filtros, recortes y tiempos de animacion.

use super::image::extent_keyword;
use super::{AutoLength, CssValue, Extent, Ident, Pair, Point, UrlRef, keywords::BgBox, mix};
use crate::calc::*;
use crate::color::Color;
use crate::context::Ctx;
use crate::parser::Parser;
use crate::util::{lower, write_number, write_unit};
use std::rc::Rc;

#[derive(Clone, PartialEq, Debug)]
pub struct Shadow {
    pub color: Color,
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    /// Siempre 0 en `text-shadow` y `drop-shadow()`.
    pub spread: f32,
    pub inset: bool,
}

impl Shadow {
    fn read(p: &mut Parser, cx: &Ctx, full: bool) -> Option<Self> {
        let (mut color, mut lengths, mut inset) = (None, None, false);
        loop {
            if full && !inset && p.keyword("inset") {
                inset = true;
            } else if color.is_none()
                && let Some(c) = Color::parse(p, cx)
            {
                color = Some(c);
            } else if lengths.is_none()
                && let Some(x) = parse_length(p, cx, Range::All)
            {
                let y = parse_length(p, cx, Range::All)?;
                let blur = match parse_length(p, cx, Range::NonNegative) {
                    Some(b) => b,
                    // Un desenfoque negativo no puede pasar por dispersion.
                    None if parse_length(p, cx, Range::All).is_some() => return None,
                    None => 0.0,
                };
                let spread = if full { parse_length(p, cx, Range::All).unwrap_or(0.0) } else { 0.0 };
                lengths = Some((x, y, blur, spread));
            } else {
                break;
            }
        }
        let (x, y, blur, spread) = lengths?;
        Some(Self { color: color.unwrap_or(Color::Current), x, y, blur, spread, inset })
    }

    pub(crate) fn parse_text(p: &mut Parser, cx: &Ctx) -> Option<super::List<Self>> {
        if p.keyword("none") {
            return Some(super::List::empty());
        }
        p.comma_list(|p| Self::read(p, cx, false)).map(Into::into)
    }
}

impl CssValue for Shadow {
    const EMPTY: Option<&'static str> = Some("none");

    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Self::read(p, cx, true)
    }
    fn write(&self, out: &mut String) {
        self.color.write(out);
        for v in [self.x, self.y, self.blur] {
            out.push(' ');
            write_unit(v, "px", out);
        }
        if self.spread != 0.0 {
            out.push(' ');
            write_unit(self.spread, "px", out);
        }
        if self.inset {
            out.push_str(" inset");
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        (self.inset == o.inset).then(|| Self {
            color: self.color.lerp(&o.color, t),
            x: mix(self.x, o.x, t),
            y: mix(self.y, o.y, t),
            blur: mix(self.blur, o.blur, t).max(0.0),
            spread: mix(self.spread, o.spread, t),
            inset: self.inset,
        })
    }
    const APPENDS: bool = true;

    fn add(&self, o: &Self) -> Option<Self> {
        (self.inset == o.inset).then(|| Self {
            color: self.color.add(&o.color).unwrap_or_else(|| o.color.clone()),
            x: self.x + o.x,
            y: self.y + o.y,
            blur: self.blur + o.blur,
            spread: self.spread + o.spread,
            inset: self.inset,
        })
    }

    fn neutral(&self) -> Option<Self> {
        Some(Self { color: Color::TRANSPARENT, x: 0.0, y: 0.0, blur: 0.0, spread: 0.0, inset: self.inset })
    }
}

/// Matriz 4x4 por columnas, como en `matrix3d()`.
pub type Matrix = [f32; 16];

pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// Producto `a * b`: `b` se aplica primero.
pub fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    let mut m = [0.0; 16];
    for c in 0..4 {
        for r in 0..4 {
            m[c * 4 + r] = (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum();
        }
    }
    m
}

#[derive(Clone, PartialEq, Debug)]
pub enum TransformOp {
    Translate(LengthPercentage, LengthPercentage, f32),
    Scale(f32, f32, f32),
    /// Eje y angulo en grados.
    Rotate(f32, f32, f32, f32),
    /// Angulos en grados.
    Skew(f32, f32),
    Matrix(Box<Matrix>),
    /// `None` es `perspective(none)`.
    Perspective(Option<f32>),
}

impl TransformOp {
    /// La funcion del mismo tipo que no transforma.
    fn identity(&self) -> Self {
        match self {
            Self::Translate(..) => Self::Translate(LengthPercentage::ZERO, LengthPercentage::ZERO, 0.0),
            Self::Scale(..) => Self::Scale(1.0, 1.0, 1.0),
            Self::Rotate(x, y, z, _) => Self::Rotate(*x, *y, *z, 0.0),
            Self::Skew(..) => Self::Skew(0.0, 0.0),
            Self::Matrix(_) => Self::Matrix(IDENTITY.into()),
            Self::Perspective(_) => Self::Perspective(None),
        }
    }

    /// Los parametros de dos funciones del mismo tipo sumados; `None` si no son del mismo o no
    /// se suman.
    fn accumulate(&self, o: &Self) -> Option<Self> {
        Some(match (self, o) {
            (Self::Translate(a, b, c), Self::Translate(d, e, f)) => Self::Translate(a.add(d)?, b.add(e)?, c + f),
            (Self::Scale(a, b, c), Self::Scale(d, e, f)) => Self::Scale(a + d - 1.0, b + e - 1.0, c + f - 1.0),
            (Self::Rotate(a, b, c, x), Self::Rotate(d, e, f, y)) => compose_rotations([*a, *b, *c], *x, [*d, *e, *f], *y),
            (Self::Skew(a, b), Self::Skew(c, d)) => Self::Skew(a + c, b + d),
            (Self::Perspective(a), Self::Perspective(b)) => {
                let inverse = |d: &Option<f32>| d.map_or(0.0, |d| 1.0 / d.max(1.0));
                let inv = inverse(a) + inverse(b);
                Self::Perspective((inv > 0.0).then(|| 1.0 / inv))
            }
            _ => return None,
        })
    }

    /// Los porcentajes de las traslaciones se refieren a la caja de referencia.
    pub fn to_matrix(&self, width: f32, height: f32) -> Matrix {
        let mut m = IDENTITY;
        match self {
            Self::Translate(x, y, z) => {
                (m[12], m[13], m[14]) = (x.resolve(width), y.resolve(height), *z);
            }
            Self::Scale(x, y, z) => (m[0], m[5], m[10]) = (*x, *y, *z),
            Self::Rotate(x, y, z, angle) => {
                let len = (x * x + y * y + z * z).sqrt();
                if len == 0.0 {
                    return m;
                }
                let (x, y, z) = (x / len, y / len, z / len);
                let (s, c) = angle.to_radians().sin_cos();
                let t = 1.0 - c;
                m = [
                    t * x * x + c,
                    t * x * y + s * z,
                    t * x * z - s * y,
                    0.0,
                    t * x * y - s * z,
                    t * y * y + c,
                    t * y * z + s * x,
                    0.0,
                    t * x * z + s * y,
                    t * y * z - s * x,
                    t * z * z + c,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                ];
            }
            Self::Skew(ax, ay) => {
                m[4] = ax.to_radians().tan();
                m[1] = ay.to_radians().tan();
            }
            Self::Matrix(v) => m = **v,
            Self::Perspective(d) => {
                if let Some(d) = d {
                    m[11] = -1.0 / d.max(1.0);
                }
            }
        }
        m
    }

    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let (name, mut f) = p.any_function()?;
        let f = &mut f;
        let name = lower(name);
        let num = |f: &mut Parser| parse_number(f, cx, Range::All);
        let scale = |f: &mut Parser| parse_number_or_percent(f, cx, Range::All);
        let lp = |f: &mut Parser| parse_lp(f, cx, Range::All);
        let len = |f: &mut Parser| parse_length(f, cx, Range::All);
        let angle = |f: &mut Parser| parse_angle(f, cx, true);
        let comma = |f: &mut Parser| f.comma().then_some(());
        const ZERO: LengthPercentage = LengthPercentage::ZERO;
        let op = match &*name {
            "translate" => {
                let x = lp(f)?;
                let y = if f.comma() { lp(f)? } else { ZERO };
                Self::Translate(x, y, 0.0)
            }
            "translatex" => Self::Translate(lp(f)?, ZERO, 0.0),
            "translatey" => Self::Translate(ZERO, lp(f)?, 0.0),
            "translatez" => Self::Translate(ZERO, ZERO, len(f)?),
            "translate3d" => {
                let x = lp(f)?;
                comma(f)?;
                let y = lp(f)?;
                comma(f)?;
                Self::Translate(x, y, len(f)?)
            }
            "scale" => {
                let x = scale(f)?;
                let y = if f.comma() { scale(f)? } else { x };
                Self::Scale(x, y, 1.0)
            }
            "scalex" => Self::Scale(scale(f)?, 1.0, 1.0),
            "scaley" => Self::Scale(1.0, scale(f)?, 1.0),
            "scalez" => Self::Scale(1.0, 1.0, scale(f)?),
            "scale3d" => {
                let x = scale(f)?;
                comma(f)?;
                let y = scale(f)?;
                comma(f)?;
                Self::Scale(x, y, scale(f)?)
            }
            "rotate" | "rotatez" => Self::Rotate(0.0, 0.0, 1.0, angle(f)?),
            "rotatex" => Self::Rotate(1.0, 0.0, 0.0, angle(f)?),
            "rotatey" => Self::Rotate(0.0, 1.0, 0.0, angle(f)?),
            "rotate3d" => {
                let mut v = [0.0; 3];
                for x in &mut v {
                    *x = num(f)?;
                    comma(f)?;
                }
                Self::Rotate(v[0], v[1], v[2], angle(f)?)
            }
            "skew" => {
                let x = angle(f)?;
                Self::Skew(x, if f.comma() { angle(f)? } else { 0.0 })
            }
            "skewx" => Self::Skew(angle(f)?, 0.0),
            "skewy" => Self::Skew(0.0, angle(f)?),
            "matrix" => {
                let v = f.comma_list(num)?;
                let [a, b, c, d, e, g] = v[..] else { return None };
                let mut m = IDENTITY;
                (m[0], m[1], m[4], m[5], m[12], m[13]) = (a, b, c, d, e, g);
                Self::Matrix(m.into())
            }
            "matrix3d" => Self::Matrix(Box::new(f.comma_list(num)?.try_into().ok()?)),
            "perspective" => {
                if f.keyword("none") {
                    Self::Perspective(None)
                } else {
                    Self::Perspective(Some(parse_length(f, cx, Range::NonNegative)?))
                }
            }
            _ => return None,
        };
        f.finish()?;
        Some(op)
    }

    fn is_2d(&self) -> bool {
        match self {
            Self::Translate(_, _, z) => *z == 0.0,
            Self::Scale(_, _, z) => *z == 1.0,
            Self::Rotate(x, y, _, _) => *x == 0.0 && *y == 0.0,
            Self::Skew(..) => true,
            Self::Matrix(m) => {
                let flat = [2, 3, 6, 7, 8, 9, 11, 14].iter().all(|&i| m[i] == 0.0);
                flat && m[10] == 1.0 && m[15] == 1.0
            }
            Self::Perspective(_) => false,
        }
    }

    fn write(&self, out: &mut String) {
        let list = |name: &str, v: &[f32], unit: &str, out: &mut String| {
            out.push_str(name);
            for (i, x) in v.iter().enumerate() {
                out.push_str(if i > 0 { ", " } else { "(" });
                write_unit(*x, unit, out);
            }
            out.push(')');
        };
        match self {
            Self::Translate(x, y, z) => {
                out.push_str(if *z == 0.0 { "translate(" } else { "translate3d(" });
                x.write(out);
                out.push_str(", ");
                y.write(out);
                if *z != 0.0 {
                    out.push_str(", ");
                    write_unit(*z, "px", out);
                }
                out.push(')');
            }
            Self::Scale(x, y, z) if *z == 1.0 => list("scale", &[*x, *y], "", out),
            Self::Scale(x, y, z) => list("scale3d", &[*x, *y, *z], "", out),
            Self::Rotate(x, y, _, a) if *x == 0.0 && *y == 0.0 => list("rotate", &[*a], "deg", out),
            Self::Rotate(x, y, z, a) => {
                list("rotate3d", &[*x, *y, *z], "", out);
                out.pop();
                out.push_str(", ");
                write_unit(*a, "deg", out);
                out.push(')');
            }
            Self::Skew(x, y) => list("skew", &[*x, *y], "deg", out),
            Self::Matrix(m) if self.is_2d() => {
                list("matrix", &[m[0], m[1], m[4], m[5], m[12], m[13]], "", out);
            }
            Self::Matrix(m) => list("matrix3d", &m[..], "", out),
            Self::Perspective(None) => out.push_str("perspective(none)"),
            Self::Perspective(Some(d)) => list("perspective", &[*d], "px", out),
        }
    }

    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some(match (self, o) {
            (Self::Translate(a, b, c), Self::Translate(d, e, f)) => Self::Translate(a.lerp(d, t)?, b.lerp(e, t)?, mix(*c, *f, t)),
            (Self::Scale(a, b, c), Self::Scale(d, e, f)) => Self::Scale(mix(*a, *d, t), mix(*b, *e, t), mix(*c, *f, t)),
            (Self::Rotate(a, b, c, x), Self::Rotate(d, e, f, y)) => mix_rotation([*a, *b, *c], *x, [*d, *e, *f], *y, t),
            (Self::Skew(a, b), Self::Skew(c, d)) => Self::Skew(mix(*a, *c, t), mix(*b, *d, t)),
            (Self::Perspective(a), Self::Perspective(b)) => {
                // Se interpola la inversa de la distancia; `none` es el infinito.
                let inverse = |d: &Option<f32>| d.map_or(0.0, |d| 1.0 / d.max(1.0));
                let inv = mix(inverse(a), inverse(b), t);
                Self::Perspective((inv > 0.0).then(|| 1.0 / inv))
            }
            _ => return None,
        })
    }
}

type Axis = [f64; 3];

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// El eje unitario de un giro; `None` si no gira.
fn turning_axis(axis: [f32; 3], degrees: f32) -> Option<Axis> {
    let v = axis.map(f64::from);
    let len = dot(&v, &v).sqrt();
    (len > 0.0 && degrees.abs() >= 1e-6).then(|| v.map(|c| c / len))
}

fn turn(axis: Axis, degrees: f32) -> TransformOp {
    // El ruido del calculo es un cero, que no se escriba como si no lo fuera.
    let [x, y, z] = axis.map(|c| if c.abs() < 1e-6 { 0.0 } else { c as f32 });
    TransformOp::Rotate(x, y, z, degrees)
}

fn quaternion(axis: Axis, degrees: f32) -> [f64; 4] {
    let (s, c) = (f64::from(degrees).to_radians() / 2.0).sin_cos();
    [axis[0] * s, axis[1] * s, axis[2] * s, c]
}

fn from_quaternion(q: [f64; 4]) -> TransformOp {
    let w = q[3].clamp(-1.0, 1.0);
    let s = (1.0 - w * w).sqrt();
    if s < 1e-6 {
        return turn([0.0, 0.0, 1.0], 0.0);
    }
    turn([q[0] / s, q[1] / s, q[2] / s], (2.0 * w.acos()).to_degrees() as f32)
}

/// Giro intermedio entre `x` grados sobre `a` e `y` sobre `b`. Si comparten eje, o uno no
/// gira, se mezcla el angulo sobre ese eje; si no, se va por el arco que une los dos giros
/// (`slerp` de sus cuaterniones). El eje del resultado sale unitario.
fn mix_rotation(a: [f32; 3], x: f32, b: [f32; 3], y: f32, t: f32) -> TransformOp {
    let (u, v) = match (turning_axis(a, x), turning_axis(b, y)) {
        (None, None) => return turn([0.0, 0.0, 1.0], 0.0),
        (None, Some(v)) => return turn(v, mix(0.0, y, t)),
        (Some(u), None) => return turn(u, mix(x, 0.0, t)),
        (Some(u), Some(v)) => (u, v),
    };
    if dot(&u, &v) > 1.0 - 1e-6 {
        return turn(u, mix(x, y, t));
    }
    let (p, q) = (quaternion(u, x), quaternion(v, y));
    let cos = dot(&p, &q).clamp(-1.0, 1.0);
    let mut r = p;
    if cos.abs() < 1.0 - 1e-5 {
        let angle = cos.acos();
        let t = f64::from(t);
        let to = (t * angle).sin() / (1.0 - cos * cos).sqrt();
        let from = (t * angle).cos() - cos * to;
        r = std::array::from_fn(|i| from * p[i] + to * q[i]);
    }
    from_quaternion(r)
}

/// El giro de `y` grados sobre `b` seguido del de `x` sobre `a`, como `rotate(a) rotate(b)`.
fn compose_rotations(a: [f32; 3], x: f32, b: [f32; 3], y: f32) -> TransformOp {
    let (u, v) = match (turning_axis(a, x), turning_axis(b, y)) {
        (None, None) => return turn([0.0, 0.0, 1.0], 0.0),
        (None, Some(v)) => return turn(v, y),
        (Some(u), None) => return turn(u, x),
        (Some(u), Some(v)) => (u, v),
    };
    if dot(&u, &v) > 1.0 - 1e-6 {
        return turn(u, x + y);
    }
    let ([a, b, c, d], [e, f, g, h]) = (quaternion(u, x), quaternion(v, y));
    from_quaternion([d * e + a * h + b * g - c * f, d * f - a * g + b * h + c * e, d * g + a * f - b * e + c * h, d * h - a * e - b * f - c * g])
}

const MAX_APPENDED_TRANSFORMS: usize = 1024;

/// `transform`: lista de funciones; vacia es `none`.
#[derive(Clone, PartialEq, Debug)]
pub struct Transform(pub Rc<[TransformOp]>);

impl Transform {
    pub fn none() -> Self {
        Self(Rc::new([]))
    }

    pub fn is_none(&self) -> bool {
        self.0.is_empty()
    }

    pub fn to_matrix(&self, width: f32, height: f32) -> Matrix {
        self.0.iter().fold(IDENTITY, |m, op| multiply(&m, &op.to_matrix(width, height)))
    }

    /// Como lo da `getComputedStyle` en un elemento con caja de borde de ese tamano: `none`,
    /// `matrix()` o `matrix3d()`.
    pub fn resolved(&self, width: f32, height: f32) -> String {
        if self.is_none() {
            return "none".into();
        }
        let m = self.to_matrix(width, height);
        // Con margen: el seno y el coseno de un angulo recto no salen exactos.
        let near = |x: f32, v: f32| (x - v).abs() < 1e-6;
        let flat = [2, 3, 6, 7, 8, 9, 11, 14].iter().all(|&i| near(m[i], 0.0)) && near(m[10], 1.0) && near(m[15], 1.0);
        let list = |v: &[f32]| v.iter().map(|x| six_digits(*x)).collect::<Vec<_>>().join(", ");
        if flat { format!("matrix({})", list(&[m[0], m[1], m[4], m[5], m[12], m[13]])) } else { format!("matrix3d({})", list(&m)) }
    }

    /// `[a, b, c, d, e, f]` si la transformacion es afin en 2D y no depende de la caja.
    fn affine(&self) -> Option<[f32; 6]> {
        let fixed = |op: &TransformOp| match op {
            TransformOp::Translate(x, y, _) => !x.has_percent() && !y.has_percent(),
            _ => true,
        };
        if !self.0.iter().all(|op| op.is_2d() && fixed(op)) {
            return None;
        }
        let m = self.to_matrix(0.0, 0.0);
        Some([m[0], m[1], m[4], m[5], m[12], m[13]])
    }
}

/// Un numero como lo escribe Chrome en una matriz: seis cifras significativas, y con exponente
/// los muy grandes o pequenos. El ruido de `cos(90deg)` es un cero.
fn six_digits(v: f32) -> String {
    let v = if v.abs() < 1e-6 { 0.0 } else { f64::from(v) };
    if v == 0.0 {
        return "0".into();
    }
    let trimmed = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    let scientific = format!("{v:.5e}");
    let Some((mantissa, exponent)) = scientific.split_once('e') else { return scientific };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if (-4..6).contains(&exponent) {
        trimmed(&format!("{v:.*}", usize::try_from(5 - exponent).unwrap_or(0)))
    } else {
        format!("{}e{}{:02}", trimmed(mantissa), if exponent < 0 { '-' } else { '+' }, exponent.abs())
    }
}

/// Descomposicion 2D de CSS Transforms: traslacion, escala, angulo y resto.
fn decompose([a, b, c, d, e, f]: [f32; 6]) -> ([f32; 2], [f32; 2], f32, [f32; 4]) {
    let (mut a, mut b, mut c, mut d) = (a, b, c, d);
    let mut scale = [(a * a + b * b).sqrt(), (c * c + d * d).sqrt()];
    if a * d - b * c < 0.0 {
        if a < d {
            scale[0] = -scale[0];
        } else {
            scale[1] = -scale[1];
        }
    }
    if scale[0] != 0.0 {
        (a, b) = (a / scale[0], b / scale[0]);
    }
    if scale[1] != 0.0 {
        (c, d) = (c / scale[1], d / scale[1]);
    }
    let angle = b.atan2(a);
    if angle != 0.0 {
        let (sn, cs) = (-b, a);
        (a, b, c, d) = (a * cs - b * sn, a * sn + b * cs, c * cs - d * sn, c * sn + d * cs);
    }
    ([e, f], scale, angle.to_degrees(), [a, b, c, d])
}

impl CssValue for Transform {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::none());
        }
        let mut ops = vec![TransformOp::parse(p, cx)?];
        while !p.at_end() {
            ops.push(TransformOp::parse(p, cx)?);
        }
        Some(Self(ops.into()))
    }
    fn write(&self, out: &mut String) {
        if self.is_none() {
            return out.push_str("none");
        }
        for (i, op) in self.0.iter().enumerate() {
            out.push_str(if i > 0 { " " } else { "" });
            op.write(out);
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        // Funcion a funcion; a la lista mas corta (o `none`) se le completan las que faltan con la
        // que no transforma.
        let at = |a: &Self, b: &Self, i: usize| a.0.get(i).cloned().unwrap_or_else(|| b.0[i].identity());
        let ops: Option<Vec<_>> = (0..self.0.len().max(o.0.len())).map(|i| at(self, o, i).lerp(&at(o, self, i), t)).collect();
        if let Some(ops) = ops {
            return Some(Self(ops.into()));
        }
        let (ta, sa, mut ra, ma) = decompose(self.affine()?);
        let (tb, sb, mut rb, mb) = decompose(o.affine()?);
        // Se gira por el camino corto.
        if (ra - rb).abs() > 180.0 {
            if ra > rb { ra -= 360.0 } else { rb -= 360.0 }
        }
        let (s, c) = mix(ra, rb, t).to_radians().sin_cos();
        let m: Vec<f32> = (0..4).map(|i| mix(ma[i], mb[i], t)).collect();
        let (sx, sy) = (mix(sa[0], sb[0], t), mix(sa[1], sb[1], t));
        // rotacion * resto * escala
        let rm = [c * m[0] - s * m[1], s * m[0] + c * m[1], c * m[2] - s * m[3], s * m[2] + c * m[3]];
        let mut out = IDENTITY;
        (out[0], out[1], out[4], out[5]) = (rm[0] * sx, rm[1] * sx, rm[2] * sy, rm[3] * sy);
        (out[12], out[13]) = (mix(ta[0], tb[0], t), mix(ta[1], tb[1], t));
        Some(Self(Rc::new([TransformOp::Matrix(out.into())])))
    }
    fn add(&self, over: &Self) -> Option<Self> {
        // Una lista detras de la otra.
        (self.0.len() + over.0.len() <= MAX_APPENDED_TRANSFORMS).then(|| Self(self.0.iter().chain(over.0.iter()).cloned().collect()))
    }

    fn accumulate(&self, over: &Self) -> Option<Self> {
        let at = |a: &Self, b: &Self, i: usize| a.0.get(i).cloned().unwrap_or_else(|| b.0[i].identity());
        let sum: Option<Vec<TransformOp>> = (0..self.0.len().max(over.0.len())).map(|i| at(self, over, i).accumulate(&at(over, self, i))).collect();
        match sum {
            Some(v) => Some(Self(v.into())),
            None => self.add(over),
        }
    }
}

/// Propiedades `translate`, `rotate` y `scale`.
#[derive(Clone, PartialEq, Debug)]
pub struct SingleTransform(pub Option<TransformOp>);

impl SingleTransform {
    pub(crate) fn parse_translate(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self(None));
        }
        let x = parse_lp(p, cx, Range::All)?;
        let y = parse_lp(p, cx, Range::All).unwrap_or(LengthPercentage::ZERO);
        let z = parse_length(p, cx, Range::All).unwrap_or(0.0);
        Some(Self(Some(TransformOp::Translate(x, y, z))))
    }

    pub(crate) fn parse_rotate(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self(None));
        }
        let (mut axis, mut angle) = (None, None);
        loop {
            if angle.is_none()
                && let Some(a) = parse_angle(p, cx, false)
            {
                angle = Some(a);
            } else if axis.is_none() && p.keyword("x") {
                axis = Some((1.0, 0.0, 0.0));
            } else if axis.is_none() && p.keyword("y") {
                axis = Some((0.0, 1.0, 0.0));
            } else if axis.is_none() && p.keyword("z") {
                axis = Some((0.0, 0.0, 1.0));
            } else if axis.is_none()
                && let Some(x) = parse_number(p, cx, Range::All)
            {
                let y = parse_number(p, cx, Range::All)?;
                axis = Some((x, y, parse_number(p, cx, Range::All)?));
            } else {
                break;
            }
        }
        let (x, y, z) = axis.unwrap_or((0.0, 0.0, 1.0));
        Some(Self(Some(TransformOp::Rotate(x, y, z, angle?))))
    }

    pub(crate) fn parse_scale(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self(None));
        }
        let one = |p: &mut Parser| parse_number_or_percent(p, cx, Range::All);
        let x = one(p)?;
        let y = one(p).unwrap_or(x);
        Some(Self(Some(TransformOp::Scale(x, y, one(p).unwrap_or(1.0)))))
    }
}

impl CssValue for SingleTransform {
    fn parse(_: &mut Parser, _: &Ctx) -> Option<Self> {
        None
    }
    fn write(&self, out: &mut String) {
        let num = |v: &[f32], unit: &str, out: &mut String| {
            for (i, x) in v.iter().enumerate() {
                out.push_str(if i > 0 { " " } else { "" });
                write_unit(*x, unit, out);
            }
        };
        match &self.0 {
            Some(TransformOp::Translate(x, y, z)) => {
                x.write(out);
                if !y.is_zero() || *z != 0.0 {
                    out.push(' ');
                    y.write(out);
                }
                if *z != 0.0 {
                    out.push(' ');
                    write_unit(*z, "px", out);
                }
            }
            Some(TransformOp::Scale(x, y, z)) if *z == 1.0 && x == y => num(&[*x], "", out),
            Some(TransformOp::Scale(x, y, z)) if *z == 1.0 => num(&[*x, *y], "", out),
            Some(TransformOp::Scale(x, y, z)) => num(&[*x, *y, *z], "", out),
            Some(TransformOp::Rotate(x, y, z, a)) => {
                if (*x, *y) != (0.0, 0.0) {
                    num(&[*x, *y, *z], "", out);
                    out.push(' ');
                }
                write_unit(*a, "deg", out);
            }
            _ => out.push_str("none"),
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        // A `none` le vale la funcion del otro extremo sin efecto.
        let (a, b) = match (&self.0, &o.0) {
            (None, None) => return Some(Self(None)),
            (Some(a), Some(b)) => (a.clone(), b.clone()),
            (Some(a), None) => (a.clone(), a.identity()),
            (None, Some(b)) => (b.identity(), b.clone()),
        };
        a.lerp(&b, t).map(|op| Self(Some(op)))
    }
    fn add(&self, over: &Self) -> Option<Self> {
        match (&self.0, &over.0) {
            // `scale` multiplica al componerse; los giros y los desplazamientos, se suman.
            (Some(TransformOp::Scale(a, b, c)), Some(TransformOp::Scale(d, e, f))) => Some(Self(Some(TransformOp::Scale(a * d, b * e, c * f)))),
            _ => self.accumulate(over),
        }
    }

    fn accumulate(&self, over: &Self) -> Option<Self> {
        match (&self.0, &over.0) {
            (Some(a), Some(b)) => a.accumulate(b).map(|op| Self(Some(op))),
            (Some(_), None) => Some(self.clone()),
            _ => Some(over.clone()),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum FilterOp {
    /// Radio en px.
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    /// Grados.
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    DropShadow(Shadow),
    /// Filtro SVG externo.
    Url(UrlRef),
}

impl CssValue for FilterOp {
    const SEPARATOR: &'static str = " ";
    const EMPTY: Option<&'static str> = Some("none");

    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if let Some(u) = UrlRef::parse(p, cx) {
            return Some(Self::Url(u));
        }
        let (name, mut f) = p.any_function()?;
        let f = &mut f;
        let amount = |f: &mut Parser, max: f32| {
            if f.at_end() {
                return Some(1.0);
            }
            parse_number_or_percent(f, cx, Range::NonNegative).map(|v| v.min(max))
        };
        let op = match &*lower(name) {
            "blur" if f.at_end() => Self::Blur(0.0),
            "blur" => Self::Blur(parse_length(f, cx, Range::NonNegative)?),
            "brightness" => Self::Brightness(amount(f, f32::MAX)?),
            "contrast" => Self::Contrast(amount(f, f32::MAX)?),
            "saturate" => Self::Saturate(amount(f, f32::MAX)?),
            "grayscale" => Self::Grayscale(amount(f, 1.0)?),
            "invert" => Self::Invert(amount(f, 1.0)?),
            "opacity" => Self::Opacity(amount(f, 1.0)?),
            "sepia" => Self::Sepia(amount(f, 1.0)?),
            "hue-rotate" if f.at_end() => Self::HueRotate(0.0),
            "hue-rotate" => Self::HueRotate(parse_angle(f, cx, true)?),
            "drop-shadow" => Self::DropShadow(Shadow::read(f, cx, false)?),
            _ => return None,
        };
        f.finish()?;
        Some(op)
    }
    fn write(&self, out: &mut String) {
        let (name, v, unit) = match self {
            Self::Blur(v) => ("blur", *v, "px"),
            Self::Brightness(v) => ("brightness", *v, ""),
            Self::Contrast(v) => ("contrast", *v, ""),
            Self::Grayscale(v) => ("grayscale", *v, ""),
            Self::HueRotate(v) => ("hue-rotate", *v, "deg"),
            Self::Invert(v) => ("invert", *v, ""),
            Self::Opacity(v) => ("opacity", *v, ""),
            Self::Saturate(v) => ("saturate", *v, ""),
            Self::Sepia(v) => ("sepia", *v, ""),
            Self::DropShadow(s) => {
                out.push_str("drop-shadow(");
                s.write(out);
                return out.push(')');
            }
            Self::Url(u) => return u.write(out),
        };
        out.push_str(name);
        out.push('(');
        write_unit(v, unit, out);
        out.push(')');
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some(match (self, o) {
            (Self::Blur(a), Self::Blur(b)) => Self::Blur(mix(*a, *b, t).max(0.0)),
            (Self::Brightness(a), Self::Brightness(b)) => Self::Brightness(mix(*a, *b, t).max(0.0)),
            (Self::Contrast(a), Self::Contrast(b)) => Self::Contrast(mix(*a, *b, t).max(0.0)),
            (Self::Saturate(a), Self::Saturate(b)) => Self::Saturate(mix(*a, *b, t).max(0.0)),
            (Self::Grayscale(a), Self::Grayscale(b)) => Self::Grayscale(mix(*a, *b, t).clamp(0.0, 1.0)),
            (Self::Invert(a), Self::Invert(b)) => Self::Invert(mix(*a, *b, t).clamp(0.0, 1.0)),
            (Self::Opacity(a), Self::Opacity(b)) => Self::Opacity(mix(*a, *b, t).clamp(0.0, 1.0)),
            (Self::Sepia(a), Self::Sepia(b)) => Self::Sepia(mix(*a, *b, t).clamp(0.0, 1.0)),
            (Self::HueRotate(a), Self::HueRotate(b)) => Self::HueRotate(mix(*a, *b, t)),
            (Self::DropShadow(a), Self::DropShadow(b)) => Self::DropShadow(a.lerp(b, t)?),
            _ => return None,
        })
    }
    const APPENDS: bool = true;

    /// Solo al acumular: las que parten de 1 suman lo que se apartan de 1.
    fn add(&self, o: &Self) -> Option<Self> {
        let past_one = |a: f32, b: f32| (a + b - 1.0).max(0.0);
        let unit = |a: f32, b: f32| (a + b).clamp(0.0, 1.0);
        Some(match (self, o) {
            (Self::Blur(a), Self::Blur(b)) => Self::Blur(a + b),
            (Self::Brightness(a), Self::Brightness(b)) => Self::Brightness(past_one(*a, *b)),
            (Self::Contrast(a), Self::Contrast(b)) => Self::Contrast(past_one(*a, *b)),
            (Self::Saturate(a), Self::Saturate(b)) => Self::Saturate(past_one(*a, *b)),
            (Self::Opacity(a), Self::Opacity(b)) => Self::Opacity(past_one(*a, *b).min(1.0)),
            (Self::Grayscale(a), Self::Grayscale(b)) => Self::Grayscale(unit(*a, *b)),
            (Self::Invert(a), Self::Invert(b)) => Self::Invert(unit(*a, *b)),
            (Self::Sepia(a), Self::Sepia(b)) => Self::Sepia(unit(*a, *b)),
            (Self::HueRotate(a), Self::HueRotate(b)) => Self::HueRotate(a + b),
            (Self::DropShadow(a), Self::DropShadow(b)) => Self::DropShadow(a.add(b)?),
            _ => return None,
        })
    }

    fn neutral(&self) -> Option<Self> {
        Some(match self {
            Self::Blur(_) => Self::Blur(0.0),
            Self::Brightness(_) => Self::Brightness(1.0),
            Self::Contrast(_) => Self::Contrast(1.0),
            Self::Saturate(_) => Self::Saturate(1.0),
            Self::Opacity(_) => Self::Opacity(1.0),
            Self::Grayscale(_) => Self::Grayscale(0.0),
            Self::Invert(_) => Self::Invert(0.0),
            Self::Sepia(_) => Self::Sepia(0.0),
            Self::HueRotate(_) => Self::HueRotate(0.0),
            Self::DropShadow(s) => Self::DropShadow(s.neutral()?),
            Self::Url(_) => return None,
        })
    }
}

/// Los cuatro radios de `border-radius`: superior izquierdo, superior derecho, inferior
/// derecho e inferior izquierdo.
pub(crate) fn parse_radii(p: &mut Parser, cx: &Ctx) -> Option<[Pair; 4]> {
    let four = |p: &mut Parser| -> Option<[LengthPercentage; 4]> {
        let mut v = vec![parse_lp(p, cx, Range::NonNegative)?];
        while v.len() < 4
            && let Some(l) = parse_lp(p, cx, Range::NonNegative)
        {
            v.push(l);
        }
        let get = |i: usize, fallback: usize| v.get(i).unwrap_or(&v[fallback]).clone();
        let second = get(1, 0);
        Some([v[0].clone(), second.clone(), get(2, 0), v.get(3).cloned().unwrap_or(second)])
    };
    let x = four(p)?;
    let y = if p.delim('/') { four(p)? } else { x.clone() };
    let mut it = x.into_iter().zip(y).map(|(x, y)| Pair { x, y });
    Some(std::array::from_fn(|_| it.next().unwrap_or(Pair::ZERO)))
}

pub(crate) fn write_radii(r: &[Pair; 4], out: &mut String) {
    let side = |get: fn(&Pair) -> &LengthPercentage, out: &mut String| {
        let v = [get(&r[0]), get(&r[1]), get(&r[2]), get(&r[3])];
        let n = if v[3] != v[1] {
            4
        } else if v[2] != v[0] {
            3
        } else if v[1] != v[0] {
            2
        } else {
            1
        };
        for (i, l) in v[..n].iter().enumerate() {
            out.push_str(if i > 0 { " " } else { "" });
            l.write(out);
        }
    };
    side(|p| &p.x, out);
    if r.iter().any(|p| p.x != p.y) {
        out.push_str(" / ");
        side(|p| &p.y, out);
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum ShapeRadius {
    Extent(Extent),
    Length(LengthPercentage),
}

impl ShapeRadius {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let k = p.attempt(|p| extent_keyword(p).filter(|e| matches!(e, Extent::ClosestSide | Extent::FarthestSide)));
        match k {
            Some(e) => Some(Self::Extent(e)),
            None => parse_lp(p, cx, Range::NonNegative).map(Self::Length),
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Extent(e) => out.push_str(e.as_str()),
            Self::Length(l) => l.write(out),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum BasicShape {
    /// Distancias desde arriba, derecha, abajo e izquierda.
    Inset {
        sides: [LengthPercentage; 4],
        radii: Option<Box<[Pair; 4]>>,
    },
    Circle {
        radius: ShapeRadius,
        at: Point,
    },
    Ellipse {
        x: ShapeRadius,
        y: ShapeRadius,
        at: Point,
    },
    Polygon {
        evenodd: bool,
        points: Vec<(LengthPercentage, LengthPercentage)>,
    },
}

/// `clip`: `auto` o el trozo que se ve de una caja posicionada, como distancias desde arriba a la
/// izquierda de su borde: arriba, derecha, abajo e izquierda.
#[derive(Clone, PartialEq, Debug)]
pub enum Clip {
    Auto,
    Rect(Box<[AutoLength; 4]>),
}

impl CssValue for Clip {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        let (name, mut f) = p.any_function()?;
        if !name.eq_ignore_ascii_case("rect") {
            return None;
        }
        let f = &mut f;
        let side = |f: &mut Parser| AutoLength::parse(f, cx).filter(|v| !matches!(v, AutoLength::Length(LengthPercentage::Percent(_))));
        let top = side(f)?;
        // Con comas en todos los huecos o en ninguno (la forma antigua).
        let commas = f.comma();
        let right = side(f)?;
        let next = |f: &mut Parser| if commas && !f.comma() { None } else { side(f) };
        let sides = [top, right, next(f)?, next(f)?];
        f.finish()?;
        Some(Self::Rect(Box::new(sides)))
    }
    fn write(&self, out: &mut String) {
        let Self::Rect(sides) = self else { return out.push_str("auto") };
        out.push_str("rect(");
        for (i, s) in sides.iter().enumerate() {
            out.push_str(if i > 0 { ", " } else { "" });
            s.write(out);
        }
        out.push(')');
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum ClipPath {
    None,
    Url(UrlRef),
    Shape(Rc<BasicShape>, BgBox),
}

impl CssValue for ClipPath {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::None);
        }
        if let Some(u) = UrlRef::parse(p, cx) {
            return Some(Self::Url(u));
        }
        let geometry = |p: &mut Parser| p.attempt(|p| BgBox::parse(p, cx).filter(|b| !matches!(b, BgBox::Text | BgBox::NoClip)));
        let before = geometry(p);
        let (name, mut f) = p.any_function()?;
        let f = &mut f;
        let lp = |f: &mut Parser| parse_lp(f, cx, Range::All);
        let at = |f: &mut Parser| {
            if f.keyword("at") { Point::parse(f, cx) } else { Some(Point::CENTER) }
        };
        let closest = ShapeRadius::Extent(Extent::ClosestSide);
        let shape = match &*lower(name) {
            "inset" => {
                let mut v = vec![lp(f)?];
                while v.len() < 4
                    && let Some(l) = lp(f)
                {
                    v.push(l);
                }
                let right = v.get(1).unwrap_or(&v[0]).clone();
                let sides = [v[0].clone(), right.clone(), v.get(2).unwrap_or(&v[0]).clone(), v.get(3).cloned().unwrap_or(right)];
                let radii = if f.keyword("round") { Some(parse_radii(f, cx)?.into()) } else { None };
                BasicShape::Inset { sides, radii }
            }
            "circle" => {
                let radius = ShapeRadius::parse(f, cx).unwrap_or(closest);
                BasicShape::Circle { radius, at: at(f)? }
            }
            "ellipse" => {
                let (x, y) = match ShapeRadius::parse(f, cx) {
                    Some(x) => (x, ShapeRadius::parse(f, cx)?),
                    None => (closest.clone(), closest),
                };
                BasicShape::Ellipse { x, y, at: at(f)? }
            }
            "polygon" => {
                let evenodd = f.keyword("evenodd");
                if (evenodd || f.keyword("nonzero")) && !f.comma() {
                    return None;
                }
                let points = f.comma_list(|f| Some((lp(f)?, lp(f)?)))?;
                BasicShape::Polygon { evenodd, points }
            }
            _ => return None,
        };
        f.finish()?;
        let reference = before.or_else(|| geometry(p)).unwrap_or(BgBox::BorderBox);
        Some(Self::Shape(shape.into(), reference))
    }
    fn write(&self, out: &mut String) {
        let (shape, reference) = match self {
            Self::None => return out.push_str("none"),
            Self::Url(u) => return u.write(out),
            Self::Shape(s, b) => (s, b),
        };
        match &**shape {
            BasicShape::Inset { sides, radii } => {
                out.push_str("inset(");
                for (i, s) in sides.iter().enumerate() {
                    out.push_str(if i > 0 { " " } else { "" });
                    s.write(out);
                }
                if let Some(r) = radii {
                    out.push_str(" round ");
                    write_radii(r, out);
                }
            }
            BasicShape::Circle { radius, at } => {
                out.push_str("circle(");
                radius.write(out);
                out.push_str(" at ");
                at.write(out);
            }
            BasicShape::Ellipse { x, y, at } => {
                out.push_str("ellipse(");
                x.write(out);
                out.push(' ');
                y.write(out);
                out.push_str(" at ");
                at.write(out);
            }
            BasicShape::Polygon { evenodd, points } => {
                out.push_str(if *evenodd { "polygon(evenodd, " } else { "polygon(" });
                for (i, (x, y)) in points.iter().enumerate() {
                    out.push_str(if i > 0 { ", " } else { "" });
                    x.write(out);
                    out.push(' ');
                    y.write(out);
                }
            }
        }
        out.push(')');
        if *reference != BgBox::BorderBox {
            out.push(' ');
            reference.write(out);
        }
    }
}

/// Duracion en segundos.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Time(pub f32);

impl Time {
    pub(crate) fn parse_duration(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        parse_time(p, cx, Range::NonNegative).map(Self)
    }
}

impl CssValue for Time {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        parse_time(p, cx, Range::All).map(Self)
    }
    fn write(&self, out: &mut String) {
        write_unit(self.0, "s", out);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StepPosition {
    JumpStart,
    JumpEnd,
    JumpNone,
    JumpBoth,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Easing {
    Linear,
    CubicBezier(f32, f32, f32, f32),
    Steps(u32, StepPosition),
    /// `linear()` con paradas (entrada, salida), ordenadas por entrada.
    Points(Rc<[(f32, f32)]>),
}

impl Easing {
    pub const EASE: Self = Self::CubicBezier(0.25, 0.1, 0.25, 1.0);

    /// Progreso de salida para un progreso de entrada. Fuera de [0, 1] una curva de Bezier sigue
    /// por su tangente, como en Chrome.
    pub fn eval(&self, t: f32) -> f32 {
        match self {
            Self::Linear => t,
            Self::CubicBezier(x1, y1, x2, y2) => {
                if t <= 0.0 {
                    let slope = if *x1 > 0.0 {
                        y1 / x1
                    } else if *y1 == 0.0 && *x2 > 0.0 {
                        y2 / x2
                    } else if *y1 == 0.0 && *y2 == 0.0 {
                        1.0
                    } else {
                        0.0
                    };
                    return slope * t;
                }
                if t >= 1.0 {
                    let slope = if *x2 < 1.0 {
                        (y2 - 1.0) / (x2 - 1.0)
                    } else if *y2 == 1.0 && *x1 < 1.0 {
                        (y1 - 1.0) / (x1 - 1.0)
                    } else if *y2 == 1.0 && *y1 == 1.0 {
                        1.0
                    } else {
                        0.0
                    };
                    return 1.0 + slope * (t - 1.0);
                }
                let bez = |a: f32, b: f32, s: f32| {
                    let u = 1.0 - s;
                    3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
                };
                // x(s) es monotona: basta una biseccion.
                let (mut lo, mut hi) = (0.0f32, 1.0f32);
                for _ in 0..24 {
                    let mid = (lo + hi) / 2.0;
                    if bez(*x1, *x2, mid) < t { lo = mid } else { hi = mid }
                }
                bez(*y1, *y2, (lo + hi) / 2.0)
            }
            Self::Steps(n, pos) => {
                let n = (*n).max(1) as f32;
                let (offset, jumps) = match pos {
                    StepPosition::JumpStart => (1.0, n),
                    StepPosition::JumpEnd => (0.0, n),
                    StepPosition::JumpNone => (0.0, (n - 1.0).max(1.0)),
                    StepPosition::JumpBoth => (1.0, n + 1.0),
                };
                let step = if t >= 1.0 { n } else { (t.max(0.0) * n).floor() };
                ((step + offset) / jumps).clamp(0.0, 1.0)
            }
            Self::Points(points) => {
                let Some(i) = points.iter().position(|p| p.0 >= t) else {
                    return points.last().map_or(t, |p| p.1);
                };
                if i == 0 {
                    return points[0].1;
                }
                let (a, b) = (points[i - 1], points[i]);
                if b.0 == a.0 { b.1 } else { mix(a.1, b.1, (t - a.0) / (b.0 - a.0)) }
            }
        }
    }
}

impl CssValue for Easing {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let k = p.attempt(|p| {
            Some(match &*lower(p.ident()?) {
                "linear" => Self::Linear,
                "ease" => Self::EASE,
                "ease-in" => Self::CubicBezier(0.42, 0.0, 1.0, 1.0),
                "ease-out" => Self::CubicBezier(0.0, 0.0, 0.58, 1.0),
                "ease-in-out" => Self::CubicBezier(0.42, 0.0, 0.58, 1.0),
                "step-start" => Self::Steps(1, StepPosition::JumpStart),
                "step-end" => Self::Steps(1, StepPosition::JumpEnd),
                _ => return None,
            })
        });
        if k.is_some() {
            return k;
        }
        let (name, mut f) = p.any_function()?;
        let f = &mut f;
        let e = match &*lower(name) {
            "cubic-bezier" => {
                let v = f.comma_list(|f| parse_number(f, cx, Range::All))?;
                let [x1, y1, x2, y2] = v[..] else { return None };
                if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
                    return None;
                }
                Self::CubicBezier(x1, y1, x2, y2)
            }
            "steps" => {
                let n = parse_integer(f, cx)?;
                let pos = if f.comma() {
                    match &*lower(f.ident()?) {
                        "jump-start" | "start" => StepPosition::JumpStart,
                        "jump-end" | "end" => StepPosition::JumpEnd,
                        "jump-none" => StepPosition::JumpNone,
                        "jump-both" => StepPosition::JumpBoth,
                        _ => return None,
                    }
                } else {
                    StepPosition::JumpEnd
                };
                if n < 1 || (n < 2 && pos == StepPosition::JumpNone) {
                    return None;
                }
                Self::Steps(n as u32, pos)
            }
            "linear" => {
                let pct = |f: &mut Parser| {
                    f.attempt(|f| {
                        let n = parse_numeric(f, cx).filter(|n| n.unit == Unit::Percent)?;
                        n.value().map(|v| v / 100.0)
                    })
                };
                let mut raw: Vec<(Option<f32>, f32)> = Vec::new();
                loop {
                    let before = pct(f);
                    let out = parse_number(f, cx, Range::All)?;
                    let first = before.or_else(|| pct(f));
                    raw.push((first, out));
                    if first.is_some()
                        && let Some(second) = pct(f)
                    {
                        raw.push((Some(second), out));
                    }
                    if !f.comma() {
                        break;
                    }
                }
                if raw.len() < 2 {
                    return None;
                }
                // Entradas que faltan: extremos en 0 y 1, y el resto repartido entre vecinas.
                let n = raw.len();
                raw[0].0.get_or_insert(0.0);
                raw[n - 1].0.get_or_insert(1.0);
                let mut max = f32::MIN;
                let mut i = 0;
                while i < n {
                    if let Some(v) = raw[i].0 {
                        max = max.max(v);
                        raw[i].0 = Some(max);
                        i += 1;
                        continue;
                    }
                    let end = (i..n).find(|&j| raw[j].0.is_some()).unwrap_or(n - 1);
                    let (a, b) = (max, raw[end].0.unwrap_or(1.0).max(max));
                    let span = (end - i + 1) as f32;
                    for (k, item) in raw[i..end].iter_mut().enumerate() {
                        item.0 = Some(mix(a, b, (k + 1) as f32 / span));
                    }
                    i = end;
                }
                Self::Points(raw.into_iter().map(|(i, o)| (i.unwrap_or(0.0), o)).collect())
            }
            _ => return None,
        };
        f.finish()?;
        Some(e)
    }
    fn write(&self, out: &mut String) {
        let nums = |name: &str, v: &[f32], out: &mut String| {
            out.push_str(name);
            for (i, x) in v.iter().enumerate() {
                out.push_str(if i > 0 { ", " } else { "(" });
                write_number(*x, out);
            }
            out.push(')');
        };
        match self {
            Self::Linear => out.push_str("linear"),
            Self::CubicBezier(a, b, c, d) if *self == Self::EASE => {
                let _ = (a, b, c, d);
                out.push_str("ease");
            }
            Self::CubicBezier(a, b, c, d) => nums("cubic-bezier", &[*a, *b, *c, *d], out),
            Self::Steps(n, pos) => {
                out.push_str(&format!("steps({n}"));
                out.push_str(match pos {
                    StepPosition::JumpStart => ", start)",
                    StepPosition::JumpEnd => ")",
                    StepPosition::JumpNone => ", jump-none)",
                    StepPosition::JumpBoth => ", jump-both)",
                });
            }
            Self::Points(points) => {
                out.push_str("linear(");
                for (i, (input, output)) in points.iter().enumerate() {
                    out.push_str(if i > 0 { ", " } else { "" });
                    write_number(*output, out);
                    out.push(' ');
                    write_unit(input * 100.0, "%", out);
                }
                out.push(')');
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum IterationCount {
    Infinite,
    Number(f32),
}

impl CssValue for IterationCount {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("infinite") {
            return Some(Self::Infinite);
        }
        parse_number(p, cx, Range::NonNegative).map(Self::Number)
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Infinite => out.push_str("infinite"),
            Self::Number(n) => write_number(*n, out),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TransitionProperty {
    All,
    None,
    /// Nombre en minusculas de una propiedad, o tal cual si es personalizada.
    Named(Ident),
}

impl CssValue for TransitionProperty {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("all") {
            return Some(Self::All);
        }
        if p.keyword("none") {
            return Some(Self::None);
        }
        let i = Ident::custom(p, &[])?;
        Some(Self::Named(if i.0.starts_with("--") { i } else { Ident(lower(&i.0).into()) }))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::All => out.push_str("all"),
            Self::None => out.push_str("none"),
            Self::Named(i) => i.write(out),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AnimationName {
    None,
    Name(Ident),
}

impl CssValue for AnimationName {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::None);
        }
        if let Some(s) = p.string() {
            return Some(Self::Name(Ident(s.into())));
        }
        Ident::custom(p, &["none"]).map(Self::Name)
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("none"),
            Self::Name(i) => i.write(out),
        }
    }
}
