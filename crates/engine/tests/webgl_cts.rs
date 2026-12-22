//! Suite de conformidad de Khronos de WebGL a traves del motor (con lienzo 2D, imagenes y el
//! ejecutor WARP en el propio proceso). No incluye nada de la suite: lee una copia local de
//! `sdk/tests` de la ruta de `WEBGL_CTS_DIR`. Sin la variable no hace nada. `WEBGL_CTS_FILTER`
//! limita a las rutas que contienen ese texto; `WEBGL_CTS_VERBOSE` muestra cada archivo y
//! `WEBGL_CTS_FAILS` los que fallan. Imprime las lineas `SUITE` de `cargo x suites`.
#![forbid(unsafe_code)]

mod common;
#[path = "../../webapi/tests/cts_comun/mod.rs"]
mod cts_comun;
use common::*;
use cts_comun::*;
use std::path::Path;

const ORIGIN: &str = "http://webgl-cts.test";

/// (superadas, fallidas, terminada, primeros fallos).
fn run_file(root: &Path, rel: &str) -> (u32, u32, bool, String) {
    let Ok(bytes) = std::fs::read(root.join(rel)) else { return (0, 0, false, "no existe".into()) };
    let html = String::from_utf8_lossy(&bytes).into_owned();
    let hook = format!("<script>{}</script>", sync_xhr_shim(root));
    let html = match html.find("<head>") {
        Some(i) => format!("{}{hook}{}", &html[..i + 6], &html[i + 6..]),
        None => format!("{hook}{html}"),
    };
    let mut t = Test::scripted();
    if let Some(s) = t.script.as_mut() {
        s.canvas_noise = false;
        s.task_time = std::time::Duration::from_secs(300);
    }
    t.services.borrow_mut().webgl = true;
    t.host.disk = Some((ORIGIN.into(), root.to_path_buf()));
    t.load_as(&format!("{ORIGIN}/{rel}"), "text/html; charset=utf-8", html.as_bytes());
    let finished = |t: &mut Test| t.page.eval(&mut t.host, "window._didNotifyFinishedToHarness === true").and_then(|r| r.ok()).as_deref() == Some("true");
    // Por vueltas, no por reloj: las cifras no dependen de la carga de la maquina.
    for i in 0..3000 {
        if finished(&mut t) {
            break;
        }
        t.serve();
        t.tick(16);
        if i % 4 == 0 {
            t.paint();
        }
    }
    let done = finished(&mut t);
    let q = "(typeof RESULTS === 'object' ? RESULTS.pass + '|' + RESULTS.fail : '0|0') + '|' + Array.from(document.querySelectorAll('.fail')).slice(0, 3).map(e => (e.parentNode ? e.parentNode.textContent : e.textContent).slice(0, 300)).join(' ;; ')";
    let r = t.page.eval(&mut t.host, q).and_then(|r| r.ok()).unwrap_or_default();
    let mut p = r.splitn(3, '|');
    let pass = p.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let fail = p.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let errs: Vec<String> =
        t.host.console.iter().filter(|c| c.0 == rsm_engine::host::ConsoleLevel::Error).take(2).map(|c| c.1.chars().take(200).collect()).collect();
    (pass, fail, done, format!("{} {}", p.next().unwrap_or(""), errs.join(" | ")))
}

#[test]
fn khronos_webgl1_conformance() {
    suite("conformance", false, Some("webgl-khronos"), run_file);
}

/// La de WebGL 2 (`conformance2/`).
#[test]
fn khronos_webgl2_conformance() {
    suite("conformance2", true, Some("webgl2-khronos"), run_file);
}
