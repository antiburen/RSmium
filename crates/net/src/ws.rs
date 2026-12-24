//! Cliente WebSocket (RFC 6455) sobre HTTP/1.1, con `ws:` y `wss:`.
//!
//! Cada conexion tiene su hilo, que hace el apreton de manos y luego lee y escribe tramas. El
//! integrador la maneja con un [`WebSocket`]: envia mensajes y recibe [`WsEvent`]s; soltarlo
//! la cierra. Las politicas son las de `fetch`: contenido mixto, proteccion de red local,
//! puertos vetados, cookies (las de terceros bloqueadas) y HSTS. El servidor es hostil: ver
//! `wsframe` para los limites de lo que se acepta.

use crate::client::{Client, Inner};
use crate::connect::{self, Stream};
use crate::cookies::{CookieContext, SameSiteContext};
use crate::error::{BlockReason, NetError, TimeoutPhase};
use crate::headers::is_token;
use crate::policy;
use crate::request::AddressSpace;
use crate::wsframe::{self as fr, Assembler, Frame, FrameReader, Message, Violation};
use rsm_sys::crypto::{HashAlg, hash, random_bytes};
use rsm_url::{Origin, Site, Url};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

pub use crate::wsframe::{MAX_MESSAGE, valid_close_code};

/// Conexiones WebSocket vivas en todo el cliente (tope de seguridad; el integrador pone los
/// suyos por pagina y por origen).
pub const MAX_SOCKETS: usize = 512;
/// Bytes que puede tener en cola de salida una conexion.
pub const MAX_QUEUED_OUT: usize = 16 << 20;
/// Bytes recibidos y aun sin entregar con los que se deja de leer del socket.
pub const MAX_QUEUED_IN: usize = 16 << 20;
/// Con el total de `Config::max_ws_held` pasado, una conexion a medias de un mensaje solo falla si
/// ella sola guarda mas que esto.
const SMALL_HELD: usize = 1 << 20;

/// Lo que una conexion tiene apuntado en el total de su cliente.
struct Held {
    total: Arc<AtomicUsize>,
    n: usize,
}

impl Held {
    /// Apunta lo que tiene ahora. `true`: el total pasa de `max`.
    fn set(&mut self, n: usize, max: usize) -> bool {
        let total = if n >= self.n {
            self.total.fetch_add(n - self.n, Ordering::AcqRel) + (n - self.n)
        } else {
            self.total.fetch_sub(self.n - n, Ordering::AcqRel) - (self.n - n)
        };
        self.n = n;
        total > max
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.set(0, usize::MAX);
    }
}
/// Bytes maximos de la respuesta del apreton de manos.
const MAX_HANDSHAKE_HEAD: usize = 64 * 1024;
/// Espera de la respuesta del servidor a un cierre iniciado por el cliente.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// Tiempo maximo con una trama a medias sin recibir nada.
const FRAME_STALL: Duration = Duration::from_secs(30);
/// Tiempo maximo para escribir.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Bytes que se escriben de una vez antes de mirar si hay algo que leer.
const WRITE_CHUNK: usize = 16 * 1024;
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

static SOCKETS: AtomicUsize = AtomicUsize::new(0);

/// Lo que se pide abrir.
#[derive(Debug, Clone)]
pub struct WsRequest {
    /// `ws:` o `wss:`, sin fragmento.
    pub url: Url,
    pub protocols: Vec<String>,
    /// Origen del documento; `None` si lo abre el propio navegador.
    pub initiator: Option<Origin>,
    pub top_level_site: Option<Site>,
    pub initiator_address_space: AddressSpace,
    /// Enviar y guardar cookies (siempre sujeto a la politica de terceros).
    pub credentials: bool,
    pub allow_local_network: bool,
    /// Ofrecer `permessage-deflate`.
    pub deflate: bool,
    /// Tamano maximo de un mensaje recibido.
    pub max_message: usize,
}

impl WsRequest {
    pub fn new(url: Url) -> WsRequest {
        WsRequest {
            url,
            protocols: Vec::new(),
            initiator: None,
            top_level_site: None,
            initiator_address_space: AddressSpace::Public,
            credentials: true,
            allow_local_network: false,
            deflate: true,
            max_message: MAX_MESSAGE,
        }
    }
}

/// Novedad de una conexion.
#[derive(Debug)]
pub enum WsEvent {
    /// Apreton de manos hecho: subprotocolo elegido y extensiones aceptadas.
    Open {
        protocol: String,
        extensions: String,
    },
    Text(String),
    Binary(Vec<u8>),
    /// Se escribieron `n` bytes de mensajes enviados (para `bufferedAmount`).
    Sent(usize),
    /// Fallo de la conexion; siempre va seguido de `Closed`.
    Error(NetError),
    /// Fin. `code` es 1005 si el servidor no dio ninguno y 1006 si no hubo cierre del protocolo.
    Closed {
        code: u16,
        reason: String,
        clean: bool,
    },
}

/// No se pudo encolar un mensaje.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// La cola de salida esta llena: la conexion debe darse por fallida.
    Full,
    /// La conexion ya acabo.
    Closed,
    TooBig,
}

enum Cmd {
    Text(String),
    Binary(Vec<u8>),
    Close(Option<u16>, String),
    /// El integrador da la conexion por fallida (envia mas deprisa de lo que sale).
    Fail,
}

struct Shared {
    cancel: AtomicBool,
    out_bytes: AtomicUsize,
    in_bytes: AtomicUsize,
}

/// Conexion en curso. Soltarla la cierra sin esperar al servidor.
pub struct WebSocket {
    rx: Receiver<WsEvent>,
    ctl: WsController,
    finished: bool,
}

/// Maneja una conexion desde otros hilos: enviar, cerrar y cortar. Se puede clonar.
#[derive(Clone)]
pub struct WsController {
    cmd: Sender<Cmd>,
    sh: Arc<Shared>,
}

impl WebSocket {
    pub fn controller(&self) -> WsController {
        self.ctl.clone()
    }
    pub fn send_text(&self, text: String) -> Result<(), SendError> {
        self.ctl.send_text(text)
    }
    pub fn send_binary(&self, data: Vec<u8>) -> Result<(), SendError> {
        self.ctl.send_binary(data)
    }
    pub fn close(&self, code: Option<u16>, reason: &str) {
        self.ctl.close(code, reason)
    }
    pub fn abort(&self) {
        self.ctl.abort()
    }
}

impl WsController {
    pub fn send_text(&self, text: String) -> Result<(), SendError> {
        let n = text.len();
        self.reserve(n)?;
        self.cmd.send(Cmd::Text(text)).map_err(|_| self.release(n))
    }

    pub fn send_binary(&self, data: Vec<u8>) -> Result<(), SendError> {
        let n = data.len();
        self.reserve(n)?;
        self.cmd.send(Cmd::Binary(data)).map_err(|_| self.release(n))
    }

    fn reserve(&self, n: usize) -> Result<(), SendError> {
        if n > MAX_QUEUED_OUT {
            return Err(SendError::TooBig);
        }
        if self.sh.cancel.load(Ordering::Acquire) {
            return Err(SendError::Closed);
        }
        if self.sh.out_bytes.fetch_add(n, Ordering::AcqRel) + n > MAX_QUEUED_OUT {
            self.sh.out_bytes.fetch_sub(n, Ordering::AcqRel);
            return Err(SendError::Full);
        }
        Ok(())
    }

    fn release(&self, n: usize) -> SendError {
        self.sh.out_bytes.fetch_sub(n, Ordering::AcqRel);
        SendError::Closed
    }

    /// Empieza el cierre. `code` debe ser 1000 o 3000..=4999 (lo comprueba quien llama);
    /// el motivo se recorta a lo que cabe.
    pub fn close(&self, code: Option<u16>, reason: &str) {
        let _ = self.cmd.send(Cmd::Close(code, reason.to_string()));
    }

    /// Corta la conexion sin cerrar el protocolo y sin avisar.
    pub fn abort(&self) {
        self.sh.cancel.store(true, Ordering::Release);
    }

    /// Da la conexion por fallida: `Error` y `Closed` (1006).
    pub fn fail(&self) {
        let _ = self.cmd.send(Cmd::Fail);
    }
}

impl WebSocket {
    fn track(&mut self, ev: WsEvent) -> WsEvent {
        match &ev {
            WsEvent::Text(s) => {
                self.ctl.sh.in_bytes.fetch_sub(s.len(), Ordering::AcqRel);
            }
            WsEvent::Binary(b) => {
                self.ctl.sh.in_bytes.fetch_sub(b.len(), Ordering::AcqRel);
            }
            WsEvent::Closed { .. } => self.finished = true,
            _ => {}
        }
        ev
    }

    /// Siguiente evento sin esperar.
    pub fn try_recv(&mut self) -> Option<WsEvent> {
        match self.rx.try_recv() {
            Ok(ev) => Some(self.track(ev)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.finished = true;
                None
            }
        }
    }

    /// Siguiente evento con plazo: `Err(())` si vence, `Ok(None)` si ya no habra mas.
    #[allow(clippy::result_unit_err)]
    pub fn recv_timeout(&mut self, d: Duration) -> Result<Option<WsEvent>, ()> {
        match self.rx.recv_timeout(d) {
            Ok(ev) => Ok(Some(self.track(ev))),
            Err(RecvTimeoutError::Timeout) => Err(()),
            Err(RecvTimeoutError::Disconnected) => {
                self.finished = true;
                Ok(None)
            }
        }
    }

    /// Ya se entrego `Closed` (o el hilo acabo).
    pub fn is_finished(&self) -> bool {
        self.finished
    }
}

impl Drop for WebSocket {
    fn drop(&mut self) {
        self.ctl.sh.cancel.store(true, Ordering::Release);
    }
}

impl Client {
    /// Abre una conexion WebSocket. Los fallos llegan como eventos, no aqui.
    pub fn websocket(&self, req: WsRequest) -> WebSocket {
        let (tx, rx) = mpsc::channel();
        let (ctx, crx) = mpsc::channel();
        let sh = Arc::new(Shared { cancel: AtomicBool::new(false), out_bytes: AtomicUsize::new(0), in_bytes: AtomicUsize::new(0) });
        let ws = WebSocket { rx, ctl: WsController { cmd: ctx, sh: sh.clone() }, finished: false };
        if SOCKETS.fetch_add(1, Ordering::AcqRel) >= MAX_SOCKETS {
            SOCKETS.fetch_sub(1, Ordering::AcqRel);
            let _ = tx.send(WsEvent::Error(NetError::TooLarge("conexiones WebSocket")));
            let _ = tx.send(WsEvent::Closed { code: 1006, reason: String::new(), clean: false });
            return ws;
        }
        let inner = self.inner.clone();
        let tx2 = tx.clone();
        let spawned = std::thread::Builder::new().name("rsm-ws".into()).spawn(move || {
            struct Slot;
            impl Drop for Slot {
                fn drop(&mut self) {
                    SOCKETS.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let _slot = Slot;
            run(inner, req, crx, tx2, sh);
        });
        if spawned.is_err() {
            SOCKETS.fetch_sub(1, Ordering::AcqRel);
            let _ = tx.send(WsEvent::Error(NetError::Io(std::io::ErrorKind::OutOfMemory)));
            let _ = tx.send(WsEvent::Closed { code: 1006, reason: String::new(), clean: false });
        }
        ws
    }
}

/// Lo que deja el apreton de manos.
struct Opened {
    stream: Stream,
    leftover: Vec<u8>,
    protocol: String,
    neg: fr::Negotiated,
}

fn run(inner: Arc<Inner>, req: WsRequest, cmds: Receiver<Cmd>, tx: Sender<WsEvent>, sh: Arc<Shared>) {
    let opened = match open(&inner, &req, &sh) {
        Ok(o) => o,
        Err(e) => {
            if !matches!(e, NetError::Cancelled) {
                let _ = tx.send(WsEvent::Error(e));
            }
            let _ = tx.send(WsEvent::Closed { code: 1006, reason: String::new(), clean: false });
            return;
        }
    };
    inner.maybe_persist();
    let Opened { stream, leftover, protocol, neg } = opened;
    if tx.send(WsEvent::Open { protocol, extensions: neg.header.clone() }).is_err() {
        return;
    }
    let held = Held { total: inner.ws_held.clone(), n: 0 };
    let mut asm = Assembler::new(req.max_message.min(fr::MAX_MESSAGE), neg.deflate);
    if neg.server_takeover {
        asm.set_context_takeover();
    }
    let mut s = Session {
        stream,
        reader: FrameReader::new(fr::MAX_FRAME),
        asm,
        deflate: neg.deflate,
        tx,
        sh,
        sent_close: None,
        timeout_set: None,
        held,
        max_held: inner.config.max_ws_held,
    };
    s.reader.push(&leftover);
    let end = s.drive(&cmds);
    s.stream.shutdown();
    // Lo que guardaba deja de contar antes de avisar de que acabo.
    let Session { tx, held, .. } = s;
    drop(held);
    if let Some(ev) = end {
        let _ = tx.send(ev);
    }
}

fn policy_error(inner: &Inner, req: &WsRequest) -> Result<(), NetError> {
    let url = &req.url;
    if policy::is_bad_port(url) {
        return Err(NetError::Blocked(BlockReason::BadPort));
    }
    if url.has_credentials() {
        return Err(NetError::Blocked(BlockReason::UrlCredentials));
    }
    if url.scheme() == "ws" {
        let host = url.host_str().unwrap_or("").to_ascii_lowercase();
        if policy::is_mixed_content(req.initiator.as_ref(), crate::request::Destination::Empty, url) {
            return Err(NetError::Blocked(BlockReason::MixedContent));
        }
        // Sin cifrar solo hacia la propia maquina o hacia lo que el usuario autorizo.
        if !crate::fetch::is_https_first_exempt(&host) && !inner.is_http_allowed(&host) && !req.allow_local_network {
            return Err(NetError::Blocked(BlockReason::Scheme));
        }
    }
    Ok(())
}

fn open(inner: &Arc<Inner>, req: &WsRequest, sh: &Shared) -> Result<Opened, NetError> {
    let mut url = req.url.clone();
    if !matches!(url.scheme(), "ws" | "wss") || url.host_str().is_none() {
        return Err(NetError::UnsupportedScheme(url.scheme().to_string()));
    }
    if url.fragment().is_some() {
        return Err(NetError::InvalidUrl);
    }
    if req.protocols.iter().enumerate().any(|(i, p)| !is_token(p) || req.protocols[..i].contains(p)) {
        return Err(NetError::Protocol("subprotocolos no validos".into()));
    }
    let host_lc = url.host_str().unwrap_or("").to_ascii_lowercase();
    // HSTS: el sitio exige cifrado.
    if url.scheme() == "ws" && inner.hsts.is_known(host_lc.trim_start_matches('[').trim_end_matches(']')) {
        url.set_scheme("wss").map_err(|_| NetError::InvalidUrl)?;
    }
    policy_error(inner, &WsRequest { url: url.clone(), ..req.clone() })?;
    let https = url.scheme() == "wss";
    let host = url.host_str().ok_or(NetError::InvalidUrl)?.to_string();
    let bare = host.trim_start_matches('[').trim_end_matches(']').to_string();
    let port = url.port_or_default().ok_or(NetError::InvalidUrl)?;
    let cfg = &inner.config;
    let (chost, cport) = match &cfg.proxy {
        Some(p) => (p.host.clone(), p.port),
        None => (bare.clone(), port),
    };
    let proxied = cfg.proxy.is_some();
    let ip_ok = |addr: std::net::SocketAddr| {
        let Some(init) = &req.initiator else { return true };
        proxied || req.allow_local_network || connect::socket_space(addr) >= req.initiator_address_space || inner.is_local_allowed(&init.serialize())
    };
    let open = || -> Result<std::net::TcpStream, NetError> {
        let addrs = connect::resolve(&chost, cport, cfg.dns_timeout, &sh.cancel)?;
        let mut tcp = connect::connect(addrs, cfg.connect_timeout, &sh.cancel, &ip_ok)?;
        let _ = tcp.set_read_timeout(Some(cfg.connect_timeout));
        let _ = tcp.set_write_timeout(Some(cfg.connect_timeout));
        if proxied {
            crate::fetch::proxy_connect(&mut tcp, &crate::fetch::tunnel_authority(&url)?)?;
        }
        Ok(tcp)
    };
    let tcp = open()?;
    check_cancel(sh)?;
    let mut stream = if https {
        crate::tls::handshake(tcp, &bare, &[b"http/1.1"], cfg.own_tls13, || {
            check_cancel(sh)?;
            open()
        })?
    } else {
        Stream::Plain(tcp)
    };
    stream.set_read_timeout(Some(connect::POLL));
    let _ = stream.tcp().set_write_timeout(Some(WRITE_TIMEOUT));

    // Peticion.
    let mut key_raw = [0u8; 16];
    random_bytes(&mut key_raw).map_err(|_| NetError::Config("aleatoriedad no disponible".into()))?;
    let key = rsm_codec::base64::encode(&key_raw);
    let mut headers: Vec<(String, String)> = vec![
        ("Host".into(), url.host_port()),
        ("Connection".into(), "Upgrade".into()),
        ("Upgrade".into(), "websocket".into()),
        ("Origin".into(), req.initiator.as_ref().map_or_else(|| "null".to_string(), |o| if o.is_opaque() { "null".into() } else { o.serialize() })),
        ("Sec-WebSocket-Version".into(), "13".into()),
        ("Sec-WebSocket-Key".into(), key.clone()),
        ("User-Agent".into(), cfg.user_agent.clone()),
        ("Pragma".into(), "no-cache".into()),
        ("Cache-Control".into(), "no-cache".into()),
    ];
    if !cfg.accept_language.is_empty() {
        headers.push(("Accept-Language".into(), cfg.accept_language.clone()));
    }
    if !req.protocols.is_empty() {
        headers.push(("Sec-WebSocket-Protocol".into(), req.protocols.join(", ")));
    }
    if req.deflate {
        headers.push(("Sec-WebSocket-Extensions".into(), fr::DEFLATE_OFFER.into()));
    }
    // Cookies: la URL es la equivalente en http(s).
    let mut cookie_url = url.clone();
    let _ = cookie_url.set_scheme(if https { "https" } else { "http" });
    let top = req.top_level_site.clone().unwrap_or_else(|| Site::from_url(&cookie_url));
    let same_site = {
        let url_site = Site::from_url(&cookie_url);
        if url_site != top {
            SameSiteContext::CrossSite
        } else {
            match &req.initiator {
                None => SameSiteContext::SameSite,
                Some(o) if Site::from_origin(o) == url_site => SameSiteContext::SameSite,
                Some(_) => SameSiteContext::CrossSite,
            }
        }
    };
    // Los WebSocket no heredan el acceso de la Storage Access API (como Chrome hoy).
    let cctx = CookieContext { url: &cookie_url, top_level_site: &top, same_site, http_api: true, storage_access: false };
    if req.credentials
        && let Some(c) = inner.cookies.cookie_header(&cctx)
    {
        headers.push(("Cookie".into(), c));
    }
    let data = crate::h1::serialize_request("GET", url.path_and_query(), &headers, &[]);
    stream.write_all(&data).and_then(|_| stream.flush()).map_err(|e| NetError::from_io(&e, TimeoutPhase::Response))?;

    // Respuesta.
    // El plazo de apertura de Chrome (240 s).
    let deadline = Instant::now() + cfg.response_timeout.min(Duration::from_secs(240));
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        if buf.len() > MAX_HANDSHAKE_HEAD {
            return Err(NetError::TooLarge("respuesta del apreton de manos"));
        }
        check_cancel(sh)?;
        if Instant::now() >= deadline {
            return Err(NetError::Timeout(TimeoutPhase::Response));
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err(NetError::ConnectionClosed),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
            Err(e) => return Err(NetError::from_io(&e, TimeoutPhase::Response)),
        }
    };
    let leftover = buf[end..].to_vec();
    let head = crate::h1::parse_head(&buf[..end])?;
    if head.status != 101 {
        return Err(NetError::Protocol(format!("el servidor respondio {} en vez de 101", head.status)));
    }
    let h = &head.headers;
    let upgrade_ok = h.get_list("upgrade").iter().any(|v| v.eq_ignore_ascii_case("websocket"));
    let conn_ok = h.get_list("connection").iter().any(|v| v.eq_ignore_ascii_case("upgrade"));
    if !upgrade_ok || !conn_ok {
        return Err(NetError::Protocol("faltan Upgrade o Connection".into()));
    }
    let mut accepts = h.get_all("sec-websocket-accept");
    let accept = accepts.next().map(str::trim);
    if accept.is_none() || accepts.next().is_some() {
        return Err(NetError::Protocol("Sec-WebSocket-Accept ausente o repetido".into()));
    }
    let digest = hash(HashAlg::Sha1, format!("{key}{GUID}").as_bytes()).map_err(|_| NetError::Config("SHA-1 no disponible".into()))?;
    if accept != Some(rsm_codec::base64::encode(&digest).as_str()) {
        return Err(NetError::Protocol("Sec-WebSocket-Accept no coincide".into()));
    }
    let neg = fr::negotiate(h.get_combined("sec-websocket-extensions").as_deref(), req.deflate).map_err(|m| NetError::Protocol(m.into()))?;
    let mut protos = h.get_all("sec-websocket-protocol");
    let protocol = match protos.next() {
        None => String::new(),
        Some(p) => {
            let p = p.trim();
            if protos.next().is_some() || !req.protocols.iter().any(|r| r == p) {
                return Err(NetError::Protocol("subprotocolo no pedido".into()));
            }
            p.to_string()
        }
    };
    if req.credentials {
        inner.cookies.store_response(&cctx, h.get_all("set-cookie"));
    }
    Ok(Opened { stream, leftover, protocol, neg })
}

fn check_cancel(sh: &Shared) -> Result<(), NetError> {
    if sh.cancel.load(Ordering::Acquire) { Err(NetError::Cancelled) } else { Ok(()) }
}

/// Conexion abierta: bucle de lectura y escritura.
struct Session {
    stream: Stream,
    reader: FrameReader,
    asm: Assembler,
    held: Held,
    max_held: usize,
    deflate: bool,
    tx: Sender<WsEvent>,
    sh: Arc<Shared>,
    /// Cuando se envio el cierre.
    sent_close: Option<Instant>,
    timeout_set: Option<Duration>,
}

/// Hay algo que leer (o el otro extremo cerro) sin bloquear.
fn readable(tcp: &std::net::TcpStream) -> bool {
    if tcp.set_nonblocking(true).is_err() {
        return false;
    }
    let mut b = [0u8; 1];
    let r = tcp.peek(&mut b);
    let _ = tcp.set_nonblocking(false);
    r.is_ok()
}

fn abnormal() -> WsEvent {
    WsEvent::Closed { code: 1006, reason: String::new(), clean: false }
}

impl Session {
    fn write_frame(&mut self, opcode: u8, fin: bool, payload: &[u8]) -> Result<(), NetError> {
        let mut mask = [0u8; 4];
        random_bytes(&mut mask).map_err(|_| NetError::Config("aleatoriedad no disponible".into()))?;
        let data = fr::encode_frame(opcode, fin, payload, mask);
        self.write_raw(&data)
    }

    /// Escribe por trozos, leyendo lo que el servidor ya haya enviado entre uno y otro: dos
    /// extremos que escriben sin leer se bloquean mutuamente (un eco de un mensaje grande).
    fn write_raw(&mut self, data: &[u8]) -> Result<(), NetError> {
        for chunk in data.chunks(WRITE_CHUNK) {
            if self.sh.cancel.load(Ordering::Acquire) {
                return Err(NetError::Cancelled);
            }
            self.drain_readable();
            self.stream.write_all(chunk).map_err(|e| NetError::from_io(&e, TimeoutPhase::Total))?;
        }
        self.stream.flush().map_err(|e| NetError::from_io(&e, TimeoutPhase::Total))
    }

    /// Pasa a las tramas lo que hay ya en el socket, sin esperar.
    fn drain_readable(&mut self) {
        let mut buf = [0u8; 16 * 1024];
        for _ in 0..64 {
            if self.sh.in_bytes.load(Ordering::Acquire) > MAX_QUEUED_IN || !readable(self.stream.tcp()) {
                return;
            }
            self.set_poll(Duration::from_millis(1));
            match self.stream.read(&mut buf) {
                Ok(n) if n > 0 => self.reader.push(&buf[..n]),
                _ => return,
            }
        }
    }

    fn write_message(&mut self, opcode: u8, data: &[u8]) -> Result<(), NetError> {
        if data.len() <= fr::SEND_CHUNK {
            return self.write_frame(opcode, true, data);
        }
        let mut chunks = data.chunks(fr::SEND_CHUNK).peekable();
        let mut first = true;
        while let Some(c) = chunks.next() {
            if self.sh.cancel.load(Ordering::Acquire) {
                return Err(NetError::Cancelled);
            }
            self.write_frame(if first { opcode } else { fr::OP_CONT }, chunks.peek().is_none(), c)?;
            first = false;
        }
        Ok(())
    }

    fn set_poll(&mut self, d: Duration) {
        if self.timeout_set != Some(d) {
            self.stream.set_read_timeout(Some(d));
            self.timeout_set = Some(d);
        }
    }

    fn fail(&mut self, e: NetError) -> Option<WsEvent> {
        let _ = self.tx.send(WsEvent::Error(e));
        Some(abnormal())
    }

    fn violation(&mut self, v: Violation) -> Option<WsEvent> {
        if self.sent_close.is_none() {
            let _ = self.write_frame(fr::OP_CLOSE, true, &fr::close_payload(Some(v.close_code()), ""));
        }
        self.fail(NetError::Protocol(v.message().into()))
    }

    /// Hace de la conexion lo que toque hasta que acaba; devuelve el ultimo evento.
    fn drive(&mut self, cmds: &Receiver<Cmd>) -> Option<WsEvent> {
        let mut buf = vec![0u8; 64 * 1024];
        let mut last_io = Instant::now();
        loop {
            if self.sh.cancel.load(Ordering::Acquire) {
                return None;
            }
            // Ordenes de la pagina.
            loop {
                match cmds.try_recv() {
                    Ok(Cmd::Text(t)) => {
                        let n = t.len();
                        if self.sent_close.is_none()
                            && let Err(e) = self.write_message(fr::OP_TEXT, t.as_bytes())
                        {
                            return self.fail(e);
                        }
                        self.sent(n);
                    }
                    Ok(Cmd::Binary(b)) => {
                        let n = b.len();
                        if self.sent_close.is_none()
                            && let Err(e) = self.write_message(fr::OP_BINARY, &b)
                        {
                            return self.fail(e);
                        }
                        self.sent(n);
                    }
                    Ok(Cmd::Close(code, reason)) => {
                        if self.sent_close.is_none() {
                            if let Err(e) = self.write_frame(fr::OP_CLOSE, true, &fr::close_payload(code, &reason)) {
                                return self.fail(e);
                            }
                            self.sent_close = Some(Instant::now());
                        }
                    }
                    Ok(Cmd::Fail) => return self.fail(NetError::TooLarge("cola de envio")),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return None,
                }
            }
            if self.sent_close.is_some_and(|t| t.elapsed() >= CLOSE_WAIT) {
                return Some(abnormal());
            }
            // Tramas ya recibidas.
            loop {
                match self.reader.next(self.deflate) {
                    Ok(Some(f)) => {
                        if let Some(end) = self.frame(f) {
                            return end;
                        }
                    }
                    Ok(None) => break,
                    Err(v) => return self.violation(v),
                }
            }
            let partial = self.reader.buffered() + self.asm.buffered();
            let queued = self.sh.in_bytes.load(Ordering::Acquire);
            let full = self.held.set(partial + queued, self.max_held);
            if full && queued == 0 && partial > SMALL_HELD {
                return self.violation(Violation::TooBig);
            }
            if queued > MAX_QUEUED_IN || (full && queued > 0) {
                // La pagina no atiende: se frena al servidor por TCP.
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            self.set_poll(if last_io.elapsed() < Duration::from_secs(2) { Duration::from_millis(5) } else { Duration::from_millis(30) });
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    if self.sent_close.is_some() {
                        return Some(abnormal());
                    }
                    return self.fail(NetError::ConnectionClosed);
                }
                Ok(n) => {
                    last_io = Instant::now();
                    self.reader.push(&buf[..n]);
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {
                    if self.reader.has_partial() && last_io.elapsed() >= FRAME_STALL {
                        return self.fail(NetError::Timeout(TimeoutPhase::Body));
                    }
                }
                Err(e) => return self.fail(NetError::from_io(&e, TimeoutPhase::Body)),
            }
        }
    }

    fn sent(&mut self, n: usize) {
        self.sh.out_bytes.fetch_sub(n, Ordering::AcqRel);
        let _ = self.tx.send(WsEvent::Sent(n));
    }

    /// Atiende una trama. `Some(fin)` si la conexion acaba aqui.
    fn frame(&mut self, f: Frame) -> Option<Option<WsEvent>> {
        match f.opcode {
            fr::OP_PING => {
                if self.sent_close.is_none()
                    && let Err(e) = self.write_frame(fr::OP_PONG, true, &f.payload)
                {
                    return Some(self.fail(e));
                }
                None
            }
            fr::OP_PONG => None,
            fr::OP_CLOSE => {
                let (code, reason) = match fr::parse_close(&f.payload) {
                    Ok(Some((c, r))) => (Some(c), r),
                    Ok(None) => (None, String::new()),
                    Err(v) => return Some(self.violation(v)),
                };
                if self.sent_close.is_none() {
                    // Se responde con el mismo codigo, sin motivo.
                    let _ = self.write_frame(fr::OP_CLOSE, true, &fr::close_payload(code, ""));
                }
                Some(Some(WsEvent::Closed { code: code.unwrap_or(1005), reason, clean: true }))
            }
            _ => match self.asm.push(f) {
                Ok(Some(m)) => {
                    // Lo que llega con el cierre ya empezado no se entrega.
                    if self.sent_close.is_some() {
                        return None;
                    }
                    let ev = match m {
                        Message::Text(s) => {
                            self.sh.in_bytes.fetch_add(s.len(), Ordering::AcqRel);
                            WsEvent::Text(s)
                        }
                        Message::Binary(b) => {
                            self.sh.in_bytes.fetch_add(b.len(), Ordering::AcqRel);
                            WsEvent::Binary(b)
                        }
                    };
                    if self.tx.send(ev).is_err() {
                        return Some(None);
                    }
                    None
                }
                Ok(None) => None,
                Err(v) => Some(self.violation(v)),
            },
        }
    }
}

#[cfg(test)]
#[path = "ws_tests.rs"]
mod tests;
