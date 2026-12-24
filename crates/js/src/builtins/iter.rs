//! Iteradores integrados, generadores y generadores asincronos.

use super::*;

pub(crate) const IT_KEYS: u8 = 0;
pub(crate) const IT_VALUES: u8 = 1;
pub(crate) const IT_ENTRIES: u8 = 2;
pub(crate) const IT_STRING: u8 = 3;
pub(crate) const IT_MAP: u8 = 4;
pub(crate) const IT_SET: u8 = 7;
pub(crate) const IT_REGEXP: u8 = 9;
pub(crate) const IT_ASYNC_FROM_SYNC: u8 = 10;

impl Runtime {
    pub(crate) fn new_iter(&mut self, proto: P, kind: u8, target: Value, extra: Value) -> ObjId {
        self.new_obj(proto, Kind::Iter(Box::new(IterData { kind, target, index: 0, extra })))
    }
    /// Paso rapido de un iterador de valores sobre un array denso.
    pub(crate) fn array_iter_fast(&mut self, io: ObjId) -> Option<Option<Value>> {
        let Kind::Iter(it) = &self.heap.obj(io).kind else { return None };
        if it.kind != IT_VALUES {
            return None;
        }
        let (t, i) = (it.target.as_obj()?, it.index);
        let ob = self.heap.obj(t);
        if !matches!(ob.kind, Kind::Array(_)) || ob.flags & oflags::SPARSE != 0 {
            return None;
        }
        let r = if i >= ob.len as usize {
            None
        } else {
            match ob.elems().get(i) {
                Some(&v) if !v.is_empty() => Some(v),
                _ => return None,
            }
        };
        if let Kind::Iter(it) = &mut self.heap.obj_mut(io).kind {
            match r {
                Some(_) => it.index += 1,
                None => it.target = Value::UNDEFINED,
            }
        }
        Some(r)
    }
    /// Nadie ha modificado la iteracion por defecto de los arrays.
    pub(crate) fn array_iter_pristine(&mut self) -> bool {
        let (ap, ip) = (self.proto(P::Array), self.proto(P::ArrayIter));
        let values = Value::obj(self.proto(P::ArrayValues));
        let next = Value::obj(self.proto(P::ArrayIterNext));
        matches!(self.own(ap, sym::ITERATOR), Own::Data(v, _) if v == values) && matches!(self.own(ip, atom::NEXT), Own::Data(v, _) if v == next)
    }

    pub(crate) fn get_async_iterator(&mut self, v: Value) -> Res<(Value, Value)> {
        let m = self.get_method(v, sym::ASYNC_ITERATOR)?;
        if m.is_undefined() {
            let (it, next) = self.get_iterator(v)?;
            let w = self.new_iter(P::AsyncFromSync, IT_ASYNC_FROM_SYNC, it, next);
            let n = self.get_o(w, atom::NEXT)?;
            return Ok((Value::obj(w), n));
        }
        let it = self.call(m, v, &[])?;
        let Some(io) = it.as_obj() else { return Err(self.type_err("Result of the Symbol.asyncIterator method is not an object")) };
        let next = self.get_o(io, atom::NEXT)?;
        Ok((it, next))
    }

    fn gen_data(&mut self, g: ObjId) -> Option<&mut GenData> {
        match &mut self.heap.obj_mut(g).kind {
            Kind::Gen(d) => Some(d),
            _ => None,
        }
    }

    /// Paso de un generador asincrono y tratamiento de su resultado.
    pub(crate) fn asyncgen_step(&mut self, g: ObjId, mode: u8, v: Value) -> Res<()> {
        let r = self.resume(g, mode, v);
        self.asyncgen_after(g, r)?;
        self.asyncgen_drain(g)
    }
    fn asyncgen_after(&mut self, g: ObjId, r: Res<Value>) -> Res<()> {
        if r == Err(Value::TERMINATE) {
            return Err(Value::TERMINATE);
        }
        let Some(d) = self.gen_data(g) else { return Ok(()) };
        let finished = d.state == GenState::Running;
        if !finished && d.awaiting {
            return Ok(());
        }
        if finished {
            d.state = GenState::Done;
            d.regs = Vec::new();
        }
        let Some((_, _, p)) = d.queue.pop_front() else { return Ok(()) };
        let Some(po) = p.as_obj() else { return Ok(()) };
        match r {
            Ok(v) => {
                let res = self.iter_result(v, finished);
                self.resolve_promise(po, res)
            }
            Err(e) => {
                self.reject_promise(po, e);
                Ok(())
            }
        }
    }
    /// Atiende las peticiones encoladas mientras el generador pueda avanzar.
    pub(crate) fn asyncgen_drain(&mut self, g: ObjId) -> Res<()> {
        loop {
            let Some(d) = self.gen_data(g) else { return Ok(()) };
            if d.state == GenState::Running || (d.state == GenState::Suspended && d.awaiting) {
                return Ok(());
            }
            let Some(&(mode, v, p)) = d.queue.front() else { return Ok(()) };
            let done = d.state == GenState::Done || (d.state == GenState::Start && mode != 0);
            if done {
                d.state = GenState::Done;
                d.queue.pop_front();
                // Fuera de la cola solo los sujeta esta funcion, y resolver ejecuta codigo.
                self.keep(v);
                self.keep(p);
                let Some(po) = p.as_obj() else { continue };
                match mode {
                    0 => {
                        let res = self.iter_result(Value::UNDEFINED, true);
                        self.resolve_promise(po, res)?;
                    }
                    1 => self.reject_promise(po, v),
                    _ => {
                        // return(v): se espera el valor antes de entregarlo.
                        match self.promise_resolve(v) {
                            Ok(inner) => {
                                let f = self.native_data("", 1, unwrap_done, 1, Value::UNDEFINED);
                                self.promise_then(inner, Reaction { on_ok: Value::obj(f), on_err: Value::UNDEFINED, cap: Cap::Promise(po) });
                            }
                            Err(e) if e == Value::TERMINATE => return Err(e),
                            Err(e) => self.reject_promise(po, e),
                        }
                    }
                }
                continue;
            }
            let r = self.resume(g, mode, v);
            self.asyncgen_after(g, r)?;
        }
    }
}

/// Convierte un valor en `{ value, done }` (done = selector).
fn unwrap_done(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (done, _) = rt.fn_data(&a);
    let v = rt.arg(&a, 0);
    Ok(rt.iter_result(v, done != 0))
}

fn array_iter_next(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(io) = a.this.as_obj().filter(|&o| rt.is_array_iter(o)) else {
        return Err(rt.type_err("next method called on incompatible receiver"));
    };
    Ok(match array_iter_advance(rt, io)? {
        Some(v) => rt.iter_result(v, false),
        None => rt.iter_result(Value::UNDEFINED, true),
    })
}

impl Runtime {
    /// Iterador de arrays (o de algo con `length` e indices, como las colecciones del DOM).
    pub(crate) fn is_array_iter(&self, o: ObjId) -> bool {
        matches!(&self.heap.obj(o).kind, Kind::Iter(it) if it.kind <= IT_ENTRIES)
    }
    /// Un paso de `io` (ver [`Runtime::is_array_iter`]) sin crear el objeto resultado; la pila
    /// lo muestra como si se llamara a `next`.
    pub(crate) fn array_iter_step_general(&mut self, io: ObjId, next: ObjId) -> Res<Option<Value>> {
        self.tick()?;
        self.natives.push(NativeAt { f: next.0, depth: self.frames.len() as u32, this: Value::obj(io), ctor: false });
        let r = array_iter_advance(self, io);
        self.natives.pop();
        r
    }
}

/// El siguiente valor del iterador de arrays `io`; None al terminar.
fn array_iter_advance(rt: &mut Runtime, io: ObjId) -> Res<Option<Value>> {
    let Kind::Iter(it) = &rt.heap.obj(io).kind else { return Ok(None) };
    let (kind, target, i) = (it.kind, it.target, it.index);
    let Some(t) = target.as_obj() else { return Ok(None) };
    let len = if matches!(rt.heap.obj(t).kind, Kind::Typed(_)) {
        if rt.typed_out_of_bounds(t) {
            return Err(rt.type_err("Cannot perform %ArrayIteratorPrototype%.next on a detached ArrayBuffer"));
        }
        rt.typed_len(t)
    } else {
        rt.length_of(t)?
    };
    if i >= len {
        if let Kind::Iter(it) = &mut rt.heap.obj_mut(io).kind {
            it.target = Value::UNDEFINED;
        }
        return Ok(None);
    }
    if let Kind::Iter(it) = &mut rt.heap.obj_mut(io).kind {
        it.index = i + 1;
    }
    let key = rt.index_key(i);
    let v = match kind {
        IT_KEYS => Value::number(i as f64),
        IT_VALUES => rt.get_o(t, key)?,
        _ => {
            let v = rt.get_o(t, key)?;
            Value::obj(rt.new_array(vec![Value::number(i as f64), v]))
        }
    };
    Ok(Some(v))
}

fn string_iter_next(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(io) = a.this.as_obj() else { return Err(rt.type_err("next method called on incompatible receiver")) };
    let Kind::Iter(it) = &rt.heap.obj(io).kind else { return Err(rt.type_err("next method called on incompatible receiver")) };
    if it.kind != IT_STRING {
        return Err(rt.type_err("next method called on incompatible receiver"));
    }
    let (Some(s), i) = (it.target.as_str(), it.index) else { return Ok(rt.iter_result(Value::UNDEFINED, true)) };
    let st = rt.s(s);
    let Some((_, n)) = st.view().code_point(i) else {
        if let Kind::Iter(it) = &mut rt.heap.obj_mut(io).kind {
            it.target = Value::UNDEFINED;
        }
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    };
    if let Kind::Iter(it) = &mut rt.heap.obj_mut(io).kind {
        it.index = i + n;
    }
    let v = if n == 1 { rt.char_str(st.at(i).unwrap_or(0)) } else { rt.new_string(st.sub(i, i + n)) };
    Ok(rt.iter_result(v, false))
}

/// next (0), throw (1), return (2) de los generadores.
fn generator_op(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (mode, _) = rt.fn_data(&a);
    let mode = mode as u8;
    let v = rt.arg(&a, 0);
    let g = match a.this.as_obj() {
        Some(o) if matches!(&rt.heap.obj(o).kind, Kind::Gen(d) if d.kind == CoKind::Generator) => o,
        _ => return Err(rt.type_err("Generator method called on incompatible receiver")),
    };
    Ok(match rt.generator_step(g, mode, v)? {
        GenStep::Yield(v) => rt.iter_result(v, false),
        GenStep::Return(v) => rt.iter_result(v, true),
        GenStep::Raw(v) => v,
    })
}
/// Resultado de reanudar un generador.
pub(crate) enum GenStep {
    Yield(Value),
    Return(Value),
    /// Objeto resultado ya formado por el iterador de un `yield*`.
    Raw(Value),
}
impl Runtime {
    /// Reanuda un generador sincrono. modo: 0 next, 1 throw, 2 return.
    pub(crate) fn generator_step(&mut self, g: ObjId, mode: u8, v: Value) -> Res<GenStep> {
        let rt = self;
        let Some(d) = rt.gen_data(g) else { return Ok(GenStep::Return(Value::UNDEFINED)) };
        match d.state {
            GenState::Running => return Err(rt.type_err("Generator is already running")),
            GenState::Start if mode != 0 => {
                d.state = GenState::Done;
                d.regs = Vec::new();
            }
            _ => {}
        }
        if rt.gen_data(g).is_some_and(|d| d.state == GenState::Done) {
            return match mode {
                0 => Ok(GenStep::Return(Value::UNDEFINED)),
                1 => Err(v),
                _ => Ok(GenStep::Return(v)),
            };
        }
        let r = rt.resume(g, mode, v);
        let Some(d) = rt.gen_data(g) else { return r.map(GenStep::Return) };
        if d.state == GenState::Running {
            d.state = GenState::Done;
            d.regs = Vec::new();
            return r.map(GenStep::Return);
        }
        let raw = std::mem::replace(&mut d.raw, false);
        r.map(if raw { GenStep::Raw } else { GenStep::Yield })
    }
}

/// next (0), throw (1), return (2) de los generadores asincronos.
fn async_generator_op(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (mode, _) = rt.fn_data(&a);
    let v = rt.arg(&a, 0);
    let p = rt.new_promise();
    let g = match a.this.as_obj() {
        Some(o) if matches!(&rt.heap.obj(o).kind, Kind::Gen(d) if d.kind == CoKind::AsyncGen) => o,
        _ => {
            let e = rt.type_err("AsyncGenerator method called on incompatible receiver");
            rt.reject_promise(p, e);
            return Ok(Value::obj(p));
        }
    };
    if let Some(d) = rt.gen_data(g) {
        d.queue.push_back((mode as u8, v, Value::obj(p)));
    }
    rt.asyncgen_drain(g)?;
    Ok(Value::obj(p))
}

/// next (0), throw (1), return (2) del adaptador de iterador sincrono a asincrono.
fn async_from_sync_op(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (mode, _) = rt.fn_data(&a);
    let out = rt.new_promise();
    let r: Res<Value> = (|| {
        let Some(io) = a.this.as_obj() else { return Err(rt.type_err("incompatible receiver")) };
        let Kind::Iter(it) = &rt.heap.obj(io).kind else { return Err(rt.type_err("incompatible receiver")) };
        let (sync, next) = (it.target, it.extra);
        let v = rt.arg(&a, 0);
        let res = match mode {
            0 => {
                if a.argc > 0 {
                    rt.call(next, sync, &[v])?
                } else {
                    rt.call(next, sync, &[])?
                }
            }
            m => {
                let f = rt.get_method(sync, if m == 1 { atom::THROW } else { atom::RETURN })?;
                if f.is_undefined() {
                    if m == 2 {
                        return Ok(rt.iter_result(v, true));
                    }
                    rt.iter_close(sync)?;
                    return Err(rt.type_err("The iterator does not provide a 'throw' method"));
                }
                if a.argc > 0 { rt.call(f, sync, &[v])? } else { rt.call(f, sync, &[])? }
            }
        };
        let Some(ro) = res.as_obj() else { return Err(rt.type_err("Iterator result is not an object")) };
        let done = rt.get_o(ro, atom::DONE)?;
        let done = rt.truthy(done);
        let value = rt.get_o(ro, atom::VALUE)?;
        let vp = match rt.promise_resolve(value) {
            Ok(p) => p,
            Err(e) => {
                if !done && mode != 2 {
                    return rt.iter_close_err(sync, e);
                }
                return Err(e);
            }
        };
        let f = rt.native_data("", 1, unwrap_done, done as i32, Value::UNDEFINED);
        // Si el valor se rechaza y el iterador no ha terminado, se cierra.
        let on_err = if done || mode == 2 { Value::UNDEFINED } else { Value::obj(rt.native_data("", 1, close_and_throw, 0, sync)) };
        rt.promise_then(vp, Reaction { on_ok: Value::obj(f), on_err, cap: Cap::Promise(out) });
        Ok(Value::EMPTY)
    })();
    match r {
        Ok(v) if v.is_empty() => {}
        Ok(v) => rt.resolve_promise(out, v)?,
        Err(e) if e == Value::TERMINATE => return Err(e),
        Err(e) => rt.reject_promise(out, e),
    }
    Ok(Value::obj(out))
}
fn close_and_throw(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (_, sync) = rt.fn_data(&a);
    let e = rt.arg(&a, 0);
    rt.iter_close_err(sync, e)
}

pub(super) fn init(rt: &mut Runtime) {
    let ip = rt.proto(P::Iterator);
    rt.method_key(ip, sym::ITERATOR, "[Symbol.iterator]", 0, return_this);
    let aip = rt.proto(P::AsyncIterator);
    rt.method_key(aip, sym::ASYNC_ITERATOR, "[Symbol.asyncIterator]", 0, return_this);

    for p in [P::ArrayIter, P::StringIter, P::MapIter, P::SetIter, P::RegExpIter, P::Generator] {
        let o = rt.proto(p);
        rt.heap.obj_mut(o).proto = (Value::obj(ip)).into();
    }
    let ai = rt.proto(P::ArrayIter);
    let next = rt.method(ai, "next", 0, array_iter_next);
    rt.protos[P::ArrayIterNext as usize] = next;
    rt.tag(ai, "Array Iterator");
    let si = rt.proto(P::StringIter);
    rt.method(si, "next", 0, string_iter_next);
    rt.tag(si, "String Iterator");

    let gp = rt.proto(P::Generator);
    let next = rt.method_magic(gp, "next", 1, generator_op, 0);
    rt.protos[P::GeneratorNext as usize] = next;
    rt.method_magic(gp, "throw", 1, generator_op, 1);
    rt.method_magic(gp, "return", 1, generator_op, 2);
    rt.tag(gp, "Generator");

    let agp = rt.proto(P::AsyncGenerator);
    rt.heap.obj_mut(agp).proto = (Value::obj(aip)).into();
    rt.method_magic(agp, "next", 1, async_generator_op, 0);
    rt.method_magic(agp, "throw", 1, async_generator_op, 1);
    rt.method_magic(agp, "return", 1, async_generator_op, 2);
    rt.tag(agp, "AsyncGenerator");

    let afs = rt.proto(P::AsyncFromSync);
    rt.heap.obj_mut(afs).proto = (Value::obj(aip)).into();
    rt.method_magic(afs, "next", 1, async_from_sync_op, 0);
    rt.method_magic(afs, "throw", 1, async_from_sync_op, 1);
    rt.method_magic(afs, "return", 1, async_from_sync_op, 2);
}
