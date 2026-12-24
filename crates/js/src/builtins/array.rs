//! Array.

use super::iter::*;
use super::*;
use std::cmp::Ordering;

/// Longitud maxima para la que se reserva memoria de golpe.
const MAX_DENSE: usize = 1 << 26;

impl Runtime {
    /// Array nuevo de longitud `len` sin elementos (huecos).
    pub(crate) fn array_with_len(&mut self, len: f64) -> Res<ObjId> {
        if len < 0.0 || len > 4294967295.0 || len.trunc() != len {
            return Err(self.range_err("Invalid array length"));
        }
        let a = self.new_array(Vec::new());
        self.heap.obj_mut(a).len = len as u32;
        Ok(a)
    }
    /// ArraySpeciesCreate.
    pub(crate) fn array_species(&mut self, original: ObjId, len: usize) -> Res<ObjId> {
        if !self.is_array(Value::obj(original))? {
            return self.array_with_len(len as f64);
        }
        let mut c = self.get_o(original, atom::CONSTRUCTOR)?;
        if c == Value::obj(self.proto(P::ArrayCtor)) {
            // Camino habitual: el constructor intrinseco y su especie sin modificar.
            let ctor = self.proto(P::ArrayCtor);
            if let Own::Acc(g, ..) = self.own(ctor, sym::SPECIES) {
                if g == Value::obj(self.proto(P::ArraySpecies)) {
                    return self.array_with_len(len as f64);
                }
                let s = self.get_o(ctor, sym::SPECIES)?;
                if s == c {
                    return self.array_with_len(len as f64);
                }
                c = s;
            }
        } else if let Some(co) = c.as_obj() {
            // El `Array` de otro realm cuenta como si no hubiera constructor.
            if self.is_ctor(c) {
                let realm = self.function_realm(co)?;
                if realm != self.heap.realm && co == self.intrinsic_in(realm, P::ArrayCtor) {
                    return self.array_with_len(len as f64);
                }
            }
            c = self.get_o(co, sym::SPECIES)?;
            if c.is_null() {
                c = Value::UNDEFINED;
            }
        }
        if c.is_undefined() {
            return self.array_with_len(len as f64);
        }
        if !self.is_ctor(c) {
            return Err(self.type_err("object.constructor[Symbol.species] is not a constructor"));
        }
        let r = self.construct(c, &[Value::number(len as f64)], c)?;
        r.as_obj().ok_or_else(|| self.type_err("species constructor did not return an object"))
    }
    /// Lee `o[i]` con acceso directo si es un array denso. Como `get`, lo leido sigue valido
    /// aunque el codigo que corra despues lo suelte.
    #[inline]
    pub(crate) fn elem(&mut self, o: ObjId, i: usize) -> Res<Value> {
        let v = self.elem_unkept(o, i)?;
        Ok(self.keep(v))
    }
    /// Como [`Runtime::elem`] sin sujetar lo leido por la via rapida: solo para pasarlo enseguida a
    /// quien lo sujeta (los argumentos de una llamada), sin ejecutar nada antes ni usarlo despues.
    #[inline]
    pub(crate) fn elem_unkept(&mut self, o: ObjId, i: usize) -> Res<Value> {
        let ob = self.heap.obj(o);
        if matches!(ob.kind, Kind::Array(_))
            && let Some(&v) = ob.elems().get(i)
            && !v.is_empty()
        {
            return Ok(v);
        }
        let k = self.index_key(i);
        self.get_o(o, k)
    }
    pub(crate) fn has_elem(&mut self, o: ObjId, i: usize) -> Res<bool> {
        let ob = self.heap.obj(o);
        if matches!(ob.kind, Kind::Array(_))
            && let Some(&v) = ob.elems().get(i)
            && !v.is_empty()
        {
            return Ok(true);
        }
        let k = self.index_key(i);
        self.has(o, k)
    }
    fn set_elem(&mut self, o: ObjId, i: usize, v: Value) -> Res<()> {
        let k = self.index_key(i);
        self.put(o, k, v)
    }
    fn set_len(&mut self, o: ObjId, n: usize) -> Res<()> {
        self.put(o, atom::LENGTH, Value::number(n as f64))
    }
    fn delete_elem(&mut self, o: ObjId, i: usize) -> Res<()> {
        let k = self.index_key(i);
        if !self.delete(o, k)? {
            return Err(self.type_err("Cannot delete property of array"));
        }
        Ok(())
    }
    /// Copia de los elementos de un array denso (huecos como undefined) o None.
    fn dense_copy(&mut self, o: ObjId) -> Option<Vec<Value>> {
        if !self.is_dense(o) {
            return None;
        }
        let e = &self.heap.obj(o).elems();
        if e.iter().any(|v| v.is_empty()) {
            return None;
        }
        Some(e.to_vec())
    }
}

fn array_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let nt = if a.new_target.is_empty() { Value::obj(a.callee) } else { a.new_target };
    let proto = rt.proto_from_ctor(nt, P::Array)?;
    let arr = if a.argc == 1 {
        let n = rt.arg(&a, 0);
        match n.as_number() {
            Some(len) => rt.array_with_len(len)?,
            None => rt.new_array(vec![n]),
        }
    } else {
        let v = rt.args_vec(&a);
        rt.new_array(v)
    };
    rt.heap.obj_mut(arr).proto = (proto).into();
    Ok(Value::obj(arr))
}
fn is_array(rt: &mut Runtime, a: Args) -> Res<Value> {
    Ok(Value::boolean(rt.is_array(rt.arg(&a, 0))?))
}
/// Crea con el constructor `c` (o un Array normal) un objeto para `len` elementos.
fn create_with(rt: &mut Runtime, c: Value, len: Option<usize>) -> Res<ObjId> {
    if rt.is_ctor(c) {
        let args: Vec<Value> = len.iter().map(|&n| Value::number(n as f64)).collect();
        let r = rt.construct(c, &args, c)?;
        return r.as_obj().ok_or_else(|| rt.type_err("constructor did not return an object"));
    }
    rt.array_with_len(len.unwrap_or(0) as f64)
}
fn array_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let items = rt.args_vec(&a);
    let o = create_with(rt, a.this, Some(items.len()))?;
    for (i, &v) in items.iter().enumerate() {
        rt.create_data(o, PropKey::Index(i as u32), v)?;
    }
    rt.set_len(o, items.len())?;
    Ok(Value::obj(o))
}
fn array_from(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (items, map_fn, this_arg) = (rt.arg(&a, 0), rt.arg(&a, 1), rt.arg(&a, 2));
    if !map_fn.is_undefined() && !rt.is_callable(map_fn) {
        return Err(rt.not_fn(map_fn));
    }
    let using = rt.get_method(items, sym::ITERATOR)?;
    if !using.is_undefined() {
        let o = create_with(rt, a.this, None)?;
        let it = rt.call(using, items, &[])?;
        let Some(io) = it.as_obj() else { return Err(rt.type_err("Result of the Symbol.iterator method is not an object")) };
        let next = rt.get_o(io, atom::NEXT)?;
        let mut i = 0usize;
        while let Some(v) = rt.iter_step(it, next)? {
            let r: Res<()> = (|| {
                let v = if map_fn.is_undefined() { v } else { rt.call(map_fn, this_arg, &[v, Value::number(i as f64)])? };
                let k = rt.index_key(i);
                rt.create_data(o, k, v)
            })();
            if let Err(e) = r {
                return rt.iter_close_err(it, e);
            }
            i += 1;
            rt.work(64)?;
        }
        rt.set_len(o, i)?;
        return Ok(Value::obj(o));
    }
    let src = rt.to_object(items)?;
    let len = rt.length_of(src)?;
    let o = create_with(rt, a.this, Some(len))?;
    let mut cb = rt.callback(map_fn);
    for i in 0..len {
        let mut v = rt.elem(src, i)?;
        if !map_fn.is_undefined() {
            v = rt.call_cb(&mut cb, this_arg, &[v, Value::number(i as f64)])?;
        }
        let k = rt.index_key(i);
        rt.create_data(o, k, v)?;
        rt.work(64)?;
    }
    rt.set_len(o, len)?;
    Ok(Value::obj(o))
}

fn at(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)? as f64;
    let i = rt.to_integer(rt.arg(&a, 0))?;
    let k = if i < 0.0 { len + i } else { i };
    if k < 0.0 || k >= len {
        return Ok(Value::UNDEFINED);
    }
    rt.elem(o, k as usize)
}
fn is_spreadable(rt: &mut Runtime, v: Value) -> Res<bool> {
    let Some(o) = v.as_obj() else { return Ok(false) };
    let s = rt.get_o(o, sym::IS_CONCAT_SPREADABLE)?;
    if !s.is_undefined() {
        return Ok(rt.truthy(s));
    }
    rt.is_array(v)
}
fn concat(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let out = rt.array_species(o, 0)?;
    let mut n = 0usize;
    let mut items = vec![Value::obj(o)];
    items.extend(rt.args_vec(&a));
    for item in items {
        if is_spreadable(rt, item)? {
            let Some(e) = item.as_obj() else { continue };
            let len = rt.length_of(e)?;
            if n + len > 9007199254740991 {
                return Err(rt.type_err("Invalid array length"));
            }
            if let Some(vals) = rt.dense_copy(e)
                && rt.is_dense(out)
                && rt.heap.obj(out).len as usize == n
            {
                rt.charge(vals.len() * 8)?;
                rt.work(vals.len())?;
                let ob = rt.heap.obj_mut(out);
                ob.elems_mut().extend_from_slice(&vals);
                ob.len = ob.elems().len() as u32;
                n += len;
                continue;
            }
            for i in 0..len {
                if rt.has_elem(e, i)? {
                    let v = rt.elem(e, i)?;
                    let k = rt.index_key(n + i);
                    rt.create_data(out, k, v)?;
                }
                rt.work(64)?;
            }
            n += len;
        } else {
            let k = rt.index_key(n);
            rt.create_data(out, k, item)?;
            n += 1;
        }
    }
    rt.set_len(out, n)?;
    Ok(Value::obj(out))
}
fn copy_within(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let to = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let from = rt.rel_index(rt.arg(&a, 1), len, 0)?;
    let end = rt.rel_index(rt.arg(&a, 2), len, len)?;
    let count = end.saturating_sub(from).min(len - to);
    let backwards = from < to && to < from + count;
    for n in 0..count {
        let k = if backwards { count - 1 - n } else { n };
        if rt.has_elem(o, from + k)? {
            let v = rt.elem(o, from + k)?;
            rt.set_elem(o, to + k, v)?;
        } else {
            rt.delete_elem(o, to + k)?;
        }
        rt.work(64)?;
    }
    Ok(Value::obj(o))
}
/// keys (0), values (1), entries (2).
fn iterators(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (kind, _) = rt.fn_data(&a);
    let o = rt.to_object(a.this)?;
    Ok(Value::obj(rt.new_iter(P::ArrayIter, kind as u8, Value::obj(o), Value::UNDEFINED)))
}

fn callback(rt: &mut Runtime, a: &Args) -> Res<Value> {
    let f = rt.arg(a, 0);
    if !rt.is_callable(f) {
        return Err(rt.not_fn(f));
    }
    Ok(f)
}
/// every (0), some (1), forEach (2), map (3), filter (4).
fn each(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let o = rt.to_object(a.this)?;
    // En los typed arrays se visitan todos los indices aunque el buffer se separe.
    let typed = rt.forced_len.is_some();
    let len = rt.length_of(o)?;
    let f = callback(rt, &a)?;
    let this_arg = rt.arg(&a, 1);
    let out = match which {
        3 => Some(rt.array_species(o, len)?),
        4 => Some(rt.array_species(o, 0)?),
        _ => None,
    };
    let mut kept = 0usize;
    // `filter` sujeta aqui el elemento en curso, que guarda despues de llamar.
    let held = rt.tmp.len();
    rt.tmp.push(Value::UNDEFINED);
    let mark = rt.tmp.len();
    let mut cb = rt.callback(f);
    for i in 0..len {
        rt.tmp.truncate(mark);
        let mut v = rt.heap.elem(o, i);
        if v.is_empty() {
            if !typed && !rt.has_elem(o, i)? {
                rt.work(32)?;
                continue;
            }
            v = rt.elem(o, i)?;
        }
        debug_assert!(which != 4 || held < rt.tmp.len(), "nadie sujeta el elemento");
        if which == 4
            && let Some(slot) = rt.tmp.get_mut(held)
        {
            *slot = v;
        }
        let r = rt.call_cb(&mut cb, this_arg, &[v, Value::number(i as f64), Value::obj(o)])?;
        match which {
            0 if !rt.truthy(r) => return Ok(Value::FALSE),
            1 if rt.truthy(r) => return Ok(Value::TRUE),
            3 => {
                if let Some(out) = out
                    && !rt.heap.fill_elem(out, i, r)
                {
                    let k = rt.index_key(i);
                    rt.create_data(out, k, r)?;
                }
            }
            4 if rt.truthy(r) => {
                if let Some(out) = out {
                    let k = rt.index_key(kept);
                    rt.create_data(out, k, v)?;
                    kept += 1;
                }
            }
            _ => {}
        }
    }
    Ok(match which {
        0 => Value::TRUE,
        1 => Value::FALSE,
        2 => Value::UNDEFINED,
        _ => out.map_or(Value::UNDEFINED, Value::obj),
    })
}
/// find (0), findIndex (1), findLast (2), findLastIndex (3).
fn find(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let f = callback(rt, &a)?;
    let this_arg = rt.arg(&a, 1);
    // El elemento en curso, que se devuelve despues de llamar.
    let held = rt.tmp.len();
    rt.tmp.push(Value::UNDEFINED);
    let mark = rt.tmp.len();
    let mut cb = rt.callback(f);
    for n in 0..len {
        rt.tmp.truncate(mark);
        let i = if which >= 2 { len - 1 - n } else { n };
        let v = rt.elem_unkept(o, i)?;
        rt.tmp[held] = v;
        let r = rt.call_cb(&mut cb, this_arg, &[v, Value::number(i as f64), Value::obj(o)])?;
        if rt.truthy(r) {
            return Ok(if which & 1 == 0 { v } else { Value::number(i as f64) });
        }
    }
    Ok(if which & 1 == 0 { Value::UNDEFINED } else { Value::int(-1) })
}
fn fill(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let v = rt.arg(&a, 0);
    let start = rt.rel_index(rt.arg(&a, 1), len, 0)?;
    let end = rt.rel_index(rt.arg(&a, 2), len, len)?;
    for i in start..end {
        rt.set_elem(o, i, v)?;
        rt.work(64)?;
    }
    Ok(Value::obj(o))
}
#[allow(clippy::too_many_arguments)]
fn flatten(rt: &mut Runtime, out: ObjId, src: ObjId, len: usize, depth: f64, n: &mut usize, mapper: Option<(Value, Value)>, level: u32) -> Res<()> {
    if level > 512 {
        return Err(rt.range_err("Maximum call stack size exceeded"));
    }
    for i in 0..len {
        rt.work(64)?;
        if !rt.has_elem(src, i)? {
            continue;
        }
        let mut v = rt.elem(src, i)?;
        if let Some((f, t)) = mapper {
            v = rt.call(f, t, &[v, Value::number(i as f64), Value::obj(src)])?;
        }
        if depth > 0.0 && rt.is_array(v)? {
            if let Some(vo) = v.as_obj() {
                let len = rt.length_of(vo)?;
                flatten(rt, out, vo, len, depth - 1.0, n, None, level + 1)?;
            }
        } else {
            let k = rt.index_key(*n);
            rt.create_data(out, k, v)?;
            *n += 1;
        }
    }
    Ok(())
}
fn flat(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let d = rt.arg(&a, 0);
    let depth = if d.is_undefined() { 1.0 } else { rt.to_integer(d)? };
    let out = rt.array_species(o, 0)?;
    let mut n = 0;
    flatten(rt, out, o, len, depth, &mut n, None, 0)?;
    Ok(Value::obj(out))
}
fn flat_map(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let f = callback(rt, &a)?;
    let out = rt.array_species(o, 0)?;
    let mut n = 0;
    flatten(rt, out, o, len, 1.0, &mut n, Some((f, rt.arg(&a, 1))), 0)?;
    Ok(Value::obj(out))
}
/// includes (0), indexOf (1), lastIndexOf (2).
fn index_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let target = rt.arg(&a, 0);
    let miss = if which == 0 { Value::FALSE } else { Value::int(-1) };
    if len == 0 {
        return Ok(miss);
    }
    let hit = |i: usize| if which == 0 { Value::TRUE } else { Value::number(i as f64) };
    if which == 2 {
        let from = if a.argc > 1 {
            let n = rt.to_integer(rt.arg(&a, 1))?;
            if n < 0.0 { len as f64 + n } else { n.min(len as f64 - 1.0) }
        } else {
            len as f64 - 1.0
        };
        if from < 0.0 {
            return Ok(miss);
        }
        for i in (0..=from as usize).rev() {
            if rt.has_elem(o, i)? {
                let v = rt.elem_unkept(o, i)?;
                if rt.strict_eq(v, target) {
                    return Ok(hit(i));
                }
            }
            rt.work(32)?;
        }
        return Ok(miss);
    }
    let start = rt.rel_index(rt.arg(&a, 1), len, 0)?;
    // Mientras la lectura sea directa (array denso, typed array) comparar no ejecuta codigo de la
    // pagina: ni prototipos que mirar ni nada que sujetar.
    let mut next = start;
    while next < len {
        let v = rt.heap.elem(o, next);
        if v.is_empty() {
            break;
        }
        if if which == 0 { rt.same_value_zero(v, target) } else { rt.strict_eq(v, target) } {
            return Ok(hit(next));
        }
        rt.work(32)?;
        next += 1;
    }
    for i in next..len {
        if which == 0 {
            let v = rt.elem_unkept(o, i)?;
            if rt.same_value_zero(v, target) {
                return Ok(hit(i));
            }
        } else if rt.has_elem(o, i)? {
            let v = rt.elem_unkept(o, i)?;
            if rt.strict_eq(v, target) {
                return Ok(hit(i));
            }
        }
        rt.work(32)?;
    }
    Ok(miss)
}
/// Une los elementos; los ciclos se cortan con una lista de objetos en curso.
/// Join de los `len` primeros elementos (la longitud se lee antes de convertir el separador).
pub(crate) fn join_with(rt: &mut Runtime, o: ObjId, len: usize, sep: &Str, locale: Option<[Value; 2]>) -> Res<Value> {
    if rt.join_stack.contains(&o) || rt.join_stack.len() > 200 {
        return Ok(Value::str(sk(atom::EMPTY)));
    }
    rt.join_stack.push(o);
    let r = (|| {
        let mut buf = StrBuf::new();
        for i in 0..len {
            if i > 0 {
                buf.push_str(sep);
            }
            let v = rt.elem(o, i)?;
            if !v.is_nullish() {
                let s = if let Some(args) = locale {
                    let k = rt.key("toLocaleString");
                    let f = rt.get_v(v, k)?;
                    let r = rt.call(f, v, &args)?;
                    rt.to_str(r)?
                } else {
                    rt.to_str(v)?
                };
                buf.push_str(&s);
            }
            rt.check_str_len(buf.len())?;
            rt.work(64)?;
        }
        rt.finish_buf(buf)
    })();
    rt.join_stack.pop();
    r
}
fn join(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let s = rt.arg(&a, 0);
    let len = rt.length_of(o)?;
    let sep = if s.is_undefined() { Str::from_l1(b",") } else { rt.to_str(s)? };
    join_with(rt, o, len, &sep, None)
}
fn to_locale_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    join_with(rt, o, len, &Str::from_l1(b","), Some([rt.arg(&a, 0), rt.arg(&a, 1)]))
}
fn to_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let f = rt.get_o(o, atom::JOIN)?;
    if rt.is_callable(f) {
        return rt.call(f, a.this, &[]);
    }
    super::object::object_to_string(rt, a)
}
fn pop(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    if rt.is_dense(o) && rt.heap.obj(o).flags & oflags::LEN_RO == 0 {
        let ob = rt.heap.obj_mut(o);
        if let Some(&v) = ob.elems().last()
            && !v.is_empty()
        {
            ob.elems_mut().pop();
            ob.len -= 1;
            return Ok(v);
        }
    }
    let len = rt.length_of(o)?;
    if len == 0 {
        rt.set_len(o, 0)?;
        return Ok(Value::UNDEFINED);
    }
    let v = rt.elem(o, len - 1)?;
    rt.delete_elem(o, len - 1)?;
    rt.set_len(o, len - 1)?;
    Ok(v)
}
fn push(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    if rt.is_plain_dense(o) {
        for i in 0..a.argc as usize {
            let v = rt.arg(&a, i);
            rt.array_push(o, v)?;
        }
        return Ok(Value::number(rt.heap.obj(o).len as f64));
    }
    let len = rt.length_of(o)?;
    if len + a.argc as usize > 9007199254740991 {
        return Err(rt.type_err("Pushing elements past 2^53-1"));
    }
    for i in 0..a.argc as usize {
        let v = rt.arg(&a, i);
        rt.set_elem(o, len + i, v)?;
    }
    rt.set_len(o, len + a.argc as usize)?;
    Ok(Value::number((len + a.argc as usize) as f64))
}
/// reduce (0), reduceRight (1).
fn reduce(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (right, _) = rt.fn_data(&a);
    let o = rt.to_object(a.this)?;
    let typed = rt.forced_len.is_some();
    let len = rt.length_of(o)?;
    let f = callback(rt, &a)?;
    let mut acc = if a.argc > 1 { Some(rt.arg(&a, 1)) } else { None };
    let mark = rt.tmp.len();
    let mut cb = rt.callback(f);
    for n in 0..len {
        let i = if right == 1 { len - 1 - n } else { n };
        if !typed && !rt.has_elem(o, i)? {
            rt.work(32)?;
            continue;
        }
        let v = rt.elem_unkept(o, i)?;
        acc = Some(match acc {
            // Se usa en la vuelta siguiente, despues de leer otro elemento (un getter).
            None => rt.keep(v),
            Some(x) => {
                let r = rt.call_cb(&mut cb, Value::UNDEFINED, &[x, v, Value::number(i as f64), Value::obj(o)])?;
                rt.tmp.truncate(mark);
                rt.keep(r)
            }
        });
    }
    match acc {
        Some(v) => Ok(v),
        None => Err(rt.type_err("Reduce of empty array with no initial value")),
    }
}
fn reverse(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    if rt.is_dense(o) && rt.heap.obj(o).elems().iter().all(|v| !v.is_empty()) {
        rt.heap.obj_mut(o).elems_mut().reverse();
        return Ok(Value::obj(o));
    }
    let len = rt.length_of(o)?;
    for lo in 0..len / 2 {
        let hi = len - 1 - lo;
        let hl = rt.has_elem(o, lo)?;
        let vl = if hl { rt.elem(o, lo)? } else { Value::UNDEFINED };
        let hh = rt.has_elem(o, hi)?;
        let vh = if hh { rt.elem(o, hi)? } else { Value::UNDEFINED };
        if hh {
            rt.set_elem(o, lo, vh)?;
        } else if hl {
            rt.delete_elem(o, lo)?;
        }
        if hl {
            rt.set_elem(o, hi, vl)?;
        } else if hh {
            rt.delete_elem(o, hi)?;
        }
        rt.work(64)?;
    }
    Ok(Value::obj(o))
}
fn shift(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    if rt.is_dense(o) && rt.heap.obj(o).flags & oflags::LEN_RO == 0 && rt.heap.obj(o).elems().first().is_some_and(|v| !v.is_empty()) {
        let n = rt.heap.obj(o).elems().len();
        rt.work(n)?;
        let ob = rt.heap.obj_mut(o);
        let v = ob.elems_mut().remove(0);
        ob.len -= 1;
        return Ok(v);
    }
    let len = rt.length_of(o)?;
    if len == 0 {
        rt.set_len(o, 0)?;
        return Ok(Value::UNDEFINED);
    }
    let first = rt.elem(o, 0)?;
    for i in 1..len {
        if rt.has_elem(o, i)? {
            let v = rt.elem(o, i)?;
            rt.set_elem(o, i - 1, v)?;
        } else {
            rt.delete_elem(o, i - 1)?;
        }
        rt.work(64)?;
    }
    rt.delete_elem(o, len - 1)?;
    rt.set_len(o, len - 1)?;
    Ok(first)
}
fn unshift(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let n = a.argc as usize;
    if rt.is_plain_dense(o) && rt.heap.obj(o).elems().iter().all(|v| !v.is_empty()) {
        let items = rt.args_vec(&a);
        let len = rt.heap.obj(o).elems().len();
        rt.charge(n * 8)?;
        rt.work(len + n)?;
        let ob = rt.heap.obj_mut(o);
        ob.elems_mut().splice(0..0, items);
        ob.len = ob.elems().len() as u32;
        return Ok(Value::number(ob.len as f64));
    }
    let len = rt.length_of(o)?;
    if n > 0 {
        if len + n > 9007199254740991 {
            return Err(rt.type_err("Invalid array length"));
        }
        for i in (0..len).rev() {
            if rt.has_elem(o, i)? {
                let v = rt.elem(o, i)?;
                rt.set_elem(o, i + n, v)?;
            } else {
                rt.delete_elem(o, i + n)?;
            }
            rt.work(64)?;
        }
        for i in 0..n {
            let v = rt.arg(&a, i);
            rt.set_elem(o, i, v)?;
        }
    }
    rt.set_len(o, len + n)?;
    Ok(Value::number((len + n) as f64))
}
fn slice(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let start = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let end = rt.rel_index(rt.arg(&a, 1), len, len)?;
    let count = end.saturating_sub(start);
    let out = rt.array_species(o, count)?;
    if let Some(vals) = rt.dense_copy(o)
        && end <= vals.len()
        && rt.is_dense_empty(out, count)
    {
        rt.charge(count * 8)?;
        rt.work(count)?;
        let ob = rt.heap.obj_mut(out);
        *ob.elems_mut() = vals[start..start + count].to_vec();
        ob.len = count as u32;
        return Ok(Value::obj(out));
    }
    let mut n = 0;
    for i in start..end {
        if rt.has_elem(o, i)? {
            let v = rt.elem(o, i)?;
            let k = rt.index_key(n);
            rt.create_data(out, k, v)?;
        }
        n += 1;
        rt.work(64)?;
    }
    rt.set_len(out, n)?;
    Ok(Value::obj(out))
}

impl Runtime {
    /// Array denso, extensible y de longitud modificable.
    fn is_plain_dense(&self, o: ObjId) -> bool {
        !self.index_protos && self.is_dense(o) && self.heap.obj(o).flags & (oflags::LEN_RO | oflags::EXTENSIBLE) == oflags::EXTENSIBLE
    }
    /// Array intrinseco recien creado de longitud `len` y aun sin elementos.
    fn is_dense_empty(&self, o: ObjId, len: usize) -> bool {
        let ob = self.heap.obj(o);
        matches!(ob.kind, Kind::Array(_))
            && ob.elems().is_empty()
            && ob.len as usize == len
            && ob.flags & oflags::SPARSE == 0
            && len <= MAX_DENSE
            && ob.proto.as_obj() == Some(self.proto(P::Array))
    }

    /// Ordenacion por mezcla estable con comparador que puede fallar.
    pub(crate) fn merge_sort(&mut self, v: &mut Vec<Value>, cmp: &mut dyn FnMut(&mut Runtime, Value, Value) -> Res<Ordering>) -> Res<()> {
        let n = v.len();
        // Los valores quedan protegidos mientras dura la ordenacion.
        self.tmp.extend(v.iter().filter(|x| x.is_heap()));
        let mark = self.tmp.len();
        let mut cmp = |rt: &mut Runtime, a: Value, b: Value| {
            let r = cmp(rt, a, b);
            rt.tmp.truncate(mark);
            r
        };
        let mut buf: Vec<Value> = Vec::with_capacity(n);
        let mut width = 1;
        // Tramos pequenos por insercion.
        const RUN: usize = 8;
        for start in (0..n).step_by(RUN) {
            let end = (start + RUN).min(n);
            for i in start + 1..end {
                let mut j = i;
                while j > start && cmp(self, v[j - 1], v[j])? == Ordering::Greater {
                    v.swap(j - 1, j);
                    j -= 1;
                }
            }
            width = RUN;
        }
        while width < n {
            buf.clear();
            let mut start = 0;
            while start < n {
                let mid = (start + width).min(n);
                let end = (start + 2 * width).min(n);
                let (mut i, mut j) = (start, mid);
                while i < mid && j < end {
                    if cmp(self, v[i], v[j])? == Ordering::Greater {
                        buf.push(v[j]);
                        j += 1;
                    } else {
                        buf.push(v[i]);
                        i += 1;
                    }
                }
                buf.extend_from_slice(&v[i..mid]);
                buf.extend_from_slice(&v[j..end]);
                start = end;
            }
            std::mem::swap(v, &mut buf);
            width *= 2;
            self.work(n)?;
        }
        Ok(())
    }

    /// Ordena valores como Array.prototype.sort (undefined al final).
    pub(crate) fn sort_values(&mut self, vals: &mut Vec<Value>, cmp_fn: Value) -> Res<()> {
        let undefs = vals.iter().filter(|v| v.is_undefined()).count();
        vals.retain(|v| !v.is_undefined());
        if cmp_fn.is_undefined() {
            let mut keyed: Vec<(Value, Str)> = Vec::with_capacity(vals.len());
            for &v in vals.iter() {
                let s = self.to_str(v)?;
                keyed.push((v, s));
            }
            self.work(keyed.len() * 16)?;
            // Comparador total y sin efectos: se puede usar la ordenacion estandar.
            keyed.sort_by(|a, b| a.1.view().cmp(b.1.view()));
            *vals = keyed.into_iter().map(|k| k.0).collect();
        } else {
            let mut cb = self.callback(cmp_fn);
            let mut cmp = |rt: &mut Runtime, x: Value, y: Value| -> Res<Ordering> {
                let r = rt.call_cb(&mut cb, Value::UNDEFINED, &[x, y])?;
                let n = rt.to_number(r)?;
                Ok(if n > 0.0 {
                    Ordering::Greater
                } else if n < 0.0 {
                    Ordering::Less
                } else {
                    Ordering::Equal
                })
            };
            self.merge_sort(vals, &mut cmp)?;
        }
        vals.extend(std::iter::repeat_n(Value::UNDEFINED, undefs));
        Ok(())
    }
}

fn sort(rt: &mut Runtime, a: Args) -> Res<Value> {
    let f = rt.arg(&a, 0);
    if !f.is_undefined() && !rt.is_callable(f) {
        return Err(rt.type_err("The comparison function must be either a function or undefined"));
    }
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    if len < 2 {
        return Ok(Value::obj(o));
    }
    let mut vals = Vec::new();
    for i in 0..len {
        if rt.has_elem(o, i)? {
            vals.push(rt.elem(o, i)?);
        }
        rt.work(32)?;
    }
    rt.charge(vals.len() * 8)?;
    let count = vals.len();
    rt.sort_values(&mut vals, f)?;
    for (i, &v) in vals.iter().enumerate() {
        rt.set_elem(o, i, v)?;
    }
    for i in count..len {
        rt.delete_elem(o, i)?;
        rt.work(32)?;
    }
    Ok(Value::obj(o))
}
fn splice(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let start = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let del = match a.argc {
        0 => 0,
        1 => len - start,
        _ => (rt.to_integer(rt.arg(&a, 1))?.max(0.0) as usize).min(len - start),
    };
    let items: Vec<Value> = (2..a.argc as usize).map(|i| rt.arg(&a, i)).collect();
    if len - del + items.len() > 9007199254740991 {
        return Err(rt.type_err("Invalid array length"));
    }
    let out = rt.array_species(o, del)?;
    if rt.is_plain_dense(o) && rt.is_dense_empty(out, del) && rt.heap.obj(o).elems().iter().all(|v| !v.is_empty()) {
        rt.charge(items.len() * 8 + del * 8)?;
        rt.work(len)?;
        let removed: Vec<Value> = rt.heap.obj_mut(o).elems_mut().splice(start..start + del, items).collect();
        let ob = rt.heap.obj_mut(o);
        ob.len = ob.elems().len() as u32;
        let ob = rt.heap.obj_mut(out);
        ob.len = removed.len() as u32;
        *ob.elems_mut() = removed;
        return Ok(Value::obj(out));
    }
    for i in 0..del {
        if rt.has_elem(o, start + i)? {
            let v = rt.elem(o, start + i)?;
            let k = rt.index_key(i);
            rt.create_data(out, k, v)?;
        }
        rt.work(64)?;
    }
    rt.set_len(out, del)?;
    let n = items.len();
    if n < del {
        for i in start..len - del {
            if rt.has_elem(o, i + del)? {
                let v = rt.elem(o, i + del)?;
                rt.set_elem(o, i + n, v)?;
            } else {
                rt.delete_elem(o, i + n)?;
            }
            rt.work(64)?;
        }
        for i in (len - del + n..len).rev() {
            rt.delete_elem(o, i)?;
        }
    } else if n > del {
        for i in (start..len - del).rev() {
            if rt.has_elem(o, i + del)? {
                let v = rt.elem(o, i + del)?;
                rt.set_elem(o, i + n, v)?;
            } else {
                rt.delete_elem(o, i + n)?;
            }
            rt.work(64)?;
        }
    }
    for (i, &v) in items.iter().enumerate() {
        rt.set_elem(o, start + i, v)?;
    }
    rt.set_len(o, len - del + n)?;
    Ok(Value::obj(out))
}
/// Copia como lista `len` elementos (los huecos, undefined). `desc` los lee de
/// mayor a menor; `skip` no lee esos indices (los deja undefined).
fn snapshot(rt: &mut Runtime, o: ObjId, len: usize, desc: bool, skip: std::ops::Range<usize>) -> Res<Vec<Value>> {
    if len > u32::MAX as usize - 1 {
        return Err(rt.range_err("Invalid array length"));
    }
    if let Some(v) = rt.dense_copy(o)
        && v.len() == len
    {
        rt.charge(len * 8)?;
        return Ok(v);
    }
    rt.charge(len.min(MAX_DENSE) * 8)?;
    let mut out = Vec::new();
    for i in 0..len {
        let k = if desc { len - 1 - i } else { i };
        out.push(if skip.contains(&k) { Value::UNDEFINED } else { rt.elem(o, k)? });
        rt.work(64)?;
        if i & 0xFFFF == 0xFFFF {
            rt.charge(0x10000 * 8)?;
        }
    }
    if desc {
        out.reverse();
    }
    Ok(out)
}
fn to_reversed(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let mut v = snapshot(rt, o, len, true, 0..0)?;
    v.reverse();
    Ok(Value::obj(rt.new_array(v)))
}
fn to_sorted(rt: &mut Runtime, a: Args) -> Res<Value> {
    let f = rt.arg(&a, 0);
    if !f.is_undefined() && !rt.is_callable(f) {
        return Err(rt.type_err("The comparison function must be either a function or undefined"));
    }
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let mut v = snapshot(rt, o, len, false, 0..0)?;
    rt.sort_values(&mut v, f)?;
    Ok(Value::obj(rt.new_array(v)))
}
fn to_spliced(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let start = rt.rel_index(rt.arg(&a, 0), len, 0)?;
    let del = match a.argc {
        0 => 0,
        1 => len - start,
        _ => (rt.to_integer(rt.arg(&a, 1))?.max(0.0) as usize).min(len - start),
    };
    let items: Vec<Value> = (2..a.argc as usize).map(|i| rt.arg(&a, i)).collect();
    let new_len = len - del + items.len();
    if new_len > 9007199254740991 {
        return Err(rt.type_err("Invalid array length"));
    }
    if new_len > u32::MAX as usize - 1 {
        return Err(rt.range_err("Invalid array length"));
    }
    // Solo se leen los elementos que sobreviven.
    let mut v = if len > u32::MAX as usize - 1 {
        rt.charge(new_len.min(MAX_DENSE) * 8)?;
        let mut v = Vec::new();
        for i in (0..start).chain(start + del..len) {
            v.push(rt.elem(o, i)?);
            rt.work(64)?;
        }
        v.splice(start..start, items);
        return Ok(Value::obj(rt.new_array(v)));
    } else {
        snapshot(rt, o, len, false, start..start + del)?
    };
    v.splice(start..start + del, items);
    Ok(Value::obj(rt.new_array(v)))
}
fn with(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let len = rt.length_of(o)?;
    let i = rt.to_integer(rt.arg(&a, 0))?;
    let k = if i < 0.0 { len as f64 + i } else { i };
    if k < 0.0 || k >= len as f64 {
        return Err(rt.range_err("Invalid index"));
    }
    let mut v = snapshot(rt, o, len, false, k as usize..k as usize + 1)?;
    v[k as usize] = rt.arg(&a, 1);
    Ok(Value::obj(rt.new_array(v)))
}

pub(super) fn init(rt: &mut Runtime) {
    let p = rt.proto(P::Array);
    rt.heap.obj_mut(p).kind = Kind::Array(Vec::new());
    let c = rt.make_ctor("Array", 1, array_ctor, p);
    rt.protos[P::ArrayCtor as usize] = c;
    rt.method(c, "isArray", 1, is_array);
    rt.method(c, "of", 0, array_of);
    rt.method(c, "from", 1, array_from);
    rt.method(c, "fromAsync", 1, super::from_async::array_from_async);
    rt.species_getter(c);
    if let Own::Acc(g, ..) = rt.own(c, sym::SPECIES)
        && let Some(g) = g.as_obj()
    {
        rt.protos[P::ArraySpecies as usize] = g;
    }

    rt.method(p, "at", 1, at);
    rt.method(p, "concat", 1, concat);
    rt.method(p, "copyWithin", 2, copy_within);
    rt.method_magic(p, "keys", 0, iterators, IT_KEYS as i32);
    rt.method_magic(p, "entries", 0, iterators, IT_ENTRIES as i32);
    let values = rt.method_magic(p, "values", 0, iterators, IT_VALUES as i32);
    rt.protos[P::ArrayValues as usize] = values;
    rt.def(p, sym::ITERATOR, Value::obj(values), A_WC);
    rt.method_magic(p, "every", 1, each, 0);
    rt.method_magic(p, "some", 1, each, 1);
    rt.method_magic(p, "forEach", 1, each, 2);
    rt.method_magic(p, "map", 1, each, 3);
    rt.method_magic(p, "filter", 1, each, 4);
    rt.method_magic(p, "find", 1, find, 0);
    rt.method_magic(p, "findIndex", 1, find, 1);
    rt.method_magic(p, "findLast", 1, find, 2);
    rt.method_magic(p, "findLastIndex", 1, find, 3);
    rt.method(p, "fill", 1, fill);
    rt.method(p, "flat", 0, flat);
    rt.method(p, "flatMap", 1, flat_map);
    rt.method_magic(p, "includes", 1, index_of, 0);
    rt.method_magic(p, "indexOf", 1, index_of, 1);
    rt.method_magic(p, "lastIndexOf", 1, index_of, 2);
    rt.method(p, "join", 1, join);
    rt.method(p, "toLocaleString", 0, to_locale_string);
    rt.method(p, "toString", 0, to_string);
    rt.method(p, "pop", 0, pop);
    rt.method(p, "push", 1, push);
    rt.method_magic(p, "reduce", 1, reduce, 0);
    rt.method_magic(p, "reduceRight", 1, reduce, 1);
    rt.method(p, "reverse", 0, reverse);
    rt.method(p, "shift", 0, shift);
    rt.method(p, "unshift", 1, unshift);
    rt.method(p, "slice", 2, slice);
    rt.method(p, "sort", 1, sort);
    rt.method(p, "splice", 2, splice);
    rt.method(p, "toReversed", 0, to_reversed);
    rt.method(p, "toSorted", 1, to_sorted);
    rt.method(p, "toSpliced", 2, to_spliced);
    rt.method(p, "with", 2, with);

    let u = rt.new_obj_proto(Value::NULL, Kind::Plain);
    for n in [
        "at",
        "copyWithin",
        "entries",
        "fill",
        "find",
        "findIndex",
        "findLast",
        "findLastIndex",
        "flat",
        "flatMap",
        "includes",
        "keys",
        "toReversed",
        "toSorted",
        "toSpliced",
        "values",
    ] {
        let k = rt.key(n);
        rt.def(u, k, Value::TRUE, A_WEC);
    }
    rt.def(p, sym::UNSCOPABLES, Value::obj(u), A_C);
}
