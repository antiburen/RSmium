//! El clonado estructurado mira la clase interna de cada objeto y no `Symbol.toStringTag`, que lo
//! pone la pagina. Lo que se compara es lo que da Chrome 159.

#![forbid(unsafe_code)]

mod common;

use common::*;

/// `describe(v)`: lo que queda de `v` al clonarlo, o el nombre de la excepcion.
const DESCRIBE: &str = "
self.shape = c => {
  const p = Object.getPrototypeOf(c);
  return Object.prototype.toString.call(c).slice(8, -1) + (p && p.constructor ? ':' + p.constructor.name : '') + ' ' + JSON.stringify(c);
};
self.describe = v => { try { return shape(structuredClone(v)); } catch (e) { return e.name; } };
";

/// Cada expresion con lo que sale de ella.
const ORDINARY: &[(&str, &str)] = &[
    ("({[Symbol.toStringTag]: 'Foo', a: 1})", "Object:Object {\"a\":1}"),
    ("({[Symbol.toStringTag]: 'Date', a: 1})", "Object:Object {\"a\":1}"),
    ("({[Symbol.toStringTag]: 'Map', a: 1})", "Object:Object {\"a\":1}"),
    ("({[Symbol.toStringTag]: 'Array', a: 1})", "Object:Object {\"a\":1}"),
    ("({[Symbol.toStringTag]: 'ArrayBuffer', a: 1})", "Object:Object {\"a\":1}"),
    ("({[Symbol.toStringTag]: 'Uint8Array', a: 1})", "Object:Object {\"a\":1}"),
    ("({[Symbol.toStringTag]: 'Blob', a: 1})", "Object:Object {\"a\":1}"),
    ("({[Symbol.toStringTag]: 'Window', a: 1})", "Object:Object {\"a\":1}"),
    ("({[Symbol.toStringTag]: 'WebAssembly.Module', a: 1})", "Object:Object {\"a\":1}"),
    ("new (class Foo { constructor() { this.x = 1; } get [Symbol.toStringTag]() { return 'Foo'; } })()", "Object:Object {\"x\":1}"),
    (
        "(() => { class Bar { constructor() { this.y = 2; } } Object.defineProperty(Bar.prototype, Symbol.toStringTag, {value: 'Bar'}); return new Bar(); })()",
        "Object:Object {\"y\":2}",
    ),
    ("new (class Baz { constructor() { this.z = 3; } next() {} })()", "Object:Object {\"z\":3}"),
    ("new (class It extends Iterator { next() { return {done: true}; } })()", "Object:Object {}"),
    ("new (class Q extends Array {})()", "Array:Array []"),
    ("new (class E extends Error { get [Symbol.toStringTag]() { return 'E'; } })('m')", "Error:Error {}"),
    ("new (class D extends Date { get [Symbol.toStringTag]() { return 'D'; } })(5)", "Date:Date \"1970-01-01T00:00:00.005Z\""),
    ("new (class M extends Map {})([[1, 2]])", "Map:Map {}"),
    ("Object.create(Date.prototype)", "Object:Object {}"),
    ("Object.assign(Object.create(null), {n: 1})", "Object:Object {\"n\":1}"),
    ("Math", "Object:Object {}"),
    ("JSON", "Object:Object {}"),
    ("Reflect", "Object:Object {}"),
    ("Object.prototype", "Object:Object {}"),
    ("Date.prototype", "Object:Object {}"),
    ("Map.prototype", "Object:Object {}"),
];

/// Lo que no se puede clonar: nada de esto es un objeto corriente.
const REFUSED: &[&str] = &[
    "self",
    "(function () { return arguments; })(1, 2)",
    "new Proxy({a: 1}, {})",
    "new Proxy([1], {})",
    "[1][Symbol.iterator]()",
    "(function* () {})()",
    "new Intl.Collator()",
    "new WeakRef({})",
    "Object(Symbol())",
    "new AbortController()",
    "new EventTarget()",
    "new (class X extends EventTarget {})()",
    "new URL('http://a/')",
    "new FormData().entries()",
    "new URLSearchParams('a=1').entries()",
    "new Headers([['a', 'b']]).entries()",
    "performance",
    "crypto",
    "navigator",
    "new ReadableStream()",
    "new (class S extends ReadableStream {})()",
    "new ReadableStream()[Symbol.asyncIterator]()",
    "new WritableStream()",
    "new TransformStream()",
    "new OfflineAudioContext(1, 8, 48000)",
    "IDBKeyRange.only(1)",
    "indexedDB",
    "caches",
    "navigator.locks",
    "new DataTransfer()",
    "new WebAssembly.Global({value: 'i32'})",
    "new TextEncoder()",
    "new Response('x')",
];

#[test]
fn the_tag_does_not_decide_what_an_object_is() {
    let (mut w, _) = window();
    check(&mut w, DESCRIBE);
    for (source, expected) in ORDINARY {
        assert_eq!(js(&mut w, &format!("describe({source})")), *expected, "{source}");
    }
    for source in REFUSED {
        assert_eq!(js(&mut w, &format!("describe({source})")), "DataCloneError", "{source}");
    }
}

/// El otro camino, el de los mensajes, decide igual.
#[test]
fn messages_decide_by_the_same_class() {
    let (mut w, _) = window();
    check(&mut w, DESCRIBE);
    check(
        &mut w,
        "const c = new MessageChannel(); self.got = []; c.port2.onmessage = e => got.push(shape(e.data));
         self.post = v => { try { c.port1.postMessage(v); return 'ok'; } catch (e) { return e.name; } };",
    );
    for (source, expected) in ORDINARY {
        assert_eq!(js(&mut w, &format!("post({source})")), "ok", "{source}");
        while w.run_tasks(100) > 0 {}
        assert_eq!(js(&mut w, "got.pop()"), *expected, "{source}");
    }
    for source in REFUSED {
        assert_eq!(js(&mut w, &format!("post({source})")), "DataCloneError", "{source}");
    }
}

/// Solo se transfiere lo que de verdad es transferible: un objeto corriente, se llame como se llame,
/// no entra en la lista.
#[test]
fn an_object_that_is_not_transferable_is_not_taken() {
    let (mut w, _) = window();
    check(&mut w, "const c = new MessageChannel(); self.port = c.port1;");
    for item in ["{}", "[]", "{[Symbol.toStringTag]: 'ArrayBuffer'}", "{[Symbol.toStringTag]: 'MessagePort'}", "new Proxy(new ArrayBuffer(1), {})"] {
        for call in [format!("structuredClone(1, {{transfer: [{item}]}})"), format!("port.postMessage(1, [{item}])")] {
            assert_eq!(js(&mut w, &format!("try {{ {call}; 'ok' }} catch (e) {{ e.name }}")), "DataCloneError", "{call}");
        }
    }
    // Lo de verdad sigue entrando.
    assert_eq!(js(&mut w, "const b = new ArrayBuffer(4); port.postMessage(1, [b]); b.byteLength"), "0");
    assert_eq!(js(&mut w, "const s = new ReadableStream(); port.postMessage(s, [s]); 'ok'"), "ok");
}
