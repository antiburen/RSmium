//! Banco de filtros de sintesis polifasico (ISO/IEC 11172-3, 2.4.3.2 y figura A.2): de 32
//! subbandas a 32 muestras por intervalo.
use super::tables::SYNTH_WINDOW;
use std::f64::consts::PI;
use std::sync::OnceLock;

struct Tables {
    /// `N[i][k] = cos((16 + i)(2k + 1) pi / 64)`, 64 x 32.
    n: Vec<f32>,
    /// `D[i]`, 512.
    d: Vec<f32>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let n = (0..64).flat_map(|i| (0..32).map(move |k| (((16 + i) * (2 * k + 1)) as f64 * PI / 64.0).cos() as f32)).collect();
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
        Tables { n, d }
    })
}

/// La ventana `D` de la norma (512 valores).
#[cfg(test)]
pub(super) fn window() -> &'static [f32] {
    &tables().d
}

/// Estado de un canal: el vector `V` de los ultimos 16 intervalos.
pub(super) struct Synth {
    v: Box<[f32; 1024]>,
    /// Donde empieza `V` (se desplaza 64 por intervalo).
    at: usize,
}

impl Synth {
    pub(super) fn new() -> Synth {
        Synth { v: Box::new([0.0; 1024]), at: 0 }
    }

    /// 32 muestras de las subbandas `s` (una por subbanda) a `out[k * stride]`.
    pub(super) fn step(&mut self, s: &[f32; 32], out: &mut [f32], stride: usize) {
        let t = tables();
        self.at = (self.at + 1024 - 64) % 1024;
        for i in 0..64 {
            let row = &t.n[i * 32..i * 32 + 32];
            self.v[(self.at + i) % 1024] = row.iter().zip(s).map(|(a, b)| a * b).sum();
        }
        for j in 0..32 {
            let mut acc = 0f32;
            for i in 0..8 {
                // U[64i + j] = V[128i + j], U[64i + 32 + j] = V[128i + 96 + j].
                let a = 64 * i + j;
                let b = 64 * i + 32 + j;
                acc += self.v[(self.at + 128 * i + j) % 1024] * t.d[a];
                acc += self.v[(self.at + 128 * i + 96 + j) % 1024] * t.d[b];
            }
            out[j * stride] = acc;
        }
    }
}
