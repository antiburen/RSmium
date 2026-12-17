//! Suite de conformidad de Khronos para WebGL 1 (`conformance/`), con el ejecutor WARP en el
//! propio proceso. No incluye nada de la suite: lee una copia local de `sdk/tests` de la ruta de
//! `WEBGL_CTS_DIR`. Sin la variable, la prueba no hace nada. `WEBGL_CTS_FILTER` limita a las
//! rutas que contienen ese texto; `WEBGL_CTS_VERBOSE` muestra cada archivo.

mod common;
use common::*;
use rsm_webapi::*;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const ORIGIN: &str = "http://webgl-cts.test";

/// Lista de pruebas de un `00_test_list.txt` (recursiva).
fn list(root: &Path, dir: &str, out: &mut Vec<String>, webgl2: bool) {
    let Ok(text) = std::fs::read_to_string(root.join(dir).join("00_test_list.txt")) else { return };
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with("//") {
            continue;
        }
        let mut words = l.split_whitespace().peekable();
        let mut skip = false;
        let mut name = None;
        while let Some(w) = words.next() {
            match w {
                "--min-version" => {
                    let v = words.next().unwrap_or("");
                    skip |= v.starts_with("2.") && !webgl2;
                }
                "--max-version" => {
                    words.next();
                }
                "--slow" => {}
                w => name = Some(w.to_string()),
            }
        }
        let Some(name) = name else { continue };
        if skip || name.contains("offscreencanvas") {
            continue;
        }
        let rel = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
        if name.ends_with("00_test_list.txt") {
            list(root, rel.trim_end_matches("/00_test_list.txt"), out, webgl2);
        } else {
            out.push(rel);
        }
    }
}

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

/// El motor no tiene XHR sincrono, que la suite usa para leer sombreadores y textos pequenos:
/// solo en esta prueba, se precargan esos archivos y se atienden desde un mapa.
fn sync_xhr_shim(root: &Path) -> String {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(root, &p, out);
                continue;
            }
            let n = p.to_string_lossy().to_string();
            if [".vert", ".frag", ".vs", ".fs", ".glsl", ".txt"].iter().any(|x| n.ends_with(x))
                && !n.ends_with("00_test_list.txt")
                && let Ok(t) = std::fs::read_to_string(&p)
                && t.len() < 64 << 10
            {
                out.push((format!("/{}", p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/")), t));
            }
        }
    }
    thread_local! { static CACHE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }
    CACHE.with(|c| {
        c.borrow_mut()
            .get_or_insert_with(|| {
                let mut files = Vec::new();
                walk(root, root, &mut files);
                let mut js = String::from("(function(){ const F = {");
                for (k, v) in files {
                    js += &format!("{}:{},", json(&k), json(&v));
                }
                js += "}; const X = XMLHttpRequest; window.XMLHttpRequest = function(){ const x = new X(); let sync = null; const o = x.open;\n                   x.open = function(m, u, a){ if (a === false) { sync = new URL(u, location.href).pathname; return; } return o.apply(x, arguments); };\n                   const s = x.send; x.send = function(){ if (sync === null) return s.apply(x, arguments); const t = F[sync];\n                   Object.defineProperty(x, 'status', { value: t === undefined ? 404 : 200 }); Object.defineProperty(x, 'readyState', { value: 4 });\n                   Object.defineProperty(x, 'responseText', { value: t === undefined ? '' : t }); if (x.onreadystatechange) x.onreadystatechange(); };\n                   return x; }; })();";
                js
            })
            .clone()
    })
}

fn json(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o += "\\\"",
            '\\' => o += "\\\\",
            '\n' => o += "\\n",
            '\r' => o += "\\r",
            '<' => o += "\\u003c",
            c if (c as u32) < 0x20 => o += &format!("\\u{:04x}", c as u32),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// (superadas, fallidas, terminada, primeros fallos).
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
    suite("conformance", false);
}

/// La de WebGL 2 (`conformance2/`).
#[test]
fn khronos_webgl2_conformance() {
    suite("conformance2", true);
}

fn suite(dir: &str, webgl2: bool) {
    let Ok(root) = std::env::var("WEBGL_CTS_DIR") else { return };
    let root = PathBuf::from(root);
    let filter = std::env::var("WEBGL_CTS_FILTER").unwrap_or_default();
    let verbose = std::env::var("WEBGL_CTS_VERBOSE").is_ok();
    let mut files = Vec::new();
    list(&root, dir, &mut files, webgl2);
    files.retain(|f| f.contains(&filter));
    let mut by_dir: BTreeMap<String, (u32, u32, u32, u32, u32)> = BTreeMap::new();
    for f in &files {
        let r = std::panic::catch_unwind(|| run_file(&root, f));
        let (p, fl, done, why) = r.unwrap_or((0, 1, false, "panico".into()));
        let clean = done && fl == 0 && p > 0;
        if verbose || (!clean && std::env::var("WEBGL_CTS_FAILS").is_ok()) {
            eprintln!("{f}: {p} bien, {fl} mal{} {}", if done { "" } else { " (sin terminar)" }, why);
        }
        let key = f.split('/').take(2).collect::<Vec<_>>().join("/");
        let e = by_dir.entry(key).or_default();
        e.0 += p;
        e.1 += fl;
        e.2 += 1;
        e.3 += clean as u32;
        e.4 += done as u32;
    }
    let (mut p, mut fl, mut n, mut clean, mut done) = (0, 0, 0, 0, 0);
    for (d, (dp, df, dn, dc, dd)) in &by_dir {
        let t = dp + df;
        eprintln!(
            "{d:36} {dp:6}/{t:6} comprobaciones ({:5.1} %), archivos sin fallos {dc}/{dn}, terminados {dd}",
            if t > 0 { *dp as f64 * 100.0 / t as f64 } else { 0.0 }
        );
        p += dp;
        fl += df;
        n += dn;
        clean += dc;
        done += dd;
    }
    let t = p + fl;
    // Para `cargo x suites` (minimos en pruebas/minimos.txt). Con filtro las cifras no valen.
    if filter.is_empty() {
        let name = if webgl2 { "webgl2-khronos" } else { "webgl-khronos" };
        println!("SUITE {name} comprobaciones {p}");
        println!("SUITE {name} archivos {clean}");
    }
    eprintln!(
        "TOTAL {p}/{t} comprobaciones ({:.1} %), archivos sin fallos {clean}/{n} ({:.1} %), terminados {done}",
        if t > 0 { p as f64 * 100.0 / t as f64 } else { 0.0 },
        clean as f64 * 100.0 / n.max(1) as f64
    );
}
