//! AudioParam: linea de tiempo de automatizacion, valor intrinseco y valor calculado por cuanto.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::sync::Arc;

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
    Curve { values: Arc<[f32]>, duration: f64 },
}

impl Kind {
    fn same_type(&self, o: &Kind) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(o)
    }
    fn is_ramp(&self) -> bool {
        matches!(self, Kind::Linear(_) | Kind::Exp(_))
    }
}

/// Clave de un evento: tiempo y orden de llegada (los del mismo tiempo, en el orden en que se programaron).
#[derive(Clone, Copy, Debug)]
struct Key(f64, u64);

impl PartialEq for Key {
    fn eq(&self, o: &Key) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Key {}
impl PartialOrd for Key {
    fn partial_cmp(&self, o: &Key) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Key {
    fn cmp(&self, o: &Key) -> Ordering {
        self.0.total_cmp(&o.0).then(self.1.cmp(&o.1))
    }
}

/// Bytes que se cuentan por evento en `events` (clave, evento y lo que anade el arbol).
pub(crate) const EVENT_BYTES: usize = std::mem::size_of::<Key>() + std::mem::size_of::<Event>() + 32;

fn curve_bytes(e: &Event) -> usize {
    if let Kind::Curve { values, .. } = &e.kind { values.len() * 4 } else { 0 }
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
    /// Linea de tiempo ordenada. Programar, sustituir y cancelar cuestan `log n` en cualquier orden
    /// (con un `Vec`, 65536 eventos programados de atras adelante movian ~100 GB de memoria).
    events: BTreeMap<Key, Event>,
    /// Orden de llegada del siguiente evento.
    seq: u64,
    /// Bytes de los valores de las curvas de `events`.
    curve_bytes: usize,
    /// Copia en `Vec` de `events` para calcular (acceso por indice); se rehace al calcular si cambio.
    timeline: Vec<Event>,
    /// Tiempo del primer cambio desde que se rehizo `timeline` (`None`: al dia).
    dirty: Option<f64>,
    /// Valor justo antes de cada evento de `timeline` (para setTarget), calculado hasta `valid`.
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
            events: BTreeMap::new(),
            seq: 0,
            curve_bytes: 0,
            timeline: Vec::new(),
            dirty: None,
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

    /// Bytes fuera del `Param`: la linea de tiempo (y su copia), lo calculado y las conexiones.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.events.len() * EVENT_BYTES
            + self.timeline.capacity() * std::mem::size_of::<Event>()
            + self.before.capacity() * 4
            + self.inputs.capacity() * std::mem::size_of::<Conn>()
            + self.curve_bytes
    }

    /// Anota que la linea de tiempo cambio desde `t`.
    fn touch(&mut self, t: f64) {
        self.dirty = Some(self.dirty.map_or(t, |d| d.min(t)));
    }

    /// Los eventos del tiempo `t`, en orden de llegada.
    fn at_time(&self, t: f64) -> impl DoubleEndedIterator<Item = (&Key, &Event)> {
        self.events.range(Key(t, 0)..=Key(t, u64::MAX))
    }

    /// Anade al final de los del mismo tiempo, sin sustituir.
    fn push(&mut self, ev: Event) {
        self.touch(ev.time);
        self.curve_bytes += curve_bytes(&ev);
        self.events.insert(Key(ev.time, self.seq), ev);
        self.seq += 1;
    }

    fn insert(&mut self, ev: Event) {
        if self.events.len() >= MAX_EVENTS {
            return;
        }
        // Mismo tiempo y mismo tipo: se sustituye en su sitio.
        let same = self.at_time(ev.time).find(|(_, e)| e.kind.same_type(&ev.kind)).map(|(k, _)| *k);
        if let Some(k) = same {
            self.touch(ev.time);
            self.curve_bytes += curve_bytes(&ev);
            if let Some(old) = self.events.insert(k, ev) {
                self.curve_bytes -= curve_bytes(&old);
            }
            return;
        }
        self.push(ev);
    }

    /// Rehace `timeline` si la linea de tiempo cambio, conservando lo calculado antes del cambio.
    fn sync(&mut self) {
        if let Some(t) = self.dirty.take() {
            self.timeline.clear();
            self.timeline.extend(self.events.values().cloned());
            let i = self.timeline.partition_point(|e| e.time < t);
            self.invalidate(i);
        }
    }

    /// Programa un evento. `now` es el tiempo actual del contexto (los tiempos pasados se llevan a el).
    pub(crate) fn schedule(&mut self, ev: Automation, now: f64) -> Result<(), AutomationError> {
        // `+ 0.0` quita el -0 (la clave ordena -0 antes que 0).
        let fin = |t: f64| if t.is_finite() { t.max(now) + 0.0 } else { now + 0.0 };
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
                (Kind::Curve { values: values.into(), duration: d }, fin(start))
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
        if let Some(last) = self.events.range(..=Key(time, u64::MAX)).next_back().map(|(k, _)| k.0) {
            let covered = self.at_time(last).any(|(_, e)| matches!(&e.kind, Kind::Curve { duration, .. } if time >= e.time && time < e.time + duration));
            if covered {
                return Err(AutomationError::Overlap);
            }
        }
        if let Kind::Curve { duration, .. } = &kind
            && self.events.range((Excluded(Key(time, u64::MAX)), Unbounded)).next().is_some_and(|(_, e)| e.time < time + duration)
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
        let t = t + 0.0;
        let tail = self.events.split_off(&Key(t, 0));
        self.curve_bytes -= tail.values().map(curve_bytes).sum::<usize>();
        self.touch(t);
    }

    /// cancelAndHoldAtTime.
    pub(crate) fn cancel_and_hold(&mut self, t: f64) {
        if !t.is_finite() {
            return;
        }
        let t = t + 0.0;
        let v = self.value_at(t);
        let split = Key(t, u64::MAX);
        let next_ramp = self.events.range((Excluded(split), Unbounded)).next().map(|(_, e)| e.kind.clone()).filter(Kind::is_ramp);
        let prev_hold = self.events.range((Unbounded, Included(split))).next_back().is_some_and(|(_, e)| match &e.kind {
            Kind::Target { .. } => true,
            Kind::Curve { duration, .. } => t < e.time + duration,
            _ => false,
        });
        let tail = self.events.split_off(&split);
        self.curve_bytes -= tail.values().map(curve_bytes).sum::<usize>();
        self.touch(t);
        let (call_time, call_value) = (t, v);
        match next_ramp {
            Some(Kind::Linear(_)) => self.push(Event { kind: Kind::Linear(v), time: t, call_time, call_value }),
            Some(Kind::Exp(_)) => self.push(Event { kind: Kind::Exp(v), time: t, call_time, call_value }),
            _ if prev_hold => self.push(Event { kind: Kind::Set(v), time: t, call_time, call_value }),
            _ => {}
        }
    }

    fn ensure_before(&mut self, upto: usize) {
        while self.valid <= upto && self.valid < self.timeline.len() {
            let i = self.valid;
            let v = if i == 0 { self.current } else { self.eval_with(i - 1, self.timeline[i].time, false) };
            self.before.push(v);
            self.valid += 1;
        }
    }

    /// Valor "sostenido" al tiempo del evento `i` (inicio de una rampa que le siga).
    fn held(&self, i: usize) -> (f64, f32) {
        let e = &self.timeline[i];
        match &e.kind {
            Kind::Set(v) | Kind::Linear(v) | Kind::Exp(v) => (e.time, *v),
            Kind::Target { .. } => (e.time, self.before.get(i).copied().unwrap_or(self.current)),
            Kind::Curve { values, duration } => (e.time + duration, values.last().copied().unwrap_or(0.0)),
        }
    }

    /// Valor con `i` como ultimo evento iniciado. `ramps` mira si el siguiente evento es una rampa.
    fn eval_with(&self, i: usize, t: f64, ramps: bool) -> f32 {
        if ramps
            && let Some(next) = self.timeline.get(i + 1)
            && next.kind.is_ramp()
        {
            let (t0, v0) = self.held(i);
            return ramp(&next.kind, t0, v0, next.time, t);
        }
        let e = &self.timeline[i];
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
            if let Some(next) = self.timeline.first()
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
        self.sync();
        let idx = self.timeline.partition_point(|e| e.time <= t);
        self.intrinsic(idx, t)
    }

    /// Calcula el bloque intrinseco del cuanto que empieza en `frame`. Las entradas de audio
    /// (`input`, ya en mono) se suman despues con `finish`.
    pub(crate) fn compute(&mut self, frame: u64, rate: f64) {
        self.sync();
        let t0 = frame as f64 / rate;
        if self.timeline.is_empty() {
            self.block = [self.current; QUANTUM];
            self.constant = true;
        } else if !self.a_rate {
            let v = self.value_at(t0);
            self.block = [v; QUANTUM];
            self.constant = true;
            self.current = v;
        } else {
            let mut idx = self.timeline.partition_point(|e| e.time <= t0);
            let mut first = 0.0;
            for n in 0..QUANTUM {
                let t = (frame + n as u64) as f64 / rate;
                while idx < self.timeline.len() && self.timeline[idx].time <= t {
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
        if !self.a_rate && !self.timeline.is_empty() {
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

    /// `prune` para un parametro que no se calcula.
    pub(crate) fn forget_before(&mut self, t: f64) {
        self.sync();
        self.prune(t);
    }

    /// Quita los eventos que ya no influyen a partir de `t` (conserva el ultimo iniciado).
    fn prune(&mut self, t: f64) {
        let mut drop = 0;
        while drop + 1 < self.timeline.len() && self.timeline[drop + 1].time <= t {
            drop += 1;
        }
        if drop == 0 {
            return;
        }
        self.ensure_before(drop);
        self.timeline.drain(..drop);
        // `events` tiene el mismo orden que `timeline` (al dia tras `sync`).
        for _ in 0..drop {
            if let Some((_, e)) = self.events.pop_first() {
                self.curve_bytes -= curve_bytes(&e);
            }
        }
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

    /// Programar en cualquier orden no recoloca la linea de tiempo: 65536 eventos de atras adelante
    /// movian ~100 GB con `Vec::insert` (3,6 s). Ahora programar no toca `timeline` y el primer
    /// calculo la rehace una sola vez.
    #[test]
    fn scheduling_in_reverse_does_not_move_the_timeline() {
        let mut p = Param::new(0.0, -1.0, 1.0, true);
        for i in (0..MAX_EVENTS).rev() {
            p.schedule(Automation::SetValue { value: (i % 7) as f32 / 8.0, time: i as f64 / SR }, 0.0).unwrap();
        }
        assert_eq!((p.events.len(), p.timeline.len()), (MAX_EVENTS, 0));
        p.compute(0, SR);
        assert!(p.timeline.windows(2).all(|w| w[0].time < w[1].time));
        let v: Vec<f32> = (0..QUANTUM).map(|i| p.at(i)).collect();
        assert_eq!(v, (0..QUANTUM).map(|i| (i % 7) as f32 / 8.0).collect::<Vec<_>>());
    }

    /// El orden en que se programan eventos de tiempos distintos no cambia el resultado (rampas,
    /// setTarget, curvas). Al mismo tiempo y mismo tipo se sustituye: gana el ultimo, en el sitio del primero.
    #[test]
    fn order_of_scheduling_does_not_matter() {
        let evs = || -> Vec<Automation> {
            let t = |x: f64| x * 0.002;
            let mut v = Vec::new();
            for i in 0..40 {
                let x = i as f64;
                v.push(match i % 5 {
                    0 => Automation::SetValue { value: (i as f32) / 50.0, time: t(x) },
                    1 => Automation::LinearRamp { value: -0.5, end_time: t(x) },
                    2 => Automation::ExponentialRamp { value: 0.25, end_time: t(x) },
                    3 => Automation::SetTarget { target: 0.75, start: t(x), time_constant: 0.001 },
                    _ => Automation::SetValue { value: 0.1, time: t(x - 0.5) },
                });
            }
            v.push(Automation::SetCurve { values: vec![0.0, 0.5, -0.5], start: t(41.0), duration: t(3.0) });
            v
        };
        let run = |order: &[usize]| {
            let mut p = Param::new(0.0, -1.0, 1.0, true);
            let mut all: Vec<Option<Automation>> = evs().into_iter().map(Some).collect();
            for &i in order {
                p.schedule(all[i].take().unwrap(), 0.0).unwrap();
            }
            render(&mut p, 128 * 30)
        };
        let n = evs().len();
        let fwd: Vec<usize> = (0..n).collect();
        let rev: Vec<usize> = (0..n).rev().collect();
        let mixed: Vec<usize> = (0..n).map(|i| (i * 17) % n).collect();
        let a = run(&fwd);
        assert_eq!(a, run(&rev));
        assert_eq!(a, run(&mixed));
        // Sustituir al mismo tiempo gana el ultimo, en el sitio del primero.
        let mut p = Param::new(0.0, -1.0, 1.0, true);
        p.schedule(Automation::SetValue { value: 0.5, time: 0.0 }, 0.0).unwrap();
        p.schedule(Automation::LinearRamp { value: 1.0, end_time: 0.0 }, 0.0).unwrap();
        p.schedule(Automation::SetValue { value: 0.25, time: 0.0 }, 0.0).unwrap();
        p.sync();
        assert_eq!(p.timeline.len(), 2);
        assert!(matches!(p.timeline[0].kind, Kind::Set(v) if v == 0.25));
        // Tambien cuando no son los primeros de la linea.
        let mut p = Param::new(0.0, -1.0, 1.0, true);
        for (v, t) in [(0.1, 1.0), (0.2, 2.0)] {
            p.schedule(Automation::SetValue { value: v, time: t }, 0.0).unwrap();
        }
        p.schedule(Automation::LinearRamp { value: 1.0, end_time: 2.0 }, 0.0).unwrap();
        p.schedule(Automation::SetValue { value: 0.3, time: 2.0 }, 0.0).unwrap();
        p.sync();
        assert_eq!(p.timeline.len(), 3);
        assert!(matches!(p.timeline[1].kind, Kind::Set(v) if v == 0.3));
    }
}
