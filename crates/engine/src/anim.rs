//! Transiciones y animaciones CSS.
//!
//! Tras cada cambio de estilos se comparan los de los elementos con `transition-*` con los
//! anteriores y se revisa la lista de `animation-name`. En cada fotograma se calculan los
//! valores intermedios y se imponen con `StyleEngine::set_animated`.
//!
//! Las preferencias de movimiento reducido llegan a la pagina por `@media
//! (prefers-reduced-motion)`, como en los demas navegadores; el motor solo las aplica a su
//! propio desplazamiento suave.
//!
//! No soportado: `animation-composition` distinto de `replace`, propiedades personalizadas,
//! transiciones en pseudoelementos y `@starting-style`.

use crate::limits::MAX_ANIMATIONS;
use rsm_css::values::{AnimationDirection, AnimationFillMode, AnimationName, AnimationPlayState, Easing, IterationCount, TransitionBehavior, TransitionProperty};
use rsm_css::{ComputedStyle, DeclId, ElementState, KeyframesRule, LonghandId, PropertyId, PropertyValue, StyleEngine, interpolate};
use rsm_dom::{Document, NodeId};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

struct Transition {
    from: PropertyValue,
    to: PropertyValue,
    start: Instant,
    delay: f32,
    duration: f32,
    easing: Easing,
}

/// Fotograma clave con sus valores ya calculados para el elemento.
struct Frame {
    at: f32,
    easing: Option<Easing>,
    values: Vec<PropertyValue>,
}

struct Animation {
    name: Rc<str>,
    start: Instant,
    /// Instante en el que se detuvo con `animation-play-state: paused`.
    paused: Option<Instant>,
    duration: f32,
    delay: f32,
    count: f32,
    direction: AnimationDirection,
    fill: AnimationFillMode,
    easing: Easing,
    frames: Vec<Frame>,
    over: bool,
}

#[derive(Default)]
struct Target {
    transitions: HashMap<LonghandId, Transition>,
    animations: Vec<Animation>,
}

/// Aviso para los scripts.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Event {
    pub node: NodeId,
    pub kind: &'static str,
}

#[derive(Default)]
pub(crate) struct Animations {
    targets: HashMap<NodeId, Target>,
    /// Estilo anterior de los elementos con transiciones.
    before: HashMap<NodeId, Rc<ComputedStyle>>,
    /// Elementos a los que se impusieron valores en la ultima pasada.
    applied: HashSet<NodeId>,
    pub events: Vec<Event>,
}

impl Animations {
    /// Hay algo que avanza con el tiempo.
    pub fn running(&self) -> bool {
        self.targets.values().any(|t| !t.transitions.is_empty() || t.animations.iter().any(|a| !a.over && a.paused.is_none()))
    }

    /// Retira los valores impuestos, para que el proximo calculo de los estilos verdaderos.
    pub fn release(&mut self, styles: &mut StyleEngine) {
        for n in self.applied.drain() {
            styles.set_animated(n, None);
        }
    }

    /// Los estilos son los verdaderos, recien calculados: inicia y retira lo que proceda.
    pub fn detect(&mut self, doc: &Document, styles: &mut StyleEngine, state: &dyn ElementState, now: Instant) {
        let initial = ComputedStyle::initial();
        let mut before = HashMap::new();
        let mut animated: HashSet<NodeId> = HashSet::new();
        for n in doc.descendants(doc.root()) {
            let Some(st) = styles.style(n) else { continue };
            if Rc::ptr_eq(&st.animation, &initial.animation) {
                continue;
            }
            let a = &st.animation;
            if a.transition_duration.iter().zip(0..).any(|(d, i)| d.0 + a.transition_delay.cycle(i).map_or(0.0, |t| t.0) > 0.0) {
                if let Some(old) = self.before.get(&n)
                    && !Rc::ptr_eq(old, &st)
                {
                    self.transition(n, old.clone(), &st, now);
                }
                before.insert(n, st.clone());
                animated.insert(n);
            }
            if a.animation_name.iter().any(|x| *x != AnimationName::None) {
                self.animate(doc, styles, state, n, &st, now);
                animated.insert(n);
            }
        }
        self.before = before;
        self.targets.retain(|n, t| {
            if !animated.contains(n) {
                return false;
            }
            !t.transitions.is_empty() || !t.animations.is_empty()
        });
    }

    fn total(&self) -> usize {
        self.targets.values().map(|t| t.transitions.len() + t.animations.len()).sum()
    }

    fn transition(&mut self, n: NodeId, old: Rc<ComputedStyle>, new: &Rc<ComputedStyle>, now: Instant) {
        let a = &new.animation;
        let room = MAX_ANIMATIONS.saturating_sub(self.total());
        let changed = old.diff(new);
        let t = self.targets.entry(n).or_default();
        // Lo que ya no cambia de destino sigue su curso.
        t.transitions.retain(|id, x| new.get(*id) == x.to);
        for id in changed.into_iter().take(room) {
            if (LonghandId::transition_property.index()..=LonghandId::animation_composition.index()).contains(&id.index()) {
                continue;
            }
            let found = a.transition_property.iter().enumerate().rev().find(|(_, p)| match p {
                TransitionProperty::All => true,
                TransitionProperty::None => false,
                TransitionProperty::Named(name) => PropertyId::parse(&name.0).is_some_and(|p| p.longhands().contains(&id)),
            });
            let Some((i, _)) = found else { continue };
            let duration = a.transition_duration.cycle(i).map_or(0.0, |d| d.0);
            let delay = a.transition_delay.cycle(i).map_or(0.0, |d| d.0);
            let to = new.get(id);
            if t.transitions.get(&id).is_some_and(|x| x.to == to) {
                continue;
            }
            let from = t.transitions.get(&id).map_or_else(|| old.get(id), |x| x.value(now));
            t.transitions.remove(&id);
            let discrete = from.lerp(&to, 0.5).is_none() && !matches!(from, PropertyValue::visibility(_));
            let allowed = a.transition_behavior.cycle(i) == Some(&TransitionBehavior::AllowDiscrete);
            if duration.max(0.0) + delay <= 0.0 || from == to || (discrete && !allowed) {
                continue;
            }
            let easing = a.transition_timing_function.cycle(i).cloned().unwrap_or(Easing::EASE);
            t.transitions.insert(id, Transition { from, to, start: now, delay, duration, easing });
        }
    }

    fn animate(&mut self, doc: &Document, styles: &mut StyleEngine, state: &dyn ElementState, n: NodeId, st: &Rc<ComputedStyle>, now: Instant) {
        let a = st.animation.clone();
        let room = MAX_ANIMATIONS.saturating_sub(self.total());
        let mut old = std::mem::take(&mut self.targets.entry(n).or_default().animations);
        let mut list = Vec::new();
        for (i, name) in a.animation_name.iter().enumerate().take(room.min(64)) {
            let AnimationName::Name(name) = name else { continue };
            let Some(rule) = styles.keyframes(&name.0) else { continue };
            let kept = old.iter().position(|o| o.name == name.0).map(|k| old.remove(k));
            let (start, mut paused, over) = kept.map_or((now, None, false), |o| (o.start, o.paused, o.over));
            let mut start = start;
            let stop = a.animation_play_state.cycle(i) == Some(&AnimationPlayState::Paused);
            match (stop, paused) {
                (true, None) => paused = Some(now),
                (false, Some(p)) => {
                    start += now.saturating_duration_since(p);
                    paused = None;
                }
                _ => {}
            }
            let frames = frames(doc, styles, state, n, st, &rule);
            list.push(Animation {
                name: name.0.clone(),
                start,
                paused,
                duration: a.animation_duration.cycle(i).map_or(0.0, |d| d.0).max(0.0),
                delay: a.animation_delay.cycle(i).map_or(0.0, |d| d.0),
                count: match a.animation_iteration_count.cycle(i) {
                    Some(IterationCount::Infinite) => f32::INFINITY,
                    Some(IterationCount::Number(v)) => v.max(0.0),
                    None => 1.0,
                },
                direction: a.animation_direction.cycle(i).copied().unwrap_or(AnimationDirection::Normal),
                fill: a.animation_fill_mode.cycle(i).copied().unwrap_or(AnimationFillMode::None),
                easing: a.animation_timing_function.cycle(i).cloned().unwrap_or(Easing::EASE),
                frames,
                over,
            });
        }
        if let Some(t) = self.targets.get_mut(&n) {
            t.animations = list;
        }
    }

    /// Impone los valores de este instante. Devuelve `true` si hay que recalcular estilos.
    pub fn apply(&mut self, styles: &mut StyleEngine, now: Instant) -> bool {
        let mut changed = false;
        for (n, t) in &mut self.targets {
            let mut values: HashMap<LonghandId, PropertyValue> = HashMap::new();
            for a in &mut t.animations {
                let was = a.over;
                a.sample(now, &mut values);
                if a.over && !was {
                    self.events.push(Event { node: *n, kind: "animationend" });
                }
            }
            // Una transicion en curso queda por encima de las animaciones.
            t.transitions.retain(|id, x| {
                let done = x.elapsed(now) >= x.delay + x.duration;
                if done {
                    self.events.push(Event { node: *n, kind: "transitionend" });
                } else {
                    values.insert(*id, x.value(now));
                }
                !done
            });
            if values.is_empty() {
                if self.applied.remove(n) {
                    styles.set_animated(*n, None);
                    changed = true;
                }
                continue;
            }
            let mut v: Vec<PropertyValue> = values.into_values().collect();
            v.sort_unstable_by_key(|p| p.id());
            styles.set_animated(*n, Some(v.into()));
            self.applied.insert(*n);
            changed = true;
        }
        let gone: Vec<NodeId> = self.applied.iter().copied().filter(|n| !self.targets.contains_key(n)).collect();
        for n in gone {
            self.applied.remove(&n);
            styles.set_animated(n, None);
            changed = true;
        }
        // Sin scripts nadie recoge los avisos.
        if self.events.len() > MAX_ANIMATIONS {
            self.events.clear();
        }
        changed
    }

    /// Tras estar oculta, la pagina retoma las animaciones donde estaban.
    pub fn shift(&mut self, by: Duration) {
        for t in self.targets.values_mut() {
            t.transitions.values_mut().for_each(|x| x.start += by);
            t.animations.iter_mut().filter(|a| a.paused.is_none()).for_each(|a| a.start += by);
        }
    }
}

impl Transition {
    fn elapsed(&self, now: Instant) -> f32 {
        now.saturating_duration_since(self.start).as_secs_f32()
    }
    fn value(&self, now: Instant) -> PropertyValue {
        let t = if self.duration > 0.0 { ((self.elapsed(now) - self.delay) / self.duration).clamp(0.0, 1.0) } else { 1.0 };
        if t == 0.0 {
            return self.from.clone();
        }
        interpolate(&self.from, &self.to, self.easing.eval(t))
    }
}

impl Animation {
    /// Anade a `out` los valores de este instante.
    fn sample(&mut self, now: Instant, out: &mut HashMap<LonghandId, PropertyValue>) {
        let now = self.paused.unwrap_or(now);
        let t = now.saturating_duration_since(self.start).as_secs_f32() - self.delay;
        let active = if self.duration > 0.0 { self.duration * self.count } else { 0.0 };
        let backwards = matches!(self.fill, AnimationFillMode::Backwards | AnimationFillMode::Both);
        let forwards = matches!(self.fill, AnimationFillMode::Forwards | AnimationFillMode::Both);
        let overall = if t < 0.0 {
            if !backwards {
                return;
            }
            0.0
        } else if t >= active {
            self.over = true;
            if !forwards {
                return;
            }
            if self.count.is_finite() { self.count } else { 0.0 }
        } else {
            t / self.duration
        };
        // Al acabar justo en el final de una vuelta, vale el final y no el principio de otra.
        let (mut turn, mut p) = (overall.floor(), overall.fract());
        if self.over && p == 0.0 && overall > 0.0 {
            (turn, p) = (turn - 1.0, 1.0);
        }
        let odd = turn as u64 % 2 == 1;
        let reverse = match self.direction {
            AnimationDirection::Normal => false,
            AnimationDirection::Reverse => true,
            AnimationDirection::Alternate => odd,
            AnimationDirection::AlternateReverse => !odd,
        };
        if reverse {
            p = 1.0 - p;
        }
        let mut ids: HashSet<LonghandId> = HashSet::new();
        for f in &self.frames {
            ids.extend(f.values.iter().map(PropertyValue::id));
        }
        for id in ids {
            let find = |f: &Frame| f.values.iter().find(|v| v.id() == id).cloned();
            let mut a: Option<(&Frame, PropertyValue)> = None;
            let mut b: Option<(&Frame, PropertyValue)> = None;
            for f in &self.frames {
                let Some(v) = find(f) else { continue };
                if f.at <= p || a.is_none() {
                    a = Some((f, v));
                } else {
                    b = Some((f, v));
                    break;
                }
            }
            let Some((fa, va)) = a else { continue };
            let v = match b {
                Some((fb, vb)) if fb.at > fa.at => {
                    let k = ((p - fa.at) / (fb.at - fa.at)).clamp(0.0, 1.0);
                    let e = fa.easing.as_ref().unwrap_or(&self.easing);
                    interpolate(&va, &vb, e.eval(k))
                }
                _ => va,
            };
            out.insert(id, v);
        }
    }
}

/// Valores de los fotogramas clave para un elemento. A los extremos que falten se les da el
/// valor propio del elemento.
fn frames(doc: &Document, styles: &mut StyleEngine, state: &dyn ElementState, n: NodeId, base: &ComputedStyle, rule: &KeyframesRule) -> Vec<Frame> {
    let mut out: Vec<Frame> = Vec::new();
    for k in rule.frames.iter().take(256) {
        let Some(st) = styles.computed_style(doc, state, n, Some(&k.block)) else { continue };
        let mut easing = None;
        let mut ids = Vec::new();
        for d in k.block.declarations() {
            if let DeclId::Longhand(id) = &d.id {
                if *id == LonghandId::animation_timing_function {
                    easing = st.animation.animation_timing_function.first().cloned();
                } else {
                    ids.push(id.physical(st.text.writing_mode, st.text.direction));
                }
            }
        }
        let values: Vec<PropertyValue> = ids.into_iter().map(|id| st.get(id)).collect();
        for at in &k.offsets {
            match out.iter_mut().find(|f| f.at == *at) {
                Some(f) => {
                    f.values.retain(|v| values.iter().all(|w| w.id() != v.id()));
                    f.values.extend(values.iter().cloned());
                    f.easing = easing.clone().or(f.easing.take());
                }
                None => out.push(Frame { at: *at, easing: easing.clone(), values: values.clone() }),
            }
        }
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    let ids: HashSet<LonghandId> = out.iter().flat_map(|f| f.values.iter().map(PropertyValue::id)).collect();
    for at in [0.0, 1.0] {
        if !out.iter().any(|f| f.at == at) {
            let i = if at == 0.0 { 0 } else { out.len() };
            out.insert(i, Frame { at, easing: None, values: Vec::new() });
        }
        if let Some(f) = out.iter_mut().find(|f| f.at == at) {
            for id in &ids {
                if f.values.iter().all(|v| v.id() != *id) {
                    f.values.push(base.get(*id));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_css::{Device, NoState, Origin, ParseOptions, StyleSheet};

    fn setup(css: &str) -> (Document, StyleEngine, NodeId, Animations) {
        let doc = rsm_html::parse_document("<div id=a>x</div>", rsm_html::ParserOptions::default());
        let mut s = StyleEngine::new(Device::default());
        s.add_sheet(Rc::new(StyleSheet::parse(css, ParseOptions::default())), Origin::Author);
        s.restyle(&doc, &NoState);
        let n = doc.element_by_id("a").unwrap();
        (doc, s, n, Animations::default())
    }

    fn opacity(doc: &Document, s: &mut StyleEngine, n: NodeId) -> f32 {
        s.restyle(doc, &NoState);
        s.style(n).unwrap().effects.opacity.0
    }

    #[test]
    fn transition_runs_and_ends() {
        let (mut doc, mut s, n, mut a) = setup("#a{opacity:1;transition:opacity 1s linear} #a.x{opacity:0}");
        let t0 = Instant::now();
        a.detect(&doc, &mut s, &NoState, t0);
        assert!(!a.running());
        doc.set_attr(n, "class", "x");
        s.attribute_changed(&doc, n, "class", None);
        s.restyle(&doc, &NoState);
        a.detect(&doc, &mut s, &NoState, t0);
        assert!(a.running());
        assert!(a.apply(&mut s, t0 + Duration::from_millis(250)));
        assert!((opacity(&doc, &mut s, n) - 0.75).abs() < 0.01);
        a.apply(&mut s, t0 + Duration::from_millis(1001));
        assert_eq!(opacity(&doc, &mut s, n), 0.0);
        assert!(!a.running());
        assert_eq!(a.events, vec![Event { node: n, kind: "transitionend" }]);
    }

    #[test]
    fn keyframes_alternate_and_fill() {
        let (doc, mut s, n, mut a) = setup("@keyframes k{50%{opacity:.5} to{opacity:0}} #a{animation:k 1s linear 2 alternate both}");
        let t0 = Instant::now();
        a.detect(&doc, &mut s, &NoState, t0);
        for (ms, v) in [(0, 1.0), (500, 0.5), (750, 0.25), (1250, 0.25), (5000, 1.0)] {
            a.apply(&mut s, t0 + Duration::from_millis(ms));
            let o = opacity(&doc, &mut s, n);
            assert!((o - v).abs() < 0.01, "{ms}: {o}");
        }
        assert!(!a.running());
    }

    #[test]
    fn removed_animation_restores_style() {
        let (mut doc, mut s, n, mut a) = setup("@keyframes k{from,to{opacity:.5}} #a{animation:k 1s infinite} #a.x{animation:none}");
        let t0 = Instant::now();
        a.detect(&doc, &mut s, &NoState, t0);
        a.apply(&mut s, t0);
        assert_eq!(opacity(&doc, &mut s, n), 0.5);
        doc.set_attr(n, "class", "x");
        s.attribute_changed(&doc, n, "class", None);
        a.release(&mut s);
        s.restyle(&doc, &NoState);
        a.detect(&doc, &mut s, &NoState, t0);
        a.apply(&mut s, t0);
        assert_eq!(opacity(&doc, &mut s, n), 1.0);
    }
}
