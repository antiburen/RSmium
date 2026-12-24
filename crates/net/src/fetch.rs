//! Algoritmo principal de Fetch: esquemas, HSTS y HTTPS primero, politicas, cache, red,
//! redirecciones y entrega del cuerpo por eventos.

use crate::cache::{self, CacheControl, CachedResponse};
use crate::client::{Abort, Inner, MAX_PREFLIGHT_ENTRIES, PreflightEntry};
use crate::connect::{self, Stream};
use crate::cookies::{CookieContext, SameSiteContext};
use crate::decode::BodyDecoder;
use crate::error::{BlockReason, NetError, TimeoutPhase};
use crate::h1::{self, BodyReader, Conn, Ctx};
use crate::h2::{H2Conn, H2Stream};
use crate::headers::{Headers, is_forbidden_request_header};
use crate::pipe::Feed;
use crate::policy;
use crate::pool::{Acquired, Lease, PoolKey, Rank};
use crate::request::{AddressSpace, Body, CacheMode, CredentialsMode, Destination, Method, Mode, RedirectMode, ReferrerPolicy, Request};
use crate::response::{Event, HttpVersion, ResponseHead, ResponseType, SecurityInfo};
use crate::time;
use rsm_sys::tls::ConnectionInfo;
use rsm_url::{Origin, Site, Url};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::time::{Duration, Instant};

/// Redirecciones maximas (Fetch).
const MAX_REDIRECTS: usize = 20;
/// Trozo maximo que se lee de un archivo local.
const FILE_CHUNK: usize = 64 * 1024;
/// El `deadline` de una peticion sin plazo total.
const NO_DEADLINE: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);
/// Escritura atascada: el otro extremo no recoge nada en este tiempo.
const WRITE_STALL: Duration = Duration::from_secs(60);
/// Trozo en que sale un cuerpo grande: entre uno y otro se mira si se cancelo o ya hay respuesta.
const UPLOAD_CHUNK: usize = 64 << 10;
/// Bytes maximos de la respuesta de un proxy a CONNECT.
const MAX_PROXY_RESPONSE: usize = 16 * 1024;
/// Cuerpo de un preflight que aun se lee para no cerrar su conexion.
const MAX_PREFLIGHT_BODY: u64 = 4096;
/// Lo que se espera como mucho por ese cuerpo: la peticion que va detras no puede depender de que
/// el servidor llegue a mandarlo.
const PREFLIGHT_BODY_WAIT: Duration = Duration::from_millis(50);
/// ALPN que se ofrece.
pub(crate) const ALPN: &[&[u8]] = &[b"h2", b"http/1.1"];

/// Canal hacia el integrador con contrapresion y cancelacion.
struct Sink {
    tx: SyncSender<Event>,
    cancel: Arc<AtomicBool>,
}

impl Sink {
    fn send(&self, mut ev: Event) -> Result<(), NetError> {
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(NetError::Cancelled);
            }
            match self.tx.try_send(ev) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(e)) => {
                    ev = e;
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TrySendError::Disconnected(_)) => return Err(NetError::Cancelled),
            }
        }
    }
}

/// Punto de entrada desde el hilo de trabajo.
pub(crate) fn run(inner: Arc<Inner>, req: Request, rank: Rank, tx: SyncSender<Event>, cancel: Arc<AtomicBool>, abort: Arc<Abort>) {
    let sink = Sink { tx, cancel: cancel.clone() };
    let total = req.timeout.or(inner.config.total_timeout).unwrap_or(NO_DEADLINE);
    let ctx = Ctx { cancel, idle: inner.config.read_timeout, deadline: Instant::now() + total };
    let mut f = Fetcher::new(inner.clone(), req, ctx);
    f.rank = rank;
    f.writing = Some(abort);
    if let Err(e) = f.main(&sink)
        && (!matches!(e, NetError::Cancelled) || !sink.cancel.load(Ordering::Relaxed))
    {
        let _ = sink.send(Event::Error(e));
    }
    inner.maybe_persist();
}

/// Ver [`crate::Client::preconnect`].
pub(crate) fn preconnect(inner: Arc<Inner>, req: Request, dns_only: bool, abort: Arc<Abort>) {
    let deadline = Instant::now() + inner.config.preconnect_timeout;
    let ctx = Ctx { cancel: abort.cancel.clone(), idle: inner.config.read_timeout, deadline };
    let mut f = Fetcher::new(inner, req, ctx);
    // El plazo vale tambien para cada espera de la conexion y la negociacion (`Fetcher::limit`).
    f.upgrade_deadline = Some(deadline);
    f.abort = Some(abort);
    let _ = f.prepare(dns_only);
}

/// Cuerpo de una respuesta en curso.
enum BodySrc {
    None,
    H1 { reader: Box<BodyReader>, lease: Option<Lease> },
    H2(H2Stream),
    Mem(Arc<Vec<u8>>, usize),
    File(std::fs::File),
}

impl BodySrc {
    fn next(&mut self, ctx: &Ctx) -> Result<Option<Vec<u8>>, NetError> {
        match self {
            BodySrc::None => Ok(None),
            BodySrc::H1 { reader, lease } => match reader.next_chunk(ctx)? {
                Some(c) => Ok(Some(c)),
                None => {
                    if let Some(l) = lease.take() {
                        let c = reader.take_reusable();
                        let ok = c.is_some();
                        l.release(c, ok);
                    }
                    Ok(None)
                }
            },
            BodySrc::H2(s) => s.next_chunk(ctx),
            BodySrc::Mem(data, pos) => {
                if *pos >= data.len() {
                    return Ok(None);
                }
                let end = (*pos + FILE_CHUNK).min(data.len());
                let out = data[*pos..end].to_vec();
                *pos = end;
                Ok(Some(out))
            }
            BodySrc::File(f) => {
                ctx.check()?;
                let mut buf = vec![0u8; FILE_CHUNK];
                let n = f.read(&mut buf).map_err(|e| NetError::Io(e.kind()))?;
                if n == 0 {
                    return Ok(None);
                }
                buf.truncate(n);
                Ok(Some(buf))
            }
        }
    }

    fn trailers(&self) -> Headers {
        match self {
            BodySrc::H1 { reader, .. } => reader.trailers.clone(),
            BodySrc::H2(s) => s.trailers.clone(),
            _ => Headers::new(),
        }
    }
}

/// Respuesta de un salto (red, cache o esquema local).
struct Resp {
    status: u16,
    reason: String,
    headers: Headers,
    version: HttpVersion,
    remote: Option<SocketAddr>,
    /// Espacio de direcciones conocido sin conexion (cache, documentos heredados).
    space: Option<AddressSpace>,
    tls: Option<ConnectionInfo>,
    from_cache: bool,
    /// Ver [`ResponseHead::identity`].
    identity: u64,
    body: BodySrc,
    /// Plan para guardar en cache al terminar el cuerpo.
    store: Option<StorePlan>,
}

struct StorePlan {
    key: String,
    vary: Vec<(String, Option<String>)>,
    request_time: i64,
    response_time: i64,
}

impl Resp {
    fn local(status: u16, mime: &str, body: BodySrc) -> Resp {
        let mut headers = Headers::new();
        headers.append("content-type", mime);
        // Sin red, sin espacio propio: lo pone quien la crea (si no, cuenta como publica).
        Resp {
            status,
            reason: "OK".into(),
            headers,
            version: HttpVersion::None,
            remote: None,
            space: None,
            tls: None,
            from_cache: false,
            identity: 0,
            body,
            store: None,
        }
    }

    /// Espacio de direcciones de donde viene: el del servidor, el guardado con la respuesta
    /// (cache) o el heredado de quien la pidio (`data:`, `about:blank`). Sin ninguno, publico:
    /// lo mas restrictivo para lo que la pagina pueda pedir despues.
    fn space(&self) -> AddressSpace {
        self.remote.map(connect::socket_space).or(self.space).unwrap_or(AddressSpace::Public)
    }

    fn from_cache(c: &CachedResponse) -> Resp {
        Resp {
            status: c.status,
            reason: c.reason.clone(),
            headers: c.headers.clone(),
            version: HttpVersion::None,
            remote: None,
            space: Some(c.address_space),
            tls: None,
            from_cache: true,
            identity: c.identity,
            body: BodySrc::Mem(c.body.clone(), 0),
            store: None,
        }
    }
}

struct Fetcher {
    inner: Arc<Inner>,
    req: Request,
    ctx: Ctx,
    url: Url,
    method: Method,
    body: Body,
    author_headers: Headers,
    url_list: Vec<Url>,
    tainted: bool,
    fetch_site: &'static str,
    referrer_policy: Option<ReferrerPolicy>,
    /// URL pasadas a HTTPS por la politica de HTTPS primero (para detectar bucles).
    upgraded: Vec<String>,
    security: SecurityInfo,
    /// `redirect: manual` y la respuesta es una redireccion.
    manual_redirect: bool,
    /// Limite del intento de subida a HTTPS en curso.
    upgrade_deadline: Option<Instant>,
    /// En un `preconnect`, como cortarlo.
    abort: Option<Arc<Abort>>,
    /// En una peticion: donde dejar el socket mientras se escribe un cuerpo grande.
    writing: Option<Arc<Abort>>,
    /// Turno al esperar plaza con el host.
    rank: Rank,
    /// Tiempos para Resource Timing.
    rec: crate::timing::Recorder,
    /// La peticion que sigue a la redireccion entregada (`Request::stepwise`).
    next: Option<Box<Request>>,
}

/// Hosts que HTTPS primero deja ir por HTTP: `localhost`, `*.localhost` y direcciones de
/// loopback, que no salen del equipo.
pub(crate) fn is_https_first_exempt(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h == "localhost" || h.ends_with(".localhost") {
        return true;
    }
    let bare = h.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.is_loopback(),
        Ok(IpAddr::V6(v6)) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v| v.is_loopback()),
        Err(_) => false,
    }
}

fn is_upgrade_failure(e: &NetError) -> bool {
    matches!(
        e,
        NetError::Connect(_)
            | NetError::Timeout(TimeoutPhase::Connect | TimeoutPhase::Tls | TimeoutPhase::Response)
            | NetError::Certificate { .. }
            | NetError::Tls(_)
            | NetError::ConnectionClosed
            | NetError::Protocol(_)
            | NetError::Io(_)
    )
}

impl Fetcher {
    fn new(inner: Arc<Inner>, req: Request, ctx: Ctx) -> Fetcher {
        let mut author_headers = Headers::new();
        for (n, v) in req.headers.iter() {
            if !is_forbidden_request_header(n) {
                author_headers.append(n, v);
            }
        }
        let fetch_site = policy::fetch_site(req.initiator.as_ref(), &req.url);
        let mut f = Fetcher {
            url: req.url.clone(),
            method: req.method.clone(),
            body: req.body.clone(),
            url_list: vec![req.url.clone()],
            referrer_policy: req.referrer_policy,
            inner,
            req,
            ctx,
            author_headers,
            tainted: false,
            fetch_site,
            upgraded: Vec::new(),
            security: SecurityInfo::default(),
            manual_redirect: false,
            upgrade_deadline: None,
            abort: None,
            writing: None,
            rank: (0, 0),
            rec: crate::timing::Recorder::new(),
            next: None,
        };
        if let Some(c) = &f.req.chain {
            (f.url_list, f.tainted, f.fetch_site) = (c.url_list.clone(), c.tainted, c.fetch_site);
            (f.upgraded, f.security) = (c.upgraded.clone(), c.security.clone());
            f.rec = crate::timing::Recorder::resumed(c.started);
        }
        f
    }

    /// La peticion que sigue a una redireccion a `next`, con lo andado.
    fn continuation(&self, next: Url) -> Box<Request> {
        let mut r = self.req.clone();
        (r.method, r.body, r.headers) = (self.method.clone(), self.body.clone(), self.author_headers.clone());
        (r.referrer_policy, r.answered) = (self.referrer_policy, None);
        let mut url_list = self.url_list.clone();
        url_list.push(next.clone());
        r.url = next;
        let (upgraded, security) = (self.upgraded.clone(), self.security.clone());
        r.chain = Some(Box::new(crate::follow::Chain {
            url_list,
            tainted: self.tainted,
            fetch_site: self.fetch_site,
            upgraded,
            security,
            started: self.rec.started(),
        }));
        Box::new(r)
    }

    fn main(&mut self, sink: &Sink) -> Result<(), NetError> {
        if let Method::Other(m) = &self.method
            && Method::parse(m).is_none()
        {
            return Err(NetError::Protocol("metodo no valido".into()));
        }
        if self.req.url.has_credentials() && self.req.mode == Mode::Cors {
            return Err(NetError::Blocked(BlockReason::UrlCredentials));
        }
        loop {
            self.ctx.check()?;
            let url = self.url.clone();
            // Fetch, "main fetch": en modo same-origin, una URL de otro origen es un error de red
            // antes de enviar nada (tambien tras cada redireccion); `data:` es del mismo origen.
            if self.req.mode == Mode::SameOrigin
                && let Some(init) = &self.req.initiator
                && url.scheme() != "data"
                && (self.tainted || !init.same_origin(&url.origin()))
            {
                return Err(NetError::Blocked(BlockReason::Cors("modo same-origin".into())));
            }
            let resp = match (self.req.answered.take(), url.scheme()) {
                // Contestada por quien integra: sin red, ni cookies ni nada de lo que diga.
                (Some((status, headers)), _) => {
                    let mut r = Resp::local(status, "", BodySrc::None);
                    (r.headers, r.from_cache) = (headers, true);
                    r
                }
                (None, scheme) => match scheme {
                    "about" => {
                        if url.path() != "blank" {
                            return Err(NetError::UnsupportedScheme(url.as_str().into()));
                        }
                        let mut r = Resp::local(200, "text/html;charset=utf-8", BodySrc::None);
                        // Hereda el espacio de quien lo crea (publico si nadie).
                        r.space = Some(self.req.initiator_address_space);
                        r
                    }
                    "data" => {
                        let d = crate::schemes::parse_data_url(&url).ok_or(NetError::InvalidUrl)?;
                        let mut r = Resp::local(200, &d.mime, BodySrc::Mem(Arc::new(d.body), 0));
                        r.space = Some(self.req.initiator_address_space);
                        r
                    }
                    "file" => self.file_response(&url)?,
                    "http" | "https" => self.http_step(&url)?,
                    other => return Err(NetError::UnsupportedScheme(other.into())),
                },
            };
            if let Some(resp) = self.process(resp)? {
                return self.deliver(resp, sink);
            }
        }
    }

    fn file_response(&self, url: &Url) -> Result<Resp, NetError> {
        // `file:` solo en navegaciones de nivel superior iniciadas por el usuario.
        if !(self.req.destination == Destination::Document && self.req.user_activated && self.req.initiator.is_none() && self.url_list.len() == 1) {
            return Err(NetError::Blocked(BlockReason::FileNotAllowed));
        }
        let path = crate::schemes::file_path(url)?;
        let meta = std::fs::metadata(&path).map_err(|e| NetError::Io(e.kind()))?;
        if meta.is_dir() {
            let html = crate::schemes::directory_listing(&path, url)?;
            return Ok(Resp::local(200, "text/html;charset=utf-8", BodySrc::Mem(Arc::new(html), 0)));
        }
        let f = std::fs::File::open(&path).map_err(|e| NetError::Io(e.kind()))?;
        let mut r = Resp::local(200, crate::schemes::mime_for_path(&path), BodySrc::File(f));
        r.headers.append("content-length", &meta.len().to_string());
        Ok(r)
    }

    /// La URL a la que se conecta de verdad por `original` (HSTS y HTTPS primero) y si es una
    /// subida de HTTPS primero; o por que no se conecta (puerto prohibido, contenido mixto).
    fn secured(&mut self, original: &Url) -> Result<(Url, bool), NetError> {
        if policy::is_bad_port(original) {
            return Err(NetError::Blocked(BlockReason::BadPort));
        }
        let host = original.host_str().unwrap_or("").to_ascii_lowercase();
        let mut url = original.clone();
        let mut https_first = false;
        if url.scheme() == "http" {
            if self.inner.hsts.is_known(&host) {
                set_https(&mut url)?;
                self.security.hsts_upgraded = true;
            } else if !self.inner.is_http_allowed(&host) && !is_https_first_exempt(&host) {
                if self.upgraded.iter().any(|u| u == original.as_str()) {
                    // El sitio redirige de HTTPS a HTTP: bucle. Solo se sigue si hay permiso.
                    if !self.req.allow_http_fallback {
                        return Err(NetError::HttpsUpgradeFailed(Box::new(NetError::TooManyRedirects)));
                    }
                    self.security.http_fallback = true;
                } else {
                    set_https(&mut url)?;
                    https_first = true;
                    self.upgraded.push(original.as_str().to_string());
                    self.security.https_first_upgraded = true;
                }
            }
        }
        if url.scheme() == "http" && policy::is_mixed_content(self.req.initiator.as_ref(), self.req.destination, &url) {
            return Err(NetError::Blocked(BlockReason::MixedContent));
        }
        Ok((url, https_first))
    }

    /// [`crate::Client::preconnect`] con las mismas reglas que [`Self::http_step`].
    fn prepare(&mut self, dns_only: bool) -> Result<(), NetError> {
        let original = self.url.clone();
        if !matches!(original.scheme(), "http" | "https") {
            return Ok(());
        }
        let (url, _) = self.secured(&original)?;
        let host = url.host_str().ok_or(NetError::InvalidUrl)?.to_string();
        let port = url.port_or_default().ok_or(NetError::InvalidUrl)?;
        if dns_only {
            // Con proxy, quien resuelve es el.
            if self.inner.config.proxy.is_none() {
                let bare = host.trim_start_matches('[').trim_end_matches(']');
                connect::resolve(bare, port, self.limit(self.inner.config.dns_timeout), &self.ctx.cancel)?;
            }
            return Ok(());
        }
        let key = PoolKey { https: url.scheme() == "https", host, port, partition: self.partition(&url), credentials: self.include_credentials(&url) };
        let Some(permit) = self.inner.pool.reserve(&key) else { return Ok(()) };
        let stream = self.open_stream(&url)?;
        if self.abort.as_ref().is_some_and(|a| !a.release()) {
            return Err(NetError::Cancelled);
        }
        if stream.tls_info().is_some_and(|t| t.alpn.as_deref() == Some(b"h2")) {
            let conn = H2Conn::start(stream, self.inner.config.idle_timeout)?;
            self.inner.pool.add_h2(&key, conn);
            drop(permit);
        } else {
            let mut conn = Conn::new(stream);
            conn.unused = true;
            permit.into_idle(conn);
        }
        Ok(())
    }

    /// HSTS, HTTPS primero, contenido mixto y salto de red con vuelta a HTTP si se autorizo.
    fn http_step(&mut self, original: &Url) -> Result<Resp, NetError> {
        let (url, https_first) = self.secured(original)?;
        if https_first {
            self.upgrade_deadline = Some(Instant::now() + self.inner.config.https_upgrade_timeout);
        }
        let attempt = self.fetch_url(&url);
        self.upgrade_deadline = None;
        match attempt {
            Ok(r) => {
                self.url = url.clone();
                if let Some(last) = self.url_list.last_mut() {
                    *last = url;
                }
                Ok(r)
            }
            Err(e) if https_first && is_upgrade_failure(&e) => {
                if !self.req.allow_http_fallback {
                    return Err(NetError::HttpsUpgradeFailed(Box::new(e)));
                }
                if policy::is_mixed_content(self.req.initiator.as_ref(), self.req.destination, original) {
                    return Err(NetError::Blocked(BlockReason::MixedContent));
                }
                self.security.https_first_upgraded = false;
                self.security.http_fallback = true;
                let r = self.fetch_url(original)?;
                self.url = original.clone();
                Ok(r)
            }
            Err(e) => Err(e),
        }
    }

    /// Plazo `d` recortado al limite del intento de subida a HTTPS, si lo hay.
    fn limit(&self, d: Duration) -> Duration {
        match self.upgrade_deadline {
            Some(end) => d.min(end.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))),
            None => d,
        }
    }

    fn top_site(&self, url: &Url) -> Site {
        self.req.effective_top_site(url)
    }

    /// Origen de nivel superior: el de `url` en una navegacion de nivel superior; si no, el que
    /// diga la peticion.
    fn top_origin(&self, url: &Url) -> Option<Origin> {
        if self.req.destination == crate::request::Destination::Document { Some(url.origin()) } else { self.req.top_level_origin.clone() }
    }

    fn partition(&self, url: &Url) -> String {
        self.top_site(url).serialize()
    }

    /// Envia credenciales (cookies) segun el modo (Fetch 4.5, paso 8) y si COEP las permite.
    fn include_credentials(&self, url: &Url) -> bool {
        self.mode_includes_credentials(url) && self.coep_allows_credentials(url)
    }

    /// "Cross-Origin-Embedder-Policy allows credentials": con `credentialless`, una peticion
    /// `no-cors` a otro origen (o que ya paso por otro) va sin credenciales.
    fn coep_allows_credentials(&self, url: &Url) -> bool {
        if self.req.mode != Mode::NoCors || self.req.embedder_policy != crate::isolation::Coep::Credentialless {
            return true;
        }
        match &self.req.initiator {
            None => true,
            Some(o) => !self.tainted && o.same_origin(&url.origin()),
        }
    }

    fn mode_includes_credentials(&self, url: &Url) -> bool {
        match self.req.credentials {
            CredentialsMode::Include => true,
            CredentialsMode::Omit => false,
            CredentialsMode::SameOrigin => match &self.req.initiator {
                None => true,
                Some(o) => !self.tainted && o.same_origin(&url.origin()),
            },
        }
    }

    /// La peticion va al sitio al que el documento tiene acceso sin particionar.
    fn storage_access(&self, url: &Url) -> bool {
        self.req.storage_access.as_ref().is_some_and(|s| *s == Site::from_url(url))
    }

    fn same_site_ctx(&self, url: &Url) -> SameSiteContext {
        let url_site = Site::from_url(url);
        if url_site != self.top_site(url) {
            return SameSiteContext::CrossSite;
        }
        match &self.req.initiator {
            None => SameSiteContext::SameSite,
            Some(o) if Site::from_origin(o) == url_site => SameSiteContext::SameSite,
            Some(_) if self.req.destination == Destination::Document && self.method.is_safe() => SameSiteContext::LaxNavigation,
            Some(_) => SameSiteContext::CrossSite,
        }
    }

    fn origin_header(&self, url: &Url) -> Option<String> {
        let init = self.req.initiator.as_ref()?;
        let cors = self.req.mode == Mode::Cors;
        // Fetch, «append a request Origin header»: un GET o HEAD solo la lleva si la respuesta es
        // de tipo `cors`; al mismo origen no, aunque la peticion sea en modo `cors`.
        if matches!(self.method, Method::Get | Method::Head) && self.response_tainting(url) != ResponseType::Cors {
            return None;
        }
        if self.tainted || init.is_opaque() {
            return Some("null".into());
        }
        let ser = init.serialize();
        if cors {
            return Some(ser);
        }
        let downgrade = init.is_potentially_trustworthy() && !policy::is_trustworthy(url);
        let cross = !init.same_origin(&url.origin());
        let null = match self.referrer_policy.unwrap_or(ReferrerPolicy::StrictOriginWhenCrossOrigin) {
            ReferrerPolicy::NoReferrer => true,
            ReferrerPolicy::NoReferrerWhenDowngrade | ReferrerPolicy::StrictOrigin | ReferrerPolicy::StrictOriginWhenCrossOrigin => downgrade,
            ReferrerPolicy::SameOrigin => cross,
            _ => false,
        };
        Some(if null { "null".into() } else { ser })
    }

    /// Cabeceras completas de una peticion a `url`.
    fn build_headers(&self, url: &Url) -> Headers {
        let cfg = &self.inner.config;
        // En el orden en que las manda Chrome (la prioridad, al final y solo en HTTP/2: ver
        // `send_h2`).
        let mut h = Headers::new();
        h.append("host", &url.host_port());
        // Fetch, HTTP-network-or-cache fetch: el modo de cache se cuenta al servidor.
        match self.req.cache {
            CacheMode::NoStore | CacheMode::Reload => {
                if !self.author_headers.contains("pragma") {
                    h.append("pragma", "no-cache");
                }
                if !self.author_headers.contains("cache-control") {
                    h.append("cache-control", "no-cache");
                }
            }
            CacheMode::NoCache if !self.author_headers.contains("cache-control") => {
                h.append("cache-control", "max-age=0");
            }
            _ => {}
        }
        if let Some(ch) = cfg.client_hints.as_ref().filter(|_| policy::is_trustworthy(url)) {
            // Las de alta entropia, como Chrome: las que pidio el origen de nivel superior y solo a
            // ese mismo origen (no se delegan con Permissions-Policy: a ningun otro).
            let mask = match self.top_origin(url) {
                Some(top) if top.same_origin(&url.origin()) => self.inner.accept_ch.get(url),
                _ => 0,
            };
            crate::client_hints::append(&mut h, ch, mask);
        }
        if let Some(o) = self.origin_header(url) {
            h.append("origin", &o);
        }
        if self.req.destination.is_navigation() {
            h.append("upgrade-insecure-requests", "1");
        }
        let ua = self.author_headers.get("user-agent").map(str::to_string).unwrap_or_else(|| cfg.user_agent.clone());
        h.append("user-agent", &ua);
        if !self.author_headers.contains("accept") {
            h.append("accept", policy::default_accept(self.req.destination));
        }
        if policy::is_trustworthy(url) {
            h.append("sec-fetch-site", self.fetch_site);
            h.append("sec-fetch-mode", policy::mode_str(self.req.mode));
            if self.req.destination.is_navigation() && self.req.user_activated {
                h.append("sec-fetch-user", "?1");
            }
            h.append("sec-fetch-dest", self.req.destination.as_str());
        }
        if let Some(r) = policy::compute_referrer(self.req.referrer.as_ref(), url, self.referrer_policy) {
            h.append("referer", &r);
        }
        // Un rango se cuenta sobre el cuerpo tal cual: sin compresion (Fetch, 4.5). Si no, lo
        // mismo que Chrome.
        let encoding = if self.author_headers.contains("range") { "identity" } else { "gzip, deflate, br, zstd" };
        h.append("accept-encoding", encoding);
        if !self.author_headers.contains("accept-language") && !cfg.accept_language.is_empty() {
            h.append("accept-language", &cfg.accept_language);
        }
        if self.include_credentials(url) {
            let top = self.top_site(url);
            let cctx =
                CookieContext { url, top_level_site: &top, same_site: self.same_site_ctx(url), http_api: true, storage_access: self.storage_access(url) };
            if let Some(c) = self.inner.cookies.cookie_header(&cctx) {
                h.append("cookie", &c);
            }
        }
        for (n, v) in self.author_headers.iter() {
            if n != "user-agent" {
                h.append(n, v);
            }
        }
        h
    }

    /// Cache HTTP + red (HTTP-network-or-cache fetch).
    fn fetch_url(&mut self, url: &Url) -> Result<Resp, NetError> {
        self.preflight(url)?;
        let headers = self.build_headers(url);
        let partition = self.partition(url);
        let key = cache::cache_key(&partition, url.without_fragment().as_str(), self.include_credentials(url));
        let mut mode = self.req.cache;
        // Con estas cabeceras la respuesta no es la normal: ni se toma de la cache ni se guarda.
        let conditional_author =
            ["if-modified-since", "if-none-match", "if-unmodified-since", "if-match", "if-range", "range"].iter().any(|n| self.author_headers.contains(n));
        if mode == CacheMode::Default && conditional_author {
            mode = CacheMode::NoStore;
        }
        let req_cc = CacheControl::parse(&self.author_headers);
        if mode == CacheMode::Default && req_cc.no_cache {
            mode = CacheMode::NoCache;
        }
        if req_cc.no_store {
            mode = CacheMode::NoStore;
        }
        let cacheable = self.method == Method::Get;
        let mut revalidate: Option<Arc<CachedResponse>> = None;
        if cacheable && !matches!(mode, CacheMode::NoStore | CacheMode::Reload) {
            if let Some(entry) = self.inner.cache.lookup(&key).filter(|e| cache::vary_matches(e, &headers)) {
                let now = time::now();
                match mode {
                    CacheMode::ForceCache | CacheMode::OnlyIfCached => return Ok(Resp::from_cache(&entry)),
                    CacheMode::Default if entry.is_fresh(now, &req_cc) => return Ok(Resp::from_cache(&entry)),
                    _ if entry.has_validator() => revalidate = Some(entry),
                    _ => {}
                }
            }
            if mode == CacheMode::OnlyIfCached && revalidate.is_none() {
                return Err(NetError::NotInCache);
            }
        }
        let mut send = headers.clone();
        if let Some(e) = &revalidate {
            for (n, v) in e.conditional_headers() {
                send.set(n, &v);
            }
        }
        let request_time = time::now();
        let body = self.body.clone();
        let method = self.method.clone();
        let mut resp = self.network(url, &method, &send, &body, self.include_credentials(url))?;
        let response_time = time::now();
        resp.identity = new_identity()?;
        if let Some(entry) = revalidate
            && resp.status == 304
        {
            // Si la fusion pasaria del tope de cabeceras, la entrada se descarta y se sirve la
            // guardada tal cual (con sus cabeceras completas), sin volver a guardarla.
            self.rec.revalidated();
            let (mut updated, merged) = match entry.updated_with(&resp.headers, request_time, response_time) {
                Some(u) => (u, true),
                None => {
                    self.inner.cache.remove(&key);
                    ((*entry).clone(), false)
                }
            };
            // Lo que vale es de donde vino la revalidacion.
            updated.address_space = resp.space();
            if merged && cache::is_storable(updated.status, &self.author_headers, &updated.headers, false) {
                self.inner.cache.store(&key, updated.clone());
            }
            let mut r = Resp::from_cache(&updated);
            // Las cookies del 304 si se procesan.
            for v in resp.headers.get_all("set-cookie") {
                r.headers.push_raw("set-cookie".into(), v.to_string());
            }
            r.from_cache = false;
            r.tls = resp.tls.take();
            r.remote = resp.remote;
            r.version = resp.version;
            return Ok(r);
        }
        if !self.method.is_safe() && resp.status < 400 {
            let targets =
                cache::invalidation_targets(&resp.headers).into_iter().filter_map(|t| url.join(&t).ok()).filter(|t| t.origin().same_origin(&url.origin()));
            for t in std::iter::once(url.clone()).chain(targets) {
                for credentials in [true, false] {
                    self.inner.cache.remove(&cache::cache_key(&partition, t.without_fragment().as_str(), credentials));
                }
            }
        }
        if cacheable
            && mode != CacheMode::NoStore
            && cache::is_storable(resp.status, &self.author_headers, &resp.headers, self.author_headers.contains("authorization"))
            && let Some(vary) = cache::vary_values(&resp.headers, &headers)
        {
            resp.store = Some(StorePlan { key, vary, request_time, response_time });
        }
        Ok(resp)
    }

    fn preflight(&mut self, url: &Url) -> Result<(), NetError> {
        if self.req.mode != Mode::Cors {
            return Ok(());
        }
        let Some(init) = self.req.initiator.clone() else { return Ok(()) };
        if !self.tainted && init.same_origin(&url.origin()) {
            return Ok(());
        }
        // Quien escucha la subida lo veria avanzar hacia un servidor que no la admite de otro origen.
        if self.req.upload_progress.is_none() && !policy::needs_preflight(&self.method, &self.author_headers) {
            return Ok(());
        }
        let unsafe_h = policy::unsafe_request_headers(&self.author_headers);
        let origin = if self.tainted { "null".to_string() } else { init.serialize() };
        let cred = self.req.credentials == CredentialsMode::Include;
        let pkey = format!("{}|{}|{}|{}", self.partition(url), origin, url.as_str(), cred);
        let now = time::now();
        {
            let mut g = match self.inner.preflight.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            g.retain(|e| e.expires > now);
            let hit = g.iter().any(|e| {
                e.key == pkey && (self.method.is_cors_safelisted() || e.method == self.method.as_str()) && unsafe_h.iter().all(|h| e.headers.contains(h))
            });
            if hit {
                return Ok(());
            }
        }
        let mut h = Headers::new();
        h.append("host", &url.host_port());
        h.append("user-agent", &self.inner.config.user_agent);
        h.append("accept", "*/*");
        h.append("accept-language", &self.inner.config.accept_language);
        h.append("origin", &origin);
        h.append("access-control-request-method", self.method.as_str());
        if !unsafe_h.is_empty() {
            h.append("access-control-request-headers", &unsafe_h.join(","));
        }
        if let Some(r) = policy::compute_referrer(self.req.referrer.as_ref(), url, self.referrer_policy) {
            h.append("referer", &r);
        }
        if policy::is_trustworthy(url) {
            h.append("sec-fetch-site", self.fetch_site);
            h.append("sec-fetch-mode", "cors");
            h.append("sec-fetch-dest", "empty");
        }
        // Un preflight nunca lleva credenciales, ni va por una conexion que las haya llevado.
        let mut resp = self.network(url, &Method::Options, &h, &Body::Empty, false)?;
        let age = policy::check_preflight(&origin, self.req.credentials, &self.method, &unsafe_h, resp.status, &resp.headers).map_err(NetError::Blocked)?;
        // Sin cuerpo o con uno pequeno, se lee y la conexion queda para lo que va detras; soltarla
        // a medias cerraria la de HTTP/1.1. Si falla al leerlo o no ha llegado, se cierra y ya.
        let small = resp.headers.get("content-length").and_then(|v| v.parse::<u64>().ok()).is_some_and(|n| n <= MAX_PREFLIGHT_BODY);
        if resp.status == 204 || small {
            let deadline = self.ctx.deadline.min(Instant::now() + PREFLIGHT_BODY_WAIT);
            let brief = Ctx { cancel: self.ctx.cancel.clone(), idle: self.ctx.idle, deadline };
            while let Ok(Some(_)) = resp.body.next(&brief) {}
        }
        drop(resp);
        if age > 0 {
            let mut g = match self.inner.preflight.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if g.len() >= MAX_PREFLIGHT_ENTRIES {
                g.remove(0);
            }
            g.push(PreflightEntry { key: pkey, method: self.method.as_str().into(), headers: unsafe_h, expires: now + age });
        }
        Ok(())
    }

    /// Proteccion de red local sobre la IP ya resuelta.
    fn ip_allowed(&self, addr: SocketAddr) -> bool {
        let Some(init) = &self.req.initiator else { return true };
        if self.req.allow_local_network {
            return true;
        }
        if connect::socket_space(addr) >= self.req.initiator_address_space {
            return true;
        }
        self.inner.is_local_allowed(&init.serialize())
    }

    fn network(&self, url: &Url, method: &Method, headers: &Headers, body: &Body, credentials: bool) -> Result<Resp, NetError> {
        let https = url.scheme() == "https";
        let host = url.host_str().ok_or(NetError::InvalidUrl)?.to_string();
        let port = url.port_or_default().ok_or(NetError::InvalidUrl)?;
        let key = PoolKey { https, host, port, partition: self.partition(url), credentials };
        let ip_ok = |addr: SocketAddr| self.ip_allowed(addr);
        let mut last_err = NetError::ConnectionClosed;
        // Como Chrome, una peticion que no se sirvio se repite en otra conexion, sea cual sea su
        // metodo: dos veces como mucho.
        for attempt in 0..3 {
            let acq = self.inner.pool.acquire(&key, attempt > 0, self.rank, &self.ctx.cancel, self.ctx.deadline, &ip_ok)?;
            let res = match acq {
                Acquired::H2(conn) => {
                    let r = self.send_h2(&conn, url, method, headers, body);
                    if !conn.is_usable() {
                        self.inner.pool.remove_h2(&key, &conn);
                    }
                    r
                }
                Acquired::H1(lease) => self.send_h1(lease, url, method, headers, body),
                Acquired::Connect(permit) => {
                    let stream = self.open_stream(url)?;
                    let is_h2 = stream.tls_info().is_some_and(|t| t.alpn.as_deref() == Some(b"h2"))
                        || crate::connect::h2_prior_knowledge(stream.tcp().peer_addr().ok());
                    if is_h2 {
                        let conn = H2Conn::start(stream, self.inner.config.idle_timeout)?;
                        self.inner.pool.add_h2(&key, conn.clone());
                        drop(permit);
                        self.send_h2(&conn, url, method, headers, body)
                    } else {
                        let lease = permit.into_lease(Conn::new(stream));
                        self.send_h1(lease, url, method, headers, body)
                    }
                }
            };
            match res {
                Ok(r) => return Ok(r),
                Err((e, true)) => last_err = e,
                Err((e, false)) => return Err(e),
            }
        }
        Err(last_err)
    }

    /// Resuelve, conecta (Happy Eyeballs), atraviesa el proxy y negocia TLS.
    fn open_stream(&self, url: &Url) -> Result<Stream, NetError> {
        let cfg = &self.inner.config;
        let host = url.host_str().ok_or(NetError::InvalidUrl)?;
        let bare = host.trim_start_matches('[').trim_end_matches(']').to_string();
        let https = url.scheme() == "https";
        let connect_start = self.rec.connect_start();
        let tcp = self.open_tcp(url, &bare)?;
        if !https {
            self.rec.connected(connect_start);
            return Ok(Stream::Plain(tcp));
        }
        self.ctx.check()?;
        self.rec.tls_start();
        let tls = crate::tls::handshake(tcp, &bare, ALPN, cfg.own_tls13, || {
            self.ctx.check()?;
            self.open_tcp(url, &bare)
        })?;
        self.rec.connected(connect_start);
        // La conexion puede reutilizarse despues: recupera los plazos normales.
        let _ = tls.tcp().set_read_timeout(Some(cfg.connect_timeout));
        let _ = tls.tcp().set_write_timeout(Some(WRITE_STALL));
        Ok(tls)
    }

    /// Conexion TCP (y tunel del proxy para `https`) con los plazos de la negociacion.
    fn open_tcp(&self, url: &Url, bare: &str) -> Result<std::net::TcpStream, NetError> {
        let cfg = &self.inner.config;
        let port = url.port_or_default().ok_or(NetError::InvalidUrl)?;
        let https = url.scheme() == "https";
        let proxy = cfg.proxy.clone();
        let (chost, cport) = match &proxy {
            Some(p) => (p.host.clone(), p.port),
            None => (bare.to_string(), port),
        };
        let dns_start = Instant::now();
        // Un `preconnect` tiene su plazo tambien para resolver.
        let dns = if self.abort.is_some() { self.limit(cfg.dns_timeout) } else { cfg.dns_timeout };
        let addrs = connect::resolve(&chost, cport, dns, &self.ctx.cancel)?;
        self.rec.dns(dns_start);
        let ip_ok = |addr: SocketAddr| proxy.is_some() || self.ip_allowed(addr);
        let tcp = connect::connect(addrs, self.limit(cfg.connect_timeout), &self.ctx.cancel, &ip_ok)?;
        let handshake = self.limit(cfg.connect_timeout);
        let _ = tcp.set_read_timeout(Some(handshake));
        let _ = tcp.set_write_timeout(Some(handshake));
        if let Some(a) = &self.abort {
            a.watch(&tcp);
        }
        let mut tcp = tcp;
        if proxy.is_some() && https {
            proxy_connect(&mut tcp, &tunnel_authority(url)?)?;
        }
        Ok(tcp)
    }

    fn send_h1(&self, mut lease: Lease, url: &Url, method: &Method, headers: &Headers, body: &Body) -> Result<Resp, (NetError, bool)> {
        let Some(mut conn) = lease.conn.take() else { return Err((NetError::ConnectionClosed, true)) };
        let reused = conn.reused;
        conn.received = false;
        conn.unused = false;
        let mut list: Vec<(String, String)> = headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
        if !body.is_empty() || matches!(method, Method::Post | Method::Put | Method::Patch) {
            list.push(("content-length".into(), body.len().to_string()));
        }
        let target = if self.inner.config.proxy.is_some() && url.scheme() == "http" {
            url.without_fragment().as_str().to_string()
        } else {
            url.path_and_query().to_string()
        };
        let small = body.in_memory().filter(|b| b.len() <= UPLOAD_CHUNK);
        let data = h1::serialize_request(method.as_str(), &target, &list, small.unwrap_or_default());
        // Como `ShouldResendRequest` de Chrome: solo en una conexion reutilizada que se cierra sin
        // haber mandado nada de la respuesta.
        let retry = |e: NetError, conn: &Conn| {
            let r = reused && !conn.received && e.is_stale_connection();
            (e, r)
        };
        self.rec.request_start();
        if let Err(e) = conn.write_all(&data) {
            return Err(retry(e, &conn));
        }
        // El cuerpo grande sale por trozos. Si no acaba de salir, la conexion ya no vale; pero la
        // respuesta puede haber llegado, y es lo que hay que entregar.
        let (mut cut, mut failed) = (false, None);
        if small.is_some() {
            self.uploaded(body.len());
        } else {
            let broken = |e: std::io::Error| (NetError::Io(e.kind()), false);
            let mut feed = match body {
                Body::Stream(source) => Some(Feed::start(source.clone()).map_err(broken)?),
                _ => None,
            };
            let mut sent = 0;
            // Si el servidor no lee, la escritura se queda esperando: abandonar cierra el socket.
            if let Some(a) = &self.writing {
                a.watch(conn.stream.tcp());
            }
            while sent < body.len() {
                self.ctx.check().map_err(|e| (e, false))?;
                if conn.answered(&self.ctx) {
                    cut = true;
                    break;
                }
                // Lo que ya no se puede leer corta la conexion: ni se rellena ni se repite.
                let data = match &mut feed {
                    Some(feed) => feed.ready(Some(crate::connect::POLL)).map_err(broken)?,
                    None => body.in_memory().unwrap_or_default().get(sent..).unwrap_or_default(),
                };
                let chunk = &data[..data.len().min(UPLOAD_CHUNK)];
                if chunk.is_empty() {
                    continue;
                }
                if let Err(e) = conn.write_all(chunk) {
                    failed = Some(e);
                    break;
                }
                let n = chunk.len();
                sent += n;
                if let Some(feed) = &mut feed {
                    feed.advance(n);
                }
                self.uploaded(sent);
            }
            if self.writing.as_ref().is_some_and(|a| !a.release()) {
                return Err((NetError::Cancelled, false));
            }
        }
        let head = match h1::read_head(&mut conn, &self.ctx, self.limit(self.inner.config.response_timeout)) {
            Ok(h) => h,
            Err(e) => return Err(retry(failed.unwrap_or(e), &conn)),
        };
        let cut = cut || failed.is_some();
        // Un 408 en una conexion reutilizada es el servidor cerrandola por inactiva (Chrome la
        // repite en otra).
        if reused && head.status == 408 {
            return Err((NetError::ConnectionClosed, true));
        }
        self.rec.response_start();
        let (framing, reusable) = h1::framing(&head, *method == Method::Head).map_err(|e| (e, false))?;
        let reusable = reusable && !cut;
        let remote = conn.stream.tcp().peer_addr().ok();
        let tls = conn.stream.tls_info().cloned();
        let reader = BodyReader::new(conn, framing, reusable);
        Ok(Resp {
            status: head.status,
            reason: head.reason,
            headers: head.headers,
            version: HttpVersion::Http11,
            remote,
            space: None,
            tls,
            from_cache: false,
            identity: 0,
            body: BodySrc::H1 { reader: Box::new(reader), lease: Some(lease) },
            store: None,
        })
    }

    fn send_h2(&self, conn: &Arc<H2Conn>, url: &Url, method: &Method, headers: &Headers, body: &Body) -> Result<Resp, (NetError, bool)> {
        let sized = !body.is_empty() || matches!(method, Method::Post | Method::Put | Method::Patch);
        let fields = h2_fields(method, url, headers, sized.then_some(body.len()), self.req.destination.priority());
        self.rec.request_start();
        let mut stream = conn.open(fields, body.clone(), self.req.upload_progress.clone()).map_err(|e| (e, true))?;
        let (status, headers) = stream.wait_head(&self.ctx, self.limit(self.inner.config.response_timeout)).map_err(|e| (e.error, e.retryable))?;
        self.rec.response_start();
        Ok(Resp {
            status,
            reason: String::new(),
            headers,
            version: HttpVersion::Http2,
            remote: conn.remote,
            space: None,
            tls: conn.tls.clone(),
            from_cache: false,
            identity: 0,
            body: BodySrc::H2(stream),
            store: None,
        })
    }

    fn uploaded(&self, sent: usize) {
        if let Some(p) = &self.req.upload_progress
            && sent > 0
        {
            (p.0)(sent as u64);
        }
    }

    fn response_tainting(&self, url: &Url) -> ResponseType {
        match (&self.req.initiator, self.req.mode) {
            (None, _) | (_, Mode::Navigate) => ResponseType::Basic,
            (Some(o), mode) => {
                if !self.tainted && o.same_origin(&url.origin()) {
                    ResponseType::Basic
                } else if mode == Mode::Cors {
                    ResponseType::Cors
                } else if url.scheme() == "data" {
                    ResponseType::Basic
                } else {
                    ResponseType::Opaque
                }
            }
        }
    }

    /// Procesa un salto: cookies, HSTS y redirecciones. `Some` si es la respuesta final.
    fn process(&mut self, resp: Resp) -> Result<Option<Resp>, NetError> {
        let url = self.url.clone();
        // `Timing-Allow-Origin` de este salto (redirecciones incluidas).
        let origin = self.req.initiator.as_ref().map(|o| o.serialize());
        let navigate_cross = self.req.mode == Mode::Navigate && self.req.initiator.as_ref().is_some_and(|o| !o.same_origin(&url.origin()));
        let basic = self.response_tainting(&url) == ResponseType::Basic;
        self.rec.check(origin.as_deref(), &resp.headers, navigate_cross, basic);
        if self.req.mode == Mode::Navigate {
            self.rec.for_document();
        }
        if !resp.from_cache && matches!(url.scheme(), "http" | "https") {
            if self.include_credentials(&url) {
                let top = self.top_site(&url);
                let cctx = CookieContext {
                    url: &url,
                    top_level_site: &top,
                    same_site: self.same_site_ctx(&url),
                    http_api: true,
                    storage_access: self.storage_access(&url),
                };
                self.inner.cookies.store_response(&cctx, resp.headers.get_all("set-cookie"));
            }
            if url.scheme() == "https"
                && let (Some(v), Some(h)) = (resp.headers.get("strict-transport-security"), url.host_str())
            {
                self.inner.hsts.observe(h, v);
            }
            if self.inner.config.client_hints.is_some() && self.req.destination == crate::request::Destination::Document {
                self.inner.accept_ch.observe(&url, resp.headers.get_combined("accept-ch").as_deref());
            }
        }
        // Lo que acaba de salir como `Referer`, antes de que una redireccion cambie la politica.
        let sent = policy::compute_referrer(self.req.referrer.as_ref(), &url, self.referrer_policy);
        if let Some(p) = resp.headers.get_combined("referrer-policy").and_then(|v| ReferrerPolicy::from_header(&v))
            && matches!(resp.status, 301 | 302 | 303 | 307 | 308)
        {
            self.referrer_policy = Some(p);
        }
        let is_redirect = matches!(resp.status, 301 | 302 | 303 | 307 | 308) && resp.headers.contains("location");
        if !is_redirect || !matches!(url.scheme(), "http" | "https") {
            return Ok(Some(resp));
        }
        // CORP se comprueba en cada salto (Fetch 4.6, paso 4 de "HTTP fetch"), no solo en el ultimo.
        let credentials = self.include_credentials(&url);
        policy::check_corp(self.req.initiator.as_ref(), self.req.mode, &url, &resp.headers, self.req.embedder_policy, credentials)
            .map_err(NetError::Blocked)?;
        match self.req.redirect {
            RedirectMode::Error => return Err(NetError::RedirectNotAllowed),
            RedirectMode::Manual => {
                self.manual_redirect = true;
                return Ok(Some(resp));
            }
            RedirectMode::Follow => {}
        }
        let loc = resp.headers.get("location").unwrap_or("").to_string();
        let next = url.join(&loc).map_err(|_| NetError::InvalidUrl)?;
        if !matches!(next.scheme(), "http" | "https") {
            return Err(NetError::Blocked(BlockReason::Scheme));
        }
        // Antes de abrir nada hacia el destino del salto.
        if let Some(check) = &self.req.redirect_check
            && !(check.0)(&next)
        {
            return Err(NetError::Blocked(BlockReason::Csp));
        }
        if self.url_list.len() > MAX_REDIRECTS {
            return Err(NetError::TooManyRedirects);
        }
        if let Some(init) = &self.req.initiator {
            let tainting = self.response_tainting(&url);
            // Con la respuesta ya contaminada, ni de vuelta al origen de partida.
            let away = self.req.mode == Mode::Cors && !init.same_origin(&next.origin());
            if next.has_credentials() && (tainting == ResponseType::Cors || away) {
                return Err(NetError::Blocked(BlockReason::UrlCredentials));
            }
            if tainting == ResponseType::Cors {
                let origin = if self.tainted { "null".into() } else { init.serialize() };
                policy::cors_check(&origin, self.req.credentials, &resp.headers).map_err(NetError::Blocked)?;
            }
            if !url.origin().same_origin(&next.origin()) && !init.same_origin(&url.origin()) {
                self.tainted = true;
            }
        }
        let to_get =
            (matches!(resp.status, 301 | 302) && self.method == Method::Post) || (resp.status == 303 && !matches!(self.method, Method::Get | Method::Head));
        if to_get {
            self.method = Method::Get;
            self.body = Body::Empty;
            for h in ["content-encoding", "content-language", "content-location", "content-type"] {
                self.author_headers.remove(h);
            }
        }
        if !url.origin().same_origin(&next.origin()) {
            self.author_headers.remove("authorization");
        }
        self.fetch_site = policy::worse_site(self.fetch_site, policy::fetch_site(self.req.initiator.as_ref(), &next));
        // El siguiente salto parte de lo ya enviado (Fetch, "main fetch"): lo recortado no vuelve.
        self.req.referrer = sent.and_then(|r| Url::parse(&r).ok());
        if self.req.stepwise {
            self.next = Some(self.continuation(next));
            self.manual_redirect = true;
            return Ok(Some(resp));
        }
        drop(resp);
        self.rec.redirected();
        self.url = next.clone();
        self.url_list.push(next);
        Ok(None)
    }

    fn embeddable(&self, headers: &Headers) -> bool {
        let require = crate::isolation::Coep::RequireCorp;
        self.req.initiator.as_ref().is_some_and(|i| crate::isolation::corp_allows(i, &self.url, headers, require, true, false).is_ok())
    }

    fn head(&self, resp: &Resp, response_type: ResponseType) -> ResponseHead {
        let mut security = self.security.clone();
        security.tls = resp.tls.clone();
        let content_length = resp.headers.get("content-length").and_then(|v| v.trim().parse::<u64>().ok());
        ResponseHead {
            identity: resp.identity,
            url: self.url.clone(),
            url_list: self.url_list.clone(),
            posted: self.method == Method::Post,
            status: resp.status,
            status_text: resp.reason.clone(),
            headers: resp.headers.clone(),
            version: resp.version,
            response_type,
            embeddable: self.embeddable(&resp.headers),
            credentials: self.include_credentials(&self.url),
            from_cache: resp.from_cache,
            remote_addr: resp.remote,
            address_space: resp.space(),
            security,
            content_length,
            referrer_policy: resp.headers.get_combined("referrer-policy").and_then(|v| ReferrerPolicy::from_header(&v)),
            referrer: policy::compute_referrer(self.req.referrer.as_ref(), &self.url, self.referrer_policy),
            timing: self.rec.timing(resp.version, resp.from_cache, matches!(response_type, ResponseType::Opaque | ResponseType::OpaqueRedirect)),
            next: self.next.clone(),
        }
    }

    /// Comprobaciones finales y entrega del cuerpo.
    fn deliver(&mut self, mut resp: Resp, sink: &Sink) -> Result<(), NetError> {
        // No habra otro salto: el cuerpo enviado ya no puede hacer falta (el de un documento se
        // guarda hasta que acaba).
        if !matches!(self.req.destination, Destination::Document | Destination::Iframe) {
            self.body = Body::Empty;
            self.req.body = Body::Empty;
        }
        let url = self.url.clone();
        if self.manual_redirect {
            // Respuesta "opaque-redirect": cabecera completa para que el integrador decida, sin cuerpo.
            let head = self.head(&resp, ResponseType::OpaqueRedirect);
            drop(resp);
            sink.send(Event::Head(Box::new(head)))?;
            return sink.send(Event::Done { trailers: Headers::new(), timing: self.rec.body(0, 0, false, true) });
        }
        let tainting = self.response_tainting(&url);
        if self.req.mode == Mode::SameOrigin && tainting != ResponseType::Basic {
            return Err(NetError::Blocked(BlockReason::Cors("modo same-origin".into())));
        }
        if tainting == ResponseType::Cors {
            let origin = match (&self.req.initiator, self.tainted) {
                (Some(o), false) => o.serialize(),
                _ => "null".into(),
            };
            policy::cors_check(&origin, self.req.credentials, &resp.headers).map_err(NetError::Blocked)?;
        }
        let credentials = self.include_credentials(&url);
        policy::check_corp(self.req.initiator.as_ref(), self.req.mode, &url, &resp.headers, self.req.embedder_policy, credentials)
            .map_err(NetError::Blocked)?;
        // Solo el script principal (modo `same-origin`): los `import` estaticos de un worker de modulo
        // llevan el mismo destino, van con CORS y no necesitan COEP.
        if self.req.destination == crate::request::Destination::Worker && self.req.mode == Mode::SameOrigin {
            crate::isolation::worker_allowed(self.req.embedder_policy, &url, &resp.headers).map_err(NetError::Blocked)?;
        }
        policy::check_mime(self.req.destination, &resp.headers).map_err(NetError::Blocked)?;
        let head = self.head(&resp, tainting);
        let total = head.content_length;
        let max_body = self.inner.config.max_body_bytes;
        let mut decoder = BodyDecoder::new(&resp.headers, max_body)?;
        sink.send(Event::Head(Box::new(head)))?;
        let mut received: u64 = 0;
        let mut tee: Option<Vec<u8>> = resp.store.as_ref().map(|_| Vec::new());
        let max_entry = self.inner.cache.max_entry;
        let mut decoded: u64 = 0;
        let mut emit = |v: Vec<u8>| {
            decoded += v.len() as u64;
            sink.send(Event::Data(v))
        };
        let body_ctx = Ctx { idle: self.inner.config.read_timeout, ..self.ctx.clone() };
        loop {
            let chunk = resp.body.next(&body_ctx)?;
            let Some(chunk) = chunk else { break };
            received += chunk.len() as u64;
            // Tambien con codificacion: lo que sigue al fin de un gzip se descarta sin
            // descomprimir y, sin este tope, se leeria sin limite.
            if received > max_body {
                return Err(NetError::TooLarge("cuerpo"));
            }
            if let Some(t) = &mut tee {
                if t.len() + chunk.len() > max_entry {
                    tee = None;
                } else {
                    t.extend_from_slice(&chunk);
                }
            }
            decoder.feed(&chunk, &mut emit)?;
            sink.send(Event::Progress { received, total })?;
        }
        if received > 0 {
            decoder.finish(&mut emit)?;
        }
        let trailers = resp.body.trailers();
        if let (Some(plan), Some(body)) = (resp.store.take(), tee) {
            let mut headers = resp.headers.clone();
            headers.remove("set-cookie");
            self.inner.cache.store(
                &plan.key,
                CachedResponse {
                    url: plan.key.clone(),
                    status: resp.status,
                    reason: resp.reason.clone(),
                    headers,
                    body: Arc::new(body),
                    request_time: plan.request_time,
                    response_time: plan.response_time,
                    vary: plan.vary,
                    address_space: resp.space(),
                    identity: resp.identity,
                },
            );
        }
        let timing = self.rec.body(received, decoded, resp.from_cache, tainting == ResponseType::Opaque);
        sink.send(Event::Done { trailers, timing })
    }
}

/// Un numero nuevo para una respuesta de la red.
fn new_identity() -> Result<u64, NetError> {
    let mut b = [0u8; 8];
    rsm_sys::crypto::random_bytes(&mut b).map_err(|_| NetError::Config("aleatoriedad no disponible".into()))?;
    Ok(u64::from_le_bytes(b))
}

fn set_https(url: &mut Url) -> Result<(), NetError> {
    let port = url.port();
    url.set_scheme("https").map_err(|_| NetError::InvalidUrl)?;
    if port == Some(80) {
        let _ = url.set_port(None);
    }
    Ok(())
}

/// El destino de un CONNECT lleva el puerto tambien cuando es el de su esquema (RFC 9110, 9.3.6).
pub(crate) fn tunnel_authority(url: &Url) -> Result<String, NetError> {
    let (host, port) = url.host_str().zip(url.port_or_default()).ok_or(NetError::InvalidUrl)?;
    Ok(format!("{host}:{port}"))
}

/// Abre un tunel con CONNECT a traves del proxy.
pub(crate) fn proxy_connect(tcp: &mut std::net::TcpStream, authority: &str) -> Result<(), NetError> {
    let req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
    tcp.write_all(req.as_bytes()).map_err(|e| NetError::from_io(&e, TimeoutPhase::Connect))?;
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    // Byte a byte para no consumir lo que venga despues de la cabecera.
    while !buf.ends_with(b"\r\n\r\n") {
        if buf.len() > MAX_PROXY_RESPONSE {
            return Err(NetError::TooLarge("respuesta del proxy"));
        }
        match tcp.read(&mut b) {
            Ok(0) => return Err(NetError::ConnectionClosed),
            Ok(_) => buf.push(b[0]),
            Err(e) => return Err(NetError::from_io(&e, TimeoutPhase::Connect)),
        }
    }
    let ok = buf.starts_with(b"HTTP/1.1 2") || buf.starts_with(b"HTTP/1.0 2");
    if !ok {
        return Err(NetError::Protocol("el proxy rechazo CONNECT".into()));
    }
    Ok(())
}

/// Campos de una peticion HTTP/2, como los manda Chrome: los pseudo-campos en su orden, las
/// cabeceras sin las propias de HTTP/1.1, `content-length` si hay cuerpo y `priority` (RFC 9218)
/// al final, si la pagina no puso la suya (Chrome solo la anade en HTTP/2 y HTTP/3).
fn h2_fields(method: &Method, url: &Url, headers: &Headers, content_length: Option<usize>, priority: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut fields: Vec<(Vec<u8>, Vec<u8>)> = vec![
        (b":method".to_vec(), method.as_str().as_bytes().to_vec()),
        (b":authority".to_vec(), url.host_port().into_bytes()),
        (b":scheme".to_vec(), url.scheme().as_bytes().to_vec()),
        (b":path".to_vec(), url.path_and_query().as_bytes().to_vec()),
    ];
    for (n, v) in headers.iter() {
        if matches!(n, "host" | "connection" | "keep-alive" | "proxy-connection" | "transfer-encoding" | "upgrade" | "te") {
            continue;
        }
        fields.push((n.as_bytes().to_vec(), crate::headers::isomorphic_encode(v)));
    }
    if let Some(n) = content_length {
        fields.push((b"content-length".to_vec(), n.to_string().into_bytes()));
    }
    if !headers.contains("priority") {
        fields.push((b"priority".to_vec(), priority.as_bytes().to_vec()));
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::{Headers, Method, Url, h2_fields, is_https_first_exempt};

    fn names(f: &[(Vec<u8>, Vec<u8>)]) -> Vec<String> {
        f.iter().map(|(n, _)| String::from_utf8_lossy(n).into_owned()).collect()
    }

    /// Pseudo-campos en el orden de Chrome (`:method`, `:authority`, `:scheme`, `:path`), sin las
    /// cabeceras de HTTP/1.1 y con `priority` al final.
    #[test]
    fn h2_fields_like_chrome() {
        let url = Url::parse("https://a.example/x?y=1").unwrap();
        let mut h = Headers::new();
        for (n, v) in [("host", "a.example"), ("user-agent", "ua"), ("connection", "keep-alive"), ("accept", "*/*")] {
            h.append(n, v);
        }
        let f = h2_fields(&Method::Get, &url, &h, None, "u=0, i");
        assert_eq!(names(&f), [":method", ":authority", ":scheme", ":path", "user-agent", "accept", "priority"]);
        assert_eq!(f[1].1, b"a.example");
        assert_eq!(f[3].1, b"/x?y=1");
        assert_eq!(f.last().unwrap().1, b"u=0, i");
        // Con cuerpo, su longitud; la prioridad que puso la pagina se respeta y no se repite.
        h.append("priority", "u=3");
        let f = h2_fields(&Method::Post, &url, &h, Some(5), "u=1");
        assert_eq!(names(&f), [":method", ":authority", ":scheme", ":path", "user-agent", "accept", "priority", "content-length"]);
        assert_eq!(f[6].1, b"u=3");
    }

    #[test]
    fn https_first_exemptions() {
        for h in ["localhost", "LOCALHOST.", "app.localhost", "127.0.0.1", "127.8.9.1", "[::1]", "[::ffff:127.0.0.1]"] {
            assert!(is_https_first_exempt(h), "{h}");
        }
        for h in ["example.com", "localhost.example.com", "mylocalhost", "10.0.0.1", "192.168.1.1", "[::2]", "[fe80::1]", ""] {
            assert!(!is_https_first_exempt(h), "{h}");
        }
    }
}
