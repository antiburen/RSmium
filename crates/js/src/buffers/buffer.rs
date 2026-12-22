//! `ArrayBuffer`: de tamano fijo o redimensionable (`maxByteLength`), `slice`, `resize` y las
//! transferencias (`transfer` y `transferToFixedLength`).
//!
//! Un buffer redimensionable nunca reserva su maximo de golpe: crece y encoge con su contenido. Sus
//! vistas no pasan por los caminos rapidos (`TypedData::length` es `None`) y miden el buffer en cada
//! acceso, asi que tras encoger ninguna lee fuera.

use super::typed::MAX_BUFFER;
use crate::builtins::*;

impl Runtime {
    pub(crate) fn new_buffer(&mut self, len: usize, proto: Value) -> Res<ObjId> {
        if len > MAX_BUFFER || self.heap.bytes.saturating_add(len) > self.heap.limit {
            return Err(self.range_err("Array buffer allocation failed"));
        }
        self.buffer_owning(vec![0; len], proto)
    }
    /// ArrayBuffer que se queda con `data` sin copiarlo. Cuenta su capacidad, como al
    /// recolectarlo, con el mismo limite que [`Self::new_buffer`].
    pub(crate) fn buffer_owning(&mut self, data: Vec<u8>, proto: Value) -> Res<ObjId> {
        let n = data.capacity();
        if data.len() > MAX_BUFFER || self.heap.bytes.saturating_add(n) > self.heap.limit {
            return Err(self.range_err("Array buffer allocation failed"));
        }
        self.charge(n)?;
        Ok(self.new_obj_proto(proto, Kind::Buffer(Box::new(BufData::plain(data, false)))))
    }
    /// Cambia el tamano de un ArrayBuffer propio (los bytes nuevos a cero), cobrando lo que crece.
    fn resize_bytes(&mut self, b: ObjId, len: usize) -> Res<()> {
        let Kind::Buffer(d) = &self.heap.obj(b).kind else { return Ok(()) };
        let old = d.data.capacity();
        if len > old && self.heap.bytes.saturating_add(len - old) > self.heap.limit {
            return Err(self.range_err("Array buffer allocation failed"));
        }
        let Kind::Buffer(d) = &mut self.heap.obj_mut(b).kind else { return Ok(()) };
        set_len(&mut d.data, len);
        let grown = d.data.capacity().saturating_sub(old);
        self.charge(grown)
    }
}

/// Deja `v` con `len` bytes (los nuevos a cero) sin guardar de mas tras un recorte grande.
fn set_len(v: &mut Vec<u8>, len: usize) {
    if len > v.capacity() {
        v.reserve_exact(len - v.len());
    }
    v.resize(len, 0);
    if v.capacity() / 2 > len {
        v.shrink_to_fit();
    }
}

/// `options.maxByteLength` de un constructor de buffer.
pub(super) fn max_option(rt: &mut Runtime, opts: Value) -> Res<Option<usize>> {
    let Some(o) = opts.as_obj() else { return Ok(None) };
    let k = rt.key("maxByteLength");
    let v = rt.get_o(o, k)?;
    if v.is_undefined() { Ok(None) } else { Ok(Some(rt.to_index(v)?)) }
}

fn buffer_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor ArrayBuffer requires 'new'"));
    }
    let len = rt.to_index(rt.arg(&a, 0))?;
    let max = max_option(rt, rt.arg(&a, 1))?;
    if max.is_some_and(|m| len > m) {
        return Err(rt.range_err("ArrayBuffer: byteLength exceeds maxByteLength"));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::ArrayBuffer)?;
    if max.is_some_and(|m| m > MAX_BUFFER) {
        return Err(rt.range_err("Array buffer allocation failed"));
    }
    let b = rt.new_buffer(len, proto)?;
    if let Kind::Buffer(d) = &mut rt.heap.obj_mut(b).kind {
        d.max = max;
    }
    Ok(Value::obj(b))
}

/// Un ArrayBuffer (no compartido).
pub(super) fn this_buffer(rt: &mut Runtime, v: Value) -> Res<ObjId> {
    match v.as_obj() {
        Some(o) if matches!(&rt.heap.obj(o).kind, Kind::Buffer(d) if d.shared.is_none()) => Ok(o),
        _ => Err(rt.type_err("Method ArrayBuffer.prototype method called on incompatible receiver")),
    }
}

/// (separado, longitud, maximo si es redimensionable)
fn state(rt: &Runtime, b: ObjId) -> (bool, usize, Option<usize>) {
    match &rt.heap.obj(b).kind {
        Kind::Buffer(d) => (d.detached, d.len(), d.max),
        _ => (true, 0, None),
    }
}

/// byteLength (0), maxByteLength (1), resizable (2), detached (3).
fn buffer_getter(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let b = this_buffer(rt, a.this)?;
    let (detached, len, max) = state(rt, b);
    Ok(match which {
        0 => Value::number(len as f64),
        1 => Value::number(if detached { 0 } else { max.unwrap_or(len) } as f64),
        2 => Value::boolean(max.is_some()),
        _ => Value::boolean(detached),
    })
}

fn buffer_resize(rt: &mut Runtime, a: Args) -> Res<Value> {
    let b = this_buffer(rt, a.this)?;
    let Some(max) = state(rt, b).2 else { return Err(rt.type_err("ArrayBuffer.prototype.resize: the buffer is not resizable")) };
    let len = rt.to_index(rt.arg(&a, 0))?;
    if state(rt, b).0 {
        return Err(rt.type_err("Cannot perform ArrayBuffer.prototype.resize on a detached ArrayBuffer"));
    }
    if len > max {
        return Err(rt.range_err("ArrayBuffer.prototype.resize: the new length exceeds maxByteLength"));
    }
    rt.resize_bytes(b, len)?;
    Ok(Value::UNDEFINED)
}

/// transfer (0), que conserva si es redimensionable, y transferToFixedLength (1).
fn buffer_transfer(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let b = this_buffer(rt, a.this)?;
    let requested = rt.arg(&a, 0);
    let requested = if requested.is_undefined() { None } else { Some(rt.to_index(requested)?) };
    let (detached, len, max) = state(rt, b);
    if detached {
        return Err(rt.type_err("Cannot perform ArrayBuffer.prototype.transfer on a detached ArrayBuffer"));
    }
    if matches!(&rt.heap.obj(b).kind, Kind::Buffer(d) if d.wasm) {
        return Err(rt.type_err("Cannot transfer the buffer of a WebAssembly.Memory"));
    }
    let new_len = requested.unwrap_or(len);
    let new_max = if which == 0 { max } else { None };
    if new_max.is_some_and(|m| new_len > m) {
        return Err(rt.range_err("ArrayBuffer.prototype.transfer: the new length exceeds maxByteLength"));
    }
    if new_len > MAX_BUFFER || rt.heap.bytes.saturating_add(new_len.saturating_sub(len)) > rt.heap.limit {
        return Err(rt.range_err("Array buffer allocation failed"));
    }
    let proto = Value::obj(rt.proto(P::ArrayBuffer));
    let nb = rt.new_obj_proto(proto, Kind::Buffer(Box::new(BufData::plain(Vec::new(), false))));
    rt.keep(Value::obj(nb));
    // Los bytes pasan sin copiarse: solo cambia su longitud.
    let Kind::Buffer(d) = &mut rt.heap.obj_mut(b).kind else { return Ok(Value::obj(nb)) };
    let mut data = std::mem::take(&mut d.data);
    d.detached = true;
    let old = data.capacity();
    set_len(&mut data, new_len);
    let grown = data.capacity().saturating_sub(old);
    if let Kind::Buffer(n) = &mut rt.heap.obj_mut(nb).kind {
        n.data = data;
        n.max = new_max;
    }
    rt.charge(grown)?;
    Ok(Value::obj(nb))
}

fn buffer_is_view(rt: &mut Runtime, a: Args) -> Res<Value> {
    Ok(Value::boolean(rt.arg(&a, 0).as_obj().is_some_and(|o| matches!(rt.heap.obj(o).kind, Kind::Typed(_) | Kind::DataView(_)))))
}

fn buffer_slice(rt: &mut Runtime, a: Args) -> Res<Value> {
    let b = this_buffer(rt, a.this)?;
    let (detached, len, _) = state(rt, b);
    if detached {
        return Err(rt.type_err("Cannot perform ArrayBuffer.prototype.slice on a detached ArrayBuffer"));
    }
    let start = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let end = rt.rel_index(rt.arg(&a, 1), len, len)?;
    let n = end.saturating_sub(start);
    let default = Value::obj(rt.typed_ctor_of(P::ArrayBuffer));
    let c = rt.species_ctor(b, default)?;
    let r = rt.construct(c, &[Value::number(n as f64)], c)?;
    let nb = this_buffer(rt, r)?;
    if state(rt, nb).0 {
        return Err(rt.type_err("Species constructor returned a detached ArrayBuffer"));
    }
    if nb == b {
        return Err(rt.type_err("ArrayBuffer subclass returned this from species constructor"));
    }
    if state(rt, nb).1 < n {
        return Err(rt.type_err("Species constructor returned a too small ArrayBuffer"));
    }
    // El constructor de especie pudo separar o encoger el original.
    let (detached, current, _) = state(rt, b);
    if detached {
        return Err(rt.type_err("Cannot perform ArrayBuffer.prototype.slice on a detached ArrayBuffer"));
    }
    if start < current {
        rt.copy_elements((TKind::U8, b, start), (TKind::U8, nb, 0), n.min(current - start));
    }
    Ok(r)
}

pub(super) fn init(rt: &mut Runtime) {
    let bp = rt.proto(P::ArrayBuffer);
    let bc = rt.make_ctor("ArrayBuffer", 1, buffer_ctor, bp);
    rt.typed_ctors.push(bc);
    rt.method(bc, "isView", 1, buffer_is_view);
    rt.species_getter(bc);
    for (i, n) in ["byteLength", "maxByteLength", "resizable", "detached"].into_iter().enumerate() {
        rt.getter_magic(bp, n, buffer_getter, i as i32);
    }
    rt.method(bp, "resize", 1, buffer_resize);
    rt.method(bp, "slice", 2, buffer_slice);
    rt.method_magic(bp, "transfer", 0, buffer_transfer, 0);
    rt.method_magic(bp, "transferToFixedLength", 0, buffer_transfer, 1);
    rt.tag(bp, "ArrayBuffer");
}
