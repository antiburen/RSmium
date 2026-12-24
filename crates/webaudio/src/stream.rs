//! Los nodos por los que el sonido de un `MediaStream` entra en el grafo y sale de el. El grafo no
//! sabe de donde viene ni adonde va: lee de un [`StreamInput`] y escribe en un [`StreamOutput`].

use crate::graph::{Node, State};
use crate::mix::Bus;
use crate::{ChannelConfig, CountMode, Graph, Interpretation, NodeId, QUANTUM};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Sonido estereo que llega de fuera.
pub trait StreamInput: Send {
    /// Tramas por segundo de lo que da `read`; 0 si aun no se sabe.
    fn rate(&self) -> u32;
    /// Anade a `out` hasta `max` tramas intercaladas (izquierda, derecha) sin leer y devuelve
    /// cuantas. No espera.
    fn read(&mut self, out: &mut Vec<f32>, max: usize) -> usize;
}

/// Adonde va el sonido que sale del grafo.
pub trait StreamOutput: Send {
    /// Lo que ocupa lo que guarda.
    fn bytes(&self) -> usize;
    /// Un cuanto de los dos canales.
    fn write(&mut self, left: &[f32], right: &[f32]);
}

/// Lo que se espera tener antes de empezar a sonar (segundos): quien produce lo hace a rafagas.
const PRIME: f64 = 0.02;
/// Tramas guardadas sin sonar como mucho (unas decimas de segundo); lo mas viejo se tira.
const MAX_QUEUE: usize = 1 << 14;

pub(crate) struct Source {
    input: Box<dyn StreamInput>,
    /// Con la pista apagada o acabada no suena.
    audible: Arc<AtomicBool>,
    queue: VecDeque<[f32; 2]>,
    /// Posicion en `queue` de la siguiente trama que sale (con otra frecuencia cae entre dos).
    pos: f64,
    playing: bool,
    scratch: Vec<f32>,
}

impl Source {
    pub(crate) fn own_bytes(&self) -> usize {
        std::mem::size_of::<Source>() + MAX_QUEUE * 2 * std::mem::size_of::<[f32; 2]>()
    }

    pub(crate) fn process(&mut self, rate: f64, out: &mut Bus) {
        out.silence(2);
        self.scratch.clear();
        self.input.read(&mut self.scratch, MAX_QUEUE);
        if !self.audible.load(Ordering::Relaxed) {
            // Se lee igual: al volver no suena lo atrasado.
            self.queue.clear();
            (self.pos, self.playing) = (0.0, false);
            return;
        }
        self.queue.extend(self.scratch.as_chunks::<2>().0.iter().take(MAX_QUEUE));
        if self.queue.len() > MAX_QUEUE {
            self.queue.drain(..self.queue.len() - MAX_QUEUE);
        }
        let from = f64::from(self.input.rate());
        if from <= 0.0 {
            return;
        }
        let step = from / rate;
        if !self.playing {
            let need = (from * PRIME).max(QUANTUM as f64 * step + 1.0);
            if (self.queue.len() as f64) < need.min(MAX_QUEUE as f64) {
                return;
            }
            self.playing = true;
        }
        for i in 0..QUANTUM {
            let k = self.pos as usize;
            let Some(&a) = self.queue.get(k) else {
                self.playing = false;
                break;
            };
            let b = self.queue.get(k + 1).copied().unwrap_or(a);
            let t = (self.pos - k as f64) as f32;
            for c in 0..2 {
                out.ch_mut(c)[i] = a[c] + (b[c] - a[c]) * t;
            }
            self.pos += step;
        }
        let used = (self.pos as usize).min(self.queue.len());
        self.queue.drain(..used);
        self.pos = if self.queue.is_empty() { 0.0 } else { self.pos - used as f64 };
    }
}

pub(crate) struct Sink {
    output: Box<dyn StreamOutput>,
}

impl Sink {
    pub(crate) fn own_bytes(&self) -> usize {
        std::mem::size_of::<Sink>() + self.output.bytes()
    }

    pub(crate) fn process(&mut self, input: &Bus) {
        let right = usize::from(input.channels() > 1);
        self.output.write(input.ch(0), input.ch(right));
    }
}

impl Graph {
    /// El nodo de un `MediaStreamAudioSourceNode`: sin entradas y una salida estereo.
    pub fn create_stream_source(&mut self, input: Box<dyn StreamInput>, audible: Arc<AtomicBool>) -> Option<NodeId> {
        let source = Source { input, audible, queue: VecDeque::new(), pos: 0.0, playing: false, scratch: Vec::new() };
        let config = ChannelConfig { count: 2, mode: CountMode::Max, interpretation: Interpretation::Speakers };
        self.add(Node::new(State::StreamSource(Box::new(source)), 0, 1, Vec::new(), config))
    }

    /// El nodo de un `MediaStreamAudioDestinationNode`: una entrada, estereo, y ninguna salida.
    pub fn create_stream_sink(&mut self, output: Box<dyn StreamOutput>) -> Option<NodeId> {
        let config = ChannelConfig { count: 2, mode: CountMode::Explicit, interpretation: Interpretation::Speakers };
        self.add(Node::new(State::StreamSink(Box::new(Sink { output })), 1, 0, Vec::new(), config))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeKind, StreamInput};
    use std::sync::Mutex;

    /// Una rampa (1, 2, 3...) en el canal izquierdo y su opuesta en el derecho, `chunk` tramas por
    /// lectura.
    struct Ramp {
        rate: u32,
        next: f32,
        chunk: usize,
    }

    impl StreamInput for Ramp {
        fn rate(&self) -> u32 {
            self.rate
        }
        fn read(&mut self, out: &mut Vec<f32>, max: usize) -> usize {
            let n = self.chunk.min(max);
            for _ in 0..n {
                self.next += 1.0;
                out.extend_from_slice(&[self.next, -self.next]);
            }
            n
        }
    }

    fn playing(rate: u32, chunk: usize) -> (Graph, Arc<AtomicBool>) {
        let mut g = Graph::new(48_000.0, 2);
        let audible = Arc::new(AtomicBool::new(true));
        let source = g.create_stream_source(Box::new(Ramp { rate, next: 0.0, chunk }), audible.clone()).unwrap();
        assert!(g.connect(source, 0, Graph::DESTINATION, 0));
        (g, audible)
    }

    fn render(g: &mut Graph, quanta: usize) -> [Vec<f32>; 2] {
        let mut all = [Vec::new(), Vec::new()];
        for _ in 0..quanta {
            let out = g.render_quantum();
            all[0].extend_from_slice(&out[0]);
            all[1].extend_from_slice(&out[1]);
        }
        all
    }

    #[test]
    fn a_stream_starts_after_a_short_wait_and_keeps_its_frames_in_order() {
        let (mut g, _) = playing(48_000, QUANTUM);
        let [left, right] = render(&mut g, 20);
        let start = left.iter().position(|&x| x != 0.0).unwrap();
        // 20 ms son 960 tramas: el octavo cuanto es el primero que las tiene.
        assert_eq!(start, 7 * QUANTUM);
        for (i, (l, r)) in left[start..].iter().zip(&right[start..]).enumerate() {
            assert_eq!((*l, *r), (i as f32 + 1.0, -(i as f32 + 1.0)));
        }
    }

    #[test]
    fn another_rate_is_resampled() {
        let (mut g, _) = playing(24_000, QUANTUM);
        let [left, _] = render(&mut g, 40);
        let start = left.iter().position(|&x| x != 0.0).unwrap();
        assert_eq!(&left[start..start + 5], &[1.0, 1.5, 2.0, 2.5, 3.0]);
    }

    #[test]
    fn silent_while_not_audible_and_without_the_late_frames_afterwards() {
        let (mut g, audible) = playing(48_000, QUANTUM);
        render(&mut g, 16);
        audible.store(false, Ordering::Relaxed);
        let [left, _] = render(&mut g, 10);
        assert!(left.iter().all(|&x| x == 0.0));
        audible.store(true, Ordering::Relaxed);
        let [left, _] = render(&mut g, 16);
        // Lo que llego mientras no sonaba (26 cuantos en total) no sale.
        let first = *left.iter().find(|&&x| x != 0.0).unwrap();
        assert!(first > (26 * QUANTUM) as f32, "{first}");
    }

    #[test]
    fn a_producer_that_runs_ahead_does_not_pile_up() {
        let (mut g, _) = playing(48_000, MAX_QUEUE);
        let [left, _] = render(&mut g, 4);
        // Cada cuanto se queda con lo ultimo: lo que suena va como mucho `MAX_QUEUE` por detras.
        let last = left[left.len() - 1];
        assert!(last > (3 * MAX_QUEUE) as f32, "{last}");
    }

    /// Guarda lo escrito.
    struct Keep(Arc<Mutex<Vec<(f32, f32)>>>);

    impl StreamOutput for Keep {
        fn bytes(&self) -> usize {
            0
        }
        fn write(&mut self, left: &[f32], right: &[f32]) {
            self.0.lock().unwrap().extend(left.iter().copied().zip(right.iter().copied()));
        }
    }

    #[test]
    fn a_sink_gets_what_reaches_it_in_stereo_without_reaching_the_destination() {
        let mut g = Graph::new(48_000.0, 2);
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sink = g.create_stream_sink(Box::new(Keep(heard.clone()))).unwrap();
        let source = g.create(NodeKind::ConstantSource).unwrap();
        assert!(g.connect(source, 0, sink, 0));
        g.start(source, 0.0, 0.0, None);
        let out = g.render_quantum();
        assert!(out.iter().all(|c| c.iter().all(|&x| x == 0.0)));
        // La fuente mono sale por los dos canales.
        assert_eq!(*heard.lock().unwrap(), vec![(1.0, 1.0); QUANTUM]);
    }
}
