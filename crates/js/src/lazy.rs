//! Accesores de las clases del anfitrion que no crean sus funciones hasta que se leen. Una ventana
//! declara miles y una pagina usa unos pocos. La forma y los atributos de la propiedad son los
//! finales desde el registro; hasta la primera lectura, su celda solo dice de que accesor se trata
//! (`(codigo, EMPTY)`), y todo el que lee un accesor pasa por [`Runtime::own`].

use crate::heap::*;
use crate::object::Desc;
use crate::runtime::*;
use crate::value::*;

/// Accesores pendientes que caben en una clase: su indice va en los 16 bits bajos del codigo.
const MAX_PER_CLASS: usize = 1 << 16;

/// Un accesor declarado y aun sin funciones.
pub(crate) struct LazyAccessor {
    name: Box<str>,
    get: Option<HostFn>,
    set: Option<HostFn>,
}

impl Runtime {
    /// Publica en el prototipo de la clase `class`, ya registrada, el accesor `name`.
    pub(crate) fn class_accessor(&mut self, class: u32, proto: ObjId, name: &str, get: Option<HostFn>, set: Option<HostFn>) {
        let key = self.key(name);
        let shape = self.heap.obj(proto).shape;
        let free = self.heap.lookup(shape, key).is_none() && matches!(key, PropKey::Str(_));
        let pending = self.class_ref(class).map_or(MAX_PER_CLASS, |c| c.lazy.len());
        // Un nombre repetido (tapa a un metodo, o completa un accesor) se define como siempre.
        if !free || pending >= MAX_PER_CLASS {
            let g = get.map_or(Value::UNDEFINED, |f| Value::obj(self.host_fn_object(&format!("get {name}"), 0, f, false)));
            let s = set.map_or(Value::UNDEFINED, |f| Value::obj(self.host_fn_object(&format!("set {name}"), 1, f, false)));
            let _ = self.define(proto, key, Desc::accessor(g, s, A_E | A_C));
            return;
        }
        let Some(c) = self.class_mut(class) else { return };
        c.lazy.push(LazyAccessor { name: name.into(), get, set });
        let code = u64::from(class) << 16 | pending as u64;
        let cell = self.heap.alloc_cell(Value::number(code as f64), Value::EMPTY);
        self.heap.add_prop(proto, key, A_E | A_C | A_ACC, Value::cell(cell));
    }

    /// Crea las funciones de un accesor pendiente, en el realm de su clase, y las deja en su celda.
    #[inline(never)]
    pub(crate) fn materialize_accessor(&mut self, cell: CellId, code: Value) -> (Value, Value) {
        let code = code.as_number().unwrap_or(0.0) as u64;
        let (class, i) = ((code >> 16) as u32, (code & 0xFFFF) as usize);
        let back = self.enter_class_realm(class);
        let (mut g, mut s) = (Value::UNDEFINED, Value::UNDEFINED);
        if let Some(a) = self.class_mut(class).and_then(|c| c.lazy.get_mut(i)) {
            let (name, get, set) = (std::mem::take(&mut a.name), a.get.take(), a.set.take());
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
}
