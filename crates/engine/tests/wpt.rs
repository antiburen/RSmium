//! Conformidad con web-platform-tests a traves del motor (con lienzos y workers de verdad).
//!
//! No incluye nada de WPT: lee una copia local de la ruta de `RSM_WPT_DIR` (la raiz, con
//! `resources/`). Sin la variable no hace nada. Directorios: `RSM_WPT_DIRS` (separados por
//! comas; por defecto `html/canvas/element,workers`). Los `.any.js` se ejecutan en ventana y en
//! worker dedicado, como el servidor de WPT.
#![forbid(unsafe_code)]

mod common;
mod wptserve;
use common::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ORIGIN: &str = "http://web-platform.test";
/// Vueltas minimas antes de dar una prueba por colgada (con su tiempo simulado, unos 20 s).
const MIN_TURNS: usize = 300;
/// Tiempo real sin que acabe ninguna subprueba tras el que se da por colgada.
const PATIENCE: Duration = Duration::from_secs(10);

/// `testdriver-vendor.js` del arnes: los clics de `test_driver` son clics de verdad del motor.
const TESTDRIVER: &str = r#"
window.__clicks = [];
if (window.test_driver_internal) {
  test_driver_internal.click = (element, at) => new Promise(done => __clicks.push({ x: Math.round(at.x), y: Math.round(at.y), done }));
}
"#;

/// Hace de navegador: concede la pantalla completa (con una ventana mayor) y la quita.
fn serve_fullscreen(t: &mut Test) -> usize {
    let asked = std::mem::take(&mut t.host.fullscreen);
    for &(id, on) in &asked {
        if id != 0 {
            let (w, h) = if on { (1280, 800) } else { (800, 600) };
            t.page.fullscreen_reply(&mut t.host, id, on);
            t.page.resize(&mut t.host, w, h, 1.0);
        }
    }
    asked.len()
}

/// Hace de navegador: concede el bloqueo del puntero tras un gesto, y lo suelta.
fn serve_pointer_lock(t: &mut Test) {
    // Lo que se pide al atender una respuesta se atiende en la misma vuelta, con un tope.
    for _ in 0..8 {
        let asked = std::mem::take(&mut t.host.pointer_lock);
        if asked.is_empty() {
            return;
        }
        for (id, on, _) in asked {
            let active = on && t.page.eval(&mut t.host, "navigator.userActivation.isActive").and_then(|r| r.ok()).is_some_and(|v| v == "true");
            // `PointerLockResult`: soltado, concedido o sin gesto.
            let result = match (on, active) {
                (false, _) => 0,
                (true, true) => 1,
                (true, false) => 2,
            };
            t.page.pointer_lock_reply(&mut t.host, id, result);
            // Sus eventos llegan a la pagina antes que la siguiente entrada.
            t.tick(10);
        }
    }
}

/// Hace de navegador: abre la ventana flotante (del tamano del video) y la cierra cuando se pide.
fn serve_picture_in_picture(t: &mut Test) {
    use rsm_engine::host::{PictureInPictureAsk as Ask, PictureInPictureEvent as Event};
    for (player, ask, width, height) in std::mem::take(&mut t.host.pip) {
        match ask {
            Ask::Request => t.page.picture_in_picture(&mut t.host, player, Event::Entered, width, height),
            Ask::Exit => t.page.picture_in_picture(&mut t.host, player, Event::Left, 0, 0),
            Ask::Update => {}
        }
    }
}

/// Da los clics que pidio `test_driver`, uno por vuelta.
fn serve_clicks(t: &mut Test) {
    let next = t.page.eval(&mut t.host, "self.__clicks && __clicks.length ? __clicks[0].x + ',' + __clicks[0].y : ''");
    let click = next.and_then(|r| r.ok()).and_then(|r| {
        let (x, y) = r.trim_matches('"').split_once(',')?;
        Some((x.parse::<i32>().ok()?, y.parse::<i32>().ok()?))
    });
    if let Some((x, y)) = click {
        t.click(x, y);
        let _ = t.page.eval(&mut t.host, "__clicks.shift().done()");
    }
}

const REPORT: &str = r#"
setup({ output: false, explicit_timeout: true });
window.__wptDone = 0;
add_result_callback(function () { window.__wptDone++; });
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

/// Variante de un archivo: ruta URL de la pagina (con su `?variante`), HTML generado (`None`: la
/// pagina es el propio archivo, servida como la serviria wptserve) y recursos sinteticos (ruta,
/// cuerpo).
type Variant = (String, Option<String>, Vec<(String, String)>);

/// `<meta name="variant" content="?x">` de una pagina.
fn html_variants(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = src;
    while let Some(i) = rest.find("<meta") {
        let tag = &rest[i..rest[i..].find('>').map_or(rest.len(), |j| i + j)];
        let attr = |name: &str| -> Option<String> {
            let at = tag.find(&format!("{name}="))? + name.len() + 1;
            let v = &tag[at..];
            let q = v.chars().next()?;
            if q == '"' || q == '\'' {
                v[1..].split(q).next().map(str::to_string)
            } else {
                v.split(|c: char| c.is_whitespace() || c == '>').next().map(str::to_string)
            }
        };
        if attr("name").as_deref() == Some("variant")
            && let Some(v) = attr("content")
        {
            out.push(v);
        }
        rest = &rest[i + 5..];
    }
    out
}

/// La URL de cada variante (sin variantes, la propia).
fn with_variants(url: String, list: Vec<String>) -> Vec<String> {
    if list.is_empty() { vec![url] } else { list.into_iter().map(|v| format!("{url}{v}")).collect() }
}

fn variants(root: &Path, path: &Path) -> Vec<Variant> {
    let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let src = String::from_utf8_lossy(&std::fs::read(path).unwrap_or_default()).into_owned();
    let file = rel.rsplit('/').next().unwrap_or("").to_string();
    let dir = rel.rsplit_once('/').map_or("", |x| x.0).to_string();
    let head =
        "<!DOCTYPE html><meta charset=utf-8><script src=\"/resources/testharness.js\"></script><script src=\"/resources/testharnessreport.js\"></script>";
    if !rel.ends_with(".js") {
        return with_variants(format!("/{rel}"), html_variants(&src)).into_iter().map(|u| (u, None, Vec::new())).collect();
    }
    let list = meta(&src, "variant");
    let each = |url: String, html: String, extra: Vec<(String, String)>| -> Vec<Variant> {
        with_variants(url, list.clone()).into_iter().map(|u| (u, Some(html.clone()), extra.clone())).collect()
    };
    let scripts = meta(&src, "script");
    let page_scripts: String = scripts.iter().map(|s| format!("<script src=\"{s}\"></script>")).collect();
    let mut out = Vec::new();
    if let Some(stem) = file.strip_suffix(".worker.js") {
        let html = format!("{head}<div id=log></div><script>fetch_tests_from_worker(new Worker('{file}' + location.search));</script>");
        out.extend(each(format!("/{dir}/{stem}.worker.html"), html, Vec::new()));
        return out;
    }
    if let Some(stem) = file.strip_suffix(".window.js") {
        let html = format!("{head}{page_scripts}<div id=log></div><script src=\"{file}\"></script>");
        out.extend(each(format!("/{dir}/{stem}.window.html"), html, Vec::new()));
        return out;
    }
    let stem = file.trim_end_matches(".any.js");
    let globals = meta(&src, "global").join(",");
    let globals: Vec<&str> = if globals.is_empty() { vec!["window", "dedicatedworker"] } else { globals.split(',').map(str::trim).collect() };
    if globals.iter().any(|g| *g == "window" || *g == "default") {
        let html = format!("{head}{page_scripts}<div id=log></div><script src=\"{file}\"></script>");
        out.extend(each(format!("/{dir}/{stem}.any.html"), html, Vec::new()));
    }
    if globals.iter().any(|g| matches!(*g, "dedicatedworker" | "worker" | "default")) {
        let imports: String = scripts.iter().map(|s| format!("importScripts({s:?});\n")).collect();
        let worker = format!("importScripts('/resources/testharness.js');\n{imports}importScripts('{file}');\ndone();\n");
        let html = format!("{head}<div id=log></div><script>fetch_tests_from_worker(new Worker('{stem}.any.worker.js' + location.search));</script>");
        out.extend(each(format!("/{dir}/{stem}.any.worker.html"), html, vec![(format!("/{dir}/{stem}.any.worker.js"), worker)]));
    }
    out
}

/// Contesta lo que la pagina pidio desde la ultima vez: las peticiones (con `server`, o con los
/// recursos sinteticos del anfitrion) y las ordenes de WebSocket. Devuelve cuantas atendio.
/// Lo atendido hasta ahora: peticiones, ordenes de WebSocket y respuestas sin fin abiertas.
#[derive(Default)]
struct Served {
    requests: usize,
    sockets: usize,
    endless: Vec<(rsm_engine::host::RequestId, wptserve::Endless)>,
    cache: CacheSide,
}

/// Cache Storage del "navegador": el motor de verdad, en memoria, con la particion del documento.
#[derive(Default)]
struct CacheSide {
    engine: Option<rsm_cache::Engine>,
    /// Corriente de cada contexto (0, la ventana; otro, un worker).
    streams: std::collections::HashMap<u32, rsm_idb::tlv::Stream>,
}

/// Atiende la corriente de Cache Storage del documento. Lo que un renderer correcto no manda
/// (el navegador lo expulsaria) hace fallar el archivo.
fn serve_cache(t: &mut Test, side: &mut CacheSide) -> usize {
    let msgs = std::mem::take(&mut t.host.cache);
    let mut n = 0;
    let origin = rsm_url::Url::parse(&t.host.doc_url).map(|u| u.origin().serialize()).unwrap_or_default();
    let part = (origin.clone(), origin);
    for (ctx, data) in msgs {
        let frames = side.streams.entry(ctx).or_default().push(&data).expect("corriente de Cache Storage valida");
        for f in frames {
            n += 1;
            let e = side.engine.get_or_insert_with(rsm_cache::Engine::new);
            let client = rsm_idb::Client { host: 1, page: 1, doc: 1, ctx };
            if let Some(r) = e.handle(client, &part, &f).expect("llamada de Cache Storage valida") {
                let mut out = Vec::new();
                rsm_idb::tlv::frame(&r, &mut out);
                t.page.cache_message(&mut t.host, ctx, &out);
            }
        }
    }
    n
}

fn serve(t: &mut Test, server: &wptserve::Server, served: &mut Served) -> usize {
    // Las respuestas sin fin acaban cuando la pagina las corta o cuando se pide cerrarlas.
    let mut still = Vec::new();
    for (id, e) in std::mem::take(&mut served.endless) {
        if t.host.cancelled.contains(&id) {
            server.endless_closed(&e);
        } else if server.endless_should_close(&e) {
            server.endless_closed(&e);
            t.page.fetch_end(&mut t.host, id, true);
        } else {
            still.push((id, e));
        }
    }
    served.endless = still;
    let mut n = serve_cache(t, &mut served.cache);
    // Solo lo pedido hasta ahora: una pagina que pide otra cosa al recibir cada respuesta (un bucle
    // de `await fetch`) no puede dejar al arnes atendiendola sin fin dentro de esta llamada.
    let pending = t.host.requests.len();
    while served.requests < pending {
        let (id, req) = t.host.requests[served.requests].clone();
        served.requests += 1;
        n += 1;
        if t.host.cancelled.contains(&id) {
            continue;
        }
        let local = t.host.resources.get(req.url.split(['?', '#']).next().unwrap_or("")).cloned();
        let outcome = match local {
            Some((ct, body)) => wptserve::Outcome::Response(head(&req.url, &ct), body),
            None => server.fetch(&t.host.doc_url, &req, t.host.csp_src.get(&id).map_or(&[][..], Vec::as_slice)),
        };
        match outcome {
            wptserve::Outcome::Response(h, body) => {
                t.page.fetch_response(&mut t.host, id, &h);
                for c in body.chunks(64 << 10) {
                    t.page.fetch_data(&mut t.host, id, c);
                }
                t.page.fetch_end(&mut t.host, id, true);
            }
            wptserve::Outcome::Endless(h, body, e) => {
                t.page.fetch_response(&mut t.host, id, &h);
                t.page.fetch_data(&mut t.host, id, &body);
                served.endless.push((id, e));
            }
            wptserve::Outcome::NetworkError => t.page.fetch_end(&mut t.host, id, false),
            wptserve::Outcome::CspBlocked(origin) => {
                t.page.fetch_blocked(&mut t.host, id, &origin);
                t.page.fetch_end(&mut t.host, id, false);
            }
        }
    }
    while served.sockets < t.host.sockets.len() {
        let call = t.host.sockets[served.sockets].clone();
        served.sockets += 1;
        n += 1;
        let (socket, notices) = match call {
            WsCall::Open { socket, url, protocols } => (socket, server.ws_open(socket, &url, &protocols)),
            WsCall::Send { socket, binary, data } => (socket, server.ws_send(socket, binary, data)),
            WsCall::Close { socket, code, reason } => (socket, server.ws_close(socket, code, &reason)),
            WsCall::Abort { socket } => {
                server.ws_abort(socket);
                continue;
            }
        };
        for notice in notices {
            t.page.ws_notice(&mut t.host, socket, notice);
        }
    }
    // Los medios de la pagina (`common::player`), con los bytes de este servidor.
    let doc = t.host.doc_url.clone();
    n + t.pump_media_with(&mut |url: &str, cors: rsm_engine::host::MediaCors| {
        let u = rsm_url::Url::parse(url).ok()?;
        let r = server.respond(&wptserve::Request::get_url(&u));
        let cross = u.origin().serialize() != rsm_url::Url::parse(&doc).ok()?.origin().serialize();
        (r.status == 200).then_some((r.body, cors == rsm_engine::host::MediaCors::None && cross))
    })
}

fn run_one(root: &Path, url_path: &str, html: Option<&str>, extra: &[(String, String)]) -> (usize, usize, String) {
    let mut t = Test::scripted();
    // Un video que avanza cuenta fotogramas nuevos (`requestVideoFrameCallback`).
    t.host.players.frames = true;
    // Las pruebas `.https.` se cargan en un origen seguro, como en wptserve.
    let origin = if url_path.contains(".https.") { ORIGIN.replace("http:", "https:") } else { ORIGIN.to_string() };
    let server = wptserve::Server::new(root);
    let mut served = Served::default();
    // Se mide la conformidad sin la perturbacion de lecturas (que cambia algun bit menos
    // significativo, y las pruebas comparan pixeles exactos).
    if std::env::var("RSM_WPT_NOISE").is_err()
        && let Some(s) = t.script.as_mut()
    {
        s.canvas_noise = false;
    }
    t.resource(&format!("{origin}/resources/testharnessreport.js"), "text/javascript", REPORT);
    t.resource(&format!("{origin}/resources/testdriver-vendor.js"), "text/javascript", TESTDRIVER);
    for (p, body) in extra {
        t.resource(&format!("{origin}{p}"), "text/javascript", body.as_bytes());
    }
    let url = format!("{origin}{url_path}");
    let (mut h, body) = match html {
        Some(page) => {
            // La pagina generada tambien se puede pedir por red (`fetch(location.href)`).
            t.resource(&url, "text/html; charset=utf-8", page.as_bytes());
            (head(&url, "text/html; charset=utf-8"), page.as_bytes().to_vec())
        }
        None => {
            // La pagina misma, con su tipo, su `.headers` y su `.sub.`, como la serviria wptserve.
            let Ok(u) = rsm_url::Url::parse(&url) else { return (0, 0, "url invalida".into()) };
            let r = server.respond(&wptserve::Request::get_url(&u));
            let mut h = head(&url, r.header("Content-Type").unwrap_or("text/html"));
            h.headers = r.headers.clone();
            (h, r.body)
        }
    };
    // Como `Test::load_as`, sin servir nada: lo que pida la pagina lo sirve `serve`.
    h.status = 200;
    t.host.doc_url = url.clone();
    let script = t.script.clone();
    t.page.load_document(&mut t.host, &h, script);
    t.page.document_data(&mut t.host, &body);
    t.page.document_end(&mut t.host, false);
    let done = |t: &mut Test| t.page.eval(&mut t.host, "typeof __wptStatus === 'number'").and_then(|r| r.ok()).as_deref() == Some("true");
    let finished = |t: &mut Test| t.page.eval(&mut t.host, "self.__wptDone || 0").and_then(|r| r.ok()).unwrap_or_default();
    // El plazo de la prueba no lo pone su reloj: el de la pagina corre mas que el real (cada vuelta
    // suma tiempo), y con el equipo cargado los workers no llegaban y el resultado dependia de la
    // carga (RULES, regla 9). Se da por colgada tras `MIN_TURNS` vueltas y `PATIENCE` sin que acabe
    // ninguna subprueba; entonces se le dice al arnes que se acabo el tiempo, como hace el de WPT.
    let (mut last, mut since) = (String::new(), Instant::now());
    let mut i = 0usize;
    let mut stop_at = None;
    while !done(&mut t) {
        if stop_at.is_some_and(|s| i >= s) {
            break;
        }
        serve(&mut t, &server, &mut served);
        // Antes que los clics: con el raton aun bloqueado, el clic iria al elemento bloqueado.
        serve_pointer_lock(&mut t);
        serve_clicks(&mut t);
        serve_fullscreen(&mut t);
        serve_picture_in_picture(&mut t);
        t.tick(if i < 100 { 10 } else { 100 });
        if i.is_multiple_of(10) {
            t.paint();
            let now = finished(&mut t);
            if now != last {
                (last, since) = (now, Instant::now());
            }
        }
        if stop_at.is_none() && i >= MIN_TURNS && since.elapsed() >= PATIENCE {
            let _ = t.page.eval(&mut t.host, "typeof timeout === 'function' && timeout()");
            stop_at = Some(i + 50);
        }
        std::thread::sleep(Duration::from_millis(1));
        i += 1;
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

#[derive(Default)]
struct Tally {
    passed: usize,
    total: usize,
    late_passed: usize,
    late_total: usize,
    files: usize,
    complete: usize,
}

impl Tally {
    fn add(&mut self, o: &Tally) {
        self.passed += o.passed;
        self.total += o.total;
        self.late_passed += o.late_passed;
        self.late_total += o.late_total;
        self.files += o.files;
        self.complete += o.complete;
    }
}

#[test]
fn web_platform_tests() {
    let Ok(root) = std::env::var("RSM_WPT_DIR") else { return };
    let root = PathBuf::from(root);
    let dirs = std::env::var("RSM_WPT_DIRS").unwrap_or_else(|_| "html/canvas/element,workers".into());
    let verbose = std::env::var("RSM_WPT_VERBOSE").is_ok();
    let mut jobs = std::collections::VecDeque::new();
    for d in dirs.split(',') {
        let mut files = Vec::new();
        collect(&root.join(d.trim()), &mut files);
        for f in files {
            jobs.extend(variants(&root, &f));
        }
    }
    // Cada archivo es una pagina independiente: se reparten entre hilos (`RSM_WPT_HILOS`) para que
    // las carpetas grandes quepan en el nocturno. Casi todo el tiempo se va esperando a las que se
    // cuelgan (media-source: 81 s de reloj y 27 s de CPU con 12 hilos), asi que por omision hay 4
    // hilos por procesador, hasta 32.
    let threads = std::env::var("RSM_WPT_HILOS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(8, |n| n.get() * 4))
        .clamp(1, 32);
    let jobs = std::sync::Mutex::new(jobs);
    // Por carpeta: subpruebas superadas y totales de los archivos que terminaron, lo mismo de los que
    // no (se acabo el tiempo o no hubo resultados), archivos y archivos con el arnes completo. Lo que
    // cuenta para los minimos es lo de los archivos terminados: cuanto avanza uno colgado antes de
    // darlo por perdido depende de la velocidad de la maquina.
    let by_dir: std::sync::Mutex<BTreeMap<String, Tally>> = std::sync::Mutex::default();
    std::thread::scope(|sc| {
        for _ in 0..threads {
            sc.spawn(|| {
                loop {
                    let Some((url, html, extra)) = jobs.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else { return };
                    let key = url.split('?').next().unwrap_or("").rsplit_once('/').map_or("", |x| x.0).trim_start_matches('/').to_string();
                    let started = Instant::now();
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_one(&root, &url, html.as_deref(), &extra)));
                    let (p, t, st) = r.unwrap_or((0, 0, "panico".into()));
                    if verbose {
                        eprintln!("{url}: {p}/{t} {:.1} s [{st}]", started.elapsed().as_secs_f64());
                    }
                    // Estados de testharness: 0 bien, 1 error, 2 tiempo agotado, 3 precondicion.
                    let finished = t > 0 && matches!(st.split(' ').next(), Some("0" | "1" | "3"));
                    let mut g = by_dir.lock().unwrap_or_else(|e| e.into_inner());
                    let e = g.entry(key).or_default();
                    if finished {
                        (e.passed, e.total) = (e.passed + p, e.total + t);
                    } else {
                        (e.late_passed, e.late_total) = (e.late_passed + p, e.late_total + t);
                    }
                    e.files += 1;
                    e.complete += usize::from(t > 0 && st.starts_with("0 "));
                }
            });
        }
    });
    let by_dir = by_dir.into_inner().unwrap_or_else(|e| e.into_inner());
    let pct = |p: usize, t: usize| if t > 0 { p as f64 * 100.0 / t as f64 } else { 0.0 };
    let mut all = Tally::default();
    for (d, e) in &by_dir {
        eprintln!(
            "{d:50} {:6}/{:6} ({:5.1} %), sin terminar {}/{}, arnes completo {}/{}",
            e.passed,
            e.total,
            pct(e.passed, e.total),
            e.late_passed,
            e.late_total,
            e.complete,
            e.files
        );
        all.add(e);
    }
    eprintln!(
        "TOTAL {}/{} subpruebas en archivos terminados ({:.1} %), {}/{} en los que no terminaron, {}/{} archivos con arnes completo",
        all.passed,
        all.total,
        pct(all.passed, all.total),
        all.late_passed,
        all.late_total,
        all.complete,
        all.files
    );
}
