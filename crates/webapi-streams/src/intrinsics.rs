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
    ("register", "FinalizationRegistry.prototype.register"),
    ("reflectDefine", "Reflect.defineProperty"),
    ("charCodeAt", "String.prototype.charCodeAt"),
    ("slice", "String.prototype.slice"),
    ("textDecode", "TextDecoder.prototype.decode"),
    ("textEncode", "TextEncoder.prototype.encode"),
];

/// Lo que se instala despues que los flujos: se toma con [`capture_late`], tambien antes de la pagina.
const LATE: &[(&str, &str)] = &[
    ("MessageChannel", "MessageChannel"),
    ("portPost", "MessagePort.prototype.postMessage"),
    ("portClose", "MessagePort.prototype.close"),
    ("Response", "Response"),
    ("resText", "Response.prototype.text"),
    ("resArrayBuffer", "Response.prototype.arrayBuffer"),
    ("resJson", "Response.prototype.json"),
    ("resBlob", "Response.prototype.blob"),
    ("resBytes", "Response.prototype.bytes"),
    ("resFormData", "Response.prototype.formData"),
];
const LATE_GETTERS: &[(&str, &str, &str)] =
    &[("port1", "MessageChannel.prototype", "port1"), ("port2", "MessageChannel.prototype", "port2"), ("eventData", "MessageEvent.prototype", "data")];
/// Lo mismo, con el accesor de escritura.
const LATE_SETTERS: &[(&str, &str, &str)] = &[("setOnMessage", "MessagePort.prototype", "onmessage")];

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
    ("decoderEncoding", "TextDecoder.prototype", "encoding"),
    ("decoderFatal", "TextDecoder.prototype", "fatal"),
    ("decoderIgnoreBom", "TextDecoder.prototype", "ignoreBOM"),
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

/// Nombre, objeto y propiedad de cada accesor, y si se toma su `get` o su `set`.
type Accessors<'a> = (&'a [(&'a str, &'a str, &'a str)], &'a str);

/// Pone en `out` los valores de `values` y los accesores de `accessors`.
fn take(cx: &cx::Cx, rt: &mut Runtime, out: Value, values: &[(&str, &str)], accessors: &[Accessors]) -> cx::Res<()> {
    for (name, from) in values {
        let v = path(cx, rt, from)?;
        bind::define(cx, rt, out, name, v)?;
    }
    let gopd = path(cx, rt, "Object.getOwnPropertyDescriptor")?;
    for (list, kind) in accessors {
        for (name, from, property) in *list {
            let object = path(cx, rt, from)?;
            let property = rt.string(property).map_err(|e| cx.jerr(e))?;
            let descriptor = bind::call(cx, rt, gopd, Value::UNDEFINED, &[object, property])?;
            let v = bind::get(cx, rt, descriptor, kind)?;
            bind::define(cx, rt, out, name, v)?;
        }
    }
    Ok(())
}

/// Anade al objeto de [`capture`] lo que se instala despues de los flujos.
pub(crate) fn capture_late(cx: &cx::Cx, rt: &mut Runtime, out: Value) -> cx::Res<()> {
    take(cx, rt, out, LATE, &[(LATE_GETTERS, "get"), (LATE_SETTERS, "set")])
}

/// El objeto de primitivas que recibe la factoria de `streams.js`.
pub(crate) fn capture(cx: &cx::Cx, rt: &mut Runtime) -> cx::Res<Value> {
    let out = rt.object();
    let keep = rt.root(out);
    take(cx, rt, out, VALUES, &[(GETTERS, "get")])?;
    let gopd = path(cx, rt, "Object.getOwnPropertyDescriptor")?;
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
