//! `streams.js` se carga cuando la pagina ya ha corrido: ni le ensena sus objetos internos
//! (transformadores, controladores, trozos, puertos) ni usa nada que ella pueda cambiar.
#![forbid(unsafe_code)]

mod common;
use common::*;

/// La lista amplia de chivatos (la misma que usan los scripts internos en `l6-permisos-api`).
const TRAPS: &str = include_str!("common/traps.js");

fn page() -> Test {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><meta charset=utf-8><body>");
    t
}

/// Ejecuta `setup` y despues deja correr las promesas; devuelve lo que diga `result`.
fn after(setup: &str, result: &str) -> String {
    let mut t = page();
    t.js(&format!("{setup}; ''"));
    for _ in 0..10 {
        t.tick(20).settle();
    }
    t.js(result)
}

/// Lo que la pagina guardo antes de cambiar nada.
const KEEP: &str = "var P_then = Promise.prototype.then, hasOwn = Function.prototype.call.bind(Object.prototype.hasOwnProperty),
    dp = Object.defineProperty, gopd = Object.getOwnPropertyDescriptor, RS = ReadableStream, WS = WritableStream, TS = TransformStream,
    U8 = Uint8Array, R = Response, got = '', out = '';
    var then = (p, f) => P_then.call(p, f, e => { out += 'E ' + e; });";

/// Los miembros de diccionario que no se dan no se leen de `Object.prototype`, ni su lectura
/// entrega los objetos con los que se montan los flujos de texto y de compresion.
#[test]
fn absent_dictionary_members_are_not_read_from_the_page() {
    let names = "start pull cancel type autoAllocateChunkSize highWaterMark size transform flush readableType writableType write close abort mode preventClose preventAbort preventCancel signal";
    let got = after(
        &format!(
            "for (const n of '{names}'.split(' ')) dp(Object.prototype, n, {{ __proto__: null, configurable: true, get() {{ got += n + ' '; return undefined; }} }});
            new TextDecoderStream(); new TextEncoderStream(); new CompressionStream('gzip'); new DecompressionStream('gzip');
            new ReadableStream(); new WritableStream(); new TransformStream(); new ReadableStream().getReader(); new ReadableStream().values();
            new ReadableStream().pipeTo(new WritableStream()); new ReadableStream().pipeThrough(new TransformStream())"
        )
        .replace("for (const n", &format!("{KEEP} for (const n")),
        "got",
    );
    assert_eq!(got, "");
}

/// Las colas y listas internas no pasan por los setters que la pagina ponga en los indices de
/// `Array.prototype`.
#[test]
fn internal_lists_are_not_seen_through_array_setters() {
    let got = after(
        &format!(
            "{KEEP} var hits = 0;
            for (let i = 0; i < 8; i++) dp(Array.prototype, i, {{ __proto__: null, configurable: true, get() {{ hits++; }}, set(v) {{ hits++; }} }});
            var rs = new RS({{ start(c) {{ c.enqueue('a'); c.enqueue('b'); c.close(); }} }}), rd = rs.getReader();
            then(rd.read(), x => out += x.value); then(rd.read(), x => out += x.value);
            var bytes = new RS({{ type: 'bytes', pull(c) {{ c.byobRequest.view[0] = 7; c.byobRequest.respond(1); }} }}).getReader({{ mode: 'byob' }});
            then(bytes.read(new U8(4)), x => out += x.value[0]); then(bytes.read(new U8(4)), x => out += x.value[0]);
            var src = new RS({{ start(c) {{ c.enqueue('p'); c.close(); }} }});
            then(src.pipeTo(new WS({{ write(v) {{ out += v; }} }})), () => out += '!');
            var ac = new AbortController(); new RS().pipeTo(new WS(), {{ signal: ac.signal }}).catch(() => {{}}); ac.abort();
            var t = new RS({{ type: 'bytes', start(c) {{ c.enqueue(new U8([1])); c.close(); }} }}).tee();
            then(new R(t[0]).text(), x => out += 't' + x.length);
            then(new R(new RS({{ start(c) {{ c.enqueue(new U8([104])); c.close(); }} }})).text(), x => out += x)"
        ),
        "hits + ' ' + out.length",
    );
    assert_eq!(got, "0 9");
}

/// Leer el cuerpo de un flujo entero (`Response.text()`) no le ensena los trozos a un `then` de
/// `Object.prototype` ni las promesas internas a un `constructor` de `Promise.prototype`.
#[test]
fn reading_a_whole_body_does_not_go_through_the_page() {
    let got = after(
        &format!(
            "{KEEP} var seen = [], n = 0, busy = false, P = Promise, sent = 0;
            var body = new R(new RS({{ pull(c) {{ if (sent++) c.close(); else c.enqueue(new U8([104, 105])); }} }}));
            var text = R.prototype.text;
            dp(Object.prototype, 'then', {{ __proto__: null, configurable: true, get() {{
                if (this !== null && typeof this === 'object' && (this instanceof U8 || this instanceof ArrayBuffer || hasOwn(this, 'done') || hasOwn(this, 'v'))) got += 'then ';
            }} }});
            dp(Promise.prototype, 'constructor', {{ __proto__: null, configurable: true, get() {{ if (!busy) {{ dp(seen, n++, {{ __proto__: null, value: this, configurable: true }}); }} return P; }} }});
            var result = text.call(body);
            then(result, x => {{
                out = x;
                busy = true;
                for (let i = 0; i < n; i++) if (seen[i] !== result) P_then.call(seen[i], v => {{ if (v !== null && typeof v === 'object') got += 'promise '; }}, () => {{}});
            }})"
        ),
        "got + '|' + out",
    );
    assert_eq!(got, "|hi");
}

/// Pasar un flujo con `postMessage` usa puertos que la pagina no ve, aunque cambie antes todo
/// lo de `MessageChannel`, `MessagePort` y `MessageEvent`.
#[test]
fn transferred_streams_use_ports_the_page_cannot_reach() {
    let got = after(
        &format!(
            "{KEEP} var MC = MessageChannel, post = window.postMessage, listen = window.addEventListener, dataOf = gopd(MessageEvent.prototype, 'data').get, later;
            listen.call(window, 'message', e => {{
                const v = dataOf.call(e);
                if (v === 'fin') return;
                if (v.length === 3) {{
                    then(v[0].getReader().read(), x => out += x.value);
                    var w = v[1].getWriter(); w.write('b'); w.close();
                }} else later = v;
            }});
            var spyOn = (o, k) => {{ const d = gopd(o, k); if (d === undefined) return;
                if (d.value !== undefined) dp(o, k, {{ __proto__: null, configurable: true, writable: true, value: function (...a) {{ got += k + ' '; return d.value.apply(this, a); }} }});
                else dp(o, k, {{ __proto__: null, configurable: true, get: d.get && function () {{ got += 'get-' + k + ' '; return d.get.call(this); }},
                    set: d.set && function (v) {{ got += 'set-' + k + ' '; d.set.call(this, v); }} }}); }};
            window.MessageChannel = function () {{ got += 'MessageChannel '; return new MC(); }};
            spyOn(MC.prototype, 'port1'); spyOn(MC.prototype, 'port2');
            for (const k of ['postMessage', 'close', 'start', 'onmessage', 'onmessageerror']) spyOn(MessagePort.prototype, k);
            spyOn(MessageEvent.prototype, 'data');
            var it = Array.prototype[Symbol.iterator];
            Array.prototype[Symbol.iterator] = function () {{ for (let i = 0; i < this.length; i++) if (this[i] instanceof MessagePort) got += 'iterator '; return it.call(this); }};
            var rs = new RS({{ start(c) {{ c.enqueue('a'); c.close(); }} }});
            var ws = new WS({{ write(v) {{ out += v; }} }});
            var ts = new TS();
            post.call(window, [rs, ws, ts], '*', [rs, ws, ts])"
        ),
        "got + '|' + out.split('').sort().join('')",
    );
    assert_eq!(got, "|ab");
}

/// El cuerpo que es un flujo se lee con el `Response` de siempre, no con el que ponga la pagina.
#[test]
fn a_stream_body_is_consumed_with_the_original_response() {
    let got = after(
        &format!(
            "{KEEP} var body = new R(new RS({{ start(c) {{ c.enqueue(new U8([104, 105])); c.close(); }} }}), {{ headers: {{ 'content-type': 'text/plain' }} }});
            var text = R.prototype.text;
            window.Response = function (...a) {{ got += 'Response '; return new R(...a); }};
            R.prototype.text = function () {{ got += 'text '; return Promise.resolve('x'); }};
            for (const k of ['status', 'statusText']) dp(Object.prototype, k, {{ __proto__: null, configurable: true, get() {{ got += k + ' '; }} }});
            then(text.call(body), x => out = x)"
        ),
        "got + '|' + out",
    );
    assert_eq!(got, "|hi");
}

/// Cargar el modulo no llama a `includes` ni al iterador que ponga la pagina.
#[test]
fn loading_the_module_does_not_use_the_page_iterators() {
    // Sin `KEEP`: nombrar `ReadableStream` ya cargaria el modulo.
    let got = after(
        "var it = Array.prototype[Symbol.iterator], inc = Array.prototype.includes, n = 0;
            Array.prototype.includes = function (...a) { n++; return inc.apply(this, a); };
            Array.prototype[Symbol.iterator] = function () { n++; return it.call(this); };
            new ReadableStream(); new TextEncoderStream()",
        "String(n)",
    );
    assert_eq!(got, "0");
}

/// Un flujo de compresion del que solo quedan `readable` y `writable` sigue sirviendo aunque se
/// recoja la memoria: su codec no depende del objeto `CompressionStream`.
#[test]
fn a_compression_stream_outlives_its_wrapper_object() {
    let got = after(
        "var w, r, out = '';
        (() => { const cs = new CompressionStream('gzip'); w = cs.writable.getWriter(); r = cs.readable; })();
        for (let i = 0; i < 3e5; i++) ({ a: [i] });
        setTimeout(() => {
            for (let i = 0; i < 3e5; i++) ({ a: [i] });
            w.write(new Uint8Array([104])).catch(e => out += 'E ' + e); w.close().catch(e => out += 'E ' + e);
            new Response(r).arrayBuffer().then(b => out += b.byteLength > 10 ? 'ok' : b.byteLength, e => out += 'E ' + e);
        }, 50)",
        "out",
    );
    assert_eq!(got, "ok");
}

/// Con todo lo de fabrica cambiado (los mismos chivatos que las demas pruebas de scripts
/// internos), usar los flujos no llama a nada de la pagina.
#[test]
fn nothing_in_streams_goes_through_the_page() {
    let mut t = page();
    t.js(TRAPS);
    t.js("var log = '', P_then = Promise.prototype.then, R = Response, RS = ReadableStream, WS = WritableStream, TS = TransformStream, U8 = Uint8Array, post = window.postMessage, listen = window.addEventListener, dataOf = Object.getOwnPropertyDescriptor(MessageEvent.prototype, 'data').get, text = R.prototype.text;
        var then = (p, f) => { on = false; Ap(P_then, p, [f, e => { log += 'E' + e; }]); on = true; };
        var bytes = new U8([104, 105]), list = [1];
        var go = () => {
            spy();
            // Poner mas chivatos no es usarlos.
            on = false;
            trap(TextDecoder.prototype, 'TextDecoder'); trap(TextEncoder.prototype, 'TextEncoder'); trap(FinalizationRegistry.prototype, 'FinalizationRegistry');
            trap(MessagePort.prototype, 'MessagePort'); trap(MessageChannel.prototype, 'MessageChannel'); trap(MessageEvent.prototype, 'MessageEvent');
            trap(Response.prototype, 'Response'); trap(Headers.prototype, 'Headers');
            on = true;
            const read = (s, f) => then(s.getReader().read(), f);
            const enc = new TextEncoderStream(), dec = new TextDecoderStream();
            read(enc.readable.pipeThrough(dec), x => { log += x.value; });
            const w = enc.writable.getWriter(); w.write('a'); w.close();
            const gz = new CompressionStream('gzip'), un = new DecompressionStream('gzip');
            // Los diccionarios sin prototipo: los miembros que se leen de ellos son los de la pagina.
            const src = new RS({ __proto__: null, start(c) { c.enqueue(bytes); c.close(); } });
            then(Ap(text, new R(src.pipeThrough(gz).pipeThrough(un)), []), x => { log += x; });
            const rs = new RS({ __proto__: null, start(c) { c.enqueue('t'); c.close(); } });
            on = false; Ap(listen, window, ['message', e => { const v = Ap(dataOf, e, []); on = true; read(v, x => { log += x.value; }); }]); Ap(post, window, [rs, '*', [rs]]); on = true;
            const two = new RS({ __proto__: null, start(c) { c.enqueue('2'); c.close(); } }).tee();
            read(two[0], x => { log += x.value; }); read(two[1], x => { log += x.value; });
            log += new TextDecoderStream().encoding;
        };
        go(); ''");
    for _ in 0..20 {
        t.tick(20).settle();
    }
    t.js("on = false; ''");
    assert_eq!(t.js("log.length + ' ' + log.includes('hi') + ' ' + log.includes('utf-8')"), "11 true true", "{}", t.js("log"));
    assert_eq!(t.js("seen.filter(k => k !== 'Object.prototype.then').join(' ')"), "");
}
