//! `SharedWorker` del lado del navegador, con un renderer que habla el protocolo a mano: el mismo
//! binario de prueba hace de renderer (`fake_child_entry`). El renderer pide lo que dice la URL de
//! su documento; como worker, contesta por cada puerto quien es.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_protocol::{Bytes, CacheMode, ConsoleLevel, Credentials, Destination, RedirectMode, ReferrerPolicy, RequestMode, ToBrowser, ToRenderer};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[test]
fn fake_child_entry() {
    if sandbox::is_sandboxed_child() {
        fake_main();
    }
}

// ---- el renderer falso ----

/// Lo que viaja por un puerto: una cadena de "structured clone" de un byte por caracter.
fn text(s: &str) -> Bytes {
    let mut b = vec![14u8];
    b.extend_from_slice(&(s.len() as u32).to_le_bytes());
    b.extend_from_slice(s.as_bytes());
    Bytes(b)
}

/// La pagina oculta de un worker: su nombre, su documento y, por cada puerto que le llego, su par.
struct Fake {
    name: String,
    url: String,
    doc: u64,
    ports: HashMap<u64, u64>,
    /// Lo que llego del script de un `blob:`.
    source: Option<Vec<u8>>,
}

fn fake_main() -> ! {
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = sandbox::child_channel(rsmium::renderer::channel_limits()).unwrap();
    let send = |m: &ToBrowser| chan.send(&m.encode()).is_ok();
    send(&ToBrowser::Hello { version: rsm_protocol::PROTOCOL_VERSION });
    let mut workers: HashMap<u32, Fake> = HashMap::new();
    // El ultimo documento de cada pagina.
    let mut documents: HashMap<u32, u64> = HashMap::new();
    let mut parts: HashMap<u32, Vec<u8>> = HashMap::new();
    while let Ok(b) = chan.recv() {
        let Ok(m) = ToRenderer::decode(&b) else { std::process::exit(7) };
        match m {
            ToRenderer::Ping { seq } => {
                send(&ToBrowser::Pong { seq });
            }
            ToRenderer::LoadDocument { page, doc, response, .. } => {
                let url = Url::parse(&response.url).unwrap();
                let before = documents.insert(page, doc);
                // La pagina oculta de un `blob:` lleva la URL de quien lo creo, pero no es su respuesta.
                if url.path() == "/p" && response.content_type == "text/html" {
                    // Lo que el documento retirado aun tenia en camino.
                    if let Some(before) = before.filter(|_| url.query().is_some_and(|q| q.contains("late="))) {
                        let script = format!("http://127.0.0.1:{}/w.js", url.port().unwrap());
                        send(&shared(page, before, 9, &script, "viejo", (3000, 3001)));
                    }
                    client(&send, page, doc, &url);
                }
            }
            ToRenderer::MessagePart { page, first, data } => {
                let held = parts.entry(page).or_default();
                if first {
                    held.clear();
                }
                held.extend_from_slice(&data.0);
            }
            ToRenderer::StartSharedWorker { page, doc, url, name, source, .. } => {
                let held = parts.remove(&page).unwrap_or_default();
                let source = source.map(|s| if s.0.is_empty() { held } else { s.0 });
                workers.insert(page, Fake { name, url, doc, ports: HashMap::new(), source });
            }
            // Lo que pide el worker `red` se contesta por sus puertos.
            ToRenderer::NetEnd { page, request, error, .. } => {
                if let Some(w) = workers.get(&page) {
                    w.tell(&send, page, &format!("net {request} {}", if error.is_some() { "no" } else { "si" }));
                    match request {
                        11 | 12 => {}
                        1 => _ = send(&w.fetch(page, 2, &w.url, Destination::Worker, 1)),
                        2 => hostile(&send, page, w),
                        _ => {}
                    }
                }
            }
            ToRenderer::WsFailed { page, socket, .. } => {
                if let Some(w) = workers.get(&page) {
                    w.tell(&send, page, &format!("ws {socket}"));
                }
            }
            // El worker termina justo cuando el navegador ya cerro su pagina.
            ToRenderer::ClosePage { page } => {
                if let Some(w) = workers.remove(&page)
                    && w.name == "tarde"
                {
                    send(&ToBrowser::SharedWorkerClosed { page, doc: w.doc, failed: true });
                    send(&ToBrowser::PortMessage { page, doc: w.doc, port: 1, data: text("tarde"), ports: Vec::new() });
                }
            }
            ToRenderer::SharedWorkerConnect { page, doc, port, peer } => {
                let Some(w) = workers.get_mut(&page) else { std::process::exit(8) };
                w.ports.insert(port, peer);
                match w.name.as_str() {
                    "falla" => {
                        send(&ToBrowser::SharedWorkerClosed { page, doc, failed: true });
                    }
                    "intruso" => {
                        send(&shared(page, doc, 0, "http://127.0.0.1/w.js", "otro", (1, 2)));
                    }
                    // Antes de pedir su script no puede pedir nada.
                    "red" => {
                        send(&w.fetch(page, 1, &w.url.replace("w.js?csp", "x?antes"), Destination::Empty, 0));
                    }
                    // Los de `blob:`, a su origen y fuera de el, diciendo ser el documento.
                    name @ ("hereda" | "libre") => {
                        let origin = Url::parse(w.url.trim_start_matches("blob:")).unwrap().origin().serialize();
                        let other = origin.replace("127.0.0.1", "localhost");
                        send(&w.fetch(page, 11, &format!("{origin}/x?dentro-{name}"), Destination::Empty, 0));
                        send(&w.fetch(page, 12, &format!("{other}/x?fuera-{name}"), Destination::Empty, 0));
                        let url = format!("{}/ws-{name}", other.replace("http:", "ws:"));
                        send(&ToBrowser::WsOpen { page, doc, socket: 3, worker: 0, url, protocols: Vec::new() });
                    }
                    _ => {}
                }
            }
            ToRenderer::PortMessage { page, doc, port, data, .. } => {
                if let Some(w) = workers.get(&page) {
                    if !w.ports.contains_key(&port) {
                        std::process::exit(9);
                    }
                    if w.name == "cierra" {
                        send(&ToBrowser::SharedWorkerClosed { page, doc, failed: false });
                        continue;
                    }
                    // Por todos: quien ya estaba se entera de cuantos son ahora.
                    let script = w.source.as_ref().map(|s| format!(" {}:{}", s.len(), String::from_utf8_lossy(&s[..s.len().min(24)])));
                    let reply = text(&format!("w{page} {} {}{}", w.name, w.ports.len(), script.unwrap_or_default()));
                    for &peer in w.ports.values() {
                        send(&ToBrowser::PortMessage { page, doc, port: peer, data: reply.clone(), ports: Vec::new() });
                    }
                } else {
                    let got = String::from_utf8_lossy(&data.0[5..]).to_string();
                    let message = format!("resp:r {port} {got}");
                    send(&ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message, source: String::new(), line: 0 });
                }
            }
            ToRenderer::SharedWorkerError { page, doc, id, .. } => {
                let message = format!("resp:e {id}");
                send(&ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message, source: String::new(), line: 0 });
            }
            _ => {}
        }
    }
    std::process::exit(0);
}

impl Fake {
    fn tell(&self, send: &impl Fn(&ToBrowser) -> bool, page: u32, what: &str) {
        for &peer in self.ports.values() {
            send(&ToBrowser::PortMessage { page, doc: self.doc, port: peer, data: text(what), ports: Vec::new() });
        }
    }

    fn fetch(&self, page: u32, request: rsm_protocol::RequestId, url: &str, destination: Destination, worker: u32) -> ToBrowser {
        ToBrowser::Fetch {
            page,
            doc: self.doc,
            request,
            url: url.to_string(),
            method: "GET".into(),
            headers: Vec::new(),
            upload: None,
            files: Vec::new(),
            progress: false,
            body: None,
            destination,
            mode: if destination == Destination::Worker { RequestMode::SameOrigin } else { RequestMode::NoCors },
            credentials: Credentials::SameOrigin,
            cache: CacheMode::NoStore,
            redirect: RedirectMode::Follow,
            referrer_policy: ReferrerPolicy::Default,
            keepalive: false,
            csp_src: Vec::new(),
            worker,
            paced: false,
            priority: rsm_protocol::FetchPriority::Auto,
        }
    }
}

/// Un renderer que no cumple la `connect-src 'self'` de la respuesta del script: pide fuera,
/// dice ser el documento u otro worker, redirige y abre WebSockets. `3` es lo unico permitido.
fn hostile(send: &impl Fn(&ToBrowser) -> bool, page: u32, w: &Fake) {
    let own = w.url.replace("w.js?csp", "");
    let other = own.replace("127.0.0.1", "localhost");
    for (request, url, worker) in
        [(3, format!("{own}x?propio"), 1), (4, format!("{other}x?ajeno"), 0), (5, format!("{own}redir"), 1), (6, format!("{other}x?otro"), 99)]
    {
        send(&w.fetch(page, request, &url, Destination::Empty, worker));
    }
    for (socket, base) in [(1, &other), (2, &own)] {
        let url = format!("{}ws-{socket}", base.replace("http:", "ws:"));
        send(&ToBrowser::WsOpen { page, doc: w.doc, socket, worker: 0, url, protocols: Vec::new() });
    }
}

fn shared(page: u32, doc: u64, id: u32, url: &str, name: &str, port: (u64, u64)) -> ToBrowser {
    ToBrowser::SharedWorker {
        page,
        doc,
        id,
        url: url.to_string(),
        name: name.to_string(),
        module: false,
        credentials: Credentials::SameOrigin,
        port: port.0,
        peer: port.1,
        csp_src: Vec::new(),
        source: None,
    }
}

/// Lo que pide el documento: ordenes `clave=nombre` separadas por `&`; tras `&embed=host!` va la
/// consulta de un marco de ese host, que se crea.
fn client(send: &impl Fn(&ToBrowser) -> bool, page: u32, doc: u64, url: &Url) {
    let query = url.query().unwrap_or("");
    let (own, frame) = match query.split_once("&embed=") {
        Some((own, frame)) => (own, frame.split_once('!')),
        None => (query, None),
    };
    let port = url.port().unwrap();
    let origin = |host: &str| format!("http://{host}:{port}");
    let script = format!("{}/w.js", origin(url.host_str().unwrap()));
    let mut k = 0u64;
    for order in own.split('&').filter(|o| !o.is_empty()) {
        let (what, name) = order.split_once('=').unwrap_or((order, ""));
        // No son ordenes: las leen el servidor de la pagina y quien la carga.
        if what == "sin-worker" || what == "late" || what == "conecta" {
            continue;
        }
        if what == "closed" {
            send(&ToBrowser::SharedWorkerClosed { page, doc, failed: true });
            continue;
        }
        let ports = (1000 + 2 * k, 1001 + 2 * k);
        // `red`: un script que responde con su propia CSP.
        let script = if what == "red" { format!("{script}?csp") } else { script.clone() };
        let name = if what == "red" { "red" } else { name };
        let mut m = shared(page, doc, k as u32, &script, name, ports);
        if let ToBrowser::SharedWorker { url: to, module, credentials, port, peer, csp_src, source, .. } = &mut m {
            let blob = |host: &str| format!("blob:{}/{name}", origin(host));
            let here = url.host_str().unwrap();
            match what {
                "c" | "red" => {}
                "module" => *module = true,
                "include" => *credentials = Credentials::Include,
                "other" => *to = format!("{}/w.js", origin("localhost")),
                // Cada documento dice otro script para la misma URL.
                "blob" => (*to, *source) = (blob(here), Some(Bytes(format!("{name}@{doc}").into_bytes()))),
                "gone" => *to = blob(here),
                "foreign" => (*to, *source) = (blob("localhost"), Some(Bytes(b"1".to_vec()))),
                "empty" => (*to, *source) = (blob(here), Some(Bytes(Vec::new()))),
                // Grande: antes, en trozos.
                "big" | "huge" => {
                    let size = if what == "big" { 5 << 20 } else { rsm_protocol::limits::MAX_WORKER_SOURCE + 1 };
                    for (i, part) in vec![b'x'; size].chunks(rsm_protocol::limits::MAX_MESSAGE).enumerate() {
                        send(&ToBrowser::MessagePart { page, doc, first: i == 0, data: Bytes(part.to_vec()) });
                    }
                    (*to, *source) = (blob(here), Some(Bytes(Vec::new())));
                }
                "csp" => *csp_src = vec![vec!["'none'".into()]],
                "badport" => (*port, *peer) = (7, 7),
                _ => std::process::exit(10),
            }
        }
        send(&m);
        // El documento escribe por su extremo: al puerto que entrego.
        send(&ToBrowser::PortMessage { page, doc, port: ports.0, data: text("hola"), ports: Vec::new() });
        k += 1;
    }
    if let Some((host, inner)) = frame {
        send(&ToBrowser::FrameNavigate {
            page,
            doc,
            frame: 1,
            url: format!("{}/p?{inner}", origin(host)),
            srcdoc: None,
            name: String::new(),
            sandbox: 0,
            referrer_policy: ReferrerPolicy::Default,
            replace: false,
            look: Default::default(),
            allow: String::new(),
            allowfullscreen: false,
        });
    }
}

// ---- el navegador ----

/// Las rutas pedidas.
type Log = Arc<Mutex<Vec<String>>>;

/// Sirve paginas vacias. `/p` con `sin-worker` en la consulta lleva `worker-src 'none'`, un
/// script con `csp` lleva `connect-src 'self'` (y el documento con `conecta`) y `/redir` manda a
/// `localhost`.
fn server() -> (u16, Log) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log = Log::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let seen = seen.clone();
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
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                seen.lock().unwrap().push(path.clone());
                let redirect = format!("Location: http://localhost:{port}/x?redirigido\r\n");
                let (status, kind, extra) = match path.as_str() {
                    "/redir" => ("302 Found", "text/html", redirect.as_str()),
                    p if p.contains("sin-worker") => ("200 OK", "text/html", "Content-Security-Policy: worker-src 'none'\r\n"),
                    "/w.js?csp" => ("200 OK", "text/javascript", "Content-Security-Policy: connect-src 'self'\r\n"),
                    p if p.contains("conecta") => ("200 OK", "text/html", "Content-Security-Policy: connect-src 'self'\r\n"),
                    _ => ("200 OK", "text/html", ""),
                };
                let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n{extra}Content-Length: 1\r\nConnection: close\r\n\r\n ");
                let _ = s.write_all(head.as_bytes());
            });
        }
    });
    (port, log)
}

fn net(incognito: bool) -> NetContext {
    static NETS: [OnceLock<NetContext>; 2] = [OnceLock::new(), OnceLock::new()];
    NETS[usize::from(incognito)]
        .get_or_init(|| {
            let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
            client.allow_http("127.0.0.1");
            client.allow_http("localhost");
            NetContext { client, storage: Arc::new(LocalStorage::new()), incognito }
        })
        .clone()
}

struct Browser {
    p: Processes,
    port: u16,
    log: Log,
}

impl Browser {
    fn new() -> Browser {
        let cfg =
            HostConfig { launch_args: ["fake_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(), ..HostConfig::default() };
        static FONTS: OnceLock<Arc<FontShare>> = OnceLock::new();
        let fonts = FONTS.get_or_init(|| Arc::new(FontShare::system())).clone();
        let (port, log) = server();
        Browser { p: Processes::new(cfg, fonts, Arc::new(|| {})), port, log }
    }

    fn show(&mut self, page: u32, incognito: bool, host: &str, query: &str) {
        let url = format!("http://{host}:{}/p?{query}", self.port);
        let (head, body, _) = net(incognito).client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
        let doc = self.p.load_document(page, &head, String::new(), 1).unwrap();
        assert!(self.p.document_data(page, doc, body.as_ref()));
        self.p.document_end(page, doc, None);
    }

    fn open_in(&mut self, incognito: bool, host: &str, query: &str) -> u32 {
        let url = Url::parse(&format!("http://{host}:{}/p", self.port)).unwrap();
        let key = SiteKey::for_url(&url, incognito);
        let options = PageOptions { key, net: net(incognito), width: 320, height: 200, scale: 1.0, zoom: 1.0, visible: true };
        let page = self.p.create_page(options).unwrap();
        self.show(page, incognito, host, query);
        page
    }

    fn open(&mut self, query: &str) -> u32 {
        self.open_in(false, "127.0.0.1", query)
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&Processes) -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done(&self.p) {
            assert!(Instant::now() < end, "{what}; violaciones: {:?}; workers: {}", self.p.violations, self.p.shared_worker_count());
            self.p.wait(Duration::from_millis(20));
            self.p.poll(&mut Vec::new());
        }
    }

    /// Lo que contesto el renderer de la pagina (`r puerto texto` o `e id`), cuando haya `n`.
    fn replies(&mut self, page: u32, n: usize) -> Vec<String> {
        self.until("faltan respuestas", |p| replies(p, page).len() >= n);
        replies(&self.p, page)
    }

    /// El script (tamano y principio) del worker que contesta a la pagina con `what`.
    fn script_of(&mut self, page: u32, what: &str) -> String {
        self.until(&format!("sin respuesta{what}"), |p| replies(p, page).iter().any(|r| r.contains(what)));
        let replies = replies(&self.p, page);
        replies.iter().find_map(|r| r.split_once(what)).unwrap().1.to_string()
    }

    /// Espera una respuesta que acabe en `end` y la devuelve.
    fn reply(&mut self, page: u32, end: &str) -> String {
        self.until(&format!("sin respuesta{end}"), |p| replies(p, page).iter().any(|r| r.ends_with(end)));
        replies(&self.p, page).into_iter().find(|r| r.ends_with(end)).unwrap()
    }

    fn workers(&mut self, n: usize) {
        self.until(&format!("se esperaban {n} workers"), |p| p.shared_worker_count() == n);
    }

    fn clean(&self) {
        assert!(self.p.violations.is_empty(), "{:?}", self.p.violations);
    }
}

fn replies(p: &Processes, page: u32) -> Vec<String> {
    p.console(page).iter().filter_map(|l| l.split_once("resp:").map(|(_, r)| r.to_string())).collect()
}

/// La pagina oculta que contesto: la primera palabra del texto.
fn who(reply: &str) -> String {
    reply.split(' ').nth(2).unwrap_or("").to_string()
}

#[test]
fn the_browser_applies_the_policy_of_the_script_response_itself() {
    let mut b = Browser::new();
    let page = b.open("red=x");
    for end in [" net 1 no", " net 2 si", " net 3 si", " net 4 no", " net 5 no", " net 6 no", " ws 1", " ws 2"] {
        b.reply(page, end);
    }
    // El WebSocket permitido llega al servidor (que no lo es, y falla); lo negado, nunca.
    let asked = b.log.lock().unwrap().clone();
    for path in ["/x?propio", "/redir", "/ws-2"] {
        assert!(asked.iter().any(|p| p == path), "{path}: {asked:?}");
    }
    for path in ["/x?antes", "/x?ajeno", "/x?otro", "/x?redirigido", "/ws-1"] {
        assert!(!asked.iter().any(|p| p == path), "{path}: {asked:?}");
    }
    b.clean();
}

#[test]
fn a_blob_worker_takes_its_script_once_and_outlives_its_creator() {
    let mut b = Browser::new();
    let one = b.open("blob=b");
    let script = b.script_of(one, " b 1 ");
    let two = b.open("blob=b");
    assert_eq!(b.script_of(two, " b 2 "), script);
    b.p.close_page(one);
    // Sin script: solo se conecta al que vive.
    let three = b.open("gone=b");
    assert_eq!(b.script_of(three, " b 3 "), script);
    b.workers(1);
    b.p.close_page(two);
    b.p.close_page(three);
    b.workers(0);
    let late = b.open("gone=b");
    assert_eq!(b.replies(late, 1), ["e 0"]);
    b.clean();
}

#[test]
fn the_browser_gives_a_blob_worker_the_policy_of_its_creator() {
    let mut b = Browser::new();
    let strict = b.open("blob=hereda&conecta=");
    for end in [" net 11 si", " net 12 no", " ws 3"] {
        b.reply(strict, end);
    }
    // El control: sin politica que heredar, lo de fuera sale.
    let lax = b.open("blob=libre");
    for end in [" net 11 si", " ws 3"] {
        b.reply(lax, end);
    }
    let log = b.log.clone();
    b.until("sin peticion de fuera", |_| log.lock().unwrap().iter().any(|p| p == "/x?fuera-libre"));
    let asked = b.log.lock().unwrap().clone();
    for path in ["/x?fuera-hereda", "/ws-hereda"] {
        assert!(!asked.iter().any(|p| p == path), "{path}: {asked:?}");
    }
    b.clean();
}

#[test]
fn the_script_of_a_blob_worker_has_a_limit() {
    let mut b = Browser::new();
    let page = b.open("big=g&empty=v");
    assert!(b.script_of(page, " g 1 ").starts_with("5242880:xxx"));
    assert_eq!(b.script_of(page, " v 1 "), "0:");
    b.workers(2);
    b.clean();
    b.open_in(false, "localhost", "huge=h");
    b.until("sin violacion", |p| !p.violations.is_empty());
    assert!(b.p.violations.iter().any(|v| v.contains("demasiado grande")), "{:?}", b.p.violations);
    assert_eq!(b.p.shared_worker_count(), 2);
}

#[test]
fn documents_share_a_worker_by_name_until_the_last_one_leaves() {
    let mut b = Browser::new();
    let one = b.open("c=a");
    let first = who(&b.reply(one, " a 1"));
    let two = b.open("c=a&c=b");
    assert_eq!(who(&b.reply(two, " a 2")), first);
    assert_ne!(who(&b.reply(two, " b 1")), first);
    b.workers(2);
    b.p.close_page(two);
    b.workers(1);
    // Recargar la unica pagina conectada: el viejo se va con su documento y nace otro.
    b.show(one, false, "127.0.0.1", "c=a");
    b.until("otro worker", |p| replies(p, one).iter().any(|r| r.ends_with(" a 1") && who(r) != first));
    b.workers(1);
    b.show(one, false, "127.0.0.1", "");
    b.workers(0);
    b.clean();
}

#[test]
fn the_browser_decides_the_key() {
    let mut b = Browser::new();
    // Incognito: aparte, aunque el origen y el nombre sean los mismos.
    let normal = b.open("c=a");
    let private = b.open_in(true, "127.0.0.1", "c=a");
    assert_ne!(who(&b.reply(normal, " a 1")), who(&b.reply(private, " a 1")));
    b.workers(2);
    b.p.close_page(normal);
    b.p.close_page(private);
    b.workers(0);
    // Otra particion: el mismo origen como pagina y como marco de otro sitio.
    let top = b.open_in(false, "localhost", "c=a");
    let _ = b.reply(top, " a 1");
    let outer = b.open("&embed=localhost!c=a");
    b.workers(2);
    b.p.close_page(top);
    b.p.close_page(outer);
    b.workers(0);
    // Un marco del mismo sitio comparte con su pagina...
    let same = b.open("c=a&embed=127.0.0.1!c=a");
    let _ = b.reply(same, " a 2");
    b.workers(1);
    // ...pero uno con un antepasado de otro sitio (A, B, A) no.
    let nested = b.open("&embed=localhost!&embed=127.0.0.1!c=a");
    b.workers(2);
    b.p.close_page(nested);
    b.workers(1);
    b.clean();
}

#[test]
fn a_renderer_cannot_ask_for_what_is_not_its_own() {
    let mut b = Browser::new();
    // Otro origen, un `blob:` de otro origen, `worker-src` de `<meta>`, puertos imposibles y un
    // `blob:` sin script que no corre en nadie: `error`, sin worker.
    let page = b.open("other=a&foreign=b&csp=c&badport=d&gone=e");
    assert_eq!(b.replies(page, 5), ["e 0", "e 1", "e 2", "e 3", "e 4"]);
    // `worker-src` de la cabecera.
    let header = b.open("c=a&sin-worker=");
    assert_eq!(b.replies(header, 1), ["e 0"]);
    b.workers(0);
    b.clean();
}

#[test]
fn another_type_or_credentials_and_a_failed_script_are_errors() {
    let mut b = Browser::new();
    let page = b.open("c=a&module=a&include=a");
    let _ = b.reply(page, " a 1");
    let got = b.replies(page, 3);
    assert!(got.contains(&"e 1".to_string()) && got.contains(&"e 2".to_string()), "{got:?}");
    b.workers(1);
    let other = b.open("c=falla");
    assert_eq!(b.replies(other, 1), ["e 0"]);
    b.workers(1);
    // `close()` en el worker: se va aunque quede su documento, sin `error`. La respuesta de `z`
    // llega despues de que su renderer haya dicho lo de `cierra`.
    let closing = b.open("c=cierra&c=z");
    let _ = b.reply(closing, " z 1");
    b.workers(2);
    assert_eq!(b.replies(closing, 1).len(), 1);
    b.clean();
}

#[test]
fn no_more_than_sixteen_per_origin() {
    let mut b = Browser::new();
    let query: Vec<String> = (0..17).map(|i| format!("c=n{i}")).collect();
    let page = b.open(&query.join("&"));
    let got = b.replies(page, 17);
    assert_eq!(got.iter().filter(|r| r.starts_with('e')).collect::<Vec<_>>(), ["e 16"], "{got:?}");
    b.workers(16);
    b.p.close_page(page);
    b.workers(0);
    b.clean();
}

#[test]
fn late_messages_from_closed_pages_and_retired_documents_are_ignored() {
    let mut b = Browser::new();
    let page = b.open("c=tarde");
    let first = who(&b.reply(page, " tarde 1"));
    // Al recargar se cierra el worker, que aun dice que fallo, y el documento retirado aun pide
    // otro. La respuesta del documento nuevo llega detras de las dos cosas.
    b.show(page, false, "127.0.0.1", "c=tarde&late=");
    b.until("otro worker", |p| replies(p, page).iter().any(|r| r.ends_with(" tarde 1") && who(r) != first));
    b.workers(1);
    b.clean();
}

#[test]
fn messages_out_of_place_expel_the_renderer() {
    for query in ["closed=", "c=intruso"] {
        let mut b = Browser::new();
        let _ = b.open(query);
        b.until(query, |p| !p.violations.is_empty());
        assert!(b.p.violations[0].contains("SharedWorker"), "{:?}", b.p.violations);
        b.workers(0);
    }
}
