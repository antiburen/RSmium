//! Flujos: de bytes con lectores BYOB, canalizaciones con errores y senales, compresion y el
//! cuerpo de una respuesta como flujo de bytes.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::{FetchRequest, RequestId, ResponseHead, Window, WindowOptions};

fn respond(w: &mut Window, id: RequestId, body: &[u8]) {
    let head = ResponseHead {
        url: "https://example.test/cuerpo".into(),
        status: 200,
        status_text: "OK".into(),
        headers: vec![("Content-Type".into(), "text/plain".into())],
        response_type: "basic".into(),
        redirected: false,
    };
    w.fetch_response(id, &head);
    w.fetch_data(id, body);
    w.fetch_finished(id, true);
}

#[test]
fn byte_streams_and_byob_readers() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        eq(typeof ReadableStream.from, 'undefined');
        throws(() => new ReadableStream().getReader({ mode: 'byob' }), 'TypeError');
        throws(() => new ReadableStream({ type: 'bytes' }, { size() { return 1; } }), 'RangeError');
        window.log = [];
        let n = 0;
        const rs = new ReadableStream({ type: 'bytes', pull(c) {
          const r = c.byobRequest;
          if (++n > 3) { c.close(); r.respond(0); return; }
          r.view[0] = n; r.view[1] = n * 10; r.respond(2);
        } });
        const reader = rs.getReader({ mode: 'byob' });
        (async () => {
          let buffer = new ArrayBuffer(4), got = [];
          for (;;) {
            const first = buffer;
            const { value, done } = await reader.read(new Uint8Array(buffer));
            if (first.byteLength !== 0) log.push('no separado');
            if (done) break;
            got.push(...value);
            buffer = value.buffer;
          }
          log.push('byob:' + got.join());
        })();
        const auto = new ReadableStream({ type: 'bytes', autoAllocateChunkSize: 8, pull(c) { c.byobRequest.view[0] = 7; c.byobRequest.respond(1); c.close(); } });
        auto.getReader().read().then(x => log.push('auto:' + x.value.join() + ':' + x.value.buffer.byteLength));
        const [a, b] = new ReadableStream({ type: 'bytes', start(c) { c.enqueue(new Uint8Array([1, 2, 3])); c.close(); } }).tee();
        (async () => {
          const ra = a.getReader({ mode: 'byob' });
          const x = await ra.read(new Uint16Array(4));
          const y = await b.getReader().read();
          log.push('tee:' + x.value.constructor.name + x.value.byteLength + ':' + y.value.join() + ':' + (x.value.buffer !== y.value.buffer));
        })().catch(e => log.push('tee falla ' + e.message));
        "#,
    );
    w.run_tasks(10);
    js(&mut w, "1");
    assert_eq!(js(&mut w, "log.sort().join('|')"), "auto:7:8|byob:1,10,2,20,3,30|tee:Uint16Array2:1,2,3:true");
}

#[test]
fn piping_errors_signals_and_iteration() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        window.log = [];
        const ac = new AbortController();
        const endless = new ReadableStream({ cancel(r) { log.push('cancelado:' + r.name); } });
        const sink = new WritableStream({ abort(r) { log.push('abortado:' + r.name); } });
        endless.pipeTo(sink, { signal: ac.signal }).catch(e => log.push('pipe:' + e.name + ':' + endless.locked + sink.locked));
        ac.abort();
        const src = new ReadableStream({ start(c) { c.error(new Error('origen')); } });
        const dst = new WritableStream({ abort(r) { log.push('destino:' + r.message); } });
        src.pipeTo(dst).catch(e => log.push('falla:' + e.message));
        const keep = new ReadableStream({ start(c) { c.enqueue(1); c.enqueue(2); }, cancel() { log.push('no'); } });
        (async () => {
          for await (const v of keep.values({ preventCancel: true })) { log.push('it:' + v); break; }
          log.push('libre:' + !keep.locked + (await keep.getReader().read()).value);
        })();
        const t = new TransformStream({ start(c) { c.enqueue('antes'); c.terminate(); } });
        t.readable.getReader().read().then(x => log.push('trans:' + x.value));
        t.writable.getWriter().write(1).catch(e => log.push('escritura:' + e.name));
        eq(new CountQueuingStrategy({ highWaterMark: 3 }).size(), 1);
        eq(new ByteLengthQueuingStrategy({ highWaterMark: 3 }).size(new Uint8Array(5)), 5);
        eq(ReadableStreamDefaultReader.length, 1);
        "#,
    );
    w.run_tasks(10);
    js(&mut w, "1");
    assert_eq!(
        js(&mut w, "log.sort().join('|')"),
        "abortado:AbortError|cancelado:AbortError|destino:origen|escritura:TypeError|falla:origen|it:1|libre:true2|pipe:AbortError:falsefalse|trans:antes"
    );
}

#[test]
fn compression_and_the_body_of_a_response() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        throws(() => new CompressionStream('brotli'), 'TypeError');
        window.log = [];
        const text = 'hola '.repeat(200);
        for (const format of ['deflate', 'deflate-raw', 'gzip']) {
          (async () => {
            const packed = await new Response(new Blob([text]).stream().pipeThrough(new CompressionStream(format))).arrayBuffer();
            const back = await new Response(new Blob([packed]).stream().pipeThrough(new DecompressionStream(format))).text();
            log.push(format + ':' + (packed.byteLength < 100) + (back === text));
          })().catch(e => log.push(format + ' falla ' + e.message));
        }
        const d = new DecompressionStream('gzip');
        const wr = d.writable.getWriter();
        wr.write(new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12])).catch(() => {});
        d.readable.getReader().read().catch(e => log.push('basura:' + e.name));
        fetch('cuerpo').then(async r => {
          const reader = r.body.getReader({ mode: 'byob' });
          const x = await reader.read(new Uint8Array(16));
          log.push('red:' + new TextDecoder().decode(x.value) + ':' + r.bodyUsed);
        });
        "#,
    );
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    respond(&mut w, reqs[0].0, b"abc");
    w.run_tasks(20);
    js(&mut w, "1");
    assert_eq!(js(&mut w, "log.sort().join('|')"), "basura:TypeError|deflate-raw:truetrue|deflate:truetrue|gzip:truetrue|red:abc:true");
}

#[test]
fn transferred_streams() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        window.log = [];
        const { port1, port2 } = new MessageChannel();
        const readable = new ReadableStream({ start(c) { c.enqueue('uno'); c.enqueue('dos'); c.close(); } });
        let written;
        const writable = new WritableStream({ write(chunk) { written = chunk; }, close() { log.push('escrito:' + written); }, abort(r) { log.push('abortado:' + r); } });
        const transform = new TransformStream({ transform(chunk, c) { c.enqueue(chunk.toUpperCase()); } });
        const cancelled = new ReadableStream({ cancel(r) { log.push('cancelado:' + r); } });
        port2.onmessage = async e => {
          const { r, w, t, c } = e.data;
          log.push('puertos:' + e.ports.length);
          const reader = r.getReader();
          log.push('leido:' + (await reader.read()).value + (await reader.read()).value + (await reader.read()).done);
          const out = w.getWriter();
          await out.write('tres');
          await out.close();
          const through = t.writable.getWriter();
          through.write('cuatro');
          log.push('transformado:' + (await t.readable.getReader().read()).value);
          c.cancel('fuera');
        };
        port1.postMessage({ r: readable, w: writable, t: transform, c: cancelled }, [readable, writable, transform, cancelled]);
        log.push('bloqueados:' + readable.locked + writable.locked);
        throws(() => port1.postMessage(readable, [readable]), 'DataCloneError');
        throws(() => port1.postMessage(new ReadableStream()), 'DataCloneError');
        "#,
    );
    w.run_tasks(100);
    js(&mut w, "1");
    assert_eq!(js(&mut w, "log.join('|')"), "bloqueados:truetrue|puertos:0|leido:unodostrue|escrito:tres|transformado:CUATRO|cancelado:fuera");
}

#[test]
fn transferred_pair_and_cloned_dom_exceptions() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        window.log = [];
        const { port1, port2 } = new MessageChannel();
        const pair = new TransformStream();
        port2.onmessage = async e => {
          if (e.data instanceof DOMException) { log.push('dom:' + e.data.name + ':' + e.data.message); return; }
          const reader = e.data.readable.getReader(), writer = e.data.writable.getWriter();
          const sent = Promise.all([writer.write('hola'), writer.close()]);
          log.push('par:' + (await reader.read()).value + (await reader.read()).done);
          await sent;
          log.push('cerrado');
        };
        port1.postMessage({ writable: pair.writable, readable: pair.readable }, [pair.writable, pair.readable]);
        port1.postMessage(new DOMException('mal', 'DataError'));
        const copy = structuredClone(new DOMException('peor', 'AbortError'));
        log.push('clon:' + copy.name + ':' + copy.message + ':' + (copy instanceof DOMException));
        "#,
    );
    w.run_tasks(100);
    js(&mut w, "1");
    assert_eq!(js(&mut w, "log.sort().join('|')"), "cerrado|clon:AbortError:peor:true|dom:DataError:mal|par:holatrue");
}

/// Lo que se manda a un puerto mientras aun va dentro de un mensaje a la propia ventana no se pierde.
#[test]
fn transfer_through_the_own_window() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        window.log = [];
        const pair = new TransformStream();
        const channel = new MessageChannel();
        addEventListener('message', async e => {
          if (e.data === 'port') { e.ports[0].onmessage = m => log.push('held:' + m.data); return; }
          const reader = e.data.readable.getReader(), writer = e.data.writable.getWriter();
          const sent = Promise.all([writer.write('hola'), writer.close()]);
          log.push('pair:' + (await reader.read()).value + (await reader.read()).done);
          await sent;
          log.push('closed');
        });
        postMessage({ writable: pair.writable, readable: pair.readable }, '*', [pair.writable, pair.readable]);
        postMessage('port', '*', [channel.port2]);
        channel.port1.postMessage('a');
        "#,
    );
    for _ in 0..3 {
        w.run_tasks(100);
        js(&mut w, "1");
    }
    assert_eq!(js(&mut w, "log.sort().join('|')"), "closed|held:a|pair:holatrue");
}

/// Las etiquetas del serializado (flujos, `DOMException`, buffers redimensionables, memoria
/// compartida) no se pisan: todo junto en un mensaje y por dentro de un flujo transferido.
#[test]
fn transferred_streams_with_resizable_and_shared_buffers() {
    let (mut w, _) = window_with(
        "<!DOCTYPE html><body></body>",
        WindowOptions { url: "https://example.test/dir/page.html".into(), cross_origin_isolated: true, ..Default::default() },
    );
    check(
        &mut w,
        r#"
        window.log = [];
        const ab = new ArrayBuffer(4, { maxByteLength: 31 }), moved = new ArrayBuffer(2, { maxByteLength: 33 });
        const shared = new SharedArrayBuffer(3);
        const chunk = () => ({ ab, track: new Uint8Array(ab), shared, error: new DOMException('m', 'DataError') });
        const stream = new ReadableStream({ start(c) { c.enqueue(chunk()); c.close(); } });
        const { port1, port2 } = new MessageChannel(), other = new MessageChannel();
        const describe = v => [v.ab.resizable, v.ab.maxByteLength, v.track.length, v.shared instanceof SharedArrayBuffer, v.shared.byteLength, v.error.name].join();
        port2.onmessage = async e => {
          const d = e.data;
          log.push('message:' + describe(d.chunk) + ',' + d.moved.resizable + d.moved.maxByteLength + ',ports:' + e.ports.length);
          d.chunk.ab.resize(8);
          log.push('tracks:' + d.chunk.track.length);
          const x = await d.stream.getReader().read();
          log.push('chunk:' + describe(x.value));
        };
        port1.postMessage({ chunk: chunk(), stream, moved, port: other.port2 }, [moved, stream, other.port2]);
        log.push('detached:' + moved.detached + stream.locked);
        "#,
    );
    for _ in 0..3 {
        w.run_tasks(100);
        js(&mut w, "1");
    }
    assert_eq!(js(&mut w, "log.join('|')"), "detached:truetrue|message:true,31,4,true,3,DataError,true33,ports:1|tracks:8|chunk:true,31,4,true,3,DataError");
}

/// El modulo de flujos no se evalua hasta que algo lo usa, y leer un cuerpo sin mirar `body` no
/// cuenta. Lo que la pagina cambie antes de cargarlo (`Promise`, `WeakMap`) no ve su interior.
#[test]
fn the_module_loads_on_first_use() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        window.log = [];
        window.lazy = () => Object.getOwnPropertyDescriptor(window, 'ReadableStream').get !== undefined;
        assert(lazy() && Object.getOwnPropertyNames(window).includes('CompressionStream'));
        window.TransformStream = 'mine';
        fetch('cuerpo').then(async r => {
          log.push('text:' + await r.text() + lazy());
          log.push('native:' + await new Response('{"a":1}').json().then(j => j.a) + await new Blob(['b']).text() + lazy());
          const Real = WeakMap, then = Promise.prototype.then;
          let seen = 0;
          WeakMap.prototype.get = WeakMap.prototype.set = () => { seen++; };
          window.Promise.prototype.then = function (...a) { seen++; return then.apply(this, a); };
          const before = seen;
          const stream = new Response('cuerpo').body;
          const reader = stream.getReader();
          const own = seen;
          Promise.prototype.then = then;
          log.push('stream:' + (await reader.read()).value.length + lazy() + (own - before));
          log.push('kept:' + TransformStream);
        });
        "#,
    );
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    respond(&mut w, reqs[0].0, b"abc");
    w.run_tasks(20);
    js(&mut w, "1");
    assert_eq!(js(&mut w, "log.join('|')"), "text:abctrue|native:1btrue|stream:6false0|kept:mine");
}

/// El modulo se carga con la pagina ya en marcha: lo que ella haya puesto en `Object.prototype` no
/// puede romper su definicion.
#[test]
fn a_polluted_object_prototype_does_not_break_the_late_load() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        window.log = [];
        Object.prototype.get = Object.prototype.set = Object.prototype.extra = () => 0;
        Object.prototype.__defineGetter__('then', () => { delete Object.prototype.then; return undefined; });
        const stream = new ReadableStream({ start(c) { c.enqueue('a'); c.close(); } });
        delete Object.prototype.get; delete Object.prototype.set; delete Object.prototype.extra;
        log.push(Object.prototype.toString.call(stream), typeof new TransformStream().readable.pipeTo);
        stream.getReader().read().then(r => log.push(r.value));
        "#,
    );
    js(&mut w, "1");
    assert_eq!(js(&mut w, "log.join()"), "[object ReadableStream],function,a");
}
