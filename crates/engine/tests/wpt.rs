//! Conformidad con web-platform-tests a traves del motor (con lienzos y workers de verdad).
//!
//! No incluye nada de WPT: lee una copia local de la ruta de `RSM_WPT_DIR` (la raiz, con
//! `resources/`). Sin la variable no hace nada. Directorios: `RSM_WPT_DIRS` (separados por
//! comas; por defecto `html/canvas/element,workers`). Los `.any.js` se ejecutan en ventana y en
//! worker dedicado, como el servidor de WPT.
#![forbid(unsafe_code)]

mod common;
mod wpt_credentials;
mod wptserve;
use common::*;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use wptserve::files::{collect, variants};

const ORIGIN: &str = "http://web-platform.test";
/// Vueltas minimas antes de dar una prueba por colgada (con su tiempo simulado, unos 20 s).
const MIN_TURNS: usize = 300;
/// Tiempo real sin que acabe ninguna subprueba tras el que se da por colgada.
const PATIENCE: Duration = Duration::from_secs(10);
/// Lo que puede crecer la memoria del hilo que corre un archivo: el limite blando del renderer.
/// Pasado, el script se corta y el archivo cuenta como fallido.
const MEMORY_CAP: isize = 1536 << 20;
/// CPU del hilo que puede gastar un archivo: pasada, es un cuelgue; se corta, cuenta como fallido
/// y la carpeta sigue. Es CPU y no reloj para que no dependa de la carga.
const FILE_CPU_LIMIT: Duration = Duration::from_secs(300);
/// Cuanto avanza el reloj manual en cada lectura: sin avance, lo que espera a que pase el tiempo
/// en un bucle no acaba nunca.
const CLOCK_STEP: Duration = Duration::from_micros(20);
/// Archivos que esperan, sin salir del script, a que el reloj avance: con el manual no acaban nunca.
const SYSTEM_CLOCK: &[&str] = &[
    "/dom/events/Event-timestamp-safe-resolution.html",
    // Espera 50 ms mirando el reloj en una recursion que acumula cadenas: con el reloj a pasos se
    // queda sin memoria antes.
    "/longtask-timing/supported-longtask-types.window.html",
    // Compara el `performance.now()` de un worker, que va con el reloj del sistema, con el de la
    // pagina: con el manual el resultado dependia de la carga.
    "/workers/WorkerPerformanceNow.html",
];

#[global_allocator]
static ALLOCATOR: rsm_sys::alloc::ThreadCounting = rsm_sys::alloc::ThreadCounting;

thread_local! {
    static CAP: Cell<isize> = const { Cell::new(MEMORY_CAP) };
    /// Lo que el hilo tenia vivo al empezar el archivo.
    static BASE: Cell<isize> = const { Cell::new(0) };
    /// Veces que se ha visto pasado el tope.
    static CAPPED: Cell<u32> = const { Cell::new(0) };
    static FILE_CPU: Cell<Duration> = const { Cell::new(FILE_CPU_LIMIT) };
    /// Veces que se ha visto pasado el tope de CPU.
    static OVER: Cell<u32> = const { Cell::new(0) };
    /// La CPU que el hilo llevaba gastada al empezar el archivo.
    static STARTED: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

/// Si el archivo en marcha gasto mas CPU de la que puede.
fn over_cpu() -> bool {
    rsm_sys::process::current_thread_cpu_time().is_ok_and(|cpu| cpu.saturating_sub(STARTED.get()) > FILE_CPU.get())
}

/// El reloj del presupuesto de los scripts: la CPU del hilo; pasado el tope de memoria o el de CPU
/// del archivo salta una hora en cada lectura, y el script en marcha se corta.
fn budget_clock() -> Option<Duration> {
    let cpu = rsm_sys::process::current_thread_cpu_time().ok()?;
    if rsm_sys::alloc::thread_bytes() - BASE.get() > CAP.get() {
        CAPPED.set(CAPPED.get() + 1);
    }
    if cpu.saturating_sub(STARTED.get()) > FILE_CPU.get() {
        OVER.set(OVER.get() + 1);
    }
    Some(cpu + Duration::from_secs(3600) * (CAPPED.get() + OVER.get()))
}

fn out_of_memory() -> (usize, usize, String) {
    (0, 0, format!("memoria: el archivo paso de {} MB", CAP.get() >> 20))
}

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

/// Una pagina sin testharness.js (un reftest) no da subpruebas: cargarla solo gasta su plazo sin
/// resultados.
fn harnessed(file: &Path) -> bool {
    file.extension().is_some_and(|e| e == "js") || std::fs::read(file).is_ok_and(|b| b.windows(14).any(|w| w == b"testharness.js"))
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
        let key = req.url.split(['?', '#']).next().unwrap_or("");
        let local = t.host.resources.get(key).cloned();
        let outcome = match local {
            Some((ct, body)) => {
                let mut h = head(&req.url, &ct);
                h.headers = t.host.resource_headers.get(key).cloned().unwrap_or_default();
                wptserve::Outcome::Response(h, body)
            }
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

/// Las cabeceras que wptserve pone a lo que genera de un `.any.js`, `.window.js` o `.worker.js`: las
/// de ese archivo (`.headers`, `__dir__.headers` y `?pipe=`).
fn source_headers(server: &wptserve::Server, url: &str) -> Vec<(String, String)> {
    let (path, query) = url.split_at(url.find('?').unwrap_or(url.len()));
    let made = [
        (".any.worker.html", ".any.js"),
        (".any.worker.js", ".any.js"),
        (".any.html", ".any.js"),
        (".window.html", ".window.js"),
        (".worker.html", ".worker.js"),
    ];
    let source = made.iter().find_map(|(made, js)| path.strip_suffix(made).map(|stem| format!("{stem}{js}{query}")));
    let Some(Ok(u)) = source.map(|s| rsm_url::Url::parse(&s)) else { return Vec::new() };
    let mut headers = server.respond(&wptserve::Request::get_url(&u)).headers;
    headers.retain(|h| !h.0.eq_ignore_ascii_case("content-type"));
    headers
}

fn run_one(root: &Path, url_path: &str, html: Option<&str>, extra: &[(String, String)]) -> (usize, usize, String) {
    BASE.set(rsm_sys::alloc::thread_bytes());
    CAPPED.set(0);
    STARTED.set(rsm_sys::process::current_thread_cpu_time().unwrap_or_default());
    let mut t = Test::scripted();
    if SYSTEM_CLOCK.contains(&url_path) {
        t.system_clock();
    }
    t.page.set_manual_clock_step(CLOCK_STEP);
    if let Some(s) = t.script.as_mut() {
        s.budget_clock = Some(budget_clock);
        // El reloj del presupuesto solo se mira al vencer el plazo de la tarea: ninguno pasa del
        // tope del archivo entero.
        s.task_time = s.task_time.min(FILE_CPU.get());
    }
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
    let testdriver = [TESTDRIVER, wpt_credentials::TESTDRIVER].concat();
    t.resource(&format!("{origin}/resources/testdriver-vendor.js"), "text/javascript", &testdriver);
    for (p, body) in extra {
        let url = format!("{origin}{p}");
        t.resource(&url, "text/javascript", body.as_bytes());
        t.host.resource_headers.insert(url.clone(), source_headers(&server, &url));
    }
    let url = format!("{origin}{url_path}");
    let (mut h, body) = match html {
        Some(page) => {
            // La pagina generada tambien se puede pedir por red (`fetch(location.href)`).
            t.resource(&url, "text/html; charset=utf-8", page.as_bytes());
            let mut h = head(&url, "text/html; charset=utf-8");
            h.headers = source_headers(&server, &url);
            (h, page.as_bytes().to_vec())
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
    t.services.borrow_mut().passkeys = url_path.starts_with("/webauthn/") || url_path.starts_with("/credential-management/");
    let script = t.script.clone();
    // Como wptrunner, que arranca Chrome con `--autoplay-policy=no-user-gesture-required`.
    t.page.allow_autoplay();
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
    let mut passkeys = wpt_credentials::Browser::default();
    while CAPPED.get() == 0 && !over_cpu() && !done(&mut t) {
        if stop_at.is_some_and(|s| i >= s) {
            break;
        }
        serve(&mut t, &server, &mut served);
        // Antes que los clics: con el raton aun bloqueado, el clic iria al elemento bloqueado.
        serve_pointer_lock(&mut t);
        serve_clicks(&mut t);
        serve_fullscreen(&mut t);
        serve_picture_in_picture(&mut t);
        passkeys.serve(&mut t);
        // Con un worker trabajando, el reloj de la pagina no corre mas que el real (1 ms por vuelta):
        // sus plazos (`step_timeout`) vencian antes de que el hilo arrancara.
        let step = if t.page.workers_busy() {
            1
        } else if i < 100 {
            10
        } else {
            100
        };
        t.tick(step);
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
    if CAPPED.get() > 0 {
        return out_of_memory();
    }
    if over_cpu() {
        return (0, 0, format!("cpu: el archivo gasto mas de {:?}", FILE_CPU.get()));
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
    REAL_DIGEST.store(true, std::sync::atomic::Ordering::Relaxed);
    let root = PathBuf::from(root);
    let dirs = std::env::var("RSM_WPT_DIRS").unwrap_or_else(|_| "html/canvas/element,workers".into());
    let verbose = std::env::var("RSM_WPT_VERBOSE").is_ok();
    let mut jobs = std::collections::VecDeque::new();
    for d in dirs.split(',') {
        let mut files = Vec::new();
        collect(&root.join(d.trim()), &mut files);
        for f in files.into_iter().filter(|f| harnessed(f)) {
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

#[test]
fn un_archivo_que_no_para_de_asignar_memoria_se_corta_y_cuenta_como_fallido() {
    CAP.set(16 << 20);
    let page = "<script>const a = []; for (;;) a.push({});</script>";
    let (_, _, status) = run_one(Path::new("sin-wpt"), "/memoria.html", Some(page), &[]);
    assert!(status.starts_with("memoria"), "{status}");
}

#[test]
fn un_archivo_que_no_suelta_la_cpu_se_corta_y_cuenta_como_fallido() {
    FILE_CPU.set(Duration::from_millis(200));
    let page = "<script>for (;;) {}</script>";
    let cpu = || rsm_sys::process::current_thread_cpu_time().unwrap_or_default();
    let before = cpu();
    let (_, _, status) = run_one(Path::new("sin-wpt"), "/cpu.html", Some(page), &[]);
    assert!(status.starts_with("cpu"), "{status}");
    // Se corto al pasar el tope, no al vencer el plazo de una tarea (120 s).
    assert!(cpu() - before < Duration::from_secs(30));
}
