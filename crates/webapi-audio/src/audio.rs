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
/// Audio que calcula como mucho una tarea del reloj (segundos): un retraso se recupera en varias.
pub const MAX_PUMP: f64 = 2.0 * LEAD;
/// Retraso del calculo que se recupera (segundos). Si el grafo va mas lento que el tiempo real o
/// la pagina estuvo ocupada mas que esto, lo que falta no se calcula: queda un hueco y el grafo
/// sigue desde ahora, con el reloj en su sitio.
pub const MAX_CATCH_UP: f64 = 2.0;
/// Trabajo de una tarea de calculo (del reloj o sin conexion), en unidades de `Graph::work`: al
/// pasarlo, el resto queda para la tarea siguiente (siempre al menos un cuanto). Evita que un
/// grafo caro bloquee la pagina; se cuenta trabajo, no tiempo, asi que no depende de la maquina.
/// Unos 10 ms con un grafo corriente.
pub const RENDER_WORK: u64 = 1 << 22;
/// Tramas por llamada de `render` (contexto sin conexion): el resto, en otra tarea.
pub const MAX_RENDER_CHUNK: usize = 1 << 15;
/// Bytes que acepta `decodeAudioData`.
pub const MAX_DECODE_BYTES: usize = 256 << 20;
/// Muestras de una `AudioBuffer` que se copian al grafo de una vez.
pub const MAX_BUFFER_SAMPLES: usize = 1 << 28;
/// Lo que cuenta un DelayNode contra `MAX_NATIVE_BYTES`.
pub use rsm_webaudio::delay_bytes;

/// Memoria propia de Web Audio por pagina: nodos (buses, parametros y sus eventos, analizadores,
/// lineas de retardo con lo que crezcan, convolvers, curvas), muestras de los buffers que usan los
/// nodos y formas de onda (cada una una vez) y decodificaciones en curso. La de los `Float32Array` la
/// cuenta el tope del motor JS.
pub const MAX_NATIVE_BYTES: usize = 512 << 20;
/// Contextos sin conexion terminados que se conservan (los mas recientes).
pub const MAX_CLOSED: usize = 8;
/// Decodificaciones a la vez (las demas esperan su turno en `audio.js`).
pub const MAX_DECODE_JOBS: usize = 4;
/// Trabajo (muestras de entrada miradas) de un paso de remuestreo de `decodeAudioData`.
pub const DECODE_STEP_WORK: usize = 1 << 20;
/// Trabajo de un paso de decodificacion de audio comprimido: muestras decodificadas (de todos los
/// canales) mas bytes leidos del contenedor. Unos 10 ms con Opus estereo (1,4 s de audio).
pub const DECODE_PACKET_WORK: usize = 1 << 17;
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
    /// Reloj del dispositivo, si la salida lo tiene: trama del grafo de lo primero que acepto, y
    /// tramas que no cupieron (no suenan, pero el grafo ya las calculo).
    device_start: Option<u64>,
    dropped: u64,
    /// Tramas sonadas segun el dispositivo en la ultima consulta.
    device_played: Option<u64>,
}

impl Ctx {
    /// Pregunta al integrador cuanto ha sonado la salida: con dispositivo, ese es el reloj.
    fn sync_device(&mut self, cx: &Cx) {
        let (Some(o), true) = (self.out, self.running) else { return };
        // Antes de lo primero que acepte, no ha sonado nada del grafo.
        let start = self.device_start.unwrap_or(self.graph.current_frame());
        let rate = f64::from(self.graph.sample_rate());
        self.device_played = cx
            .with_host(|h, _| h.audio_position(o))
            .filter(|p| p.is_finite() && *p >= 0.0)
            .map(|p| start.saturating_add((p * rate) as u64).saturating_add(self.dropped));
    }

    /// Tramas que ya deberian haber sonado.
    fn played(&self, now_ms: f64) -> u64 {
        if !self.running {
            return self.base_frames;
        }
        if let Some(d) = self.device_played {
            return d;
        }
        let elapsed = ((now_ms - self.base_ms).max(0.0) / 1000.0 * f64::from(self.graph.sample_rate())) as u64;
        self.base_frames.saturating_add(elapsed)
    }
}

#[derive(Default)]
struct State {
    ctxs: HashMap<u32, Ctx>,
    next: u32,
    /// Muestras de cada `AudioBuffer` (numero de `audio.js`) tal como se dieron al grafo, con la
    /// huella de su contenido: asignar el mismo buffer a muchos nodos comparte una copia. Sin
    /// retenerla: la memoria la mantienen solo los nodos que la usan (y la cuentan sus grafos);
    /// una copia que ya nadie usa (un `ConvolverNode` solo la lee al asignarla) se suelta sola.
    bufs: HashMap<u32, (u64, std::sync::Weak<rsm_webaudio::AudioData>)>,
    next_buf: u32,
    /// Los ultimos contextos sin conexion que terminaron: como en Chrome, sus nodos conservan lo
    /// del final del calculo (`reduction`, analizadores). No cuentan en `MAX_CONTEXTS`.
    closed: std::collections::VecDeque<(u32, Ctx)>,
    /// Tamano de `bufs` a partir del cual se limpia.
    bufs_mark: usize,
    /// Decodificaciones en curso: remuestreo de lo ya decodificado.
    jobs: HashMap<u32, Job>,
    /// Y audio comprimido que se esta decodificando (despues pasa a `jobs`).
    decoding: HashMap<u32, crate::decode::Compressed>,
    /// Y audio comprimido ya decodificado, cuyos canales pasan uno a uno a JS (`decodetake`).
    ready: HashMap<u32, crate::decode::Decoded>,
    next_job: u32,
}

/// `decodeAudioData` a medias: lo decodificado y cuanto se ha remuestreado ya.
struct Job {
    data: rsm_webaudio::AudioData,
    resampler: Option<rsm_webaudio::Resampler>,
    frames: usize,
    pos: usize,
}

impl State {
    /// Memoria propia de la pagina (bytes): grafos, copias de buffers y decodificaciones.
    fn native(&mut self) -> usize {
        // Las entradas de copias ya sueltas se olvidan (cuando la tabla dobla: recorrerla cada vez
        // costaria `n^2`). Su memoria ya no esta: solo la entrada.
        if self.bufs.len() >= self.bufs_mark {
            self.bufs.retain(|_, (_, d)| d.strong_count() > 0);
            self.bufs_mark = (2 * self.bufs.len()).max(64);
        }
        // Cada grafo lleva su cuenta al dia: esto cuesta lo que hayan cambiado.
        let graphs: usize = self.ctxs.values_mut().chain(self.closed.iter_mut().map(|(_, c)| c)).map(|c| c.graph.native_bytes()).sum();
        graphs
            + self.jobs.values().map(|j| job_bytes(&j.data, j.resampler.as_ref())).sum::<usize>()
            + self.decoding.values().map(|d| d.bytes()).sum::<usize>()
            + self.ready.values().map(|d| d.bytes()).sum::<usize>()
    }

    /// Error si `more` bytes no caben en `MAX_NATIVE_BYTES`.
    fn reserve(&mut self, cx: &Cx, rt: &mut Runtime, more: usize) -> Res<()> {
        if self.native().saturating_add(more) > MAX_NATIVE_BYTES {
            return Err(no_memory(cx, rt));
        }
        Ok(())
    }
}

fn no_memory(cx: &Cx, rt: &mut Runtime) -> rsm_js::Value {
    dom_err(cx, rt, "NotSupportedError", "Not enough memory for the audio data.")
}

type Prim = Box<dyn Fn(&Rc<Cx>, &mut Runtime, &CallInfo, &RefCell<State>) -> Res<Value>>;

// ---- instalacion ----

/// Accesores perezosos de los nombres globales: `audio.js` se evalua al primer uso, con los
/// primordiales que `audio_boot.js` captura ahora (antes de cualquier script de la pagina).
#[doc(hidden)] // interno de rsm-webapi
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let c = cx.clone();
    let done = Rc::new(Cell::new(false));
    let inst = rt.new_function("", 1, move |rt, call| {
        if !done.replace(true) {
            ensure(&c, rt, call.arg(0))?;
        }
        Ok(Value::UNDEFINED)
    });
    let boot = rt.eval(include_str!("audio_boot.js"), "rsm:audio-boot").map_err(|e| cx.jerr(e))?;
    let names: Vec<Value> = NAMES.iter().map(|n| rt.string(n)).collect::<Result<_, _>>()?;
    let arr = rt.array(&names)?;
    call(cx, rt, boot, Value::UNDEFINED, &[inst, arr])?;
    Ok(())
}

/// Evalua `audio.js` y le da las primitivas y los primordiales.
fn ensure(cx: &Rc<Cx>, rt: &mut Runtime, primordials: Value) -> Res<()> {
    let keep_p = rt.root(primordials);
    let init = rt.eval(include_str!("audio.js"), "rsm:audio").map_err(|e| cx.jerr(e))?;
    let n = rt.object();
    let keep = rt.root(n);
    let st = Rc::new(RefCell::new(State::default()));
    for (name, arity, f) in prims() {
        let (c, s) = (cx.clone(), st.clone());
        let v = rt.new_function(name, arity, move |rt, call| f(&c, rt, call, &s));
        rt.set_property(n, name, v).map_err(|e| cx.jerr(e))?;
    }
    call(cx, rt, init, Value::UNDEFINED, &[n, primordials])?;
    drop((keep, keep_p));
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

/// Muestras (todos los canales) que admite una `AudioBuffer` que llega al lado nativo.
fn buffer_fits(samples: usize) -> bool {
    samples <= MAX_BUFFER_SAMPLES
}

/// Bytes que acepta `decodeAudioData`.
fn decodable(len: usize) -> bool {
    len <= MAX_DECODE_BYTES
}

/// Lo que decodifica `decodeAudioData` de una vez (WAV), si el archivo no pasa de
/// `MAX_DECODE_BYTES`.
fn decode_input(bytes: &[u8]) -> Option<rsm_webaudio::AudioData> {
    Some(bytes).filter(|b| decodable(b.len())).and_then(rsm_webaudio::wav::decode)
}

/// Prepara el remuestreo de lo decodificado como la decodificacion `id`: [numero, frecuencia,
/// tramas, canales], o None si el resultado no cabe.
fn prepare(st: &RefCell<State>, id: u32, d: rsm_webaudio::AudioData, rate: f32) -> Option<[f64; 4]> {
    let resampler = (rate.is_finite() && rate > 0.0 && rate != d.sample_rate).then(|| rsm_webaudio::Resampler::new(d.sample_rate, rate, d.frames())).flatten();
    let frames = resampler.as_ref().map_or(d.frames(), |r| r.out_len());
    let nch = d.channels.len();
    // La salida no pasa de lo que admite una `AudioBuffer`; la copia decodificada y los nucleos
    // del remuestreo cuentan.
    let native = st.borrow_mut().native();
    if !decode_fits(frames, nch, job_bytes(&d, resampler.as_ref()), native) {
        return None;
    }
    let out_rate = if resampler.is_some() { rate } else { d.sample_rate };
    st.borrow_mut().jobs.insert(id, Job { data: d, resampler, frames, pos: 0 });
    Some([f64::from(id), f64::from(out_rate), frames as f64, nch as f64])
}

/// ArrayBuffer con los bytes de `v`. Hasta que `rsm-js` de uno que se quede con el `Vec` sin
/// copiarlo, se copian (y `v` se suelta al volver: como mucho un canal de mas a la vez).
fn array_buffer_from_vec(rt: &mut Runtime, v: Vec<u8>) -> Result<Value, rsm_js::JsError> {
    rt.array_buffer(&v)
}

/// Lo que cuenta una decodificacion de WAV a medias: la copia decodificada y los nucleos del
/// remuestreo.
fn job_bytes(data: &rsm_webaudio::AudioData, resampler: Option<&rsm_webaudio::Resampler>) -> usize {
    data.bytes().saturating_add(resampler.map_or(0, rsm_webaudio::Resampler::bytes))
}

/// Si cabe una decodificacion de `frames` tramas y `nch` canales cuya copia decodificada ocupa
/// `bytes`, con `native` bytes ya usados: el resultado, en una `AudioBuffer`; la copia, en el tope.
fn decode_fits(frames: usize, nch: usize, bytes: usize, native: usize) -> bool {
    frames > 0 && buffer_fits(frames.saturating_mul(nch)) && native.saturating_add(bytes) <= MAX_NATIVE_BYTES
}

/// Huella del contenido de unos canales (FNV-1a de 64 bits sobre palabras de 8 bytes).
fn fingerprint(rate: f64, chans: &[&[u8]]) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    let mut mix = |w: u64| h = (h ^ w).wrapping_mul(0x0000_0100_0000_01B3);
    mix(rate.to_bits());
    for c in chans {
        mix(c.len() as u64);
        let (words, rest) = c.as_chunks::<8>();
        for w in words {
            mix(u64::from_le_bytes(*w));
        }
        for b in rest {
            mix(u64::from(*b));
        }
    }
    h
}

/// Muestras de la `AudioBuffer` `key` de `audio.js` (canales `Float32Array` de la misma longitud),
/// compartidas mientras su contenido no cambie. La copia nueva cuenta contra `MAX_NATIVE_BYTES`.
fn audio_data(cx: &Cx, rt: &mut Runtime, st: &RefCell<State>, key: Value, rate: Value, chans: Value) -> Res<Option<Arc<rsm_webaudio::AudioData>>> {
    if !chans.is_object() {
        return Ok(None);
    }
    let list = list_from(cx, rt, chans, rsm_webaudio::MAX_CHANNELS as usize)?;
    let sample_rate = num(rate) as f32;
    if list.is_empty() || !(sample_rate.is_finite() && sample_rate > 0.0) || list.iter().any(|c| rt.typed_array_type(*c) != Some("Float32Array")) {
        return Ok(None);
    }
    // Sin tope aparte: `reserve` ya rechaza lo que pase de `MAX_NATIVE_BYTES` (menos que
    // `MAX_BUFFER_SAMPLES` muestras).
    let total: usize = list.iter().map(|c| rt.buffer_bytes(*c).map_or(0, |b| b.len() / 4)).sum();
    let bytes: Vec<&[u8]> = list.iter().map(|c| rt.buffer_bytes(*c).unwrap_or(&[])).collect();
    let print = fingerprint(f64::from(sample_rate), &bytes);
    let key = u(key);
    if let Some((p, d)) = st.borrow().bufs.get(&key)
        && *p == print
        && let Some(d) = d.upgrade()
    {
        return Ok(Some(d));
    }
    st.borrow_mut().reserve(cx, rt, total * 4)?;
    let channels = list.iter().map(|c| f32s(rt, *c).unwrap_or_default()).collect();
    let d = Arc::new(rsm_webaudio::AudioData { sample_rate, channels });
    if key != 0 {
        st.borrow_mut().bufs.insert(key, (print, Arc::downgrade(&d)));
    }
    Ok(Some(d))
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

/// Como `with`, para lo que puede reservar memoria (crear nodos, tablas, eventos, calcular): el
/// grafo puede crecer lo que quede hasta `MAX_NATIVE_BYTES`, y nada fuera de aqui.
impl Ctx {
    fn new(rate: f32, channels: u32, live: bool) -> Ctx {
        let mut graph = Graph::new(rate, channels);
        // Solo crece dentro de `with_room`.
        graph.set_headroom(0);
        Ctx {
            graph,
            channels,
            live,
            out: None,
            running: false,
            base_ms: 0.0,
            base_frames: 0,
            scratch: Vec::new(),
            ended: Vec::new(),
            device_start: None,
            dropped: 0,
            device_played: None,
        }
    }
}

/// `f` con el contexto `id` y, solo mientras dura, margen para crecer hasta `MAX_NATIVE_BYTES`.
fn with_room<R>(st: &RefCell<State>, id: Value, f: impl FnOnce(&mut Ctx) -> R) -> Option<R> {
    let id = u(id);
    let mut s = st.borrow_mut();
    let room = MAX_NATIVE_BYTES.saturating_sub(s.native());
    let s = &mut *s;
    let c = s.ctxs.get_mut(&id).or_else(|| s.closed.iter_mut().find(|(k, _)| *k == id).map(|(_, c)| c))?;
    c.graph.set_headroom(room);
    let r = f(c);
    c.graph.set_headroom(0);
    Some(r)
}

fn with<R>(st: &RefCell<State>, id: Value, f: impl FnOnce(&mut Ctx) -> R) -> Option<R> {
    let id = u(id);
    let mut s = st.borrow_mut();
    let s = &mut *s;
    // Un contexto sin conexion ya terminado sigue respondiendo (`reduction`, analizadores).
    s.ctxs.get_mut(&id).or_else(|| s.closed.iter_mut().find(|(k, _)| *k == id).map(|(_, c)| c)).map(f)
}

fn ended_list(rt: &mut Runtime, ids: Vec<NodeId>) -> Res<Value> {
    let v: Vec<Value> = ids.into_iter().map(|i| Value::number(f64::from(i))).collect();
    Ok(rt.array(&v)?)
}

/// Calcula hasta `LEAD` por delante del reloj, lo entrega a la salida y devuelve las fuentes cuyo
/// final ya alcanzo el reloj.
fn pump(cx: &Cx, c: &mut Ctx) -> Vec<NodeId> {
    let now = cx.now();
    c.sync_device(cx);
    if c.running {
        let rate = f64::from(c.graph.sample_rate());
        if c.device_played.is_none() && c.played(now) > c.graph.current_frame() + (MAX_CATCH_UP * rate) as u64 {
            (c.base_ms, c.base_frames) = (now, c.graph.current_frame());
        }
        let first = c.graph.current_frame();
        let target = (c.played(now) + (LEAD * rate) as u64).min(first + (MAX_PUMP * rate) as u64);
        let ch = c.channels as usize;
        let w0 = c.graph.work();
        c.scratch.clear();
        while c.graph.current_frame() < target && c.graph.work() - w0 < RENDER_WORK {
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
            let frames = c.scratch.len() / ch.max(1);
            let taken = cx.with_host(|h, _| h.audio_write(o, &c.scratch)).min(frames);
            c.device_start.get_or_insert(first);
            c.dropped += (frames - taken) as u64;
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
                s.ctxs.insert(id, Ctx::new(rate, channels, live));
                Ok(Value::number(f64::from(id)))
            }),
        ),
        (
            "node",
            5,
            Box::new(|cx, rt, c, st| {
                let Some(k) = kind_of(cx, rt, c)? else { return Ok(Value::number(-1.0)) };
                // -1: demasiados nodos; sin memoria, NotSupportedError aqui.
                match with_room(st, c.arg(0), |x| (x.graph.create(k), x.graph.is_full())) {
                    Some((Some(id), _)) => Ok(Value::number(f64::from(id))),
                    Some((None, false)) => Err(no_memory(cx, rt)),
                    _ => Ok(Value::number(-1.0)),
                }
            }),
        ),
        ("ins", 2, Box::new(|_, _, c, st| Ok(Value::number(f64::from(with(st, c.arg(0), |x| x.graph.number_of_inputs(u(c.arg(1)))).unwrap_or(0)))))),
        ("outs", 2, Box::new(|_, _, c, st| Ok(Value::number(f64::from(with(st, c.arg(0), |x| x.graph.number_of_outputs(u(c.arg(1)))).unwrap_or(0)))))),
        (
            "connect",
            5,
            Box::new(|_, _, c, st| {
                Ok(Value::boolean(with_room(st, c.arg(0), |x| x.graph.connect(u(c.arg(1)), u(c.arg(2)), u(c.arg(3)), u(c.arg(4)))).unwrap_or(false)))
            }),
        ),
        (
            "connectParam",
            5,
            Box::new(|_, _, c, st| {
                Ok(Value::boolean(with_room(st, c.arg(0), |x| x.graph.connect_param(u(c.arg(1)), u(c.arg(2)), u(c.arg(3)), u(c.arg(4)))).unwrap_or(false)))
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
                Ok(Value::boolean(with_room(st, c.arg(0), |x| x.graph.schedule(u(c.arg(1)), u(c.arg(2)), ev).is_ok()).unwrap_or(true)))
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
            Box::new(|cx, rt, c, st| {
                let t = match u(c.arg(2)) {
                    1 => OscType::Square,
                    2 => OscType::Sawtooth,
                    3 => OscType::Triangle,
                    4 => OscType::Custom,
                    _ => OscType::Sine,
                };
                if with_room(st, c.arg(0), |x| x.graph.set_oscillator_type(u(c.arg(1)), t)) == Some(false) {
                    return Err(no_memory(cx, rt));
                }
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "wave",
            6,
            Box::new(|cx, rt, c, st| {
                // `key`: la del PeriodicWave; sus osciladores comparten tabla.
                let (re, im) = (f32s(rt, c.arg(2)).unwrap_or_default(), f32s(rt, c.arg(3)).unwrap_or_default());
                let norm = rt.to_boolean(c.arg(4));
                if with_room(st, c.arg(0), |x| x.graph.set_periodic_wave(u(c.arg(1)), u(c.arg(5)), &re, &im, norm)) == Some(false) {
                    return Err(no_memory(cx, rt));
                }
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "buffer",
            5,
            Box::new(|cx, rt, c, st| {
                let d = audio_data(cx, rt, st, c.arg(4), c.arg(2), c.arg(3))?;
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
            Box::new(|cx, rt, c, st| {
                let curve = f32s(rt, c.arg(2));
                if with_room(st, c.arg(0), |x| x.graph.set_curve(u(c.arg(1)), curve)) == Some(false) {
                    return Err(no_memory(cx, rt));
                }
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
            Box::new(|cx, rt, c, st| {
                if with_room(st, c.arg(0), |x| x.graph.set_analyser(u(c.arg(1)), u(c.arg(2)), num(c.arg(3)), num(c.arg(4)), num(c.arg(5)))) == Some(false) {
                    return Err(no_memory(cx, rt));
                }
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
                        // Un contexto ya soltado (mas antiguo que los `MAX_CLOSED` guardados) no toca el array.
                        if with(st, c.arg(0), |x| {
                            if what == 0 { x.graph.analyser_float_frequency(node, &mut v) } else { x.graph.analyser_float_time(node, &mut v) }
                        })
                        .is_some()
                        {
                            write_f32s(rt, arr, &v);
                        }
                    }
                    _ => {
                        let mut v = vec![0u8; len];
                        let alive = with(st, c.arg(0), |x| {
                            if what == 1 { x.graph.analyser_byte_frequency(node, &mut v) } else { x.graph.analyser_byte_time(node, &mut v) }
                        });
                        if alive.is_some()
                            && let Some(b) = rt.buffer_bytes_mut(arr)
                        {
                            b.copy_from_slice(&v);
                        }
                    }
                }
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "convolver",
            6,
            Box::new(|cx, rt, c, st| {
                let d = audio_data(cx, rt, st, c.arg(5), c.arg(2), c.arg(3))?;
                if let Some(d) = &d {
                    // Lo que ocupara la respuesta, a la frecuencia del contexto.
                    let rate = with(st, c.arg(0), |x| x.graph.sample_rate()).unwrap_or(d.sample_rate);
                    let frames = (d.frames() as f64 * f64::from(rate) / f64::from(d.sample_rate)).ceil() as usize;
                    st.borrow_mut().reserve(cx, rt, rsm_webaudio::convolver_bytes(frames, d.channels.len()))?;
                }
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
                    x.sync_device(cx);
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
                x.device_played = None;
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
                        x.sync_device(cx);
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
                let id = u(c.arg(0));
                let mut s = st.borrow_mut();
                let Some(x) = s.ctxs.remove(&id) else { return Ok(Value::UNDEFINED) };
                if let Some(o) = x.out {
                    cx.with_host(|h, _| h.audio_close(o));
                }
                if !x.live {
                    if s.closed.len() >= MAX_CLOSED {
                        s.closed.pop_front();
                    }
                    s.closed.push_back((id, x));
                }
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "pump",
            1,
            Box::new(|cx, rt, c, st| {
                let ended = with_room(st, c.arg(0), |x| pump(cx, x)).unwrap_or_default();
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
                let (done, ended) = with_room(st, c.arg(0), |x| {
                    let mut done = 0;
                    // Al pasar el presupuesto, el resto en otra tarea (siempre al menos un cuanto).
                    let w0 = x.graph.work();
                    while done < frames && (done == 0 || x.graph.work() - w0 < RENDER_WORK) {
                        let q = x.graph.render_quantum();
                        let n = (frames - done).min(QUANTUM);
                        for (k, d) in data.iter_mut().enumerate() {
                            d.extend_from_slice(q.get(k).map_or(&[][..], |c| &c[..n.min(c.len())]));
                        }
                        done += n;
                    }
                    (done, x.graph.take_ended())
                })
                .unwrap_or((frames, Vec::new()));
                // Primero las tramas calculadas; detras, las fuentes que acabaron.
                let mut list = vec![Value::number(done as f64)];
                list.extend(ended.into_iter().map(|i| Value::number(f64::from(i))));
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
                Ok(rt.array(&list)?)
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
            Box::new(|_, rt, c, st| {
                // Decodifica (WAV) y prepara el remuestreo, que se hace por pasos con `decodestep`.
                // Devuelve [numero, frecuencia, tramas, canales], [numero] si es audio comprimido
                // (se decodifica por pasos con `decodemore`), -1 si hay que esperar turno o null si
                // no se puede decodificar.
                {
                    let s = st.borrow();
                    if s.jobs.len() + s.decoding.len() + s.ready.len() >= MAX_DECODE_JOBS {
                        return Ok(Value::number(-1.0));
                    }
                }
                let Some(bytes) = rt.buffer_bytes(c.arg(0)).filter(|b| decodable(b.len())) else {
                    return Ok(Value::NULL);
                };
                let wav = decode_input(bytes);
                let rate = num(c.arg(1)) as f32;
                let compressed = if wav.is_none() { crate::decode::Compressed::open(bytes).map(|d| d.resample_to(rate)) } else { None };
                let id = {
                    let mut s = st.borrow_mut();
                    // Un numero que no use otra decodificacion (el contador da la vuelta).
                    loop {
                        s.next_job = s.next_job.wrapping_add(1).max(1);
                        let n = s.next_job;
                        if !s.jobs.contains_key(&n) && !s.decoding.contains_key(&n) && !s.ready.contains_key(&n) {
                            break s.next_job;
                        }
                    }
                };
                let v: Vec<Value> = match (wav, compressed) {
                    (Some(d), _) => match prepare(st, id, d, rate) {
                        Some(v) => v.map(Value::number).to_vec(),
                        None => return Ok(Value::NULL),
                    },
                    (None, Some(cmp)) => {
                        // Aun no ocupa nada: la memoria se cuenta en cada paso.
                        st.borrow_mut().decoding.insert(id, cmp);
                        vec![Value::number(f64::from(id))]
                    }
                    (None, None) => return Ok(Value::NULL),
                };
                Ok(rt.array(&v)?)
            }),
        ),
        (
            "decodemore",
            3,
            Box::new(|_, rt, c, st| {
                // Un paso de la decodificacion de audio comprimido `id` (con sus mismos bytes):
                // false si queda, null si no se puede, o al acabar [numero, frecuencia, tramas,
                // canales], ya remuestreado: los canales se piden con `decodetake`.
                let id = u(c.arg(0));
                let room = MAX_NATIVE_BYTES.saturating_sub(st.borrow_mut().native());
                let step = {
                    let mut s = st.borrow_mut();
                    let Some(job) = s.decoding.get_mut(&id) else { return Ok(Value::NULL) };
                    match rt.buffer_bytes(c.arg(1)) {
                        Some(bytes) => job.step(bytes, DECODE_PACKET_WORK, room),
                        None => crate::decode::Step::Failed,
                    }
                };
                match step {
                    crate::decode::Step::More => Ok(Value::boolean(false)),
                    crate::decode::Step::Failed => {
                        st.borrow_mut().decoding.remove(&id);
                        Ok(Value::NULL)
                    }
                    crate::decode::Step::Done => {
                        let mut s = st.borrow_mut();
                        let Some(job) = s.decoding.remove(&id) else { return Ok(Value::NULL) };
                        let d = job.into_decoded();
                        let nch = d.channels.len();
                        // La salida no pasa de lo que admite una `AudioBuffer`.
                        if d.frames == 0 || !buffer_fits(d.frames.saturating_mul(nch)) {
                            return Ok(Value::NULL);
                        }
                        let v = [f64::from(id), f64::from(d.rate), d.frames as f64, nch as f64];
                        s.ready.insert(id, d);
                        drop(s);
                        Ok(rt.array(&v.map(Value::number))?)
                    }
                }
            }),
        ),
        (
            "decodestep",
            2,
            Box::new(|cx, rt, c, st| {
                // Un paso de la decodificacion `id` en los canales (`Float32Array` de `tramas`):
                // true al acabar, false si queda, null si no existe o los canales no valen.
                let id = u(c.arg(0));
                let outs = list_from(cx, rt, c.arg(1), rsm_webaudio::MAX_CHANNELS as usize)?;
                let mut s = st.borrow_mut();
                let Some(job) = s.jobs.get_mut(&id) else { return Ok(Value::NULL) };
                if outs.len() != job.data.channels.len()
                    || outs.iter().any(|o| rt.typed_array_type(*o) != Some("Float32Array") || rt.buffer_bytes(*o).map_or(0, |b| b.len() / 4) != job.frames)
                {
                    s.jobs.remove(&id);
                    return Ok(Value::NULL);
                }
                // Tramas de este paso: acotadas por el trabajo (muestras de entrada que mira cada una).
                let taps = job.resampler.as_ref().map_or(1, |r| r.taps());
                let n = (DECODE_STEP_WORK / (taps * outs.len()).max(1)).max(1).min(job.frames - job.pos);
                let mut tmp = vec![0.0f32; n];
                for (o, ch) in outs.iter().zip(&job.data.channels) {
                    match &job.resampler {
                        Some(r) => r.fill(ch, job.pos, &mut tmp),
                        None => tmp.copy_from_slice(&ch[job.pos..job.pos + n]),
                    }
                    if let Some(b) = rt.buffer_bytes_mut(*o) {
                        for (d, v) in b.as_chunks_mut::<4>().0[job.pos..job.pos + n].iter_mut().zip(&tmp) {
                            *d = v.to_le_bytes();
                        }
                    }
                }
                job.pos += n;
                let done = job.pos >= job.frames;
                if done {
                    s.jobs.remove(&id);
                }
                Ok(Value::boolean(done))
            }),
        ),
        (
            "decodetake",
            1,
            Box::new(|_, rt, c, st| {
                // El siguiente canal de la decodificacion `id` ya acabada, como ArrayBuffer (su
                // memoria pasa a JS), o null si no hay.
                let id = u(c.arg(0));
                let ch = {
                    let mut s = st.borrow_mut();
                    let Some(d) = s.ready.get_mut(&id) else { return Ok(Value::NULL) };
                    let ch = (!d.channels.is_empty()).then(|| d.channels.remove(0));
                    if d.channels.is_empty() {
                        s.ready.remove(&id);
                    }
                    ch
                };
                match ch {
                    Some(v) => Ok(array_buffer_from_vec(rt, v)?),
                    None => Ok(Value::NULL),
                }
            }),
        ),
        (
            "decodedrop",
            1,
            Box::new(|_, _, c, st| {
                let mut s = st.borrow_mut();
                s.jobs.remove(&u(c.arg(0)));
                s.decoding.remove(&u(c.arg(0)));
                s.ready.remove(&u(c.arg(0)));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "trusted",
            1,
            Box::new(|cx, rt, c, _| {
                // Evento de confianza creado aqui (`audio.js` le pone su prototipo y sus datos).
                let ty = to_str(cx, rt, c.arg(0))?;
                let (ev, d) = crate::events::new_event(cx, rt, "Event", &ty, false, false)?;
                crate::events::with_event(cx, d, |e| e.trusted = true);
                Ok(ev)
            }),
        ),
        (
            "dispatch",
            2,
            Box::new(|cx, rt, c, _| {
                // Solo los de `trusted`: nunca marca de confianza un evento que no lo sea.
                let (target, ev) = (c.arg(0), c.arg(1));
                let Some(d) = cx.obj_data(rt, ev) else { return Ok(Value::UNDEFINED) };
                if crate::events::with_event(cx, d, |e| e.trusted) != Some(true) {
                    return Ok(Value::UNDEFINED);
                }
                let keep = rt.root(ev);
                crate::events::dispatch_along(cx, rt, &[target], ev, d)?;
                drop(keep);
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "event",
            2,
            Box::new(|cx, rt, c, _| {
                // Evento simple de confianza, creado aqui: nada de la pagina interviene.
                let ty = to_str(cx, rt, c.arg(1))?;
                crate::events::fire_at(cx, rt, c.arg(0), &ty, false, false)?;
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
            "bufkey",
            0,
            Box::new(|_, _, _, st| {
                let mut s = st.borrow_mut();
                s.next_buf = s.next_buf.wrapping_add(1).max(1);
                Ok(Value::number(f64::from(s.next_buf)))
            }),
        ),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Un contexto solo tiene margen para crecer dentro de `with_room`: nuevo, no; dentro, lo que
    /// queda hasta `MAX_NATIVE_BYTES`; al salir, otra vez nada.
    #[test]
    fn graphs_have_headroom_only_inside_with_room() {
        let st = RefCell::new(State::default());
        let c = Ctx::new(48_000.0, 2, false);
        assert_eq!(c.graph.headroom(), 0);
        st.borrow_mut().ctxs.insert(1, c);
        let used = st.borrow_mut().native();
        let inside = with_room(&st, Value::number(1.0), |c| c.graph.headroom());
        assert_eq!(inside, Some(MAX_NATIVE_BYTES - used));
        assert_eq!(st.borrow().ctxs[&1].graph.headroom(), 0);
    }

    /// La tabla de copias olvida las entradas de copias ya sueltas cuando dobla, y conserva las
    /// que aun usa algun nodo.
    #[test]
    fn released_buffer_entries_are_forgotten() {
        let mut s = State::default();
        let live = Arc::new(rsm_webaudio::AudioData { sample_rate: 48_000.0, channels: vec![vec![0.0; 4]] });
        s.bufs.insert(0, (1, Arc::downgrade(&live)));
        for k in 1..1000 {
            s.bufs.insert(k, (1, std::sync::Weak::new()));
        }
        s.native();
        assert_eq!(s.bufs.len(), 1);
        for k in 1..1000 {
            s.bufs.insert(k, (1, std::sync::Weak::new()));
            s.native();
        }
        assert!(s.bufs.len() <= 64, "{}", s.bufs.len());
    }

    /// Los topes que las pruebas de la ventana no alcanzan (piden mas memoria de la que tiene su
    /// motor JS): en el borde.
    #[test]
    fn limits_at_the_edge() {
        assert!(buffer_fits(MAX_BUFFER_SAMPLES) && !buffer_fits(MAX_BUFFER_SAMPLES + 1));
        assert!(decodable(MAX_DECODE_BYTES) && !decodable(MAX_DECODE_BYTES + 1));
        const _: () = assert!(MAX_NATIVE_BYTES / 4 < MAX_BUFFER_SAMPLES);
    }

    /// Un WAV de mas de `MAX_DECODE_BYTES` no se decodifica, aunque sea valido (en coma flotante
    /// ocuparia lo mismo decodificado y cabria en la memoria).
    #[test]
    fn large_files_are_not_decoded() {
        let wav = |data: usize| {
            // Sin tocar las paginas de las muestras: ceros de `vec!`.
            let mut b = vec![0u8; 44 + data];
            let h = |b: &mut [u8], at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
            h(&mut b, 0, b"RIFF");
            h(&mut b, 4, &(36 + data as u32).to_le_bytes());
            h(&mut b, 8, b"WAVEfmt ");
            h(&mut b, 16, &16u32.to_le_bytes());
            h(&mut b, 20, &3u16.to_le_bytes());
            h(&mut b, 22, &1u16.to_le_bytes());
            h(&mut b, 24, &8000u32.to_le_bytes());
            h(&mut b, 28, &32000u32.to_le_bytes());
            h(&mut b, 32, &4u16.to_le_bytes());
            h(&mut b, 34, &32u16.to_le_bytes());
            h(&mut b, 36, b"data");
            h(&mut b, 40, &(data as u32).to_le_bytes());
            b
        };
        assert_eq!(decode_input(&wav(400)).map(|d| d.frames()), Some(100));
        assert!(decode_input(&wav(MAX_DECODE_BYTES - 44 + 4)).is_none());
    }

    /// El resultado no pasa de una `AudioBuffer` y la copia decodificada cuenta en el tope.
    #[test]
    fn decodes_fit_in_buffers_and_memory() {
        let n = MAX_BUFFER_SAMPLES / 2;
        assert!(decode_fits(n, 2, 0, 0) && !decode_fits(n + 1, 2, 0, 0));
        assert!(!decode_fits(0, 1, 0, 0));
        assert!(decode_fits(1, 1, 100, MAX_NATIVE_BYTES - 100) && !decode_fits(1, 1, 101, MAX_NATIVE_BYTES - 100));
    }

    /// Un WAV que se remuestrea cuenta tambien sus nucleos: al prepararlo (con lo que quede hasta
    /// el tope) y despues, en `native`, lo mismo.
    #[test]
    fn wav_jobs_count_their_resampler() {
        let d = rsm_webaudio::AudioData { sample_rate: 44_100.0, channels: vec![vec![0.25; 1000]; 2] };
        let st = RefCell::new(State::default());
        let [_, rate, frames, nch] = prepare(&st, 7, d.clone(), 48_000.0).unwrap();
        assert_eq!((rate, frames, nch), (48_000.0, 1088.0, 2.0));
        let kernels = {
            let s = st.borrow();
            let r = s.jobs[&7].resampler.as_ref();
            assert_eq!(job_bytes(&d, r), d.bytes() + r.unwrap().bytes());
            r.unwrap().bytes()
        };
        assert!(kernels > 0);
        assert_eq!(st.borrow_mut().native(), d.bytes() + kernels);
        // Justo hasta el tope cabe; un byte menos de margen, no.
        let r = rsm_webaudio::Resampler::new(44_100.0, 48_000.0, 1000);
        let used = job_bytes(&d, r.as_ref());
        assert!(decode_fits(1088, 2, used, MAX_NATIVE_BYTES - used) && !decode_fits(1088, 2, used, MAX_NATIVE_BYTES - used + 1));
    }

    #[test]
    fn fingerprint_sees_every_sample_and_the_rate() {
        let a = [0u8; 17];
        let mut b = a;
        b[16] = 1;
        let c = [0u8; 16];
        assert_ne!(fingerprint(48000.0, &[&a]), fingerprint(48000.0, &[&b]));
        assert_ne!(fingerprint(48000.0, &[&a]), fingerprint(44100.0, &[&a]));
        assert_ne!(fingerprint(48000.0, &[&c, &c]), fingerprint(48000.0, &[&a[..15], &a]));
        assert_eq!(fingerprint(48000.0, &[&a]), fingerprint(48000.0, &[&a]));
    }
}
