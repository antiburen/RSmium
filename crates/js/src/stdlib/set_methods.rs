//! `union`, `intersection`, `difference`, `symmetricDifference`, `isSubsetOf`, `isSupersetOf` e
//! `isDisjointFrom` de `Set` contra cualquier objeto con `size`, `has` y `keys`.

use super::*;

const UNION: i32 = 0;
const INTERSECTION: i32 = 1;
const DIFFERENCE: i32 = 2;
const SYMMETRIC: i32 = 3;
const SUBSET: i32 = 4;
const SUPERSET: i32 = 5;
const DISJOINT: i32 = 6;
const NAMES: [&str; 7] = ["union", "intersection", "difference", "symmetricDifference", "isSubsetOf", "isSupersetOf", "isDisjointFrom"];

/// GetSetRecord: lo que se pide al otro conjunto.
struct Other {
    obj: Value,
    size: f64,
    has: Value,
    keys: Value,
}

fn other_record(rt: &mut Runtime, v: Value) -> Res<Other> {
    let Some(o) = v.as_obj() else { return Err(rt.type_err("The argument is not a set-like object")) };
    let k = rt.key("size");
    let raw = rt.get_o(o, k)?;
    let n = rt.to_number(raw)?;
    if n.is_nan() {
        return Err(rt.type_err("The .size property is NaN"));
    }
    let size = n.trunc() + 0.0;
    if size < 0.0 {
        let shown = crate::numconv::num_to_string(size);
        return Err(rt.range_err(&format!("'{shown}' is an invalid size")));
    }
    let k = rt.key("has");
    let has = rt.get_o(o, k)?;
    if !rt.is_callable(has) {
        return Err(rt.not_fn(has));
    }
    rt.keep(has);
    let keys = rt.get_o(o, atom::KEYS)?;
    if !rt.is_callable(keys) {
        return Err(rt.not_fn(keys));
    }
    rt.keep(keys);
    Ok(Other { obj: v, size, has, keys })
}

impl Runtime {
    /// GetKeysIterator.
    fn keys_iterator(&mut self, other: &Other) -> Res<(Value, Value)> {
        let it = self.call(other.keys, other.obj, &[])?;
        let Some(o) = it.as_obj() else { return Err(self.type_err("Result of the keys method is not an object")) };
        let next = self.get_o(o, atom::NEXT)?;
        if !self.is_callable(next) {
            return Err(self.not_fn(next));
        }
        self.keep(next);
        Ok((it, next))
    }
    fn set_size(&mut self, s: ObjId) -> f64 {
        self.map_data(s).map_or(0.0, |d| f64::from(d.live))
    }
    /// El elemento en la posicion `i` (las borradas, vacias); `None` pasado el final.
    fn set_at(&mut self, s: ObjId, i: usize) -> Option<Value> {
        self.map_data(s).and_then(|d| d.entries.get(i)).map(|e| e.0)
    }
    /// Un `Set` nuevo del intrinseco, con los elementos de `from`.
    fn new_set(&mut self, from: Option<ObjId>) -> Res<ObjId> {
        let s = self.new_obj(P::Set, Kind::Set(Box::default()));
        if let Some(from) = from {
            let mut i = 0;
            while let Some(e) = self.set_at(from, i) {
                i += 1;
                if !e.is_empty() {
                    self.map_set(s, e, Value::UNDEFINED)?;
                }
                self.work(64)?;
            }
        }
        Ok(s)
    }
    /// Recorre `s` (que puede cambiar mientras tanto) preguntando a `other.has` por cada
    /// elemento, hasta que `f` devuelva false. No se compacta mientras dura.
    fn set_ask(&mut self, s: ObjId, other: &Other, mut f: impl FnMut(&mut Runtime, Value, bool) -> Res<bool>) -> Res<()> {
        if let Some(d) = self.map_data(s) {
            d.lock += 1;
        }
        let mark = self.tmp.len();
        let mut i = 0;
        let r = loop {
            let Some(e) = self.set_at(s, i) else { break Ok(()) };
            i += 1;
            if let Err(x) = self.tick() {
                break Err(x);
            }
            if e.is_empty() {
                continue;
            }
            self.keep(e);
            let go = self.call(other.has, other.obj, &[e]).and_then(|r| {
                let found = self.truthy(r);
                f(self, e, found)
            });
            match go {
                Ok(true) => self.tmp.truncate(mark),
                Ok(false) => break Ok(()),
                Err(x) => break Err(x),
            }
        };
        if let Some(d) = self.map_data(s) {
            d.lock -= 1;
        }
        r
    }
    /// Recorre las claves de `other` hasta que `f` devuelva false; entonces cierra el iterador.
    fn set_keys(&mut self, other: &Other, mut f: impl FnMut(&mut Runtime, Value) -> Res<bool>) -> Res<()> {
        let (it, next) = self.keys_iterator(other)?;
        let mark = self.tmp.len();
        loop {
            self.tick()?;
            let Some(v) = self.iter_step(it, next)? else { return Ok(()) };
            self.keep(v);
            // -0 se guarda como +0.
            let v = if v.as_number() == Some(0.0) { Value::int(0) } else { v };
            if !f(self, v)? {
                return self.iter_close(it);
            }
            self.tmp.truncate(mark);
        }
    }
}

fn set_method(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let s = match a.this.as_obj() {
        Some(o) if matches!(rt.heap.obj(o).kind, Kind::Set(_)) => o,
        _ => {
            let name = NAMES[which as usize];
            return Err(rt.type_err(&format!("Method Set.prototype.{name} called on incompatible receiver")));
        }
    };
    let v = rt.arg(&a, 0);
    let other = other_record(rt, v)?;
    let small = rt.set_size(s) <= other.size;
    Ok(match which {
        UNION => {
            let (it, next) = rt.keys_iterator(&other)?;
            let out = rt.new_set(Some(s))?;
            let mark = rt.tmp.len();
            loop {
                rt.tick()?;
                let Some(v) = rt.iter_step(it, next)? else { break };
                rt.keep(v);
                rt.map_set(out, v, Value::UNDEFINED)?;
                rt.tmp.truncate(mark);
            }
            Value::obj(out)
        }
        INTERSECTION => {
            let out = rt.new_set(None)?;
            if small {
                rt.set_ask(s, &other, |rt, e, found| {
                    if found {
                        rt.map_set(out, e, Value::UNDEFINED)?;
                    }
                    Ok(true)
                })?;
            } else {
                rt.set_keys(&other, |rt, v| {
                    if rt.map_has(s, v) {
                        rt.map_set(out, v, Value::UNDEFINED)?;
                    }
                    Ok(true)
                })?;
            }
            Value::obj(out)
        }
        DIFFERENCE => {
            let out = rt.new_set(Some(s))?;
            if small {
                // Sobre la copia, que `has` no puede tocar.
                rt.set_ask(out, &other, |rt, e, found| {
                    if found {
                        rt.map_delete(out, e);
                    }
                    Ok(true)
                })?;
            } else {
                rt.set_keys(&other, |rt, v| {
                    rt.map_delete(out, v);
                    Ok(true)
                })?;
            }
            Value::obj(out)
        }
        SYMMETRIC => {
            let (it, next) = rt.keys_iterator(&other)?;
            let out = rt.new_set(Some(s))?;
            let mark = rt.tmp.len();
            loop {
                rt.tick()?;
                let Some(v) = rt.iter_step(it, next)? else { break };
                rt.keep(v);
                if rt.map_has(s, v) {
                    rt.map_delete(out, v);
                } else {
                    rt.map_set(out, v, Value::UNDEFINED)?;
                }
                rt.tmp.truncate(mark);
            }
            Value::obj(out)
        }
        SUBSET => {
            let mut all = small;
            if all {
                rt.set_ask(s, &other, |_, _, found| {
                    all = found;
                    Ok(found)
                })?;
            }
            Value::boolean(all)
        }
        SUPERSET => {
            let mut all = rt.set_size(s) >= other.size;
            if all {
                rt.set_keys(&other, |rt, v| {
                    all = rt.map_has(s, v);
                    Ok(all)
                })?;
            }
            Value::boolean(all)
        }
        _ => {
            let mut disjoint = true;
            if small {
                rt.set_ask(s, &other, |_, _, found| {
                    disjoint = !found;
                    Ok(!found)
                })?;
            } else {
                rt.set_keys(&other, |rt, v| {
                    disjoint = !rt.map_has(s, v);
                    Ok(disjoint)
                })?;
            }
            Value::boolean(disjoint)
        }
    })
}

pub(crate) fn init(rt: &mut Runtime) {
    let proto = rt.proto(P::Set);
    for which in [UNION, INTERSECTION, DIFFERENCE, SYMMETRIC, SUBSET, SUPERSET, DISJOINT] {
        rt.method_magic(proto, NAMES[which as usize], 1, set_method, which);
    }
}
