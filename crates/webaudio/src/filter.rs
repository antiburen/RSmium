//! BiquadFilterNode (formulas de la especificacion, del Audio EQ Cookbook) e IIRFilterNode.

use crate::mix::Bus;
use crate::param::Param;
use crate::{FilterType, MAX_CHANNELS, QUANTUM};
use std::f64::consts::PI;

/// Coeficientes normalizados (a0 = 1): b0, b1, b2, a1, a2.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Coefs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

const PASS: Coefs = Coefs { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

fn gain_only(g: f64) -> Coefs {
    Coefs { b0: g, ..PASS }
}

/// Coeficientes para frecuencia (Hz, ya con detune), Q y ganancia (dB).
pub(crate) fn coefs(t: FilterType, freq: f64, q: f64, gain: f64, rate: f64) -> Coefs {
    let nyq = rate / 2.0;
    let f = if freq.is_finite() { (freq / nyq).clamp(0.0, 1.0) } else { 0.0 };
    let q = if q.is_finite() { q } else { 0.0 };
    let gain = if gain.is_finite() { gain } else { 0.0 };
    let a = 10f64.powf(gain / 40.0);
    // Limites analiticos en los extremos, donde las formulas dan 0/0.
    let edge = f <= 0.0 || f >= 1.0;
    use FilterType::*;
    if edge {
        let low = f <= 0.0;
        return match t {
            Lowpass => gain_only(if low { 0.0 } else { 1.0 }),
            Highpass => gain_only(if low { 1.0 } else { 0.0 }),
            Bandpass => gain_only(0.0),
            Notch | Allpass => PASS,
            Peaking => PASS,
            Lowshelf => gain_only(if low { 1.0 } else { a * a }),
            Highshelf => gain_only(if low { a * a } else { 1.0 }),
        };
    }
    let w0 = PI * f;
    let (s, c) = w0.sin_cos();
    if q <= 0.0 && matches!(t, Bandpass | Notch | Allpass | Peaking) {
        // Q -> 0: limite de la funcion de transferencia.
        return match t {
            Bandpass => PASS,
            Notch => gain_only(0.0),
            Allpass => gain_only(-1.0),
            _ => gain_only(a * a),
        };
    }
    let (b0, b1, b2, a0, a1, a2) = match t {
        Lowpass | Highpass => {
            let alpha = s / (2.0 * 10f64.powf(q / 20.0));
            if t == Lowpass {
                ((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
            } else {
                ((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
            }
        }
        Bandpass => {
            let alpha = s / (2.0 * q);
            (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
        }
        Notch => {
            let alpha = s / (2.0 * q);
            (1.0, -2.0 * c, 1.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
        }
        Allpass => {
            let alpha = s / (2.0 * q);
            (1.0 - alpha, -2.0 * c, 1.0 + alpha, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
        }
        Peaking => {
            let alpha = s / (2.0 * q);
            (1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a)
        }
        Lowshelf | Highshelf => {
            // S = 1.
            let alpha = s / 2.0 * 2f64.sqrt();
            let k = 2.0 * alpha * a.sqrt();
            if t == Lowshelf {
                (
                    a * ((a + 1.0) - (a - 1.0) * c + k),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * c),
                    a * ((a + 1.0) - (a - 1.0) * c - k),
                    (a + 1.0) + (a - 1.0) * c + k,
                    -2.0 * ((a - 1.0) + (a + 1.0) * c),
                    (a + 1.0) + (a - 1.0) * c - k,
                )
            } else {
                (
                    a * ((a + 1.0) + (a - 1.0) * c + k),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
                    a * ((a + 1.0) + (a - 1.0) * c - k),
                    (a + 1.0) - (a - 1.0) * c + k,
                    2.0 * ((a - 1.0) - (a + 1.0) * c),
                    (a + 1.0) - (a - 1.0) * c - k,
                )
            }
        }
    };
    let r = Coefs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 };
    if [r.b0, r.b1, r.b2, r.a1, r.a2].iter().all(|x| x.is_finite()) { r } else { gain_only(0.0) }
}

/// Respuesta en frecuencia de un filtro racional: `num`/`den` en potencias de z^-1.
fn response(num: &[f64], den: &[f64], w: f64) -> (f32, f32) {
    let eval = |c: &[f64]| {
        let (mut re, mut im) = (0.0, 0.0);
        for (k, v) in c.iter().enumerate() {
            let (s, co) = (-(k as f64) * w).sin_cos();
            re += v * co;
            im += v * s;
        }
        (re, im)
    };
    let (nr, ni) = eval(num);
    let (dr, di) = eval(den);
    let d = dr * dr + di * di;
    let hr = (nr * dr + ni * di) / d;
    let hi = (ni * dr - nr * di) / d;
    ((hr * hr + hi * hi).sqrt() as f32, hi.atan2(hr) as f32)
}

/// Rellena `mag`/`phase` para las frecuencias dadas (Hz); fuera de [0, Nyquist] da NaN.
fn fill_response(freqs: &[f32], mag: &mut [f32], phase: &mut [f32], rate: f64, f: impl Fn(f64) -> (f32, f32)) {
    let nyq = rate / 2.0;
    for (i, &fq) in freqs.iter().enumerate() {
        let fq = fq as f64;
        let (m, p) = if fq.is_finite() && (0.0..=nyq).contains(&fq) { f(PI * fq / nyq) } else { (f32::NAN, f32::NAN) };
        if let Some(x) = mag.get_mut(i) {
            *x = m;
        }
        if let Some(x) = phase.get_mut(i) {
            *x = p;
        }
    }
}

#[derive(Debug)]
pub(crate) struct Biquad {
    pub kind: FilterType,
    /// Estado por canal: x1, x2, y1, y2.
    state: Vec<[f64; 4]>,
}

impl Biquad {
    pub(crate) fn new() -> Biquad {
        Biquad { kind: FilterType::Lowpass, state: Vec::new() }
    }

    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of::<Biquad>() + self.state.capacity() * 32
    }

    fn coefs_at(&self, params: &[Param], i: usize, rate: f64) -> Coefs {
        let freq = params[0].at(i) as f64 * (params[1].at(i) as f64 / 1200.0).exp2();
        coefs(self.kind, freq, params[2].at(i) as f64, params[3].at(i) as f64, rate)
    }

    pub(crate) fn process(&mut self, rate: f64, params: &[Param], input: &Bus, out: &mut Bus) {
        let n = input.channels();
        let have = crate::mix::grow_vec(&mut self.state, n.min(MAX_CHANNELS as usize), [0.0; 4]);
        out.set_channels(n);
        let fixed = params.iter().take(4).all(|p| p.constant);
        let mut per: Vec<Coefs> = Vec::new();
        if !fixed {
            per = (0..QUANTUM).map(|i| self.coefs_at(params, i, rate)).collect();
        }
        let c0 = self.coefs_at(params, 0, rate);
        for ch in 0..n {
            if ch >= have {
                out.ch_mut(ch).fill(0.0);
                continue;
            }
            let st = &mut self.state[ch];
            let (src, dst) = (input.ch(ch), out.ch_mut(ch));
            let [mut x1, mut x2, mut y1, mut y2] = *st;
            for i in 0..QUANTUM {
                let k = if fixed { c0 } else { per[i] };
                let x = src[i] as f64;
                let y = k.b0 * x + k.b1 * x1 + k.b2 * x2 - k.a1 * y1 - k.a2 * y2;
                x2 = x1;
                x1 = x;
                y2 = y1;
                y1 = y;
                dst[i] = y as f32;
            }
            // Sin desnormales ni valores no finitos en el estado.
            let clean = |v: f64| if v.is_finite() && v.abs() > 1e-300 { v } else { 0.0 };
            *st = [clean(x1), clean(x2), clean(y1), clean(y2)];
        }
    }

    /// Trabajo por muestra de cada canal (ver `Graph::work`): cinco productos; con parametros
    /// que cambian, ademas los coeficientes de cada muestra (exponenciales y trigonometria).
    pub(crate) fn cost(params: &[Param]) -> usize {
        if params.iter().take(4).all(|p| p.constant) { 5 } else { 5 + 64 }
    }

    pub(crate) fn frequency_response(&self, params: &[Param], rate: f64, freqs: &[f32], mag: &mut [f32], phase: &mut [f32]) {
        let v = |p: &Param| p.value() as f64;
        let freq = v(&params[0]).clamp(0.0, rate / 2.0) * (v(&params[1]) / 1200.0).exp2();
        let k = coefs(self.kind, freq, v(&params[2]), v(&params[3]), rate);
        fill_response(freqs, mag, phase, rate, |w| response(&[k.b0, k.b1, k.b2], &[1.0, k.a1, k.a2], w));
    }
}

/// Orden maximo de un IIRFilterNode (20 coeficientes).
pub const MAX_IIR_COEFS: usize = 20;

#[derive(Debug)]
pub(crate) struct Iir {
    b: Vec<f64>,
    a: Vec<f64>,
    /// Historia por canal: entradas y salidas pasadas (anillo de MAX_IIR_COEFS).
    hist: Vec<([f64; 2 * MAX_IIR_COEFS], [f64; 2 * MAX_IIR_COEFS])>,
    pos: usize,
}

impl Iir {
    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of::<Iir>()
            + (self.a.capacity() + self.b.capacity()) * 8
            + self.hist.capacity() * std::mem::size_of::<([f64; 2 * MAX_IIR_COEFS], [f64; 2 * MAX_IIR_COEFS])>()
    }

    pub(crate) fn new(feedforward: &[f64], feedback: &[f64]) -> Iir {
        let ff: Vec<f64> = feedforward.iter().take(MAX_IIR_COEFS).copied().collect();
        let fb: Vec<f64> = feedback.iter().take(MAX_IIR_COEFS).copied().collect();
        let a0 = fb.first().copied().filter(|x| *x != 0.0 && x.is_finite()).unwrap_or(1.0);
        let clean = |v: &f64| if v.is_finite() { v / a0 } else { 0.0 };
        let mut b: Vec<f64> = ff.iter().map(clean).collect();
        let mut a: Vec<f64> = fb.iter().map(clean).collect();
        if b.is_empty() {
            b.push(0.0);
        }
        if a.is_empty() {
            a.push(1.0);
        }
        a[0] = 1.0;
        Iir { b, a, hist: Vec::new(), pos: 0 }
    }

    pub(crate) fn process(&mut self, input: &Bus, out: &mut Bus) {
        let n = input.channels();
        let have = crate::mix::grow_vec(&mut self.hist, n.min(MAX_CHANNELS as usize), ([0.0; 2 * MAX_IIR_COEFS], [0.0; 2 * MAX_IIR_COEFS]));
        out.set_channels(n);
        let m = MAX_IIR_COEFS;
        let start = self.pos;
        for ch in 0..n {
            if ch >= have {
                out.ch_mut(ch).fill(0.0);
                continue;
            }
            let (xs, ys) = &mut self.hist[ch];
            let (src, dst) = (input.ch(ch), out.ch_mut(ch));
            let mut p = start;
            for i in 0..QUANTUM {
                let x = src[i] as f64;
                // p es la posicion de la muestra actual. Anillos duplicados: cada valor va en `p` y
                // en `p + m`, y k atras esta en `p + m - k`, sin calcular restos.
                xs[p] = x;
                xs[p + m] = x;
                let mut y = 0.0;
                for (bk, v) in self.b.iter().zip(xs[p + 1..=p + m].iter().rev()) {
                    y += bk * v;
                }
                for (ak, v) in self.a.iter().zip(ys[p + 1..=p + m].iter().rev()).skip(1) {
                    y -= ak * v;
                }
                if !y.is_finite() || y.abs() < 1e-300 {
                    y = 0.0;
                }
                ys[p] = y;
                ys[p + m] = y;
                dst[i] = y as f32;
                p = if p + 1 == m { 0 } else { p + 1 };
            }
        }
        self.pos = (start + QUANTUM) % m;
    }

    /// Trabajo por muestra de cada canal: un producto por coeficiente.
    pub(crate) fn cost(&self) -> usize {
        self.a.len() + self.b.len()
    }

    pub(crate) fn frequency_response(&self, rate: f64, freqs: &[f32], mag: &mut [f32], phase: &mut [f32]) {
        fill_response(freqs, mag, phase, rate, |w| response(&self.b, &self.a, w));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_are_finite() {
        for t in [
            FilterType::Lowpass,
            FilterType::Highpass,
            FilterType::Bandpass,
            FilterType::Lowshelf,
            FilterType::Highshelf,
            FilterType::Peaking,
            FilterType::Notch,
            FilterType::Allpass,
        ] {
            for f in [0.0, 1.0, 1000.0, 22050.0, f64::NAN, 1e30] {
                for q in [-5.0, 0.0, 1.0, 1e30, f64::INFINITY] {
                    let k = coefs(t, f, q, 6.0, 44100.0);
                    assert!([k.b0, k.b1, k.b2, k.a1, k.a2].iter().all(|x| x.is_finite()), "{t:?} {f} {q}");
                }
            }
        }
    }
}
