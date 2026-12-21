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

    #[test]
    fn deterministic() {
        let d = AudioData { sample_rate: 48000.0, channels: vec![(0..999).map(|i| ((i * 37) % 101) as f32 / 101.0).collect()] };
        assert_eq!(resample(&d, 44100.0), resample(&d, 44100.0));
    }
}
