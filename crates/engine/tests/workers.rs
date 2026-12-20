//! Workers a traves del motor: hilos propios, red por el anfitrion de la pagina.

mod common;
use common::*;
use std::time::{Duration, Instant};

fn wait_title(t: &mut Test, want: &str) {
    let end = Instant::now() + Duration::from_secs(20);
    while t.host.titles.last().map(String::as_str) != Some(want) {
        assert!(Instant::now() < end, "titulos {:?}, consola {:?}", t.host.titles, t.host.console);
        t.serve();
        t.tick(0);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn worker_con_red_del_motor() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/w.js", "text/javascript", "importScripts('lib.js'); onmessage = async e => { const r = await fetch('n.txt'); postMessage(doble(e.data) + ':' + await r.text() + ':' + crypto.getRandomValues(new Uint8Array(2)).length + ':' + new Date(0).getTimezoneOffset()); };");
    t.resource("https://example.test/dir/lib.js", "text/javascript", "function doble(x) { return 2 * x; }");
    t.resource("https://example.test/dir/n.txt", "text/plain", "siete");
    t.load("<!DOCTYPE html><script>const w = new Worker('w.js'); w.onmessage = e => { document.title = e.data; }; w.postMessage(21);</script>");
    wait_title(&mut t, "42:siete:2:-60");
    assert!(t.urls().contains(&"https://example.test/dir/n.txt"), "{:?}", t.urls());
}

#[test]
fn worker_colgado_se_termina() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><script>window.w = new Worker(URL.createObjectURL(new Blob(['postMessage(1); for (;;) {}']))); w.onmessage = () => { w.terminate(); document.title = 'fin'; };</script>");
    wait_title(&mut t, "fin");
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

/// El script principal de un worker sale como tal (`worker-src`, no `script-src`), con las
/// listas de `worker-src` para sus redirecciones: el navegador lo juzga con su directiva.
#[test]
fn worker_script_goes_out_as_a_worker() {
    let mut t = Test::scripted();
    t.headers = vec![("Content-Security-Policy".into(), "script-src 'self' 'unsafe-inline'; worker-src https://w.test 'self'".into())];
    t.resource("https://example.test/dir/w.js", "text/javascript", "postMessage('hola')");
    t.load("<!DOCTYPE html><script>const w = new Worker('w.js'); w.onmessage = e => { document.title = e.data; };</script>");
    wait_title(&mut t, "hola");
    let (id, req) = t.host.requests.iter().find(|r| r.1.url == "https://example.test/dir/w.js").cloned().expect("pedido");
    assert_eq!(req.destination, rsm_engine::host::Destination::Worker);
    assert_eq!(t.host.csp_src.get(&id), Some(&vec![vec!["https://w.test".to_string(), "'self'".to_string()]]));
}

/// Worker de modulo: el principal y sus `import` estaticos los rige `worker-src` (y salen como
/// worker, con sus listas); un `import()` dinamico, `script-src`.
#[test]
fn module_worker_graph_uses_worker_src() {
    let mut t = Test::scripted();
    t.headers = vec![("Content-Security-Policy".into(), "script-src 'unsafe-inline' https://s.test; worker-src 'self'".into())];
    t.resource("https://example.test/dir/m.js", "text/javascript", "import { x } from './dep.js'; import('./dyn.js').then(() => 'si', () => 'no').then(a => import('https://s.test/d.js').then(m => postMessage(x + ':' + a + ':' + m.y), e => postMessage('fallo ' + e)));");
    t.resource("https://example.test/dir/dep.js", "text/javascript", "export const x = 'dep';");
    t.resource("https://example.test/dir/dyn.js", "text/javascript", "export const z = 1;");
    t.resource("https://s.test/d.js", "text/javascript", "export const y = 'd';");
    t.load("<!DOCTYPE html><script>const w = new Worker('m.js', { type: 'module' }); w.onmessage = e => { document.title = e.data; };</script>");
    wait_title(&mut t, "dep:no:d");
    let find = |t: &Test, u: &str| t.host.requests.iter().find(|r| r.1.url == u).cloned();
    for u in ["https://example.test/dir/m.js", "https://example.test/dir/dep.js"] {
        let (id, req) = find(&t, u).expect(u);
        assert_eq!(req.destination, rsm_engine::host::Destination::Worker, "{u}");
        assert_eq!(t.host.csp_src.get(&id), Some(&vec![vec!["'self'".to_string()]]), "{u}");
    }
    assert!(find(&t, "https://example.test/dir/dyn.js").is_none());
    let (_, d) = find(&t, "https://s.test/d.js").expect("d.js");
    assert_eq!(d.destination, rsm_engine::host::Destination::Script);
}

/// Las redirecciones del grafo de un worker de modulo se juzgan con `worker-src` (que niega
/// otro servidor que `script-src` admite): en el navegador, con las listas de la peticion, y en
/// el renderer, tambien si el navegador no lo hiciera (las listas que lleva la peticion las mira
/// `module_worker_graph_uses_worker_src`).
#[test]
fn module_worker_redirects_use_worker_src() {
    for browser in [true, false] {
        let mut t = Test::scripted();
        t.host.no_browser_csp = !browser;
        t.headers = vec![("Content-Security-Policy".into(), "script-src 'unsafe-inline' https://s.test; worker-src 'self'".into())];
        t.resource("https://s.test/r.js", "text/javascript", "export const b = 2;");
        t.host.redirects.insert("https://example.test/dir/r.js".into(), "https://s.test/r.js".into());
        t.resource("https://example.test/dir/m2.js", "text/javascript", "import './r.js'; postMessage('cargado');");
        t.load("<!DOCTYPE html><script>const w = new Worker('m2.js', { type: 'module' }); w.onmessage = e => { document.title = e.data; }; w.onerror = () => { document.title = 'error'; };</script>");
        wait_title(&mut t, "error");
        // El aviso del navegador no llega aun a la consola del worker: solo se mira el del renderer.
        if !browser {
            assert!(t.errors().iter().any(|e| e.contains("worker-src")), "{:?}", t.errors());
        }
    }
}
