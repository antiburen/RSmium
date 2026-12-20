//! Reparto de `BroadcastChannel` y Web Locks para una sola ventana (el documento y sus workers),
//! para medir la API de los scripts con web-platform-tests sin el navegador. El de verdad, con
//! ambitos, topes y varios procesos, es `rsm_host::coord`.

use rsm_webapi::{CoordEvent, CoordOp, LockEntry, Window};
use std::collections::{HashMap, VecDeque};

struct Lock {
    ctx: u32,
    id: u32,
    name: String,
    exclusive: bool,
}

#[derive(Default)]
pub struct CoordHub {
    /// Canales abiertos: (contexto, canal) -> nombre.
    channels: HashMap<(u32, u32), String>,
    held: Vec<Lock>,
    queue: VecDeque<Lock>,
}

impl CoordHub {
    /// Atiende las ordenes de la ventana; dice si hubo alguna.
    pub fn serve(&mut self, w: &mut Window, ops: Vec<(u32, CoordOp)>) -> bool {
        let any = !ops.is_empty();
        let mut out: Vec<(u32, CoordEvent)> = Vec::new();
        for (ctx, op) in ops {
            match op {
                CoordOp::Open { channel, name } => {
                    self.channels.insert((ctx, channel), name);
                }
                CoordOp::Close { channel } => {
                    self.channels.remove(&(ctx, channel));
                }
                CoordOp::Post { channel, data } => {
                    let Some(name) = self.channels.get(&(ctx, channel)).cloned() else { continue };
                    let mut to: Vec<(u32, Vec<u32>)> = Vec::new();
                    let mut keys: Vec<_> = self.channels.iter().filter(|(k, n)| **n == name && **k != (ctx, channel)).map(|(k, _)| *k).collect();
                    keys.sort();
                    for (c, ch) in keys {
                        match to.iter_mut().find(|t| t.0 == c) {
                            Some(t) => t.1.push(ch),
                            None => to.push((c, vec![ch])),
                        }
                    }
                    for (c, channels) in to {
                        out.push((c, CoordEvent::Message { channels, data: data.clone() }));
                    }
                }
                CoordOp::Delivered { .. } | CoordOp::SnapshotRead => {}
                CoordOp::Request { id, name, exclusive, if_available, steal } => {
                    let l = Lock { ctx, id, name, exclusive };
                    if steal {
                        for h in self.held.iter().filter(|h| h.name == l.name) {
                            out.push((h.ctx, CoordEvent::Stolen(h.id)));
                        }
                        self.held.retain(|h| h.name != l.name);
                        out.push((ctx, CoordEvent::Granted(id)));
                        self.held.push(l);
                    } else if self.grantable(&l) {
                        out.push((ctx, CoordEvent::Granted(id)));
                        self.held.push(l);
                    } else if if_available {
                        out.push((ctx, CoordEvent::NotAvailable(id)));
                    } else {
                        self.queue.push_back(l);
                    }
                }
                CoordOp::Release { id } => {
                    self.held.retain(|h| (h.ctx, h.id) != (ctx, id));
                    self.queue.retain(|h| (h.ctx, h.id) != (ctx, id));
                }
                CoordOp::Query { id } => {
                    let e = |l: &Lock| LockEntry { name: l.name.clone(), exclusive: l.exclusive, client: format!("cliente-{}", l.ctx) };
                    out.push((ctx, CoordEvent::Snapshot { id, held: self.held.iter().map(e).collect(), pending: self.queue.iter().map(e).collect() }));
                }
                CoordOp::Gone => {
                    self.channels.retain(|k, _| k.0 != ctx);
                    self.held.retain(|h| h.ctx != ctx);
                    self.queue.retain(|h| h.ctx != ctx);
                }
            }
            self.process(&mut out);
        }
        for (ctx, ev) in out {
            w.coord_event(ctx, ev);
        }
        any
    }

    /// Se concede si no lo impide nada de lo tomado ni nada anterior en la cola con el mismo nombre.
    fn grantable(&self, l: &Lock) -> bool {
        self.held.iter().all(|h| h.name != l.name || (!h.exclusive && !l.exclusive))
            && self.queue.iter().take_while(|q| !std::ptr::eq(*q, l)).all(|q| q.name != l.name || (!q.exclusive && !l.exclusive))
    }

    /// Concede, en orden, lo que se pueda de la cola.
    fn process(&mut self, out: &mut Vec<(u32, CoordEvent)>) {
        let mut i = 0;
        while i < self.queue.len() {
            if self.grantable(&self.queue[i]) {
                let l = self.queue.remove(i).expect("indice valido");
                out.push((l.ctx, CoordEvent::Granted(l.id)));
                self.held.push(l);
            } else {
                i += 1;
            }
        }
    }
}
