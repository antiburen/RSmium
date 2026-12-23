//! Promesas y cola de microtareas.

use super::*;

/// Rechazos sin atender que se recuerdan hasta que el anfitrion los consulte.
const MAX_UNHANDLED: usize = 1024;

/// Promesa junto con la forma de resolverla.
#[derive(Clone, Copy)]
pub(crate) struct Capability {
    pub promise: Value,
    pub cap: Cap,
}

impl Runtime {
    pub(crate) fn new_promise(&mut self) -> ObjId {
        self.new_obj(P::Promise, Kind::Promise(Box::default()))
    }
    fn promise_data(&mut self, p: ObjId) -> Option<&mut PromiseData> {
        match &mut self.heap.obj_mut(p).kind {
            Kind::Promise(d) => Some(d),
            _ => None,
        }
    }

    fn settle(&mut self, p: ObjId, ok: bool, v: Value) {
        let Some(d) = self.promise_data(p) else { return };
        if d.state != 0 {
            return;
        }
        d.state = if ok { 1 } else { 2 };
        d.value = v;
        d.locked = true;
        let handled = d.handled;
        let reactions = std::mem::take(&mut d.reactions);
        if !ok && !handled {
            if self.unhandled.len() >= MAX_UNHANDLED {
                self.unhandled.drain(..MAX_UNHANDLED / 2);
            }
            self.unhandled.push(p);
        }
        for r in reactions {
            self.jobs.push_back(Job::Reaction(r, ok, v));
        }
    }
    pub(crate) fn reject_promise(&mut self, p: ObjId, e: Value) {
        self.settle(p, false, e);
    }
    /// Resuelve la promesa con `v` (que puede ser otra promesa o un thenable).
    /// Solo falla si la ejecucion se interrumpe.
    pub(crate) fn resolve_promise(&mut self, p: ObjId, v: Value) -> Res<()> {
        match self.promise_data(p) {
            Some(d) if d.state == 0 && !d.locked => {}
            _ => return Ok(()),
        }
        self.resolve_unlocked(p, v)
    }
    fn resolve_unlocked(&mut self, p: ObjId, v: Value) -> Res<()> {
        if v == Value::obj(p) {
            let e = self.type_err("Chaining cycle detected for promise");
            self.settle(p, false, e);
            return Ok(());
        }
        let Some(vo) = v.as_obj() else {
            self.settle(p, true, v);
            return Ok(());
        };
        let then = match self.get_o(vo, atom::THEN) {
            Ok(t) => t,
            Err(e) if e == Value::TERMINATE => return Err(e),
            Err(e) => {
                self.settle(p, false, e);
                return Ok(());
            }
        };
        if !self.is_callable(then) {
            self.settle(p, true, v);
            return Ok(());
        }
        if let Some(d) = self.promise_data(p) {
            d.locked = true;
        }
        self.jobs.push_back(Job::Thenable(p, v, then));
        Ok(())
    }

    /// Registra una reaccion; si la promesa ya esta resuelta, encola el trabajo.
    pub(crate) fn promise_then(&mut self, p: ObjId, r: Reaction) {
        let Some(d) = self.promise_data(p) else { return };
        let was_handled = std::mem::replace(&mut d.handled, true);
        match d.state {
            0 => d.reactions.push(r),
            s => {
                let v = d.value;
                self.jobs.push_back(Job::Reaction(r, s == 1, v));
                if s == 2 && !was_handled {
                    self.unhandled.retain(|&x| x != p);
                }
            }
        }
    }

    /// `promise.then(ok, bad)` sin consultar `constructor` ni `Symbol.species`: la derivada es del
    /// `Promise` de fabrica. Para el codigo del propio navegador, que no puede depender de lo que
    /// la pagina ponga en `Promise.prototype` ni pagar por taparlo en cada llamada.
    pub fn react(&mut self, promise: Value, on_ok: Value, on_err: Value) -> Result<Value, crate::JsError> {
        self.enter();
        for v in [promise, on_ok, on_err] {
            self.keep(v);
        }
        let r = match self.is_promise(promise) {
            Some(p) => {
                let derived = self.new_promise();
                let on_ok = if self.is_callable(on_ok) { on_ok } else { Value::UNDEFINED };
                let on_err = if self.is_callable(on_err) { on_err } else { Value::UNDEFINED };
                self.promise_then(p, Reaction { on_ok, on_err, cap: Cap::Promise(derived) });
                Ok(Value::obj(derived))
            }
            None => Err(self.type_err("not a promise")),
        };
        self.leave(r)
    }

    pub(crate) fn is_promise(&self, v: Value) -> Option<ObjId> {
        v.as_obj().filter(|&o| matches!(self.heap.obj(o).kind, Kind::Promise(_)))
    }
    /// PromiseResolve(%Promise%, v).
    pub(crate) fn promise_resolve(&mut self, v: Value) -> Res<ObjId> {
        if let Some(p) = self.is_promise(v) {
            let c = self.get_o(p, atom::CONSTRUCTOR)?;
            if c == Value::obj(self.proto(P::PromiseCtor)) {
                return Ok(p);
            }
        }
        let p = self.new_promise();
        self.resolve_promise(p, v)?;
        Ok(p)
    }

    /// Par de funciones resolve/reject ligadas a una promesa nativa.
    fn resolving_functions(&mut self, p: ObjId) -> (Value, Value) {
        let c = Value::cell(self.heap.alloc_cell(Value::obj(p), Value::FALSE));
        self.tmp.push(c);
        let res = self.native_data("", 1, resolving_fn, 0, c);
        let rej = self.native_data("", 1, resolving_fn, 1, c);
        (Value::obj(res), Value::obj(rej))
    }

    /// NewPromiseCapability(C).
    pub(crate) fn new_capability(&mut self, c: Value) -> Res<Capability> {
        if c == Value::obj(self.proto(P::PromiseCtor)) {
            let p = self.new_promise();
            return Ok(Capability { promise: Value::obj(p), cap: Cap::Promise(p) });
        }
        if !self.is_ctor(c) {
            return Err(self.type_err("Promise capability constructor is not a constructor"));
        }
        let holder = self.new_array(vec![Value::UNDEFINED, Value::UNDEFINED]);
        let exec = self.native_data("", 2, capability_executor, 0, Value::obj(holder));
        let promise = self.construct(c, &[Value::obj(exec)], c)?;
        let (res, rej) = (self.heap.obj(holder).elems()[0], self.heap.obj(holder).elems()[1]);
        if !self.is_callable(res) || !self.is_callable(rej) {
            return Err(self.type_err("Promise resolve or reject function is not callable"));
        }
        Ok(Capability { promise, cap: Cap::Funcs(res, rej) })
    }
    pub(crate) fn cap_resolve(&mut self, c: &Capability, v: Value) -> Res<()> {
        match c.cap {
            Cap::Promise(p) => self.resolve_promise(p, v),
            Cap::Funcs(res, _) => self.call(res, Value::UNDEFINED, &[v]).map(|_| ()),
            _ => Ok(()),
        }
    }
    pub(crate) fn cap_reject(&mut self, c: &Capability, e: Value) -> Res<()> {
        match c.cap {
            Cap::Promise(p) => {
                self.reject_promise(p, e);
                Ok(())
            }
            Cap::Funcs(_, rej) => self.call(rej, Value::UNDEFINED, &[e]).map(|_| ()),
            _ => Ok(()),
        }
    }
    /// Si `r` es un error, rechaza la capacidad y devuelve su promesa (IfAbruptRejectPromise).
    fn reject_if_err<T>(&mut self, c: &Capability, r: Res<T>) -> Result<T, Res<Value>> {
        match r {
            Ok(v) => Ok(v),
            Err(e) if e == Value::TERMINATE => Err(Err(e)),
            Err(e) => Err(self.cap_reject(c, e).map(|_| c.promise)),
        }
    }

    /// Ejecuta las microtareas pendientes.
    pub(crate) fn run_jobs(&mut self) -> Res<()> {
        while let Some(job) = self.jobs.pop_front() {
            let base = self.tmp.len();
            let r = self.run_job(job);
            self.tmp.truncate(base);
            if self.heap.gc_pending && self.frames.is_empty() {
                self.gc();
            }
            if let Err(e) = r
                && e == Value::TERMINATE
            {
                return Err(e);
            }
        }
        // Fin del punto de microtareas: los objetivos de `WeakRef` dejan de estar retenidos.
        self.clear_kept();
        Ok(())
    }
    fn run_job(&mut self, job: Job) -> Res<()> {
        match job {
            Job::Reaction(r, ok, v) => {
                // Los valores del trabajo ya no estan en la cola: se protegen aqui.
                self.keep(v);
                self.keep(r.on_ok);
                self.keep(r.on_err);
                match r.cap {
                    Cap::Promise(o) | Cap::Co(o) => self.tmp.push(Value::obj(o)),
                    Cap::Funcs(a, b) => {
                        self.keep(a);
                        self.keep(b);
                    }
                }
                if let Cap::Co(co) = r.cap {
                    return self.co_continue(co, if ok { 0 } else { 1 }, v);
                }
                let h = if ok { r.on_ok } else { r.on_err };
                let res = if h.is_undefined() { if ok { Ok(v) } else { Err(v) } } else { self.call(h, Value::UNDEFINED, &[v]) };
                if res == Err(Value::TERMINATE) {
                    return Err(Value::TERMINATE);
                }
                match (r.cap, res) {
                    (Cap::Promise(p), Ok(x)) => self.resolve_promise(p, x),
                    (Cap::Promise(p), Err(e)) => {
                        self.reject_promise(p, e);
                        Ok(())
                    }
                    (Cap::Funcs(f, _), Ok(x)) => self.call(f, Value::UNDEFINED, &[x]).map(|_| ()),
                    (Cap::Funcs(_, f), Err(e)) => self.call(f, Value::UNDEFINED, &[e]).map(|_| ()),
                    _ => Ok(()),
                }
            }
            Job::Thenable(p, thenable, then) => {
                self.tmp.push(Value::obj(p));
                self.keep(thenable);
                self.keep(then);
                let (res, rej) = self.resolving_functions(p);
                match self.call(then, thenable, &[res, rej]) {
                    Err(e) if e != Value::TERMINATE => self.call(rej, Value::UNDEFINED, &[e]).map(|_| ()),
                    r => r.map(|_| ()),
                }
            }
            Job::Call(f) => {
                self.keep(f);
                self.call(f, Value::UNDEFINED, &[]).map(|_| ())
            }
        }
    }

    /// Reanuda una corrutina cuya espera ha terminado.
    fn co_continue(&mut self, co: ObjId, mode: u8, v: Value) -> Res<()> {
        let kind = match &self.heap.obj(co).kind {
            Kind::Gen(g) if g.state == GenState::Suspended => g.kind,
            _ => return Ok(()),
        };
        if kind == CoKind::AsyncGen {
            return self.asyncgen_step(co, mode, v);
        }
        match self.resume(co, mode, v) {
            Err(e) if e == Value::TERMINATE => Err(e),
            _ => Ok(()),
        }
    }
}

fn resolving_fn(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (magic, data) = rt.fn_data(&a);
    let Some(c) = data.as_cell() else { return Ok(Value::UNDEFINED) };
    let d = rt.heap.cells.items[c.0 as usize];
    if d.1 == Value::TRUE {
        return Ok(Value::UNDEFINED);
    }
    rt.heap.cells.items[c.0 as usize].1 = Value::TRUE;
    let Some(p) = d.0.as_obj() else { return Ok(Value::UNDEFINED) };
    let v = rt.arg(&a, 0);
    if magic == 0 {
        rt.resolve_unlocked(p, v)?;
    } else {
        rt.settle(p, false, v);
    }
    Ok(Value::UNDEFINED)
}

fn capability_executor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (_, data) = rt.fn_data(&a);
    let Some(h) = data.as_obj() else { return Ok(Value::UNDEFINED) };
    let e = &rt.heap.obj(h).elems();
    if !e[0].is_undefined() || !e[1].is_undefined() {
        return Err(rt.type_err("Promise executor has already been invoked with non-undefined arguments"));
    }
    let (res, rej) = (rt.arg(&a, 0), rt.arg(&a, 1));
    let e = &mut rt.heap.obj_mut(h).elems_mut();
    e[0] = res;
    e[1] = rej;
    Ok(Value::UNDEFINED)
}

fn this_promise(rt: &mut Runtime, v: Value, method: &str) -> Res<ObjId> {
    match rt.is_promise(v) {
        Some(p) => Ok(p),
        None => Err(rt.type_err(&format!("Method Promise.prototype.{method} called on incompatible receiver"))),
    }
}

fn promise_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Promise constructor cannot be invoked without 'new'"));
    }
    let exec = rt.arg(&a, 0);
    if !rt.is_callable(exec) {
        let s = rt.show(exec);
        return Err(rt.type_err(&format!("Promise resolver {s} is not a function")));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::Promise)?;
    let p = rt.new_obj_proto(proto, Kind::Promise(Box::default()));
    let (res, rej) = rt.resolving_functions(p);
    if let Err(e) = rt.call(exec, Value::UNDEFINED, &[res, rej]) {
        if e == Value::TERMINATE {
            return Err(e);
        }
        rt.call(rej, Value::UNDEFINED, &[e])?;
    }
    Ok(Value::obj(p))
}

fn promise_then(rt: &mut Runtime, a: Args) -> Res<Value> {
    let p = this_promise(rt, a.this, "then")?;
    let default = Value::obj(rt.proto(P::PromiseCtor));
    let c = rt.species_ctor(p, default)?;
    let cap = rt.new_capability(c)?;
    let (f, r) = (rt.arg(&a, 0), rt.arg(&a, 1));
    let on_ok = if rt.is_callable(f) { f } else { Value::UNDEFINED };
    let on_err = if rt.is_callable(r) { r } else { Value::UNDEFINED };
    rt.promise_then(p, Reaction { on_ok, on_err, cap: cap.cap });
    Ok(cap.promise)
}

fn promise_catch(rt: &mut Runtime, a: Args) -> Res<Value> {
    let then = rt.get_v(a.this, atom::THEN)?;
    let f = rt.arg(&a, 0);
    rt.call(then, a.this, &[Value::UNDEFINED, f])
}

fn promise_finally(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(p) = a.this.as_obj() else { return Err(rt.type_err("Promise.prototype.finally called on a non-object")) };
    let default = Value::obj(rt.proto(P::PromiseCtor));
    let c = rt.species_ctor(p, default)?;
    let f = rt.arg(&a, 0);
    let (on_ok, on_err) = if rt.is_callable(f) {
        let data = Value::obj(rt.new_array(vec![f, c]));
        (Value::obj(rt.native_data("", 1, finally_fn, 0, data)), Value::obj(rt.native_data("", 1, finally_fn, 1, data)))
    } else {
        (f, f)
    };
    let then = rt.get_o(p, atom::THEN)?;
    rt.call(then, a.this, &[on_ok, on_err])
}
fn finally_fn(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (magic, data) = rt.fn_data(&a);
    let Some(d) = data.as_obj() else { return Ok(Value::UNDEFINED) };
    let (f, c) = (rt.heap.obj(d).elems()[0], rt.heap.obj(d).elems()[1]);
    let r = rt.call(f, Value::UNDEFINED, &[])?;
    let p = promise_resolve_with(rt, c, r)?;
    let v = rt.arg(&a, 0);
    let thunk = rt.native_data("", 0, thunk_fn, magic, v);
    let then = rt.get_v(p, atom::THEN)?;
    rt.call(then, p, &[Value::obj(thunk)])
}
fn thunk_fn(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (magic, data) = rt.fn_data(&a);
    if magic == 0 { Ok(data) } else { Err(data) }
}

/// PromiseResolve(C, x) para un constructor cualquiera.
fn promise_resolve_with(rt: &mut Runtime, c: Value, x: Value) -> Res<Value> {
    if let Some(p) = rt.is_promise(x) {
        let xc = rt.get_o(p, atom::CONSTRUCTOR)?;
        if rt.same_value(xc, c) {
            return Ok(x);
        }
    }
    let cap = rt.new_capability(c)?;
    rt.cap_resolve(&cap, x)?;
    Ok(cap.promise)
}

fn promise_static_resolve(rt: &mut Runtime, a: Args) -> Res<Value> {
    if !a.this.is_object() {
        return Err(rt.type_err("PromiseResolve called on non-object"));
    }
    let v = rt.arg(&a, 0);
    promise_resolve_with(rt, a.this, v)
}
fn promise_static_reject(rt: &mut Runtime, a: Args) -> Res<Value> {
    let cap = rt.new_capability(a.this)?;
    let v = rt.arg(&a, 0);
    rt.cap_reject(&cap, v)?;
    Ok(cap.promise)
}
fn promise_with_resolvers(rt: &mut Runtime, a: Args) -> Res<Value> {
    let cap = rt.new_capability(a.this)?;
    let (res, rej) = match cap.cap {
        Cap::Promise(p) => rt.resolving_functions(p),
        Cap::Funcs(a, b) => (a, b),
        _ => (Value::UNDEFINED, Value::UNDEFINED),
    };
    let o = rt.new_object();
    let k = rt.key("promise");
    rt.def(o, k, cap.promise, A_WEC);
    rt.def(o, atom::RESOLVE, res, A_WEC);
    let k = rt.key("reject");
    rt.def(o, k, rej, A_WEC);
    Ok(Value::obj(o))
}

/// `Promise.try(f, ...args)`: lo que devuelve `f` como con `Promise.resolve`, o una promesa
/// rechazada con lo que lance.
fn promise_try(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.this.as_obj().is_none() {
        return Err(rt.type_err("Promise.try called on non-object"));
    }
    let f = rt.arg(&a, 0);
    let args: Vec<Value> = (1..a.argc as usize).map(|i| rt.arg(&a, i)).collect();
    // `f` corre antes de construir la promesa; lo que lance un `resolve` propio se propaga.
    match rt.call(f, Value::UNDEFINED, &args) {
        Ok(v) => promise_resolve_with(rt, a.this, v),
        Err(e) if e == Value::TERMINATE => Err(e),
        Err(e) => {
            rt.keep(e);
            let cap = rt.new_capability(a.this)?;
            rt.cap_reject(&cap, e)?;
            Ok(cap.promise)
        }
    }
}

/// Promise.all (0), allSettled (1), any (2) y race (3).
fn promise_combinator(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let c = a.this;
    let cap = rt.new_capability(c)?;
    let r = combinator_body(rt, c, &cap, which, rt.arg(&a, 0));
    match rt.reject_if_err(&cap, r) {
        Ok(v) => Ok(v),
        Err(r) => r,
    }
}
fn combinator_body(rt: &mut Runtime, c: Value, cap: &Capability, which: i32, iterable: Value) -> Res<Value> {
    let resolve = rt.get_v(c, atom::RESOLVE)?;
    if !rt.is_callable(resolve) {
        return Err(rt.type_err("Promise resolve or reject function is not callable"));
    }
    let (it, next) = rt.get_iterator(iterable)?;
    let (cap_res, cap_rej) = match cap.cap {
        Cap::Promise(p) => rt.resolving_functions(p),
        Cap::Funcs(a, b) => (a, b),
        _ => (Value::UNDEFINED, Value::UNDEFINED),
    };
    // Estado compartido: [valores, pendientes, resolve, reject].
    let values = rt.new_array(Vec::new());
    let state = rt.new_array(vec![Value::obj(values), Value::int(1), cap_res, cap_rej]);
    let mut index = 0u32;
    loop {
        let v = match rt.iter_step(it, next) {
            Ok(Some(v)) => v,
            Ok(None) => break,
            Err(e) => return Err(e),
        };
        let r: Res<()> = (|| {
            let p = rt.call(resolve, c, &[v])?;
            let (on_ok, on_err) = if which == 3 {
                (cap_res, cap_rej)
            } else {
                rt.array_push(values, Value::UNDEFINED)?;
                let n = rt.heap.obj(state).elems()[1].as_number().unwrap_or(0.0);
                rt.heap.obj_mut(state).elems_mut()[1] = Value::number(n + 1.0);
                let mk = |rt: &mut Runtime, magic: i32| {
                    let d = rt.new_array(vec![Value::obj(state), Value::number(index as f64), Value::FALSE]);
                    Value::obj(rt.native_data("", 1, element_fn, magic, Value::obj(d)))
                };
                match which {
                    0 => (mk(rt, 0), cap_rej),
                    1 => {
                        // Las dos funciones comparten la marca de "ya llamada".
                        let d = rt.new_array(vec![Value::obj(state), Value::number(index as f64), Value::FALSE]);
                        let f = rt.native_data("", 1, element_fn, 1, Value::obj(d));
                        let g = rt.native_data("", 1, element_fn, 2, Value::obj(d));
                        (Value::obj(f), Value::obj(g))
                    }
                    _ => (cap_res, mk(rt, 3)),
                }
            };
            let then = rt.get_v(p, atom::THEN)?;
            rt.call(then, p, &[on_ok, on_err])?;
            Ok(())
        })();
        if let Err(e) = r {
            return rt.iter_close_err(it, e);
        }
        index += 1;
        rt.work(64)?;
    }
    if which != 3 {
        element_done(rt, state, which)?;
    }
    Ok(cap.promise)
}
/// Descuenta un pendiente y, si era el ultimo, resuelve el agregado.
fn element_done(rt: &mut Runtime, state: ObjId, which: i32) -> Res<()> {
    let e = &mut rt.heap.obj_mut(state).elems_mut();
    let n = e[1].as_number().unwrap_or(0.0) - 1.0;
    e[1] = Value::number(n);
    if n > 0.0 {
        return Ok(());
    }
    let (values, res, rej) = (e[0], e[2], e[3]);
    if which == 2 {
        let err = rt.err(ErrKind::Error, "All promises were rejected");
        if let Some(eo) = err.as_obj() {
            rt.heap.obj_mut(eo).proto = (Value::obj(rt.proto(P::AggregateError))).into();
            rt.def(eo, atom::ERRORS, values, A_WC);
        }
        rt.call(rej, Value::UNDEFINED, &[err])?;
    } else {
        rt.call(res, Value::UNDEFINED, &[values])?;
    }
    Ok(())
}
fn element_fn(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (magic, data) = rt.fn_data(&a);
    let Some(d) = data.as_obj() else { return Ok(Value::UNDEFINED) };
    let e = &mut rt.heap.obj_mut(d).elems_mut();
    if e[2] == Value::TRUE {
        return Ok(Value::UNDEFINED);
    }
    e[2] = Value::TRUE;
    let (Some(state), index) = (e[0].as_obj(), e[1].as_number().unwrap_or(0.0) as usize) else { return Ok(Value::UNDEFINED) };
    let v = rt.arg(&a, 0);
    let item = match magic {
        1 | 2 => {
            let o = rt.new_object();
            let (st, key) = if magic == 1 { (atom::FULFILLED, atom::VALUE) } else { (atom::REJECTED, atom::REASON) };
            rt.def(o, atom::STATUS, Value::str(sk(st)), A_WEC);
            rt.def(o, key, v, A_WEC);
            Value::obj(o)
        }
        _ => v,
    };
    if let Some(values) = rt.heap.obj(state).elems()[0].as_obj()
        && let Some(slot) = rt.heap.obj_mut(values).elems_mut().get_mut(index)
    {
        *slot = item;
    }
    // magic 0: all; 1 y 2: allSettled; 3: any.
    element_done(rt, state, if magic == 3 { 2 } else { magic.min(1) })?;
    Ok(Value::UNDEFINED)
}

pub(super) fn init(rt: &mut Runtime) {
    let proto = rt.proto(P::Promise);
    let ctor = rt.make_ctor("Promise", 1, promise_ctor, proto);
    rt.protos[P::PromiseCtor as usize] = ctor;
    rt.method(proto, "then", 2, promise_then);
    rt.method(proto, "catch", 1, promise_catch);
    rt.method(proto, "finally", 1, promise_finally);
    rt.tag(proto, "Promise");
    rt.method(ctor, "resolve", 1, promise_static_resolve);
    rt.method(ctor, "reject", 1, promise_static_reject);
    rt.method(ctor, "withResolvers", 0, promise_with_resolvers);
    rt.method(ctor, "try", 1, promise_try);
    for (i, name) in ["all", "allSettled", "any", "race"].into_iter().enumerate() {
        let f = rt.native_data(name, 1, promise_combinator, i as i32, Value::UNDEFINED);
        let k = rt.key(name);
        rt.def(ctor, k, Value::obj(f), A_WC);
    }
    rt.species_getter(ctor);
}
