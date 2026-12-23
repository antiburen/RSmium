//! Metodos de `%TypedArray%.prototype` que recorren los elementos: busquedas, recorridos con
//! funcion, `sort`, `reverse`, `toReversed` y `with`.
//!
//! Todos miden la vista despues de ejecutar codigo del script (conversiones, comparadores, la propia
//! funcion): lo que haya quedado fuera al encoger o separar el buffer se lee como `undefined` y no se
//! escribe.

use super::typed::{KINDS, RUN, Raw, is_big, load, store};
use crate::bigint::Big;
use crate::builtins::*;

/// Bytes que se leen de una tanda al buscar.
const BLOCK: usize = 4096;

/// indexOf (0), lastIndexOf (1), includes (2).
fn typed_search(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (o, t) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    let missing = if which == 2 { Value::FALSE } else { Value::int(-1) };
    if len == 0 {
        return Ok(missing);
    }
    // El primer indice que se mira (el ultimo, para lastIndexOf).
    let k = if which == 1 {
        let n = if a.argc > 1 { rt.to_integer(rt.arg(&a, 1))? } else { len as f64 - 1.0 };
        let k = if n >= 0.0 { n.min(len as f64 - 1.0) } else { len as f64 + n };
        if k < 0.0 {
            return Ok(missing);
        }
        k as usize
    } else {
        let n = rt.to_integer(rt.arg(&a, 1))?;
        if n >= len as f64 {
            return Ok(missing);
        }
        if n >= 0.0 { n as usize } else { (len as f64 + n).max(0.0) as usize }
    };
    let search = rt.arg(&a, 0);
    // La conversion del indice pudo encoger o separar el buffer.
    let now = rt.view_len(&t).unwrap_or(0).min(len);
    // Para includes lo que quedo fuera se lee como `undefined`.
    if which == 2 && search.is_undefined() && now < len {
        return Ok(Value::TRUE);
    }
    let (from, to) = if which == 1 { (0, now.min(k + 1)) } else { (k, now) };
    let target = match search.v() {
        V::Num(n) if !is_big(t.kind) => Raw::Num(n),
        V::Big(b) if is_big(t.kind) => {
            let big = rt.big(b);
            let bits = big.wrap64();
            let back = if t.kind == TKind::I64 { Big::from_i64(bits as i64) } else { Big::from_u64(bits) };
            if back != *big {
                return Ok(missing);
            }
            Raw::Int(bits)
        }
        _ => return Ok(missing),
    };
    let found = rt.scan(&t, from, to, target, which)?;
    Ok(match found {
        Some(i) if which != 2 => Value::number(i as f64),
        Some(_) => Value::TRUE,
        None => missing,
    })
}

impl Runtime {
    /// Busca `target` en los elementos `from..to` de la vista (desde el final para lastIndexOf), por
    /// bloques. `includes` (2) tambien encuentra NaN.
    fn scan(&mut self, t: &TypedData, from: usize, to: usize, target: Raw, which: i32) -> Res<Option<usize>> {
        let size = t.kind.size();
        let per = (BLOCK / size).min(RUN);
        let mut bytes = [0u8; BLOCK];
        let mut run = [0f64; RUN];
        let (mut lo, mut hi) = (from, to.max(from));
        while lo < hi {
            let k = per.min(hi - lo);
            let first = if which == 1 { hi - k } else { lo };
            self.work(k)?;
            let chunk = &mut bytes[..k * size];
            if !self.buf(t.buffer).is_some_and(|b| b.read(t.offset + first * size, chunk)) {
                return Ok(None);
            }
            let hit: Option<usize> = match target {
                Raw::Num(x) => {
                    load(t.kind, chunk, &mut run[..k]);
                    let eq = |v: &f64| *v == x || (which == 2 && x.is_nan() && v.is_nan());
                    if which == 1 { run[..k].iter().rposition(eq) } else { run[..k].iter().position(eq) }
                }
                Raw::Int(x) => {
                    let x = x.to_le_bytes();
                    let eq = |c: &[u8; 8]| *c == x;
                    let words = chunk.as_chunks::<8>().0;
                    if which == 1 { words.iter().rposition(eq) } else { words.iter().position(eq) }
                }
            };
            if let Some(i) = hit {
                return Ok(Some(first + i));
            }
            if which == 1 {
                hi = first;
            } else {
                lo += k;
            }
        }
        Ok(None)
    }
    /// Bytes de los `n` primeros elementos de la vista.
    fn view_bytes(&self, t: &TypedData, n: usize) -> Vec<u8> {
        let mut out = vec![0; n * t.kind.size()];
        if !self.buf(t.buffer).is_some_and(|b| b.read(t.offset, &mut out)) {
            out.clear();
        }
        out
    }
    /// Un typed array nuevo del mismo tipo (sin especie) con `len` elementos a cero.
    fn typed_same(&mut self, kind: TKind, len: usize) -> Res<(ObjId, TypedData)> {
        let p = KINDS.iter().find(|k| k.0 == kind).map_or(P::Uint8, |k| k.1);
        let proto = Value::obj(self.proto(p));
        let out = self.typed_alloc(kind, len, proto)?;
        let t = self.tdata(out).unwrap_or(TypedData { buffer: out, offset: 0, length: Some(0), bound: None, kind });
        Ok((out, t))
    }
}

/// every (0), some (1), forEach (2), find (3), findIndex (4), findLast (5), findLastIndex (6).
fn typed_each(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (o, _) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    let f = rt.arg(&a, 0);
    if !rt.is_callable(f) {
        return Err(rt.not_fn(f));
    }
    let this_arg = rt.arg(&a, 1);
    let mut cb = rt.callback(f);
    let mark = rt.tmp.len();
    for step in 0..len {
        let i = if which >= 5 { len - 1 - step } else { step };
        let v = rt.typed_get(o, i).unwrap_or(Value::UNDEFINED);
        rt.keep(v);
        let r = rt.call_cb(&mut cb, this_arg, &[v, Value::number(i as f64), a.this])?;
        let yes = rt.truthy(r);
        match which {
            0 if !yes => return Ok(Value::FALSE),
            1 if yes => return Ok(Value::TRUE),
            3 | 5 if yes => return Ok(v),
            4 | 6 if yes => return Ok(Value::number(i as f64)),
            _ => {}
        }
        rt.tmp.truncate(mark);
    }
    Ok(match which {
        0 => Value::TRUE,
        1 => Value::FALSE,
        4 | 6 => Value::int(-1),
        _ => Value::UNDEFINED,
    })
}

/// reduce (0) y reduceRight (1).
fn typed_reduce(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (o, _) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    let f = rt.arg(&a, 0);
    if !rt.is_callable(f) {
        return Err(rt.not_fn(f));
    }
    let index = |step: usize| if which == 1 { len - 1 - step } else { step };
    let mut step = 0;
    let mut acc = if a.argc > 1 {
        rt.arg(&a, 1)
    } else {
        if len == 0 {
            return Err(rt.type_err("Reduce of empty array with no initial value"));
        }
        step = 1;
        rt.typed_get(o, index(0)).unwrap_or(Value::UNDEFINED)
    };
    let mut cb = rt.callback(f);
    let mark = rt.tmp.len();
    for step in step..len {
        rt.tmp.truncate(mark);
        rt.keep(acc);
        let i = index(step);
        let v = rt.typed_get(o, i).unwrap_or(Value::UNDEFINED);
        rt.keep(v);
        acc = rt.call_cb(&mut cb, Value::UNDEFINED, &[acc, v, Value::number(i as f64), a.this])?;
    }
    Ok(acc)
}

fn typed_reverse(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    rt.work(len)?;
    let size = t.kind.size();
    let mut bytes = rt.view_bytes(&t, len);
    reverse_elements(&mut bytes, size);
    rt.write_span(t.buffer, t.offset, bytes.len(), |d| d.copy_from_slice(&bytes));
    Ok(a.this)
}

/// Invierte el orden de los elementos de `size` bytes.
fn reverse_elements(bytes: &mut [u8], size: usize) {
    bytes.reverse();
    if size > 1 {
        for c in bytes.chunks_exact_mut(size) {
            c.reverse();
        }
    }
}

fn typed_to_reversed(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    let (out, nt) = rt.typed_same(t.kind, len)?;
    rt.work(len)?;
    let mut bytes = rt.view_bytes(&t, len);
    reverse_elements(&mut bytes, t.kind.size());
    rt.write_span(nt.buffer, 0, bytes.len(), |d| d.copy_from_slice(&bytes));
    Ok(Value::obj(out))
}

fn typed_with(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    let i = rt.to_integer(rt.arg(&a, 0))?;
    let k = if i < 0.0 { len as f64 + i } else { i };
    let raw = rt.to_raw(t.kind, rt.arg(&a, 1))?;
    // El indice vale contra la longitud de ahora (la conversion pudo cambiarla).
    let now = rt.view_len(&t).unwrap_or(0);
    if k < 0.0 || k >= now as f64 {
        return Err(rt.range_err("Invalid typed array index"));
    }
    let k = k as usize;
    // Lo que quedo fuera se lee como `undefined`: no se puede convertir a BigInt.
    if now < len && is_big(t.kind) {
        return Err(rt.type_err("Cannot convert undefined to a BigInt"));
    }
    let (out, nt) = rt.typed_same(t.kind, len)?;
    rt.work(len)?;
    let kept = now.min(len);
    let bytes = rt.view_bytes(&t, kept);
    rt.write_span(nt.buffer, 0, bytes.len(), |d| d.copy_from_slice(&bytes));
    if matches!(t.kind, TKind::F16 | TKind::F32 | TKind::F64) {
        for j in kept..len {
            rt.write_raw(nt.buffer, j * t.kind.size(), t.kind, Raw::Num(f64::NAN), true);
        }
    }
    if k < len {
        rt.write_raw(nt.buffer, k * t.kind.size(), t.kind, raw, true);
    }
    Ok(Value::obj(out))
}

/// Orden numerico sin comparador: -0 antes que +0 y NaN al final.
fn numeric_order(x: &f64, y: &f64) -> std::cmp::Ordering {
    match (x.is_nan(), y.is_nan()) {
        (false, false) => x.total_cmp(y),
        (a, b) => a.cmp(&b),
    }
}

/// Ordena los elementos de `bytes` por su valor.
fn sort_elements(kind: TKind, bytes: &mut [u8]) {
    if is_big(kind) {
        let mut v: Vec<u64> = bytes.as_chunks::<8>().0.iter().map(|c| u64::from_le_bytes(*c)).collect();
        if kind == TKind::I64 {
            v.sort_unstable_by_key(|&x| x as i64);
        } else {
            v.sort_unstable();
        }
        for (c, x) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(v) {
            *c = x.to_le_bytes();
        }
        return;
    }
    let mut v = vec![0f64; bytes.len() / kind.size()];
    load(kind, bytes, &mut v);
    v.sort_by(numeric_order);
    store(kind, &v, bytes);
}

/// sort (0) y toSorted (1).
fn typed_sort(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let cmp = rt.arg(&a, 0);
    if !cmp.is_undefined() && !rt.is_callable(cmp) {
        return Err(rt.type_err("The comparison function must be either a function or undefined"));
    }
    let (o, t) = rt.valid_typed(a.this)?;
    let len = rt.typed_len(o);
    let dst = if which == 0 { o } else { rt.typed_same(t.kind, len)?.0 };
    if cmp.is_undefined() {
        rt.charge(len * 8)?;
        rt.work(len * (usize::BITS - len.leading_zeros()) as usize)?;
        let mut bytes = rt.view_bytes(&t, len);
        sort_elements(t.kind, &mut bytes);
        if let Some(d) = rt.tdata(dst) {
            rt.write_span(d.buffer, d.offset, bytes.len(), |out| out.copy_from_slice(&bytes));
        }
        return Ok(Value::obj(dst));
    }
    let mark = rt.tmp.len();
    let mut vals = Vec::with_capacity(len);
    for i in 0..len {
        let v = rt.typed_get(o, i).unwrap_or(Value::UNDEFINED);
        rt.keep(v);
        vals.push(v);
    }
    rt.charge(len * 8)?;
    rt.sort_values(&mut vals, cmp)?;
    // El comparador pudo encoger o separar el buffer: lo que quede fuera no se escribe.
    for (i, &v) in vals.iter().enumerate() {
        rt.typed_set(dst, i, v)?;
    }
    rt.tmp.truncate(mark);
    Ok(Value::obj(dst))
}

pub(super) fn init(rt: &mut Runtime) {
    let tp = rt.proto(P::TypedArray);
    for (i, n) in ["indexOf", "lastIndexOf", "includes"].into_iter().enumerate() {
        rt.method_magic(tp, n, 1, typed_search, i as i32);
    }
    for (i, n) in ["every", "some", "forEach", "find", "findIndex", "findLast", "findLastIndex"].into_iter().enumerate() {
        rt.method_magic(tp, n, 1, typed_each, i as i32);
    }
    rt.method_magic(tp, "reduce", 1, typed_reduce, 0);
    rt.method_magic(tp, "reduceRight", 1, typed_reduce, 1);
    rt.method(tp, "reverse", 0, typed_reverse);
    rt.method_magic(tp, "sort", 1, typed_sort, 0);
    rt.method_magic(tp, "toSorted", 1, typed_sort, 1);
    rt.method(tp, "toReversed", 0, typed_to_reversed);
    rt.method(tp, "with", 2, typed_with);
}
