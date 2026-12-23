//! Function y sus variantes (generadores, async).

use super::*;

fn noop(_: &mut Runtime, _: Args) -> Res<Value> {
    Ok(Value::UNDEFINED)
}
fn throw_type_error(rt: &mut Runtime, a: Args) -> Res<Value> {
    // `f.caller` y `f.arguments` sobre funciones laxas valen null, como en los navegadores.
    if let Some(o) = a.this.as_obj()
        && let Kind::Func(d) = &rt.heap.obj(o).kind
        && d.code.flags & (crate::bytecode::flags::STRICT | crate::bytecode::flags::ARROW | crate::bytecode::flags::NO_CTOR) == 0
    {
        return Ok(Value::NULL);
    }
    Err(rt.type_err("'caller', 'callee', and 'arguments' properties may not be accessed on strict mode functions or the arguments objects for calls to them"))
}

/// Selector del `Function` de [`Runtime::unguarded_compilers`].
const UNGUARDED: i32 = 4;

impl Runtime {
    /// Ver [`Runtime::unguarded_compilers`].
    pub(crate) fn make_unguarded_compilers(&mut self) -> (Value, Value) {
        let function = self.native_data("Function", 1, function_ctor, UNGUARDED, Value::UNDEFINED);
        let eval = self.native_fn("eval", 1, super::global::unguarded_eval);
        (self.keep(Value::obj(function)), self.keep(Value::obj(eval)))
    }
}

fn function_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (kind, _) = rt.fn_data(&a);
    let args = rt.args_vec(&a);
    let (params, body) = match args.split_last() {
        Some((b, p)) => (p, *b),
        None => (&[][..], Value::str(sk(atom::EMPTY))),
    };
    let f = rt.make_dynamic_function(params, body, kind as u8 & 3, kind & UNGUARDED == 0)?;
    // Con `new` desde una subclase, el prototipo sale de new.target.
    if !a.new_target.is_empty()
        && a.new_target != Value::obj(a.callee)
        && let Some(fo) = f.as_obj()
    {
        let default = [P::Function, P::GeneratorFn, P::AsyncFn, P::AsyncGeneratorFn][kind as usize & 3];
        let p = rt.proto_from_ctor(a.new_target, default)?;
        rt.heap.obj_mut(fo).proto = (p).into();
    }
    Ok(f)
}

fn fn_apply(rt: &mut Runtime, a: Args) -> Res<Value> {
    if !rt.is_callable(a.this) {
        return Err(rt.type_err("Function.prototype.apply was called on a non-function"));
    }
    let list = rt.arg(&a, 1);
    let args = if list.is_nullish() { Vec::new() } else { rt.list_from(list)? };
    rt.call(a.this, rt.arg(&a, 0), &args)
}
fn fn_call(rt: &mut Runtime, a: Args) -> Res<Value> {
    if !rt.is_callable(a.this) {
        return Err(rt.type_err("Function.prototype.call was called on a non-function"));
    }
    let args = rt.args_vec(&a);
    let (this, rest) = match args.split_first() {
        Some((t, r)) => (*t, r),
        None => (Value::UNDEFINED, &[][..]),
    };
    rt.call(a.this, this, rest)
}
fn fn_bind(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(target) = a.this.as_obj().filter(|_| rt.is_callable(a.this)) else {
        return Err(rt.type_err("Bind must be called on a function"));
    };
    let args = rt.args_vec(&a);
    let (this, bound) = match args.split_first() {
        Some((t, r)) => (*t, r.to_vec()),
        None => (Value::UNDEFINED, Vec::new()),
    };
    let nbound = bound.len();
    let proto = rt.get_proto(target)?;
    let mut fl = oflags::EXTENSIBLE | oflags::CALLABLE;
    if rt.is_ctor(a.this) {
        fl |= oflags::CTOR;
    }
    let f = rt.alloc(Object { proto: proto.into(), kind: Kind::Bound(Box::new((a.this, this, bound))), flags: fl, ..Object::default() });
    let mut len = 0.0;
    if rt.has_own(target, atom::LENGTH)? {
        let l = rt.get_o(target, atom::LENGTH)?;
        if let Some(n) = l.as_number() {
            len = if n.is_infinite() { if n > 0.0 { n } else { 0.0 } } else { (n.trunc() - nbound as f64).max(0.0) };
            if len.is_nan() {
                len = 0.0;
            }
        }
    }
    rt.heap.add_prop(f, atom::LENGTH, A_C, Value::number(len + 0.0));
    let name = rt.get_o(target, atom::NAME)?;
    let bound_s = rt.str("bound ");
    let name = match (bound_s.as_str(), name.as_str()) {
        (Some(b), Some(n)) => rt.concat(b, n)?,
        _ => bound_s,
    };
    rt.heap.add_prop(f, atom::NAME, A_C, name);
    Ok(Value::obj(f))
}

pub(crate) fn fn_to_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(o) = a.this.as_obj().filter(|_| rt.is_callable(a.this)) else {
        return Err(rt.type_err("Function.prototype.toString requires that 'this' be a Function"));
    };
    if let Kind::Func(d) = &rt.heap.obj(o).kind {
        let (s, e) = d.code.src;
        let source = &d.code.consts.source;
        let text = &source.text;
        if (s as usize) < (e as usize) && (e as usize) <= text.len() && !source.is_builtin() {
            let units = text.units(s as usize, e as usize);
            return Ok(rt.new_string(Str::from_u16(&units)));
        }
    }
    // Como V8: las ligadas y los proxies se escriben sin nombre (`function () { [native code] }`).
    let name = match rt.own(o, atom::NAME) {
        _ if matches!(rt.heap.obj(o).kind, Kind::Bound(..) | Kind::Proxy(..)) => String::new(),
        Own::Data(v, _) if v.is_string() => rt.to_rust_string(v)?,
        _ => String::new(),
    };
    // Un accesor cuyo nombre no es un identificador (`get $&`) se escribe sin el, para que el
    // texto siga siendo `NativeFunction`.
    let name = match name.split_once(' ') {
        Some((p @ ("get" | "set"), b))
            if !b.starts_with('[') && (b.starts_with(|c: char| c.is_ascii_digit()) || !b.chars().all(|c| c == '$' || c == '_' || c.is_alphanumeric())) =>
        {
            p.to_string()
        }
        _ => name,
    };
    Ok(rt.str(&format!("function {name}() {{ [native code] }}")))
}
fn fn_has_instance(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(c) = a.this.as_obj() else { return Ok(Value::FALSE) };
    let v = rt.arg(&a, 0);
    Ok(Value::boolean(rt.ordinary_has_instance(c, v)?))
}

pub(super) fn init(rt: &mut Runtime) {
    let fp = rt.proto(P::Function);
    {
        let o = rt.heap.obj_mut(fp);
        o.kind = Kind::Native(noop, 0);
        o.flags |= oflags::CALLABLE;
    }
    rt.heap.add_prop(fp, atom::LENGTH, A_C, Value::int(0));
    rt.heap.add_prop(fp, atom::NAME, A_C, Value::str(sk(atom::EMPTY)));
    let ctor = rt.make_ctor("Function", 1, function_ctor, fp);
    rt.method(fp, "apply", 2, fn_apply);
    rt.method(fp, "bind", 1, fn_bind);
    rt.method(fp, "call", 1, fn_call);
    rt.method(fp, "toString", 0, fn_to_string);
    let hi = rt.native_fn("[Symbol.hasInstance]", 1, fn_has_instance);
    rt.def(fp, sym::HAS_INSTANCE, Value::obj(hi), 0);

    // %ThrowTypeError%: unico, congelado.
    let tte = rt.native_fn("", 0, throw_type_error);
    let _ = rt.define(tte, atom::LENGTH, Desc::data(Value::int(0), 0));
    let _ = rt.define(tte, atom::NAME, Desc::data(Value::str(sk(atom::EMPTY)), 0));
    rt.heap.obj_mut(tte).flags &= !oflags::EXTENSIBLE;
    rt.protos[P::ThrowTypeError as usize] = tte;
    for k in [atom::CALLER, atom::ARGUMENTS] {
        let _ = rt.define(fp, k, Desc::accessor(Value::obj(tte), Value::obj(tte), A_C));
    }

    // Constructores de funciones generadoras y async: no son globales.
    for (kind, p, name, inst) in [
        (1, P::GeneratorFn, "GeneratorFunction", Some(P::Generator)),
        (2, P::AsyncFn, "AsyncFunction", None),
        (3, P::AsyncGeneratorFn, "AsyncGeneratorFunction", Some(P::AsyncGenerator)),
    ] {
        let proto = rt.proto(p);
        rt.heap.obj_mut(proto).proto = (Value::obj(fp)).into();
        let c = rt.native_data(name, 1, function_ctor, kind, Value::UNDEFINED);
        rt.heap.obj_mut(c).flags |= oflags::CTOR;
        rt.heap.obj_mut(c).proto = (Value::obj(ctor)).into();
        rt.heap.add_prop(c, atom::PROTOTYPE, 0, Value::obj(proto));
        rt.def(proto, atom::CONSTRUCTOR, Value::obj(c), A_C);
        rt.tag(proto, name);
        if let Some(i) = inst {
            let ip = rt.proto(i);
            rt.def(proto, atom::PROTOTYPE, Value::obj(ip), A_C);
            rt.def(ip, atom::CONSTRUCTOR, Value::obj(proto), A_C);
        }
    }
}
