//! El sonido de un `MediaStream` entra en un grafo por un `MediaStreamAudioSourceNode` y sale por
//! un `MediaStreamAudioDestinationNode`, que da otro `MediaStream` (su API, en `stream.js`). Las
//! pistas son de `rsm-webapi-capture`: se llega a ellas por `areas`.

use crate::audio::{self, Prim, State};
use crate::cx::{Cx, Res};
use crate::exc::dom_err;
use rsm_js::{CallInfo, Runtime, Value};
use rsm_webapi_host::capture::{AudioFeed, StreamAudio};
use rsm_webaudio::{Graph, NodeId, StreamInput, StreamOutput};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Los tipos de nodo de `stream.js` para la primitiva `node` empiezan aqui.
pub(crate) const FIRST_KIND: u32 = 100;
const SOURCE: u32 = FIRST_KIND;
const DESTINATION: u32 = FIRST_KIND + 1;

/// Tramas que guarda un flujo de salida para quien aun no las ha leido.
const TAP_FRAMES: usize = 1 << 14;

/// El lector de una pista, como entrada de un grafo.
struct Input(Arc<dyn AudioFeed>);

impl StreamInput for Input {
    fn rate(&self) -> u32 {
        self.0.rate()
    }
    fn read(&mut self, out: &mut Vec<f32>, max: usize) -> usize {
        self.0.read(out, max)
    }
}

/// La entrada y la salida del grafo de los scripts de un contexto en tiempo real, que no se
/// calcula: el sonido pasa por el que suena.
struct Unheard;

impl StreamInput for Unheard {
    fn rate(&self) -> u32 {
        0
    }
    fn read(&mut self, _: &mut Vec<f32>, _: usize) -> usize {
        0
    }
}

impl StreamOutput for Unheard {
    fn bytes(&self) -> usize {
        TAP_FRAMES * std::mem::size_of::<[f32; 2]>()
    }
    fn write(&mut self, _: &[f32], _: &[f32]) {}
}

#[derive(Debug, Default)]
struct Ring {
    /// Vacio hasta que alguien escucha.
    frames: Vec<[f32; 2]>,
    written: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Donde escribe el nodo destino.
struct Tap(Arc<Mutex<Ring>>);

impl StreamOutput for Tap {
    fn bytes(&self) -> usize {
        TAP_FRAMES * std::mem::size_of::<[f32; 2]>()
    }
    fn write(&mut self, left: &[f32], right: &[f32]) {
        let mut ring = lock(&self.0);
        let size = ring.frames.len() as u64;
        for (l, r) in left.iter().zip(right) {
            if size != 0 {
                let at = (ring.written % size) as usize;
                ring.frames[at] = [*l, *r];
            }
            ring.written += 1;
        }
    }
}

/// Un lector de lo que escribe un nodo destino.
#[derive(Debug)]
struct Listener {
    ring: Arc<Mutex<Ring>>,
    rate: u32,
    /// Siguiente trama que leer.
    at: Mutex<u64>,
}

impl AudioFeed for Listener {
    fn rate(&self) -> u32 {
        self.rate
    }
    fn read(&self, out: &mut Vec<f32>, max: usize) -> usize {
        let ring = lock(&self.ring);
        let mut at = lock(&self.at);
        let size = ring.frames.len() as u64;
        if size == 0 {
            return 0;
        }
        *at = (*at).max(ring.written.saturating_sub(size));
        let n = (ring.written - *at).min(max as u64);
        for i in *at..*at + n {
            out.extend_from_slice(&ring.frames[(i % size) as usize]);
        }
        *at += n;
        n as usize
    }
    fn reader(&self) -> Arc<dyn AudioFeed> {
        let mut ring = lock(&self.ring);
        if ring.frames.is_empty() {
            ring.frames = vec![[0.0; 2]; TAP_FRAMES];
        }
        Arc::new(Listener { ring: self.ring.clone(), rate: self.rate, at: Mutex::new(ring.written) })
    }
}

/// Anade un nodo al grafo de los scripts del contexto `id` y, en tiempo real, al que suena.
fn add(
    cx: &Cx,
    rt: &mut Runtime,
    st: &RefCell<State>,
    id: Value,
    script: impl FnOnce(&mut Graph) -> Option<NodeId>,
    sound: impl FnOnce(&mut Graph) + Send + 'static,
) -> Res<Value> {
    let made = audio::with_room(st, id, |x| {
        let node = script(&mut x.graph);
        if node.is_some()
            && let Some(r) = &mut x.live
        {
            r.push(move |s| sound(&mut s.graph));
        }
        (node, x.graph.is_full())
    });
    match made {
        Some((Some(node), _)) => Ok(Value::number(f64::from(node))),
        Some((None, false)) => Err(audio::no_memory(cx, rt)),
        _ => Ok(Value::number(-1.0)),
    }
}

/// La primitiva `node` para los tipos de aqui. `c`: contexto, tipo y, segun el tipo, el
/// `MediaStream` que entra o la lista donde dejar el que sale.
pub(crate) fn node(cx: &Rc<Cx>, rt: &mut Runtime, c: &CallInfo, st: &RefCell<State>) -> Res<Value> {
    let areas = rsm_webapi_core::areas::areas();
    let (context, what) = (c.arg(0), c.arg(2));
    match audio::u(c.arg(1)) {
        SOURCE => {
            let StreamAudio::Track { feed, audible, .. } = (areas.stream_audio)(cx, rt, what)? else { return Ok(Value::number(-1.0)) };
            // La pista ya acabada no da nada.
            let input: Box<dyn StreamInput> = match feed {
                Some(feed) => Box::new(Input(feed.reader())),
                None => Box::new(Unheard),
            };
            let heard = audible.clone();
            add(
                cx,
                rt,
                st,
                context,
                |g| g.create_stream_source(Box::new(Unheard), heard),
                move |g| {
                    g.create_stream_source(input, audible);
                },
            )
        }
        DESTINATION => {
            let rate = audio::with(st, context, |x| x.graph.sample_rate()).unwrap_or(0.0).round() as u32;
            let ring = Arc::new(Mutex::new(Ring::default()));
            let listener = Arc::new(Listener { ring: ring.clone(), rate, at: Mutex::new(0) });
            let Some(stream) = (areas.stream_from_audio)(cx, rt, listener, "MediaStreamAudioDestinationNode")? else {
                return Err(dom_err(
                    cx,
                    rt,
                    "NotSupportedError",
                    "Failed to execute 'createMediaStreamDestination' on 'AudioContext': MediaStream is not supported.",
                ));
            };
            rt.define_property(what, "0", stream, true).map_err(|e| cx.jerr(e))?;
            let tap = Tap(ring);
            add(
                cx,
                rt,
                st,
                context,
                |g| g.create_stream_sink(Box::new(Unheard)),
                move |g| {
                    g.create_stream_sink(Box::new(tap));
                },
            )
        }
        _ => Ok(Value::number(-1.0)),
    }
}

/// Hace sonar el audio de `stream`, para un elemento multimedia: un objeto con `run(si)`,
/// `volume(v)` y `close()`. `None` si no es un flujo con audio o no caben mas contextos.
pub fn play(cx: &Cx, rt: &mut Runtime, stream: Value) -> Res<Option<Value>> {
    if !matches!((rsm_webapi_core::areas::areas().stream_audio)(cx, rt, stream)?, StreamAudio::Track { .. }) {
        return Ok(None);
    }
    let Some(f) = audio::player(cx, rt)? else { return Ok(None) };
    let made = crate::bind::call(cx, rt, f, Value::UNDEFINED, &[stream])?;
    Ok(made.is_object().then_some(made))
}

/// `streamCheck(valor)`: 0 si no es un `MediaStream`, 1 si no tiene pista de audio y 2 si vale.
pub(crate) fn prims() -> Vec<(&'static str, u32, Prim)> {
    vec![(
        "streamCheck",
        1,
        Box::new(|cx, rt, c, _| {
            let found = (rsm_webapi_core::areas::areas().stream_audio)(cx, rt, c.arg(0))?;
            Ok(Value::number(match found {
                StreamAudio::NotAStream => 0.0,
                StreamAudio::NoAudioTrack => 1.0,
                StreamAudio::Track { .. } => 2.0,
            }))
        }),
    )]
}
