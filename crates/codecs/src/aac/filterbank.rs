//! Banco de filtros (ISO/IEC 14496-3, 4.6.11): IMDCT de 2048 o 256 puntos, ventanas seno y KBD
//! y solapamiento entre bloques. Todo se calcula; no hay tablas copiadas.
//!
//! `x[n] = 2/N sum_k X[k] cos(2 pi / N (n + N/4 + 1/2)(k + 1/2))`, y ademas se divide por 32 768
//! (los coeficientes vienen en la escala de muestras de 16 bits). Se hace con una DCT-IV de `M =
//! N/2` puntos (`u[j] = sum_k X[k] cos(pi / M (j + 1/2)(k + 1/2))`) sobre una FFT compleja de
//! `M/2`: con `z[m] = (X[2m] + i X[M-1-2m]) e^{-i pi m / M}` y `T[p] = e^{-i pi (p + 1/4) / M}
//! FFT(z)[p]`, `u[2p] = Re T[p]` y `u[M-1-2p] = -Im T[p]`; `x` sale de `u` por simetria:
//! `x[n] = u[n + M/2]`, `-u[3M/2 - 1 - n]` y `-u[n - 3M/2]` en cada tramo.
use super::FRAME;
use super::ics::{EIGHT_SHORT, LONG_START, LONG_STOP, SHORT};
use std::f64::consts::PI;
use std::sync::OnceLock;

/// Donde empiezan las ventanas cortas dentro de un bloque: `(1024 - 128) / 2`.
const FLAT: usize = (FRAME - SHORT) / 2;

/// IMDCT de `2 m` muestras: giros previos y posteriores, y la FFT de `m / 2`.
struct Imdct {
    pre: Vec<(f32, f32)>,
    /// Ya multiplicados por la escala.
    post: Vec<(f32, f32)>,
    /// Giros de cada etapa de la FFT seguidos: los `h` de la etapa de mitad `h` empiezan en `h - 1`.
    cos: Vec<f32>,
    sin: Vec<f32>,
    rev: Vec<u16>,
}

impl Imdct {
    fn new(m: usize) -> Imdct {
        let k = m / 2;
        let turn = |a: f64, s: f64| ((a.cos() * s) as f32, (a.sin() * s) as f32);
        let scale = 1.0 / m as f64 / 32_768.0;
        let bits = k.trailing_zeros();
        let mut cos = Vec::with_capacity(k);
        let mut sin = Vec::with_capacity(k);
        let mut h = 1;
        while h < k {
            for j in 0..h {
                let (c, s) = turn(-PI * j as f64 / h as f64, 1.0);
                cos.push(c);
                sin.push(s);
            }
            h *= 2;
        }
        Imdct {
            pre: (0..k).map(|i| turn(-PI * i as f64 / m as f64, 1.0)).collect(),
            post: (0..k).map(|p| turn(-PI * (p as f64 + 0.25) / m as f64, scale)).collect(),
            cos,
            sin,
            rev: (0..k).map(|i| (i.reverse_bits() >> (usize::BITS - bits)) as u16).collect(),
        }
    }

    /// `spec` (`M` coeficientes) a `out` (`2 M` muestras, sin ventana). `M` es 1024 o 128.
    fn run(&self, spec: &[f32], out: &mut [f32]) {
        let k = self.pre.len();
        let m = 2 * k;
        let spec = &spec[..m];
        let (mut re, mut im, mut u) = ([0f32; FRAME / 2], [0f32; FRAME / 2], [0f32; FRAME]);
        let (re, im, u) = (&mut re[..k], &mut im[..k], &mut u[..m]);
        for i in 0..k {
            let (a, b) = (spec[2 * i], spec[m - 1 - 2 * i]);
            let (c, s) = self.pre[i];
            let j = usize::from(self.rev[i]);
            re[j] = a * c - b * s;
            im[j] = a * s + b * c;
        }
        let mut h = 1;
        while h < k {
            let (cos, sin) = (&self.cos[h - 1..2 * h - 1], &self.sin[h - 1..2 * h - 1]);
            for (re, im) in re.chunks_exact_mut(2 * h).zip(im.chunks_exact_mut(2 * h)) {
                let (ar, br) = re.split_at_mut(h);
                let (ai, bi) = im.split_at_mut(h);
                let (br, bi, ai) = (&mut br[..h], &mut bi[..h], &mut ai[..h]);
                for j in 0..h {
                    let tr = br[j] * cos[j] - bi[j] * sin[j];
                    let ti = br[j] * sin[j] + bi[j] * cos[j];
                    br[j] = ar[j] - tr;
                    bi[j] = ai[j] - ti;
                    ar[j] += tr;
                    ai[j] += ti;
                }
            }
            h *= 2;
        }
        for p in 0..k {
            let (c, s) = self.post[p];
            u[2 * p] = re[p] * c - im[p] * s;
            u[m - 1 - 2 * p] = -(re[p] * s + im[p] * c);
        }
        let out = &mut out[..2 * m];
        let (first, rest) = out.split_at_mut(k);
        let (middle, last) = rest.split_at_mut(2 * k);
        first.copy_from_slice(&u[k..]);
        for (o, v) in middle.iter_mut().zip(u.iter().rev()) {
            *o = -v;
        }
        for (o, v) in last[..k].iter_mut().zip(&u[..k]) {
            *o = -v;
        }
    }
}

/// Zeroth order modified Bessel function of the first kind, by its series.
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    let y = x * x / 4.0;
    for k in 1..64 {
        term *= y / f64::from(k * k);
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

/// Mitad izquierda de la ventana de Kaiser-Bessel derivada de `2 n` muestras.
fn kbd(n: usize, alpha: f64) -> Vec<f32> {
    let quarter = n as f64 / 2.0;
    let kernel: Vec<f64> = (0..=n)
        .map(|i| {
            let t = (i as f64 - quarter) / quarter;
            bessel_i0(PI * alpha * (1.0 - t * t).max(0.0).sqrt())
        })
        .collect();
    let total: f64 = kernel.iter().sum();
    let mut acc = 0.0;
    kernel[..n]
        .iter()
        .map(|w| {
            acc += w;
            (acc / total).sqrt() as f32
        })
        .collect()
}

/// Mitad izquierda de la ventana seno de `2 n` muestras.
fn sine(n: usize) -> Vec<f32> {
    (0..n).map(|i| (PI / (2 * n) as f64 * (i as f64 + 0.5)).sin() as f32).collect()
}

struct Tables {
    long: Imdct,
    short: Imdct,
    /// Por `window_shape`: seno y KBD.
    long_window: [Vec<f32>; 2],
    short_window: [Vec<f32>; 2],
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| Tables {
        long: Imdct::new(FRAME),
        short: Imdct::new(SHORT),
        long_window: [sine(FRAME), kbd(FRAME, 4.0)],
        short_window: [sine(SHORT), kbd(SHORT, 6.0)],
    })
}

/// `out[i] = x[i] * w[i] + add[i]`.
fn rise(out: &mut [f32], x: &[f32], w: &[f32], add: &[f32]) {
    for (((o, x), w), a) in out.iter_mut().zip(x).zip(w).zip(add) {
        *o = x * w + a;
    }
}

/// `out[i] = x[i] * w[n - 1 - i]`: la mitad derecha es la izquierda al reves.
fn fall(out: &mut [f32], x: &[f32], w: &[f32]) {
    for ((o, x), w) in out.iter_mut().zip(x).zip(w.iter().rev()) {
        *o = x * w;
    }
}

/// Un bloque: de los coeficientes a las 1024 muestras de salida, solapando con `overlap` (que
/// queda para el siguiente). La mitad izquierda usa la forma de ventana del bloque anterior.
pub(super) fn synthesize(spec: &[f32; FRAME], sequence: u8, shape: u8, previous: u8, overlap: &mut [f32; FRAME], out: &mut [f32; FRAME]) {
    let t = tables();
    let (shape, previous) = (usize::from(shape & 1), usize::from(previous & 1));
    let (short_now, short_before) = (&t.short_window[shape], &t.short_window[previous]);
    let mut y = [0f32; 2 * FRAME];
    if sequence == EIGHT_SHORT {
        let mut block = [0f32; 2 * SHORT];
        for (b, spec) in spec.as_chunks::<SHORT>().0.iter().enumerate() {
            t.short.run(spec, &mut block);
            let at = FLAT + b * SHORT;
            let left = if b == 0 { short_before } else { short_now };
            for i in 0..SHORT {
                y[at + i] += block[i] * left[i];
                y[at + SHORT + i] += block[SHORT + i] * short_now[SHORT - 1 - i];
            }
        }
        for i in 0..FRAME {
            out[i] = y[i] + overlap[i];
            overlap[i] = y[FRAME + i];
        }
        return;
    }
    t.long.run(spec, &mut y);
    let (first, second) = y.split_at(FRAME);
    if sequence == LONG_STOP {
        let (a, b) = (FLAT, FLAT + SHORT);
        out[..a].copy_from_slice(&overlap[..a]);
        rise(&mut out[a..b], &first[a..b], short_before, &overlap[a..b]);
        for i in b..FRAME {
            out[i] = first[i] + overlap[i];
        }
    } else {
        rise(out, first, &t.long_window[previous], overlap);
    }
    if sequence == LONG_START {
        let (a, b) = (FLAT, FLAT + SHORT);
        overlap[..a].copy_from_slice(&second[..a]);
        fall(&mut overlap[a..b], &second[a..b], short_now);
        overlap[b..].fill(0.0);
    } else {
        fall(overlap, second, &t.long_window[shape]);
    }
}

/// Construye las tablas (para no contarlas dentro de la primera trama).
pub(super) fn prepare() {
    tables();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x >> 16) as f32 - 32_768.0
            })
            .collect()
    }

    /// La transformada rapida frente a la formula de la norma.
    #[test]
    fn imdct_matches_the_formula() {
        for m in [SHORT, FRAME] {
            let spec = noise(m, m as u32);
            let mut out = vec![0.0; 2 * m];
            Imdct::new(m).run(&spec, &mut out);
            let n = 2 * m;
            let n0 = (n / 2 + 1) as f64 / 2.0;
            let mut worst = 0f64;
            let mut top = 0f64;
            for (i, &got) in out.iter().enumerate() {
                let want: f64 =
                    spec.iter().enumerate().map(|(k, &x)| f64::from(x) * (2.0 * PI / n as f64 * (i as f64 + n0) * (k as f64 + 0.5)).cos()).sum::<f64>() * 2.0
                        / n as f64
                        / 32_768.0;
                worst = worst.max((want - f64::from(got)).abs());
                top = top.max(want.abs());
            }
            assert!(worst <= top * 1e-5, "{m}: {worst} de {top}");
        }
    }

    /// Las dos ventanas cumplen la condicion de Princen-Bradley, que es la que cancela el
    /// solapamiento, y la KBD coincide con su definicion en los extremos.
    #[test]
    fn windows_sum_to_one_in_power() {
        let t = tables();
        for w in t.long_window.iter().chain(&t.short_window) {
            let n = w.len();
            for i in 0..n {
                let sum = w[i] * w[i] + w[n - 1 - i] * w[n - 1 - i];
                assert!((sum - 1.0).abs() < 1e-6, "{n} {i}: {sum}");
            }
            assert!(w.windows(2).all(|p| p[0] <= p[1]));
        }
        assert!(t.long_window[1][0] < 0.001 && t.long_window[0][0] > t.long_window[1][0]);
    }

    /// Cancelacion del solapamiento en el dominio del tiempo: con una MDCT directa, cualquier
    /// secuencia valida de tipos y formas de ventana devuelve la senal.
    #[test]
    fn every_window_sequence_reconstructs_the_signal() {
        let signal: Vec<f32> = noise(FRAME * 9, 7).iter().map(|v| v / 32_768.0).collect();
        let t = tables();
        // Ventana entera de un bloque segun su tipo y formas.
        let window = |sequence: u8, shape: usize, previous: usize| {
            let mut w = vec![0f64; 2 * FRAME];
            for i in 0..FRAME {
                w[i] = f64::from(t.long_window[previous][i]);
                w[2 * FRAME - 1 - i] = f64::from(t.long_window[shape][i]);
            }
            if sequence == LONG_STOP {
                for i in 0..FRAME {
                    w[i] = if i < FLAT {
                        0.0
                    } else if i < FLAT + SHORT {
                        f64::from(t.short_window[previous][i - FLAT])
                    } else {
                        1.0
                    };
                }
            }
            if sequence == LONG_START {
                for i in 0..FRAME {
                    w[FRAME + i] = if i < FLAT {
                        1.0
                    } else if i < FLAT + SHORT {
                        f64::from(t.short_window[shape][SHORT - 1 - (i - FLAT)])
                    } else {
                        0.0
                    };
                }
            }
            w
        };
        // `X[k] = 2 sum_n x[n] w[n] cos(...)`, en la escala de 16 bits.
        let mdct = |x: &[f32], w: &[f64]| -> Vec<f32> {
            let n = x.len();
            let n0 = (n / 2 + 1) as f64 / 2.0;
            (0..n / 2)
                .map(|k| {
                    let step = 2.0 * PI / n as f64 * (k as f64 + 0.5);
                    (2.0 * 32_768.0 * (0..n).map(|i| f64::from(x[i]) * w[i] * (step * (i as f64 + n0)).cos()).sum::<f64>()) as f32
                })
                .collect()
        };
        use super::super::ics::ONLY_LONG;
        let sequences = [ONLY_LONG, LONG_START, EIGHT_SHORT, EIGHT_SHORT, LONG_STOP, ONLY_LONG, LONG_START, LONG_STOP];
        let shapes = [0usize, 1, 0, 1, 1, 0, 1, 0];
        let mut overlap = [0f32; FRAME];
        let mut previous = 0;
        for (i, (&sequence, &shape)) in sequences.iter().zip(&shapes).enumerate() {
            let x = &signal[i * FRAME..(i + 2) * FRAME];
            let mut spec = [0f32; FRAME];
            if sequence == EIGHT_SHORT {
                for b in 0..8 {
                    let left = if b == 0 { previous } else { shape };
                    let w: Vec<f64> = (0..2 * SHORT)
                        .map(|i| if i < SHORT { f64::from(t.short_window[left][i]) } else { f64::from(t.short_window[shape][2 * SHORT - 1 - i]) })
                        .collect();
                    let at = FLAT + b * SHORT;
                    spec[b * SHORT..(b + 1) * SHORT].copy_from_slice(&mdct(&x[at..at + 2 * SHORT], &w));
                }
            } else {
                spec.copy_from_slice(&mdct(x, &window(sequence, shape, previous)));
            }
            let mut out = [0f32; FRAME];
            synthesize(&spec, sequence, shape as u8, previous as u8, &mut overlap, &mut out);
            previous = shape;
            // El primer bloque no tiene con que solaparse.
            if i > 0 {
                let worst = out.iter().zip(&x[..FRAME]).fold(0f32, |a, (o, s)| a.max((o - s).abs()));
                assert!(worst < 2e-4, "bloque {i} (secuencia {sequence}): {worst}");
            }
        }
    }
}
