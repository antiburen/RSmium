//! Primitivas de Web Audio para `audio.js`: un grafo de `rsm-webaudio` por contexto, su reloj y su
//! salida por el integrador (`Host::audio_*`), la decodificacion de `decodeAudioData` y los
//! eventos de confianza.
//!
//! Un `AudioContext` se calcula en el hilo de audio (ver [`crate::live`]): las llamadas van a un
//! grafo que responde al momento y, al acabar la tarea, juntas, al que suena. Su reloj avanza con
//! el de la salida (o, sin dispositivo, con el del hilo) desde la ultima reanudacion, calculado
//! por delante (`LEAD`); dentro de una tarea no cambia. Sin hilo (`Host::audio_thread` da `None`) el
//! que suena se calcula a golpe de temporizador interno. Un `OfflineAudioContext` no tiene reloj:
//! `audio.js` le pide trozos, que se calculan en el hilo de los scripts.

use crate::bind::{call, get, list_from, to_num, to_str};
use crate::cx::{Cx, Res};
use crate::exc::dom_err;
use crate::live::{self, Device, Live, Op, Sound};
use rsm_js::{CallInfo, Runtime, Value};
use rsm_webaudio::{
    Automation, ChannelConfig, CountMode, DistanceModel, FilterType, Graph, Interpretation, NodeId, NodeKind, OscType, Oversample, PannerSettings,
    PanningModel, QUANTUM,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, MutexGuard};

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
    "MediaStreamAudioDestinationNode",
    "MediaStreamAudioSourceNode",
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
/// Llamadas entregadas que un contexto junta como mucho sin aplicar en el grafo que suena, y bytes
/// que retienen (curvas, muestras, respuestas preparadas): al pasarlos las aplica el hilo de los
/// scripts.
pub const MAX_BATCH_CALLS: usize = 1 << 16;
pub const MAX_BATCH_BYTES: usize = 32 << 20;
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

pub(crate) struct Ctx {
    /// Sin conexion, el grafo que se calcula; en tiempo real, el que responde a los scripts, que
    /// no se calcula (el que suena esta en `live`).
    pub(crate) graph: Graph,
    channels: u32,
    /// En tiempo real (`AudioContext`).
    pub(crate) live: Option<Realtime>,
    /// Sin conexion, la trama que ven los eventos `audioprocess` (`currentTime`).
    shown: Option<u64>,
}

/// Lo que el hilo de los scripts guarda de un contexto en tiempo real.
pub(crate) struct Realtime {
    pub(crate) sound: Arc<Live>,
    /// Lo calcula el hilo de audio.
    threaded: bool,
    /// Llamadas de la primitiva en curso, aun sin entregar; lo que retienen que el grafo de los
    /// scripts ya no (o nunca) tiene, y las tablas de oscilador ya contadas en ello.
    ops: Vec<Op>,
    held: usize,
    waves: HashSet<usize>,
    /// Salida del integrador (tras la primera reanudacion).
    out: Option<u32>,
    running: bool,
}

impl Drop for Realtime {
    fn drop(&mut self) {
        self.sound.kill();
    }
}

impl Realtime {
    /// Una llamada mas para el grafo que suena (solo para el).
    pub(crate) fn push(&mut self, f: impl FnOnce(&mut Sound) + Send + 'static) {
        self.ops.push(Box::new(move |s: &mut Sound, _| f(s)));
    }

    pub(crate) fn now(&self, cx: &Cx) -> f64 {
        if self.threaded { live::clock_ms() } else { cx.now() }
    }
}

/// La salida de un contexto sin hilo de audio, por las llamadas del `Host`.
struct HostDevice<'a> {
    cx: &'a Cx,
    id: u32,
}

impl Device for HostDevice<'_> {
    fn write(&mut self, samples: &[f32]) -> usize {
        self.cx.with_host(|h, _| h.audio_write(self.id, samples))
    }
    fn position(&mut self) -> Option<f64> {
        self.cx.with_host(|h, _| h.audio_position(self.id))
    }
}

/// El grafo que suena; sin hilo, con el reloj de su salida al dia.
fn sounding<'a>(cx: &Cx, r: &'a Realtime) -> MutexGuard<'a, Sound> {
    let mut s = r.sound.sound(r.now(cx));
    if !r.threaded {
        let mut dev = r.out.map(|id| HostDevice { cx, id });
        s.sync(r.now(cx), dev.as_mut().map(|d| d as &mut dyn Device));
    }
    s
}

impl Ctx {
    fn new(rate: f32, channels: u32, live: Option<Realtime>) -> Ctx {
        let mut graph = Graph::new(rate, channels);
        // Solo crece dentro de `with_room`.
        graph.set_headroom(0);
        Ctx { graph, channels, live, shown: None }
    }

    /// Una llamada al grafo y, en tiempo real, despues la misma al que suena.
    fn call(&mut self, f: impl Fn(&mut Graph) + Send + 'static) {
        self.call_if(move |g| {
            f(g);
            true
        });
    }

    /// Como `call`, para lo que puede no admitirse: solo llega al que suena si aqui se admitio.
    fn call_if(&mut self, f: impl Fn(&mut Graph) -> bool + Send + 'static) -> bool {
        let done = f(&mut self.graph);
        if done && let Some(r) = &mut self.live {
            r.ops.push(Box::new(move |s: &mut Sound, _| {
                f(&mut s.graph);
            }));
        }
        done
    }

    /// La llamada siguiente al que suena retiene `bytes`.
    pub(crate) fn holds(&mut self, bytes: usize) {
        if let Some(r) = &mut self.live {
            r.held = r.held.saturating_add(bytes);
        }
    }

    /// Pone al oscilador que suena la tabla que ya se calculo para el de los scripts.
    fn follow_wave(&mut self, node: NodeId) {
        if let Some(r) = &mut self.live
            && let Some(w) = self.graph.oscillator_wave(node)
        {
            if r.waves.insert(w.id()) {
                r.held = r.held.saturating_add(w.bytes());
            }
            r.ops.push(Box::new(move |s: &mut Sound, _| s.graph.set_oscillator_wave(node, w)));
        }
    }

    /// Lee del grafo que suena (en tiempo real) o del de los scripts.
    fn read<R>(&mut self, cx: &Cx, f: impl FnOnce(&mut Graph) -> R) -> R {
        match &self.live {
            Some(r) => f(&mut sounding(cx, r).graph),
            None => f(&mut self.graph),
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) ctxs: HashMap<u32, Ctx>,
    /// Con `ScriptProcessor` en tiempo real: la funcion de `audio.js` que entrega sus bloques, y
    /// los contextos que ya la tienen en marcha.
    pub(crate) hooks: HashMap<u32, rsm_js::Rooted>,
    pub(crate) queued: HashSet<u32>,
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
    /// Carga `audio.js` si aun no lo esta.
    load: Option<rsm_js::Rooted>,
    /// La funcion de `audio.js` que hace sonar un `MediaStream` (ver `stream::play`).
    play: Option<rsm_js::Rooted>,
}

/// La funcion que hace sonar un flujo, cargando antes `audio.js`; `None` fuera de una ventana.
pub(crate) fn player(cx: &Cx, rt: &mut Runtime) -> Res<Option<Value>> {
    let Some(st) = state_of(cx).cloned() else { return Ok(None) };
    if st.borrow().play.is_none() {
        let load = st.borrow().load.as_ref().map(|r| r.get(rt));
        let Some(load) = load else { return Ok(None) };
        crate::bind::call(cx, rt, load, Value::UNDEFINED, &[])?;
    }
    let play = st.borrow().play.as_ref().map(|r| r.get(rt));
    Ok(play)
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
        let graphs: usize = self
            .ctxs
            .values_mut()
            .chain(self.closed.iter_mut().map(|(_, c)| c))
            .map(|c| c.graph.native_bytes() + c.live.as_ref().map_or(0, |r| r.sound.bytes()))
            .sum();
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

pub(crate) fn no_memory(cx: &Cx, rt: &mut Runtime) -> rsm_js::Value {
    dom_err(cx, rt, "NotSupportedError", "Not enough memory for the audio data.")
}

pub(crate) type Prim = Box<dyn Fn(&Rc<Cx>, &mut Runtime, &CallInfo, &RefCell<State>) -> Res<Value>>;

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
    let boot = rt.eval_internal(include_str!("audio_boot.js"), "rsm:audio-boot").map_err(|e| cx.jerr(e))?;
    let names: Vec<Value> = NAMES.iter().map(|n| rt.string(n)).collect::<Result<_, _>>()?;
    let arr = rt.array(&names)?;
    let load = call(cx, rt, boot, Value::UNDEFINED, &[inst, arr])?;
    let st = State { load: Some(rt.root(load)), ..State::default() };
    let _ = cx.audio.set(Box::new(Rc::new(RefCell::new(st))));
    Ok(())
}

/// Evalua `audio.js` y le da las primitivas y los primordiales.
fn ensure(cx: &Rc<Cx>, rt: &mut Runtime, primordials: Value) -> Res<()> {
    let keep_p = rt.root(primordials);
    let init = rt.eval_internal(include_str!("audio.js"), "rsm:audio").map_err(|e| cx.jerr(e))?;
    let n = rt.object();
    let keep = rt.root(n);
    let Some(st) = state_of(cx).cloned() else { return Ok(()) };
    for (name, arity, f) in prims() {
        let (c, s) = (cx.clone(), st.clone());
        let v = rt.new_function(name, arity, move |rt, call| {
            let r = f(&c, rt, call, &s);
            deliver(&c, &s);
            r
        });
        rsm_webapi_core::bind::define_native(cx, rt, n, name, v, false)?;
    }
    let streams = rt.eval_internal(include_str!("stream.js"), "rsm:audio-stream").map_err(|e| cx.jerr(e))?;
    let play = call(cx, rt, init, Value::UNDEFINED, &[n, primordials, streams])?;
    st.borrow_mut().play = Some(rt.root(play));
    drop((keep, keep_p));
    Ok(())
}

// ---- conversiones ----

fn num(v: Value) -> f64 {
    v.as_number().unwrap_or(f64::NAN)
}
pub(crate) fn u(v: Value) -> u32 {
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
        16 => NodeKind::ScriptProcessor { size: u(a), inputs: u(b), outputs: u(cc) },
        _ => return Ok(None),
    }))
}

// ---- primitivas ----

/// El estado de Web Audio del realm, si la pagina lo uso.
pub(crate) fn state_of(cx: &Cx) -> Option<&Rc<RefCell<State>>> {
    cx.audio.get().and_then(|b| b.downcast_ref())
}

/// Entrega al grafo que suena las llamadas de una primitiva: las aplica antes del cuanto
/// siguiente.
fn deliver(cx: &Cx, st: &RefCell<State>) {
    if !st.borrow().ctxs.values().any(|c| c.live.as_ref().is_some_and(|r| !r.ops.is_empty())) {
        return;
    }
    let mut s = st.borrow_mut();
    let room = MAX_NATIVE_BYTES.saturating_sub(s.native());
    let mut wake = false;
    for c in s.ctxs.values_mut() {
        let Some(r) = &mut c.live else { continue };
        if r.ops.is_empty() {
            continue;
        }
        let behind = r.sound.commit(std::mem::take(&mut r.ops), room, std::mem::take(&mut r.held));
        r.waves.clear();
        // Los tiempos pasados de las llamadas siguientes se recortan con el reloj.
        c.graph.set_frame(r.sound.frame());
        if r.threaded && r.running && !behind {
            wake = true;
        } else {
            // Sin hilo, parado (el hilo no lo mira) o atrasado: se aplica ya.
            drop(r.sound.sound(r.now(cx)));
        }
    }
    if wake {
        live::wake();
    }
}

/// Algun `AudioContext` esta en marcha.
#[doc(hidden)] // interno de rsm-webapi
pub fn running(cx: &Cx) -> bool {
    state_of(cx).is_some_and(|st| st.borrow().ctxs.values().any(|c| c.live.as_ref().is_some_and(|r| r.running)))
}

/// `f` con el contexto `id` y, solo mientras dura, margen para crecer hasta `MAX_NATIVE_BYTES`.
pub(crate) fn with_room<R>(st: &RefCell<State>, id: Value, f: impl FnOnce(&mut Ctx) -> R) -> Option<R> {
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

pub(crate) fn with<R>(st: &RefCell<State>, id: Value, f: impl FnOnce(&mut Ctx) -> R) -> Option<R> {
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

/// Sin hilo de audio, calcula hasta `LEAD` por delante del reloj del contexto `id` y entrega lo
/// calculado a la salida: antes de leer de el.
fn advance(cx: &Cx, st: &RefCell<State>, id: Value) {
    if with(st, id, |x| x.live.as_ref().is_none_or(|r| r.threaded)).unwrap_or(true) {
        return;
    }
    let room = MAX_NATIVE_BYTES.saturating_sub(st.borrow_mut().native());
    with(st, id, |x| {
        let Some(r) = &x.live else { return };
        let now = r.now(cx);
        let mut s = sounding(cx, r);
        let mut dev = r.out.map(|id| HostDevice { cx, id });
        s.graph.set_headroom(room);
        s.drive(now, dev.as_mut().map(|d| d as &mut dyn Device));
        s.graph.set_headroom(0);
        r.sound.recount(&mut s);
    });
}

/// Las fuentes que acabaron desde la consulta anterior.
fn pump(cx: &Cx, st: &RefCell<State>, id: Value) -> Vec<NodeId> {
    advance(cx, st, id);
    with(st, id, |x| x.live.as_ref().map_or_else(Vec::new, |r| sounding(cx, r).due())).unwrap_or_default()
}

fn prims() -> Vec<(&'static str, u32, Prim)> {
    let mut list: Vec<(&'static str, u32, Prim)> = vec![
        (
            "ctx",
            3,
            Box::new(|cx, rt, c, st| {
                let mut s = st.borrow_mut();
                if s.ctxs.len() >= MAX_CONTEXTS {
                    return Ok(Value::number(-1.0));
                }
                let rate = num(c.arg(0)) as f32;
                let channels = u(c.arg(1)).clamp(1, rsm_webaudio::MAX_CHANNELS);
                let live = rt.to_boolean(c.arg(2)).then(|| {
                    // El grafo que suena, con la frecuencia ya ajustada por el de los scripts.
                    let rate = Graph::new(rate, channels).sample_rate();
                    let sound = Live::new(rate, channels);
                    let threaded = cx.with_host(|h, _| h.audio_thread()).is_some_and(|setup| live::attach(&sound, setup));
                    Realtime { sound, threaded, ops: Vec::new(), held: 0, waves: HashSet::new(), out: None, running: false }
                });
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
                if u(c.arg(1)) >= crate::stream::FIRST_KIND {
                    return crate::stream::node(cx, rt, c, st);
                }
                let Some(k) = kind_of(cx, rt, c)? else { return Ok(Value::number(-1.0)) };
                // -1: demasiados nodos; sin memoria, NotSupportedError aqui.
                match with_room(st, c.arg(0), |x| {
                    let id = x.graph.create(k.clone());
                    if id.is_some()
                        && let Some(r) = &mut x.live
                    {
                        let waves = x.graph.builtin_waves();
                        r.ops.push(Box::new(move |s: &mut Sound, _| {
                            s.graph.share_builtin_waves(waves);
                            s.graph.create(k);
                        }));
                    }
                    (id, x.graph.is_full())
                }) {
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
                let (a, b, d, e) = (u(c.arg(1)), u(c.arg(2)), u(c.arg(3)), u(c.arg(4)));
                Ok(Value::boolean(with_room(st, c.arg(0), |x| x.call_if(move |g| g.connect(a, b, d, e))).unwrap_or(false)))
            }),
        ),
        (
            "connectParam",
            5,
            Box::new(|_, _, c, st| {
                let (a, b, d, e) = (u(c.arg(1)), u(c.arg(2)), u(c.arg(3)), u(c.arg(4)));
                Ok(Value::boolean(with_room(st, c.arg(0), |x| x.call_if(move |g| g.connect_param(a, b, d, e))).unwrap_or(false)))
            }),
        ),
        (
            "disconnect",
            5,
            Box::new(|_, _, c, st| {
                let (a, b, d, e) = (u(c.arg(1)), opt(c.arg(2)), opt(c.arg(3)), opt(c.arg(4)));
                Ok(Value::boolean(with(st, c.arg(0), |x| x.call_if(move |g| g.disconnect(a, b, d, e))).unwrap_or(false)))
            }),
        ),
        (
            "disconnectParam",
            5,
            Box::new(|_, _, c, st| {
                let (a, b, d, e) = (u(c.arg(1)), opt(c.arg(2)), u(c.arg(3)), u(c.arg(4)));
                Ok(Value::boolean(with(st, c.arg(0), |x| x.call_if(move |g| g.disconnect_param(a, b, d, e))).unwrap_or(false)))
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
                let (node, config) = (u(c.arg(1)), ChannelConfig { count: u(c.arg(2)), mode, interpretation });
                with(st, c.arg(0), |x| x.call(move |g| g.set_channel_config(node, config)));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "pget",
            3,
            Box::new(|cx, _, c, st| {
                let (n, p) = (u(c.arg(1)), u(c.arg(2)));
                advance(cx, st, c.arg(0));
                Ok(Value::number(f64::from(with(st, c.arg(0), |x| x.read(cx, |g| g.param_value(n, p))).unwrap_or(0.0))))
            }),
        ),
        (
            "pset",
            4,
            Box::new(|_, _, c, st| {
                let (n, p, v) = (u(c.arg(1)), u(c.arg(2)), num(c.arg(3)) as f32);
                with(st, c.arg(0), |x| x.call(move |g| g.set_param_value(n, p, v)));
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
                let (n, p) = (u(c.arg(1)), u(c.arg(2)));
                let curve = if let Automation::SetCurve { values, .. } = &ev { values.len() * 4 } else { 0 };
                Ok(Value::boolean(
                    with_room(st, c.arg(0), |x| {
                        x.holds(curve);
                        if x.live.is_some() {
                            x.graph.prune_param(n, p);
                        }
                        x.call_if(move |g| g.schedule(n, p, ev.clone()).is_ok())
                    })
                    .unwrap_or(true),
                ))
            }),
        ),
        (
            "cancel",
            5,
            Box::new(|_, rt, c, st| {
                let (hold, n, p, t) = (rt.to_boolean(c.arg(4)), u(c.arg(1)), u(c.arg(2)), num(c.arg(3)));
                with(st, c.arg(0), |x| x.call(move |g| if hold { g.cancel_and_hold(n, p, t) } else { g.cancel(n, p, t) }));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "prate",
            4,
            Box::new(|_, rt, c, st| {
                let (a, n, p) = (rt.to_boolean(c.arg(3)), u(c.arg(1)), u(c.arg(2)));
                with(st, c.arg(0), |x| x.call(move |g| g.set_automation_rate(n, p, a)));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "start",
            5,
            Box::new(|_, _, c, st| {
                let (n, when, offset, d) = (u(c.arg(1)), num(c.arg(2)), num(c.arg(3)), num(c.arg(4)));
                with(st, c.arg(0), |x| x.call(move |g| g.start(n, when, offset, d.is_finite().then_some(d))));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "stop",
            3,
            Box::new(|_, _, c, st| {
                let (n, when) = (u(c.arg(1)), num(c.arg(2)));
                with(st, c.arg(0), |x| x.call(move |g| g.stop(n, when)));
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
                let n = u(c.arg(1));
                if with_room(st, c.arg(0), |x| {
                    let done = x.graph.set_oscillator_type(n, t);
                    x.follow_wave(n);
                    done
                }) == Some(false)
                {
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
                let (n, key) = (u(c.arg(1)), u(c.arg(5)));
                if with_room(st, c.arg(0), |x| {
                    let done = x.graph.set_periodic_wave(n, key, &re, &im, norm);
                    x.follow_wave(n);
                    done
                }) == Some(false)
                {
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
                let n = u(c.arg(1));
                // Las muestras no se cuentan aparte: cada fuente recibe su buffer una vez y el grafo de
                // los scripts lo conserva.
                with(st, c.arg(0), |x| x.call(move |g| g.set_buffer(n, d.clone())));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "loop",
            5,
            Box::new(|_, rt, c, st| {
                let l = rt.to_boolean(c.arg(2));
                let (n, start, end) = (u(c.arg(1)), num(c.arg(3)), num(c.arg(4)));
                with(st, c.arg(0), |x| x.call(move |g| g.set_loop(n, l, start, end)));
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
                let n = u(c.arg(1));
                with(st, c.arg(0), |x| x.call(move |g| g.set_filter_type(n, t)));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "response",
            5,
            Box::new(|cx, rt, c, st| {
                let freqs = f32s(rt, c.arg(2)).unwrap_or_default();
                let (mut mag, mut phase) = (vec![0.0f32; freqs.len()], vec![0.0f32; freqs.len()]);
                let n = u(c.arg(1));
                advance(cx, st, c.arg(0));
                with(st, c.arg(0), |x| x.read(cx, |g| g.frequency_response(n, &freqs, &mut mag, &mut phase)));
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
                let n = u(c.arg(1));
                if with_room(st, c.arg(0), |x| {
                    x.holds(curve.as_ref().map_or(0, |c| c.len() * 4));
                    x.call_if(move |g| g.set_curve(n, curve.clone()))
                }) == Some(false)
                {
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
                let n = u(c.arg(1));
                with(st, c.arg(0), |x| x.call(move |g| g.set_oversample(n, o)));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "analyser",
            6,
            Box::new(|cx, rt, c, st| {
                let (n, size, min, max, smoothing) = (u(c.arg(1)), u(c.arg(2)), num(c.arg(3)), num(c.arg(4)), num(c.arg(5)));
                if with_room(st, c.arg(0), |x| x.call_if(move |g| g.set_analyser(n, size, min, max, smoothing))) == Some(false) {
                    return Err(no_memory(cx, rt));
                }
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "aread",
            4,
            Box::new(|cx, rt, c, st| {
                // 0: frecuencia en float, 1: en bytes, 2: tiempo en float, 3: en bytes.
                let (node, arr, what) = (u(c.arg(1)), c.arg(2), u(c.arg(3)));
                advance(cx, st, c.arg(0));
                let len = match what {
                    0 | 2 => rt.buffer_bytes(arr).map_or(0, |b| b.len() / 4),
                    _ => rt.buffer_bytes(arr).map_or(0, <[u8]>::len),
                };
                match what {
                    0 | 2 => {
                        let mut v = vec![0.0f32; len];
                        // Un contexto ya soltado (mas antiguo que los `MAX_CLOSED` guardados) no toca el array.
                        if with(st, c.arg(0), |x| {
                            x.read(cx, |g| if what == 0 { g.analyser_float_frequency(node, &mut v) } else { g.analyser_float_time(node, &mut v) })
                        })
                        .is_some()
                        {
                            write_f32s(rt, arr, &v);
                        }
                    }
                    _ => {
                        let mut v = vec![0u8; len];
                        let alive = with(st, c.arg(0), |x| {
                            x.read(cx, |g| if what == 1 { g.analyser_byte_frequency(node, &mut v) } else { g.analyser_byte_time(node, &mut v) })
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
                let (norm, n) = (rt.to_boolean(c.arg(4)), u(c.arg(1)));
                with(st, c.arg(0), |x| match &mut x.live {
                    // En tiempo real solo lo calcula el que suena: se prepara aqui y alli se pone.
                    Some(r) => {
                        r.held = r.held.saturating_add(d.as_ref().map_or(0, |d| rsm_webaudio::convolver_bytes(d.frames(), d.channels.len())));
                        let setup = x.graph.prepare_convolver(d, norm);
                        r.ops.push(Box::new(move |s: &mut Sound, _| s.graph.install_convolver(n, setup)));
                    }
                    None => x.graph.set_convolver(n, d, norm),
                });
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
                let n = u(c.arg(1));
                with(st, c.arg(0), |x| x.call(move |g| g.set_panner(n, s)));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "reduction",
            2,
            Box::new(|cx, _, c, st| {
                let n = u(c.arg(1));
                advance(cx, st, c.arg(0));
                Ok(Value::number(f64::from(with(st, c.arg(0), |x| x.read(cx, |g| g.compressor_reduction(n))).unwrap_or(0.0))))
            }),
        ),
        (
            "time",
            1,
            Box::new(|cx, _, c, st| {
                advance(cx, st, c.arg(0));
                let t = with(st, c.arg(0), |x| {
                    // Sin conexion, lo calculado. En tiempo real, la trama que se calcula a
                    // continuacion: avanza tambien dentro de una tarea (como en Chrome).
                    if let Some(r) = &x.live {
                        x.graph.set_frame(r.sound.frame());
                    }
                    x.shown.map_or_else(|| x.graph.current_time(), |f| f as f64 / f64::from(x.graph.sample_rate()))
                });
                Ok(Value::number(t.unwrap_or(0.0)))
            }),
        ),
        (
            "stamp",
            1,
            Box::new(|cx, rt, c, st| {
                // La posicion que se oye (s) y hace cuantos ms era esa.
                advance(cx, st, c.arg(0));
                let (time, age) = with(st, c.arg(0), |x| {
                    let Some(r) = &x.live else { return (0.0, 0.0) };
                    let (frame, age) = sounding(cx, r).stamp(r.now(cx));
                    (frame as f64 / f64::from(x.graph.sample_rate()), age)
                })
                .unwrap_or((0.0, 0.0));
                // La posicion del dispositivo llega al fotograma y su antiguedad sin redondear:
                // las dos, a la resolucion de `performance.now()`.
                let res = rsm_webapi_core::window_api::timer_resolution(cx);
                let time = (time * 1000.0 / res).floor() * res / 1000.0;
                let age = rsm_webapi_core::window_api::clamp_time(age, res);
                Ok(rt.array(&[Value::number(time), Value::number(age)])?)
            }),
        ),
        (
            "latency",
            1,
            Box::new(|cx, _, c, st| {
                advance(cx, st, c.arg(0));
                let l = with(st, c.arg(0), |x| x.live.as_ref().map_or(0.0, |r| sounding(cx, r).latency()));
                Ok(Value::number(l.unwrap_or(0.0)))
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
                let mut s = st.borrow_mut();
                let Some(x) = s.ctxs.get_mut(&u(c.arg(0))) else { return Ok(Value::FALSE) };
                let (rate, channels) = (x.graph.sample_rate(), x.channels);
                let Some(r) = &mut x.live else { return Ok(Value::FALSE) };
                if r.running {
                    return Ok(Value::TRUE);
                }
                let mut stream = None;
                if let Some(o) = r.out {
                    cx.with_host(|h, _| h.audio_pause(o, false));
                } else {
                    r.out = cx.with_host(|h, _| h.audio_open(rate, channels));
                    if let (Some(o), true) = (r.out, r.threaded) {
                        stream = cx.with_host(|h, _| h.audio_stream(o));
                    }
                }
                r.running = true;
                r.ops.push(Box::new(move |s: &mut Sound, now| {
                    if stream.is_some() {
                        s.stream = stream;
                    }
                    s.start(now);
                }));
                Ok(Value::TRUE)
            }),
        ),
        (
            "suspend",
            1,
            Box::new(|cx, _, c, st| {
                with(st, c.arg(0), |x| {
                    let Some(r) = &mut x.live else { return };
                    if !r.running {
                        return;
                    }
                    r.running = false;
                    // Sin hilo, el reloj del dispositivo se mira ahora.
                    if !r.threaded {
                        drop(sounding(cx, r));
                    }
                    r.ops.push(Box::new(|s: &mut Sound, now| s.stop(now)));
                    if let Some(o) = r.out {
                        cx.with_host(|h, _| h.audio_pause(o, true));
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
                s.hooks.remove(&id);
                s.queued.remove(&id);
                let Some(x) = s.ctxs.remove(&id) else { return Ok(Value::UNDEFINED) };
                if let Some(o) = x.live.as_ref().and_then(|r| r.out) {
                    cx.with_host(|h, _| h.audio_close(o));
                }
                if x.live.is_none() {
                    if s.closed.len() >= MAX_CLOSED {
                        s.closed.pop_front();
                    }
                    s.closed.push_back((id, x));
                }
                Ok(Value::UNDEFINED)
            }),
        ),
        ("pump", 1, Box::new(|cx, rt, c, st| ended_list(rt, pump(cx, st, c.arg(0))))),
        (
            "render",
            4,
            Box::new(|cx, rt, c, st| {
                // Contexto sin conexion: `frames` tramas en los canales (`Float32Array`) desde `at`.
                let frames = (u(c.arg(1)) as usize).min(MAX_RENDER_CHUNK);
                let at = u(c.arg(3)) as usize;
                let outs = list_from(cx, rt, c.arg(2), rsm_webaudio::MAX_CHANNELS as usize)?;
                let mut data: Vec<Vec<f32>> = vec![Vec::with_capacity(frames); outs.len()];
                let (done, blocked, ended) = with_room(st, c.arg(0), |x| {
                    let mut done = 0;
                    x.shown = None;
                    // Al pasar el presupuesto, el resto en otra tarea (siempre al menos un cuanto).
                    let w0 = x.graph.work();
                    while done < frames && (done == 0 || x.graph.work() - w0 < RENDER_WORK && !x.graph.has_script_blocks()) {
                        let q = x.graph.render_quantum();
                        let n = (frames - done).min(QUANTUM);
                        for (k, d) in data.iter_mut().enumerate() {
                            d.extend_from_slice(q.get(k).map_or(&[][..], |c| &c[..n.min(c.len())]));
                        }
                        done += n;
                    }
                    // Un `ScriptProcessor` lleno: su evento va antes de seguir. Como en Chrome, ve
                    // `currentTime` al principio del cuanto que lo lleno.
                    let blocked = x.graph.has_script_blocks();
                    if blocked {
                        x.shown = Some(x.graph.current_frame().saturating_sub(QUANTUM as u64));
                    }
                    (done, blocked, x.graph.take_ended())
                })
                .unwrap_or((frames, false, Vec::new()));
                // Primero las tramas calculadas y si hay un bloque; detras, las fuentes que acabaron.
                let mut list = vec![Value::number(done as f64), Value::boolean(blocked)];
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
                let now = cx.now();
                let due = now + if ms.is_finite() { ms } else { 0.0 };
                cx.page.borrow_mut().ev.add_timer(now, due, None, 0, cb, args);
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
                    Some(v) => Ok(rt.array_buffer_from_vec(v)?),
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
                let (ev, _) = crate::events::new_trusted_event(cx, rt, "Event", &ty, false, false)?;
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
                if crate::events::with_event(cx, d, |e| e.is_trusted()) != Some(true) || !crate::events::own_object(cx, rt, target) {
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
                if crate::events::own_object(cx, rt, c.arg(0)) {
                    crate::events::fire_at(cx, rt, c.arg(0), &ty, false, false)?;
                }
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
        ("shared", 1, Box::new(|_, rt, c, _| Ok(Value::boolean(rt.is_shared_source(c.arg(0)))))),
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
    ];
    list.extend(crate::script::prims());
    list.extend(crate::stream::prims());
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un contexto solo tiene margen para crecer dentro de `with_room`: nuevo, no; dentro, lo que
    /// queda hasta `MAX_NATIVE_BYTES`; al salir, otra vez nada.
    #[test]
    fn graphs_have_headroom_only_inside_with_room() {
        let st = RefCell::new(State::default());
        let c = Ctx::new(48_000.0, 2, None);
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
