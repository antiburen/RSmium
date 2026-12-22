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
    /// Giros de la FFT (`e^{-2 pi i k / K}`, `k < K/2`) e inversion de bits.
    roots: Vec<(f32, f32)>,
    rev: Vec<u32>,
}

impl Mdct {
    pub(super) fn new(n: usize) -> Mdct {
        let m = n / 2;
        let k = n / 4;
        let e = |a: f64| (a.cos() as f32, a.sin() as f32);
        let bits = k.trailing_zeros();
        Mdct {
            n,
            pre: (0..k).map(|i| e(-PI * i as f64 / m as f64)).collect(),
            post: (0..k).map(|p| e(-PI * (p as f64 + 0.25) / m as f64)).collect(),
            roots: (0..k / 2).map(|i| e(-2.0 * PI * i as f64 / k as f64)).collect(),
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
        // FFT de base 2 sobre el orden de bits invertido.
        let mut len = 2;
        while len <= k {
            let step = k / len;
            for start in (0..k).step_by(len) {
                for j in 0..len / 2 {
                    let (c, s) = self.roots[j * step];
                    let (x, y) = (start + j, start + j + len / 2);
                    let tr = re[y] * c - im[y] * s;
                    let ti = re[y] * s + im[y] * c;
                    re[y] = re[x] - tr;
                    im[y] = im[x] - ti;
                    re[x] += tr;
                    im[x] += ti;
                }
            }
            len *= 2;
        }
        // u en v[n/2..n] (fuera de lo que queda por leer), y luego el despliegue en v[..n].
        let (lo, hi) = v.split_at_mut(m);
        for p in 0..k {
            let (c, s) = self.post[p];
            let tr = re[p] * c - im[p] * s;
            let ti = re[p] * s + im[p] * c;
            hi[2 * p] = tr;
            hi[m - 1 - 2 * p] = -ti;
        }
        let u = &*hi;
        for (i, y) in lo.iter_mut().enumerate() {
            *y = if i < m / 2 { u[i + m / 2] } else { -u[3 * m / 2 - 1 - i] };
        }
        // La segunda mitad depende de u, que esta en hi: se calcula en sitio con cuidado.
        // y[i] para i en [m, 3m/2): -u[3m/2-1-i]; para i en [3m/2, 2m): -u[i-3m/2].
        let mut tmp = std::mem::take(scratch);
        tmp.clear();
        tmp.extend_from_slice(u);
        for i in m..n {
            hi[i - m] = if i < 3 * m / 2 { -tmp[3 * m / 2 - 1 - i] } else { -tmp[i - 3 * m / 2] };
        }
        *scratch = tmp;
    }
}
