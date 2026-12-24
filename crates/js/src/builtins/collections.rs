//! Map, Set, WeakMap, WeakSet y WeakRef.

use super::iter::{IT_MAP, IT_SET};
use super::*;

impl Runtime {
    pub(crate) fn map_data(&mut self, m: ObjId) -> Option<&mut MapData> {
        match &mut self.heap.obj_mut(m).kind {
            Kind::Map(d) | Kind::Set(d) => Some(d),
            _ => None,
        }
    }
    fn coll(&self, m: ObjId) -> Option<&MapData> {
        match &self.heap.obj(m).kind {
            Kind::Map(d) | Kind::Set(d) => Some(d),
            _ => None,
        }
    }
    /// Clave normalizada y posicion que ocupa, si existe.
    fn map_find(&mut self, m: ObjId, k: Value) -> (Value, u32, Option<usize>) {
        let (k, hash) = self.heap.map_key(k, &SeedBuild::default());
        let at = self.coll(m).and_then(|d| self.heap.map_find(d, k, hash));
        (k, hash, at)
    }
    pub(crate) fn map_get(&mut self, m: ObjId, k: Value) -> Option<Value> {
        let (_, _, at) = self.map_find(m, k);
        Some(self.coll(m)?.entries[at?].1)
    }
    pub(crate) fn map_has(&mut self, m: ObjId, k: Value) -> bool {
        self.map_find(m, k).2.is_some()
    }
    pub(crate) fn map_set(&mut self, m: ObjId, k: Value, v: Value) -> Res<()> {
        let (k, hash, at) = self.map_find(m, k);
        let Some(d) = self.map_data(m) else { return Ok(()) };
        if let Some(i) = at {
            d.entries[i].1 = v;
            return Ok(());
        }
        if d.entries.len() >= u32::MAX as usize - 1 {
            return Err(self.range_err("Map maximum size exceeded"));
        }
        // Compacta cuando la mitad son entradas borradas y nadie recorre por indice.
        if d.lock == 0 && d.entries.len() > 32 && (d.live as usize) * 2 < d.entries.len() {
            self.map_compact(m);
        }
        // El crecimiento se paga antes de reservar.
        let Some(d) = self.map_data(m) else { return Ok(()) };
        let grow = d.growth();
        if grow > 0 {
            self.charge(grow)?;
        }
        if let Some(d) = self.map_data(m) {
            d.push(k, v, hash);
        }
        Ok(())
    }
    fn map_compact(&mut self, m: ObjId) {
        let Some(d) = self.map_data(m) else { return };
        let remap = d.compact();
        let end = remap.last().copied().unwrap_or(0);
        let iters = d.iters.clone();
        for it in iters {
            if let Kind::Iter(x) = &mut self.heap.obj_mut(it).kind {
                x.index = remap.get(x.index).copied().unwrap_or(end) as usize;
            }
        }
    }
    pub(crate) fn map_delete(&mut self, m: ObjId, k: Value) -> bool {
        let (_, _, Some(i)) = self.map_find(m, k) else { return false };
        if let Some(d) = self.map_data(m) {
            d.remove(i);
        }
        true
    }
    fn map_clear(&mut self, m: ObjId) {
        if let Some(d) = self.map_data(m) {
            d.clear();
        }
    }

    /// Avanza un iterador de Map o Set: None al terminar.
    pub(crate) fn map_iter_step(&mut self, io: ObjId, set: bool) -> Option<Value> {
        let Kind::Iter(it) = &self.heap.obj(io).kind else { return None };
        let (kind, target, mut i) = (it.kind - if set { IT_SET } else { IT_MAP }, it.target, it.index);
        let m = target.as_obj()?;
        let mut found = None;
        if let Some(d) = self.map_data(m) {
            while let Some(&(k, v)) = d.entries.get(i) {
                i += 1;
                if !k.is_empty() {
                    found = Some((k, v));
                    break;
                }
            }
            if found.is_none() {
                d.iters.retain(|&x| x != io);
            }
        }
        if let Kind::Iter(it) = &mut self.heap.obj_mut(io).kind {
            it.index = i;
            if found.is_none() {
                it.target = Value::UNDEFINED;
            }
        }
        let (k, v) = found?;
        let v = if set { k } else { v };
        Some(match kind {
            0 => k,
            1 => v,
            _ => {
                let mut e = self.heap.values(2);
                e.extend_from_slice(&[k, v]);
                Value::obj(self.new_array_counted(e))
            }
        })
    }
    /// `it` es un iterador de Map (o Set) creado por el motor.
    pub(crate) fn is_map_iter(&self, it: ObjId, set: bool) -> bool {
        let base = if set { IT_SET } else { IT_MAP };
        matches!(&self.heap.obj(it).kind, Kind::Iter(i) if i.kind >= base && i.kind < base + 3)
    }
}

fn this_coll(rt: &mut Runtime, v: Value, set: bool, method: &str) -> Res<ObjId> {
    if let Some(o) = v.as_obj() {
        match rt.heap.obj(o).kind {
            Kind::Map(_) if !set => return Ok(o),
            Kind::Set(_) if set => return Ok(o),
            _ => {}
        }
    }
    let c = if set { "Set" } else { "Map" };
    Err(rt.type_err(&format!("Method {c}.prototype.{method} called on incompatible receiver")))
}

/// Map (0) y Set (1).
fn coll_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (set, _) = rt.fn_data(&a);
    let set = set == 1;
    if a.new_target.is_empty() {
        return Err(rt.type_err(&format!("Constructor {} requires 'new'", if set { "Set" } else { "Map" })));
    }
    let proto = rt.proto_from_ctor(a.new_target, if set { P::Set } else { P::Map })?;
    let kind = if set { Kind::Set(Box::default()) } else { Kind::Map(Box::default()) };
    let o = rt.new_obj_proto(proto, kind);
    let src = rt.arg(&a, 0);
    if src.is_nullish() {
        return Ok(Value::obj(o));
    }
    let adder = rt.get_o(o, if set { atom::ADD } else { atom::SET })?;
    if !rt.is_callable(adder) {
        return Err(rt.not_fn(adder));
    }
    let (it, next) = rt.get_iterator(src)?;
    let mark = rt.tmp.len();
    while let Some(item) = rt.iter_step(it, next)? {
        let r: Res<()> = (|| {
            if set {
                rt.call(adder, Value::obj(o), &[item])?;
                return Ok(());
            }
            let Some(e) = item.as_obj() else {
                let s = rt.show(item);
                return Err(rt.type_err(&format!("Iterator value {s} is not an entry object")));
            };
            let k = rt.elem(e, 0)?;
            let v = rt.elem(e, 1)?;
            rt.call(adder, Value::obj(o), &[k, v])?;
            Ok(())
        })();
        if let Err(e) = r {
            return rt.iter_close_err(it, e);
        }
        rt.tmp.truncate(mark);
    }
    Ok(Value::obj(o))
}
/// Map.prototype.set (0) y Set.prototype.add (1).
fn coll_add(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (set, _) = rt.fn_data(&a);
    let m = this_coll(rt, a.this, set == 1, if set == 1 { "add" } else { "set" })?;
    let v = if set == 1 { Value::UNDEFINED } else { rt.arg(&a, 1) };
    rt.map_set(m, rt.arg(&a, 0), v)?;
    Ok(a.this)
}
/// get (0), has (1), delete (2), clear (3), size (4); +8 para Set.
fn coll_op(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let set = which & 8 != 0;
    let name = ["get", "has", "delete", "clear", "size"][(which & 7) as usize];
    let m = this_coll(rt, a.this, set, name)?;
    let k = rt.arg(&a, 0);
    Ok(match which & 7 {
        0 => rt.map_get(m, k).unwrap_or(Value::UNDEFINED),
        1 => Value::boolean(rt.map_has(m, k)),
        2 => Value::boolean(rt.map_delete(m, k)),
        3 => {
            rt.map_clear(m);
            Value::UNDEFINED
        }
        _ => Value::number(rt.map_data(m).map_or(0, |d| d.live) as f64),
    })
}
/// `getOrInsert` (0) y `getOrInsertComputed` (1) de `Map`; 2 y 3 los de `WeakMap`.
fn get_or_insert(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (weak, computed) = (which & 2 != 0, which & 1 != 0);
    let name = if computed { "getOrInsertComputed" } else { "getOrInsert" };
    let m = if weak { weak_data(rt, a.this, false, name)? } else { this_coll(rt, a.this, false, name)? };
    let k = rt.arg(&a, 0);
    let arg = rt.arg(&a, 1);
    let weak_key = if weak {
        match can_be_held(rt, k) {
            Some(x) => Some(x),
            None => {
                let s = rt.show(k);
                return Err(rt.type_err(&format!("Invalid value used as weak map key: {s}")));
            }
        }
    } else {
        None
    };
    if computed && !rt.is_callable(arg) {
        return Err(rt.not_fn(arg));
    }
    let found = |rt: &mut Runtime| match weak_key {
        Some(w) => match &rt.heap.obj(m).kind {
            Kind::WeakMap(d) => d.get(&w).copied(),
            _ => None,
        },
        None => rt.map_get(m, k),
    };
    if let Some(v) = found(rt) {
        return Ok(v);
    }
    let v = if computed {
        // La clave que ve el callback es la normalizada (-0 es +0).
        let key = if k.as_number() == Some(0.0) { Value::int(0) } else { k };
        rt.call(arg, Value::UNDEFINED, &[key])?
    } else {
        arg
    };
    // Lo que el callback haya puesto entretanto se sobrescribe.
    match weak_key {
        Some(w) => {
            let grows = found(rt).is_none();
            if let Kind::WeakMap(d) = &mut rt.heap.obj_mut(m).kind {
                d.insert(w, v);
            }
            if grows {
                rt.charge(32)?;
            }
        }
        None => rt.map_set(m, k, v)?,
    }
    Ok(v)
}
fn coll_for_each(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (set, _) = rt.fn_data(&a);
    let m = this_coll(rt, a.this, set == 1, "forEach")?;
    let f = rt.arg(&a, 0);
    if !rt.is_callable(f) {
        return Err(rt.not_fn(f));
    }
    let this_arg = rt.arg(&a, 1);
    if let Some(d) = rt.map_data(m) {
        d.lock += 1;
    }
    let mark = rt.tmp.len();
    let mut i = 0;
    let mut result = Ok(Value::UNDEFINED);
    while let Some(&(k, v)) = rt.map_data(m).and_then(|d| d.entries.get(i)) {
        i += 1;
        if k.is_empty() {
            continue;
        }
        let v = if set == 1 { k } else { v };
        if let Err(e) = rt.call(f, this_arg, &[v, k, a.this]) {
            result = Err(e);
            break;
        }
        rt.tmp.truncate(mark);
    }
    if let Some(d) = rt.map_data(m) {
        d.lock -= 1;
    }
    result
}
/// Crea un iterador: clase (keys 0, values 1, entries 2); +8 para Set.
fn coll_iter(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let set = which & 8 != 0;
    let m = this_coll(rt, a.this, set, "entries")?;
    let (proto, base) = if set { (P::SetIter, IT_SET) } else { (P::MapIter, IT_MAP) };
    let it = rt.new_iter(proto, base + (which & 7) as u8, a.this, Value::UNDEFINED);
    if let Some(d) = rt.map_data(m) {
        d.iters.push(it);
    }
    Ok(Value::obj(it))
}
fn coll_iter_next(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (set, _) = rt.fn_data(&a);
    let io = match a.this.as_obj() {
        Some(o) if rt.is_map_iter(o, set == 1) => o,
        _ => return Err(rt.type_err("next method called on incompatible receiver")),
    };
    let r = rt.map_iter_step(io, set == 1);
    Ok(rt.iter_result(r.unwrap_or(Value::UNDEFINED), r.is_none()))
}

// ---- colecciones debiles ----
fn weak_data(rt: &mut Runtime, v: Value, set: bool, method: &str) -> Res<ObjId> {
    if let Some(o) = v.as_obj() {
        match rt.heap.obj(o).kind {
            Kind::WeakMap(_) if !set => return Ok(o),
            Kind::WeakSet(_) if set => return Ok(o),
            _ => {}
        }
    }
    let c = if set { "WeakSet" } else { "WeakMap" };
    Err(rt.type_err(&format!("Method {c}.prototype.{method} called on incompatible receiver")))
}
/// Clave valida para colecciones debiles: objeto o simbolo no registrado.
fn can_be_held(rt: &Runtime, v: Value) -> Option<u64> {
    match v.v() {
        V::Sym(s) if rt.heap.syms.items[s.0 as usize].registered => None,
        _ => weak_key(v),
    }
}
fn weak_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (set, _) = rt.fn_data(&a);
    let set = set == 1;
    if a.new_target.is_empty() {
        return Err(rt.type_err(&format!("Constructor {} requires 'new'", if set { "WeakSet" } else { "WeakMap" })));
    }
    let proto = rt.proto_from_ctor(a.new_target, if set { P::WeakSet } else { P::WeakMap })?;
    let kind = if set { Kind::WeakSet(Box::default()) } else { Kind::WeakMap(Box::default()) };
    let o = rt.new_obj_proto(proto, kind);
    let src = rt.arg(&a, 0);
    if src.is_nullish() {
        return Ok(Value::obj(o));
    }
    let adder = rt.get_o(o, if set { atom::ADD } else { atom::SET })?;
    if !rt.is_callable(adder) {
        return Err(rt.not_fn(adder));
    }
    let (it, next) = rt.get_iterator(src)?;
    while let Some(item) = rt.iter_step(it, next)? {
        let r: Res<()> = (|| {
            if set {
                rt.call(adder, Value::obj(o), &[item])?;
                return Ok(());
            }
            let Some(e) = item.as_obj() else { return Err(rt.type_err("Iterator value is not an entry object")) };
            let k = rt.elem(e, 0)?;
            let v = rt.elem(e, 1)?;
            rt.call(adder, Value::obj(o), &[k, v])?;
            Ok(())
        })();
        if let Err(e) = r {
            return rt.iter_close_err(it, e);
        }
    }
    Ok(Value::obj(o))
}
/// get (0), has (1), delete (2), set/add (3); +8 para WeakSet.
fn weak_op(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let set = which & 8 != 0;
    let op = which & 7;
    let name = ["get", "has", "delete", if set { "add" } else { "set" }][op as usize];
    let o = weak_data(rt, a.this, set, name)?;
    let k = rt.arg(&a, 0);
    let key = can_be_held(rt, k);
    if op == 3 {
        let Some(key) = key else {
            let s = rt.show(k);
            return Err(rt.type_err(&format!("Invalid value used {}: {s}", if set { "in weak set" } else { "as weak map key" })));
        };
        let v = if set { Value::TRUE } else { rt.arg(&a, 1) };
        if let Kind::WeakMap(m) | Kind::WeakSet(m) = &mut rt.heap.obj_mut(o).kind {
            m.insert(key, v);
        }
        rt.charge(32)?;
        return Ok(a.this);
    }
    let (Kind::WeakMap(m) | Kind::WeakSet(m)) = &mut rt.heap.obj_mut(o).kind else { return Ok(Value::UNDEFINED) };
    let Some(key) = key else { return Ok(if op == 0 { Value::UNDEFINED } else { Value::FALSE }) };
    Ok(match op {
        0 => m.get(&key).copied().unwrap_or(Value::UNDEFINED),
        1 => Value::boolean(m.contains_key(&key)),
        _ => Value::boolean(m.remove(&key).is_some()),
    })
}
fn weakref_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor WeakRef requires 'new'"));
    }
    let t = rt.arg(&a, 0);
    if can_be_held(rt, t).is_none() {
        return Err(rt.type_err("WeakRef: target must be an object or a non-registered symbol"));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::WeakRef)?;
    rt.keep_during_job(t);
    Ok(Value::obj(rt.new_obj_proto(proto, Kind::WeakRef(t))))
}
fn weakref_deref(rt: &mut Runtime, a: Args) -> Res<Value> {
    match a.this.as_obj().map(|o| &rt.heap.obj(o).kind) {
        Some(&Kind::WeakRef(t)) => {
            rt.keep_during_job(t);
            Ok(rt.keep(t))
        }
        _ => Err(rt.type_err("Method WeakRef.prototype.deref called on incompatible receiver")),
    }
}

// ---- FinalizationRegistry ----

fn fin_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor FinalizationRegistry requires 'new'"));
    }
    let cleanup = rt.arg(&a, 0);
    if !rt.is_callable(cleanup) {
        return Err(rt.type_err("FinalizationRegistry: cleanup must be callable"));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::FinRegistry)?;
    let data = crate::heap::FinData { cleanup, ..Default::default() };
    Ok(Value::obj(rt.new_obj_proto(proto, Kind::Finalizer(Box::new(data)))))
}
fn fin_of<'a>(rt: &'a mut Runtime, this: Value, what: &str) -> Res<&'a mut crate::heap::FinData> {
    let ok = this.as_obj().is_some_and(|o| matches!(rt.heap.obj(o).kind, Kind::Finalizer(_)));
    if !ok {
        return Err(rt.type_err(&format!("Method FinalizationRegistry.prototype.{what} called on incompatible receiver")));
    }
    match &mut rt.heap.obj_mut(this.as_obj().unwrap_or_default()).kind {
        Kind::Finalizer(f) => Ok(f),
        _ => Err(Value::UNDEFINED),
    }
}
fn fin_register(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (target, held, token) = (rt.arg(&a, 0), rt.arg(&a, 1), rt.arg(&a, 2));
    fin_of(rt, a.this, "register")?;
    if can_be_held(rt, target).is_none() {
        return Err(rt.type_err("FinalizationRegistry.prototype.register: invalid target"));
    }
    if rt.same_value(target, held) {
        return Err(rt.type_err("FinalizationRegistry.prototype.register: target and holdings must not be same"));
    }
    if !token.is_undefined() && can_be_held(rt, token).is_none() {
        return Err(rt.type_err("FinalizationRegistry.prototype.register: invalid unregister token"));
    }
    rt.charge(48)?;
    fin_of(rt, a.this, "register")?.cells.push((target, held, token));
    Ok(Value::UNDEFINED)
}
fn fin_unregister(rt: &mut Runtime, a: Args) -> Res<Value> {
    let token = rt.arg(&a, 0);
    fin_of(rt, a.this, "unregister")?;
    if can_be_held(rt, token).is_none() {
        return Err(rt.type_err("FinalizationRegistry.prototype.unregister: invalid unregister token"));
    }
    let f = fin_of(rt, a.this, "unregister")?;
    let before = f.cells.len();
    f.cells.retain(|c| c.2 != token);
    Ok(Value::boolean(f.cells.len() != before))
}
/// Pone en cola la limpieza de un registro que tiene valores pendientes.
pub(crate) fn schedule_cleanup(rt: &mut Runtime, registry: ObjId) {
    let job = rt.native_data("", 0, fin_job, 0, Value::obj(registry));
    rt.enqueue_microtask(Value::obj(job));
}
fn fin_job(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (_, reg) = rt.fn_data(&a);
    let Some(o) = reg.as_obj() else { return Ok(Value::UNDEFINED) };
    let (cleanup, mut pending) = match &mut rt.heap.obj_mut(o).kind {
        Kind::Finalizer(f) => (f.cleanup, std::mem::take(&mut f.pending)),
        _ => return Ok(Value::UNDEFINED),
    };
    pending.reverse();
    // Fuera del registro nadie mas los sujeta mientras corren las limpiezas anteriores.
    for &held in &pending {
        rt.keep(held);
    }
    while let Some(held) = pending.pop() {
        if let Err(e) = rt.call(cleanup, Value::UNDEFINED, &[held]) {
            // Lo que queda se limpia en otra vuelta; el error llega al anfitrion.
            if !pending.is_empty() {
                pending.reverse();
                if let Kind::Finalizer(f) = &mut rt.heap.obj_mut(o).kind {
                    f.pending.extend(pending);
                }
                schedule_cleanup(rt, o);
            }
            return Err(e);
        }
    }
    Ok(Value::UNDEFINED)
}

pub(super) fn init(rt: &mut Runtime) {
    for (set, p, name, ip, iname) in [(0, P::Map, "Map", P::MapIter, "Map Iterator"), (1, P::Set, "Set", P::SetIter, "Set Iterator")] {
        let proto = rt.proto(p);
        let c = rt.native_data(name, 0, coll_ctor, set, Value::UNDEFINED);
        rt.heap.obj_mut(c).flags |= oflags::CTOR;
        rt.heap.add_prop(c, atom::PROTOTYPE, 0, Value::obj(proto));
        rt.def(proto, atom::CONSTRUCTOR, Value::obj(c), A_WC);
        let (g, k) = (rt.global, rt.key(name));
        rt.def(g, k, Value::obj(c), A_WC);
        rt.species_getter(c);
        let sb = set * 8;
        if set == 0 {
            rt.method_magic(proto, "get", 1, coll_op, 0);
            rt.method_magic(proto, "set", 2, coll_add, 0);
            rt.method_magic(proto, "getOrInsert", 2, get_or_insert, 0);
            rt.method_magic(proto, "getOrInsertComputed", 2, get_or_insert, 1);
            let gb = rt.native_data("groupBy", 2, super::object::group_by, 1, Value::UNDEFINED);
            let k = rt.key("groupBy");
            rt.def(c, k, Value::obj(gb), A_WC);
        } else {
            rt.method_magic(proto, "add", 1, coll_add, 1);
        }
        rt.method_magic(proto, "has", 1, coll_op, sb + 1);
        rt.method_magic(proto, "delete", 1, coll_op, sb + 2);
        rt.method_magic(proto, "clear", 0, coll_op, sb + 3);
        rt.getter_magic(proto, "size", coll_op, sb + 4);
        rt.method_magic(proto, "forEach", 1, coll_for_each, set);
        let entries = rt.method_magic(proto, "entries", 0, coll_iter, sb + 2);
        let values = rt.method_magic(proto, "values", 0, coll_iter, sb + 1);
        if set == 0 {
            rt.method_magic(proto, "keys", 0, coll_iter, 0);
            rt.def(proto, sym::ITERATOR, Value::obj(entries), A_WC);
        } else {
            rt.def(proto, atom::KEYS, Value::obj(values), A_WC);
            rt.def(proto, sym::ITERATOR, Value::obj(values), A_WC);
        }
        rt.tag(proto, name);
        let iter_proto = rt.proto(ip);
        let next = rt.method_magic(iter_proto, "next", 0, coll_iter_next, set);
        rt.protos[if set == 0 { P::MapIterNext } else { P::SetIterNext } as usize] = next;
        rt.tag(iter_proto, iname);
    }
    for (set, p, name) in [(0, P::WeakMap, "WeakMap"), (1, P::WeakSet, "WeakSet")] {
        let proto = rt.proto(p);
        let c = rt.native_data(name, 0, weak_ctor, set, Value::UNDEFINED);
        rt.heap.obj_mut(c).flags |= oflags::CTOR;
        rt.heap.add_prop(c, atom::PROTOTYPE, 0, Value::obj(proto));
        rt.def(proto, atom::CONSTRUCTOR, Value::obj(c), A_WC);
        let (g, k) = (rt.global, rt.key(name));
        rt.def(g, k, Value::obj(c), A_WC);
        let sb = set * 8;
        if set == 0 {
            rt.method_magic(proto, "get", 1, weak_op, 0);
            rt.method_magic(proto, "set", 2, weak_op, 3);
            rt.method_magic(proto, "getOrInsert", 2, get_or_insert, 2);
            rt.method_magic(proto, "getOrInsertComputed", 2, get_or_insert, 3);
        } else {
            rt.method_magic(proto, "add", 1, weak_op, sb + 3);
        }
        rt.method_magic(proto, "has", 1, weak_op, sb + 1);
        rt.method_magic(proto, "delete", 1, weak_op, sb + 2);
        rt.tag(proto, name);
    }
    let proto = rt.proto(P::WeakRef);
    rt.make_ctor("WeakRef", 1, weakref_ctor, proto);
    rt.method(proto, "deref", 0, weakref_deref);
    rt.tag(proto, "WeakRef");
    let proto = rt.proto(P::FinRegistry);
    rt.make_ctor("FinalizationRegistry", 1, fin_ctor, proto);
    rt.method(proto, "register", 2, fin_register);
    rt.method(proto, "unregister", 1, fin_unregister);
    rt.tag(proto, "FinalizationRegistry");
}
