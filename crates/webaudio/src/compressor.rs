//! DynamicsCompressorNode segun la descripcion de procesado de la especificacion.
//!
//! La especificacion deja al agente de usuario la forma de la rodilla, la curva del detector y la del
//! ritmo de la envolvente. Aqui:
//! - Curva de compresion: identidad bajo el umbral, rodilla exponencial en el dominio lineal (pendiente
//!   1 al entrar y 1/ratio en dB al salir, a `knee` dB del umbral) y recta de pendiente 1/ratio despues.
//! - Detector: `detectorRate = 1` (funcion constante: la media sigue a la atenuacion al instante, como
//!   un detector de picos; el ataque y la liberacion los da la envolvente).
//! - Ataque: la ganancia se acerca a la media del detector con constante de tiempo `attack`.
//!   Liberacion: se multiplica por `(detectorAverage / compressorGain)^(1 / releaseSamples)` (> 1).
//! - Pre-retardo de 6 ms (como el grafo interno de la especificacion) y nivel de entrada = maximo
//!   del valor absoluto entre canales.

use crate::mix::Bus;
use crate::param::Param;
use crate::{MAX_CHANNELS, QUANTUM};

const PRE_DELAY: f64 = 0.006;

#[derive(Debug)]
pub(crate) struct Compressor {
    detector_average: f64,
    compressor_gain: f64,
    delay: Vec<Vec<f32>>,
    delay_len: usize,
    pos: usize,
    curve: Option<Curve>,
    pub reduction: f32,
}

/// Curva de compresion. La rodilla va en el dominio lineal, `y = T + (1 - e^(-k (x - T))) / k`, con
/// pendiente 1 en el umbral T; `k` se busca (biseccion) para que, al final de la rodilla, la pendiente
/// en dB sea 1/ratio. Despues, recta de pendiente 1/ratio en dB.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Curve {
    key: (f64, f64, f64),
    t: f64,
    xk: f64,
    k: f64,
    yk_db: f64,
    slope: f64,
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

impl Curve {
    fn new(threshold: f64, knee: f64, ratio: f64) -> Curve {
        let t = 10f64.powf(threshold / 20.0);
        let xk = 10f64.powf((threshold + knee) / 20.0);
        let slope = 1.0 / ratio;
        let d = xk - t;
        let knee_y = |k: f64| t + (1.0 - (-k * d).exp()) / k;
        let mut k = 1.0;
        if knee > 0.0 && slope < 1.0 {
            // Pendiente en dB al final de la rodilla: decrece con k.
            let f = |k: f64| (-k * d).exp() * xk / knee_y(k) - slope;
            let (mut lo, mut hi) = (1e-9f64.ln(), 1e9f64.ln());
            for _ in 0..100 {
                let mid = 0.5 * (lo + hi);
                if f(mid.exp()) > 0.0 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            k = (0.5 * (lo + hi)).exp();
        }
        let yk_db = if knee > 0.0 { db(knee_y(k)) } else { threshold };
        Curve { key: (threshold, knee, ratio), t, xk, k, yk_db, slope }
    }

    /// Curva sobre valores lineales.
    fn apply(&self, x: f64) -> f64 {
        if x <= self.t {
            x
        } else if x < self.xk {
            self.t + (1.0 - (-self.k * (x - self.t)).exp()) / self.k
        } else {
            10f64.powf((self.yk_db + (db(x) - db(self.xk)) * self.slope) / 20.0)
        }
    }
}

impl Compressor {
    pub(crate) fn new(rate: f64) -> Compressor {
        let delay_len = ((PRE_DELAY * rate).floor() as usize).max(1);
        Compressor { detector_average: 0.0, compressor_gain: 1.0, delay: Vec::new(), delay_len, pos: 0, curve: None, reduction: 0.0 }
    }

    /// Bytes propios: el pre-retardo, contado al menos con dos canales.
    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of::<Compressor>() + self.delay.len().max(2) * self.delay_len * 4
    }

    pub(crate) fn process(&mut self, rate: f64, params: &[Param], input: &Bus, out: &mut Bus) {
        let v = |k: usize| params[k].at(0) as f64;
        let (threshold, knee, ratio) = (v(0), v(1), v(2).max(1.0));
        let attack = (v(3) * rate).max(1.0);
        let release = (v(4) * rate).max(1.0);
        let key = (threshold, knee, ratio);
        let curve = match self.curve {
            Some(c) if c.key == key => c,
            _ => Curve::new(threshold, knee, ratio),
        };
        self.curve = Some(curve);
        let makeup = {
            let full = curve.apply(1.0);
            if full > 0.0 && full.is_finite() { (1.0 / full).powf(0.6) } else { 1.0 }
        };
        let mut n = input.channels().min(MAX_CHANNELS as usize);
        // Los dos primeros se cuentan al crearlo; los demas, solo si hay margen.
        while self.delay.len() < n && (self.delay.len() < 2 || crate::mix::grow_big(self.delay_len * 4)) {
            self.delay.push(vec![0.0; self.delay_len]);
        }
        n = n.min(self.delay.len());
        out.silence(n);
        let attack_rate = 1.0 - (-1.0 / attack).exp();
        for i in 0..QUANTUM {
            let mut x = 0.0f64;
            for c in 0..n {
                let s = input.ch(c)[i] as f64;
                if s.is_finite() {
                    x = x.max(s.abs());
                }
            }
            let attenuation = if x < 0.0001 { 1.0 } else { (curve.apply(x) / x).clamp(0.0, 1.0) };
            let releasing = attenuation > self.compressor_gain;
            let detector_rate = 1.0;
            self.detector_average += (attenuation - self.detector_average) * detector_rate;
            self.detector_average = self.detector_average.min(1.0);
            if releasing {
                let ratio = (self.detector_average / self.compressor_gain).max(1.0 + 1e-9);
                let env = ratio.powf(1.0 / release);
                self.compressor_gain = (self.compressor_gain * env).min(1.0);
            } else {
                self.compressor_gain += (self.detector_average - self.compressor_gain) * attack_rate;
            }
            if !self.compressor_gain.is_finite() || self.compressor_gain <= 0.0 {
                self.compressor_gain = 1e-9;
            }
            if !self.detector_average.is_finite() {
                self.detector_average = 1.0;
            }
            let g = (self.compressor_gain * makeup) as f32;
            for c in 0..n {
                let line = &mut self.delay[c];
                let delayed = line[self.pos];
                line[self.pos] = input.ch(c)[i];
                out.ch_mut(c)[i] = delayed * g;
            }
            self.pos = (self.pos + 1) % self.delay_len;
        }
        self.reduction = (20.0 * self.compressor_gain.log10()) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_is_continuous_and_monotonic() {
        for (t, k, r) in [(-24.0, 30.0, 12.0), (-50.0, 0.0, 4.0), (0.0, 40.0, 20.0), (-100.0, 10.0, 1.0)] {
            let c = Curve::new(t, k, r);
            let mut prev = 0.0;
            let mut x = 1e-6;
            while x < 4.0 {
                let y = c.apply(x);
                assert!(y.is_finite() && y >= prev, "{t} {k} {r} {x}");
                prev = y;
                x *= 1.001;
            }
            let e = 1e-9;
            assert!((c.apply(c.xk - e) - c.apply(c.xk + e)).abs() < 1e-6);
        }
    }
}
