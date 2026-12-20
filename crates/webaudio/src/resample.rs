//! Remuestreo con sinc enventanada (Blackman), determinista y en f64.

use crate::AudioData;
use std::f64::consts::PI;

/// Muestras de salida como maximo (todos los canales): 512 MiB en f32.
pub const MAX_RESAMPLED_SAMPLES: usize = 1 << 27;

/// Semiancho del nucleo, en muestras de la senal mas lenta.
const HALF_WIDTH: f64 = 16.0;

fn kernel(x: f64, cutoff: f64, half: f64) -> f64 {
    if x.abs() >= half {
        return 0.0;
    }
    let s = if x == 0.0 {
        1.0
    } else {
        let a = PI * cutoff * x;
        a.sin() / a
    };
    let w = 0.42 + 0.5 * (PI * x / half).cos() + 0.08 * (2.0 * PI * x / half).cos();
    cutoff * s * w
}

/// Remuestrea `data` a `sample_rate`. Con la misma frecuencia devuelve una copia. Si la salida pasaria
/// de `MAX_RESAMPLED_SAMPLES` se trunca.
pub fn resample(data: &AudioData, sample_rate: f32) -> AudioData {
    let (from, to) = (data.sample_rate as f64, sample_rate as f64);
    if from == to || !(from > 0.0 && to > 0.0 && from.is_finite() && to.is_finite()) {
        let mut d = data.clone();
        if from != to && to > 0.0 && to.is_finite() {
            d.sample_rate = sample_rate;
        }
        return d;
    }
    let len = data.frames();
    let ratio = to / from;
    let nch = data.channels.len();
    let max_frames = MAX_RESAMPLED_SAMPLES / nch.max(1);
    let out_len = ((len as f64 * ratio).ceil() as usize).min(max_frames);
    let cutoff = ratio.min(1.0);
    let half = HALF_WIDTH / cutoff;
    let channels = data
        .channels
        .iter()
        .map(|ch| {
            let ch = &ch[..len];
            (0..out_len)
                .map(|j| {
                    let t = j as f64 / ratio;
                    let lo = (t - half).ceil().max(0.0) as usize;
                    let hi = ((t + half).floor() as usize).min(len.saturating_sub(1));
                    let mut acc = 0.0;
                    for (k, x) in ch.iter().enumerate().take(hi + 1).skip(lo) {
                        acc += *x as f64 * kernel(t - k as f64, cutoff, half);
                    }
                    if acc.is_finite() { acc as f32 } else { 0.0 }
                })
                .collect()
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

    #[test]
    fn deterministic() {
        let d = AudioData { sample_rate: 48000.0, channels: vec![(0..999).map(|i| ((i * 37) % 101) as f32 / 101.0).collect()] };
        assert_eq!(resample(&d, 44100.0), resample(&d, 44100.0));
    }
}
