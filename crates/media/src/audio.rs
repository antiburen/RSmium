//! Audio decodificado: mezcla a estereo, cambio de velocidad, ganancia y medida de nivel.
//! Todo en `f32` entrelazado.

mod stretch;
pub use stretch::Stretcher;

/// Mezcla `channels` canales a estereo y lo anade a `out`. Los canales siguen el orden
/// habitual (L, R, C, LFE, traseros...); el LFE se descarta.
pub fn to_stereo(input: &[f32], channels: usize, out: &mut Vec<f32>) {
    if channels == 0 {
        return;
    }
    out.reserve(input.len() / channels * 2);
    match channels {
        1 => out.extend(input.iter().flat_map(|&s| [s, s])),
        2 => out.extend_from_slice(&input[..input.len() / 2 * 2]),
        _ => {
            const C: f32 = std::f32::consts::FRAC_1_SQRT_2;
            for f in input.chunks_exact(channels) {
                let (mut l, mut r) = (f[0], f[1]);
                if channels == 3 || channels >= 5 {
                    l += f[2] * C;
                    r += f[2] * C;
                }
                // Traseros y laterales: pares a la izquierda, impares a la derecha.
                let first = if channels >= 6 {
                    4
                } else if channels == 4 {
                    2
                } else {
                    3
                };
                for (i, s) in f.iter().enumerate().skip(first) {
                    if (i - first) % 2 == 0 {
                        l += s * C;
                    } else {
                        r += s * C;
                    }
                }
                let k = 1.0 / (1.0 + C + C);
                out.push((l * k).clamp(-1.0, 1.0));
                out.push((r * k).clamp(-1.0, 1.0));
            }
        }
    }
}

/// Cambio de velocidad por interpolacion lineal sobre audio estereo. No conserva el tono (para eso,
/// [`Stretcher`]).
#[derive(Debug, Default)]
pub struct Resampler {
    /// Posicion fraccionaria respecto a la proxima trama de entrada (de -1 en adelante).
    pos: f64,
    last: [f32; 2],
}

impl Resampler {
    pub fn reset(&mut self) {
        *self = Resampler::default();
    }

    /// Consume tramas estereo de `input` a `rate` veces la velocidad normal y anade a `out`
    /// como mucho `max_out` tramas. Devuelve las tramas de entrada consumidas.
    pub fn process(&mut self, input: &[f32], rate: f64, out: &mut Vec<f32>, max_out: usize) -> usize {
        let frames = input.len() / 2;
        if frames == 0 || max_out == 0 {
            return 0;
        }
        let rate = if rate.is_finite() { rate.clamp(0.0625, 16.0) } else { 1.0 };
        if (rate - 1.0).abs() < 1e-9 && self.pos == 0.0 {
            let n = frames.min(max_out);
            out.extend_from_slice(&input[..n * 2]);
            self.last = [input[n * 2 - 2], input[n * 2 - 1]];
            return n;
        }
        let at = |i: isize, c: usize| if i < 0 { self.last[c] } else { input[i as usize * 2 + c] };
        let mut made = 0;
        // `pos` es relativa a la primera trama de `input`; -1 es la ultima trama anterior.
        let mut pos = self.pos;
        while made < max_out {
            let i = pos.floor();
            let next = i as isize + 1;
            if next >= frames as isize {
                break;
            }
            let t = (pos - i) as f32;
            for c in 0..2 {
                let (a, b) = (at(i as isize, c), at(next, c));
                out.push(a + (b - a) * t);
            }
            made += 1;
            pos += rate;
        }
        // Se consume todo lo anterior a la trama que queda como vecina izquierda.
        let consumed = ((pos.floor() as isize + 1).max(0) as usize).min(frames);
        if consumed > 0 {
            self.last = [input[consumed * 2 - 2], input[consumed * 2 - 1]];
        }
        self.pos = pos - consumed as f64;
        consumed
    }
}

/// Aplica una ganancia con rampa lineal de `from` a `to` (evita chasquidos al cambiar el volumen).
pub fn apply_gain(samples: &mut [f32], from: f32, to: f32) {
    let frames = (samples.len() / 2).max(1) as f32;
    for (i, f) in samples.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let g = from + (to - from) * (i as f32 / frames);
        f[0] *= g;
        f[1] *= g;
    }
}

/// Suma de cuadrados de las muestras (para medir el nivel de lo que sale).
pub fn energy(samples: &[f32]) -> f64 {
    samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmix() {
        let mut out = Vec::new();
        to_stereo(&[0.5, -0.5], 1, &mut out);
        assert_eq!(out, [0.5, 0.5, -0.5, -0.5]);
        out.clear();
        to_stereo(&[0.1, 0.2, 0.3, 0.4], 2, &mut out);
        assert_eq!(out, [0.1, 0.2, 0.3, 0.4]);
        out.clear();
        // 5.1 con todo al maximo no satura.
        to_stereo(&[1.0; 12], 6, &mut out);
        assert_eq!(out.len(), 4);
        assert!(out.iter().all(|s| *s > 0.5 && *s <= 1.0));
        out.clear();
        to_stereo(&[1.0; 7], 0, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn resample_rates() {
        let input: Vec<f32> = (0..1000).flat_map(|i| [i as f32, -(i as f32)]).collect();
        for rate in [0.5, 1.0, 1.25, 2.0, 4.0] {
            let mut r = Resampler::default();
            let mut out = Vec::new();
            let mut fed = 0;
            // En trozos irregulares, como llegan del anillo.
            for chunk in input.chunks(2 * 37) {
                let mut rest = chunk;
                while !rest.is_empty() {
                    let n = r.process(rest, rate, &mut out, 1 << 20);
                    if n == 0 {
                        break;
                    }
                    fed += n;
                    rest = &rest[n * 2..];
                }
            }
            let frames = out.len() / 2;
            let want = 1000.0 / rate;
            assert!((frames as f64 - want).abs() <= 3.0, "rate {rate}: {frames} tramas, esperadas {want}");
            assert!(fed >= 999);
            // La senal es una rampa: la salida debe seguir siendo monotona y continua.
            for w in out.as_chunks::<2>().0.windows(2) {
                let step = w[1][0] - w[0][0];
                assert!(step >= 0.0 && step <= rate as f32 + 0.01, "rate {rate}: salto {step}");
                assert_eq!(w[0][1], -w[0][0]);
            }
        }
    }

    #[test]
    fn resample_respects_output_limit() {
        let input = vec![0.25f32; 200];
        let mut r = Resampler::default();
        let mut out = Vec::new();
        let n = r.process(&input, 1.0, &mut out, 10);
        assert_eq!((n, out.len()), (10, 20));
        let n = r.process(&input, 0.5, &mut out, 10);
        assert_eq!(out.len(), 40);
        assert!((4..=6).contains(&n));
        assert_eq!(r.process(&[], 1.0, &mut out, 10), 0);
    }

    #[test]
    fn gain_and_energy() {
        let mut s = vec![1.0f32; 8];
        apply_gain(&mut s, 0.0, 0.0);
        assert_eq!(energy(&s), 0.0);
        let mut s = vec![1.0f32; 8];
        apply_gain(&mut s, 1.0, 1.0);
        assert_eq!(energy(&s), 8.0);
        let mut s = vec![1.0f32; 8];
        apply_gain(&mut s, 0.0, 1.0);
        assert!(s[0] == 0.0 && s[6] > 0.5);
    }
}
