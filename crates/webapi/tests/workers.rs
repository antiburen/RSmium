//! Workers dedicados: hilos propios, mensajes, red a traves de la pagina, errores, limites.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Recursos que sirve la red de mentira: URL -> (tipo, cuerpo).
type Net = HashMap<String, (&'static str, String)>;

/// Atiende la red y las tareas hasta que `done` diga que basta (o falla al agotar el tiempo).
fn pump(w: &mut Window, sh: &Shared, net: &Net, served: &mut usize, mut done: impl FnMut(&mut Window) -> bool) {
    // El plazo solo corta un cuelgue: hay pruebas que copian gigas, y con el equipo cargado tardan.
    let end = Instant::now() + Duration::from_secs(180);
    loop {
        w.run_tasks(1000);
        let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow()[*served..].to_vec();
        *served += reqs.len();
        for (id, r) in reqs {
            match net.get(&r.url) {
                Some((ct, body)) => {
                    let head = ResponseHead {
                        url: r.url.clone(),
                        status: 200,
                        status_text: "OK".into(),
                        headers: vec![("Content-Type".into(), ct.to_string())],
                        response_type: "basic".into(),
                        redirected: false,
                    };
                    w.fetch_response(id, &head);
                    w.fetch_data(id, body.as_bytes());
                    w.fetch_finished(id, true);
                }
                None if r.url.ends_with("/lento") => {}
                None => w.fetch_finished(id, false),
            }
        }
        if done(w) {
            return;
        }
        assert!(Instant::now() < end, "tiempo agotado; consola: {:?}", sh.console.borrow());
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn log_len(w: &mut Window) -> usize {
    js(w, "String(log.length)").parse().unwrap_or(0)
}

fn wait_log(w: &mut Window, sh: &Shared, net: &Net, served: &mut usize, n: usize) -> String {
    pump(w, sh, net, served, |w| log_len(w) >= n);
    js(w, "log.join('|')")
}

#[test]
fn eco_y_ambito_del_worker() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.log = [];
        const src = `
          const r = [];
          r.push(typeof document, typeof window, self === globalThis, self instanceof WorkerGlobalScope, self instanceof DedicatedWorkerGlobalScope);
          r.push(navigator.userAgent === ${JSON.stringify(navigator.userAgent)}, navigator.hardwareConcurrency, navigator.language, String(navigator instanceof WorkerNavigator), navigator.connection instanceof NetworkInformation);
          r.push(location.protocol, typeof location.href, name, typeof Worker, typeof SharedWorker, typeof importScripts, typeof localStorage);
          r.push(new TextEncoder().encode('hé').length, new URL('a', 'https://x.test/b/').href, typeof crypto.getRandomValues(new Uint8Array(4))[0]);
          r.push(typeof performance.now(), typeof fetch, typeof XMLHttpRequest, typeof Blob, structuredClone(new Map([[1, 2]])).get(1), btoa('hi'));
          onmessage = e => postMessage([e.data * 2, r.join(',')]);
        `;
        const w = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })), { name: 'calc' });
        w.onmessage = e => log.push(e.data[0], e.data[1]);
        w.postMessage(21);
        "#,
    );
    let r = wait_log(&mut w, &sh, &net, &mut served, 2);
    assert_eq!(
        r,
        "42|undefined,undefined,true,true,true,true,4,en-US,true,true,blob:,string,calc,undefined,undefined,function,undefined,3,https://x.test/b/a,number,number,function,function,function,2,aGk="
    );
    assert_eq!(check_names(&mut w), "Worker:function|WorkerGlobalScope:undefined|WorkerNavigator:undefined|SharedWorker:function");
}

/// `console` es una propiedad del propio global: preparar el ambito de un worker, que quita del global
/// lo que no existe en el, no se la lleva. Sin ella cae el script entero en su primera linea.
#[test]
fn un_worker_tiene_console() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.log = [];
        const src = `
          console.log('desde el worker');
          const d = Object.getOwnPropertyDescriptor(self, 'console');
          postMessage([typeof console, 'console' in self, d.writable, d.enumerable, d.configurable,
            ['log', 'warn', 'error', 'info', 'debug', 'time', 'assert'].every(k => typeof console[k] === 'function')].join());
        `;
        for (const type of ['classic', 'module']) {
          const w = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })), { type });
          w.onmessage = e => log.push(e.data);
          w.onerror = e => log.push(e.message);
        }
        "#,
    );
    let r = wait_log(&mut w, &sh, &net, &mut served, 2);
    assert_eq!(r, "object,true,true,false,true,true|object,true,true,false,true,true");
    assert_eq!(sh.console.borrow().iter().filter(|m| format!("{m:?}").contains("desde el worker")).count(), 2);
}

/// Hilos que leyeron el reloj espia de [`el_worker_mide_su_presupuesto_con_el_reloj_de_la_pagina`].
static SPY_THREADS: std::sync::Mutex<Vec<std::thread::ThreadId>> = std::sync::Mutex::new(Vec::new());

fn spy_clock() -> Option<Duration> {
    SPY_THREADS.lock().unwrap_or_else(|p| p.into_inner()).push(std::thread::current().id());
    rsm_sys::process::current_thread_cpu_time().ok()
}

/// El presupuesto de tiempo de la pagina se mide con el reloj que le da el anfitrion (en el
/// renderer, el de CPU de cada hilo), no con el de pared. Un worker dedicado no tiene presupuesto por
/// tarea, como en Chrome: su hilo no llega a leerlo.
#[test]
fn la_pagina_mide_su_presupuesto_con_su_reloj_y_el_worker_no_tiene_presupuesto() {
    let opts = WindowOptions { url: "https://example.test/dir/page.html".into(), budget_clock: Some(spy_clock), ..Default::default() };
    let (mut w, sh) = window_with("<!DOCTYPE html><html><body></body></html>", opts);
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.log = [];
        const w = new Worker(URL.createObjectURL(new Blob(['onmessage = e => postMessage(e.data + 1)'], { type: 'text/javascript' })));
        w.onmessage = e => log.push(e.data);
        w.postMessage(1);
        "#,
    );
    assert_eq!(wait_log(&mut w, &sh, &net, &mut served, 1), "2");
    let me = std::thread::current().id();
    let seen = SPY_THREADS.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert!(seen.contains(&me), "la pagina lo usa");
    assert!(seen.iter().all(|t| *t == me), "el worker no mide ninguno");
}

fn check_names(w: &mut Window) -> String {
    js(w, "['Worker', 'WorkerGlobalScope', 'WorkerNavigator', 'SharedWorker'].map(n => n + ':' + typeof window[n]).join('|')")
}

#[test]
fn worker_por_red_con_fetch_xhr_e_import_scripts() {
    let (mut w, sh) = window();
    let mut net = Net::new();
    net.insert("https://example.test/dir/w.js".into(), ("text/javascript", "importScripts('lib.js'); fetch('datos.json').then(r => r.json()).then(j => { const x = new XMLHttpRequest(); x.open('GET', 'texto.txt'); x.onload = () => postMessage(suma(j.a, 1) + ':' + x.responseText + ':' + location.pathname); x.send(); });".into()));
    net.insert("https://example.test/dir/lib.js".into(), ("text/javascript", "function suma(a, b) { return a + b; }".into()));
    net.insert("https://example.test/dir/datos.json".into(), ("application/json", "{\"a\": 41}".into()));
    net.insert("https://example.test/dir/texto.txt".into(), ("text/plain", "hola".into()));
    let mut served = 0;
    js(&mut w, "window.log = []; new Worker('w.js').onmessage = e => log.push(e.data);");
    let r = wait_log(&mut w, &sh, &net, &mut served, 1);
    assert_eq!(r, "42:hola:/dir/w.js");
    // Todas las peticiones pasaron por el `Host` de la pagina.
    let urls: Vec<String> = sh.fetches.borrow().iter().map(|f| f.1.url.clone()).collect();
    assert_eq!(urls.len(), 4, "{urls:?}");
}

#[test]
fn worker_de_modulo() {
    let (mut w, sh) = window();
    let mut net = Net::new();
    net.insert("https://example.test/dir/m.js".into(), ("text/javascript", "import { doble } from './dep.js'; onmessage = e => postMessage(doble(e.data) + ':' + typeof importScripts + ':' + (() => { try { importScripts('x.js'); return 'no'; } catch (e) { return e.name; } })());".into()));
    net.insert("https://example.test/dir/dep.js".into(), ("text/javascript", "export const doble = x => x * 2;".into()));
    let mut served = 0;
    js(&mut w, "window.log = []; const m = new Worker('m.js', { type: 'module' }); m.onmessage = e => log.push(e.data); m.postMessage(5);");
    let r = wait_log(&mut w, &sh, &net, &mut served, 1);
    assert_eq!(r, "10:function:TypeError");
}

#[test]
fn errores_y_carga_fallida() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.log = [];
        const a = new Worker('data:text/javascript,setTimeout(() => { throw new RangeError("mal") }, 0)');
        a.onerror = e => { log.push('err:' + e.constructor.name + ':' + e.message + ':' + e.lineno); e.preventDefault(); };
        const b = new Worker('no-existe.js');
        b.onerror = e => log.push('carga:' + e.constructor.name);
        const c = new Worker('data:text/javascript,self.onerror = () => true; setTimeout(() => postMessage("sigue"), 0); throw 1');
        c.onerror = () => log.push('no debe llegar');
        // El error que `c` se quedo llegaria antes que este mensaje, que sale despues.
        c.onmessage = e => log.push(e.data);
        "#,
    );
    let r = wait_log(&mut w, &sh, &net, &mut served, 3);
    let mut parts: Vec<&str> = r.split('|').collect();
    parts.sort();
    assert_eq!(parts, ["carga:Event", "err:ErrorEvent:Uncaught RangeError: mal:1", "sigue"]);
    w.run_tasks(100);
    assert_eq!(log_len(&mut w), 3);
    check(
        &mut w,
        r#"
        throws(() => new Worker('https://otro.test/w.js'), 'SecurityError');
        throws(() => new Worker('http://[mal'), 'SyntaxError');
        throws(() => new Worker('data:,', { type: 'raro' }), 'TypeError');
        "#,
    );
}

#[test]
fn csp_worker_src() {
    let opts =
        WindowOptions { url: "https://example.test/p.html".into(), csp: vec!["worker-src 'self'; script-src 'unsafe-inline'".into()], ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html><p>", opts);
    check(
        &mut w,
        r#"
        new Worker('w.js');
        throws(() => new Worker('data:text/javascript,1'), 'SecurityError');
        throws(() => new Worker(URL.createObjectURL(new Blob(['1']))), 'SecurityError');
        "#,
    );
}

/// Las importaciones estaticas de un worker de modulo se piden con los ajustes de quien lo crea:
/// si la politica las niega, el aviso sale en su documento. Un `import()` posterior es del worker.
#[test]
fn el_aviso_de_una_importacion_estatica_negada_sale_en_quien_crea_el_worker() {
    let (mut w, sh) = window_with(
        "<!DOCTYPE html><body></body>",
        WindowOptions { url: "https://example.test/p".into(), csp: vec!["script-src 'self' blob: 'unsafe-inline'".into()], ..Default::default() },
    );
    let mut net = Net::new();
    let js_type = "text/javascript";
    net.insert("https://example.test/estatico.js".into(), (js_type, "import 'https://otro.test/a.js';".into()));
    let mut served = 0;
    js(
        &mut w,
        r#"window.log = [];
        addEventListener('securitypolicyviolation', e => log.push('documento ' + e.blockedURI));
        const a = new Worker('estatico.js', { type: 'module' }); a.onerror = () => log.push('error');
        // Uno `blob:` hereda la politica, y su `import()` ya es cosa suya.
        const src = "addEventListener('securitypolicyviolation', e => postMessage('worker ' + e.blockedURI)); import('https://otro.test/b.js').catch(() => {});";
        const b = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })), { type: 'module' }); b.onmessage = e => log.push(e.data); 1"#,
    );
    wait_log(&mut w, &sh, &net, &mut served, 3);
    assert_eq!(js(&mut w, "log.sort().join()"), "documento https://otro.test/a.js,error,worker https://otro.test/b.js");
}

#[test]
fn transferencias_y_clonado() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.log = [];
        const w = new Worker('data:text/javascript,onmessage = e => { const d = e.data; postMessage({ n: d.buf.byteLength, v: new Uint8Array(d.buf)[3], cyc: d.self === d, map: d.m.get("k").size, date: d.date.getTime(), re: d.re.flags, big: typeof d.big, err: d.err instanceof TypeError && d.err.message, blob: d.blob.size + d.blob.type, view: d.view[1] }, [d.buf]); }');
        const buf = new ArrayBuffer(1 << 20); new Uint8Array(buf)[3] = 7;
        const msg = { buf, m: new Map([['k', new Set([1, 2])]]), date: new Date(5), re: /x/gi, big: 10n, err: new TypeError('t'), blob: new Blob(['abc'], { type: 'text/x' }), view: new Int16Array(buf, 0, 4) };
        msg.self = msg;
        w.postMessage(msg, [buf]);
        log.push('enviado:' + buf.byteLength);
        w.onmessage = e => log.push(JSON.stringify(e.data));
        try { w.postMessage(() => 1); } catch (e) { log.push(e.name); }
        try { w.postMessage(document.body); } catch (e) { log.push(e.name); }
        try { w.postMessage(1, [new ArrayBuffer(1), 5]); } catch (e) { log.push(e.name); }
        "#,
    );
    let r = wait_log(&mut w, &sh, &net, &mut served, 5);
    assert_eq!(
        r,
        "enviado:0|DataCloneError|DataCloneError|DataCloneError|{\"n\":1048576,\"v\":7,\"cyc\":true,\"map\":2,\"date\":5,\"re\":\"gi\",\"big\":\"bigint\",\"err\":\"t\",\"blob\":\"3text/x\",\"view\":1792}"
    );
}

#[test]
fn terminate_corta_un_bucle_infinito_y_una_peticion() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(&mut w, "window.a = new Worker('data:text/javascript,postMessage(1); for (;;) {}'); window.log = []; a.onmessage = e => log.push(e.data);");
    wait_log(&mut w, &sh, &net, &mut served, 1);
    js(&mut w, "a.terminate()");
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 0);
    // A mitad de una peticion: la de la pagina se aborta.
    js(&mut w, "window.b = new Worker('data:text/javascript,fetch(\"https://example.test/lento\"); postMessage(2)'); b.onmessage = e => log.push(e.data);");
    wait_log(&mut w, &sh, &net, &mut served, 2);
    pump(&mut w, &sh, &net, &mut served, |_| sh.fetches.borrow().iter().any(|f| f.1.url.ends_with("/lento")));
    js(&mut w, "b.terminate(); b.postMessage('tarde')");
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 0);
    let lento = sh.fetches.borrow().iter().find(|f| f.1.url.ends_with("/lento")).map(|f| f.0).expect("peticion");
    assert!(sh.aborted.borrow().contains(&lento));
    // Una respuesta tardia para el worker terminado no rompe nada.
    w.fetch_finished(lento, true);
    // `close()` desde dentro.
    js(&mut w, "window.c = new Worker('data:text/javascript,close(); postMessage(\"tras close\")');");
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 0);
}

/// Modulo con `f`, un bucle infinito de WebAssembly.
const WASM_LOOP: &str = "new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0,1,4,1,96,0,0,3,2,1,0,7,5,1,1,102,0,0,10,9,1,7,0,3,64,12,0,11,11]))).exports.f()";

/// Un worker dedicado no tiene tope por tarea (como Chrome): calcula mas de lo que la pagina
/// puede en una tarea. Y uno colgado, en JS o en WebAssembly, se para al momento con
/// `terminate()` y al cerrarse la pagina.
#[test]
fn worker_sin_tope_por_tarea_y_aun_asi_se_para() {
    let opts = WindowOptions { url: "https://example.test/".into(), task_time_limit: Duration::from_millis(100), ..Default::default() };
    let (mut w, sh) = window_with("<!DOCTYPE html><body></body>", opts);
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        "window.log = []; window.a = new Worker('data:text/javascript,const t = Date.now(); while (Date.now() - t < 1500); postMessage(\"hecho\")'); a.onmessage = e => log.push(e.data); a.onerror = () => log.push('error');",
    );
    assert_eq!(wait_log(&mut w, &sh, &net, &mut served, 1), "hecho");
    js(&mut w, "a.terminate()");
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 0);
    // Colgados: terminate() en JS y en WebAssembly.
    let wasm = format!("data:text/javascript,postMessage(1); {}", WASM_LOOP.replace('"', "\\\""));
    js(&mut w, "window.log = []; window.b = new Worker('data:text/javascript,postMessage(1); for (;;) {}'); b.onmessage = e => log.push(e.data);");
    js(&mut w, &format!("window.c = new Worker(\"{wasm}\"); c.onmessage = e => log.push(e.data);"));
    wait_log(&mut w, &sh, &net, &mut served, 2);
    let t = Instant::now();
    js(&mut w, "b.terminate(); c.terminate()");
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 0);
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    // Al cerrarse la pagina (o navegar, que la descarta) tambien: sus hilos sueltan los servicios.
    js(&mut w, "window.log = []; window.d = new Worker('data:text/javascript,postMessage(1); for (;;) {}'); d.onmessage = e => log.push(e.data);");
    js(&mut w, &format!("window.e = new Worker(\"{wasm}\"); e.onmessage = e => log.push(e.data);"));
    wait_log(&mut w, &sh, &net, &mut served, 2);
    assert!(Arc::strong_count(&sh.threads) > 1);
    let t = Instant::now();
    drop(w);
    while Arc::strong_count(&sh.threads) > 1 {
        assert!(t.elapsed() < Duration::from_secs(5), "los hilos siguen vivos");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn hostil_miles_de_workers() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        "window.log = []; window.ws = []; for (let i = 0; i < 2000; i++) { const x = new Worker('data:text/javascript,onmessage = () => postMessage(1)'); x.onerror = () => log.push('e'); ws.push(x); }",
    );
    assert!(w.worker_threads() <= MAX_WORKERS);
    wait_log(&mut w, &sh, &net, &mut served, 2000 - MAX_WORKERS);
    js(&mut w, "ws.forEach(x => x.terminate()); ws = null;");
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 0);
}

#[test]
fn hostil_mensajes_en_bucle() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    // El worker inunda: la cola acotada lo hace esperar, y aun asi se puede terminar.
    js(
        &mut w,
        "window.n = 0; window.log = []; window.f = new Worker('data:text/javascript,for (;;) postMessage(new ArrayBuffer(1 << 20))'); f.onmessage = () => { if (++n === 100) log.push(n); };",
    );
    wait_log(&mut w, &sh, &net, &mut served, 1);
    js(&mut w, "f.terminate()");
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 0);
    // La pagina inunda a un worker que tarda en leer: no se pierde ninguno.
    js(
        &mut w,
        "window.g = new Worker('data:text/javascript,const t = Date.now(); while (Date.now() - t < 200); let n = 0; onmessage = () => { if (++n === 100) postMessage(n); }'); g.onmessage = e => log.push(e.data); for (let i = 0; i < 100; i++) g.postMessage(new ArrayBuffer(1 << 20));",
    );
    wait_log(&mut w, &sh, &net, &mut served, 2);
    assert_eq!(js(&mut w, "String(log[1])"), "100");
    // Y uno que nunca lee se puede terminar con todo ello en cola.
    js(
        &mut w,
        "g.terminate(); window.h = new Worker('data:text/javascript,for (;;) {}'); for (let i = 0; i < 100; i++) h.postMessage(new ArrayBuffer(1 << 20)); h.terminate()",
    );
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 0);
}

#[test]
fn memoria_tras_crear_y_descartar_workers() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(&mut w, "window.log = [];");
    let base = {
        w.collect_garbage();
        w.js_heap_bytes()
    };
    for round in 0..5 {
        js(
            &mut w,
            "for (let i = 0; i < 5; i++) { const x = new Worker('data:text/javascript,postMessage(new Uint8Array(1000)); close()'); x.onmessage = () => log.push(1); }",
        );
        wait_log(&mut w, &sh, &net, &mut served, (round + 1) * 5);
        pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 0);
        w.run_tasks(1000);
    }
    w.collect_garbage();
    let after = w.js_heap_bytes();
    assert!(after < base + (1 << 20), "heap de la pagina: {base} -> {after}");
}

#[test]
fn puertos_entre_hilos() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.log = [];
        // La ventana da un puerto a un worker; el worker crea un canal y devuelve otro puerto.
        const a = new Worker('data:text/javascript,onmessage = e => { const p = e.ports[0]; p.onmessage = m => p.postMessage("eco:" + m.data); const ch = new MessageChannel(); ch.port1.onmessage = m => ch.port1.postMessage("w2:" + m.data); postMessage("toma", [ch.port2]); }');
        const ch = new MessageChannel();
        ch.port1.onmessage = e => log.push(e.data);
        a.postMessage('puerto', [ch.port2]);
        a.onmessage = e => { const q = e.ports[0]; q.onmessage = m => log.push(m.data); q.postMessage('hola'); ch.port1.postMessage('uno'); };
        // Entre dos workers, a traves de la ventana.
        const b = new Worker('data:text/javascript,onmessage = e => { e.ports[0].postMessage("desde b"); }');
        const c = new Worker('data:text/javascript,onmessage = e => { e.ports[0].onmessage = m => postMessage("c recibio " + m.data); }');
        const bc = new MessageChannel();
        c.postMessage(0, [bc.port2]);
        b.postMessage(0, [bc.port1]);
        c.onmessage = e => log.push(e.data);
        try { a.postMessage(0, [ch.port2]); } catch (e) { log.push(e.name); }
        "#,
    );
    let r = wait_log(&mut w, &sh, &net, &mut served, 4);
    let mut parts: Vec<&str> = r.split('|').collect();
    parts.sort();
    assert_eq!(parts, ["DataCloneError", "c recibio desde b", "eco:uno", "w2:hola"]);
}

#[test]
#[ignore]
fn mide_arranque() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    let t = Instant::now();
    js(&mut w, "window.log = []; for (let i = 0; i < 8; i++) new Worker('data:text/javascript,postMessage(1)').onmessage = () => log.push(1);");
    wait_log(&mut w, &sh, &net, &mut served, 8);
    eprintln!("8 workers hasta su primer mensaje: {:?}; heap de la ventana {} KiB", t.elapsed(), w.js_heap_bytes() >> 10);
    let t = Instant::now();
    js(
        &mut w,
        "window.n = 0; window.e = new Worker('data:text/javascript,onmessage = e => postMessage(e.data)'); e.onmessage = m => { if (++n < 1000) e.postMessage(n); else log.push(n); }; e.postMessage(0);",
    );
    wait_log(&mut w, &sh, &net, &mut served, 9);
    eprintln!("1000 idas y vueltas: {:?}", t.elapsed());
}

#[test]
fn mensajes_previos_viajan_con_el_puerto() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.log = [];
        const ch = new MessageChannel();
        ch.port1.postMessage('antes 1'); ch.port1.postMessage({ n: 2 });
        const a = new Worker('data:text/javascript,onmessage = e => { const p = e.ports[0]; const got = []; p.onmessage = m => { got.push(typeof m.data === "string" ? m.data : m.data.n); if (got.length === 2) postMessage(got.join()); }; }');
        a.onmessage = e => log.push(e.data);
        "#,
    );
    // Los mensajes ya estan en la cola del puerto (sin empezar) antes de transferirlo.
    w.run_tasks(100);
    js(&mut w, "a.postMessage(0, [ch.port2]);");
    let r = wait_log(&mut w, &sh, &net, &mut served, 1);
    assert_eq!(r, "antes 1,2");
}

#[test]
fn el_recolector_no_termina_ningun_worker() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    // Sin oyentes en el `Worker` y sin referencias: contesta por un puerto, que es como se usan.
    js(
        &mut w,
        r#"
        window.log = [];
        (() => {
            const x = new Worker('data:text/javascript,onmessage = e => { const p = e.data; setTimeout(() => p.postMessage("respuesta"), 50) }');
            window.objeto = new WeakRef(x);
            const c = new MessageChannel();
            c.port1.onmessage = e => log.push(e.data);
            x.postMessage(c.port2, [c.port2]);
        })();
        "#,
    );
    let r = {
        pump(&mut w, &sh, &net, &mut served, |w| {
            w.collect_garbage();
            log_len(w) >= 1
        });
        js(&mut w, "log.join('|')")
    };
    assert_eq!(r, "respuesta");
    // El objeto si se recoge; el hilo sigue.
    w.collect_garbage();
    assert_eq!(js(&mut w, "objeto.deref() === undefined"), "true");
    assert_eq!(w.worker_threads(), 1);
    // El que escucha sigue vivo aunque solo lo alcance su oyente.
    js(&mut w, "window.log = []; (() => { const x = new Worker('data:text/javascript,postMessage(7)'); x.onmessage = e => log.push(e.data); })();");
    w.collect_garbage();
    let r = wait_log(&mut w, &sh, &net, &mut served, 1);
    assert_eq!(r, "7");
}

#[test]
fn doscientos_workers_olvidados_no_tumban_la_pagina() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    // Cada uno contesta por un puerto despues de una espera: los que arrancaron siguen ahi.
    js(
        &mut w,
        r#"
        window.log = [];
        for (let i = 0; i < 200; i++) {
            const x = new Worker('data:text/javascript,onmessage = e => { const p = e.data; setTimeout(() => p.postMessage(1), 50) }');
            const c = new MessageChannel();
            c.port1.onmessage = () => log.push('r');
            x.postMessage(c.port2, [c.port2]);
        }
        "#,
    );
    pump(&mut w, &sh, &net, &mut served, |w| {
        w.collect_garbage();
        sh.now.set(sh.now.get() + 5.0);
        log_len(w) >= MAX_WORKERS
    });
    w.collect_garbage();
    assert_eq!(w.worker_threads(), MAX_WORKERS);
    js(&mut w, "log.length = 0");
    // El siguiente recibe `error`, y la pagina sigue a lo suyo.
    js(&mut w, "const x = new Worker('data:text/javascript,'); x.onerror = () => log.push('error'); setTimeout(() => log.push('reloj'), 10);");
    sh.now.set(sh.now.get() + 20.0);
    let r = wait_log(&mut w, &sh, &net, &mut served, 2);
    assert_eq!(r, "error|reloj");
    assert_eq!(w.worker_threads(), MAX_WORKERS);
}

/// Con el documento se van todos sus hilos, tambien los de objetos ya recogidos.
#[test]
fn al_irse_el_documento_no_queda_ningun_hilo() {
    let budget = PageBudget::default();
    let open = || window_with("<!DOCTYPE html><body>", WindowOptions { url: "https://example.test/".into(), budget: budget.clone(), ..Default::default() });
    let net = Net::new();
    let (mut gone, _) = open();
    let (mut w, sh) = open();
    let mut served = 0;
    const FORGOTTEN: &str = "for (let i = 0; i < 3; i++) new Worker('data:text/javascript,setInterval(() => postMessage(1), 5)');";
    js(&mut gone, FORGOTTEN);
    js(&mut w, "window.vivo = new Worker('data:text/javascript,')");
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 4);
    gone.collect_garbage();
    drop(gone);
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 1);
}

/// `XMLHttpRequest` sincrono: en un worker bloquea su hilo (no la pagina) hasta la respuesta;
/// un fallo de red y el `timeout` lanzan; en la ventana sigue sin admitirse.
#[test]
fn xhr_sincrono_solo_en_workers() {
    let (mut w, sh) = window();
    let mut net = Net::new();
    let code = "const log = []; let n = 0; setTimeout(() => n++, 0);
        const x = new XMLHttpRequest(); x.onreadystatechange = () => log.push('rs' + x.readyState); x.onloadstart = () => log.push('loadstart'); x.onload = () => log.push('load');
        x.open('GET', 'texto.txt', false); x.send(); log.push(x.status + ':' + x.responseText + ':' + x.getResponseHeader('content-type') + ':' + n);
        const y = new XMLHttpRequest(); y.open('GET', 'falta.txt', false); try { y.send(); log.push('no'); } catch (e) { log.push(e.name + ':' + y.readyState + ':' + y.status); }
        const z = new XMLHttpRequest(); z.open('GET', 'lento', false); z.timeout = 50; try { z.send(); log.push('no'); } catch (e) { log.push(e.name); }
        const d = new XMLHttpRequest(); d.open('GET', 'data:text/plain,abc', false); d.send(); log.push(d.responseText);
        postMessage(log.join(','));";
    net.insert("https://example.test/dir/s.js".into(), ("text/javascript", code.into()));
    net.insert("https://example.test/dir/texto.txt".into(), ("text/plain", "hola".into()));
    let mut served = 0;
    js(&mut w, "window.log = []; new Worker('s.js').onmessage = e => log.push(e.data);");
    let r = wait_log(&mut w, &sh, &net, &mut served, 1);
    // Ni `loadstart` ni estados intermedios; el temporizador no corre mientras espera.
    assert_eq!(r, "rs1,rs4,load,200:hola:text/plain:0,NetworkError:4:0,TimeoutError,abc");
    check(&mut w, "const x = new XMLHttpRequest(); throws(() => x.open('GET', 'a', false), 'InvalidAccessError');");
}

/// Un worker puede reservar la memoria inicial de un programa de Emscripten sin WebAssembly
/// (32 MiB en un `ArrayBuffer`, como el reproductor de Twitch), y no mucho mas que su limite.
#[test]
fn worker_reserva_la_memoria_de_emscripten() {
    let (mut w, sh) = window();
    let mut net = Net::new();
    let code =
        "let r; try { const b = new ArrayBuffer(65536 * 512); new Uint8Array(b)[b.byteLength - 1] = 7; r = 'ok ' + b.byteLength; } catch (e) { r = e.name; }
        let g; try { new ArrayBuffer(2 * 1024 * 1024 * 1024 - 1); g = 'no'; } catch (e) { g = e.name; } postMessage(r + ' ' + g);";
    net.insert("https://example.test/dir/e.js".into(), ("text/javascript", code.into()));
    let mut served = 0;
    js(&mut w, "window.log = []; new Worker('e.js').onmessage = e => log.push(e.data);");
    assert_eq!(wait_log(&mut w, &sh, &net, &mut served, 1), "ok 33554432 RangeError");
}

#[test]
fn flujos_transferidos_a_un_worker_y_desde_el() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.log = [];
        const a = new Worker('data:text/javascript,postMessage("sin cargar " + (Object.getOwnPropertyDescriptor(self, "ReadableStream").get !== undefined)); onmessage = async e => { const r = e.data.getReader(); const x = await r.read(), y = await r.read(); postMessage("llego " + x.value + y.done); const back = new ReadableStream({ start(c) { c.enqueue("b"); c.close(); } }); postMessage(back, [back]); }');
        a.onmessage = async e => {
          if (typeof e.data === 'string') { log.push(e.data); return; }
          const r = e.data.getReader(), x = await r.read(), y = await r.read();
          log.push('volvio ' + x.value + y.done);
        };
        const orig = new ReadableStream({ start(c) { c.enqueue('a'); c.close(); } });
        a.postMessage(orig, [orig]);
        "#,
    );
    let r = wait_log(&mut w, &sh, &net, &mut served, 3);
    assert_eq!(r, "sin cargar true|llego atrue|volvio btrue");
}

/// Un intercambio de mensajes entre puertos que no acaba nunca, dentro del worker, no deja sin
/// turno a sus temporizadores ni a lo que le manda la pagina.
#[test]
fn mensajes_sin_fin_en_un_worker_no_le_quitan_los_temporizadores() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.log = [];
        const src = `
          const c = new MessageChannel(); c.port2.onmessage = () => c.port1.postMessage(0); c.port1.postMessage(0);
          setTimeout(() => postMessage('t0'), 0);
          let n = 0; const id = setInterval(() => { postMessage('i' + ++n); if (n === 2) { clearInterval(id); onmessage = e => postMessage('eco:' + e.data); postMessage('listo'); } }, 1);
        `;
        window.w = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
        w.onmessage = e => { log.push(e.data); if (e.data === 'listo') w.postMessage('hola'); };
        "#,
    );
    assert_eq!(wait_log(&mut w, &sh, &net, &mut served, 5), "t0|i1|i2|listo|eco:hola");
    js(&mut w, "window.w.terminate();");
}

#[test]
fn enviar_a_un_worker_no_usa_nada_de_la_pagina() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(&mut w, &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/common/traps.js")).unwrap());
    js(
        &mut w,
        r#"var out = '', src = 'onmessage = e => postMessage(e.data.r.source + e.data.r.flags + e.data.m.size)';
        var worker = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' }))), post = worker.postMessage;
        worker.onmessage = e => { out = e.data; };
        var v = { __proto__: null, r: /a/gi, m: new Map([[1, 2]]), e: new TypeError('x') };
        spy(); Ap(post, worker, [v]); ''"#,
    );
    pump(&mut w, &sh, &net, &mut served, |w| !js(w, "out").is_empty());
    // Entregar la respuesta consulta `then`: eso lo manda el lenguaje.
    check(&mut w, "eq(out, 'agi1'); let o = ''; for (let i = 0; i < seen.length; i++) if (seen[i] !== 'Object.prototype.then') o += seen[i] + ' '; eq(o, '');");
}

/// El handle se puede devolver desde la ventana mientras no se haya puesto en `srcObject`; una vez
/// transferido, el que queda ya no sirve.
#[test]
fn a_media_source_handle_moves_until_it_is_assigned() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.handles = [];
        const src = `onmessage = e => {
            if (e.data === 'crea') {
              for (let i = 0; i < 3; i++) { const h = new MediaSource().handle; postMessage({ h }, [h]); }
            } else if (e.data && e.data.h) { const h = e.data.h; postMessage({ h }, [h]); }
          };`;
        window.worker = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
        worker.onmessage = e => handles.push(e.data.h);
        window.v = document.createElement('video'); document.body.append(v);
        window.refused = (...a) => { try { worker.postMessage(...a); return 'sale'; } catch (e) { return e.name; } };
        worker.postMessage('crea');
        "#,
    );
    pump(&mut w, &sh, &net, &mut served, |w| js(w, "String(handles.length)") == "3");
    // Sin lista de transferencia no sale; con ella, una vez.
    assert_eq!(js(&mut w, "refused(handles[0])"), "DataCloneError");
    assert_eq!(js(&mut w, "refused(null, [handles[0]])"), "sale");
    assert_eq!(js(&mut w, "refused(null, [handles[0]])"), "DataCloneError");
    // Puesto en `srcObject`, aunque se quite, ya no sale.
    assert_eq!(js(&mut w, "v.srcObject = handles[1]; v.srcObject = null; refused(null, [handles[1]])"), "DataCloneError");
    sh.media_objects.borrow_mut().clear();
    // Ida al worker y vuelta: el que vuelve se adjunta; el que salio, no.
    js(&mut w, "window.old = handles[2]; worker.postMessage({ h: old }, [old]);");
    pump(&mut w, &sh, &net, &mut served, |w| js(w, "String(handles.length)") == "4");
    js(&mut w, "v.srcObject = old");
    let (node, id) = sh.media_objects.borrow_mut().pop().expect("srcObject sin orden");
    assert!(!w.media_object_attach(id, node), "el separado se adjunto");
    js(&mut w, "v.srcObject = handles[3]");
    let (node, id) = sh.media_objects.borrow_mut().pop().expect("srcObject sin orden");
    assert!(w.media_object_attach(id, node));
}

/// Un handle vale una vez: al soltarlo su elemento, o al perderlo la ventana sin adjuntarlo, el
/// worker deja de sujetar su `MediaSource`. Ni se agotan ni se acumulan.
#[test]
fn media_source_handles_are_released_and_never_run_out() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.handles = []; window.collected = 0;
        const src = `
          let collected = 0;
          const registry = new FinalizationRegistry(() => collected++);
          onmessage = e => {
            if (e.data === 'crea') {
              for (let i = 0; i < 3000; i++) {
                const ms = new MediaSource(); registry.register(ms);
                const h = ms.handle; postMessage({ h }, [h]);
              }
            } else {
              for (let i = 0; i < 100; i++) new Array(1000).fill(i);
              setTimeout(() => postMessage({ collected }), 0);
            }
          };`;
        window.worker = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
        worker.onmessage = e => { if (e.data.h) handles.push(e.data.h); else collected = e.data.collected; };
        window.a = document.createElement('video'); window.b = document.createElement('video');
        document.body.append(a, b);
        worker.postMessage('crea');
        "#,
    );
    pump(&mut w, &sh, &net, &mut served, |w| js(w, "String(handles.length)") == "3000");
    let mut ids = std::collections::HashSet::new();
    // La mitad se adjunta y se suelta; la otra mitad se pierde sin usar.
    for i in 0..1500 {
        js(&mut w, &format!("a.srcObject = handles[{i}]"));
        let (node, id) = sh.media_objects.borrow_mut().pop().expect("srcObject sin orden");
        assert!(ids.insert(id), "numero repetido: {id}");
        assert!(w.media_object_attach(id, node), "no se adjunto el {i}");
        assert_eq!(w.media_handle_count(), 1);
        if i == 0 {
            // El mismo, en otro elemento: ya se uso, y el primero no se entera.
            js(&mut w, "b.srcObject = handles[0]");
            let (other, id) = sh.media_objects.borrow_mut().pop().expect("srcObject sin orden");
            assert!(!w.media_object_attach(id, other));
        }
        w.media_source_detach(node);
        assert_eq!(w.media_handle_count(), 0);
        // Usado, no vale otra vez.
        assert!(!w.media_object_attach(id, node));
    }
    js(&mut w, "handles.length = 0; a.srcObject = null; b.srcObject = null;");
    sh.media_objects.borrow_mut().clear();
    // El worker recoge lo que ya nadie sujeta: se le pregunta hasta que lo haya hecho.
    pump(&mut w, &sh, &net, &mut served, |w| {
        w.collect_garbage();
        let n: u32 = js(w, "worker.postMessage('cuenta'); String(collected)").parse().unwrap_or(0);
        n >= 2990
    });
}

/// Hacia un worker: lo que solo dice ser un `DOMException` por su etiqueta llega como objeto
/// normal, y de uno de verdad llegan sus datos, sin que sus propiedades cambiadas pasen objetos,
/// separen buffers ni transfieran puertos.
#[test]
fn las_excepciones_viajan_por_su_marca() {
    let (mut w, sh) = window();
    let net = Net::new();
    let mut served = 0;
    js(
        &mut w,
        r#"
        window.log = [];
        const src = `onmessage = e => {
          const v = e.data;
          postMessage([v.constructor.name, v.name, typeof v.message === 'object' ? v.message.constructor.name : v.message,
            v.quota && typeof v.quota === 'object' ? v.quota.a : v.quota, e.ports.length].map(String).join(' '));
        };`;
        const k = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
        k.onmessage = e => log.push(e.data);
        const T = Symbol.toStringTag, other = new MessageChannel(), buf = new ArrayBuffer(8);
        k.postMessage({ [T]: 'QuotaExceededError', name: 'n', message: 'm', quota: { a: 1 } });
        k.postMessage({ [T]: 'DOMException', name: 14, message: new ArrayBuffer(4) });
        const real = (name, message) => {
          const e = new DOMException('real', 'DataError');
          Object.defineProperty(e, 'name', { get: () => name }); Object.defineProperty(e, 'message', { get: () => message });
          return e;
        };
        k.postMessage(real({ a: 1 }, 'x'));
        k.postMessage(real(26, other.port1));
        k.postMessage(real(25, buf));
        k.postMessage(new QuotaExceededError('q', { quota: 3 }));
        window.kept = () => buf.byteLength;
        "#,
    );
    assert_eq!(
        wait_log(&mut w, &sh, &net, &mut served, 6),
        "Object n m 1 0|Object 14 ArrayBuffer undefined 0|DOMException DataError real undefined 0|DOMException DataError real undefined 0|DOMException DataError real undefined 0|QuotaExceededError QuotaExceededError q 3 0"
    );
    assert_eq!(js(&mut w, "String(kept())"), "8");
}

/// Una ventana con su presupuesto a la vista y la forma de arrancar workers con un guion largo.
fn budgeted() -> (Window, std::rc::Rc<Shared>, PageBudget) {
    let budget = PageBudget::default();
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", WindowOptions { url: "https://example.test/".into(), budget: budget.clone(), ..Default::default() });
    js(
        &mut w,
        "window.log = []; window.start = src => { const x = new Worker(URL.createObjectURL(new Blob([src]))); x.onmessage = e => log.push(e.data); x.onerror = () => log.push('error'); return x; };",
    );
    (w, sh, budget)
}

/// Sesenta y cuatro workers llenando su memoria a la vez: entre todos no pasan del total de la
/// pagina, a cada uno se le acaba con `RangeError` y al terminarlos lo devuelven todo.
#[test]
fn sesenta_y_cuatro_workers_llenando_a_la_vez() {
    let (mut w, sh, budget) = budgeted();
    let (net, mut served) = (Net::new(), 0);
    js(
        &mut w,
        "window.ws = []; for (let i = 0; i < 64; i++) ws.push(start(`
             const keep = [];
             onmessage = () => { try { for (;;) keep.push(new Uint8Array(1 << 20).fill(1)); } catch (e) { postMessage(e.name + ' ' + keep.length); } };
             postMessage('listo');`));",
    );
    wait_log(&mut w, &sh, &net, &mut served, 64);
    assert_eq!(w.worker_threads(), MAX_WORKERS);
    js(&mut w, "log.length = 0; ws.forEach(x => x.postMessage(0));");
    wait_log(&mut w, &sh, &net, &mut served, 64);
    let held = js(&mut w, "String(log.reduce((n, l) => n + (l.startsWith('RangeError ') ? Number(l.slice(11)) : NaN), 0))");
    let held: usize = held.parse().unwrap_or_else(|_| panic!("{}", js(&mut w, "log.join()")));
    let total = WORKERS_TOTAL_HEAP_BYTES >> 20;
    assert!((total / 2..total).contains(&held), "{held} MiB en {total}");
    assert!(budget.worker_bytes() <= WORKERS_TOTAL_HEAP_BYTES);
    // La pagina sigue; uno mas no arranca porque no queda sitio.
    js(&mut w, "log.length = 0; start('postMessage(1)');");
    assert_eq!(wait_log(&mut w, &sh, &net, &mut served, 1), "error");
    js(&mut w, "ws.forEach(x => x.terminate()); ws = null;");
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 0);
    assert_eq!(budget.worker_bytes(), 0);
    js(&mut w, "log.length = 0; start('postMessage(1)');");
    assert_eq!(wait_log(&mut w, &sh, &net, &mut served, 1), "1");
}

/// Lo que un worker tiene fuera de su monton (WebAssembly, `Blob`) cuenta en el
/// total de la pagina, y lo recupera al soltarlo.
#[test]
fn la_memoria_de_fuera_del_monton_cuenta_en_el_total() {
    let (mut w, sh, budget) = budgeted();
    let (net, mut served) = (Net::new(), 0);
    // Los `Blob` que se descartan se recuperan: muchas veces el total, sin guardar ninguno.
    js(
        &mut w,
        "window.x = start(`const data = new Uint8Array(16 << 20);
             const keep = [];
             try { for (let i = 0; i < 200; i++) new Blob([data]); postMessage('descartados'); } catch (e) { postMessage(e.name); }
             try { for (;;) keep.push(new Blob([data])); } catch (e) { postMessage(e.name + ' ' + keep.length); }`);",
    );
    let got = wait_log(&mut w, &sh, &net, &mut served, 2);
    let kept: usize = got.strip_prefix("descartados|RangeError ").and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{got}"));
    assert!((24..48).contains(&kept), "{got}");
    assert!(budget.worker_bytes() > WORKERS_TOTAL_HEAP_BYTES / 2, "{}", budget.worker_bytes());
    js(&mut w, "x.terminate()");
    pump(&mut w, &sh, &net, &mut served, |w| w.worker_threads() == 1);
}

/// La memoria de WebAssembly no cuenta en el total de los workers: un worker tiene la del proceso
/// entera aunque otro tenga lleno su monton.
#[test]
fn la_memoria_de_webassembly_de_un_worker_no_cuenta_en_el_total() {
    set_wasm_memory_cap(2 << 30);
    let (mut w, sh, budget) = budgeted();
    let (net, mut served) = (Net::new(), 0);
    js(&mut w, "window.lleno = start(`const keep = []; try { for (;;) keep.push(new Uint8Array(1 << 20)); } catch (e) { postMessage(e.name); }`);");
    assert_eq!(wait_log(&mut w, &sh, &net, &mut served, 1), "RangeError");
    js(&mut w, "start(`const m = new WebAssembly.Memory({initial: 16384}); postMessage(m.buffer.byteLength);`);");
    assert_eq!(wait_log(&mut w, &sh, &net, &mut served, 2), "RangeError|1073741824");
    assert!(budget.worker_bytes() < 128 << 20, "{}", budget.worker_bytes());
}
