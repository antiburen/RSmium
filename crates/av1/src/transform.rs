//! Transformadas inversas (seccion 7.13): DCT de 4 a 64, ADST de 4 a 16, identidad y
//! Walsh-Hadamard, y el proceso 2D con sus desplazamientos y recortes.

use crate::consts::*;
use crate::tables::*;

const SINPI_1_9: i64 = 1321;
const SINPI_2_9: i64 = 2482;
const SINPI_3_9: i64 = 3344;
const SINPI_4_9: i64 = 3803;

#[inline(always)]
fn round2(x: i64, n: u32) -> i64 {
    if n == 0 { x } else { (x + (1 << (n - 1))) >> n }
}

#[inline(always)]
fn brev(bits: u32, x: usize) -> usize {
    let mut t = 0;
    for i in 0..bits {
        let bit = (x >> i) & 1;
        t += bit << (bits - 1 - i);
    }
    t
}

#[inline(always)]
fn cos128(angle: i32) -> i64 {
    let a = (angle & 255) as usize;
    let v = if a <= 64 {
        COS128_LOOKUP[a]
    } else if a <= 128 {
        -COS128_LOOKUP[128 - a]
    } else if a <= 192 {
        -COS128_LOOKUP[a - 128]
    } else {
        COS128_LOOKUP[256 - a]
    };
    i64::from(v)
}

#[inline(always)]
fn sin128(angle: i32) -> i64 {
    cos128(angle - 64)
}

struct T {
    t: [i64; 64],
    r: u32,
}

impl T {
    /// Rotacion `B( a, b, angle, flip )`.
    #[inline(always)]
    fn b(&mut self, a: usize, b: usize, angle: i32, flip: bool) {
        let x = self.t[a] * cos128(angle) - self.t[b] * sin128(angle);
        let y = self.t[a] * sin128(angle) + self.t[b] * cos128(angle);
        self.t[a] = round2(x, 12);
        self.t[b] = round2(y, 12);
        if flip {
            self.t.swap(a, b);
        }
    }

    /// Hadamard `H( a, b, flip )` con recorte a `r` bits.
    #[inline(always)]
    fn h(&mut self, a: usize, b: usize, flip: bool) {
        let (a, b) = if flip { (b, a) } else { (a, b) };
        let x = self.t[a];
        let y = self.t[b];
        let lo = -(1i64 << (self.r - 1));
        let hi = (1i64 << (self.r - 1)) - 1;
        self.t[a] = (x + y).clamp(lo, hi);
        self.t[b] = (x - y).clamp(lo, hi);
    }

    /// DCT de `2^n` puntos, con `n` constante para que los angulos y los indices se resuelvan al
    /// compilar.
    fn dct(&mut self, n: u32) {
        match n {
            2 => self.dct_n::<2>(),
            3 => self.dct_n::<3>(),
            4 => self.dct_n::<4>(),
            5 => self.dct_n::<5>(),
            _ => self.dct_n::<6>(),
        }
    }

    #[inline(always)]
    fn dct_n<const N: u32>(&mut self) {
        let n = N;
        let n0 = 1usize << n;
        // La inversion de bits es su propia inversa: se permuta con intercambios, sin copia.
        for i in 0..n0 {
            let k = brev(n, i);
            if i < k {
                self.t.swap(i, k);
            }
        }
        let bi = |i: usize, bits: u32| brev(bits, i) as i32;
        if n == 6 {
            for i in 0..16 {
                self.b(32 + i, 63 - i, 63 - 4 * bi(i, 4), false);
            }
        }
        if n >= 5 {
            for i in 0..8 {
                self.b(16 + i, 31 - i, 6 + (bi(7 - i, 3) << 3), false);
            }
        }
        if n == 6 {
            for i in 0..16 {
                self.h(32 + i * 2, 33 + i * 2, i & 1 == 1);
            }
        }
        if n >= 4 {
            for i in 0..4 {
                self.b(8 + i, 15 - i, 12 + (bi(3 - i, 2) << 4), false);
            }
        }
        if n >= 5 {
            for i in 0..8 {
                self.h(16 + 2 * i, 17 + 2 * i, i & 1 == 1);
            }
        }
        if n == 6 {
            for i in 0..4 {
                for j in 0..2 {
                    self.b(62 - i * 4 - j, 33 + i * 4 + j, 60 - 16 * bi(i, 2) + 64 * j as i32, true);
                }
            }
        }
        if n >= 3 {
            for i in 0..2 {
                self.b(4 + i, 7 - i, 56 - 32 * i as i32, false);
            }
        }
        if n >= 4 {
            for i in 0..4 {
                self.h(8 + 2 * i, 9 + 2 * i, i & 1 == 1);
            }
        }
        if n >= 5 {
            for i in 0..2 {
                for j in 0..2 {
                    self.b(30 - 4 * i - j, 17 + 4 * i + j, 24 + ((j as i32) << 6) + ((1 - i as i32) << 5), true);
                }
            }
        }
        if n == 6 {
            for i in 0..8 {
                for j in 0..2 {
                    self.h(32 + i * 4 + j, 35 + i * 4 - j, i & 1 == 1);
                }
            }
        }
        for i in 0..2 {
            self.b(2 * i, 2 * i + 1, 32 + 16 * i as i32, i == 0);
        }
        if n >= 3 {
            for i in 0..2 {
                self.h(4 + 2 * i, 5 + 2 * i, i == 1);
            }
        }
        if n >= 4 {
            for i in 0..2 {
                self.b(14 - i, 9 + i, 48 + 64 * i as i32, true);
            }
        }
        if n >= 5 {
            for i in 0..4 {
                for j in 0..2 {
                    self.h(16 + 4 * i + j, 19 + 4 * i - j, i & 1 == 1);
                }
            }
        }
        if n == 6 {
            for i in 0..2 {
                for j in 0..4 {
                    self.b(61 - i * 8 - j, 34 + i * 8 + j, 56 - i as i32 * 32 + (j as i32 >> 1) * 64, true);
                }
            }
        }
        for i in 0..2 {
            self.h(i, 3 - i, false);
        }
        if n >= 3 {
            self.b(6, 5, 32, true);
        }
        if n >= 4 {
            for i in 0..2 {
                for j in 0..2 {
                    self.h(8 + 4 * i + j, 11 + 4 * i - j, i == 1);
                }
            }
        }
        if n >= 5 {
            for i in 0..4 {
                self.b(29 - i, 18 + i, 48 + (i as i32 >> 1) * 64, true);
            }
        }
        if n == 6 {
            for i in 0..4 {
                for j in 0..4 {
                    self.h(32 + 8 * i + j, 39 + 8 * i - j, i & 1 == 1);
                }
            }
        }
        if n >= 3 {
            for i in 0..4 {
                self.h(i, 7 - i, false);
            }
        }
        if n >= 4 {
            for i in 0..2 {
                self.b(13 - i, 10 + i, 32, true);
            }
        }
        if n >= 5 {
            for i in 0..2 {
                for j in 0..4 {
                    self.h(16 + i * 8 + j, 23 + i * 8 - j, i == 1);
                }
            }
        }
        if n == 6 {
            for i in 0..8 {
                self.b(59 - i, 36 + i, if i < 4 { 48 } else { 112 }, true);
            }
        }
        if n >= 4 {
            for i in 0..8 {
                self.h(i, 15 - i, false);
            }
        }
        if n >= 5 {
            for i in 0..4 {
                self.b(27 - i, 20 + i, 32, true);
            }
        }
        if n == 6 {
            for i in 0..8 {
                self.h(32 + i, 47 - i, false);
                self.h(48 + i, 63 - i, true);
            }
        }
        if n >= 5 {
            for i in 0..16 {
                self.h(i, 31 - i, false);
            }
        }
        if n == 6 {
            for i in 0..8 {
                self.b(55 - i, 40 + i, 32, true);
            }
        }
        if n == 6 {
            for i in 0..32 {
                self.h(i, 63 - i, false);
            }
        }
    }

    fn adst_in_perm(&mut self, n: u32) {
        let n0 = 1usize << n;
        let mut copy = [0; 16];
        copy.copy_from_slice(&self.t[..16]);
        for i in 0..n0 {
            let idx = if i & 1 == 1 { i - 1 } else { n0 - i - 1 };
            self.t[i] = copy[idx];
        }
    }

    fn adst_out_perm(&mut self, n: u32) {
        let n0 = 1usize << n;
        let mut copy = [0; 16];
        copy.copy_from_slice(&self.t[..16]);
        for i in 0..n0 {
            let a = (i >> 3) & 1;
            let b = ((i >> 2) & 1) ^ ((i >> 3) & 1);
            let c = ((i >> 1) & 1) ^ ((i >> 2) & 1);
            let d = (i & 1) ^ ((i >> 1) & 1);
            let idx = ((d << 3) | (c << 2) | (b << 1) | a) >> (4 - n);
            self.t[i] = if i & 1 == 1 { -copy[idx] } else { copy[idx] };
        }
    }

    fn adst4(&mut self) {
        let t = &mut self.t;
        let mut s = [0i64; 7];
        s[0] = SINPI_1_9 * t[0];
        s[1] = SINPI_2_9 * t[0];
        s[2] = SINPI_3_9 * t[1];
        s[3] = SINPI_4_9 * t[2];
        s[4] = SINPI_1_9 * t[2];
        s[5] = SINPI_2_9 * t[3];
        s[6] = SINPI_4_9 * t[3];
        let a7 = t[0] - t[2];
        let b7 = a7 + t[3];
        s[0] += s[3];
        s[1] -= s[4];
        s[3] = s[2];
        s[2] = SINPI_3_9 * b7;
        s[0] += s[5];
        s[1] -= s[6];
        let x0 = s[0] + s[3];
        let x1 = s[1] + s[3];
        let x2 = s[2];
        let x3 = s[0] + s[1] - s[3];
        t[0] = round2(x0, 12);
        t[1] = round2(x1, 12);
        t[2] = round2(x2, 12);
        t[3] = round2(x3, 12);
    }

    fn adst8(&mut self) {
        self.adst_in_perm(3);
        for i in 0..4 {
            self.b(2 * i, 2 * i + 1, 60 - 16 * i as i32, true);
        }
        for i in 0..4 {
            self.h(i, 4 + i, false);
        }
        for i in 0..2 {
            self.b(4 + 3 * i, 5 + i, 48 - 32 * i as i32, true);
        }
        for i in 0..2 {
            for j in 0..2 {
                self.h(4 * j + i, 2 + 4 * j + i, false);
            }
        }
        for i in 0..2 {
            self.b(2 + 4 * i, 3 + 4 * i, 32, true);
        }
        self.adst_out_perm(3);
    }

    fn adst16(&mut self) {
        self.adst_in_perm(4);
        for i in 0..8 {
            self.b(2 * i, 2 * i + 1, 62 - 8 * i as i32, true);
        }
        for i in 0..8 {
            self.h(i, 8 + i, false);
        }
        for i in 0..2 {
            self.b(8 + 2 * i, 9 + 2 * i, 56 - 32 * i as i32, true);
            self.b(13 + 2 * i, 12 + 2 * i, 8 + 32 * i as i32, true);
        }
        for i in 0..4 {
            for j in 0..2 {
                self.h(8 * j + i, 4 + 8 * j + i, false);
            }
        }
        for i in 0..2 {
            for j in 0..2 {
                self.b(4 + 8 * j + 3 * i, 5 + 8 * j + i, 48 - 32 * i as i32, true);
            }
        }
        for i in 0..2 {
            for j in 0..4 {
                self.h(4 * j + i, 2 + 4 * j + i, false);
            }
        }
        for i in 0..4 {
            self.b(2 + 4 * i, 3 + 4 * i, 32, true);
        }
        self.adst_out_perm(4);
    }

    fn adst(&mut self, n: u32) {
        match n {
            2 => self.adst4(),
            3 => self.adst8(),
            _ => self.adst16(),
        }
    }

    fn identity(&mut self, n: u32) {
        let n0 = 1usize << n;
        for v in self.t.iter_mut().take(n0) {
            *v = match n {
                2 => round2(*v * 5793, 12),
                3 => *v * 2,
                4 => round2(*v * 11586, 12),
                _ => *v * 4,
            };
        }
    }

    fn wht(&mut self, shift: u32) {
        let t = &mut self.t;
        let mut a = t[0] >> shift;
        let mut c = t[1] >> shift;
        let mut d = t[2] >> shift;
        let mut b = t[3] >> shift;
        a += c;
        d -= b;
        let e = (a - d) >> 1;
        b = e - b;
        c = e - c;
        a -= b;
        d += c;
        t[0] = a;
        t[1] = b;
        t[2] = c;
        t[3] = d;
    }
}

fn row_kind(t: usize) -> u8 {
    match t {
        DCT_DCT | ADST_DCT | FLIPADST_DCT | H_DCT => 0,
        DCT_ADST | ADST_ADST | DCT_FLIPADST | FLIPADST_FLIPADST | ADST_FLIPADST | FLIPADST_ADST | H_ADST | H_FLIPADST => 1,
        _ => 2,
    }
}

fn col_kind(t: usize) -> u8 {
    match t {
        DCT_DCT | DCT_ADST | DCT_FLIPADST | V_DCT => 0,
        ADST_DCT | ADST_ADST | FLIPADST_DCT | FLIPADST_FLIPADST | ADST_FLIPADST | FLIPADST_ADST | V_ADST | V_FLIPADST => 1,
        _ => 2,
    }
}

/// Proceso 2D: `buf` llega con los coeficientes descuantificados (`w * h`, solo los 32x32 de
/// arriba a la izquierda pueden ser distintos de cero, y de ellos solo las `rows` primeras filas)
/// y sale con el residuo.
pub(crate) fn inverse_2d(buf: &mut [i32], tx: usize, tx_type: usize, lossless: bool, bit_depth: u32, rows: usize) {
    let log2w = u32::from(TX_WIDTH_LOG2[tx]);
    let log2h = u32::from(TX_HEIGHT_LOG2[tx]);
    let w = 1usize << log2w;
    let h = 1usize << log2h;
    let row_shift = if lossless { 0 } else { u32::from(TRANSFORM_ROW_SHIFT[tx]) };
    let col_shift = if lossless { 0 } else { 4 };
    let row_range = bit_depth + 8;
    let col_range = (bit_depth + 6).max(16);
    let (rk, ck) = (row_kind(tx_type), col_kind(tx_type));
    let mut t = T { t: [0; 64], r: row_range };
    let col_lo = -(1i64 << (col_range - 1));
    let col_hi = (1i64 << (col_range - 1)) - 1;
    for i in 0..h {
        if i >= rows.min(32) {
            // Filas sin coeficientes: la transformada de ceros es cero.
            for j in 0..w {
                buf[i * w + j] = 0;
            }
            continue;
        }
        for j in 0..w {
            t.t[j] = if j < 32 { i64::from(buf[i * w + j]) } else { 0 };
        }
        if log2w.abs_diff(log2h) == 1 {
            for j in 0..w {
                t.t[j] = round2(t.t[j] * 2896, 12);
            }
        }
        t.r = row_range;
        if lossless {
            t.wht(2);
        } else if rk == 0 {
            t.dct(log2w);
        } else if rk == 1 {
            t.adst(log2w);
        } else {
            t.identity(log2w);
        }
        for j in 0..w {
            buf[i * w + j] = round2(t.t[j], row_shift).clamp(col_lo, col_hi) as i32;
        }
    }
    // Con una sola fila y constante (DCT con solo DC, lo mas comun), todas las columnas son iguales:
    // se transforma una y se copia.
    let flat = rows == 1 && buf[1..w].iter().all(|&v| v == buf[0]);
    for j in 0..w {
        if flat && j > 0 {
            for i in 0..h {
                buf[i * w + j] = buf[i * w];
            }
            continue;
        }
        for i in 0..h {
            t.t[i] = i64::from(buf[i * w + j]);
        }
        t.r = col_range;
        if lossless {
            t.wht(0);
        } else if ck == 0 {
            t.dct(log2h);
        } else if ck == 1 {
            t.adst(log2h);
        } else {
            t.identity(log2h);
        }
        for i in 0..h {
            buf[i * w + j] = round2(t.t[i], col_shift).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        }
    }
}
