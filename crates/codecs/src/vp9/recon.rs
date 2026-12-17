//! Prediccion intra (8.5.1), prediccion inter (8.5.2) y transformadas inversas (8.7) de VP9.

use super::frame::Plane;
use super::tables as t;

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

/// Bloque de prediccion inter (8.5.2.4) desde `refp` con posicion y paso en 1/16 de muestra.
/// `last_x` y `last_y` son la ultima muestra valida del plano de referencia.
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
    out: &mut [u16],
) {
    let filters = &t::SUBPEL_FILTERS[filter * 128..filter * 128 + 128];
    let ih = (((h as i32 - 1) * step_y + 15) >> 4) as usize + 8;
    let mut inter = [0u8; 330 * 64];
    let stride = refp.stride;
    let fast_x = step_x == 16 && (x >> 4) - 3 >= 0 && (x >> 4) + w as i32 + 4 <= last_x;
    for r in 0..ih {
        let ry = ((y >> 4) + r as i32 - 3).clamp(0, last_y) as usize;
        let row = &refp.data[ry * stride..];
        for c in 0..w {
            let p = x + step_x * c as i32;
            let f = &filters[((p & 15) as usize) * 8..((p & 15) as usize) * 8 + 8];
            let mut s = 0i32;
            if fast_x {
                let base = ((p >> 4) - 3) as usize;
                for k in 0..8 {
                    s += i32::from(f[k]) * i32::from(row[base + k]);
                }
            } else {
                for k in 0..8 {
                    let cx = ((p >> 4) + k as i32 - 3).clamp(0, last_x) as usize;
                    s += i32::from(f[k]) * i32::from(row[cx]);
                }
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
                s += i32::from(f[k]) * i32::from(inter[(base + k) * w + c]);
            }
            out[r * w + c] = u16::from(clip1(round2(s, 7)));
        }
    }
}

// ---------------------------------------------------------------------------------------
// Transformadas (8.7)

#[inline(always)]
fn cos64(angle: i32) -> i64 {
    let a2 = angle & 127;
    let v = if a2 <= 32 {
        t::COS64_LOOKUP[a2 as usize]
    } else if a2 <= 64 {
        -t::COS64_LOOKUP[(64 - a2) as usize]
    } else if a2 <= 96 {
        -t::COS64_LOOKUP[(a2 - 64) as usize]
    } else {
        t::COS64_LOOKUP[(128 - a2) as usize]
    };
    i64::from(v)
}

#[inline(always)]
fn sin64(angle: i32) -> i64 {
    cos64(angle - 32)
}

#[inline(always)]
fn round2_64(x: i64, n: u32) -> i32 {
    ((x + (1 << (n - 1))) >> n) as i32
}

fn brev(bits: u32, x: usize) -> usize {
    let mut t = 0;
    for i in 0..bits {
        t |= ((x >> i) & 1) << (bits - 1 - i);
    }
    t
}

struct Tx<'a> {
    t: &'a mut [i32],
    s: [i64; 32],
}

impl Tx<'_> {
    #[inline(always)]
    fn b(&mut self, a: usize, b: usize, angle: i32, flip: bool) {
        let ta = i64::from(self.t[a]);
        let tb = i64::from(self.t[b]);
        let x = ta * cos64(angle) - tb * sin64(angle);
        let y = ta * sin64(angle) + tb * cos64(angle);
        self.t[a] = round2_64(x, 14);
        self.t[b] = round2_64(y, 14);
        if flip {
            self.t.swap(a, b);
        }
    }

    #[inline(always)]
    fn h(&mut self, a: usize, b: usize, flip: bool) {
        let (a, b) = if flip { (b, a) } else { (a, b) };
        let x = self.t[a];
        let y = self.t[b];
        self.t[a] = x.wrapping_add(y);
        self.t[b] = x.wrapping_sub(y);
    }

    #[inline(always)]
    fn sb(&mut self, a: usize, b: usize, angle: i32, flip: bool) {
        let ta = i64::from(self.t[a]);
        let tb = i64::from(self.t[b]);
        self.s[a] = ta * cos64(angle) - tb * sin64(angle);
        self.s[b] = ta * sin64(angle) + tb * cos64(angle);
        if flip {
            self.s.swap(a, b);
        }
    }

    #[inline(always)]
    fn sh(&mut self, a: usize, b: usize) {
        let sa = self.s[a];
        let sb = self.s[b];
        self.t[a] = round2_64(sa + sb, 14);
        self.t[b] = round2_64(sa - sb, 14);
    }

    fn dct_permute(&mut self, n: u32) {
        let n0 = 1usize << n;
        let mut copy = [0i32; 32];
        copy[..n0].copy_from_slice(&self.t[..n0]);
        for i in 0..n0 {
            self.t[i] = copy[brev(n, i)];
        }
    }

    fn idct(&mut self, n: u32) {
        let n0 = 1usize << n;
        let n1 = n0 >> 1;
        let n2 = n0 >> 2;
        let n3 = n0 >> 3;
        let nn = n as usize;
        if n == 2 {
            self.b(0, 1, 16, true);
        } else {
            self.idct(n - 1);
        }
        for i in 0..n2 {
            self.b(n1 + i, n0 - 1 - i, 32 - brev(5, n1 + i) as i32, false);
        }
        if n >= 3 {
            for i in 0..n3 {
                for j in 0..2 {
                    self.h(n1 + 4 * i + 2 * j, n1 + 1 + 4 * i + 2 * j, j == 1);
                }
            }
        }
        if n == 5 {
            for i in 0..2 {
                for j in 0..2 {
                    self.b(n0 - nn + 3 - n2 * j - 4 * i, n1 + nn - 4 + n2 * j + 4 * i, 28 - 16 * i as i32 + 56 * j as i32, true);
                }
            }
            for i in 0..2 {
                for j in 0..4 {
                    self.h(n1 + n3 * j + i, n1 + n2 - 5 + n3 * j - i, j & 1 == 1);
                }
            }
        }
        if n >= 4 {
            for i in 0..=usize::from(n == 5) {
                for j in 0..2 {
                    self.b(n0 - nn + 2 - i - n2 * j, n1 + nn - 3 + i + n2 * j, 24 + 48 * j as i32, true);
                }
            }
            for i in 0..(2 * nn - 6) {
                for j in 0..2 {
                    self.h(n1 + n2 * j + i, n1 + n2 - 1 + n2 * j - i, j & 1 == 1);
                }
            }
        }
        if n >= 3 {
            for i in 0..n3 {
                self.b(n0 - n3 - 1 - i, n1 + n3 + i, 16, true);
            }
        }
        for i in 0..n1 {
            self.h(i, n0 - 1 - i, false);
        }
    }

    fn adst_in_permute(&mut self, n: u32) {
        let n0 = 1usize << n;
        let n1 = n0 >> 1;
        let mut copy = [0i32; 32];
        copy[..n0].copy_from_slice(&self.t[..n0]);
        for i in 0..n1 {
            self.t[2 * i] = copy[n0 - 1 - 2 * i];
            self.t[2 * i + 1] = copy[2 * i];
        }
    }

    fn adst_out_permute(&mut self, n: u32) {
        let mut copy = [0i32; 32];
        let n0 = 1usize << n;
        copy[..n0].copy_from_slice(&self.t[..n0]);
        if n == 4 {
            for a in 0..2 {
                for b in 0..2 {
                    for c in 0..2 {
                        for d in 0..2 {
                            self.t[8 * a + 4 * b + 2 * c + d] = copy[8 * (d ^ c) + 4 * (c ^ b) + 2 * (b ^ a) + a];
                        }
                    }
                }
            }
        } else {
            for a in 0..2 {
                for b in 0..2 {
                    for c in 0..2 {
                        self.t[4 * a + 2 * b + c] = copy[4 * (c ^ b) + 2 * (b ^ a) + a];
                    }
                }
            }
        }
    }

    fn adst4(&mut self) {
        const S1: i64 = 5283;
        const S2: i64 = 9929;
        const S3: i64 = 13377;
        const S4: i64 = 15212;
        let t0 = i64::from(self.t[0]);
        let t1 = i64::from(self.t[1]);
        let t2 = i64::from(self.t[2]);
        let t3 = i64::from(self.t[3]);
        let s0 = S1 * t0;
        let s1 = S2 * t0;
        let s2 = S3 * t1;
        let s3 = S4 * t2;
        let s4 = S1 * t2;
        let s5 = S2 * t3;
        let s6 = S4 * t3;
        let v = t0 - t2 + t3;
        let s7 = S3 * v;
        let x0 = s0 + s3 + s5;
        let x1 = s1 - s4 - s6;
        let x2 = s7;
        let x3 = s2;
        self.t[0] = round2_64(x0 + x3, 14);
        self.t[1] = round2_64(x1 + x3, 14);
        self.t[2] = round2_64(x2, 14);
        self.t[3] = round2_64(x0 + x1 - x3, 14);
    }

    fn adst8(&mut self) {
        self.adst_in_permute(3);
        for i in 0..4 {
            self.sb(2 * i, 1 + 2 * i, 30 - 8 * i as i32, true);
        }
        for i in 0..4 {
            self.sh(i, 4 + i);
        }
        for i in 0..2 {
            self.sb(4 + 3 * i, 5 + i, 24 - 16 * i as i32, true);
        }
        for i in 0..2 {
            self.sh(4 + i, 6 + i);
        }
        for i in 0..2 {
            self.h(i, 2 + i, false);
        }
        for i in 0..2 {
            self.b(2 + 4 * i, 3 + 4 * i, 16, true);
        }
        self.adst_out_permute(3);
        for i in 0..4 {
            self.t[1 + 2 * i] = -self.t[1 + 2 * i];
        }
    }

    fn adst16(&mut self) {
        self.adst_in_permute(4);
        for i in 0..8 {
            self.sb(2 * i, 1 + 2 * i, 31 - 4 * i as i32, true);
        }
        for i in 0..8 {
            self.sh(i, 8 + i);
        }
        for i in 0..4 {
            self.sb(8 + 2 * i, 9 + 2 * i, 28 - 16 * i as i32, true);
        }
        for i in 0..4 {
            self.sh(8 + i, 12 + i);
        }
        for i in 0..4 {
            self.h(i, 4 + i, false);
        }
        for i in 0..2 {
            for j in 0..2 {
                self.sb(4 + 8 * i + 3 * j, 5 + 8 * i + j, 24 - 16 * j as i32, true);
            }
        }
        for i in 0..2 {
            for j in 0..2 {
                self.sh(4 + 8 * j + i, 6 + 8 * j + i);
            }
        }
        for i in 0..2 {
            for j in 0..2 {
                self.h(8 * j + i, 2 + 8 * j + i, false);
            }
        }
        for i in 0..2 {
            for j in 0..2 {
                self.b(2 + 4 * j + 8 * i, 3 + 4 * j + 8 * i, 48 + 64 * (i ^ j) as i32, false);
            }
        }
        self.adst_out_permute(4);
        for i in 0..2 {
            for j in 0..2 {
                let k = 1 + 12 * j + 2 * i;
                self.t[k] = -self.t[k];
            }
        }
    }

    fn adst(&mut self, n: u32) {
        match n {
            2 => self.adst4(),
            3 => self.adst8(),
            _ => self.adst16(),
        }
    }

    fn wht(&mut self, shift: u32) {
        let mut a = self.t[0] >> shift;
        let mut c = self.t[1] >> shift;
        let mut d = self.t[2] >> shift;
        let mut b = self.t[3] >> shift;
        a += c;
        d -= b;
        let e = (a - d) >> 1;
        b = e - b;
        c = e - c;
        a -= b;
        d += c;
        self.t[0] = a;
        self.t[1] = b;
        self.t[2] = c;
        self.t[3] = d;
    }
}

/// Transformada inversa 2D (8.7.2) de `coef` (n0 x n0 por filas) y suma al destino.
pub fn reconstruct(p: &mut Plane, x: usize, y: usize, coef: &mut [i32], n: u32, tx_type: u8, lossless: bool) {
    let n0 = 1usize << n;
    let row_dct = tx_type == DCT_DCT || tx_type == ADST_DCT;
    let col_dct = tx_type == DCT_DCT || tx_type == DCT_ADST;
    let mut buf = [0i32; 32];
    for i in 0..n0 {
        buf[..n0].copy_from_slice(&coef[i * n0..i * n0 + n0]);
        let mut tx = Tx { t: &mut buf[..n0], s: [0; 32] };
        if lossless {
            tx.wht(2);
        } else if row_dct {
            tx.dct_permute(n);
            tx.idct(n);
        } else {
            tx.adst(n);
        }
        coef[i * n0..i * n0 + n0].copy_from_slice(&buf[..n0]);
    }
    let shift = (n + 2).min(6);
    for j in 0..n0 {
        for i in 0..n0 {
            buf[i] = coef[i * n0 + j];
        }
        let mut tx = Tx { t: &mut buf[..n0], s: [0; 32] };
        if lossless {
            tx.wht(0);
        } else if col_dct {
            tx.dct_permute(n);
            tx.idct(n);
        } else {
            tx.adst(n);
        }
        for i in 0..n0 {
            let v = if lossless { buf[i] } else { round2(buf[i], shift) };
            let o = (y + i) * p.stride + x + j;
            if o < p.data.len() {
                p.data[o] = clip1(i32::from(p.data[o]) + v);
            }
        }
    }
}
