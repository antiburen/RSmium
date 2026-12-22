//! Banco de filtros de sintesis polifasico (ISO/IEC 11172-3, 2.4.3.2 y figura A.2): de 32
//! subbandas a 32 muestras por intervalo. La matriz de 64 x 32 se calcula con una DCT rapida de 32.
use super::tables::SYNTH_WINDOW;
use std::f64::consts::PI;
use std::sync::OnceLock;

struct Tables {
    /// Factores de las mitades impares de la DCT rapida: `1 / (2 cos((2k + 1) pi / 2n))` para
    /// `n` = 32, 16, 8, 4 y 2, uno tras otro.
    lee: [f32; 31],
    /// `D[i]`, 512.
    d: Vec<f32>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut lee = [0f32; 31];
        let mut at = 0;
        for n in [32usize, 16, 8, 4, 2] {
            for k in 0..n / 2 {
                lee[at + k] = (0.5 / ((2 * k + 1) as f64 * PI / (2 * n) as f64).cos()) as f32;
            }
            at += n / 2;
        }
        let d = (0..512)
            .map(|i| {
                let v = if i <= 256 {
                    SYNTH_WINDOW[i]
                } else if i % 64 == 0 {
                    SYNTH_WINDOW[512 - i]
                } else {
                    -SYNTH_WINDOW[512 - i]
                };
                v as f32 / 65536.0
            })
            .collect();
        Tables { lee, d }
    })
}

/// DCT-II sin normalizar, `X[m] = sum x[k] cos(m (2k + 1) pi / 2n)`, por el metodo de Lee: la mitad
/// par sale de la DCT de `x[k] + x[n-1-k]` y la impar de la de `(x[k] - x[n-1-k]) / (2 cos(...))`.
/// `lee` son los factores de este tamano y los de los menores.
macro_rules! dct {
    ($name:ident, $n:literal, $half:ident) => {
        fn $name(x: &[f32; $n], lee: &[f32]) -> [f32; $n] {
            const H: usize = $n / 2;
            let mut g = [0f32; H];
            let mut h = [0f32; H];
            for k in 0..H {
                g[k] = x[k] + x[$n - 1 - k];
                h[k] = (x[k] - x[$n - 1 - k]) * lee[k];
            }
            let g = $half(&g, &lee[H..]);
            let h = $half(&h, &lee[H..]);
            let mut out = [0f32; $n];
            for m in 0..H {
                out[2 * m] = g[m];
                out[2 * m + 1] = h[m] + if m + 1 < H { h[m + 1] } else { 0.0 };
            }
            out
        }
    };
}

fn dct1(x: &[f32; 1], _: &[f32]) -> [f32; 1] {
    *x
}
dct!(dct2, 2, dct1);
dct!(dct4, 4, dct2);
dct!(dct8, 8, dct4);
dct!(dct16, 16, dct8);
dct!(dct32, 32, dct16);

/// `V[i] = sum N[i][k] s[k]` con `N[i][k] = cos((16 + i)(2k + 1) pi / 64)` (la matriz de la norma)
/// a partir de la DCT de 32: `X[m]` cambia de signo con `64 - m` y con `m - 64`, y `X[32] = 0`.
fn matrix(s: &[f32; 32], lee: &[f32; 31], v: &mut [f32; 64]) {
    let c = dct32(s, lee);
    for i in 0..16 {
        v[i] = c[16 + i];
        v[48 + i] = -c[i];
    }
    v[16] = 0.0;
    for i in 17..48 {
        v[i] = -c[48 - i];
    }
}

/// La matriz de la norma tal cual, para las pruebas.
#[cfg(test)]
pub(super) fn matrix_by_definition(s: &[f32; 32]) -> [f32; 64] {
    std::array::from_fn(|i| (0..32).map(|k| (((16 + i) * (2 * k + 1)) as f64 * PI / 64.0).cos() as f32 * s[k]).sum())
}

#[cfg(test)]
pub(super) fn matrix_fast(s: &[f32; 32]) -> [f32; 64] {
    let mut v = [0f32; 64];
    matrix(s, &tables().lee, &mut v);
    v
}

/// La ventana `D` de la norma (512 valores).
#[cfg(test)]
pub(super) fn window() -> &'static [f32] {
    &tables().d
}

/// Estado de un canal: el vector `V` de los ultimos 16 intervalos, dos veces seguidas (cada valor
/// en `p` y en `p + 1024`) para leer las ventanas sin dar la vuelta.
pub(super) struct Synth {
    v: Box<[f32; 2048]>,
    /// Donde empieza `V` (se desplaza 64 por intervalo).
    at: usize,
}

impl Synth {
    pub(super) fn new() -> Synth {
        Synth { v: Box::new([0.0; 2048]), at: 0 }
    }

    /// 32 muestras de las subbandas `s` (una por subbanda) a `out[k * stride]`.
    pub(super) fn step(&mut self, s: &[f32; 32], out: &mut [f32], stride: usize) {
        let t = tables();
        self.at = (self.at + 1024 - 64) % 1024;
        let mut v = [0f32; 64];
        matrix(s, &t.lee, &mut v);
        // `at` es multiplo de 64: los 64 valores caben sin dar la vuelta.
        self.v[self.at..self.at + 64].copy_from_slice(&v);
        self.v[self.at + 1024..self.at + 1088].copy_from_slice(&v);
        let mut acc = [0f32; 32];
        for i in 0..8 {
            // U[64i + j] = V[128i + j], U[64i + 32 + j] = V[128i + 96 + j].
            let a = &self.v[self.at + 128 * i..][..32];
            let b = &self.v[self.at + 128 * i + 96..][..32];
            let da = &t.d[64 * i..][..32];
            let db = &t.d[64 * i + 32..][..32];
            for j in 0..32 {
                acc[j] += a[j] * da[j];
                acc[j] += b[j] * db[j];
            }
        }
        for (j, a) in acc.iter().enumerate() {
            out[j * stride] = *a;
        }
    }
}
