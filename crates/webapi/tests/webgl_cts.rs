//! Suite de conformidad de Khronos para WebGL 1 (`conformance/`), con el ejecutor WARP en el
//! propio proceso. No incluye nada de la suite: lee una copia local de `sdk/tests` de la ruta de
//! `WEBGL_CTS_DIR`. Sin la variable, la prueba no hace nada. `WEBGL_CTS_FILTER` limita a las
//! rutas que contienen ese texto; `WEBGL_CTS_VERBOSE` muestra cada archivo.
#![forbid(unsafe_code)]

mod common;
mod cts_comun;
use common::*;
use cts_comun::*;
use rsm_webapi::*;
use std::cell::Cell;

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

const ORIGIN: &str = "http://webgl-cts.test";

fn serve(w: &mut Window, sh: &Shared, root: &Path, served: &mut usize) {
    loop {
        let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().iter().skip(*served).cloned().collect();
        if reqs.is_empty() {
            return;
        }
        *served += reqs.len();
        for (id, r) in reqs {
            let path = r.url.strip_prefix(ORIGIN).unwrap_or("").split(['?', '#']).next().unwrap_or("").to_string();
            let body = if !path.is_empty() && !path.contains("..") { std::fs::read(root.join(path.trim_start_matches('/'))).ok() } else { None };
            let ct = if path.ends_with(".js") {
                "text/javascript"
            } else if path.ends_with(".png") {
                "image/png"
            } else if path.ends_with(".jpg") {
                "image/jpeg"
            } else if path.ends_with(".css") {
                "text/css"
            } else if path.ends_with(".vert") || path.ends_with(".frag") || path.ends_with(".txt") {
                "text/plain"
            } else {
                "text/html"
            };
            let status = if body.is_some() { 200 } else { 404 };
            let head = ResponseHead {
                url: r.url.clone(),
                status,
                status_text: "".into(),
                headers: vec![("content-type".into(), ct.into())],
                response_type: "basic".into(),
                redirected: false,
            };
            w.fetch_response(id, &head);
            if let Some(b) = body {
                w.fetch_data(id, &b);
            }
            w.fetch_finished(id, true);
        }
    }
}

fn run_file(root: &Path, rel: &str) -> (u32, u32, bool, String) {
    let Ok(bytes) = std::fs::read(root.join(rel)) else { return (0, 0, false, "no existe".into()) };
    let html = String::from_utf8_lossy(&bytes).into_owned();
    // Aviso de fin antes de cualquier script de la pagina.
    let hook = format!("<script>{}</script>", sync_xhr_shim(root));
    let html = match html.find("<head>") {
        Some(i) => format!("{}{hook}{}", &html[..i + 6], &html[i + 6..]),
        None => format!("{hook}{html}"),
    };
    let shared = Rc::new(Shared { webgl: Cell::new(true), webgl2: Cell::new(true), seed: Cell::new(7), ..Default::default() });
    let mut parser = rsm_html::Parser::new(rsm_html::ParserOptions::default());
    parser.feed_str(&html);
    parser.finish();
    let opts = WindowOptions { url: format!("{ORIGIN}/{rel}"), task_time_limit: Duration::from_secs(300), canvas_noise: false, ..Default::default() };
    let Ok(mut w) = Window::with_parser(Box::new(TestHost(shared.clone())), opts, parser) else { return (0, 0, false, "ventana".into()) };
    let mut served = 0;
    loop {
        let ev = match w.parser() {
            Some(mut p) => p.run(),
            None => break,
        };
        match ev {
            rsm_html::ParseEvent::Script(n) => {
                if w.parser_script(n) == ScriptOutcome::Blocking {
                    serve(&mut w, &shared, root, &mut served);
                    // Los scripts grandes se compilan en otro hilo: se espera a que esten listos.
                    let t0 = std::time::Instant::now();
                    while w.has_blocking_script() && !w.blocking_script_ready() && t0.elapsed() < Duration::from_secs(30) {
                        w.run_tasks(10);
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    w.run_blocking_script();
                }
                if let Some(mut p) = w.parser() {
                    p.script_finished();
                }
            }
            rsm_html::ParseEvent::Done | rsm_html::ParseEvent::NeedInput => break,
            _ => {}
        }
    }
    w.finish_parsing();
    let mut loaded = false;
    let started = std::time::Instant::now();
    for _ in 0..3000 {
        serve(&mut w, &shared, root, &mut served);
        w.run_tasks(1000);
        if w.wants_animation_frame() {
            let t = shared.now.get();
            w.run_animation_frame(t);
        }
        if !loaded && w.pending_scripts() == 0 {
            loaded = true;
            w.fire_load();
            continue;
        }
        // Sin limite de reloj (las cifras no deben depender de la carga de la maquina): un archivo
        // que no termina se corta por vueltas; el de reloj es solo de seguridad.
        if w.eval("window._didNotifyFinishedToHarness === true", "cts").unwrap_or_default() == "true" || started.elapsed() > Duration::from_secs(900) {
            break;
        }
        match w.next_wakeup() {
            Some(t) if t > shared.now.get() => shared.now.set(t),
            Some(_) => {}
            None => shared.now.set(shared.now.get() + 16.0),
        }
    }
    let r = w.eval("(typeof RESULTS === 'object' ? RESULTS.pass + '|' + RESULTS.fail : '0|0') + '|' + (window._didNotifyFinishedToHarness === true) + '|' + Array.from(document.querySelectorAll('.fail')).slice(0, 3).map(e => (e.parentNode ? e.parentNode.textContent : e.textContent).slice(0, 300)).join(' ;; ')", "cts").unwrap_or_default();
    let mut p = r.splitn(4, '|');
    let pass = p.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let fail = p.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let done = p.next() == Some("true");
    let errs: Vec<String> = shared.console.borrow().iter().filter(|c| c.0 == ConsoleLevel::Error).take(2).map(|c| c.1.chars().take(200).collect()).collect();
    (pass, fail, done, format!("{} {}", p.next().unwrap_or(""), errs.join(" | ")))
}

#[test]
fn khronos_webgl1_conformance() {
    suite("conformance", false, None, run_file);
}

/// La de WebGL 2 (`conformance2/`).
#[test]
fn khronos_webgl2_conformance() {
    suite("conformance2", true, None, run_file);
}
