//! Grafos de filtro de SVG (`<filter>`): primitivas sobre superficies BGRA premultiplicadas
//! del tamano de lo que se filtra.

use crate::blend::{self, composite_row_steady};
use crate::geom::{Color, IRect, Point, Rect, Transform};
use crate::list::BlendMode;
use std::sync::LazyLock;

/// Primitivas que se evaluan; un filtro con mas no se aplica.
pub const MAX_STEPS: usize = 32;
/// Lo mas lejos que las primitivas pueden ir a buscar pixeles, sumadas.
pub const MAX_REACH: i32 = 512;
/// Pixeles de la superficie que se filtra.
pub const MAX_SURFACE: usize = 1 << 22;
/// Pixeles de todas las superficies que viven a la vez (64 MB).
pub const MAX_LIVE: usize = 1 << 24;

#[derive(Debug, Clone, PartialEq)]
pub struct Graph {
    /// Region del filtro, en las coordenadas en que se apila. Nada sale de ella.
    pub region: Rect,
    /// En orden: cada paso solo usa los anteriores. El ultimo es el resultado.
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub primitive: Primitive,
    /// Fuera de este rectangulo el resultado queda transparente.
    pub area: Rect,
    /// `color-interpolation-filters: linearRGB`.
    pub linear: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Source,
    SourceAlpha,
    /// El resultado de un paso anterior.
    Step(u16),
}

/// Operadores de Porter y Duff de `feComposite`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Porter {
    Over,
    In,
    Out,
    Atop,
    Xor,
    Lighter,
}

impl Porter {
    pub const ALL: [Porter; 6] = [Porter::Over, Porter::In, Porter::Out, Porter::Atop, Porter::Xor, Porter::Lighter];
}

#[derive(Debug, Clone, PartialEq)]
pub enum Primitive {
    Flood(Color),
    /// Desviaciones tipicas.
    Blur {
        input: Input,
        x: f32,
        y: f32,
    },
    Offset {
        input: Input,
        dx: f32,
        dy: f32,
    },
    DropShadow {
        input: Input,
        offset: Point,
        x: f32,
        y: f32,
        color: Color,
    },
    /// Matriz 4x5 sobre RGBA sin premultiplicar, con la columna constante en 0..1.
    Matrix {
        input: Input,
        m: Box<[f32; 20]>,
    },
    /// Una tabla por canal (R, G, B, A), sobre valores sin premultiplicar.
    Transfer {
        input: Input,
        tables: Box<[[u8; 256]; 4]>,
    },
    Morphology {
        input: Input,
        dilate: bool,
        x: f32,
        y: f32,
    },
    Blend {
        top: Input,
        bottom: Input,
        mode: BlendMode,
    },
    Composite {
        top: Input,
        bottom: Input,
        operator: Porter,
    },
    Arithmetic {
        top: Input,
        bottom: Input,
        k: [f32; 4],
    },
    Merge(Vec<Input>),
}

impl Primitive {
    /// Las entradas que lee, en orden.
    pub fn inputs(&self) -> Vec<Input> {
        match self {
            Self::Flood(_) => Vec::new(),
            Self::Blur { input, .. }
            | Self::Offset { input, .. }
            | Self::DropShadow { input, .. }
            | Self::Matrix { input, .. }
            | Self::Transfer { input, .. }
            | Self::Morphology { input, .. } => vec![*input],
            Self::Blend { top, bottom, .. } | Self::Composite { top, bottom, .. } | Self::Arithmetic { top, bottom, .. } => vec![*top, *bottom],
            Self::Merge(v) => v.clone(),
        }
    }
}

/// Un resultado intermedio y si sus colores son lineales.
type Surface = (Vec<u8>, bool);

impl Graph {
    /// El mismo grafo llevado a otras coordenadas.
    pub fn mapped(&self, t: &Transform) -> Graph {
        self.device(t, crate::render::MAX_SIGMA)
    }

    /// El mismo grafo en las coordenadas de la superficie, con `t` la transformacion en curso.
    pub(crate) fn device(&self, t: &Transform, max_sigma: f32) -> Graph {
        let (sx, sy) = (t.a.hypot(t.b), t.c.hypot(t.d));
        let turn = |x: f32, y: f32| Point::new(finite(x * t.a + y * t.c), finite(x * t.b + y * t.d));
        let area = |r: Rect| {
            let r = t.map_rect(&r);
            let (x, y) = (r.x.floor(), r.y.floor());
            Rect::new(x, y, (r.right().ceil() - x).max(0.0), (r.bottom().ceil() - y).max(0.0))
        };
        let sigma = |v: f32, s: f32| finite(v * s).clamp(0.0, max_sigma);
        let steps = self.steps.iter().take(MAX_STEPS).map(|step| {
            let mut primitive = step.primitive.clone();
            match &mut primitive {
                Primitive::Blur { x, y, .. } => (*x, *y) = (sigma(*x, sx), sigma(*y, sy)),
                Primitive::Offset { dx, dy, .. } => {
                    let o = turn(*dx, *dy);
                    (*dx, *dy) = (o.x, o.y);
                }
                Primitive::DropShadow { offset, x, y, .. } => {
                    *offset = turn(offset.x, offset.y);
                    (*x, *y) = (sigma(*x, sx), sigma(*y, sy));
                }
                Primitive::Morphology { x, y, .. } => (*x, *y) = (finite(*x * sx), finite(*y * sy)),
                _ => {}
            }
            Step { primitive, area: area(step.area), linear: step.linear }
        });
        Graph { region: area(self.region), steps: steps.collect() }
    }

    /// Cuanto mas alla de lo que se pinta hacen falta pixeles de la fuente.
    pub fn reach(&self) -> i32 {
        let far = |v: f32| v.abs().min(MAX_REACH as f32);
        let mut sum = 0.0f32;
        for step in &self.steps {
            sum += match &step.primitive {
                Primitive::Blur { x, y, .. } => 3.0 * x.max(*y),
                Primitive::Offset { dx, dy, .. } => far(*dx).max(far(*dy)),
                Primitive::DropShadow { offset, x, y, .. } => 3.0 * x.max(*y) + far(offset.x).max(far(offset.y)),
                Primitive::Morphology { x, y, .. } => far(*x).max(far(*y)),
                _ => 0.0,
            };
        }
        (sum.ceil() as i32).clamp(0, MAX_REACH)
    }

    /// El ultimo paso que usa cada valor: la fuente (0), su alfa (1) y cada paso.
    fn last_uses(&self) -> Vec<usize> {
        let mut last = vec![0usize; self.steps.len() + 2];
        for (i, step) in self.steps.iter().enumerate() {
            last[i + 2] = i;
            for input in step.primitive.inputs() {
                if let Some(slot) = last.get_mut(slot(input)) {
                    *slot = i;
                }
            }
        }
        // El resultado vive hasta el final.
        if let Some(v) = last.last_mut() {
            *v = self.steps.len();
        }
        last
    }

    /// Superficies que llegan a estar vivas a la vez, contando las de trabajo.
    fn live(&self) -> usize {
        let last = self.last_uses();
        let mut most = 0;
        for i in 0..self.steps.len() {
            let alive = 1 + (0..i).filter(|j| last[j + 2] >= i).count();
            most = most.max(alive);
        }
        // El alfa de la fuente, la salida del paso, la copia de una entrada y la de trabajo.
        most + 4
    }

    /// Si una superficie de `area` cabe en los topes.
    pub(crate) fn fits(&self, area: IRect) -> bool {
        let px = area.w.max(0) as usize * area.h.max(0) as usize;
        px <= MAX_SURFACE && px.saturating_mul(self.live()) <= MAX_LIVE
    }

    /// Aplica el grafo (ya en coordenadas de la superficie) a `source`, que cubre `at`.
    pub(crate) fn run(&self, source: Vec<u8>, at: IRect) -> Vec<u8> {
        let (w, h) = (at.w.max(0) as usize, at.h.max(0) as usize);
        let len = w * h * 4;
        let last = self.last_uses();
        let mut values: Vec<Option<Surface>> = (0..self.steps.len() + 2).map(|_| None).collect();
        let mut source = source;
        source.resize(len, 0);
        if self.steps.iter().any(|s| s.primitive.inputs().contains(&Input::SourceAlpha)) {
            let mut a = source.clone();
            a.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[..3].fill(0));
            values[1] = Some((a, false));
        }
        values[0] = Some((source, false));
        for (i, step) in self.steps.iter().enumerate() {
            // Lo que ya no usa nadie se suelta antes de reservar mas.
            values.iter_mut().zip(&last).filter(|(_, until)| **until < i).for_each(|(v, _)| *v = None);
            let linear = step.linear;
            // La entrada `input` con los colores en el espacio `linear`.
            let get = |values: &[Option<Surface>], input: Input, linear: bool| -> Vec<u8> {
                let Some(Some((data, is))) = values.get(slot(input)) else { return vec![0; len] };
                let mut data = data.clone();
                // El alfa de la fuente no tiene color que convertir.
                if *is != linear && input != Input::SourceAlpha {
                    convert(&mut data, linear);
                }
                data
            };
            // Lo que solo mueve pixeles no los cambia de espacio.
            let space = |input: Input| values.get(slot(input)).and_then(|v| v.as_ref()).is_some_and(|v| v.1);
            let (mut data, out_linear) = match &step.primitive {
                Primitive::Offset { input, dx, dy } => {
                    let is = space(*input);
                    (shift(&get(&values, *input, is), w, h, *dx, *dy), is)
                }
                Primitive::Morphology { input, dilate, x, y } => {
                    let is = space(*input);
                    (morphology(&get(&values, *input, is), w, h, *dilate, (*x, *y)), is)
                }
                Primitive::Flood(color) => (flood(*color, linear, len), linear),
                Primitive::Blur { input, x, y } => {
                    let mut data = get(&values, *input, linear);
                    if *input == Input::SourceAlpha && x == y {
                        // Sin color, basta con desenfocar el alfa.
                        let alpha = blurred_alpha(&data, w, h, *x);
                        data.as_chunks_mut::<4>().0.iter_mut().zip(alpha).for_each(|(p, a)| p[3] = a);
                    } else {
                        blur(&mut data, w, h, *x, *y);
                    }
                    (data, linear)
                }
                Primitive::DropShadow { input, offset, x, y, color } => {
                    let top = get(&values, *input, linear);
                    let mut moved = shift(&top, w, h, offset.x, offset.y);
                    let mut shadow = flood(*color, linear, len);
                    if x == y {
                        // De la sombra solo cuenta el alfa.
                        let alpha = blurred_alpha(&moved, w, h, *x);
                        moved.as_chunks_mut::<4>().0.iter_mut().zip(alpha).for_each(|(p, a)| p[3] = a);
                    } else {
                        blur(&mut moved, w, h, *x, *y);
                    }
                    porter(&mut shadow, &moved, Porter::In);
                    for (d, s) in shadow.chunks_exact_mut(w.max(1) * 4).zip(top.chunks_exact(w.max(1) * 4)) {
                        composite_row_steady(d, s, None, 255, BlendMode::Normal);
                    }
                    (shadow, linear)
                }
                Primitive::Matrix { input, m } => {
                    let mut data = get(&values, *input, linear);
                    matrix(&mut data, m);
                    (data, linear)
                }
                Primitive::Transfer { input, tables } => {
                    let mut data = get(&values, *input, linear);
                    transfer(&mut data, tables);
                    (data, linear)
                }
                Primitive::Blend { top, bottom, mode } => {
                    let mut data = get(&values, *bottom, linear);
                    let top = get(&values, *top, linear);
                    for (d, s) in data.chunks_exact_mut(w.max(1) * 4).zip(top.chunks_exact(w.max(1) * 4)) {
                        composite_row_steady(d, s, None, 255, *mode);
                    }
                    (data, linear)
                }
                Primitive::Composite { top, bottom, operator } => {
                    let mut data = get(&values, *top, linear);
                    porter(&mut data, &get(&values, *bottom, linear), *operator);
                    (data, linear)
                }
                Primitive::Arithmetic { top, bottom, k } => {
                    let mut data = get(&values, *top, linear);
                    arithmetic(&mut data, &get(&values, *bottom, linear), k);
                    (data, linear)
                }
                Primitive::Merge(inputs) => {
                    let mut data = vec![0; len];
                    for input in inputs.iter().take(MAX_STEPS) {
                        let top = get(&values, *input, linear);
                        for (d, s) in data.chunks_exact_mut(w.max(1) * 4).zip(top.chunks_exact(w.max(1) * 4)) {
                            composite_row_steady(d, s, None, 255, BlendMode::Normal);
                        }
                    }
                    (data, linear)
                }
            };
            clear_outside(&mut data, at, step.area);
            values[i + 2] = Some((data, out_linear));
        }
        // Sin primitivas no se ve nada.
        let (mut out, linear) = match self.steps.len() {
            0 => (vec![0; len], false),
            n => values[n + 1].take().unwrap_or_else(|| (vec![0; len], false)),
        };
        if linear {
            convert(&mut out, false);
        }
        clear_outside(&mut out, at, self.region);
        out
    }
}

fn slot(input: Input) -> usize {
    match input {
        Input::Source => 0,
        Input::SourceAlpha => 1,
        Input::Step(n) => usize::from(n) + 2,
    }
}

fn finite(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// sRGB a lineal (0) y al reves (1).
static CURVES: LazyLock<[[u8; 256]; 2]> = LazyLock::new(|| {
    let table = |f: fn(f32) -> f32| std::array::from_fn(|i| (f(i as f32 / 255.0) * 255.0 + 0.5) as u8);
    [
        table(|c| if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }),
        table(|c| if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }),
    ]
});

// Lo que sigue no puede tardar mas o menos segun lo que haya en los pixeles: se le puede dar de
// comer una imagen de otro origen o un enlace visitado, y la pagina mide cuanto tarda. Ni ramas
// ni atajos por pixel, ni divisiones que dependan de el, ni numeros en coma flotante (con los
// coeficientes que ponga la pagina saldrian subnormales, muchisimo mas lentos).

/// `ceil(2^24 / a)`, y 0 para 0: dividir por `a` multiplicando, exacto con `c <= a`.
const RECIPROCAL: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut a = 1;
    while a < 256 {
        t[a] = (1u32 << 24).div_ceil(a as u32);
        a += 1;
    }
    t
};

/// El color `c`, premultiplicado por `a`, sin premultiplicar: `(c * 255 + a / 2) / a`, y 0 con
/// `a` 0.
#[inline(always)]
fn straight(c: u8, a: u8) -> usize {
    let n = u32::from(c) * 255 + u32::from(a) / 2;
    (n.wrapping_mul(RECIPROCAL[usize::from(a)]) >> 24).min(255) as usize
}

fn convert(buf: &mut [u8], linear: bool) {
    let table = &CURVES[usize::from(!linear)];
    for p in buf.as_chunks_mut::<4>().0 {
        let a = p[3];
        for c in &mut p[..3] {
            *c = ((u32::from(table[straight(*c, a)]) * u32::from(a) + 127) / 255) as u8;
        }
    }
}

fn flood(color: Color, linear: bool, len: usize) -> Vec<u8> {
    let color = if linear {
        let t = &CURVES[0];
        Color::rgba(t[usize::from(color.r)], t[usize::from(color.g)], t[usize::from(color.b)], color.a)
    } else {
        color
    };
    color.premul().to_le_bytes().repeat(len / 4)
}

fn blur(buf: &mut [u8], w: usize, h: usize, x: f32, y: f32) {
    if x == y {
        blend::blur(buf, w, h, 4, x);
    } else {
        blend::blur_xy(buf, w, h, x, y);
    }
}

fn blurred_alpha(src: &[u8], w: usize, h: usize, sigma: f32) -> Vec<u8> {
    let mut alpha: Vec<u8> = src.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
    blend::blur(&mut alpha, w, h, 1, sigma);
    alpha
}

fn shift(src: &[u8], w: usize, h: usize, dx: f32, dy: f32) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    let (dx, dy) = (dx.round() as i64, dy.round() as i64);
    let (from, to) = ((-dx).max(0), (w as i64 - dx).min(w as i64));
    if from >= to {
        return out;
    }
    for y in 0..h as i64 {
        let sy = y - dy;
        if sy < 0 || sy >= h as i64 {
            continue;
        }
        let s = (sy as usize * w + from as usize) * 4;
        let d = (y as usize * w + (from + dx) as usize) * 4;
        let n = (to - from) as usize * 4;
        out[d..d + n].copy_from_slice(&src[s..s + n]);
    }
    out
}

/// Pixeles que se comparan de golpe, uno de cada una de otras tantas lineas.
const BUNDLE: usize = 16;
type Lanes = [u8; BUNDLE * 4];

/// Maximo (o minimo) en una ventana de `2r + 1` a lo largo de cada linea, con lo de fuera
/// transparente; el coste no depende de `r` (van Herk) ni de los valores: las lineas van de
/// [`BUNDLE`] en [`BUNDLE`], y sus pixeles se comparan a la vez, sin ramas.
fn extreme<const DILATE: bool>(buf: &mut [u8], (lines, len): (usize, usize), (line_step, step): (usize, usize), r: usize) {
    if r == 0 || len == 0 {
        return;
    }
    let pick = |a: &Lanes, b: &Lanes| -> Lanes { std::array::from_fn(|j| if DILATE { a[j].max(b[j]) } else { a[j].min(b[j]) }) };
    let k = 2 * r + 1;
    let total = len + 2 * r;
    let empty = [0; BUNDLE * 4];
    let (mut line, mut forward, mut back) = (vec![empty; total], vec![empty; total], vec![empty; total]);
    for first in (0..lines).step_by(BUNDLE) {
        let wide = (lines - first).min(BUNDLE);
        for i in 0..len {
            for (l, px) in line[r + i].as_chunks_mut::<4>().0.iter_mut().take(wide).enumerate() {
                let at = (first + l) * line_step + i * step;
                px.copy_from_slice(&buf[at..at + 4]);
            }
        }
        for i in 0..total {
            forward[i] = if i % k == 0 { line[i] } else { pick(&forward[i - 1], &line[i]) };
        }
        for i in (0..total).rev() {
            back[i] = if i % k == k - 1 || i + 1 == total { line[i] } else { pick(&back[i + 1], &line[i]) };
        }
        for i in 0..len {
            let out = pick(&back[i], &forward[i + 2 * r]);
            for (l, px) in out.as_chunks::<4>().0.iter().take(wide).enumerate() {
                let at = (first + l) * line_step + i * step;
                buf[at..at + 4].copy_from_slice(px);
            }
        }
    }
}

fn morphology(src: &[u8], w: usize, h: usize, dilate: bool, (x, y): (f32, f32)) -> Vec<u8> {
    // Un radio negativo, o los dos nulos, apagan el resultado.
    if x < 0.0 || y < 0.0 || (x == 0.0 && y == 0.0) {
        return vec![0; w * h * 4];
    }
    let radius = |v: f32| v.round().min(MAX_REACH as f32) as usize;
    let mut out = src.to_vec();
    let pass = if dilate { extreme::<true> } else { extreme::<false> };
    pass(&mut out, (h, w), (w * 4, 4), radius(x));
    pass(&mut out, (w, h), (4, w * 4), radius(y));
    out
}

/// Cuanto puede valer un coeficiente: con mas no cambia el resultado y las cuentas caben.
const LIMIT: f32 = 1.0e6;

/// `v * scale` en entero; lo que no es un numero cuenta como 0.
fn fixed(v: f32, scale: f64) -> i64 {
    (f64::from(v.clamp(-LIMIT, LIMIT)) * scale).round() as i64
}

/// Matriz de color 4x5 sobre pixeles BGRA premultiplicados (filas R, G, B y A). Coeficientes con
/// 16 bits de fraccion; los colores, sin premultiplicar, de 0 a 65280 (8 bits de fraccion). Con
/// `LIMIT` cada suma queda muy por debajo de lo que cabe en un `i64`.
pub(crate) fn matrix(buf: &mut [u8], m: &[f32; 20]) {
    const ONE: i64 = 255 << 8;
    let q: [i64; 20] = std::array::from_fn(|i| fixed(m[i], if i % 5 == 4 { 65536.0 * ONE as f64 } else { 65536.0 }));
    // `255 / a` con 16 bits de fraccion.
    const SCALE: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut a = 1;
        while a < 256 {
            t[a] = ((255u32 << 16) + a as u32 / 2) / a as u32;
            a += 1;
        }
        t
    };
    for p in buf.as_chunks_mut::<4>().0 {
        let scale = SCALE[usize::from(p[3])];
        let color = |c: u8| i64::from(((u32::from(c) * scale + 128) >> 8).min(ONE as u32));
        let v = [color(p[2]), color(p[1]), color(p[0]), i64::from(p[3]) << 8];
        let row = |i: usize| ((q[i] * v[0] + q[i + 1] * v[1] + q[i + 2] * v[2] + q[i + 3] * v[3] + q[i + 4] + 32768) >> 16).clamp(0, ONE) as u32;
        let na = row(15);
        // Premultiplicado: `color * na / (65280 * 256)`.
        let out = |c: u32| ((c * na + (ONE as u32) * 128) / (ONE as u32 * 256)) as u8;
        *p = [out(row(10)), out(row(5)), out(row(0)), ((na + 128) >> 8) as u8];
    }
}

fn transfer(buf: &mut [u8], tables: &[[u8; 256]; 4]) {
    for p in buf.as_chunks_mut::<4>().0 {
        let a = p[3];
        let na = u32::from(tables[3][usize::from(a)]);
        let out = |t: usize, c: u8| ((u32::from(tables[t][straight(c, a)]) * na + 127) / 255) as u8;
        *p = [out(2, p[0]), out(1, p[1]), out(0, p[2]), na as u8];
    }
}

/// Deja en `top` el resultado de combinarlo con `bottom`.
fn porter(top: &mut [u8], bottom: &[u8], operator: Porter) {
    for (t, b) in top.as_chunks_mut::<4>().0.iter_mut().zip(bottom.as_chunks::<4>().0) {
        let (ta, ba) = (u32::from(t[3]), u32::from(b[3]));
        let (ft, fb) = match operator {
            Porter::Over => (255, 255 - ta),
            Porter::In => (ba, 0),
            Porter::Out => (255 - ba, 0),
            Porter::Atop => (ba, 255 - ta),
            Porter::Xor => (255 - ba, 255 - ta),
            Porter::Lighter => (255, 255),
        };
        for c in 0..4 {
            t[c] = ((u32::from(t[c]) * ft + u32::from(b[c]) * fb + 127) / 255).min(255) as u8;
        }
    }
}

/// `k1 * i1 * i2 + k2 * i1 + k3 * i2 + k4` en cada canal, sin pasarse del alfa. Coeficientes con
/// 24 bits de fraccion sobre canales de 0 a 255.
fn arithmetic(top: &mut [u8], bottom: &[u8], k: &[f32; 4]) {
    const ONE: f64 = (1 << 24) as f64;
    let k = [fixed(k[0], ONE / 255.0), fixed(k[1], ONE), fixed(k[2], ONE), fixed(k[3], ONE * 255.0)];
    for (t, b) in top.as_chunks_mut::<4>().0.iter_mut().zip(bottom.as_chunks::<4>().0) {
        let mix = |c: usize| {
            let (x, y) = (i64::from(t[c]), i64::from(b[c]));
            ((k[0] * x * y + k[1] * x + k[2] * y + k[3] + (1 << 23)) >> 24).clamp(0, 255) as u8
        };
        let a = mix(3);
        *t = [mix(0).min(a), mix(1).min(a), mix(2).min(a), a];
    }
}

/// Deja transparente lo de la superficie `at` que no cae en `area`.
fn clear_outside(buf: &mut [u8], at: IRect, area: Rect) {
    let edge = |v: f32, low: i32, high: i32| (v.clamp(low as f32, high as f32)) as i32;
    let (l, r) = (edge(area.x, at.x, at.right()), edge(area.right(), at.x, at.right()));
    let (t, b) = (edge(area.y, at.y, at.bottom()), edge(area.bottom(), at.y, at.bottom()));
    for (i, row) in buf.chunks_exact_mut(at.w.max(1) as usize * 4).enumerate() {
        let y = at.y + i as i32;
        if y < t || y >= b || l >= r {
            row.fill(0);
            continue;
        }
        row[..(l - at.x) as usize * 4].fill(0);
        row[(r - at.x) as usize * 4..].fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Color = Color::rgba(255, 0, 0, 255);

    /// Un cuadrado opaco de `side` en (4, 4) sobre una superficie de `w` x `w`.
    fn square(w: usize, side: usize) -> Vec<u8> {
        let mut v = vec![0; w * w * 4];
        for y in 4..4 + side {
            for x in 4..4 + side {
                v[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&[0, 0, 255, 255]);
            }
        }
        v
    }

    fn graph(primitives: Vec<Primitive>) -> Graph {
        let all = Rect::new(0.0, 0.0, 16.0, 16.0);
        Graph { region: all, steps: primitives.into_iter().map(|primitive| Step { primitive, area: all, linear: false }).collect() }
    }

    fn pixel(v: &[u8], x: usize, y: usize) -> [u8; 4] {
        let at = (y * 16 + x) * 4;
        [v[at], v[at + 1], v[at + 2], v[at + 3]]
    }

    /// Una superficie de pixeles premultiplicados cualesquiera.
    fn noise(pixels: usize) -> Vec<u8> {
        let mut seed = 0x9e37_79b9_u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 24) as u8
        };
        (0..pixels)
            .flat_map(|i| {
                // Muchos opacos y muchos transparentes, que son los casos de los bordes.
                let a = match i % 4 {
                    0 => 0,
                    1 => 255,
                    _ => next(),
                };
                [next().min(a), next().min(a), next().min(a), a]
            })
            .collect()
    }

    fn close(a: &[u8], b: &[u8], what: &str) {
        let worst = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(a.len() == b.len() && worst <= Some(1), "{what}: difiere en {worst:?}");
    }

    #[test]
    fn the_fixed_point_matrix_and_arithmetic_follow_the_exact_ones() {
        let src = noise(4096);
        let other: Vec<u8> = src.iter().rev().copied().collect::<Vec<_>>().as_chunks::<4>().0.iter().flat_map(|p| [p[1], p[2], p[3], p[0]]).collect();
        let exact_matrix = |m: &[f32; 20]| {
            src.as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| {
                    let a = f64::from(p[3]) / 255.0;
                    let v = [p[2], p[1], p[0]].map(|c| if a > 0.0 { (f64::from(c) / 255.0 / a).min(1.0) } else { 0.0 });
                    let row = |i: usize| (0..3).map(|c| f64::from(m[i + c]) * v[c]).sum::<f64>() + f64::from(m[i + 3]) * a + f64::from(m[i + 4]);
                    let na = row(15).clamp(0.0, 1.0);
                    let out = |i: usize| (row(i).clamp(0.0, 1.0) * na * 255.0 + 0.5) as u8;
                    [out(10), out(5), out(0), (na * 255.0 + 0.5) as u8]
                })
                .collect::<Vec<u8>>()
        };
        let identity: [f32; 20] = std::array::from_fn(|i| f32::from(u8::from(i % 6 == 0 && i < 19)));
        let goo = {
            let mut m = identity;
            (m[18], m[19]) = (18.0, -7.0);
            m
        };
        let mixed: [f32; 20] = std::array::from_fn(|i| (i as f32 * 0.37).sin() * 2.0);
        let hostile = [1.0e30, -1.0e30, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0e-40, -1.0e-40, 1.0e6, -1.0e6, 0.5];
        for m in
            [identity, goo, mixed, std::array::from_fn(|i| hostile[i % 10]), std::array::from_fn(|i| hostile[(i * 7 + 3) % 10]), [f32::MAX; 20], [f32::MIN; 20]]
        {
            let mut got = src.clone();
            matrix(&mut got, &m);
            let sane = m.map(|v| if v.is_nan() { 0.0 } else { v.clamp(-LIMIT, LIMIT) });
            close(&got, &exact_matrix(&sane), &format!("matriz {m:?}"));
            assert!(got.as_chunks::<4>().0.iter().all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]), "{m:?}");
        }
        for k in [
            [1.0, 0.0, 0.0, 0.0],
            [0.5, 0.2, 0.7, 0.05],
            [-1.0, 1.0, 1.0, 0.0],
            [1.0e30, -1.0e30, f32::NAN, 1.0e-40],
            [f32::MAX; 4],
            [f32::MIN; 4],
            [0.0, 0.0, 0.0, f32::INFINITY],
        ] {
            let mut got = src.clone();
            arithmetic(&mut got, &other, &k);
            let k = k.map(|v: f32| f64::from(if v.is_nan() { 0.0 } else { v.clamp(-LIMIT, LIMIT) }));
            let exact: Vec<u8> = src
                .as_chunks::<4>()
                .0
                .iter()
                .zip(other.as_chunks::<4>().0)
                .flat_map(|(t, b)| {
                    let mix = |c: usize| {
                        let (x, y) = (f64::from(t[c]) / 255.0, f64::from(b[c]) / 255.0);
                        ((k[0] * x * y + k[1] * x + k[2] * y + k[3]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
                    };
                    let a = mix(3);
                    [mix(0).min(a), mix(1).min(a), mix(2).min(a), a]
                })
                .collect();
            close(&got, &exact, &format!("aritmetica {k:?}"));
        }
    }

    #[test]
    fn colors_are_unpremultiplied_and_converted_like_before() {
        for a in 0..=255u8 {
            for c in 0..=a {
                let want = (u32::from(c) * 255 + u32::from(a) / 2).checked_div(u32::from(a)).unwrap_or(0).min(255) as usize;
                assert_eq!(straight(c, a), want, "{c} {a}");
            }
        }
    }

    #[test]
    fn morphology_matches_looking_at_every_neighbour() {
        let (w, h) = (37usize, 21usize);
        let src = noise(w * h);
        for (dilate, x, y) in [(true, 1, 0), (false, 0, 1), (true, 3, 2), (false, 2, 3), (true, 40, 1), (false, 1, 40), (true, 9, 9)] {
            let got = morphology(&src, w, h, dilate, (x as f32, y as f32));
            let mut want = vec![0u8; w * h * 4];
            for py in 0..h as i64 {
                for px in 0..w as i64 {
                    for c in 0..4 {
                        let mut v: u8 = if dilate { 0 } else { 255 };
                        for ny in py - y..=py + y {
                            for nx in px - x..=px + x {
                                let inside = nx >= 0 && ny >= 0 && nx < w as i64 && ny < h as i64;
                                let s = if inside { src[(ny as usize * w + nx as usize) * 4 + c] } else { 0 };
                                v = if dilate { v.max(s) } else { v.min(s) };
                            }
                        }
                        want[(py as usize * w + px as usize) * 4 + c] = v;
                    }
                }
            }
            assert_eq!(got, want, "{dilate} {x} {y}");
        }
    }

    #[test]
    fn a_shadow_goes_under_its_source() {
        let shadow = Primitive::Offset { input: Input::SourceAlpha, dx: 3.0, dy: 0.0 };
        let merge = Primitive::Merge(vec![Input::Step(0), Input::Source]);
        let out = graph(vec![shadow, merge]).run(square(16, 4), IRect::new(0, 0, 16, 16));
        assert_eq!(pixel(&out, 4, 4), [0, 0, 255, 255], "la fuente encima");
        assert_eq!(pixel(&out, 9, 4), [0, 0, 0, 255], "la sombra donde no llega la fuente");
        assert_eq!(pixel(&out, 12, 4), [0; 4]);
    }

    #[test]
    fn flood_composite_and_region() {
        let mut g = graph(vec![Primitive::Flood(RED), Primitive::Composite { top: Input::Step(0), bottom: Input::Source, operator: Porter::Out }]);
        g.region = Rect::new(0.0, 0.0, 10.0, 10.0);
        let out = g.run(square(16, 4), IRect::new(0, 0, 16, 16));
        assert_eq!(pixel(&out, 0, 0), [0, 0, 255, 255]);
        assert_eq!(pixel(&out, 5, 5), [0; 4], "lo que cubre la fuente");
        assert_eq!(pixel(&out, 11, 0), [0; 4], "fuera de la region");
    }

    #[test]
    fn morphology_grows_and_shrinks() {
        let dilate = graph(vec![Primitive::Morphology { input: Input::Source, dilate: true, x: 2.0, y: 1.0 }]);
        let out = dilate.run(square(16, 4), IRect::new(0, 0, 16, 16));
        assert_eq!(pixel(&out, 2, 3), [0, 0, 255, 255]);
        assert_eq!(pixel(&out, 1, 3), [0; 4]);
        assert_eq!(pixel(&out, 2, 2), [0; 4]);
        let erode = graph(vec![Primitive::Morphology { input: Input::Source, dilate: false, x: 1.0, y: 1.0 }]);
        let out = erode.run(square(16, 4), IRect::new(0, 0, 16, 16));
        assert_eq!(pixel(&out, 5, 5), [0, 0, 255, 255]);
        assert_eq!(pixel(&out, 4, 4), [0; 4]);
    }

    #[test]
    fn linear_blending_is_done_in_linear_light() {
        // Media parte de blanco sobre negro: 188 en lineal, 128 en sRGB.
        let half = Primitive::Arithmetic { top: Input::Step(0), bottom: Input::Step(1), k: [0.0, 0.5, 0.5, 0.0] };
        let mut g = graph(vec![Primitive::Flood(Color::WHITE), Primitive::Flood(Color::BLACK), half]);
        let at = IRect::new(0, 0, 16, 16);
        assert_eq!(pixel(&g.run(Vec::new(), at), 0, 0), [128, 128, 128, 255]);
        g.steps.iter_mut().for_each(|s| s.linear = true);
        let v = pixel(&g.run(Vec::new(), at), 0, 0);
        assert!(v[0] >= 186 && v[0] <= 189, "{v:?}");
    }

    #[test]
    fn too_many_live_surfaces_do_not_fit() {
        let small = IRect::new(0, 0, 100, 100);
        let big = IRect::new(0, 0, 2048, 1024);
        let mut all = vec![Primitive::Flood(RED); 8];
        assert!(graph(all.clone()).fits(big), "sin usar, se sueltan");
        all.push(Primitive::Merge((0..8).map(Input::Step).collect()));
        let g = graph(all);
        assert!(g.fits(small));
        assert!(!g.fits(big));
    }
}
