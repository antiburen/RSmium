//! Lo que un guion ve del global de cada clase de contexto, entero (`volcado.js`): no cambia de una
//! carga a otra ni con el orden en que la pagina lee los nombres. Con `RSM_VOLCADO=<carpeta>`
//! escribe los volcados, para comparar dos versiones.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_idb::tlv::{Item, frame};
use rsm_webapi::*;
use std::cell::Cell;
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
    let (mut w, _) = page(url);
    let code = json_string(&format!("{before}\n{DUMP}"));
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
    Shared,
    Service,
}

fn thread(kind: Thread, before: &str) -> String {
    let (mut w, sh) = page("https://example.test/dir/page.html");
    let url = "https://example.test/dir/w.js";
    let script = format!("{before}\nconst texto = {DUMP};\nfetch('/volcado', {{ method: 'POST', body: texto }});");
    match kind {
        Thread::Dedicated => {
            js(&mut w, "new Worker('w.js');");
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
    same("marco", dump, &["Node", "WebGLRenderingContext"], &[]);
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
