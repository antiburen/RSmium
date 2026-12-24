//! Cuanto cuerpo puede mandar cada service worker: el navegador da credito segun quien pidio va
//! leyendo, y no acepta ni un byte mas. Lo que aun no se ha leido (mandado o por mandar) esta
//! acotado por respuesta y por quien la lee, entre todas las suyas.

use std::collections::{BTreeMap, HashMap};

/// Bytes sin leer de una respuesta.
pub const PER_RESPONSE: u64 = 4 << 20;
/// Bytes sin leer de todas las respuestas de un renderer.
pub const PER_READER: u64 = 32 << 20;
/// Lo que siempre se da a una respuesta sin nada pendiente, aunque su lector tenga el tope lleno
/// de otras que no lee: asi ninguna se queda parada.
pub const MINIMUM: u64 = 64 << 10;
/// Por debajo de este credito sin usar se da mas.
const LOW: u64 = 1 << 20;

struct Flow {
    reader: u32,
    granted: u64,
    received: u64,
    read: u64,
    /// El hilo aun puede mandar.
    open: bool,
}

/// Las respuestas en curso.
#[derive(Default)]
pub struct Credits {
    flows: BTreeMap<u64, Flow>,
    /// Por lector: la suma de `granted - read` de las suyas.
    held: HashMap<u32, u64>,
}

impl Credits {
    pub fn open(&mut self, id: u64, reader: u32) {
        self.flows.insert(id, Flow { reader, granted: 0, received: 0, read: 0, open: true });
    }

    /// Llegaron `n` bytes de `id`. Falso si no tenia credito para ellos.
    pub fn received(&mut self, id: u64, n: u64) -> bool {
        let Some(f) = self.flows.get_mut(&id) else { return false };
        if !f.open || n > f.granted - f.received {
            return false;
        }
        f.received += n;
        true
    }

    /// Se leyeron `n` bytes. De una que ya no esta no cuenta nada.
    pub fn read(&mut self, id: u64, n: u64) {
        let Some(f) = self.flows.get_mut(&id) else { return };
        let n = n.min(f.received - f.read);
        f.read += n;
        let reader = f.reader;
        self.release(reader, n);
    }

    /// El hilo no mandara mas de `id`: el credito sin usar vuelve.
    pub fn end(&mut self, id: u64) {
        let Some(f) = self.flows.get_mut(&id) else { return };
        let unused = f.granted - f.received;
        (f.granted, f.open) = (f.received, false);
        let reader = f.reader;
        self.release(reader, unused);
    }

    /// Ya no se leera: todo lo suyo vuelve.
    pub fn close(&mut self, id: u64) {
        if let Some(f) = self.flows.remove(&id) {
            self.release(f.reader, f.granted - f.read);
        }
    }

    /// Quien lee `id`.
    pub fn reader(&self, id: u64) -> Option<u32> {
        self.flows.get(&id).map(|f| f.reader)
    }

    /// Bytes sin leer (o por mandar) de un lector.
    pub fn held(&self, reader: u32) -> u64 {
        self.held.get(&reader).copied().unwrap_or(0)
    }

    fn release(&mut self, reader: u32, n: u64) {
        if let Some(h) = self.held.get_mut(&reader) {
            *h = h.saturating_sub(n);
            if *h == 0 {
                self.held.remove(&reader);
            }
        }
    }

    /// El credito nuevo que hay que dar a las respuestas de `reader`, las mas antiguas primero.
    pub fn refill(&mut self, reader: u32) -> Vec<(u64, u64)> {
        let mut out = Vec::new();
        let held = self.held.entry(reader).or_default();
        for (&id, f) in self.flows.iter_mut().filter(|(_, f)| f.open && f.reader == reader && f.granted - f.received < LOW) {
            let pending = f.granted - f.read;
            let floor = if pending == 0 { MINIMUM } else { 0 };
            let add = (PER_RESPONSE - pending).min(PER_READER.saturating_sub(*held).max(floor));
            if add > 0 {
                f.granted += add;
                *held += add;
                out.push((id, add));
            }
        }
        if *held == 0 {
            self.held.remove(&reader);
        }
        out
    }
}
