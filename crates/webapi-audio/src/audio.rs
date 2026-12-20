//! Primitivas de Web Audio para `audio.js`: un grafo de `rsm-webaudio` por contexto, su reloj y su
//! salida por el integrador (`Host::audio_*`), la decodificacion de `decodeAudioData` y los
//! eventos de confianza.
//!
//! Reloj de un `AudioContext`: en marcha avanza con el reloj del `Host` desde la ultima
//! reanudacion; el grafo se calcula por delante (`LEAD`) a golpe de temporizador interno, y lo
//! calculado va a la salida del integrador. Sin salida (sin dispositivo, o en pruebas) se calcula
//! igual y se descarta. Un `OfflineAudioContext` no tiene reloj: `audio.js` le pide trozos.

use crate::bind::{call, get, list_from, to_num, to_str};
use crate::cx::{Cx, Res};
use crate::exc::dom_err;
use rsm_js::{CallInfo, Runtime, Value};
use rsm_webaudio::{
    Automation, ChannelConfig, CountMode, DistanceModel, FilterType, Graph, Interpretation, NodeId, NodeKind, OscType, Oversample, PannerSettings,
    PanningModel, QUANTUM,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Nombres globales de Web Audio (forma de Chrome; ver `docs/estado/webaudio.md`).
pub const NAMES: &[&str] = &[
    "AnalyserNode",
    "AudioBuffer",
    "AudioBufferSourceNode",
    "AudioContext",
    "AudioDestinationNode",
    "AudioListener",
    "AudioNode",
    "AudioParam",
    "AudioParamMap",
    "AudioProcessingEvent",
    "AudioScheduledSourceNode",
    "AudioWorklet",
    "AudioWorkletNode",
    "BaseAudioContext",
    "BiquadFilterNode",
    "ChannelMergerNode",
    "ChannelSplitterNode",
    "ConstantSourceNode",
    "ConvolverNode",
    "DelayNode",
    "DynamicsCompressorNode",
    "GainNode",
    "IIRFilterNode",
    "MediaElementAudioSourceNode",
    "OfflineAudioCompletionEvent",
    "OfflineAudioContext",
    "OscillatorNode",
    "PannerNode",
    "PeriodicWave",
    "ScriptProcessorNode",
    "StereoPannerNode",
    "WaveShaperNode",
];

/// Contextos vivos (sin cerrar) por ventana.
pub const MAX_CONTEXTS: usize = 64;
/// Lo que se calcula por delante del reloj en un contexto en marcha (segundos).
pub const LEAD: f64 = 0.05;
/// Lo que se recupera de una vez si el calculo se quedo atras (una pagina ocupada o dormida); mas
/// alla, lo perdido no se calcula y el grafo sigue desde ahora.
pub const MAX_CATCH_UP: f64 = 2.0;
/// Tramas por llamada de `render` (contexto sin conexion): el resto, en otra tarea.
pub const MAX_RENDER_CHUNK: usize = 1 << 15;
/// Bytes que acepta `decodeAudioData`.
pub const MAX_DECODE_BYTES: usize = 256 << 20;
/// Muestras de una `AudioBuffer` que se copian al grafo de una vez.
pub const MAX_BUFFER_SAMPLES: usize = 1 << 28;
/// Elementos de las listas que llegan de `audio.js` (canales, coeficientes, frecuencias).
const MAX_LIST: usize = 1 << 16;

struct Ctx {
    graph: Graph,
    channels: u32,
    /// En tiempo real (`AudioContext`); si no, sin conexion.
    live: bool,
    /// Salida del integrador (contexto en tiempo real, tras la primera reanudacion).
    out: Option<u32>,
    running: bool,
    /// Reloj del `Host` (ms) y tramas reproducidas en la ultima reanudacion.
    base_ms: f64,
    base_frames: u64,
    scratch: Vec<f32>,
    /// Fuentes que acabaron, con la trama del calculo en que acabaron: `ended` sale cuando el reloj
    /// llega alli (lo calculado por delante aun no ha sonado).
    ended: Vec<(u64, NodeId)>,
}

impl Ctx {
    /// Tramas que ya deberian haber sonado.
    fn played(&self, now_ms: f64) -> u64 {
        if !self.running {
            return self.base_frames;
        }
        let elapsed = ((now_ms - self.base_ms).max(0.0) / 1000.0 * f64::from(self.graph.sample_rate())) as u64;
        self.base_frames.saturating_add(elapsed)
    }
}

#[derive(Default)]
struct State {
    ctxs: HashMap<u32, Ctx>,
    next: u32,
}

type Prim = Box<dyn Fn(&Rc<Cx>, &mut Runtime, &CallInfo, &RefCell<State>) -> Res<Value>>;

// ---- instalacion ----

/// Accesores perezosos de los nombres globales: `audio.js` se evalua al primer uso.
#[doc(hidden)] // interno de rsm-webapi
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let c = cx.clone();
    let done = Rc::new(Cell::new(false));
    let inst = rt.new_function("", 0, move |rt, _| {
        if !done.replace(true) {
            ensure(&c, rt)?;
        }
        Ok(Value::UNDEFINED)
    });
    let boot = rt
        .eval(
            "(function (install, names) { 'use strict'; const g = globalThis, dp = Object.defineProperty, p = Object.getPrototypeOf(g); if (p === null || p === Object.prototype) return;\
             for (let i = 0; i < names.length; i++) { const n = names[i];\
               dp(p, n, { get() { install(); return g[n]; }, set(v) { dp(g, n, { value: v, writable: true, configurable: true, enumerable: false }); },\
                 enumerable: false, configurable: true }); } })",
            "rsm:audio-boot",
        )
        .map_err(|e| cx.jerr(e))?;
    let names: Vec<Value> = NAMES.iter().map(|n| rt.string(n)).collect::<Result<_, _>>()?;
    let arr = rt.array(&names)?;
    call(cx, rt, boot, Value::UNDEFINED, &[inst, arr])?;
    Ok(())
}

/// Evalua `audio.js` y le da las primitivas.
fn ensure(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let init = rt.eval(include_str!("audio.js"), "rsm:audio").map_err(|e| cx.jerr(e))?;
    let n = rt.object();
    let keep = rt.root(n);
    let st = Rc::new(RefCell::new(State::default()));
    for (name, arity, f) in prims() {
        let (c, s) = (cx.clone(), st.clone());
        let v = rt.new_function(name, arity, move |rt, call| f(&c, rt, call, &s));
        rt.set_property(n, name, v).map_err(|e| cx.jerr(e))?;
    }
    call(cx, rt, init, Value::UNDEFINED, &[n])?;
    drop(keep);
    Ok(())
}

// ---- conversiones ----

fn num(v: Value) -> f64 {
    v.as_number().unwrap_or(f64::NAN)
}
fn u(v: Value) -> u32 {
    let n = num(v);
    if n.is_finite() && n >= 0.0 { n.min(f64::from(u32::MAX)) as u32 } else { 0 }
}
/// `-1` (o lo que no sea un numero valido) es "ninguno".
fn opt(v: Value) -> Option<u32> {
    let n = num(v);
    (n.is_finite() && n >= 0.0).then(|| n.min(f64::from(u32::MAX)) as u32)
}
fn n32(v: Value) -> Value {
    Value::number(f64::from(v.as_number().map_or(0, |n| n as i32)))
}

/// Copia de un `Float32Array` (o `None` si no lo es).
fn f32s(rt: &Runtime, v: Value) -> Option<Vec<f32>> {
    if rt.typed_array_type(v) != Some("Float32Array") {
        return None;
    }
    let b = rt.buffer_bytes(v)?;
    Some(b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect())
}
fn write_f32s(rt: &mut Runtime, v: Value, data: &[f32]) {
    if rt.typed_array_type(v) != Some("Float32Array") {
        return;
    }
    if let Some(b) = rt.buffer_bytes_mut(v) {
        for (c, x) in b.as_chunks_mut::<4>().0.iter_mut().zip(data) {
            *c = x.to_le_bytes();
        }
    }
}
fn nums(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Vec<f64>> {
    let list = list_from(cx, rt, v, MAX_LIST)?;
    list.into_iter().map(|x| to_num(cx, rt, x)).collect()
}

/// Canales (`Float32Array` de la misma longitud) de una `AudioBuffer` de `audio.js`.
fn audio_data(cx: &Cx, rt: &mut Runtime, rate: Value, chans: Value) -> Res<Option<Arc<rsm_webaudio::AudioData>>> {
    if !chans.is_object() {
        return Ok(None);
    }
    let list = list_from(cx, rt, chans, rsm_webaudio::MAX_CHANNELS as usize)?;
    let mut channels = Vec::with_capacity(list.len());
    let mut total = 0usize;
    for c in list {
        let Some(d) = f32s(rt, c) else { return Ok(None) };
        total = total.saturating_add(d.len());
        if total > MAX_BUFFER_SAMPLES {
            return Err(dom_err(cx, rt, "NotSupportedError", "The buffer is too large."));
        }
        channels.push(d);
    }
    let sample_rate = num(rate) as f32;
    if channels.is_empty() || !(sample_rate.is_finite() && sample_rate > 0.0) {
        return Ok(None);
    }
    Ok(Some(Arc::new(rsm_webaudio::AudioData { sample_rate, channels })))
}

fn kind_of(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> Res<Option<NodeKind>> {
    let (a, b, cc) = (c.arg(2), c.arg(3), c.arg(4));
    Ok(Some(match u(c.arg(1)) {
        0 => NodeKind::Gain,
        1 => NodeKind::ConstantSource,
        2 => NodeKind::Oscillator,
        3 => NodeKind::BufferSource,
        4 => NodeKind::Analyser,
        5 => NodeKind::Delay { max_time: num(a) },
        6 => NodeKind::StereoPanner,
        7 => NodeKind::Biquad,
        8 => NodeKind::IirFilter { feedforward: nums(cx, rt, a)?, feedback: nums(cx, rt, b)? },
        9 => NodeKind::WaveShaper,
        10 => NodeKind::ChannelSplitter { outputs: u(a) },
        11 => NodeKind::ChannelMerger { inputs: u(a) },
        12 => NodeKind::DynamicsCompressor,
        13 => NodeKind::Panner,
        14 => NodeKind::Convolver,
        15 => NodeKind::Silent { inputs: u(a), outputs: u(b), output_channels: u(cc) },
        _ => return Ok(None),
    }))
}

// ---- primitivas ----

fn with<R>(st: &RefCell<State>, id: Value, f: impl FnOnce(&mut Ctx) -> R) -> Option<R> {
    st.borrow_mut().ctxs.get_mut(&u(id)).map(f)
}

fn ended_list(rt: &mut Runtime, ids: Vec<NodeId>) -> Res<Value> {
    let v: Vec<Value> = ids.into_iter().map(|i| Value::number(f64::from(i))).collect();
    Ok(rt.array(&v)?)
}

/// Calcula hasta `LEAD` por delante del reloj, lo entrega a la salida y devuelve las fuentes cuyo
/// final ya alcanzo el reloj.
fn pump(cx: &Cx, c: &mut Ctx) -> Vec<NodeId> {
    let now = cx.now();
    if c.running {
        let rate = f64::from(c.graph.sample_rate());
        let played = c.played(now);
        if played > c.graph.current_frame() + (MAX_CATCH_UP * rate) as u64 {
            // Lo perdido no se calcula: el grafo sigue desde aqui, con el reloj en su sitio.
            let skip = played - c.graph.current_frame();
            c.base_frames = c.base_frames.saturating_sub(skip);
        }
        let target = c.played(now) + (LEAD * rate) as u64;
        let ch = c.channels as usize;
        c.scratch.clear();
        while c.graph.current_frame() < target {
            let q = c.graph.render_quantum();
            if c.out.is_some() {
                for i in 0..QUANTUM {
                    for k in 0..ch {
                        c.scratch.push(q.get(k).and_then(|x| x.get(i)).copied().unwrap_or(0.0));
                    }
                }
            }
            let at = c.graph.current_frame();
            c.ended.extend(c.graph.take_ended().into_iter().map(|id| (at, id)));
        }
        if let Some(o) = c.out
            && !c.scratch.is_empty()
        {
            cx.with_host(|h, _| h.audio_write(o, &c.scratch));
        }
    }
    let played = c.played(now);
    let mut due = Vec::new();
    c.ended.retain(|&(at, id)| {
        let ready = at <= played;
        if ready {
            due.push(id);
        }
        !ready
    });
    due
}

fn prims() -> Vec<(&'static str, u32, Prim)> {
    vec![
        (
            "ctx",
            3,
            Box::new(|_, rt, c, st| {
                let mut s = st.borrow_mut();
                if s.ctxs.len() >= MAX_CONTEXTS {
                    return Ok(Value::number(-1.0));
                }
                let rate = num(c.arg(0)) as f32;
                let channels = u(c.arg(1)).clamp(1, rsm_webaudio::MAX_CHANNELS);
                let live = rt.to_boolean(c.arg(2));
                s.next = s.next.wrapping_add(1).max(1);
                let id = s.next;
                let graph = Graph::new(rate, channels);
                s.ctxs
                    .insert(id, Ctx { graph, channels, live, out: None, running: false, base_ms: 0.0, base_frames: 0, scratch: Vec::new(), ended: Vec::new() });
                Ok(Value::number(f64::from(id)))
            }),
        ),
        (
            "node",
            5,
            Box::new(|cx, rt, c, st| {
                let Some(k) = kind_of(cx, rt, c)? else { return Ok(Value::number(-1.0)) };
                Ok(Value::number(with(st, c.arg(0), |x| x.graph.create(k)).flatten().map_or(-1.0, f64::from)))
            }),
        ),
        ("ins", 2, Box::new(|_, _, c, st| Ok(Value::number(f64::from(with(st, c.arg(0), |x| x.graph.number_of_inputs(u(c.arg(1)))).unwrap_or(0)))))),
        ("outs", 2, Box::new(|_, _, c, st| Ok(Value::number(f64::from(with(st, c.arg(0), |x| x.graph.number_of_outputs(u(c.arg(1)))).unwrap_or(0)))))),
        (
            "connect",
            5,
            Box::new(|_, _, c, st| {
                Ok(Value::boolean(with(st, c.arg(0), |x| x.graph.connect(u(c.arg(1)), u(c.arg(2)), u(c.arg(3)), u(c.arg(4)))).unwrap_or(false)))
            }),
        ),
        (
            "connectParam",
            5,
            Box::new(|_, _, c, st| {
                Ok(Value::boolean(with(st, c.arg(0), |x| x.graph.connect_param(u(c.arg(1)), u(c.arg(2)), u(c.arg(3)), u(c.arg(4)))).unwrap_or(false)))
            }),
        ),
        (
            "disconnect",
            5,
            Box::new(|_, _, c, st| {
                Ok(Value::boolean(with(st, c.arg(0), |x| x.graph.disconnect(u(c.arg(1)), opt(c.arg(2)), opt(c.arg(3)), opt(c.arg(4)))).unwrap_or(false)))
            }),
        ),
        (
            "disconnectParam",
            5,
            Box::new(|_, _, c, st| {
                Ok(Value::boolean(with(st, c.arg(0), |x| x.graph.disconnect_param(u(c.arg(1)), opt(c.arg(2)), u(c.arg(3)), u(c.arg(4)))).unwrap_or(false)))
            }),
        ),
        (
            "channels",
            5,
            Box::new(|_, _, c, st| {
                let mode = match u(c.arg(3)) {
                    1 => CountMode::ClampedMax,
                    2 => CountMode::Explicit,
                    _ => CountMode::Max,
                };
                let interpretation = if u(c.arg(4)) == 1 { Interpretation::Discrete } else { Interpretation::Speakers };
                with(st, c.arg(0), |x| x.graph.set_channel_config(u(c.arg(1)), ChannelConfig { count: u(c.arg(2)), mode, interpretation }));
                Ok(Value::UNDEFINED)
            }),
        ),
        ("pget", 3, Box::new(|_, _, c, st| Ok(Value::number(f64::from(with(st, c.arg(0), |x| x.graph.param_value(u(c.arg(1)), u(c.arg(2)))).unwrap_or(0.0)))))),
        (
            "pset",
            4,
            Box::new(|_, _, c, st| {
                with(st, c.arg(0), |x| x.graph.set_param_value(u(c.arg(1)), u(c.arg(2)), num(c.arg(3)) as f32));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "sched",
            8,
            Box::new(|_, rt, c, st| {
                let (a, b, d) = (num(c.arg(4)), num(c.arg(5)), num(c.arg(6)));
                let ev = match u(c.arg(3)) {
                    0 => Automation::SetValue { value: a as f32, time: b },
                    1 => Automation::LinearRamp { value: a as f32, end_time: b },
                    2 => Automation::ExponentialRamp { value: a as f32, end_time: b },
                    3 => Automation::SetTarget { target: a as f32, start: b, time_constant: d },
                    _ => Automation::SetCurve { values: f32s(rt, c.arg(7)).unwrap_or_default(), start: a, duration: b },
                };
                Ok(Value::boolean(with(st, c.arg(0), |x| x.graph.schedule(u(c.arg(1)), u(c.arg(2)), ev).is_ok()).unwrap_or(true)))
            }),
        ),
        (
            "cancel",
            5,
            Box::new(|_, rt, c, st| {
                let hold = rt.to_boolean(c.arg(4));
                with(st, c.arg(0), |x| {
                    if hold {
                        x.graph.cancel_and_hold(u(c.arg(1)), u(c.arg(2)), num(c.arg(3)));
                    } else {
                        x.graph.cancel(u(c.arg(1)), u(c.arg(2)), num(c.arg(3)));
                    }
                });
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "prate",
            4,
            Box::new(|_, rt, c, st| {
                let a = rt.to_boolean(c.arg(3));
                with(st, c.arg(0), |x| x.graph.set_automation_rate(u(c.arg(1)), u(c.arg(2)), a));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "start",
            5,
            Box::new(|_, _, c, st| {
                let d = num(c.arg(4));
                with(st, c.arg(0), |x| x.graph.start(u(c.arg(1)), num(c.arg(2)), num(c.arg(3)), d.is_finite().then_some(d)));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "stop",
            3,
            Box::new(|_, _, c, st| {
                with(st, c.arg(0), |x| x.graph.stop(u(c.arg(1)), num(c.arg(2))));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "osc",
            3,
            Box::new(|_, _, c, st| {
                let t = match u(c.arg(2)) {
                    1 => OscType::Square,
                    2 => OscType::Sawtooth,
                    3 => OscType::Triangle,
                    4 => OscType::Custom,
                    _ => OscType::Sine,
                };
                with(st, c.arg(0), |x| x.graph.set_oscillator_type(u(c.arg(1)), t));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "wave",
            5,
            Box::new(|_, rt, c, st| {
                let (re, im) = (f32s(rt, c.arg(2)).unwrap_or_default(), f32s(rt, c.arg(3)).unwrap_or_default());
                let norm = rt.to_boolean(c.arg(4));
                with(st, c.arg(0), |x| x.graph.set_periodic_wave(u(c.arg(1)), &re, &im, norm));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "buffer",
            4,
            Box::new(|cx, rt, c, st| {
                let d = audio_data(cx, rt, c.arg(2), c.arg(3))?;
                with(st, c.arg(0), |x| x.graph.set_buffer(u(c.arg(1)), d));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "loop",
            5,
            Box::new(|_, rt, c, st| {
                let l = rt.to_boolean(c.arg(2));
                with(st, c.arg(0), |x| x.graph.set_loop(u(c.arg(1)), l, num(c.arg(3)), num(c.arg(4))));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "filter",
            3,
            Box::new(|_, _, c, st| {
                let t = match u(c.arg(2)) {
                    1 => FilterType::Highpass,
                    2 => FilterType::Bandpass,
                    3 => FilterType::Lowshelf,
                    4 => FilterType::Highshelf,
                    5 => FilterType::Peaking,
                    6 => FilterType::Notch,
                    7 => FilterType::Allpass,
                    _ => FilterType::Lowpass,
                };
                with(st, c.arg(0), |x| x.graph.set_filter_type(u(c.arg(1)), t));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "response",
            5,
            Box::new(|_, rt, c, st| {
                let freqs = f32s(rt, c.arg(2)).unwrap_or_default();
                let (mut mag, mut phase) = (vec![0.0f32; freqs.len()], vec![0.0f32; freqs.len()]);
                with(st, c.arg(0), |x| x.graph.frequency_response(u(c.arg(1)), &freqs, &mut mag, &mut phase));
                write_f32s(rt, c.arg(3), &mag);
                write_f32s(rt, c.arg(4), &phase);
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "curve",
            3,
            Box::new(|_, rt, c, st| {
                let curve = f32s(rt, c.arg(2));
                with(st, c.arg(0), |x| x.graph.set_curve(u(c.arg(1)), curve));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "oversample",
            3,
            Box::new(|_, _, c, st| {
                let o = match u(c.arg(2)) {
                    1 => Oversample::X2,
                    2 => Oversample::X4,
                    _ => Oversample::None,
                };
                with(st, c.arg(0), |x| x.graph.set_oversample(u(c.arg(1)), o));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "analyser",
            6,
            Box::new(|_, _, c, st| {
                with(st, c.arg(0), |x| x.graph.set_analyser(u(c.arg(1)), u(c.arg(2)), num(c.arg(3)), num(c.arg(4)), num(c.arg(5))));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "aread",
            4,
            Box::new(|_, rt, c, st| {
                // 0: frecuencia en float, 1: en bytes, 2: tiempo en float, 3: en bytes.
                let (node, arr, what) = (u(c.arg(1)), c.arg(2), u(c.arg(3)));
                let len = match what {
                    0 | 2 => rt.buffer_bytes(arr).map_or(0, |b| b.len() / 4),
                    _ => rt.buffer_bytes(arr).map_or(0, <[u8]>::len),
                };
                match what {
                    0 | 2 => {
                        let mut v = vec![0.0f32; len];
                        with(
                            st,
                            c.arg(0),
                            |x| if what == 0 { x.graph.analyser_float_frequency(node, &mut v) } else { x.graph.analyser_float_time(node, &mut v) },
                        );
                        write_f32s(rt, arr, &v);
                    }
                    _ => {
                        let mut v = vec![0u8; len];
                        with(
                            st,
                            c.arg(0),
                            |x| if what == 1 { x.graph.analyser_byte_frequency(node, &mut v) } else { x.graph.analyser_byte_time(node, &mut v) },
                        );
                        if let Some(b) = rt.buffer_bytes_mut(arr) {
                            b.copy_from_slice(&v);
                        }
                    }
                }
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "convolver",
            5,
            Box::new(|cx, rt, c, st| {
                let d = audio_data(cx, rt, c.arg(2), c.arg(3))?;
                let norm = rt.to_boolean(c.arg(4));
                with(st, c.arg(0), |x| x.graph.set_convolver(u(c.arg(1)), d, norm));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "panner",
            10,
            Box::new(|_, _, c, st| {
                let s = PannerSettings {
                    model: if u(c.arg(2)) == 1 { PanningModel::Hrtf } else { PanningModel::EqualPower },
                    distance_model: match u(c.arg(3)) {
                        0 => DistanceModel::Linear,
                        2 => DistanceModel::Exponential,
                        _ => DistanceModel::Inverse,
                    },
                    ref_distance: num(c.arg(4)),
                    max_distance: num(c.arg(5)),
                    rolloff: num(c.arg(6)),
                    cone_inner: num(c.arg(7)),
                    cone_outer: num(c.arg(8)),
                    cone_outer_gain: num(c.arg(9)),
                };
                with(st, c.arg(0), |x| x.graph.set_panner(u(c.arg(1)), s));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "reduction",
            2,
            Box::new(|_, _, c, st| Ok(Value::number(f64::from(with(st, c.arg(0), |x| x.graph.compressor_reduction(u(c.arg(1)))).unwrap_or(0.0))))),
        ),
        (
            "time",
            1,
            Box::new(|cx, _, c, st| {
                let now = cx.now();
                let t = with(st, c.arg(0), |x| {
                    if !x.live {
                        // Sin conexion: lo calculado.
                        return x.graph.current_time();
                    }
                    // En tiempo real, el reloj (en cuantos), se haya calculado o no.
                    let f = x.played(now);
                    (f - f % QUANTUM as u64) as f64 / f64::from(x.graph.sample_rate())
                });
                Ok(Value::number(t.unwrap_or(0.0)))
            }),
        ),
        (
            "activated",
            0,
            Box::new(|cx, _, _, _| {
                let p = cx.page.borrow();
                Ok(Value::boolean(p.user_activation || p.has_been_active))
            }),
        ),
        (
            "resume",
            1,
            Box::new(|cx, _, c, st| {
                let now = cx.now();
                let mut s = st.borrow_mut();
                let Some(x) = s.ctxs.get_mut(&u(c.arg(0))) else { return Ok(Value::FALSE) };
                if x.running {
                    return Ok(Value::TRUE);
                }
                if x.out.is_none() {
                    x.out = cx.with_host(|h, _| h.audio_open(x.graph.sample_rate(), x.channels));
                } else if let Some(o) = x.out {
                    cx.with_host(|h, _| h.audio_pause(o, false));
                }
                (x.running, x.base_ms, x.base_frames) = (true, now, x.graph.current_frame());
                Ok(Value::TRUE)
            }),
        ),
        (
            "suspend",
            1,
            Box::new(|cx, _, c, st| {
                let now = cx.now();
                with(st, c.arg(0), |x| {
                    if x.running {
                        x.base_frames = x.played(now).min(x.graph.current_frame());
                        x.running = false;
                        if let Some(o) = x.out {
                            cx.with_host(|h, _| h.audio_pause(o, true));
                        }
                    }
                });
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "close",
            1,
            Box::new(|cx, _, c, st| {
                if let Some(x) = st.borrow_mut().ctxs.remove(&u(c.arg(0)))
                    && let Some(o) = x.out
                {
                    cx.with_host(|h, _| h.audio_close(o));
                }
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "pump",
            1,
            Box::new(|cx, rt, c, st| {
                let ended = with(st, c.arg(0), |x| pump(cx, x)).unwrap_or_default();
                ended_list(rt, ended)
            }),
        ),
        (
            "render",
            4,
            Box::new(|cx, rt, c, st| {
                // Contexto sin conexion: `frames` tramas en los canales (`Float32Array`) desde `at`.
                let frames = (u(c.arg(1)) as usize).min(MAX_RENDER_CHUNK);
                let at = u(c.arg(3)) as usize;
                let outs = list_from(cx, rt, c.arg(2), rsm_webaudio::MAX_CHANNELS as usize)?;
                let mut data: Vec<Vec<f32>> = vec![Vec::with_capacity(frames); outs.len()];
                let ended = with(st, c.arg(0), |x| {
                    let mut done = 0;
                    while done < frames {
                        let q = x.graph.render_quantum();
                        let n = (frames - done).min(QUANTUM);
                        for (k, d) in data.iter_mut().enumerate() {
                            d.extend_from_slice(q.get(k).map_or(&[][..], |c| &c[..n.min(c.len())]));
                        }
                        done += n;
                    }
                    x.graph.take_ended()
                })
                .unwrap_or_default();
                for (o, d) in outs.into_iter().zip(&data) {
                    if rt.typed_array_type(o) != Some("Float32Array") {
                        continue;
                    }
                    if let Some(b) = rt.buffer_bytes_mut(o) {
                        for (c, v) in b.as_chunks_mut::<4>().0.iter_mut().skip(at).zip(d) {
                            *c = v.to_le_bytes();
                        }
                    }
                }
                ended_list(rt, ended)
            }),
        ),
        (
            "later",
            2,
            Box::new(|cx, rt, c, _| {
                // Temporizador interno (no es de la pagina): sin anidamiento ni limites de los suyos.
                let cb = rt.root(c.arg(0));
                let args = rt.array(&[])?;
                let args = rt.root(args);
                let ms = num(c.arg(1)).clamp(0.0, 60_000.0);
                let due = cx.now() + if ms.is_finite() { ms } else { 0.0 };
                let mut p = cx.page.borrow_mut();
                p.ev.next_timer = p.ev.next_timer.wrapping_add(1).max(1);
                let id = p.ev.next_timer;
                p.ev.timers.insert(id, crate::eventloop::Timer { due, interval: None, nesting: 0, cb, args });
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "decode",
            2,
            Box::new(|cx, rt, c, _| {
                let Some(bytes) = rt.buffer_bytes(c.arg(0)).filter(|b| b.len() <= MAX_DECODE_BYTES).map(<[u8]>::to_vec) else { return Ok(Value::NULL) };
                let Some(d) = rsm_webaudio::wav::decode(&bytes) else { return Ok(Value::NULL) };
                let rate = num(c.arg(1)) as f32;
                let d = if rate.is_finite() && rate > 0.0 && rate != d.sample_rate { rsm_webaudio::resample(&d, rate) } else { d };
                let mut out = vec![Value::number(f64::from(d.sample_rate))];
                for ch in &d.channels {
                    let bytes: Vec<u8> = ch.iter().flat_map(|v| v.to_le_bytes()).collect();
                    let ab = rt.array_buffer(&bytes).map_err(|e| cx.jerr(e))?;
                    out.push(ab);
                }
                Ok(rt.array(&out)?)
            }),
        ),
        (
            "fire",
            2,
            Box::new(|cx, rt, c, _| {
                // Evento de confianza: `ev` es un evento ya creado (de una clase de `audio.js` o no).
                let (target, ev) = (c.arg(0), c.arg(1));
                let Some(d) = cx.obj_data(rt, ev) else { return Ok(Value::UNDEFINED) };
                crate::events::with_event(cx, d, |e| e.trusted = true);
                let keep = rt.root(ev);
                crate::events::dispatch_along(cx, rt, &[target], ev, d)?;
                drop(keep);
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "warn",
            1,
            Box::new(|cx, rt, c, _| {
                let m = to_str(cx, rt, c.arg(0))?;
                cx.console(crate::host::ConsoleLevel::Warn, &m);
                Ok(Value::UNDEFINED)
            }),
        ),
        ("int", 1, Box::new(|_, _, c, _| Ok(n32(c.arg(0))))),
        (
            "get",
            2,
            Box::new(|cx, rt, c, _| {
                let k = to_str(cx, rt, c.arg(1))?;
                get(cx, rt, c.arg(0), &k)
            }),
        ),
    ]
}
