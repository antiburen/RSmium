//! Fuentes programadas: ConstantSourceNode, OscillatorNode y AudioBufferSourceNode.

use crate::mix::Bus;
use crate::param::Param;
use crate::wave::WaveTable;
use crate::{AudioData, QUANTUM};
use std::sync::Arc;

/// Convierte un tiempo en segundos a la primera muestra en o despues de el.
/// Devuelve (muestra, desfase en muestras entre el tiempo exacto y esa muestra, en [0, 1)).
pub(crate) fn time_to_frame(t: f64, rate: f64) -> (u64, f64) {
    let x = t * rate;
    if !x.is_finite() || x <= 0.0 {
        return if x.is_finite() || x < 0.0 { (0, 0.0) } else { (u64::MAX, 0.0) };
    }
    if x >= u64::MAX as f64 / 2.0 {
        return (u64::MAX, 0.0);
    }
    let r = x.round();
    // Los tiempos que son un numero entero de muestras salvo error de redondeo caen en esa muestra.
    if (x - r).abs() <= (x.abs() * 1e-13).max(1e-9) {
        return (r as u64, 0.0);
    }
    let c = x.ceil();
    (c as u64, c - x)
}

/// Ventana de reproduccion de una fuente.
#[derive(Clone, Debug, Default)]
pub(crate) struct Sched {
    /// Muestra de inicio y desfase subMuestra.
    pub start: Option<(u64, f64)>,
    pub stop: Option<u64>,
    pub done: bool,
}

impl Sched {
    /// Programa el inicio; `now` es la muestra del proximo cuanto. Solo la primera llamada cuenta.
    pub(crate) fn set_start(&mut self, when: f64, rate: f64, now: u64) {
        if self.start.is_some() {
            return;
        }
        let (f, frac) = time_to_frame(when, rate);
        self.start = Some(if f < now { (now, 0.0) } else { (f, frac) });
    }

    pub(crate) fn set_stop(&mut self, when: f64, rate: f64, now: u64) {
        if self.done {
            return;
        }
        let (f, _) = time_to_frame(when, rate);
        self.stop = Some(f.max(now));
    }

    /// Rango activo [a, b) dentro del cuanto que empieza en `frame` y si la fuente acaba en el.
    pub(crate) fn window(&mut self, frame: u64) -> (usize, usize, bool) {
        if self.done {
            return (0, 0, false);
        }
        let Some((s, _)) = self.start else {
            return (0, 0, false);
        };
        let e = self.stop.unwrap_or(u64::MAX).max(s);
        let rel = |x: u64| x.saturating_sub(frame).min(QUANTUM as u64) as usize;
        let (a, b) = (rel(s), rel(e));
        let ends = e < frame + QUANTUM as u64;
        if ends {
            self.done = true;
        }
        (a, b.max(a), ends)
    }
}

/// Salida de una fuente con `n` canales activa en [a, b); fuera, silencio de un canal.
fn prepare(out: &mut Bus, n: usize, a: usize, b: usize) -> bool {
    if a >= b {
        out.silence(1);
        false
    } else {
        out.silence(n);
        true
    }
}

#[derive(Debug, Default)]
pub(crate) struct Constant {
    pub sched: Sched,
}

impl Constant {
    pub(crate) fn process(&mut self, frame: u64, params: &[Param], out: &mut Bus) -> bool {
        let (a, b, ends) = self.sched.window(frame);
        if prepare(out, 1, a, b) {
            let o = out.ch_mut(0);
            for (i, x) in o.iter_mut().enumerate().take(b).skip(a) {
                *x = params[0].at(i);
            }
        }
        ends
    }
}

#[derive(Debug)]
pub(crate) struct Oscillator {
    pub wave: Arc<WaveTable>,
    pub phase: f64,
    pub sched: Sched,
}

impl Oscillator {
    pub(crate) fn new(wave: Arc<WaveTable>) -> Oscillator {
        Oscillator { wave, phase: 0.0, sched: Sched::default() }
    }

    pub(crate) fn process(&mut self, frame: u64, rate: f64, params: &[Param], out: &mut Bus) -> bool {
        let (a, b, ends) = self.sched.window(frame);
        if !prepare(out, 1, a, b) {
            return ends;
        }
        let nyquist = rate / 2.0;
        let size = self.wave.size() as f64;
        let (fp, dp) = (&params[0], &params[1]);
        let freq_at = |i: usize| {
            let f = fp.at(i) as f64 * (dp.at(i) as f64 / 1200.0).exp2();
            if f.is_finite() { f } else { 0.0 }
        };
        let fixed = fp.constant && dp.constant;
        let f0 = freq_at(0);
        let t0 = self.wave.table_for(f0, nyquist);
        let o = out.ch_mut(0);
        for (i, x) in o.iter_mut().enumerate().take(b).skip(a) {
            let (f, table) = if fixed {
                (f0, t0)
            } else {
                let f = freq_at(i);
                (f, self.wave.table_for(f, nyquist))
            };
            *x = match table {
                Some(t) => {
                    let p = self.phase * size;
                    let k = p.floor();
                    let j = (k as usize).min(t.len() - 2);
                    let fr = (p - k) as f32;
                    t[j] + (t[j + 1] - t[j]) * fr
                }
                None => 0.0,
            };
            self.phase += f / rate;
            self.phase -= self.phase.floor();
            if !self.phase.is_finite() {
                self.phase = 0.0;
            }
        }
        ends
    }
}

#[derive(Debug, Default)]
pub(crate) struct BufferSource {
    pub buffer: Option<Arc<AudioData>>,
    pub looping: bool,
    pub loop_start: f64,
    pub loop_end: f64,
    pub offset: f64,
    pub duration: Option<f64>,
    pub sched: Sched,
    pos: f64,
    started: bool,
    entered: bool,
    elapsed: f64,
}

impl BufferSource {
    pub(crate) fn process(&mut self, frame: u64, rate: f64, params: &[Param], out: &mut Bus) -> bool {
        let (a, b, mut ends) = self.sched.window(frame);
        let Some(buf) = self.buffer.clone() else {
            out.silence(1);
            return ends;
        };
        let len = buf.frames();
        let nch = buf.channels.len().max(1);
        if !prepare(out, nch, a, b) || len == 0 {
            if len == 0 && a < b {
                out.silence(1);
            }
            return ends;
        }
        let bsr = if buf.sample_rate.is_finite() && buf.sample_rate > 0.0 { buf.sample_rate as f64 } else { rate };
        let computed = params[0].at(0) as f64 * (params[1].at(0) as f64 / 1200.0).exp2();
        let mut step = computed * bsr / rate;
        if !step.is_finite() {
            step = 0.0;
        }
        let lenf = len as f64;
        let dur = lenf / bsr;
        let (ls, le) = if self.looping && self.loop_start >= 0.0 && self.loop_end > 0.0 && self.loop_start < self.loop_end {
            (self.loop_start * bsr, self.loop_end.min(dur) * bsr)
        } else {
            (0.0, lenf)
        };
        let span = le - ls;
        let limit = self.duration.map(|d| if d.is_finite() { d.max(0.0) * bsr } else { f64::INFINITY });
        let start_frac = self.sched.start.map(|(_, f)| f).unwrap_or(0.0);
        let mut stop_at = b;
        for i in a..b {
            if !self.started {
                let mut off = if self.offset.is_finite() { (self.offset * bsr).clamp(0.0, lenf) } else { 0.0 };
                if self.looping && step >= 0.0 && off >= le {
                    off = le;
                }
                if self.looping && step < 0.0 && off < ls {
                    off = ls;
                }
                self.pos = off + start_frac * step;
                self.started = true;
            }
            if limit.is_some_and(|l| self.elapsed >= l) {
                stop_at = i;
                ends = true;
                break;
            }
            if self.looping && span > 0.0 {
                if !self.entered {
                    let off = (self.offset * bsr).max(0.0);
                    if (off < le && self.pos >= ls) || (off >= le && self.pos < le) {
                        self.entered = true;
                    }
                }
                if self.entered && (self.pos >= le || self.pos < ls) {
                    self.pos = ls + (self.pos - ls).rem_euclid(span);
                    if self.pos >= le {
                        self.pos = ls;
                    }
                }
            }
            if self.pos >= 0.0 && self.pos < lenf {
                let k = self.pos.floor();
                let j = k as usize;
                let f = (self.pos - k) as f32;
                let wrap = self.looping && self.entered && span > 0.0;
                let next = if wrap && (j + 1) as f64 >= le {
                    Some((((j + 1) as f64 - span).floor().max(0.0) as usize).min(len - 1))
                } else if j + 1 < len {
                    Some(j + 1)
                } else {
                    None
                };
                for c in 0..nch {
                    let d = &buf.channels[c];
                    let s0 = d.get(j).copied().unwrap_or(0.0);
                    let s1 = match next {
                        Some(n) => d.get(n).copied().unwrap_or(0.0),
                        // Tras la ultima muestra se extrapola con la pendiente de las dos ultimas.
                        None if j >= 1 => 2.0 * s0 - d.get(j - 1).copied().unwrap_or(0.0),
                        None => s0,
                    };
                    out.ch_mut(c)[i] = s0 + (s1 - s0) * f;
                }
            } else if !self.looping && ((step >= 0.0 && self.pos >= lenf) || (step < 0.0 && self.pos < 0.0)) {
                stop_at = i;
                ends = true;
                break;
            }
            self.pos += step;
            self.elapsed += step.abs();
        }
        if stop_at < b {
            self.sched.done = true;
        }
        if stop_at == a {
            out.silence(1);
        }
        ends
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_up() {
        assert_eq!(time_to_frame(10.0 / 44100.0, 44100.0).0, 10);
        let (f, frac) = time_to_frame(10.3 / 44100.0, 44100.0);
        assert_eq!(f, 11);
        assert!((frac - 0.7).abs() < 1e-9);
        assert_eq!(time_to_frame(f64::NAN, 44100.0).0, u64::MAX);
        assert_eq!(time_to_frame(-1.0, 44100.0).0, 0);
        assert_eq!(time_to_frame(f64::INFINITY, 44100.0).0, u64::MAX);
    }
}
