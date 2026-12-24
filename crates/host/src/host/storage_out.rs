//! Respuestas de IndexedDB y Cache Storage hacia un renderer: una cola por renderer que le da
//! trozos a su canal mientras caben y sigue cuando este se vacia. Cada respuesta es parte de la
//! corriente de su documento, asi que no se tira ningun trozo de quien sigue vivo.
//!
//! La cola no crece sin fin: lo que hay en ella cuenta para que el almacen deje de atender a ese
//! renderer (Cache Storage, por el vale de cada respuesta; IndexedDB, por [`StorageOut::idb`]).

use crate::cache::Credit;
use rsm_idb::Client;
use rsm_protocol::{Bytes, ToRenderer, limits};
use rsm_sys::ipc::{AsyncChannel, IpcError};
use std::collections::VecDeque;

/// Bytes en la cola del canal a partir de los cuales no se le dan mas trozos: el resto queda para
/// los demas mensajes (red, pings), que no esperan detras de cientos de MiB.
pub(crate) const CHANNEL_SHARE: usize = 16 << 20;

enum Kind {
    Idb,
    /// El vale se suelta con la respuesta: el motor cuenta sus bytes hasta entonces.
    Cache {
        _credit: Credit,
    },
}

struct Reply {
    to: Client,
    kind: Kind,
    data: Vec<u8>,
    at: usize,
}

impl Reply {
    fn message(&self, end: usize) -> ToRenderer {
        let (Client { page, doc, ctx, .. }, data) = (self.to, Bytes(self.data[self.at..end].to_vec()));
        match self.kind {
            Kind::Idb => ToRenderer::Idb { page, doc, ctx, data },
            Kind::Cache { .. } => ToRenderer::Cache { page, doc, ctx, data },
        }
    }

    fn chunk(&self) -> usize {
        match self.kind {
            Kind::Idb => limits::MAX_IDB_CHUNK,
            Kind::Cache { .. } => limits::MAX_CACHE_CHUNK,
        }
    }
}

#[derive(Default)]
pub(crate) struct StorageOut {
    q: VecDeque<Reply>,
    /// Bytes de las respuestas de IndexedDB en la cola.
    idb: usize,
}

impl StorageOut {
    fn push(&mut self, to: Client, kind: Kind, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        if matches!(kind, Kind::Idb) {
            self.idb += data.len();
        }
        self.q.push_back(Reply { to, kind, data, at: 0 });
    }

    pub fn push_idb(&mut self, to: Client, data: Vec<u8>) {
        self.push(to, Kind::Idb, data);
    }

    pub fn push_cache(&mut self, to: Client, data: Vec<u8>, credit: Credit) {
        self.push(to, Kind::Cache { _credit: credit }, data);
    }

    /// Bytes de IndexedDB sin entregar.
    pub fn idb(&self) -> usize {
        self.idb
    }

    pub fn is_empty(&self) -> bool {
        self.q.is_empty()
    }

    /// Da al canal un trozo, si cabe.
    pub fn pump_one(&mut self, chan: &AsyncChannel) -> bool {
        let Some(r) = self.q.front_mut() else { return false };
        if chan.queued_bytes() >= CHANNEL_SHARE {
            return false;
        }
        let end = r.data.len().min(r.at + r.chunk());
        let m = r.message(end);
        // Uno que no vale se da por enviado: el renderer no lo leeria nunca.
        let sent = if crate::delivery::checked(&m) { chan.send(m.encode()) } else { Ok(()) };
        match sent {
            Ok(()) => r.at = end,
            // El mismo trozo, cuando se vacie.
            Err(IpcError::QueueFull) => return false,
            // Canal roto: el renderer se va a dar por perdido y no queda a quien escribir.
            Err(_) => {
                self.q.clear();
                self.idb = 0;
                return false;
            }
        }
        if r.at == r.data.len() {
            if matches!(r.kind, Kind::Idb) {
                self.idb -= r.data.len();
            }
            self.q.pop_front();
        }
        true
    }

    /// Da trozos al canal mientras caben.
    #[cfg(test)]
    pub fn pump(&mut self, chan: &AsyncChannel) {
        while self.pump_one(chan) {}
    }

    /// Los clientes que cumplen `pred` ya no existen: lo suyo se descarta.
    pub fn forget(&mut self, pred: impl Fn(&Client) -> bool) {
        self.q.retain(|r| !pred(&r.to));
        self.idb = self.q.iter().filter(|r| matches!(r.kind, Kind::Idb)).map(|r| r.data.len()).sum();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_sys::ipc::{Channel, Limits};

    /// Con un renderer que no lee, la cola del canal no pasa de su parte y nada se pierde: al leer,
    /// llega todo, en orden y entero.
    #[test]
    fn no_se_pierden_trozos_aunque_no_quepan() {
        let limits = Limits { max_message: 8 << 20, max_queued_bytes: 64 << 20, write_timeout: None, read_timeout: None };
        let (a, b) = Channel::pair_with(limits).unwrap();
        let a = a.spawn(|_| {}).unwrap();
        let to = Client { host: 1, page: 1, doc: 1, ctx: 0 };
        let data: Vec<u8> = (0..100 << 20).map(|i: u32| (i % 251) as u8).collect();
        let mut out = StorageOut::default();
        out.push_idb(to, data.clone());
        out.push_idb(Client { ctx: 7, ..to }, vec![9; 10]);
        out.pump(&a);
        assert!(a.queued_bytes() <= CHANNEL_SHARE + limits::MAX_IDB_CHUNK + 64, "{}", a.queued_bytes());
        assert_eq!(out.idb(), data.len() + 10, "lo que no se ha entregado entero sigue contando");
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut got = Vec::new();
            loop {
                match ToRenderer::decode(&b.recv().unwrap()).unwrap() {
                    ToRenderer::Idb { ctx: 0, data, .. } => got.extend_from_slice(&data.0),
                    ToRenderer::Idb { ctx: 7, .. } => break,
                    m => panic!("{m:?}"),
                }
            }
            tx.send(()).unwrap();
            got
        });
        while rx.try_recv().is_err() {
            out.pump(&a);
            assert!(!reader.is_finished() || out.is_empty(), "el lector fallo");
            std::thread::yield_now();
        }
        assert!(reader.join().unwrap() == data, "la corriente llego cortada");
        assert!(out.is_empty());
        assert_eq!(out.idb(), 0);
    }

    #[test]
    fn lo_de_clientes_que_se_van_se_descarta() {
        let mut out = StorageOut::default();
        let c = |ctx| Client { host: 1, page: 1, doc: 1, ctx };
        out.push_idb(c(0), vec![0; 10]);
        out.push_idb(c(1), vec![0; 20]);
        out.forget(|x| x.ctx == 0);
        assert_eq!(out.idb(), 20);
        out.forget(|_| true);
        assert!(out.is_empty());
    }
}
