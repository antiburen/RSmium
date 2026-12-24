//! Object y Object.prototype.

use super::*;

impl Runtime {
    /// ToPropertyDescriptor.
    pub(crate) fn to_desc(&mut self, v: Value) -> Res<Desc> {
        let Some(o) = v.as_obj() else { return Err(self.type_err("Property description must be an object")) };
        let mut d = Desc { value: Value::UNDEFINED, get: Value::UNDEFINED, set: Value::UNDEFINED, attrs: 0, has: 0 };
        for (key, has, attr) in [(atom::ENUMERABLE, H_E, A_E), (atom::CONFIGURABLE, H_C, A_C)] {
            if self.has(o, key)? {
                d.has |= has;
                let x = self.get_o(o, key)?;
                if self.truthy(x) {
                    d.attrs |= attr;
                }
            }
        }
        if self.has(o, atom::VALUE)? {
            d.has |= H_VALUE;
            d.value = self.get_o(o, atom::VALUE)?;
        }
        if self.has(o, atom::WRITABLE)? {
            d.has |= H_W;
            let x = self.get_o(o, atom::WRITABLE)?;
            if self.truthy(x) {
                d.attrs |= A_W;
            }
        }
        for (key, has) in [(atom::GET, H_GET), (atom::SET, H_SET)] {
            if self.has(o, key)? {
                let f = self.get_o(o, key)?;
                if !f.is_undefined() && !self.is_callable(f) {
                    let s = self.show(f);
                    return Err(self.type_err(&format!("Getter or setter must be a function: {s}")));
                }
                d.has |= has;
                if has == H_GET {
                    d.get = f;
                } else {
                    d.set = f;
                }
            }
        }
        if d.is_accessor() {
            if d.is_data() {
                return Err(self.type_err("Invalid property descriptor. Cannot both specify accessors and a value or writable attribute"));
            }
            d.attrs |= A_ACC;
        }
        Ok(d)
    }
    /// FromPropertyDescriptor.
    pub(crate) fn from_desc(&mut self, d: &Desc) -> Value {
        let o = self.new_object();
        if d.is_accessor() {
            self.def(o, atom::GET, d.get, A_WEC);
            self.def(o, atom::SET, d.set, A_WEC);
        } else {
            self.def(o, atom::VALUE, d.value, A_WEC);
            self.def(o, atom::WRITABLE, Value::boolean(d.attrs & A_W != 0), A_WEC);
        }
        self.def(o, atom::ENUMERABLE, Value::boolean(d.attrs & A_E != 0), A_WEC);
        self.def(o, atom::CONFIGURABLE, Value::boolean(d.attrs & A_C != 0), A_WEC);
        Value::obj(o)
    }
    /// Rellena los campos ausentes de un descriptor con sus valores por defecto.
    pub(crate) fn complete_desc(d: &mut Desc) {
        if d.is_accessor() {
            d.has |= H_GET | H_SET | H_E | H_C;
        } else {
            d.has |= H_VALUE | H_W | H_E | H_C;
        }
    }
    fn define_properties(&mut self, o: ObjId, props: Value) -> Res<()> {
        let p = self.to_object(props)?;
        let keys = self.own_keys(p)?;
        // Los getters de una propiedad pueden borrar las siguientes.
        for &k in &keys {
            self.keep_key(k);
        }
        let mut descs = Vec::new();
        for k in keys {
            if self.own_enumerable(p, k)? == Some(true) {
                let v = self.get_o(p, k)?;
                let d = self.to_desc(v)?;
                for x in [d.value, d.get, d.set] {
                    self.keep(x);
                }
                descs.push((k, d));
            }
        }
        for (k, d) in descs {
            self.define_or_throw(o, k, d)?;
        }
        Ok(())
    }
    pub(crate) fn key_list(&mut self, keys: Vec<PropKey>) -> Value {
        let vals: Vec<Value> = keys.into_iter().map(|k| self.key_value(k)).collect();
        Value::obj(self.new_array(vals))
    }
    pub(crate) fn class_of(&mut self, v: Value) -> Res<&'static str> {
        let Some(o) = v.as_obj() else {
            return Ok(match v.v() {
                V::Undef => "Undefined",
                V::Null => "Null",
                V::Bool(_) => "Boolean",
                V::Num(_) => "Number",
                V::Str(_) => "String",
                _ => "Object",
            });
        };
        if self.is_array(v)? {
            return Ok("Array");
        }
        let ob = self.heap.obj(o);
        Ok(match &ob.kind {
            Kind::Arguments(_) => "Arguments",
            Kind::Error => "Error",
            Kind::Date(_) => "Date",
            Kind::RegExp(_) => "RegExp",
            Kind::Prim(p) => match p.v() {
                V::Bool(_) => "Boolean",
                V::Num(_) => "Number",
                V::Str(_) => "String",
                _ => "Object",
            },
            _ if ob.flags & oflags::CALLABLE != 0 => "Function",
            _ => "Object",
        })
    }
}

fn object_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if !a.new_target.is_empty() && a.new_target != Value::obj(a.callee) {
        let p = rt.proto_from_ctor(a.new_target, P::Object)?;
        return Ok(Value::obj(rt.new_obj_proto(p, Kind::Plain)));
    }
    let v = rt.arg(&a, 0);
    if v.is_nullish() {
        return Ok(Value::obj(rt.new_object()));
    }
    Ok(Value::obj(rt.to_object(v)?))
}

fn assign(rt: &mut Runtime, a: Args) -> Res<Value> {
    let to = rt.to_object(rt.arg(&a, 0))?;
    for i in 1..a.argc as usize {
        let src = rt.arg(&a, i);
        if src.is_nullish() {
            continue;
        }
        let from = rt.to_object(src)?;
        let keys = rt.own_keys(from)?;
        for &k in &keys {
            rt.keep_key(k);
        }
        for k in keys {
            if rt.own_enumerable(from, k)? == Some(true) {
                let v = rt.get(from, k, Value::obj(from))?;
                rt.put(to, k, v)?;
            }
        }
    }
    Ok(Value::obj(to))
}
fn create(rt: &mut Runtime, a: Args) -> Res<Value> {
    let p = rt.arg(&a, 0);
    if !p.is_object() && !p.is_null() {
        let s = rt.show(p);
        return Err(rt.type_err(&format!("Object prototype may only be an Object or null: {s}")));
    }
    let o = rt.new_obj_proto(p, Kind::Plain);
    let props = rt.arg(&a, 1);
    if !props.is_undefined() {
        rt.define_properties(o, props)?;
    }
    Ok(Value::obj(o))
}
fn define_property(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(o) = rt.arg(&a, 0).as_obj() else { return Err(rt.type_err("Object.defineProperty called on non-object")) };
    let k = rt.to_key(rt.arg(&a, 1))?;
    let d = rt.to_desc(rt.arg(&a, 2))?;
    rt.define_or_throw(o, k, d)?;
    Ok(Value::obj(o))
}
fn define_properties_fn(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(o) = rt.arg(&a, 0).as_obj() else { return Err(rt.type_err("Object.defineProperties called on non-object")) };
    rt.define_properties(o, rt.arg(&a, 1))?;
    Ok(Value::obj(o))
}
/// keys (0), values (1), entries (2).
fn keys_values_entries(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let o = rt.to_object(rt.arg(&a, 0))?;
    if which == 0 {
        let keys = rt.enum_keys(o)?;
        return Ok(rt.key_list(keys));
    }
    let keys = rt.own_keys(o)?;
    for &k in &keys {
        rt.keep_key(k);
    }
    let out = rt.new_array(Vec::new());
    for k in keys {
        if matches!(k, PropKey::Sym(_)) {
            continue;
        }
        if rt.own_enumerable(o, k)? != Some(true) {
            continue;
        }
        let v = rt.get_o(o, k)?;
        let item = if which == 1 {
            v
        } else {
            let kv = rt.key_value(k);
            Value::obj(rt.new_array(vec![kv, v]))
        };
        rt.array_push(out, item)?;
    }
    Ok(Value::obj(out))
}
/// freeze (0), seal (1), preventExtensions (2).
fn integrity(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let v = rt.arg(&a, 0);
    let Some(o) = v.as_obj() else { return Ok(v) };
    let ok = if which == 2 { rt.prevent_extensions(o)? } else { rt.set_integrity(o, which == 0)? };
    if !ok {
        return Err(rt.type_err("Cannot prevent extensions"));
    }
    Ok(v)
}
/// isFrozen (0), isSealed (1), isExtensible (2).
fn test_integrity(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let Some(o) = rt.arg(&a, 0).as_obj() else { return Ok(Value::boolean(which != 2)) };
    let ext = rt.is_extensible(o)?;
    if which == 2 {
        return Ok(Value::boolean(ext));
    }
    if ext {
        return Ok(Value::FALSE);
    }
    for k in rt.own_keys(o)? {
        rt.keep_key(k);
        // Una propiedad de datos pendiente se juzga por sus atributos, sin crearla.
        let open = if let Some((_, a)) = rt.pending_data(o, k) {
            a & A_C != 0 || (which == 0 && a & A_W != 0)
        } else {
            rt.get_own(o, k)?.is_some_and(|d| d.attrs & A_C != 0 || (which == 0 && !d.is_accessor() && d.attrs & A_W != 0))
        };
        if open {
            return Ok(Value::FALSE);
        }
    }
    Ok(Value::TRUE)
}
fn from_entries(rt: &mut Runtime, a: Args) -> Res<Value> {
    let it = rt.arg(&a, 0);
    if it.is_nullish() {
        return Err(rt.type_err("Object.fromEntries requires an iterable"));
    }
    let o = rt.new_object();
    let (iter, next) = rt.get_iterator(it)?;
    while let Some(e) = rt.iter_step(iter, next)? {
        let r: Res<()> = (|| {
            let Some(eo) = e.as_obj() else { return Err(rt.type_err("Iterator value is not an entry object")) };
            let k = rt.get_o(eo, PropKey::Index(0))?;
            rt.keep(k);
            let v = rt.get_o(eo, PropKey::Index(1))?;
            let k = rt.to_key(k)?;
            rt.create_data(o, k, v)
        })();
        if let Err(e) = r {
            return rt.iter_close_err(iter, e);
        }
    }
    Ok(Value::obj(o))
}
fn get_own_property_descriptor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(rt.arg(&a, 0))?;
    let k = rt.to_key(rt.arg(&a, 1))?;
    Ok(match rt.get_own(o, k)? {
        Some(d) => rt.from_desc(&d),
        None => Value::UNDEFINED,
    })
}
fn get_own_property_descriptors(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(rt.arg(&a, 0))?;
    let out = rt.new_object();
    for k in rt.own_keys(o)? {
        rt.keep_key(k);
        if let Some(d) = rt.get_own(o, k)? {
            let v = rt.from_desc(&d);
            rt.create_data(out, k, v)?;
        }
    }
    Ok(Value::obj(out))
}
/// getOwnPropertyNames (0), getOwnPropertySymbols (1).
fn own_names(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let o = rt.to_object(rt.arg(&a, 0))?;
    let keys: Vec<PropKey> = rt.own_keys(o)?.into_iter().filter(|k| matches!(k, PropKey::Sym(_)) == (which == 1)).collect();
    Ok(rt.key_list(keys))
}
fn get_prototype_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(rt.arg(&a, 0))?;
    rt.get_proto(o)
}
fn set_prototype_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (v, p) = (rt.arg(&a, 0), rt.arg(&a, 1));
    if v.is_nullish() {
        return Err(rt.type_err("Object.setPrototypeOf called on null or undefined"));
    }
    if !p.is_object() && !p.is_null() {
        return Err(rt.type_err("Object prototype may only be an Object or null"));
    }
    let Some(o) = v.as_obj() else { return Ok(v) };
    if !rt.set_proto(o, p)? {
        return Err(rt.type_err("Cannot set prototype: cyclic value or non-extensible object"));
    }
    Ok(v)
}
fn is(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (x, y) = (rt.arg(&a, 0), rt.arg(&a, 1));
    Ok(Value::boolean(rt.same_value(x, y)))
}
fn has_own(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(rt.arg(&a, 0))?;
    let k = rt.to_key(rt.arg(&a, 1))?;
    Ok(Value::boolean(rt.has_own(o, k)?))
}
/// Object.groupBy (0) y Map.groupBy (1).
pub(crate) fn group_by(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (items, f) = (rt.arg(&a, 0), rt.arg(&a, 1));
    if items.is_nullish() {
        return Err(rt.type_err("groupBy requires an iterable"));
    }
    if !rt.is_callable(f) {
        return Err(rt.not_fn(f));
    }
    let out = if which == 0 { rt.new_obj_proto(Value::NULL, Kind::Plain) } else { rt.new_obj(P::Map, Kind::Map(Box::default())) };
    let (iter, next) = rt.get_iterator(items)?;
    let mut i = 0.0;
    while let Some(v) = rt.iter_step(iter, next)? {
        // Se guarda despues de llamar.
        rt.keep(v);
        let r: Res<()> = (|| {
            let k = rt.call(f, Value::UNDEFINED, &[v, Value::number(i)])?;
            let group = if which == 0 {
                let key = rt.to_key(k)?;
                rt.keep_key(key);
                match rt.own(out, key) {
                    Own::Data(g, _) => g,
                    _ => {
                        let g = Value::obj(rt.new_array(Vec::new()));
                        rt.create_data(out, key, g)?;
                        g
                    }
                }
            } else {
                match rt.map_get(out, k) {
                    Some(g) => g,
                    None => {
                        let g = Value::obj(rt.new_array(Vec::new()));
                        rt.map_set(out, k, g)?;
                        g
                    }
                }
            };
            match group.as_obj() {
                Some(g) => rt.array_push(g, v),
                None => Ok(()),
            }
        })();
        if let Err(e) = r {
            return rt.iter_close_err(iter, e);
        }
        i += 1.0;
    }
    Ok(Value::obj(out))
}

fn has_own_property(rt: &mut Runtime, a: Args) -> Res<Value> {
    let k = rt.to_key(rt.arg(&a, 0))?;
    let o = rt.to_object(a.this)?;
    Ok(Value::boolean(rt.has_own(o, k)?))
}
fn is_prototype_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(mut v) = rt.arg(&a, 0).as_obj() else { return Ok(Value::FALSE) };
    let o = rt.to_object(a.this)?;
    let mut steps = 0u32;
    loop {
        match rt.get_proto(v)?.as_obj() {
            None => return Ok(Value::FALSE),
            Some(p) if p == o => return Ok(Value::TRUE),
            Some(p) => v = p,
        }
        steps += 1;
        if steps & 1023 == 0 {
            rt.work(65536)?;
        }
    }
}
fn property_is_enumerable(rt: &mut Runtime, a: Args) -> Res<Value> {
    let k = rt.to_key(rt.arg(&a, 0))?;
    let o = rt.to_object(a.this)?;
    Ok(Value::boolean(rt.own_enumerable(o, k)? == Some(true)))
}
fn to_locale_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let f = rt.get_v(a.this, atom::TO_STRING)?;
    rt.call(f, a.this, &[])
}
pub(crate) fn object_to_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let tag = rt.class_of(a.this)?;
    if !a.this.is_nullish() {
        let o = rt.to_object(a.this)?;
        let t = rt.get(o, sym::TO_STRING_TAG, a.this)?;
        if t.is_string() {
            let s = rt.str("[object ");
            let (Some(x), Some(y)) = (s.as_str(), t.as_str()) else { return Ok(s) };
            let r = rt.concat(x, y)?;
            let end = rt.str("]");
            let (Some(x), Some(y)) = (r.as_str(), end.as_str()) else { return Ok(r) };
            return rt.concat(x, y);
        }
    }
    Ok(rt.str(&format!("[object {tag}]")))
}
fn value_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    Ok(Value::obj(rt.to_object(a.this)?))
}
fn proto_get(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    rt.get_proto(o)
}
fn proto_set(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.this.is_nullish() {
        return Err(rt.type_err("Object.prototype.__proto__ called on null or undefined"));
    }
    let p = rt.arg(&a, 0);
    if let Some(o) = a.this.as_obj()
        && (p.is_object() || p.is_null())
        && !rt.set_proto(o, p)?
    {
        return Err(rt.type_err("Cannot set prototype: cyclic value or non-extensible object"));
    }
    Ok(Value::UNDEFINED)
}
/// __defineGetter__ (0) y __defineSetter__ (1).
fn define_accessor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let o = rt.to_object(a.this)?;
    let f = rt.arg(&a, 1);
    if !rt.is_callable(f) {
        return Err(rt.not_fn(f));
    }
    let k = rt.to_key(rt.arg(&a, 0))?;
    let has = (if which == 0 { H_GET } else { H_SET }) | H_E | H_C;
    rt.define_or_throw(o, k, Desc { value: Value::UNDEFINED, get: f, set: f, attrs: A_E | A_C | A_ACC, has })?;
    Ok(Value::UNDEFINED)
}
/// __lookupGetter__ (0) y __lookupSetter__ (1).
fn lookup_accessor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let mut o = rt.to_object(a.this)?;
    let k = rt.to_key(rt.arg(&a, 0))?;
    loop {
        if let Some(d) = rt.get_own(o, k)? {
            return Ok(if !d.is_accessor() {
                Value::UNDEFINED
            } else if which == 0 {
                d.get
            } else {
                d.set
            });
        }
        match rt.get_proto(o)?.as_obj() {
            Some(p) => o = p,
            None => return Ok(Value::UNDEFINED),
        }
    }
}

pub(super) fn init(rt: &mut Runtime) {
    let p = rt.proto(P::Object);
    let c = rt.make_ctor("Object", 1, object_ctor, p);
    rt.method(c, "assign", 2, assign);
    rt.method(c, "create", 2, create);
    rt.method(c, "defineProperty", 3, define_property);
    rt.method(c, "defineProperties", 2, define_properties_fn);
    rt.method_magic(c, "keys", 1, keys_values_entries, 0);
    rt.method_magic(c, "values", 1, keys_values_entries, 1);
    rt.method_magic(c, "entries", 1, keys_values_entries, 2);
    rt.method_magic(c, "freeze", 1, integrity, 0);
    rt.method_magic(c, "seal", 1, integrity, 1);
    rt.method_magic(c, "preventExtensions", 1, integrity, 2);
    rt.method_magic(c, "isFrozen", 1, test_integrity, 0);
    rt.method_magic(c, "isSealed", 1, test_integrity, 1);
    rt.method_magic(c, "isExtensible", 1, test_integrity, 2);
    rt.method(c, "fromEntries", 1, from_entries);
    rt.method(c, "getOwnPropertyDescriptor", 2, get_own_property_descriptor);
    rt.method(c, "getOwnPropertyDescriptors", 1, get_own_property_descriptors);
    rt.method_magic(c, "getOwnPropertyNames", 1, own_names, 0);
    rt.method_magic(c, "getOwnPropertySymbols", 1, own_names, 1);
    rt.method(c, "getPrototypeOf", 1, get_prototype_of);
    rt.method(c, "setPrototypeOf", 2, set_prototype_of);
    rt.method(c, "is", 2, is);
    rt.method(c, "hasOwn", 2, has_own);
    rt.method_magic(c, "groupBy", 2, group_by, 0);

    rt.method(p, "hasOwnProperty", 1, has_own_property);
    rt.method(p, "isPrototypeOf", 1, is_prototype_of);
    rt.method(p, "propertyIsEnumerable", 1, property_is_enumerable);
    rt.method(p, "toLocaleString", 0, to_locale_string);
    rt.method(p, "toString", 0, object_to_string);
    rt.method(p, "valueOf", 0, value_of);
    let k = rt.key("__proto__");
    rt.accessor(p, k, "__proto__", Some(proto_get), Some(proto_set));
    rt.method_magic(p, "__defineGetter__", 2, define_accessor, 0);
    rt.method_magic(p, "__defineSetter__", 2, define_accessor, 1);
    rt.method_magic(p, "__lookupGetter__", 1, lookup_accessor, 0);
    rt.method_magic(p, "__lookupSetter__", 1, lookup_accessor, 1);
}
