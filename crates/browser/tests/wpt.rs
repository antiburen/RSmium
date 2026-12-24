//! web-platform-tests en el navegador, con sus procesos: los marcos se cargan de verdad.
//!
//! No incluye nada de WPT: lee una copia local de la ruta de `RSM_WPT_DIR` (la raiz, con
//! `resources/`) y ejecuta las carpetas o archivos de `RSM_WPT_DIRS` (separados por comas). Sin
//! las dos variables no hace nada. Todo se sirve desde 127.0.0.1 (ver `wpt_runner`), sin
//! ventanas ni sonido.
//!
//! - `RSM_WPT_HILOS`: archivos a la vez (4 por omision).
//! - `RSM_WPT_VERBOSE`: una linea por archivo.
//! - `RSM_WPT_INFORME`: escribe ahi cada subprueba.
//! - `RSM_WPT_CHROME`: ejecuta las mismas pruebas en ese Chrome, sin ventana y con un perfil
//!   temporal, para comparar.
//!
//! El mismo binario de prueba hace de renderer (ver `processes.rs`).
#![forbid(unsafe_code)]

mod wpt_runner;
#[allow(dead_code)]
#[path = "../../engine/tests/wptserve/mod.rs"]
mod wptserve;

use std::path::{Path, PathBuf};
use wpt_runner::{End, Options, details, run, summary};

#[test]
fn engine_child_entry() {
    if rsm_sys::sandbox::is_sandboxed_child() {
        // Como wptrunner, que deja reproducir sin gesto del usuario.
        rsmium::renderer::child_main(rsmium::renderer::ENGINE_AUTOPLAY);
    }
}

#[test]
fn media_child_entry() {
    if rsm_sys::sandbox::is_sandboxed_child() {
        rsmium::media::child_entry();
    }
}

fn options(threads: usize) -> Options {
    let entry = |name: &str| [name, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect();
    Options { renderer_args: entry("engine_child_entry"), media_args: entry("media_child_entry"), threads, ..Options::default() }
}

#[test]
fn web_platform_tests() {
    let (Ok(root), Ok(dirs)) = (std::env::var("RSM_WPT_DIR"), std::env::var("RSM_WPT_DIRS")) else { return };
    let threads = std::env::var("RSM_WPT_HILOS").ok().and_then(|v| v.parse().ok()).unwrap_or(4);
    let mut options = options(threads);
    options.verbose = std::env::var_os("RSM_WPT_VERBOSE").is_some();
    options.other = std::env::var_os("RSM_WPT_CHROME").map(|exe| (PathBuf::from(exe), Path::new(env!("CARGO_TARGET_TMPDIR")).join("wpt-perfiles")));
    let dirs: Vec<String> = dirs.split(',').map(str::to_string).collect();
    let (results, skipped) = run(Path::new(&root), &dirs, &options);
    if let Ok(path) = std::env::var("RSM_WPT_INFORME") {
        std::fs::write(&path, details(&results, &skipped, &options.browser())).expect("se escribe el informe");
    }
    eprintln!("Navegador: {}", options.browser());
    eprint!("{}", summary(&results));
    eprintln!(
        "No ejecutados: {} sin arnes, {} que piden TLS fuera de service-workers, {} que dependen del azar de la sesion",
        skipped.no_harness.len(),
        skipped.https.len(),
        skipped.session_random.len()
    );
    assert!(!results.is_empty(), "no hay pruebas en {dirs:?}");
}

/// Un arnes minimo, nuestro, con lo que el informe del corredor usa de `testharness.js`.
/// El `testdriver.js` minimo: el clic lo pone la parte del corredor (`testdriver-vendor.js`).
const DRIVER: &str = "window.test_driver_internal = {}; window.test_driver = { click: function (e) { var r = e.getBoundingClientRect(); return test_driver_internal.click(e, { x: r.left + r.width / 2, y: r.top + r.height / 2 }); } };";

const HARNESS: &str = r#"
(function () {
  var tests = [], results = [], completions = [], finished = false, loaded = false, explicit = false;
  function complete() {
    if (finished) return;
    finished = true;
    completions.forEach(function (f) { f(tests, { status: 0, message: null }); });
  }
  function check() {
    if (loaded && tests.every(function (t) { return t.status !== null; })) complete();
  }
  function make(name) {
    var t = { name: name, status: null, message: null };
    t.end = function (status, message) {
      if (t.status !== null) return;
      t.status = status;
      t.message = message || null;
      results.forEach(function (f) { f(t); });
      check();
    };
    t.run = function (f) {
      try { f(t); } catch (e) { t.end(1, String(e.message || e)); }
    };
    t.step_func_done = function (f) { return function (a) { t.run(function () { f(a); t.end(0); }); }; };
    tests.push(t);
    return t;
  }
  self.setup = function (o) { explicit = !!o.explicit_timeout; };
  self.add_result_callback = function (f) { results.push(f); };
  self.add_completion_callback = function (f) { completions.push(f); };
  self.test = function (f, name) { make(name).run(function (t) { f(t); t.end(0); }); };
  self.async_test = function (name) { return make(name); };
  self.assert_equals = function (a, b) { if (a !== b) throw new Error('es ' + a + ', no ' + b); };
  self.timeout = function () {
    if (explicit) tests.forEach(function (t) { t.end(2); });
    complete();
  };
  addEventListener('load', function () { loaded = true; check(); });
})();
"#;

/// Lo que el corredor tiene que contar bien, con una copia de WPT hecha aqui: marcos de otro
/// sitio con `.sub.` y `.headers`, un manejador propio y una prueba que no acaba nunca.
#[test]
fn runner_loads_frames_and_names_hangs() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("wpt-propio");
    let _ = std::fs::remove_dir_all(&root);
    for d in ["resources", "a/support"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    let write = |path: &str, body: &str| std::fs::write(root.join(path), body).unwrap();
    write("resources/testharness.js", HARNESS);
    write("resources/testdriver.js", DRIVER);
    let head = "<!DOCTYPE html><meta charset=utf-8><script src=/resources/testharness.js></script><script src=/resources/testharnessreport.js></script>";
    write(
        "a/frames.sub.html",
        &format!(
            "{head}<body><script>
            test(function () {{ assert_equals(location.host, '{{{{host}}}}'); }}, 'su nombre, %;, \\u00e9 \\ud800');
            test(function () {{ assert_equals(1, 2); }}, 'falla');
            var d = async_test('cola del dispatcher');
            var ask = function (method, body, done) {{
              var x = new XMLHttpRequest();
              x.open(method, '/common/dispatcher/dispatcher.py?uuid=u');
              x.onload = function () {{ done(x.responseText); }};
              x.send(body);
            }};
            ask('POST', 'orden', function () {{
              ask('GET', null, function (a) {{
                ask('GET', null, d.step_func_done(function (b) {{ assert_equals(a + ',' + b, 'orden,not ready'); }}));
              }});
            }});
            var t = async_test('marco de otro sitio');
            addEventListener('message', t.step_func_done(function (e) {{
              assert_equals(e.origin, 'http://{{{{hosts[alt][www]}}}}:81');
              assert_equals(e.data, 'cabecera /common/echo.py');
            }}));
            var f = document.createElement('iframe');
            f.src = 'http://{{{{hosts[alt][www]}}}}:{{{{ports[http][1]}}}}/a/support/child.html';
            document.body.appendChild(f);
            </script>"
        ),
    );
    write(
        "a/support/child.html",
        "<!DOCTYPE html><body><script>
        var x = new XMLHttpRequest();
        x.open('GET', location.pathname);
        x.onload = function () {
          var f = document.createElement('iframe');
          f.src = '/common/echo.py?content=' + encodeURIComponent('<script>parent.postMessage(location.pathname, \"*\")<\\/script>');
          addEventListener('message', function (e) {
            parent.postMessage(x.getResponseHeader('X-Prueba') + ' ' + e.data, '*');
          });
          document.body.appendChild(f);
        };
        x.send();
        </script>",
    );
    write("a/support/child.html.headers", "X-Prueba: cabecera\n");
    // Sondea una cola vacia sin parar, como `dispatcher.js`: sigue siendo "sin actividad".
    let poll = "setInterval(function () { var x = new XMLHttpRequest(); x.open('GET', '/common/dispatcher/dispatcher.py?uuid=nadie'); x.send(); }, 100);";
    write("a/hang.html", &format!("{head}<script>test(function () {{}}, 'bien'); async_test('nunca'); {poll}</script>"));
    write("a/reftest.html", "<!DOCTYPE html><link rel=match href=x.html>");
    write(
        "a/gesto.html",
        &format!(
            "{head}<script src=/resources/testdriver.js></script><script src=/resources/testdriver-vendor.js></script><body><button id=b>b</button><script>
            var c = async_test('clic de raton');
            b.onclick = c.step_func_done(function (e) {{ assert_equals(e.isTrusted + ',' + navigator.userActivation.isActive, 'true,true'); }});
            var h = async_test('atras en el mismo documento');
            onload = function () {{
              test_driver.click(b);
              setTimeout(function () {{
                history.pushState(1, '', '#uno');
                onpopstate = h.step_func_done(function () {{ assert_equals(location.hash, ''); }});
                history.back();
              }}, 0);
            }};
            </script>"
        ),
    );
    write(
        "a/vuelta.html",
        &format!(
            "{head}<script>
            if (sessionStorage.getItem('ida')) {{
              test(function () {{ assert_equals(performance.getEntriesByType('navigation')[0].type, 'back_forward'); }}, 'atras a otro documento');
            }} else {{
              async_test('atras a otro documento');
              onload = function () {{ setTimeout(function () {{ sessionStorage.setItem('ida', '1'); location.href = 'support/vuelve.html'; }}, 0); }};
            }}
            </script>"
        ),
    );
    write("a/support/vuelve.html", "<!DOCTYPE html><script>onload = function () { history.back(); };</script>");
    let (results, skipped) = run(&root, &["a".to_string()], &options(2));
    let text = details(&results, &skipped, &options(2).browser());
    assert!(text.starts_with("N\trsmium\n"), "{text}");
    let by = |url: &str| results.iter().find(|r| r.url == url).unwrap_or_else(|| panic!("falta {url}:\n{text}"));
    let frames = by("/a/frames.sub.html");
    assert_eq!((&frames.end, frames.passed(), frames.tests.len()), (&End::Complete, 3, 4), "{text}");
    assert_eq!(frames.tests[0].name, "su nombre, %;, \u{e9} \u{fffd}", "{text}");
    assert_eq!(frames.tests[1].message, "es 1, no 2", "{text}");
    for (url, passed) in [("/a/gesto.html", 2), ("/a/vuelta.html", 1)] {
        let r = by(url);
        assert_eq!((&r.end, r.passed(), r.tests.len()), (&End::Complete, passed, passed), "{text}");
    }
    let hang = by("/a/hang.html");
    assert_eq!((&hang.end, hang.passed(), hang.tests.len(), hang.tests[1].status), (&End::Quiet, 1, 2, 2), "{text}");
    assert_eq!(skipped.no_harness, ["a/reftest.html"], "{text}");
    assert!(summary(&results).contains("FALLO /a/hang.html: colgado: sin actividad"), "{text}");
    let _ = std::fs::remove_dir_all(&root);
}
