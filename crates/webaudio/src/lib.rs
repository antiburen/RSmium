//! Motor DSP de la Web Audio API: grafo de nodos, AudioParam y procesado por cuantos de 128 muestras.
//!
//! Puro y determinista: ni JS, ni sistema operativo, ni hilos, ni reloj, ni aleatoriedad. Las mismas
//! llamadas dan siempre las mismas muestras, bit a bit. Las llamadas con identificadores desconocidos,
//! tipos de nodo equivocados o parametros fuera de rango no hacen nada (o devuelven valores neutros).
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
// Los bucles de DSP siguen los indices de muestra y canal de la especificacion.
#![allow(clippy::needless_range_loop)]

mod analyser;
mod compressor;
mod convolver;
mod effects;
mod fft;
mod filter;
mod graph;
mod mix;
mod param;
mod resample;
mod script;
mod source;
mod stream;
pub mod wav;
mod wave;

pub use analyser::MAX_FFT_SIZE;
pub use convolver::MAX_CONVOLVER_FRAMES;
pub use effects::{MAX_DELAY_FRAMES, MAX_DELAY_SAMPLES};
pub use filter::MAX_IIR_COEFS;
pub use param::MAX_EVENTS;
pub use resample::{MAX_RESAMPLED_SAMPLES, Resampler, resample};
pub use script::{MAX_SCRIPT_BLOCKS, ScriptBlock};
pub use stream::{StreamInput, StreamOutput};
pub use wave::MAX_COEFFICIENTS;

/// Tabla de un oscilador ya calculada, para otro grafo con la misma frecuencia.
#[derive(Clone)]
pub struct Wave(Arc<WaveTable>);

/// Las formas de onda integradas de un grafo.
pub struct BuiltinWaves([Option<Arc<WaveTable>>; 4]);

impl Wave {
    pub fn bytes(&self) -> usize {
        self.0.bytes()
    }

    /// Distingue una tabla de otra mientras las dos existen.
    pub fn id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
}

/// Respuesta de un ConvolverNode ya preparada, para otro grafo con la misma frecuencia.
pub struct ConvolverSetup(Box<convolver::Convolver>);

use graph::{Constraint, Node, Quantum, State};
use param::{Conn, Param};
use std::sync::Arc;
use wave::WaveTable;

/// Muestras por cuanto de render.
pub const QUANTUM: usize = 128;
/// Canales como maximo en cualquier bus.
pub const MAX_CHANNELS: u32 = 32;
pub const MIN_SAMPLE_RATE: f32 = 3000.0;
pub const MAX_SAMPLE_RATE: f32 = 768_000.0;
/// Nodos como maximo por grafo (incluidos el destino y el oyente); `create` devuelve None a partir de ahi.
pub const MAX_NODES: usize = 1 << 16;
/// Conexiones como maximo de una entrada o un parametro; las demas se ignoran. Comprobar que una
/// conexion no esta repetida recorre la lista: sin tope, conectar `n` nodos costaria `n^2`.
pub const MAX_FAN_IN: usize = 1 << 12;
/// Entradas o salidas como maximo de un nodo (divisor, mezclador, nodos silenciosos).
pub const MAX_PORTS: u32 = 32;

pub type NodeId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountMode {
    Max,
    ClampedMax,
    Explicit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpretation {
    Speakers,
    Discrete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelConfig {
    pub count: u32,
    pub mode: CountMode,
    pub interpretation: Interpretation,
}

/// PCM de un AudioBuffer: todos los canales miden lo mismo.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioData {
    pub sample_rate: f32,
    pub channels: Vec<Vec<f32>>,
}

impl AudioData {
    /// Muestras por canal (la del canal mas corto si no coinciden).
    pub fn frames(&self) -> usize {
        self.channels.iter().map(Vec::len).min().unwrap_or(0)
    }

    /// Bytes de las muestras.
    pub fn bytes(&self) -> usize {
        self.channels.iter().map(|c| c.len() * 4).sum()
    }
}

/// Margen que gasta una conexion nueva: la suya y lo que puede reservar de mas la lista al doblar.
const CONN_BYTES: usize = 2 * std::mem::size_of::<param::Conn>();

/// Bytes que ocuparia un ConvolverNode con una respuesta de `frames` tramas y `channels` canales.
pub fn convolver_bytes(frames: usize, channels: usize) -> usize {
    convolver::Convolver::bytes_for(frames, channels)
}

/// Bytes que se cuentan por un DelayNode de `max_time` segundos (estereo).
pub fn delay_bytes(max_time: f64, rate: f32) -> usize {
    effects::Delay::new(max_time, f64::from(rate)).bytes()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OscType {
    Sine,
    Square,
    Sawtooth,
    Triangle,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterType {
    Lowpass,
    Highpass,
    Bandpass,
    Lowshelf,
    Highshelf,
    Peaking,
    Notch,
    Allpass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Oversample {
    None,
    X2,
    X4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanningModel {
    EqualPower,
    Hrtf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistanceModel {
    Linear,
    Inverse,
    Exponential,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PannerSettings {
    pub model: PanningModel,
    pub distance_model: DistanceModel,
    pub ref_distance: f64,
    pub max_distance: f64,
    pub rolloff: f64,
    pub cone_inner: f64,
    pub cone_outer: f64,
    pub cone_outer_gain: f64,
}

impl Default for PannerSettings {
    /// Valores por defecto de la especificacion.
    fn default() -> PannerSettings {
        PannerSettings {
            model: PanningModel::EqualPower,
            distance_model: DistanceModel::Inverse,
            ref_distance: 1.0,
            max_distance: 10000.0,
            rolloff: 1.0,
            cone_inner: 360.0,
            cone_outer: 360.0,
            cone_outer_gain: 0.0,
        }
    }
}

#[derive(Clone)]
pub enum NodeKind {
    Gain,
    ConstantSource,
    Oscillator,
    BufferSource,
    Analyser,
    Delay {
        max_time: f64,
    },
    StereoPanner,
    Biquad,
    /// El llamador ya valido longitudes 1..=20 y `feedback[0] != 0`.
    IirFilter {
        feedforward: Vec<f64>,
        feedback: Vec<f64>,
    },
    WaveShaper,
    ChannelSplitter {
        outputs: u32,
    },
    ChannelMerger {
        inputs: u32,
    },
    DynamicsCompressor,
    Panner,
    Convolver,
    /// Bloques de `size` tramas para un script; `inputs` y `outputs` son canales (0: sin ellos).
    ScriptProcessor {
        size: u32,
        inputs: u32,
        outputs: u32,
    },
    /// Existe con la forma de Chrome pero da silencio (MediaElementSource, MediaStreamSource,
    /// MediaStreamDestination, AudioWorkletNode).
    Silent {
        inputs: u32,
        outputs: u32,
        output_channels: u32,
    },
}

#[derive(Clone)]
pub enum Automation {
    SetValue { value: f32, time: f64 },
    LinearRamp { value: f32, end_time: f64 },
    ExponentialRamp { value: f32, end_time: f64 },
    SetTarget { target: f32, start: f64, time_constant: f64 },
    SetCurve { values: Vec<f32>, start: f64, duration: f64 },
}

/// Reglas de solapamiento de setValueCurveAtTime (NotSupportedError en JS).
#[derive(Debug, PartialEq, Eq)]
pub enum AutomationError {
    Overlap,
}

/// Grafo de audio de un contexto.
pub struct Graph {
    rate: f32,
    frame: u64,
    nodes: Vec<Node>,
    order: Vec<NodeId>,
    muted: Vec<bool>,
    dirty: bool,
    ended: Vec<NodeId>,
    /// Los `ScriptProcessor` (sin ninguno, no cuestan nada).
    scripts: Vec<NodeId>,
    out: Vec<Vec<f32>>,
    waves: [Option<Arc<WaveTable>>; 4],
    listener: Box<effects::ListenerBlock>,
    /// Formas de onda propias por clave de su PeriodicWave (una tabla para todos sus osciladores).
    wave_cache: std::collections::HashMap<u32, std::sync::Weak<WaveTable>>,
    /// Cuenta de memoria al dia: bytes propios de cada nodo y su total.
    own: Vec<usize>,
    own_total: usize,
    /// Lo compartido (direccion) que usa cada nodo (0: nada) y, por direccion, (usos, bytes).
    shared_of: Vec<usize>,
    shared: std::collections::HashMap<usize, (usize, usize)>,
    shared_total: usize,
    /// Nodos que cambiaron desde la ultima cuenta (o todos).
    stale: Vec<NodeId>,
    all_stale: bool,
    /// Bytes que aun puede crecer el grafo (`set_headroom`); sin tope si no se fija.
    headroom: usize,
    /// Trabajo hecho desde el principio (`work`).
    work: u64,
}

const BIG: f32 = f32::MAX;
/// 1200 * log2(f32::MAX).
const MAX_DETUNE: f32 = 153_600.0;
/// 40 * log10(f32::MAX).
const MAX_GAIN_DB: f32 = 1541.2749;

fn p(default: f32, min: f32, max: f32) -> Param {
    Param::new(default, min, max, true)
}

fn cfg(count: u32, mode: CountMode, interpretation: Interpretation) -> ChannelConfig {
    ChannelConfig { count, mode, interpretation }
}

const DEFAULT_CFG: ChannelConfig = ChannelConfig { count: 2, mode: CountMode::Max, interpretation: Interpretation::Speakers };

const STEREO_CFG: ChannelConfig = ChannelConfig { count: 2, mode: CountMode::ClampedMax, interpretation: Interpretation::Speakers };

impl Graph {
    pub const DESTINATION: NodeId = 0;
    /// Nodo oculto con los parametros del AudioListener.
    pub const LISTENER: NodeId = 1;

    pub fn new(sample_rate: f32, destination_channels: u32) -> Graph {
        let rate = if sample_rate.is_finite() { sample_rate.clamp(MIN_SAMPLE_RATE, MAX_SAMPLE_RATE) } else { 44100.0 };
        let dch = destination_channels.clamp(1, MAX_CHANNELS);
        let mut dest = Node::new(State::Destination, 1, 0, Vec::new(), cfg(dch, CountMode::Explicit, Interpretation::Speakers));
        dest.constraint = Constraint::Destination(dch);
        let lp = |d: f32| p(d, -BIG, BIG);
        let listener = Node::new(State::Listener, 0, 0, vec![lp(0.0), lp(0.0), lp(0.0), lp(0.0), lp(0.0), lp(-1.0), lp(0.0), lp(1.0), lp(0.0)], DEFAULT_CFG);
        Graph {
            rate,
            frame: 0,
            nodes: vec![dest, listener],
            order: Vec::new(),
            muted: Vec::new(),
            dirty: true,
            ended: Vec::new(),
            scripts: Vec::new(),
            out: vec![vec![0.0; QUANTUM]; dch as usize],
            waves: [None, None, None, None],
            listener: Box::new(effects::ListenerBlock::new()),
            wave_cache: std::collections::HashMap::new(),
            own: vec![0, 0],
            own_total: 0,
            shared_of: vec![0, 0],
            shared: std::collections::HashMap::new(),
            shared_total: 0,
            stale: Vec::new(),
            all_stale: true,
            headroom: usize::MAX,
            work: 0,
        }
    }

    /// Trabajo hecho al calcular, desde que se creo: una unidad por muestra de cada canal que entra
    /// o sale de un nodo y por muestra de cada parametro; los convolvers, sus operaciones por bin
    /// (FFT y productos). Sirve para acotar el calculo por tarea sin mirar el reloj.
    pub fn work(&self) -> u64 {
        self.work
    }

    /// Fija cuanto puede crecer el grafo desde ahora: nodos, tablas, analizadores, eventos de
    /// automatizacion y, al calcular, buses y lineas de retardo. Lo que no cabe no se crea
    /// (`create` da None, los `set_*` dan false, los eventos se ignoran, los canales suenan a silencio).
    pub fn set_headroom(&mut self, bytes: usize) {
        self.headroom = bytes;
    }

    /// Bytes que aun puede crecer.
    pub fn headroom(&self) -> usize {
        self.headroom
    }

    /// Gasta `bytes` del margen si caben.
    fn take(&mut self, bytes: usize) -> bool {
        let ok = bytes <= self.headroom;
        if ok {
            self.headroom -= bytes;
        }
        ok
    }

    /// El grafo ya tiene `MAX_NODES` nodos.
    pub fn is_full(&self) -> bool {
        self.nodes.len() >= MAX_NODES
    }

    fn mark(&mut self, id: NodeId) {
        if self.all_stale {
            return;
        }
        if self.stale.len() >= self.nodes.len() {
            self.all_stale = true;
            self.stale.clear();
        } else {
            self.stale.push(id);
        }
    }

    fn is_builtin(&self, ptr: usize) -> bool {
        self.waves.iter().flatten().any(|w| Arc::as_ptr(w) as usize == ptr)
    }

    /// Vuelve a contar el nodo `i`.
    fn recount(&mut self, i: usize) {
        let Some(n) = self.nodes.get(i) else { return };
        let own = n.own_bytes();
        let sh = n.shared().filter(|(p, _)| !self.is_builtin(*p));
        self.own_total = self.own_total - self.own[i] + own;
        self.own[i] = own;
        let (old, new) = (self.shared_of[i], sh.map_or(0, |x| x.0));
        if old == new {
            return;
        }
        if old != 0
            && let Some(e) = self.shared.get_mut(&old)
        {
            e.0 -= 1;
            if e.0 == 0 {
                self.shared_total -= e.1;
                self.shared.remove(&old);
            }
        }
        if let Some((p, b)) = sh {
            let e = self.shared.entry(p).or_insert((0, b));
            e.0 += 1;
            if e.0 == 1 {
                self.shared_total += e.1;
            }
        }
        self.shared_of[i] = new;
    }

    pub fn sample_rate(&self) -> f32 {
        self.rate
    }

    /// Muestras procesadas hasta ahora (multiplo de QUANTUM).
    pub fn current_frame(&self) -> u64 {
        self.frame
    }

    pub fn current_time(&self) -> f64 {
        self.frame as f64 / self.rate as f64
    }

    /// Forma integrada (se crea la primera vez, si cabe).
    fn builtin_wave(&mut self, t: OscType) -> Option<Arc<WaveTable>> {
        let i = match t {
            OscType::Square => 1,
            OscType::Sawtooth => 2,
            OscType::Triangle => 3,
            _ => 0,
        };
        let t = if t == OscType::Custom { OscType::Sine } else { t };
        if let Some(w) = &self.waves[i] {
            return Some(w.clone());
        }
        let w = Arc::new(wave::builtin(t, self.rate));
        if !self.take(w.bytes()) {
            return None;
        }
        self.waves[i] = Some(w.clone());
        Some(w)
    }

    pub fn create(&mut self, kind: NodeKind) -> Option<NodeId> {
        if self.nodes.len() >= MAX_NODES {
            return None;
        }
        let nyq = self.rate / 2.0;
        let rate = self.rate as f64;
        let node = match kind {
            NodeKind::Gain => Node::new(State::Gain, 1, 1, vec![p(1.0, -BIG, BIG)], DEFAULT_CFG),
            NodeKind::ConstantSource => Node::new(State::Constant(source::Constant::default()), 0, 1, vec![p(1.0, -BIG, BIG)], DEFAULT_CFG),
            NodeKind::Oscillator => {
                let w = self.builtin_wave(OscType::Sine)?;
                Node::new(
                    State::Oscillator(Box::new(source::Oscillator::new(w))),
                    0,
                    1,
                    vec![p(440.0, -nyq, nyq), p(0.0, -MAX_DETUNE, MAX_DETUNE)],
                    DEFAULT_CFG,
                )
            }
            NodeKind::BufferSource => {
                Node::new(State::Buffer(Box::default()), 0, 1, vec![p(1.0, -BIG, BIG).k_rate_only(), p(0.0, -BIG, BIG).k_rate_only()], DEFAULT_CFG)
            }
            NodeKind::Analyser => Node::new(State::Analyser(Box::new(analyser::Analyser::new())), 1, 1, Vec::new(), DEFAULT_CFG),
            NodeKind::Delay { max_time } => {
                let max_time = if max_time.is_finite() && max_time > 0.0 { max_time } else { 1.0 };
                Node::new(State::Delay(Box::new(effects::Delay::new(max_time, rate))), 1, 1, vec![p(0.0, 0.0, max_time as f32)], DEFAULT_CFG)
            }
            NodeKind::StereoPanner => {
                let mut n = Node::new(State::StereoPanner, 1, 1, vec![p(0.0, -1.0, 1.0)], STEREO_CFG);
                n.constraint = Constraint::Stereo;
                n
            }
            NodeKind::Biquad => Node::new(
                State::Biquad(Box::new(filter::Biquad::new())),
                1,
                1,
                vec![p(350.0, 0.0, nyq), p(0.0, -MAX_DETUNE, MAX_DETUNE), p(1.0, -BIG, BIG), p(0.0, -BIG, MAX_GAIN_DB)],
                DEFAULT_CFG,
            ),
            NodeKind::IirFilter { feedforward, feedback } => {
                Node::new(State::Iir(Box::new(filter::Iir::new(&feedforward, &feedback))), 1, 1, Vec::new(), DEFAULT_CFG)
            }
            NodeKind::WaveShaper => Node::new(State::Shaper(Box::new(effects::Shaper::new())), 1, 1, Vec::new(), DEFAULT_CFG),
            NodeKind::ChannelSplitter { outputs } => {
                let n = outputs.clamp(1, MAX_PORTS);
                let mut node = Node::new(State::Splitter, 1, n, Vec::new(), cfg(n, CountMode::Explicit, Interpretation::Discrete));
                node.constraint = Constraint::Fixed;
                node
            }
            NodeKind::ChannelMerger { inputs } => {
                let n = inputs.clamp(1, MAX_PORTS);
                let mut node = Node::new(State::Merger, n, 1, Vec::new(), cfg(1, CountMode::Explicit, Interpretation::Speakers));
                node.constraint = Constraint::Fixed;
                node
            }
            NodeKind::DynamicsCompressor => {
                let k = |d: f32, lo: f32, hi: f32| p(d, lo, hi).k_rate_only();
                let mut n = Node::new(
                    State::Compressor(Box::new(compressor::Compressor::new(rate))),
                    1,
                    1,
                    vec![k(-24.0, -100.0, 0.0), k(30.0, 0.0, 40.0), k(12.0, 1.0, 20.0), k(0.003, 0.0, 1.0), k(0.25, 0.0, 1.0)],
                    STEREO_CFG,
                );
                n.constraint = Constraint::Stereo;
                n
            }
            NodeKind::Panner => {
                let a = |d: f32| p(d, -BIG, BIG);
                let mut n = Node::new(State::Panner(Box::default()), 1, 1, vec![a(0.0), a(0.0), a(0.0), a(1.0), a(0.0), a(0.0)], STEREO_CFG);
                n.constraint = Constraint::Stereo;
                n
            }
            NodeKind::Convolver => {
                let mut n = Node::new(State::Convolver(Box::new(convolver::Convolver::new())), 1, 1, Vec::new(), STEREO_CFG);
                n.constraint = Constraint::Stereo;
                n
            }
            NodeKind::ScriptProcessor { size, inputs, outputs } => {
                let size = (size as usize).clamp(256, 16384).next_power_of_two();
                let (inputs, outputs) = (inputs.min(MAX_CHANNELS), outputs.min(MAX_CHANNELS));
                // Antes de reservar los bloques.
                if script::Script::bytes(size, inputs as usize, outputs as usize) > self.headroom {
                    return None;
                }
                Node::new(
                    State::Script(Box::new(script::Script::new(size, inputs as usize, outputs as usize))),
                    1,
                    1,
                    Vec::new(),
                    cfg(inputs.max(1), CountMode::Explicit, Interpretation::Speakers),
                )
            }
            NodeKind::Silent { inputs, outputs, output_channels } => Node::new(
                State::Silent { channels: output_channels.clamp(1, MAX_CHANNELS) },
                inputs.min(MAX_PORTS),
                outputs.min(MAX_PORTS),
                Vec::new(),
                DEFAULT_CFG,
            ),
        };
        self.add(node)
    }

    fn add(&mut self, node: Node) -> Option<NodeId> {
        if self.nodes.len() >= MAX_NODES || !self.take(node.own_bytes()) {
            return None;
        }
        let id = self.nodes.len() as NodeId;
        if matches!(node.state, State::Script(_)) {
            self.scripts.push(id);
        }
        self.nodes.push(node);
        self.own.push(0);
        self.shared_of.push(0);
        self.recount(id as usize);
        self.dirty = true;
        Some(id)
    }

    fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id as usize)
    }

    /// Para cambiar un nodo: queda pendiente de volver a contarlo.
    fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        if (id as usize) < self.nodes.len() {
            self.mark(id);
        }
        self.nodes.get_mut(id as usize)
    }

    fn param_mut(&mut self, id: NodeId, param: u32) -> Option<&mut Param> {
        self.node_mut(id)?.params.get_mut(param as usize)
    }

    pub fn number_of_inputs(&self, id: NodeId) -> u32 {
        self.node(id).map_or(0, |n| n.inputs.len() as u32)
    }

    pub fn number_of_outputs(&self, id: NodeId) -> u32 {
        self.node(id).map_or(0, |n| n.outputs.len() as u32)
    }

    pub fn connect(&mut self, src: NodeId, output: u32, dst: NodeId, input: u32) -> bool {
        if output >= self.number_of_outputs(src) || input >= self.number_of_inputs(dst) {
            return false;
        }
        let c = Conn { src, output };
        self.mark(dst);
        let list = &self.nodes[dst as usize].inputs[input as usize];
        // Cada conexion nueva gasta margen (con la lista doblando, como mucho el doble de lo suyo):
        // sin el, se ignora, como las que pasan de `MAX_FAN_IN`.
        if !list.contains(&c) && list.len() < MAX_FAN_IN && self.take(CONN_BYTES) {
            self.nodes[dst as usize].inputs[input as usize].push(c);
            self.dirty = true;
        }
        true
    }

    pub fn connect_param(&mut self, src: NodeId, output: u32, dst: NodeId, param: u32) -> bool {
        if output >= self.number_of_outputs(src) {
            return false;
        }
        let c = Conn { src, output };
        let fits = match self.param_mut(dst, param) {
            Some(p) => !p.inputs.contains(&c) && p.inputs.len() < MAX_FAN_IN,
            None => return false,
        };
        self.mark(dst);
        if fits && self.take(CONN_BYTES) {
            if let Some(p) = self.param_mut(dst, param) {
                p.inputs.push(c);
            }
            self.dirty = true;
        }
        true
    }

    /// Quita conexiones de `src` (filtradas por salida, nodo destino y entrada). Sin destino quita
    /// tambien las conexiones a parametros. Devuelve si se quito algo.
    pub fn disconnect(&mut self, src: NodeId, output: Option<u32>, dst: Option<NodeId>, input: Option<u32>) -> bool {
        if self.node(src).is_none() {
            return false;
        }
        let matches = |c: &Conn| c.src == src && output.is_none_or(|o| c.output == o);
        let mut removed = false;
        for (id, node) in self.nodes.iter_mut().enumerate() {
            if dst.is_some_and(|d| d as usize != id) {
                continue;
            }
            for (i, list) in node.inputs.iter_mut().enumerate() {
                if input.is_some_and(|x| x as usize != i) {
                    continue;
                }
                let before = list.len();
                list.retain(|c| !matches(c));
                removed |= list.len() != before;
            }
            if dst.is_none() {
                for p in node.params.iter_mut() {
                    let before = p.inputs.len();
                    p.inputs.retain(|c| !matches(c));
                    removed |= p.inputs.len() != before;
                }
            }
        }
        if removed {
            self.dirty = true;
        }
        removed
    }

    pub fn disconnect_param(&mut self, src: NodeId, output: Option<u32>, dst: NodeId, param: u32) -> bool {
        let Some(p) = self.param_mut(dst, param) else {
            return false;
        };
        let before = p.inputs.len();
        p.inputs.retain(|c| !(c.src == src && output.is_none_or(|o| c.output == o)));
        let removed = p.inputs.len() != before;
        if removed {
            self.dirty = true;
        }
        removed
    }

    /// Cambia channelCount/channelCountMode/channelInterpretation; lo que viola las restricciones del
    /// tipo de nodo se ignora entero.
    pub fn set_channel_config(&mut self, id: NodeId, c: ChannelConfig) {
        let Some(node) = self.node_mut(id) else { return };
        if c.count == 0 || c.count > MAX_CHANNELS {
            return;
        }
        let ok = match node.constraint {
            Constraint::None => true,
            Constraint::Stereo => c.count <= 2 && c.mode != CountMode::Max,
            Constraint::Fixed => c.count == node.config.count && c.mode == node.config.mode,
            Constraint::Destination(max) => c.count <= max,
        };
        if ok {
            node.config = c;
        }
    }

    /// Getter de AudioParam.value.
    pub fn param_value(&self, id: NodeId, param: u32) -> f32 {
        self.node(id).and_then(|n| n.params.get(param as usize)).map_or(0.0, Param::value)
    }

    /// Setter de AudioParam.value (los valores no finitos se ignoran).
    pub fn set_param_value(&mut self, id: NodeId, param: u32, v: f32) {
        let now = self.current_time();
        if let Some(p) = self.param_mut(id, param) {
            p.set_value(v, now);
        }
    }

    /// Sin margen para dos eventos (y la curva) se ignora, como lo que pasa de `MAX_EVENTS`.
    pub fn schedule(&mut self, id: NodeId, param: u32, ev: Automation) -> Result<(), AutomationError> {
        let now = self.current_time();
        let curve = if let Automation::SetCurve { values, .. } = &ev { values.len() * 4 } else { 0 };
        if !self.take(2 * param::EVENT_BYTES + curve) {
            return Ok(());
        }
        match self.param_mut(id, param) {
            Some(p) => p.schedule(ev, now),
            None => Ok(()),
        }
    }

    pub fn cancel(&mut self, id: NodeId, param: u32, time: f64) {
        let now = self.current_time();
        if let Some(p) = self.param_mut(id, param) {
            p.cancel(time.max(now));
        }
    }

    pub fn cancel_and_hold(&mut self, id: NodeId, param: u32, time: f64) {
        let now = self.current_time();
        if let Some(p) = self.param_mut(id, param) {
            p.cancel_and_hold(time.max(now));
        }
    }

    /// Cambia a a-rate o k-rate (los parametros solo k-rate no cambian).
    pub fn set_automation_rate(&mut self, id: NodeId, param: u32, a_rate: bool) {
        if let Some(p) = self.param_mut(id, param)
            && !p.fixed_rate
        {
            p.a_rate = a_rate;
        }
    }

    /// start(); `offset` y `duration` solo cuentan en AudioBufferSourceNode.
    pub fn start(&mut self, id: NodeId, when: f64, offset: f64, duration: Option<f64>) {
        let (rate, now) = (self.rate as f64, self.frame);
        let Some(node) = self.node_mut(id) else { return };
        match &mut node.state {
            State::Constant(s) => s.sched.set_start(when, rate, now),
            State::Oscillator(s) => s.sched.set_start(when, rate, now),
            State::Buffer(s) => {
                if s.sched.start.is_none() {
                    s.offset = if offset.is_finite() { offset.max(0.0) } else { 0.0 };
                    s.duration = duration.filter(|d| !d.is_nan());
                }
                s.sched.set_start(when, rate, now);
            }
            _ => {}
        }
    }

    pub fn stop(&mut self, id: NodeId, when: f64) {
        let (rate, now) = (self.rate as f64, self.frame);
        let Some(node) = self.node_mut(id) else { return };
        match &mut node.state {
            State::Constant(s) => s.sched.set_stop(when, rate, now),
            State::Oscillator(s) => s.sched.set_stop(when, rate, now),
            State::Buffer(s) => s.sched.set_stop(when, rate, now),
            _ => {}
        }
    }

    /// Fuentes que han terminado desde la ultima llamada, en orden.
    pub fn take_ended(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.ended)
    }

    /// Tipo integrado del oscilador (`Custom` se fija con `set_periodic_wave`). False si su tabla
    /// no cabe en el margen.
    pub fn set_oscillator_type(&mut self, id: NodeId, t: OscType) -> bool {
        if t == OscType::Custom || !matches!(self.node(id).map(|n| &n.state), Some(State::Oscillator(_))) {
            return true;
        }
        let Some(w) = self.builtin_wave(t) else { return false };
        self.set_wave(id, w);
        true
    }

    fn set_wave(&mut self, id: NodeId, w: Arc<WaveTable>) {
        if let Some(State::Oscillator(o)) = self.node_mut(id).map(|n| &mut n.state) {
            o.wave = w;
        }
        // Al momento: la tabla de antes puede soltarse y su direccion volver a usarse.
        self.recount(id as usize);
    }

    /// Forma de onda propia (PeriodicWave). Se usan como mucho `MAX_COEFFICIENTS` coeficientes.
    /// Los osciladores con la misma `key` (no 0) comparten la tabla. False si no cabe en el margen.
    pub fn set_periodic_wave(&mut self, id: NodeId, key: u32, real: &[f32], imag: &[f32], normalize: bool) -> bool {
        if !matches!(self.node(id).map(|n| &n.state), Some(State::Oscillator(_))) {
            return true;
        }
        if let Some(w) = self.wave_cache.get(&key).and_then(std::sync::Weak::upgrade).filter(|_| key != 0) {
            self.set_wave(id, w);
            return true;
        }
        if !self.take(WaveTable::bytes_for(real, imag, self.rate)) {
            return false;
        }
        let w = Arc::new(WaveTable::new(real, imag, normalize, self.rate));
        if key != 0 {
            if self.wave_cache.len() >= 64 {
                self.wave_cache.retain(|_, w| w.strong_count() > 0);
            }
            self.wave_cache.insert(key, Arc::downgrade(&w));
        }
        self.set_wave(id, w);
        true
    }

    /// Buffer de un AudioBufferSourceNode (se remuestrea al vuelo si su frecuencia es otra).
    pub fn set_buffer(&mut self, id: NodeId, data: Option<Arc<AudioData>>) {
        if let Some(State::Buffer(b)) = self.node_mut(id).map(|n| &mut n.state) {
            b.buffer = data;
        }
        self.recount(id as usize);
    }

    pub fn set_loop(&mut self, id: NodeId, looping: bool, start: f64, end: f64) {
        if let Some(State::Buffer(b)) = self.node_mut(id).map(|n| &mut n.state) {
            b.looping = looping;
            b.loop_start = if start.is_finite() { start } else { 0.0 };
            b.loop_end = if end.is_finite() { end } else { 0.0 };
        }
    }

    pub fn set_filter_type(&mut self, id: NodeId, t: FilterType) {
        if let Some(State::Biquad(b)) = self.node_mut(id).map(|n| &mut n.state) {
            b.kind = t;
        }
    }

    /// getFrequencyResponse de BiquadFilterNode e IIRFilterNode (con los valores actuales).
    pub fn frequency_response(&self, id: NodeId, freqs: &[f32], mag: &mut [f32], phase: &mut [f32]) {
        let rate = self.rate as f64;
        match self.node(id) {
            Some(Node { state: State::Biquad(b), params, .. }) => b.frequency_response(params, rate, freqs, mag, phase),
            Some(Node { state: State::Iir(f), .. }) => f.frequency_response(rate, freqs, mag, phase),
            _ => {}
        }
    }

    /// False si la curva no cabe en el margen (y se queda la de antes).
    pub fn set_curve(&mut self, id: NodeId, curve: Option<Vec<f32>>) -> bool {
        if !self.take(curve.as_ref().map_or(0, |c| c.capacity() * 4)) {
            return false;
        }
        if let Some(State::Shaper(s)) = self.node_mut(id).map(|n| &mut n.state) {
            s.curve = curve.filter(|c| !c.is_empty());
        }
        true
    }

    pub fn set_oversample(&mut self, id: NodeId, o: Oversample) {
        if let Some(State::Shaper(s)) = self.node_mut(id).map(|n| &mut n.state) {
            s.oversample = o;
        }
    }

    /// False si el nuevo fftSize no cabe en el margen (y no cambia nada).
    pub fn set_analyser(&mut self, id: NodeId, fft_size: u32, min_db: f64, max_db: f64, smoothing: f64) -> bool {
        let Some(State::Analyser(a)) = self.node(id).map(|n| &n.state) else { return true };
        let more = analyser::Analyser::bytes_for(analyser::Analyser::size_for(fft_size)).saturating_sub(a.bytes());
        if !self.take(more) {
            return false;
        }
        if let Some(State::Analyser(a)) = self.node_mut(id).map(|n| &mut n.state) {
            a.configure(fft_size, min_db, max_db, smoothing);
        }
        true
    }

    pub fn analyser_float_frequency(&mut self, id: NodeId, out: &mut [f32]) {
        let frame = self.frame;
        if let Some(State::Analyser(a)) = self.node_mut(id).map(|n| &mut n.state) {
            a.float_frequency(frame, out);
        }
    }

    pub fn analyser_byte_frequency(&mut self, id: NodeId, out: &mut [u8]) {
        let frame = self.frame;
        if let Some(State::Analyser(a)) = self.node_mut(id).map(|n| &mut n.state) {
            a.byte_frequency(frame, out);
        }
    }

    pub fn analyser_float_time(&self, id: NodeId, out: &mut [f32]) {
        if let Some(State::Analyser(a)) = self.node(id).map(|n| &n.state) {
            a.float_time(out);
        }
    }

    pub fn analyser_byte_time(&self, id: NodeId, out: &mut [u8]) {
        if let Some(State::Analyser(a)) = self.node(id).map(|n| &n.state) {
            a.byte_time(out);
        }
    }

    /// Respuesta al impulso del ConvolverNode (1, 2 o 4 canales; se remuestrea si hace falta).
    pub fn set_convolver(&mut self, id: NodeId, data: Option<Arc<AudioData>>, normalize: bool) {
        if matches!(self.node(id).map(|n| &n.state), Some(State::Convolver(_))) {
            let setup = self.prepare_convolver(data, normalize);
            self.install_convolver(id, setup);
        }
    }

    /// Lo caro de `set_convolver` (remuestreo y particiones), sin tocar el grafo.
    pub fn prepare_convolver(&self, data: Option<Arc<AudioData>>, normalize: bool) -> ConvolverSetup {
        let mut c = Box::new(convolver::Convolver::new());
        match data {
            Some(d) if d.sample_rate != self.rate => c.set(Some(&resample(&d, self.rate)), normalize),
            Some(d) => c.set(Some(&d), normalize),
            None => {}
        }
        ConvolverSetup(c)
    }

    /// Pone en el ConvolverNode `id` una respuesta preparada a la frecuencia de este grafo.
    pub fn install_convolver(&mut self, id: NodeId, setup: ConvolverSetup) {
        if let Some(State::Convolver(c)) = self.node_mut(id).map(|n| &mut n.state) {
            *c = setup.0;
        }
    }

    pub fn set_panner(&mut self, id: NodeId, s: PannerSettings) {
        if let Some(State::Panner(p)) = self.node_mut(id).map(|n| &mut n.state) {
            **p = s;
        }
    }

    /// Memoria propia del grafo (bytes): nodos (con sus buses, parametros y eventos, lineas de
    /// retardo, convolvers, analizadores, curvas), muestras de las fuentes y formas de onda (cada
    /// una una vez). Lo que se cuenta contra el tope de memoria de la pagina. Cuesta lo que hayan
    /// cambiado los nodos desde la anterior (todos, tras calcular).
    pub fn native_bytes(&mut self) -> usize {
        if self.all_stale {
            self.stale.clear();
            self.all_stale = false;
            for i in 0..self.nodes.len() {
                self.recount(i);
            }
        } else {
            for id in std::mem::take(&mut self.stale) {
                self.recount(id as usize);
            }
        }
        let builtin: usize = self.waves.iter().flatten().map(|w| w.bytes()).sum();
        let fixed = std::mem::size_of::<Graph>()
            + self.out.iter().map(|o| o.capacity() * 4).sum::<usize>()
            + (self.order.capacity() + self.ended.capacity()) * 4
            + self.muted.capacity()
            + (self.own.capacity() + self.shared_of.capacity()) * 8;
        self.own_total + self.shared_total + builtin + fixed
    }

    // ---- dos grafos con las mismas llamadas ----
    // Un `AudioContext` lleva un grafo que responde a los scripts al momento y no se calcula, y otro,
    // el que suena, que recibe despues las mismas llamadas. Lo caro se calcula una sola vez.

    /// Como `native_bytes`, sin lo que puede compartir con otro grafo (muestras y formas de onda).
    pub fn own_bytes(&mut self) -> usize {
        let all = self.native_bytes();
        let waves: usize = self.waves.iter().flatten().map(|w| w.bytes()).sum();
        all.saturating_sub(self.shared_total + waves)
    }

    pub fn node_count(&self) -> u32 {
        self.nodes.len() as u32
    }

    /// Adelanta el reloj de un grafo que no se calcula: es con el que se recortan los tiempos
    /// pasados. No retrocede.
    pub fn set_frame(&mut self, frame: u64) {
        self.frame = self.frame.max(frame);
    }

    /// Olvida los eventos de automatizacion del parametro que ya no influyen (lo que hace el
    /// calculo en un grafo que se calcula).
    pub fn prune_param(&mut self, id: NodeId, param: u32) {
        let now = self.current_time();
        if let Some(p) = self.param_mut(id, param) {
            p.forget_before(now);
        }
    }

    /// Las formas de onda integradas ya calculadas.
    pub fn builtin_waves(&self) -> BuiltinWaves {
        BuiltinWaves(self.waves.clone())
    }

    /// Toma las de un grafo de la misma frecuencia, sin volver a calcularlas.
    pub fn share_builtin_waves(&mut self, from: BuiltinWaves) {
        for (mine, theirs) in self.waves.iter_mut().zip(from.0) {
            if mine.is_none() {
                *mine = theirs;
            }
        }
    }

    /// Tabla del oscilador `id`.
    pub fn oscillator_wave(&self, id: NodeId) -> Option<Wave> {
        match self.node(id).map(|n| &n.state) {
            Some(State::Oscillator(o)) => Some(Wave(o.wave.clone())),
            _ => None,
        }
    }

    /// Pone al oscilador `id` una tabla ya calculada.
    pub fn set_oscillator_wave(&mut self, id: NodeId, wave: Wave) {
        if matches!(self.node(id).map(|n| &n.state), Some(State::Oscillator(_))) {
            self.set_wave(id, wave.0);
        }
    }

    /// Atributo `reduction` (dB) del ultimo cuanto.
    pub fn compressor_reduction(&self, id: NodeId) -> f32 {
        match self.node(id).map(|n| &n.state) {
            Some(State::Compressor(c)) => c.reduction,
            _ => 0.0,
        }
    }

    // ---- ScriptProcessor ----

    fn script(&self, id: NodeId) -> Option<&script::Script> {
        match self.node(id).map(|n| &n.state) {
            Some(State::Script(s)) => Some(s),
            _ => None,
        }
    }

    fn script_mut(&mut self, id: NodeId) -> Option<&mut script::Script> {
        match self.nodes.get_mut(id as usize).map(|n| &mut n.state) {
            Some(State::Script(s)) => Some(s),
            _ => None,
        }
    }

    /// Algun bloque lleno espera a su script.
    pub fn has_script_blocks(&self) -> bool {
        self.scripts.iter().any(|&id| self.script(id).is_some_and(|s| s.oldest().is_some()))
    }

    /// El bloque lleno mas antiguo.
    pub fn take_script_block(&mut self) -> Option<ScriptBlock> {
        let (_, id) = self.scripts.iter().filter_map(|&id| Some((self.script(id)?.oldest()?, id))).min()?;
        self.script_mut(id)?.take(id)
    }

    /// La salida que escribio el script para su bloque mas antiguo sin respuesta.
    pub fn script_output(&mut self, id: NodeId, channels: Vec<Vec<f32>>) {
        if let Some(s) = self.script_mut(id) {
            s.answer(channels);
        }
    }

    /// El cuanto siguiente haria sonar un bloque cuya respuesta no ha llegado.
    pub fn awaits_script(&self) -> bool {
        self.scripts.iter().any(|&id| self.script(id).is_some_and(script::Script::awaits))
    }

    /// Procesa un cuanto y devuelve los canales del destino (QUANTUM muestras cada uno).
    pub fn render_quantum(&mut self) -> &[Vec<f32>] {
        if self.dirty || self.order.len() != self.nodes.len() {
            let o = graph::compute_order(&self.nodes, Graph::LISTENER);
            self.order = o.order;
            self.muted = o.muted;
            self.dirty = false;
            if !self.scripts.is_empty() {
                graph::mark_pulled(&mut self.nodes);
            }
        }
        let mut q = Quantum { frame: self.frame, rate: self.rate as f64, listener: &mut self.listener, out: &mut self.out, work: 0 };
        let (order, nodes, ended, muted) = (&self.order, &mut self.nodes, &mut self.ended, &self.muted);
        // Lo que crezcan los buses y las lineas de retardo sale del margen.
        let ((), left) = mix::with_growth(self.headroom, || {
            for &id in order {
                let m = muted.get(id as usize).copied().unwrap_or(false);
                if graph::process_node(nodes, id as usize, m, &mut q) {
                    ended.push(id);
                }
            }
        });
        self.headroom = left;
        self.work += q.work;
        self.all_stale = true;
        self.frame += QUANTUM as u64;
        &self.out
    }
}
