//! Envio de archivos grandes desde disco, con un renderer en sandbox y un servidor en loopback.
//!
//! El mismo binario de prueba hace de renderer (`stream_child_entry`, solo si lo lanzo
//! `sandbox::launch`): elige un archivo y lo envia por su permiso. Se comprueba que llega entero sin
//! pasar por la memoria, que si cambia la peticion falla en vez de mandar otra cosa, que una
//! redireccion lo vuelve a leer y que abandonar la peticion o cerrar la pagina lo suelta.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_protocol::{
    CacheMode, ConsoleLevel, Credentials, Destination, FetchPriority, FileSpan, InputEvent, Modifiers, MouseButton, RedirectMode, ReferrerPolicy, RequestMode,
    ToBrowser, ToRenderer,
};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[test]
fn gpu_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::gpu::child_entry();
    }
}

#[test]
fn stream_child_entry() {
    if sandbox::is_sandboxed_child() {
        renderer_main();
    }
}

/// A que ruta envia el renderer el archivo.
const PATH: &str = "RSM_ENVIO_RUTA";

/// Lo que el servidor vio de un envio.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    announced: u64,
    received: u64,
    /// Los primeros bytes distintos de cero: donde estaban y cuales eran.
    marks: Vec<(u64, u8)>,
}

/// Lo que comparten la prueba y su servidor.
#[derive(Default)]
struct Server {
    /// Envios terminados (enteros o cortados).
    seen: Mutex<Vec<Seen>>,
    /// Envios que ya llegaron a donde se paran.
    waiting: Mutex<usize>,
    open: (Mutex<bool>, Condvar),
}

impl Server {
    fn hold(&self) {
        *self.waiting.lock().unwrap() += 1;
        let (open, told) = &self.open;
        drop(told.wait_while(open.lock().unwrap(), |o| !*o));
    }

    fn release(&self) {
        *self.open.0.lock().unwrap() = true;
        self.open.1.notify_all();
    }

    fn waiting(&self) -> usize {
        *self.waiting.lock().unwrap()
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

/// Lee del cuerpo hasta `until` bytes en total (o hasta que se corte), sin guardarlo.
fn drain(s: &mut TcpStream, seen: &mut Seen, until: u64) {
    let (mut buf, zeros) = (vec![0u8; 64 << 10], vec![0u8; 64 << 10]);
    while seen.received < until {
        let want = buf.len().min((until - seen.received) as usize);
        let Ok(n @ 1..) = s.read(&mut buf[..want]) else { return };
        if buf[..n] != zeros[..n] {
            for (i, &b) in buf[..n].iter().enumerate() {
                if b != 0 && seen.marks.len() < 32 {
                    seen.marks.push((seen.received + i as u64, b));
                }
            }
        }
        seen.received += n as u64;
    }
}

fn answer(s: &mut TcpStream, status: &str, extra: &str, body: &str) {
    let out = format!("HTTP/1.1 {status}\r\n{extra}Content-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    let _ = s.write_all(out.as_bytes());
}

fn serve(mut s: TcpStream, server: &Server) {
    let (mut head, mut b) = (Vec::new(), [0u8; 1]);
    while !head.ends_with(b"\r\n\r\n") {
        if !matches!(s.read(&mut b), Ok(1)) {
            return;
        }
        head.push(b[0]);
    }
    let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
    if head.starts_with("get ") {
        return answer(&mut s, "200 OK", "", "<!doctype html><title>x</title>");
    }
    let path = head.split_whitespace().nth(1).unwrap_or_default().to_string();
    let announced = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    let mut seen = Seen { path: path.clone(), announced, received: 0, marks: Vec::new() };
    match path.as_str() {
        // Se para con el primer MiB leido.
        "/pausa" => {
            drain(&mut s, &mut seen, 1 << 20);
            server.hold();
        }
        // No lee nada mas.
        "/nunca" => server.hold(),
        _ => {}
    }
    drain(&mut s, &mut seen, announced);
    let whole = seen.received == announced;
    server.seen.lock().unwrap().push(seen);
    if !whole {
        return;
    }
    if path == "/redirige" {
        server.hold();
        answer(&mut s, "307 Temporary Redirect", "Location: /cuenta\r\n", "");
    } else {
        answer(&mut s, "200 OK", "", "bien");
    }
}

struct Run {
    p: Processes,
    page: u32,
    server: Arc<Server>,
    dir: PathBuf,
    file: PathBuf,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.server.release();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Disperso si el sistema quiere: si no, ocupa lo que mide mientras dura la prueba.
// Acaba en el acto: aunque heredara el canal de un renderer a medio crear, no lo retiene.
#[allow(clippy::disallowed_methods)]
fn mark_sparse(file: &Path) {
    let _ = std::process::Command::new("fsutil").args(["sparse", "setflag"]).arg(file).output();
}

/// Un archivo disperso de `len` bytes en una carpeta propia, con marcas al principio, en medio y al
/// final; una pagina que lo eligio y esta enviandolo a `path`.
fn start(name: &str, len: u64, path: &str) -> Run {
    let dir = std::env::temp_dir().join(format!("rsmium-envio-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("grande.bin");
    let mut f = std::fs::File::create(&file).unwrap();
    mark_sparse(&file);
    f.set_len(len).unwrap();
    for (at, mark) in [(0, b"INI"), (len / 2, b"MED"), (len - 3, b"FIN")] {
        f.seek(SeekFrom::Start(at)).unwrap();
        f.write_all(mark).unwrap();
    }
    drop(f);

    let server = Arc::new(Server::default());
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let serving = server.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(s) = s else { continue };
            let server = serving.clone();
            std::thread::spawn(move || serve(s, &server));
        }
    });
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
    let cfg = HostConfig {
        launch_args: ["stream_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        launch_env: vec![(OsString::from(PATH), OsString::from(path))],
        // Un renderer que tarda con la maquina cargada no deja de contestar.
        freeze_timeout: Duration::from_secs(600),
        hang_timeout: Duration::from_secs(600),
        ..HostConfig::default()
    };
    let mut p = Processes::new(cfg, Arc::new(FontShare::system()), Arc::new(|| {}));
    let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
    let (head, body, _) = net.client.fetch(Request::navigate(url)).collect().unwrap();
    let options = PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true };
    let page = p.create_page(options).unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);

    let mut run = Run { p, page, server, dir, file };
    run.click();
    let evs = run.pump(|_, e| e.iter().any(|e| matches!(e, PageEvent::FileChooser { .. })));
    let chooser = evs.iter().find_map(|e| match e {
        PageEvent::FileChooser { chooser, .. } => Some(*chooser),
        _ => None,
    });
    run.p.files_chosen(chooser.unwrap(), Some(vec![run.file.clone()]));
    run.pump(|r, _| r.said("elegido"));
    run.click();
    run
}

impl Run {
    fn click(&mut self) {
        self.p.input(self.page, InputEvent::MouseDown { button: MouseButton::Left, x: 10, y: 10, clicks: 1, mods: Modifiers::default() });
    }

    /// Atiende al navegador hasta que `done`; el plazo solo protege de una prueba colgada.
    fn pump(&mut self, mut done: impl FnMut(&Run, &[PageEvent]) -> bool) -> Vec<PageEvent> {
        let end = Instant::now() + Duration::from_secs(600);
        let mut all = Vec::new();
        while !done(self, &all) {
            assert!(Instant::now() < end, "sin respuesta: {}", self.console());
            self.p.wait(Duration::from_millis(50));
            self.p.poll(&mut all);
        }
        all
    }

    fn console(&self) -> String {
        self.p.console(self.page).join("\n")
    }

    fn said(&self, what: &str) -> bool {
        self.console().contains(what)
    }

    /// Alguien tiene abierto el archivo.
    fn held(&self) -> bool {
        held(&self.file)
    }
}

/// Si no se puede abrir sin compartirlo con nadie.
fn held(file: &Path) -> bool {
    std::fs::OpenOptions::new().read(true).share_mode(0).open(file).is_err()
}

#[test]
fn a_file_over_a_gigabyte_is_sent_from_disk_without_holding_it() {
    let len = (1u64 << 30) + 12_345;
    let before = rsm_sys::process::current_memory_usage().unwrap().working_set;
    let mut run = start("enorme", len, "/cuenta");
    run.pump(|r, _| r.said("estado") || r.said("fallo"));
    let peak = rsm_sys::process::current_memory_usage().unwrap().peak_working_set;
    println!("memoria del navegador: {} MiB antes, {} MiB como mucho, enviando {} MiB", before >> 20, peak >> 20, len >> 20);
    assert!(run.said("estado 200"), "{}", run.console());
    // El progreso es de lo enviado y llega al total (con los dos bytes que lo rodean).
    run.pump(|r, _| r.said(&format!("subido {}", len + 2)));
    let seen = run.server.seen();
    assert_eq!((seen.len(), seen[0].announced, seen[0].received), (1, len + 2, len + 2), "{seen:?}");
    let mut want = vec![(0, b'<')];
    for (at, mark) in [(0, b"INI"), (len / 2, b"MED"), (len - 3, b"FIN")] {
        want.extend(mark.iter().enumerate().map(|(i, &b)| (1 + at + i as u64, b)));
    }
    want.push((len + 1, b'>'));
    assert_eq!(seen[0].marks, want);
    // Las demas pruebas de este binario usan archivos grandes a la vez: ninguna los tiene en memoria.
    assert!(peak < before + (256 << 20), "{} MiB", (peak - before) >> 20);
    assert!(!run.held());
}

#[test]
fn a_file_that_changes_mid_upload_fails_the_request() {
    let len = 200 << 20;
    let mut run = start("cambia", len, "/pausa");
    run.pump(|r, _| r.server.waiting() == 1);
    assert!(run.held());
    std::fs::OpenOptions::new().write(true).open(&run.file).unwrap().set_len(len - 1).unwrap();
    run.server.release();
    run.pump(|r, _| r.said("fallo") && !r.server.seen().is_empty());
    let seen = run.server.seen();
    // Se anuncio todo y se corto: ni relleno ni otra cosa, y no se repitio.
    assert_eq!((seen.len(), seen[0].announced), (1, len + 2), "{seen:?}");
    assert!(seen[0].received < len, "{seen:?}");
    assert!(!run.said("estado"), "{}", run.console());
    run.pump(|r, _| !r.held());
}

#[test]
fn a_repeated_request_reads_the_file_again() {
    let len = 100 << 20;
    // Sin cambios: la redireccion lleva otra vez el archivo entero.
    let mut run = start("repite", len, "/redirige");
    run.pump(|r, _| r.server.waiting() == 1);
    run.server.release();
    run.pump(|r, _| r.said("estado") || r.said("fallo"));
    let seen = run.server.seen();
    let got: Vec<_> = seen.iter().map(|s| (s.path.as_str(), s.received)).collect();
    assert_eq!(got, [("/redirige", len + 2), ("/cuenta", len + 2)], "{}", run.console());
    assert_eq!(seen[0].marks, seen[1].marks);
    drop(run);
    // Cambiado entre los dos envios: la peticion falla.
    let mut run = start("repite-cambiado", len, "/redirige");
    run.pump(|r, _| r.server.waiting() == 1);
    std::fs::OpenOptions::new().write(true).open(&run.file).unwrap().set_len(len + 1).unwrap();
    run.server.release();
    run.pump(|r, _| r.said("fallo"));
    assert!(run.server.seen().iter().all(|s| s.path == "/redirige" || s.received < s.announced), "{:?}", run.server.seen());
}

#[test]
fn cancelling_or_closing_releases_the_file() {
    for close in [false, true] {
        let mut run = start(if close { "cierra" } else { "cancela" }, 200 << 20, "/nunca");
        run.pump(|r, _| r.server.waiting() == 1 && r.held());
        if close {
            run.p.close_page(run.page);
        } else {
            run.click();
        }
        run.pump(|r, _| !r.held());
    }
}

// ---------- el renderer ----------

fn renderer_main() -> ! {
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = sandbox::child_channel(rsmium::renderer::channel_limits()).unwrap();
    let path = std::env::var(PATH).unwrap_or_default();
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
    let say = |text: String| {
        send(&ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message: text, source: String::new(), line: 0 });
    };
    let (mut clicks, mut chosen) = (0, None);
    loop {
        match recv() {
            ToRenderer::Ping { seq } => {
                send(&ToBrowser::Pong { seq });
            }
            ToRenderer::Input { .. } => {
                clicks += 1;
                match (clicks, chosen) {
                    (1, _) => {
                        send(&ToBrowser::FileChoose { page, doc, request: 1, multiple: false, directory: false, accept: String::new() });
                    }
                    (2, Some((file, len))) => {
                        send(&ToBrowser::Fetch {
                            page,
                            doc,
                            request: 7,
                            url: format!("{url}{}", path.trim_start_matches('/')),
                            method: "POST".into(),
                            headers: Vec::new(),
                            body: Some(rsm_protocol::Bytes(b"<>".to_vec())),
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
                            progress: true,
                            files: vec![FileSpan { at: 1, file, offset: 0, len }],
                        });
                    }
                    _ => {
                        send(&ToBrowser::CancelFetch { page, request: 7 });
                    }
                }
            }
            ToRenderer::FileChosen { files: Some(files), .. } => {
                chosen = Some((files[0].id, files[0].size));
                say("elegido".into());
            }
            ToRenderer::UploadSent { sent, .. } => say(format!("subido {sent}")),
            ToRenderer::NetResponse { head, .. } => say(format!("estado {}", head.status)),
            ToRenderer::NetEnd { error: Some(_), .. } => say("fallo".into()),
            _ => {}
        }
    }
}
