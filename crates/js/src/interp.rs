//! Maquina virtual: bucle de ejecucion, llamadas, excepciones y corrutinas.
//! Las llamadas entre funciones JS apilan marcos en el heap, no en la pila nativa.

use crate::builtins::iter::{GenStep, IT_VALUES};
use crate::bytecode::{DP_ENUM, DP_GET, DP_NAME, DP_PRIV, DP_RO, DP_SET, ERRORS, EVAL_SPREAD, Op, flags};
use crate::fast::Exit;
use crate::heap::*;
use crate::lexer::BinOp;
use crate::object::*;
use crate::ops::{num_mod, num_pow};
use crate::runtime::*;
use crate::value::*;
use std::cell::{Cell, OnceCell};
use std::rc::Rc;

/// Funcion que el codigo nativo llama muchas veces seguidas (callbacks de `map`, `forEach`,
/// `sort`...): se mira una vez si es de bytecode y admite el marco sencillo.
pub(crate) struct Callback {
    f: Value,
    simple: Option<(ObjId, Rc<FuncData>)>,
    /// Una funcion aplazada se compila en su primera llamada: entonces se mira otra vez.
    retry: bool,
}

impl Runtime {
    // ---- funciones ----
    pub(crate) fn code(&self, id: CodeId) -> Option<Rc<Code>> {
        self.heap.codes.items.get(id.0 as usize).cloned().flatten()
    }

    /// Crea el objeto funcion de un codigo compilado.
    pub(crate) fn make_closure(&mut self, code_id: CodeId, code: Rc<Code>, upvals: impl Into<Upvals>) -> ObjId {
        let upvals = upvals.into();
        let fl = code.flags;
        let proto = match (fl & flags::ASYNC != 0, fl & flags::GEN != 0) {
            (true, true) => P::AsyncGeneratorFn,
            (false, true) => P::GeneratorFn,
            (true, false) => P::AsyncFn,
            _ => P::Function,
        };
        let mut of = oflags::EXTENSIBLE | oflags::CALLABLE;
        if fl & flags::NO_CTOR == 0 {
            of |= oflags::CTOR;
        }
        let (length, name) = (code.length, code.name);
        self.heap.charge(upvals.len() * 8 + 64);
        // Sin capturas ni clase, los datos son los mismos para todos sus closures: se
        // comparten (un `home` posterior los copia, ver `Heap::func_own`).
        let data = if upvals.is_empty() && fl & flags::CLASS == 0 {
            self.shared_func_data(code_id, code)
        } else {
            Rc::new(FuncData { code, code_id, upvals, home: Cell::new(Value::UNDEFINED), class: OnceCell::new() })
        };
        let proto = Value::obj(self.proto(proto));
        let f = self.alloc(Object { proto: proto.into(), kind: Kind::Func(data), flags: of, ..Object::default() });
        // El objeto prototype se crea al primer acceso.
        let has_proto = fl & flags::CLASS == 0 && (fl & flags::NO_CTOR == 0 || fl & flags::GEN != 0);
        let (len, name) = (Value::int(length as i32), Value::str(name));
        if let Some(shape) = self.fn_shapes[has_proto as usize] {
            // Todas las funciones nacen con la misma forma: se asigna de una vez.
            let slots = self.heap.values(3);
            let ob = self.heap.obj_mut(f);
            ob.shape = shape;
            ob.slots = slots;
            ob.slots.extend_from_slice(&[len, name, Value::EMPTY][..2 + has_proto as usize]);
            return f;
        }
        self.heap.add_prop(f, atom::LENGTH, A_C, len);
        self.heap.add_prop(f, atom::NAME, A_C, name);
        if has_proto {
            self.heap.add_prop(f, atom::PROTOTYPE, A_W, Value::EMPTY);
        }
        self.fn_shapes[has_proto as usize] = Some(self.heap.obj(f).shape);
        f
    }

    /// Datos de una funcion sin capturas, de la cache si ya se crearon para el mismo codigo.
    #[inline(never)]
    pub(crate) fn shared_func_data(&mut self, code_id: CodeId, code: Rc<Code>) -> Rc<FuncData> {
        let fns = self.shared_fns.get_or_insert_with(|| Box::new([const { None }; SHARED_FNS]));
        let e = &mut fns[code_id.0 as usize % SHARED_FNS];
        match e {
            Some(d) if d.code_id == code_id && Rc::ptr_eq(&d.code, &code) => d.clone(),
            _ => e.insert(Rc::new(FuncData { code, code_id, upvals: Upvals::default(), home: Cell::new(Value::UNDEFINED), class: OnceCell::new() })).clone(),
        }
    }

    fn overflow(&mut self) -> Value {
        self.range_err("Maximum call stack size exceeded")
    }

    /// Apila un marco para la funcion de bytecode `func`, con sus argumentos en
    /// `args..args + argc`; lo que haya detras en la pila se descarta.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn push_frame(&mut self, func: ObjId, this: Value, args: usize, argc: usize, new_target: Value, dst: u32, fl: u8) -> Res<()> {
        let Some(d) = self.heap.func(func) else { return Err(self.type_err("not a function")) };
        let mut code = d.code.clone();
        if code.flags & flags::LAZY != 0 {
            self.compile_lazy(func)?;
            if let Some(d) = self.heap.func(func) {
                code = d.code.clone();
            }
        }
        if code.flags & flags::CLASS != 0 && new_target.is_empty() {
            let n = self.s(code.name).to_string();
            // El error es del realm de la clase.
            let prev = self.enter_fn_realm(func)?;
            let e = self.type_err(&format!("Class constructor {n} cannot be invoked without 'new'"));
            if let Some(p) = prev {
                self.restore_realm(p);
            }
            return Err(e);
        }
        // La ventana de registros empieza en los propios argumentos, que asi no se copian.
        let base = args;
        let nregs = code.nregs as usize;
        if self.frames.len() >= self.limits.call_depth || base + nregs > self.limits.stack_values {
            return Err(self.overflow());
        }
        // El marco corre en el realm de la funcion; `arguments` y el resto ya son de el.
        let (mut fl, mut prev) = (fl, 0);
        if let Some(p) = self.enter_fn_realm(func)? {
            fl |= F_REALM;
            prev = p;
        }
        let np = code.nparams as usize;
        let n = argc.min(np);
        if code.flags & (flags::HAS_REST | flags::HAS_ARGS) != 0 {
            let rest = if code.flags & flags::HAS_REST != 0 && argc > np { self.stack[args + np..args + argc].to_vec() } else { Vec::new() };
            let list = if code.flags & flags::HAS_ARGS != 0 { self.stack[args..args + argc].to_vec() } else { Vec::new() };
            self.stack.truncate(base + n);
            self.stack.resize(base + nregs, Value::UNDEFINED);
            if code.flags & flags::HAS_REST != 0 {
                let a = self.new_array(rest);
                self.stack[base + code.rest_reg as usize] = Value::obj(a);
            }
            if code.flags & flags::HAS_ARGS != 0 {
                let a = self.make_arguments(list, func, code.flags & (flags::STRICT | flags::ARROW | flags::NON_SIMPLE) != 0);
                self.stack[base + code.args_reg as usize] = Value::obj(a);
            }
        } else {
            self.stack.truncate(base + n);
            self.stack.resize(base + nregs, Value::UNDEFINED);
        }
        self.frames.push(Frame { pc: 0, base: base as u32, func, this, new_target, dst, flags: fl, co: None, realm: prev });
        Ok(())
    }

    fn make_arguments(&mut self, list: Vec<Value>, callee: ObjId, strict: bool) -> ObjId {
        let n = list.len();
        self.heap.charge(n * 8);
        let o = self.new_obj(P::Object, Kind::Arguments(Box::default()));
        *self.heap.obj_mut(o).elems_mut() = list;
        self.heap.add_prop(o, atom::LENGTH, A_WC, Value::number(n as f64));
        let values = Value::obj(self.proto(P::ArrayValues));
        self.heap.add_prop(o, sym::ITERATOR, A_WC, values);
        if strict {
            let t = Value::obj(self.proto(P::ThrowTypeError));
            let c = self.heap.alloc_cell(t, t);
            self.heap.add_prop(o, atom::CALLEE, A_ACC, Value::cell(c));
        } else {
            self.heap.add_prop(o, atom::CALLEE, A_WC, Value::obj(callee));
        }
        o
    }

    /// Prototipo para un objeto creado con `new`: `new_target.prototype` o el intrinseco.
    pub(crate) fn proto_from_ctor(&mut self, new_target: Value, default: P) -> Res<Value> {
        if let Some(nt) = new_target.as_obj() {
            // Lo habitual: una funcion con `prototype` propio de datos que es un objeto.
            let ob = self.heap.obj(nt);
            if matches!(ob.kind, Kind::Func(_))
                && let Some(slot) = if ob.shape == self.ctor_proto.0 { Some(self.ctor_proto.1) } else { self.ctor_proto_slot(ob.shape) }
            {
                let p = self.heap.obj(nt).slots[slot as usize];
                if p.is_object() {
                    return Ok(self.keep(p));
                }
            }
            let p = self.get_o(nt, atom::PROTOTYPE)?;
            if p.is_object() {
                return Ok(p);
            }
            if matches!(self.heap.obj(nt).kind, Kind::Proxy(_, h) if h.is_null()) {
                return Err(self.type_err("Cannot use a revoked proxy as a constructor"));
            }
            // Sin `prototype` propio, el intrinseco del realm de `new_target`.
            let realm = self.function_realm(nt)?;
            return Ok(Value::obj(self.intrinsic_in(realm, default)));
        }
        Ok(Value::obj(self.proto(default)))
    }

    /// Ranura del `prototype` de una forma de constructor, guardada para el siguiente `new`.
    /// Vale tambien para una de diccionario: es de un solo objeto y el `prototype` de una
    /// funcion no es configurable, asi que no cambia de ranura. Si fuera un accesor, la ranura
    /// no tiene un objeto y se lee por el camino general.
    #[inline(never)]
    pub(crate) fn ctor_proto_slot(&mut self, shape: ShapeId) -> Option<u32> {
        let (slot, _) = self.heap.lookup(shape, atom::PROTOTYPE)?;
        self.ctor_proto = (shape, slot);
        Some(slot)
    }

    pub(crate) fn callback(&self, f: Value) -> Callback {
        let simple = f.as_obj().and_then(|fo| match &self.heap.obj(fo).kind {
            Kind::Func(d) if d.code.flags & (flags::CLASS | flags::HAS_REST | flags::HAS_ARGS | flags::LAZY) == 0 => Some((fo, d.clone())),
            _ => None,
        });
        Callback { f, retry: simple.is_none() && f.as_obj().is_some_and(|fo| matches!(self.heap.obj(fo).kind, Kind::Func(_))), simple }
    }
    /// [`Self::call`] de un [`Callback`]: sin volver a mirar que funcion es.
    pub(crate) fn call_cb(&mut self, cb: &mut Callback, this: Value, args: &[Value]) -> Res<Value> {
        let Some((fo, d)) = &cb.simple else {
            let r = self.call(cb.f, this, args);
            if std::mem::take(&mut cb.retry) {
                cb.simple = self.callback(cb.f).simple;
            }
            return r;
        };
        if self.native_depth >= self.limits.native_depth {
            return Err(self.overflow());
        }
        self.tick()?;
        if self.stack.len() + args.len() + 2 > self.limits.stack_values {
            return Err(self.overflow());
        }
        self.native_depth += 1;
        let sp = self.stack.len();
        self.stack.push(cb.f);
        self.stack.push(this);
        self.stack.extend_from_slice(args);
        let stop = self.frames.len();
        let r = if self.push_simple::<false>(*fo, &d.code, this, sp + 2, args.len(), NO_DST, Value::EMPTY) {
            self.run(stop)
        } else {
            self.call_at(*fo, this, sp + 2, args.len(), Value::EMPTY)
        };
        self.stack.truncate(sp);
        self.native_depth -= 1;
        let r = r?;
        Ok(self.keep(r))
    }

    /// Ejecuta una funcion de la biblioteca anotandola en `natives` (para la pila). Llamar de una
    /// nativa al script no cuesta nada: la suya sigue apilada.
    #[inline(always)]
    pub(crate) fn run_native(&mut self, nf: NativeFn, a: Args) -> Res<Value> {
        self.natives.push(NativeAt { f: a.callee.0, depth: self.frames.len() as u32, this: a.this, ctor: !a.new_target.is_empty() });
        let r = nf(self, a);
        self.natives.pop();
        r
    }
    /// La nativa en curso no sale en la pila (`new Error`, `captureStackTrace`).
    pub(crate) fn hide_native(&mut self) {
        if let Some(n) = self.natives.last_mut() {
            n.f = u32::MAX;
        }
    }

    /// Llama a una funcion cualquiera desde codigo nativo.
    pub(crate) fn call(&mut self, f: Value, this: Value, args: &[Value]) -> Res<Value> {
        let Some(fo) = f.as_obj() else { return Err(self.not_fn(f)) };
        if self.heap.obj(fo).flags & oflags::CALLABLE == 0 {
            return Err(self.not_fn(f));
        }
        if self.native_depth >= self.limits.native_depth {
            return Err(self.overflow());
        }
        // Un bucle nativo que solo llama a funciones cortas tambien debe poder cortarse.
        self.tick()?;
        if self.stack.len() + args.len() + 2 > self.limits.stack_values {
            return Err(self.overflow());
        }
        self.native_depth += 1;
        let sp = self.stack.len();
        self.stack.push(f);
        self.stack.push(this);
        self.stack.extend_from_slice(args);
        let r = self.call_at(fo, this, sp + 2, args.len(), Value::EMPTY);
        self.stack.truncate(sp);
        self.native_depth -= 1;
        let r = r?;
        Ok(self.keep(r))
    }

    /// Llama o construye con los argumentos ya en la pila; devuelve el resultado.
    fn call_at(&mut self, fo: ObjId, this: Value, args: usize, argc: usize, new_target: Value) -> Res<Value> {
        match &self.heap.obj(fo).kind {
            // Lo habitual desde codigo nativo (callbacks de `sort`, `map`...): el marco sencillo.
            Kind::Func(d) if new_target.is_empty() && d.code.flags & (flags::CLASS | flags::HAS_REST | flags::HAS_ARGS | flags::LAZY) == 0 => {
                let stop = self.frames.len();
                let d = d.clone();
                if self.push_simple::<false>(fo, &d.code, this, args, argc, NO_DST, Value::EMPTY) {
                    drop(d);
                    return self.run(stop);
                }
                self.push_frame(fo, this, args, argc, new_target, NO_DST, 0)?;
                self.run(stop)
            }
            Kind::Func(d) => {
                let stop = self.frames.len();
                let mut this = this;
                let mut fl = 0;
                if !new_target.is_empty() {
                    fl = F_CONSTRUCT;
                    this = if d.code.flags & flags::DERIVED != 0 {
                        Value::EMPTY
                    } else {
                        let p = self.proto_from_ctor(new_target, P::Object)?;
                        Value::obj(self.new_obj_proto(p, Kind::Plain))
                    };
                }
                self.push_frame(fo, this, args, argc, new_target, NO_DST, fl)?;
                self.run(stop)
            }
            &Kind::Native(f, _) | &Kind::NativeData(f, _) => {
                let prev = self.enter_fn_realm(fo)?;
                let r = self.run_native(f, Args { this, base: args as u32, argc: argc as u32, new_target, callee: fo });
                if let Some(p) = prev {
                    self.restore_realm(p);
                }
                r
            }
            &Kind::HostFn(i) => {
                let prev = self.enter_fn_realm(fo)?;
                let r = self.call_host(i, fo, this, args, argc, new_target);
                if let Some(p) = prev {
                    self.restore_realm(p);
                }
                r
            }
            Kind::Bound(b) => {
                let (target, bthis, pre) = (b.0, b.1, b.2.clone());
                let mut all = pre;
                all.extend_from_slice(&self.stack[args..args + argc]);
                if new_target.is_empty() {
                    self.call(target, bthis, &all)
                } else {
                    let nt = if new_target == Value::obj(fo) { target } else { new_target };
                    self.construct(target, &all, nt)
                }
            }
            Kind::Proxy(..) => {
                let list = self.stack[args..args + argc].to_vec();
                self.proxy_call(fo, this, &list, new_target)
            }
            &Kind::Host(c, ..) => {
                let Some(f) = self.class_ref(c).and_then(|c| c.caller.clone()) else { return Err(self.type_err("not a function")) };
                let prev = self.enter_fn_realm(fo)?;
                let r = self.run_host(f, fo, this, args, argc, new_target);
                if let Some(p) = prev {
                    self.restore_realm(p);
                }
                r
            }
            _ => Err(self.type_err("not a function")),
        }
    }

    /// [[Construct]].
    pub(crate) fn construct(&mut self, f: Value, args: &[Value], new_target: Value) -> Res<Value> {
        let fo = match f.as_obj() {
            Some(o) if self.heap.obj(o).flags & oflags::CTOR != 0 => o,
            _ => {
                let s = self.show(f);
                return Err(self.type_err(&format!("{s} is not a constructor")));
            }
        };
        if self.native_depth >= self.limits.native_depth || self.stack.len() + args.len() + 2 > self.limits.stack_values {
            return Err(self.overflow());
        }
        self.native_depth += 1;
        let sp = self.stack.len();
        self.stack.push(f);
        self.stack.push(new_target);
        self.stack.extend_from_slice(args);
        let r = self.call_at(fo, Value::UNDEFINED, sp + 2, args.len(), new_target);
        self.stack.truncate(sp);
        self.native_depth -= 1;
        let r = r?;
        Ok(self.keep(r))
    }

    #[inline]
    pub(crate) fn arg(&self, a: &Args, i: usize) -> Value {
        if i < a.argc as usize { self.stack[a.base as usize + i] } else { Value::UNDEFINED }
    }
    pub(crate) fn args_vec(&self, a: &Args) -> Vec<Value> {
        self.stack[a.base as usize..(a.base + a.argc) as usize].to_vec()
    }

    // ---- excepciones ----
    /// Busca un manejador para `exc`. Ok(None): la ejecucion sigue en el marco superior.
    /// Ok(Some(v)): `run` debe devolver `v`. Err: la excepcion sale de `run`.
    fn unwind(&mut self, exc: Value, stop: usize) -> Result<Option<Value>, Value> {
        loop {
            let Some(f) = self.frames.last() else { return Err(exc) };
            if exc != Value::TERMINATE {
                let pc = f.pc.saturating_sub(1);
                let handler = self.heap.func(f.func).and_then(|d| d.code.handlers().iter().find(|h| h.start <= pc && pc < h.end));
                if let Some(h) = handler {
                    let (target, reg) = (h.target, f.base as usize + h.reg as usize);
                    self.fit_stack();
                    self.stack[reg] = exc;
                    if let Some(f) = self.frames.last_mut() {
                        f.pc = target;
                    }
                    return Ok(None);
                }
            }
            let Some(f) = self.pop_frame() else { return Err(exc) };
            self.stack.truncate(f.base as usize);
            if let Some(co) = f.co
                && exc != Value::TERMINATE
                && let Kind::Gen(g) = &mut self.heap.obj_mut(co).kind
                && g.kind == CoKind::Async
            {
                // Una funcion async rechaza su promesa en vez de propagar.
                g.state = GenState::Done;
                let p = g.promise;
                if let Some(po) = p.as_obj() {
                    self.reject_promise(po, exc);
                }
                let v = if f.flags & F_RESUMED != 0 { Value::UNDEFINED } else { p };
                if self.frames.len() == stop {
                    return Ok(Some(v));
                }
                self.finish_frame(&f, v, stop);
                return Ok(None);
            }
            if self.frames.len() == stop {
                return Err(exc);
            }
        }
    }

    // ---- corrutinas ----
    /// Guarda el marco superior en su corrutina y lo retira.
    fn suspend(&mut self, pc: u32) -> Option<Frame> {
        let f = self.pop_frame()?;
        let base = f.base as usize;
        if let Some(co) = f.co {
            self.heap.dirty(co);
        }
        if let Some(co) = f.co
            && let Kind::Gen(g) = &mut self.heap.objs.items[co.0 as usize].kind
        {
            g.regs.clear();
            g.regs.extend_from_slice(&self.stack[base..]);
            g.pc = pc;
            g.state = GenState::Suspended;
        }
        self.stack.truncate(base);
        Some(f)
    }

    /// Reanuda una corrutina suspendida. modo: 0 next, 1 throw, 2 return.
    pub(crate) fn resume(&mut self, co: ObjId, mode: u8, v: Value) -> Res<Value> {
        let Kind::Gen(g) = &mut self.heap.obj_mut(co).kind else { return Err(self.type_err("not a generator")) };
        let regs = std::mem::take(&mut g.regs);
        let (pc, func, this, nt) = (g.pc, g.func, g.this, g.new_target);
        g.state = GenState::Running;
        g.awaiting = false;
        let Kind::Func(d) = &self.heap.obj(func).kind else { return Err(self.type_err("not a generator")) };
        let code = d.code.clone();
        if self.native_depth >= self.limits.native_depth || self.stack.len() + regs.len() > self.limits.stack_values {
            if let Kind::Gen(g) = &mut self.heap.obj_mut(co).kind {
                g.state = GenState::Done;
            }
            return Err(self.overflow());
        }
        let realm = match self.enter_fn_realm(func) {
            Ok(r) => r,
            Err(e) => {
                if let Kind::Gen(g) = &mut self.heap.obj_mut(co).kind {
                    g.state = GenState::Done;
                }
                return Err(e);
            }
        };
        let stop = self.frames.len();
        let base = self.stack.len();
        self.stack.extend_from_slice(&regs);
        if let Kind::Gen(g) = &mut self.heap.obj_mut(co).kind {
            g.regs = regs;
        }
        let mut pc = pc;
        let mut throw = false;
        let at = |i: u32| code.ops.get(i as usize).copied();
        match at(pc.wrapping_sub(1)) {
            Some(Op::Yield(d, _)) => {
                self.stack[base + d as usize] = v;
                match mode {
                    0 => {
                        if let Some(Op::Target(t)) = at(pc) {
                            pc = t;
                        }
                    }
                    1 => {
                        pc += 1;
                        throw = true;
                    }
                    _ => pc += 1,
                }
            }
            Some(Op::DelegateYield(r)) => {
                self.stack[base + r as usize + 2] = v;
                self.stack[base + r as usize + 3] = Value::int(mode as i32);
            }
            Some(Op::Await(d, _)) => {
                if mode == 1 {
                    throw = true;
                } else {
                    self.stack[base + d as usize] = v;
                }
            }
            _ => {}
        }
        let fl = if realm.is_some() { F_RESUMED | F_REALM } else { F_RESUMED };
        self.frames.push(Frame { pc, base: base as u32, func, this, new_target: nt, dst: NO_DST, flags: fl, co: Some(co), realm: realm.unwrap_or(0) });
        self.native_depth += 1;
        let r = if throw {
            match self.unwind(v, stop) {
                Ok(None) => self.run(stop),
                Ok(Some(v)) => Ok(v),
                Err(e) => Err(e),
            }
        } else {
            self.run(stop)
        };
        self.native_depth -= 1;
        match r {
            Ok(v) => Ok(self.keep(v)),
            Err(e) => Err(self.keep(e)),
        }
    }

    fn gen_state(&self, co: ObjId) -> Option<(CoKind, GenState)> {
        match &self.heap.obj(co).kind {
            Kind::Gen(g) => Some((g.kind, g.state)),
            _ => None,
        }
    }

    // ---- bucle principal ----
    /// Ejecuta hasta que la pila de marcos vuelve a tener `stop` elementos.
    pub(crate) fn run(&mut self, stop: usize) -> Res<Value> {
        self.runs += 1;
        if self.prof.is_some() {
            self.prof_host_charge_at(stop);
        }
        let tmp_base = self.tmp.len();
        'frames: loop {
            match self.run_fast(stop, tmp_base) {
                Exit::Done(v) => return Ok(v),
                Exit::Throw(e) => match self.unwind(e, stop) {
                    Ok(None) => continue,
                    Ok(Some(v)) => return Ok(v),
                    Err(e) => return Err(e),
                },
                Exit::Slow => {}
            }
            // Una sola instruccion por el camino general y vuelta al rapido.
            let fi = self.frames.len() - 1;
            let base = self.frames[fi].base as usize;
            let mut pc = self.frames[fi].pc as usize;
            let func = self.frames[fi].func;
            let Some(data) = self.heap.func(func).cloned() else { return Err(self.type_err("bad frame")) };
            let (code, ups) = (&data.code, &data.upvals);
            let strict = code.flags & flags::STRICT != 0;
            let ops = &code.ops[..];

            macro_rules! reg {
                ($r:expr) => {
                    self.stack[base + $r as usize]
                };
            }
            macro_rules! sync {
                () => {
                    self.frames[fi].pc = pc as u32
                };
            }

            let mut done = false;
            let exc: Value = 'exec: loop {
                if std::mem::replace(&mut done, true) {
                    self.frames[fi].pc = pc as u32;
                    continue 'frames;
                }
                macro_rules! target {
                    () => {{
                        let Op::Target(t) = ops[pc] else { break 'exec self.type_err("bad bytecode") };
                        t
                    }};
                }
                macro_rules! tri {
                    ($e:expr) => {
                        match $e {
                            Ok(v) => v,
                            Err(e) => break 'exec e,
                        }
                    };
                }
                macro_rules! throw {
                    ($e:expr) => {{
                        sync!();
                        let e = $e;
                        break 'exec e;
                    }};
                }
                // Operacion aritmetica: camino rapido para dos Number.
                macro_rules! arith {
                    ($d:expr, $a:expr, $b:expr, $op:expr, |$x:ident, $y:ident| $fast:expr) => {{
                        let (a, b) = (reg!($a), reg!($b));
                        reg!($d) = match (a.as_number(), b.as_number()) {
                            (Some($x), Some($y)) => Value::number($fast),
                            _ => {
                                sync!();
                                tri!(self.arith($op, a, b))
                            }
                        };
                    }};
                }
                macro_rules! imm {
                    ($d:expr, $a:expr, $i:expr, $op:expr) => {{
                        sync!();
                        reg!($d) = tri!(self.arith($op, reg!($a), Value::int($i as i32)));
                    }};
                }
                macro_rules! int_op {
                    ($d:expr, $a:expr, $b:expr, $op:expr, |$x:ident, $y:ident| $fast:expr) => {{
                        let (a, b) = (reg!($a), reg!($b));
                        reg!($d) = match (a.as_number(), b.as_number()) {
                            (Some(p), Some(q)) => {
                                let ($x, $y) = (crate::numconv::to_int32(p), crate::numconv::to_int32(q));
                                Value::number(($fast) as f64)
                            }
                            _ => {
                                sync!();
                                tri!(self.arith($op, a, b))
                            }
                        };
                    }};
                }
                // Comparacion relacional: devuelve bool.
                macro_rules! rel {
                    ($a:expr, $b:expr, $op:expr, |$x:ident, $y:ident| $fast:expr) => {{
                        let (a, b) = (reg!($a), reg!($b));
                        match (a.as_number(), b.as_number()) {
                            (Some($x), Some($y)) => $fast,
                            _ => {
                                sync!();
                                tri!(self.relational($op, a, b))
                            }
                        }
                    }};
                }
                macro_rules! seq {
                    ($a:expr, $b:expr) => {{
                        let (a, b) = (reg!($a), reg!($b));
                        match (a.as_number(), b.as_number()) {
                            (Some(x), Some(y)) => x == y,
                            _ => a == b && !a.is_number() || self.strict_eq(a, b),
                        }
                    }};
                }
                // Salto condicional; hacia atras cierra un bucle.
                macro_rules! goto {
                    ($t:expr) => {{
                        let from = pc;
                        pc = $t as usize;
                        if pc < from {
                            self.ticks -= 1;
                            if self.ticks == 0 {
                                sync!();
                                tri!(self.check_interrupt());
                            }
                            safepoint!();
                        }
                    }};
                }
                macro_rules! jump_if {
                    ($c:expr) => {{
                        let t = target!();
                        if $c { goto!(t) } else { pc += 1 }
                    }};
                }
                macro_rules! rel_i {
                    ($a:expr, $i:expr, $op:expr) => {{
                        sync!();
                        tri!(self.relational($op, reg!($a), Value::int($i as i32)))
                    }};
                }
                // Punto seguro: aqui no hay valores vivos fuera de los registros.
                macro_rules! safepoint {
                    () => {{
                        self.tmp.truncate(tmp_base);
                        if self.heap.gc_pending {
                            sync!();
                            self.gc();
                            if !self.heap.fits(0) {
                                throw!(self.oom());
                            }
                        }
                    }};
                }
                // Devuelve `v` desde el marco actual.
                macro_rules! ret {
                    ($v:expr) => {{
                        let v: Value = $v;
                        if self.frames.len() == stop {
                            return Ok(v);
                        }
                        continue 'frames;
                    }};
                }

                let op = ops[pc];
                pc += 1;
                match op {
                    Op::Target(_) | Op::Nop => {}
                    Op::LoadUndef(d) => reg!(d) = Value::UNDEFINED,
                    Op::LoadNull(d) => reg!(d) = Value::NULL,
                    Op::LoadBool(d, b) => reg!(d) = Value::boolean(b),
                    Op::LoadEmpty(d) => reg!(d) = Value::EMPTY,
                    Op::LoadInt(d, i) => reg!(d) = Value::int(i),
                    Op::LoadConst(d, c) => reg!(d) = code.consts.consts[c as usize],
                    Op::Move(d, s) => reg!(d) = reg!(s),
                    Op::NewCell(r) => {
                        let c = self.heap.alloc_cell(reg!(r), Value::UNDEFINED);
                        reg!(r) = Value::cell(c);
                    }
                    Op::CopyCell(r) => {
                        if let Some(c) = reg!(r).as_cell() {
                            let v = self.heap.cell(c);
                            let n = self.heap.alloc_cell(v, Value::UNDEFINED);
                            reg!(r) = Value::cell(n);
                        }
                    }
                    Op::GetCell(d, r) => {
                        if let Some(c) = reg!(r).as_cell() {
                            reg!(d) = self.heap.cell(c);
                        }
                    }
                    Op::SetCell(r, s) => {
                        if let Some(c) = reg!(r).as_cell() {
                            let v = reg!(s);
                            self.heap.set_cell(c, v);
                        }
                    }
                    Op::GetUp(d, i) => {
                        if let Some(c) = ups[i as usize].as_cell() {
                            reg!(d) = self.heap.cell(c);
                        }
                    }
                    Op::SetUp(i, s) => {
                        if let Some(c) = ups[i as usize].as_cell() {
                            let v = reg!(s);
                            self.heap.set_cell(c, v);
                        }
                    }
                    Op::GetCellChk(d, r, k) => {
                        let v = reg!(r).as_cell().map_or(Value::EMPTY, |c| self.heap.cell(c));
                        if v.is_empty() {
                            throw!(self.uninit_err(code.keys[k as usize]));
                        }
                        reg!(d) = v;
                    }
                    Op::GetUpChk(d, i, k) => {
                        let v = ups[i as usize].as_cell().map_or(Value::EMPTY, |c| self.heap.cell(c));
                        if v.is_empty() {
                            throw!(self.uninit_err(code.keys[k as usize]));
                        }
                        reg!(d) = v;
                    }
                    Op::CheckInit(r, k) => {
                        if reg!(r).is_empty() {
                            throw!(self.uninit_err(code.keys[k as usize]));
                        }
                    }
                    Op::ThrowUninit(k) => throw!(self.uninit_err(code.keys[k as usize])),
                    Op::ThrowConst => throw!(self.type_err("Assignment to constant variable.")),
                    Op::GetGlobal(d, k) => {
                        sync!();
                        reg!(d) = tri!(self.get_global(sk(code.keys[k as usize]), false));
                    }
                    Op::TypeofGlobal(d, k) => {
                        sync!();
                        reg!(d) = tri!(self.get_global(sk(code.keys[k as usize]), true));
                    }
                    Op::SetGlobal(s, k) => {
                        sync!();
                        tri!(self.set_global(code.keys[k as usize], reg!(s), strict));
                    }
                    Op::InitGlobal(s, c) => {
                        if let Some(id) = code.consts.consts[c as usize].as_str() {
                            let v = reg!(s);
                            if let Some(&i) = self.lex.get(&id) {
                                self.lex_vals[i as usize].0 = v;
                            }
                        }
                    }
                    Op::DelGlobal(d, c) => {
                        sync!();
                        let Some(id) = code.consts.consts[c as usize].as_str() else { continue };
                        reg!(d) = if self.lex.contains_key(&id) {
                            Value::FALSE
                        } else {
                            let g = self.global;
                            Value::boolean(tri!(self.delete(g, PropKey::Str(id))))
                        };
                    }
                    Op::DeclareGlobals => {
                        sync!();
                        tri!(self.declare_globals(&code.consts));
                    }
                    Op::DefGlobalFunc(s, c) => {
                        sync!();
                        let Some(id) = code.consts.consts[c as usize].as_str() else { continue };
                        let (g, v) = (self.global, reg!(s));
                        let key = PropKey::Str(id);
                        let attrs = if code.consts.eval { A_WEC } else { A_W | A_E };
                        let existing = tri!(self.get_own(g, key));
                        let d = match existing {
                            Some(e) if e.attrs & A_C == 0 => Desc { value: v, get: Value::UNDEFINED, set: Value::UNDEFINED, attrs: 0, has: H_VALUE },
                            _ => Desc::data(v, attrs),
                        };
                        tri!(self.define_or_throw(g, key, d));
                    }
                    Op::GlobalThis(d) => reg!(d) = Value::obj(self.global),
                    Op::Callee(d) => reg!(d) = Value::obj(func),
                    Op::NewTarget(d) => {
                        let nt = self.frames[fi].new_target;
                        reg!(d) = if nt.is_empty() { Value::UNDEFINED } else { nt };
                    }
                    Op::Home(d) => {
                        reg!(d) = match &self.heap.obj(func).kind {
                            Kind::Func(f) => f.home.get(),
                            _ => Value::UNDEFINED,
                        };
                    }
                    Op::CoerceThis(d) => {
                        let t = self.frames[fi].this;
                        reg!(d) = if strict || t.is_object() {
                            t
                        } else if t.is_nullish() || t.is_empty() {
                            Value::obj(self.global)
                        } else {
                            Value::obj(tri!(self.to_object(t)))
                        };
                    }
                    Op::MapArgs(r) => {
                        let Some(o) = reg!(r).as_obj() else { continue };
                        let n = (code.nparams as usize).min(self.heap.obj(o).elems().len());
                        let cells: Vec<Value> = (0..n).map(|i| self.stack[base + i]).collect();
                        if let Kind::Arguments(m) = &mut self.heap.obj_mut(o).kind {
                            m.map = cells;
                        }
                    }

                    Op::Add(d, a, b) => {
                        let (x, y) = (reg!(a), reg!(b));
                        reg!(d) = match (x.as_number(), y.as_number()) {
                            (Some(p), Some(q)) => Value::number(p + q),
                            _ => {
                                sync!();
                                if let (Some(p), Some(q)) = (x.as_str(), y.as_str()) { tri!(self.concat(p, q)) } else { tri!(self.add_slow(x, y)) }
                            }
                        };
                    }
                    Op::Sub(d, a, b) => arith!(d, a, b, BinOp::Sub, |x, y| x - y),
                    Op::Mul(d, a, b) => arith!(d, a, b, BinOp::Mul, |x, y| x * y),
                    Op::Div(d, a, b) => arith!(d, a, b, BinOp::Div, |x, y| x / y),
                    Op::Mod(d, a, b) => arith!(d, a, b, BinOp::Mod, |x, y| num_mod(x, y)),
                    Op::Exp(d, a, b) => arith!(d, a, b, BinOp::Exp, |x, y| num_pow(x, y)),
                    Op::Shl(d, a, b) => int_op!(d, a, b, BinOp::Shl, |x, y| x.wrapping_shl(y as u32 & 31)),
                    Op::Shr(d, a, b) => int_op!(d, a, b, BinOp::Shr, |x, y| x >> (y as u32 & 31)),
                    Op::UShr(d, a, b) => int_op!(d, a, b, BinOp::UShr, |x, y| (x as u32) >> (y as u32 & 31)),
                    Op::BitAnd(d, a, b) => int_op!(d, a, b, BinOp::BitAnd, |x, y| x & y),
                    Op::BitOr(d, a, b) => int_op!(d, a, b, BinOp::BitOr, |x, y| x | y),
                    Op::BitXor(d, a, b) => int_op!(d, a, b, BinOp::BitXor, |x, y| x ^ y),
                    Op::Lt(d, a, b) => reg!(d) = Value::boolean(rel!(a, b, BinOp::Lt, |x, y| x < y)),
                    Op::Gt(d, a, b) => reg!(d) = Value::boolean(rel!(a, b, BinOp::Gt, |x, y| x > y)),
                    Op::Le(d, a, b) => reg!(d) = Value::boolean(rel!(a, b, BinOp::Le, |x, y| x <= y)),
                    Op::Ge(d, a, b) => reg!(d) = Value::boolean(rel!(a, b, BinOp::Ge, |x, y| x >= y)),
                    Op::Eq(d, a, b) | Op::Ne(d, a, b) => {
                        let (x, y) = (reg!(a), reg!(b));
                        let r = match (x.as_number(), y.as_number()) {
                            (Some(p), Some(q)) => p == q,
                            _ => {
                                sync!();
                                tri!(self.loose_eq(x, y))
                            }
                        };
                        reg!(d) = Value::boolean(r == matches!(op, Op::Eq(..)));
                    }
                    Op::SEq(d, a, b) => reg!(d) = Value::boolean(seq!(a, b)),
                    Op::SNe(d, a, b) => reg!(d) = Value::boolean(!seq!(a, b)),
                    Op::In(d, a, b) => {
                        sync!();
                        let Some(o) = reg!(b).as_obj() else { throw!(self.type_err("Cannot use 'in' operator to search for a key in a non-object")) };
                        let k = tri!(self.to_key(reg!(a)));
                        reg!(d) = Value::boolean(tri!(self.has(o, k)));
                    }
                    Op::InstanceOf(d, a, b) => {
                        sync!();
                        reg!(d) = Value::boolean(tri!(self.instance_of(reg!(a), reg!(b))));
                    }
                    Op::AddI(d, a, i) => {
                        let x = reg!(a);
                        reg!(d) = match x.as_number() {
                            Some(p) => Value::number(p + i as f64),
                            None => {
                                sync!();
                                tri!(self.add_slow(x, Value::int(i as i32)))
                            }
                        };
                    }
                    Op::SubI(d, a, i) => {
                        let x = reg!(a);
                        reg!(d) = match x.as_number() {
                            Some(p) => Value::number(p - i as f64),
                            None => {
                                sync!();
                                tri!(self.arith(BinOp::Sub, x, Value::int(i as i32)))
                            }
                        };
                    }
                    Op::MulI(d, a, i) => imm!(d, a, i, BinOp::Mul),
                    Op::ModI(d, a, i) => imm!(d, a, i, BinOp::Mod),
                    Op::AndI(d, a, i) => imm!(d, a, i, BinOp::BitAnd),
                    Op::OrI(d, a, i) => imm!(d, a, i, BinOp::BitOr),
                    Op::ShlI(d, a, i) => imm!(d, a, i, BinOp::Shl),
                    Op::ShrI(d, a, i) => imm!(d, a, i, BinOp::Shr),
                    Op::UShrI(d, a, i) => imm!(d, a, i, BinOp::UShr),
                    Op::Neg(d, a) => {
                        let x = reg!(a);
                        reg!(d) = match x.as_number() {
                            Some(p) => Value::number(-p),
                            None => {
                                sync!();
                                tri!(self.negate(x))
                            }
                        };
                    }
                    Op::Plus(d, a) => {
                        let x = reg!(a);
                        if !x.is_number() {
                            sync!();
                            reg!(d) = Value::number(tri!(self.to_number(x)));
                        } else {
                            reg!(d) = x;
                        }
                    }
                    Op::Not(d, a) => reg!(d) = Value::boolean(!self.truthy(reg!(a))),
                    Op::BitNot(d, a) => {
                        let x = reg!(a);
                        reg!(d) = match x.as_number() {
                            Some(p) => Value::int(!crate::numconv::to_int32(p)),
                            None => {
                                sync!();
                                tri!(self.bit_not(x))
                            }
                        };
                    }
                    Op::TypeOf(d, a) => reg!(d) = Value::str(sk(self.heap.typeof_key(reg!(a)))),
                    Op::Inc(d, a) | Op::Dec(d, a) => {
                        let x = reg!(a);
                        let delta = if matches!(op, Op::Inc(..)) { 1 } else { -1 };
                        reg!(d) = match x.as_number() {
                            Some(p) => Value::number(p + delta as f64),
                            None => {
                                sync!();
                                tri!(self.inc(x, delta))
                            }
                        };
                    }
                    Op::ToNumeric(d, a) => {
                        let x = reg!(a);
                        if x.is_number() {
                            reg!(d) = x;
                        } else {
                            sync!();
                            reg!(d) = tri!(self.to_numeric(x));
                        }
                    }
                    Op::ToStr(d, a) => {
                        let x = reg!(a);
                        if x.is_string() {
                            reg!(d) = x;
                        } else {
                            sync!();
                            reg!(d) = tri!(self.to_string(x));
                        }
                    }
                    Op::ToKey(d, a) => {
                        let x = reg!(a);
                        if x.is_number() || x.is_string() || x.is_symbol() {
                            reg!(d) = x;
                        } else {
                            sync!();
                            let k = tri!(self.to_key(x));
                            reg!(d) = self.key_value(k);
                        }
                    }
                    Op::ToKeyOf(d, a, o) => {
                        sync!();
                        let x = reg!(a);
                        if reg!(o).is_nullish() {
                            let (bs, ks) = (self.show(reg!(o)), self.show_key(x));
                            throw!(self.type_err(&format!("Cannot read properties of {bs} (reading {ks})")));
                        }
                        if x.is_number() || x.is_string() || x.is_symbol() {
                            reg!(d) = x;
                        } else {
                            let k = tri!(self.to_key(x));
                            reg!(d) = self.key_value(k);
                        }
                    }
                    Op::Concat(d, first, n) => {
                        sync!();
                        safepoint!();
                        let mut acc = reg!(first);
                        for i in 1..n {
                            let (Some(x), Some(y)) = (acc.as_str(), reg!(first + i).as_str()) else { continue };
                            acc = tri!(self.concat(x, y));
                        }
                        reg!(d) = acc;
                    }

                    Op::Jump(t) => pc = t as usize,
                    Op::Loop(t) => {
                        pc = t as usize;
                        self.ticks -= 1;
                        if self.ticks == 0 {
                            sync!();
                            tri!(self.check_interrupt());
                        }
                        safepoint!();
                    }
                    Op::JTrue(r, t) => {
                        if self.truthy(reg!(r)) {
                            goto!(t);
                        }
                    }
                    Op::JFalse(r, t) => {
                        if !self.truthy(reg!(r)) {
                            goto!(t);
                        }
                    }
                    Op::JNullish(r, t) => {
                        let v = reg!(r);
                        if v.is_nullish() || v.as_obj().is_some_and(|o| self.heap.obj(o).flags & oflags::HTMLDDA != 0) {
                            goto!(t);
                        }
                    }
                    Op::JNotNullish(r, t) => {
                        if !reg!(r).is_nullish() {
                            goto!(t);
                        }
                    }
                    Op::JNotUndef(r, t) => {
                        if !reg!(r).is_undefined() {
                            goto!(t);
                        }
                    }
                    Op::JEmpty(r, t) => {
                        if reg!(r).is_empty() {
                            goto!(t);
                        }
                    }
                    Op::JKindNe(r, k) => jump_if!(reg!(r) != Value::int(k as i32)),
                    Op::JLt(a, b) => jump_if!(rel!(a, b, BinOp::Lt, |x, y| x < y)),
                    Op::JLe(a, b) => jump_if!(rel!(a, b, BinOp::Le, |x, y| x <= y)),
                    Op::JGt(a, b) => jump_if!(rel!(a, b, BinOp::Gt, |x, y| x > y)),
                    Op::JGe(a, b) => jump_if!(rel!(a, b, BinOp::Ge, |x, y| x >= y)),
                    Op::JNLt(a, b) => jump_if!(!rel!(a, b, BinOp::Lt, |x, y| x < y)),
                    Op::JNLe(a, b) => jump_if!(!rel!(a, b, BinOp::Le, |x, y| x <= y)),
                    Op::JNGt(a, b) => jump_if!(!rel!(a, b, BinOp::Gt, |x, y| x > y)),
                    Op::JNGe(a, b) => jump_if!(!rel!(a, b, BinOp::Ge, |x, y| x >= y)),
                    Op::JSEq(a, b) => jump_if!(seq!(a, b)),
                    Op::JSNe(a, b) => jump_if!(!seq!(a, b)),
                    Op::JEq(a, b) | Op::JNe(a, b) => {
                        sync!();
                        let r = tri!(self.loose_eq(reg!(a), reg!(b)));
                        jump_if!(r == matches!(op, Op::JEq(..)))
                    }
                    Op::JLtI(a, i) => jump_if!(rel_i!(a, i, BinOp::Lt)),
                    Op::JLeI(a, i) => jump_if!(rel_i!(a, i, BinOp::Le)),
                    Op::JGtI(a, i) => jump_if!(rel_i!(a, i, BinOp::Gt)),
                    Op::JGeI(a, i) => jump_if!(rel_i!(a, i, BinOp::Ge)),
                    Op::JNLtI(a, i) => jump_if!(!rel_i!(a, i, BinOp::Lt)),
                    Op::JNLeI(a, i) => jump_if!(!rel_i!(a, i, BinOp::Le)),
                    Op::JNGtI(a, i) => jump_if!(!rel_i!(a, i, BinOp::Gt)),
                    Op::JNGeI(a, i) => jump_if!(!rel_i!(a, i, BinOp::Ge)),
                    Op::JSEqI(a, i) => jump_if!(reg!(a).as_number() == Some(i as f64)),
                    Op::JSNeI(a, i) => jump_if!(reg!(a).as_number() != Some(i as f64)),

                    Op::GetField(d, o, k) | Op::GetLength(d, o, k) => {
                        let (v, key) = (reg!(o), code.keys[k as usize]);
                        if let Some(ob) = v.as_obj()
                            && let Some(r) = self.get_fast(ob, key)
                        {
                            reg!(d) = r;
                        } else {
                            sync!();
                            reg!(d) = tri!(self.get_v(v, key));
                        }
                    }
                    Op::GetMethod(d, o, k) => {
                        sync!();
                        let v = reg!(o);
                        reg!(d + 1) = v;
                        reg!(d) = tri!(self.get_v(v, code.keys[k as usize]));
                    }
                    Op::SetField(o, k, s) => {
                        let (b, key, v) = (reg!(o), code.keys[k as usize], reg!(s));
                        if let Some(ob) = b.as_obj()
                            && self.set_fast(ob, key, v)
                        {
                        } else {
                            sync!();
                            tri!(self.set_v(b, key, v, strict));
                        }
                    }
                    Op::GetElem(d, o, k) => {
                        sync!();
                        reg!(d) = tri!(self.get_index_v(reg!(o), reg!(k)));
                    }
                    Op::SetElem(o, k, s) => {
                        sync!();
                        tri!(self.set_index_v(reg!(o), reg!(k), reg!(s), strict));
                    }
                    Op::Delete(d, o, k) => {
                        sync!();
                        let b = reg!(o);
                        if b.is_nullish() {
                            throw!(self.type_err("Cannot convert undefined or null to object"));
                        }
                        let key = tri!(self.to_key(reg!(k)));
                        let ob = tri!(self.to_object(b));
                        let r = tri!(self.delete(ob, key));
                        if !r && strict {
                            let kv = self.key_value(key);
                            let ks = self.show(kv);
                            throw!(self.type_err(&format!("Cannot delete property {ks}")));
                        }
                        reg!(d) = Value::boolean(r);
                    }
                    Op::GetPriv(d, o, k) => {
                        sync!();
                        reg!(d) = tri!(self.priv_get(reg!(o), reg!(k)));
                    }
                    Op::SetPriv(o, k, s) => {
                        sync!();
                        tri!(self.priv_set(reg!(o), reg!(k), reg!(s)));
                    }
                    Op::HasPriv(d, o, k) => {
                        sync!();
                        let Some(ob) = reg!(o).as_obj() else {
                            throw!(self.type_err("Cannot use 'in' operator to search for a private field in a non-object"))
                        };
                        let key = tri!(self.to_key(reg!(k)));
                        reg!(d) = Value::boolean(!matches!(self.own(ob, key), Own::None));
                    }
                    Op::SuperBase(p) => {
                        sync!();
                        reg!(p) = tri!(self.super_base(reg!(p))).map_or(Value::NULL, Value::obj);
                    }
                    Op::GetSuper(d, k, p) => {
                        sync!();
                        let (proto, this) = (reg!(p).as_obj(), reg!(p + 1));
                        let key = tri!(self.to_key(reg!(k)));
                        reg!(d) = match proto {
                            Some(po) => tri!(self.get(po, key, this)),
                            None => tri!(self.get_v(Value::NULL, key)),
                        };
                    }
                    Op::SetSuper(k, s, p) => {
                        sync!();
                        let (proto, this, v) = (reg!(p).as_obj(), reg!(p + 1), reg!(s));
                        let key = tri!(self.to_key(reg!(k)));
                        let ok = match proto {
                            Some(po) => tri!(self.set(po, key, v, this)),
                            None => false,
                        };
                        if !ok && strict {
                            throw!(self.readonly_err(key));
                        }
                    }
                    Op::DefField(o, k, s) => {
                        sync!();
                        let (Some(ob), key, v) = (reg!(o).as_obj(), code.keys[k as usize], reg!(s)) else { continue };
                        tri!(self.create_data(ob, key, v));
                    }
                    Op::DefProp(o, k, s) => {
                        sync!();
                        let fl = target!();
                        pc += 1;
                        tri!(self.def_prop(reg!(o), reg!(k), reg!(s), fl));
                    }
                    Op::SetProto(o, s) => {
                        let v = reg!(s);
                        if let Some(ob) = reg!(o).as_obj()
                            && (v.is_object() || v.is_null())
                        {
                            sync!();
                            tri!(self.set_proto(ob, v));
                        }
                    }
                    Op::CopyProps(o, s) => {
                        sync!();
                        let Some(dst) = reg!(o).as_obj() else { continue };
                        tri!(self.copy_props(dst, reg!(s), &[]));
                    }
                    Op::ObjRest(d, s, first) => {
                        sync!();
                        let n = target!() as usize;
                        pc += 1;
                        let mut excluded = Vec::with_capacity(n);
                        for i in 0..n {
                            excluded.push(tri!(self.to_key(reg!(first as usize + i))));
                        }
                        let o = self.new_object();
                        reg!(d) = Value::obj(o);
                        tri!(self.copy_props(o, reg!(s), &excluded));
                    }
                    Op::NewObj(d, _) => {
                        safepoint!();
                        reg!(d) = Value::obj(self.new_object());
                    }
                    Op::NewArr(d, n) => {
                        safepoint!();
                        let a = self.new_array_for(n as usize);
                        reg!(d) = Value::obj(a);
                    }
                    Op::ArrPush(a, s) => {
                        let (Some(arr), v) = (reg!(a).as_obj(), reg!(s)) else { continue };
                        tri!(self.array_push(arr, v));
                    }
                    Op::ArrHole(a) => {
                        let Some(arr) = reg!(a).as_obj() else { continue };
                        tri!(self.array_push(arr, Value::EMPTY));
                    }
                    Op::ArrSpread(a, s) => {
                        sync!();
                        let Some(arr) = reg!(a).as_obj() else { continue };
                        tri!(self.spread_into(arr, reg!(s)));
                    }
                    Op::RegExp(d, c) => {
                        sync!();
                        safepoint!();
                        let (Some(p), Some(f)) = (code.consts.consts[c as usize].as_str(), code.consts.consts[c as usize + 1].as_str()) else { continue };
                        let known = code.consts.regexes.borrow().iter().find(|r| r.0 == c).map(|r| r.1.clone());
                        let re = match known {
                            Some(r) => r,
                            None => {
                                let r = tri!(self.regex_for(p, f));
                                // Solo los primeros: la busqueda es lineal y hay otro cache detras.
                                let mut list = code.consts.regexes.borrow_mut();
                                if list.len() < 64 {
                                    list.push((c, r.clone()));
                                }
                                r
                            }
                        };
                        reg!(d) = self.regexp_object(re, p, f);
                    }
                    Op::Template(d, i) => {
                        sync!();
                        reg!(d) = tri!(self.template_object(code, i as usize));
                    }
                    Op::Closure(d, i) => {
                        safepoint!();
                        let id = code.children()[i as usize];
                        let Some(child) = self.code(id) else { throw!(self.type_err("bad bytecode")) };
                        let captured: Upvals =
                            child.upvals.iter().map(|u| if u.from_reg { self.stack[base + u.idx as usize] } else { ups[u.idx as usize] }).collect();
                        reg!(d) = Value::obj(self.make_closure(id, child, captured));
                    }
                    Op::SetHome(f, h) => self.heap.set_home(reg!(f), reg!(h)),
                    Op::NewClass(d, h, k) => {
                        sync!();
                        let i = target!();
                        pc += 1;
                        let id = code.children()[i as usize];
                        let Some(child) = self.code(id) else { throw!(self.type_err("bad bytecode")) };
                        let captured: Box<[Value]> =
                            child.upvals.iter().map(|u| if u.from_reg { self.stack[base + u.idx as usize] } else { ups[u.idx as usize] }).collect();
                        let _ = k;
                        let (c, p) = tri!(self.new_class(id, child, captured, reg!(h)));
                        reg!(d) = Value::obj(c);
                        reg!(d + 1) = Value::obj(p);
                    }
                    Op::SetFields(c, f) => {
                        let v = reg!(f);
                        if let Some(co) = reg!(c).as_obj()
                            && let Some(fd) = self.heap.func_own(co)
                        {
                            fd.class_data().fields.set(v);
                            self.heap.remember(v);
                        }
                    }
                    Op::PrivMethod(c, k, f) => {
                        let fl = target!();
                        pc += 1;
                        let (key, v) = (reg!(k), reg!(f));
                        if fl & DP_NAME != 0 {
                            sync!();
                            tri!(self.set_fn_name(v, key, fl));
                        }
                        if let (Some(co), V::Sym(s)) = (reg!(c).as_obj(), key.v())
                            && let Some(fd) = self.heap.func_own(co)
                        {
                            fd.class_data().priv_methods.borrow_mut().push((s, v, fl as u8));
                            self.heap.remember(v);
                            self.heap.remember(Value::sym(s));
                        }
                    }
                    Op::InitFields(c, t) => {
                        sync!();
                        tri!(self.init_fields(reg!(c), reg!(t)));
                    }
                    Op::NewPrivName(d, c) => {
                        let desc = code.consts.consts[c as usize].as_str();
                        reg!(d) = self.new_symbol(desc, true);
                    }

                    Op::Call(b, argc, d) | Op::CallU(b, argc, d) => {
                        if matches!(op, Op::CallU(..)) {
                            reg!(b + 1) = Value::UNDEFINED;
                        }
                        safepoint!();
                        self.ticks -= 1;
                        if self.ticks == 0 {
                            sync!();
                            tri!(self.check_interrupt());
                        }
                        let f = reg!(b);
                        let args = base + b as usize + 2;
                        if let Some(fo) = f.as_obj() {
                            match self.heap.obj(fo).kind {
                                Kind::Func(_) => {
                                    sync!();
                                    tri!(self.push_frame(fo, reg!(b + 1), args, argc as usize, Value::EMPTY, (base + d as usize) as u32, 0));
                                    continue 'frames;
                                }
                                Kind::Native(nf, _) | Kind::NativeData(nf, _) if self.heap.obj(fo).realm == self.heap.realm => {
                                    sync!();
                                    let a = Args { this: reg!(b + 1), base: args as u32, argc: argc as u32, new_target: Value::EMPTY, callee: fo };
                                    let r = tri!(self.run_native(nf, a));
                                    reg!(d) = r;
                                    self.tmp.truncate(tmp_base);
                                    continue;
                                }
                                _ => {}
                            }
                        }
                        sync!();
                        if f.as_obj().is_none_or(|o| self.heap.obj(o).flags & oflags::CALLABLE == 0) {
                            tri!(Err(self.call_site_not_fn(f)));
                        }
                        let list = self.stack[args..args + argc as usize].to_vec();
                        reg!(d) = tri!(self.call(f, reg!(b + 1), &list));
                    }
                    Op::CallArr(b, d) => {
                        sync!();
                        safepoint!();
                        let list = match reg!(b + 2).as_obj() {
                            Some(a) => self.heap.obj(a).elems().to_vec(),
                            None => Vec::new(),
                        };
                        reg!(d) = tri!(self.call(reg!(b), reg!(b + 1), &list));
                    }
                    Op::CallEval(b, argc, d) => {
                        sync!();
                        safepoint!();
                        let site = target!() as usize;
                        pc += 1;
                        sync!();
                        let f = reg!(b);
                        let args = base + b as usize + 2;
                        let list = if argc == EVAL_SPREAD {
                            reg!(b + 2).as_obj().map(|a| self.heap.obj(a).elems().to_vec()).unwrap_or_default()
                        } else {
                            self.stack[args..args + argc as usize].to_vec()
                        };
                        if f == Value::obj(self.proto(P::EvalFn)) {
                            let x = list.first().copied().unwrap_or(Value::UNDEFINED);
                            let Some(src) = self.code_for_eval(x) else {
                                reg!(d) = x;
                                continue;
                            };
                            tri!(self.check_compile(Value::str(src), crate::runtime::Compile { function: false, trusted: x.is_object() }));
                            let Some(es) = code.extra().and_then(|x| x.evals.get(site)) else { throw!(self.type_err("bad bytecode")) };
                            let captured: Box<[Value]> =
                                es.cells.iter().map(|u| if u.from_reg { self.stack[base + u.idx as usize] } else { ups[u.idx as usize] }).collect();
                            let fo = tri!(self.compile_eval(src, Some(es.env.clone()), captured));
                            let this = self.frames[fi].this;
                            tri!(self.push_frame(fo, this, args, 0, Value::EMPTY, (base + d as usize) as u32, 0));
                            continue 'frames;
                        }
                        reg!(d) = tri!(self.call(f, reg!(b + 1), &list));
                    }
                    Op::New(b, argc, d) | Op::SuperCall(b, argc, d) => {
                        sync!();
                        safepoint!();
                        let is_super = matches!(op, Op::SuperCall(..));
                        let f = reg!(b);
                        let (nt, args) = if is_super { (reg!(b + 1), base + b as usize + 2) } else { (f, base + b as usize + 1) };
                        if !is_super && !self.is_ctor(f) {
                            throw!(self.new_site_not_ctor(f));
                        }
                        if let Some(fo) = f.as_obj()
                            && self.heap.obj(fo).flags & oflags::CTOR != 0
                            && let Kind::Func(fd) = &self.heap.obj(fo).kind
                        {
                            let this = if fd.code.flags & flags::DERIVED != 0 {
                                Value::EMPTY
                            } else {
                                let p = tri!(self.proto_from_ctor(nt, P::Object));
                                Value::obj(self.new_obj_proto(p, Kind::Plain))
                            };
                            tri!(self.push_frame(fo, this, args, argc as usize, nt, (base + d as usize) as u32, F_CONSTRUCT));
                            continue 'frames;
                        }
                        let list = self.stack[args..args + argc as usize].to_vec();
                        reg!(d) = tri!(self.construct(f, &list, nt));
                    }
                    Op::NewArgs(b, d) | Op::SuperArr(b, d) => {
                        sync!();
                        safepoint!();
                        let is_super = matches!(op, Op::SuperArr(..));
                        let f = reg!(b);
                        let (nt, arr) = if is_super { (reg!(b + 1), reg!(b + 2)) } else { (f, reg!(b + 1)) };
                        if !is_super && !self.is_ctor(f) {
                            throw!(self.new_site_not_ctor(f));
                        }
                        let list = match arr.as_obj() {
                            Some(a) => self.heap.obj(a).elems().to_vec(),
                            None => Vec::new(),
                        };
                        reg!(d) = tri!(self.construct(f, &list, nt));
                    }
                    Op::SuperCtor(d, f) => {
                        sync!();
                        let Some(fo) = reg!(f).as_obj() else { throw!(self.type_err("'super' keyword unexpected here")) };
                        let p = tri!(self.get_proto(fo));
                        reg!(d) = p;
                    }
                    Op::Ret(_) | Op::RetUndef => {
                        let mut v = if let Op::Ret(r) = op { reg!(r) } else { Value::UNDEFINED };
                        let Some(f) = self.pop_frame() else { return Ok(v) };
                        if f.flags & F_CONSTRUCT != 0 && !v.is_object() {
                            v = f.this;
                        }
                        if let Some(co) = f.co
                            && let Kind::Gen(g) = &mut self.heap.obj_mut(co).kind
                            && g.kind == CoKind::Async
                        {
                            g.state = GenState::Done;
                            let p = g.promise;
                            if let Some(po) = p.as_obj() {
                                // La resolucion puede ejecutar JS (lectura de `then`).
                                self.keep(v);
                                self.keep(p);
                                self.stack.truncate(base);
                                if let Err(e) = self.resolve_promise(po, v) {
                                    if self.frames.len() == stop {
                                        return Err(e);
                                    }
                                    break 'exec e;
                                }
                                v = if f.flags & F_RESUMED != 0 { Value::UNDEFINED } else { p };
                            }
                        }
                        self.finish_frame(&f, v, stop);
                        ret!(v);
                    }
                    Op::RetCtor(r) => {
                        let v = reg!(r);
                        if v.is_object() {
                            let Some(f) = self.pop_frame() else { return Ok(v) };
                            self.finish_frame(&f, v, stop);
                            ret!(v);
                        }
                        if !v.is_undefined() {
                            throw!(self.type_err("Derived constructors may only return object or undefined"));
                        }
                    }
                    Op::Throw(r) => {
                        sync!();
                        break 'exec reg!(r);
                    }
                    Op::ThrowErr(i) => {
                        let (reference, msg) = ERRORS[i as usize];
                        throw!(self.err(if reference { ErrKind::Reference } else { ErrKind::Type }, msg));
                    }

                    Op::GetIter(d, s) => {
                        sync!();
                        let (it, next) = tri!(self.get_iterator(reg!(s)));
                        reg!(d) = it;
                        reg!(d + 1) = next;
                    }
                    Op::GetAsyncIter(d, s) => {
                        sync!();
                        let (it, next) = tri!(self.get_async_iterator(reg!(s)));
                        reg!(d) = it;
                        reg!(d + 1) = next;
                    }
                    Op::IterNext(d, it) => {
                        sync!();
                        let t = target!();
                        match tri!(self.iter_step(reg!(it), reg!(it + 1))) {
                            Some(v) => {
                                reg!(d) = v;
                                pc += 1;
                            }
                            None => pc = t as usize,
                        }
                    }
                    Op::IterStep(d, it) => {
                        sync!();
                        let iter = reg!(it);
                        if iter.is_undefined() {
                            reg!(d) = Value::UNDEFINED;
                            continue;
                        }
                        match self.iter_step(iter, reg!(it + 1)) {
                            Ok(Some(v)) => reg!(d) = v,
                            Ok(None) => {
                                reg!(it) = Value::UNDEFINED;
                                reg!(d) = Value::UNDEFINED;
                            }
                            Err(e) => {
                                reg!(it) = Value::UNDEFINED;
                                break 'exec e;
                            }
                        }
                    }
                    Op::IterRest(d, it) => {
                        sync!();
                        let arr = self.new_array(Vec::new());
                        reg!(d) = Value::obj(arr);
                        let iter = reg!(it);
                        if iter.is_undefined() {
                            continue;
                        }
                        let next = reg!(it + 1);
                        reg!(it) = Value::UNDEFINED;
                        self.keep(iter);
                        while let Some(v) = tri!(self.iter_step(iter, next)) {
                            tri!(self.array_push(arr, v));
                        }
                    }
                    Op::IterClose(it) | Op::IterCloseThrow(it) => {
                        let iter = reg!(it);
                        if iter.is_undefined() {
                            continue;
                        }
                        sync!();
                        reg!(it) = Value::UNDEFINED;
                        self.keep(iter);
                        let r = self.iter_close(iter);
                        if let Err(e) = r
                            && (matches!(op, Op::IterClose(_)) || e == Value::TERMINATE)
                        {
                            break 'exec e;
                        }
                    }
                    Op::IterCall(d, it) => {
                        sync!();
                        reg!(d) = tri!(self.call(reg!(it + 1), reg!(it), &[]));
                    }
                    Op::IterUnwrap(d, s) => {
                        sync!();
                        let t = target!();
                        let Some(r) = reg!(s).as_obj() else { throw!(self.type_err("Iterator result is not an object")) };
                        let done = tri!(self.get_o(r, atom::DONE));
                        if self.truthy(done) {
                            pc = t as usize;
                        } else {
                            reg!(d) = tri!(self.get_o(r, atom::VALUE));
                            pc += 1;
                        }
                    }
                    Op::IterCloseCall(d, it) => {
                        sync!();
                        let iter = reg!(it);
                        reg!(d) = Value::EMPTY;
                        if iter.is_undefined() {
                            continue;
                        }
                        reg!(it) = Value::UNDEFINED;
                        let m = tri!(self.get_method(iter, atom::RETURN));
                        if !m.is_undefined() {
                            reg!(d) = tri!(self.call(m, iter, &[]));
                        }
                    }
                    Op::CheckObj(r) => {
                        if !reg!(r).is_object() {
                            throw!(self.type_err("Iterator result is not an object"));
                        }
                    }
                    Op::CheckCoercible(r) => {
                        let v = reg!(r);
                        if v.is_nullish() {
                            let s = self.show(v);
                            throw!(self.type_err(&format!("Cannot destructure '{s}' as it is {s}.")));
                        }
                    }
                    Op::ForInPrep(d, s) => {
                        sync!();
                        reg!(d) = tri!(self.for_in_prep(reg!(s)));
                    }
                    Op::ForInNext(d, s) => {
                        sync!();
                        reg!(d) = tri!(self.for_in_next(reg!(s)));
                    }
                    Op::UsingOpen(d) => {
                        sync!();
                        reg!(d) = self.scope_disposer();
                    }
                    Op::UsingAdd(c, v) | Op::UsingAddAsync(c, v) => {
                        sync!();
                        let is_async = matches!(op, Op::UsingAddAsync(..));
                        tri!(self.add_disposable(reg!(c), reg!(v), is_async));
                    }
                    Op::UsingDispose(c, kv) => {
                        sync!();
                        let thrown = (reg!(kv) == Value::int(1)).then(|| reg!(kv + 1));
                        self.using_begin(reg!(c), thrown);
                        if let Some(e) = tri!(self.using_dispose(reg!(c))) {
                            reg!(kv) = Value::int(1);
                            reg!(kv + 1) = e;
                        }
                    }
                    Op::UsingBegin(c, kv) => {
                        let thrown = (reg!(kv) == Value::int(1)).then(|| reg!(kv + 1));
                        self.using_begin(reg!(c), thrown);
                    }
                    Op::UsingNext(d, c) => {
                        sync!();
                        reg!(d) = tri!(self.using_next(reg!(c)));
                    }
                    Op::UsingFail(c, e) => {
                        sync!();
                        tri!(self.using_fail(reg!(c), reg!(e)));
                    }
                    Op::UsingEnd(c, kv) => {
                        if let Some(e) = self.using_end(reg!(c)) {
                            reg!(kv) = Value::int(1);
                            reg!(kv + 1) = e;
                        }
                    }

                    Op::GenStart => {
                        sync!();
                        if code.flags & flags::GEN == 0 {
                            let p = self.new_promise();
                            let data = GenData {
                                kind: CoKind::Async,
                                state: GenState::Running,
                                regs: Vec::new(),
                                pc: 0,
                                func,
                                this: self.frames[fi].this,
                                new_target: self.frames[fi].new_target,
                                promise: Value::obj(p),
                                queue: Default::default(),
                                awaiting: false,
                                raw: false,
                            };
                            let co = self.new_obj_proto(Value::NULL, Kind::Gen(Box::new(data)));
                            self.frames[fi].co = Some(co);
                            continue;
                        }
                        let is_async = code.flags & flags::ASYNC != 0;
                        let default = if is_async { P::AsyncGenerator } else { P::Generator };
                        let proto = tri!(self.proto_from_ctor(Value::obj(func), default));
                        let data = GenData {
                            kind: if is_async { CoKind::AsyncGen } else { CoKind::Generator },
                            state: GenState::Start,
                            regs: Vec::new(),
                            pc: 0,
                            func,
                            this: self.frames[fi].this,
                            new_target: self.frames[fi].new_target,
                            promise: Value::UNDEFINED,
                            queue: Default::default(),
                            awaiting: false,
                            raw: false,
                        };
                        let co = self.new_obj_proto(proto, Kind::Gen(Box::new(data)));
                        self.frames[fi].co = Some(co);
                        let Some(f) = self.suspend(pc as u32) else { return Ok(Value::UNDEFINED) };
                        if let Kind::Gen(g) = &mut self.heap.obj_mut(co).kind {
                            g.state = GenState::Start;
                        }
                        let v = Value::obj(co);
                        self.finish_frame(&f, v, stop);
                        ret!(v);
                    }
                    Op::Yield(_, s) => {
                        let v = reg!(s);
                        if self.suspend(pc as u32).is_none() {
                            return Ok(v);
                        }
                        ret!(v);
                    }
                    Op::DelegateYield(r) => {
                        sync!();
                        let mut v = reg!(r + 4);
                        let Some(co) = self.frames[fi].co else { throw!(self.type_err("yield outside generator")) };
                        if self.gen_state(co).is_some_and(|s| s.0 == CoKind::AsyncGen) {
                            v = tri!(self.get_v(v, atom::VALUE));
                        } else if let Kind::Gen(g) = &mut self.heap.obj_mut(co).kind {
                            g.raw = true;
                        }
                        if self.suspend(pc as u32).is_none() {
                            return Ok(v);
                        }
                        ret!(v);
                    }
                    Op::Await(_, s) => {
                        sync!();
                        let v = reg!(s);
                        let Some(co) = self.frames[fi].co else { throw!(self.type_err("await is only valid in async functions")) };
                        let p = tri!(self.promise_resolve(v));
                        self.promise_then(p, Reaction { on_ok: Value::UNDEFINED, on_err: Value::UNDEFINED, cap: Cap::Co(co) });
                        let Some(f) = self.suspend(pc as u32) else { return Ok(Value::UNDEFINED) };
                        let mut out = Value::UNDEFINED;
                        if let Kind::Gen(g) = &mut self.heap.obj_mut(co).kind {
                            g.awaiting = true;
                            if g.kind == CoKind::Async && f.flags & F_RESUMED == 0 {
                                out = g.promise;
                            }
                        }
                        self.finish_frame(&f, out, stop);
                        ret!(out);
                    }
                    Op::DelegateCall(r) => {
                        sync!();
                        let t = target!();
                        let (iter, next, received) = (reg!(r), reg!(r + 1), reg!(r + 2));
                        let mode = reg!(r + 3).as_number().unwrap_or(0.0) as u8;
                        let res = match mode {
                            0 => tri!(self.call(next, iter, &[received])),
                            1 => {
                                let m = tri!(self.get_method(iter, atom::THROW));
                                if m.is_undefined() {
                                    tri!(self.iter_close(iter));
                                    throw!(self.type_err(ERRORS[2].1));
                                }
                                tri!(self.call(m, iter, &[received]))
                            }
                            _ => {
                                let m = tri!(self.get_method(iter, atom::RETURN));
                                if m.is_undefined() {
                                    pc = t as usize;
                                    continue;
                                }
                                tri!(self.call(m, iter, &[received]))
                            }
                        };
                        reg!(r + 4) = res;
                        pc += 1;
                    }
                    Op::DelegateCheck(r) => {
                        sync!();
                        let t = target!();
                        let Some(res) = reg!(r + 4).as_obj() else { throw!(self.type_err("Iterator result is not an object")) };
                        let done = tri!(self.get_o(res, atom::DONE));
                        if self.truthy(done) {
                            reg!(r + 4) = tri!(self.get_o(res, atom::VALUE));
                            pc = t as usize;
                        } else {
                            pc += 1;
                        }
                    }

                    Op::WithHas(d, o, k) => {
                        sync!();
                        let key = code.keys[k as usize];
                        let r = match reg!(o).as_obj() {
                            Some(ob) => tri!(self.with_has(ob, key)),
                            None => false,
                        };
                        reg!(d) = Value::boolean(r);
                    }
                    Op::WithGet(d, o, k) => {
                        sync!();
                        let key = code.keys[k as usize];
                        let Some(ob) = reg!(o).as_obj() else { continue };
                        reg!(d) = if tri!(self.has(ob, key)) {
                            tri!(self.get_o(ob, key))
                        } else if strict {
                            throw!(self.not_defined(key))
                        } else {
                            Value::UNDEFINED
                        };
                    }
                    Op::WithSet(o, k, s) => {
                        sync!();
                        let (key, v) = (code.keys[k as usize], reg!(s));
                        let Some(ob) = reg!(o).as_obj() else { continue };
                        if !tri!(self.has(ob, key)) && strict {
                            throw!(self.not_defined(key));
                        }
                        tri!(self.set_v(Value::obj(ob), key, v, strict));
                    }
                    Op::ToObject(d, s) => {
                        sync!();
                        reg!(d) = Value::obj(tri!(self.to_object(reg!(s))));
                    }
                    Op::ImportMeta(d) => {
                        sync!();
                        reg!(d) = tri!(self.import_meta(code.consts.source.module));
                    }
                    Op::DynImport(d, s, o) => {
                        sync!();
                        let (spec, options, source) = (reg!(s), reg!(o), code.consts.source.clone());
                        reg!(d) = tri!(self.import_call(spec, options, &source));
                    }
                }
            };
            // Excepcion: se busca manejador.
            match self.unwind(exc, stop) {
                Ok(None) => continue 'frames,
                Ok(Some(v)) => return Ok(v),
                Err(e) => return Err(e),
            }
        }
    }

    // ---- auxiliares de las instrucciones ----
    pub(crate) fn uninit_err(&mut self, key: PropKey) -> Value {
        if key == atom::THIS {
            return self.err(ErrKind::Reference, "Must call super constructor in derived class before accessing 'this' or returning from derived constructor");
        }
        let k = self.key_value(key);
        let name = self.to_rust_string(k).unwrap_or_default();
        self.err(ErrKind::Reference, &format!("Cannot access '{name}' before initialization"))
    }

    fn not_defined(&mut self, key: PropKey) -> Value {
        let k = self.key_value(key);
        let name = self.to_rust_string(k).unwrap_or_default();
        self.err(ErrKind::Reference, &format!("{name} is not defined"))
    }

    /// Lectura rapida de una propiedad de datos a lo largo de la cadena de prototipos.
    #[inline]
    pub(crate) fn get_fast(&mut self, o: ObjId, key: PropKey) -> Option<Value> {
        let mut cur = o;
        for _ in 0..16 {
            let ob = self.heap.obj(cur);
            match ob.kind {
                Kind::Proxy(..) | Kind::Host(..) | Kind::Namespace(_) | Kind::Prim(_) | Kind::Typed(_) => return None,
                Kind::Array(_) if key == atom::LENGTH => return Some(Value::number(ob.len as f64)),
                _ => {}
            }
            let (shape, proto) = (ob.shape, ob.proto);
            if let Some((slot, attrs)) = self.heap.lookup(shape, key) {
                if attrs & A_ACC != 0 {
                    return None;
                }
                let v = self.heap.obj(cur).slots[slot as usize];
                return if v.is_empty() { None } else { Some(v) };
            }
            if matches!(key, PropKey::Index(_)) {
                return None;
            }
            cur = proto.as_obj()?;
        }
        None
    }
    /// Escritura rapida sobre una propiedad de datos propia y escribible.
    #[inline]
    pub(crate) fn set_fast(&mut self, o: ObjId, key: PropKey, v: Value) -> bool {
        let ob = self.heap.obj(o);
        if matches!(ob.kind, Kind::Proxy(..) | Kind::Host(..) | Kind::Namespace(_) | Kind::Typed(_)) || matches!(key, PropKey::Index(_)) {
            return false;
        }
        if matches!(ob.kind, Kind::Array(_)) && key == atom::LENGTH {
            return false;
        }
        let shape = ob.shape;
        match self.heap.lookup(shape, key) {
            Some((slot, attrs)) if attrs & (A_ACC | A_W) == A_W => {
                self.heap.obj_mut(o).slots[slot as usize] = v;
                true
            }
            _ => false,
        }
    }

    pub(crate) fn get_global(&mut self, id: StrId, type_of: bool) -> Res<Value> {
        if let Some(&i) = self.lex.get(&id) {
            let v = self.lex_vals[i as usize].0;
            if v.is_empty() {
                return Err(self.uninit_err(PropKey::Str(id)));
            }
            return Ok(v);
        }
        let (g, key) = (self.global, PropKey::Str(id));
        // Un solo recorrido para datos y accesores: muchos globales (`document`, por ejemplo) son
        // accesores de un prototipo y no tienen cache.
        let mut cur = g;
        while !matches!(self.heap.obj(cur).kind, Kind::Proxy(..) | Kind::Host(..) | Kind::Namespace(_) | Kind::Typed(_) | Kind::Prim(_)) {
            match self.own(cur, key) {
                Own::Data(v, _) if !v.is_empty() => return Ok(self.keep(v)),
                Own::Acc(f, ..) if f.is_undefined() => return Ok(Value::UNDEFINED),
                Own::Acc(f, ..) => return self.call(f, Value::obj(g), &[]),
                Own::Data(..) | Own::Pending(_) => break,
                Own::None => {}
            }
            let Some(p) = self.heap.obj(cur).proto.as_obj() else { break };
            cur = p;
        }
        if !self.has(g, key)? {
            if type_of {
                return Ok(Value::UNDEFINED);
            }
            let n = self.s(id).to_string();
            return Err(self.err(ErrKind::Reference, &format!("{n} is not defined")));
        }
        self.get_o(g, key)
    }
    pub(crate) fn set_global(&mut self, name: PropKey, v: Value, strict: bool) -> Res<()> {
        let id = sk(name);
        if let Some(&i) = self.lex.get(&id) {
            let e = &mut self.lex_vals[i as usize];
            if e.0.is_empty() {
                return Err(self.uninit_err(PropKey::Str(id)));
            }
            if e.1 {
                return Err(self.type_err("Assignment to constant variable."));
            }
            e.0 = v;
            return Ok(());
        }
        let (g, key) = (self.global, PropKey::Str(id));
        if self.set_fast(g, key, v) {
            return Ok(());
        }
        if strict && !self.has(g, key)? {
            let n = self.s(id).to_string();
            return Err(self.err(ErrKind::Reference, &format!("{n} is not defined")));
        }
        self.set_v(Value::obj(g), key, v, strict)
    }
    fn declare_globals(&mut self, unit: &UnitData) -> Res<()> {
        use crate::bytecode::GlobalKind as G;
        let g = self.global;
        for &(id, kind) in &unit.globals {
            let key = PropKey::Str(id);
            let dup = match kind {
                G::Let | G::Const => self.lex.contains_key(&id) || self.get_own(g, key)?.is_some_and(|d| d.attrs & A_C == 0),
                G::Var | G::Func => self.lex.contains_key(&id),
            };
            if dup {
                let n = self.s(id).to_string();
                return Err(self.err(ErrKind::Syntax, &format!("Identifier '{n}' has already been declared")));
            }
            if kind == G::Var && !self.has_own(g, key)? && !self.is_extensible(g)? {
                let n = self.s(id).to_string();
                return Err(self.type_err(&format!("Cannot declare global variable '{n}'")));
            }
            if kind == G::Func {
                // Debe poder definirse como propiedad de datos del objeto global.
                let ok = match self.get_own(g, key)? {
                    None => self.is_extensible(g)?,
                    Some(d) => d.attrs & A_C != 0 || (!d.is_accessor() && d.attrs & (A_W | A_E) == (A_W | A_E)),
                };
                if !ok {
                    let n = self.s(id).to_string();
                    return Err(self.type_err(&format!("Cannot declare global function '{n}'")));
                }
            }
        }
        for &(id, kind) in &unit.globals {
            let key = PropKey::Str(id);
            match kind {
                G::Let | G::Const => {
                    // Una declaracion nueva oculta la propiedad homonima del objeto global.
                    self.heap.bump(key);
                    self.lex.insert(id, self.lex_vals.len() as u32);
                    self.lex_vals.push((Value::EMPTY, kind == G::Const));
                }
                G::Var => {
                    if !self.has_own(g, key)? && self.is_extensible(g)? {
                        let attrs = if unit.eval { A_WEC } else { A_W | A_E };
                        self.define_or_throw(g, key, Desc::data(Value::UNDEFINED, attrs))?;
                    }
                }
                G::Func => {}
            }
        }
        Ok(())
    }

    pub(crate) fn super_base(&mut self, home: Value) -> Res<Option<ObjId>> {
        let Some(h) = home.as_obj() else { return Err(self.err(ErrKind::Syntax, "'super' keyword unexpected here")) };
        let p = self.get_proto(h)?;
        Ok(p.as_obj())
    }

    fn priv_name(&mut self, key: Value) -> String {
        match key.v() {
            V::Sym(s) => match self.heap.syms.items[s.0 as usize].desc {
                Some(d) => self.s(d).to_string(),
                None => "#private".into(),
            },
            _ => "#private".into(),
        }
    }
    fn priv_get(&mut self, o: Value, key: Value) -> Res<Value> {
        let (Some(ob), V::Sym(s)) = (o.as_obj(), key.v()) else {
            let n = self.priv_name(key);
            return Err(self.type_err(&format!("Cannot read private member {n} from an object whose class did not declare it")));
        };
        match self.own(ob, PropKey::Sym(s)) {
            Own::Data(v, _) => Ok(v),
            Own::Acc(g, _, _) => {
                if g.is_undefined() {
                    let n = self.priv_name(key);
                    return Err(self.type_err(&format!("'{n}' was defined without a getter")));
                }
                self.call(g, o, &[])
            }
            // Los nombres privados no son nunca propiedades pendientes.
            Own::None | Own::Pending(_) => {
                let n = self.priv_name(key);
                Err(self.type_err(&format!("Cannot read private member {n} from an object whose class did not declare it")))
            }
        }
    }
    fn priv_set(&mut self, o: Value, key: Value, v: Value) -> Res<()> {
        let n = self.priv_name(key);
        let (Some(ob), V::Sym(s)) = (o.as_obj(), key.v()) else {
            return Err(self.type_err(&format!("Cannot write private member {n} to an object whose class did not declare it")));
        };
        let k = PropKey::Sym(s);
        match self.own(ob, k) {
            Own::Data(_, a) => {
                if a & A_W == 0 {
                    return Err(self.type_err(&format!("Private method '{n}' is not writable")));
                }
                let shape = self.heap.obj(ob).shape;
                if let Some((slot, _)) = self.heap.lookup(shape, k) {
                    self.heap.obj_mut(ob).slots[slot as usize] = v;
                }
                Ok(())
            }
            Own::Acc(_, st, _) => {
                if st.is_undefined() {
                    return Err(self.type_err(&format!("'{n}' was defined without a setter")));
                }
                self.call(st, o, &[v])?;
                Ok(())
            }
            Own::None | Own::Pending(_) => Err(self.type_err(&format!("Cannot write private member {n} to an object whose class did not declare it"))),
        }
    }

    /// Nombra una funcion a partir de una clave (con prefijo get/set si procede).
    pub(crate) fn set_fn_name(&mut self, f: Value, key: Value, fl: u32) -> Res<()> {
        let Some(fo) = f.as_obj() else { return Ok(()) };
        if self.heap.obj(fo).flags & oflags::CALLABLE == 0 {
            return Ok(());
        }
        // Las clases con un miembro estatico `name` conservan el suyo.
        if let Own::Data(v, _) | Own::Acc(v, _, _) = self.own(fo, atom::NAME)
            && !(v.as_str().is_some_and(|s| self.heap.str_len(s) == 0) || fl & (DP_GET | DP_SET) != 0)
        {
            return Ok(());
        }
        let mut text = match key.v() {
            V::Sym(s) => match self.heap.syms.items[s.0 as usize].desc {
                Some(d) if self.heap.syms.items[s.0 as usize].private => self.s(d).to_string(),
                Some(d) => format!("[{}]", self.s(d)),
                None => String::new(),
            },
            _ => self.to_rust_string(key)?,
        };
        if fl & DP_GET != 0 {
            text = format!("get {text}");
        } else if fl & DP_SET != 0 {
            text = format!("set {text}");
        }
        let name = self.str(&text);
        self.define(fo, atom::NAME, Desc::data(name, A_C))?;
        Ok(())
    }

    pub(crate) fn def_prop(&mut self, o: Value, key: Value, v: Value, fl: u32) -> Res<()> {
        let Some(ob) = o.as_obj() else { return Ok(()) };
        let k = self.to_key(key)?;
        if fl & DP_NAME != 0 {
            let kv = self.key_value(k);
            self.set_fn_name(v, kv, fl)?;
        }
        let enumerable = if fl & DP_ENUM != 0 { A_E } else { 0 };
        if fl & DP_PRIV != 0 && fl & (DP_GET | DP_SET) == 0 {
            if !matches!(self.own(ob, k), Own::None) {
                return Err(self.type_err("Cannot initialize private member twice on the same object"));
            }
            self.heap.add_prop(ob, k, if fl & DP_RO != 0 { 0 } else { A_W }, v);
            return Ok(());
        }
        if fl & (DP_GET | DP_SET) != 0 {
            let has = (if fl & DP_GET != 0 { H_GET } else { H_SET }) | H_E | H_C;
            let d = Desc { value: Value::UNDEFINED, get: v, set: v, attrs: enumerable | A_C | A_ACC, has };
            if fl & DP_PRIV != 0 {
                // Accesor privado: se combina con su pareja si ya existe.
                let (g, s) = match self.own(ob, k) {
                    Own::Acc(g, s, _) => (g, s),
                    _ => (Value::UNDEFINED, Value::UNDEFINED),
                };
                let (g, s) = if fl & DP_GET != 0 { (v, s) } else { (g, v) };
                let c = self.heap.alloc_cell(g, s);
                if matches!(self.own(ob, k), Own::None) {
                    self.heap.add_prop(ob, k, A_ACC, Value::cell(c));
                } else {
                    let shape = self.heap.obj(ob).shape;
                    if let Some((slot, _)) = self.heap.lookup(shape, k) {
                        self.heap.obj_mut(ob).slots[slot as usize] = Value::cell(c);
                    }
                }
                return Ok(());
            }
            return self.define_or_throw(ob, k, d);
        }
        self.define_or_throw(ob, k, Desc::data(v, A_W | A_C | enumerable))
    }

    /// Instala metodos privados y ejecuta los inicializadores de campos de una clase.
    fn init_fields(&mut self, ctor: Value, this: Value) -> Res<()> {
        let (Some(c), Some(t)) = (ctor.as_obj(), this.as_obj()) else { return Ok(()) };
        let Some(cd) = self.heap.func(c).and_then(|f| f.class.get()) else { return Ok(()) };
        let fields = cd.fields.get();
        let methods = cd.priv_methods.borrow().clone();
        if !methods.is_empty() {
            for (s, v, fl) in methods {
                let k = PropKey::Sym(s);
                let fl = fl as u32;
                if fl & (DP_GET | DP_SET) != 0 {
                    let existing = self.own(t, k);
                    let (g, st) = match existing {
                        Own::Acc(g, st, _) => (g, st),
                        Own::Data(..) => return Err(self.type_err("Cannot initialize private methods of class twice on the same object")),
                        Own::None | Own::Pending(_) => (Value::UNDEFINED, Value::UNDEFINED),
                    };
                    if (fl & DP_GET != 0 && !g.is_undefined()) || (fl & DP_SET != 0 && !st.is_undefined()) {
                        return Err(self.type_err("Cannot initialize private methods of class twice on the same object"));
                    }
                    let (g, st) = if fl & DP_GET != 0 { (v, st) } else { (g, v) };
                    let cell = self.heap.alloc_cell(g, st);
                    if matches!(existing, Own::None) {
                        self.heap.add_prop(t, k, A_ACC, Value::cell(cell));
                    } else {
                        let shape = self.heap.obj(t).shape;
                        if let Some((slot, _)) = self.heap.lookup(shape, k) {
                            self.heap.obj_mut(t).slots[slot as usize] = Value::cell(cell);
                        }
                    }
                } else {
                    if !matches!(self.own(t, k), Own::None) {
                        return Err(self.type_err("Cannot initialize private methods of class twice on the same object"));
                    }
                    self.heap.add_prop(t, k, 0, v);
                }
            }
        }
        if self.is_callable(fields) {
            self.call(fields, this, &[])?;
        }
        Ok(())
    }

    fn new_class(&mut self, id: CodeId, code: Rc<Code>, ups: Box<[Value]>, heritage: Value) -> Res<(ObjId, ObjId)> {
        let mut proto_parent = Value::obj(self.proto(P::Object));
        let mut ctor_parent = Value::obj(self.proto(P::Function));
        if !heritage.is_empty() {
            if heritage.is_null() {
                proto_parent = Value::NULL;
            } else if !self.is_ctor(heritage) {
                let s = self.show(heritage);
                return Err(self.type_err(&format!("Class extends value {s} is not a constructor or null")));
            } else {
                let p = self.get_v(heritage, atom::PROTOTYPE)?;
                if !p.is_object() && !p.is_null() {
                    return Err(self.type_err("Class extends value does not have valid prototype property"));
                }
                proto_parent = p;
                ctor_parent = heritage;
            }
        }
        let proto = self.new_obj_proto(proto_parent, Kind::Plain);
        let ctor = self.make_closure(id, code, ups);
        self.heap.obj_mut(ctor).proto = (ctor_parent).into();
        if let Some(fd) = self.heap.func_own(ctor) {
            fd.home.set(Value::obj(proto));
            self.heap.remember(Value::obj(proto));
        }
        self.heap.add_prop(ctor, atom::PROTOTYPE, 0, Value::obj(proto));
        self.heap.add_prop(proto, atom::CONSTRUCTOR, A_WC, Value::obj(ctor));
        Ok((ctor, proto))
    }

    /// Copia las propiedades propias enumerables de `src` (spread de objetos).
    pub(crate) fn copy_props(&mut self, dst: ObjId, src: Value, excluded: &[PropKey]) -> Res<()> {
        if src.is_nullish() {
            return Ok(());
        }
        let from = self.to_object(src)?;
        if let Some(props) = self.heap.plain_props(from) {
            // Los slots se cargan al crearlos, por capacidad; aqui solo se mira el limite.
            if !self.heap.fits(props.len() * 8) {
                return Err(self.oom());
            }
            let (a, b) = (self.heap.obj(from), self.heap.obj(dst));
            if excluded.is_empty()
                && props.len() <= 64
                && matches!(b.kind, Kind::Plain)
                && b.shape == ROOT_SHAPE
                && b.flags & (oflags::EXTENSIBLE | oflags::WATCHED) == oflags::EXTENSIBLE
                && props.iter().all(|p| p.1 == A_WEC)
            {
                // Copia en un objeto vacio: comparte la forma.
                let shape = a.shape;
                let mut slots = self.heap.values(props.len());
                slots.extend_from_slice(&self.heap.obj(from).slots);
                let b = self.heap.obj_mut(dst);
                b.shape = shape;
                b.slots = slots;
                return Ok(());
            }
            for (i, (k, a)) in props.into_iter().enumerate() {
                if a & A_E != 0 && !excluded.contains(&k) {
                    let v = self.heap.obj(from).slots[i];
                    self.create_data(dst, k, v)?;
                }
            }
            return Ok(());
        }
        let keys = self.own_keys(from)?;
        for &k in &keys {
            self.keep_key(k);
        }
        for k in keys {
            if excluded.contains(&k) {
                continue;
            }
            if self.own_enumerable(from, k)? != Some(true) {
                continue;
            }
            let v = self.get(from, k, src)?;
            self.create_data(dst, k, v)?;
        }
        Ok(())
    }

    fn template_object(&mut self, code: &Rc<Code>, i: usize) -> Res<Value> {
        let Some(x) = code.extra() else { return Ok(Value::UNDEFINED) };
        if let Some(&v) = x.tpl_cache.borrow().get(i)
            && v.is_object()
        {
            return Ok(v);
        }
        let parts = &x.templates[i];
        let cooked: Vec<Value> = parts.iter().map(|p| p.0.map_or(Value::UNDEFINED, Value::str)).collect();
        let raw: Vec<Value> = parts.iter().map(|p| Value::str(p.1)).collect();
        let (c, r) = (self.new_array(cooked), self.new_array(raw));
        self.freeze(r)?;
        self.def(c, atom::RAW, Value::obj(r), 0);
        self.freeze(c)?;
        // Un hueco por plantilla, y `i` ya es una.
        x.tpl_cache.borrow_mut()[i] = Value::obj(c);
        self.heap.remember(Value::obj(c));
        Ok(Value::obj(c))
    }

    pub(crate) fn with_has(&mut self, o: ObjId, key: PropKey) -> Res<bool> {
        if !self.has(o, key)? {
            return Ok(false);
        }
        let u = self.get_o(o, sym::UNSCOPABLES)?;
        if let Some(uo) = u.as_obj() {
            let b = self.get_o(uo, key)?;
            if self.truthy(b) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // ---- iteracion ----
    /// Lo que se esta ejecutando es un guion del navegador.
    fn in_internal_script(&self) -> bool {
        self.frames.last().and_then(|f| self.heap.func(f.func)).is_some_and(|d| d.code.consts.source.shared.is_some())
    }
    pub(crate) fn get_iterator(&mut self, v: Value) -> Res<(Value, Value)> {
        if let Some(o) = v.as_obj()
            && let ob = self.heap.obj(o)
            && matches!(ob.kind, Kind::Array(_))
            && ob.shape == ROOT_SHAPE
            && ob.proto.as_obj() == Some(self.proto(P::Array))
            // En un guion del navegador, un array corriente se recorre como de fabrica aunque la
            // pagina haya cambiado como se recorren.
            && (self.array_iter_pristine() || self.in_internal_script())
        {
            let it = self.new_iter(P::ArrayIter, IT_VALUES, v, Value::UNDEFINED);
            return Ok((Value::obj(it), Value::obj(self.proto(P::ArrayIterNext))));
        }
        let m = self.get_method(v, sym::ITERATOR)?;
        if m.is_undefined() {
            let s = self.show(v);
            return Err(self.type_err(&format!("{s} is not iterable")));
        }
        let it = self.call(m, v, &[])?;
        let Some(io) = it.as_obj() else { return Err(self.type_err("Result of the Symbol.iterator method is not an object")) };
        let next = self.get_o(io, atom::NEXT)?;
        Ok((it, next))
    }
    /// Avanza un iterador: Some(valor) o None al terminar.
    pub(crate) fn iter_step(&mut self, it: Value, next: Value) -> Res<Option<Value>> {
        if let Some(io) = it.as_obj()
            && next == Value::obj(self.proto(P::ArrayIterNext))
        {
            if let Some(r) = self.array_iter_fast(io) {
                return Ok(r);
            }
            if self.is_array_iter(io) {
                return self.array_iter_step_general(io, self.proto(P::ArrayIterNext));
            }
        }
        let mut raw = Value::EMPTY;
        if let (Some(io), Some(no)) = (it.as_obj(), next.as_obj()) {
            // Iteradores del motor sin modificar: se evita el objeto resultado.
            for (p, set) in [(P::MapIterNext, false), (P::SetIterNext, true)] {
                if no == self.proto(p) && self.is_map_iter(io, set) {
                    return Ok(self.map_iter_step(io, set));
                }
            }
            if no == self.proto(P::GeneratorNext) && matches!(&self.heap.obj(io).kind, Kind::Gen(d) if d.kind == CoKind::Generator) {
                self.tick()?;
                // Sin pasar por `next`, pero la pila lo muestra como si se llamara (`at g.next`).
                self.natives.push(NativeAt { f: no.0, depth: self.frames.len() as u32, this: it, ctor: false });
                let step = self.generator_step(io, 0, Value::UNDEFINED);
                self.natives.pop();
                match step? {
                    GenStep::Yield(v) => return Ok(Some(v)),
                    GenStep::Return(_) => return Ok(None),
                    GenStep::Raw(v) => raw = v,
                }
            }
        }
        let r = if raw.is_empty() { self.call(next, it, &[])? } else { raw };
        let Some(ro) = r.as_obj() else {
            let s = self.show(r);
            return Err(self.type_err(&format!("Iterator result {s} is not an object")));
        };
        let done = match self.get_fast(ro, atom::DONE) {
            Some(d) => d,
            None => self.get_o(ro, atom::DONE)?,
        };
        if self.truthy(done) {
            return Ok(None);
        }
        Ok(Some(match self.get_fast(ro, atom::VALUE) {
            Some(v) => v,
            None => self.get_o(ro, atom::VALUE)?,
        }))
    }
    /// Cierra un iterador llamando a `return()`.
    pub(crate) fn iter_close(&mut self, it: Value) -> Res<()> {
        let m = self.get_method(it, atom::RETURN)?;
        if m.is_undefined() {
            return Ok(());
        }
        let r = self.call(m, it, &[])?;
        if !r.is_object() {
            return Err(self.type_err("Iterator result is not an object"));
        }
        Ok(())
    }
    /// Cierra el iterador a causa de un error previo, que se conserva.
    pub(crate) fn iter_close_err<T>(&mut self, it: Value, e: Value) -> Res<T> {
        self.keep(e);
        if let Err(x) = self.iter_close(it)
            && x == Value::TERMINATE
        {
            return Err(x);
        }
        Err(e)
    }

    /// Anade a `arr` todos los valores de un iterable.
    pub(crate) fn spread_into(&mut self, arr: ObjId, src: Value) -> Res<()> {
        if let Some(so) = src.as_obj()
            && self.is_dense(so)
            && self.array_iter_pristine()
        {
            let n = self.heap.obj(so).elems().len();
            self.charge(n * 8)?;
            for i in 0..n {
                let v = self.heap.obj(so).elems().get(i).copied().unwrap_or(Value::UNDEFINED);
                self.array_push(arr, if v.is_empty() { Value::UNDEFINED } else { v })?;
            }
            return Ok(());
        }
        let (it, next) = self.get_iterator(src)?;
        let mut n = 0usize;
        while let Some(v) = self.iter_step(it, next)? {
            self.array_push(arr, v)?;
            n += 1;
            if n & 255 == 0 {
                self.work(16384)?;
            }
        }
        Ok(())
    }
    /// Recoge en un vector los valores de un iterable.
    pub(crate) fn iterate(&mut self, src: Value) -> Res<Vec<Value>> {
        let arr = self.new_array(Vec::new());
        self.spread_into(arr, src)?;
        Ok(std::mem::take(self.heap.obj_mut(arr).elems_mut()))
    }

    /// Claves de un for-in cuando los prototipos no aportan ninguna.
    fn for_in_own(&mut self, o: ObjId) -> Option<Vec<PropKey>> {
        let mut cur = o;
        for _ in 0..16 {
            let ob = self.heap.obj(cur);
            if matches!(ob.kind, Kind::Proxy(..) | Kind::Host(..) | Kind::Namespace(_)) || cur != o && self.heap.any_enumerable(cur) {
                return None;
            }
            match ob.proto.as_obj() {
                Some(p) => cur = p,
                None => return Some(self.ordinary_keys(o, true, false, true)),
            }
        }
        None
    }
    pub(crate) fn for_in_prep(&mut self, v: Value) -> Res<Value> {
        let mut keys: Vec<PropKey> = Vec::new();
        let mut obj = Value::UNDEFINED;
        let mut shape = None;
        if let Some(o) = v.as_obj()
            && let Some(k) = self.for_in_own(o)
        {
            let s = self.heap.obj(o).shape;
            if !self.heap.is_dict(s) && matches!(self.heap.obj(o).kind, Kind::Plain) {
                shape = Some((s, self.heap.gc_count));
            }
            (obj, keys) = (v, k);
        } else if !v.is_nullish() {
            let o = self.to_object(v)?;
            obj = Value::obj(o);
            let mut seen: IdSet<PropKey> = IdSet::default();
            let mut cur = Some(o);
            let mut depth = 0;
            while let Some(c) = cur {
                let plain = !matches!(self.heap.obj(c).kind, Kind::Proxy(..) | Kind::Host(..) | Kind::Namespace(_));
                if plain {
                    // Las no enumerables tambien ocultan a las de los prototipos.
                    let all = self.ordinary_keys(c, true, false, false);
                    let enumerable: IdSet<PropKey> = self.ordinary_keys(c, true, false, true).into_iter().collect();
                    for k in all {
                        if seen.insert(k) && enumerable.contains(&k) {
                            keys.push(k);
                        }
                    }
                } else {
                    // Sus trampas pueden borrar lo que ya se anoto de objetos anteriores, y
                    // sacarlo de la cadena.
                    self.keep(Value::obj(c));
                    for &k in &keys {
                        self.keep_key(k);
                    }
                    for k in self.own_keys(c)? {
                        if matches!(k, PropKey::Sym(_)) || !seen.insert(k) {
                            continue;
                        }
                        self.keep_key(k);
                        if self.get_own(c, k)?.is_some_and(|d| d.attrs & A_E != 0) {
                            keys.push(k);
                        }
                    }
                }
                cur = self.get_proto(c)?.as_obj();
                depth += 1;
                if depth > 10_000 {
                    break;
                }
            }
        }
        self.charge(keys.len() * 8)?;
        let st = self.new_obj_proto(Value::NULL, Kind::ForIn(Box::new(ForInData { obj, keys, i: 0, shape })));
        Ok(Value::obj(st))
    }
    pub(crate) fn for_in_next(&mut self, st: Value) -> Res<Value> {
        let Some(so) = st.as_obj() else { return Ok(Value::EMPTY) };
        loop {
            let Kind::ForIn(f) = &mut self.heap.obj_mut(so).kind else { return Ok(Value::EMPTY) };
            let Some(&k) = f.keys.get(f.i) else { return Ok(Value::EMPTY) };
            f.i += 1;
            let Some(o) = f.obj.as_obj() else { return Ok(Value::EMPTY) };
            if let (Some((s, gc)), PropKey::Str(id)) = (f.shape, k)
                && gc == self.heap.gc_count
                && s == self.heap.obj(o).shape
            {
                return Ok(Value::str(id));
            }
            // Las propiedades borradas durante el recorrido no se visitan.
            if self.has(o, k)? {
                return Ok(self.key_value(k));
            }
        }
    }
}
