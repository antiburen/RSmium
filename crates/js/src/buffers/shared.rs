//! `SharedArrayBuffer`: bytes compartidos con otros hilos (workers) en una `rsm_shmem::SharedMemory`.
//!
//! El constructor y su prototipo existen siempre (la memoria compartida de WebAssembly da uno), pero
//! el global `SharedArrayBuffer` solo se publica en contextos aislados de origen cruzado, como Chrome
//! (`Runtime::expose_shared_array_buffer`). Los bytes no estan en `BufData::data` (vacio): los caminos
//! rapidos de los typed arrays fallan y pasan al lento, que lee y escribe por la memoria compartida.
//! Con `maxByteLength` puede crecer (nunca encoger); los trozos se reservan al llegar a ellos.

use crate::builtins::*;
use rsm_shmem::SharedMemory;
use std::sync::Arc;

/// Tamano maximo de un SharedArrayBuffer (el de un ArrayBuffer).
const MAX_SHARED: usize = 1 << 31;

impl Runtime {
    /// SharedArrayBuffer sobre una memoria compartida (la misma, no una copia).
    pub(crate) fn new_shared_obj(&mut self, m: Arc<SharedMemory>, wasm: bool, proto: Value) -> ObjId {
        let mut d = BufData::plain(Vec::new(), wasm);
        // Sin crecer, su longitud queda fija: la de la memoria ahora.
        d.lent_len = m.len();
        d.max = m.is_growable().then(|| m.max_len());
        d.shared = Some(m);
        self.new_obj_proto(proto, Kind::Buffer(Box::new(d)))
    }
    /// Los bytes de un SharedArrayBuffer viven fuera del montón, pero adelantan la recoleccion como los de
    /// un ArrayBuffer: se suman a la cuenta hasta la proxima completa (que no los cuenta), sin llevarla
    /// nunca a un punto en que falle otra reserva. Sin esto, los muertos se quedan con el presupuesto.
    pub(crate) fn press_gc(&mut self, len: usize) {
        let room = (self.heap.cap() / 4 * 3).saturating_sub(self.heap.bytes);
        self.heap.charge(len.min(room));
    }
    /// SharedArrayBuffer nuevo de `len` bytes a cero, cobrado al presupuesto compartido; con `max`,
    /// puede crecer hasta el.
    pub(crate) fn new_shared_buffer(&mut self, len: usize, max: Option<usize>, proto: Value) -> Res<ObjId> {
        if max.unwrap_or(len) > MAX_SHARED {
            return Err(self.range_err("Array buffer allocation failed"));
        }
        let budget = self.shared_budget.clone();
        let new = || {
            let mut m = SharedMemory::with_budget(len, max.unwrap_or(len), budget.clone())?;
            if max.is_some() {
                m.set_growable();
            }
            Ok::<_, rsm_shmem::Error>(m)
        };
        let m = match new() {
            Ok(m) => m,
            Err(_) => {
                // Los que ya nadie alcanza devuelven su parte al recogerlos: una completa y otra vez.
                self.keep(proto);
                self.heap.want_full = true;
                self.gc();
                match new() {
                    Ok(m) => m,
                    Err(_) => return Err(self.range_err("Array buffer allocation failed")),
                }
            }
        };
        self.press_gc(len);
        Ok(self.new_shared_obj(Arc::new(m), false, proto))
    }
    /// La memoria de `o` si es un SharedArrayBuffer.
    pub(crate) fn shared_of(&self, o: ObjId) -> Option<&Arc<SharedMemory>> {
        match &self.heap.obj(o).kind {
            Kind::Buffer(d) => d.shared.as_ref(),
            _ => None,
        }
    }
}

/// El SharedArrayBuffer, su memoria y su longitud.
fn this_shared(rt: &mut Runtime, v: Value) -> Res<(ObjId, Arc<SharedMemory>, usize)> {
    if let Some(o) = v.as_obj()
        && let Kind::Buffer(d) = &rt.heap.obj(o).kind
        && let Some(m) = &d.shared
    {
        return Ok((o, m.clone(), d.len()));
    }
    Err(rt.type_err("Method SharedArrayBuffer.prototype method called on incompatible receiver"))
}

fn shared_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor SharedArrayBuffer requires 'new'"));
    }
    let len = rt.to_index(rt.arg(&a, 0))?;
    let max = super::buffer::max_option(rt, rt.arg(&a, 1))?;
    if max.is_some_and(|m| len > m) {
        return Err(rt.range_err("SharedArrayBuffer: byteLength exceeds maxByteLength"));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::SharedArrayBuffer)?;
    Ok(Value::obj(rt.new_shared_buffer(len, max, proto)?))
}

/// byteLength (0), maxByteLength (1) y growable (2).
fn shared_getter(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (_, m, len) = this_shared(rt, a.this)?;
    Ok(match which {
        0 => Value::number(len as f64),
        1 => Value::number(if m.is_growable() { m.max_len() } else { len } as f64),
        _ => Value::boolean(m.is_growable()),
    })
}

fn shared_grow(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (_, m, _) = this_shared(rt, a.this)?;
    if !m.is_growable() {
        return Err(rt.type_err("SharedArrayBuffer.prototype.grow: this SharedArrayBuffer is not growable"));
    }
    let len = rt.to_index(rt.arg(&a, 0))?;
    let current = m.len();
    if len < current || len > m.max_len() {
        return Err(rt.range_err("SharedArrayBuffer.prototype.grow: invalid length"));
    }
    if m.grow_to(len).is_err() {
        return Err(rt.range_err("Array buffer allocation failed"));
    }
    rt.press_gc(len - current);
    Ok(Value::UNDEFINED)
}

fn shared_slice(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (b, m, len) = this_shared(rt, a.this)?;
    let start = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let end = rt.rel_index(rt.arg(&a, 1), len, len)?;
    let n = end.saturating_sub(start);
    let default = Value::obj(rt.proto(P::SharedArrayBufferCtor));
    let c = rt.species_ctor(b, default)?;
    let r = rt.construct(c, &[Value::number(n as f64)], c)?;
    let (nb, nm, nlen) = this_shared(rt, r).map_err(|_| rt.type_err("Species constructor did not return a SharedArrayBuffer"))?;
    if nb == b || Arc::ptr_eq(&nm, &m) {
        return Err(rt.type_err("SharedArrayBuffer subclass returned this from species constructor"));
    }
    if nlen < n {
        return Err(rt.type_err("Species constructor returned a too small SharedArrayBuffer"));
    }
    rt.work(n)?;
    // Por trozos, sin una copia entera intermedia de mas.
    let mut buf = vec![0u8; n.min(1 << 16)];
    let mut done = 0;
    while done < n {
        let k = buf.len().min(n - done);
        m.read_into(start + done, &mut buf[..k]);
        nm.write_from(done, &buf[..k]);
        done += k;
    }
    Ok(r)
}

pub(super) fn init(rt: &mut Runtime) {
    let sp = rt.proto(P::SharedArrayBuffer);
    // Como `make_ctor`, pero sin publicarlo como global (eso lo decide el anfitrion).
    let c = rt.native_fn("SharedArrayBuffer", 1, shared_ctor);
    rt.heap.obj_mut(c).flags |= oflags::CTOR;
    rt.heap.add_prop(c, atom::PROTOTYPE, 0, Value::obj(sp));
    rt.def(sp, atom::CONSTRUCTOR, Value::obj(c), A_WC);
    rt.protos[P::SharedArrayBufferCtor as usize] = c;
    rt.species_getter(c);
    for (i, n) in ["byteLength", "maxByteLength", "growable"].into_iter().enumerate() {
        rt.getter_magic(sp, n, shared_getter, i as i32);
    }
    rt.method(sp, "grow", 1, shared_grow);
    rt.method(sp, "slice", 2, shared_slice);
    rt.tag(sp, "SharedArrayBuffer");
}
