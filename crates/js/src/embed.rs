//! Valores que un anfitrion guarda fuera del monton sin retenerlos por si mismos: en cada recoleccion
//! completa el anfitrion dice cuales alcanza lo suyo, despues de ver cuales alcanza el script. Sirve para
//! ciclos entre los dos lados (lo del anfitrion sujeta un objeto que sujeta lo del anfitrion).
//!
//! Ante la duda se retiene: en una recoleccion menor, o si el anfitrion no puede mirar, todas sus
//! casillas son raices. Sin ningun anfitrion registrado, la recoleccion no hace nada mas.

use crate::api::HostResult;
use crate::runtime::Runtime;
use crate::value::Value;

/// Casilla de un anfitrion. Una liberada no vuelve a dar el valor de otra.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Slot {
    index: u32,
    generation: u32,
}

/// Lo que un anfitrion hace en una recoleccion completa. No tiene acceso al `Runtime`.
pub trait Embedder {
    /// Empieza una recoleccion completa. `false` si ahora no puede mirar lo suyo: sus casillas son
    /// raices y no se le vuelve a llamar en esta.
    fn begin(&mut self) -> bool;
    /// `marked`: si algo alcanza ya el valor de la casilla. Anade a `keep` las casillas que lo alcanzado
    /// del anfitrion retiene. Se llama hasta que nada nuevo queda marcado.
    fn trace(&mut self, marked: &dyn Fn(Slot) -> bool, keep: &mut Vec<Slot>);
    /// Tras el punto fijo, antes del barrido: olvida lo no alcanzado y anade a `free` sus casillas. Las
    /// que queden sin marcar se liberan solas.
    fn sweep(&mut self, marked: &dyn Fn(Slot) -> bool, free: &mut Vec<Slot>);
    /// Si su dueño ya no existe: se quita con sus casillas.
    fn gone(&self) -> bool;
}

/// Que anfitrion es (lo da [`Runtime::add_embedder`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct EmbedderId(u32);

struct Entry {
    value: Value,
    owner: u32,
    generation: u32,
    used: bool,
}

struct Host {
    id: u32,
    traces: Box<dyn Embedder>,
    /// En la recoleccion en curso: puede mirar lo suyo.
    active: bool,
}

#[derive(Default)]
pub(crate) struct Embed {
    hosts: Vec<Host>,
    entries: Vec<Entry>,
    free: Vec<u32>,
    next_id: u32,
}

impl Embed {
    fn value(&self, s: Slot) -> Option<Value> {
        self.entries.get(s.index as usize).filter(|e| e.used && e.generation == s.generation).map(|e| e.value)
    }

    fn release(&mut self, index: u32) {
        if let Some(e) = self.entries.get_mut(index as usize)
            && e.used
        {
            e.used = false;
            e.value = Value::UNDEFINED;
            e.generation = e.generation.wrapping_add(1);
            self.free.push(index);
        }
    }
}

impl Runtime {
    /// Registra un anfitrion que decide que casillas suyas viven.
    pub fn add_embedder(&mut self, traces: Box<dyn Embedder>) -> EmbedderId {
        let e = self.embed.get_or_insert_default();
        e.next_id += 1;
        let id = e.next_id;
        e.hosts.push(Host { id, traces, active: false });
        EmbedderId(id)
    }

    /// Guarda `v` en una casilla del anfitrion `owner`. Vive al menos hasta la siguiente recoleccion
    /// completa; desde ahi, mientras algo del script la alcance o el anfitrion la retenga.
    pub fn embed(&mut self, owner: EmbedderId, v: Value) -> Slot {
        let e = self.embed.get_or_insert_default();
        match e.free.pop() {
            Some(index) => {
                let x = &mut e.entries[index as usize];
                (x.value, x.owner, x.used) = (v, owner.0, true);
                Slot { index, generation: x.generation }
            }
            None => {
                e.entries.push(Entry { value: v, owner: owner.0, generation: 0, used: true });
                Slot { index: e.entries.len() as u32 - 1, generation: 0 }
            }
        }
    }

    /// El valor de la casilla, o `None` si ya se libero.
    pub fn embedded(&mut self, s: Slot) -> Option<Value> {
        let v = self.embed.as_ref()?.value(s)?;
        Some(self.keep(v))
    }

    pub fn unembed(&mut self, s: Slot) {
        if let Some(e) = &mut self.embed
            && e.value(s).is_some()
        {
            e.release(s.index);
        }
    }

    /// Para una funcion del anfitrion que no se queda con ningun valor: lo que `f` obtenga deja de estar
    /// protegido al volver (salvo lo que devuelve), aunque el script que la llamo siga en marcha. Sin esto
    /// un bucle que la llame retiene todo lo de cada vuelta hasta acabar.
    pub fn releasing(&mut self, f: impl FnOnce(&mut Runtime) -> HostResult) -> HostResult {
        let mark = self.temporaries();
        let r = f(self);
        self.release_temporaries(mark);
        match r {
            Ok(v) => Ok(self.keep(v)),
            Err(v) => Err(self.keep(v)),
        }
    }

    /// Marca para [`Runtime::release_temporaries`].
    pub fn temporaries(&self) -> usize {
        self.tmp.len()
    }

    /// Deja de proteger lo entregado al anfitrion desde `mark`: quien llama no puede usarlo despues.
    pub fn release_temporaries(&mut self, mark: usize) {
        self.tmp.truncate(mark);
    }

    /// Casillas en uso (para pruebas y medidas).
    pub fn embedded_count(&self) -> usize {
        self.embed.as_ref().map_or(0, |e| e.entries.iter().filter(|x| x.used).count())
    }

    /// Todas las casillas como raices (recoleccion menor).
    pub(crate) fn mark_embedded(&mut self) {
        if let Some(e) = &self.embed {
            for x in e.entries.iter().filter(|x| x.used) {
                self.heap.mark(x.value);
            }
        }
    }

    pub(crate) fn begin_embedded(&mut self) {
        let Some(e) = &mut self.embed else { return };
        let dead: Vec<u32> = e.hosts.iter().filter(|h| h.traces.gone()).map(|h| h.id).collect();
        if !dead.is_empty() {
            e.hosts.retain(|h| !dead.contains(&h.id));
            for i in 0..e.entries.len() {
                if dead.contains(&e.entries[i].owner) {
                    e.release(i as u32);
                }
            }
        }
        for h in &mut e.hosts {
            h.active = h.traces.begin();
            if !h.active {
                for x in e.entries.iter().filter(|x| x.used && x.owner == h.id) {
                    self.heap.mark(x.value);
                }
            }
        }
    }

    /// Marca hasta el punto fijo entre el monton y lo que retienen los anfitriones.
    pub(crate) fn trace_all(&mut self) {
        self.heap.trace();
        let Some(mut e) = self.embed.take() else { return };
        let mut keep = Vec::new();
        loop {
            let Embed { hosts, entries, .. } = &mut *e;
            let heap = &self.heap;
            let marked = |s: Slot| entries.get(s.index as usize).is_some_and(|x| x.used && x.generation == s.generation && heap.is_marked(x.value));
            for h in hosts.iter_mut().filter(|h| h.active) {
                h.traces.trace(&marked, &mut keep);
            }
            let mut any = false;
            for s in keep.drain(..) {
                if let Some(v) = e.value(s)
                    && !self.heap.is_marked(v)
                {
                    self.heap.mark(v);
                    any = true;
                }
            }
            if !any {
                break;
            }
            self.heap.trace();
        }
        self.embed = Some(e);
    }

    /// Con el marcado completo: cada anfitrion olvida lo suyo no alcanzado y se liberan las casillas sin
    /// marcar.
    pub(crate) fn sweep_embedded(&mut self) {
        let Some(mut e) = self.embed.take() else { return };
        let mut free = Vec::new();
        {
            let Embed { hosts, entries, .. } = &mut *e;
            let heap = &self.heap;
            let marked = |s: Slot| entries.get(s.index as usize).is_some_and(|x| x.used && x.generation == s.generation && heap.is_marked(x.value));
            for h in hosts.iter_mut().filter(|h| h.active) {
                h.traces.sweep(&marked, &mut free);
            }
        }
        for s in free {
            if e.value(s).is_some() {
                e.release(s.index);
            }
        }
        for i in 0..e.entries.len() {
            if e.entries[i].used && !self.heap.is_marked(e.entries[i].value) {
                e.release(i as u32);
            }
        }
        e.hosts.iter_mut().for_each(|h| h.active = false);
        self.embed = Some(e);
    }
}
