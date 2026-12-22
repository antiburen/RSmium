//! Suelos de Vorbis: tipo 0 (LSP, seccion 6) y tipo 1 (lineas por tramos, seccion 7).

use super::Error;
use super::bits::{Bits, ilog};
use super::codebook::Codebook;
use std::f32::consts::PI;

/// Puntos de un suelo 1 como mucho (seccion 7.2.2).
const MAX_FLOOR1_VALUES: usize = 65;
/// Coeficientes de un suelo 0 como mucho (el orden es de 8 bits).
const MAX_FLOOR0_ORDER: usize = 255;

/// `floor1_inverse_dB_table` (seccion 10.1), calculada: sus valores son `10^((i - 255) * 35 / 1280)`,
/// pasos de 35/64 dB desde -139,45 dB. Difiere de la tabla impresa en a lo sumo 1e-6 relativo
/// (la impresa esta redondeada a 8 cifras).
pub(super) fn inverse_db(i: usize) -> f32 {
    ((i as f64 - 255.0) * 35.0 / 64.0 / 20.0 * std::f64::consts::LN_10).exp() as f32
}

/// La tabla entera, calculada una vez.
fn db_table() -> &'static [f32; 256] {
    static TABLE: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| std::array::from_fn(inverse_db))
}

pub(super) enum Floor {
    Zero(Floor0),
    One(Floor1),
}

pub(super) struct Floor0 {
    order: usize,
    rate: u32,
    bark_map_size: u32,
    amplitude_bits: u32,
    amplitude_offset: u32,
    books: Vec<usize>,
}

pub(super) struct Floor1 {
    /// Clase de cada particion.
    partitions: Vec<u8>,
    /// Por clase: dimensiones, bits de subclase, libro maestro y libros de subclase (-1: ninguno).
    classes: Vec<Class>,
    multiplier: u32,
    /// X de cada punto, en el orden del flujo.
    xs: Vec<u32>,
    /// Indices de `xs` en orden creciente de X.
    sorted: Vec<u8>,
    /// Vecinos bajo y alto de cada punto (seccion 9.2.4 y 9.2.5).
    neighbors: Vec<(u8, u8)>,
}

struct Class {
    dims: usize,
    subclass_bits: u32,
    master: usize,
    books: [i16; 8],
}

/// Lo que da la decodificacion de un suelo para un canal.
pub(super) enum Decoded {
    Unused,
    Zero { amplitude: u64, coefficients: Vec<f32> },
    One(Vec<i32>),
}

impl Floor {
    pub(super) fn parse(r: &mut Bits, books: &[Codebook]) -> Result<Floor, Error> {
        let book = |b: u32| if (b as usize) < books.len() { Ok(b as usize) } else { Err(Error::InvalidSetup) };
        match r.read(16) {
            0 => {
                let order = r.read(8) as usize;
                let rate = r.read(16);
                let bark_map_size = r.read(16);
                let amplitude_bits = r.read(6);
                let amplitude_offset = r.read(8);
                let count = r.read(4) as usize + 1;
                let list = (0..count).map(|_| book(r.read(8))).collect::<Result<Vec<_>, _>>()?;
                if order == 0 || rate == 0 || bark_map_size == 0 || amplitude_bits == 0 || list.iter().any(|&b| !books[b].has_values()) {
                    return Err(Error::InvalidSetup);
                }
                Ok(Floor::Zero(Floor0 { order, rate, bark_map_size, amplitude_bits, amplitude_offset, books: list }))
            }
            1 => {
                let partitions: Vec<u8> = (0..r.read(5)).map(|_| r.read(4) as u8).collect();
                let max_class = partitions.iter().copied().max().map_or(0, |m| m as usize + 1);
                let mut classes = Vec::with_capacity(max_class);
                for _ in 0..max_class {
                    let dims = r.read(3) as usize + 1;
                    let subclass_bits = r.read(2);
                    let master = if subclass_bits > 0 { book(r.read(8))? } else { 0 };
                    let mut list = [-1i16; 8];
                    for b in list.iter_mut().take(1 << subclass_bits) {
                        let n = r.read(8) as i32 - 1;
                        if n >= 0 {
                            book(n as u32)?;
                        }
                        *b = n as i16;
                    }
                    classes.push(Class { dims, subclass_bits, master, books: list });
                }
                let multiplier = r.read(2) + 1;
                let range_bits = r.read(4);
                let mut xs = vec![0, 1u32 << range_bits];
                for &p in &partitions {
                    for _ in 0..classes[p as usize].dims {
                        xs.push(r.read(range_bits));
                        if xs.len() > MAX_FLOOR1_VALUES {
                            return Err(Error::InvalidSetup);
                        }
                    }
                }
                if r.eop() {
                    return Err(Error::InvalidSetup);
                }
                let mut sorted: Vec<u8> = (0..xs.len() as u8).collect();
                sorted.sort_by_key(|&i| xs[i as usize]);
                // Las X no se pueden repetir.
                if sorted.windows(2).any(|w| xs[w[0] as usize] == xs[w[1] as usize]) {
                    return Err(Error::InvalidSetup);
                }
                let neighbors = (0..xs.len())
                    .map(|i| {
                        let (mut lo, mut hi) = (0u8, 1u8);
                        for j in 0..i {
                            if xs[j] < xs[i] && xs[j] > xs[lo as usize] {
                                lo = j as u8;
                            }
                            if xs[j] > xs[i] && xs[j] < xs[hi as usize] {
                                hi = j as u8;
                            }
                        }
                        (lo, hi)
                    })
                    .collect();
                Ok(Floor::One(Floor1 { partitions, classes, multiplier, xs, sorted, neighbors }))
            }
            _ => Err(Error::InvalidSetup),
        }
    }

    /// Decodifica el suelo de un canal (seccion 6.2.2 y 7.2.3). El fin de paquete deja el canal
    /// sin usar; un libro que no existe hace el paquete indecodificable. Cada palabra leida es una
    /// unidad de `work`.
    pub(super) fn decode(&self, r: &mut Bits, books: &[Codebook], work: &mut usize) -> Result<Decoded, Error> {
        match self {
            Floor::Zero(f) => {
                let amplitude = r.read_long(f.amplitude_bits);
                if amplitude == 0 || r.eop() {
                    return Ok(Decoded::Unused);
                }
                let n = r.read(ilog(f.books.len() as u32)) as usize;
                if r.eop() {
                    return Ok(Decoded::Unused);
                }
                let book = &books[*f.books.get(n).ok_or(Error::InvalidPacket)?];
                // Los vectores se cortan en `order`: un libro de muchas dimensiones no cuesta mas.
                let order = f.order.min(MAX_FLOOR0_ORDER);
                let mut coefficients = vec![0.0f32; order];
                let mut filled = 0;
                let mut last = 0.0;
                while filled < order {
                    let Some(e) = book.decode(r) else { return Ok(Decoded::Unused) };
                    let v = &mut coefficients[filled..(filled + book.dims).min(order)];
                    *work += 1 + v.len() / FLOOR0_ORDER_PER_UNIT;
                    book.vector(e, v);
                    for x in v.iter_mut() {
                        *x += last;
                    }
                    // Solo hace falta si el vector entra entero (si no, era el ultimo).
                    last = v[v.len() - 1];
                    filled += book.dims;
                }
                Ok(Decoded::Zero { amplitude, coefficients })
            }
            Floor::One(f) => {
                if !r.bit() {
                    return Ok(Decoded::Unused);
                }
                let range = [256, 128, 86, 64][f.multiplier as usize - 1];
                let bits = ilog(range - 1);
                let mut ys = vec![0i32; f.xs.len()];
                ys[0] = r.read(bits) as i32;
                ys[1] = r.read(bits) as i32;
                let mut at = 2;
                for &p in &f.partitions {
                    let c = &f.classes[p as usize];
                    *work += 1 + c.dims;
                    let mut cval = if c.subclass_bits > 0 {
                        match books[c.master].decode(r) {
                            Some(v) => v,
                            None => return Ok(Decoded::Unused),
                        }
                    } else {
                        0
                    };
                    let mask = (1 << c.subclass_bits) - 1;
                    for j in 0..c.dims {
                        let b = c.books[cval & mask];
                        cval >>= c.subclass_bits;
                        ys[at + j] = if b >= 0 {
                            match books[b as usize].decode(r) {
                                Some(v) => v as i32,
                                None => return Ok(Decoded::Unused),
                            }
                        } else {
                            0
                        };
                    }
                    at += c.dims;
                }
                if r.eop() {
                    return Ok(Decoded::Unused);
                }
                Ok(Decoded::One(ys))
            }
        }
    }

    /// La curva del suelo decodificado en `out` (`n/2` valores, seccion 6.2.3 y 7.2.4).
    pub(super) fn curve(&self, d: &Decoded, out: &mut [f32], work: &mut usize) {
        match (self, d) {
            (Floor::Zero(f), Decoded::Zero { amplitude, coefficients }) => f.curve(*amplitude, coefficients, out, work),
            (Floor::One(f), Decoded::One(ys)) => f.curve(ys, out),
            _ => out.fill(0.0),
        }
    }
}

/// Trabajo de cada linea del suelo 0 (la escala de Bark, con dos arcotangentes).
const FLOOR0_LINE_WORK: usize = 2;
/// Factores del producto del suelo 0 por unidad de trabajo.
const FLOOR0_ORDER_PER_UNIT: usize = 8;

impl Floor0 {
    fn curve(&self, amplitude: u64, coefficients: &[f32], out: &mut [f32], work: &mut usize) {
        let n = out.len();
        // La escala de Bark de cada linea, y un producto de `order` factores por cada valor.
        *work += n * FLOOR0_LINE_WORK;
        super::tick(n);
        let bark = |x: f64| 13.1 * (0.00074 * x).atan() + 2.24 * (0.0000000185 * x * x).atan() + 0.0001 * x;
        let rate = f64::from(self.rate);
        let size = f64::from(self.bark_map_size);
        let top = bark(0.5 * rate);
        let map = |i: usize| -> i64 { ((bark(rate * i as f64 / (2.0 * n as f64)) * size / top).floor() as i64).min(i64::from(self.bark_map_size) - 1) };
        let cos: Vec<f32> = coefficients.iter().map(|c| c.cos()).collect();
        let max = (1u128 << self.amplitude_bits) - 1;
        let mut i = 0;
        while i < n {
            let m = map(i);
            let omega = PI * m as f32 / self.bark_map_size as f32;
            let cw = omega.cos();
            let (mut p, mut q);
            if self.order % 2 == 1 {
                p = 1.0 - cw * cw;
                q = 0.25;
                for j in 0..self.order.saturating_sub(1) / 2 {
                    p *= 4.0 * (cos[2 * j + 1] - cw).powi(2);
                }
                for j in 0..self.order.div_ceil(2) {
                    q *= 4.0 * (cos[2 * j] - cw).powi(2);
                }
            } else {
                p = (1.0 - cw) / 2.0;
                q = (1.0 + cw) / 2.0;
                for j in 0..self.order / 2 {
                    p *= 4.0 * (cos[2 * j + 1] - cw).powi(2);
                    q *= 4.0 * (cos[2 * j] - cw).powi(2);
                }
            }
            *work += self.order / FLOOR0_ORDER_PER_UNIT + 1;
            super::tick(self.order + 1);
            let value = (0.11512925f64
                * (amplitude as f64 * f64::from(self.amplitude_offset) / (max as f64 * f64::from(p + q).sqrt()) - f64::from(self.amplitude_offset)))
            .exp() as f32;
            loop {
                out[i] = value;
                i += 1;
                if i >= n || map(i) != m {
                    break;
                }
            }
        }
    }
}

impl Floor1 {
    fn curve(&self, ys: &[i32], out: &mut [f32]) {
        let n = out.len();
        super::tick(n + self.xs.len());
        let range = [256, 128, 86, 64][self.multiplier as usize - 1];
        let count = self.xs.len();
        let mut fy = [0i32; MAX_FLOOR1_VALUES];
        let mut used = [false; MAX_FLOOR1_VALUES];
        fy[0] = ys[0];
        fy[1] = ys[1];
        used[0] = true;
        used[1] = true;
        for i in 2..count {
            let (lo, hi) = (self.neighbors[i].0 as usize, self.neighbors[i].1 as usize);
            let predicted = render_point(self.xs[lo] as i32, fy[lo], self.xs[hi] as i32, fy[hi], self.xs[i] as i32);
            let val = ys[i];
            let highroom = range - predicted;
            let lowroom = predicted;
            let room = if highroom < lowroom { highroom * 2 } else { lowroom * 2 };
            if val != 0 {
                used[lo] = true;
                used[hi] = true;
                used[i] = true;
                fy[i] = if val >= room {
                    if highroom > lowroom { val - lowroom + predicted } else { predicted - val + highroom - 1 }
                } else if val % 2 == 1 {
                    predicted - (val + 1) / 2
                } else {
                    predicted + val / 2
                };
            } else {
                fy[i] = predicted;
            }
            // Como aconseja la especificacion, dentro de [0, range).
            fy[i] = fy[i].clamp(0, range - 1);
        }
        let m = self.multiplier as i32;
        let (mut lx, mut ly) = (0i32, fy[self.sorted[0] as usize] * m);
        let (mut hx, mut hy) = (0, ly);
        for &s in &self.sorted[1..] {
            let s = s as usize;
            if used[s] {
                hy = fy[s] * m;
                hx = self.xs[s] as i32;
                render_line(lx, ly, hx, hy, out);
                lx = hx;
                ly = hy;
            }
        }
        if (hx as usize) < n {
            render_line(hx, hy, n as i32, hy, out);
        }
    }
}

/// `render_point` (seccion 9.2.6).
fn render_point(x0: i32, y0: i32, x1: i32, y1: i32, x: i32) -> i32 {
    let dy = y1 - y0;
    let adx = x1 - x0;
    let err = dy.abs() * (x - x0);
    let off = err / adx;
    if dy < 0 { y0 - off } else { y0 + off }
}

/// `render_line` (seccion 9.2.7) sobre la curva: cada punto es el valor de la tabla de dB.
pub(super) fn render_line(x0: i32, y0: i32, x1: i32, y1: i32, out: &mut [f32]) {
    let n = out.len() as i32;
    let dy = y1 - y0;
    let adx = x1 - x0;
    if adx <= 0 {
        return;
    }
    let base = dy / adx;
    let sy = if dy < 0 { base - 1 } else { base + 1 };
    let ady = dy.abs() - base.abs() * adx;
    let db = db_table();
    let value = |y: i32| db[usize::from(y.clamp(0, 255) as u8)];
    let Some((first, rest)) = out.get_mut(x0 as usize..x1.min(n) as usize).and_then(<[f32]>::split_first_mut) else { return };
    let mut y = y0;
    let mut err = 0;
    *first = value(y);
    for o in rest {
        err += ady;
        if err >= adx {
            err -= adx;
            y += sy;
        } else {
            y += base;
        }
        *o = value(y);
    }
}
