//! La clase de `document.all`: por posicion y por nombre, y tambien se puede llamar. El objeto lo
//! crea `rsm-webapi-core`, que ademas guarda sus elementos.

use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::{Cls, Reg, arg_str, need, to_str};
use rsm_webapi_core::collections::{CollKind, all_names, collection, item, length, names, with_items};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::obj::ObjData;
use std::rc::Rc;

/// Los datos de la coleccion de `v`.
fn data_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<u64> {
    match cx.obj_data(rt, v) {
        Some(d) if matches!(cx.s.borrow().objs.get(d), Some(ObjData::Collection(_))) => Ok(d),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// `document.all[name]`: el elemento, o la coleccion si hay varios.
fn named(cx: &Cx, rt: &mut Runtime, data: u64, name: &str) -> Res<Option<Value>> {
    if name.is_empty() {
        return Ok(None);
    }
    let found = with_items(cx, data, |d, it| it.iter().copied().filter(|&n| d.element(n).is_some_and(|e| all_names(e, name))).take(2).collect::<Vec<_>>());
    match found.unwrap_or_default()[..] {
        [] => Ok(None),
        [n] => cx.wrap(rt, n).map(Some),
        _ => {
            let root = match cx.s.borrow().objs.get(data) {
                Some(ObjData::Collection(c)) => c.root,
                _ => return Ok(None),
            };
            collection(cx, rt, root, CollKind::AllNamed(name.into())).map(Some)
        }
    }
}

/// `document.all(x)` y `document.all.item(x)`: por posicion o por nombre.
fn by_key(cx: &Cx, rt: &mut Runtime, data: u64, key: Value) -> HostResult {
    if key.is_undefined() {
        return Ok(Value::NULL);
    }
    let s = to_str(cx, rt, key)?;
    match s.parse::<u32>() {
        // 2^32 - 1 no es un indice: es un nombre como otro.
        Ok(i) if i != u32::MAX && i.to_string() == s => {
            let n = item(cx, data, i);
            cx.wrap_opt(rt, n)
        }
        _ => Ok(named(cx, rt, data, &s)?.unwrap_or(Value::NULL)),
    }
}

fn call_item(cx: &Cx, rt: &mut Runtime, call: &CallInfo, object: Value) -> HostResult {
    let d = data_of(cx, rt, object)?;
    by_key(cx, rt, d, call.arg(0))
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "HTMLAllCollection")
        .legacy_caller(|cx, rt, call| call_item(cx, rt, call, call.callee))
        .getter("length", |cx, rt, call| {
            let d = data_of(cx, rt, call.this)?;
            Ok(Value::number(length(cx, d) as f64))
        })
        .method("item", 0, |cx, rt, call| call_item(cx, rt, call, call.this))
        .method("namedItem", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "namedItem")?;
            let d = data_of(cx, rt, call.this)?;
            let name = arg_str(cx, rt, call, 0)?;
            Ok(named(cx, rt, d, &name)?.unwrap_or(Value::NULL))
        })
        .indexed(
            |cx, rt, d, i| match item(cx, d, i) {
                Some(n) => cx.wrap(rt, n).map(Some),
                None => Ok(None),
            },
            |cx, _, d| length(cx, d),
        )
        .named_getter(named)
        .named_enum(|cx, _, d| names(cx, d))
        .obj(rt, reg);
    // De Netscape, en la ventana: no hacen nada, como en Chrome.
    for name in ["captureEvents", "releaseEvents"] {
        rt.register_function(name, 0, |_, _| Ok(Value::UNDEFINED));
    }
    Ok(())
}
