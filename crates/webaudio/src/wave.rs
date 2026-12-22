//! PeriodicWave: tablas de onda de banda limitada construidas con la FFT propia.
//!
//! Cada forma de onda se guarda como varias tablas de un periodo, cada una con un numero maximo de
//! armonicos (tres tablas por octava). El oscilador escoge, muestra a muestra, la tabla con mas
//! armonicos que siguen por debajo de Nyquist e interpola linealmente dentro de ella.

use crate::fft::Fft;
use std::f64::consts::PI;

/// Coeficientes como maximo (el llamador limita `real`/`imag` a 8192).
pub const MAX_COEFFICIENTS: usize = 8192;

#[derive(Debug)]
pub(crate) struct WaveTable {
    size: usize,
    /// (armonicos, tabla de `size + 1` muestras con la primera repetida al final), de mas a menos.
    tables: Vec<(usize, Vec<f32>)>,
}

/// Tamano de tabla segun la frecuencia de muestreo.
fn table_size(rate: f32) -> usize {
    if rate <= 24000.0 {
        2048
    } else if rate <= 88200.0 {
        4096
    } else {
        16384
    }
}

impl WaveTable {
    /// Construye las tablas a partir de los coeficientes de Fourier (`real[0]`, la continua, se ignora).
    /// Tamano de tabla, armonicos como maximo y armonicos de cada tabla.
    fn plan(real: &[f32], imag: &[f32], rate: f32) -> (usize, usize, Vec<usize>) {
        let size = table_size(rate);
        let n = real.len().max(imag.len()).min(MAX_COEFFICIENTS);
        let coef = |k: usize, v: &[f32]| v.get(k).copied().filter(|x| x.is_finite()).unwrap_or(0.0) as f64;
        // Ultimo armonico no nulo: no hace falta mas resolucion que esa.
        let mut top = 0;
        for k in 1..n {
            if coef(k, real) != 0.0 || coef(k, imag) != 0.0 {
                top = k;
            }
        }
        let max_partials = top.min(size / 2 - 1).max(1);
        let mut counts = Vec::new();
        let mut i = 0;
        loop {
            let p = (max_partials as f64 * 2f64.powf(-(i as f64) / 3.0)).floor() as usize;
            let p = p.max(1);
            if counts.last() != Some(&p) {
                counts.push(p);
            }
            if p == 1 {
                break;
            }
            i += 1;
        }
        (size, max_partials, counts)
    }

    /// Bytes que ocuparian las tablas de estos coeficientes.
    pub(crate) fn bytes_for(real: &[f32], imag: &[f32], rate: f32) -> usize {
        let (size, _, counts) = WaveTable::plan(real, imag, rate);
        std::mem::size_of::<WaveTable>() + counts.len() * (std::mem::size_of::<(usize, Vec<f32>)>() + (size + 1) * 4)
    }

    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of::<WaveTable>() + self.tables.iter().map(|(_, t)| std::mem::size_of::<(usize, Vec<f32>)>() + t.capacity() * 4).sum::<usize>()
    }

    /// Construye las tablas a partir de los coeficientes de Fourier (`real[0]`, la continua, se ignora).
    pub(crate) fn new(real: &[f32], imag: &[f32], normalize: bool, rate: f32) -> WaveTable {
        let (size, max_partials, counts) = WaveTable::plan(real, imag, rate);
        let n = real.len().max(imag.len()).min(MAX_COEFFICIENTS);
        let coef = |k: usize, v: &[f32]| v.get(k).copied().filter(|x| x.is_finite()).unwrap_or(0.0) as f64;
        let fft = Fft::new(size);
        let build = |partials: usize| -> Vec<f64> {
            let mut re = vec![0.0; size];
            let mut im = vec![0.0; size];
            // x[m] = sum a_k cos(2 pi k m / N) + b_k sin(2 pi k m / N) = Re(sum (a_k - i b_k) e^{+i ...}).
            for k in 1..=partials.min(n.saturating_sub(1)) {
                re[k] = coef(k, real);
                im[k] = -coef(k, imag);
            }
            fft.inverse(&mut re, &mut im);
            re
        };
        // Escala comun: el maximo de la onda completa.
        let full = build(max_partials);
        let peak = full.iter().fold(0.0f64, |m, x| m.max(x.abs()));
        let scale = if normalize && peak > 0.0 { 1.0 / peak } else { 1.0 };
        let tables = counts
            .into_iter()
            .map(|p| {
                let data = if p == max_partials { full.clone() } else { build(p) };
                // Capacidad exacta: con `collect` y `push` se duplicaba.
                let mut t: Vec<f32> = Vec::with_capacity(data.len() + 1);
                t.extend(data.iter().map(|x| (x * scale) as f32));
                t.push(t[0]);
                (p, t)
            })
            .collect();
        WaveTable { size, tables }
    }

    /// Tabla para una frecuencia fundamental (None si ningun armonico cabe bajo Nyquist).
    pub(crate) fn table_for(&self, freq: f64, nyquist: f64) -> Option<&[f32]> {
        let f = freq.abs();
        let allowed = if f > 0.0 { nyquist / f } else { f64::INFINITY };
        if allowed < 1.0 {
            return None;
        }
        self.tables.iter().find(|(p, _)| (*p as f64) <= allowed).map(|(_, t)| t.as_slice())
    }

    pub(crate) fn size(&self) -> usize {
        self.size
    }
}

/// Coeficientes de las formas integradas (seno, cuadrada, diente de sierra, triangulo).
pub(crate) fn builtin(kind: crate::OscType, rate: f32) -> WaveTable {
    let n = table_size(rate) / 2;
    let mut imag = vec![0.0f32; n];
    for (k, b) in imag.iter_mut().enumerate().skip(1) {
        let kf = k as f64;
        let v = match kind {
            crate::OscType::Sine => {
                if k == 1 {
                    1.0
                } else {
                    0.0
                }
            }
            crate::OscType::Square => 2.0 / (kf * PI) * (1.0 - (-1f64).powi(k as i32)),
            crate::OscType::Sawtooth => (-1f64).powi(k as i32 + 1) * 2.0 / (kf * PI),
            crate::OscType::Triangle => 8.0 * (kf * PI / 2.0).sin() / (PI * kf).powi(2),
            crate::OscType::Custom => 0.0,
        };
        *b = v as f32;
    }
    let real = vec![0.0f32; n];
    WaveTable::new(&real, &imag, true, rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_table_is_sine() {
        let w = builtin(crate::OscType::Sine, 44100.0);
        let t = w.table_for(440.0, 22050.0).unwrap();
        let n = w.size();
        for m in [0, 100, 1000, 3000] {
            let want = (2.0 * PI * m as f64 / n as f64).sin();
            assert!((t[m] as f64 - want).abs() < 1e-6);
        }
    }

    #[test]
    fn band_limited() {
        let w = builtin(crate::OscType::Square, 44100.0);
        assert!(w.table_for(30000.0, 22050.0).is_none());
        assert!(w.table_for(15000.0, 22050.0).is_some());
    }
}
