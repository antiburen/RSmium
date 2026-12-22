//! `DataView`: lecturas y escrituras de cualquier tipo en cualquier byte de un buffer.

use super::typed::{KINDS, Raw};
use crate::builtins::*;

fn dataview_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor DataView requires 'new'"));
    }
    // ArrayBuffer o SharedArrayBuffer.
    let b = match rt.arg(&a, 0).as_obj() {
        Some(o) if matches!(rt.heap.obj(o).kind, Kind::Buffer(_)) => o,
        _ => return Err(rt.type_err("First argument to DataView constructor must be an ArrayBuffer")),
    };
    let offset = rt.to_index(rt.arg(&a, 1))?;
    let (detached, blen, resizable) = buffer_state(rt, b);
    if detached {
        return Err(rt.type_err("Cannot construct a DataView on a detached ArrayBuffer"));
    }
    if offset > blen {
        return Err(rt.range_err("Start offset is outside the bounds of the buffer"));
    }
    let l = rt.arg(&a, 2);
    // Sin longitud sobre un buffer redimensionable, la vista lo sigue.
    let len = if l.is_undefined() {
        (!resizable).then(|| blen - offset)
    } else {
        let n = rt.to_index(l)?;
        if n > blen - offset {
            return Err(rt.range_err("Invalid DataView length"));
        }
        Some(n)
    };
    let proto = rt.proto_from_ctor(a.new_target, P::DataView)?;
    // Leer el prototipo ejecuta codigo: pudo separar o encoger el buffer.
    let (detached, blen, _) = buffer_state(rt, b);
    if detached {
        return Err(rt.type_err("Cannot construct a DataView on a detached ArrayBuffer"));
    }
    if offset > blen || len.is_some_and(|n| n > blen - offset) {
        return Err(rt.range_err("Invalid DataView length"));
    }
    let data = rt.view_data(b, offset, len, TKind::U8);
    Ok(Value::obj(rt.new_obj_proto(proto, Kind::DataView(Box::new(data)))))
}

/// (separado, longitud, redimensionable)
fn buffer_state(rt: &Runtime, b: ObjId) -> (bool, usize, bool) {
    match &rt.heap.obj(b).kind {
        Kind::Buffer(d) => (d.detached, d.len(), d.max.is_some()),
        _ => (true, 0, false),
    }
}

fn this_view(rt: &mut Runtime, v: Value) -> Res<TypedData> {
    match v.as_obj().map(|o| &rt.heap.obj(o).kind) {
        Some(Kind::DataView(t)) => Ok(**t),
        _ => Err(rt.type_err("Method DataView.prototype method called on incompatible receiver")),
    }
}

/// Bytes que ve ahora; TypeError si el buffer esta separado o la vista se sale de el.
fn view_size(rt: &mut Runtime, t: &TypedData) -> Res<usize> {
    match rt.view_len(t) {
        Some(n) => Ok(n),
        None => Err(rt.type_err("Cannot perform operation on a detached or out-of-bounds ArrayBuffer")),
    }
}

/// buffer (0), byteLength (1), byteOffset (2).
fn dataview_getter(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let t = this_view(rt, a.this)?;
    if which == 0 {
        return Ok(Value::obj(t.buffer));
    }
    // Separada o fuera de su buffer: 0, como los typed arrays.
    let Some(size) = rt.view_len(&t) else { return Ok(Value::int(0)) };
    Ok(Value::number(if which == 1 { size } else { t.offset } as f64))
}

/// Lectura (selector = tipo) o escritura (selector = tipo + 16).
fn dataview_access(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let kind = KINDS[(which & 15) as usize].0;
    let write = which & 16 != 0;
    let t = this_view(rt, a.this)?;
    let idx = rt.to_index(rt.arg(&a, 0))?;
    let raw: Option<Raw> = if write { Some(rt.to_raw(kind, rt.arg(&a, 1))?) } else { None };
    let little = rt.truthy(rt.arg(&a, if write { 2 } else { 1 }));
    let size = view_size(rt, &t)?;
    if idx.saturating_add(kind.size()) > size {
        return Err(rt.range_err("Offset is outside the bounds of the DataView"));
    }
    match raw {
        Some(r) => {
            rt.write_raw(t.buffer, t.offset + idx, kind, r, little);
            Ok(Value::UNDEFINED)
        }
        None => rt.read_raw(t.buffer, t.offset + idx, kind, little),
    }
}

pub(super) fn init(rt: &mut Runtime) {
    let dp = rt.proto(P::DataView);
    rt.make_ctor("DataView", 1, dataview_ctor, dp);
    for (i, n) in ["buffer", "byteLength", "byteOffset"].into_iter().enumerate() {
        rt.getter_magic(dp, n, dataview_getter, i as i32);
    }
    for (i, (kind, _, name)) in KINDS.into_iter().enumerate() {
        if kind == TKind::U8C {
            continue;
        }
        let n = name.trim_end_matches("Array");
        rt.method_magic(dp, &format!("get{n}"), 1, dataview_access, i as i32);
        rt.method_magic(dp, &format!("set{n}"), 2, dataview_access, i as i32 | 16);
    }
    rt.tag(dp, "DataView");
}
