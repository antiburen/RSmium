//! Error y sus subtipos.

use super::*;

const KINDS: [(P, &str); 7] = [
    (P::Error, "Error"),
    (P::EvalError, "EvalError"),
    (P::RangeError, "RangeError"),
    (P::ReferenceError, "ReferenceError"),
    (P::SyntaxError, "SyntaxError"),
    (P::TypeError, "TypeError"),
    (P::UriError, "URIError"),
];

fn install_cause(rt: &mut Runtime, o: ObjId, options: Value) -> Res<()> {
    if let Some(opts) = options.as_obj()
        && rt.has(opts, atom::CAUSE)?
    {
        let c = rt.get_o(opts, atom::CAUSE)?;
        rt.def(o, atom::CAUSE, c, A_WC);
    }
    Ok(())
}

fn is_error(rt: &mut Runtime, a: Args) -> Res<Value> {
    let v = rt.arg(&a, 0);
    let yes = v.as_obj().is_some_and(|o| match rt.heap.obj(o).kind {
        Kind::Error => true,
        Kind::Host(class, ..) => rt.class_ref(class).is_some_and(|c| c.error_data),
        _ => false,
    });
    Ok(Value::boolean(yes))
}

fn error_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (kind, _) = rt.fn_data(&a);
    let nt = if a.new_target.is_empty() { Value::obj(a.callee) } else { a.new_target };
    let proto = rt.proto_from_ctor(nt, KINDS[kind as usize].0)?;
    let o = rt.new_obj_proto(proto, Kind::Error);
    let msg = rt.arg(&a, 0);
    if !msg.is_undefined() {
        let m = rt.to_string(msg)?;
        rt.def(o, atom::MESSAGE, m, A_WC);
    }
    install_cause(rt, o, rt.arg(&a, 1))?;
    // Como en V8, el propio constructor no sale en la pila.
    rt.hide_native();
    rt.capture_stack(o);
    Ok(Value::obj(o))
}

fn aggregate_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let nt = if a.new_target.is_empty() { Value::obj(a.callee) } else { a.new_target };
    let proto = rt.proto_from_ctor(nt, P::AggregateError)?;
    let o = rt.new_obj_proto(proto, Kind::Error);
    let msg = rt.arg(&a, 1);
    if !msg.is_undefined() {
        let m = rt.to_string(msg)?;
        rt.def(o, atom::MESSAGE, m, A_WC);
    }
    install_cause(rt, o, rt.arg(&a, 2))?;
    let list = rt.iterate(rt.arg(&a, 0))?;
    let arr = rt.new_array(list);
    rt.def(o, atom::ERRORS, Value::obj(arr), A_WC);
    // Como en V8, el propio constructor no sale en la pila.
    rt.hide_native();
    rt.capture_stack(o);
    Ok(Value::obj(o))
}

/// `Error.captureStackTrace(objeto, funcion?)` de V8: pone en `objeto.stack` la traza actual,
/// sin las lineas desde la llamada mas reciente a `funcion` hacia arriba si se da.
fn capture_stack_trace(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(o) = rt.arg(&a, 0).as_obj() else { return Err(rt.type_err("invalid_argument")) };
    let f = rt.arg(&a, 1).as_obj();
    // Con `fn`, se quitan las lineas hasta la suya incluida; si no esta en la pila, todas (V8).
    let skip = match f {
        Some(f) => rt.frames.iter().rev().position(|fr| fr.func == f).map_or(usize::MAX, |i| i + 1),
        None => 0,
    };
    rt.hide_native();
    let s = rt.stack_text(o, skip);
    if !rt.define(o, atom::STACK, Desc::data(s, A_WC))? {
        return Err(rt.type_err("Cannot define property stack, object is not extensible"));
    }
    Ok(Value::UNDEFINED)
}

fn error_to_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.this_obj(&a, "Error.prototype.toString")?;
    let name = rt.get_o(o, atom::NAME)?;
    let name = if name.is_undefined() { "Error".to_string() } else { rt.to_rust_string(name)? };
    let msg = rt.get_o(o, atom::MESSAGE)?;
    let msg = if msg.is_undefined() { String::new() } else { rt.to_rust_string(msg)? };
    Ok(rt.str(&match (name.is_empty(), msg.is_empty()) {
        (true, _) => msg,
        (_, true) => name,
        _ => format!("{name}: {msg}"),
    }))
}

pub(super) fn init(rt: &mut Runtime) {
    let base = rt.proto(P::Error);
    let mut base_ctor = None;
    for (i, (p, name)) in KINDS.into_iter().enumerate() {
        let proto = rt.proto(p);
        let c = rt.native_data(name, 1, error_ctor, i as i32, Value::UNDEFINED);
        rt.heap.obj_mut(c).flags |= oflags::CTOR;
        rt.heap.add_prop(c, atom::PROTOTYPE, 0, Value::obj(proto));
        rt.def(proto, atom::CONSTRUCTOR, Value::obj(c), A_WC);
        let k = rt.key(name);
        let g = rt.global;
        rt.def(g, k, Value::obj(c), A_WC);
        let n = rt.str(name);
        rt.def(proto, atom::NAME, n, A_WC);
        rt.def(proto, atom::MESSAGE, Value::str(sk(atom::EMPTY)), A_WC);
        match base_ctor {
            None => {
                base_ctor = Some(c);
                rt.protos[P::ErrorCtor as usize] = c;
                // V8: cuantas lineas lleva `stack`.
                let k = rt.key("stackTraceLimit");
                rt.def(c, k, Value::int(10), A_WEC);
                rt.method(c, "captureStackTrace", 2, capture_stack_trace);
                rt.method(c, "isError", 1, is_error);
            }
            Some(b) => {
                rt.heap.obj_mut(proto).proto = (Value::obj(base)).into();
                rt.heap.obj_mut(c).proto = (Value::obj(b)).into();
            }
        }
    }
    rt.method(base, "toString", 0, error_to_string);
    let ap = rt.proto(P::AggregateError);
    rt.heap.obj_mut(ap).proto = (Value::obj(base)).into();
    let c = rt.make_ctor("AggregateError", 2, aggregate_ctor, ap);
    if let Some(b) = base_ctor {
        rt.heap.obj_mut(c).proto = (Value::obj(b)).into();
    }
    let n = rt.str("AggregateError");
    rt.def(ap, atom::NAME, n, A_WC);
    rt.def(ap, atom::MESSAGE, Value::str(sk(atom::EMPTY)), A_WC);
}
