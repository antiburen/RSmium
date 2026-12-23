//! Las primitivas que usara `streams.js`, tomadas antes de que corra la pagina: el modulo se evalua
//! despues y no debe ver lo que ella cambie (`Promise` es lo que mas se parchea). Se toman desde aqui
//! y no con un script, que costaria mas de compilar que todo lo demas de instalar el area.

use rsm_js::{Runtime, Value};
use rsm_webapi_core::{bind, cx};

/// Nombre que recibe `streams.js` y ruta desde el global.
const VALUES: &[(&str, &str)] = &[
    ("Promise", "Promise"),
    ("then", "Promise.prototype.then"),
    ("TypeError", "TypeError"),
    ("RangeError", "RangeError"),
    ("Symbol", "Symbol"),
    ("Uint8Array", "Uint8Array"),
    ("ArrayBuffer", "ArrayBuffer"),
    ("DataView", "DataView"),
    ("WeakMap", "WeakMap"),
    ("wmGet", "WeakMap.prototype.get"),
    ("wmSet", "WeakMap.prototype.set"),
    ("wmHas", "WeakMap.prototype.has"),
    ("WeakSet", "WeakSet"),
    ("wsAdd", "WeakSet.prototype.add"),
    ("wsHas", "WeakSet.prototype.has"),
    ("create", "Object.create"),
    ("defineProperty", "Object.defineProperty"),
    ("getOwnPropertyDescriptor", "Object.getOwnPropertyDescriptor"),
    ("getPrototypeOf", "Object.getPrototypeOf"),
    ("setPrototypeOf", "Object.setPrototypeOf"),
    ("apply", "Reflect.apply"),
    ("ownKeys", "Reflect.ownKeys"),
    ("min", "Math.min"),
    ("max", "Math.max"),
    ("trunc", "Math.trunc"),
    ("isNaN", "Number.isNaN"),
    ("isFinite", "Number.isFinite"),
    ("maxSafe", "Number.MAX_SAFE_INTEGER"),
    ("taSet", "Uint8Array.prototype.__proto__.set"),
    ("AbortController", "AbortController"),
    ("abortCtl", "AbortController.prototype.abort"),
    ("listen", "EventTarget.prototype.addEventListener"),
    ("unlisten", "EventTarget.prototype.removeEventListener"),
    ("TextDecoder", "TextDecoder"),
    ("TextEncoder", "TextEncoder"),
    ("FinalizationRegistry", "FinalizationRegistry"),
];

/// Nombre, ruta del objeto y propiedad cuyo accesor de lectura se toma.
const GETTERS: &[(&str, &str, &str)] = &[
    ("taBuffer", "Uint8Array.prototype.__proto__", "buffer"),
    ("taOffset", "Uint8Array.prototype.__proto__", "byteOffset"),
    ("taBytes", "Uint8Array.prototype.__proto__", "byteLength"),
    ("dvBuffer", "DataView.prototype", "buffer"),
    ("dvOffset", "DataView.prototype", "byteOffset"),
    ("dvBytes", "DataView.prototype", "byteLength"),
    ("abBytes", "ArrayBuffer.prototype", "byteLength"),
    ("ctlSignal", "AbortController.prototype", "signal"),
    ("sigAborted", "AbortSignal.prototype", "aborted"),
    ("sigReason", "AbortSignal.prototype", "reason"),
];

const VIEWS: [&str; 13] = [
    "DataView",
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "Float16Array",
    "Float32Array",
    "Float64Array",
    "BigInt64Array",
    "BigUint64Array",
];

fn path(cx: &cx::Cx, rt: &mut Runtime, path: &str) -> cx::Res<Value> {
    let mut v = rt.global_object();
    for part in path.split('.') {
        v = bind::get(cx, rt, v, part)?;
    }
    Ok(v)
}

/// El objeto de primitivas que recibe la factoria de `streams.js`.
pub(crate) fn capture(cx: &cx::Cx, rt: &mut Runtime) -> cx::Res<Value> {
    let out = rt.object();
    let keep = rt.root(out);
    for (name, from) in VALUES {
        let v = path(cx, rt, from)?;
        bind::define(cx, rt, out, name, v)?;
    }
    let gopd = path(cx, rt, "Object.getOwnPropertyDescriptor")?;
    for (name, from, property) in GETTERS {
        let object = path(cx, rt, from)?;
        let property = rt.string(property).map_err(|e| cx.jerr(e))?;
        let descriptor = bind::call(cx, rt, gopd, Value::UNDEFINED, &[object, property])?;
        let v = bind::get(cx, rt, descriptor, "get")?;
        bind::define(cx, rt, out, name, v)?;
    }
    // El accesor de `Symbol.toStringTag` de las vistas: su clave es un simbolo.
    let (proto, tag) = (path(cx, rt, "Uint8Array.prototype.__proto__")?, path(cx, rt, "Symbol.toStringTag")?);
    let descriptor = bind::call(cx, rt, gopd, Value::UNDEFINED, &[proto, tag])?;
    let v = bind::get(cx, rt, descriptor, "get")?;
    bind::define(cx, rt, out, "taTag", v)?;
    let views = rt.object();
    bind::define(cx, rt, out, "ctors", views)?;
    for name in VIEWS {
        let v = path(cx, rt, name)?;
        if !v.is_undefined() {
            bind::define(cx, rt, views, name, v)?;
        }
    }
    drop(keep);
    Ok(out)
}
