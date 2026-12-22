//! Transformada inversa de Vorbis (MDCT de `n` muestras, `n/2` coeficientes) por una DCT-IV de
//! `n/2` puntos hecha con una FFT compleja de `n/4`.
//!
//! `y[i] = sum_k X[k] cos(2 pi / n (i + 1/2 + n/4)(k + 1/2))`. La DCT-IV
//! `u[j] = sum_k X[k] cos(pi / M (j + 1/2)(k + 1/2))` (`M = n/2`) da `y` por simetria:
//! `y[i] = u[i + M/2]`, `-u[3M/2 - 1 - i]` y `-u[i - 3M/2]` en cada cuarto. Y la DCT-IV, con
//! `z[m] = X[2m] + i X[M-1-2m]`: `T = e^{-i pi (p + 1/4)/M} FFT(z[m] e^{-i pi m / M})[p]`,
//! `u[2p] = Re T[p]` y `u[M-1-2p] = -Im T[p]`.

use std::f64::consts::PI;

pub(super) struct Mdct {
    n: usize,
    /// Giro previo `e^{-i pi m/M}` y posterior `e^{-i pi (p + 1/4)/M}`.
    pre: Vec<(f32, f32)>,
    post: Vec<(f32, f32)>,
    /// Giros de la FFT por etapa, seguidos (los `len / 2` de la etapa de `len`:
    /// `e^{-2 pi i j / len}`), en coseno y seno, e inversion de bits.
    tw_c: Vec<f32>,
    tw_s: Vec<f32>,
    rev: Vec<u32>,
}

impl Mdct {
    pub(super) fn new(n: usize) -> Mdct {
        let m = n / 2;
        let k = n / 4;
        let e = |a: f64| (a.cos() as f32, a.sin() as f32);
        let bits = k.trailing_zeros();
        // Los mismos valores que `e^{-2 pi i (j * k / len) / k}`, en el orden en que se usan.
        let roots: Vec<(f32, f32)> = (0..k / 2).map(|i| e(-2.0 * PI * i as f64 / k as f64)).collect();
        let mut tw = Vec::with_capacity(k);
        let mut len = 2;
        while len <= k {
            tw.extend((0..len / 2).map(|j| roots[j * (k / len)]));
            len *= 2;
        }
        Mdct {
            n,
            pre: (0..k).map(|i| e(-PI * i as f64 / m as f64)).collect(),
            post: (0..k).map(|p| e(-PI * (p as f64 + 0.25) / m as f64)).collect(),
            tw_c: tw.iter().map(|t| t.0).collect(),
            tw_s: tw.iter().map(|t| t.1).collect(),
            rev: (0..k as u32).map(|i| if bits == 0 { 0 } else { i.reverse_bits() >> (32 - bits) }).collect(),
        }
    }

    /// `v[..n/2]` son los coeficientes; deja las `n` muestras en `v[..n]`.
    pub(super) fn inverse(&self, v: &mut [f32], n: usize, scratch: &mut Vec<f32>) {
        debug_assert_eq!(n, self.n);
        let m = n / 2;
        let k = n / 4;
        scratch.clear();
        scratch.resize(2 * k, 0.0);
        let (re, im) = scratch.split_at_mut(k);
        for i in 0..k {
            let (a, b) = (v[2 * i], v[m - 1 - 2 * i]);
            let (c, s) = self.pre[i];
            let j = self.rev[i] as usize;
            re[j] = a * c - b * s;
            im[j] = a * s + b * c;
        }
        // FFT de base 2 sobre el orden de bits invertido: en cada bloque, las mitades y los giros
        // de la etapa son seguidos.
        let mut len = 2;
        let mut off = 0;
        while len <= k {
            let h = len / 2;
            let (tc, ts) = (&self.tw_c[off..off + h], &self.tw_s[off..off + h]);
            match h {
                // Las etapas cortas, con el tamano fijo en el tipo: sin bucles de uno, dos o cuatro.
                1 => small_stage::<1, 2>(re, im, tc, ts),
                2 => small_stage::<2, 4>(re, im, tc, ts),
                4 => small_stage::<4, 8>(re, im, tc, ts),
                _ => {
                    for (br, bi) in re.chunks_exact_mut(len).zip(im.chunks_exact_mut(len)) {
                        let (xr, yr) = br.split_at_mut(h);
                        let (xi, yi) = bi.split_at_mut(h);
                        // De ocho en ocho (las mismas operaciones, en vectores).
                        let it = xr
                            .as_chunks_mut::<8>()
                            .0
                            .iter_mut()
                            .zip(yr.as_chunks_mut::<8>().0)
                            .zip(xi.as_chunks_mut::<8>().0.iter_mut().zip(yi.as_chunks_mut::<8>().0));
                        for (((xr, yr), (xi, yi)), (c, s)) in it.zip(tc.as_chunks::<8>().0.iter().zip(ts.as_chunks::<8>().0)) {
                            butterflies(xr, yr, xi, yi, c, s);
                        }
                    }
                }
            }
            off += h;
            len *= 2;
        }
        // u en v[n/2..n] (fuera de lo que queda por leer), y luego el despliegue en v[..n].
        let (lo, hi) = v[..n].split_at_mut(m);
        for p in 0..k {
            let (c, s) = self.post[p];
            let tr = re[p] * c - im[p] * s;
            let ti = re[p] * s + im[p] * c;
            hi[2 * p] = tr;
            hi[m - 1 - 2 * p] = -ti;
        }
        let u = &*hi;
        // y[i] = u[i + m/2] en [0, m/2) y -u[3m/2 - 1 - i] en [m/2, m).
        let (l0, l1) = lo.split_at_mut(m / 2);
        l0.copy_from_slice(&u[m / 2..]);
        for (y, &x) in l1.iter_mut().zip(u[m / 2..].iter().rev()) {
            *y = -x;
        }
        // La segunda mitad depende de u, que esta en hi: se calcula en sitio con cuidado.
        // y[i] para i en [m, 3m/2): -u[3m/2-1-i]; para i en [3m/2, 2m): -u[i-3m/2].
        let mut tmp = std::mem::take(scratch);
        tmp.clear();
        // Solo hace falta la primera mitad de u.
        tmp.extend_from_slice(&u[..m / 2]);
        let (h0, h1) = hi.split_at_mut(m / 2);
        for (y, &x) in h0.iter_mut().zip(tmp.iter().rev()) {
            *y = -x;
        }
        for (y, &x) in h1.iter_mut().zip(&tmp) {
            *y = -x;
        }
        *scratch = tmp;
    }
}

/// Mariposas de base 2: `t = y * (c + i s)`, `y = x - t`, `x = x + t`.
#[inline(always)]
fn butterflies(xr: &mut [f32], yr: &mut [f32], xi: &mut [f32], yi: &mut [f32], c: &[f32], s: &[f32]) {
    for j in 0..xr.len().min(yr.len()).min(xi.len()).min(yi.len()).min(c.len()).min(s.len()) {
        let tr = yr[j] * c[j] - yi[j] * s[j];
        let ti = yr[j] * s[j] + yi[j] * c[j];
        yr[j] = xr[j] - tr;
        yi[j] = xi[j] - ti;
        xr[j] += tr;
        xi[j] += ti;
    }
}

/// Una etapa de mariposas de `H` (bloques de `L = 2H`).
#[inline(always)]
fn small_stage<const H: usize, const L: usize>(re: &mut [f32], im: &mut [f32], tc: &[f32], ts: &[f32]) {
    let (Some(c), Some(s)) = (tc.first_chunk::<H>(), ts.first_chunk::<H>()) else { return };
    for (br, bi) in re.as_chunks_mut::<L>().0.iter_mut().zip(im.as_chunks_mut::<L>().0) {
        for j in 0..H {
            let tr = br[H + j] * c[j] - bi[H + j] * s[j];
            let ti = br[H + j] * s[j] + bi[H + j] * c[j];
            br[H + j] = br[j] - tr;
            bi[H + j] = bi[j] - ti;
            br[j] += tr;
            bi[j] += ti;
        }
    }
}
