//! Orquestacion con procesos reales en sandbox: camino extremo a extremo con el motor
//! provisional y renderers hostiles.
//!
//! El mismo binario de prueba hace de renderer: `renderer_child_entry` y
//! `hostile_child_entry` solo actuan si el proceso fue lanzado por `sandbox::launch`.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_protocol::{
    CacheMode, ConsoleLevel, Credentials, Destination, InputEvent, LoadState, NetErrorCode, RedirectMode, ReferrerPolicy, RequestMode, ToBrowser, ToRenderer,
};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::broker::{MAX_FETCH_THREADS_PER_PAGE, MAX_FETCH_THREADS_PER_RENDERER};
use rsmium::host::fonts::FontShare;
use rsmium::host::{GoneReason, HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

/// Proceso de GPU real en estas pruebas: el navegador lo lleva activado por defecto.
#[test]
fn gpu_child_entry() {
    if rsm_sys::sandbox::is_sandboxed_child() {
        rsmium::gpu::child_entry();
    }
}

fn gpu_on() -> rsmium::host::gpu::GpuConfig {
    rsmium::host::gpu::GpuConfig {
        enabled: true,
        launch_args: Some(["gpu_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()),
        ..Default::default()
    }
}

#[test]
fn renderer_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::provisional::create);
    }
}

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

#[test]
fn hostile_child_entry() {
    if sandbox::is_sandboxed_child() {
        hostile_main();
    }
}

/// Se queda bloqueada en un bucle de dos segundos al recibir una pulsacion.
const BUSY: &str = "<!DOCTYPE html><title>lista</title><body style='margin:0;height:20000px;background:linear-gradient(red,blue)'><script>
addEventListener('mousedown', () => { document.title = 'bloqueada'; setTimeout(() => { const t = Date.now(); while (Date.now() - t < 2000); document.title = 'libre ' + (scrollY > 0); }, 50); });</script>";

fn fonts() -> Arc<FontShare> {
    static F: OnceLock<Arc<FontShare>> = OnceLock::new();
    F.get_or_init(|| Arc::new(FontShare::system())).clone()
}

/// Conexiones WebSocket por origen en un perfil (`MAX_PER_ORIGIN` de `rsm-host`, que no es publico).
const WS_PER_ORIGIN: usize = 64;

/// Servidor HTTP minimo; guarda las cabeceras recibidas.
fn server() -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let log = log2.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                log.lock().unwrap().push(req.clone());
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                // Sin respuesta: un `keepalive` que salio sigue en vuelo mientras dura la prueba.
                if path == "/ka-cerrada" {
                    std::thread::sleep(Duration::from_secs(600));
                    return;
                }
                // Redireccion abierta del propio origen: `/redir?a=<url>`.
                if let Some(to) = path.strip_prefix("/redir?a=") {
                    let head = format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    let _ = s.write_all(head.as_bytes());
                    return;
                }
                // Documento con su CSP en la cabecera, que el navegador conoce.
                let csp = match path.as_str() {
                    "/csp" => "Content-Security-Policy: connect-src 'self'; img-src 'self'\r\n",
                    "/csp-ro" => "Content-Security-Policy-Report-Only: connect-src 'self'\r\n",
                    "/csp-form" => "Content-Security-Policy: form-action 'self'\r\n",
                    "/w-estricto.js" => "Content-Security-Policy: connect-src 'none'\r\n",
                    _ => "",
                };
                // Manda al puerto `p` un mensaje mayor que un mensaje del canal y muchos en una tarea.
                if let Some(port) = path.strip_prefix("/ws-grande?p=") {
                    let body = format!(
                        "<script>const w = new WebSocket('ws://127.0.0.1:{port}/', 'chat'); w.onopen = () => {{ w.send('x'.repeat(5 << 20)); for (let i = 0; i < 30000; i++) w.send('y'); w.send('fin'); }};
                         let total = ''; w.onmessage = e => {{ if (e.data.startsWith('total ')) total = e.data; }};
                         const mira = () => total && !w.bufferedAmount ? document.title = 'ws ' + total : setTimeout(mira, 20); mira();</script>"
                    );
                    let head =
                        format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes()));
                    return;
                }
                // Recibe de `p` un mensaje de 6 MiB.
                if let Some(port) = path.strip_prefix("/ws-recibe?p=") {
                    let body = format!(
                        "<script>const w = new WebSocket('ws://127.0.0.1:{port}/', 'chat'); w.binaryType = 'arraybuffer'; w.onopen = () => w.send('grande');
                         w.onmessage = e => {{ const a = new Uint8Array(e.data); document.title = 'ws ' + a.length + ' ' + a[0] + ' ' + a[a.length - 1]; }};
                         w.onerror = () => {{ document.title = 'ws error'; }};</script>"
                    );
                    let head =
                        format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes()));
                    return;
                }
                // Abre tantas conexiones WebSocket al puerto `p` como su origen admite en un perfil.
                if let Some(port) = path.strip_prefix("/ws-tope?p=") {
                    let n = WS_PER_ORIGIN;
                    let body = format!(
                        "<script>let ok = 0, ko = 0; const fin = () => {{ if (ok + ko == {n}) document.title = 'ws ' + ok + ' ' + ko; }};
                         for (let i = 0; i < {n}; i++) {{ const w = new WebSocket('ws://127.0.0.1:{port}/', 'chat'); w.onopen = () => {{ ok++; fin(); }}; w.onerror = () => {{ ko++; fin(); }}; }}</script>"
                    );
                    let head =
                        format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes()));
                    return;
                }
                let (ct, body): (&str, Vec<u8>) = match path.as_str() {
                    "/csp" | "/csp-ro" | "/csp-form" | "/meta-form" => ("text/html; charset=utf-8", b"<html><title>csp</title></html>".to_vec()),
                    "/" => (
                        "text/html; charset=utf-8",
                        b"<html><head><title>Prueba local</title></head><body>Hola RSmium desde el servidor local</body></html>".to_vec(),
                    ),
                    "/ocupada" => ("text/html; charset=utf-8", BUSY.as_bytes().to_vec()),
                    // Un documento HTML de verdad: ORB lo bloquea. (Un texto sin marcas servido como
                    // HTML pasaria, como en Chrome: riesgo aceptado en docs/estado/net.md.)
                    "/secreto" => ("text/html", b"<!doctype html><title>x</title><p>SECRETO-DE-OTRO-ORIGEN".to_vec()),
                    "/dato.txt" => ("text/plain", b"dato publico".to_vec()),
                    "/w-estricto.js" | "/w-libre.js" | "/w-ajeno.js" => ("text/javascript", b"postMessage(1)".to_vec()),
                    _ => ("text/plain", b"no encontrado".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\n{csp}Set-Cookie: sesion=1; HttpOnly\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&body);
            });
        }
    });
    (port, log)
}

fn net() -> NetContext {
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true }
}

fn processes(entry: &str, env: Vec<(OsString, OsString)>) -> Processes {
    processes_with(entry, env, |_| {})
}

fn processes_with(entry: &str, env: Vec<(OsString, OsString)>, tweak: impl FnOnce(&mut HostConfig)) -> Processes {
    let mut cfg = HostConfig {
        launch_args: [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        launch_env: env,
        ping_interval: Duration::from_millis(300),
        hang_timeout: Duration::from_secs(3),
        // Un renderer que tarda en arrancar con la maquina cargada no deja de contestar.
        freeze_timeout: Duration::from_secs(120),
        gpu: gpu_on(),
        // Nunca se abre un dispositivo de audio.
        media: rsmium::host::media::MediaConfig { null_audio: true, ..Default::default() },
        ..HostConfig::default()
    };
    tweak(&mut cfg);
    Processes::new(cfg, fonts(), Arc::new(|| {}))
}

/// Navega como lo hace el navegador: pide el documento y lo entrega al renderer de su sitio.
fn load(p: &mut Processes, net: &NetContext, url: &str) -> (u32, u64) {
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
    let page = p
        .create_page(PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true })
        .unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);
    (page, doc)
}

fn pump_until(p: &mut Processes, timeout: Duration, mut f: impl FnMut(&PageEvent) -> bool) -> Vec<PageEvent> {
    let end = Instant::now() + timeout;
    let mut all = Vec::new();
    while Instant::now() < end {
        p.wait(Duration::from_millis(50));
        let mut out = Vec::new();
        p.poll(&mut out);
        let done = out.iter().any(&mut f);
        all.extend(out);
        if done {
            return all;
        }
    }
    all
}

/// Navigation Timing: la entrada de navegacion lleva los tiempos y tamanos de la peticion del
/// documento, y el reloj de la pagina cuenta desde que se pidio.
#[test]
fn navigation_timing_reaches_the_document() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let _ = s.read(&mut [0; 4096]);
            let body = "<!DOCTYPE html><title>x</title><script>addEventListener('load', () => { try { \
                const e = performance.getEntriesByType('navigation')[0], t = performance.timing; \
                document.title = [e.domainLookupStart, e.domainLookupEnd, e.connectEnd, e.requestStart, e.responseStart, e.responseEnd, \
                    e.encodedBodySize, e.decodedBodySize, t.responseStart - t.navigationStart, performance.now() >= e.responseEnd - 1000].join(); } catch (x) { document.title = 'ERR,' + x; } });</script>";
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
    let (mut head, body, _) = net.client.fetch(Request::navigate(url)).collect().unwrap();
    // Tiempos fijos (en microsegundos): la respuesta tardo 5 s, sin esperar de verdad.
    head.timing = rsm_net::Timing {
        domain_lookup_start: 1_000,
        domain_lookup_end: 2_000,
        connect_start: 2_000,
        connect_end: 3_000,
        request_start: 4_000,
        response_start: 5_000_000,
        next_hop_protocol: "http/1.1".into(),
        timing_allow_passed: true,
        ..Default::default()
    };
    let page = p
        .create_page(PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true })
        .unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_timing(page, doc, &rsm_net::BodyTiming { response_end: 5_001_000, transfer_size: 400, encoded_body_size: 100, decoded_body_size: 100 });
    p.document_end(page, doc, None);
    let mut title = String::new();
    pump_until(&mut p, Duration::from_secs(30), |e| {
        if let PageEvent::Title { title: t, .. } = e {
            title = t.clone();
        }
        title.contains(',')
    });
    assert_eq!(title, "1,2,3,4,5000,5001,100,100,5000,true");
}

#[test]
fn end_to_end_local_server() {
    let (port, _log) = server();
    let net = net();
    let mut p = processes("renderer_child_entry", vec![]);
    let t0 = Instant::now();
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    let mut complete = false;
    let mut title = String::new();
    let evs = pump_until(&mut p, Duration::from_secs(30), |e| {
        match e {
            PageEvent::LoadState { state: LoadState::Complete, .. } => complete = true,
            PageEvent::Title { title: t, .. } => title = t.clone(),
            PageEvent::Frame { .. } if complete => return true,
            _ => {}
        }
        false
    });
    assert!(complete, "eventos: {evs:?}");
    assert_eq!(title, "Prueba local");
    // Hay texto pintado (pixeles distintos del fondo blanco).
    let img = p.content(page).expect("contenido").clone();
    let dark = img.data.as_chunks::<4>().0.iter().filter(|px| px[0] < 128 && px[3] == 255).count();
    assert!(dark > 200, "pixeles de texto: {dark}");
    println!("primer fotograma completo en {:?}; memoria: {:?}", t0.elapsed(), p.memory_report());

    // Segunda pagina del mismo sitio: mismo proceso.
    let (page2, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/dato.txt"));
    assert_eq!(p.page_pid(page), p.page_pid(page2));
    assert_eq!(p.process_count(), 1);
    // Oculta: libera la superficie; visible: vuelve a pintar.
    p.set_visible(page2, false);
    assert!(p.content(page2).is_none());
    p.set_visible(page2, true);
    let evs = pump_until(&mut p, Duration::from_secs(10), |e| matches!(e, PageEvent::Frame { page: x, .. } if *x == page2));
    assert!(evs.iter().any(|e| matches!(e, PageEvent::Frame { page: x, .. } if *x == page2)));

    // Busqueda en la pagina.
    p.find(page, 1, "rsmium", true, false, false);
    let mut found = None;
    pump_until(&mut p, Duration::from_secs(10), |e| {
        if let PageEvent::FindResult { matches, .. } = e {
            found = Some(*matches);
            return true;
        }
        false
    });
    assert_eq!(found, Some(1));

    // Copiar: solo como respuesta a la orden del navegador.
    p.edit(page, rsm_protocol::EditCommand::SelectAll, None);
    p.edit(page, rsm_protocol::EditCommand::Copy, None);
    let mut copied = String::new();
    pump_until(&mut p, Duration::from_secs(10), |e| {
        if let PageEvent::Clipboard { data, .. } = e {
            copied = data.text.clone().unwrap_or_default();
            return true;
        }
        false
    });
    assert!(copied.contains("Hola RSmium"));

    p.close_page(page);
    p.close_page(page2);
    assert_eq!(p.process_count(), 0);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Con la pagina ocupada la rueda desplaza animando: mas fotogramas que el salto de un solo paso
/// de `prefers-reduced-motion` (1 o 2). Se cuentan los que llegan mientras el script sigue
/// ocupado, no los de una ventana de tiempo: cuantos caben en la animacion depende de la carga
/// de la maquina (con la CPU saturada salian de 6 a 8, tambien con el binario de hace dias).
#[test]
fn scrolling_does_not_wait_for_a_busy_script() {
    let frames = wheel_frames_while_busy(false);
    assert!(frames >= 3, "{frames} fotogramas");
}

#[test]
fn reduced_motion_scrolls_in_one_step() {
    let frames = wheel_frames_while_busy(true);
    assert!((1..=2).contains(&frames), "{frames} fotogramas");
}

/// Fotogramas que produce una muesca de rueda mientras un script bloquea la pagina: los que
/// llegan antes de que el script termine.
fn wheel_frames_while_busy(reduced_motion: bool) -> u32 {
    use rsm_protocol::{InputEvent, Modifiers, MouseButton};
    let (port, _log) = server();
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    // Fijada aqui: los Windows de servidor traen las animaciones desactivadas.
    p.scripts.reduced_motion = reduced_motion;
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/ocupada"));
    let title = |what: &'static str| move |e: &PageEvent| matches!(e, PageEvent::Title { title, .. } if title.starts_with(what));
    let mut complete = false;
    pump_until(&mut p, Duration::from_secs(30), |e| {
        complete |= matches!(e, PageEvent::LoadState { state: LoadState::Complete, .. });
        complete && matches!(e, PageEvent::Frame { .. })
    });
    assert!(complete);
    p.input(page, InputEvent::MouseDown { button: MouseButton::Left, x: 100, y: 100, clicks: 1, mods: Modifiers::default() });
    assert!(pump_until(&mut p, Duration::from_secs(10), title("bloqueada")).iter().any(title("bloqueada")));
    std::thread::sleep(Duration::from_millis(200));
    let before = p.content(page).expect("contenido").data.to_vec();
    // Con la pagina ocupada, la rueda mueve el documento, y con muchos pasos.
    p.input(page, InputEvent::Wheel { x: 100, y: 100, dx: 0.0, dy: -3.0, precise: false, mods: Modifiers::default() });
    // El plazo solo protege de un cuelgue: se espera al aviso del script.
    let evs = pump_until(&mut p, Duration::from_secs(30), title("libre"));
    let end = evs.iter().position(title("libre"));
    assert!(end.is_some(), "{evs:?}");
    let frames = evs[..end.unwrap_or(0)].iter().filter(|e| matches!(e, PageEvent::Frame { .. })).count() as u32;
    assert!(frames > 0, "ningun fotograma mientras el script estaba ocupado");
    assert_ne!(before[..], p.content(page).expect("contenido").data[..]);
    p.close_page(page);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    frames
}

#[test]
#[ignore = "necesita conexion a internet"]
fn end_to_end_example_org() {
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
    let mut p = processes("renderer_child_entry", vec![]);
    let (page, _) = load(&mut p, &net, "https://example.org/");
    let mut title = String::new();
    pump_until(&mut p, Duration::from_secs(30), |e| {
        if let PageEvent::Title { title: t, .. } = e {
            title = t.clone();
        }
        title.starts_with("Example Domain")
    });
    assert!(title.starts_with("Example Domain"), "{title}");
    assert!(p.content(page).is_some());
}

// ------------------------------------------------------------------------------------------
// Renderer hostil
// ------------------------------------------------------------------------------------------

fn fetch(page: u32, doc: u64, request: u32, url: &str, headers: Vec<(String, String)>) -> ToBrowser {
    ToBrowser::Fetch {
        page,
        doc,
        request,
        url: url.into(),
        method: "GET".into(),
        headers,
        upload: None,
        files: Vec::new(),
        progress: false,
        body: None,
        destination: Destination::Image,
        mode: RequestMode::NoCors,
        credentials: Credentials::Include,
        cache: CacheMode::NoStore,
        redirect: RedirectMode::Follow,
        referrer_policy: ReferrerPolicy::UnsafeUrl,
        keepalive: false,
        csp_src: Vec::new(),
        worker: 0,
        paced: false,
        priority: rsm_protocol::FetchPriority::Auto,
    }
}

/// Peticiones que pide y cancela por pagina el escenario `pedir_y_cancelar`.
const FLOOD: u32 = 1500;

fn chunk(page: u32, request: u32, offset: u64, len: usize) -> ToBrowser {
    ToBrowser::UploadChunk { page, request, offset, data: rsm_protocol::Bytes(vec![7; len]) }
}

/// Un POST cuyo cuerpo, de `length` bytes, se anuncia para mandarlo en trozos.
fn upload(page: u32, doc: u64, url: &str, request: u32, length: u64) -> ToBrowser {
    let mut m = fetch(page, doc, request, url, vec![]);
    if let ToBrowser::Fetch { method, upload, destination, mode, .. } = &mut m {
        (*method, *upload, *destination, *mode) = ("POST".into(), Some((request, length)), Destination::Empty, RequestMode::SameOrigin);
    }
    m
}

fn hostile_main() -> ! {
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = sandbox::child_channel(rsmium::renderer::channel_limits()).unwrap();
    let scenario = std::env::var("RSM_HOSTIL").unwrap_or_default();
    let port2 = std::env::var("RSM_PUERTO2").unwrap_or_default();
    let send = |m: &ToBrowser| chan.send(&m.encode()).is_ok();
    if scenario == "sin_hello" {
        send(&ToBrowser::Pong { seq: 1 });
    } else {
        send(&ToBrowser::Hello { version: rsm_protocol::PROTOCOL_VERSION });
    }
    let (mut page, mut doc, mut url, mut surface) = (0, 0, String::new(), 0);
    // Lo que el navegador entrega de cookies y almacenamiento antes del documento.
    let mut handed = String::new();
    while let Ok(b) = chan.recv() {
        match ToRenderer::decode(&b) {
            Ok(ToRenderer::ScriptContext { data_blocked, cookies, local, .. }) => {
                handed = format!("bloqueado={data_blocked} cookies=[{cookies}] local={}", local.len());
            }
            Ok(ToRenderer::CreatePage { page: p, .. }) => page = p,
            Ok(ToRenderer::Surface { surface: s, .. }) => surface = s,
            Ok(ToRenderer::LoadDocument { doc: d, response, .. }) => {
                doc = d;
                url = response.url;
                break;
            }
            Ok(_) => {}
            Err(_) => std::process::exit(7),
        }
    }
    let report = |text: String| ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message: text, source: String::new(), line: 0 };
    // Ya arrancado: las pruebas cuentan sus plazos desde aqui, no desde el lanzamiento (que con
    // la maquina cargada puede tardar mas que el plazo entero).
    send(&report("hostil: listo".into()));
    match scenario.as_str() {
        "basura" => {
            let _ = chan.send(&[0xFF, 0xFE, 1, 2, 3]);
        }
        "pagina_ajena" => {
            send(&fetch(page + 1000, doc, 1, "https://example.org/", vec![]));
        }
        // Peticiones de video ya resueltas (flujo y fotograma del proceso de GPU): solo las crea el
        // navegador; un renderer que las manda miente.
        "video_resuelto" => {
            let r = rsm_webgl::gl::remote::Request::VideoTextureAt { stream: 1, frame: 1, target: 0x0DE1, level: 0, flip: false };
            send(&ToBrowser::Gl { page, doc, ctx: 1, data: rsm_protocol::Bytes(r.encode()) });
        }
        "video_pixeles_resuelto" => {
            let r = rsm_webgl::gl::remote::Request::VideoPixelsAt { stream: 1, frame: 1 };
            send(&ToBrowser::Gl { page, doc, ctx: u32::MAX, data: rsm_protocol::Bytes(r.encode()) });
        }
        // Lectura de video por un contexto de WebGL, y una orden de WebGL por el de las lecturas.
        "video_fuera_de_contexto" => {
            let r = rsm_webgl::gl::remote::Request::VideoPixels { player: 1 };
            send(&ToBrowser::Gl { page, doc, ctx: 1, data: rsm_protocol::Bytes(r.encode()) });
        }
        "orden_en_contexto_de_video" => {
            let r = rsm_webgl::gl::remote::Request::VideoTexture { player: 1, target: 0x0DE1, level: 0, flip: false };
            let ctx = rsm_webgl::gl::remote::VIDEO_PIXELS_CTX;
            send(&ToBrowser::Gl { page, doc, ctx, data: rsm_protocol::Bytes(r.encode()) });
        }
        // Salidas de Web Audio que el renderer nunca cierra: ni al congelarse la pagina (dice que
        // si) ni al cambiar de documento.
        // Confirma que se ha congelado y luego abre medios o los pone a sonar (el motor nunca lo
        // hace en una pagina congelada).
        "audio_tras_congelar" | "mse_tras_congelar" | "play_tras_congelar" | "audio_sin_play" | "mse_sin_play" | "marco_tras_congelar" => {
            while let Ok(b) = chan.recv() {
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::Freeze { .. }) => {
                        send(&ToBrowser::Frozen { page, doc, ok: true });
                        let _ = match scenario.as_str() {
                            "audio_tras_congelar" | "audio_sin_play" => send(&ToBrowser::AudioOpen { page, doc, player: 7, sample_rate: 48_000 }),
                            "mse_tras_congelar" | "mse_sin_play" => send(&ToBrowser::MediaOpenMse { page, doc, player: 7 }),
                            "marco_tras_congelar" => send(&frame_navigate(page, doc)),
                            _ => true,
                        };
                        if !scenario.ends_with("sin_play") && scenario != "marco_tras_congelar" {
                            send(&ToBrowser::MediaCommand { page, player: 7, command: rsm_protocol::MediaCommand::Play {} });
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
        // No contesta a la orden de congelarse, y abre medios y marcos.
        "sin_contestar" => {
            while let Ok(b) = chan.recv() {
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::Freeze { .. }) => {
                        send(&ToBrowser::AudioOpen { page, doc, player: 7, sample_rate: 48_000 });
                        send(&ToBrowser::MediaCommand { page, player: 7, command: rsm_protocol::MediaCommand::Play {} });
                        send(&frame_navigate(page, doc));
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
        // La orden de descongelarse llega antes de que conteste a la de congelarse: lo que abra
        // despues es de una pagina normal.
        "descongelar_en_vuelo" => {
            while let Ok(b) = chan.recv() {
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::Thaw { .. }) => {
                        send(&ToBrowser::Frozen { page, doc, ok: true });
                        send(&ToBrowser::AudioOpen { page, doc, player: 7, sample_rate: 48_000 });
                        send(&ToBrowser::MediaCommand { page, player: 7, command: rsm_protocol::MediaCommand::Play {} });
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
        "audio_sin_cerrar" => {
            let open = |doc: u64| {
                send(&ToBrowser::AudioOpen { page, doc, player: 7, sample_rate: 48_000 });
                send(&ToBrowser::MediaCommand { page, player: 7, command: rsm_protocol::MediaCommand::Play {} });
            };
            open(doc);
            let mut doc = doc;
            while let Ok(b) = chan.recv() {
                match ToRenderer::decode(&b) {
                    // Abre otra justo antes de responder que se ha congelado.
                    Ok(ToRenderer::Freeze { .. }) => {
                        open(doc);
                        send(&ToBrowser::Frozen { page, doc, ok: true });
                    }
                    Ok(ToRenderer::Thaw { .. }) => open(doc),
                    Ok(ToRenderer::LoadDocument { page: pg, doc: d, .. }) if pg == page => {
                        doc = d;
                        open(doc);
                    }
                    // Otra pagina del mismo renderer: abre su salida con el mismo numero y cierra
                    // la de la primera.
                    Ok(ToRenderer::LoadDocument { page: pg, doc: d, .. }) => {
                        send(&ToBrowser::AudioOpen { page: pg, doc: d, player: 7, sample_rate: 48_000 });
                        send(&ToBrowser::MediaClose { page, player: 7 });
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
        // Renderer honrado: pide video justo cuando el proceso de GPU (el de incognito) arranca.
        // El navegador las guarda hasta que arranca y las resuelve entonces: no lo expulsa.
        "video_con_gpu_arrancando" => {
            use rsm_webgl::gl::remote::{Request, VIDEO_PIXELS_CTX};
            send(&ToBrowser::Gl { page, doc, ctx: 0, data: rsm_protocol::Bytes(Vec::new()) });
            let tex = Request::VideoTexture { player: 1, target: 0x0DE1, level: 0, flip: false };
            send(&ToBrowser::Gl { page, doc, ctx: 1, data: rsm_protocol::Bytes(tex.encode()) });
            send(&ToBrowser::Gl { page, doc, ctx: VIDEO_PIXELS_CTX, data: rsm_protocol::Bytes(Request::VideoPixels { player: 1 }.encode()) });
            let mut got = Vec::new();
            while got.len() < 3 {
                let Ok(b) = chan.recv() else { break };
                if let Ok(ToRenderer::Gl { ctx, data }) = ToRenderer::decode(&b) {
                    got.push(format!("{ctx}:{}", data.0.len()));
                }
            }
            got.sort();
            send(&report(format!("respuestas {}", got.join(" "))));
            send(&report("terminado".into()));
        }
        // `beforeunload`: dice tener oyentes y a todo `BeforeUnload` contesta que pide confirmar,
        // y tambien en nombre de un documento que no es el suyo.
        "salida" => {
            send(&ToBrowser::BeforeUnloadListeners { page, doc, any: true });
            send(&report("oyentes de salida".into()));
            while let Ok(b) = chan.recv() {
                if let Ok(ToRenderer::BeforeUnload { request, .. }) = ToRenderer::decode(&b) {
                    send(&ToBrowser::BeforeUnloadReply { page, doc: doc - 1, request, wants: true });
                    send(&ToBrowser::BeforeUnloadReply { page, doc, request, wants: true });
                }
            }
        }
        // Pide tres balizas y, tras el documento siguiente, repite los numeros de las dos primeras.
        // Cuenta lo que aun le llegue de las del documento anterior.
        "reuso" => {
            let ask = |doc: u64, request: u32, path: &str, keepalive: bool| {
                let mut m = fetch(page, doc, request, &format!("{url}{path}"), vec![]);
                if let ToBrowser::Fetch { keepalive: k, .. } = &mut m {
                    *k = keepalive;
                }
                send(&m);
            };
            for i in 1..=3 {
                ask(doc, i, &format!("viejo{i}"), true);
            }
            let (mut next, mut late) = (0, Vec::new());
            while let Ok(b) = chan.recv() {
                let say =
                    |doc: u64, message: String| send(&ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message, source: String::new(), line: 0 });
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::LoadDocument { doc: d, .. }) => {
                        next = d;
                        ask(next, 1, "nuevo1", false);
                        ask(next, 2, "nuevo2", false);
                    }
                    Ok(ToRenderer::NetData { request: 3, .. }) if next == 0 => {
                        say(doc, "empezada".into());
                    }
                    Ok(ToRenderer::NetResponse { head, .. }) if next != 0 && head.url.contains("viejo") => late.push(head.url),
                    Ok(ToRenderer::NetData { data, .. }) if next != 0 && data.0.starts_with(b"viejo") => late.push("cuerpo".into()),
                    Ok(ToRenderer::NetEnd { request: 3, .. }) if next != 0 => late.push("fin de la 3".into()),
                    Ok(ToRenderer::Zoom { .. }) => {
                        say(next, format!("tarde: {late:?}"));
                    }
                    _ => {}
                }
            }
        }
        // Oyentes de salida de una pagina cerrada: tras `ClosePage` manda lo que podria mandar su
        // documento retirado y lo que no. Con `?pagina=P&doc=D` en la URL hace de otro renderer
        // que escribe en nombre de la pagina cerrada P.
        "cerrada" => {
            if let Some((_, q)) = url.split_once('?') {
                let get = |k: &str| q.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')?.parse::<u64>().ok()).unwrap_or(0);
                send(&ToBrowser::SetCookie { page: get("pagina") as u32, doc: get("doc"), line: "intruso=1".into() });
            } else {
                // Otra pagina que el navegador abra en este renderer (sin documento).
                let mut other = None;
                while let Ok(b) = chan.recv() {
                    match ToRenderer::decode(&b) {
                        Ok(ToRenderer::CreatePage { page: p, .. }) => other = Some(p),
                        Ok(ToRenderer::ClosePage { page: p }) if p == page => break,
                        _ => {}
                    }
                }
                send(&ToBrowser::SetCookie { page, doc, line: "cerrada=1".into() });
                let op = rsm_protocol::StorageOp::Set { key: "cerrada".into(), value: "1".into() };
                send(&ToBrowser::Storage { page, doc, request: 1, op });
                send(&ToBrowser::Storage { page, doc, request: 2, op: rsm_protocol::StorageOp::Get { key: "cerrada".into() } });
                send(&fetch(page, doc, 3, &format!("{url}no-cerrada"), vec![]));
                let mut m = fetch(page, doc, 4, &format!("{url}ka-cerrada"), vec![]);
                if let ToBrowser::Fetch { keepalive, .. } = &mut m {
                    *keepalive = true;
                }
                send(&m);
                send(&report("despues de cerrar".into()));
                // Con `RSM_CERRADA_FIN`, despues el titulo de la otra pagina: la prueba sabe asi que
                // el navegador ya proceso todo lo anterior (los mensajes de un renderer se atienden
                // en orden).
                if std::env::var("RSM_CERRADA_FIN").is_ok()
                    && let Some(o) = other
                {
                    send(&ToBrowser::TitleChanged { page: o, doc: 0, title: "fin".into() });
                }
            }
        }
        // WebGL espera cada respuesta: toda orden la recibe, aunque no haya a quien mandarla.
        // Primero, sin sondeo previo, con el proceso de GPU (el de incognito) aun sin lanzar: se
        // lanza y contesta. Despues, una para una pagina ya cerrada y otra para un documento
        // retirado: contexto perdido, no silencio (el renderer se quedaria esperando siempre).
        "gl_sin_respuesta" => {
            use rsm_webgl::gl::remote::Request;
            // Lo que va llegando: la otra pagina (que abre la prueba en este renderer), su
            // documento, si ya se cerro la primera, y la respuesta de cada contexto.
            #[derive(Default)]
            struct Seen {
                other: u32,
                other_doc: u64,
                closed: bool,
                replies: std::collections::HashMap<u32, Vec<u8>>,
            }
            let step = |s: &mut Seen| -> bool {
                let Ok(b) = chan.recv() else { return false };
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::Gl { ctx, data }) => {
                        s.replies.insert(ctx, data.0);
                    }
                    Ok(ToRenderer::CreatePage { page: p, .. }) => s.other = p,
                    Ok(ToRenderer::LoadDocument { page: p, doc: d, .. }) if p == s.other => s.other_doc = d,
                    Ok(ToRenderer::ClosePage { page: p }) if p == page => s.closed = true,
                    _ => {}
                }
                true
            };
            let cmd = || rsm_protocol::Bytes(Request::Commands(Vec::new()).encode());
            let mut s = Seen::default();
            send(&ToBrowser::Gl { page, doc, ctx: 1, data: cmd() });
            while !s.replies.contains_key(&1) && step(&mut s) {}
            while (s.other_doc == 0 || !s.closed) && step(&mut s) {}
            send(&ToBrowser::Gl { page, doc, ctx: 2, data: cmd() });
            while !s.replies.contains_key(&2) && step(&mut s) {}
            send(&ToBrowser::Gl { page: s.other, doc: s.other_doc - 1, ctx: 3, data: cmd() });
            while !s.replies.contains_key(&3) && step(&mut s) {}
            use rsm_webgl::gl::remote::Reply;
            let n = |c: u32| match s.replies.get(&c).map(|d| Reply::decode(d)) {
                Some(Ok(Reply::Ok)) => "bien",
                Some(Ok(Reply::Lost)) => "perdido",
                Some(_) => "otra",
                None => "ninguna",
            };
            let (other, other_doc) = (s.other, s.other_doc);
            let log = |message: String| ToBrowser::Console { page: other, doc: other_doc, level: ConsoleLevel::Log, message, source: String::new(), line: 0 };
            send(&log(format!("respuestas {} {} {}", n(1), n(2), n(3))));
            send(&log("terminado".into()));
        }
        // Ordenes de WebGL vacias para un contexto: el cierre es cosa del navegador, no una
        // peticion. Se contesta contexto perdido y el proceso de GPU no se queda debiendo nada.
        "gl_vacio" => {
            use rsm_webgl::gl::remote::{Reply, Request};
            let ask = |ctx: u32, data: Vec<u8>| -> &'static str {
                send(&ToBrowser::Gl { page, doc, ctx, data: rsm_protocol::Bytes(data) });
                loop {
                    let Ok(b) = chan.recv() else { return "ninguna" };
                    if let Ok(ToRenderer::Gl { ctx: c, data }) = ToRenderer::decode(&b)
                        && c == ctx
                    {
                        return match Reply::decode(&data.0) {
                            Ok(Reply::Ok) => "bien",
                            Ok(Reply::Lost) => "perdido",
                            _ => "otra",
                        };
                    }
                }
            };
            let cmd = || Request::Commands(Vec::new()).encode();
            let (a, b, c) = (ask(1, cmd()), ask(1, Vec::new()), ask(2, cmd()));
            send(&report(format!("respuestas {a} {b} {c}")));
            send(&report("terminado".into()));
        }
        // Ultimas escrituras de un documento retirado. Con `?pagina=P&doc=D` en la URL hace de
        // otro renderer que intenta usar la ventana del documento retirado de la pagina P.
        // URL `javascript:` presentadas como navegaciones (el motor las ejecuta el mismo), y al
        // final una normal.
        "javascript" => {
            let code = || "javascript:alert(1)".to_string();
            let navigate = |url: String, disposition: rsm_protocol::Disposition| ToBrowser::Navigate {
                page,
                doc,
                url,
                method: "GET".into(),
                upload: None,
                files: Vec::new(),
                body: None,
                content_type: None,
                disposition,
                user_gesture: true,
                replace: false,
                referrer_policy: ReferrerPolicy::Default,
                form: false,
            };
            let other = |window: Option<rsm_protocol::WindowRef>, name: &str| ToBrowser::NavigateFrame {
                page,
                doc,
                window,
                name: name.into(),
                url: code(),
                method: "GET".into(),
                upload: None,
                files: Vec::new(),
                body: None,
                content_type: None,
                user_gesture: true,
                replace: false,
                form: false,
                opener: true,
                referrer_policy: ReferrerPolicy::Default,
            };
            send(&navigate(code(), rsm_protocol::Disposition::CurrentTab));
            send(&navigate(code(), rsm_protocol::Disposition::NewForegroundTab));
            send(&other(Some(rsm_protocol::WindowRef::Top {}), ""));
            send(&other(None, "_top"));
            send(&other(None, "_blank"));
            send(&other(None, "nombrada"));
            let open = rsm_protocol::WindowOp::Open {
                key: 1,
                url: code(),
                name: String::new(),
                features: None,
                noopener: false,
                referrer_policy: ReferrerPolicy::Default,
                user_gesture: true,
            };
            send(&ToBrowser::Window { page, doc, op: open });
            send(&navigate(format!("{url}centinela"), rsm_protocol::Disposition::CurrentTab));
        }
        "retirado" => {
            use rsm_protocol::StorageOp;
            let set = |page: u32, doc: u64, request: u32, key: &str| ToBrowser::Storage {
                page,
                doc,
                request,
                op: StorageOp::Set { key: key.into(), value: "1".into() },
            };
            if let Some((_, q)) = url.split_once('?') {
                let get = |k: &str| q.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')?.parse::<u64>().ok()).unwrap_or(0);
                let (victim, old) = (get("pagina") as u32, get("doc"));
                send(&ToBrowser::SetCookie { page: victim, doc: old, line: "intruso=1".into() });
                send(&set(victim, old, 1, "intruso"));
            } else {
                // Espera al documento siguiente de la pagina y escribe en nombre del anterior.
                let mut next = 0;
                while let Ok(b) = chan.recv() {
                    if let Ok(ToRenderer::LoadDocument { doc: d, .. }) = ToRenderer::decode(&b) {
                        next = d;
                        break;
                    }
                }
                send(&ToBrowser::SetCookie { page, doc, line: "viejo=1".into() });
                send(&set(page, doc, 1, "viejo"));
                // Ni lecturas ni red del retirado.
                send(&ToBrowser::Storage { page, doc, request: 2, op: StorageOp::Get { key: "viejo".into() } });
                send(&fetch(page, doc, 3, &format!("{url}retirado"), vec![]));
                // Lo que su script pidio con `keepalive`: sale, sin respuesta, hasta 16 y 64 KiB.
                let beacon = |request: u32, path: &str, size: usize, ka: bool| {
                    let mut m = fetch(page, doc, request, &format!("{url}{path}"), vec![]);
                    if let ToBrowser::Fetch { body, method, keepalive, .. } = &mut m {
                        if size > 0 {
                            *body = Some(rsm_protocol::Bytes(vec![b'x'; size]));
                            *method = "POST".into();
                        }
                        *keepalive = ka;
                    }
                    m
                };
                send(&beacon(100, "ka-1", 1024, true));
                send(&beacon(101, "sin-marca", 10, false));
                send(&beacon(102, "grande", 70 << 10, true));
                for i in 0..20 {
                    send(&beacon(110 + i, &format!("ka-n{i}"), 0, true));
                }
                // Hasta que el navegador cambie el zoom (la prueba lo hace tras el intruso), nada
                // del documento nuevo: la ventana del retirado sigue abierta.
                let mut replies = 0;
                while let Ok(b) = chan.recv() {
                    match ToRenderer::decode(&b) {
                        Ok(ToRenderer::Zoom { .. }) => break,
                        Ok(ToRenderer::NetResponse { request, .. } | ToRenderer::NetData { request, .. } | ToRenderer::NetEnd { request, .. })
                            if request >= 100 =>
                        {
                            replies += 1
                        }
                        _ => {}
                    }
                }
                send(&ToBrowser::SetCookie { page, doc: next, line: "nuevo=1".into() });
                // Tras el primer mensaje del nuevo, la ventana se cierra.
                send(&ToBrowser::SetCookie { page, doc, line: "tarde=1".into() });
                send(&set(page, doc, 4, "tarde"));
                let message = format!("respuestas {replies} terminado");
                send(&ToBrowser::Console { page, doc: next, level: ConsoleLevel::Log, message, source: String::new(), line: 0 });
            }
        }
        // Entrega un fotograma de su documento y, cuando ya hay otro y llega una tecla (el
        // navegador ya quito el primero de la vista), otro igual y tardio del primero.
        "fotograma_tardio" => {
            let ready = |surface| ToBrowser::FrameReady { page, doc, surface, buffer: 0, seq: 1, damage: Vec::new() };
            let (mut sent, mut next, mut late) = (false, 0, false);
            loop {
                if surface != 0 && !sent {
                    sent = true;
                    send(&ready(surface));
                }
                let Ok(b) = chan.recv() else { break };
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::Surface { surface: s, .. }) => surface = s,
                    Ok(ToRenderer::LoadDocument { doc: d, .. }) => next = d,
                    Ok(ToRenderer::Input { .. }) if next != 0 => {
                        late = true;
                        send(&ready(surface));
                    }
                    Ok(ToRenderer::SurfaceAck { .. }) if late => {
                        let message = "devuelto".into();
                        send(&ToBrowser::Console { page, doc: next, level: ConsoleLevel::Log, message, source: String::new(), line: 0 });
                    }
                    _ => {}
                }
            }
        }
        // Cada documento nuevo de la pagina: 16 peticiones con `keepalive` del anterior a un servidor
        // que no contesta (`RSM_PUERTO2`).
        "retenido" => {
            let mut old = doc;
            while let Ok(b) = chan.recv() {
                if let Ok(ToRenderer::LoadDocument { doc: d, .. }) = ToRenderer::decode(&b) {
                    for i in 0..16 {
                        let mut m = fetch(page, old, 1000 + d as u32 * 32 + i, &format!("http://127.0.0.1:{port2}/retenida-{d}-{i}"), vec![]);
                        if let ToBrowser::Fetch { keepalive, .. } = &mut m {
                            *keepalive = true;
                        }
                        send(&m);
                    }
                    old = d;
                }
            }
        }
        // CSP `connect-src` en el navegador: redirecciones abiertas del propio origen hacia otro
        // servidor (`RSM_PUERTO2`) en `no-cors`, como baliza y, tras navegar, desde el documento
        // retirado; y una peticion directa que el renderer manda sin sus listas (miente).
        "csp_redir" => {
            let target = format!("http://127.0.0.1:{port2}");
            let base = url.trim_end_matches("csp").to_string();
            let own = vec![vec!["'self'".to_string()]];
            let mk = |request: u32, doc: u64, to: &str, keepalive: bool, lists: Vec<Vec<String>>| {
                let mut m = fetch(page, doc, request, &format!("{base}redir?a={target}/{to}"), vec![]);
                if let ToBrowser::Fetch { mode, keepalive: k, csp_src, method, body, destination, .. } = &mut m {
                    // Como un `fetch` de la pagina: lo rige `connect-src`.
                    *destination = Destination::Empty;
                    *mode = RequestMode::NoCors;
                    *k = keepalive;
                    *csp_src = lists;
                    if keepalive {
                        *method = "POST".into();
                        *body = Some(rsm_protocol::Bytes(b"x".to_vec()));
                    }
                }
                m
            };
            send(&mk(1, doc, "nocors", false, own.clone()));
            send(&mk(2, doc, "baliza", true, own.clone()));
            // Sin listas del renderer: rige la cabecera del documento, que el navegador conoce.
            send(&mk(3, doc, "sin-listas", false, Vec::new()));
            let mut direct = fetch(page, doc, 4, &format!("{target}/directa"), vec![]);
            // Un renderer que miente: sin listas y como imagen. Rige `img-src` de la cabecera.
            if let ToBrowser::Fetch { mode, destination, .. } = &mut direct {
                *destination = Destination::Image;
                *mode = RequestMode::NoCors;
            }
            send(&direct);
            let mut blocked = Vec::new();
            let mut ended = 0;
            let mut next = 0;
            while let Ok(b) = chan.recv() {
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::NetBlocked { request, blocked: o, .. }) => blocked.push(format!("{request}:{o}")),
                    Ok(ToRenderer::NetEnd { .. }) => {
                        ended += 1;
                        // Las cuatro acabaron: la prueba ya puede navegar (antes navegaba tras un
                        // plazo fijo, y con el equipo cargado alguna aun no habia contestado).
                        if ended == 4 {
                            send(&report("listas".into()));
                        }
                    }
                    Ok(ToRenderer::LoadDocument { doc: d, .. }) => {
                        next = d;
                        send(&mk(5, doc, "retirada", true, own.clone()));
                        break;
                    }
                    _ => {}
                }
            }
            // Cada peticion va en su hilo: el orden de llegada no importa.
            blocked.sort();
            let message = format!("negadas {} fin {ended}", blocked.join(","));
            send(&ToBrowser::Console { page, doc: next, level: ConsoleLevel::Log, message, source: String::new(), line: 0 });
        }
        // Un documento con CSP de solo aviso: el navegador no bloquea nada con ella.
        // CSP de los workers en el navegador. Registra tres workers con su script principal: uno
        // cuya respuesta niega `connect-src`, uno sin CSP y uno de otro origen (que no cuenta).
        // Despues pide, en nombre de cada uno (y de uno que no existe y del documento), algo que
        // la CSP del documento (`connect-src 'self'`) y la propia deciden distinto.
        "csp_workers" => {
            let target = format!("http://127.0.0.1:{port2}");
            let base = url.trim_end_matches("csp").to_string();
            let mk = |request: u32, worker: u32, to: String, destination: Destination| {
                let mut m = fetch(page, doc, request, &to, vec![]);
                if let ToBrowser::Fetch { mode, destination: d, worker: w, .. } = &mut m {
                    (*d, *w) = (destination, worker);
                    *mode = if destination == Destination::Worker && worker != 9 { RequestMode::SameOrigin } else { RequestMode::NoCors };
                }
                m
            };
            let wait = |request: u32| {
                while let Ok(b) = chan.recv() {
                    if let Ok(ToRenderer::NetEnd { request: r, error, .. }) = ToRenderer::decode(&b)
                        && r == request
                    {
                        return format!("{request}:{}", if error.is_some() { "negada" } else { "bien" });
                    }
                }
                String::new()
            };
            let mut said = Vec::new();
            for (request, worker, to) in [(1, 7, format!("{base}w-estricto.js")), (2, 8, format!("{base}w-libre.js")), (3, 9, format!("{target}/w-ajeno.js"))] {
                send(&mk(request, worker, to, Destination::Worker));
                said.push(wait(request));
            }
            let asks = [
                (4, 7, format!("{base}dato.txt")),
                (5, 8, format!("{target}/libre")),
                (6, 9, format!("{target}/ajeno")),
                (7, 10, format!("{target}/desconocido")),
                (8, 0, format!("{target}/documento")),
            ];
            for (request, worker, to) in asks {
                send(&mk(request, worker, to, Destination::Empty));
                said.push(wait(request));
            }
            send(&report(format!("workers {}", said.join(" "))));
        }
        // CSP de los workers en el navegador con una redireccion abierta del propio origen hacia
        // otro: ni en `no-cors` (worker 11) ni en `same-origin` (worker 12) el script principal
        // que acaba en otro origen registra su CSP (aqui, ninguna) para las peticiones del worker.
        "csp_workers_redir" => {
            let target = format!("http://127.0.0.1:{port2}");
            let base = url.trim_end_matches("csp").to_string();
            let mk = |request: u32, worker: u32, to: String, destination: Destination, m: RequestMode| {
                let mut f = fetch(page, doc, request, &to, vec![]);
                if let ToBrowser::Fetch { mode, destination: d, worker: w, .. } = &mut f {
                    (*d, *w, *mode) = (destination, worker, m);
                }
                f
            };
            let wait = |request: u32| {
                while let Ok(b) = chan.recv() {
                    if let Ok(ToRenderer::NetEnd { request: r, error, .. }) = ToRenderer::decode(&b)
                        && r == request
                    {
                        return format!("{request}:{}", if error.is_some() { "negada" } else { "bien" });
                    }
                }
                String::new()
            };
            let main = format!("{base}redir?a={target}/w-libre.js");
            let asks = [
                (1, 11, main.clone(), Destination::Worker, RequestMode::NoCors),
                (2, 12, main, Destination::Worker, RequestMode::SameOrigin),
                (3, 11, format!("{target}/via-11"), Destination::Empty, RequestMode::NoCors),
                (4, 12, format!("{target}/via-12"), Destination::Empty, RequestMode::NoCors),
            ];
            let mut said = Vec::new();
            for (request, worker, to, destination, mode) in asks {
                send(&mk(request, worker, to, destination, mode));
                said.push(wait(request));
            }
            send(&report(format!("redir {}", said.join(" "))));
        }
        "csp_ro" => {
            let target = format!("http://127.0.0.1:{port2}");
            let base = url.trim_end_matches("csp-ro").to_string();
            let mut a = fetch(page, doc, 1, &format!("{base}redir?a={target}/ro-salto"), vec![]);
            let mut b = fetch(page, doc, 2, &format!("{target}/ro-directa"), vec![]);
            for m in [&mut a, &mut b] {
                if let ToBrowser::Fetch { mode, destination, .. } = m {
                    *destination = Destination::Empty;
                    *mode = RequestMode::NoCors;
                }
            }
            send(&a);
            send(&b);
        }
        // `form-action` en el navegador: un envio directo a otro sitio, uno a una redireccion
        // abierta del propio origen y dos envios sin marcar como formulario (un renderer que
        // miente): el de POST sigue siendo un envio; el de GET no se distingue de un enlace.
        "csp_form" => {
            let target = format!("http://127.0.0.1:{port2}");
            let base = url.trim_end_matches("csp-form").to_string();
            let nav = |to: String, form: bool| ToBrowser::Navigate {
                page,
                doc,
                url: to,
                method: "POST".into(),
                upload: None,
                files: Vec::new(),
                body: Some(rsm_protocol::Bytes(b"a=1".to_vec())),
                content_type: Some("application/x-www-form-urlencoded".into()),
                disposition: rsm_protocol::Disposition::CurrentTab,
                user_gesture: false,
                replace: false,
                form,
                referrer_policy: rsm_protocol::ReferrerPolicy::Default,
            };
            send(&nav(format!("{target}/directo"), true));
            send(&nav(format!("{base}redir?a={target}/salto"), true));
            send(&nav(format!("{target}/sin-marcar"), false));
            let mut link = nav(format!("{target}/enlace"), false);
            if let ToBrowser::Navigate { method, body, content_type, .. } = &mut link {
                (*method, *body, *content_type) = ("GET".into(), None, None);
            }
            send(&link);
        }
        // Las mismas reglas con la `form-action` de un `<meta>`, por todas las vias por las que
        // sale un envio; al final, uno permitido.
        "meta_form" => {
            let target = format!("http://127.0.0.1:{port2}");
            let base = url.trim_end_matches("meta-form").to_string();
            let meta = |policy: &str| send(&ToBrowser::MetaPolicy { page, doc, policy: policy.into() });
            let nav = |to: String, method: &str, form: bool, disposition| {
                send(&ToBrowser::Navigate {
                    page,
                    doc,
                    url: to,
                    method: method.into(),
                    upload: None,
                    files: Vec::new(),
                    body: (method == "POST").then(|| rsm_protocol::Bytes(b"a=1".to_vec())),
                    content_type: None,
                    disposition,
                    user_gesture: false,
                    replace: false,
                    form,
                    referrer_policy: rsm_protocol::ReferrerPolicy::Default,
                })
            };
            let window = |name: &str, to: String, opener: bool| {
                send(&ToBrowser::NavigateFrame {
                    page,
                    doc,
                    window: None,
                    name: name.into(),
                    url: to,
                    method: "POST".into(),
                    upload: None,
                    files: Vec::new(),
                    body: Some(rsm_protocol::Bytes(b"a=1".to_vec())),
                    content_type: None,
                    user_gesture: false,
                    replace: false,
                    form: true,
                    opener,
                    referrer_policy: rsm_protocol::ReferrerPolicy::Default,
                })
            };
            use rsm_protocol::Disposition::{CurrentTab, NewForegroundTab};
            meta("form-action 'self'");
            nav(format!("{target}/directo"), "GET", true, CurrentTab);
            nav(format!("{target}/post"), "POST", true, CurrentTab);
            nav(format!("{target}/sin-marcar"), "POST", false, CurrentTab);
            nav(format!("{target}/en-blanco"), "GET", true, NewForegroundTab);
            window("otra", format!("{target}/por-nombre"), false);
            window("_blank", format!("{target}/con-opener"), true);
            nav("javascript:alert(1)".into(), "GET", true, CurrentTab);
            // Otra politica no relaja la que ya habia.
            meta("form-action *");
            nav(format!("{target}/relajada"), "GET", true, CurrentTab);
            nav(format!("{base}fin"), "GET", true, CurrentTab);
        }
        "doc_futuro" => {
            send(&fetch(page, doc + 5, 1, "https://example.org/", vec![]));
        }
        "bloqueo" => {
            // Deja de leer y de responder a los pings.
            std::thread::sleep(Duration::from_secs(60));
        }
        // Desde que recibe entrada deja de contestar, hasta que se le manda el texto "suelta":
        // entonces contesta a todo lo que debia.
        "tarde" => {
            let mut owed: Option<Vec<u32>> = None;
            while let Ok(b) = chan.recv() {
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::Input { event: InputEvent::Text { text }, .. }) if text == "suelta" => {
                        for seq in owed.take().unwrap_or_default() {
                            send(&ToBrowser::Pong { seq });
                        }
                    }
                    Ok(ToRenderer::Input { .. }) => owed = Some(owed.unwrap_or_default()),
                    Ok(ToRenderer::Ping { seq }) => match &mut owed {
                        Some(owed) => owed.push(seq),
                        None => _ = send(&ToBrowser::Pong { seq }),
                    },
                    _ => {}
                }
            }
        }
        // Al cerrarle la pagina se queda dormido: nunca contesta al ultimo latido.
        "retirando" => {
            while let Ok(b) = chan.recv() {
                if let Ok(ToRenderer::ClosePage { .. }) = ToRenderer::decode(&b) {
                    std::thread::sleep(Duration::from_secs(600));
                }
            }
        }
        // Pide sin pasar por sus APIs cookies, `localStorage`, IndexedDB y Cache, y cuenta lo que
        // le llega. El ultimo en pedirse es `localStorage`: su respuesta cierra la cuenta.
        "pide_datos" => {
            use rsm_protocol::{Bytes, StorageOp};
            send(&report(format!("contexto {handed}")));
            let storage = |request, op| ToBrowser::Storage { page, doc, request, op };
            send(&ToBrowser::GetCookies { page, doc, request: 1 });
            send(&ToBrowser::SetCookie { page, doc, line: "intruso=1".into() });
            send(&storage(2, StorageOp::Set { key: "intruso".into(), value: "1".into() }));
            // Bytes sin sentido: si el navegador los atendiera, expulsaria al renderer.
            send(&ToBrowser::Idb { page, doc, ctx: 0, data: Bytes(vec![0xFF; 16]) });
            send(&ToBrowser::Cache { page, doc, ctx: 0, data: Bytes(vec![0xFF; 16]) });
            send(&storage(3, StorageOp::Get { key: "antes".into() }));
            while let Ok(b) = chan.recv() {
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::CookieReply { cookies, .. }) => send(&report(format!("cookies [{cookies}]"))),
                    // A una escritura se contesta con su numero y en que quedo la clave.
                    Ok(ToRenderer::StorageChanged { to, change }) => {
                        send(&report(format!("escritura {} {:?} {:?} {}", change.write, change.old, change.new, to.len())))
                    }
                    Ok(ToRenderer::StorageReply { request, result, .. }) => {
                        send(&report(format!("almacen {request} {result:?}")));
                        if request == 3 {
                            send(&report("terminado".into()));
                        }
                        true
                    }
                    _ => true,
                };
            }
        }
        // A cada comprobacion contesta que sigue esperando algo del navegador.
        "esperando" => {
            let mut asked = 0;
            while let Ok(b) = chan.recv() {
                if let Ok(ToRenderer::Ping { .. }) = ToRenderer::decode(&b) {
                    send(&ToBrowser::Waited {});
                    asked += 1;
                    send(&report(format!("preguntas {asked}")));
                }
            }
        }
        // Pide un lock y consulta los que hay sin pasar por `navigator.locks`.
        "pide_locks" => {
            use rsm_protocol::LockOp;
            let locks = |op| ToBrowser::Locks { page, doc, ctx: 0, op };
            send(&locks(LockOp::Request { id: 1, name: "l".into(), exclusive: true, if_available: false, steal: false }));
            send(&locks(LockOp::Query { id: 2 }));
            let mut replies = 0;
            while let Ok(b) = chan.recv() {
                if let Ok(ToRenderer::Locks { event, .. }) = ToRenderer::decode(&b) {
                    send(&report(format!("lock {event:?}")));
                    replies += 1;
                    if replies == 2 {
                        send(&report("terminado".into()));
                    }
                }
            }
        }
        "caida" => std::process::exit(9),
        "memoria" => {
            let mut v: Vec<Vec<u8>> = Vec::new();
            for _ in 0..64 {
                v.push(vec![1u8; 8 << 20]);
            }
            std::thread::sleep(Duration::from_secs(30));
            let _ = v.len();
        }
        // Avisos de lo leido, uno por trozo de una descarga: tienen un cupo mas holgado.
        "avisos_de_lectura" => {
            for _ in 0..5_000 {
                send(&ToBrowser::NetRead { page, request: 999, bytes: 1 });
            }
            send(&ToBrowser::TitleChanged { page, doc, title: "fin".into() });
        }
        "inundacion" => {
            for i in 0..200_000u32 {
                if !send(&ToBrowser::TitleChanged { page, doc, title: format!("t{i}") }) {
                    break;
                }
            }
        }
        "ws_duplicado" => {
            // A un servidor que acepta y no contesta: la primera sigue abierta cuando llega la
            // segunda, por mucho que tarde (con un puerto cerrado, si la segunda llegaba despues
            // del fallo de la primera ya no era repetida y nadie expulsaba al renderer).
            let url = format!("ws://127.0.0.1:{port2}/");
            let open = |socket| ToBrowser::WsOpen { page, doc, socket, worker: 0, url: url.clone(), protocols: vec![] };
            send(&open(1));
            send(&open(1));
        }
        "ws_ajeno" => {
            // Abrir en un documento que no existe, o una orden con codigo de cierre invalido.
            send(&ToBrowser::WsOpen { page, doc: doc + 7, socket: 1, worker: 0, url: "ws://127.0.0.1:1/".into(), protocols: vec![] });
        }
        "sockets" => {
            let open = |socket, url: &str| ToBrowser::WsOpen { page, doc, socket, worker: 0, url: url.into(), protocols: vec!["chat".into()] };
            send(&open(1, &format!("ws://127.0.0.1:{port2}/eco")));
            // Sin cifrar hacia un host que no es la propia maquina, y un esquema que no es de WebSocket.
            send(&open(2, "ws://publico.invalid/x"));
            send(&open(3, "ftp://127.0.0.1/x"));
            // Ordenes sobre conexiones que no existen: se ignoran.
            send(&ToBrowser::WsSend { page, doc, socket: 99, binary: false, data: rsm_protocol::Bytes(b"x".to_vec()) });
            send(&ToBrowser::WsClose { page, doc, socket: 98, code: None, reason: String::new() });
            let mut closed = 0;
            let mut sent_text = false;
            while closed < 3 {
                let Ok(b) = chan.recv() else { break };
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::WsOpened { socket, protocol, .. }) => {
                        send(&report(format!("abierto {socket} {protocol}")));
                        if !sent_text {
                            sent_text = true;
                            send(&ToBrowser::WsSend { page, doc, socket, binary: false, data: rsm_protocol::Bytes(b"hola".to_vec()) });
                        }
                    }
                    Ok(ToRenderer::WsMessage { socket, binary, data, .. }) => {
                        send(&report(format!("mensaje {socket} {binary} {}", String::from_utf8_lossy(&data.0))));
                        send(&ToBrowser::WsClose { page, doc, socket, code: Some(1000), reason: "fin".into() });
                    }
                    Ok(ToRenderer::WsFailed { socket, .. }) => {
                        send(&report(format!("fallo {socket}")));
                    }
                    Ok(ToRenderer::WsClosed { socket, code, clean, .. }) => {
                        closed += 1;
                        send(&report(format!("cerrado {socket} {code} {clean}")));
                    }
                    _ => {}
                }
            }
            send(&report("terminado".into()));
        }
        "peticiones" => {
            send(&fetch(page, doc, 1, "file:///C:/Windows/win.ini", vec![]));
            let headers = vec![("Origin".into(), "https://victima.example".into()), ("Cookie".into(), "robada=1".into())];
            send(&fetch(page, doc, 2, &format!("http://127.0.0.1:{port2}/secreto"), headers));
            send(&fetch(page, doc, 3, &format!("http://127.0.0.1:{port2}/dato.txt"), vec![]));
            // Escribir en el portapapeles sin orden del navegador.
            let data = rsm_protocol::ClipboardData { text: Some("malicioso".into()), ..Default::default() };
            send(&ToBrowser::ClipboardWrite { page, doc, command_id: 1, request: 0, data });
            let mut done = 0;
            while done < 3 {
                let Ok(b) = chan.recv() else { break };
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::NetResponse { request, head, .. }) => {
                        send(&report(format!("respuesta {request} estado {} tipo {} cabeceras {}", head.status, head.content_type, head.headers.len())));
                    }
                    Ok(ToRenderer::NetData { request, data, .. }) => {
                        send(&report(format!("datos {request} {}", String::from_utf8_lossy(&data.0))));
                    }
                    Ok(ToRenderer::NetEnd { request, error, .. }) => {
                        done += 1;
                        send(&report(format!("fin {request} {error:?}")));
                    }
                    _ => {}
                }
            }
            send(&report("terminado".into()));
        }
        // Tres paginas en este renderer. Cuatro peticiones que el servidor no contesta ocupan los
        // hilos de red; despues, pedir y cancelar sin parar en dos paginas y una peticion en la
        // tercera. Cuando el navegador lo pide, una mas en esta.
        "pedir_y_cancelar" => {
            let mut docs = vec![(page, doc)];
            while docs.len() < 3 {
                let Ok(b) = chan.recv() else { std::process::exit(7) };
                if let Ok(ToRenderer::LoadDocument { page, doc, .. }) = ToRenderer::decode(&b) {
                    docs.push((page, doc));
                }
            }
            let held = format!("{url}colgada");
            let get = |(page, doc): (u32, u64), request: u32| {
                send(&fetch(page, doc, request, &held, vec![]));
            };
            // Una pagina no pasa de la mitad de los hilos de red: los 4 se ocupan entre dos.
            for i in 1..=2 {
                get(docs[0], i);
                get(docs[1], i);
            }
            for &(page, doc) in &docs[..2] {
                for request in 100..100 + FLOOD {
                    get((page, doc), request);
                    send(&ToBrowser::CancelFetch { page, request });
                }
            }
            get(docs[2], 9);
            // Las respuestas van en orden: la de la tercera pagina es la ultima.
            let mut refused = [0u32; 3];
            while refused[2] == 0 {
                let Ok(b) = chan.recv() else { std::process::exit(7) };
                if let Ok(ToRenderer::NetEnd { page, error: Some(NetErrorCode::TooManyRequests), .. }) = ToRenderer::decode(&b)
                    && let Some(i) = docs.iter().position(|d| d.0 == page)
                {
                    refused[i] += 1;
                }
            }
            send(&report(format!("rechazadas {refused:?}")));
            while let Ok(b) = chan.recv() {
                if matches!(ToRenderer::decode(&b), Ok(ToRenderer::TestEval { .. })) {
                    break;
                }
            }
            get(docs[2], 10);
            while let Ok(b) = chan.recv() {
                if let Ok(ToRenderer::NetEnd { request: 10, error, .. }) = ToRenderer::decode(&b) {
                    send(&report(format!("despues {error:?}")));
                    break;
                }
            }
        }
        // Cuerpos en trozos (`UploadChunk`): sin pedirlos, de otro, sin orden o de mas.
        "trozo_sin_pedir" => {
            send(&chunk(page, 7, 0, 10));
        }
        "trozo_ajeno" => {
            send(&chunk(page + 1000, 7, 0, 10));
        }
        "trozo_fuera_de_orden" | "trozos_de_mas" => {
            send(&upload(page, doc, &url, 1, 100));
            loop {
                let Ok(b) = chan.recv() else { std::process::exit(7) };
                if matches!(ToRenderer::decode(&b), Ok(ToRenderer::UploadCredit { request: 1, .. })) {
                    break;
                }
            }
            // Fuera de su sitio, o mas de lo anunciado.
            let (offset, len) = if scenario == "trozo_fuera_de_orden" { (5, 10) } else { (0, 101) };
            send(&chunk(page, 1, offset, len));
        }
        // Dos cuerpos que no caben a la vez y ninguno se manda: al primero se le corta y el
        // segundo pasa.
        "subida_parada" => {
            send(&upload(page, doc, &url, 1, 10 << 20));
            send(&upload(page, doc, &url, 2, 10 << 20));
            let mut seen = Vec::new();
            while !seen.iter().any(|s: &String| s.starts_with("2:") && s != "2:0") {
                let Ok(b) = chan.recv() else { std::process::exit(7) };
                if let Ok(ToRenderer::UploadCredit { request, bytes, .. }) = ToRenderer::decode(&b) {
                    seen.push(format!("{request}:{bytes}"));
                }
            }
            send(&report(format!("creditos {}", seen.join(" "))));
        }
        _ => {}
    }
    // Todo enviado: si el navegador lo lee sin haberlo expulsado, el escenario no se detecto.
    send(&report("hostil: fin".into()));
    while chan.recv().is_ok() {}
    std::process::exit(0);
}

fn hostile(scenario: &str, extra: Vec<(OsString, OsString)>) -> (Processes, u32, NetContext) {
    hostile_with(scenario, extra, |_| {})
}

fn hostile_with(scenario: &str, extra: Vec<(OsString, OsString)>, tweak: impl FnOnce(&mut HostConfig)) -> (Processes, u32, NetContext) {
    let (port, _) = server();
    let mut env = vec![("RSM_HOSTIL".into(), scenario.into())];
    env.extend(extra);
    let net = net();
    let mut p = processes_with("hostile_child_entry", env, tweak);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    (p, page, net)
}

/// Espera a que el renderer hostil diga que ha arrancado (o a que ya no exista). El tope solo
/// protege contra un cuelgue de la prueba: arrancar no es lo que se comprueba.
fn wait_started(p: &mut Processes, page: u32) -> Vec<PageEvent> {
    let t0 = Instant::now();
    let mut evs = Vec::new();
    while t0.elapsed() < Duration::from_secs(300)
        && !p.console(page).iter().any(|l| l.contains("hostil: listo"))
        && !evs.iter().any(|e| matches!(e, PageEvent::Gone { .. }))
    {
        evs.extend(pump_until(p, Duration::from_millis(100), |e| matches!(e, PageEvent::Gone { .. })));
    }
    println!("renderer hostil arrancado en {:?}", t0.elapsed());
    evs
}

/// Eventos hasta que la pagina desaparezca: como mucho `limit` desde que el renderer arranco.
fn wait_gone(p: &mut Processes, page: u32, limit: Duration) -> Vec<PageEvent> {
    let mut evs = wait_started(p, page);
    if !evs.iter().any(|e| matches!(e, PageEvent::Gone { .. })) {
        evs.extend(pump_until(p, limit, |e| matches!(e, PageEvent::Gone { .. })));
    }
    evs
}

/// Un escenario que debe acabar en expulsion: se espera a que la pagina desaparezca o a que el
/// renderer diga que ya lo envio todo (entonces el navegador lo leyo todo sin expulsarlo). No hay
/// plazo de tiempo real: la inundacion se mide en mensajes por segundo, y con la maquina muy
/// cargada el propio renderer los envia mas despacio y la deteccion tarda mas. El tope solo
/// protege contra un cuelgue de la prueba.
fn wait_killed_or_done(p: &mut Processes, page: u32) -> Vec<PageEvent> {
    let mut evs = wait_started(p, page);
    let t0 = Instant::now();
    let gone = |evs: &[PageEvent]| evs.iter().any(|e| matches!(e, PageEvent::Gone { .. }));
    while !gone(&evs) && t0.elapsed() < Duration::from_secs(300) && !p.console(page).iter().any(|l| l.contains("hostil: fin")) {
        evs.extend(pump_until(p, Duration::from_millis(100), |e| matches!(e, PageEvent::Gone { .. })));
    }
    println!("expulsado o terminado {:?} despues de arrancar", t0.elapsed());
    evs
}

fn expect_killed(scenario: &str) -> Vec<String> {
    expect_killed_with(scenario, vec![], |_| {})
}

/// Espera a que el navegador mate al renderer (ver `wait_killed_or_done`).
fn expect_killed_with(scenario: &str, extra: Vec<(OsString, OsString)>, tweak: impl FnOnce(&mut HostConfig)) -> Vec<String> {
    let (mut p, page, _) = hostile_with(scenario, extra, tweak);
    let evs = wait_killed_or_done(&mut p, page);
    let gone = evs.iter().find_map(|e| match e {
        PageEvent::Gone { page: x, reason } if *x == page => Some(reason.clone()),
        _ => None,
    });
    assert!(matches!(gone, Some(GoneReason::Killed(_))), "{scenario}: {gone:?}");
    assert_eq!(p.process_count(), 0);
    p.violations.clone()
}

#[test]
fn hostile_upload_chunks_are_killed() {
    for (scenario, why) in
        [("trozo_sin_pedir", "no se pidio"), ("trozo_ajeno", "ajena"), ("trozo_fuera_de_orden", "fuera de orden"), ("trozos_de_mas", "o de mas")]
    {
        let v = expect_killed(scenario);
        assert!(v[0].contains(why), "{scenario}: {v:?}");
    }
}

/// Quien aparta sitio para un cuerpo y no lo manda no deja fuera a los que esperan.
#[test]
fn a_stalled_upload_gives_way_to_a_waiting_one() {
    let (mut p, page, _) = hostile_with("subida_parada", vec![], |c| {
        c.upload_budget = 24 << 20;
        c.upload_stall = Duration::from_secs(1);
    });
    wait_started(&mut p, page);
    // El tope solo corta un cuelgue.
    let end = Instant::now() + Duration::from_secs(300);
    while Instant::now() < end && !p.console(page).iter().any(|l| l.contains("creditos")) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    let joined = p.console(page).join("\n");
    assert!(joined.contains("creditos 1:4194304 1:0 2:4194304"), "{joined}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
}

#[test]
fn hostile_invalid_messages_are_killed() {
    let v = expect_killed("basura");
    assert!(v[0].contains("mensaje invalido"), "{v:?}");
    let v = expect_killed("sin_hello");
    assert!(v[0].contains("Hello"), "{v:?}");
    let v = expect_killed("pagina_ajena");
    assert!(v[0].contains("ajena"), "{v:?}");
    let v = expect_killed("doc_futuro");
    assert!(v[0].contains("documento"), "{v:?}");
    let v = expect_killed("video_resuelto");
    assert!(v[0].contains("video ya resuelta"), "{v:?}");
    let v = expect_killed("video_pixeles_resuelto");
    assert!(v[0].contains("video ya resuelta"), "{v:?}");
    let v = expect_killed("video_fuera_de_contexto");
    assert!(v[0].contains("fuera de su contexto"), "{v:?}");
    let v = expect_killed("orden_en_contexto_de_video");
    assert!(v[0].contains("fuera de su contexto"), "{v:?}");
}

/// Un renderer honrado que pide fotogramas de video mientras el proceso de GPU arranca (o se
/// relanza) recibe respuesta y no se le expulsa: lo que espera se guarda sin resolver.
#[test]
fn video_requests_wait_for_the_gpu_without_killing_the_renderer() {
    let (mut p, page, _) = hostile("video_con_gpu_arrancando", vec![]);
    // El plazo solo corta un cuelgue: lo que espera se contesta cuando el proceso de GPU acaba de
    // arrancar, que con el equipo cargado puede pasar de 40 s (el navegador ya no corta a los 15).
    let end = Instant::now() + Duration::from_secs(300);
    while Instant::now() < end && !p.console(page).iter().any(|l| l.contains("terminado")) {
        pump_until(&mut p, Duration::from_millis(300), |_| false);
    }
    let joined = p.console(page).join("\n");
    println!("{joined}");
    assert!(joined.contains("terminado"), "{joined}");
    // Las tres contestan: disponibilidad, textura (sin video: NoPixels) y lectura (NoPixels).
    assert!(joined.contains("respuestas 0:1 1:1 4294967295:1"), "{joined}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
}

/// Toda orden de WebGL recibe respuesta: sin sondeo previo con el proceso de GPU sin lanzar (se
/// lanza), de una pagina cerrada y de un documento retirado (contexto perdido). Sin respuesta, el
/// renderer se quedaria esperando para siempre.
#[test]
fn every_gl_message_gets_an_answer() {
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "gl_sin_respuesta".into())]);
    let (first, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    // La primera respuesta llega con el proceso de GPU ya lanzado (o sin el, si no hay GPU).
    let end = Instant::now() + Duration::from_secs(240);
    while Instant::now() < end && !p.gpu_incognito.running() && p.gpu_incognito.webgl_available() {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    // Mismo sitio: misma clave de proceso, el mismo renderer.
    let (second, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/otra"));
    p.close_page(first);
    let end = Instant::now() + Duration::from_secs(240);
    while Instant::now() < end && !p.console(second).iter().any(|l| l.contains("terminado")) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    let joined = p.console(second).join("\n");
    println!("{joined}");
    // La primera la contesta el proceso de GPU recien lanzado (sin GPU, contexto perdido); las de
    // la pagina cerrada y el documento retirado, el navegador.
    let first = if p.gpu_incognito.webgl_available() { "bien" } else { "perdido" };
    assert!(joined.contains(&format!("respuestas {first} perdido perdido")), "{joined}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(second);
}

/// Un renderer que manda ordenes de WebGL vacias (que para el proceso de GPU son el cierre del
/// contexto, sin respuesta) recibe contexto perdido, y el proceso de GPU no se queda debiendo una
/// respuesta que nunca dara: no se le expulsa y el contexto siguiente funciona.
#[test]
fn empty_gl_orders_do_not_kill_the_gpu() {
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "gl_vacio".into())]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    let end = Instant::now() + Duration::from_secs(240);
    while Instant::now() < end && !p.console(page).iter().any(|l| l.contains("terminado")) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    let joined = p.console(page).join("\n");
    println!("{joined} {:?}", p.gpu_incognito.crash_log());
    if !p.gpu_incognito.webgl_available() {
        omitida("sin GPU");
        return;
    }
    // Si el proceso debiera la respuesta de la orden vacia, la del contexto 2 (que llega detras)
    // lo delataria: se le expulsaria y el contexto 2 saldria perdido.
    assert!(joined.contains("respuestas bien perdido bien"), "{joined}");
    assert!(p.gpu_incognito.crash_log().is_empty(), "{:?}", p.gpu_incognito.crash_log());
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
}

/// Un renderer que no cierra sus salidas de Web Audio no las conserva: el navegador las cierra al
/// congelar la pagina (cache de ida y vuelta: alli no hay indicador de sonido ni silencio de
/// pestana) y al cambiar de documento.
#[test]
fn audio_outputs_do_not_outlive_freezing_or_navigation() {
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "audio_sin_cerrar".into())]);
    let url = format!("http://127.0.0.1:{port}/");
    let (page, _) = load(&mut p, &net, &url);
    let wait = |p: &mut Processes, n: usize| {
        let end = Instant::now() + Duration::from_secs(30);
        while p.media.audio_outputs(page) != n && Instant::now() < end {
            pump_until(p, Duration::from_millis(50), |_| false);
        }
        assert_eq!(p.media.audio_outputs(page), n);
    };
    wait(&mut p, 1);
    p.freeze(page);
    assert_eq!(p.media.audio_outputs(page), 0, "al congelar");
    let evs = pump_until(&mut p, Duration::from_secs(30), |e| matches!(e, PageEvent::Frozen { .. }));
    assert!(evs.iter().any(|e| matches!(e, PageEvent::Frozen { ok: true, .. })));
    assert_eq!(p.media.audio_outputs(page), 0, "tras congelarse");
    p.thaw(page);
    wait(&mut p, 1);
    // Otro documento: la del anterior se cierra aunque el renderer no lo pida.
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let doc = p.load_document(page, &head, String::new(), 2).unwrap();
    assert_eq!(p.media.audio_outputs(page), 0, "al cambiar de documento");
    p.document_data(page, doc, &body);
    wait(&mut p, 1);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
    assert_eq!(p.media.audio_outputs(page), 0);
}

/// Un marco nuevo (el renderer de la pagina lo pide) en el `frame` 7.
fn frame_navigate(page: u32, doc: u64) -> ToBrowser {
    ToBrowser::FrameNavigate {
        page,
        doc,
        frame: 7,
        url: "about:blank".into(),
        srcdoc: None,
        name: String::new(),
        sandbox: 0,
        referrer_policy: ReferrerPolicy::Default,
        replace: true,
        look: Default::default(),
        allow: String::new(),
        allowfullscreen: false,
    }
}

/// Un renderer que no contesta a la orden de congelarse no abre medios ni marcos mientras tanto
/// (sin expulsarlo: uno legitimo pudo enviarlo antes de recibirla), y la pagina no se congela.
#[test]
fn a_page_that_never_answers_freeze_opens_nothing() {
    let (port, _) = server();
    let net = net();
    let cfg = |c: &mut HostConfig| c.freeze_timeout = Duration::from_millis(500);
    let mut p = processes_with("hostile_child_entry", vec![("RSM_HOSTIL".into(), "sin_contestar".into())], cfg);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    p.freeze(page);
    let evs = pump_until(&mut p, Duration::from_secs(30), |e| matches!(e, PageEvent::Frozen { .. }));
    assert!(evs.iter().any(|e| matches!(e, PageEvent::Frozen { ok: false, page: pg } if *pg == page)), "{evs:?}");
    assert_eq!(p.media.audio_outputs(page), 0);
    assert!(!p.has_frames(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Descongelada antes de que llegue la respuesta: la respuesta no la deja congelada, y lo que
/// abra despues vale.
#[test]
fn thawing_with_the_answer_in_flight_leaves_the_page_normal() {
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "descongelar_en_vuelo".into())]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    p.freeze(page);
    p.thaw(page);
    let end = Instant::now() + Duration::from_secs(30);
    while p.media.audio_outputs(page) != 1 && Instant::now() < end {
        pump_until(&mut p, Duration::from_millis(50), |_| false);
    }
    assert_eq!(p.media.audio_outputs(page), 1);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Una pagina congelada (confirmado por su renderer) que abre medios (aunque no los ponga a
/// sonar), los pone a sonar o crea marcos es de un renderer comprometido: sonaria en la cache,
/// sin indicador ni silencio de pestana.
#[test]
fn media_on_a_frozen_page_is_a_violation() {
    let (port, _) = server();
    let net = net();
    for scenario in ["audio_tras_congelar", "mse_tras_congelar", "play_tras_congelar", "audio_sin_play", "mse_sin_play", "marco_tras_congelar"] {
        let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), scenario.into())]);
        let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
        p.freeze(page);
        let evs = pump_until(&mut p, Duration::from_secs(30), |e| matches!(e, PageEvent::Frozen { .. }));
        assert!(evs.iter().any(|e| matches!(e, PageEvent::Frozen { ok: true, .. })), "{scenario}");
        let end = Instant::now() + Duration::from_secs(30);
        while p.violations.is_empty() && Instant::now() < end {
            pump_until(&mut p, Duration::from_millis(50), |_| false);
        }
        let what = if scenario.starts_with("marco") { "marcos" } else { "medios" };
        assert_eq!(p.violations, [format!("{what} en la pagina congelada {page}")], "{scenario}");
        assert_eq!(p.media.audio_outputs(page), 0, "{scenario}");
    }
}

/// Una URL `javascript:` que llegue al navegador como navegacion es de un renderer comprometido:
/// no sale ninguna, ni a la pestana ni a otra ventana.
#[test]
fn javascript_urls_never_become_navigations() {
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "javascript".into())]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    // La ultima que manda es una normal: al llegar, las anteriores ya estan decididas.
    let evs = pump_until(&mut p, Duration::from_secs(30), |e| matches!(e, PageEvent::Navigate { .. }));
    let asked: Vec<String> = evs
        .iter()
        .filter(|e| matches!(e, PageEvent::Navigate { .. } | PageEvent::Window { .. } | PageEvent::PopupBlocked { .. }))
        .map(|e| format!("{e:?}"))
        .collect();
    assert!(asked.len() == 1 && asked[0].contains("/centinela"), "{asked:?}");
    // Llegaron y se rechazaron, no se perdieron por mal formadas.
    assert_eq!(p.console(page).iter().filter(|l| l.ends_with(": javascript")).count(), 2, "{:?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Dos paginas con salidas del mismo numero: cerrar la de una no toca la de la otra.
#[test]
fn audio_outputs_are_per_page() {
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "audio_sin_cerrar".into())]);
    let url = format!("http://127.0.0.1:{port}/");
    let (first, _) = load(&mut p, &net, &url);
    let end = Instant::now() + Duration::from_secs(30);
    while p.media.audio_outputs(first) != 1 && Instant::now() < end {
        pump_until(&mut p, Duration::from_millis(50), |_| false);
    }
    assert_eq!(p.media.audio_outputs(first), 1);
    let (second, _) = load(&mut p, &net, &url);
    let end = Instant::now() + Duration::from_secs(30);
    while (p.media.audio_outputs(second) != 1 || p.media.audio_outputs(first) != 0) && Instant::now() < end {
        pump_until(&mut p, Duration::from_millis(50), |_| false);
    }
    assert_eq!((p.media.audio_outputs(first), p.media.audio_outputs(second)), (0, 1));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Las ultimas escrituras de un documento retirado (las de sus oyentes de `pagehide` y `unload`)
/// se aplican con su origen, no con el del documento nuevo; solo escrituras, solo de su
/// renderer y solo hasta el primer mensaje del nuevo. Otro renderer que intenta usar esa
/// ventana es expulsado sin escribir nada.
#[test]
fn retired_document_writes_with_its_own_origin() {
    let (port1, log1) = server();
    let (port2, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "retirado".into())]);
    let (page, old) = load(&mut p, &net, &format!("http://127.0.0.1:{port1}/"));
    // Mismo sitio (y proceso), otro origen: la misma pagina recibe el documento nuevo.
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&format!("http://127.0.0.1:{port2}/")).unwrap())).collect().unwrap();
    let new = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, new, &body));
    p.document_end(page, new, None);
    let stored = |origin: &str, key: &str| {
        let r = net.storage.apply("http://127.0.0.1", origin, &rsm_protocol::StorageOp::Get { key: key.into() });
        matches!(r, rsm_protocol::StorageResult::Value { value: Some(_) })
    };
    let (o1, o2) = (format!("http://127.0.0.1:{port1}"), format!("http://127.0.0.1:{port2}"));
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !stored(&o1, "viejo") {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    assert!(stored(&o1, "viejo"), "escritura del retirado con su origen");
    assert!(!stored(&o2, "viejo"), "nunca con el del nuevo");
    let cookie = |name: &str| net.client.cookies().all().iter().any(|c| c.name == name);
    assert!(cookie("viejo"));
    // Sus peticiones con `keepalive`: 16 como mucho por documento (y como mucho 4 en vuelo a la vez
    // por renderer, asi que cuantas salen depende de lo que tarde el servidor), sin la de mas de
    // 64 KiB ni la no marcada, y con lo que el navegador sabia del documento retirado (su URL como
    // referente).
    let asked =
        |prefix: &str| log1.lock().unwrap().iter().filter(|l| l.split_whitespace().nth(1).is_some_and(|p| p.starts_with(prefix))).cloned().collect::<Vec<_>>();
    // Se espera a la primera (cada peticion va en su hilo y llegan en cualquier orden: con el equipo
    // cargado, al llegar otra la primera aun podia no haber salido).
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && asked("/ka-1").is_empty() {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    pump_until(&mut p, Duration::from_millis(500), |_| false);
    let ka = asked("/ka-");
    assert!((1..=16).contains(&ka.len()), "{ka:?}");
    assert!(ka.iter().any(|l| l.starts_with("POST /ka-1 ")), "{ka:?}");
    let referer = format!("referer: http://127.0.0.1:{port1}/");
    assert!(ka.iter().all(|l| l.to_ascii_lowercase().contains(&referer)), "{ka:?}");
    assert!(asked("/sin-marca").is_empty() && asked("/grande").is_empty());
    // Otro renderer (otra clave de proceso) intenta escribir en nombre del documento retirado.
    let key = SiteKey { site: "http://intruso.test".into(), incognito: true, within: None, isolated: false, sandboxed: false };
    let intruder = p.create_page(PageOptions { key, net: net.clone(), width: 64, height: 64, scale: 1.0, zoom: 1.0, visible: false }).unwrap();
    let url = format!("http://127.0.0.1:{port1}/?pagina={page}&doc={old}");
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let d = p.load_document(intruder, &head, String::new(), 1).unwrap();
    assert!(p.document_data(intruder, d, &body));
    let evs = pump_until(&mut p, Duration::from_secs(20), |e| matches!(e, PageEvent::Gone { page: x, .. } if *x == intruder));
    assert!(evs.iter().any(|e| matches!(e, PageEvent::Gone { page: x, reason: GoneReason::Killed(_) } if *x == intruder)), "{evs:?}");
    assert!(p.violations.iter().any(|v| v.contains("otro renderer")), "{:?}", p.violations);
    assert!(!cookie("intruso") && !stored(&o1, "intruso") && !stored(&o2, "intruso"));
    assert!(p.has_page(page));
    // El primer mensaje del documento nuevo cierra la ventana del retirado.
    p.set_zoom(page, 1.5);
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !p.console(page).iter().any(|l| l.contains("terminado")) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    assert!(p.console(page).iter().any(|l| l.contains("terminado")), "{:?}", p.console(page));
    // Ninguna respuesta de esas peticiones llega al renderer.
    assert!(p.console(page).iter().any(|l| l.contains("respuestas 0 terminado")), "{:?}", p.console(page));
    assert!(cookie("nuevo"));
    assert!(!cookie("tarde") && !stored(&o1, "tarde"));
    // Ni red ni lecturas para el retirado.
    assert!(!log1.lock().unwrap().iter().any(|l| l.contains("/retirado")), "{:?}", log1.lock().unwrap());
    assert_eq!(p.violations.len(), 1, "{:?}", p.violations);
    p.close_page(page);
}

/// Al cerrar una pagina su renderer corre los oyentes de salida: lo que su documento retirado
/// puede mandar (escrituras y `keepalive`) llega con su contexto aunque la pagina ya no exista;
/// lo demas (lecturas, red normal, consola) se ignora, y otro renderer que escribe en su nombre
/// es expulsado. El renderer, sin paginas, termina despues.
#[test]
fn closed_page_sends_only_what_a_retired_document_may() {
    let (port, log) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "cerrada".into())]);
    let (page, doc) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    // Arrancado ya: con el equipo cargado, un renderer aun arrancando no llegaba a ver el cierre
    // antes de que acabe su plazo (el de un renderer colgado) y no mandaba nada.
    wait_started(&mut p, page);
    p.close_page(page);
    assert_eq!(p.process_count(), 0);
    let asked = |path: &str| log.lock().unwrap().iter().any(|l| l.split_whitespace().nth(1) == Some(path));
    let cookie = |name: &str| net.client.cookies().all().iter().any(|c| c.name == name);
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !(asked("/ka-cerrada") && cookie("cerrada")) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    assert!(cookie("cerrada"), "no llego la cookie (el keepalive: {})", asked("/ka-cerrada"));
    assert!(asked("/ka-cerrada"), "llego la cookie pero no el keepalive");
    let origin = format!("http://127.0.0.1:{port}");
    let r = net.storage.apply("http://127.0.0.1", &origin, &rsm_protocol::StorageOp::Get { key: "cerrada".into() });
    assert!(matches!(r, rsm_protocol::StorageResult::Value { value: Some(_) }), "{r:?}");
    assert!(!asked("/no-cerrada"));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    // Otro renderer escribe en nombre de la pagina cerrada.
    let key = SiteKey { site: "http://intruso.test".into(), incognito: true, within: None, isolated: false, sandboxed: false };
    let intruder = p.create_page(PageOptions { key, net: net.clone(), width: 64, height: 64, scale: 1.0, zoom: 1.0, visible: false }).unwrap();
    let url = format!("http://127.0.0.1:{port}/?pagina={page}&doc={doc}");
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let d = p.load_document(intruder, &head, String::new(), 1).unwrap();
    assert!(p.document_data(intruder, d, &body));
    let evs = pump_until(&mut p, Duration::from_secs(20), |e| matches!(e, PageEvent::Gone { page: x, .. } if *x == intruder));
    assert!(evs.iter().any(|e| matches!(e, PageEvent::Gone { page: x, reason: GoneReason::Killed(_) } if *x == intruder)), "{evs:?}");
    assert!(p.violations.iter().any(|v| v.contains("ajena")), "{:?}", p.violations);
    assert!(!cookie("intruso"));
}

/// Lo que manda una pagina cerrada llega aunque tarde en atenderse: un equipo cargado, con el
/// renderer o el navegador sin turno, no se lo lleva mientras el renderer no se de por perdido.
#[test]
fn a_closed_page_still_writes_after_a_long_stall() {
    let (port, log) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "cerrada".into())]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    wait_started(&mut p, page);
    p.close_page(page);
    // El paron es la prueba: nadie atiende los mensajes durante mas de 10 s.
    std::thread::sleep(Duration::from_secs(12));
    let asked = |path: &str| log.lock().unwrap().iter().any(|l| l.split_whitespace().nth(1) == Some(path));
    let cookie = |name: &str| net.client.cookies().all().iter().any(|c| c.name == name);
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !(asked("/ka-cerrada") && cookie("cerrada")) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    assert!(cookie("cerrada"), "no llego la cookie (el keepalive: {})", asked("/ka-cerrada"));
    assert!(asked("/ka-cerrada"), "llego la cookie pero no el keepalive");
}

/// Al cerrar la ultima ventana de incognito (cierra sus paginas y en seguida el perfil, en ese
/// orden): lo que sus oyentes de salida envian despues no sale (ni `keepalive` ni escrituras), y
/// sus renderers en retirada terminan ya, asi que una sesion nueva de incognito no reutiliza su
/// proceso.
#[test]
fn closing_incognito_forgets_its_closed_pages_and_renderers() {
    let (port, log) = server();
    let net = net();
    assert!(net.incognito);
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "cerrada".into())]);
    let url = format!("http://127.0.0.1:{port}/");
    let (page, _) = load(&mut p, &net, &url);
    let old: Vec<u32> = p.memory_report().iter().map(|r| r.pid).collect();
    assert_eq!(old.len(), 1);
    p.close_page(page);
    p.close_profile_requests(true);
    assert!(p.memory_report().is_empty(), "renderer en retirada: {:?}", p.memory_report().iter().map(|r| r.pid).collect::<Vec<_>>());
    pump_until(&mut p, Duration::from_millis(500), |_| false);
    let asked = |path: &str| log.lock().unwrap().iter().any(|l| l.split_whitespace().nth(1) == Some(path));
    assert!(!asked("/ka-cerrada"));
    assert!(!net.client.cookies().all().iter().any(|c| c.name == "cerrada"));
    // Otra sesion de incognito, mismo sitio: otro proceso.
    let (page2, _) = load(&mut p, &net, &url);
    let new: Vec<u32> = p.memory_report().iter().map(|r| r.pid).collect();
    assert!(new.len() == 1 && new != old, "{old:?} {new:?}");
    p.close_page(page2);
}

/// Borrar los datos del perfil olvida tambien lo que sus paginas cerradas aun podian enviar: lo
/// que llega despues (escrituras y `keepalive`) no sale.
#[test]
fn clearing_data_forgets_what_closed_pages_could_send() {
    let (port, log) = server();
    let net = net();
    let env = vec![("RSM_HOSTIL".into(), "cerrada".into()), ("RSM_CERRADA_FIN".into(), "1".into())];
    let mut p = processes("hostile_child_entry", env);
    let url = format!("http://127.0.0.1:{port}/");
    let (page, _) = load(&mut p, &net, &url);
    // Otra pagina (sin documento) en el mismo renderer: no se queda sin paginas, asi que no se
    // retira ni se termina por tiempo, y todo lo que envia llega al navegador por lenta que vaya
    // la maquina (NORMAS, regla 9).
    let key = SiteKey::for_url(&Url::parse(&url).unwrap(), true);
    let keep = p.create_page(PageOptions { key, net: net.clone(), width: 64, height: 64, scale: 1.0, zoom: 1.0, visible: false }).unwrap();
    assert_eq!(p.memory_report().len(), 1, "las dos paginas en el mismo renderer");
    p.close_page(page);
    p.forget_retired(true);
    // Hasta que el navegador atienda el titulo de la otra pagina, lo ultimo que envia el renderer.
    // El plazo solo evita que la prueba cuelgue si algo se rompe.
    let evs = pump_until(&mut p, Duration::from_secs(300), |e| matches!(e, PageEvent::Title { page: x, .. } if *x == keep));
    assert!(evs.iter().any(|e| matches!(e, PageEvent::Title { page: x, .. } if *x == keep)), "{evs:?}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    // El servidor no contesta a `/ka-cerrada`: si hubiera salido, seguiria en vuelo.
    assert_eq!(p.keepalive_in_flight(), 0, "salio el keepalive de la pagina cerrada");
    assert!(!log.lock().unwrap().iter().any(|l| l.split_whitespace().nth(1) == Some("/ka-cerrada")));
    assert!(!net.client.cookies().all().iter().any(|c| c.name == "cerrada"));
}

/// Lo que un documento pidio con `keepalive` mientras vivia llega aunque el navegador pase al
/// siguiente antes de atenderlo (la baliza de `beforeunload`, que se envia sin esperar a la
/// pagina) o antes de que termine (una peticion ya en curso).
#[test]
fn keepalive_of_a_live_document_survives_the_next_one() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Arc::new(Mutex::new(held));
    let log2 = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let (log, held) = (log2.clone(), held.clone());
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let path = String::from_utf8_lossy(&buf).split_whitespace().nth(1).unwrap_or("/").to_string();
                log.lock().unwrap().push(path.clone());
                let (status, body) = match path.as_str() {
                    // El titulo, en otra tarea: para entonces el navegador ya sabe de los oyentes.
                    "/" => (
                        "200 OK\r\nContent-Type: text/html",
                        "<!DOCTYPE html><title>cargando</title><script>fetch('/retenida', { keepalive: true });
                        addEventListener('beforeunload', () => navigator.sendBeacon('/salida', 'x'));
                        setTimeout(() => document.title = 'lista', 0);</script>",
                    ),
                    // No contesta hasta que la prueba ha cambiado de documento; despues redirige:
                    // si la peticion se corto, el destino no se pide nunca.
                    "/retenida" => {
                        let _ = held.lock().unwrap().recv();
                        ("302 Found\r\nLocation: /seguida", "")
                    }
                    "/otra" => ("200 OK\r\nContent-Type: text/html", "<!DOCTYPE html><title>otra</title>"),
                    _ => ("200 OK\r\nContent-Type: text/plain", ""),
                };
                let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = s.write_all(head.as_bytes());
            });
        }
    });
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let base = format!("http://127.0.0.1:{port}");
    let (page, _) = load(&mut p, &net, &format!("{base}/"));
    let asked = |path: &str| log.lock().unwrap().iter().any(|l| l == path);
    let wait = |p: &mut Processes, done: &dyn Fn() -> bool| {
        // El plazo solo evita que la prueba cuelgue si algo se rompe.
        let end = Instant::now() + Duration::from_secs(120);
        while Instant::now() < end && !done() {
            pump_until(p, Duration::from_millis(50), |_| false);
        }
        done()
    };
    let title = |e: &PageEvent| matches!(e, PageEvent::Title { title, .. } if title == "lista");
    assert!(pump_until(&mut p, Duration::from_secs(120), title).iter().any(title));
    assert!(wait(&mut p, &|| asked("/retenida")));
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&format!("{base}/otra")).unwrap())).collect().unwrap();
    // Sin activacion no se espera al renderer: el navegador pasa al documento nuevo sin haber
    // leido nada de lo que sus oyentes envian.
    assert!(!p.before_unload(page));
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);
    release.send(()).unwrap();
    assert!(wait(&mut p, &|| asked("/salida") && asked("/seguida")), "{:?}", log.lock().unwrap());
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un renderer hostil repite el numero de una peticion cuyo documento se fue: cada una sigue
/// siendo la suya (ni los topes ni el cortarlas se confunden), y de las que siguen no le llega
/// nada, ni la cabecera ni el resto de un cuerpo empezado.
#[test]
fn reused_request_numbers_do_not_mix_surviving_and_new_fetches() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    // Lo pedido, y lo que la prueba ya deja contestar.
    let gate = Arc::new(Mutex::new((Vec::<String>::new(), Vec::<String>::new())));
    let gate2 = gate.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let gate = gate2.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let path = String::from_utf8_lossy(&buf).split_whitespace().nth(1).unwrap_or("/").trim_start_matches('/').to_string();
                let body = match path.as_str() {
                    "" => "",
                    p if p.starts_with("viejo") => "viejo-a viejo-b",
                    _ => "nuevo",
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                // `viejo3` manda la cabecera y la mitad del cuerpo sin esperar.
                let early = if path == "viejo3" { head.len() + 8 } else { 0 };
                let all = head + body;
                let _ = s.write_all(&all.as_bytes()[..early]);
                gate.lock().unwrap().0.push(path.clone());
                while !path.is_empty() && !gate.lock().unwrap().1.contains(&path) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                let _ = s.write_all(&all.as_bytes()[early..]);
            });
        }
    });
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "reuso".into())]);
    let url = format!("http://127.0.0.1:{port}/");
    // El documento: sin cuerpo (la ruta vacia).
    let (page, _) = load(&mut p, &net, &url);
    // El plazo solo evita que la prueba cuelgue si algo se rompe.
    let wait = |p: &mut Processes, what: &str, done: &dyn Fn(&Processes) -> bool| {
        let end = Instant::now() + Duration::from_secs(120);
        while Instant::now() < end && !done(p) {
            pump_until(p, Duration::from_millis(20), |_| false);
        }
        assert!(done(p), "{what}: {} en vuelo, {} del documento, consola {:?}", p.keepalive_in_flight(), p.page_fetches(page), p.console(page));
    };
    let asked = |path: &str| gate.lock().unwrap().0.iter().any(|x| x == path);
    let release = |path: &str| gate.lock().unwrap().1.push(path.into());
    wait(&mut p, "empezada", &|p| p.console(page).iter().any(|l| l.contains("empezada")) && asked("viejo1") && asked("viejo2"));
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    let state = |p: &Processes| (p.keepalive_in_flight(), p.page_fetches(page));
    wait(&mut p, "nuevas", &|p| state(p) == (3, 2) && asked("nuevo1") && asked("nuevo2"));
    // Termina una nueva: la vieja de su mismo numero sigue ocupando su sitio.
    release("nuevo1");
    wait(&mut p, "fin de la nueva 1", &|p| p.page_fetches(page) == 1);
    assert_eq!(state(&p), (3, 1));
    // Termina una vieja: la nueva de su mismo numero sigue siendo del documento.
    release("viejo2");
    wait(&mut p, "fin de la vieja 2", &|p| p.keepalive_in_flight() == 2);
    assert_eq!(state(&p), (2, 1));
    for path in ["viejo1", "viejo3", "nuevo2"] {
        release(path);
    }
    wait(&mut p, "todas", &|p| state(p) == (0, 0));
    // Terminadas, todo lo que iban a enviar va delante de esto.
    p.set_zoom(page, 1.5);
    wait(&mut p, "consola", &|p| p.console(page).iter().any(|l| l.contains("tarde:")));
    assert!(p.console(page).iter().any(|l| l.ends_with("tarde: []")), "{:?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// `beforeunload`: la activacion la decide el navegador. Un renderer que siempre pide confirmar
/// no consigue la pregunta sin entrada del usuario en su documento; con ella si, una por cada
/// intento, y lo que contesta en nombre de otro documento no cuenta.
#[test]
fn before_unload_needs_activation_the_browser_saw() {
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "salida".into())]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    // Hasta que el navegador sepa de sus oyentes (el aviso va detras). No vale el «hostil: listo»
    // del arranque, que va antes: con el equipo cargado, la prueba seguia sin ellos.
    let ready = |p: &Processes| p.console(page).iter().any(|l| l.contains("oyentes de salida"));
    let end = Instant::now() + Duration::from_secs(300);
    while Instant::now() < end && !ready(&p) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    assert!(ready(&p), "{:?}", p.console(page));
    // Sin entrada: ni se espera.
    assert!(!p.before_unload(page));
    // Con entrada en su documento: se espera y se pregunta.
    p.input(page, InputEvent::MouseDown { button: rsm_protocol::MouseButton::Left, x: 5, y: 5, clicks: 1, mods: Default::default() });
    for _ in 0..2 {
        assert!(p.before_unload(page));
        let evs = pump_until(&mut p, Duration::from_secs(20), |e| matches!(e, PageEvent::BeforeUnload { .. }));
        let asked: Vec<bool> =
            evs.iter().filter_map(|e| if let PageEvent::BeforeUnload { page: x, ask, .. } = e { (*x == page).then_some(*ask) } else { None }).collect();
        assert_eq!(asked, [true]);
    }
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
}

/// CSP `connect-src` en el navegador: ni una redireccion abierta del propio origen (en `no-cors`,
/// como baliza o desde un documento retirado) ni una peticion directa de un renderer que no
/// manda sus listas llegan a un destino que la politica niega; el renderer sabe solo el origen.
#[test]
fn connect_src_blocks_redirects_before_connecting() {
    let (target, target_log) = server();
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "csp_redir".into()), ("RSM_PUERTO2".into(), target.to_string().into())]);
    let url = format!("http://127.0.0.1:{port}/csp");
    let (page, _) = load(&mut p, &net, &url);
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !p.console(page).iter().any(|l| l.contains("listas")) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    // Navega (el mismo sitio): la ultima peticion sale del documento retirado.
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap())).collect().unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !p.console(page).iter().any(|l| l.contains("negadas")) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    pump_until(&mut p, Duration::from_secs(1), |_| false);
    let said = p.console(page).join("\n");
    // Las tres redirecciones con respuesta avisan con el origen negado (sin camino); la directa la
    // corta el navegador sin llegar a pedirla.
    let origin = format!("http://127.0.0.1:{target}");
    assert!(said.contains(&format!("negadas 1:{origin},2:{origin},3:{origin} fin 4")), "{said}");
    assert!(target_log.lock().unwrap().is_empty(), "el destino negado recibio: {:?}", target_log.lock().unwrap());
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
}

/// CSP de los workers en el navegador: lo que pide un worker de red se juzga con la CSP de la
/// respuesta de su script principal (que el navegador recibio), tanto si niega lo que el
/// documento permite como al reves. Un worker de otro origen, uno que no existe o el documento
/// se juzgan con la del documento: un renderer no se libra de ella cambiando el worker.
#[test]
fn workers_have_their_own_csp_in_the_browser() {
    let (target, target_log) = server();
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "csp_workers".into()), ("RSM_PUERTO2".into(), target.to_string().into())]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/csp"));
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !p.console(page).iter().any(|l| l.contains("workers")) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    let said = p.console(page).join("\n");
    assert!(said.contains("workers 1:bien 2:bien 3:bien 4:negada 5:bien 6:negada 7:negada 8:negada"), "{said}");
    let asked: Vec<String> = target_log.lock().unwrap().iter().filter_map(|l| l.split_whitespace().nth(1).map(str::to_string)).collect();
    assert_eq!(asked, ["/w-ajeno.js", "/libre"], "{asked:?}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
}

/// CSP de los workers en el navegador: un renderer no registra como CSP de un worker la de una
/// respuesta de otro origen pidiendo su script principal por una redireccion del propio origen,
/// ni en `no-cors` ni en `same-origin`; las peticiones de ese worker siguen la del documento.
#[test]
fn workers_do_not_take_the_csp_of_a_redirect_to_another_origin() {
    let (target, target_log) = server();
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "csp_workers_redir".into()), ("RSM_PUERTO2".into(), target.to_string().into())]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/csp"));
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !p.console(page).iter().any(|l| l.contains("redir ")) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    let said = p.console(page).join("\n");
    assert!(said.contains(" 3:negada 4:negada"), "{said}");
    let asked: Vec<String> = target_log.lock().unwrap().iter().filter_map(|l| l.split_whitespace().nth(1).map(str::to_string)).collect();
    assert!(!asked.iter().any(|a| a.starts_with("/via-")), "{asked:?}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
}

/// `Content-Security-Policy-Report-Only` nunca bloquea en el navegador: ni la peticion directa ni
/// la redireccion a un destino que negaria.
#[test]
fn report_only_csp_never_blocks_in_the_browser() {
    let (target, target_log) = server();
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "csp_ro".into()), ("RSM_PUERTO2".into(), target.to_string().into())]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/csp-ro"));
    let asked = |path: &str| target_log.lock().unwrap().iter().any(|l| l.starts_with(&format!("GET {path} ")));
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !(asked("/ro-salto") && asked("/ro-directa")) {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    assert!(asked("/ro-salto") && asked("/ro-directa"), "{:?}", target_log.lock().unwrap());
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
}

/// `form-action` de la cabecera en el navegador: el envio directo a un destino negado no navega;
/// el que pasa por una redireccion lleva la comprobacion de cada salto. Un POST sin marcar como
/// formulario tambien se comprueba; un GET sin marcar es para el navegador un enlace.
#[test]
fn form_action_in_the_browser() {
    let (target, _) = server();
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "csp_form".into()), ("RSM_PUERTO2".into(), target.to_string().into())]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/csp-form"));
    let mut navs: Vec<Box<rsmium::host::PageNavigation>> = Vec::new();
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !navs.iter().any(|n| n.url.path() == "/enlace") {
        for e in pump_until(&mut p, Duration::from_millis(100), |_| false) {
            if let PageEvent::Navigate { nav, .. } = e {
                navs.push(nav);
            }
        }
    }
    let paths: Vec<String> = navs.iter().map(|n| n.url.path().to_string()).collect();
    assert_eq!(paths, ["/redir", "/enlace"]);
    let salto = navs.iter().find(|n| n.url.path() == "/redir").expect("el envio por la redireccion");
    let check = salto.form_check.clone().expect("con su comprobacion de saltos");
    assert!(!(check.0)(&Url::parse(&format!("http://127.0.0.1:{target}/salto")).unwrap()));
    assert!((check.0)(&Url::parse(&format!("http://127.0.0.1:{port}/otro")).unwrap()));
    assert!(navs.iter().any(|n| n.url.path() == "/enlace" && n.form_check.is_none()), "{paths:?}");
    p.close_page(page);
}

/// La `form-action` de un `<meta>` la juzga tambien el navegador: por ninguna via sale un envio
/// que niega, tampoco a otra ventana (ni como ventana emergente bloqueada), con POST sin marcar,
/// a `javascript:` o contando despues una politica mas laxa.
#[test]
fn form_action_of_a_meta_policy_in_the_browser() {
    let (target, _) = server();
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "meta_form".into()), ("RSM_PUERTO2".into(), target.to_string().into())]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/meta-form"));
    let mut out = Vec::new();
    let end = Instant::now() + Duration::from_secs(20);
    let done = |out: &[String]| out.iter().any(|u| u.ends_with("/fin"));
    while Instant::now() < end && !done(&out) {
        for e in pump_until(&mut p, Duration::from_millis(100), |_| false) {
            match e {
                PageEvent::Navigate { nav, .. } => out.push(nav.url.as_str().to_string()),
                PageEvent::PopupBlocked { url, .. } => out.push(format!("emergente {}", url.as_str())),
                PageEvent::Window { nav: Some(nav), .. } => out.push(format!("ventana {}", nav.url.as_str())),
                _ => {}
            }
        }
    }
    assert_eq!(out, [format!("http://127.0.0.1:{port}/fin")]);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
}

/// Servidor que acepta conexiones y no contesta nunca; cuenta las que tiene abiertas.
fn hanging_server() -> (u16, Arc<Mutex<Vec<std::net::TcpStream>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let held = Arc::new(Mutex::new(Vec::new()));
    let h2 = held.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            h2.lock().unwrap().push(s);
        }
    });
    (port, held)
}

/// Lo que un documento retirado pide con `keepalive` y no cabe en vuelo espera turno en el
/// navegador: acaban saliendo todas, como en Chrome.
#[test]
fn retired_keepalive_that_does_not_fit_waits_its_turn() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let hang = l.local_addr().unwrap().port();
    // Guarda la ruta de cada peticion y la deja sin contestar hasta que la prueba la suelte.
    let seen = Arc::new(Mutex::new((std::collections::BTreeSet::new(), Vec::new())));
    let theirs = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let theirs = theirs.clone();
            std::thread::spawn(move || {
                let mut line = String::new();
                let mut r = std::io::BufReader::new(s);
                if std::io::BufRead::read_line(&mut r, &mut line).is_err() {
                    return;
                }
                let Some(path) = line.split_whitespace().nth(1).map(str::to_string) else { return };
                let mut g = theirs.lock().unwrap();
                g.0.insert(path);
                g.1.push(r.into_inner());
            });
        }
    });
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "retenido".into()), ("RSM_PUERTO2".into(), hang.to_string().into())]);
    let url = format!("http://127.0.0.1:{port}/");
    let (page, _) = load(&mut p, &net, &url);
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);
    // El plazo solo evita que la prueba cuelgue si algo se rompe.
    let end = Instant::now() + Duration::from_secs(120);
    while seen.lock().unwrap().0.len() < 16 && Instant::now() < end {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
        assert!(p.keepalive_in_flight() <= 8, "{}", p.keepalive_in_flight());
        // Cortar las retenidas deja sitio a las que esperan.
        seen.lock().unwrap().1.clear();
    }
    assert_eq!(seen.lock().unwrap().0.len(), 16, "{:?}", seen.lock().unwrap().0);
    p.close_profile_requests(true);
    assert_eq!(p.keepalive_in_flight(), 0);
}

/// Las peticiones con `keepalive` de documentos retirados no acaparan la red del perfil: aunque
/// cada documento pida las suyas a un servidor que no contesta, en vuelo hay pocas, y la
/// navegacion del mismo perfil sigue funcionando. Cerrar la pagina (y con ella su renderer) no
/// las corta, como en Chrome: siguen acotadas hasta su plazo o hasta cerrarse el perfil.
#[test]
fn retired_keepalive_cannot_starve_the_profile() {
    let (hang, held) = hanging_server();
    let (port, _) = server();
    let net = net();
    let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "retenido".into()), ("RSM_PUERTO2".into(), hang.to_string().into())]);
    let url = format!("http://127.0.0.1:{port}/");
    let (page, _) = load(&mut p, &net, &url);
    for _ in 0..6 {
        let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
        let doc = p.load_document(page, &head, String::new(), 1).unwrap();
        assert!(p.document_data(page, doc, &body));
        p.document_end(page, doc, None);
        pump_until(&mut p, Duration::from_millis(300), |_| false);
    }
    // Se espera a la primera (con el equipo cargado tarda en salir) y un rato mas, por si salieran
    // mas de las que caben. El plazo solo protege de un cuelgue.
    let end = Instant::now() + Duration::from_secs(60);
    while p.keepalive_in_flight() == 0 && Instant::now() < end {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    pump_until(&mut p, Duration::from_secs(1), |_| false);
    let in_flight = p.keepalive_in_flight();
    assert!((1..=8).contains(&in_flight), "en vuelo: {in_flight}");
    assert!(held.lock().unwrap().len() <= 8, "conexiones retenidas: {}", held.lock().unwrap().len());
    // Otra navegacion del mismo perfil sale y termina.
    let t = Instant::now();
    let (head, _, _) = net.client.fetch(Request::navigate(Url::parse(&format!("{url}dato.txt")).unwrap())).collect().unwrap();
    assert_eq!(head.status, 200);
    // No ha esperado a que venzan las retenidas: siguen en vuelo. El tope solo protege de un
    // cuelgue.
    assert!(p.keepalive_in_flight() >= 1, "la navegacion espero a las retenidas ({:?})", t.elapsed());
    assert!(t.elapsed() < Duration::from_secs(60), "{:?}", t.elapsed());
    p.close_page(page);
    let end = Instant::now() + Duration::from_secs(60);
    while p.process_count() != 0 && Instant::now() < end {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    assert_eq!(p.process_count(), 0);
    let left = p.keepalive_in_flight();
    assert!((1..=8).contains(&left), "en vuelo: {left}");
    p.close_profile_requests(true);
    assert_eq!(p.keepalive_in_flight(), 0);
}

/// Plazos cortos para lo que se vigila tras una pulsacion.
fn quick_input(c: &mut HostConfig) {
    c.input_hang_timeout = Duration::from_secs(1);
    c.hang_probe_timeout = Duration::from_millis(500);
}

fn typed(text: &str) -> InputEvent {
    InputEvent::Text { text: text.into() }
}

fn hung(e: &PageEvent) -> bool {
    matches!(e, PageEvent::Unresponsive { hung: true, .. })
}

fn answers_again(e: &PageEvent) -> bool {
    matches!(e, PageEvent::Unresponsive { hung: false, .. })
}

#[test]
fn hung_renderer_is_detected_and_can_be_killed() {
    let (mut p, page, _) = hostile_with("bloqueo", vec![], quick_input);
    wait_started(&mut p, page);
    p.input(page, typed("hola"));
    let evs = pump_until(&mut p, Duration::from_secs(120), hung);
    assert!(evs.iter().any(|e| matches!(e, PageEvent::Unresponsive { page: x, hung: true } if *x == page)), "{evs:?}");
    let mut out = Vec::new();
    p.kill_page_renderer(page, GoneReason::UserKilled, &mut out);
    assert!(out.iter().any(|e| matches!(e, PageEvent::Gone { reason: GoneReason::UserKilled, .. })));
    assert_eq!(p.process_count(), 0);
}

/// Solo se pregunta por una pagina a la que se le mando algo y no lo confirmo; el navegador no la
/// mata; quien prefiere esperar vuelve a ser preguntado, y el aviso se quita solo si contesta.
#[test]
fn a_page_is_asked_about_only_after_input_it_does_not_acknowledge() {
    let (mut p, page, _) = hostile_with("tarde", vec![], quick_input);
    wait_started(&mut p, page);
    // Sin entrada no hay aviso (con el plazo de 1 s, en este rato ya habria llegado).
    assert!(!pump_until(&mut p, Duration::from_secs(3), hung).iter().any(hung));
    p.input(page, typed("hola"));
    assert!(pump_until(&mut p, Duration::from_secs(120), hung).iter().any(hung));
    let mut out = Vec::new();
    p.keep_waiting(page, &mut out);
    assert!(out.iter().any(answers_again), "{out:?}");
    assert!(pump_until(&mut p, Duration::from_secs(120), hung).iter().any(hung));
    assert_eq!(p.process_count(), 1);
    p.input(page, typed("suelta"));
    let evs = pump_until(&mut p, Duration::from_secs(120), answers_again);
    assert!(evs.iter().any(answers_again), "{evs:?}");
}

/// Ni una pestana oculta ni la de una ventana en segundo plano se vigilan.
#[test]
fn hidden_tabs_and_background_windows_are_not_watched() {
    let out_of_view: [fn(&mut Processes, u32); 2] = [|p, page| p.set_visible(page, false), |p, page| p.set_window_focused(page, false)];
    for hide in out_of_view {
        let (mut p, page, _) = hostile_with("bloqueo", vec![], quick_input);
        wait_started(&mut p, page);
        hide(&mut p, page);
        p.input(page, typed("hola"));
        assert!(!pump_until(&mut p, Duration::from_secs(4), hung).iter().any(hung));
    }
}

/// Lo que se espera porque lo tiene que dar el navegador (una fuente, la GPU) no es culpa de la
/// pagina: mientras el renderer lo diga, no se pregunta.
#[test]
fn a_renderer_waiting_on_the_browser_is_not_asked_about() {
    let (mut p, page, _) = hostile_with("esperando", vec![], |c| {
        c.input_hang_timeout = Duration::from_millis(500);
        // Holgado: que un equipo cargado tarde en dar turno al renderer no cambie nada.
        c.hang_probe_timeout = Duration::from_secs(120);
    });
    wait_started(&mut p, page);
    p.input(page, typed("hola"));
    let asked = |p: &Processes| p.console(page).iter().any(|l| l.contains("preguntas 4"));
    let end = Instant::now() + Duration::from_secs(120);
    let mut evs = Vec::new();
    while !asked(&p) && Instant::now() < end {
        evs.extend(pump_until(&mut p, Duration::from_millis(100), hung));
    }
    assert!(asked(&p), "{:?}", p.console(page));
    assert!(!evs.iter().any(hung), "{evs:?}");
}

/// Al que se retira y no contesta se le mata sin preguntar, asi que no gastar CPU no basta: se
/// le espera hasta el tope (aqui 12 s; el plazo, 3 s, lo habria terminado a los 5).
#[test]
fn a_retiring_renderer_without_cpu_is_given_up_to_the_cap() {
    let (mut p, page, _) = hostile_with("retirando", vec![], |c| c.hang_cap = Duration::from_secs(12));
    wait_started(&mut p, page);
    p.close_page(page);
    // Con la regla antigua habria terminado a los 5 s.
    pump_until(&mut p, Duration::from_secs(8), |_| false);
    assert_eq!(p.memory_report().len(), 1, "aun se le espera");
    let end = Instant::now() + Duration::from_secs(300);
    while !p.memory_report().is_empty() && Instant::now() < end {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    assert!(p.memory_report().is_empty());
}

/// Las reglas de cookies y datos de un sitio las aplica el navegador: un renderer que pide
/// directamente no recibe nada ni cambia nada. Sin la regla, lo mismo si le llega (y sus bytes
/// de IndexedDB, sin sentido, le cuestan la expulsion).
#[test]
fn a_renderer_asking_for_a_blocked_sites_data_gets_nothing() {
    use rsm_net::cookies::{CookieContext, SameSiteContext};
    use rsm_protocol::{StorageOp, StorageResult};
    for blocked in [true, false] {
        let (port, _) = server();
        let net = net();
        let origin = format!("http://127.0.0.1:{port}");
        let url = Url::parse(&format!("{origin}/")).unwrap();
        let top = rsm_url::Site::from_url(&url);
        let cc = CookieContext { url: &url, top_level_site: &top, same_site: SameSiteContext::SameSite, http_api: true, storage_access: false };
        assert!(net.client.cookies().set_from_script(&cc, "antes=1"));
        let stored = |net: &NetContext, key: &str| net.storage.apply("http://127.0.0.1", &origin, &StorageOp::Get { key: key.into() });
        net.storage.apply("http://127.0.0.1", &origin, &StorageOp::Set { key: "antes".into(), value: "1".into() });
        if blocked {
            net.client.cookies().set_site_rule("127.0.0.1", Some(rsm_net::cookies::SiteRule::Block));
        }
        let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "pide_datos".into())]);
        let (page, _) = load(&mut p, &net, url.as_str());
        let end = Instant::now() + Duration::from_secs(300);
        let mut evs = Vec::new();
        let done = |p: &Processes, evs: &[PageEvent]| {
            p.console(page).iter().any(|l| l.contains("terminado")) || evs.iter().any(|e| matches!(e, PageEvent::Gone { .. }))
        };
        while !done(&p, &evs) && Instant::now() < end {
            evs.extend(pump_until(&mut p, Duration::from_millis(100), |e| matches!(e, PageEvent::Gone { .. })));
        }
        if !blocked {
            assert!(evs.iter().any(|e| matches!(e, PageEvent::Gone { .. })), "{evs:?}");
            assert_eq!(p.violations.len(), 1, "{:?}", p.violations);
            continue;
        }
        let said = p.console(page).join("\n");
        assert!(said.contains("contexto bloqueado=true cookies=[] local=0"), "{said}");
        assert!(said.contains("cookies []") && said.contains("escritura 2 None None 0") && said.contains("almacen 3 Failed"), "{said}");
        assert!(p.violations.is_empty(), "{:?}", p.violations);
        // Ni se ha escrito nada, ni se ha borrado lo que habia.
        assert_eq!(stored(&net, "antes"), StorageResult::Value { value: Some("1".into()) });
        assert_eq!(stored(&net, "intruso"), StorageResult::Value { value: None });
        let names: Vec<String> = net.client.cookies().all().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["antes"]);
    }
}

/// Con las cookies y datos del sitio bloqueados, un renderer que pide un lock sin pasar por la
/// API (que ya lo niega) tampoco lo consigue.
#[test]
fn a_renderer_asking_for_a_blocked_sites_locks_gets_none() {
    for blocked in [true, false] {
        let (port, _) = server();
        let net = net();
        if blocked {
            net.client.cookies().set_site_rule("127.0.0.1", Some(rsm_net::cookies::SiteRule::Block));
        }
        let mut p = processes("hostile_child_entry", vec![("RSM_HOSTIL".into(), "pide_locks".into())]);
        let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
        // El tope solo protege contra un cuelgue de la prueba.
        let end = Instant::now() + Duration::from_secs(300);
        while !p.console(page).iter().any(|l| l.contains("terminado")) && Instant::now() < end {
            pump_until(&mut p, Duration::from_millis(100), |_| false);
        }
        let said = p.console(page).join("\n");
        let expected: &[&str] =
            if blocked { &["lock Failed { id: 1 }", "lock Failed { id: 2 }"] } else { &["lock Granted { id: 1 }", "lock Snapshot { id: 2"] };
        assert!(expected.iter().all(|e| said.contains(e)), "{blocked}: {said}");
        assert!(p.violations.is_empty(), "{:?}", p.violations);
    }
}

#[test]
fn crashed_renderer_reports_gone() {
    let (mut p, page, _) = hostile("caida", vec![]);
    let evs = wait_gone(&mut p, page, Duration::from_secs(15));
    let r = evs.iter().find_map(|e| match e {
        PageEvent::Gone { page: x, reason } if *x == page => Some(reason.clone()),
        _ => None,
    });
    assert_eq!(r, Some(GoneReason::Crashed(Some(9))));
}

#[test]
fn renderer_over_memory_limit_is_killed() {
    let (port, _) = server();
    let net = net();
    let cfg = HostConfig {
        launch_args: ["hostile_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        launch_env: vec![("RSM_HOSTIL".into(), "memoria".into())],
        soft_memory_limit: 128 << 20,
        gpu: gpu_on(),
        ..HostConfig::default()
    };
    let mut p = Processes::new(cfg, fonts(), Arc::new(|| {}));
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    let evs = wait_gone(&mut p, page, Duration::from_secs(20));
    assert!(evs.iter().any(|e| matches!(e, PageEvent::Gone { page: x, reason: GoneReason::OutOfMemory } if *x == page)), "{evs:?}");
}

#[test]
fn hostile_flood_is_killed() {
    // Sin reposicion del cupo: lo agotan los mensajes, no el reloj. Con el ritmo por defecto, una
    // maquina cargada envia mas despacio de lo que se repone y la inundacion no se cortaria (la
    // reposicion la prueba `quota_allows_bursts_but_not_sustained_floods`). Ni el aviso de cuelgue:
    // el navegador ocupado con la inundacion no debe confundirla con un renderer que no responde.
    // Cupo de 2000 y no de 20000: la inundacion (200000) lo agota igual, y el navegador no tiene
    // que procesar 20000 mensajes antes de cortarla, que con el equipo cargado pasaba de 2 min.
    let v = expect_killed_with("inundacion", vec![], |c| {
        c.message_rate = 0;
        c.message_burst = 2_000;
        c.hang_timeout = Duration::from_secs(600);
    });
    assert!(v[0].contains("mensajes"), "{v:?}");
}

/// Los `NetRead` de una descarga larga no gastan el ritmo de mensajes de los demas.
#[test]
fn read_acks_have_their_own_quota() {
    // Sin reposicion: con el cupo comun, 5000 avisos pasan de los 2000.
    let (mut p, page, _) = hostile_with("avisos_de_lectura", vec![], |c| {
        c.message_rate = 0;
        c.message_burst = 2_000;
        c.hang_timeout = Duration::from_secs(600);
    });
    let mut title = String::new();
    pump_until(&mut p, Duration::from_secs(60), |e| {
        if let PageEvent::Title { title: t, .. } = e {
            title = t.clone();
        }
        title == "fin" || matches!(e, PageEvent::Gone { page: g, .. } if *g == page)
    });
    assert_eq!(title, "fin", "{:?}", p.violations);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Servidor WebSocket de eco; guarda la cabecera del apreton de manos. A `fin` contesta con
/// cuantos bytes de datos recibio antes (`total N`) en vez del eco.
fn ws_server() -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let log = log2.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 1];
                while !buf.ends_with(b"\r\n\r\n") {
                    if s.read_exact(&mut b).is_err() {
                        return;
                    }
                    buf.push(b[0]);
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                log.lock().unwrap().push(head.clone());
                let key = head.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: ")).unwrap_or("").trim().to_string();
                let digest = rsm_sys::crypto::hash(rsm_sys::crypto::HashAlg::Sha1, format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()).unwrap();
                let reply = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\nSec-WebSocket-Protocol: chat\r\n\r\n",
                    rsm_codec::base64::encode(&digest)
                );
                if s.write_all(reply.as_bytes()).is_err() {
                    return;
                }
                let mut total = 0;
                loop {
                    let mut h = [0u8; 2];
                    if s.read_exact(&mut h).is_err() {
                        return;
                    }
                    let mut len = (h[1] & 0x7F) as usize;
                    // Longitud en 2 u 8 bytes aparte.
                    if len >= 126 {
                        let mut more = [0u8; 8];
                        let n = if len == 126 { 2 } else { 8 };
                        if s.read_exact(&mut more[8 - n..]).is_err() {
                            return;
                        }
                        len = u64::from_be_bytes(more) as usize;
                    }
                    let mut mask = [0u8; 4];
                    if s.read_exact(&mut mask).is_err() {
                        return;
                    }
                    let mut p = vec![0u8; len];
                    if s.read_exact(&mut p).is_err() {
                        return;
                    }
                    for (i, x) in p.iter_mut().enumerate() {
                        *x ^= mask[i & 3];
                    }
                    let op = h[0] & 0x0F;
                    // Un mensaje binario de 6 MiB que empieza por 1 y acaba en 2.
                    if op != 8 && p == b"grande" {
                        let mut out = vec![0x82, 127];
                        out.extend_from_slice(&(6u64 << 20).to_be_bytes());
                        out.resize(out.len() + (6 << 20) - 1, 1);
                        out.push(2);
                        if s.write_all(&out).is_err() {
                            return;
                        }
                        continue;
                    }
                    if op != 8 && p == b"fin" {
                        p = format!("total {total}").into_bytes();
                    } else if op != 8 {
                        total += p.len();
                        // Los largos y las `y` sueltas solo se cuentan.
                        if p.len() >= 126 || p == b"y" {
                            continue;
                        }
                    }
                    let mut out = vec![0x80 | op, p.len() as u8];
                    out.extend_from_slice(&p);
                    if s.write_all(&out).is_err() || op == 8 {
                        return;
                    }
                }
            });
        }
    });
    (port, log)
}

#[test]
fn websockets_are_opened_by_the_browser_and_mediated() {
    let (wsport, wslog) = ws_server();
    let (mut p, page, _) = hostile("sockets", vec![("RSM_PUERTO2".into(), wsport.to_string().into())]);
    let end = Instant::now() + Duration::from_secs(30);
    while Instant::now() < end && !p.console(page).iter().any(|l| l.contains("terminado")) {
        pump_until(&mut p, Duration::from_millis(300), |_| false);
    }
    let joined = p.console(page).join("\n");
    println!("{joined}");
    assert!(joined.contains("terminado"), "{joined}");
    assert!(joined.contains("abierto 1 chat"), "{joined}");
    assert!(joined.contains("mensaje 1 false hola"), "{joined}");
    assert!(joined.contains("cerrado 1 1005 true") || joined.contains("cerrado 1 1000 true"), "{joined}");
    // Las que la politica no admite fallan sin tocar la red.
    assert!(joined.contains("fallo 2") && joined.contains("cerrado 2 1006 false"), "{joined}");
    assert!(joined.contains("fallo 3") && joined.contains("cerrado 3 1006 false"), "{joined}");
    // El servidor vio el origen del documento puesto por el navegador.
    let head = wslog.lock().unwrap().join("\n");
    assert!(head.contains("Origin: http://127.0.0.1:"), "{head}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
}

/// Nada de lo que `send` admite se pierde por el camino: ni un mensaje mayor que un mensaje del
/// canal ni decenas de miles mandados en una sola tarea (mas de los que un renderer puede mandar
/// de otra cosa), y `bufferedAmount` vuelve a cero.
#[test]
fn everything_a_websocket_accepts_reaches_the_server() {
    let (port, _) = server();
    let (wsport, _) = ws_server();
    let mut p = processes("engine_child_entry", vec![]);
    let (page, _) = load(&mut p, &net(), &format!("http://127.0.0.1:{port}/ws-grande?p={wsport}"));
    let mut title = String::new();
    pump_until(&mut p, Duration::from_secs(60), |e| {
        if let PageEvent::Title { title: t, .. } = e {
            title = t.clone();
        }
        title.starts_with("ws ")
    });
    assert_eq!(title, format!("ws total {}", (5 << 20) + 30000), "{:?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un mensaje mayor que un mensaje del canal entre el navegador y el renderer llega entero.
#[test]
fn a_large_websocket_message_arrives_whole() {
    let (port, _) = server();
    let (wsport, _) = ws_server();
    let mut p = processes("engine_child_entry", vec![]);
    let (page, _) = load(&mut p, &net(), &format!("http://127.0.0.1:{port}/ws-recibe?p={wsport}"));
    let mut title = String::new();
    pump_until(&mut p, Duration::from_secs(60), |e| {
        if let PageEvent::Title { title: t, .. } = e {
            title = t.clone();
        }
        title.starts_with("ws ")
    });
    assert_eq!(title, format!("ws {} 1 2", 6 << 20), "{:?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

#[test]
fn websocket_limits_are_per_profile() {
    // El perfil normal y el de incognito tienen sus propias conexiones: llenar el tope de un
    // origen en uno no deja sin ninguna al otro.
    let (port, _) = server();
    let (wsport, _) = ws_server();
    let mut p = processes("engine_child_entry", vec![]);
    let url = format!("http://127.0.0.1:{port}/ws-tope?p={wsport}");
    let mut titles = Vec::new();
    for incognito in [false, true] {
        let mut n = net();
        n.incognito = incognito;
        let (head, body, _) = n.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
        let page = p
            .create_page(PageOptions { key: SiteKey::for_url(&head.url, incognito), net: n, width: 64, height: 64, scale: 1.0, zoom: 1.0, visible: true })
            .unwrap();
        let doc = p.load_document(page, &head, String::new(), 1).unwrap();
        assert!(p.document_data(page, doc, &body));
        p.document_end(page, doc, None);
        let mut title = String::new();
        pump_until(&mut p, Duration::from_secs(60), |e| {
            if let PageEvent::Title { title: t, .. } = e {
                title = t.clone();
            }
            title.starts_with("ws ")
        });
        titles.push(title);
    }
    let all = format!("ws {WS_PER_ORIGIN} 0");
    assert_eq!(titles, [all.clone(), all], "normal, incognito");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

#[test]
fn hostile_websocket_orders_are_killed() {
    // Acepta conexiones y nunca contesta al saludo: el WebSocket queda abierto (conectando).
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for s in silent.incoming() {
            held.push(s);
        }
    });
    let v = expect_killed_with("ws_duplicado", vec![("RSM_PUERTO2".into(), port.to_string().into())], |_| {});
    assert!(v[0].contains("repetido"), "{v:?}");
    let v = expect_killed("ws_ajeno");
    assert!(v[0].contains("documento"), "{v:?}");
}

#[test]
fn hostile_requests_are_mediated() {
    let (port2, log2) = server();
    let (mut p, page, _) = hostile("peticiones", vec![("RSM_PUERTO2".into(), port2.to_string().into())]);
    let mut clip = false;
    let end = Instant::now() + Duration::from_secs(30);
    while Instant::now() < end && !p.console(page).iter().any(|l| l.contains("terminado")) {
        pump_until(&mut p, Duration::from_millis(300), |e| {
            if matches!(e, PageEvent::Clipboard { .. }) {
                clip = true;
            }
            false
        });
    }
    let console = p.console(page);
    let joined = console.join("\n");
    println!("{joined}");
    assert!(joined.contains("terminado"), "{joined}");
    assert!(!clip, "el portapapeles solo se escribe tras una orden del navegador");
    // file: rechazado sin respuesta.
    assert!(joined.contains("fin 1 Some(Rejected)"), "{joined}");
    // Otro origen sin CORS: respuesta opaca, sin cabeceras, sin el cuerpo HTML y sin decir que es
    // HTML (solo su clase).
    assert!(joined.contains("respuesta 2 estado 0 tipo application/octet-stream cabeceras 0"), "{joined}");
    assert!(!joined.contains("text/html"), "{joined}");
    assert!(!joined.contains("SECRETO"), "{joined}");
    // Texto de otro origen: opaco pero entregable (como una imagen).
    assert!(joined.contains("datos 3 dato publico"), "{joined}");
    // El servidor vio el iniciador real, nunca las cabeceras del renderer.
    let reqs = log2.lock().unwrap().join("\n---\n").to_ascii_lowercase();
    assert!(!reqs.contains("victima") && !reqs.contains("robada"), "{reqs}");
    assert!(reqs.contains("referer: http://127.0.0.1:"), "{reqs}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.close_page(page);
}

/// Orden `js` del modo de prueba: el renderer evalua en el documento activo y deja el resultado
/// o la excepcion en su consola.
#[test]
fn test_mode_eval_writes_to_the_console() {
    let (port, _log) = server();
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    pump_until(&mut p, Duration::from_secs(30), |e| matches!(e, PageEvent::LoadState { state: LoadState::Complete, .. }));
    p.test_eval(page, "document.title + ' ' + (1 + 2)");
    p.test_eval(page, "null.x");
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end && p.console(page).iter().filter(|l| l.contains("[js]")).count() < 2 {
        pump_until(&mut p, Duration::from_millis(200), |_| false);
    }
    let joined = p.console(page).join("\n");
    assert!(joined.contains("[js] Prueba local 3"), "{joined}");
    assert!(joined.contains("[js] TypeError: Cannot read properties of null"), "{joined}");
    p.close_page(page);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// WebCrypto en el renderer real (AppContainer): todas las primitivas de CNG que usa `crypto.subtle`
/// funcionan dentro del sandbox.
#[test]
fn webcrypto_works_inside_the_sandboxed_renderer() {
    let (port, _log) = server();
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    pump_until(&mut p, Duration::from_secs(30), |e| matches!(e, PageEvent::LoadState { state: LoadState::Complete, .. }));
    let script = r#"(async () => {
  const s = crypto.subtle, enc = new TextEncoder().encode('hola'), out = [];
  out.push(new Uint8Array(await s.digest('SHA-256', enc))[0]);
  const hk = await s.generateKey({ name: 'HMAC', hash: 'SHA-256' }, false, ['sign', 'verify']);
  out.push(await s.verify('HMAC', hk, await s.sign('HMAC', hk, enc), enc));
  const ak = await s.generateKey({ name: 'AES-GCM', length: 256 }, true, ['encrypt', 'decrypt']);
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const ct = await s.encrypt({ name: 'AES-GCM', iv, tagLength: 96 }, ak, enc);
  out.push(new TextDecoder().decode(await s.decrypt({ name: 'AES-GCM', iv, tagLength: 96 }, ak, ct)));
  const ck = await s.generateKey({ name: 'AES-CBC', length: 128 }, false, ['encrypt', 'decrypt']);
  const civ = new Uint8Array(16);
  out.push(new TextDecoder().decode(await s.decrypt({ name: 'AES-CBC', iv: civ }, ck, await s.encrypt({ name: 'AES-CBC', iv: civ }, ck, enc))));
  const pk = await s.importKey('raw', enc, 'PBKDF2', false, ['deriveBits']);
  out.push((await s.deriveBits({ name: 'PBKDF2', hash: 'SHA-256', salt: enc, iterations: 10 }, pk, 128)).byteLength);
  const hkdf = await s.importKey('raw', enc, 'HKDF', false, ['deriveBits']);
  out.push((await s.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: enc, info: enc }, hkdf, 64)).byteLength);
  const ec = await s.generateKey({ name: 'ECDSA', namedCurve: 'P-384' }, true, ['sign', 'verify']);
  out.push(await s.verify({ name: 'ECDSA', hash: 'SHA-384' }, ec.publicKey, await s.sign({ name: 'ECDSA', hash: 'SHA-384' }, ec.privateKey, enc), enc));
  // P-256 es la curva de los certificados de DTLS (RFC 8827, 6.5): la firma mide 64 bytes.
  const e2 = await s.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign', 'verify']);
  const sg = await s.sign({ name: 'ECDSA', hash: 'SHA-256' }, e2.privateKey, enc);
  out.push(sg.byteLength, await s.verify({ name: 'ECDSA', hash: 'SHA-256' }, e2.publicKey, sg, enc));
  const a = await s.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, false, ['deriveBits']);
  const b = await s.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, false, ['deriveBits']);
  const x1 = new Uint8Array(await s.deriveBits({ name: 'ECDH', public: b.publicKey }, a.privateKey, 256));
  const x2 = new Uint8Array(await s.deriveBits({ name: 'ECDH', public: a.publicKey }, b.privateKey, 256));
  out.push(x1.join() === x2.join());
  const xa = await s.generateKey('X25519', false, ['deriveBits']), xb = await s.generateKey('X25519', false, ['deriveBits']);
  const y1 = new Uint8Array(await s.deriveBits({ name: 'X25519', public: xb.publicKey }, xa.privateKey));
  const y2 = new Uint8Array(await s.deriveBits({ name: 'X25519', public: xa.publicKey }, xb.privateKey));
  out.push(y1.join() === y2.join());
  const ed = await s.generateKey('Ed25519', false, ['sign', 'verify']);
  out.push(await s.verify('Ed25519', ed.publicKey, await s.sign('Ed25519', ed.privateKey, enc), enc));
  const rsa = await s.generateKey({ name: 'RSA-OAEP', modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-256' }, true, ['encrypt', 'decrypt']);
  out.push(new TextDecoder().decode(await s.decrypt('RSA-OAEP', rsa.privateKey, await s.encrypt('RSA-OAEP', rsa.publicKey, enc))));
  const pss = await s.generateKey({ name: 'RSA-PSS', modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-256' }, false, ['sign', 'verify']);
  out.push(await s.verify({ name: 'RSA-PSS', saltLength: 32 }, pss.publicKey, await s.sign({ name: 'RSA-PSS', saltLength: 32 }, pss.privateKey, enc), enc));
  out.push((await s.exportKey('pkcs8', rsa.privateKey)).byteLength > 1000);
  document.title = 'webcrypto ' + out.join(' ');
})().catch(e => { document.title = 'webcrypto error ' + e.name + ': ' + e.message; })"#;
    p.test_eval(page, script);
    let expected = "webcrypto 178 true hola hola 16 8 true 64 true true true true hola true true";
    let end = Instant::now() + Duration::from_secs(60);
    let mut seen = String::new();
    while Instant::now() < end {
        pump_until(&mut p, Duration::from_millis(200), |_| false);
        p.test_eval(page, "document.title");
        let console = p.console(page).join("\n");
        if let Some(l) = console.lines().rev().find(|l| l.contains("[js] webcrypto")) {
            seen = l.to_string();
            break;
        }
    }
    assert!(seen.ends_with(expected), "{seen}");
    p.close_page(page);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Una pagina tiene un solo perfil: si el de su proceso y el de su red no coinciden, no se crea
/// (una pagina de incognito no acaba en un renderer normal ni con la red normal, ni al reves).
#[test]
fn a_page_cannot_mix_profiles() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let mut p = processes("renderer_child_entry", Vec::new());
    let incognito_net = net();
    let mut normal_net = net();
    normal_net.incognito = false;
    let opts = |incognito: bool, net: &NetContext| PageOptions {
        key: SiteKey { site: "http://127.0.0.1".into(), incognito, within: None, isolated: false, sandboxed: false },
        net: net.clone(),
        width: 64,
        height: 64,
        scale: 1.0,
        zoom: 1.0,
        visible: false,
    };
    assert!(p.create_page(opts(false, &incognito_net)).is_err(), "proceso normal con la red de incognito");
    assert!(p.create_page(opts(true, &normal_net)).is_err(), "proceso de incognito con la red normal");
    assert!(p.create_page(opts(true, &incognito_net)).is_ok());
}

/// Pedir y cancelar sin parar no crea hilos sin limite: cada peticion cuenta en los de su pagina y
/// en los de su renderer hasta que su hilo acaba, tambien cancelada; al acabar, se puede volver a
/// pedir. Los 4 hilos de red de la prueba se quedan con peticiones (dos de cada una de las dos
/// primeras paginas) que el servidor no contesta, asi
/// que ninguna cancelada acaba hasta que las suelta (NORMAS, regla 9).
#[test]
fn cancelled_fetches_count_until_their_threads_end() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let open = Arc::new(AtomicBool::new(false));
    let release = open.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let release = release.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let path = String::from_utf8_lossy(&buf).split_whitespace().nth(1).unwrap_or("/").to_string();
                while path == "/colgada" && !release.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                let page = "<!DOCTYPE html>";
                let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
                let _ = s.write_all(out.as_bytes());
            });
        }
    });
    // Sin plazos de red que suelten los hilos antes que la prueba.
    let long = Duration::from_secs(600);
    let client = Client::new(Config { incognito: true, max_workers: 4, response_timeout: long, read_timeout: long, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
    let env = vec![("RSM_HOSTIL".into(), "pedir_y_cancelar".into())];
    let mut p = processes_with("hostile_child_entry", env, |c| {
        // Lo que se mide son los hilos, no la inundacion de mensajes.
        c.max_pending = 1 << 20;
        c.message_burst = 1 << 24;
        c.hang_timeout = Duration::from_secs(600);
    });
    let url = format!("http://127.0.0.1:{port}/");
    let pages = [(); 3].map(|()| load(&mut p, &net, &url).0);
    assert_eq!(p.memory_report().len(), 1, "las tres paginas en el mismo renderer");
    // Los topes de tiempo solo evitan que la prueba cuelgue si algo se rompe.
    let said = |p: &mut Processes, what: &str| {
        let end = Instant::now() + Duration::from_secs(300);
        loop {
            if let Some(l) = p.console(pages[0]).iter().find(|l| l.contains(what)) {
                return l.clone();
            }
            assert!(Instant::now() < end, "sin `{what}`: {:?} {:?}", p.violations, p.fetch_threads(pages[0]));
            pump_until(p, Duration::from_millis(100), |_| false);
        }
    };
    let (page, renderer) = (MAX_FETCH_THREADS_PER_PAGE as u32, MAX_FETCH_THREADS_PER_RENDERER as u32);
    // La primera llega a su tope con sus 2 colgadas; la segunda, con las suyas, al del renderer; la
    // tercera ya no tiene sitio.
    let want = [FLOOD - (page - 2), FLOOD - (renderer - page - 2), 1];
    let refused = said(&mut p, "rechazadas");
    assert!(refused.contains(&format!("rechazadas {want:?}")), "{refused}");
    let both = (MAX_FETCH_THREADS_PER_PAGE, MAX_FETCH_THREADS_PER_RENDERER);
    assert_eq!(p.fetch_threads(pages[0]), both);
    assert_eq!(p.fetch_threads(pages[2]), (0, MAX_FETCH_THREADS_PER_RENDERER));
    assert_eq!(p.page_fetches(pages[0]), 2, "las canceladas ya no estan en curso");
    open.store(true, Ordering::SeqCst);
    let end = Instant::now() + Duration::from_secs(300);
    while p.fetch_threads(pages[0]).1 > 0 {
        assert!(Instant::now() < end, "quedan hilos: {:?}", p.fetch_threads(pages[0]));
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    p.test_eval(pages[0], "otra");
    let after = said(&mut p, "despues");
    assert!(after.contains("despues None"), "{after}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Mientras el documento nuevo no ha pintado, lo que hace el usuario va al que esta viendo (que ya
/// no existe: se descarta). Igual con una pagina nueva en cuyo sitio se sigue viendo la anterior.
#[test]
fn una_tecla_no_llega_a_un_documento_que_no_se_ha_visto() {
    let (port, _log) = server();
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let (head, _, _) = net.client.fetch(Request::navigate(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap())).collect().unwrap();
    let options = || PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 320, height: 200, scale: 1.0, zoom: 1.0, visible: true };
    let page = p.create_page(options()).unwrap();
    let first = show(&mut p, page, &head, "uno", "");
    seen(&mut p, page, first);
    let second = show(&mut p, page, &head, "dos", "");
    // Sin haber leido nada: se teclea viendo «uno».
    assert_eq!(p.painted_doc(page), Some(first));
    p.input(page, key(0x41));
    let mut evs = seen(&mut p, page, second);
    // Ni es un gesto para «dos»: con solo eso, cerrar no le pregunta.
    assert!(!p.before_unload(page));
    p.input(page, key(0x42));
    evs.extend(pump_until(&mut p, Duration::from_secs(30), titled("dos b")));
    assert!(evs.iter().any(titled("dos b")), "{evs:?}");
    assert!(!evs.iter().any(titled("dos a")), "{evs:?}");
    // La de despues si (y confirma que el navegador sabe de sus oyentes).
    assert!(p.before_unload(page));

    let other = p.create_page(options()).unwrap();
    let third = show(&mut p, other, &head, "tres", "");
    p.hold_input(other);
    p.input(other, key(0x43));
    let mut evs = seen(&mut p, other, third);
    p.input(other, key(0x44));
    evs.extend(pump_until(&mut p, Duration::from_secs(30), titled("tres d")));
    assert!(evs.iter().any(titled("tres d")), "{evs:?}");
    assert!(!evs.iter().any(titled("tres c")), "{evs:?}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un documento que no pinta no se queda la entrada para siempre: pasado el plazo (aqui, cero), lo
/// anterior se quita de la vista y lo que haga el usuario ya es para el.
#[test]
fn un_documento_que_no_pinta_acaba_recibiendo_la_entrada() {
    let (port, release) = holding_server();
    let net = net();
    let mut p = processes_with("engine_child_entry", vec![], |c| c.first_paint_hold = Duration::ZERO);
    let (head, _, _) = net.client.fetch(Request::navigate(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap())).collect().unwrap();
    let page = p
        .create_page(PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 320, height: 200, scale: 1.0, zoom: 1.0, visible: true })
        .unwrap();
    let first = show(&mut p, page, &head, "uno", "");
    seen(&mut p, page, first);
    let second = show(&mut p, page, &head, "dos", "</script><link rel=stylesheet href=/espera><script>");
    // El plazo es cero: «uno» sale de la vista en el primer paso. Se teclea cuando «dos» ya escucha.
    let evs = pump_until(&mut p, Duration::from_secs(30), titled("dos"));
    assert!(evs.iter().any(|e| matches!(e, PageEvent::Frame { .. })), "{evs:?}");
    assert_eq!(p.painted_doc(page), None, "«dos» no ha podido pintar");
    assert!(p.content(page).unwrap().data.iter().all(|&b| b == 0xff), "«uno» sigue a la vista");
    p.input(page, key(0x41));
    release.send(()).unwrap();
    let evs = pump_until(&mut p, Duration::from_secs(30), titled("dos a"));
    assert!(evs.iter().any(titled("dos a")), "{evs:?}");
    seen(&mut p, page, second);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Al volver a una pestana no se ensena lo anterior: lo que haga el usuario es ya para su documento
/// actual, haya pintado o no. Y en una pagina que vuelve de la cache de ida y vuelta, mientras se
/// ensena lo ultimo de otra, no entra nada hasta que pinte.
#[test]
fn volver_a_una_pestana_o_a_una_pagina_guardada() {
    let (port, release) = holding_server();
    let net = net();
    // Un plazo que no vence: lo que se espera no es por tiempo.
    let mut p = processes_with("engine_child_entry", vec![], |c| c.first_paint_hold = Duration::from_secs(3600));
    let (head, _, _) = net.client.fetch(Request::navigate(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap())).collect().unwrap();
    let options = PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 320, height: 200, scale: 1.0, zoom: 1.0, visible: true };
    let page = p.create_page(options).unwrap();
    let first = show(&mut p, page, &head, "uno", "");
    seen(&mut p, page, first);
    let second = show(&mut p, page, &head, "dos", "</script><link rel=stylesheet href=/espera><script>");
    let evs = pump_until(&mut p, Duration::from_secs(30), titled("dos"));
    assert!(evs.iter().any(titled("dos")), "{evs:?}");
    p.set_visible(page, false);
    p.set_visible(page, true);
    p.input(page, key(0x41));
    release.send(()).unwrap();
    let evs = pump_until(&mut p, Duration::from_secs(30), titled("dos a"));
    assert!(evs.iter().any(titled("dos a")), "{evs:?}");
    seen(&mut p, page, second);

    // Guardada y de vuelta, como hace la interfaz.
    p.freeze(page);
    p.set_visible(page, false);
    p.set_visible(page, true);
    p.hold_input(page);
    p.thaw(page);
    p.input(page, key(0x43));
    let mut evs = seen(&mut p, page, second);
    p.input(page, key(0x44));
    evs.extend(pump_until(&mut p, Duration::from_secs(30), titled("dos d")));
    assert!(evs.iter().any(titled("dos d")), "{evs:?}");
    assert!(!evs.iter().any(titled("dos c")), "{evs:?}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// El fotograma que llega tarde de un documento que ya se quito de la vista se devuelve sin que
/// vuelva a ella.
#[test]
fn un_fotograma_tardio_no_devuelve_a_la_vista_un_documento_retirado() {
    let (port, _) = server();
    let net = net();
    let env = vec![("RSM_HOSTIL".into(), "fotograma_tardio".into())];
    let mut p = processes_with("hostile_child_entry", env, |c| c.first_paint_hold = Duration::ZERO);
    let url = format!("http://127.0.0.1:{port}/");
    let (page, first) = load(&mut p, &net, &url);
    seen(&mut p, page, first);
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let second = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, second, &body));
    p.document_end(page, second, None);
    // El plazo es cero: sale de la vista en el primer paso.
    let end = Instant::now() + Duration::from_secs(60);
    while p.painted_doc(page).is_some() && Instant::now() < end {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    p.input(page, key(0x41));
    while !p.console(page).iter().any(|l| l.contains("devuelto")) && Instant::now() < end {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    assert!(p.console(page).iter().any(|l| l.contains("devuelto")), "{:?} {:?}", p.console(page), p.violations);
    assert_eq!(p.painted_doc(page), None);
    assert!(p.content(page).unwrap().data.iter().all(|&b| b == 0xff));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un servidor cuyo `/espera` no contesta hasta que la prueba quiera: como hoja de estilo, retiene
/// el primer pintado del documento (el renderer sigue atendiendo sus sucesos).
fn holding_server() -> (u16, std::sync::mpsc::Sender<()>) {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let held = Arc::new(Mutex::new(held));
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let held = held.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                if buf.starts_with(b"GET /espera") {
                    let _ = held.lock().unwrap().recv();
                }
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            });
        }
    });
    (port, release)
}

/// Carga en `page` un documento que se titula `name` y, con cada tecla, `name` y la tecla.
fn show(p: &mut Processes, page: u32, head: &rsm_net::ResponseHead, name: &str, then: &str) -> u64 {
    let body = format!(
        "<!DOCTYPE html><body>{name}<script>onkeydown = e => document.title = '{name} ' + e.key; onbeforeunload = () => 1; document.title = '{name}'; {then}</script>"
    );
    let doc = p.load_document(page, head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, body.as_bytes()));
    p.document_end(page, doc, None);
    doc
}

/// Bombea hasta que se vea `doc`. El plazo solo protege de un cuelgue.
fn seen(p: &mut Processes, page: u32, doc: u64) -> Vec<PageEvent> {
    let end = Instant::now() + Duration::from_secs(60);
    let mut evs = Vec::new();
    while p.painted_doc(page) != Some(doc) && Instant::now() < end {
        evs.extend(pump_until(p, Duration::from_millis(100), |e| matches!(e, PageEvent::Frame { .. })));
    }
    assert_eq!(p.painted_doc(page), Some(doc), "sin fotograma del documento");
    evs
}

fn key(key: u16) -> rsm_protocol::InputEvent {
    rsm_protocol::InputEvent::Key { key, scancode: 0, pressed: true, repeat: false, mods: rsm_protocol::Modifiers::default() }
}

fn titled(what: &'static str) -> impl Fn(&PageEvent) -> bool {
    move |e| matches!(e, PageEvent::Title { title, .. } if title == what)
}

/// Un servidor con cuerpos grandes (`/grande?<n>`, con lo escrito de cada uno) y un `/sigue` que no
/// contesta hasta que la prueba quiera.
#[allow(clippy::type_complexity)]
fn big_server(size: usize) -> (u16, Arc<Mutex<std::collections::HashMap<String, usize>>>, std::sync::mpsc::Sender<()>) {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let written = Arc::new(Mutex::new(std::collections::HashMap::new()));
    let count = written.clone();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let held = Arc::new(Mutex::new(held));
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let (held, count) = (held.clone(), count.clone());
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).into_owned();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let head = |ty: &str, n: usize| {
                    format!("HTTP/1.1 200 OK\r\nContent-Type: {ty}\r\nContent-Length: {n}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")
                };
                if let Some(name) = path.strip_prefix("/grande?") {
                    if s.write_all(head("application/octet-stream", size).as_bytes()).is_err() {
                        return;
                    }
                    let chunk = vec![7u8; 64 << 10];
                    for _ in 0..size / chunk.len() {
                        if s.write_all(&chunk).is_err() {
                            return;
                        }
                        *count.lock().unwrap().entry(name.to_owned()).or_insert(0) += chunk.len();
                    }
                    return;
                }
                let body = match path.as_str() {
                    "/sigue" => {
                        let _ = held.lock().unwrap().recv();
                        ""
                    }
                    "/w.js" => SLOW_WORKER,
                    _ => SLOW_PAGE,
                };
                let ty = if path == "/w.js" { "text/javascript" } else { "text/html" };
                let _ = s.write_all(head(ty, body.len()).as_bytes()).and_then(|()| s.write_all(body.as_bytes()));
            });
        }
    });
    (port, written, release)
}

/// Lee un trozo de cada cuerpo y se para; con `/sigue`, el resto.
const SLOW_PAGE: &str = "<!DOCTYPE html><script>
const read = async (rd, n) => { for (;;) { const x = await rd.read(); if (x.done) return n; n += x.value.length; } };
(async () => {
  const flujo = (await fetch('/grande?flujo')).body.getReader();
  const primero = (await flujo.read()).value.length;
  const entero = await fetch('/grande?entero');
  const copia = (await fetch('/grande?copia')).body.tee()[0].getReader();
  await (await fetch('/grande?cancelado')).body.cancel();
  const w = new Worker('/w.js');
  const delWorker = new Promise(ok => w.onmessage = e => e.data === 'parado' ? document.title = 'parado' : ok(e.data));
  await fetch('/sigue');
  w.postMessage('sigue');
  const a = await read(flujo, primero);
  const b = (await entero.arrayBuffer()).byteLength;
  const c = await read(copia, 0);
  // Con `integrity` se entrega entero al comprobarlo (y aqui no casa).
  const d = await fetch('/grande?resumen', { integrity: 'sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=' }).then(() => 'vale', () => 'no');
  document.title = 'fin ' + [a, b, c, await delWorker, d].join(' ');
})().catch(e => document.title = 'fin ' + e);
</script>";

const SLOW_WORKER: &str = "(async () => {
  const rd = (await fetch('/grande?worker')).body.getReader();
  let n = (await rd.read()).value.length;
  const sigue = new Promise(ok => onmessage = ok);
  postMessage('parado');
  await sigue;
  for (;;) { const x = await rd.read(); if (x.done) break; n += x.value.length; }
  postMessage(n);
})();";

/// La pagina del servidor HTTP/2: lee un trozo de `/grande`, para hasta que el servidor conteste
/// `/sigue` por la misma conexion y despues lee el resto.
const H2_SLOW: &str = "<!DOCTYPE html><link rel=icon href='data:,'><title>cargando</title><script>
(async () => {
  const r = await fetch('/grande', { method: 'POST', body: 'x' });
  const rd = r.body.getReader();
  let n = (await rd.read()).value.length;
  document.title = 'parado';
  await fetch('/sigue').then(r => r.text());
  for (let x; !(x = await rd.read()).done;) n += x.value.length;
  document.title = 'fin ' + n;
})().catch(e => { document.title = 'fin ' + e; });
</script>";

/// Servidor HTTP/2 sin TLS de una sola conexion: la pagina al primer flujo, `size` bytes al que
/// trae cuerpo (respetando las ventanas del cliente; cuenta lo escrito) y una respuesta vacia a
/// `/sigue` cuando se suelta.
fn h2_server(size: usize) -> (u16, Arc<AtomicUsize>, std::sync::mpsc::Sender<()>) {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let written = Arc::new(AtomicUsize::new(0));
    let count = written.clone();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let Ok((mut s, _)) = l.accept() else { return };
        let mut preface = [0u8; 24];
        if s.read_exact(&mut preface).is_err() {
            return;
        }
        let frame = |kind: u8, flags: u8, id: u32, p: &[u8]| {
            let mut f = (p.len() as u32).to_be_bytes()[1..].to_vec();
            f.extend([kind, flags]);
            f.extend(id.to_be_bytes());
            f.extend_from_slice(p);
            f
        };
        const DATA: u8 = 0;
        const HEADERS: u8 = 1;
        const SETTINGS: u8 = 4;
        const PING: u8 = 6;
        const WINDOW_UPDATE: u8 = 8;
        const END: u8 = 1;
        const END_HEADERS: u8 = 4;
        // `:status 200` es la entrada 8 de la tabla estatica de HPACK.
        let ok = [0x88];
        if s.write_all(&frame(SETTINGS, 0, 0, &[])).is_err() || s.set_read_timeout(Some(Duration::from_millis(20))).is_err() {
            return;
        }
        let (mut conn, mut initial) = (65_535i64, 65_535i64);
        // El flujo del cuerpo: id, ventana y lo enviado.
        let mut big: Option<(u32, i64, usize)> = None;
        let mut last = None;
        let mut released = false;
        let mut buf = Vec::new();
        let chunk = vec![7u8; 16 << 10];
        loop {
            if let Some((id, window, sent)) = big.as_mut() {
                while *sent < size && conn > 0 && *window > 0 {
                    let n = chunk.len().min(size - *sent).min(conn as usize).min(*window as usize);
                    let end = if *sent + n == size { END } else { 0 };
                    if s.write_all(&frame(DATA, end, *id, &chunk[..n])).is_err() {
                        return;
                    }
                    (conn, *window, *sent) = (conn - n as i64, *window - n as i64, *sent + n);
                    count.store(*sent, Ordering::Release);
                }
            }
            released |= held.try_recv().is_ok();
            if released && let Some(id) = last.take() {
                let _ = s.write_all(&frame(HEADERS, END_HEADERS | END, id, &ok));
            }
            let mut b = [0u8; 16 << 10];
            match s.read(&mut b) {
                Ok(0) => return,
                Ok(n) => buf.extend_from_slice(&b[..n]),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(_) => return,
            }
            while buf.len() >= 9 {
                let len = u32::from_be_bytes([0, buf[0], buf[1], buf[2]]) as usize;
                if buf.len() < 9 + len {
                    break;
                }
                let (kind, flags) = (buf[3], buf[4]);
                let id = u32::from_be_bytes([buf[5], buf[6], buf[7], buf[8]]) & 0x7FFF_FFFF;
                let p: Vec<u8> = buf.drain(..9 + len).skip(9).collect();
                let word = |p: &[u8]| i64::from(u32::from_be_bytes([p[0], p[1], p[2], p[3]]));
                match kind {
                    SETTINGS if flags & 1 == 0 => {
                        for c in p.chunks(6) {
                            // SETTINGS_INITIAL_WINDOW_SIZE.
                            if c[..2] == [0, 4] {
                                initial = word(&c[2..]);
                            }
                        }
                        let _ = s.write_all(&frame(SETTINGS, 1, 0, &[]));
                    }
                    PING if flags & 1 == 0 => {
                        let _ = s.write_all(&frame(PING, 1, 0, &p));
                    }
                    WINDOW_UPDATE if id == 0 => conn += word(&p),
                    WINDOW_UPDATE => {
                        if let Some((_, window, _)) = big.as_mut().filter(|b| b.0 == id) {
                            *window += word(&p);
                        }
                    }
                    HEADERS if id == 1 => {
                        let mut out = frame(HEADERS, END_HEADERS, id, &ok);
                        out.extend(frame(DATA, END, id, H2_SLOW.as_bytes()));
                        conn -= H2_SLOW.len() as i64;
                        if s.write_all(&out).is_err() {
                            return;
                        }
                    }
                    // Sin fin de flujo en las cabeceras: trae cuerpo.
                    HEADERS if flags & END == 0 => {
                        big = Some((id, initial, 0));
                        if s.write_all(&frame(HEADERS, END_HEADERS, id, &ok)).is_err() {
                            return;
                        }
                    }
                    HEADERS => last = Some(id),
                    _ => {}
                }
            }
        }
    });
    (port, written, release)
}

/// La contrapresion llega de punta a punta por HTTP/2: un cuerpo que la pagina no lee deja al
/// servidor sin ventana, y lo demas de la conexion sigue.
#[test]
fn an_unread_http2_body_stops_its_server() {
    const SIZE: usize = 32 << 20;
    let (port, written, release) = h2_server(SIZE);
    rsm_net::test_h2c_port(port);
    let mut p = processes("engine_child_entry", vec![]);
    let (page, _) = load(&mut p, &net(), &format!("http://127.0.0.1:{port}/"));
    pump_until(&mut p, Duration::from_secs(60), titled("parado"));
    // Hasta que el servidor deja de avanzar.
    let (mut seen, end) = (usize::MAX, Instant::now() + Duration::from_secs(30));
    while seen != written.load(Ordering::Acquire) && Instant::now() < end {
        seen = written.load(Ordering::Acquire);
        pump_until(&mut p, Duration::from_millis(500), |_| false);
    }
    assert!(seen < SIZE / 2, "{seen} de {SIZE} sin leer ({:?})", p.console(page));
    release.send(()).unwrap();
    let mut title = String::new();
    pump_until(&mut p, Duration::from_secs(120), |e| {
        if let PageEvent::Title { title: t, .. } = e {
            title = t.clone();
        }
        title.starts_with("fin ")
    });
    assert_eq!(title, format!("fin {SIZE}"), "{:?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un cuerpo que la pagina lee despacio (o no lee) no se descarga mucho mas alla de lo leido: el
/// servidor deja de poder escribir. Al leerlo llega entero, y cancelarlo corta la descarga.
#[test]
fn a_slowly_read_body_is_not_downloaded_ahead() {
    const SIZE: usize = 32 << 20;
    let (port, written, release) = big_server(SIZE);
    let mut p = processes("engine_child_entry", vec![]);
    let (page, _) = load(&mut p, &net(), &format!("http://127.0.0.1:{port}/"));
    pump_until(&mut p, Duration::from_secs(60), titled("parado"));
    // Hasta que el servidor deja de avanzar.
    let total = || written.lock().unwrap().values().sum::<usize>();
    let (mut last, end) = (usize::MAX, Instant::now() + Duration::from_secs(30));
    while last != total() && Instant::now() < end {
        last = total();
        pump_until(&mut p, Duration::from_millis(500), |_| false);
    }
    for name in ["flujo", "entero", "copia", "cancelado", "worker"] {
        let n = written.lock().unwrap().get(name).copied().unwrap_or(0);
        assert!(n < SIZE / 2, "{name}: {n} de {SIZE} sin leer ({:?})", p.console(page));
    }
    release.send(()).unwrap();
    let mut title = String::new();
    pump_until(&mut p, Duration::from_secs(120), |e| {
        if let PageEvent::Title { title: t, .. } = e {
            title = t.clone();
        }
        title.starts_with("fin ")
    });
    assert_eq!(title, format!("fin {SIZE} {SIZE} {SIZE} {SIZE} no"), "{:?}", p.console(page));
    // Ninguna queda a medias, tampoco la cancelada.
    let end = Instant::now() + Duration::from_secs(60);
    while p.page_fetches(page) > 0 && Instant::now() < end {
        pump_until(&mut p, Duration::from_millis(100), |_| false);
    }
    assert_eq!(p.page_fetches(page), 0);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}
