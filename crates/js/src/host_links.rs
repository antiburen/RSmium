//! Lo que un anfitrion cuelga de sus objetos y el recolector sigue: un enlace a otro objeto y
//! conjuntos de objetos. El script no ve ninguno de los dos.

use crate::heap::Kind;
use crate::runtime::Runtime;
use crate::value::{ObjId, Value};

impl Runtime {
    /// Enlace fuerte de un objeto del anfitrion a otro objeto: mientras `o` viva, vive `to`. El
    /// script no lo ve. Sustituye al anterior (`undefined` lo quita). `false` si `o` no es un
    /// objeto del anfitrion.
    pub fn set_host_link(&mut self, o: Value, to: Value) -> bool {
        let Some(o) = o.as_obj() else { return false };
        let ob = self.heap.obj_mut(o);
        if !matches!(ob.kind, Kind::Host(..)) {
            return false;
        }
        ob.len = to.as_obj().map_or(0, |t| t.0 + 1);
        true
    }
    /// El objeto enlazado por [`Runtime::set_host_link`] (`undefined` si no tiene).
    pub fn host_link(&mut self, o: Value) -> Value {
        match o.as_obj().map(|o| self.heap.obj(o)) {
            Some(ob) if ob.len != 0 && matches!(ob.kind, Kind::Host(..)) => {
                let to = Value::obj(ObjId(ob.len - 1));
                self.keep(to)
            }
            _ => Value::UNDEFINED,
        }
    }
    /// Conjunto vacio de objetos que viven mientras viva el, invisible para el script (es un
    /// `Set` que nunca se le entrega). Es del realm de `owner`, para no retener el activo.
    pub fn new_host_set(&mut self, owner: Value) -> Value {
        let set = self.new_obj_proto(Value::NULL, Kind::Set(Box::default()));
        if let Some(r) = owner.as_obj().map(|o| self.heap.obj(o).realm) {
            self.heap.obj_mut(set).realm = r;
        }
        Value::obj(set)
    }
    /// Anade un objeto a un [`Runtime::new_host_set`]; `false` si `set` no lo es, `member` no es un
    /// objeto o no hay memoria (la siguiente reserva del script falla).
    pub fn host_set_insert(&mut self, set: Value, member: Value) -> bool {
        let Some(s) = self.host_members(set) else { return false };
        member.is_object() && self.map_set(s, member, member).is_ok()
    }
    /// Saca un objeto del conjunto; `false` si no estaba.
    pub fn host_set_remove(&mut self, set: Value, member: Value) -> bool {
        let Some(s) = self.host_members(set) else { return false };
        self.map_delete(s, member)
    }
    /// Vacia el conjunto y devuelve lo que tenia, en orden de llegada.
    pub fn host_set_take(&mut self, set: Value) -> Vec<Value> {
        let Some(s) = self.host_members(set) else { return Vec::new() };
        let Kind::Set(d) = &mut self.heap.obj_mut(s).kind else { return Vec::new() };
        let taken: Vec<Value> = d.entries.iter().map(|&(k, _)| k).filter(|k| !k.is_empty()).collect();
        d.clear();
        // Ya no los sujeta el conjunto: quedan protegidos como lo demas que devuelve la API.
        taken.into_iter().map(|m| self.keep(m)).collect()
    }
    fn host_members(&self, v: Value) -> Option<ObjId> {
        v.as_obj().filter(|&o| matches!(self.heap.obj(o).kind, Kind::Set(_)))
    }
}
