//! IndexedDB de extremo a extremo sin procesos: la ventana habla con un `rsm_idb::Backend` en
//! el mismo hilo, como lo haria con el navegador.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_idb::tlv::Stream;
use rsm_idb::{Backend, Client};
use rsm_webapi::*;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const ORIGIN: &str = "https://example.test";

/// El "navegador": el motor y la corriente de cada contexto.
struct Browser {
    b: Backend,
    streams: HashMap<(u32, u32), Stream>,
}

impl Browser {
    fn new() -> Browser {
        let mut b = Backend::new(idb_extractor());
        b.set_injector(idb_injector());
        Browser { b, streams: HashMap::new() }
    }

    /// Entrega lo enviado por la ventana `page` y devuelve las respuestas.
    fn serve(&mut self, page: u32, w: &mut Window, sh: &Shared) -> bool {
        let msgs: Vec<(u32, Vec<u8>)> = std::mem::take(&mut *sh.idb.borrow_mut());
        let any = !msgs.is_empty();
        let origin = (ORIGIN.to_string(), ORIGIN.to_string());
        for (ctx, data) in msgs {
            let frames = self.streams.entry((page, ctx)).or_default().push(&data).expect("corriente valida");
            for f in frames {
                self.b.handle(Client { host: 1, page, doc: 1, ctx }, &origin, f).expect("mensaje valido");
            }
        }
        for (c, bytes) in self.b.take_out() {
            assert_eq!(c.page, page);
            w.idb_message(c.ctx, &bytes);
        }
        any
    }
}

/// Atiende tareas e IndexedDB hasta que `done` sea verdad.
fn pump(w: &mut Window, sh: &Shared, br: &mut Browser, mut done: impl FnMut(&mut Window) -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        w.run_tasks(1000);
        br.serve(1, w, sh);
        w.run_tasks(1000);
        if done(w) {
            return;
        }
        assert!(Instant::now() < end, "tiempo agotado; consola: {:?}; log: {}", sh.console.borrow(), js(w, "JSON.stringify(self.log)"));
        if w.next_wakeup().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn finished(w: &mut Window) -> bool {
    js(w, "String(self.done === true)") == "true"
}

fn run(src: &str) -> (String, Vec<String>) {
    run_with(src, WindowOptions { url: format!("{ORIGIN}/a.html"), ..Default::default() })
}

fn run_with(src: &str, opts: WindowOptions) -> (String, Vec<String>) {
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", opts);
    let mut br = Browser::new();
    js(
        &mut w,
        &format!(
            "self.log = []; self.done = false; {ASSERT}\n(async () => {{ try {{ {src} }} catch (e) {{ log.push('EXC ' + e.name + ': ' + e.message); }} self.done = true; }})();"
        ),
    );
    pump(&mut w, &sh, &mut br, finished);
    (js(&mut w, "log.join('\\n')"), errors(&sh))
}

/// Promesa de una peticion.
const P: &str = r#"
const p = r => new Promise((res, rej) => { r.onsuccess = () => res(r.result); r.onerror = e => { e.preventDefault(); rej(r.error); }; });
const done = t => new Promise((res, rej) => { t.oncomplete = () => res(); t.onabort = () => rej(t.error); });
"#;

#[test]
fn basic_crud_indexes_and_cursors() {
    let (log, errs) = run(&format!(
        "{P}
        const req = indexedDB.open('db1', 3);
        req.onupgradeneeded = e => {{
          log.push('upgrade ' + e.oldVersion + '->' + e.newVersion + ' ' + (e instanceof IDBVersionChangeEvent));
          const db = req.result;
          const s = db.createObjectStore('people', {{ keyPath: 'id' }});
          s.createIndex('by_name', 'name', {{ unique: false }});
          s.createIndex('by_tags', 'tags', {{ multiEntry: true }});
          db.createObjectStore('auto', {{ keyPath: 'k.n', autoIncrement: true }});
          log.push('stores ' + [...db.objectStoreNames].join(','));
        }};
        const db = await p(req);
        log.push('version ' + db.version + ' ' + db.name);
        let t = db.transaction(['people', 'auto'], 'readwrite');
        const s = t.objectStore('people');
        for (let i = 0; i < 20; i++) s.put({{ id: i, name: 'n' + (i % 5), tags: ['a', i % 2 ? 'odd' : 'even'], when: new Date(1000 * i), blob: new Blob(['x' + i], {{ type: 'text/plain' }}), m: new Map([[i, 'v']]) }});
        const a = t.objectStore('auto');
        const k1 = await p(a.add({{ v: 1 }}));
        const k2 = await p(a.put({{ v: 2, k: {{ n: 10 }} }}));
        const k3 = await p(a.add({{ v: 3 }}));
        log.push('auto ' + k1 + ' ' + k2 + ' ' + k3);
        const dup = s.add({{ id: 3 }});
        dup.onerror = e => {{ log.push('dup ' + dup.error.name); e.preventDefault(); }};
        await done(t);
        log.push('committed');
        t = db.transaction('people');
        const st = t.objectStore('people');
        const v = await p(st.get(7));
        log.push('get ' + v.name + ' ' + (v.when instanceof Date) + ' ' + v.when.getTime() + ' ' + (v.blob instanceof Blob) + ' ' + v.blob.size + ' ' + v.m.get(7));
        log.push('text ' + await v.blob.text());
        log.push('count ' + await p(st.count()) + ' ' + await p(st.index('by_name').count('n2')) + ' ' + await p(st.index('by_tags').count('odd')));
        log.push('range ' + (await p(st.getAllKeys(IDBKeyRange.bound(5, 9, true, false)))).join(','));
        log.push('idxkeys ' + (await p(st.index('by_name').getAllKeys('n1'))).join(','));
        const seen = [];
        await new Promise(res => {{
          const c = st.index('by_name').openCursor(null, 'prevunique');
          c.onsuccess = () => {{ const cur = c.result; if (!cur) return res(); seen.push(cur.key + ':' + cur.primaryKey); cur.continue(); }};
        }});
        log.push('cursor ' + seen.join(' '));
        const all = [];
        await new Promise(res => {{
          const c = st.openCursor();
          c.onsuccess = () => {{ const cur = c.result; if (!cur) return res(); all.push(cur.value.id); cur.continue(); }};
        }});
        log.push('all ' + all.length + ' ' + all.slice(0, 4).join(','));
        const au = await p(db.transaction('auto').objectStore('auto').getAll());
        log.push('inject ' + au.map(x => x.k.n + '/' + x.v).join(','));
        log.push('cmp ' + indexedDB.cmp([1, 'a'], [1, 'b']) + ' ' + indexedDB.cmp(new Date(0), 5) + ' ' + indexedDB.cmp('a', new Uint8Array([1])));
        const dbs = await indexedDB.databases();
        log.push('dbs ' + JSON.stringify(dbs));
        db.close();
        const del = indexedDB.deleteDatabase('db1');
        await new Promise(res => {{ del.onsuccess = e => {{ log.push('deleted ' + e.oldVersion + ' ' + e.newVersion); res(); }}; }});
        log.push('dbs ' + JSON.stringify(await indexedDB.databases()));
        "
    ));
    let want = "upgrade 0->3 true
stores auto,people
version 3 db1
auto 1 10 11
dup ConstraintError
committed
get n2 true 7000 true 2 v
text x7
count 20 4 10
range 6,7,8,9
idxkeys 1,6,11,16
cursor n4:4 n3:3 n2:2 n1:1 n0:0
all 20 0,1,2,3
inject 1/1,10/2,11/3
cmp -1 1 -1
dbs [{\"name\":\"db1\",\"version\":3}]
deleted 3 null
dbs []";
    assert_eq!(log, want, "errores: {errs:?}");
}

#[test]
fn abort_rollback_and_errors() {
    let (log, errs) = run(&format!(
        "{P}
        const req = indexedDB.open('db2');
        req.onupgradeneeded = () => req.result.createObjectStore('s');
        const db = await p(req);
        let t = db.transaction('s', 'readwrite');
        t.objectStore('s').put('a', 1);
        t.objectStore('s').put('b', 2);
        t.abort();
        try {{ await done(t); }} catch (e) {{ log.push('abort ' + e); }}
        log.push('after ' + await p(db.transaction('s').objectStore('s').count()));
        // Sin preventDefault, un error aborta la transaccion.
        t = db.transaction('s', 'readwrite');
        t.objectStore('s').add('x', 1);
        const r = t.objectStore('s').add('y', 1);
        let ev = [];
        r.onerror = () => ev.push('req');
        t.onerror = () => ev.push('txn');
        db.onerror = () => ev.push('db');
        await new Promise(res => {{ t.onabort = () => res(); }});
        log.push('bubbled ' + ev.join(',') + ' ' + t.error.name);
        log.push('count ' + await p(db.transaction('s').objectStore('s').count()));
        // Excepciones sincronas.
        t = db.transaction('s', 'readonly');
        throws(() => t.objectStore('s').put('z', 3), 'ReadOnlyError');
        throws(() => t.objectStore('nope'), 'NotFoundError');
        throws(() => t.objectStore('s').get(), 'TypeError');
        throws(() => t.objectStore('s').get(undefined), 'DataError');
        throws(() => t.objectStore('s').get({{}}), 'DataError');
        throws(() => db.transaction([]), 'InvalidAccessError');
        throws(() => db.transaction('s', 'bogus'), 'TypeError');
        throws(() => t.objectStore('s').put(() => 1, 1), 'ReadOnlyError');
        await done(t);
        throws(() => t.objectStore('s').get(1), 'InvalidStateError');
        const t2 = db.transaction('s', 'readwrite');
        throws(() => t2.objectStore('s').put(Symbol(), 1), 'DataCloneError');
        await new Promise(r => setTimeout(r, 0));
        throws(() => t2.objectStore('s').get(1), 'TransactionInactiveError');
        // Version menor.
        try {{ await p(indexedDB.open('db2', 0)); }} catch (e) {{ log.push('v0 ' + e.name); }}
        db.close();
        try {{ (await p(indexedDB.open('db2', 1))).close(); log.push('v1 ok'); }} catch (e) {{ log.push('v1 ' + e.name); }}
        const r2 = indexedDB.open('db2', 2);
        r2.onupgradeneeded = () => {{ r2.transaction.objectStore('s').put('q', 9); throw new Error('boom'); }};
        try {{ await p(r2); }} catch (e) {{ log.push('upgrade threw ' + e.name); }}
        const r3 = indexedDB.open('db2');
        const db3 = await p(r3);
        log.push('version ' + db3.version);
        "
    ));
    assert_eq!(
        log, "abort null\nafter 0\nbubbled req,txn,db ConstraintError\ncount 0\nv0 TypeError\nv1 ok\nupgrade threw AbortError\nversion 1",
        "errores: {errs:?}"
    );
}

#[test]
fn versionchange_and_blocked() {
    let (log, _) = run(&format!(
        "{P}
        const a = await p(indexedDB.open('db3', 1));
        const b = await p(indexedDB.open('db3', 1));
        a.onversionchange = e => log.push('a vc ' + e.oldVersion + '->' + e.newVersion);
        b.onversionchange = e => {{ log.push('b vc'); b.close(); }};
        const r = indexedDB.open('db3', 2);
        r.onblocked = e => {{ log.push('blocked ' + e.oldVersion + '->' + e.newVersion); a.close(); }};
        r.onupgradeneeded = () => log.push('upgrade');
        const c = await p(r);
        log.push('open ' + c.version);
        "
    ));
    assert_eq!(log, "a vc 1->2\nb vc\nblocked 1->2\nupgrade\nopen 2");
}

#[test]
fn promises_keep_transaction_active() {
    // Una promesa resuelta en onsuccess ve la transaccion activa (como hace la biblioteca idb).
    let (log, _) = run(&format!(
        "{P}
        const r = indexedDB.open('db4');
        r.onupgradeneeded = () => r.result.createObjectStore('s', {{ autoIncrement: true }});
        const db = await p(r);
        const t = db.transaction('s', 'readwrite');
        const s = t.objectStore('s');
        for (let i = 0; i < 5; i++) await p(s.add(i));
        log.push('n ' + await p(s.count()));
        await done(t);
        log.push('ok');
        "
    ));
    assert_eq!(log, "n 5\nok");
}

/// La clave generada se mete tambien en valores con objetos del navegador y errores con causa, sin
/// descolocar las referencias repetidas que vienen detras.
#[test]
fn claves_en_valores_con_errores_y_objetos_del_navegador() {
    let (log, errs) = run(&format!(
        "{P}
        const req = indexedDB.open('errores', 1);
        req.onupgradeneeded = () => req.result.createObjectStore('s', {{ keyPath: 'k.n', autoIncrement: true }});
        const db = await p(req);
        const t = db.transaction('s', 'readwrite');
        const shared = {{ z: 1 }}, why = new RangeError('motivo');
        const bare = new Error('m', {{ cause: why }});
        const value = {{ e: new DOMException('no', 'AbortError'), x: bare, p: new DOMPoint(1, 2), r: new DOMRectReadOnly(1, 2, 3, 4),
          q: new QuotaExceededError('lleno'), a: shared, b: shared, why }};
        const key = await p(t.objectStore('s').put(value));
        await done(t);
        const got = await p(db.transaction('s').objectStore('s').get(key));
        log.push(key + ' ' + got.k.n + ' ' + got.e.name + ' ' + got.x.cause.message + ' ' + (got.x.cause === got.why) + ' ' + (got.a === got.b) + ' ' + got.a.z);
        log.push([got.p.x, got.p.y, got.r.height, Object.getPrototypeOf(got.r) === DOMRectReadOnly.prototype, got.q.name].join());"
    ));
    assert_eq!(log, "1 1 AbortError motivo true true 1\n1,2,4,true,QuotaExceededError");
    assert!(errs.is_empty(), "{errs:?}");
}

#[test]
fn many_records_with_prefetching_cursor() {
    let (log, errs) = run(&format!(
        "{P}
        const r = indexedDB.open('db5');
        r.onupgradeneeded = () => r.result.createObjectStore('s');
        const db = await p(r);
        let t = db.transaction('s', 'readwrite');
        const s = t.objectStore('s');
        for (let i = 0; i < 3000; i++) s.put({{ i, pad: 'x'.repeat(20) }}, i);
        await done(t);
        t = db.transaction('s', 'readwrite');
        let n = 0, sum = 0;
        await new Promise(res => {{
          const c = t.objectStore('s').openCursor();
          c.onsuccess = () => {{
            const cur = c.result;
            if (!cur) return res();
            n++; sum += cur.value.i;
            if (cur.key === 10) cur.update({{ i: -10 }});
            if (cur.key === 20) cur.delete();
            cur.continue();
          }};
        }});
        log.push(n + ' ' + sum);
        log.push('v10 ' + (await p(t.objectStore('s').get(10))).i + ' has20 ' + (await p(t.objectStore('s').count(20))));
        "
    ));
    assert_eq!(log, format!("3000 {}\nv10 -10 has20 0", (0..3000).sum::<i32>()), "errores: {errs:?}");
}

#[test]
fn works_in_workers() {
    let (log, errs) = run(r#"
        const src = `
          const r = indexedDB.open('w1', 1);
          r.onupgradeneeded = () => r.result.createObjectStore('s').add({ hola: 'mundo' }, 1);
          r.onsuccess = () => {
            const db = r.result;
            const g = db.transaction('s').objectStore('s').get(1);
            g.onsuccess = () => { postMessage('worker ' + g.result.hola); db.close(); };
          };
          r.onerror = () => postMessage('error ' + r.error);
        `;
        const w = new Worker(URL.createObjectURL(new Blob([src])));
        const msg = await new Promise(res => { w.onmessage = e => res(e.data); });
        log.push(msg);
        // La ventana ve lo que escribio el worker.
        const db = await new Promise(res => { const r = indexedDB.open('w1'); r.onsuccess = () => res(r.result); });
        const v = await new Promise(res => { const g = db.transaction('s').objectStore('s').get(1); g.onsuccess = () => res(g.result); });
        log.push('window ' + v.hola);
        w.terminate();
    "#);
    assert_eq!(log, "worker mundo\nwindow mundo", "errores: {errs:?}");
}

/// Los nombres de almacenes e indices van en la `DOMStringList` de la plataforma, la misma de
/// `location.ancestorOrigins`: nativa, en ventanas y en workers.
#[test]
fn name_lists_are_the_native_dom_string_list() {
    let (log, errs) = run(r#"
        const src = `
          const tell = n => [n instanceof DOMStringList, String(DOMStringList.prototype.item).includes('[native code]'), [...n].join('+'), n.contains('b'), n.item(1), n.length].join();
          function open(name, done) {
            const r = indexedDB.open(name);
            r.onupgradeneeded = () => { r.result.createObjectStore('b'); r.result.createObjectStore('a'); };
            r.onsuccess = () => { done(tell(r.result.objectStoreNames)); r.result.close(); };
          }
        `;
        eval(src);
        log.push(await new Promise(res => open('n1', res)));
        const w = new Worker(URL.createObjectURL(new Blob([src + "open('n2', t => postMessage(t))"])));
        log.push(await new Promise(res => { w.onmessage = e => res(e.data); }));
        w.terminate();
    "#);
    assert_eq!(log, "true,true,a+b,true,b,2\ntrue,true,a+b,true,b,2", "errores: {errs:?}");
}

/// Rendimiento: `cargo test --release -p rsm-webapi --test idb -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_100k() {
    let (log, errs) = run(&format!(
        "{P}
        const r = indexedDB.open('bench');
        r.onupgradeneeded = () => r.result.createObjectStore('s');
        const db = await p(r);
        const N = 100000;
        let t0 = Date.now();
        const vals = [];
        for (let i = 0; i < N; i++) vals.push({{ i, nombre: 'registro ' + i, valor: i * 1.5 }});
        let t = db.transaction('s', 'readwrite');
        const s = t.objectStore('s');
        const t1 = Date.now();
        for (let i = 0; i < N; i++) s.put(vals[i], i);
        const t2 = Date.now();
        await done(t);
        const t3 = Date.now();
        log.push('put sincrono ' + Math.round(t2 - t1) + 'ms, hasta complete ' + Math.round(t3 - t1) + 'ms');
        t0 = Date.now();
        const all = await p(db.transaction('s').objectStore('s').getAll());
        log.push('getAll ' + Math.round(Date.now() - t0) + 'ms ' + all.length);
        t0 = Date.now();
        let n = 0;
        await new Promise(res => {{ const c = db.transaction('s').objectStore('s').openCursor(); c.onsuccess = () => {{ const cur = c.result; if (!cur) return res(); n++; cur.continue(); }}; }});
        log.push('cursor ' + Math.round(Date.now() - t0) + 'ms ' + n);
        t0 = Date.now();
        for (let i = 0; i < N; i++) N_SER(vals[i]);
        log.push('solo clonar ' + Math.round(Date.now() - t0) + 'ms');
        t = db.transaction('s', 'readonly');
        const s2 = t.objectStore('s');
        t0 = Date.now();
        for (let i = 0; i < N; i++) s2.count(i);
        log.push('100k count sincrono ' + Math.round(Date.now() - t0) + 'ms');
        await done(t);
        t0 = Date.now();
        for (let i = 0; i < N; i++) new EventTarget();
        log.push('100k EventTarget ' + Math.round(Date.now() - t0) + 'ms');
        t0 = Date.now();
        log.push('solo clonar ' + Math.round(Date.now() - t0) + 'ms');
        "
    ).replace("N_SER(vals[i])", "structuredClone(vals[i])"));
    eprintln!("{log}\n{errs:?}");
}

#[test]
fn open_connections_block_back_forward_cache() {
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", WindowOptions { url: format!("{ORIGIN}/a.html"), ..Default::default() });
    let mut br = Browser::new();
    assert!(!w.blocks_back_forward_cache());
    js(&mut w, "self.done = false; const r = indexedDB.open('bf'); r.onsuccess = () => { self.db = r.result; self.done = true; };");
    pump(&mut w, &sh, &mut br, finished);
    assert!(w.blocks_back_forward_cache(), "conexion abierta");
    js(&mut w, "db.close(); self.done = true;");
    pump(&mut w, &sh, &mut br, finished);
    w.run_tasks(10);
    assert!(!w.blocks_back_forward_cache(), "sin conexiones");
}

/// Con una conexion abierta, las tareas que no tocan IndexedDB no le preguntan si esta ocupado
/// (era una llamada a JavaScript tras cada tarea: un 5 % del JS al cargar AliExpress).
#[test]
fn unrelated_tasks_do_not_ask_indexeddb_if_busy() {
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", WindowOptions { url: format!("{ORIGIN}/a.html"), ..Default::default() });
    let mut br = Browser::new();
    js(&mut w, "self.done = false; const r = indexedDB.open('ocupada'); r.onsuccess = () => { self.db = r.result; self.done = true; };");
    pump(&mut w, &sh, &mut br, finished);
    js(&mut w, "self.n = 0; for (let i = 0; i < 500; i++) setTimeout(() => n++, 0);");
    let before = w.runtime().js_entries();
    w.run_tasks(500);
    let entries = w.runtime().js_entries() - before;
    assert_eq!(js(&mut w, "String(n)"), "500");
    // Una entrada por temporizador; antes, otra mas por tarea para preguntar a IndexedDB.
    assert!(entries < 700, "{entries} entradas en JS para 500 temporizadores");
    assert!(w.blocks_back_forward_cache(), "sigue abierta");
}

/// Una respuesta que no cabe en el heap al reconstruirla: la peticion se rechaza con
/// `UnknownError` en vez de quedarse pendiente.
#[test]
fn lectura_sin_memoria_rechaza_la_peticion() {
    let opts = WindowOptions { url: format!("{ORIGIN}/a.html"), limits: rsm_js::Limits { heap_bytes: 28 << 20, ..Default::default() }, ..Default::default() };
    let (log, _) = run_with(
        &format!(
            "{P}
        const req = indexedDB.open('m');
        req.onupgradeneeded = () => req.result.createObjectStore('s');
        const db = await p(req);
        self.big = 'x'.repeat(6 << 20);
        const t = db.transaction('s', 'readwrite');
        t.objectStore('s').put(big, 1);
        await done(t);
        // Lo vivo (la cadena, el valor guardado en forma serializada y este lastre) mas la
        // reserva para la cadena leida (12 MiB) no caben en el limite ni recogiendo la basura.
        self.ballast = 'y'.repeat(5 << 20);
        try {{ const v = await p(db.transaction('s').objectStore('s').get(1)); log.push('leida ' + v.length); }} catch (e) {{ log.push('rechazada ' + e.name); }}"
        ),
        opts,
    );
    assert_eq!(log, "rechazada UnknownError");
}

/// `idb.js` se evalua al primer uso de IndexedDB: un `SharedArrayBuffer` que la pagina haya puesto antes
/// (un polyfill) no cambia que es una clave, ni aislada ni sin aislar.
#[test]
fn claves_con_un_shared_array_buffer_puesto_por_la_pagina() {
    let own = ["function () {}", "class {}", "() => {}", "{}", "null", "undefined", "class { get byteLength() { return 1; } }"];
    for isolated in [false, true] {
        for own in own {
            let opts = WindowOptions { url: format!("{ORIGIN}/a.html"), cross_origin_isolated: isolated, ..Default::default() };
            let (log, errs) = run_with(
                &format!(
                    "{P}
                    const Real = globalThis.SharedArrayBuffer;
                    globalThis.SharedArrayBuffer = {own};
                    log.push(indexedDB.cmp(1, 2), indexedDB.cmp(new Uint8Array([1]), new Uint8Array([2]).buffer));
                    try {{ indexedDB.cmp({{}}, 1); }} catch (e) {{ log.push(e.name); }}
                    const gone = new ArrayBuffer(1); structuredClone(gone, {{ transfer: [gone] }});
                    try {{ indexedDB.cmp(gone, 1); }} catch (e) {{ log.push(e.name); }}
                    if (Real) {{
                      const sab = new Real(1); new Uint8Array(sab)[0] = 1;
                      log.push(indexedDB.cmp(sab, new Uint8Array([1])), indexedDB.cmp(new Uint8Array(sab), new Uint8Array([1])));
                      const req = indexedDB.open('sab');
                      req.onupgradeneeded = () => {{ const s = req.result.createObjectStore('s'); s.put('v', new Uint8Array([1])); s.put('w', new Uint8Array([2])); }};
                      const db = await p(req);
                      log.push(JSON.stringify(await p(db.transaction('s').objectStore('s').getAll(sab))));
                    }}"
                ),
                opts,
            );
            let want = if isolated { "-1\n-1\nDataError\nDataError\n0\n0\n[\"v\"]" } else { "-1\n-1\nDataError\nDataError" };
            assert_eq!(log, want, "{own} aislada={isolated}");
            assert!(errs.is_empty(), "{errs:?}");
        }
    }
}

/// Los eventos de IndexedDB no van a la ventana aunque la pagina haga que `super()` la devuelva.
#[test]
fn request_events_never_reach_the_window() {
    let (log, _) = run("for (const t of ['success', 'upgradeneeded']) self.addEventListener(t, e => log.push(e.type + ' ' + e.isTrusted));
        const R = IDBRequest; Object.setPrototypeOf(R, function () { return self; });
        indexedDB.open('x');
        await indexedDB.databases(); await indexedDB.databases();
        log.push('listo');");
    assert_eq!(log, "listo");
}
