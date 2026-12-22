//! Remuestreo con sinc enventanada (Blackman), determinista y en f64.

use crate::AudioData;
use std::f64::consts::PI;

/// Muestras de salida como maximo (todos los canales): 512 MiB en f32.
pub const MAX_RESAMPLED_SAMPLES: usize = 1 << 27;

/// Semiancho del nucleo, en muestras de la senal mas lenta.
const HALF_WIDTH: f64 = 16.0;

/// Puntos de la tabla del nucleo en `[0, 1]` (interpolacion lineal: error relativo ~3e-7).
const TABLE: usize = 1 << 15;

/// Nucleo normalizado: `sinc(pi * HALF_WIDTH * u) * blackman(u)`, `u` en `[0, 1]`. Con
/// `u = x / half` y `cutoff * half = HALF_WIDTH`, el nucleo de cualquier relacion es `cutoff * f(u)`:
/// una sola tabla en lugar de un seno y dos cosenos por muestra.
fn table() -> &'static [f64] {
    static T: std::sync::OnceLock<Vec<f64>> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        (0..=TABLE + 1)
            .map(|i| {
                let u = (i as f64 / TABLE as f64).min(1.0);
                let a = PI * HALF_WIDTH * u;
                let s = if u == 0.0 { 1.0 } else { a.sin() / a };
                let w = 0.42 + 0.5 * (PI * u).cos() + 0.08 * (2.0 * PI * u).cos();
                if u >= 1.0 { 0.0 } else { s * w }
            })
            .collect()
    })
}

fn kernel(t: &[f64], x: f64, cutoff: f64, half: f64) -> f64 {
    let u = x.abs() / half;
    if u >= 1.0 {
        return 0.0;
    }
    let p = u * TABLE as f64;
    let i = p as usize;
    let f = p - i as f64;
    cutoff * (t[i] + (t[i + 1] - t[i]) * f)
}

/// Remuestreo de una senal de `len` tramas de `from` a `to` Hz, por tramos de salida: quien llama
/// decide cuanto calcula de una vez.
#[derive(Clone, Copy, Debug)]
pub struct Resampler {
    ratio: f64,
    cutoff: f64,
    half: f64,
    len: usize,
    out_len: usize,
}

impl Resampler {
    /// `None` si alguna frecuencia no es valida.
    pub fn new(from: f32, to: f32, len: usize) -> Option<Resampler> {
        let (from, to) = (f64::from(from), f64::from(to));
        if !(from > 0.0 && to > 0.0 && from.is_finite() && to.is_finite()) {
            return None;
        }
        let ratio = to / from;
        let cutoff = ratio.min(1.0);
        let out_len = (len as f64 * ratio).ceil();
        let out_len = if out_len < usize::MAX as f64 { out_len as usize } else { usize::MAX };
        Some(Resampler { ratio, cutoff, half: HALF_WIDTH / cutoff, len, out_len })
    }

    /// Tramas de salida.
    pub fn out_len(&self) -> usize {
        self.out_len
    }

    /// Muestras de entrada que mira cada trama de salida (el coste por trama).
    pub fn taps(&self) -> usize {
        (2.0 * self.half) as usize + 1
    }

    /// Calcula las tramas de salida `first..first + out.len()` del canal `ch`.
    pub fn fill(&self, ch: &[f32], first: usize, out: &mut [f32]) {
        let ch = &ch[..self.len.min(ch.len())];
        let tab = table();
        for (j, o) in (first..).zip(out.iter_mut()) {
            let t = j as f64 / self.ratio;
            let lo = (t - self.half).ceil().max(0.0) as usize;
            let hi = ((t + self.half).floor() as usize).min(ch.len().saturating_sub(1));
            let mut acc = 0.0;
            for (k, x) in ch.iter().enumerate().take(hi + 1).skip(lo) {
                acc += *x as f64 * kernel(tab, t - k as f64, self.cutoff, self.half);
            }
            *o = if acc.is_finite() { acc as f32 } else { 0.0 };
        }
    }
}

impl Resampler {
    /// Con la entrada por llegar: la longitud se da al acabar, con [`Resampler::ended`]. Mientras,
    /// [`Resampler::span`] dice que entrada necesita cada trama de salida y
    /// [`Resampler::fill_from`] la calcula desde un trozo de la entrada.
    pub fn streaming(from: f32, to: f32) -> Option<Resampler> {
        Resampler::new(from, to, usize::MAX)
    }

    /// El mismo remuestreo con la entrada ya entera, de `len` tramas.
    pub fn ended(&self, len: usize) -> Resampler {
        let out_len = (len as f64 * self.ratio).ceil();
        let out_len = if out_len < usize::MAX as f64 { out_len as usize } else { usize::MAX };
        Resampler { len, out_len, ..*self }
    }

    /// Tramas de entrada que mira la trama de salida `j`: de la primera a la ultima, ambas
    /// incluidas (sin recortar al final de la entrada).
    pub fn span(&self, j: usize) -> (usize, usize) {
        let t = j as f64 / self.ratio;
        ((t - self.half).ceil().max(0.0) as usize, (t + self.half).floor() as usize)
    }

    /// Como [`Resampler::fill`], con un trozo de la entrada que empieza en la trama `start`: el
    /// mismo resultado, bit a bit, si el trozo tiene lo que dice [`Resampler::span`] de cada
    /// trama (o hasta el final de la entrada). Lo que no tenga cuenta como cero.
    pub fn fill_from(&self, ch: &[f32], start: usize, first: usize, out: &mut [f32]) {
        let end = self.len.min(start.saturating_add(ch.len()));
        let tab = table();
        for (j, o) in (first..).zip(out.iter_mut()) {
            let t = j as f64 / self.ratio;
            let lo = ((t - self.half).ceil().max(0.0) as usize).max(start);
            let hi = ((t + self.half).floor() as usize).min(end.saturating_sub(1));
            let mut acc = 0.0;
            if end > 0 {
                for k in lo..=hi {
                    acc += ch[k - start] as f64 * kernel(tab, t - k as f64, self.cutoff, self.half);
                }
            }
            *o = if acc.is_finite() { acc as f32 } else { 0.0 };
        }
    }
}

/// Remuestrea `data` a `sample_rate`. Con la misma frecuencia devuelve una copia. Si la salida pasaria
/// de `MAX_RESAMPLED_SAMPLES` se trunca.
pub fn resample(data: &AudioData, sample_rate: f32) -> AudioData {
    resample_max(data, sample_rate, MAX_RESAMPLED_SAMPLES)
}

fn resample_max(data: &AudioData, sample_rate: f32, max_samples: usize) -> AudioData {
    let len = data.frames();
    let Some(r) = Resampler::new(data.sample_rate, sample_rate, len).filter(|_| data.sample_rate != sample_rate) else {
        let mut d = data.clone();
        if sample_rate > 0.0 && sample_rate.is_finite() {
            d.sample_rate = sample_rate;
        }
        return d;
    };
    let max_frames = max_samples / data.channels.len().max(1);
    let out_len = r.out_len().min(max_frames);
    let channels = data
        .channels
        .iter()
        .map(|ch| {
            let mut out = vec![0.0; out_len];
            r.fill(ch, 0, &mut out);
            out
        })
        .collect();
    AudioData { sample_rate, channels }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_rate_clones() {
        let d = AudioData { sample_rate: 44100.0, channels: vec![vec![1.0, 2.0]] };
        assert_eq!(resample(&d, 44100.0), d);
    }

    #[test]
    fn sine_survives_upsampling() {
        let n = 2000;
        let f = 1000.0;
        let d = AudioData { sample_rate: 22050.0, channels: vec![(0..n).map(|i| (2.0 * PI * f * i as f64 / 22050.0).sin() as f32).collect()] };
        let r = resample(&d, 44100.0);
        assert_eq!(r.frames(), 2 * n);
        for j in 500..3000 {
            let want = (2.0 * PI * f * j as f64 / 44100.0).sin();
            assert!((r.channels[0][j] as f64 - want).abs() < 2e-3, "{j}");
        }
    }

    /// La salida se trunca en el tope (aqui pequeno: el de verdad son 512 MiB).
    #[test]
    fn output_is_bounded() {
        let d = AudioData { sample_rate: 3000.0, channels: vec![vec![0.5; 100]; 2] };
        let r = resample_max(&d, 48000.0, 1000);
        assert_eq!((r.frames(), r.channels.len()), (500, 2));
        assert_eq!(resample_max(&d, 48000.0, usize::MAX).frames(), 1600);
        let r = Resampler::new(3000.0, 768_000.0, 10).unwrap();
        assert_eq!(r.out_len(), 2560);
        assert!(Resampler::new(0.0, 48000.0, 10).is_none() && Resampler::new(48000.0, f32::NAN, 10).is_none());
    }

    /// Por trozos, mientras llega la entrada, da lo mismo bit a bit que con la entrada entera.
    #[test]
    fn streaming_matches_fill_bit_for_bit() {
        let mut x = 7u64;
        let mut noise = || {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((x >> 40) as f32 / (1u64 << 23) as f32) - 1.0
        };
        for (from, to, len) in [
            (44_100.0, 48_000.0, 5000),
            (48_000.0, 44_100.0, 4321),
            (8000.0, 96_000.0, 700),
            (96_000.0, 8000.0, 9000),
            (22_050.0, 22_051.0, 3),
            (3000.0, 768_000.0, 40),
        ] {
            let input: Vec<f32> = (0..len).map(|_| noise()).collect();
            let whole = Resampler::new(from, to, len).unwrap();
            let mut want = vec![0.0; whole.out_len()];
            whole.fill(&input, 0, &mut want);
            for chunk in [1usize, 7, 64, 1000] {
                // La entrada llega de `chunk` en `chunk`; se calcula lo que ya se puede y se
                // olvida la entrada que ya no hace falta.
                let s = Resampler::streaming(from, to).unwrap();
                let (mut win, mut start, mut fed, mut got) = (Vec::new(), 0usize, 0usize, Vec::new());
                while fed < len {
                    let n = chunk.min(len - fed);
                    win.extend_from_slice(&input[fed..fed + n]);
                    fed += n;
                    let mut j = got.len();
                    while s.span(j).1 < fed {
                        j += 1;
                    }
                    let mut part = vec![0.0; j - got.len()];
                    s.fill_from(&win, start, got.len(), &mut part);
                    got.extend(part);
                    let keep_from = s.span(got.len()).0.min(fed);
                    win.drain(..keep_from - start);
                    start = keep_from;
                }
                let e = s.ended(len);
                let mut part = vec![0.0; e.out_len() - got.len()];
                e.fill_from(&win, start, got.len(), &mut part);
                got.extend(part);
                assert_eq!(got.len(), want.len());
                assert!(got.iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits()), "{from} {to} {len} {chunk}");
            }
        }
    }

    #[test]
    fn deterministic() {
        let d = AudioData { sample_rate: 48000.0, channels: vec![(0..999).map(|i| ((i * 37) % 101) as f32 / 101.0).collect()] };
        assert_eq!(resample(&d, 44100.0), resample(&d, 44100.0));
    }
}
