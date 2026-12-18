//! Conformidad con web-platform-tests a traves del motor (con lienzos y workers de verdad).
//!
//! No incluye nada de WPT: lee una copia local de la ruta de `RSM_WPT_DIR` (la raiz, con
//! `resources/`). Sin la variable no hace nada. Directorios: `RSM_WPT_DIRS` (separados por
//! comas; por defecto `html/canvas/element,workers`). Los `.any.js` se ejecutan en ventana y en
//! worker dedicado, como el servidor de WPT.

mod common;
use common::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const ORIGIN: &str = "http://web-platform.test";
const HTTPS_ORIGIN: &str = "https://web-platform.test";

const REPORT: &str = r#"
setup({ output: false, explicit_timeout: false, timeout_multiplier: 1 });
add_completion_callback(function (tests, status) {
  window.__wpt = tests.map(function (t) { return [t.name, t.status, t.message || ''] });
  window.__wptStatus = status.status;
  window.__wptMessage = status.message || '';
});
"#;

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        if p.is_dir() {
            if !matches!(name.as_str(), "resources" | "support" | "crashtests") && !name.starts_with('.') {
                collect(&p, out);
            }
            continue;
        }
        let page = (name.ends_with(".html") || name.ends_with(".htm")) && !name.contains("-ref") && !name.contains("_ref") && !name.contains("-manual");
        let js = name.ends_with(".window.js") || name.ends_with(".any.js") || name.ends_with(".worker.js");
        if page || js {
            out.push(p);
        }
    }
}

/// Lineas `// META: clave=valor`.
fn meta(src: &str, key: &str) -> Vec<String> {
    let k = format!("// META: {key}=");
    src.lines().filter_map(|l| l.trim().strip_prefix(&k).map(|v| v.trim().to_string())).collect()
}

/// Variantes de un archivo: (ruta URL de la pagina, HTML, recursos sinteticos).
/// (ruta URL de la pagina, HTML, recursos sinteticos (ruta, cuerpo)).
type Variant = (String, String, Vec<(String, String)>);

fn variants(root: &Path, path: &Path) -> Vec<Variant> {
    let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let src = std::fs::read_to_string(path).unwrap_or_default();
    let file = rel.rsplit('/').next().unwrap_or("").to_string();
    let dir = rel.rsplit_once('/').map_or("", |x| x.0).to_string();
    let head = "<!DOCTYPE html><meta charset=utf-8><script src=\"/resources/testharness.js\"></script><script src=\"/resources/testharnessreport.js\"></script>";
    if !rel.ends_with(".js") {
        return vec![(format!("/{rel}"), src, Vec::new())];
    }
    let scripts = meta(&src, "script");
    let page_scripts: String = scripts.iter().map(|s| format!("<script src=\"{s}\"></script>")).collect();
    let mut out = Vec::new();
    if let Some(stem) = file.strip_suffix(".worker.js") {
        let html = format!("{head}<div id=log></div><script>fetch_tests_from_worker(new Worker('{file}'));</script>");
        out.push((format!("/{dir}/{stem}.worker.html"), html, Vec::new()));
        return out;
    }
    if let Some(stem) = file.strip_suffix(".window.js") {
        let html = format!("{head}{page_scripts}<div id=log></div><script src=\"{file}\"></script>");
        out.push((format!("/{dir}/{stem}.window.html"), html, Vec::new()));
        return out;
    }
    let stem = file.trim_end_matches(".any.js");
    let globals = meta(&src, "global").join(",");
    let globals: Vec<&str> = if globals.is_empty() { vec!["window", "dedicatedworker"] } else { globals.split(',').map(str::trim).collect() };
    if globals.iter().any(|g| *g == "window" || *g == "default") {
        let html = format!("{head}{page_scripts}<div id=log></div><script src=\"{file}\"></script>");
        out.push((format!("/{dir}/{stem}.any.html"), html, Vec::new()));
    }
    if globals.iter().any(|g| matches!(*g, "dedicatedworker" | "worker" | "default")) {
        let imports: String = scripts.iter().map(|s| format!("importScripts({s:?});\n")).collect();
        let worker = format!("importScripts('/resources/testharness.js');\n{imports}importScripts('{file}');\ndone();\n");
        let html = format!("{head}<div id=log></div><script>fetch_tests_from_worker(new Worker('{stem}.any.worker.js'));</script>");
        out.push((format!("/{dir}/{stem}.any.worker.html"), html, vec![(format!("/{dir}/{stem}.any.worker.js"), worker)]));
    }
    out
}

fn run_one(root: &Path, url_path: &str, html: &str, extra: &[(String, String)]) -> (usize, usize, String) {
    let mut t = Test::scripted();
    // Se mide la conformidad sin la perturbacion de lecturas (que cambia algun bit menos
    // significativo, y las pruebas comparan pixeles exactos).
    if std::env::var("RSM_WPT_NOISE").is_err()
        && let Some(s) = t.script.as_mut()
    {
        s.canvas_noise = false;
    }
    // Los archivos `.https.` piden un contexto seguro (WPT los sirve por HTTPS).
    let origin = if url_path.contains(".https.") { HTTPS_ORIGIN } else { ORIGIN };
    t.host.disk = Some((origin.into(), root.to_path_buf()));
    t.resource(&format!("{origin}/resources/testharnessreport.js"), "text/javascript", REPORT);
    for (p, body) in extra {
        t.resource(&format!("{origin}{p}"), "text/javascript", body.as_bytes());
    }
    t.load_as(&format!("{origin}{url_path}"), "text/html; charset=utf-8", html.as_bytes());
    let done = |t: &mut Test| t.page.eval(&mut t.host, "typeof __wptStatus === 'number'").and_then(|r| r.ok()).as_deref() == Some("true");
    for i in 0..600 {
        if done(&mut t) {
            break;
        }
        t.serve();
        t.tick(if i < 100 { 10 } else { 100 });
        if i % 10 == 0 {
            t.paint();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let q = "typeof __wpt === 'undefined' ? '' : __wpt.filter(t => t[1] === 0).length + '|' + __wpt.length + '|' + __wptStatus + '|' + __wpt.filter(t => t[1] !== 0).slice(0, 3).map(t => t[0].slice(0, 60) + ' => ' + String(t[2]).slice(0, 160)).join(' ;; ')";
    let r = t.page.eval(&mut t.host, q).and_then(|r| r.ok()).unwrap_or_default();
    if r.is_empty() {
        return (0, 0, "sin resultados".into());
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
    let dirs = std::env::var("RSM_WPT_DIRS").unwrap_or_else(|_| "html/canvas/element,workers".into());
    let verbose = std::env::var("RSM_WPT_VERBOSE").is_ok();
    let mut by_dir: BTreeMap<String, (usize, usize, usize, usize)> = BTreeMap::new();
    for d in dirs.split(',') {
        let mut files = Vec::new();
        collect(&root.join(d.trim()), &mut files);
        for f in files {
            for (url, html, extra) in variants(&root, &f) {
                let key = url.rsplit_once('/').map_or("", |x| x.0).trim_start_matches('/').to_string();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_one(&root, &url, &html, &extra)));
                let (p, t, st) = r.unwrap_or((0, 0, "panico".into()));
                if verbose {
                    eprintln!("{url}: {p}/{t} [{st}]");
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
    }
    let (mut p, mut t, mut files, mut ok) = (0, 0, 0, 0);
    for (d, (dp, dt, df, dok)) in &by_dir {
        eprintln!("{d:50} {dp:6}/{dt:6} ({:5.1} %), arnes completo {dok}/{df}", if *dt > 0 { *dp as f64 * 100.0 / *dt as f64 } else { 0.0 });
        p += dp;
        t += dt;
        files += df;
        ok += dok;
    }
    eprintln!("TOTAL {p}/{t} subpruebas ({:.1} %), {ok}/{files} archivos con arnes completo", if t > 0 { p as f64 * 100.0 / t as f64 } else { 0.0 });
}
