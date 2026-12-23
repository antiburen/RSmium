//! Operaciones internas de objetos: [[Get]], [[Set]], [[DefineOwnProperty]], etc.

use crate::heap::*;
use crate::runtime::*;
use crate::value::*;

pub(crate) const H_VALUE: u8 = 1;
pub(crate) const H_W: u8 = 2;
pub(crate) const H_E: u8 = 4;
pub(crate) const H_C: u8 = 8;
pub(crate) const H_GET: u8 = 16;
pub(crate) const H_SET: u8 = 32;

/// Descriptor de propiedad. `has` indica que campos estan presentes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Desc {
    pub value: Value,
    pub get: Value,
    pub set: Value,
    pub attrs: u8,
    pub has: u8,
}
impl Desc {
    pub fn data(value: Value, attrs: u8) -> Desc {
        Desc { value, get: Value::UNDEFINED, set: Value::UNDEFINED, attrs, has: H_VALUE | H_W | H_E | H_C }
    }
    pub fn accessor(get: Value, set: Value, attrs: u8) -> Desc {
        Desc { value: Value::UNDEFINED, get, set, attrs: attrs | A_ACC, has: H_GET | H_SET | H_E | H_C }
    }
    pub fn is_accessor(&self) -> bool {
        self.has & (H_GET | H_SET) != 0
    }
    pub fn is_data(&self) -> bool {
        self.has & (H_VALUE | H_W) != 0
    }
}

/// Propiedad propia encontrada.
#[derive(Clone, Copy)]
pub(crate) enum Own {
    None,
    Data(Value, u8),
    Acc(Value, Value, u8),
    /// Propiedad de datos cuyo valor aun no se ha creado (ver `lazy`), con sus atributos.
    Pending(u8),
}

impl Runtime {
    /// En un typed array, una cadena numerica canonica que no es un indice valido
    /// ("1.5", "-0", "Infinity"...) se trata como indice fuera de rango.
    #[inline]
    pub(crate) fn norm_key(&mut self, o: ObjId, key: PropKey) -> PropKey {
        if let PropKey::Str(s) = key
            && matches!(self.heap.obj(o).kind, Kind::Typed(_))
        {
            let st = self.s(s);
            if matches!(st.at(0), Some(45 | 48..=57 | 73 | 78)) {
                let n = crate::numconv::str_to_num(&st);
                if st.eq_ascii("-0") || st.eq_ascii(&crate::numconv::num_to_string(n)) {
                    return PropKey::Index(u32::MAX);
                }
            }
        }
        key
    }
    /// Busca una propiedad propia en un objeto que no es Proxy.
    pub(crate) fn own(&mut self, o: ObjId, key: PropKey) -> Own {
        let key = self.norm_key(o, key);
        let ob = self.heap.obj(o);
        if let Kind::Namespace(n) = &ob.kind {
            // EMPTY si la variable sigue en zona muerta.
            return match n.cell(key) {
                Some(c) => Own::Data(c.as_cell().map_or(Value::EMPTY, |c| self.heap.cell(c)), A_W | A_E),
                None if key == sym::TO_STRING_TAG => Own::Data(n.tag, 0),
                None => Own::None,
            };
        }
        match key {
            PropKey::Index(i) => {
                let i = i as usize;
                match &ob.kind {
                    Kind::Array(_) => {
                        if let Some(&v) = ob.elems().get(i)
                            && !v.is_empty()
                        {
                            return Own::Data(v, A_WEC);
                        }
                    }
                    Kind::Arguments(map) => {
                        let cell = map.map.get(i).and_then(|c| c.as_cell());
                        if let Some(&v) = ob.elems().get(i)
                            && !v.is_empty()
                        {
                            return Own::Data(cell.map_or(v, |c| self.heap.cell(c)), A_WEC);
                        }
                        if let Some(c) = cell
                            && let Some((_, a)) = self.heap.lookup(self.heap.obj(o).shape, key)
                            && a & A_ACC == 0
                        {
                            return Own::Data(self.heap.cell(c), a);
                        }
                    }
                    Kind::Typed(_) => {
                        return match self.typed_get(o, i) {
                            Some(v) => Own::Data(v, A_WEC),
                            None => Own::None,
                        };
                    }
                    Kind::Prim(p) => {
                        if let Some(s) = p.as_str()
                            && i < self.heap.str_len(s)
                        {
                            let st = self.s(s);
                            let c = self.new_string(st.sub(i, i + 1));
                            return Own::Data(c, A_E);
                        }
                    }
                    _ => {}
                }
                if self.heap.obj(o).flags & oflags::SPARSE == 0 {
                    return Own::None;
                }
            }
            PropKey::Str(_) => {
                if key == atom::LENGTH {
                    match &ob.kind {
                        Kind::Array(_) => {
                            let w = if ob.flags & oflags::LEN_RO != 0 { 0 } else { A_W };
                            return Own::Data(Value::number(ob.len as f64), w);
                        }
                        Kind::Prim(p) => {
                            if let Some(s) = p.as_str() {
                                return Own::Data(Value::number(self.heap.str_len(s) as f64), 0);
                            }
                        }
                        _ => {}
                    }
                }
            }
            PropKey::Sym(_) => {}
        }
        let shape = self.heap.obj(o).shape;
        let Some((slot, attrs)) = self.heap.lookup(shape, key) else { return Own::None };
        let v = self.heap.obj(o).slots[slot as usize];
        if attrs & A_ACC != 0 {
            let Some(c) = v.as_cell() else { return Own::None };
            let CellData(mut g, mut s) = self.heap.cells.items[c.0 as usize];
            if g.is_empty() {
                return Own::Pending(attrs & !A_ACC);
            }
            if s.is_empty() {
                // Accesor de una clase del anfitrion leido por primera vez.
                (g, s) = self.materialize_accessor(c, g);
            }
            return Own::Acc(g, s, attrs);
        }
        if v.is_empty() && key == atom::PROTOTYPE {
            return Own::Data(self.make_prototype(o, slot), attrs);
        }
        Own::Data(v, attrs)
    }

    /// Crea bajo demanda el objeto `prototype` de una funcion ordinaria.
    fn make_prototype(&mut self, f: ObjId, slot: u32) -> Value {
        let is_gen = match &self.heap.obj(f).kind {
            Kind::Func(d) => d.code.flags & crate::bytecode::flags::GEN != 0,
            _ => false,
        };
        let is_async = match &self.heap.obj(f).kind {
            Kind::Func(d) => d.code.flags & crate::bytecode::flags::ASYNC != 0,
            _ => false,
        };
        let p = if is_gen {
            self.new_obj(if is_async { P::AsyncGenerator } else { P::Generator }, Kind::Plain)
        } else {
            let p = self.new_object();
            self.heap.add_prop(p, atom::CONSTRUCTOR, A_WC, Value::obj(f));
            p
        };
        self.heap.obj_mut(f).slots[slot as usize] = Value::obj(p);
        Value::obj(p)
    }

    /// [[Get]] sobre cualquier valor.
    pub(crate) fn get_v(&mut self, base: Value, key: PropKey) -> Res<Value> {
        match base.v() {
            V::Obj(o) => self.get(o, key, base),
            V::Str(s) => {
                match key {
                    PropKey::Index(i) => {
                        if (i as usize) < self.heap.str_len(s) {
                            let st = self.s(s);
                            return Ok(self.char_str(st.at(i as usize).unwrap_or(0)));
                        }
                    }
                    k if k == atom::LENGTH => return Ok(Value::number(self.heap.str_len(s) as f64)),
                    _ => {}
                }
                let p = self.proto(P::String);
                self.get(p, key, base)
            }
            V::Undef | V::Null | V::Empty | V::Cell(_) => {
                let k = self.key_value(key);
                let ks = self.show_key(k);
                let b = self.show(base);
                Err(self.type_err(&format!("Cannot read properties of {b} (reading {ks})")))
            }
            _ => match self.proto_of_prim(base) {
                Some(p) => self.get(p, key, base),
                None => Ok(Value::UNDEFINED),
            },
        }
    }
    pub(crate) fn char_str(&mut self, c: u16) -> Value {
        let id = self.heap.char_str(c);
        self.keep(Value::str(id))
    }

    /// [[Get]] con receptor.
    pub(crate) fn get(&mut self, o: ObjId, key: PropKey, receiver: Value) -> Res<Value> {
        let mut cur = o;
        loop {
            match self.heap.obj(cur).kind {
                Kind::Proxy(..) => return self.proxy_get(cur, key, receiver),
                Kind::Host(class, data, _) => {
                    if let Some(v) = self.host_get(class, data, cur, key)? {
                        return Ok(v);
                    }
                }
                Kind::Typed(_) => {
                    if let PropKey::Index(i) = self.norm_key(cur, key) {
                        return Ok(self.typed_get(cur, i as usize).unwrap_or(Value::UNDEFINED));
                    }
                }
                _ => {}
            }
            match self.own(cur, key) {
                Own::Data(v, _) => {
                    if v.is_empty() && matches!(self.heap.obj(cur).kind, Kind::Namespace(_)) {
                        return Err(self.uninit_err(key));
                    }
                    return Ok(self.keep(v));
                }
                Own::Acc(g, _, _) => {
                    if g.is_undefined() {
                        return Ok(Value::UNDEFINED);
                    }
                    return self.call(g, receiver, &[]);
                }
                Own::Pending(_) => return self.materialize_data(cur, key),
                Own::None => {}
            }
            match self.heap.obj(cur).proto.as_obj() {
                Some(p) => cur = p,
                None => return Ok(Value::UNDEFINED),
            }
        }
    }
    /// Get(O, P) con el propio objeto como receptor.
    pub(crate) fn get_o(&mut self, o: ObjId, key: PropKey) -> Res<Value> {
        self.get(o, key, Value::obj(o))
    }
    /// GetMethod: undefined si es nulo; TypeError si no es invocable.
    pub(crate) fn get_method(&mut self, v: Value, key: PropKey) -> Res<Value> {
        let f = self.get_v(v, key)?;
        if f.is_nullish() {
            return Ok(Value::UNDEFINED);
        }
        if !self.is_callable(f) {
            return Err(self.not_fn(f));
        }
        Ok(f)
    }

    /// Escribe una propiedad de datos propia ya existente.
    fn write_own(&mut self, o: ObjId, key: PropKey, v: Value) -> Res<bool> {
        if let PropKey::Index(i) = key {
            let i = i as usize;
            let ob = self.heap.obj_mut(o);
            match &ob.kind {
                Kind::Array(_) if i < ob.elems().len() && !ob.elems()[i].is_empty() => {
                    ob.elems_mut()[i] = v;
                    return Ok(true);
                }
                Kind::Arguments(map) => {
                    let cell = map.map.get(i).and_then(|c| c.as_cell());
                    let dense = i < ob.elems().len() && !ob.elems()[i].is_empty();
                    if dense {
                        ob.elems_mut()[i] = v;
                    }
                    if let Some(c) = cell {
                        self.heap.set_cell(c, v);
                    }
                    if dense {
                        return Ok(true);
                    }
                }
                Kind::Typed(_) => {
                    self.typed_set(o, i, v)?;
                    return Ok(true);
                }
                _ => {}
            }
        } else if key == atom::LENGTH && matches!(self.heap.obj(o).kind, Kind::Array(_)) {
            return self.set_array_length(o, v);
        }
        let shape = self.heap.obj(o).shape;
        if let Some((slot, _)) = self.heap.lookup(shape, key) {
            self.heap.obj_mut(o).slots[slot as usize] = v;
        }
        Ok(true)
    }

    fn note_index_proto(&mut self, o: ObjId) {
        if self.is_index_guard(o) {
            self.index_protos = true;
            self.grow_proto = ProtoRef::NONE;
        }
    }
    /// Crea una propiedad de datos nueva (se supone que no existe y que el objeto es extensible).
    pub(crate) fn add_own(&mut self, o: ObjId, key: PropKey, v: Value, attrs: u8) -> Res<bool> {
        if let PropKey::Index(i) = key {
            self.note_index_proto(o);
            let ob = self.heap.obj_mut(o);
            if matches!(ob.kind, Kind::Array(_)) {
                if i >= ob.len {
                    if ob.flags & oflags::LEN_RO != 0 {
                        return Ok(false);
                    }
                    ob.len = i + 1;
                }
                let n = ob.elems().len();
                let dense = attrs == A_WEC && (i as usize) <= n + 64 && ob.flags & oflags::SPARSE == 0;
                if dense {
                    let i = i as usize;
                    if i < n {
                        ob.elems_mut()[i] = v;
                    } else {
                        if i > n {
                            ob.elems_mut().resize(i, Value::EMPTY);
                        }
                        let e = ob.elems_mut();
                        if e.len() == e.capacity() {
                            let add = e.len().max(4);
                            self.charge(add * 8)?;
                            self.heap.obj_mut(o).elems_mut().reserve_exact(add);
                        }
                        self.heap.obj_mut(o).elems_mut().push(v);
                    }
                    return Ok(true);
                }
                self.sparsify(o);
            } else if matches!(ob.kind, Kind::Arguments(_)) {
                self.sparsify(o);
            }
        }
        self.heap.add_prop(o, key, attrs, v);
        if self.heap.bytes > self.heap.limit {
            return Err(self.oom());
        }
        Ok(true)
    }

    /// Pasa los elementos densos de un array a propiedades con clave de indice.
    pub(crate) fn sparsify(&mut self, o: ObjId) {
        let ob = self.heap.obj_mut(o);
        let elems = std::mem::take(ob.elems_mut());
        ob.flags |= oflags::SPARSE;
        for (i, v) in elems.into_iter().enumerate() {
            if v.is_empty() {
                continue;
            }
            self.heap.add_prop(o, PropKey::Index(i as u32), A_WEC, v);
        }
    }

    /// Rompe el enlace de un indice de `arguments` con su parametro.
    fn unmap_arg(&mut self, o: ObjId, key: PropKey) {
        if let PropKey::Index(i) = key
            && let Kind::Arguments(m) = &mut self.heap.obj_mut(o).kind
            && let Some(c) = m.map.get_mut(i as usize)
        {
            *c = Value::UNDEFINED;
        }
    }

    pub(crate) fn set_array_length(&mut self, o: ObjId, v: Value) -> Res<bool> {
        if v.is_object() {
            // ArraySetLength convierte el valor dos veces.
            self.to_uint32(v)?;
        }
        let n = self.to_number(v)?;
        let len = n as u32;
        if len as f64 != n {
            return Err(self.range_err("Invalid array length"));
        }
        let ob = self.heap.obj_mut(o);
        if ob.flags & oflags::LEN_RO != 0 {
            return Ok(len == ob.len);
        }
        if len < ob.len {
            if (len as usize) < ob.elems().len() {
                ob.elems_mut().truncate(len as usize);
                let e = ob.elems_mut();
                if e.capacity() > e.len() * 4 + 16 {
                    e.shrink_to_fit();
                }
            }
            if ob.flags & oflags::SPARSE != 0 {
                // Se borran de mayor a menor; una no configurable detiene el recorte.
                let mut idx: Vec<(u32, u8)> = self
                    .heap
                    .own_shape_keys(o)
                    .into_iter()
                    .filter_map(|(k, a)| match k {
                        PropKey::Index(i) if i >= len => Some((i, a)),
                        _ => None,
                    })
                    .collect();
                idx.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
                for (i, a) in idx {
                    if a & A_C == 0 {
                        self.heap.obj_mut(o).len = i + 1;
                        return Ok(false);
                    }
                    self.heap.remove_prop(o, PropKey::Index(i));
                }
            }
        }
        self.heap.obj_mut(o).len = len;
        Ok(true)
    }

    /// [[Set]]. Devuelve false si la asignacion no se pudo hacer.
    pub(crate) fn set(&mut self, o: ObjId, key: PropKey, v: Value, receiver: Value) -> Res<bool> {
        let mut cur = o;
        loop {
            match self.heap.obj(cur).kind {
                Kind::Proxy(..) => return self.proxy_set(cur, key, v, receiver),
                Kind::Namespace(_) => return Ok(false),
                Kind::Host(class, data, _) => {
                    if self.host_set(class, data, cur, key, v)? {
                        return Ok(true);
                    }
                    // Un indice de la interfaz es de solo lectura.
                    if matches!(key, PropKey::Index(_)) && self.host_locked_indices(class) && self.host_supports(class, data, cur, key)? {
                        return Ok(false);
                    }
                }
                Kind::Typed(_) => {
                    if let PropKey::Index(i) = self.norm_key(cur, key) {
                        if receiver == Value::obj(cur) {
                            self.typed_set(cur, i as usize, v)?;
                            return Ok(true);
                        }
                        if self.typed_get(cur, i as usize).is_none() {
                            return Ok(true);
                        }
                    }
                }
                _ => {}
            }
            match self.own(cur, key) {
                Own::Data(_, attrs) => {
                    if attrs & A_W == 0 {
                        return Ok(false);
                    }
                    if receiver == Value::obj(cur) {
                        return self.write_own(cur, key, v);
                    }
                    break;
                }
                Own::Acc(_, s, _) => {
                    if s.is_undefined() {
                        return Ok(false);
                    }
                    self.call(s, receiver, &[v])?;
                    return Ok(true);
                }
                Own::Pending(attrs) => {
                    if attrs & A_W == 0 {
                        return Ok(false);
                    }
                    if receiver == Value::obj(cur) {
                        // Asignarla antes de leerla no la crea.
                        self.replace_named(cur, key, v, attrs);
                        return Ok(true);
                    }
                    break;
                }
                Own::None => {}
            }
            match self.heap.obj(cur).proto.as_obj() {
                Some(p) => cur = p,
                None => break,
            }
        }
        // La propiedad se crea o actualiza en el receptor.
        let Some(r) = receiver.as_obj() else { return Ok(false) };
        if matches!(self.heap.obj(r).kind, Kind::Proxy(..)) || (r != o && r != cur) {
            return match self.get_own(r, key)? {
                Some(d) => {
                    if d.is_accessor() || d.attrs & A_W == 0 {
                        return Ok(false);
                    }
                    self.define(r, key, Desc { value: v, get: Value::UNDEFINED, set: Value::UNDEFINED, attrs: 0, has: H_VALUE })
                }
                None => self.define(r, key, Desc::data(v, A_WEC)),
            };
        }
        if r != cur {
            match self.own(r, key) {
                Own::Data(_, a) => return if a & A_W == 0 { Ok(false) } else { self.write_own(r, key, v) },
                Own::Pending(a) if a & A_W != 0 => return Ok(self.replace_named(r, key, v, a)),
                Own::Acc(..) | Own::Pending(_) => return Ok(false),
                Own::None => {}
            }
        }
        if self.heap.obj(r).flags & oflags::EXTENSIBLE == 0 {
            return Ok(false);
        }
        if matches!(self.heap.obj(r).kind, Kind::Typed(_)) && matches!(key, PropKey::Index(_)) {
            return Ok(true);
        }
        if let Kind::Host(class, data, _) = self.heap.obj(r).kind
            && self.host_rejects_new(class, data, r, key)?
        {
            return Ok(false);
        }
        self.add_own(r, key, v, A_WEC)
    }
    /// Set con error si falla (modo estricto).
    pub(crate) fn put(&mut self, o: ObjId, key: PropKey, v: Value) -> Res<()> {
        if !self.set(o, key, v, Value::obj(o))? {
            return Err(self.readonly_err(key));
        }
        Ok(())
    }
    pub(crate) fn readonly_err(&mut self, key: PropKey) -> Value {
        let k = self.key_value(key);
        let ks = self.show(k);
        self.type_err(&format!("Cannot assign to read only property {ks} of object"))
    }
    /// Asignacion sobre cualquier valor base (los primitivos no guardan nada).
    pub(crate) fn set_v(&mut self, base: Value, key: PropKey, v: Value, strict: bool) -> Res<()> {
        let ok = match base.v() {
            V::Obj(o) => self.set(o, key, v, base)?,
            V::Undef | V::Null | V::Empty | V::Cell(_) => {
                let k = self.key_value(key);
                let ks = self.show_key(k);
                let b = self.show(base);
                return Err(self.type_err(&format!("Cannot set properties of {b} (setting {ks})")));
            }
            _ => match self.proto_of_prim(base) {
                Some(p) => {
                    if base.is_string()
                        && (key == atom::LENGTH || matches!(key, PropKey::Index(i) if (i as usize) < base.as_str().map_or(0, |s| self.heap.str_len(s))))
                    {
                        false
                    } else {
                        self.set(p, key, v, base)?
                    }
                }
                None => false,
            },
        };
        if !ok && strict {
            return Err(self.readonly_err(key));
        }
        Ok(())
    }

    /// Define (o sobrescribe) una propiedad de datos sin validar: para objetos recien creados.
    pub(crate) fn def(&mut self, o: ObjId, key: PropKey, v: Value, attrs: u8) {
        match self.own(o, key) {
            Own::None => {
                let _ = self.add_own(o, key, v, attrs);
            }
            _ => {
                let _ = self.define(o, key, Desc::data(v, attrs));
            }
        }
    }
    /// CreateDataProperty con error si falla.
    pub(crate) fn create_data(&mut self, o: ObjId, key: PropKey, v: Value) -> Res<()> {
        let fast = !matches!(self.heap.obj(o).kind, Kind::Proxy(..) | Kind::Typed(_) | Kind::Host(..)) && self.heap.obj(o).flags & oflags::EXTENSIBLE != 0;
        if fast && matches!(self.own(o, key), Own::None) {
            self.add_own(o, key, v, A_WEC)?;
            return Ok(());
        }
        if !self.define(o, key, Desc::data(v, A_WEC))? {
            return Err(self.type_err("Cannot define property, object is not extensible"));
        }
        Ok(())
    }

    /// [[GetOwnProperty]].
    pub(crate) fn get_own(&mut self, o: ObjId, key: PropKey) -> Res<Option<Desc>> {
        match self.heap.obj(o).kind {
            Kind::Proxy(..) => return self.proxy_get_own(o, key),
            Kind::Host(class, data, _) => {
                if matches!(self.own(o, key), Own::None) || self.added_name(class, key) {
                    if let Some(v) = self.host_get(class, data, o, key)? {
                        return Ok(Some(Desc::data(v, self.host_attrs(class, key))));
                    }
                } else if matches!(key, PropKey::Index(_))
                    && self.host_locked_indices(class)
                    && let Own::Data(v, a) = self.own(o, key)
                {
                    return Ok(Some(Desc::data(v, a & !A_W)));
                }
            }
            _ => {}
        }
        Ok(match self.own(o, key) {
            Own::None => None,
            Own::Data(v, _) if v.is_empty() && matches!(self.heap.obj(o).kind, Kind::Namespace(_)) => return Err(self.uninit_err(key)),
            Own::Data(v, a) => Some(Desc::data(v, a)),
            Own::Acc(g, s, a) => Some(Desc::accessor(g, s, a)),
            Own::Pending(a) => {
                let v = self.materialize_data(o, key)?;
                // Sigue pendiente solo si el inicializador se lee a si mismo.
                match self.own(o, key) {
                    Own::Data(v, a) => Some(Desc::data(v, a)),
                    Own::Acc(g, s, a) => Some(Desc::accessor(g, s, a)),
                    Own::Pending(_) => Some(Desc::data(v, a)),
                    Own::None => None,
                }
            }
        })
    }

    /// [[DefineOwnProperty]] con las validaciones de ValidateAndApplyPropertyDescriptor.
    pub(crate) fn define(&mut self, o: ObjId, key: PropKey, d: Desc) -> Res<bool> {
        if let Kind::Host(class, data, _) = self.heap.obj(o).kind
            && let Some(done) = self.host_define(class, data, o, key, &d)?
        {
            return Ok(done);
        }
        self.define_ordinary(o, key, d)
    }
    /// Como [`Runtime::define`], sin contar con la interfaz de un objeto del anfitrion.
    pub(crate) fn define_ordinary(&mut self, o: ObjId, key: PropKey, d: Desc) -> Res<bool> {
        let key = self.norm_key(o, key);
        match &self.heap.obj(o).kind {
            Kind::Proxy(..) => return self.proxy_define(o, key, d),
            Kind::Namespace(n) if n.cell(key).is_some() => {
                let Some(cur) = self.get_own(o, key)? else { return Ok(false) };
                let keeps = d.has & H_C == 0 || d.attrs & A_C == 0;
                let keeps = keeps && (d.has & H_E == 0 || d.attrs & A_E != 0) && (d.has & H_W == 0 || d.attrs & A_W != 0);
                return Ok(keeps && !d.is_accessor() && (d.has & H_VALUE == 0 || self.same_value(d.value, cur.value)));
            }
            Kind::Typed(_) => {
                if let PropKey::Index(i) = key {
                    if self.typed_get(o, i as usize).is_none() || d.is_accessor() {
                        return Ok(false);
                    }
                    if (d.has & H_C != 0 && d.attrs & A_C == 0) || (d.has & H_E != 0 && d.attrs & A_E == 0) || (d.has & H_W != 0 && d.attrs & A_W == 0) {
                        return Ok(false);
                    }
                    if d.has & H_VALUE != 0 {
                        self.typed_set(o, i as usize, d.value)?;
                    }
                    return Ok(true);
                }
            }
            Kind::Array(_) if key == atom::LENGTH => {
                // La conversion (doble) del valor precede a las validaciones.
                let mut new_len = None;
                if d.has & H_VALUE != 0 {
                    let n32 = self.to_uint32(d.value)?;
                    let n = self.to_number(d.value)?;
                    if n32 as f64 != n {
                        return Err(self.range_err("Invalid array length"));
                    }
                    new_len = Some(n);
                }
                if d.is_accessor() || (d.has & H_C != 0 && d.attrs & A_C != 0) || (d.has & H_E != 0 && d.attrs & A_E != 0) {
                    return Ok(false);
                }
                let ro = self.heap.obj(o).flags & oflags::LEN_RO != 0;
                if ro && d.has & H_W != 0 && d.attrs & A_W != 0 {
                    return Ok(false);
                }
                let mut ok = true;
                if let Some(n) = new_len {
                    ok = self.set_array_length(o, Value::number(n))?;
                }
                if d.has & H_W != 0 && d.attrs & A_W == 0 {
                    self.heap.obj_mut(o).flags |= oflags::LEN_RO;
                }
                return Ok(ok);
            }
            _ => {}
        }
        let cur = self.own(o, key);
        let (cur_attrs, cur_acc) = match cur {
            Own::None => {
                if self.heap.obj(o).flags & oflags::EXTENSIBLE == 0 {
                    return Ok(false);
                }
                if matches!(self.heap.obj(o).kind, Kind::Prim(p) if p.is_string()) && key == atom::LENGTH {
                    return Ok(false);
                }
                if d.is_accessor() {
                    let side = |h: u8, v: Value| if d.has & h != 0 { v } else { Value::UNDEFINED };
                    let c = self.heap.alloc_cell(side(H_GET, d.get), side(H_SET, d.set));
                    if matches!(key, PropKey::Index(_)) {
                        self.note_index_proto(o);
                    }
                    if matches!(key, PropKey::Index(_)) && matches!(self.heap.obj(o).kind, Kind::Array(_) | Kind::Arguments(_)) {
                        self.sparsify(o);
                        self.bump_len(o, key);
                    }
                    self.heap.add_prop(o, key, (d.attrs & (A_E | A_C)) | A_ACC, Value::cell(c));
                    return Ok(true);
                }
                if let PropKey::Index(i) = key
                    && matches!(self.heap.obj(o).kind, Kind::Array(_))
                    && i >= self.heap.obj(o).len
                    && self.heap.obj(o).flags & oflags::LEN_RO != 0
                {
                    return Ok(false);
                }
                return self.add_own(o, key, d.value, d.attrs & A_WEC);
            }
            Own::Data(_, a) => (a, false),
            Own::Acc(_, _, a) => (a, true),
            Own::Pending(a) => return self.define_pending(o, key, a, d),
        };
        // Propiedades virtuales de cadenas: no se pueden redefinir.
        if let Kind::Prim(p) = self.heap.obj(o).kind
            && p.is_string()
            && (key == atom::LENGTH || matches!(key, PropKey::Index(_)) && cur_attrs == A_E)
        {
            let same = d.has & H_VALUE == 0 || matches!(cur, Own::Data(v, _) if self.same_value(v, d.value));
            return Ok(!d.is_accessor()
                && same
                && (d.has & H_C == 0 || d.attrs & A_C == 0)
                && (d.has & H_E == 0 || (d.attrs & A_E != 0) == (cur_attrs & A_E != 0))
                && (d.has & H_W == 0 || d.attrs & A_W == 0));
        }
        if cur_attrs & A_C == 0 {
            if d.has & H_C != 0 && d.attrs & A_C != 0 {
                return Ok(false);
            }
            if d.has & H_E != 0 && (d.attrs & A_E != 0) != (cur_attrs & A_E != 0) {
                return Ok(false);
            }
            if d.is_accessor() != cur_acc && (d.is_accessor() || d.is_data()) {
                return Ok(false);
            }
            match cur {
                Own::Acc(g, s, _) => {
                    if (d.has & H_GET != 0 && !self.same_value(d.get, g)) || (d.has & H_SET != 0 && !self.same_value(d.set, s)) {
                        return Ok(false);
                    }
                }
                Own::Data(v, a) if a & A_W == 0 => {
                    if d.has & H_W != 0 && d.attrs & A_W != 0 {
                        return Ok(false);
                    }
                    if d.has & H_VALUE != 0 && !self.same_value(d.value, v) {
                        return Ok(false);
                    }
                }
                _ => {}
            }
        }
        // Atributos resultantes.
        let mut attrs = cur_attrs & (A_E | A_C);
        if d.has & H_E != 0 {
            attrs = attrs & !A_E | d.attrs & A_E;
        }
        if d.has & H_C != 0 {
            attrs = attrs & !A_C | d.attrs & A_C;
        }
        let to_acc = if d.is_accessor() {
            true
        } else if d.is_data() {
            false
        } else {
            cur_acc
        };
        if to_acc {
            let (mut g, mut s) = match cur {
                Own::Acc(g, s, _) => (g, s),
                _ => (Value::UNDEFINED, Value::UNDEFINED),
            };
            if d.has & H_GET != 0 {
                g = d.get;
            }
            if d.has & H_SET != 0 {
                s = d.set;
            }
            let c = self.heap.alloc_cell(g, s);
            self.unmap_arg(o, key);
            self.replace_own(o, key, Value::cell(c), attrs | A_ACC);
        } else {
            let (mut v, mut w) = match cur {
                Own::Data(v, a) => (v, a & A_W),
                _ => (Value::UNDEFINED, 0),
            };
            if d.has & H_VALUE != 0 {
                v = d.value;
            }
            if d.has & H_W != 0 {
                w = d.attrs & A_W;
            }
            let attrs = attrs | w;
            if attrs == cur_attrs && !cur_acc {
                self.write_own(o, key, v)?;
            } else {
                if matches!(self.heap.obj(o).kind, Kind::Arguments(_)) {
                    if d.has & H_VALUE != 0 {
                        self.write_own(o, key, v)?;
                    }
                    if w == 0 {
                        self.unmap_arg(o, key);
                    }
                }
                self.replace_own(o, key, v, attrs);
            }
        }
        Ok(true)
    }
    fn bump_len(&mut self, o: ObjId, key: PropKey) {
        if let PropKey::Index(i) = key {
            let ob = self.heap.obj_mut(o);
            if matches!(ob.kind, Kind::Array(_)) && i >= ob.len {
                ob.len = i + 1;
            }
        }
    }
    /// Sustituye valor y atributos de una propiedad propia existente.
    fn replace_own(&mut self, o: ObjId, key: PropKey, v: Value, attrs: u8) {
        if matches!(key, PropKey::Index(_))
            && matches!(self.heap.obj(o).kind, Kind::Array(_) | Kind::Arguments(_))
            && self.heap.obj(o).flags & oflags::SPARSE == 0
        {
            self.sparsify(o);
        }
        self.replace_named(o, key, v, attrs);
    }
    /// Como `replace_own` para una propiedad que ya esta en la forma; dice si estaba.
    pub(crate) fn replace_named(&mut self, o: ObjId, key: PropKey, v: Value, attrs: u8) -> bool {
        let shape = self.heap.obj(o).shape;
        let Some((slot, _)) = self.heap.lookup(shape, key) else { return false };
        self.heap.set_attrs(o, key, attrs);
        self.heap.obj_mut(o).slots[slot as usize] = v;
        true
    }

    /// DefinePropertyOrThrow.
    pub(crate) fn define_or_throw(&mut self, o: ObjId, key: PropKey, d: Desc) -> Res<()> {
        if !self.define(o, key, d)? {
            let k = self.key_value(key);
            let ks = self.show(k);
            return Err(self.type_err(&format!("Cannot redefine property: {ks}")));
        }
        Ok(())
    }

    pub(crate) fn has_own(&mut self, o: ObjId, key: PropKey) -> Res<bool> {
        if matches!(self.heap.obj(o).kind, Kind::Proxy(..) | Kind::Host(..)) {
            return Ok(self.get_own(o, key)?.is_some());
        }
        if matches!(self.heap.obj(o).kind, Kind::Namespace(_)) {
            // Como [[GetOwnProperty]], falla si la variable sigue sin inicializar.
            return Ok(self.get_own(o, key)?.is_some());
        }
        Ok(!matches!(self.own(o, key), Own::None))
    }
    /// [[HasProperty]].
    pub(crate) fn has(&mut self, o: ObjId, key: PropKey) -> Res<bool> {
        let mut cur = o;
        loop {
            match self.heap.obj(cur).kind {
                Kind::Proxy(..) => return self.proxy_has(cur, key),
                Kind::Typed(_) => {
                    if let PropKey::Index(i) = self.norm_key(cur, key) {
                        return Ok(self.typed_get(cur, i as usize).is_some());
                    }
                }
                Kind::Host(..) => {
                    let own = self.get_own(cur, key)?;
                    if own.is_some() {
                        return Ok(true);
                    }
                }
                _ => {}
            }
            if !matches!(self.own(cur, key), Own::None) {
                return Ok(true);
            }
            match self.heap.obj(cur).proto.as_obj() {
                Some(p) => cur = p,
                None => return Ok(false),
            }
        }
    }

    /// [[Delete]].
    pub(crate) fn delete(&mut self, o: ObjId, key: PropKey) -> Res<bool> {
        match self.heap.obj(o).kind {
            Kind::Proxy(..) => return self.proxy_delete(o, key),
            Kind::Host(class, data, _) => {
                if matches!(key, PropKey::Index(_)) && self.host_indexed(class) {
                    return Ok(!self.host_supports(class, data, o, key)?);
                }
                if matches!(self.own(o, key), Own::None) {
                    return self.host_delete(class, data, o, key);
                }
            }
            Kind::Typed(_) => {
                if let PropKey::Index(i) = self.norm_key(o, key) {
                    return Ok(self.typed_get(o, i as usize).is_none());
                }
            }
            _ => {}
        }
        self.delete_ordinary(o, key)
    }
    /// Borra una propiedad propia, si es configurable.
    pub(crate) fn delete_ordinary(&mut self, o: ObjId, key: PropKey) -> Res<bool> {
        match self.own(o, key) {
            Own::None => Ok(true),
            Own::Data(_, a) | Own::Acc(_, _, a) | Own::Pending(a) => {
                if a & A_C == 0 {
                    return Ok(false);
                }
                self.unmap_arg(o, key);
                if let PropKey::Index(i) = key {
                    let ob = self.heap.obj_mut(o);
                    if (i as usize) < ob.elems().len() {
                        if i as usize + 1 == ob.elems().len() {
                            ob.elems_mut().pop();
                        } else {
                            ob.elems_mut()[i as usize] = Value::EMPTY;
                        }
                        return Ok(true);
                    }
                }
                self.heap.remove_prop(o, key);
                Ok(true)
            }
        }
    }

    /// Claves propias de un objeto ordinario en el orden de la especificacion.
    /// `strings`/`symbols` filtran por tipo; con `only_enum` solo las enumerables.
    pub(crate) fn ordinary_keys(&mut self, o: ObjId, strings: bool, symbols: bool, only_enum: bool) -> Vec<PropKey> {
        if strings
            && !symbols
            && let ob = self.heap.obj(o)
            && matches!(ob.kind, Kind::Plain | Kind::Func(_))
            && !self.heap.is_dict(ob.shape)
        {
            // Forma compartida: sin claves de indice.
            let keys = self.heap.own_shape_keys(o).into_iter();
            return keys.filter(|(k, a)| matches!(k, PropKey::Str(_)) && (!only_enum || a & A_E != 0)).map(|k| k.0).collect();
        }
        if let Kind::Namespace(n) = &self.heap.obj(o).kind {
            let mut out: Vec<PropKey> = if strings { n.names.iter().map(|e| e.0).collect() } else { Vec::new() };
            if symbols && !only_enum {
                out.push(sym::TO_STRING_TAG);
            }
            return out;
        }
        let mut idx: Vec<u32> = Vec::new();
        let mut rest: Vec<PropKey> = Vec::new();
        let mut syms: Vec<PropKey> = Vec::new();
        let ob = self.heap.obj(o);
        if strings {
            match &ob.kind {
                Kind::Array(_) | Kind::Arguments(_) => {
                    idx.extend(ob.elems().iter().enumerate().filter(|(_, v)| !v.is_empty()).map(|(i, _)| i as u32));
                }
                Kind::Typed(_) => {
                    let n = self.typed_len(o);
                    idx.extend(0..n as u32);
                }
                Kind::Prim(p) => {
                    if let Some(s) = p.as_str() {
                        idx.extend(0..self.heap.str_len(s) as u32);
                    }
                }
                _ => {}
            }
        }
        let dense = idx.len();
        let ob = self.heap.obj(o);
        let is_arr = matches!(ob.kind, Kind::Array(_));
        let is_str = matches!(ob.kind, Kind::Prim(p) if p.is_string());
        for (k, a) in self.heap.own_shape_keys(o) {
            if only_enum && a & A_E == 0 {
                continue;
            }
            match k {
                PropKey::Index(i) if strings => idx.push(i),
                PropKey::Str(_) if strings => rest.push(k),
                PropKey::Sym(s) if symbols && !self.heap.syms.items[s.0 as usize].private => syms.push(k),
                _ => {}
            }
        }
        if idx.len() > dense {
            idx.sort_unstable();
        }
        let mut out: Vec<PropKey> = idx.into_iter().map(PropKey::Index).collect();
        if strings && !only_enum && (is_arr || is_str) {
            out.push(atom::LENGTH);
        }
        out.extend(rest);
        out.extend(syms);
        out
    }
    /// [[OwnPropertyKeys]].
    pub(crate) fn own_keys(&mut self, o: ObjId) -> Res<Vec<PropKey>> {
        match self.heap.obj(o).kind {
            Kind::Proxy(..) => self.proxy_own_keys(o),
            Kind::Host(class, data, _) => {
                let mut keys = self.host_keys(class, data)?;
                let own = self.ordinary_keys(o, true, true, false);
                // Las de `document` van tras las propias y sin repetirlas.
                if self.class_ref(class).is_some_and(|c| c.named_as_data) {
                    let mut all = own;
                    keys.retain(|k| !all.contains(k));
                    all.append(&mut keys);
                    return Ok(all);
                }
                keys.extend(own);
                Ok(keys)
            }
            _ => Ok(self.ordinary_keys(o, true, true, false)),
        }
    }
    /// Claves propias enumerables de tipo cadena (Object.keys, for-in, JSON...).
    pub(crate) fn enum_keys(&mut self, o: ObjId) -> Res<Vec<PropKey>> {
        if !matches!(self.heap.obj(o).kind, Kind::Proxy(..) | Kind::Host(..) | Kind::Namespace(_)) {
            return Ok(self.ordinary_keys(o, true, false, true));
        }
        let keys = self.own_keys(o)?;
        let mut out = Vec::new();
        for k in keys {
            if matches!(k, PropKey::Sym(_)) {
                continue;
            }
            self.keep_key(k);
            if let Some((_, a)) = self.pending_data(o, k) {
                if a & A_E != 0 {
                    out.push(k);
                }
            } else if let Some(d) = self.get_own(o, k)?
                && d.attrs & A_E != 0
            {
                out.push(k);
            }
        }
        Ok(out)
    }

    pub(crate) fn get_proto(&mut self, o: ObjId) -> Res<Value> {
        if matches!(self.heap.obj(o).kind, Kind::Proxy(..)) {
            return self.proxy_get_proto(o);
        }
        Ok(self.heap.obj(o).proto.value())
    }
    /// [[SetPrototypeOf]].
    pub(crate) fn set_proto(&mut self, o: ObjId, proto: Value) -> Res<bool> {
        if matches!(self.heap.obj(o).kind, Kind::Proxy(..)) {
            return self.proxy_set_proto(o, proto);
        }
        if self.heap.obj(o).proto == proto.into() {
            return Ok(true);
        }
        if self.heap.obj(o).flags & (oflags::EXTENSIBLE | oflags::PINNED) != oflags::EXTENSIBLE || o == self.proto(P::Object) {
            return Ok(false);
        }
        // Sin ciclos (la busqueda se detiene en un Proxy).
        let mut p = proto;
        let mut steps = 0u32;
        while let Some(x) = p.as_obj() {
            if x == o {
                return Ok(false);
            }
            if matches!(self.heap.obj(x).kind, Kind::Proxy(..)) {
                break;
            }
            p = self.heap.obj(x).proto.value();
            steps += 1;
            if steps > 100_000 {
                return Ok(false);
            }
        }
        self.heap.touch_all(o);
        // Los prototipos de los arrays dejan de ser los conocidos.
        if self.is_array_proto(o) {
            self.index_protos = true;
            self.grow_proto = ProtoRef::NONE;
        }
        self.heap.obj_mut(o).proto = (proto).into();
        Ok(true)
    }
    pub(crate) fn is_extensible(&mut self, o: ObjId) -> Res<bool> {
        if matches!(self.heap.obj(o).kind, Kind::Proxy(..)) {
            return self.proxy_is_extensible(o);
        }
        Ok(self.heap.obj(o).flags & oflags::EXTENSIBLE != 0)
    }
    pub(crate) fn prevent_extensions(&mut self, o: ObjId) -> Res<bool> {
        if matches!(self.heap.obj(o).kind, Kind::Proxy(..)) {
            return self.proxy_prevent_extensions(o);
        }
        // Un typed array sobre un buffer redimensionable puede ganar o perder indices: no se puede
        // sellar (salvo el de longitud fija sobre un SharedArrayBuffer, que nunca encoge).
        if let Kind::Typed(t) = &self.heap.obj(o).kind
            && t.length.is_none()
            && (t.tracking() || self.shared_of(t.buffer).is_none())
        {
            return Ok(false);
        }
        if self.heap.obj(o).flags & oflags::PINNED != 0 {
            return Ok(false);
        }
        if let Kind::Host(class, ..) = self.heap.obj(o).kind
            && self.host_unsealable(class)
        {
            return Ok(false);
        }
        self.heap.obj_mut(o).flags &= !oflags::EXTENSIBLE;
        Ok(true)
    }

    // ---- utilidades de arrays ----
    pub(crate) fn is_array(&mut self, v: Value) -> Res<bool> {
        let Some(mut o) = v.as_obj() else { return Ok(false) };
        let mut steps = 0;
        loop {
            match self.heap.obj(o).kind {
                Kind::Array(_) => return Ok(true),
                Kind::Proxy(t, h) => {
                    if h.is_null() {
                        return Err(self.type_err("Cannot perform 'IsArray' on a proxy that has been revoked"));
                    }
                    steps += 1;
                    match t.as_obj() {
                        Some(t) if steps < 100_000 => o = t,
                        _ => return Ok(false),
                    }
                }
                _ => return Ok(false),
            }
        }
    }
    /// LengthOfArrayLike.
    pub(crate) fn length_of(&mut self, o: ObjId) -> Res<usize> {
        if let Some((f, n)) = self.forced_len.take()
            && f == o
        {
            return Ok(n);
        }
        let ob = self.heap.obj(o);
        if matches!(ob.kind, Kind::Array(_)) {
            return Ok(ob.len as usize);
        }
        let v = self.get_o(o, atom::LENGTH)?;
        Ok(self.to_length(v)? as usize)
    }
    /// Array denso sin huecos ni propiedades de indice aparte: permite accesos directos.
    pub(crate) fn is_dense(&self, o: ObjId) -> bool {
        let ob = self.heap.obj(o);
        matches!(ob.kind, Kind::Array(_)) && ob.flags & oflags::SPARSE == 0 && ob.elems().len() == ob.len as usize
    }
    pub(crate) fn array_push(&mut self, arr: ObjId, v: Value) -> Res<()> {
        if self.heap.push_elem(arr, v) {
            return Ok(());
        }
        if self.heap.bytes > self.heap.limit {
            return Err(self.oom());
        }
        let ob = self.heap.obj(arr);
        let len = ob.len;
        if len >= u32::MAX - 1 {
            return Err(self.range_err("Invalid array length"));
        }
        self.create_data(arr, PropKey::Index(len), v)
    }
    /// Elementos de un objeto tipo array (CreateListFromArrayLike).
    pub(crate) fn list_from(&mut self, v: Value) -> Res<Vec<Value>> {
        let Some(o) = v.as_obj() else { return Err(self.type_err("CreateListFromArrayLike called on non-object")) };
        if self.is_dense(o) {
            let v = self.heap.obj(o).elems().to_vec();
            self.tmp.extend(v.iter().filter(|x| x.is_heap()));
            return Ok(v);
        }
        let n = self.length_of(o)?;
        if n > 1 << 24 {
            return Err(self.range_err("Too many arguments"));
        }
        self.charge(n * 8)?;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(self.get_o(o, PropKey::Index(i as u32))?);
        }
        Ok(out)
    }
    pub(crate) fn index_key(&mut self, i: usize) -> PropKey {
        if i < u32::MAX as usize { PropKey::Index(i as u32) } else { self.key(&crate::numconv::num_to_string(i as f64)) }
    }
}
