//! `<input type=file>` frente a un renderer hostil, con procesos reales en sandbox.
//!
//! El mismo binario de prueba hace de renderer (`hostile_child_entry`, solo si lo lanzo
//! `sandbox::launch`). El renderer no conoce rutas: pide el selector, y lee o envia por el numero
//! de un permiso. Se comprueba que sin gesto no hay selector, que un clic no da dos, que no se lee
//! un permiso que no existe ni fuera del archivo, que un mensaje que no cabe en los topes o de
//! otra pagina acaba con el renderer, y que ni pedir sin recoger ni enviar muchas veces un archivo
//! hace crecer al navegador mas alla de sus topes.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_protocol::{
    CacheMode, ConsoleLevel, Credentials, Destination, FetchPriority, FileSpan, InputEvent, Modifiers, MouseButton, RedirectMode, ReferrerPolicy, RequestMode,
    ToBrowser, ToRenderer,
};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{GoneReason, HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey, TestDelivery};
use rsmium::storage::LocalStorage;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Proceso de GPU real en estas pruebas: el navegador lo lleva activado por defecto.
#[test]
fn gpu_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::gpu::child_entry();
    }
}

#[test]
fn hostile_child_entry() {
    if sandbox::is_sandboxed_child() {
        hostile_main();
    }
}

const SCENARIO: &str = "RSM_HOSTIL_ARCHIVOS";

/// Cuerpos de las peticiones con `POST` que llegaron.
type Posts = Arc<Mutex<Vec<Vec<u8>>>>;
/// Cuantas de ellas puede contestar ya el servidor.
type Answers = Arc<(Mutex<usize>, Condvar)>;

fn server(answers: Answers) -> (u16, Posts) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let posts: Posts = Arc::default();
    let kept = posts.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let (posts, answers) = (kept.clone(), answers.clone());
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                let end = loop {
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                let length: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                while buf.len() < end + length {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                if head.starts_with("post ") {
                    let nth = {
                        let mut posts = posts.lock().unwrap();
                        posts.push(buf[end..].to_vec());
                        posts.len()
                    };
                    let (allowed, told) = &*answers;
                    drop(told.wait_while(allowed.lock().unwrap(), |n| *n < nth));
                }
                let body = b"<!doctype html><title>x</title>";
                let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(out.as_bytes()).and_then(|_| s.write_all(body));
            });
        }
    });
    (port, posts)
}

fn start(scenario: &str) -> (Processes, u32, Posts) {
    // Se contestan todas en cuanto llegan.
    start_with(scenario, Arc::new((Mutex::new(usize::MAX), Condvar::new())), |_| {})
}

fn start_with(scenario: &str, answers: Answers, tweak: impl FnOnce(&mut HostConfig)) -> (Processes, u32, Posts) {
    let (port, posts) = server(answers);
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
    let mut cfg = HostConfig {
        launch_args: ["hostile_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        launch_env: vec![(OsString::from(SCENARIO), OsString::from(scenario))],
        // Un renderer que tarda con la maquina cargada no deja de contestar.
        freeze_timeout: Duration::from_secs(120),
        hang_timeout: Duration::from_secs(120),
        ..HostConfig::default()
    };
    tweak(&mut cfg);
    let mut p = Processes::new(cfg, Arc::new(FontShare::system()), Arc::new(|| {}));
    let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
    let (head, body, _) = net.client.fetch(Request::navigate(url)).collect().unwrap();
    let options = PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true };
    let page = p.create_page(options).unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);
    (p, page, posts)
}

/// Atiende al navegador hasta que `done`; el plazo solo protege de una prueba colgada.
fn pump(p: &mut Processes, mut done: impl FnMut(&Processes, &[PageEvent]) -> bool) -> Vec<PageEvent> {
    let end = Instant::now() + Duration::from_secs(120);
    let mut all = Vec::new();
    while !done(p, &all) {
        assert!(Instant::now() < end, "sin respuesta");
        p.wait(Duration::from_millis(50));
        p.poll(&mut all);
    }
    all
}

fn said(p: &Processes, page: u32, what: &str) -> bool {
    p.console(page).iter().any(|l| l.contains(what))
}

#[test]
fn a_renderer_reads_only_what_the_user_chose() {
    let dir = std::env::temp_dir().join(format!("rsmium-hostil-archivos-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("elegido.txt");
    std::fs::write(&file, b"0123456789").unwrap();
    let (mut p, page, posts) = start("lee");

    // Sin gesto no hay selector.
    let evs = pump(&mut p, |p, _| said(p, page, "sin gesto: nada"));
    assert!(!evs.iter().any(|e| matches!(e, PageEvent::FileChooser { .. })), "{evs:?}");

    p.input(page, InputEvent::MouseDown { button: MouseButton::Left, x: 10, y: 10, clicks: 1, mods: Modifiers::default() });
    let evs = pump(&mut p, |p, e| said(p, page, "segundo: nada") && e.iter().any(|e| matches!(e, PageEvent::FileChooser { .. })));
    let choosers: Vec<u32> = evs
        .iter()
        .filter_map(|e| match e {
            PageEvent::FileChooser { chooser, .. } => Some(*chooser),
            _ => None,
        })
        .collect();
    assert_eq!(choosers.len(), 1, "un clic, un selector: {evs:?}");
    p.files_chosen(choosers[0], Some(vec![file]));

    pump(&mut p, |p, _| said(p, page, "fin"));
    let console = p.console(page).join("\n");
    let _ = std::fs::remove_dir_all(&dir);
    for want in [
        "elegido elegido.txt 10 text/plain",
        "leido 2345",
        "ajeno: nada",
        "fuera: nada",
        "largo: nada",
        "envio ajeno: fallo",
        "envio fuera: fallo",
        "envio bueno: 200",
    ] {
        assert!(console.contains(want), "falta «{want}»:\n{console}");
    }
    assert!(!console.contains("MAL"), "{console}");
    assert_eq!(*posts.lock().unwrap(), [b"<2345>".to_vec()]);
}

/// Pulsa en la pagina y da `file` al selector que abre.
fn pick(p: &mut Processes, page: u32, file: std::path::PathBuf) {
    p.input(page, InputEvent::MouseDown { button: MouseButton::Left, x: 10, y: 10, clicks: 1, mods: Modifiers::default() });
    let evs = pump(p, |_, e| e.iter().any(|e| matches!(e, PageEvent::FileChooser { .. })));
    let chooser = evs.iter().find_map(|e| match e {
        PageEvent::FileChooser { chooser, .. } => Some(*chooser),
        _ => None,
    });
    p.files_chosen(chooser.unwrap(), Some(vec![file]));
    pump(p, |p, _| said(p, page, "elegido"));
}

/// Una carpeta propia de la prueba `name` con un archivo de `len` bytes.
fn file_of(name: &str, len: usize) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("rsmium-hostil-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("grande.bin");
    std::fs::write(&file, vec![7u8; len]).unwrap();
    (dir, file)
}

#[test]
fn reads_that_are_not_collected_wait_instead_of_piling_up() {
    let (dir, file) = file_of("lecturas", 2 << 20);
    let (mut p, page, _) = start("no_recoge");
    pick(&mut p, page, file);
    // Lo que va en orden deja de salir; la entrada, que es un control, si le llega.
    p.set_delivery(page, TestDelivery::Stalled);
    p.input(page, InputEvent::MouseDown { button: MouseButton::Left, x: 20, y: 20, clicks: 1, mods: Modifiers::default() });
    // Las 64 lecturas de 1 MiB llegaron: 16 MiB leidos y esperando salir, y las demas sin empezar.
    pump(&mut p, |p, _| p.file_reads(page) == (16 << 20, 48) && p.queued_total() >= 16 << 20);
    assert!(p.queued_total() < 17 << 20, "{}", p.queued_total());
    // Al recoger salen todas.
    p.set_delivery(page, TestDelivery::Normal);
    pump(&mut p, |p, _| said(p, page, "llegaron 64"));
    assert_eq!(p.file_reads(page), (0, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bodies_with_files_take_turns_in_the_upload_budget() {
    let (dir, file) = file_of("envios", 3 << 20);
    let answers: Answers = Arc::new((Mutex::new(0), Condvar::new()));
    // Por sitio, la mitad: 4 MiB, donde solo cabe un cuerpo de 3 MiB a la vez.
    let (mut p, page, posts) = start_with("envios", answers.clone(), |c| c.upload_budget = 8 << 20);
    pick(&mut p, page, file);
    p.input(page, InputEvent::MouseDown { button: MouseButton::Left, x: 20, y: 20, clicks: 1, mods: Modifiers::default() });
    pump(&mut p, |p, _| said(p, page, "pedidos") && !posts.lock().unwrap().is_empty());
    // El primero salio y ocupa su sitio hasta que la red lo suelta; los otros dos ni se juntan.
    assert_eq!((posts.lock().unwrap().len(), p.uploads_waiting(page)), (1, 2));
    // El que no cabria nunca no espera: falla.
    pump(&mut p, |p, _| said(p, page, "doble: fallo"));
    for n in 1..=3 {
        *answers.0.lock().unwrap() = n;
        answers.1.notify_all();
        pump(&mut p, |p, _| said(p, page, &format!("enviado {}", 30 + n)));
    }
    assert_eq!(p.uploads_waiting(page), 0);
    let posts = posts.lock().unwrap();
    assert_eq!(posts.len(), 3);
    assert!(posts.iter().all(|b| b.len() == (3 << 20) + 2 && b[1..b.len() - 1].iter().all(|&x| x == 7)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn messages_over_the_limits_or_of_another_page_kill_the_renderer() {
    for scenario in ["accept_enorme", "lectura_enorme", "lectura_vacia", "rango_tras_el_cuerpo", "rango_vacio", "pagina_ajena"] {
        let (mut p, page, posts) = start(scenario);
        let evs = pump(&mut p, |_, e| e.iter().any(|e| matches!(e, PageEvent::Gone { .. })));
        let gone = evs.iter().find_map(|e| match e {
            PageEvent::Gone { page: x, reason } if *x == page => Some(reason.clone()),
            _ => None,
        });
        assert!(matches!(gone, Some(GoneReason::Killed(_))), "{scenario}: {gone:?}");
        assert!(!evs.iter().any(|e| matches!(e, PageEvent::FileChooser { .. })), "{scenario}");
        assert!(posts.lock().unwrap().is_empty(), "{scenario}");
    }
}

fn hostile_main() -> ! {
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = sandbox::child_channel(rsmium::renderer::channel_limits()).unwrap();
    let scenario = std::env::var(SCENARIO).unwrap_or_default();
    let send = |m: &ToBrowser| chan.send(&m.encode()).is_ok();
    let recv = || match chan.recv() {
        Ok(b) => match ToRenderer::decode(&b) {
            Ok(m) => m,
            Err(_) => std::process::exit(7),
        },
        Err(_) => std::process::exit(0),
    };
    send(&ToBrowser::Hello { version: rsm_protocol::PROTOCOL_VERSION });
    let mut page = 0;
    let (doc, url) = loop {
        match recv() {
            ToRenderer::CreatePage { page: p, .. } => page = p,
            ToRenderer::LoadDocument { doc, response, .. } => break (doc, response.url),
            _ => {}
        }
    };
    // Lo siguiente que el navegador contesta sobre archivos o peticiones; lo demas se atiende o se deja.
    let next = || loop {
        match recv() {
            ToRenderer::Ping { seq } => {
                send(&ToBrowser::Pong { seq });
            }
            m @ (ToRenderer::Input { .. }
            | ToRenderer::FileChosen { .. }
            | ToRenderer::FileData { .. }
            | ToRenderer::NetResponse { .. }
            | ToRenderer::NetEnd { .. }) => break m,
            _ => {}
        }
    };
    let say = |text: String| {
        send(&ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message: text, source: String::new(), line: 0 });
    };
    let choose = |request: u32, accept: String| {
        send(&ToBrowser::FileChoose { page, doc, request, multiple: false, directory: false, accept });
    };
    let read = |request: u32, file: u64, offset: u64, len: u32| {
        send(&ToBrowser::FileRead { page, doc, request, file, offset, len });
    };
    let post = |request: u32, body: &[u8], files: Vec<FileSpan>| {
        send(&ToBrowser::Fetch {
            page,
            doc,
            request,
            url: format!("{url}envio"),
            method: "POST".into(),
            headers: Vec::new(),
            body: Some(rsm_protocol::Bytes(body.to_vec())),
            destination: Destination::Empty,
            mode: RequestMode::Cors,
            credentials: Credentials::SameOrigin,
            cache: CacheMode::Default,
            redirect: RedirectMode::Follow,
            referrer_policy: ReferrerPolicy::Default,
            keepalive: false,
            csp_src: Vec::new(),
            worker: 0,
            paced: false,
            priority: FetchPriority::Auto,
            upload: None,
            progress: false,
            files,
        });
    };
    let span = |at: u64, file: u64, offset: u64, len: u64| FileSpan { at, file, offset, len };
    // El archivo que da el selector que abre el primer clic: su permiso.
    let chosen = || {
        while !matches!(next(), ToRenderer::Input { .. }) {}
        choose(1, String::new());
        let id = loop {
            if let ToRenderer::FileChosen { files: Some(files), .. } = next() {
                break files[0].id;
            }
        };
        say("elegido".into());
        while !matches!(next(), ToRenderer::Input { .. }) {}
        id
    };
    match scenario.as_str() {
        "no_recoge" => {
            let id = chosen();
            for request in 0..64 {
                read(100 + request, id, 0, 1 << 20);
            }
            let mut got = 0;
            while got < 64 {
                if let ToRenderer::FileData { data: Some(data), .. } = next() {
                    got += u32::from(data.0.len() == 1 << 20);
                }
            }
            say(format!("llegaron {got}"));
        }
        "envios" => {
            let id = chosen();
            let whole = || span(1, id, 0, 3 << 20);
            for request in 31..=33 {
                post(request, b"<>", vec![whole()]);
            }
            post(40, b"<>", vec![whole(), whole()]);
            say("pedidos".into());
            let mut done = 0;
            while done < 4 {
                match next() {
                    ToRenderer::NetResponse { request, .. } => say(format!("enviado {request}")),
                    ToRenderer::NetEnd { request: 40, error: Some(_), .. } => say("doble: fallo".into()),
                    _ => continue,
                }
                done += 1;
            }
        }
        "accept_enorme" => choose(1, "x".repeat(rsm_protocol::limits::MAX_ACCEPT + 1)),
        "lectura_enorme" => read(1, 1, 0, rsm_protocol::limits::MAX_DATA_CHUNK as u32 + 1),
        "lectura_vacia" => read(1, 1, 0, 0),
        "rango_tras_el_cuerpo" => post(1, b"<>", vec![span(3, 1, 0, 1)]),
        "rango_vacio" => post(1, b"<>", vec![span(1, 1, 0, 0)]),
        "pagina_ajena" => {
            send(&ToBrowser::FileRead { page: page + 1000, doc, request: 1, file: 1, offset: 0, len: 1 });
        }
        _ => {
            choose(1, String::new());
            loop {
                if let ToRenderer::FileChosen { request: 1, files, .. } = next() {
                    say(if files.is_none() { "sin gesto: nada" } else { "MAL sin gesto" }.into());
                    break;
                }
            }
            while !matches!(next(), ToRenderer::Input { .. }) {}
            choose(2, String::new());
            choose(3, String::new());
            let (mut id, mut answered) = (0, false);
            while id == 0 || !answered {
                match next() {
                    ToRenderer::FileChosen { request: 3, files, .. } => {
                        answered = true;
                        say(if files.is_none() { "segundo: nada" } else { "MAL segundo" }.into());
                    }
                    ToRenderer::FileChosen { request: 2, files: Some(files), .. } => {
                        let f = &files[0];
                        id = f.id;
                        say(format!("elegido {} {} {}", f.name, f.size, f.mime));
                    }
                    _ => {}
                }
            }
            let answer = |request: u32| loop {
                if let ToRenderer::FileData { request: r, data, .. } = next()
                    && r == request
                {
                    break data.map(|b| b.0);
                }
            };
            read(10, id, 2, 4);
            say(answer(10).map_or("MAL sin datos".into(), |d| format!("leido {}", String::from_utf8_lossy(&d))));
            for (request, name, file, offset, len) in [(11, "ajeno", id + 1000, 0, 1), (12, "fuera", id, 11, 1), (13, "largo", id, 0, 11)] {
                read(request, file, offset, len);
                say(match answer(request) {
                    None => format!("{name}: nada"),
                    Some(d) => format!("MAL {name} {d:?}"),
                });
            }
            let outcome = |request: u32| loop {
                match next() {
                    ToRenderer::NetResponse { request: r, head, .. } if r == request => break head.status.to_string(),
                    ToRenderer::NetEnd { request: r, error: Some(_), .. } if r == request => break "fallo".into(),
                    _ => {}
                }
            };
            post(20, b"<>", vec![span(1, id + 1000, 0, 1)]);
            say(format!("envio ajeno: {}", outcome(20)));
            post(21, b"<>", vec![span(1, id, 8, 5)]);
            say(format!("envio fuera: {}", outcome(21)));
            post(22, b"<>", vec![span(1, id, 2, 4)]);
            say(format!("envio bueno: {}", outcome(22)));
            say("fin".into());
        }
    }
    loop {
        if let ToRenderer::Ping { seq } = recv() {
            send(&ToBrowser::Pong { seq });
        }
    }
}
