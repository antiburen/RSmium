//! Aritmetica de `transform`: las matrices y sus productos, los giros, la matriz de cada
//! funcion y de una lista, y la combinacion de dos listas.
//!
//! Dos matrices se interpolan y acumulan descomponiendolas en
//! traslacion, escala, giro, sesgo y perspectiva como en la especificacion: con dos pasos si
//! las dos son planas y con cuaterniones si no. `None` si alguna no se puede invertir: entonces
//! el cambio es de golpe.

use crate::values::{IDENTITY, Matrix, Transform, TransformOp, mix as angle_mix, multiply};

type V3 = [f64; 3];
/// `x`, `y`, `z`, `w`.
type Quaternion = [f64; 4];

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn mix(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn mix_each<const N: usize>(a: [f64; N], b: [f64; N], t: f64) -> [f64; N] {
    std::array::from_fn(|i| mix(a[i], b[i], t))
}

/// Arco de `p` a `q`; `t` puede salirse de 0 a 1.
fn slerp(p: Quaternion, q: Quaternion, t: f64) -> Quaternion {
    let cos = dot(&p, &q).clamp(-1.0, 1.0);
    if cos.abs() >= 1.0 - 1e-5 {
        return p;
    }
    let angle = cos.acos();
    let to = (t * angle).sin() / (1.0 - cos * cos).sqrt();
    let from = (t * angle).cos() - cos * to;
    std::array::from_fn(|i| from * p[i] + to * q[i])
}

/// El giro `q` seguido del giro `p`.
fn product(p: Quaternion, q: Quaternion) -> Quaternion {
    let ([a, b, c, d], [e, f, g, h]) = (p, q);
    [d * e + a * h + b * g - c * f, d * f - a * g + b * h + c * e, d * g + a * f - b * e + c * h, d * h - a * e - b * f - c * g]
}

fn is_flat(m: &Matrix) -> bool {
    [2, 3, 6, 7, 8, 9, 11, 14].iter().all(|&i| m[i] == 0.0) && m[10] == 1.0 && m[15] == 1.0
}

pub(crate) fn interpolate(a: &Matrix, b: &Matrix, t: f32) -> Option<Matrix> {
    let t = f64::from(t);
    if is_flat(a) && is_flat(b) {
        let (mut a, mut b) = (Flat::of(a)?, Flat::of(b)?);
        // Se gira por el camino corto.
        if (a.angle - b.angle).abs() > 180.0 {
            if a.angle > b.angle { a.angle -= 360.0 } else { b.angle -= 360.0 }
        }
        return Some(
            Flat {
                translate: mix_each(a.translate, b.translate, t),
                scale: mix_each(a.scale, b.scale, t),
                angle: mix(a.angle, b.angle, t),
                rest: mix_each(a.rest, b.rest, t),
            }
            .matrix(),
        );
    }
    let (a, b) = (Solid::of(a)?, Solid::of(b)?);
    Some(
        Solid {
            translate: mix_each(a.translate, b.translate, t),
            scale: mix_each(a.scale, b.scale, t),
            skew: mix_each(a.skew, b.skew, t),
            perspective: mix_each(a.perspective, b.perspective, t),
            rotation: slerp(a.rotation, b.rotation, t),
        }
        .matrix(),
    )
}

/// `over` acumulada sobre `below`: lo que cada una se aparta de la que no transforma, sumado.
pub(crate) fn accumulate(below: &Matrix, over: &Matrix) -> Option<Matrix> {
    if is_flat(below) && is_flat(over) {
        let (a, b) = (Flat::of(below)?, Flat::of(over)?);
        return Some(
            Flat {
                translate: std::array::from_fn(|i| a.translate[i] + b.translate[i]),
                scale: std::array::from_fn(|i| a.scale[i] + b.scale[i] - 1.0),
                angle: a.angle + b.angle,
                rest: std::array::from_fn(|i| a.rest[i] + b.rest[i] - if i == 0 || i == 3 { 1.0 } else { 0.0 }),
            }
            .matrix(),
        );
    }
    let (a, b) = (Solid::of(below)?, Solid::of(over)?);
    Some(
        Solid {
            translate: std::array::from_fn(|i| a.translate[i] + b.translate[i]),
            scale: std::array::from_fn(|i| a.scale[i] + b.scale[i] - 1.0),
            skew: std::array::from_fn(|i| a.skew[i] + b.skew[i]),
            perspective: std::array::from_fn(|i| a.perspective[i] + b.perspective[i] - if i == 3 { 1.0 } else { 0.0 }),
            rotation: product(a.rotation, b.rotation),
        }
        .matrix(),
    )
}

/// Descomposicion plana: traslacion, escala, angulo en grados y resto.
struct Flat {
    translate: [f64; 2],
    scale: [f64; 2],
    angle: f64,
    rest: [f64; 4],
}

impl Flat {
    fn of(m: &Matrix) -> Option<Flat> {
        let [mut a, mut b, mut c, mut d, e, f] = [m[0], m[1], m[4], m[5], m[12], m[13]].map(f64::from);
        let determinant = a * d - b * c;
        if determinant == 0.0 || !determinant.is_finite() {
            return None;
        }
        let mut scale = [a.hypot(b), c.hypot(d)];
        if determinant < 0.0 {
            if a < d {
                scale[0] = -scale[0];
            } else {
                scale[1] = -scale[1];
            }
        }
        (a, b, c, d) = (a / scale[0], b / scale[0], c / scale[1], d / scale[1]);
        let angle = b.atan2(a);
        if angle != 0.0 {
            let (sn, cs) = (-b, a);
            (a, b, c, d) = (a * cs - b * sn, a * sn + b * cs, c * cs - d * sn, c * sn + d * cs);
        }
        Some(Flat { translate: [e, f], scale, angle: angle.to_degrees(), rest: [a, b, c, d] })
    }

    fn matrix(&self) -> Matrix {
        let (s, c) = self.angle.to_radians().sin_cos();
        let m = self.rest;
        let [sx, sy] = self.scale;
        // giro * resto * escala
        let rest = [c * m[0] - s * m[1], s * m[0] + c * m[1], c * m[2] - s * m[3], s * m[2] + c * m[3]];
        let mut out = IDENTITY;
        (out[0], out[1], out[4], out[5]) = ((rest[0] * sx) as f32, (rest[1] * sx) as f32, (rest[2] * sy) as f32, (rest[3] * sy) as f32);
        (out[12], out[13]) = (self.translate[0] as f32, self.translate[1] as f32);
        out
    }
}

/// Descomposicion en el espacio: `perspectiva * traslacion * giro * sesgo * escala`.
struct Solid {
    translate: V3,
    scale: V3,
    /// `xy`, `xz` e `yz`.
    skew: V3,
    perspective: [f64; 4],
    rotation: Quaternion,
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn minus(a: V3, b: V3, times: f64) -> V3 {
    std::array::from_fn(|i| a[i] - b[i] * times)
}

/// El largo de `v`, que queda unitario; `None` si es nulo.
fn normalize(v: &mut V3) -> Option<f64> {
    let len = dot(v, v).sqrt();
    if !(len > 1e-10 && len.is_finite()) {
        return None;
    }
    *v = v.map(|c| c / len);
    Some(len)
}

impl Solid {
    fn of(m: &Matrix) -> Option<Solid> {
        let w = f64::from(m[15]);
        if w == 0.0 {
            return None;
        }
        let at = |column: usize, row: usize| f64::from(m[column * 4 + row]) / w;
        let column = |i: usize| -> V3 { std::array::from_fn(|row| at(i, row)) };
        let (mut x, mut y, mut z, translate) = (column(0), column(1), column(2), column(3));
        // La fila de la perspectiva es la suya por la parte lineal: se deshace con su inversa,
        // cuyas filas son los productos vectoriales de las columnas.
        let determinant = dot(&x, &cross(y, z));
        if !(determinant.abs() > 1e-10 && determinant.is_finite()) {
            return None;
        }
        let row = [at(0, 3), at(1, 3), at(2, 3)];
        let (i, j, k) = (cross(y, z), cross(z, x), cross(x, y));
        let p: V3 = std::array::from_fn(|n| (row[0] * i[n] + row[1] * j[n] + row[2] * k[n]) / determinant);
        let perspective = [p[0], p[1], p[2], at(3, 3) - dot(&p, &translate)];

        // Ortogonalizacion: lo que sobra de cada columna son los sesgos.
        let sx = normalize(&mut x)?;
        let xy = dot(&x, &y);
        y = minus(y, x, xy);
        let sy = normalize(&mut y)?;
        let xz = dot(&x, &z);
        z = minus(z, x, xz);
        let yz = dot(&y, &z);
        z = minus(z, y, yz);
        let sz = normalize(&mut z)?;
        let mut scale = [sx, sy, sz];
        // Un espejo se lleva en la escala.
        if dot(&x, &cross(y, z)) < 0.0 {
            scale = scale.map(|s| -s);
            (x, y, z) = (x.map(|c| -c), y.map(|c| -c), z.map(|c| -c));
        }
        let skew = [xy / sy, xz / sz, yz / sz];
        Some(Solid { translate, scale, skew, perspective, rotation: quaternion_of([x, y, z]) })
    }

    fn matrix(&self) -> Matrix {
        let row = |m: &mut Matrix, column: usize, row: usize, v: f64| m[column * 4 + row] = v as f32;
        let mut p = IDENTITY;
        for (column, v) in self.perspective.iter().enumerate() {
            row(&mut p, column, 3, *v);
        }
        let mut t = IDENTITY;
        for (n, v) in self.translate.iter().enumerate() {
            row(&mut t, 3, n, *v);
        }
        let [x, y, z, w] = self.rotation;
        let mut r = IDENTITY;
        let columns = [
            [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w)],
            [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w)],
            [2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y)],
        ];
        for (column, values) in columns.iter().enumerate() {
            for (n, v) in values.iter().enumerate() {
                row(&mut r, column, n, *v);
            }
        }
        let mut k = IDENTITY;
        let [xy, xz, yz] = self.skew;
        row(&mut k, 1, 0, xy);
        row(&mut k, 2, 0, xz);
        row(&mut k, 2, 1, yz);
        let mut s = IDENTITY;
        for (n, v) in self.scale.iter().enumerate() {
            row(&mut s, n, n, *v);
        }
        [t, r, k, s].iter().fold(p, |m, next| multiply(&m, next))
    }
}

/// El cuaternion de un giro dado por las columnas de su matriz.
fn quaternion_of([x, y, z]: [V3; 3]) -> Quaternion {
    let (m00, m11, m22) = (x[0], y[1], z[2]);
    let trace = m00 + m11 + m22;
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(y[2] - z[1]) / s, (z[0] - x[2]) / s, (x[1] - y[0]) / s, s / 4.0]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [s / 4.0, (y[0] + x[1]) / s, (z[0] + x[2]) / s, (y[2] - z[1]) / s]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [(y[0] + x[1]) / s, s / 4.0, (z[1] + y[2]) / s, (z[0] - x[2]) / s]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [(z[0] + x[2]) / s, (z[1] + y[2]) / s, s / 4.0, (x[1] - y[0]) / s]
    };
    if q[3] < 0.0 { q.map(|c| -c) } else { q }
}

type Axis = [f64; 3];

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
pub(crate) fn mix_rotation(a: [f32; 3], x: f32, b: [f32; 3], y: f32, t: f32) -> TransformOp {
    let (u, v) = match (turning_axis(a, x), turning_axis(b, y)) {
        (None, None) => return turn([0.0, 0.0, 1.0], 0.0),
        (None, Some(v)) => return turn(v, angle_mix(0.0, y, t)),
        (Some(u), None) => return turn(u, angle_mix(x, 0.0, t)),
        (Some(u), Some(v)) => (u, v),
    };
    if dot(&u, &v) > 1.0 - 1e-6 {
        return turn(u, angle_mix(x, y, t));
    }
    from_quaternion(slerp(quaternion(u, x), quaternion(v, y), f64::from(t)))
}

/// El giro de `y` grados sobre `b` seguido del de `x` sobre `a`, como `rotate(a) rotate(b)`.
pub(crate) fn compose_rotations(a: [f32; 3], x: f32, b: [f32; 3], y: f32) -> TransformOp {
    let (u, v) = match (turning_axis(a, x), turning_axis(b, y)) {
        (None, None) => return turn([0.0, 0.0, 1.0], 0.0),
        (None, Some(v)) => return turn(v, y),
        (Some(u), None) => return turn(u, x),
        (Some(u), Some(v)) => (u, v),
    };
    if dot(&u, &v) > 1.0 - 1e-6 {
        return turn(u, x + y);
    }
    from_quaternion(product(quaternion(u, x), quaternion(v, y)))
}

impl TransformOp {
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
}

impl Transform {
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
}

impl Transform {
    /// Las dos listas funcion a funcion; a la mas corta (o `none`) se le completan las que faltan
    /// con la que no transforma. Desde la primera pareja que no se puede, lo que queda de cada
    /// lista se junta en una matriz y se combinan las dos.
    pub(crate) fn pairwise(
        &self,
        o: &Self,
        functions: impl Fn(&TransformOp, &TransformOp) -> Option<TransformOp>,
        matrices: impl Fn(&Matrix, &Matrix) -> Option<Matrix>,
    ) -> Option<Self> {
        let at = |a: &Self, b: &Self, i: usize| a.0.get(i).cloned().unwrap_or_else(|| b.0[i].identity());
        let mut ops = Vec::new();
        for i in 0..self.0.len().max(o.0.len()) {
            let (a, b) = (at(self, o, i), at(o, self, i));
            if let Some(op) = functions(&a, &b) {
                ops.push(op);
            } else if let (TransformOp::Matrix(a), TransformOp::Matrix(b)) = (&a, &b) {
                ops.push(TransformOp::Matrix(matrices(a, b)?.into()));
            } else {
                ops.push(TransformOp::Matrix(matrices(&self.rest(i)?, &o.rest(i)?)?.into()));
                break;
            }
        }
        Some(Self(ops.into()))
    }

    /// La matriz de las funciones desde la `from`; `None` si depende de la caja.
    fn rest(&self, from: usize) -> Option<Matrix> {
        let ops = self.0.get(from..).unwrap_or(&[]);
        let fixed = |op: &TransformOp| match op {
            TransformOp::Translate(x, y, _) => !x.has_percent() && !y.has_percent(),
            _ => true,
        };
        ops.iter().all(fixed).then(|| ops.iter().fold(IDENTITY, |m, op| multiply(&m, &op.to_matrix(0.0, 0.0))))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::Easing;

    /// Un giro de 0 grados toma el eje del otro, este en el origen, en el destino o en los dos.
    #[test]
    fn a_rotation_of_nothing_takes_the_axis_of_the_other() {
        let (y, z) = ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        let about_y = |degrees| TransformOp::Rotate(0.0, 1.0, 0.0, degrees);
        assert_eq!(mix_rotation(y, 900.0, z, 0.0, 0.25), about_y(675.0));
        assert_eq!(mix_rotation(z, 0.0, y, 900.0, 0.25), about_y(225.0));
        assert_eq!(mix_rotation(y, 0.0, z, 0.0, 0.5), TransformOp::Rotate(0.0, 0.0, 1.0, 0.0));
        // Fuera de [0, 1], con la curva que usan las pruebas de la web para llegar a -1: exacto,
        // o cinco vueltas enteras no se escriben como la matriz plana que son.
        let t = Easing::CubicBezier(0.0, -1.5, 1.0, -1.5).eval(0.5);
        assert_eq!(t, -1.0);
        let turned = mix_rotation(y, 900.0, z, 0.0, t);
        assert_eq!(turned, about_y(1800.0));
        assert_eq!(Transform(vec![turned].into()).resolved(100.0, 100.0), "matrix(1, 0, 0, 1, 0, 0)");
    }
}
