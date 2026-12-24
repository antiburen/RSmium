//! Nodos del grafo, orden de procesado (Tarjan iterativo) y render de un cuanto.

use crate::analyser::Analyser;
use crate::compressor::Compressor;
use crate::convolver::Convolver;
use crate::effects::{Delay, ListenerBlock, Shaper, panner, stereo_panner};
use crate::filter::{Biquad, Iir};
use crate::mix::{Bus, add_mono, mix_into};
use crate::param::{Conn, Param};
use crate::script::Script;
use crate::source::{BufferSource, Constant, Oscillator};
use crate::stream::{Sink, Source};
use crate::{ChannelConfig, CountMode, Interpretation, NodeId, PannerSettings, QUANTUM};

/// Estado propio de cada tipo de nodo.
pub(crate) enum State {
    Destination,
    Listener,
    Gain,
    Constant(Constant),
    Oscillator(Box<Oscillator>),
    Buffer(Box<BufferSource>),
    Analyser(Box<Analyser>),
    Delay(Box<Delay>),
    StereoPanner,
    Biquad(Box<Biquad>),
    Iir(Box<Iir>),
    Shaper(Box<Shaper>),
    Splitter,
    Merger,
    Compressor(Box<Compressor>),
    Panner(Box<PannerSettings>),
    Convolver(Box<Convolver>),
    Script(Box<Script>),
    StreamSource(Box<Source>),
    StreamSink(Box<Sink>),
    Silent { channels: u32 },
}

/// Restricciones de channelCount/channelCountMode de cada tipo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Constraint {
    None,
    /// StereoPanner, Panner, Convolver, DynamicsCompressor: como mucho 2 canales y sin "max".
    Stereo,
    /// Splitter y Merger: numero y modo fijos (solo cambia la interpretacion).
    Fixed,
    /// Destino: hasta el maximo de canales del dispositivo.
    Destination(u32),
}

pub(crate) struct Node {
    pub state: State,
    pub inputs: Vec<Vec<Conn>>,
    pub outputs: Vec<Bus>,
    pub in_bus: Vec<Bus>,
    pub params: Vec<Param>,
    pub config: ChannelConfig,
    pub constraint: Constraint,
}

impl Node {
    /// Bytes propios del nodo (sin lo compartido por `Arc`: muestras de buffers y formas de onda).
    pub(crate) fn own_bytes(&self) -> usize {
        use std::mem::size_of;
        let conns: usize = self.inputs.iter().map(|v| size_of::<Vec<Conn>>() + v.capacity() * size_of::<Conn>()).sum();
        let buses: usize = self.outputs.iter().chain(&self.in_bus).map(Bus::bytes).sum();
        let params: usize = self.params.iter().map(|p| size_of::<Param>() + p.heap_bytes()).sum();
        let state = match &self.state {
            State::Analyser(a) => a.bytes(),
            State::Delay(d) => d.bytes(),
            State::Shaper(s) => s.bytes(),
            State::Convolver(c) => c.bytes(),
            State::Compressor(c) => c.bytes(),
            State::Biquad(b) => b.bytes(),
            State::Iir(f) => f.bytes(),
            State::Panner(_) => size_of::<PannerSettings>(),
            State::Buffer(_) => size_of::<BufferSource>(),
            State::Oscillator(_) => size_of::<Oscillator>(),
            State::Script(s) => s.own_bytes(),
            State::StreamSource(s) => s.own_bytes(),
            State::StreamSink(s) => s.own_bytes(),
            _ => 0,
        };
        size_of::<Node>() + conns + buses + params + state
    }

    /// Lo compartido que usa el nodo: (direccion, bytes).
    pub(crate) fn shared(&self) -> Option<(usize, usize)> {
        match &self.state {
            State::Buffer(b) => b.buffer.as_ref().map(|d| (std::sync::Arc::as_ptr(d) as usize, d.bytes())),
            State::Oscillator(o) => Some((std::sync::Arc::as_ptr(&o.wave) as usize, o.wave.bytes())),
            _ => None,
        }
    }

    pub(crate) fn new(state: State, inputs: u32, outputs: u32, params: Vec<Param>, config: ChannelConfig) -> Node {
        Node {
            state,
            inputs: vec![Vec::new(); inputs as usize],
            outputs: (0..outputs).map(|_| Bus::new()).collect(),
            in_bus: (0..inputs).map(|_| Bus::new()).collect(),
            params,
            config,
            constraint: Constraint::None,
        }
    }
}

/// Componentes fuertemente conexas (Tarjan sin recursion). Devuelve el componente de cada nodo y
/// los componentes en el orden en que se cierran (orden topologico inverso).
fn tarjan(n: usize, start: &[usize], adj: &[u32]) -> (Vec<u32>, Vec<Vec<u32>>) {
    const UNSEEN: u32 = u32::MAX;
    let mut index = vec![UNSEEN; n];
    let mut low = vec![0u32; n];
    let mut on_stack = vec![false; n];
    let mut comp = vec![0u32; n];
    let mut stack: Vec<u32> = Vec::new();
    let mut comps: Vec<Vec<u32>> = Vec::new();
    let mut call: Vec<(u32, usize)> = Vec::new();
    let mut next = 0u32;
    for root in 0..n {
        if index[root] != UNSEEN {
            continue;
        }
        call.push((root as u32, start[root]));
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root as u32);
        on_stack[root] = true;
        while let Some(top) = call.last_mut() {
            let v = top.0 as usize;
            if top.1 < start[v + 1] {
                let w = adj[top.1] as usize;
                top.1 += 1;
                if index[w] == UNSEEN {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w as u32);
                    on_stack[w] = true;
                    call.push((w as u32, start[w]));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            call.pop();
            if let Some(&(p, _)) = call.last() {
                let p = p as usize;
                low[p] = low[p].min(low[v]);
            }
            if low[v] == index[v] {
                let id = comps.len() as u32;
                let mut c = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w as usize] = false;
                    comp[w as usize] = id;
                    c.push(w);
                    if w as usize == v {
                        break;
                    }
                }
                comps.push(c);
            }
        }
    }
    (comp, comps)
}

fn csr(n: usize, edges: &[(u32, u32)]) -> (Vec<usize>, Vec<u32>) {
    let mut start = vec![0usize; n + 1];
    for &(u, _) in edges {
        start[u as usize + 1] += 1;
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut adj = vec![0u32; edges.len()];
    for &(u, v) in edges {
        adj[fill[u as usize]] = v;
        fill[u as usize] += 1;
    }
    (start, adj)
}

/// Orden de procesado y nodos silenciados.
pub(crate) struct Order {
    pub order: Vec<NodeId>,
    pub muted: Vec<bool>,
}

/// Calcula el orden: las aristas que entran en un DelayNode desde su propio ciclo leen la salida del
/// cuanto anterior y no cuentan; los ciclos que quedan (sin DelayNode) se silencian.
pub(crate) fn compute_order(nodes: &[Node], listener: NodeId) -> Order {
    let n = nodes.len();
    let mut edges = Vec::new();
    for (id, node) in nodes.iter().enumerate() {
        for c in node.inputs.iter().flatten() {
            if (c.src as usize) < n {
                edges.push((c.src, id as u32));
            }
        }
        for p in &node.params {
            for c in &p.inputs {
                if (c.src as usize) < n {
                    edges.push((c.src, id as u32));
                }
            }
        }
        if matches!(node.state, State::Panner(_)) && (listener as usize) < n {
            edges.push((listener, id as u32));
        }
    }
    let (start, adj) = csr(n, &edges);
    let (comp, _) = tarjan(n, &start, &adj);
    edges.retain(|&(u, v)| !(comp[u as usize] == comp[v as usize] && matches!(nodes[v as usize].state, State::Delay(_))));
    let (start, adj) = csr(n, &edges);
    let (_, comps) = tarjan(n, &start, &adj);
    let mut muted = vec![false; n];
    for &(u, v) in &edges {
        if u == v {
            muted[u as usize] = true;
        }
    }
    for c in &comps {
        if c.len() > 1 {
            for &v in c {
                muted[v as usize] = true;
            }
        }
    }
    let order = comps.iter().rev().flatten().copied().collect();
    Order { order, muted }
}

/// Marca los `ScriptProcessor` cuya salida llega al destino o a un analizador sin salidas
/// conectadas (los que Chrome recorre).
pub(crate) fn mark_pulled(nodes: &mut [Node]) {
    let n = nodes.len();
    let mut used = vec![false; n];
    for c in nodes.iter().flat_map(|x| x.inputs.iter().flatten().chain(x.params.iter().flat_map(|p| &p.inputs))) {
        if let Some(u) = used.get_mut(c.src as usize) {
            *u = true;
        }
    }
    let mut reached = vec![false; n];
    let mut next: Vec<usize> = (0..n)
        .filter(|&i| matches!(nodes[i].state, State::Destination | State::StreamSink(_)) || (matches!(nodes[i].state, State::Analyser(_)) && !used[i]))
        .collect();
    for &i in &next {
        reached[i] = true;
    }
    while let Some(v) = next.pop() {
        let node = &nodes[v];
        for c in node.inputs.iter().flatten().chain(node.params.iter().flat_map(|p| &p.inputs)) {
            let u = c.src as usize;
            if u < n && !reached[u] {
                reached[u] = true;
                next.push(u);
            }
        }
    }
    for (node, r) in nodes.iter_mut().zip(reached) {
        if let State::Script(s) = &mut node.state {
            s.pulled = r;
        }
    }
}

/// Mezcla las conexiones de una entrada segun la configuracion de canales del nodo.
/// Mezcla las conexiones `conns` en `bus`. Devuelve si hay alguna y el trabajo (una unidad por
/// muestra de cada canal que se mezcla).
fn mix_input(nodes: &[Node], conns: &[Conn], cfg: ChannelConfig, bus: &mut Bus) -> (bool, usize) {
    let count = cfg.count.max(1) as usize;
    let output = |c: &Conn| nodes.get(c.src as usize).and_then(|n| n.outputs.get(c.output as usize));
    let max = conns.iter().filter_map(|c| output(c).map(Bus::channels)).max().unwrap_or(1);
    let n = match cfg.mode {
        CountMode::Max => max,
        CountMode::ClampedMax => max.min(count),
        CountMode::Explicit => count,
    };
    bus.silence(n);
    let speakers = cfg.interpretation == Interpretation::Speakers;
    let mut work = 0;
    for c in conns {
        if let Some(src) = output(c) {
            mix_into(bus, src, speakers);
            work += n.max(src.channels()) * QUANTUM;
        }
    }
    (!conns.is_empty(), work)
}

/// Contexto de un cuanto.
pub(crate) struct Quantum<'a> {
    pub frame: u64,
    pub rate: f64,
    pub listener: &'a mut ListenerBlock,
    pub out: &'a mut Vec<Vec<f32>>,
    /// Trabajo hecho (ver `Graph::work`).
    pub work: u64,
}

/// Procesa el nodo `id`. Devuelve si una fuente ha terminado en este cuanto.
pub(crate) fn process_node(nodes: &mut [Node], id: usize, muted: bool, q: &mut Quantum) -> bool {
    if muted {
        for o in nodes[id].outputs.iter_mut() {
            o.silence(1);
        }
        q.work += QUANTUM as u64;
        return false;
    }
    // Entradas: se saca el bus del nodo para leer las salidas de los demas sin conflicto de prestamos.
    let mut in_bus = std::mem::take(&mut nodes[id].in_bus);
    let mut connected = [false; 1];
    {
        let node = &nodes[id];
        for (i, b) in in_bus.iter_mut().enumerate() {
            let (c, w) = mix_input(nodes, &node.inputs[i], node.config, b);
            q.work += w as u64;
            if i == 0 {
                connected[0] = c;
            }
        }
    }
    nodes[id].in_bus = in_bus;
    // Parametros: valor intrinseco mas la suma (en mono) de lo conectado.
    let mut params = std::mem::take(&mut nodes[id].params);
    for p in params.iter_mut() {
        p.compute(q.frame, q.rate);
        if p.inputs.is_empty() {
            p.finish(None);
        } else {
            let mut sum = [0.0f32; QUANTUM];
            for c in &p.inputs {
                if let Some(src) = nodes.get(c.src as usize).and_then(|n| n.outputs.get(c.output as usize)) {
                    add_mono(&mut sum, src);
                    q.work += (src.channels() * QUANTUM) as u64;
                }
            }
            p.finish(Some(&sum));
        }
    }
    nodes[id].params = params;
    let (frame, rate) = (q.frame, q.rate);
    let node = &mut nodes[id];
    let (ins, params, outs) = (&node.in_bus, &node.params, &mut node.outputs);
    let mut ended = false;
    match &mut node.state {
        State::Destination => {
            let b = &ins[0];
            q.out.resize(b.channels(), Vec::new());
            for (c, o) in q.out.iter_mut().enumerate() {
                o.clear();
                o.extend_from_slice(b.ch(c));
            }
        }
        State::Listener => {
            for (k, p) in params.iter().enumerate().take(9) {
                q.listener.vals[k] = p.block;
            }
            q.listener.constant = params.iter().all(|p| p.constant);
        }
        State::Gain => {
            let o = &mut outs[0];
            o.copy_from(&ins[0]);
            let g = &params[0];
            for c in 0..o.channels() {
                for (i, x) in o.ch_mut(c).iter_mut().enumerate() {
                    *x *= g.at(i);
                }
            }
        }
        State::Constant(s) => ended = s.process(frame, params, &mut outs[0]),
        State::Oscillator(s) => ended = s.process(frame, rate, params, &mut outs[0]),
        State::Buffer(s) => ended = s.process(frame, rate, params, &mut outs[0]),
        State::Analyser(a) => a.process(&ins[0], &mut outs[0]),
        State::Delay(d) => d.process(rate, &params[0], &ins[0], connected[0], &mut outs[0]),
        State::StereoPanner => stereo_panner(&params[0], &ins[0], &mut outs[0]),
        State::Biquad(b) => b.process(rate, params, &ins[0], &mut outs[0]),
        State::Iir(f) => f.process(&ins[0], &mut outs[0]),
        State::Shaper(s) => s.process(&ins[0], &mut outs[0]),
        State::Splitter => {
            let b = &ins[0];
            for (k, o) in outs.iter_mut().enumerate() {
                o.silence(1);
                if k < b.channels() {
                    o.ch_mut(0).copy_from_slice(b.ch(k));
                }
            }
        }
        State::Merger => {
            let o = &mut outs[0];
            o.silence(ins.len());
            for (k, b) in ins.iter().enumerate() {
                o.ch_mut(k).copy_from_slice(b.ch(0));
            }
        }
        State::Compressor(c) => c.process(rate, params, &ins[0], &mut outs[0]),
        State::Panner(s) => panner(s, params, q.listener, &ins[0], &mut outs[0]),
        State::Convolver(c) => {
            let before = c.work;
            c.process(&ins[0], &mut outs[0]);
            q.work += (c.work - before) as u64;
        }
        State::Script(s) => s.process(frame, &ins[0], &mut outs[0]),
        State::StreamSource(s) => s.process(rate, &mut outs[0]),
        State::StreamSink(s) => s.process(&ins[0]),
        State::Silent { channels } => {
            for o in outs.iter_mut() {
                o.silence(*channels as usize);
            }
        }
    }
    // Una muestra por canal de entrada y de salida, y un cuanto por parametro; mas lo que cueste
    // cada muestra de salida en los nodos caros (coeficientes, sobremuestreo).
    let chans: usize = node.in_bus.iter().chain(node.outputs.iter()).map(Bus::channels).sum();
    let per_sample = match &node.state {
        State::Iir(f) => f.cost(),
        State::Shaper(s) => s.cost(),
        State::Biquad(_) => Biquad::cost(&node.params),
        _ => 0,
    };
    let out_chans: usize = node.outputs.iter().map(Bus::channels).sum();
    q.work += ((chans + node.params.len() + per_sample * out_chans) * QUANTUM) as u64;
    ended
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tarjan_finds_cycle() {
        // 0 -> 1 -> 2 -> 1, 2 -> 3
        let edges = [(0, 1), (1, 2), (2, 1), (2, 3)];
        let (s, a) = csr(4, &edges);
        let (comp, comps) = tarjan(4, &s, &a);
        assert_eq!(comp[1], comp[2]);
        assert_ne!(comp[0], comp[1]);
        assert_eq!(comps.len(), 3);
        // Orden de cierre: primero el sumidero.
        assert_eq!(comps[0], vec![3]);
    }

    #[test]
    fn tarjan_deep_chain_no_recursion() {
        let n = 200_000;
        let edges: Vec<(u32, u32)> = (0..n as u32 - 1).map(|i| (i, i + 1)).collect();
        let (s, a) = csr(n, &edges);
        let (_, comps) = tarjan(n, &s, &a);
        assert_eq!(comps.len(), n);
    }
}
