//! Ningun metodo ni accesor de ninguna interfaz construye ni tiene `prototype`, y todas las
//! interfaces construyen (aunque sea para lanzar), como en Chrome, tambien los escritos en los
//! guiones internos. Recorre todo lo alcanzable desde el global de cada clase de contexto.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_idb::tlv::{Item, frame};
use rsm_webapi::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Los que estan mal, uno por linea, y detras cuantas funciones se han mirado. Construyen justo
/// `constructor` y los nombres de interfaz (con mayuscula, o con `webkit` delante) del global o de un
/// espacio de nombres (`WebAssembly`, `Intl`), salvo los `webkitRequest*` y `webkitCancel*`.
const WALK: &str = r#"(function () {
  'use strict';
  const own = Object.prototype.hasOwnProperty;
  // Sin llamarla: construir `String` con ella de `new.target` falla si no construye.
  const builds = f => { try { Reflect.construct(String, [], f); return true; } catch { return false; } };
  // Lo que se crea al primer uso, antes de mirar.
  for (const k of Reflect.ownKeys(globalThis)) { try { void globalThis[k]; } catch {} }
  const bad = [], seen = new Set([globalThis]), queue = [[globalThis, 'global']];
  let functions = 0;
  for (let i = 0; i < queue.length; i++) {
    const [o, at] = queue[i];
    const namespace = typeof o !== 'function' && (o === globalThis || !own.call(o, 'constructor'));
    for (const k of Reflect.ownKeys(o)) {
      const d = Reflect.getOwnPropertyDescriptor(o, k);
      const name = typeof k === 'symbol' ? '[' + k.description + ']' : k;
      for (const [v, kind] of [[d.value, ''], [d.get, 'get '], [d.set, 'set ']]) {
        if (v === null || typeof v !== 'object' && typeof v !== 'function') continue;
        if (typeof v === 'function') {
          // `webkitRequestAnimationFrame` y `webkitCancelAnimationFrame` son funciones, no interfaces.
          const iface = !kind && (k === 'constructor' || namespace && /^(webkit)?[A-Z]/.test(name) && !/^webkit(Request|Cancel)/.test(name));
          if (!iface && (own.call(v, 'prototype') || builds(v))) bad.push('construye: ' + kind + at + '.' + name);
          if (iface && !builds(v)) bad.push('no construye: ' + at + '.' + name);
        }
        if (!seen.has(v)) {
          seen.add(v);
          if (typeof v === 'function') functions++;
          queue.push([v, at + '.' + name]);
        }
      }
    }
  }
  return bad.join('\n') + '|' + functions;
})()"#;

fn page(url: &str) -> (Window, Rc<Shared>) {
    let shared = Rc::new(Shared { seed: Cell::new(0x9e3779b97f4a7c15), ..Default::default() });
    window_with_shared("<!DOCTYPE html><html><head></head><body></body></html>", WindowOptions { url: url.into(), ..Default::default() }, shared)
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn none_builds(context: &str, result: &str) {
    let (bad, functions) = result.rsplit_once('|').expect("resultado");
    assert!(functions.parse::<usize>().expect("cuenta") > 100, "{context}: solo {functions} funciones");
    assert!(bad.is_empty(), "{context}: {} funciones mal:\n{bad}", bad.lines().count());
}

#[test]
fn window_and_frame_methods_do_not_build() {
    for url in ["https://example.test/dir/page.html", "http://example.test/dir/page.html"] {
        let (mut w, _) = page(url);
        none_builds(url, &js(&mut w, &format!("(0, eval)({})", json_string(WALK))));
    }
    let (mut w, _) = page("https://example.test/dir/page.html");
    let code = json_string(WALK);
    none_builds("marco", &js(&mut w, &format!("const f = document.createElement('iframe'); document.body.append(f); f.contentWindow.eval({code})")));
    // Los constructores de verdad escritos en los guiones siguen construyendo.
    check(
        &mut w,
        r#"
        for (const name of ['CompileError', 'LinkError', 'RuntimeError']) {
            const C = WebAssembly[name];
            class Mine extends C {}
            eq(new C('x').message, 'x', name);
            eq(C('y') instanceof C, true, name);
            eq(new Mine('z') instanceof Mine, true, name);
        }
        eq(new WebAssembly.Memory({ initial: 1 }).buffer.byteLength, 65536);
        eq(new KeyframeEffect(document.body, null, 5).target, document.body);
        throws(() => new document.createElement('p'), 'TypeError');
        "#,
    );
}

/// Atiende la red de la pagina hasta que el hilo manda su resultado por `fetch`.
fn receive(w: &mut Window, sh: &Shared, script: &str) -> String {
    let end = Instant::now() + Duration::from_secs(60);
    let mut served = 0;
    loop {
        w.run_tasks(1000);
        let requests: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow()[served..].to_vec();
        served += requests.len();
        for (id, r) in requests {
            if r.url.ends_with("/result") {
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

#[test]
fn worker_methods_do_not_build() {
    let url = "https://example.test/dir/w.js";
    let script = format!("fetch('/result', {{ method: 'POST', body: (0, eval)({}) }});", json_string(WALK));
    let (mut w, sh) = page("https://example.test/dir/page.html");
    js(&mut w, "new Worker('w.js');");
    none_builds("worker", &receive(&mut w, &sh, &script));
    let (mut w, sh) = page("https://example.test/dir/page.html");
    w.start_shared_worker(url, "n", false, "same-origin", None);
    none_builds("worker compartido", &receive(&mut w, &sh, &script));
    let (mut w, sh) = page("https://example.test/dir/page.html");
    let version = || Item::List(vec![Item::Num(1.0), Item::str(url), Item::Num(0.0)]);
    let registration = Item::List(vec![Item::Num(1.0), Item::str("https://example.test/dir/"), Item::Num(0.0), Item::Null, Item::Null, version()]);
    let mut start = Vec::new();
    // `rsm_sw::op::START`.
    frame(&Item::List(vec![Item::Num(370.0), registration, version()]), &mut start);
    w.start_service_worker(url, false, start);
    none_builds("service worker", &receive(&mut w, &sh, &script));
}
