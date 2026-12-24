//! Lo que no se crea hasta que se lee. Las clases de pendientes se guardan como accesores (una
//! celda), asi que ningun camino rapido las toma por un valor.
//!
//! - Accesores y metodos de las clases del anfitrion: una ventana declara miles y una pagina usa
//!   unos pocos. La forma y el orden son los finales desde el registro; la celda es
//!   `(codigo, EMPTY)` en un accesor y `(EMPTY, codigo)` en un metodo, que para el script es una
//!   propiedad de datos.
//! - Propiedades de datos ([`Runtime::define_lazy_property`]): para el script lo son desde el
//!   principio; la celda es `(EMPTY, inicializador)`, y `(EMPTY, undefined)` mientras se ejecuta.

use crate::heap::*;
use crate::object::{Desc, H_C, H_E, H_VALUE, H_W};
use crate::runtime::*;
use crate::value::*;
use crate::{CallInfo, HostResult, JsError};
use std::rc::Rc;

/// Miembros pendientes que caben en una clase: su indice va en los 16 bits bajos del codigo.
const MAX_PER_CLASS: usize = 1 << 16;

/// Anade un pendiente creciendo de cuarto en cuarto: las clases viven lo que su ventana y el
/// doble de capacidad de un vector corriente quedaria sin usar.
fn push_member(v: &mut Vec<LazyMember>, m: LazyMember) {
    if v.len() == v.capacity() {
        v.reserve_exact((v.len() / 4).max(4));
    }
    v.push(m);
}

/// Un accesor o un metodo (en `get`) declarado y aun sin funciones.
pub(crate) struct LazyMember {
    /// La clave de su propiedad, que la mantiene viva mientras exista la celda: no se copia el
    /// nombre en cada ventana, que declara miles.
    name: StrId,
    get: Option<HostFn>,
    set: Option<HostFn>,
    arity: u32,
}

impl Runtime {
    /// Publica en el prototipo de la clase `class`, ya registrada, el accesor `name`.
    pub(crate) fn class_accessor(&mut self, class: u32, proto: ObjId, name: &str, get: Option<HostFn>, set: Option<HostFn>) {
        let key = self.key(name);
        let shape = self.heap.obj(proto).shape;
        let free = match key {
            PropKey::Str(s) if self.heap.lookup(shape, key).is_none() => Some(s),
            _ => None,
        };
        let pending = self.class_ref(class).map_or(MAX_PER_CLASS, |c| c.lazy.len());
        // Un nombre repetido (tapa a un metodo, o completa un accesor) se define como siempre.
        let Some(id) = free.filter(|_| pending < MAX_PER_CLASS) else {
            let g = get.map_or(Value::UNDEFINED, |f| Value::obj(self.host_fn_object(&format!("get {name}"), 0, f, false)));
            let s = set.map_or(Value::UNDEFINED, |f| Value::obj(self.host_fn_object(&format!("set {name}"), 1, f, false)));
            let _ = self.define(proto, key, Desc::accessor(g, s, A_E | A_C));
            return;
        };
        let Some(c) = self.class_mut(class) else { return };
        push_member(&mut c.lazy, LazyMember { name: id, get, set, arity: 0 });
        let code = u64::from(class) << 16 | pending as u64;
        let cell = self.heap.alloc_cell(Value::number(code as f64), Value::EMPTY);
        self.heap.add_prop(proto, key, A_E | A_C | A_ACC, Value::cell(cell));
    }

    /// Publica en `obj` (el prototipo o el constructor de la clase `class`, ya registrada) el
    /// metodo `name`, cuya funcion se crea la primera vez que se lee.
    pub(crate) fn class_method(&mut self, class: u32, obj: ObjId, name: &str, arity: u32, f: HostFn) {
        let key = self.key(name);
        let shape = self.heap.obj(obj).shape;
        let free = match key {
            PropKey::Str(s) if self.heap.lookup(shape, key).is_none() => Some(s),
            _ => None,
        };
        let pending = self.class_ref(class).map_or(MAX_PER_CLASS, |c| c.lazy.len());
        // Un nombre repetido sustituye al anterior.
        let Some(id) = free.filter(|_| pending < MAX_PER_CLASS) else {
            let func = self.host_fn_object(name, arity, f, false);
            self.def(obj, key, Value::obj(func), A_WEC);
            return;
        };
        let Some(c) = self.class_mut(class) else { return };
        push_member(&mut c.lazy, LazyMember { name: id, get: Some(f), set: None, arity });
        let code = u64::from(class) << 16 | pending as u64;
        let cell = self.heap.alloc_cell(Value::EMPTY, Value::number(code as f64));
        self.heap.add_prop(obj, key, A_WEC | A_ACC, Value::cell(cell));
    }

    /// Publica en el global `g` la clase `class`, registrada y sin construir: una propiedad de
    /// datos cuya celda es `(EMPTY, -(class + 1))`.
    pub(crate) fn publish_class(&mut self, g: ObjId, key: PropKey, class: u32) {
        // Donde ya haya algo que no se puede redefinir, se queda como esta.
        if !self.define(g, key, Desc::data(Value::UNDEFINED, A_WC)).unwrap_or(false) {
            return;
        }
        let cell = self.heap.alloc_cell(Value::EMPTY, Value::number(-(f64::from(class) + 1.0)));
        self.replace_named(g, key, Value::cell(cell), A_WC | A_ACC);
    }

    /// La funcion de un metodo pendiente, creada en el realm de su clase.
    fn make_method(&mut self, code: f64) -> Value {
        let code = code as u64;
        let (class, i) = ((code >> 16) as u32, (code & 0xFFFF) as usize);
        let back = self.enter_class_realm(class);
        let member = self.class_mut(class).and_then(|c| c.lazy.get_mut(i));
        let v = match member.and_then(|m| Some((m.get.take()?, m.name, m.arity))) {
            Some((f, name, arity)) => {
                let name = self.heap.str(name).to_string();
                Value::obj(self.host_fn_object(&name, arity, f, false))
            }
            None => Value::UNDEFINED,
        };
        if let Some(r) = back {
            let _ = self.switch_realm(r);
        }
        v
    }

    /// Si `key` es en `o` algo que se crea sin ejecutar nada: un metodo de clase aun sin funcion
    /// o una clase sin construir.
    pub(crate) fn pending_native(&mut self, o: ObjId, key: PropKey) -> bool {
        self.pending_data(o, key).is_some_and(|(cell, _)| self.heap.cells.items[cell.0 as usize].1.as_number().is_some())
    }

    /// El identificador de la clase que `key` publica en `o` sin haberla leido aun.
    pub(crate) fn pending_class(&mut self, o: ObjId, key: PropKey) -> Option<u32> {
        let (cell, _) = self.pending_data(o, key)?;
        let code = self.heap.cells.items[cell.0 as usize].1.as_number()?;
        (code < 0.0).then_some((-code - 1.0) as u32)
    }

    /// Crea las funciones de un accesor pendiente, en el realm de su clase, y las deja en su celda.
    #[inline(never)]
    pub(crate) fn materialize_accessor(&mut self, cell: CellId, code: Value) -> (Value, Value) {
        let code = code.as_number().unwrap_or(0.0) as u64;
        let (class, i) = ((code >> 16) as u32, (code & 0xFFFF) as usize);
        let back = self.enter_class_realm(class);
        let (mut g, mut s) = (Value::UNDEFINED, Value::UNDEFINED);
        // Las funciones salen una vez: despues no queda ninguna.
        if let Some((name, get, set)) = self.class_mut(class).and_then(|c| c.lazy.get_mut(i)).map(|a| (a.name, a.get.take(), a.set.take()))
            && (get.is_some() || set.is_some())
        {
            let name = self.heap.str(name).to_string();
            if let Some(f) = get {
                g = Value::obj(self.host_fn_object(&format!("get {name}"), 0, f, false));
            }
            if let Some(f) = set {
                s = Value::obj(self.host_fn_object(&format!("set {name}"), 1, f, false));
            }
        }
        if let Some(r) = back {
            let _ = self.switch_realm(r);
        }
        self.heap.cells.items[cell.0 as usize] = CellData(g, s);
        self.heap.remember(g);
        self.heap.remember(s);
        (g, s)
    }

    /// Publica en `obj` la propiedad de datos `name`, escribible y configurable, cuyo valor da
    /// `init` (con `this` = `obj`) la primera vez que se lee: `obj.name` o su descriptor. Saber
    /// que esta (`in`, las claves), borrarla, asignarla o congelarla no llama a `init`. Si `init`
    /// lanza, la propiedad sigue pendiente; si se lee a si misma, da `undefined`. `init` puede
    /// definir ella la propiedad (un modulo que instala varias a la vez), y entonces manda eso.
    /// Se ejecuta en el realm que este activo ahora.
    pub fn define_lazy_property(
        &mut self,
        obj: Value,
        name: &str,
        enumerable: bool,
        init: impl Fn(&mut Runtime, &CallInfo) -> HostResult + 'static,
    ) -> Result<(), JsError> {
        self.enter();
        self.keep(obj);
        let key = self.api_key(name);
        let f = Value::obj(self.host_fn_object("", 0, Rc::new(init), false));
        self.keep(f);
        let r = self.add_lazy_data(obj, key, A_W | if enumerable { A_E } else { 0 } | A_C, f);
        self.leave(r)
    }

    /// Como [`Runtime::define_lazy_property`] con una funcion como inicializador, que se llama sin
    /// argumentos; la propiedad la mantiene viva.
    pub fn define_lazy_function(&mut self, obj: Value, name: &str, enumerable: bool, init: Value) -> Result<(), JsError> {
        self.enter();
        self.keep(obj);
        self.keep(init);
        let key = self.api_key(name);
        let callable = init.as_obj().is_some_and(|o| self.heap.obj(o).flags & oflags::CALLABLE != 0);
        let r = if callable {
            self.add_lazy_data(obj, key, A_W | if enumerable { A_E } else { 0 } | A_C, init)
        } else {
            Err(self.type_err("define_lazy_function needs a function"))
        };
        self.leave(r)
    }

    fn add_lazy_data(&mut self, obj: Value, key: PropKey, attrs: u8, f: Value) -> Res<()> {
        let Some(o) = obj.as_obj().filter(|&o| !matches!(self.heap.obj(o).kind, Kind::Proxy(..) | Kind::Namespace(_))) else {
            return Err(self.type_err("define_lazy_property called on non-object"));
        };
        // Se declara como `undefined` (con las comprobaciones de siempre) y despues se cambia.
        self.define_or_throw(o, key, Desc::data(Value::UNDEFINED, attrs))?;
        let cell = self.heap.alloc_cell(Value::EMPTY, f);
        if !self.replace_named(o, key, Value::cell(cell), attrs | A_ACC) {
            return Err(self.type_err("define_lazy_property needs a named property"));
        }
        Ok(())
    }

    /// El valor de la propiedad de datos pendiente `key` de `o`, que desde ahora es una corriente.
    #[inline(never)]
    pub(crate) fn materialize_data(&mut self, o: ObjId, key: PropKey) -> Res<Value> {
        let Some((cell, _)) = self.pending_data(o, key) else { return Ok(Value::UNDEFINED) };
        let CellData(_, init) = self.heap.cells.items[cell.0 as usize];
        if init.is_undefined() {
            return Ok(Value::UNDEFINED);
        }
        if let Some(code) = init.as_number() {
            let Some((_, attrs)) = self.pending_data(o, key) else { return Ok(Value::UNDEFINED) };
            self.keep(Value::obj(o));
            let v = if code < 0.0 { self.built_class((-code - 1.0) as u32).map_or(Value::UNDEFINED, |c| Value::obj(c.1)) } else { self.make_method(code) };
            self.replace_named(o, key, v, attrs & !A_ACC);
            return Ok(self.keep(v));
        }
        self.keep(Value::obj(o));
        self.keep(Value::cell(cell));
        self.keep(init);
        self.heap.cells.items[cell.0 as usize].1 = Value::UNDEFINED;
        let r = self.call(init, Value::obj(o), &[]);
        // El inicializador pudo definir o borrar la propiedad: entonces manda lo que haya.
        let attrs = self.pending_data(o, key).filter(|p| p.0 == cell).map(|p| p.1);
        match (r, attrs) {
            (Ok(v), Some(attrs)) => {
                self.replace_named(o, key, v, attrs & !A_ACC);
                Ok(v)
            }
            (Ok(_), None) => self.get(o, key, Value::obj(o)),
            (Err(e), attrs) => {
                if attrs.is_some() {
                    self.heap.cells.items[cell.0 as usize].1 = init;
                    self.heap.remember(init);
                }
                Err(e)
            }
        }
    }

    /// Si la propiedad propia `key` de `o` es enumerable, o `None` si no la tiene. No crea el
    /// valor de una pendiente: saber esto no es leerla.
    pub(crate) fn own_enumerable(&mut self, o: ObjId, key: PropKey) -> Res<Option<bool>> {
        let key = self.norm_key(o, key);
        if let Some((_, attrs)) = self.pending_data(o, key) {
            return Ok(Some(attrs & A_E != 0));
        }
        Ok(self.get_own(o, key)?.map(|d| d.attrs & A_E != 0))
    }

    /// La celda y los atributos de `key` si es en `o` una propiedad de datos aun sin valor.
    pub(crate) fn pending_data(&mut self, o: ObjId, key: PropKey) -> Option<(CellId, u8)> {
        let shape = self.heap.obj(o).shape;
        let (slot, attrs) = self.heap.lookup(shape, key)?;
        if attrs & A_ACC == 0 {
            return None;
        }
        let cell = self.heap.obj(o).slots[slot as usize].as_cell()?;
        self.heap.cells.items[cell.0 as usize].0.is_empty().then_some((cell, attrs))
    }

    /// [[DefineOwnProperty]] sobre una pendiente con los atributos `cur`. Cambiar solo atributos
    /// (congelar, sellar) la deja pendiente; dar un valor o un accesor la sustituye.
    pub(crate) fn define_pending(&mut self, o: ObjId, key: PropKey, cur: u8, d: Desc) -> Res<bool> {
        let given = |h: u8| d.has & h != 0;
        if !d.is_accessor() && !given(H_VALUE) {
            let changes = |h: u8, a: u8| given(h) && d.attrs & a != cur & a;
            if cur & A_C == 0 && (given(H_C) && d.attrs & A_C != 0 || changes(H_E, A_E) || cur & A_W == 0 && changes(H_W, A_W)) {
                return Ok(false);
            }
            let mut attrs = cur;
            for (h, a) in [(H_W, A_W), (H_E, A_E), (H_C, A_C)] {
                if given(h) {
                    attrs = attrs & !a | d.attrs & a;
                }
            }
            self.heap.set_attrs(o, key, attrs | A_ACC);
            return Ok(true);
        }
        if cur & A_C == 0 {
            // Comparar el valor que se da con el que tiene exige crearlo.
            self.materialize_data(o, key)?;
        } else {
            self.replace_named(o, key, Value::UNDEFINED, cur & !A_ACC);
        }
        self.define(o, key, d)
    }
}
