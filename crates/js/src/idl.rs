//! La forma que da WebIDL a una interfaz, para las escritas como clases de JavaScript o a mano,
//! que nacen con la de una clase corriente.

use crate::heap::*;
use crate::object::Desc;
use crate::runtime::*;
use crate::value::*;
use crate::{CallInfo, ClassId, HostResult, JsError};
use std::rc::Rc;

impl Runtime {
    /// Pone como en WebIDL las propiedades con nombre de la interfaz `ctor` y de su prototipo:
    /// metodos y accesores enumerables, accesores configurables, sus funciones con los nombres
    /// `get x` y `set x`, y los simbolos sin enumerar. Lo pendiente de crearse ya nace asi.
    pub fn shape_interface(&mut self, ctor: Value) -> Result<(), JsError> {
        self.enter();
        self.keep(ctor);
        let r = self.shape_both(ctor);
        self.leave(r)
    }

    fn shape_both(&mut self, ctor: Value) -> Res<()> {
        let Some(c) = ctor.as_obj() else { return Err(self.type_err("shape_interface called on non-object")) };
        let prototype = self.get_o(c, atom::PROTOTYPE)?;
        if let Some(p) = prototype.as_obj() {
            self.shape_members(p)?;
        }
        self.shape_members(c)
    }

    fn shape_members(&mut self, o: ObjId) -> Res<()> {
        let mut changes = Vec::new();
        for (key, attrs) in self.heap.own_shape_keys(o) {
            // El `length` y el `name` de la funcion son datos; como accesores son atributos.
            let own_of_function = attrs & A_ACC == 0 && (key == atom::LENGTH || key == atom::NAME);
            let name = match key {
                PropKey::Str(s) if key != atom::CONSTRUCTOR && key != atom::PROTOTYPE && !own_of_function => s,
                // Los campos privados no se ven; los demas simbolos no se enumeran.
                PropKey::Sym(s) => {
                    if !self.heap.syms.items[s.0 as usize].private && attrs & A_E != 0 {
                        changes.push((key, attrs & !A_E));
                    }
                    continue;
                }
                _ => continue,
            };
            let Some((slot, _)) = self.heap.lookup(self.heap.obj(o).shape, key) else { continue };
            let held = self.heap.obj(o).slots[slot as usize];
            let name = self.heap.str(name).view().to_utf8();
            if attrs & A_ACC == 0 {
                if let Some(f) = held.as_obj().filter(|&f| self.heap.obj(f).flags & oflags::CALLABLE != 0) {
                    self.name_function(f, "", &name)?;
                    changes.push((key, attrs | A_E));
                }
                continue;
            }
            let Some(cell) = held.as_cell() else { continue };
            let CellData(get, set) = self.heap.cells.items[cell.0 as usize];
            if get.is_empty() || set.is_empty() {
                continue;
            }
            for (f, prefix) in [(get, "get "), (set, "set ")] {
                if let Some(f) = f.as_obj() {
                    self.name_function(f, prefix, &name)?;
                }
            }
            changes.push((key, attrs | A_E | A_C));
        }
        changes.retain(|&(key, new)| self.heap.lookup(self.heap.obj(o).shape, key).is_some_and(|p| p.1 != new));
        if !changes.is_empty() {
            let scratch = self.new_object();
            self.heap.retag(o, scratch, &changes);
        }
        Ok(())
    }

    /// Da a `f` el nombre `prefix` + `name`; un metodo que ya tiene uno lo conserva.
    fn name_function(&mut self, f: ObjId, prefix: &str, name: &str) -> Res<()> {
        let current = self.data_string(f, atom::NAME).unwrap_or_default();
        let wanted = format!("{prefix}{name}");
        if current != wanted && (current.is_empty() || !prefix.is_empty()) {
            let v = self.str(&wanted);
            self.define(f, atom::NAME, Desc::data(v, A_C))?;
        }
        Ok(())
    }

    /// El `length` de una funcion: los argumentos obligatorios de la operacion.
    pub fn set_function_length(&mut self, f: Value, length: u32) -> Result<(), JsError> {
        self.enter();
        self.keep(f);
        let r = match f.as_obj() {
            Some(o) => self.define_or_throw(o, atom::LENGTH, Desc::data(Value::number(f64::from(length)), A_C)),
            None => Err(self.type_err("set_function_length called on non-object")),
        };
        self.leave(r)
    }

    /// `@@iterator` de una coleccion que se recorre como un array: el `values` de fabrica del
    /// realm activo.
    pub fn define_array_iterator(&mut self, obj: Value) -> Result<(), JsError> {
        self.enter();
        self.keep(obj);
        let values = Value::obj(self.proto(P::ArrayValues));
        let r = match obj.as_obj() {
            Some(o) => self.define_or_throw(o, sym::ITERATOR, Desc::data(values, A_W | A_C)),
            None => Err(self.type_err("define_array_iterator called on non-object")),
        };
        self.leave(r)
    }

    /// `@@unscopables`: un objeto sin prototipo con cada nombre a `true`.
    pub fn define_unscopables(&mut self, obj: Value, names: &[&str]) -> Result<(), JsError> {
        self.enter();
        self.keep(obj);
        let r = self.unscopables_of(obj, names);
        self.leave(r)
    }

    fn unscopables_of(&mut self, obj: Value, names: &[&str]) -> Res<()> {
        let Some(o) = obj.as_obj() else { return Err(self.type_err("define_unscopables called on non-object")) };
        let list = self.new_obj_proto(Value::NULL, Kind::Plain);
        self.keep(Value::obj(list));
        for name in names {
            let key = self.key(name);
            self.define_or_throw(list, key, Desc::data(Value::TRUE, A_W | A_E | A_C))?;
        }
        self.define_or_throw(o, sym::UNSCOPABLES, Desc::data(Value::obj(list), A_C))
    }

    /// El objeto de un espacio de nombres como `console`: su prototipo es otro objeto vacio (lo
    /// pide la norma de la consola) y lleva `@@toStringTag`.
    pub fn namespace_object(&mut self, tag: &str) -> Result<Value, JsError> {
        self.enter();
        let r = self.namespace_object_of(tag);
        self.leave(r)
    }

    fn namespace_object_of(&mut self, tag: &str) -> Res<Value> {
        let proto = Value::obj(self.new_object());
        self.keep(proto);
        let obj = self.new_obj_proto(proto, Kind::Plain);
        self.keep(Value::obj(obj));
        let tag = self.str(tag);
        self.keep(tag);
        self.define_or_throw(obj, sym::TO_STRING_TAG, Desc::data(tag, A_C))?;
        Ok(Value::obj(obj))
    }

    /// La clase del anfitrion, aun sin construir, que publica la propiedad `name` de `obj`. Quien
    /// solo quiera retocarla lo hace con [`Runtime::when_built`], sin crearla:
    /// [`Runtime::own_data_property`] la construiria.
    pub fn unbuilt_class(&mut self, obj: Value, name: &str) -> Option<ClassId> {
        self.enter();
        self.keep(obj);
        let key = self.api_key(name);
        let found = obj.as_obj().and_then(|o| self.pending_class(o, key)).filter(|&c| self.class_ref(c).is_some_and(|e| e.built.is_none()));
        self.leave(Ok(found.map(ClassId))).ok().flatten()
    }

    /// El valor de la propiedad de datos propia `name` de `obj`, sin ejecutar nada: `None` si no
    /// la tiene o es un accesor.
    pub fn own_data_property(&mut self, obj: Value, name: &str) -> Option<Value> {
        self.enter();
        self.keep(obj);
        let key = self.api_key(name);
        let found = obj.as_obj().and_then(|o| {
            // Un metodo de clase o una clase sin crear lo esta desde aqui: no ejecuta nada.
            if self.pending_native(o, key) {
                return self.materialize_data(o, key).ok();
            }
            let (slot, attrs) = self.heap.lookup(self.heap.obj(o).shape, key)?;
            if attrs & A_ACC != 0 {
                return None;
            }
            self.heap.obj(o).slots.get(slot as usize).copied()
        });
        if let Some(v) = found {
            self.keep(v);
        }
        self.leave(Ok(found)).ok().flatten()
    }

    /// Un atributo de solo lectura de WebIDL puesto a mano: `get name`, enumerable y
    /// configurable.
    pub fn define_getter(&mut self, obj: Value, name: &str, get: impl Fn(&mut Runtime, &CallInfo) -> HostResult + 'static) -> Result<(), JsError> {
        self.enter();
        self.keep(obj);
        let key = self.api_key(name);
        let f = Value::obj(self.host_fn_object(&format!("get {name}"), 0, Rc::new(get), false));
        self.keep(f);
        let r = match obj.as_obj() {
            Some(o) => self.define_or_throw(o, key, Desc::accessor(f, Value::UNDEFINED, A_E | A_C)),
            None => Err(self.type_err("define_getter called on non-object")),
        };
        self.leave(r)
    }

    /// Un atributo de WebIDL hecho con funciones que ya existen (`set` puede ser `undefined`):
    /// enumerable y configurable.
    pub fn define_accessor(&mut self, obj: Value, name: &str, get: Value, set: Value) -> Result<(), JsError> {
        self.enter();
        self.keep(obj);
        self.keep(get);
        self.keep(set);
        let key = self.api_key(name);
        let r = match obj.as_obj() {
            Some(o) => self.define_or_throw(o, key, Desc::accessor(get, set, A_E | A_C)),
            None => Err(self.type_err("define_accessor called on non-object")),
        };
        self.leave(r)
    }

    /// Una constante de WebIDL: se enumera, pero ni se cambia ni se borra.
    pub fn define_constant(&mut self, obj: Value, name: &str, value: Value) -> Result<(), JsError> {
        self.enter();
        self.keep(obj);
        self.keep(value);
        let key = self.api_key(name);
        let r = match obj.as_obj() {
            Some(o) => self.define_or_throw(o, key, Desc::data(value, A_E)),
            None => Err(self.type_err("define_constant called on non-object")),
        };
        self.leave(r)
    }
}
