//! Lo que un guion ve del global de cada clase de contexto, entero (`volcado.js`): no cambia de una
//! carga a otra ni con el orden en que la pagina lee los nombres. Con `RSM_VOLCADO=<carpeta>`
//! escribe los volcados, para comparar dos versiones.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_idb::tlv::{Item, frame};
use rsm_webapi::*;
use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

const DUMP: &str = include_str!("volcado.js");
/// La pagina lee todos los nombres del global, del ultimo al primero, antes de volcarlos.
const BACKWARDS: &str = "for (const k of Reflect.ownKeys(globalThis).reverse()) Object.getOwnPropertyDescriptor(globalThis, k);";

fn page(url: &str) -> (Window, Rc<Shared>) {
    let shared = Rc::new(Shared { seed: Cell::new(0x9e3779b97f4a7c15), service_workers: Cell::new(true), ..Default::default() });
    window_with_shared("<!DOCTYPE html><html><head></head><body></body></html>", WindowOptions { url: url.into(), ..Default::default() }, shared)
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// El volcado de una ventana, o de un marco en blanco de ella.
fn document(url: &str, framed: bool, before: &str) -> String {
    document_with(url, framed, before, DUMP)
}

/// Lo que da `code` en una ventana, o en un marco en blanco de ella, tras ejecutar `before`.
fn document_with(url: &str, framed: bool, before: &str, code: &str) -> String {
    let (mut w, _) = page(url);
    let code = json_string(&format!("{before}\n{code}"));
    if framed {
        js(&mut w, &format!("const f = document.createElement('iframe'); document.body.append(f); f.contentWindow.eval({code})"))
    } else {
        js(&mut w, &format!("(0, eval)({code})"))
    }
}

/// Atiende la red de la pagina hasta que el hilo manda su volcado por `fetch`.
fn receive(w: &mut Window, sh: &Shared, script: &str) -> String {
    let end = Instant::now() + Duration::from_secs(60);
    let mut served = 0;
    loop {
        w.run_tasks(1000);
        let requests: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow()[served..].to_vec();
        served += requests.len();
        for (id, r) in requests {
            if r.url.ends_with("/volcado") {
                return String::from_utf8(r.body.as_deref().unwrap_or_default().to_vec()).expect("texto");
            }
            let head = ResponseHead {
                url: r.url.clone(),
                status: 200,
                status_text: "OK".into(),
                headers: vec![("Content-Type".into(), "text/javascript".into())],
                response_type: "basic".into(),
                redirected: false,
            };
            w.fetch_response(id, &head);
            w.fetch_data(id, script.as_bytes());
            w.fetch_finished(id, true);
        }
        assert!(Instant::now() < end, "el hilo no responde; consola: {:?}", sh.console.borrow());
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[derive(Clone, Copy)]
enum Thread {
    Dedicated,
    Module,
    Shared,
    Service,
}

fn thread(kind: Thread, before: &str) -> String {
    in_thread(kind, before, DUMP)
}

/// Lo que da la expresion `code` en un hilo de esa clase, tras ejecutar `before`.
fn in_thread(kind: Thread, before: &str, code: &str) -> String {
    let (mut w, sh) = page("https://example.test/dir/page.html");
    let url = "https://example.test/dir/w.js";
    let script = format!("{before}\nPromise.resolve({code}).then(texto => fetch('/volcado', {{ method: 'POST', body: texto }}));");
    match kind {
        Thread::Dedicated => {
            js(&mut w, "new Worker('w.js');");
        }
        Thread::Module => {
            js(&mut w, "new Worker('w.js', { type: 'module' });");
        }
        Thread::Shared => w.start_shared_worker(url, "n", false, "same-origin", None),
        Thread::Service => {
            let version = || Item::List(vec![Item::Num(1.0), Item::str(url), Item::Num(0.0)]);
            let registration = Item::List(vec![Item::Num(1.0), Item::str("https://example.test/dir/"), Item::Num(0.0), Item::Null, Item::Null, version()]);
            let mut start = Vec::new();
            // `rsm_sw::op::START`.
            frame(&Item::List(vec![Item::Num(370.0), registration, version()]), &mut start);
            w.start_service_worker(url, false, start);
        }
    }
    receive(&mut w, &sh, &script)
}

/// Comprueba que el volcado sale igual dos veces y leyendo antes los nombres al reves, y lo guarda.
fn same(name: &str, dump: impl Fn(&str) -> String, has: &[&str], lacks: &[&str]) {
    let first = dump("");
    if let Ok(dir) = std::env::var("RSM_VOLCADO") {
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.txt")), &first).expect("volcado");
    }
    for n in has {
        assert!(first.contains(&format!("\n  {n} ")), "{name}: falta {n}");
    }
    for n in lacks {
        assert!(!first.contains(&format!("\n  {n} ")), "{name}: sobra {n}");
    }
    for (how, other) in [("otra carga", dump("")), ("leyendo al reves", dump(BACKWARDS))] {
        if let Some((n, (a, b))) = first.lines().zip(other.lines()).enumerate().find(|(_, (a, b))| a != b) {
            panic!("{name}, {how}: cambia la linea {n}\n  antes: {a}\n  ahora: {b}");
        }
        assert_eq!(first.len(), other.len(), "{name}, {how}: cambia el largo");
    }
}

#[test]
fn ventana_segura() {
    let dump = |b: &str| document("https://example.test/dir/page.html", false, b);
    same("ventana", dump, &["Node", "WebGLRenderingContext", "SharedWorker", "caches", "indexedDB"], &[]);
}

#[test]
fn ventana_no_segura() {
    let dump = |b: &str| document("http://example.test/dir/page.html", false, b);
    same("ventana-http", dump, &["Node", "indexedDB"], &["caches"]);
}

#[test]
fn marco_en_blanco() {
    let dump = |b: &str| document("https://example.test/dir/page.html", true, b);
    same("marco", dump, &["Node", "WebGLRenderingContext"], &["WebGL2RenderingContext"]);
}

#[test]
fn worker_dedicado() {
    let dump = |b: &str| thread(Thread::Dedicated, b);
    same("worker", dump, &["DedicatedWorkerGlobalScope", "Request"], &["Node", "Document"]);
}

#[test]
fn shared_worker() {
    let dump = |b: &str| thread(Thread::Shared, b);
    same("shared-worker", dump, &["SharedWorkerGlobalScope", "Request"], &["Node", "DedicatedWorkerGlobalScope"]);
}

#[test]
fn service_worker() {
    let dump = |b: &str| thread(Thread::Service, b);
    same("service-worker", dump, &["ServiceWorkerGlobalScope", "Request"], &["Node", "XMLHttpRequest"]);
}

#[test]
fn marco_en_blanco_no_seguro() {
    let dump = |b: &str| document("http://example.test/dir/page.html", true, b);
    same("marco-http", dump, &["Node"], &["SubtleCrypto", "WebGL2RenderingContext"]);
}

// ---- los nombres de cada global ----

/// Los nombres propios y heredados del global, con su forma: en que eslabon de la cadena estan,
/// sus atributos y si son un dato (y de que tipo) o un accesor.
const NAMES: &str = "(function () {
  const out = [];
  let depth = 0;
  for (let o = globalThis; o !== null; o = Object.getPrototypeOf(o), depth++) {
    const at = depth + ':' + Object.prototype.toString.call(o).slice(8, -1) + '.';
    for (const key of Reflect.ownKeys(o)) {
      const d = Object.getOwnPropertyDescriptor(o, key), data = 'value' in d;
      const flags = (data && d.writable ? 'w' : '-') + (d.enumerable ? 'e' : '-') + (d.configurable ? 'c' : '-');
      const kind = data ? typeof d.value : (d.get ? 'get' : '') + (d.set ? 'set' : '');
      out.push(at + (typeof key === 'symbol' ? '[' + key.description + ']' : key) + ' ' + flags + ' ' + kind);
    }
  }
  return out.sort().join(String.fromCharCode(10));
})()";

/// Cada clase de global tiene los nombres de su lista en `nombres/`, ni uno menos ni uno mas:
/// quitar uno (o que un worker lo pierda) falla, y anadir uno obliga a apuntarlo. Las listas se
/// reescriben con `RSM_NOMBRES=1`.
#[test]
fn cada_global_tiene_los_nombres_de_su_lista() {
    let url = "https://example.test/dir/page.html";
    let contexts = [
        ("ventana", document_with(url, false, "", NAMES)),
        ("marco", document_with(url, true, "", NAMES)),
        ("worker", in_thread(Thread::Dedicated, "", NAMES)),
        ("worker-modulo", in_thread(Thread::Module, "", NAMES)),
        ("shared-worker", in_thread(Thread::Shared, "", NAMES)),
        ("service-worker", in_thread(Thread::Service, "", NAMES)),
    ];
    let mut wrong = String::new();
    for (name, got) in contexts {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/nombres").join(format!("{name}.txt"));
        if std::env::var_os("RSM_NOMBRES").is_some() {
            std::fs::write(&path, format!("{got}\n")).expect("lista");
            continue;
        }
        let held = std::fs::read_to_string(&path).expect("lista");
        let (held, got): (BTreeSet<&str>, BTreeSet<&str>) = (held.lines().collect(), got.lines().collect());
        let gone: Vec<&&str> = held.difference(&got).collect();
        let new: Vec<&&str> = got.difference(&held).collect();
        if !gone.is_empty() || !new.is_empty() {
            wrong.push_str(&format!("{name}: faltan {gone:#?}, sobran {new:#?}\n"));
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

/// La planificacion y los avisos funcionan dentro de cada clase de worker, no solo estan.
#[test]
fn planificador_y_avisos_en_cada_hilo() {
    const PROBE: &str = "(async () => {
      const log = [], c = new TaskController();
      await scheduler.postTask(async () => { await scheduler.yield(); log.push('tarea'); }, { priority: 'user-blocking' });
      log.push((await Observable.from([1, 2]).map(v => v * 2).toArray()).join(''));
      const t = new EventTarget(), got = t.when('x').first();
      t.dispatchEvent(new Event('x'));
      log.push((await got).type);
      const o = new ReportingObserver(() => {});
      o.observe();
      log.push(o.takeRecords().length);
      c.setPriority('background');
      log.push(c.signal.priority, scheduler === self.scheduler);
      return log.join();
    })()";
    for kind in [Thread::Dedicated, Thread::Module, Thread::Shared, Thread::Service] {
        assert_eq!(in_thread(kind, "", PROBE), "tarea,24,x,0,background,true");
    }
}

// ---- las clases se construyen al pedirlas ----

const HTTPS: &str = "https://example.test/dir/page.html";

/// La pagina trampea los prototipos base: cualquier lectura o escritura que pase por ellos cuenta y
/// falla. `__limpiar()` los deja como estaban y devuelve las veces que se llamo a algo suyo.
const DIRTY: &str = "(function () {
  let calls = 0;
  const O = Object, dp = O.defineProperty, gopd = O.getOwnPropertyDescriptor, undo = [];
  const hit = () => { calls++; throw new Error('pagina'); };
  const trap = (o, k) => {
    const old = gopd(o, k);
    if (old !== undefined) O.setPrototypeOf(old, null);
    undo[undo.length] = [o, k, old];
    dp(o, k, { __proto__: null, configurable: true, get: hit, set: hit });
  };
  const names = ['name', 'length', 'prototype', 'caller', 'get', 'set', 'value', 'writable', 'enumerable', 'configurable',
    'constructor', 'Node', 'EventTarget', 'Event', 'Element', 'HTMLElement', 'nodeType', 'addEventListener', 'ELEMENT_NODE',
    Symbol.toStringTag, Symbol.species, Symbol.iterator, '0', '1'];
  for (let i = 0; i < names.length; i++) trap(Object.prototype, names[i]);
  trap(Array.prototype, '0'); trap(Array.prototype, '1');
  trap(Function.prototype, 'toString'); trap(Function.prototype, 'call'); trap(Function.prototype, 'apply'); trap(Function.prototype, 'bind');
  trap(Function.prototype, 'prototype');
  self.__limpiar = () => {
    for (let i = undo.length - 1; i >= 0; i--) {
      const o = undo[i][0], k = undo[i][1], old = undo[i][2];
      if (old === undefined) delete o[k]; else dp(o, k, old);
    }
    delete self.__limpiar;
    Array.prototype.length = 0;
    return String(calls);
  };
})()";

/// Lee el descriptor de cada nombre del global: construye todas las clases.
const READ_ALL: &str =
    "(function () { const k = Reflect.ownKeys(globalThis); for (let i = 0; i < k.length; i++) Object.getOwnPropertyDescriptor(globalThis, k[i]); })()";

fn dump_of(w: &mut Window) -> String {
    js(w, &format!("(0, eval)({})", json_string(DUMP)))
}

fn assert_same(name: &str, clean: &str, other: &str) {
    if let Some((n, (a, b))) = clean.lines().zip(other.lines()).enumerate().find(|(_, (a, b))| a != b) {
        panic!("{name}: cambia la linea {n}\n  limpio: {a}\n  ahora:  {b}");
    }
    assert_eq!(clean.len(), other.len(), "{name}: cambia el largo");
}

#[test]
fn construir_no_llama_a_nada_de_la_pagina() {
    let clean = dump_of(&mut page(HTTPS).0);
    let (mut w, _) = page(HTTPS);
    js(&mut w, DIRTY);
    js(&mut w, READ_ALL);
    assert_eq!(js(&mut w, "__limpiar()"), "0");
    assert_same("con los prototipos trampeados", &clean, &dump_of(&mut w));
}

#[test]
fn con_los_prototipos_congelados() {
    let (mut w, _) = page(HTTPS);
    js(&mut w, "Object.freeze(Object.prototype); Object.freeze(Function.prototype); Object.freeze(Array.prototype);");
    js(&mut w, READ_ALL);
    check(
        &mut w,
        r#"
        let n = 0;
        for (const k of Reflect.ownKeys(globalThis)) {
          const d = Object.getOwnPropertyDescriptor(globalThis, k), C = d.value;
          if (typeof C !== 'function' || !Object.getOwnPropertyDescriptor(C, 'prototype') || C.prototype === undefined) continue;
          if (C.name === k && C.prototype.constructor === C) n++;
        }
        eq(n > 300, true);
        eq(Object.getPrototypeOf(HTMLTableElement.prototype), HTMLElement.prototype);
        eq(Object.getPrototypeOf(HTMLElement), Element);
        "#,
    );
}

/// El navegador crea objetos de clases cuyo nombre global la pagina cambio o borro antes de que
/// nadie las leyera: salen con la cadena de siempre.
#[test]
fn el_nombre_global_no_cuenta_para_construir() {
    let (mut w, _) = page(HTTPS);
    check(
        &mut w,
        r#"
        try { Object.freeze(window); } catch (e) { eq(e.name, 'TypeError'); }
        Object.defineProperty(window, 'HTMLTableElement', { value: 5, writable: false, configurable: false });
        delete window.Comment;
        window.HTMLVideoElement = 1;
        window.HTMLElement = function falsa() {};
        window.Attr = null;
        const table = document.createElement('table'), video = document.createElement('video');
        const chain = o => { const out = []; for (let p = Object.getPrototypeOf(o); p; p = Object.getPrototypeOf(p)) out.push(p.constructor.name); return out.join(' '); };
        eq(chain(table), 'HTMLTableElement HTMLElement Element Node EventTarget Object');
        eq(chain(video), 'HTMLVideoElement HTMLMediaElement HTMLElement Element Node EventTarget Object');
        eq(chain(document.createComment('c')), 'Comment CharacterData Node EventTarget Object');
        table.setAttribute('x', '1');
        eq(chain(table.getAttributeNode('x')), 'Attr Node EventTarget Object');
        eq(window.HTMLTableElement, 5); eq(window.Comment, undefined); eq(window.HTMLVideoElement, 1);
        "#,
    );
}

#[test]
fn construir_con_el_recolector_en_estres() {
    let clean = dump_of(&mut page(HTTPS).0);
    let (mut w, _) = page(HTTPS);
    // Los nombres pendientes sobreviven a una recoleccion antes de construir nada.
    w.collect_garbage();
    w.runtime().set_gc_stress(true);
    js(&mut w, READ_ALL);
    w.runtime().set_gc_stress(false);
    assert_same("con el recolector en estres", &clean, &dump_of(&mut w));
}

/// Construir clases con el monton al limite es como cualquier otra reserva: como mucho un
/// `RangeError` en el guion, y al liberar la ventana esta entera.
#[test]
fn sin_memoria_no_queda_nada_a_medias() {
    const HEAP: usize = 48 << 20;
    let small = || {
        let opts = WindowOptions { url: HTTPS.into(), limits: rsm_js::Limits { heap_bytes: HEAP, ..Default::default() }, ..Default::default() };
        let shared = Rc::new(Shared { seed: Cell::new(0x9e3779b97f4a7c15), service_workers: Cell::new(true), ..Default::default() });
        window_with_shared("<!DOCTYPE html><html><head></head><body></body></html>", opts, shared).0
    };
    let clean = dump_of(&mut small());
    let mut w = small();
    js(
        &mut w,
        "self.keys = Reflect.ownKeys(globalThis); self.ballast = []; try { for (;;) ballast.push(new Array(500).fill(1.5)); } catch (e) { ballast.length -= 4; }",
    );
    let built = w.runtime().built_classes();
    let out = w.eval("for (let i = 0; i < keys.length; i++) { try { Object.getOwnPropertyDescriptor(globalThis, keys[i]); } catch (e) { if (e.name !== 'RangeError') throw e; } }", "leer");
    assert!(out.as_ref().is_ok() || out.as_ref().is_err_and(|e| e.contains("Out of memory")), "{out:?}");
    assert!(w.runtime().built_classes() > built);
    assert!(w.runtime().memory_usage() > HEAP - (1 << 20), "no se llego al limite");
    w.collect_garbage();
    js(&mut w, "delete self.ballast; delete self.keys;");
    w.collect_garbage();
    js(&mut w, READ_ALL);
    assert_same("despues de quedarse sin memoria", &clean, &dump_of(&mut w));
}

/// Lo que llega clonado a un worker que nunca leyo su interfaz sale de su clase.
#[test]
fn clonar_hacia_quien_no_ha_leido_la_interfaz() {
    // Primero la clase de cada objeto, y solo despues el nombre global.
    const SHOW: &str = "c => { const C = Object.getPrototypeOf(c).constructor; return C.name + ':' + (C === self[C.name]); }";
    let (mut w, sh) = page(HTTPS);
    let script = format!("onmessage = e => fetch('/volcado', {{ method: 'POST', body: [...e.data, ...e.ports].map({SHOW}).join('|') }});");
    js(
        &mut w,
        "self.w = new Worker('w.js'); const c = new MessageChannel();
         crypto.subtle.generateKey({ name: 'AES-GCM', length: 128 }, true, ['encrypt'])
           .then(k => w.postMessage([new Blob(['a']), new File(['b'], 'n'), new DOMException('m', 'AbortError'), k], [c.port1]));",
    );
    assert_eq!(receive(&mut w, &sh, &script), "Blob:true|File:true|DOMException:true|CryptoKey:true|MessagePort:true");
}

/// Las cadenas, los `instanceof` y lo que los guiones internos anaden a las interfaces salen igual
/// se lea antes el hijo o el padre.
#[test]
fn instanceof_y_herencia_en_cualquier_orden() {
    const CHECKS: &str = r#"
        const NS = 'http://www.w3.org/2000/svg', el = n => document.createElementNS(NS, n);
        const s = el('svg'), r = el('rect'), t = el('text');
        document.body.appendChild(s); s.appendChild(r); s.appendChild(t); t.textContent = 'ab';
        const v = document.createElement('video');
        for (const C of [HTMLVideoElement, HTMLMediaElement, HTMLElement, Element, Node, EventTarget]) eq(v instanceof C, true, C.name);
        eq(v instanceof HTMLDivElement, false);
        eq(Object.getPrototypeOf(HTMLVideoElement), HTMLMediaElement);
        eq(new File([], 'n') instanceof Blob, true);
        for (const C of [SVGRectElement, SVGGeometryElement, SVGGraphicsElement, SVGElement, Element]) eq(r instanceof C, true, C.name);
        eq(r.viewportElement, s);
        s.setAttribute('viewBox', '0 1 2 3'); eq(s.viewBox.baseVal.height, 3);
        eq(s.createSVGRect() instanceof DOMRect, true); eq(s.createSVGRect() instanceof DOMRectReadOnly, true);
        eq(s.createSVGPoint() instanceof DOMPoint, true); eq(s.createSVGMatrix() instanceof DOMMatrix, true);
        eq(s.createSVGNumber() instanceof SVGNumber, true); eq(s.createSVGTransform() instanceof SVGTransform, true);
        eq(t.LENGTHADJUST_SPACINGANDGLYPHS, 2); eq(SVGTextContentElement.LENGTHADJUST_SPACING, 1);
        eq(typeof t.textLength.baseVal.value, 'number');
        eq(SVGGradientElement.SVG_SPREADMETHOD_REPEAT, 3);
        eq(NodeFilter.SHOW_ALL, 0xFFFFFFFF); eq(Node.ELEMENT_NODE, 1); eq(document.body.ELEMENT_NODE, 1);
    "#;
    const PARENTS_FIRST: &str = "void EventTarget; void Node; void Element; void SVGElement; void HTMLElement; void DOMRectReadOnly; void Blob;";
    for before in ["", PARENTS_FIRST] {
        let (mut w, _) = page(HTTPS);
        js(&mut w, before);
        check(&mut w, CHECKS);
    }
    let (mut w, sh) = page(HTTPS);
    let script = "onmessage = () => fetch('/volcado', { method: 'POST', body: [
        new File([], 'a') instanceof Blob, self instanceof DedicatedWorkerGlobalScope, self instanceof WorkerGlobalScope,
        self instanceof EventTarget, Object.getPrototypeOf(File.prototype) === Blob.prototype, typeof MediaSource.canConstructInDedicatedWorker,
      ].join() });";
    js(&mut w, "new Worker('w.js').postMessage(0);");
    assert_eq!(receive(&mut w, &sh, script), "true,true,true,true,true,boolean");
}

/// Lo que un guion puede ver de su ventana llamando a los accesores (los del global, `navigator`,
/// `screen` y `document`): de cada nombre, su tipo; y que contextos de lienzo da.
const PROBE: &str = "(function () {
  const out = [];
  const type = (o, k) => { try { const v = o[k]; return v === null ? 'null' : typeof v; } catch (e) { return 'lanza ' + e.name; } };
  const all = (name, o) => {
    const names = new Set();
    for (let p = o; p && p !== Object.prototype; p = Object.getPrototypeOf(p)) for (const k of Object.getOwnPropertyNames(p)) names.add(k);
    for (const k of [...names].sort()) if (!/^[0-9]+$/.test(k)) out.push(name + '.' + k + ' ' + type(o, k));
  };
  all('window', window);
  all('navigator', navigator);
  for (const kind of ['2d', 'webgl', 'webgl2', 'bitmaprenderer']) out.push('lienzo ' + kind + ' ' + (document.createElement('canvas').getContext(kind) === null ? 'no' : 'si'));
  out.push('seguro ' + isSecureContext);
  return out.sort().join('\\n');
})()";

/// El documento en blanco de un marco ofrece lo mismo que la ventana que lo contiene: ni mas en una
/// pagina `http` (`caches`, `deviceMemory`, `userAgentData`...), ni menos (lienzos, WebGL).
#[test]
fn marco_en_blanco_como_su_ventana() {
    let mut wrong = Vec::new();
    for url in ["https://example.test/dir/page.html", "http://example.test/dir/page.html"] {
        let shared = Rc::new(Shared { seed: Cell::new(0x9e3779b97f4a7c15), service_workers: Cell::new(true), ..Default::default() });
        shared.canvas.set(true);
        shared.webgl.set(true);
        shared.webgl2.set(true);
        let (mut w, _) =
            window_with_shared("<!DOCTYPE html><html><head></head><body></body></html>", WindowOptions { url: url.into(), ..Default::default() }, shared);
        let code = json_string(PROBE);
        let dump = json_string(DUMP);
        let window_probe = js(&mut w, &format!("(0, eval)({code})"));
        let window_dump = js(&mut w, &format!("(0, eval)({dump})"));
        js(&mut w, "self.f = document.createElement('iframe'); document.body.append(f); 'ok'");
        let frame_probe = js(&mut w, &format!("f.contentWindow.eval({code})"));
        let frame_dump = js(&mut w, &format!("f.contentWindow.eval({dump})"));
        for (what, window, frame) in [("accesores", window_probe, frame_probe), ("volcado", window_dump, frame_dump)] {
            if let Ok(dir) = std::env::var("RSM_VOLCADO") {
                let scheme = &url[..url.find(':').unwrap_or(0)];
                std::fs::write(std::path::Path::new(&dir).join(format!("{scheme}-{what}-ventana.txt")), &window).expect("volcado");
                std::fs::write(std::path::Path::new(&dir).join(format!("{scheme}-{what}-marco.txt")), &frame).expect("volcado");
            }
            // `frameElement` es lo unico que ha de diferir: el elemento del marco, o `null` arriba.
            let lines = |s: &str| s.lines().filter(|l| !l.starts_with("window.frameElement ")).map(str::to_string).collect::<BTreeSet<String>>();
            let (a, b) = (lines(&window), lines(&frame));
            let only_window: Vec<&String> = a.difference(&b).collect();
            let only_frame: Vec<&String> = b.difference(&a).collect();
            if !only_window.is_empty() || !only_frame.is_empty() {
                wrong.push(format!("{url}, {what}:\nsolo en la ventana {only_window:#?}\nsolo en el marco {only_frame:#?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Desde el documento en blanco de un marco no se llega a los service workers: las peticiones se
/// contestan, no se quedan esperando.
#[test]
fn service_workers_en_un_marco_en_blanco() {
    let (mut w, sh) = page("https://example.test/dir/page.html");
    js(
        &mut w,
        "const f = document.createElement('iframe'); document.body.append(f); const sw = f.contentWindow.navigator.serviceWorker; self.log = [];
         sw.register('/sw.js').then(() => log.push('registrado'), e => log.push('register ' + e.name));
         sw.getRegistration().then(r => log.push('getRegistration ' + r), e => log.push(e.name));
         sw.getRegistrations().then(r => log.push('getRegistrations ' + r.length), e => log.push(e.name));
         'ok'",
    );
    for _ in 0..10 {
        w.run_tasks(1000);
    }
    assert_eq!(js(&mut w, "log.sort().join()"), "getRegistration undefined,getRegistrations 0,register InvalidStateError", "{:?}", sh.console.borrow());
}
