//! Reflect.

use super::*;

fn target(rt: &mut Runtime, a: &Args) -> Res<ObjId> {
    match rt.arg(a, 0).as_obj() {
        Some(o) => Ok(o),
        None => Err(rt.type_err("Reflect method called on non-object")),
    }
}
fn apply(rt: &mut Runtime, a: Args) -> Res<Value> {
    let f = rt.arg(&a, 0);
    if !rt.is_callable(f) {
        return Err(rt.not_fn(f));
    }
    let args = rt.list_from(rt.arg(&a, 2))?;
    rt.call(f, rt.arg(&a, 1), &args)
}
fn construct(rt: &mut Runtime, a: Args) -> Res<Value> {
    let f = rt.arg(&a, 0);
    let nt = if a.argc > 2 { rt.arg(&a, 2) } else { f };
    // Como V8: el valor que no lo es.
    for v in [f, nt] {
        if !rt.is_ctor(v) {
            let s = rt.show(v);
            return Err(rt.type_err(&format!("{s} is not a constructor")));
        }
    }
    let args = rt.list_from(rt.arg(&a, 1))?;
    rt.construct(f, &args, nt)
}
fn define_property(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = target(rt, &a)?;
    let k = rt.to_key(rt.arg(&a, 1))?;
    let d = rt.to_desc(rt.arg(&a, 2))?;
    Ok(Value::boolean(rt.define(o, k, d)?))
}
fn delete_property(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = target(rt, &a)?;
    let k = rt.to_key(rt.arg(&a, 1))?;
    Ok(Value::boolean(rt.delete(o, k)?))
}
fn get(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = target(rt, &a)?;
    let k = rt.to_key(rt.arg(&a, 1))?;
    let recv = if a.argc > 2 { rt.arg(&a, 2) } else { Value::obj(o) };
    rt.get(o, k, recv)
}
fn set(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = target(rt, &a)?;
    let k = rt.to_key(rt.arg(&a, 1))?;
    let recv = if a.argc > 3 { rt.arg(&a, 3) } else { Value::obj(o) };
    Ok(Value::boolean(rt.set(o, k, rt.arg(&a, 2), recv)?))
}
fn get_own_property_descriptor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = target(rt, &a)?;
    let k = rt.to_key(rt.arg(&a, 1))?;
    Ok(match rt.get_own(o, k)? {
        Some(d) => rt.from_desc(&d),
        None => Value::UNDEFINED,
    })
}
fn get_prototype_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = target(rt, &a)?;
    rt.get_proto(o)
}
fn set_prototype_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = target(rt, &a)?;
    let p = rt.arg(&a, 1);
    if !p.is_object() && !p.is_null() {
        return Err(rt.type_err("Object prototype may only be an Object or null"));
    }
    Ok(Value::boolean(rt.set_proto(o, p)?))
}
fn has(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = target(rt, &a)?;
    let k = rt.to_key(rt.arg(&a, 1))?;
    Ok(Value::boolean(rt.has(o, k)?))
}
fn is_extensible(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = target(rt, &a)?;
    Ok(Value::boolean(rt.is_extensible(o)?))
}
fn prevent_extensions(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = target(rt, &a)?;
    Ok(Value::boolean(rt.prevent_extensions(o)?))
}
fn own_keys(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = target(rt, &a)?;
    let keys = rt.own_keys(o)?;
    Ok(rt.key_list(keys))
}

pub(super) fn init(rt: &mut Runtime) {
    let r = rt.new_object();
    rt.method(r, "apply", 3, apply);
    rt.method(r, "construct", 2, construct);
    rt.method(r, "defineProperty", 3, define_property);
    rt.method(r, "deleteProperty", 2, delete_property);
    rt.method(r, "get", 2, get);
    rt.method(r, "set", 3, set);
    rt.method(r, "getOwnPropertyDescriptor", 2, get_own_property_descriptor);
    rt.method(r, "getPrototypeOf", 1, get_prototype_of);
    rt.method(r, "setPrototypeOf", 2, set_prototype_of);
    rt.method(r, "has", 2, has);
    rt.method(r, "isExtensible", 1, is_extensible);
    rt.method(r, "preventExtensions", 1, prevent_extensions);
    rt.method(r, "ownKeys", 1, own_keys);
    rt.tag(r, "Reflect");
    let (g, k) = (rt.global, rt.key("Reflect"));
    rt.def(g, k, Value::obj(r), A_WC);
}
