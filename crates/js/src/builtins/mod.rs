//! Objetos integrados. Este modulo contiene las utilidades comunes y el arranque.

pub(crate) use crate::heap::*;
pub(crate) use crate::object::*;
pub(crate) use crate::runtime::*;
pub(crate) use crate::strings::{Str, StrBuf, View};
pub(crate) use crate::value::*;

mod array;
mod collections;
pub(crate) use collections::schedule_cleanup;
pub(crate) mod date;
mod error;
mod from_async;
mod function;
mod global;
pub(crate) mod iter;
mod json;
mod math;
mod number;
mod object;
pub(crate) mod promise;
mod proxy;
mod reflect;
mod regexp;
pub use regexp::pattern_matches;
mod string;
pub(crate) mod symbol;

impl Runtime {
    /// Funcion nativa con selector y dato asociado.
    pub(crate) fn native_data(&mut self, name: &str, len: u32, f: NativeFn, magic: i32, data: Value) -> ObjId {
        let proto = Value::obj(self.proto(P::Function));
        let o = self.alloc(Object {
            proto: proto.into(),
            kind: if data.is_undefined() { Kind::Native(f, magic) } else { Kind::NativeData(f, Box::new((magic, data))) },
            flags: oflags::EXTENSIBLE | oflags::CALLABLE,
            ..Object::default()
        });
        let n = if name.is_empty() { Value::str(sk(atom::EMPTY)) } else { Value::str(self.intern(name)) };
        self.heap.add_prop(o, atom::LENGTH, A_C, Value::number(len as f64));
        self.heap.add_prop(o, atom::NAME, A_C, n);
        o
    }
    pub(crate) fn native_fn(&mut self, name: &str, len: u32, f: NativeFn) -> ObjId {
        self.native_data(name, len, f, 0, Value::UNDEFINED)
    }
    /// Define un metodo (escribible, configurable, no enumerable).
    pub(crate) fn method(&mut self, o: ObjId, name: &str, len: u32, f: NativeFn) -> ObjId {
        let func = self.native_fn(name, len, f);
        let k = self.key(name);
        self.def(o, k, Value::obj(func), A_WC);
        func
    }
    pub(crate) fn method_magic(&mut self, o: ObjId, name: &str, len: u32, f: NativeFn, magic: i32) -> ObjId {
        let func = self.native_data(name, len, f, magic, Value::UNDEFINED);
        let k = self.key(name);
        self.def(o, k, Value::obj(func), A_WC);
        func
    }
    pub(crate) fn method_key(&mut self, o: ObjId, key: PropKey, name: &str, len: u32, f: NativeFn) -> ObjId {
        let func = self.native_fn(name, len, f);
        self.def(o, key, Value::obj(func), A_WC);
        func
    }
    /// Define un accesor con getter y setter opcional.
    pub(crate) fn accessor(&mut self, o: ObjId, key: PropKey, name: &str, get: Option<NativeFn>, set: Option<NativeFn>) {
        let g = match get {
            Some(f) => Value::obj(self.native_fn(&format!("get {name}"), 0, f)),
            None => Value::UNDEFINED,
        };
        let s = match set {
            Some(f) => Value::obj(self.native_fn(&format!("set {name}"), 1, f)),
            None => Value::UNDEFINED,
        };
        let _ = self.define(o, key, Desc::accessor(g, s, A_C));
    }
    pub(crate) fn getter(&mut self, o: ObjId, name: &str, f: NativeFn) {
        let k = self.key(name);
        self.accessor(o, k, name, Some(f), None);
    }
    pub(crate) fn getter_magic(&mut self, o: ObjId, name: &str, f: NativeFn, magic: i32) {
        let g = self.native_data(&format!("get {name}"), 0, f, magic, Value::UNDEFINED);
        let k = self.key(name);
        let _ = self.define(o, k, Desc::accessor(Value::obj(g), Value::UNDEFINED, A_C));
    }
    /// Constante: ni escribible, ni enumerable, ni configurable.
    pub(crate) fn constant(&mut self, o: ObjId, name: &str, v: Value) {
        let k = self.key(name);
        self.def(o, k, v, 0);
    }
    pub(crate) fn tag(&mut self, o: ObjId, name: &str) {
        let v = self.str(name);
        self.def(o, sym::TO_STRING_TAG, v, A_C);
    }
    /// Crea un constructor nativo enlazado con su prototipo y lo publica como global.
    pub(crate) fn make_ctor(&mut self, name: &str, len: u32, f: NativeFn, proto: ObjId) -> ObjId {
        let c = self.native_fn(name, len, f);
        self.heap.obj_mut(c).flags |= oflags::CTOR;
        self.heap.add_prop(c, atom::PROTOTYPE, 0, Value::obj(proto));
        self.def(proto, atom::CONSTRUCTOR, Value::obj(c), A_WC);
        let k = self.key(name);
        let g = self.global;
        self.def(g, k, Value::obj(c), A_WC);
        c
    }
    pub(crate) fn species_getter(&mut self, ctor: ObjId) {
        self.accessor(ctor, sym::SPECIES, "[Symbol.species]", Some(return_this), None);
    }
    /// SpeciesConstructor(O, default).
    pub(crate) fn species_ctor(&mut self, o: ObjId, default: Value) -> Res<Value> {
        let c = self.get_o(o, atom::CONSTRUCTOR)?;
        if c.is_undefined() {
            return Ok(default);
        }
        let Some(co) = c.as_obj() else { return Err(self.type_err("object.constructor is not an object")) };
        let s = self.get_o(co, sym::SPECIES)?;
        if s.is_nullish() {
            return Ok(default);
        }
        if self.is_ctor(s) {
            return Ok(s);
        }
        Err(self.type_err("object.constructor[Symbol.species] is not a constructor"))
    }
    /// Dato asociado a la funcion nativa en ejecucion.
    pub(crate) fn fn_data(&self, a: &Args) -> (i32, Value) {
        match &self.heap.obj(a.callee).kind {
            &Kind::Native(_, m) => (m, Value::UNDEFINED),
            Kind::NativeData(_, d) => **d,
            _ => (0, Value::UNDEFINED),
        }
    }
    /// Objeto `{ value, done }`.
    pub(crate) fn iter_result(&mut self, value: Value, done: bool) -> Value {
        let o = self.new_object();
        self.heap.add_prop(o, atom::VALUE, A_WEC, value);
        self.heap.add_prop(o, atom::DONE, A_WEC, Value::boolean(done));
        Value::obj(o)
    }
    /// Congela un objeto (Object.freeze).
    pub(crate) fn freeze(&mut self, o: ObjId) -> Res<()> {
        self.set_integrity(o, true).map(|_| ())
    }
    pub(crate) fn set_integrity(&mut self, o: ObjId, frozen: bool) -> Res<bool> {
        if !self.prevent_extensions(o)? {
            return Ok(false);
        }
        if let Kind::Typed(_) = self.heap.obj(o).kind
            && frozen
            && self.typed_len(o) > 0
        {
            return Err(self.type_err("Cannot freeze array buffer views with elements"));
        }
        let keys = self.own_keys(o)?;
        for &k in &keys {
            self.keep_key(k);
        }
        for k in keys {
            let mut d = Desc { value: Value::UNDEFINED, get: Value::UNDEFINED, set: Value::UNDEFINED, attrs: 0, has: H_C };
            if frozen && self.pending_data(o, k).is_some() {
                d.has |= H_W;
            } else if frozen {
                match self.get_own(o, k)? {
                    None => continue,
                    Some(cur) if cur.is_accessor() => {}
                    Some(_) => d.has |= H_W,
                }
            }
            self.define_or_throw(o, k, d)?;
        }
        // Los nombres privados no se ven afectados.
        Ok(true)
    }
    pub(crate) fn this_obj(&mut self, a: &Args, what: &str) -> Res<ObjId> {
        match a.this.as_obj() {
            Some(o) => Ok(o),
            None => Err(self.type_err(&format!("{what} called on non-object"))),
        }
    }
}

pub(crate) fn return_this(_: &mut Runtime, a: Args) -> Res<Value> {
    Ok(a.this)
}

pub(crate) fn init(rt: &mut Runtime) {
    // Todos los prototipos existen antes de poblarlos.
    let op = rt.heap.alloc_obj(Object { proto: ProtoRef::NONE, flags: oflags::EXTENSIBLE, ..Object::default() });
    rt.protos[P::Object as usize] = op;
    for i in 1..P::Count as usize {
        let proto = Value::obj(op);
        rt.protos[i] = rt.heap.alloc_obj(Object { proto: proto.into(), flags: oflags::EXTENSIBLE, ..Object::default() });
    }
    rt.global = rt.new_object();
    function::init(rt);
    object::init(rt);
    error::init(rt);
    symbol::init(rt);
    iter::init(rt);
    crate::stdlib::iterator::init(rt);
    crate::stdlib::disposable::init(rt);
    array::init(rt);
    string::init(rt);
    number::init(rt);
    math::init(rt);
    crate::stdlib::math_precise::init(rt);
    json::init(rt);
    date::init(rt);
    regexp::init(rt);
    collections::init(rt);
    crate::stdlib::set_methods::init(rt);
    promise::init(rt);
    proxy::init(rt);
    reflect::init(rt);
    crate::buffers::init(rt);
    global::init(rt);
    crate::intl::init(rt);
}
