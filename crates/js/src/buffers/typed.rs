//! ArrayBuffer, TypedArrays y DataView.

use crate::builtins::iter::{IT_ENTRIES, IT_KEYS, IT_VALUES};
use crate::builtins::*;
use crate::bigint::Big;

/// Tamano maximo de un ArrayBuffer.
const MAX_BUFFER: usize = 1 << 31;

const KINDS: [(TKind, P, &str); 11] = [
    (TKind::I8, P::Int8, "Int8Array"),
    (TKind::U8, P::Uint8, "Uint8Array"),
    (TKind::U8C, P::Uint8C, "Uint8ClampedArray"),
    (TKind::I16, P::Int16, "Int16Array"),
    (TKind::U16, P::Uint16, "Uint16Array"),
    (TKind::I32, P::Int32, "Int32Array"),
    (TKind::U32, P::Uint32, "Uint32Array"),
    (TKind::F32, P::F32, "Float32Array"),
    (TKind::F64, P::F64, "Float64Array"),
    (TKind::I64, P::BigI64, "BigInt64Array"),
    (TKind::U64, P::BigU64, "BigUint64Array"),
];

/// Valor ya convertido, listo para escribir en un buffer.
#[derive(Clone, Copy)]
enum Raw {
    Num(f64),
    Int(u64),
}

fn is_big(k: TKind) -> bool {
    matches!(k, TKind::I64 | TKind::U64)
}

fn encode(k: TKind, v: Raw, little: bool) -> ([u8; 8], usize) {
    let mut out = [0u8; 8];
    let n = k.size();
    let (f, i) = match v {
        Raw::Num(f) => (if f.is_nan() { f64::NAN } else { f }, crate::numconv::to_uint64(f)),
        Raw::Int(i) => (i as f64, i),
    };
    let bytes: [u8; 8] = match k {
        TKind::U8C => {
            // Redondeo al par mas cercano con saturacion.
            let c = if f.is_nan() { 0.0 } else { f.clamp(0.0, 255.0) };
            let r = c.round_ties_even();
            (r as u64).to_le_bytes()
        }
        TKind::F32 => {
            let mut b = [0u8; 8];
            b[..4].copy_from_slice(&(f as f32).to_le_bytes());
            b
        }
        TKind::F64 => f.to_le_bytes(),
        _ => i.to_le_bytes(),
    };
    out[..n].copy_from_slice(&bytes[..n]);
    if !little {
        out[..n].reverse();
    }
    (out, n)
}

/// Copiar de `from` a `to` deja los mismos bytes que convertir elemento a elemento (entre tipos
/// iguales, ademas, se conservan los bits de un NaN).
fn same_bytes(from: TKind, to: TKind) -> bool {
    use TKind::*;
    from == to || matches!((from, to), (I8 | U8 | U8C, I8 | U8) | (U8, U8C) | (I16, U16) | (U16, I16) | (I32, U32) | (U32, I32) | (I64, U64) | (U64, I64))
}

/// Elementos que se convierten de una tanda (como numeros, en la pila).
const RUN: usize = 256;

/// Lee elementos de tipo `k` como numeros. Los BigInt nunca se convierten: sus bytes se copian.
fn load(k: TKind, src: &[u8], out: &mut [f64]) {
    fn each<const N: usize>(src: &[u8], out: &mut [f64], f: impl Fn([u8; N]) -> f64) {
        for (o, c) in out.iter_mut().zip(src.as_chunks::<N>().0) {
            *o = f(*c);
        }
    }
    match k {
        TKind::I8 => each(src, out, |b: [u8; 1]| f64::from(b[0] as i8)),
        TKind::U8 | TKind::U8C => each(src, out, |b: [u8; 1]| f64::from(b[0])),
        TKind::I16 => each(src, out, |b| f64::from(i16::from_le_bytes(b))),
        TKind::U16 => each(src, out, |b| f64::from(u16::from_le_bytes(b))),
        TKind::I32 => each(src, out, |b| f64::from(i32::from_le_bytes(b))),
        TKind::U32 => each(src, out, |b| f64::from(u32::from_le_bytes(b))),
        TKind::F32 => each(src, out, |b| f64::from(f32::from_le_bytes(b))),
        TKind::F64 => each(src, out, f64::from_le_bytes),
        TKind::I64 | TKind::U64 => {}
    }
}

/// Escribe numeros como elementos de tipo `k`, con las mismas reglas que [`encode`].
fn store(k: TKind, src: &[f64], dst: &mut [u8]) {
    fn each<const N: usize>(src: &[f64], dst: &mut [u8], f: impl Fn(f64) -> [u8; N]) {
        for (c, &v) in dst.as_chunks_mut::<N>().0.iter_mut().zip(src) {
            *c = f(v);
        }
    }
    let int = crate::numconv::to_int32;
    let canonical = |v: f64| if v.is_nan() { f64::NAN } else { v };
    match k {
        TKind::I8 | TKind::U8 => each(src, dst, |v| [int(v) as u8]),
        // NaN pasa a 0 en la conversion a entero.
        TKind::U8C => each(src, dst, |v| [v.clamp(0.0, 255.0).round_ties_even() as u8]),
        TKind::I16 | TKind::U16 => each(src, dst, |v| (int(v) as u16).to_le_bytes()),
        TKind::I32 | TKind::U32 => each(src, dst, |v| int(v).to_le_bytes()),
        TKind::F32 => each(src, dst, |v| (canonical(v) as f32).to_le_bytes()),
        TKind::F64 => each(src, dst, |v| canonical(v).to_le_bytes()),
        TKind::I64 | TKind::U64 => {}
    }
}

/// Convierte los elementos de `src` en los de `dst` (tantos como quepan en ambos).
fn convert(from: TKind, src: &[u8], to: TKind, dst: &mut [u8]) {
    if same_bytes(from, to) {
        dst.copy_from_slice(src);
        return;
    }
    let mut run = [0f64; RUN];
    for (s, d) in src.chunks(RUN * from.size()).zip(dst.chunks_mut(RUN * to.size())) {
        let n = s.len() / from.size();
        load(from, s, &mut run[..n]);
        store(to, &run[..n], d);
    }
}

/// Rellena `d` repitiendo `pattern`, de 1, 2, 4 u 8 bytes.
fn repeat(d: &mut [u8], pattern: &[u8]) {
    if pattern.iter().all(|&b| b == pattern[0]) {
        d.fill(pattern[0]);
        return;
    }
    let mut done = pattern.len().min(d.len());
    d[..done].copy_from_slice(&pattern[..done]);
    // Se duplica lo ya escrito, sin salir de la cache: cada tramo es multiplo del patron.
    while done < d.len() {
        let step = done.min(d.len() - done).min(1 << 16);
        d.copy_within(..step, done);
        done += step;
    }
}

impl Runtime {
    fn tdata(&self, o: ObjId) -> Option<TypedData> {
        match &self.heap.obj(o).kind {
            Kind::Typed(t) | Kind::DataView(t) => Some(**t),
            _ => None,
        }
    }
    fn buf(&self, b: ObjId) -> Option<&BufData> {
        match &self.heap.obj(b).kind {
            Kind::Buffer(d) => Some(d),
            _ => None,
        }
    }
    pub(crate) fn typed_out_of_bounds(&self, o: ObjId) -> bool {
        match self.tdata(o) {
            Some(t) => self.buf(t.buffer).is_none_or(|b| b.detached || t.offset + t.length.unwrap_or(0) * t.kind.size() > b.len()),
            None => true,
        }
    }
    /// Longitud en elementos (0 si el buffer esta separado).
    pub(crate) fn typed_len(&self, o: ObjId) -> usize {
        if self.typed_out_of_bounds(o) {
            return 0;
        }
        self.tdata(o).and_then(|t| t.length).unwrap_or(0)
    }
    fn read_raw(&mut self, buffer: ObjId, off: usize, k: TKind, little: bool) -> Res<Value> {
        let n = k.size();
        let mut b = [0u8; 8];
        match self.buf(buffer) {
            Some(d) => match d.data.get(off..off + n) {
                Some(s) => b[..n].copy_from_slice(s),
                // `SharedArrayBuffer` (su `data` esta vacio): por la memoria compartida.
                None if d.shared.is_some() && d.read(off, &mut b[..n]) => {}
                None => return Ok(Value::UNDEFINED),
            },
            None => return Ok(Value::UNDEFINED),
        }
        if !little {
            b[..n].reverse();
        }
        Ok(match k {
            TKind::I8 => Value::int(b[0] as i8 as i32),
            TKind::U8 | TKind::U8C => Value::int(b[0] as i32),
            TKind::I16 => Value::int(i16::from_le_bytes([b[0], b[1]]) as i32),
            TKind::U16 => Value::int(u16::from_le_bytes([b[0], b[1]]) as i32),
            TKind::I32 => Value::int(i32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            TKind::U32 => Value::number(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64),
            TKind::F32 => Value::number(f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64),
            TKind::F64 => Value::number(f64::from_le_bytes(b)),
            TKind::I64 => self.new_big(Big::from_i64(i64::from_le_bytes(b)))?,
            TKind::U64 => self.new_big(Big::from_u64(u64::from_le_bytes(b)))?,
        })
    }
    fn write_raw(&mut self, buffer: ObjId, off: usize, k: TKind, v: Raw, little: bool) {
        let (bytes, n) = encode(k, v, little);
        if let Kind::Buffer(d) = &mut self.heap.obj_mut(buffer).kind {
            match d.data.get_mut(off..off + n) {
                Some(s) => s.copy_from_slice(&bytes[..n]),
                None => {
                    d.write(off, &bytes[..n]);
                }
            }
        }
    }
    /// Los dos buffers ven los mismos bytes: el mismo objeto o la misma memoria compartida.
    fn same_block(&self, a: ObjId, b: ObjId) -> bool {
        let shared = |x: ObjId| self.buf(x).and_then(|d| d.shared.as_ref());
        a == b || matches!((shared(a), shared(b)), (Some(x), Some(y)) if std::sync::Arc::ptr_eq(x, y))
    }
    /// Entrega a `f` los `len` bytes desde `off` para que los escriba todos (con memoria compartida
    /// es un tramo intermedio, no su contenido). Fuera de rango no hace nada.
    fn write_span(&mut self, buffer: ObjId, off: usize, len: usize, f: impl FnOnce(&mut [u8])) {
        let Kind::Buffer(d) = &mut self.heap.obj_mut(buffer).kind else { return };
        if d.shared.is_some() {
            let mut tmp = vec![0; len];
            f(&mut tmp);
            d.write(off, &tmp);
        } else if let Some(s) = off.checked_add(len).and_then(|e| d.data.get_mut(off..e)) {
            f(s);
        }
    }
    /// `memmove` dentro de un buffer.
    fn move_bytes(&mut self, buffer: ObjId, src: usize, dst: usize, n: usize) {
        if let Kind::Buffer(d) = &mut self.heap.obj_mut(buffer).kind
            && src + n <= d.len()
            && dst + n <= d.len()
        {
            match &d.shared {
                Some(m) => {
                    m.copy_within(src, dst, n);
                }
                None => d.data.copy_within(src..src + n, dst),
            }
        }
    }
    /// Copia byte a byte hacia delante (lo que pide `slice`): si el destino empieza dentro del
    /// origen, lo ya copiado se repite.
    fn copy_forward(&mut self, buffer: ObjId, src: usize, dst: usize, n: usize) {
        let step = if dst > src && dst - src < n { dst - src } else { n };
        let mut done = 0;
        while done < n {
            let k = step.min(n - done);
            self.move_bytes(buffer, src + done, dst + done, k);
            done += k;
        }
    }
    /// Pasa `n` elementos de un tipado (tipo, buffer, byte inicial) a otro como si se leyeran todos
    /// antes de escribir. No ejecuta codigo del script; los rangos vienen validados.
    fn copy_elements(&mut self, src: (TKind, ObjId, usize), dst: (TKind, ObjId, usize), n: usize) {
        let ((from, sb, soff), (to, db, doff)) = (src, dst);
        if sb == db && same_bytes(from, to) {
            self.move_bytes(db, soff, doff, n * from.size());
        } else if self.same_block(sb, db) {
            // Pueden solaparse: se aparta todo el origen.
            let mut tmp = vec![0; n * from.size()];
            if self.buf(sb).is_some_and(|b| b.read(soff, &mut tmp)) {
                self.write_span(db, doff, n * to.size(), |d| convert(from, &tmp, to, d));
            }
        } else {
            let mut tmp = [0u8; 4096];
            let per = tmp.len() / 8;
            for first in (0..n).step_by(per) {
                let k = per.min(n - first);
                let s = &mut tmp[..k * from.size()];
                if !self.buf(sb).is_some_and(|b| b.read(soff + first * from.size(), s)) {
                    return;
                }
                self.write_span(db, doff + first * to.size(), k * to.size(), |d| convert(from, s, to, d));
            }
        }
    }
    /// Longitud de un array denso cuyos elementos son todos numeros: leerlos y convertirlos no
    /// puede ejecutar codigo del script.
    fn number_array(&self, o: ObjId) -> Option<usize> {
        if !self.is_dense(o) {
            return None;
        }
        let e = self.heap.obj(o).elems();
        e.iter().all(|v| v.as_number().is_some()).then_some(e.len())
    }
    /// Escribe los numeros de un array (ver `number_array`) como elementos desde el byte `off`.
    fn copy_numbers(&mut self, src: ObjId, kind: TKind, buffer: ObjId, off: usize) {
        let n = self.heap.obj(src).elems().len();
        let mut run = [0f64; RUN];
        for first in (0..n).step_by(RUN) {
            let k = RUN.min(n - first);
            for (o, v) in run.iter_mut().zip(&self.heap.obj(src).elems()[first..first + k]) {
                *o = v.as_number().unwrap_or(f64::NAN);
            }
            self.write_span(buffer, off + first * kind.size(), k * kind.size(), |d| store(kind, &run[..k], d));
        }
    }
    /// Convierte un valor JS al tipo de elemento (puede ejecutar codigo del script).
    fn to_raw(&mut self, k: TKind, v: Value) -> Res<Raw> {
        if is_big(k) {
            return Ok(Raw::Int(self.to_bigint(v)?.wrap64()));
        }
        Ok(Raw::Num(match v.as_number() {
            Some(n) => n,
            None => self.to_number(v)?,
        }))
    }
    pub(crate) fn typed_get(&mut self, o: ObjId, i: usize) -> Option<Value> {
        let t = self.tdata(o)?;
        if i >= self.typed_len(o) {
            return None;
        }
        // Los enteros pequenos no asignan; solo los BigInt pueden fallar por memoria.
        self.read_raw(t.buffer, t.offset + i * t.kind.size(), t.kind, true).ok()
    }
    pub(crate) fn typed_set(&mut self, o: ObjId, i: usize, v: Value) -> Res<()> {
        let Some(t) = self.tdata(o) else { return Ok(()) };
        let raw = self.to_raw(t.kind, v)?;
        if i < self.typed_len(o) {
            self.write_raw(t.buffer, t.offset + i * t.kind.size(), t.kind, raw, true);
        }
        Ok(())
    }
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
    fn new_typed(&mut self, kind: TKind, buffer: ObjId, offset: usize, length: usize, proto: Value) -> ObjId {
        self.new_obj_proto(proto, Kind::Typed(Box::new(TypedData { buffer, offset, length: Some(length), kind })))
    }
    /// Crea un typed array del tipo dado con buffer propio.
    fn typed_alloc(&mut self, kind: TKind, len: usize, proto: Value) -> Res<ObjId> {
        if len > MAX_BUFFER / kind.size() {
            return Err(self.range_err("Invalid typed array length"));
        }
        let bp = Value::obj(self.proto(P::ArrayBuffer));
        let b = self.new_buffer(len * kind.size(), bp)?;
        Ok(self.new_typed(kind, b, 0, len, proto))
    }
    /// Valida que `v` sea un typed array utilizable.
    fn valid_typed(&mut self, v: Value) -> Res<(ObjId, TypedData)> {
        if let Some(o) = v.as_obj()
            && matches!(self.heap.obj(o).kind, Kind::Typed(_))
            && let Some(t) = self.tdata(o)
        {
            if self.typed_out_of_bounds(o) {
                return Err(self.type_err("Cannot perform operation on a detached ArrayBuffer"));
            }
            return Ok((o, t));
        }
        Err(self.type_err("this is not a typed array."))
    }
    /// TypedArraySpeciesCreate con una longitud.
    fn typed_species(&mut self, o: ObjId, t: &TypedData, len: usize) -> Res<(ObjId, TypedData)> {
        let default = KINDS.iter().find(|k| k.0 == t.kind).map_or(P::Uint8, |k| k.1);
        let dc = Value::obj(self.typed_ctor_of(default));
        let c = self.species_ctor(o, dc)?;
        if c == dc {
            let proto = Value::obj(self.proto(default));
            let n = self.typed_alloc(t.kind, len, proto)?;
            let nt = self.tdata(n).unwrap_or(*t);
            return Ok((n, nt));
        }
        let r = self.construct(c, &[Value::number(len as f64)], c)?;
        let (n, nt) = self.valid_typed(r)?;
        if is_big(nt.kind) != is_big(t.kind) {
            return Err(self.type_err("Content type mismatch between typed arrays"));
        }
        if self.typed_len(n) < len {
            return Err(self.type_err("Species constructor returned a typed array that is too small"));
        }
        Ok((n, nt))
    }
    fn typed_ctor_of(&mut self, p: P) -> ObjId {
        let i = KINDS.iter().position(|k| k.1 == p).map_or(0, |i| i + 1);
        self.typed_ctors.get(i).copied().unwrap_or(self.proto(p))
    }
}

// ---- ArrayBuffer ----
fn buffer_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor ArrayBuffer requires 'new'"));
    }
    let len = rt.to_index(rt.arg(&a, 0))?;
    let proto = rt.proto_from_ctor(a.new_target, P::ArrayBuffer)?;
    Ok(Value::obj(rt.new_buffer(len, proto)?))
}
fn this_buffer(rt: &mut Runtime, v: Value) -> Res<ObjId> {
    match v.as_obj() {
        Some(o) if matches!(&rt.heap.obj(o).kind, Kind::Buffer(d) if d.shared.is_none()) => Ok(o),
        _ => Err(rt.type_err("Method ArrayBuffer.prototype method called on incompatible receiver")),
    }
}
fn buffer_byte_length(rt: &mut Runtime, a: Args) -> Res<Value> {
    let b = this_buffer(rt, a.this)?;
    Ok(Value::number(rt.buf(b).map_or(0, |d| d.len()) as f64))
}
fn buffer_is_view(rt: &mut Runtime, a: Args) -> Res<Value> {
    Ok(Value::boolean(rt.arg(&a, 0).as_obj().is_some_and(|o| matches!(rt.heap.obj(o).kind, Kind::Typed(_) | Kind::DataView(_)))))
}
fn buffer_slice(rt: &mut Runtime, a: Args) -> Res<Value> {
    let b = this_buffer(rt, a.this)?;
    if rt.buf(b).is_some_and(|d| d.detached) {
        return Err(rt.type_err("Cannot perform ArrayBuffer.prototype.slice on a detached ArrayBuffer"));
    }
    let len = rt.buf(b).map_or(0, |d| d.data.len());
    let start = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let end = rt.rel_index(rt.arg(&a, 1), len, len)?;
    let n = end.saturating_sub(start);
    let default = Value::obj(rt.typed_ctor_of(P::ArrayBuffer));
    let c = rt.species_ctor(b, default)?;
    let r = rt.construct(c, &[Value::number(n as f64)], c)?;
    let nb = this_buffer(rt, r)?;
    if rt.buf(nb).is_some_and(|d| d.detached) {
        return Err(rt.type_err("Species constructor returned a detached ArrayBuffer"));
    }
    if nb == b {
        return Err(rt.type_err("ArrayBuffer subclass returned this from species constructor"));
    }
    if rt.buf(nb).map_or(0, |d| d.data.len()) < n {
        return Err(rt.type_err("Species constructor returned a too small ArrayBuffer"));
    }
    // El constructor de especie pudo separar el original.
    if rt.buf(b).is_some_and(|d| d.detached) {
        return Err(rt.type_err("Cannot perform ArrayBuffer.prototype.slice on a detached ArrayBuffer"));
    }
    rt.copy_elements((TKind::U8, b, start), (TKind::U8, nb, 0), n);
    Ok(r)
}

// ---- TypedArray ----
fn typed_abstract_ctor(rt: &mut Runtime, _: Args) -> Res<Value> {
    Err(rt.type_err("Abstract class TypedArray not directly constructable"))
}
fn typed_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (kind, p, name) = KINDS[which as usize];
    if a.new_target.is_empty() {
        return Err(rt.type_err(&format!("Constructor {name} requires 'new'")));
    }
    let proto = rt.proto_from_ctor(a.new_target, p)?;
    let first = rt.arg(&a, 0);
    let Some(src) = first.as_obj() else {
        let len = rt.to_index(first)?;
        return Ok(Value::obj(rt.typed_alloc(kind, len, proto)?));
    };
    if matches!(rt.heap.obj(src).kind, Kind::Buffer(_)) {
        let size = kind.size();
        let offset = rt.to_index(rt.arg(&a, 1))?;
        if !offset.is_multiple_of(size) {
            return Err(rt.range_err(&format!("start offset of {name} should be a multiple of {size}")));
        }
        let l = rt.arg(&a, 2);
        let new_len = if l.is_undefined() { None } else { Some(rt.to_index(l)?) };
        let Some(b) = rt.buf(src) else { return Err(rt.type_err("not a buffer")) };
        if b.detached {
            return Err(rt.type_err("Cannot construct a typed array on a detached ArrayBuffer"));
        }
        let blen = b.len();
        let len = match new_len {
            Some(n) => {
                if offset + n.saturating_mul(size) > blen {
                    return Err(rt.range_err(&format!("Invalid typed array length: {n}")));
                }
                n
            }
            None => {
                if !blen.is_multiple_of(size) || offset > blen {
                    return Err(rt.range_err(&format!("byte length of {name} should be a multiple of {size}")));
                }
                (blen - offset) / size
            }
        };
        return Ok(Value::obj(rt.new_typed(kind, src, offset, len, proto)));
    }
    if matches!(rt.heap.obj(src).kind, Kind::Typed(_)) {
        let (_, st) = rt.valid_typed(first)?;
        if is_big(st.kind) != is_big(kind) {
            return Err(rt.type_err("Cannot mix BigInt and other types, use explicit conversions"));
        }
        let len = rt.typed_len(src);
        let o = rt.typed_alloc(kind, len, proto)?;
        rt.work(len)?;
        if let Some(t) = rt.tdata(o) {
            rt.copy_elements((st.kind, st.buffer, st.offset), (kind, t.buffer, 0), len);
        }
        return Ok(Value::obj(o));
    }
    // Un array de numeros con la iteracion de siempre se copia sin pasar por el iterador.
    let ob = rt.heap.obj(src);
    if matches!(ob.kind, Kind::Array(_))
        && !is_big(kind)
        && ob.shape == ROOT_SHAPE
        && ob.proto.as_obj() == Some(rt.proto(P::Array))
        && rt.array_iter_pristine()
        && let Some(len) = rt.number_array(src)
    {
        let o = rt.typed_alloc(kind, len, proto)?;
        rt.work(len)?;
        if let Some(t) = rt.tdata(o) {
            rt.copy_numbers(src, kind, t.buffer, 0);
        }
        return Ok(Value::obj(o));
    }
    // Iterable u objeto tipo array.
    let using = rt.get_method(first, sym::ITERATOR)?;
    let values = if !using.is_undefined() {
        let it = rt.call(using, first, &[])?;
        let Some(io) = it.as_obj() else { return Err(rt.type_err("Result of the Symbol.iterator method is not an object")) };
        let next = rt.get_o(io, atom::NEXT)?;
        let mut v = Vec::new();
        while let Some(x) = rt.iter_step(it, next)? {
            v.push(x);
            if v.len() & 0xFFF == 0 {
                rt.charge(0x1000 * 8)?;
                rt.work(0x10000)?;
            }
        }
        v
    } else {
        rt.list_from(first)?
    };
    let o = rt.typed_alloc(kind, values.len(), proto)?;
    for (i, &v) in values.iter().enumerate() {
        rt.typed_set(o, i, v)?;
    }
    Ok(Value::obj(o))
}

/// buffer (0), byteLength (1), byteOffset (2), length (3).
fn typed_getter(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let o = match a.this.as_obj() {
        Some(o) if matches!(rt.heap.obj(o).kind, Kind::Typed(_)) => o,
        _ => return Err(rt.type_err("this is not a typed array.")),
    };
    let Some(t) = rt.tdata(o) else { return Ok(Value::UNDEFINED) };
    let len = rt.typed_len(o);
    Ok(match which {
        0 => Value::obj(t.buffer),
        1 => Value::number((len * t.kind.size()) as f64),
        2 => Value::number(if rt.typed_out_of_bounds(o) { 0 } else { t.offset } as f64),
        _ => Value::number(len as f64),
    })
}
fn typed_tag(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(t) = a.this.as_obj().filter(|&o| matches!(rt.heap.obj(o).kind, Kind::Typed(_))).and_then(|o| rt.tdata(o)) else {
        return Ok(Value::UNDEFINED);
    };
    let name = KINDS.iter().find(|k| k.0 == t.kind).map_or("", |k| k.2);
    Ok(rt.str(name))
}
/// Metodo generico de Array aplicado tras validar el receptor.
fn typed_generic(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (_, f) = rt.fn_data(&a);
    let (o, _) = rt.valid_typed(a.this)?;
    let args = rt.args_vec(&a);
    // El metodo de Array usa la longitud interna, no la propiedad `length`.
    rt.forced_len = Some((o, rt.typed_len(o)));
    let r = rt.call(f, a.this, &args);
    rt.forced_len = None;
    r
}
/// keys, values, entries.
fn typed_iter(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (kind, _) = rt.fn_data(&a);
    rt.valid_typed(a.this)?;
    Ok(Value::obj(rt.new_iter(P::ArrayIter, kind as u8, a.this, Value::UNDEFINED)))
}
fn typed_fill(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.valid_typed(a.this)?;
    let raw = rt.to_raw(t.kind, rt.arg(&a, 0))?;
    let len = rt.typed_len(o);
    let start = rt.rel_index(rt.arg(&a, 1), len, 0)?;
    let end = rt.rel_index(rt.arg(&a, 2), len, len)?;
    rt.valid_typed(a.this)?;
    let end = end.min(rt.typed_len(o));
    let n = end.saturating_sub(start);
    rt.work(n)?;
    let (bytes, size) = encode(t.kind, raw, true);
    let off = t.offset + start * size;
    if let Kind::Buffer(d) = &mut rt.heap.obj_mut(t.buffer).kind {
        if d.shared.is_some() {
            let mut tmp = [0u8; 4096];
            repeat(&mut tmp, &bytes[..size]);
            for done in (0..n * size).step_by(tmp.len()) {
                d.write(off + done, &tmp[..tmp.len().min(n * size - done)]);
            }
        } else if let Some(s) = d.data.get_mut(off..off + n * size) {
            repeat(s, &bytes[..size]);
        }
    }
    Ok(a.this)
}
fn typed_copy_within(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    let to = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let from = rt.rel_index(rt.arg(&a, 1), len, 0)?;
    let end = rt.rel_index(rt.arg(&a, 2), len, len)?;
    // Las conversiones pudieron separar el buffer.
    rt.valid_typed(a.this)?;
    let n = end.saturating_sub(from).min(len - to) * t.kind.size();
    let (src, dst) = (t.offset + from * t.kind.size(), t.offset + to * t.kind.size());
    rt.work(n)?;
    rt.move_bytes(t.buffer, src, dst, n);
    Ok(a.this)
}
/// map (0) y filter (1).
fn typed_map(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (o, t) = rt.valid_typed(a.this)?;
    let f = rt.arg(&a, 0);
    if !rt.is_callable(f) {
        return Err(rt.not_fn(f));
    }
    let this_arg = rt.arg(&a, 1);
    let len = rt.typed_len(o);
    let mut cb = rt.callback(f);
    if which == 0 {
        let (out, _) = rt.typed_species(o, &t, len)?;
        let mark = rt.tmp.len();
        for i in 0..len {
            let v = rt.typed_get(o, i).unwrap_or(Value::UNDEFINED);
            let r = rt.call_cb(&mut cb, this_arg, &[v, Value::number(i as f64), a.this])?;
            rt.typed_set(out, i, r)?;
            rt.tmp.truncate(mark);
        }
        return Ok(Value::obj(out));
    }
    let mut kept = Vec::new();
    for i in 0..len {
        let v = rt.typed_get(o, i).unwrap_or(Value::UNDEFINED);
        let r = rt.call_cb(&mut cb, this_arg, &[v, Value::number(i as f64), a.this])?;
        if rt.truthy(r) {
            kept.push(v);
        }
    }
    let (out, _) = rt.typed_species(o, &t, kept.len())?;
    for (i, &v) in kept.iter().enumerate() {
        rt.typed_set(out, i, v)?;
    }
    Ok(Value::obj(out))
}
fn typed_set_method(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = match a.this.as_obj() {
        Some(o) if matches!(rt.heap.obj(o).kind, Kind::Typed(_)) => o,
        _ => return Err(rt.type_err("this is not a typed array.")),
    };
    let off = rt.to_integer(rt.arg(&a, 1))?;
    if off < 0.0 {
        return Err(rt.range_err("offset is out of bounds"));
    }
    let (_, t) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    let src = rt.arg(&a, 0);
    if let Some(so) = src.as_obj()
        && matches!(rt.heap.obj(so).kind, Kind::Typed(_))
    {
        let (_, st) = rt.valid_typed(src)?;
        let n = rt.typed_len(so);
        if off + n as f64 > len as f64 {
            return Err(rt.range_err("offset is out of bounds"));
        }
        if is_big(st.kind) != is_big(t.kind) {
            return Err(rt.type_err("Cannot mix BigInt and other types, use explicit conversions"));
        }
        rt.work(n)?;
        rt.copy_elements((st.kind, st.buffer, st.offset), (t.kind, t.buffer, t.offset + off as usize * t.kind.size()), n);
        return Ok(Value::UNDEFINED);
    }
    let so = rt.to_object(src)?;
    let n = rt.length_of(so)?;
    if off + n as f64 > len as f64 {
        return Err(rt.range_err("offset is out of bounds"));
    }
    if !is_big(t.kind) && rt.number_array(so).is_some() {
        rt.work(n)?;
        rt.copy_numbers(so, t.kind, t.buffer, t.offset + off as usize * t.kind.size());
        return Ok(Value::UNDEFINED);
    }
    for i in 0..n {
        let v = rt.elem(so, i)?;
        rt.typed_set(o, off as usize + i, v)?;
        rt.work(64)?;
    }
    Ok(Value::UNDEFINED)
}
fn typed_slice(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    let start = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let end = rt.rel_index(rt.arg(&a, 1), len, len)?;
    let n = end.saturating_sub(start);
    let (out, nt) = rt.typed_species(o, &t, n)?;
    if n > 0 {
        rt.valid_typed(a.this)?;
        let end = end.min(rt.typed_len(o));
        rt.work(n)?;
        let count = end.saturating_sub(start);
        let from = t.offset + start * t.kind.size();
        if nt.kind == t.kind && nt.buffer == t.buffer {
            rt.copy_forward(t.buffer, from, nt.offset, count * t.kind.size());
        } else if !rt.same_block(t.buffer, nt.buffer) {
            rt.copy_elements((t.kind, t.buffer, from), (nt.kind, nt.buffer, nt.offset), count);
        } else {
            // Otro tipo sobre los mismos bytes: el orden elemento a elemento se ve.
            for (k, i) in (start..end).enumerate() {
                if let Some(v) = rt.typed_get(o, i) {
                    rt.typed_set(out, k, v)?;
                }
            }
        }
    }
    Ok(Value::obj(out))
}
fn typed_subarray(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = match a.this.as_obj() {
        Some(o) if matches!(rt.heap.obj(o).kind, Kind::Typed(_)) => o,
        _ => return Err(rt.type_err("this is not a typed array.")),
    };
    let Some(t) = rt.tdata(o) else { return Ok(Value::UNDEFINED) };
    let len = rt.typed_len(o);
    let start = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let end = rt.rel_index(rt.arg(&a, 1), len, len)?;
    let n = end.saturating_sub(start);
    let default = KINDS.iter().find(|k| k.0 == t.kind).map_or(P::Uint8, |k| k.1);
    let dc = Value::obj(rt.typed_ctor_of(default));
    let c = rt.species_ctor(o, dc)?;
    let off = t.offset + start * t.kind.size();
    let r = rt.construct(c, &[Value::obj(t.buffer), Value::number(off as f64), Value::number(n as f64)], c)?;
    rt.valid_typed(r)?;
    Ok(r)
}
fn sorted(rt: &mut Runtime, o: ObjId, cmp: Value) -> Res<Vec<Value>> {
    let len = rt.typed_len(o);
    let mut vals = Vec::with_capacity(len);
    for i in 0..len {
        vals.push(rt.typed_get(o, i).unwrap_or(Value::UNDEFINED));
    }
    rt.charge(len * 8)?;
    if cmp.is_undefined() {
        // Orden numerico; -0 antes que +0 y NaN al final.
        let mut c = |rt: &mut Runtime, x: Value, y: Value| -> Res<std::cmp::Ordering> {
            Ok(match (x.v(), y.v()) {
                (V::Num(p), V::Num(q)) => p.total_cmp(&q),
                (V::Big(p), V::Big(q)) => rt.big(p).cmp(rt.big(q)),
                _ => std::cmp::Ordering::Equal,
            })
        };
        rt.merge_sort(&mut vals, &mut c)?;
    } else {
        rt.sort_values(&mut vals, cmp)?;
    }
    Ok(vals)
}
/// sort (0) y toSorted (1).
fn typed_sort(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let cmp = rt.arg(&a, 0);
    if !cmp.is_undefined() && !rt.is_callable(cmp) {
        return Err(rt.type_err("The comparison function must be either a function or undefined"));
    }
    let (o, t) = rt.valid_typed(a.this)?;
    let vals = sorted(rt, o, cmp)?;
    let dst = if which == 0 {
        o
    } else {
        let p = KINDS.iter().find(|k| k.0 == t.kind).map_or(P::Uint8, |k| k.1);
        let proto = Value::obj(rt.proto(p));
        rt.typed_alloc(t.kind, vals.len(), proto)?
    };
    for (i, &v) in vals.iter().enumerate() {
        rt.typed_set(dst, i, v)?;
    }
    Ok(Value::obj(dst))
}
fn typed_to_reversed(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    let p = KINDS.iter().find(|k| k.0 == t.kind).map_or(P::Uint8, |k| k.1);
    let proto = Value::obj(rt.proto(p));
    let out = rt.typed_alloc(t.kind, len, proto)?;
    rt.work(len)?;
    for i in 0..len {
        if let Some(v) = rt.typed_get(o, len - 1 - i) {
            rt.typed_set(out, i, v)?;
        }
    }
    Ok(Value::obj(out))
}
fn typed_with(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    let i = rt.to_integer(rt.arg(&a, 0))?;
    let k = if i < 0.0 { len as f64 + i } else { i };
    let raw = rt.to_raw(t.kind, rt.arg(&a, 1))?;
    if k < 0.0 || k >= rt.typed_len(o) as f64 {
        return Err(rt.range_err("Invalid typed array index"));
    }
    let p = KINDS.iter().find(|x| x.0 == t.kind).map_or(P::Uint8, |x| x.1);
    let proto = Value::obj(rt.proto(p));
    let out = rt.typed_alloc(t.kind, len, proto)?;
    rt.work(len)?;
    for j in 0..len {
        if let Some(v) = rt.typed_get(o, j) {
            rt.typed_set(out, j, v)?;
        }
    }
    if let Some(ot) = rt.tdata(out) {
        rt.write_raw(ot.buffer, k as usize * t.kind.size(), t.kind, raw, true);
    }
    Ok(Value::obj(out))
}
fn typed_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    if !rt.is_ctor(a.this) {
        return Err(rt.type_err("%TypedArray%.of: this is not a constructor"));
    }
    let items = rt.args_vec(&a);
    let r = rt.construct(a.this, &[Value::number(items.len() as f64)], a.this)?;
    let (o, _) = rt.valid_typed(r)?;
    if rt.typed_len(o) < items.len() {
        return Err(rt.type_err("Typed array is too small"));
    }
    for (i, &v) in items.iter().enumerate() {
        rt.put(o, PropKey::Index(i as u32), v)?;
    }
    Ok(r)
}
fn typed_from(rt: &mut Runtime, a: Args) -> Res<Value> {
    if !rt.is_ctor(a.this) {
        return Err(rt.type_err("%TypedArray%.from: this is not a constructor"));
    }
    let (src, map_fn, this_arg) = (rt.arg(&a, 0), rt.arg(&a, 1), rt.arg(&a, 2));
    if !map_fn.is_undefined() && !rt.is_callable(map_fn) {
        return Err(rt.not_fn(map_fn));
    }
    let using = rt.get_method(src, sym::ITERATOR)?;
    let values = if !using.is_undefined() {
        let it = rt.call(using, src, &[])?;
        let Some(io) = it.as_obj() else { return Err(rt.type_err("Result of the Symbol.iterator method is not an object")) };
        let next = rt.get_o(io, atom::NEXT)?;
        let mut v = Vec::new();
        while let Some(x) = rt.iter_step(it, next)? {
            v.push(x);
            rt.work(64)?;
        }
        v
    } else {
        let so = rt.to_object(src)?;
        let n = rt.length_of(so)?;
        let mut v = Vec::new();
        for i in 0..n {
            v.push(rt.elem(so, i)?);
            rt.work(64)?;
        }
        v
    };
    let r = rt.construct(a.this, &[Value::number(values.len() as f64)], a.this)?;
    let (o, _) = rt.valid_typed(r)?;
    if rt.typed_len(o) < values.len() {
        return Err(rt.type_err("Typed array is too small"));
    }
    for (i, &v) in values.iter().enumerate() {
        let v = if map_fn.is_undefined() { v } else { rt.call(map_fn, this_arg, &[v, Value::number(i as f64)])? };
        rt.put(o, PropKey::Index(i as u32), v)?;
    }
    Ok(r)
}

// ---- DataView ----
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
    if rt.buf(b).is_some_and(|d| d.detached) {
        return Err(rt.type_err("Cannot construct a DataView on a detached ArrayBuffer"));
    }
    let blen = rt.buf(b).map_or(0, |d| d.len());
    if offset > blen {
        return Err(rt.range_err("Start offset is outside the bounds of the buffer"));
    }
    let l = rt.arg(&a, 2);
    let len = if l.is_undefined() {
        blen - offset
    } else {
        let n = rt.to_index(l)?;
        if offset + n > blen {
            return Err(rt.range_err("Invalid DataView length"));
        }
        n
    };
    let proto = rt.proto_from_ctor(a.new_target, P::DataView)?;
    Ok(Value::obj(rt.new_obj_proto(proto, Kind::DataView(Box::new(TypedData { buffer: b, offset, length: Some(len), kind: TKind::U8 })))))
}
fn this_view(rt: &mut Runtime, v: Value) -> Res<TypedData> {
    match v.as_obj() {
        Some(o) if matches!(rt.heap.obj(o).kind, Kind::DataView(_)) => {
            Ok(rt.tdata(o).unwrap_or(TypedData { buffer: o, offset: 0, length: Some(0), kind: TKind::U8 }))
        }
        _ => Err(rt.type_err("Method DataView.prototype method called on incompatible receiver")),
    }
}
/// buffer (0), byteLength (1), byteOffset (2).
fn dataview_getter(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let t = this_view(rt, a.this)?;
    if which == 0 {
        return Ok(Value::obj(t.buffer));
    }
    if rt.buf(t.buffer).is_none_or(|b| b.detached) {
        return Ok(Value::int(0));
    }
    Ok(Value::number(if which == 1 { t.length.unwrap_or(0) } else { t.offset } as f64))
}
/// Lectura (selector = tipo) o escritura (selector = tipo + 16).
fn dataview_access(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let kind = KINDS[(which & 15) as usize].0;
    let write = which & 16 != 0;
    let t = this_view(rt, a.this)?;
    let idx = rt.to_index(rt.arg(&a, 0))?;
    let raw = if write { Some(rt.to_raw(kind, rt.arg(&a, 1))?) } else { None };
    let little = rt.truthy(rt.arg(&a, if write { 2 } else { 1 }));
    if rt.buf(t.buffer).is_none_or(|b| b.detached) {
        return Err(rt.type_err("Cannot perform operation on a detached ArrayBuffer"));
    }
    if idx + kind.size() > t.length.unwrap_or(0) {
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
    let bp = rt.proto(P::ArrayBuffer);
    let bc = rt.make_ctor("ArrayBuffer", 1, buffer_ctor, bp);
    rt.typed_ctors.push(bc);
    rt.method(bc, "isView", 1, buffer_is_view);
    rt.species_getter(bc);
    rt.getter(bp, "byteLength", buffer_byte_length);
    rt.method(bp, "slice", 2, buffer_slice);
    rt.tag(bp, "ArrayBuffer");

    // %TypedArray%
    let tp = rt.proto(P::TypedArray);
    let tc = rt.native_fn("TypedArray", 0, typed_abstract_ctor);
    rt.heap.obj_mut(tc).flags |= oflags::CTOR;
    rt.heap.add_prop(tc, atom::PROTOTYPE, 0, Value::obj(tp));
    rt.def(tp, atom::CONSTRUCTOR, Value::obj(tc), A_WC);
    rt.protos[P::TypedArrayCtor as usize] = tc;
    rt.method(tc, "from", 1, typed_from);
    rt.method(tc, "of", 0, typed_of);
    rt.species_getter(tc);
    for (i, n) in ["buffer", "byteLength", "byteOffset", "length"].into_iter().enumerate() {
        rt.getter_magic(tp, n, typed_getter, i as i32);
    }
    rt.accessor(tp, sym::TO_STRING_TAG, "[Symbol.toStringTag]", Some(typed_tag), None);
    let ap = rt.proto(P::Array);
    for (n, len) in [
        ("at", 1),
        ("every", 1),
        ("some", 1),
        ("forEach", 1),
        ("find", 1),
        ("findIndex", 1),
        ("findLast", 1),
        ("findLastIndex", 1),
        ("includes", 1),
        ("indexOf", 1),
        ("lastIndexOf", 1),
        ("join", 1),
        ("reduce", 1),
        ("reduceRight", 1),
        ("reverse", 0),
        ("toLocaleString", 0),
    ] {
        let k = rt.key(n);
        if let Own::Data(f, _) = rt.own(ap, k) {
            let w = rt.native_data(n, len, typed_generic, 0, f);
            rt.def(tp, k, Value::obj(w), A_WC);
        }
    }
    if let Own::Data(f, _) = rt.own(ap, atom::TO_STRING) {
        rt.def(tp, atom::TO_STRING, f, A_WC);
    }
    rt.method_magic(tp, "keys", 0, typed_iter, IT_KEYS as i32);
    rt.method_magic(tp, "entries", 0, typed_iter, IT_ENTRIES as i32);
    let values = rt.method_magic(tp, "values", 0, typed_iter, IT_VALUES as i32);
    rt.def(tp, sym::ITERATOR, Value::obj(values), A_WC);
    rt.method(tp, "fill", 1, typed_fill);
    rt.method(tp, "copyWithin", 2, typed_copy_within);
    rt.method_magic(tp, "map", 1, typed_map, 0);
    rt.method_magic(tp, "filter", 1, typed_map, 1);
    rt.method(tp, "set", 1, typed_set_method);
    rt.method(tp, "slice", 2, typed_slice);
    rt.method(tp, "subarray", 2, typed_subarray);
    rt.method_magic(tp, "sort", 1, typed_sort, 0);
    rt.method_magic(tp, "toSorted", 1, typed_sort, 1);
    rt.method(tp, "toReversed", 0, typed_to_reversed);
    rt.method(tp, "with", 2, typed_with);

    let g = rt.global;
    for (i, (kind, p, name)) in KINDS.into_iter().enumerate() {
        let proto = rt.proto(p);
        rt.heap.obj_mut(proto).proto = (Value::obj(tp)).into();
        let c = rt.native_data(name, 3, typed_ctor, i as i32, Value::UNDEFINED);
        rt.typed_ctors.push(c);
        rt.heap.obj_mut(c).flags |= oflags::CTOR;
        rt.heap.obj_mut(c).proto = (Value::obj(tc)).into();
        rt.heap.add_prop(c, atom::PROTOTYPE, 0, Value::obj(proto));
        rt.def(proto, atom::CONSTRUCTOR, Value::obj(c), A_WC);
        let size = Value::int(kind.size() as i32);
        rt.constant(c, "BYTES_PER_ELEMENT", size);
        rt.constant(proto, "BYTES_PER_ELEMENT", size);
        let k = rt.key(name);
        rt.def(g, k, Value::obj(c), A_WC);
    }

    let dp = rt.proto(P::DataView);
    rt.make_ctor("DataView", 1, dataview_ctor, dp);
    for (i, n) in ["buffer", "byteLength", "byteOffset"].into_iter().enumerate() {
        rt.getter_magic(dp, n, dataview_getter, i as i32);
    }
    for (i, n) in ["Int8", "Uint8", "", "Int16", "Uint16", "Int32", "Uint32", "Float32", "Float64", "BigInt64", "BigUint64"].into_iter().enumerate() {
        if n.is_empty() {
            continue;
        }
        rt.method_magic(dp, &format!("get{n}"), 1, dataview_access, i as i32);
        rt.method_magic(dp, &format!("set{n}"), 2, dataview_access, i as i32 | 16);
    }
    rt.tag(dp, "DataView");
}
