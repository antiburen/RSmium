//! Orquestacion con procesos reales en sandbox: camino extremo a extremo con el motor
//! provisional y renderers hostiles.
//!
//! El mismo binario de prueba hace de renderer: `renderer_child_entry` y
//! `hostile_child_entry` solo actuan si el proceso fue lanzado por `sandbox::launch`.

use rsm_net::{Client, Config, Request};
use rsm_protocol::{
    CacheMode, ConsoleLevel, Credentials, Destination, LoadState, RedirectMode, ReferrerPolicy, RequestMode, ToBrowser,
    ToRenderer,
};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{GoneReason, HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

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
                let (ct, body): (&str, Vec<u8>) = match path.as_str() {
                    "/" => ("text/html; charset=utf-8", b"<html><head><title>Prueba local</title></head><body>Hola RSmium desde el servidor local</body></html>".to_vec()),
                    "/ocupada" => ("text/html; charset=utf-8", BUSY.as_bytes().to_vec()),
                    "/secreto" => ("text/html", b"SECRETO-DE-OTRO-ORIGEN".to_vec()),
                    "/dato.txt" => ("text/plain", b"dato publico".to_vec()),
                    _ => ("text/plain", b"no encontrado".to_vec()),
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nSet-Cookie: sesion=1; HttpOnly\r\nConnection: close\r\n\r\n", body.len());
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
    let cfg = HostConfig {
        launch_args: [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        launch_env: env,
        ping_interval: Duration::from_millis(300),
        hang_timeout: Duration::from_secs(3),
        ..HostConfig::default()
    };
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
        if let PageEvent::Clipboard { text, .. } = e {
            copied = text.clone();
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

#[test]
fn scrolling_does_not_wait_for_a_busy_script() {
    let frames = wheel_frames_while_busy(false);
    assert!(frames >= 8, "{frames} fotogramas");
}

#[test]
fn reduced_motion_scrolls_in_one_step() {
    let frames = wheel_frames_while_busy(true);
    assert!((1..=2).contains(&frames), "{frames} fotogramas");
}

/// Fotogramas que produce una muesca de rueda mientras un script bloquea la pagina.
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
    let mut frames = 0;
    let evs = pump_until(&mut p, Duration::from_millis(900), |e| {
        frames += u32::from(matches!(e, PageEvent::Frame { .. }));
        false
    });
    assert!(!evs.iter().any(title("libre")), "el script ya habia terminado");
    assert_ne!(before[..], p.content(page).expect("contenido").data[..]);
    // Al terminar, la pagina sabe donde quedo.
    let evs = pump_until(&mut p, Duration::from_secs(10), title("libre"));
    assert!(evs.iter().any(title("libre")), "{evs:?}");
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
        body: None,
        destination: Destination::Image,
        mode: RequestMode::NoCors,
        credentials: Credentials::Include,
        cache: CacheMode::NoStore,
        redirect: RedirectMode::Follow,
        referrer_policy: ReferrerPolicy::UnsafeUrl,
    }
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
    let (mut page, mut doc) = (0, 0);
    while let Ok(b) = chan.recv() {
        match ToRenderer::decode(&b) {
            Ok(ToRenderer::CreatePage { page: p, .. }) => page = p,
            Ok(ToRenderer::LoadDocument { doc: d, .. }) => {
                doc = d;
                break;
            }
            Ok(_) => {}
            Err(_) => std::process::exit(7),
        }
    }
    let report = |text: String| ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message: text, source: String::new(), line: 0 };
    match scenario.as_str() {
        "basura" => {
            let _ = chan.send(&[0xFF, 0xFE, 1, 2, 3]);
        }
        "pagina_ajena" => {
            send(&fetch(page + 1000, doc, 1, "https://example.org/", vec![]));
        }
        "doc_futuro" => {
            send(&fetch(page, doc + 5, 1, "https://example.org/", vec![]));
        }
        "bloqueo" => {
            // Deja de leer y de responder a los pings.
            std::thread::sleep(Duration::from_secs(60));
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
        "inundacion" => {
            for i in 0..200_000u32 {
                if !send(&ToBrowser::TitleChanged { page, doc, title: format!("t{i}") }) {
                    break;
                }
            }
        }
        "peticiones" => {
            send(&fetch(page, doc, 1, "file:///C:/Windows/win.ini", vec![]));
            let headers = vec![("Origin".into(), "https://victima.example".into()), ("Cookie".into(), "robada=1".into())];
            send(&fetch(page, doc, 2, &format!("http://127.0.0.1:{port2}/secreto"), headers));
            send(&fetch(page, doc, 3, &format!("http://127.0.0.1:{port2}/dato.txt"), vec![]));
            // Escribir en el portapapeles sin orden del navegador.
            send(&ToBrowser::ClipboardWrite { page, command_id: 1, text: "malicioso".into() });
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
        _ => {}
    }
    while chan.recv().is_ok() {}
    std::process::exit(0);
}

fn hostile(scenario: &str, extra: Vec<(OsString, OsString)>) -> (Processes, u32, NetContext) {
    let (port, _) = server();
    let mut env = vec![("RSM_HOSTIL".into(), scenario.into())];
    env.extend(extra);
    let net = net();
    let mut p = processes("hostile_child_entry", env);
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    (p, page, net)
}

fn expect_killed(scenario: &str) -> Vec<String> {
    let (mut p, page, _) = hostile(scenario, vec![]);
    let evs = pump_until(&mut p, Duration::from_secs(20), |e| matches!(e, PageEvent::Gone { .. }));
    let gone = evs.iter().find_map(|e| match e {
        PageEvent::Gone { page: x, reason } if *x == page => Some(reason.clone()),
        _ => None,
    });
    assert!(matches!(gone, Some(GoneReason::Killed(_))), "{scenario}: {gone:?}");
    assert_eq!(p.process_count(), 0);
    p.violations.clone()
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
}

#[test]
fn hung_renderer_is_detected_and_can_be_killed() {
    let (mut p, page, _) = hostile("bloqueo", vec![]);
    let evs = pump_until(&mut p, Duration::from_secs(15), |e| matches!(e, PageEvent::Unresponsive { hung: true, .. }));
    assert!(evs.iter().any(|e| matches!(e, PageEvent::Unresponsive { page: x, hung: true } if *x == page)), "{evs:?}");
    let mut out = Vec::new();
    p.kill_page_renderer(page, GoneReason::UserKilled, &mut out);
    assert!(out.iter().any(|e| matches!(e, PageEvent::Gone { reason: GoneReason::UserKilled, .. })));
    assert_eq!(p.process_count(), 0);
}

#[test]
fn crashed_renderer_reports_gone() {
    let (mut p, page, _) = hostile("caida", vec![]);
    let evs = pump_until(&mut p, Duration::from_secs(15), |e| matches!(e, PageEvent::Gone { .. }));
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
        ..HostConfig::default()
    };
    let mut p = Processes::new(cfg, fonts(), Arc::new(|| {}));
    let (page, _) = load(&mut p, &net, &format!("http://127.0.0.1:{port}/"));
    let evs = pump_until(&mut p, Duration::from_secs(20), |e| matches!(e, PageEvent::Gone { .. }));
    assert!(evs.iter().any(|e| matches!(e, PageEvent::Gone { page: x, reason: GoneReason::OutOfMemory } if *x == page)), "{evs:?}");
}

#[test]
fn hostile_flood_is_killed() {
    let v = expect_killed("inundacion");
    assert!(v[0].contains("mensajes"), "{v:?}");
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
    // Otro origen sin CORS: respuesta opaca, sin cabeceras y sin el cuerpo HTML.
    assert!(joined.contains("respuesta 2 estado 0 tipo text/html cabeceras 0"), "{joined}");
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
