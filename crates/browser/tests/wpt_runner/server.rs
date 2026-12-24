//! El wptserve del corredor: un proxy HTTP en 127.0.0.1. El navegador se configura con el, asi
//! que los nombres de WPT no se resuelven (ni DNS ni archivo hosts) y sus puertos (80 y 81) no
//! se abren. Archivos, `.headers`, `.sub.` y la mayoria de los manejadores son los del arnes del
//! motor (`wptserve`); aqui van la red de verdad, las esperas y los manejadores que faltan.
//!
//! `https`: un `CONNECT` a un puerto seguro lo contesta el TLS de pruebas, con un certificado de una
//! CA que solo este proceso conoce (ver [`Tls`]); ni el almacen del sistema ni `hosts` se tocan. Lo
//! que no es de WPT se corta.
//!
//! Las conexiones se reutilizan (HTTP/1.1): una por peticion dejaba cada puerto efimero unos dos
//! minutos en TIME_WAIT y, con varios barridos a la vez, Windows se quedaba sin ninguno.

use crate::wptserve;
use rsm_net::test_tls_server::{self as tls, CipherSuite, Setup};
use rsm_url::Url;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const MAX_HEAD: usize = 64 << 10;
const MAX_BODY: usize = 8 << 20;
/// Espera maxima que una prueba puede pedir (`pipe=trickle(dN)`, `slow.py`...).
const MAX_DELAY: Duration = Duration::from_secs(10);
/// Una conexion sin peticiones tanto tiempo (tambien las que un navegador abre por adelantado) se
/// cierra.
const IDLE: Duration = Duration::from_secs(120);
/// Conexiones que se dejan abiertas a la vez; por encima, cada una se cierra al contestar.
const MAX_KEPT: usize = 256;
/// Puertos HTTP de WPT (virtuales: todo entra por el del proxy).
const HTTP_PORTS: [u16; 2] = [80, 81];
/// Puertos HTTPS de WPT.
const HTTPS_PORTS: [u16; 2] = [443, 444];
/// Destino de los informes de un navegador que no es el nuestro.
pub const REPORT_PATH: &str = "/__rsm/informe";

const DISPATCHER: &str = "/common/dispatcher/dispatcher.py";
const NOT_READY: &[u8] = b"not ready";

/// `json.dumps` de una cadena.
fn json(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out + "\""
}

/// `dispatcher.py`: colas con las que dos documentos de origenes distintos se mandan ordenes.
fn dispatcher(queues: &mut HashMap<String, VecDeque<Vec<u8>>>, url: &Url, req: &Incoming) -> wptserve::Reply {
    let q = url.search_params();
    let cache = if q.get("cacheable").is_some() { "max-age=31536000" } else { "no-cache, no-store, must-revalidate" };
    let mut r = reply(
        "",
        &[
            ("Access-Control-Allow-Credentials", "true"),
            ("Access-Control-Allow-Methods", "OPTIONS, GET, POST"),
            ("Access-Control-Allow-Headers", "Content-Type"),
            ("Access-Control-Allow-Origin", req.header("Origin").unwrap_or("*")),
            ("Cache-Control", cache),
        ],
    );
    if req.method == "OPTIONS" {
        return r;
    }
    let queue = queues.entry(q.get("uuid").unwrap_or("").to_string()).or_default();
    if q.get("show-headers").is_some() {
        let fields: Vec<String> = req.headers.iter().map(|(n, v)| format!("{}: {}", json(n), json(v))).collect();
        queue.push_back(format!("{{{}}}", fields.join(", ")).into_bytes());
    } else if req.method == "POST" {
        queue.push_back(req.body.clone());
        r.body = b"done".to_vec();
    } else {
        r.body = queue.pop_front().unwrap_or_else(|| NOT_READY.to_vec());
    }
    r
}

/// Nombres que sirve: los dos sitios de WPT y sus subdominios.
pub fn host_names() -> Vec<String> {
    let mut out = Vec::new();
    for base in [wptserve::HOST, wptserve::ALT_HOST] {
        out.push(base.to_string());
        for sub in ["www", "www1", "www2", "www.www", "www1.www1", "www2.www1", "xn--n8j6ds53lwwkrqhv28a", "xn--lve-6lad"] {
            out.push(format!("{sub}.{base}"));
        }
    }
    out
}

/// El TLS del servidor: una CA de prueba y su certificado para los nombres de WPT. Solo vale en
/// este proceso, que es quien hace de intermediario de red.
pub struct Tls {
    setup: Setup,
}

impl Tls {
    pub fn new() -> Arc<Tls> {
        let ca = tls::Ca::new();
        let key = rsm_sys::crypto::keys::ec_generate(rsm_sys::crypto::keys::Curve::P256).expect("clave de prueba");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let names = host_names();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let chain = vec![ca.issue(&key, &names, now - 86_400, now + 30 * 86_400)];
        rsm_net::test_tls_verifier(Some(Arc::new(tls::CaVerifier(ca.public()))));
        let setup =
            Setup { chain, key, suite: CipherSuite::AES_128_GCM_SHA256, alpn: vec![b"http/1.1".to_vec()], faults: Default::default(), http_reply: None };
        Arc::new(Tls { setup })
    }
}

/// Una conexion, con TLS o sin el.
trait Wire: Read + Write {
    fn socket(&self) -> &TcpStream;
}

impl Wire for TcpStream {
    fn socket(&self) -> &TcpStream {
        self
    }
}

impl Wire for tls::Stream {
    fn socket(&self) -> &TcpStream {
        tls::Stream::socket(self)
    }
}

struct State {
    wpt: wptserve::Server,
    /// Recursos sinteticos: ruta, (tipo, cuerpo).
    overlay: HashMap<String, (String, Vec<u8>)>,
    stash: HashMap<String, Vec<u8>>,
    /// Colas de `/common/dispatcher/dispatcher.py`, por identificador.
    queues: HashMap<String, VecDeque<Vec<u8>>>,
}

impl State {
    fn new(root: &Path, overlay: HashMap<String, (String, Vec<u8>)>) -> State {
        State { wpt: wptserve::Server::new(root), overlay, stash: HashMap::new(), queues: HashMap::new() }
    }
}

struct Shared {
    root: PathBuf,
    tls: Arc<Tls>,
    state: Mutex<State>,
    /// Peticiones recibidas y contestadas: mientras sube, la pagina hace algo.
    activity: AtomicU64,
    /// Respuestas a medias (sin las que no acaban nunca).
    pending: AtomicUsize,
    /// Cambia con cada archivo: corta las respuestas sin fin del anterior.
    generation: AtomicU64,
    /// Conexiones abiertas.
    open: AtomicUsize,
    /// Manejadores en Python pedidos que nadie implementa.
    uncovered: Mutex<BTreeSet<String>>,
    reports: Mutex<Vec<String>>,
}

pub struct Server {
    pub addr: SocketAddr,
    shared: Arc<Shared>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Server {
    pub fn start(root: &Path, tls: Arc<Tls>) -> std::io::Result<Server> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let state = State::new(root, HashMap::new());
        let shared = Arc::new(Shared {
            tls,
            root: root.to_path_buf(),
            state: Mutex::new(state),
            activity: AtomicU64::new(0),
            pending: AtomicUsize::new(0),
            generation: AtomicU64::new(0),
            open: AtomicUsize::new(0),
            uncovered: Mutex::default(),
            reports: Mutex::default(),
        });
        let s = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let s = s.clone();
                let _ = std::thread::Builder::new().stack_size(512 << 10).spawn(move || connection(&s, stream));
            }
        });
        Ok(Server { addr, shared })
    }

    /// Olvida lo del archivo anterior y registra los recursos sinteticos del nuevo.
    pub fn reset(&self, overlay: HashMap<String, (String, Vec<u8>)>) {
        let mut st = lock(&self.shared.state);
        *st = State::new(&self.shared.root, overlay);
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        lock(&self.shared.uncovered).clear();
        lock(&self.shared.reports).clear();
    }

    pub fn activity(&self) -> (u64, usize) {
        (self.shared.activity.load(Ordering::SeqCst), self.shared.pending.load(Ordering::SeqCst))
    }

    pub fn uncovered(&self) -> BTreeSet<String> {
        lock(&self.shared.uncovered).clone()
    }

    pub fn take_report(&self) -> Option<String> {
        lock(&self.shared.reports).pop()
    }
}

struct Incoming {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// Tras contestarla no se puede leer otra: quien pide cierra, o no se sabe donde acaba.
    last: bool,
}

impl Incoming {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.as_str())
    }
}

/// `close` entre las opciones de una cabecera `Connection`.
fn says_close<'a>(headers: impl IntoIterator<Item = &'a (String, String)>) -> bool {
    headers.into_iter().any(|(n, v)| {
        (n.eq_ignore_ascii_case("connection") || n.eq_ignore_ascii_case("proxy-connection")) && v.split(',').any(|t| t.trim().eq_ignore_ascii_case("close"))
    })
}

/// La siguiente peticion. `buf` guarda lo leido de mas para la que venga despues.
fn read_request(s: &mut dyn Wire, buf: &mut Vec<u8>) -> Option<Incoming> {
    let mut chunk = [0u8; 4096];
    let mut more = |buf: &mut Vec<u8>| match s.read(&mut chunk) {
        Ok(0) | Err(_) => None,
        Ok(n) => {
            buf.extend_from_slice(&chunk[..n]);
            Some(())
        }
    };
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return None;
        }
        more(buf)?;
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, target) = (first.next()?.to_string(), first.next()?.to_string());
    let old = first.next() != Some("HTTP/1.1");
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':')).map(|(n, v)| (n.to_string(), v.trim().to_string())).collect();
    let mut r = Incoming { method, target, headers, body: Vec::new(), last: false };
    let declared = r.header("Content-Length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
    r.last = old || says_close(&r.headers) || r.header("Transfer-Encoding").is_some() || declared > MAX_BODY;
    let total = end + 4 + declared.min(MAX_BODY);
    while buf.len() < total {
        more(buf)?;
    }
    r.body = buf[end + 4..total].to_vec();
    buf.drain(..total);
    Some(r)
}

fn connection(shared: &Shared, mut s: TcpStream) {
    let keep = shared.open.fetch_add(1, Ordering::SeqCst) < MAX_KEPT;
    let _ = s.set_read_timeout(Some(IDLE));
    requests(shared, &mut s, keep);
    shared.open.fetch_sub(1, Ordering::SeqCst);
}

/// Contesta las peticiones de una conexion hasta que haya que cerrarla.
fn requests(shared: &Shared, s: &mut TcpStream, keep: bool) {
    let mut buf = Vec::new();
    let Some(req) = read_request(s, &mut buf) else { return };
    if req.method != "CONNECT" {
        return serve(shared, s, &mut buf, req, keep, "http");
    }
    // Tunel: `https:` y `ws:` llegan asi.
    let port = req.target.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok());
    let secure = port.is_some_and(|p| HTTPS_PORTS.contains(&p));
    if !secure && !port.is_some_and(|p| HTTP_PORTS.contains(&p)) || s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").is_err() {
        return;
    }
    if !secure {
        let Some(next) = read_request(s, &mut buf) else { return };
        return serve(shared, s, &mut buf, next, keep, "http");
    }
    let Ok(s) = s.try_clone() else { return };
    let Ok(mut s) = tls::accept(s, &shared.tls.setup) else { return };
    let _ = Wire::socket(&s).set_read_timeout(Some(IDLE));
    buf.clear();
    let Some(next) = read_request(&mut s, &mut buf) else { return };
    serve(shared, &mut s, &mut buf, next, keep, "https");
}

fn serve(shared: &Shared, s: &mut dyn Wire, buf: &mut Vec<u8>, mut req: Incoming, keep: bool, scheme: &str) {
    while answer(shared, s, &req, keep && !req.last, scheme) {
        let Some(next) = read_request(s, buf) else { return };
        req = next;
    }
}

/// Contesta una peticion. `true` si la conexion sirve para otra.
fn answer(shared: &Shared, s: &mut dyn Wire, req: &Incoming, keep: bool, scheme: &str) -> bool {
    let target = if req.target.starts_with("http://") { req.target.clone() } else { format!("{scheme}://{}{}", req.header("Host").unwrap_or(""), req.target) };
    let Ok(url) = Url::parse(&target) else { return false };
    let ours = url.host_str().is_some_and(|h| host_names().iter().any(|n| n == h));
    // Cerrar sin contestar es un error de red para quien pide.
    let ports = if url.scheme() == "https" { HTTPS_PORTS } else { HTTP_PORTS };
    if !ours || !url.port_or_default().is_some_and(|p| ports.contains(&p)) {
        return false;
    }
    let generation = shared.generation.load(Ordering::SeqCst);
    let (reply, delay) = respond(shared, &url, req);
    // Preguntar si hay algo y que no lo haya no es avanzar: un sondeo sin fin no esconde un
    // archivo colgado.
    let count = u64::from(!(url.path() == DISPATCHER && req.method == "GET" && reply.body == NOT_READY));
    shared.activity.fetch_add(count, Ordering::SeqCst);
    shared.pending.fetch_add(count as usize, Ordering::SeqCst);
    std::thread::sleep(delay.min(MAX_DELAY));
    let endless = reply.endless.clone();
    // Lo que la prueba quiere cerrar (o no acaba, o deja de ser HTTP) se cierra.
    let raw = reply.header(wptserve::service_workers::RAW_CHUNKED).is_some();
    let keep = keep && endless.is_none() && !raw && reply.status != 101 && !says_close(&reply.headers);
    let sent = write_reply(s, &req.method, &reply, keep);
    shared.pending.fetch_sub(count as usize, Ordering::SeqCst);
    shared.activity.fetch_add(count, Ordering::SeqCst);
    let Some(endless) = endless.filter(|_| sent) else { return sent && keep };
    // Abierta hasta que la pagina la corte, se pida cerrarla o empiece otro archivo.
    let _ = s.socket().set_read_timeout(Some(Duration::from_millis(20)));
    let mut byte = [0u8; 64];
    while shared.generation.load(Ordering::SeqCst) == generation {
        match s.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
        if lock(&shared.state).wpt.endless_should_close(&endless) {
            break;
        }
    }
    let st = lock(&shared.state);
    if shared.generation.load(Ordering::SeqCst) == generation {
        st.wpt.endless_closed(&endless);
    }
    false
}

/// Segundos de `trickle(dN)` en `?pipe=`.
fn pipe_delay(pipe: &str) -> Duration {
    let secs: f64 = pipe
        .split('|')
        .filter_map(|p| p.trim().strip_prefix("trickle(")?.strip_suffix(')'))
        .flat_map(|a| a.split(':'))
        .filter_map(|a| a.strip_prefix('d')?.parse::<f64>().ok())
        .sum();
    Duration::from_secs_f64(secs.clamp(0.0, MAX_DELAY.as_secs_f64()))
}

fn reply(body: impl Into<Vec<u8>>, headers: &[(&str, &str)]) -> wptserve::Reply {
    let headers = headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
    wptserve::Reply { status: 200, text: "OK".into(), headers, body: body.into(), endless: None }
}

fn respond(shared: &Shared, url: &Url, req: &Incoming) -> (wptserve::Reply, Duration) {
    let path = url.path().to_string();
    let q = url.search_params();
    let mut delay = q.get("pipe").map_or(Duration::ZERO, pipe_delay);
    let millis = |name: &str, default: u64| Duration::from_millis(q.get(name).and_then(|v| v.parse().ok()).unwrap_or(default));
    if path == REPORT_PATH {
        lock(&shared.reports).push(String::from_utf8_lossy(&req.body).into_owned());
        return (reply("", &[]), delay);
    }
    let mut st = lock(&shared.state);
    if let Some((ct, body)) = st.overlay.get(&path) {
        return (reply(body.clone(), &[("Content-Type", ct)]), delay);
    }
    const IFRAME: &str = "/html/semantics/embedded-content/the-iframe-element/";
    let html = [("Content-Type", "text/html")];
    let own = match path.strip_prefix(IFRAME) {
        Some("stash.py") => {
            let id = q.get("id").unwrap_or("").to_string();
            Some(if req.method == "POST" {
                st.stash.insert(id, req.body.clone());
                reply("", &html)
            } else {
                reply(st.stash.remove(&id).unwrap_or_default(), &html)
            })
        }
        Some("support/download_stash.py") => {
            let token = q.get("token").unwrap_or("").to_string();
            let mut r = reply("", &[("Content-Type", "text/html"), ("X-Content-Type-Options", "nosniff")]);
            if q.get("verify-token").is_some() {
                r.body = if st.stash.remove(&token).is_some() { "TOKEN_SET" } else { "TOKEN_NOT_SET" }.into();
            } else {
                if q.get("finish-delay").is_some() {
                    r.headers.push(("Content-Disposition".into(), "attachment".into()));
                    r.body = vec![b'\n'; 10];
                    delay = millis("finish-delay", 0);
                }
                st.stash.insert(token, Vec::new());
            }
            Some(r)
        }
        _ => None,
    };
    let own = own.or_else(|| match path.as_str() {
        "/common/slow.py" => {
            delay = millis("delay", 2000);
            Some(reply("", &[]))
        }
        "/common/slow-redirect.py" => {
            delay = Duration::from_secs(q.get("delay").and_then(|v| v.parse().ok()).unwrap_or(2));
            let mut r = reply("", &[("Location", q.get("location").unwrap_or(""))]);
            r.status = q.get("status").and_then(|v| v.parse().ok()).unwrap_or(302);
            Some(r)
        }
        "/html/browsers/browsing-the-web/overlapping-navigations-and-traversals/resources/slow.py" => {
            delay = Duration::from_secs(2);
            Some(reply("", &html))
        }
        // La cabecera y el cuerpo salen juntos: las dos esperas se suman.
        "/html/browsers/browsing-the-web/back-forward-cache/resources/slow.py" => {
            delay = millis("delayBeforeHeader", 0) + millis("delayBeforeBody", 0);
            let cors: &[(&str, &str)] = if q.get("cors").is_some() { &[("Access-Control-Allow-Origin", "*")] } else { &[] };
            Some(reply("Body", cors))
        }
        "/navigation-api/navigation-methods/resources/slow-no-store.py" => {
            delay = Duration::from_secs(1);
            Some(reply("", &[("Cache-Control", "no-cache, no-store, must-revalidate")]))
        }
        DISPATCHER => Some(dispatcher(&mut st.queues, url, req)),
        "/common/echo.py" => Some(reply(q.get("content").unwrap_or("").to_string(), &[("X-XSS-Protection", "0"), ("Content-Type", "text/html")])),
        _ => None,
    });
    if let Some(r) = own {
        return (r, delay);
    }
    if path == "/xhr/resources/delay.py" {
        delay = millis("ms", 500);
    }
    if path.starts_with("/service-workers/") && path.ends_with(".py") {
        delay = wptserve::service_workers::delay(&path, url.query().unwrap_or(""));
    }
    let request = wptserve::Request { method: &req.method, url, headers: req.headers.clone(), body: &req.body };
    let r = st.wpt.respond(&request);
    if r.status == 404 && path.ends_with(".py") {
        lock(&shared.uncovered).insert(path);
    }
    (r, delay)
}

fn write_reply(s: &mut dyn Wire, method: &str, r: &wptserve::Reply, keep: bool) -> bool {
    let mut head = format!("HTTP/1.1 {} {}\r\n", r.status, r.text);
    for (n, v) in &r.headers {
        if !["content-length", "connection", "transfer-encoding"].iter().any(|x| n.eq_ignore_ascii_case(x)) {
            head.push_str(&format!("{n}: {v}\r\n"));
        }
    }
    let bodyless = matches!(r.status, 101 | 204 | 205 | 304);
    // Un cuerpo a trozos puesto a mano (y quiza mal) sale tal cual.
    if r.header(wptserve::service_workers::RAW_CHUNKED).is_some() {
        head.push_str("Transfer-Encoding: chunked\r\n");
    } else if !bodyless && r.endless.is_none() {
        head.push_str(&format!("Content-Length: {}\r\n", r.body.len()));
    } else if r.status == 205 {
        head.push_str("Content-Length: 0\r\n");
    }
    head.push_str(if keep { "\r\n" } else { "Connection: close\r\n\r\n" });
    if s.write_all(head.as_bytes()).is_err() {
        return false;
    }
    bodyless || method == "HEAD" || s.write_all(&r.body).and_then(|()| s.flush()).is_ok()
}
