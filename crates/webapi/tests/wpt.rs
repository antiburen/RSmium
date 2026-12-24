//! Conformidad con web-platform-tests.
//!
//! No incluye nada de WPT: lee una copia local de la ruta de la variable de
//! entorno `RSM_WPT_DIR` (la raiz con `resources/`, `dom/`, `domparsing/`...).
//! Sin la variable, la prueba no hace nada. `RSM_WPT_INFORME=<archivo>` anade una linea por
//! subprueba (archivo, estado y nombre), para comparar dos medidas. Directorios a medir: `RSM_WPT_DIRS`
//! (separados por comas; por defecto `dom,domparsing,html/dom`).
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const ORIGIN: &str = "http://web-platform.test";
/// El de los archivos `.https.`, que necesitan un contexto seguro (Web Locks, WebCrypto...).
const SECURE_ORIGIN: &str = "https://web-platform.test";

/// Sustituto de `testharnessreport.js`: recoge los resultados.
const REPORT: &str = r#"
setup({ output: false, explicit_timeout: false, timeout_multiplier: 1 });
add_completion_callback(function (tests, status) {
  window.__wpt = tests.map(function (t) { return [t.name, t.status, t.message || ''] });
  window.__wptStatus = status.status;
  window.__wptMessage = status.message || '';
});
"#;

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    // Las cifras propias de un archivo se piden por su ruta.
    if dir.is_file() {
        out.push(dir.to_path_buf());
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        if p.is_dir() {
            if name != "resources" && name != "support" && !name.starts_with('.') && name != "crashtests" {
                collect(&p, out);
            }
            continue;
        }
        let test = (name.ends_with(".html") || name.ends_with(".htm") || name.ends_with(".xhtml"))
            && !name.contains("-ref")
            && !name.contains("_ref")
            && !name.starts_with("reference");
        let js = name.ends_with(".window.js") || name.ends_with(".any.js");
        if test || js {
            out.push(p);
        }
    }
}

/// Pagina generada para `.any.js` y `.window.js` (con sus `// META: script=`).
fn wrapper(path: &Path, url_path: &str) -> String {
    let src = std::fs::read_to_string(path).unwrap_or_default();
    let mut scripts = String::new();
    for line in src.lines() {
        if let Some(rest) = line.trim().strip_prefix("// META: script=") {
            scripts.push_str(&format!("<script src=\"{}\"></script>\n", rest.trim()));
        }
    }
    // El script es el propio `.js`, no la pagina generada.
    let _ = url_path;
    let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    format!(
        "<!DOCTYPE html><meta charset=utf-8><script src=\"/resources/testharness.js\"></script><script src=\"/resources/testharnessreport.js\"></script>\n{scripts}<div id=log></div><script src=\"{file}\"></script>"
    )
}

fn serve(w: &mut Window, sh: &Shared, root: &Path, served: &mut usize) {
    loop {
        let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().iter().skip(*served).cloned().collect();
        if reqs.is_empty() {
            return;
        }
        *served += reqs.len();
        for (id, r) in reqs {
            let path =
                r.url.strip_prefix(ORIGIN).or_else(|| r.url.strip_prefix(SECURE_ORIGIN)).unwrap_or("").split(['?', '#']).next().unwrap_or("").to_string();
            let body: Option<Vec<u8>> = if path == "/resources/testharnessreport.js" {
                Some(REPORT.as_bytes().to_vec())
            } else if !path.is_empty() && !path.contains("..") {
                std::fs::read(root.join(path.trim_start_matches('/'))).ok()
            } else {
                None
            };
            let ct = if path.ends_with(".js") {
                "text/javascript"
            } else if path.ends_with(".xml") {
                "application/xml"
            } else if path.ends_with(".css") {
                "text/css"
            } else {
                "text/html"
            };
            match body {
                Some(b) => {
                    let head = ResponseHead {
                        url: r.url.clone(),
                        status: 200,
                        status_text: "OK".into(),
                        headers: vec![("content-type".into(), ct.into())],
                        response_type: "basic".into(),
                        redirected: false,
                    };
                    w.fetch_response(id, &head);
                    w.fetch_data(id, &b);
                    w.fetch_finished(id, true);
                }
                None => {
                    let head = ResponseHead {
                        url: r.url.clone(),
                        status: 404,
                        status_text: "Not Found".into(),
                        headers: vec![],
                        response_type: "basic".into(),
                        redirected: false,
                    };
                    w.fetch_response(id, &head);
                    w.fetch_finished(id, true);
                }
            }
        }
    }
}

/// Como el motor: el script bloqueante solo se ejecuta cuando tiene su codigo. Uno grande
/// (`testharness.js`) se compila en otro hilo y llega con [`Window::run_tasks`].
fn wait_blocking(w: &mut Window, sh: &Shared, root: &Path, served: &mut usize) {
    // Vueltas y no reloj: cada una sin respuesta duerme 1 ms, y con la maquina cargada duran mas.
    for _ in 0..20_000 {
        serve(w, sh, root, served);
        if w.blocking_script_ready() {
            return;
        }
        w.run_tasks(0);
        if !w.blocking_script_ready() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// IndexedDB: el motor del navegador, en el mismo hilo. Devuelve si hubo trafico.
fn serve_idb(w: &mut Window, sh: &Shared, b: &mut rsm_idb::Backend, streams: &mut std::collections::HashMap<u32, rsm_idb::tlv::Stream>) -> bool {
    let msgs: Vec<(u32, Vec<u8>)> = std::mem::take(&mut *sh.idb.borrow_mut());
    let mut any = !msgs.is_empty();
    let origin = (ORIGIN.to_string(), ORIGIN.to_string());
    for (ctx, data) in msgs {
        let Ok(frames) = streams.entry(ctx).or_default().push(&data) else { continue };
        for f in frames {
            let _ = b.handle(rsm_idb::Client { host: 1, page: 1, doc: 1, ctx }, &origin, f);
        }
    }
    for (c, bytes) in b.take_out() {
        any = true;
        w.idb_message(c.ctx, &bytes);
    }
    any
}

/// Portapapeles: el falso en memoria de las pruebas. Devuelve si habia respuestas pendientes.
fn serve_clipboard(w: &mut Window, sh: &Shared) -> bool {
    let replies = std::mem::take(&mut *sh.clipboard_replies.borrow_mut());
    let any = !replies.is_empty();
    for (id, outcome) in replies {
        w.clipboard_reply(id, outcome);
    }
    any
}

/// Los plazos son CPU del hilo y no reloj, para que el resultado no dependa de la carga: por tarea
/// de script, y por archivo mientras sigue habiendo trafico que servir.
const TASK_CPU: Duration = Duration::from_secs(30);
const FILE_CPU: Duration = Duration::from_secs(20);
/// Lo que avanza el reloj de prueba en cada lectura: sin avance, lo que espera a que pase el
/// tiempo en un bucle no acaba nunca.
const CLOCK_STEP_MS: f64 = 0.02;

fn thread_cpu() -> Option<Duration> {
    rsm_sys::process::current_thread_cpu_time().ok()
}

/// Ejecuta un archivo de prueba: (subpruebas superadas, totales, estado del arnes).
fn run_file(root: &Path, path: &Path) -> (usize, usize, String) {
    let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let is_js = rel.ends_with(".js");
    let url_path = if is_js { format!("/{}", rel.trim_end_matches(".js")) + ".html" } else { format!("/{rel}") };
    let html = if is_js { wrapper(path, &url_path) } else { String::from_utf8_lossy(&std::fs::read(path).unwrap_or_default()).into_owned() };
    let shared = Rc::new(Shared::default());
    // Las ordenes de edicion miran `white-space` y `display` computados.
    shared.styles.set(path.components().any(|c| c.as_os_str() == "editing" || c.as_os_str() == "input-events"));
    shared.step.set(CLOCK_STEP_MS);
    let mut parser = rsm_html::Parser::new(rsm_html::ParserOptions::default());
    parser.feed_str(&html);
    parser.finish();
    let origin = if rel.contains(".https.") { SECURE_ORIGIN } else { ORIGIN };
    let opts = WindowOptions { url: format!("{origin}{url_path}"), task_time_limit: TASK_CPU, budget_clock: Some(thread_cpu), ..Default::default() };
    let Ok(mut w) = Window::with_parser(Box::new(TestHost(shared.clone())), opts, parser) else { return (0, 0, "ventana".into()) };
    let mut served = 0;
    let mut steps = 0;
    loop {
        steps += 1;
        if steps > 100_000 {
            break;
        }
        let ev = match w.parser() {
            Some(mut p) => p.run(),
            None => break,
        };
        match ev {
            rsm_html::ParseEvent::Script(n) => {
                if w.parser_script(n) == ScriptOutcome::Blocking {
                    wait_blocking(&mut w, &shared, root, &mut served);
                    w.run_blocking_script();
                }
                if let Some(mut p) = w.parser() {
                    p.script_finished();
                }
            }
            rsm_html::ParseEvent::Done => break,
            rsm_html::ParseEvent::NeedInput => break,
            _ => {}
        }
    }
    w.finish_parsing();
    let mut loaded = false;
    let mut idb = rsm_idb::Backend::new(idb_extractor());
    idb.set_injector(idb_injector());
    let mut streams = std::collections::HashMap::new();
    let mut coord = coord_hub::CoordHub::default();
    let mut idle = 0;
    let start = thread_cpu().unwrap_or_default();
    for _ in 0..200_000 {
        serve(&mut w, &shared, root, &mut served);
        w.run_tasks(1000);
        let ops = std::mem::take(&mut *shared.coord.borrow_mut());
        if serve_idb(&mut w, &shared, &mut idb, &mut streams) | coord.serve(&mut w, ops) | serve_clipboard(&mut w, &shared) {
            w.run_tasks(1000);
            if thread_cpu().unwrap_or_default().saturating_sub(start) < FILE_CPU {
                continue;
            }
        }
        idle += 1;
        if idle > 400 {
            break;
        }
        if idle > 20 {
            // Los workers van en otros hilos: se les da tiempo real.
            std::thread::sleep(Duration::from_millis(1));
        }
        if w.wants_animation_frame() {
            let t = shared.now.get();
            w.run_animation_frame(t);
        }
        if !loaded && w.pending_scripts() == 0 {
            loaded = true;
            w.fire_load();
            continue;
        }
        let done = w.eval("typeof __wptStatus === 'number'", "wpt").unwrap_or_default() == "true";
        if done {
            break;
        }
        match w.next_wakeup() {
            Some(t) if t > shared.now.get() => shared.now.set(t),
            Some(_) => {}
            None => shared.now.set(shared.now.get() + 100.0),
        }
    }
    let r = w.eval("typeof __wpt === 'undefined' ? '' : __wpt.filter(t => t[1] === 0).length + '|' + __wpt.length + '|' + __wptStatus + '|' + (__wptMessage || '').slice(0, 200) + '|' + __wpt.filter(t => t[1] !== 0).slice(0, 3).map(t => t[0].slice(0, 60) + ' => ' + String(t[2]).slice(0, 160)).join(' ;; ')", "wpt").unwrap_or_default();
    if std::env::var("RSM_WPT_CONSOLE").is_ok() {
        for c in shared.console.borrow().iter() {
            eprintln!("  consola: {:?} {}", c.0, c.1);
        }
    }
    // No usa testharness.js: su arnes escribe los contadores en la pagina. Sus superadas van como
    // cifra propia.
    if rel == "html/dom/reflection-original.html" {
        let passed = w.eval("document.getElementById('passed').textContent", "wpt").unwrap_or_default();
        println!("SUITE wpt-webapi {rel} {passed}");
    }
    if r.is_empty() {
        return (0, 0, "sin resultados".into());
    }
    if let Ok(path) = std::env::var("RSM_WPT_INFORME") {
        let all = w.eval(r"__wpt.map(t => t[1] + '\t' + String(t[0]).replace(/[\t\r\n]/g, ' ')).join('\n')", "wpt").unwrap_or_default();
        let lines: String = all.lines().map(|l| format!("{rel}\t{l}\n")).collect();
        let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(lines.as_bytes()));
    }
    let mut parts = r.splitn(4, '|');
    let passed = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let total = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let status = parts.next().unwrap_or("").to_string();
    let rest = parts.next().unwrap_or("");
    (passed, total, format!("{status} {rest}"))
}
#[test]
fn web_platform_tests() {
    let Ok(root) = std::env::var("RSM_WPT_DIR") else { return };
    let root = PathBuf::from(root);
    let dirs = std::env::var("RSM_WPT_DIRS").unwrap_or_else(|_| "dom,domparsing,html/dom".into());
    let verbose = std::env::var("RSM_WPT_VERBOSE").is_ok();
    let mut by_dir: BTreeMap<String, (usize, usize, usize, usize)> = BTreeMap::new();
    for d in dirs.split(',') {
        let mut files = Vec::new();
        collect(&root.join(d.trim()), &mut files);
        let filter = std::env::var("RSM_WPT_FILTER").unwrap_or_default();
        for f in files {
            if !filter.is_empty() && !f.to_string_lossy().contains(&filter) {
                continue;
            }
            let rel = f.strip_prefix(&root).unwrap_or(&f).to_string_lossy().replace('\\', "/");
            let key = rel.rsplit_once('/').map_or("", |x| x.0).to_string();
            let r = std::panic::catch_unwind(|| run_file(&root, &f));
            let (p, t, st) = r.unwrap_or((0, 0, "panico".into()));
            if verbose {
                eprintln!("{rel}: {p}/{t} [{st}]");
            }
            let e = by_dir.entry(key).or_default();
            e.0 += p;
            e.1 += t;
            e.2 += 1;
            if t > 0 && st.starts_with("0 ") {
                e.3 += 1;
            }
        }
    }
    let (mut p, mut t, mut files, mut ok) = (0, 0, 0, 0);
    for (d, (dp, dt, df, dok)) in &by_dir {
        eprintln!(
            "{d:40} {dp:6}/{dt:6} subpruebas ({:5.1} %), archivos con arnes completo {dok}/{df}",
            if *dt > 0 { *dp as f64 * 100.0 / *dt as f64 } else { 0.0 }
        );
        p += dp;
        t += dt;
        files += df;
        ok += dok;
    }
    eprintln!("TOTAL {p}/{t} subpruebas ({:.1} %), {ok}/{files} archivos con arnes completo", if t > 0 { p as f64 * 100.0 / t as f64 } else { 0.0 });
}

/// Regresion: un `testharness.js` grande (se compila en otro hilo) tiene que estar listo antes
/// de ejecutarse como script bloqueante, o `setup` y `test` no existen y no hay resultados.
#[test]
fn testharness_grande_registra_sus_pruebas() {
    let root = std::env::temp_dir().join(format!("rsm-wpt-grande-{}", std::process::id()));
    std::fs::create_dir_all(root.join("resources")).unwrap();
    std::fs::create_dir_all(root.join("dom")).unwrap();
    let mut harness = String::from("/* relleno para que pase de 200 KB */\n");
    while harness.len() < 256 * 1024 {
        harness.push_str("var relleno_de_prueba = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];\n");
    }
    harness.push_str(
        r#"
var __tests = [], __callbacks = [];
function setup() {}
function add_completion_callback(f) { __callbacks.push(f); }
function test(f, name) {
  try { f(); __tests.push({ name: name, status: 0 }); } catch (e) { __tests.push({ name: name, status: 1, message: String(e) }); }
}
addEventListener('load', function () { __callbacks.forEach(function (f) { f(__tests, { status: 0 }); }); });
"#,
    );
    assert!(harness.len() >= 200 * 1024);
    std::fs::write(root.join("resources/testharness.js"), &harness).unwrap();
    std::fs::write(root.join("dom/a.window.js"), "test(function () {}, 'uno');\ntest(function () {}, 'dos');\n").unwrap();
    let r = run_file(&root, &root.join("dom/a.window.js"));
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!((r.0, r.1), (2, 2), "{}", r.2);
}
