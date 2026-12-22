//! Liberacion explicita de recursos: las pilas que usan `using` y `await using`,
//! `DisposableStack`, `AsyncDisposableStack`, `SuppressedError` y `[Symbol.dispose]` de los
//! iteradores.

use super::*;

/// Como se libera un recurso.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    /// `method.call(value)`.
    Sync,
    /// `method.call(value)` y se espera lo que devuelva.
    Async,
    /// `[Symbol.dispose]` dentro de `await using`: no se espera su resultado.
    Fallback,
    /// `adopt`: `method(value)`.
    Adopt,
    AdoptAsync,
    /// `null` o `undefined` en `await using`: solo obliga a esperar una vez.
    Nothing,
}

#[derive(Clone, Copy)]
pub(crate) struct Resource {
    pub value: Value,
    pub method: Value,
    pub how: How,
}

/// Recursos pendientes de un ambito con `using` (objeto interno) o de una pila.
pub(crate) struct Disposer {
    pub items: Vec<Resource>,
    /// El error acumulado, o EMPTY.
    pub error: Value,
    needs_await: bool,
    has_awaited: bool,
    pub disposed: bool,
    brand: u8,
}

const SCOPE: u8 = 0;
const STACK: u8 = 1;
const ASYNC_STACK: u8 = 2;

impl Disposer {
    fn new(brand: u8) -> Self {
        Disposer { items: Vec::new(), error: Value::EMPTY, needs_await: false, has_awaited: false, disposed: false, brand }
    }
}

impl Runtime {
    fn disposer(&mut self, o: ObjId) -> &mut Disposer {
        match &mut self.heap.obj_mut(o).kind {
            Kind::Disposer(d) => d,
            _ => unreachable!("no es una pila de recursos"),
        }
    }

    fn new_disposer(&mut self, proto: Value, brand: u8) -> ObjId {
        self.new_obj_proto(proto, Kind::Disposer(Box::new(Disposer::new(brand))))
    }

    /// La pila de un ambito con `using`.
    pub(crate) fn scope_disposer(&mut self) -> Value {
        Value::obj(self.new_disposer(Value::NULL, SCOPE))
    }

    fn push_resource(&mut self, o: ObjId, value: Value, method: Value, how: How) -> Res<()> {
        if self.disposer(o).items.len() >= MAX_RESOURCES {
            return Err(self.range_err("Too many disposable resources"));
        }
        self.charge(std::mem::size_of::<Resource>())?;
        self.heap.remember(value);
        self.heap.remember(method);
        self.disposer(o).items.push(Resource { value, method, how });
        Ok(())
    }

    /// `AddDisposableResource` sin metodo dado: lo busca en el valor.
    pub(crate) fn add_disposable(&mut self, stack: Value, v: Value, is_async: bool) -> Res<()> {
        let Some(o) = stack.as_obj() else { return Err(self.type_err("no disposal scope")) };
        if v.is_nullish() {
            if is_async {
                self.push_resource(o, Value::UNDEFINED, Value::UNDEFINED, How::Nothing)?;
            }
            return Ok(());
        }
        if !v.is_object() {
            return Err(self.type_err("using: value is not an object, null or undefined"));
        }
        let mut how = How::Sync;
        let mut method = Value::UNDEFINED;
        if is_async {
            method = self.get_method(v, sym::ASYNC_DISPOSE)?;
            how = How::Async;
        }
        if method.is_undefined() {
            method = self.get_method(v, sym::DISPOSE)?;
            if is_async {
                how = How::Fallback;
            }
        }
        if method.is_undefined() {
            let what = if is_async { "Symbol.asyncDispose" } else { "Symbol.dispose" };
            return Err(self.type_err(&format!("using: value has no [{what}] method")));
        }
        self.push_resource(o, v, method, how)
    }

    /// Un fallo de la liberacion envuelve al anterior. Lo incapturable se propaga.
    fn disposal_failed(&mut self, o: ObjId, e: Value) -> Res<()> {
        if e == Value::TERMINATE {
            return Err(e);
        }
        self.keep(e);
        let old = self.disposer(o).error;
        let new = if old.is_empty() { e } else { self.suppressed_error(e, old)? };
        self.heap.remember(new);
        self.disposer(o).error = new;
        Ok(())
    }

    fn def_suppressed(&mut self, o: ObjId, error: Value, suppressed: Value) {
        for (name, v) in [("error", error), ("suppressed", suppressed)] {
            let k = self.key(name);
            self.def(o, k, v, A_WC);
        }
    }

    fn suppressed_error(&mut self, error: Value, suppressed: Value) -> Res<Value> {
        let proto = Value::obj(self.proto(P::SuppressedError));
        let o = self.new_obj_proto(proto, Kind::Error);
        self.def_suppressed(o, error, suppressed);
        self.capture_stack(o);
        Ok(Value::obj(o))
    }

    fn call_resource(&mut self, r: Resource) -> Res<Value> {
        match r.how {
            How::Adopt | How::AdoptAsync => self.call(r.method, Value::UNDEFINED, &[r.value]),
            _ => self.call(r.method, r.value, &[]),
        }
    }

    /// El siguiente valor que hay que esperar antes de seguir liberando, o `None` al acabar.
    /// Los fallos se acumulan en la pila.
    fn dispose_step(&mut self, o: ObjId) -> Res<Option<Value>> {
        loop {
            self.work(1)?;
            let d = self.disposer(o);
            let Some(&r) = d.items.last() else {
                let flush = d.needs_await && !d.has_awaited;
                d.needs_await = false;
                return Ok(flush.then_some(Value::UNDEFINED));
            };
            let sync = matches!(r.how, How::Sync | How::Adopt);
            if sync && d.needs_await && !d.has_awaited {
                d.needs_await = false;
                return Ok(Some(Value::UNDEFINED));
            }
            d.items.pop();
            if r.how == How::Nothing {
                d.needs_await = true;
                continue;
            }
            let result = self.call_resource(r);
            let awaited = match result {
                Ok(_) if sync => continue,
                Ok(v) if r.how == How::Fallback => {
                    let _ = v;
                    Value::UNDEFINED
                }
                Ok(v) => v,
                Err(e) => {
                    self.disposal_failed(o, e)?;
                    if r.how != How::Fallback {
                        continue;
                    }
                    Value::UNDEFINED
                }
            };
            self.disposer(o).has_awaited = true;
            return Ok(Some(awaited));
        }
    }

    /// Fin de la liberacion: el error acumulado, y la pila queda limpia.
    fn take_disposal_error(&mut self, o: ObjId) -> Option<Value> {
        let d = self.disposer(o);
        (d.needs_await, d.has_awaited) = (false, false);
        let e = std::mem::replace(&mut d.error, Value::EMPTY);
        (!e.is_empty()).then_some(e)
    }

    /// Libera sin esperas: lanza lo acumulado.
    fn dispose_all(&mut self, o: ObjId) -> Res<()> {
        while let Some(&r) = self.disposer(o).items.last() {
            self.work(1)?;
            self.disposer(o).items.pop();
            if let Err(e) = self.call_resource(r) {
                self.disposal_failed(o, e)?;
            }
        }
        match self.take_disposal_error(o) {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// `UsingBegin`: si se sale del ambito por una excepcion, es el primer error.
    pub(crate) fn using_begin(&mut self, stack: Value, thrown: Option<Value>) {
        if let (Some(o), Some(e)) = (stack.as_obj(), thrown) {
            self.heap.remember(e);
            self.disposer(o).error = e;
        }
    }

    /// Libera un ambito `using`; devuelve el error con el que hay que salir, si lo hay.
    pub(crate) fn using_dispose(&mut self, stack: Value) -> Res<Option<Value>> {
        let Some(o) = stack.as_obj() else { return Ok(None) };
        match self.dispose_all(o) {
            Ok(()) => Ok(None),
            Err(e) if e == Value::TERMINATE => Err(e),
            Err(e) => Ok(Some(e)),
        }
    }

    /// `UsingNext`: lo que hay que esperar, o EMPTY al terminar.
    pub(crate) fn using_next(&mut self, stack: Value) -> Res<Value> {
        let Some(o) = stack.as_obj() else { return Ok(Value::EMPTY) };
        Ok(self.dispose_step(o)?.unwrap_or(Value::EMPTY))
    }

    /// `UsingFail`: lo esperado se rechazo.
    pub(crate) fn using_fail(&mut self, stack: Value, e: Value) -> Res<()> {
        match stack.as_obj() {
            Some(o) => self.disposal_failed(o, e),
            None => Err(e),
        }
    }

    pub(crate) fn using_end(&mut self, stack: Value) -> Option<Value> {
        self.take_disposal_error(stack.as_obj()?)
    }
}

/// Tope de recursos de una pila: cada uno ocupa memoria fuera del heap.
const MAX_RESOURCES: usize = 1 << 20;

// ---- DisposableStack y AsyncDisposableStack ----

/// La pila de `this`, o el TypeError de receptor ajeno.
fn this_stack(rt: &mut Runtime, this: Value, brand: u8) -> Res<ObjId> {
    if let Some(o) = this.as_obj()
        && matches!(&rt.heap.obj(o).kind, Kind::Disposer(d) if d.brand == brand)
    {
        return Ok(o);
    }
    let name = if brand == STACK { "DisposableStack" } else { "AsyncDisposableStack" };
    Err(rt.type_err(&format!("{name} method called on incompatible receiver")))
}

/// Como [`this_stack`], y ademas sin liberar todavia.
fn open_stack(rt: &mut Runtime, this: Value, brand: u8) -> Res<ObjId> {
    let o = this_stack(rt, this, brand)?;
    if rt.disposer(o).disposed {
        return Err(rt.err(ErrKind::Reference, "This stack has already been disposed"));
    }
    Ok(o)
}

fn stack_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let brand = rt.fn_data(&a).0 as u8;
    let (name, p) = if brand == STACK { ("DisposableStack", P::DisposableStack) } else { ("AsyncDisposableStack", P::AsyncDisposableStack) };
    if a.new_target.is_empty() || a.new_target.is_undefined() {
        return Err(rt.type_err(&format!("Constructor {name} requires 'new'")));
    }
    let proto = rt.proto_from_ctor(a.new_target, p)?;
    Ok(Value::obj(rt.new_disposer(proto, brand)))
}

fn disposed(rt: &mut Runtime, a: Args) -> Res<Value> {
    let brand = rt.fn_data(&a).0 as u8;
    let o = this_stack(rt, a.this, brand)?;
    Ok(Value::boolean(rt.disposer(o).disposed))
}

fn use_(rt: &mut Runtime, a: Args) -> Res<Value> {
    let brand = rt.fn_data(&a).0 as u8;
    let o = open_stack(rt, a.this, brand)?;
    let v = rt.arg(&a, 0);
    rt.add_disposable(Value::obj(o), v, brand == ASYNC_STACK)?;
    Ok(v)
}

fn adopt(rt: &mut Runtime, a: Args) -> Res<Value> {
    let brand = rt.fn_data(&a).0 as u8;
    let o = open_stack(rt, a.this, brand)?;
    let (v, f) = (rt.arg(&a, 0), rt.arg(&a, 1));
    if !rt.is_callable(f) {
        return Err(rt.not_fn(f));
    }
    rt.push_resource(o, v, f, if brand == STACK { How::Adopt } else { How::AdoptAsync })?;
    Ok(v)
}

fn defer(rt: &mut Runtime, a: Args) -> Res<Value> {
    let brand = rt.fn_data(&a).0 as u8;
    let o = open_stack(rt, a.this, brand)?;
    let f = rt.arg(&a, 0);
    if !rt.is_callable(f) {
        return Err(rt.not_fn(f));
    }
    rt.push_resource(o, Value::UNDEFINED, f, if brand == STACK { How::Sync } else { How::Async })?;
    Ok(Value::UNDEFINED)
}

/// `move`: los recursos pasan a una pila nueva y esta queda liberada.
fn move_(rt: &mut Runtime, a: Args) -> Res<Value> {
    let brand = rt.fn_data(&a).0 as u8;
    let o = open_stack(rt, a.this, brand)?;
    let proto = Value::obj(rt.proto(if brand == STACK { P::DisposableStack } else { P::AsyncDisposableStack }));
    let n = rt.new_disposer(proto, brand);
    let d = rt.disposer(o);
    d.disposed = true;
    let items = std::mem::take(&mut d.items);
    for r in &items {
        rt.heap.remember(r.value);
        rt.heap.remember(r.method);
    }
    rt.disposer(n).items = items;
    Ok(Value::obj(n))
}

fn dispose(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = this_stack(rt, a.this, STACK)?;
    let d = rt.disposer(o);
    if d.disposed {
        return Ok(Value::UNDEFINED);
    }
    d.disposed = true;
    rt.dispose_all(o)?;
    Ok(Value::UNDEFINED)
}

/// `disposeAsync`: las esperas son reacciones que sostienen un array `[pila, promesa]`.
fn dispose_async(rt: &mut Runtime, a: Args) -> Res<Value> {
    let p = rt.new_promise();
    let o = match this_stack(rt, a.this, ASYNC_STACK) {
        Ok(o) => o,
        Err(e) => {
            rt.reject_promise(p, e);
            return Ok(Value::obj(p));
        }
    };
    let d = rt.disposer(o);
    if d.disposed {
        rt.resolve_promise(p, Value::UNDEFINED)?;
        return Ok(Value::obj(p));
    }
    d.disposed = true;
    let st = rt.new_array(vec![Value::obj(o), Value::obj(p)]);
    async_step(rt, st)?;
    Ok(Value::obj(p))
}

fn async_step(rt: &mut Runtime, st: ObjId) -> Res<()> {
    let (Some(o), Some(p)) = (rt.heap.elem(st, 0).as_obj(), rt.heap.elem(st, 1).as_obj()) else { return Ok(()) };
    while let Some(v) = rt.dispose_step(o)? {
        match rt.promise_resolve(v) {
            Ok(q) => {
                let on_ok = Value::obj(rt.native_data("", 1, async_resume, 0, Value::obj(st)));
                let on_err = Value::obj(rt.native_data("", 1, async_resume, 1, Value::obj(st)));
                let dummy = rt.new_promise();
                rt.promise_then(q, Reaction { on_ok, on_err, cap: Cap::Promise(dummy) });
                return Ok(());
            }
            // Leer `constructor` de la promesa puede fallar, como en `await`.
            Err(e) => rt.disposal_failed(o, e)?,
        }
    }
    match rt.take_disposal_error(o) {
        Some(e) => rt.reject_promise(p, e),
        None => rt.resolve_promise(p, Value::UNDEFINED)?,
    }
    Ok(())
}

fn async_resume(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (failed, st) = rt.fn_data(&a);
    let Some(st) = st.as_obj() else { return Ok(Value::UNDEFINED) };
    if failed == 1
        && let Some(o) = rt.heap.elem(st, 0).as_obj()
    {
        let e = rt.arg(&a, 0);
        rt.disposal_failed(o, e)?;
    }
    async_step(rt, st)?;
    Ok(Value::UNDEFINED)
}

// ---- iteradores ----

fn iterator_dispose(rt: &mut Runtime, a: Args) -> Res<Value> {
    let ret = rt.get_method(a.this, atom::RETURN)?;
    if !ret.is_undefined() {
        rt.call(ret, a.this, &[])?;
    }
    Ok(Value::UNDEFINED)
}

fn async_iterator_dispose(rt: &mut Runtime, a: Args) -> Res<Value> {
    let p = rt.new_promise();
    match async_close(rt, a.this) {
        Ok(Some(q)) => {
            // Se descarta el valor con el que se resuelva `return()`.
            let on_ok = Value::obj(rt.native_data("", 1, discard, 0, Value::obj(p)));
            let dummy = rt.new_promise();
            let on_err = Value::obj(rt.native_data("", 1, discard, 1, Value::obj(p)));
            rt.promise_then(q, Reaction { on_ok, on_err, cap: Cap::Promise(dummy) });
        }
        Ok(None) => rt.resolve_promise(p, Value::UNDEFINED)?,
        Err(e) if e == Value::TERMINATE => return Err(e),
        Err(e) => rt.reject_promise(p, e),
    }
    Ok(Value::obj(p))
}

fn async_close(rt: &mut Runtime, it: Value) -> Res<Option<ObjId>> {
    let ret = rt.get_method(it, atom::RETURN)?;
    if ret.is_undefined() {
        return Ok(None);
    }
    let r = rt.call(ret, it, &[])?;
    rt.promise_resolve(r).map(Some)
}

fn discard(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (failed, p) = rt.fn_data(&a);
    if let Some(p) = p.as_obj() {
        if failed == 1 {
            let e = rt.arg(&a, 0);
            rt.reject_promise(p, e);
        } else {
            rt.resolve_promise(p, Value::UNDEFINED)?;
        }
    }
    Ok(Value::UNDEFINED)
}

// ---- SuppressedError ----

fn suppressed_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let nt = if a.new_target.is_empty() { Value::obj(a.callee) } else { a.new_target };
    let proto = rt.proto_from_ctor(nt, P::SuppressedError)?;
    let o = rt.new_obj_proto(proto, Kind::Error);
    let msg = rt.arg(&a, 2);
    if !msg.is_undefined() {
        let m = rt.to_string(msg)?;
        rt.def(o, atom::MESSAGE, m, A_WC);
    }
    let (error, suppressed) = (rt.arg(&a, 0), rt.arg(&a, 1));
    rt.def_suppressed(o, error, suppressed);
    // Como en V8, el propio constructor no sale en la pila.
    rt.hide_native();
    rt.capture_stack(o);
    Ok(Value::obj(o))
}

// ---- registro ----

/// Constructor global `name` con `proto` como prototipo.
fn global_class(rt: &mut Runtime, name: &str, len: u32, f: NativeFn, magic: i32, proto: ObjId) -> ObjId {
    let c = rt.native_data(name, len, f, magic, Value::UNDEFINED);
    rt.heap.obj_mut(c).flags |= oflags::CTOR;
    rt.heap.add_prop(c, atom::PROTOTYPE, 0, Value::obj(proto));
    rt.def(proto, atom::CONSTRUCTOR, Value::obj(c), A_WC);
    let k = rt.key(name);
    let g = rt.global;
    rt.def(g, k, Value::obj(c), A_WC);
    c
}

pub(crate) fn init(rt: &mut Runtime) {
    let ip = rt.proto(P::Iterator);
    rt.method_key(ip, sym::DISPOSE, "[Symbol.dispose]", 0, iterator_dispose);
    let aip = rt.proto(P::AsyncIterator);
    rt.method_key(aip, sym::ASYNC_DISPOSE, "[Symbol.asyncDispose]", 0, async_iterator_dispose);

    let (base, base_ctor) = (rt.proto(P::Error), rt.proto(P::ErrorCtor));
    let proto = rt.proto(P::SuppressedError);
    rt.heap.obj_mut(proto).proto = (Value::obj(base)).into();
    let c = global_class(rt, "SuppressedError", 3, suppressed_ctor, 0, proto);
    rt.heap.obj_mut(c).proto = (Value::obj(base_ctor)).into();
    let n = rt.str("SuppressedError");
    rt.def(proto, atom::NAME, n, A_WC);
    rt.def(proto, atom::MESSAGE, Value::str(sk(atom::EMPTY)), A_WC);

    for (brand, name, p) in [(STACK, "DisposableStack", P::DisposableStack), (ASYNC_STACK, "AsyncDisposableStack", P::AsyncDisposableStack)] {
        let proto = rt.proto(p);
        global_class(rt, name, 0, stack_ctor, brand.into(), proto);
        rt.getter_magic(proto, "disposed", disposed, brand.into());
        let methods: [(&str, u32, NativeFn); 4] = [("adopt", 2, adopt), ("defer", 1, defer), ("move", 0, move_), ("use", 1, use_)];
        for (m, len, f) in methods {
            rt.method_magic(proto, m, len, f, brand.into());
        }
        let (method, s, f): (&str, PropKey, NativeFn) =
            if brand == STACK { ("dispose", sym::DISPOSE, dispose) } else { ("disposeAsync", sym::ASYNC_DISPOSE, dispose_async) };
        let fv = rt.method(proto, method, 0, f);
        rt.def(proto, s, Value::obj(fv), A_WC);
        rt.tag(proto, name);
    }
}
