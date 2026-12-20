//! AudioParam: linea de tiempo de automatizacion, valor intrinseco y valor calculado por cuanto.

use crate::{Automation, AutomationError, NodeId, QUANTUM};

/// Eventos como maximo en la linea de tiempo de un parametro; los que pasan de ahi se ignoran.
pub const MAX_EVENTS: usize = 1 << 16;

/// Conexion de una salida de nodo (origen, salida).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Conn {
    pub src: NodeId,
    pub output: u32,
}

#[derive(Clone, Debug)]
enum Kind {
    Set(f32),
    Linear(f32),
    Exp(f32),
    Target { target: f32, tc: f64 },
    Curve { values: Vec<f32>, duration: f64 },
}

impl Kind {
    fn same_type(&self, o: &Kind) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(o)
    }
    fn is_ramp(&self) -> bool {
        matches!(self, Kind::Linear(_) | Kind::Exp(_))
    }
}

#[derive(Clone, Debug)]
struct Event {
    kind: Kind,
    /// Tiempo del evento: inicio para Set/Target/Curve, final para las rampas.
    time: f64,
    /// Para rampas sin evento anterior: cuando se programo y el valor de entonces.
    call_time: f64,
    call_value: f32,
}

/// Parametro de un nodo.
#[derive(Clone, Debug)]
pub(crate) struct Param {
    pub default: f32,
    pub min: f32,
    pub max: f32,
    pub a_rate: bool,
    /// Solo k-rate (DynamicsCompressor, AudioBufferSourceNode): no se puede pasar a a-rate.
    pub fixed_rate: bool,
    /// [[current value]]: lo que devuelve `value`.
    current: f32,
    events: Vec<Event>,
    /// Valor justo antes de cada evento (para setTarget), calculado hasta `valid`.
    before: Vec<f32>,
    valid: usize,
    pub inputs: Vec<Conn>,
    /// Valores calculados del ultimo cuanto.
    pub block: [f32; QUANTUM],
    /// El bloque es constante (sin automatizacion ni entradas en este cuanto).
    pub constant: bool,
}

fn curve_value(values: &[f32], start: f64, duration: f64, t: f64) -> f32 {
    let n = values.len();
    if n == 0 {
        return 0.0;
    }
    if n == 1 || duration <= 0.0 || t >= start + duration {
        return values[n - 1];
    }
    let pos = ((t - start) / duration * (n - 1) as f64).max(0.0);
    let k = pos.floor();
    let i = k as usize;
    if i >= n - 1 {
        return values[n - 1];
    }
    let f = pos - k;
    let (a, b) = (values[i] as f64, values[i + 1] as f64);
    (a + (b - a) * f) as f32
}

impl Param {
    pub(crate) fn new(default: f32, min: f32, max: f32, a_rate: bool) -> Param {
        Param {
            default,
            min,
            max,
            a_rate,
            fixed_rate: false,
            current: default,
            events: Vec::new(),
            before: Vec::new(),
            valid: 0,
            inputs: Vec::new(),
            block: [default; QUANTUM],
            constant: true,
        }
    }

    pub(crate) fn k_rate_only(mut self) -> Param {
        self.a_rate = false;
        self.fixed_rate = true;
        self
    }

    pub(crate) fn value(&self) -> f32 {
        self.current
    }

    /// Setter de `value`: fija [[current value]] y programa setValueAtTime(v, ahora).
    pub(crate) fn set_value(&mut self, v: f32, now: f64) {
        if !v.is_finite() {
            return;
        }
        self.current = v;
        let _ = self.schedule(Automation::SetValue { value: v, time: now }, now);
    }

    fn invalidate(&mut self, from: usize) {
        self.valid = self.valid.min(from);
        self.before.truncate(self.valid);
    }

    fn insert(&mut self, ev: Event) {
        if self.events.len() >= MAX_EVENTS {
            return;
        }
        // Mismo tiempo y mismo tipo: se sustituye.
        // Solo los del mismo tiempo (busqueda binaria: insertar `n` eventos no cuesta `n^2`).
        let lo = self.events.partition_point(|e| e.time < ev.time);
        if let Some(i) = (lo..self.events.len()).take_while(|&i| self.events[i].time == ev.time).find(|&i| self.events[i].kind.same_type(&ev.kind)) {
            self.events[i] = ev;
            self.invalidate(i);
            return;
        }
        let i = self.events.partition_point(|e| e.time <= ev.time);
        self.events.insert(i, ev);
        self.invalidate(i);
    }

    /// Programa un evento. `now` es el tiempo actual del contexto (los tiempos pasados se llevan a el).
    pub(crate) fn schedule(&mut self, ev: Automation, now: f64) -> Result<(), AutomationError> {
        let fin = |t: f64| if t.is_finite() { t.max(now) } else { now };
        let (kind, time) = match ev {
            Automation::SetValue { value, time } => (Kind::Set(value), fin(time)),
            Automation::LinearRamp { value, end_time } => (Kind::Linear(value), fin(end_time)),
            Automation::ExponentialRamp { value, end_time } => (Kind::Exp(value), fin(end_time)),
            Automation::SetTarget { target, start, time_constant } => {
                let tc = if time_constant.is_finite() { time_constant.max(0.0) } else { 0.0 };
                (Kind::Target { target, tc }, fin(start))
            }
            Automation::SetCurve { values, start, duration } => {
                let d = if duration.is_finite() && duration > 0.0 {
                    duration
                } else {
                    return Ok(());
                };
                (Kind::Curve { values, duration: d }, fin(start))
            }
        };
        let finite = match &kind {
            Kind::Set(v) | Kind::Linear(v) | Kind::Exp(v) => v.is_finite(),
            Kind::Target { target, .. } => target.is_finite(),
            Kind::Curve { values, .. } => !values.is_empty() && values.iter().all(|v| v.is_finite()),
        };
        if !finite {
            return Ok(());
        }
        // Reglas de solapamiento con setValueCurveAtTime. Dentro de una curva no hay mas eventos
        // (eso es lo que se impide), asi que la unica que puede contener `time` empieza en el
        // ultimo tiempo con eventos que no pasa de `time`: basta mirar los de ese tiempo.
        let at = self.events.partition_point(|e| e.time <= time);
        if let Some(last) = at.checked_sub(1).map(|i| self.events[i].time) {
            let covered = self.events[..at]
                .iter()
                .rev()
                .take_while(|e| e.time == last)
                .any(|e| matches!(&e.kind, Kind::Curve { duration, .. } if time >= e.time && time < e.time + duration));
            if covered {
                return Err(AutomationError::Overlap);
            }
        }
        if let Kind::Curve { duration, .. } = &kind
            && self.events.get(at).is_some_and(|e| e.time < time + duration)
        {
            return Err(AutomationError::Overlap);
        }
        let end_set = match &kind {
            Kind::Curve { values, duration } => values.last().map(|&v| (v, time + duration)),
            _ => None,
        };
        self.insert(Event { kind, time, call_time: now, call_value: self.current });
        // Al acabar la curva hay un setValueAtTime implicito con su ultimo valor.
        if let Some((v, t)) = end_set {
            self.insert(Event { kind: Kind::Set(v), time: t, call_time: now, call_value: self.current });
        }
        Ok(())
    }

    /// cancelScheduledValues: quita los eventos con tiempo >= `t`.
    pub(crate) fn cancel(&mut self, t: f64) {
        let t = if t.is_finite() { t } else { return };
        let keep = self.events.iter().take_while(|e| e.time < t).count();
        // `events` esta ordenado: basta con truncar.
        self.events.truncate(keep);
        self.invalidate(keep);
    }

    /// cancelAndHoldAtTime.
    pub(crate) fn cancel_and_hold(&mut self, t: f64) {
        if !t.is_finite() {
            return;
        }
        let v = self.value_at(t);
        let last = self.events.partition_point(|e| e.time <= t);
        let next_ramp = self.events.get(last).map(|e| e.kind.clone()).filter(Kind::is_ramp);
        let prev_hold = last > 0
            && match &self.events[last - 1].kind {
                Kind::Target { .. } => true,
                Kind::Curve { duration, .. } => t < self.events[last - 1].time + duration,
                _ => false,
            };
        self.events.truncate(last);
        self.invalidate(last);
        let (call_time, call_value) = (t, v);
        match next_ramp {
            Some(Kind::Linear(_)) => self.events.push(Event { kind: Kind::Linear(v), time: t, call_time, call_value }),
            Some(Kind::Exp(_)) => self.events.push(Event { kind: Kind::Exp(v), time: t, call_time, call_value }),
            _ if prev_hold => self.events.push(Event { kind: Kind::Set(v), time: t, call_time, call_value }),
            _ => {}
        }
    }

    fn ensure_before(&mut self, upto: usize) {
        while self.valid <= upto && self.valid < self.events.len() {
            let i = self.valid;
            let v = if i == 0 { self.current } else { self.eval_with(i - 1, self.events[i].time, false) };
            self.before.push(v);
            self.valid += 1;
        }
    }

    /// Valor "sostenido" al tiempo del evento `i` (inicio de una rampa que le siga).
    fn held(&self, i: usize) -> (f64, f32) {
        let e = &self.events[i];
        match &e.kind {
            Kind::Set(v) | Kind::Linear(v) | Kind::Exp(v) => (e.time, *v),
            Kind::Target { .. } => (e.time, self.before.get(i).copied().unwrap_or(self.current)),
            Kind::Curve { values, duration } => (e.time + duration, values.last().copied().unwrap_or(0.0)),
        }
    }

    /// Valor con `i` como ultimo evento iniciado. `ramps` mira si el siguiente evento es una rampa.
    fn eval_with(&self, i: usize, t: f64, ramps: bool) -> f32 {
        if ramps
            && let Some(next) = self.events.get(i + 1)
            && next.kind.is_ramp()
        {
            let (t0, v0) = self.held(i);
            return ramp(&next.kind, t0, v0, next.time, t);
        }
        let e = &self.events[i];
        match &e.kind {
            Kind::Set(v) | Kind::Linear(v) | Kind::Exp(v) => *v,
            Kind::Target { target, tc } => {
                let v0 = self.before.get(i).copied().unwrap_or(self.current);
                if *tc <= 0.0 {
                    return *target;
                }
                let k = (-(t - e.time) / tc).exp();
                (*target as f64 + (v0 as f64 - *target as f64) * k) as f32
            }
            Kind::Curve { values, duration } => curve_value(values, e.time, *duration, t),
        }
    }

    /// Valor intrinseco en `t`, con `idx` = numero de eventos con tiempo <= t.
    fn intrinsic(&mut self, idx: usize, t: f64) -> f32 {
        if idx == 0 {
            if let Some(next) = self.events.first()
                && next.kind.is_ramp()
            {
                return ramp(&next.kind, next.call_time, next.call_value, next.time, t);
            }
            return self.current;
        }
        self.ensure_before(idx - 1);
        self.eval_with(idx - 1, t, true)
    }

    fn value_at(&mut self, t: f64) -> f32 {
        let idx = self.events.partition_point(|e| e.time <= t);
        self.intrinsic(idx, t)
    }

    /// Calcula el bloque intrinseco del cuanto que empieza en `frame`. Las entradas de audio
    /// (`input`, ya en mono) se suman despues con `finish`.
    pub(crate) fn compute(&mut self, frame: u64, rate: f64) {
        let t0 = frame as f64 / rate;
        if self.events.is_empty() {
            self.block = [self.current; QUANTUM];
            self.constant = true;
        } else if !self.a_rate {
            let v = self.value_at(t0);
            self.block = [v; QUANTUM];
            self.constant = true;
            self.current = v;
        } else {
            let mut idx = self.events.partition_point(|e| e.time <= t0);
            let mut first = 0.0;
            for n in 0..QUANTUM {
                let t = (frame + n as u64) as f64 / rate;
                while idx < self.events.len() && self.events[idx].time <= t {
                    idx += 1;
                }
                let v = self.intrinsic(idx, t);
                if n == 0 {
                    first = v;
                }
                self.block[n] = v;
            }
            self.constant = self.block.iter().all(|&v| v.to_bits() == first.to_bits());
            self.current = first;
            self.prune(frame as f64 / rate + QUANTUM as f64 / rate);
        }
        if !self.a_rate && !self.events.is_empty() {
            self.prune((frame + QUANTUM as u64) as f64 / rate);
        }
    }

    /// Suma la entrada de audio y limita al rango nominal. `input` es None si no hay conexiones.
    pub(crate) fn finish(&mut self, input: Option<&[f32]>) {
        if let Some(inp) = input {
            if self.a_rate {
                for (b, x) in self.block.iter_mut().zip(inp) {
                    *b += x;
                }
                self.constant = false;
            } else {
                let x = inp[0];
                for b in self.block.iter_mut() {
                    *b += x;
                }
            }
        }
        let (lo, hi, d) = (self.min, self.max, self.default);
        for b in self.block.iter_mut() {
            *b = if b.is_nan() { d } else { b.clamp(lo, hi) };
        }
    }

    /// Valor del bloque en la muestra `i` (o el unico si es constante).
    pub(crate) fn at(&self, i: usize) -> f32 {
        self.block[if self.constant { 0 } else { i }]
    }

    /// Quita los eventos que ya no influyen a partir de `t` (conserva el ultimo iniciado).
    fn prune(&mut self, t: f64) {
        let mut drop = 0;
        while drop + 1 < self.events.len() && self.events[drop + 1].time <= t {
            drop += 1;
        }
        if drop == 0 {
            return;
        }
        self.ensure_before(drop);
        self.events.drain(..drop);
        let n = drop.min(self.before.len());
        self.before.drain(..n);
        self.valid = self.valid.saturating_sub(drop).min(self.before.len());
    }
}

fn ramp(kind: &Kind, t0: f64, v0: f32, t1: f64, t: f64) -> f32 {
    let (lin, v1) = match kind {
        Kind::Linear(v) => (true, *v),
        Kind::Exp(v) => (false, *v),
        _ => return v0,
    };
    if t >= t1 {
        return v1;
    }
    if t1 <= t0 || t < t0 {
        return v0;
    }
    let f = (t - t0) / (t1 - t0);
    let (a, b) = (v0 as f64, v1 as f64);
    if lin {
        (a + (b - a) * f) as f32
    } else if a == 0.0 || a * b < 0.0 {
        v0
    } else {
        (a * (b / a).powf(f)) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 44100.0;

    fn render(p: &mut Param, frames: u64) -> Vec<f32> {
        let mut out = Vec::new();
        let mut f = 0;
        while f < frames {
            p.compute(f, SR);
            p.finish(None);
            out.extend_from_slice(&p.block);
            f += QUANTUM as u64;
        }
        out
    }

    #[test]
    fn set_and_linear() {
        let mut p = Param::new(1.0, f32::MIN, f32::MAX, true);
        p.schedule(Automation::SetValue { value: 0.2, time: 100.0 / SR }, 0.0).unwrap();
        p.schedule(Automation::LinearRamp { value: 0.8, end_time: 300.0 / SR }, 0.0).unwrap();
        let v = render(&mut p, 512);
        assert_eq!(v[99], 1.0);
        assert_eq!(v[100], 0.2);
        assert!((v[200] - 0.5).abs() < 1e-6);
        assert_eq!(v[400], 0.8);
    }

    #[test]
    fn curve_overlap() {
        let mut p = Param::new(0.0, -1.0, 1.0, true);
        let c = || Automation::SetCurve { values: vec![0.0, 1.0], start: 1.0, duration: 1.0 };
        p.schedule(c(), 0.0).unwrap();
        assert_eq!(p.schedule(Automation::SetValue { value: 0.0, time: 1.5 }, 0.0), Err(AutomationError::Overlap));
        assert_eq!(p.schedule(Automation::SetValue { value: 0.0, time: 2.0 }, 0.0), Ok(()));
        assert_eq!(p.schedule(Automation::SetCurve { values: vec![0.0], start: 0.5, duration: 1.0 }, 0.0), Err(AutomationError::Overlap));
    }

    #[test]
    fn events_bounded() {
        let mut p = Param::new(0.0, -1.0, 1.0, true);
        for i in 0..(MAX_EVENTS + 10) {
            p.schedule(Automation::SetValue { value: 0.5, time: 1.0 + i as f64 }, 0.0).unwrap();
        }
        assert_eq!(p.events.len(), MAX_EVENTS);
    }

    #[test]
    fn prune_keeps_target_start() {
        let mut p = Param::new(0.0, -10.0, 10.0, true);
        p.schedule(Automation::SetValue { value: 2.0, time: 0.0 }, 0.0).unwrap();
        p.schedule(Automation::SetTarget { target: 0.0, start: 0.01, time_constant: 0.1 }, 0.0).unwrap();
        p.schedule(Automation::SetValue { value: 5.0, time: 10.0 }, 0.0).unwrap();
        let v = render(&mut p, 128 * 40);
        let t = 4000.0 / SR;
        let want = 2.0 * (-(t - 0.01) / 0.1f64).exp();
        assert!((v[4000] as f64 - want).abs() < 1e-6);
        assert!(p.events.len() <= 2);
    }
}
