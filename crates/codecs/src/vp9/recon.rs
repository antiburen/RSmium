//! Prediccion intra (8.5.1), prediccion inter (8.5.2) y transformadas inversas (8.7) de VP9.

use super::frame::Plane;
use super::tables as t;
use crate::dsp::kernels::{PAIR_TAPS, add_const, add_residual8, conv_h_block, conv_h_block16, conv_v_block, conv_v_block16};
use rsm_arch::simd::{Avx2, Ssse3};

pub const DC_PRED: u8 = 0;
pub const V_PRED: u8 = 1;
pub const H_PRED: u8 = 2;
pub const D45_PRED: u8 = 3;
pub const D135_PRED: u8 = 4;
pub const D117_PRED: u8 = 5;
pub const D153_PRED: u8 = 6;
pub const D207_PRED: u8 = 7;
pub const D63_PRED: u8 = 8;
pub const TM_PRED: u8 = 9;

pub const DCT_DCT: u8 = 0;
pub const ADST_DCT: u8 = 1;
pub const DCT_ADST: u8 = 2;

#[inline(always)]
fn round2(x: i32, n: u32) -> i32 {
    if n == 0 { x } else { (x + (1 << (n - 1))) >> n }
}

#[inline(always)]
fn clip1(x: i32) -> u8 {
    x.clamp(0, 255) as u8
}

/// Prediccion intra de un bloque de transformada en `(x, y)` del plano.
#[allow(clippy::too_many_arguments)]
pub fn predict_intra(
    p: &mut Plane,
    x: usize,
    y: usize,
    have_left: bool,
    have_above: bool,
    not_on_right: bool,
    tx_sz: usize,
    mode: u8,
    max_x: usize,
    max_y: usize,
) {
    let log2 = tx_sz + 2;
    let size = 1usize << log2;
    let stride = p.stride;
    let mut above = [0i32; 65];
    let mut left = [0i32; 32];
    // above[0] es aboveRow[-1].
    let base = 128i32;
    for i in 0..2 * size {
        above[i + 1] = if !have_above {
            base - 1
        } else if i < size || (not_on_right && tx_sz == 0) {
            i32::from(p.data[(y - 1) * stride + (x + i).min(max_x)])
        } else {
            above[size]
        };
    }
    above[0] = if have_above && have_left {
        i32::from(p.data[(y - 1) * stride + (x.wrapping_sub(1)).min(max_x)])
    } else if have_above {
        base + 1
    } else {
        base - 1
    };
    for (i, l) in left.iter_mut().enumerate().take(size) {
        *l = if have_left { i32::from(p.data[(y + i).min(max_y) * stride + x - 1]) } else { base + 1 };
    }
    let a = |i: isize| above[(i + 1) as usize];
    let mut pred = [[0u8; 32]; 32];
    match mode {
        V_PRED => {
            for row in pred.iter_mut().take(size) {
                for j in 0..size {
                    row[j] = a(j as isize) as u8;
                }
            }
        }
        H_PRED => {
            for (i, row) in pred.iter_mut().enumerate().take(size) {
                row[..size].fill(left[i] as u8);
            }
        }
        D207_PRED => {
            let mut pr = [[0i32; 32]; 32];
            for j in 0..size {
                pr[size - 1][j] = left[size - 1];
            }
            for i in 0..size - 1 {
                pr[i][0] = round2(left[i] + left[i + 1], 1);
            }
            for i in 0..size.saturating_sub(2) {
                pr[i][1] = round2(left[i] + 2 * left[i + 1] + left[i + 2], 2);
            }
            pr[size - 2][1] = round2(left[size - 2] + 3 * left[size - 1], 2);
            for j in 2..size {
                for i in (0..size - 1).rev() {
                    pr[i][j] = pr[i + 1][j - 2];
                }
            }
            for i in 0..size {
                for j in 0..size {
                    pred[i][j] = pr[i][j] as u8;
                }
            }
        }
        D45_PRED => {
            for i in 0..size {
                for j in 0..size {
                    let k = (i + j) as isize;
                    pred[i][j] = if i + j + 2 < size * 2 { round2(a(k) + a(k + 1) * 2 + a(k + 2), 2) as u8 } else { a(2 * size as isize - 1) as u8 };
                }
            }
        }
        D63_PRED => {
            for i in 0..size {
                for j in 0..size {
                    let k = (i / 2 + j) as isize;
                    pred[i][j] = if i & 1 != 0 { round2(a(k) + a(k + 1) * 2 + a(k + 2), 2) } else { round2(a(k) + a(k + 1), 1) } as u8;
                }
            }
        }
        D117_PRED => {
            let mut pr = [[0i32; 32]; 32];
            for j in 0..size {
                pr[0][j] = round2(a(j as isize - 1) + a(j as isize), 1);
            }
            pr[1][0] = round2(left[0] + 2 * a(-1) + a(0), 2);
            for j in 1..size {
                pr[1][j] = round2(a(j as isize - 2) + 2 * a(j as isize - 1) + a(j as isize), 2);
            }
            pr[2][0] = round2(a(-1) + 2 * left[0] + left[1], 2);
            for i in 3..size {
                pr[i][0] = round2(left[i - 3] + 2 * left[i - 2] + left[i - 1], 2);
            }
            for i in 2..size {
                for j in 1..size {
                    pr[i][j] = pr[i - 2][j - 1];
                }
            }
            for i in 0..size {
                for j in 0..size {
                    pred[i][j] = pr[i][j] as u8;
                }
            }
        }
        D135_PRED => {
            let mut pr = [[0i32; 32]; 32];
            pr[0][0] = round2(left[0] + 2 * a(-1) + a(0), 2);
            for j in 1..size {
                pr[0][j] = round2(a(j as isize - 2) + 2 * a(j as isize - 1) + a(j as isize), 2);
            }
            pr[1][0] = round2(a(-1) + 2 * left[0] + left[1], 2);
            for i in 2..size {
                pr[i][0] = round2(left[i - 2] + 2 * left[i - 1] + left[i], 2);
            }
            for i in 1..size {
                for j in 1..size {
                    pr[i][j] = pr[i - 1][j - 1];
                }
            }
            for i in 0..size {
                for j in 0..size {
                    pred[i][j] = pr[i][j] as u8;
                }
            }
        }
        D153_PRED => {
            let mut pr = [[0i32; 32]; 32];
            pr[0][0] = round2(left[0] + a(-1), 1);
            for i in 1..size {
                pr[i][0] = round2(left[i - 1] + left[i], 1);
            }
            pr[0][1] = round2(left[0] + 2 * a(-1) + a(0), 2);
            pr[1][1] = round2(a(-1) + 2 * left[0] + left[1], 2);
            for i in 2..size {
                pr[i][1] = round2(left[i - 2] + 2 * left[i - 1] + left[i], 2);
            }
            for j in 2..size {
                pr[0][j] = round2(a(j as isize - 3) + 2 * a(j as isize - 2) + a(j as isize - 1), 2);
            }
            for i in 1..size {
                for j in 2..size {
                    pr[i][j] = pr[i - 1][j - 2];
                }
            }
            for i in 0..size {
                for j in 0..size {
                    pred[i][j] = pr[i][j] as u8;
                }
            }
        }
        TM_PRED => {
            for i in 0..size {
                for j in 0..size {
                    pred[i][j] = clip1(a(j as isize) + left[i] - a(-1));
                }
            }
        }
        _ => {
            let v = if have_left && have_above {
                let s: i32 = left[..size].iter().sum::<i32>() + (0..size).map(|k| a(k as isize)).sum::<i32>();
                (s + size as i32) >> (log2 + 1)
            } else if have_left {
                let s: i32 = left[..size].iter().sum();
                (s + (1 << (log2 - 1))) >> log2
            } else if have_above {
                let s: i32 = (0..size).map(|k| a(k as isize)).sum();
                (s + (1 << (log2 - 1))) >> log2
            } else {
                128
            };
            for row in pred.iter_mut().take(size) {
                row[..size].fill(v as u8);
            }
        }
    }
    for i in 0..size {
        let o = (y + i) * stride + x;
        p.data[o..o + size].copy_from_slice(&pred[i][..size]);
    }
}

// ---------------------------------------------------------------------------------------
// Prediccion inter (8.5.2.4)

/// Filtro de 8 tomas de una fase; `k[3]` es la toma de la muestra actual.
type Taps = [i32; 8];

fn taps(filter: usize, frac: usize) -> Taps {
    let f = &t::SUBPEL_FILTERS[filter * 128 + frac * 8..filter * 128 + frac * 8 + 8];
    std::array::from_fn(|k| i32::from(f[k]))
}

#[inline(always)]
fn filt(k: &Taps, s: &[u8]) -> u8 {
    let mut acc = 64i32;
    for i in 0..8 {
        acc += k[i] * i32::from(s[i]);
    }
    clip1(acc >> 7)
}

/// Bloque de prediccion inter de `w` x `h` en `dst` (paso `dst_stride`) desde `refp`, con la
/// posicion y el paso en 1/16 de muestra (8.5.2.4). `last_x` y `last_y` son la ultima muestra
/// valida del plano de referencia: fuera de ella se repite el borde.
#[allow(clippy::too_many_arguments)]
pub fn predict_inter_block(
    refp: &Plane,
    last_x: i32,
    last_y: i32,
    x: i32,
    y: i32,
    step_x: i32,
    step_y: i32,
    w: usize,
    h: usize,
    filter: usize,
    dst: &mut [u8],
    dst_stride: usize,
    scratch: &mut Scratch,
) {
    if step_x != 16 || step_y != 16 {
        return predict_scaled(refp, last_x, last_y, x, y, step_x, step_y, w, h, filter, dst, dst_stride);
    }
    let (ix, iy) = (x >> 4, y >> 4);
    let (fx, fy) = ((x & 15) as usize, (y & 15) as usize);
    // Ventana de origen: 3 muestras antes y 4 despues en cada eje.
    let inside = ix - 3 >= 0 && iy - 3 >= 0 && ix + w as i32 + 4 <= last_x && iy + h as i32 + 4 <= last_y;
    let (src, sstride, origin): (&[u8], usize, usize) = if inside {
        (&refp.data, refp.stride, (iy - 3) as usize * refp.stride + (ix - 3) as usize)
    } else {
        let sw = w + 7;
        let buf = &mut scratch.edge[..sw * (h + 7)];
        // Columnas de la ventana que caen dentro: el resto repite la primera o la ultima.
        let x0 = ix - 3;
        let lo = (-x0).clamp(0, sw as i32) as usize;
        let hi = (last_x + 1 - x0).clamp(lo as i32, sw as i32) as usize;
        for r in 0..h + 7 {
            let ry = (iy + r as i32 - 3).clamp(0, last_y) as usize;
            let row = &refp.data[ry * refp.stride..ry * refp.stride + last_x as usize + 1];
            let out = &mut buf[r * sw..r * sw + sw];
            if lo < hi {
                let from = (x0 + lo as i32) as usize;
                out[lo..hi].copy_from_slice(&row[from..from + hi - lo]);
            }
            out[..lo].fill(row[0]);
            out[hi..].fill(row[last_x as usize]);
        }
        (&scratch.edge[..], sw, 0)
    };
    if let Some(a) = scratch.avx2
        && mc_avx2(a, src, sstride, origin, dst, dst_stride, w, h, &PAIR_TAPS[filter][fx], &PAIR_TAPS[filter][fy], fx != 0, fy != 0)
    {
        return;
    }
    let simd = scratch.simd;
    let avx2 = scratch.avx2.filter(|_| w >= 16);
    let conv_h = |s: &[u8], ss: usize, d: &mut [u8], ds: usize, rows: usize, k: &[[i8; 16]; 4]| -> usize {
        match (avx2, simd) {
            (Some(a), _) => conv_h_block16(a, s, ss, d, ds, w, rows, k),
            (None, Some(t)) => conv_h_block(t, s, ss, d, ds, w, rows, k),
            _ => 0,
        }
    };
    let conv_v = |s: &[u8], ss: usize, d: &mut [u8], ds: usize, k: &[[i8; 16]; 4]| -> bool {
        match (avx2, simd) {
            (Some(a), _) => conv_v_block16(a, s, ss, d, ds, w, h, k),
            (None, Some(t)) => conv_v_block(t, s, ss, d, ds, w, h, k),
            _ => false,
        }
    };
    match (fx, fy) {
        (0, 0) => {
            for r in 0..h {
                let s = origin + (r + 3) * sstride + 3;
                dst[r * dst_stride..r * dst_stride + w].copy_from_slice(&src[s..s + w]);
            }
        }
        (_, 0) => {
            let s = &src[origin + 3 * sstride..];
            let done = conv_h(s, sstride, dst, dst_stride, h, &PAIR_TAPS[filter][fx]);
            conv_h_scalar(s, sstride, dst, dst_stride, w, done..h, &taps(filter, fx));
        }
        (0, _) => {
            let s = &src[origin + 3..];
            if !conv_v(s, sstride, dst, dst_stride, &PAIR_TAPS[filter][fy]) {
                conv_v_scalar(s, sstride, dst, dst_stride, w, h, &taps(filter, fy));
            }
        }
        _ => {
            let mid = &mut scratch.mid[..];
            let s = &src[origin..];
            let done = conv_h(s, sstride, mid, w, h + 7, &PAIR_TAPS[filter][fx]);
            conv_h_scalar(s, sstride, mid, w, w, done..h + 7, &taps(filter, fx));
            if !conv_v(mid, w, dst, dst_stride, &PAIR_TAPS[filter][fy]) {
                conv_v_scalar(mid, w, dst, dst_stride, w, h, &taps(filter, fy));
            }
        }
    }
}

/// Filtro (o copia, sin fase) de un bloque con los nucleos de `mc.rs`; `origin` es la esquina
/// de la ventana de 8 tomas en los dos ejes. `false` si no hay nucleo para ese tamano o no cabe.
#[allow(clippy::too_many_arguments)]
fn mc_avx2(
    a: Avx2,
    src: &[u8],
    ss: usize,
    origin: usize,
    dst: &mut [u8],
    ds: usize,
    w: usize,
    h: usize,
    tx: &[[i8; 16]; 4],
    ty: &[[i8; 16]; 4],
    hor: bool,
    ver: bool,
) -> bool {
    use crate::dsp::mc::{H, V, mc_w8, mc_w16, mc_w32};
    // Sin filtro en un eje la ventana empieza 3 muestras mas alla en ese eje.
    let at = origin + if hor { 0 } else { 3 } + if ver { 0 } else { 3 * ss };
    let Some(s) = src.get(at..) else { return false };
    match (w, hor, ver) {
        (4 | 8, false, false) => mc_w8::<0>(a, s, ss, dst, ds, w, h, tx, ty),
        (16, false, false) => mc_w16::<0>(a, s, ss, dst, ds, h, tx, ty),
        (32 | 64, false, false) => mc_w32::<0>(a, s, ss, dst, ds, w, h, tx, ty),
        (4 | 8, true, false) => mc_w8::<H>(a, s, ss, dst, ds, w, h, tx, ty),
        (4 | 8, false, true) => mc_w8::<V>(a, s, ss, dst, ds, w, h, tx, ty),
        (4 | 8, _, _) => mc_w8::<{ H | V }>(a, s, ss, dst, ds, w, h, tx, ty),
        (16, true, false) => mc_w16::<H>(a, s, ss, dst, ds, h, tx, ty),
        (16, false, true) => mc_w16::<V>(a, s, ss, dst, ds, h, tx, ty),
        (16, _, _) => mc_w16::<{ H | V }>(a, s, ss, dst, ds, h, tx, ty),
        (32 | 64, true, false) => mc_w32::<H>(a, s, ss, dst, ds, w, h, tx, ty),
        (32 | 64, false, true) => mc_w32::<V>(a, s, ss, dst, ds, w, h, tx, ty),
        (32 | 64, _, _) => mc_w32::<{ H | V }>(a, s, ss, dst, ds, w, h, tx, ty),
        _ => false,
    }
}

fn conv_h_scalar(src: &[u8], sstride: usize, dst: &mut [u8], dstride: usize, w: usize, rows: std::ops::Range<usize>, k: &Taps) {
    for r in rows {
        let s = &src[r * sstride..];
        let d = &mut dst[r * dstride..r * dstride + w];
        for c in 0..w {
            d[c] = filt(k, &s[c..c + 8]);
        }
    }
}

fn conv_v_scalar(src: &[u8], sstride: usize, dst: &mut [u8], dstride: usize, w: usize, h: usize, k: &Taps) {
    for r in 0..h {
        let d = &mut dst[r * dstride..r * dstride + w];
        for c in 0..w {
            let mut acc = 64i32;
            for i in 0..8 {
                acc += k[i] * i32::from(src[(r + i) * sstride + c]);
            }
            d[c] = clip1(acc >> 7);
        }
    }
}

/// Memoria de trabajo de la prediccion inter, reservada una vez por tesela.
pub struct Scratch {
    edge: Vec<u8>,
    mid: Vec<u8>,
    simd: Option<Ssse3>,
    avx2: Option<Avx2>,
}

impl Scratch {
    pub fn avx2(&self) -> Option<Avx2> {
        self.avx2
    }

    pub fn new() -> Scratch {
        Scratch { edge: vec![0; 71 * 71], mid: vec![0; 64 * 71], simd: Ssse3::detect(), avx2: Avx2::detect() }
    }
}

/// Caso general con referencia escalada: tal cual la especificacion.
#[allow(clippy::too_many_arguments)]
fn predict_scaled(
    refp: &Plane,
    last_x: i32,
    last_y: i32,
    x: i32,
    y: i32,
    step_x: i32,
    step_y: i32,
    w: usize,
    h: usize,
    filter: usize,
    dst: &mut [u8],
    dst_stride: usize,
) {
    let filters = &t::SUBPEL_FILTERS[filter * 128..filter * 128 + 128];
    let ih = (((h as i32 - 1) * step_y + 15) >> 4) as usize + 8;
    let mut inter = vec![0u8; ih * w];
    let stride = refp.stride;
    for r in 0..ih {
        let ry = ((y >> 4) + r as i32 - 3).clamp(0, last_y) as usize;
        let row = &refp.data[ry * stride..];
        for c in 0..w {
            let p = x + step_x * c as i32;
            let f = &filters[((p & 15) as usize) * 8..((p & 15) as usize) * 8 + 8];
            let mut s = 0i32;
            for k in 0..8 {
                let cx = ((p >> 4) + k as i32 - 3).clamp(0, last_x) as usize;
                s += i32::from(f[k]) * i32::from(row[cx]);
            }
            inter[r * w + c] = clip1(round2(s, 7));
        }
    }
    for r in 0..h {
        let p = (y & 15) + step_y * r as i32;
        let f = &filters[((p & 15) as usize) * 8..((p & 15) as usize) * 8 + 8];
        let base = (p >> 4) as usize;
        for c in 0..w {
            let mut s = 0i32;
            for k in 0..8 {
                s += i32::from(f[k]) * i32::from(inter.get((base + k) * w + c).copied().unwrap_or(0));
            }
            dst[r * dst_stride + c] = clip1(round2(s, 7));
        }
    }
}

// ---------------------------------------------------------------------------------------
// Transformadas (8.7)

fn wht(t: &mut [i32; 4], shift: u32) {
    let mut a = t[0] >> shift;
    let mut c = t[1] >> shift;
    let mut d = t[2] >> shift;
    let mut b = t[3] >> shift;
    a = a.wrapping_add(c);
    d = d.wrapping_sub(b);
    let e = (a.wrapping_sub(d)) >> 1;
    b = e.wrapping_sub(b);
    c = e.wrapping_sub(c);
    a = a.wrapping_sub(b);
    d = d.wrapping_add(c);
    *t = [a, b, c, d];
}

/// Transformada 1D del tipo pedido sobre `v` (de 4 a 32 puntos; en 32 solo hay DCT).
#[inline(always)]
fn tx1d<const N: usize>(v: &mut [i32; N], dct: bool) {
    use super::txfm::*;
    let s: &mut [i32] = v;
    match (s.len(), dct) {
        (4, true) => s.try_into().map_or((), idct4),
        (4, false) => s.try_into().map_or((), iadst4),
        (8, true) => s.try_into().map_or((), idct8),
        (8, false) => s.try_into().map_or((), iadst8),
        (16, true) => s.try_into().map_or((), idct16),
        (16, false) => s.try_into().map_or((), iadst16),
        _ => s.try_into().map_or((), idct32),
    }
}

fn iadst4(t: &mut [i32; 4]) {
    const S1: i64 = 5283;
    const S2: i64 = 9929;
    const S3: i64 = 13377;
    const S4: i64 = 15212;
    let [t0, t1, t2, t3] = t.map(i64::from);
    let s0 = S1 * t0;
    let s1 = S2 * t0;
    let s2 = S3 * t1;
    let s3 = S4 * t2;
    let s4 = S1 * t2;
    let s5 = S2 * t3;
    let s6 = S4 * t3;
    let s7 = S3 * (t0 - t2 + t3);
    let x0 = s0 + s3 + s5;
    let x1 = s1 - s4 - s6;
    let r = |v: i64| ((v + (1 << 13)) >> 14) as i32;
    *t = [r(x0 + s2), r(x1 + s2), r(s7), r(x0 + x1 - s2)];
}

/// Transformada inversa 2D (8.7.2) de `coef` (`N` x `N` por filas) sumada al destino en
/// `(x, y)`. Deja `coef` a cero. `eob` es el numero de coeficientes leidos en orden de barrido:
/// con uno solo y DCT en los dos sentidos el resultado es constante.
#[allow(clippy::too_many_arguments)]
pub fn reconstruct(p: &mut Plane, x: usize, y: usize, coef: &mut [i32; 1024], n: u32, tx_type: u8, lossless: bool, eob: usize, avx2: Option<Avx2>) {
    match n {
        2 => recon_n::<4>(p, x, y, coef, tx_type, lossless, eob, avx2),
        3 => recon_n::<8>(p, x, y, coef, tx_type, lossless, eob, avx2),
        4 => recon_n::<16>(p, x, y, coef, tx_type, lossless, eob, avx2),
        _ => recon_n::<32>(p, x, y, coef, tx_type, lossless, eob, avx2),
    }
}

#[allow(clippy::too_many_arguments)]
fn recon_n<const N: usize>(p: &mut Plane, x: usize, y: usize, coef: &mut [i32; 1024], tx_type: u8, lossless: bool, eob: usize, avx2: Option<Avx2>) {
    let shift = match N {
        4 => 4,
        8 => 5,
        _ => 6,
    };
    let stride = p.stride;
    let Some(dst) = p.data.get_mut(y * stride + x..) else { return };
    if (N - 1) * stride + N > dst.len() {
        coef[..N * N].fill(0);
        return;
    }
    if lossless && N == 4 {
        let mut rows = [[0i32; 4]; 4];
        for (i, r) in rows.iter_mut().enumerate() {
            r.copy_from_slice(&coef[i * 4..i * 4 + 4]);
            wht(r, 2);
        }
        coef[..16].fill(0);
        for j in 0..4 {
            let mut c = [rows[0][j], rows[1][j], rows[2][j], rows[3][j]];
            wht(&mut c, 0);
            for i in 0..4 {
                let o = i * stride + j;
                dst[o] = clip1(i32::from(dst[o]) + c[i]);
            }
        }
        return;
    }
    if eob == 1 && tx_type == DCT_DCT {
        let r = |v: i64| ((v + (1 << 13)) >> 14) as i32;
        let a = r(i64::from(coef[0]) * 11585);
        let v = round2(r(i64::from(a) * 11585), shift);
        coef[0] = 0;
        if let Some(a) = avx2
            && add_const(a, dst, stride, N, v)
        {
            return;
        }
        for i in 0..N {
            for px in &mut dst[i * stride..i * stride + N] {
                *px = clip1(i32::from(*px) + v);
            }
        }
        return;
    }
    let row_dct = tx_type == DCT_DCT || tx_type == ADST_DCT;
    let col_dct = tx_type == DCT_DCT || tx_type == DCT_ADST;
    if let Some(a) = avx2
        && N >= 8
    {
        return recon_x8::<N>(a, dst, stride, coef, row_dct, col_dct, shift);
    }
    let mut m = [[0i32; N]; N];
    for (i, row) in m.iter_mut().enumerate() {
        let src = &mut coef[i * N..i * N + N];
        if src.iter().all(|&v| v == 0) {
            continue;
        }
        row.copy_from_slice(src);
        src.fill(0);
        tx1d(row, row_dct);
    }
    for j in 0..N {
        let mut col = [0i32; N];
        for i in 0..N {
            col[i] = m[i][j];
        }
        tx1d(&mut col, col_dct);
        for i in 0..N {
            let o = i * stride + j;
            dst[o] = clip1(i32::from(dst[o]) + round2(col[i], shift));
        }
    }
}

/// 1D de `N` puntos sobre ocho columnas con AVX2 (`m[k]` son los ocho valores de la posicion `k`).
fn tx_x8<const N: usize>(a: Avx2, m: &mut [[i32; 8]; N], dct: bool) {
    use crate::dsp::txfm_x8::*;
    let s: &mut [[i32; 8]] = m;
    match (s.len(), dct) {
        (8, true) => s.try_into().map_or((), |m| idct8_x8(a, m)),
        (8, false) => s.try_into().map_or((), |m| iadst8_x8(a, m)),
        (16, true) => s.try_into().map_or((), |m| idct16_x8(a, m)),
        (16, false) => s.try_into().map_or((), |m| iadst16_x8(a, m)),
        _ => s.try_into().map_or((), |m| idct32_x8(a, m)),
    }
}

/// [`recon_n`] con AVX2 para 8x8 o mas: filas de ocho en ocho y columnas de ocho en ocho, con
/// los grupos de filas a cero saltados (su transformada es cero).
fn recon_x8<const N: usize>(a: Avx2, dst: &mut [u8], stride: usize, coef: &mut [i32; 1024], row_dct: bool, col_dct: bool, shift: u32) {
    // `t[g][k][l]`: valor `k` de la fila `8g + l` tras la transformada de filas.
    let mut t = [[[0i32; 8]; N]; 4];
    let groups = N / 8;
    for g in 0..groups.min(4) {
        let rows = &mut coef[g * 8 * N..(g + 1) * 8 * N];
        if rows.iter().all(|&v| v == 0) {
            continue;
        }
        let tg = &mut t[g];
        for l in 0..8 {
            for k in 0..N {
                tg[k][l] = rows[l * N + k];
            }
        }
        rows.fill(0);
        tx_x8(a, tg, row_dct);
    }
    for h in 0..groups {
        // `u[k][l]`: fila `k`, columna `8h + l`.
        let mut u = [[0i32; 8]; N];
        for k in 0..N {
            for l in 0..8 {
                u[k][l] = t[k / 8][8 * h + l][k % 8];
            }
        }
        tx_x8(a, &mut u, col_dct);
        if add_residual8(a, &mut dst[8 * h..], stride, &u, shift) {
            continue;
        }
        for (k, row) in u.iter().enumerate() {
            let d = &mut dst[k * stride + 8 * h..k * stride + 8 * h + 8];
            for l in 0..8 {
                d[l] = clip1(i32::from(d[l]) + round2(row[l], shift));
            }
        }
    }
}
