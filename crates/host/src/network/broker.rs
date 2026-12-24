//! Intermediario de red para los renderers: construye la peticion con lo que el navegador
//! sabe del documento (iniciador, sitio de nivel superior, espacio de direcciones, referrer),
//! filtra la respuesta y la entrega solo a la pagina que la pidio.

use rsm_net::{Body, CacheMode, CredentialsMode, Destination, Event, Fetch, Method, Mode, NetError, RedirectMode, ReferrerPolicy, Request};
use rsm_protocol as p;
use rsm_sys::ipc::{AsyncChannel, IpcError, Patience};
use rsm_url::{Origin, Site, Url};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Peticiones simultaneas por pagina.
pub const MAX_FETCHES_PER_PAGE: usize = 256;
/// Hilos de peticion vivos como mucho por pagina y por renderer. Cada peticion tiene uno hasta que
/// acaba, tambien despues de cancelada (cuando [`MAX_FETCHES_PER_PAGE`] ya no la cuenta): pedir y
/// cancelar sin parar crearia hilos sin limite. Muy por encima de lo que una pagina honrada llega a
/// tener, que son sus peticiones en curso y las que acaba de cancelar.
pub const MAX_FETCH_THREADS_PER_PAGE: usize = 4 * MAX_FETCHES_PER_PAGE;
pub const MAX_FETCH_THREADS_PER_RENDERER: usize = 8 * MAX_FETCHES_PER_PAGE;

/// Hilos de peticion vivos de una pagina o de un renderer.
#[derive(Clone, Default)]
pub(crate) struct ThreadCount(Arc<AtomicUsize>);

impl ThreadCount {
    pub(crate) fn live(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
}

/// El sitio de un hilo de peticion en la cuenta de su pagina y en la de su renderer: los ocupa
/// hasta que se suelta, al acabar el hilo.
pub(crate) struct ThreadSlot([ThreadCount; 2]);

impl ThreadSlot {
    /// Un sitio, si ninguna de las dos cuentas esta al tope. Solo el hilo del navegador los ocupa.
    pub(crate) fn take(page: &ThreadCount, renderer: &ThreadCount) -> Option<ThreadSlot> {
        if page.live() >= MAX_FETCH_THREADS_PER_PAGE || renderer.live() >= MAX_FETCH_THREADS_PER_RENDERER {
            return None;
        }
        let both = [page.clone(), renderer.clone()];
        for c in &both {
            c.0.fetch_add(1, Ordering::AcqRel);
        }
        Some(ThreadSlot(both))
    }
}

impl Drop for ThreadSlot {
    fn drop(&mut self) {
        for c in &self.0 {
            c.0.fetch_sub(1, Ordering::AcqRel);
        }
    }
}
/// Espera maxima cuando la cola hacia el renderer esta llena.
const BACKPRESSURE_LIMIT: Duration = Duration::from_secs(20);
/// Cada cuanto se vuelve a intentar.
const RETRY: Duration = Duration::from_millis(5);

/// Lo que el navegador sabe del documento que pide.
pub struct DocContext {
    pub url: Url,
    pub origin: Origin,
    pub top_site: Site,
    /// Origen del documento de nivel superior de la pestana.
    pub top_origin: Origin,
    pub address_space: rsm_net::AddressSpace,
    /// Aislamiento de origen cruzado: politica COEP de sus peticiones y `crossOriginIsolated`.
    pub isolation: crate::host::isolation::Isolation,
    /// Lo que la politica de permisos le deja usar.
    pub policy: rsm_net::permissions_policy::Policy,
    /// Banderas `sandbox` efectivas del documento: las de su contexto de navegacion (marco o
    /// ventana emergente) unidas a las de la directiva de CSP de su respuesta.
    pub sandbox: u32,
}

impl DocContext {
    /// Sus permisos, como van al renderer (`rsm_protocol::frame_features`).
    pub fn features(&self) -> u32 {
        use rsm_net::permissions_policy::Feature;
        let bit = |f: Feature, bit: u32| if self.policy.enabled(f) { bit } else { 0 };
        bit(Feature::Fullscreen, p::frame_features::FULLSCREEN)
            | bit(Feature::PictureInPicture, p::frame_features::PICTURE_IN_PICTURE)
            | bit(Feature::ClipboardRead, p::frame_features::CLIPBOARD_READ)
            | bit(Feature::ClipboardWrite, p::frame_features::CLIPBOARD_WRITE)
            | bit(Feature::PublicKeyCredentialsCreate, p::frame_features::PUBLICKEY_CREATE)
            | bit(Feature::PublicKeyCredentialsGet, p::frame_features::PUBLICKEY_GET)
            | bit(Feature::Camera, p::frame_features::CAMERA)
            | bit(Feature::Microphone, p::frame_features::MICROPHONE)
    }

    /// URL con la que el documento usa la red, las cookies y las politicas: la suya o, si no
    /// vino de la red (`about:srcdoc`), la del origen que heredo. `None` si su origen es opaco
    /// (marco aislado, `data:`): no tiene cookies ni almacenamiento, aunque su URL sea la de un
    /// sitio que si los tiene.
    pub fn network_url(&self) -> Option<Url> {
        if self.origin.is_opaque() {
            return None;
        }
        if self.url.scheme() == "about" { Url::parse(&self.origin.serialize()).ok() } else { Some(self.url.clone()) }
    }

    /// El documento puede cambiar su propia URL por `url` sin volver a cargarse.
    pub fn may_become(&self, url: &Url) -> bool {
        match url.scheme() {
            "http" | "https" => url.origin().same_origin(&self.url.origin()),
            _ => url.without_fragment().as_str() == self.url.without_fragment().as_str(),
        }
    }
}

/// Motivo de rechazo de una peticion de subrecurso.
#[derive(Debug, PartialEq, Eq)]
pub enum Reject {
    /// Politica: se responde con error a la pagina.
    Policy(&'static str),
}

pub fn destination(d: p::Destination) -> Destination {
    match d {
        p::Destination::Script => Destination::Script,
        p::Destination::Style => Destination::Style,
        p::Destination::Image => Destination::Image,
        p::Destination::Font => Destination::Font,
        p::Destination::Media => Destination::Media,
        p::Destination::Worker => Destination::Worker,
        p::Destination::Manifest => Destination::Manifest,
        p::Destination::Empty => Destination::Empty,
    }
}

pub(crate) fn referrer_policy(r: p::ReferrerPolicy) -> Option<ReferrerPolicy> {
    Some(match r {
        p::ReferrerPolicy::Default => return None,
        p::ReferrerPolicy::NoReferrer => ReferrerPolicy::NoReferrer,
        p::ReferrerPolicy::NoReferrerWhenDowngrade => ReferrerPolicy::NoReferrerWhenDowngrade,
        p::ReferrerPolicy::SameOrigin => ReferrerPolicy::SameOrigin,
        p::ReferrerPolicy::Origin => ReferrerPolicy::Origin,
        p::ReferrerPolicy::StrictOrigin => ReferrerPolicy::StrictOrigin,
        p::ReferrerPolicy::OriginWhenCrossOrigin => ReferrerPolicy::OriginWhenCrossOrigin,
        p::ReferrerPolicy::StrictOriginWhenCrossOrigin => ReferrerPolicy::StrictOriginWhenCrossOrigin,
        p::ReferrerPolicy::UnsafeUrl => ReferrerPolicy::UnsafeUrl,
    })
}

/// Construye la peticion de red de un subrecurso. Nada de lo que decide la politica sale
/// del renderer: iniciador, sitio de nivel superior y referrer vienen de `doc`.
#[allow(clippy::too_many_arguments)]
pub fn build_request(
    doc: &DocContext,
    url: &str,
    method: &str,
    headers: &[(String, String)],
    body: Option<Body>,
    dest: p::Destination,
    mode: p::RequestMode,
    credentials: p::Credentials,
    cache: p::CacheMode,
    redirect: p::RedirectMode,
    referrer: p::ReferrerPolicy,
) -> Result<Request, Reject> {
    let url = Url::parse(url).map_err(|_| Reject::Policy("url"))?;
    if !matches!(url.scheme(), "http" | "https" | "data") {
        return Err(Reject::Policy("esquema"));
    }
    let method = Method::parse(method).ok_or(Reject::Policy("metodo"))?;
    // Fetch: una peticion `no-cors` solo admite los metodos CORS-safelisted.
    let no_cors = mode == p::RequestMode::NoCors;
    if no_cors && !matches!(method, Method::Get | Method::Head | Method::Post) {
        return Err(Reject::Policy("metodo no-cors"));
    }
    if body.is_some() && matches!(method, Method::Get | Method::Head) {
        return Err(Reject::Policy("cuerpo en GET"));
    }
    // Fetch: en modo same-origin, una URL de otro origen es un error de red (y `data:` cuenta como
    // del mismo origen). Sin esto, un renderer pondria `same-origin` para saltarse las reglas de
    // `no-cors` y mandar a otro origen, con cookies, cualquier metodo y cabecera sin preflight.
    // La navegacion de un hilo (`fetch(event.request)`) tambien: si no hay peticion guardada del
    // navegador, sale como una `same-origin`.
    if matches!(mode, p::RequestMode::SameOrigin | p::RequestMode::Navigate) && url.scheme() != "data" && !doc.origin.same_origin(&url.origin()) {
        return Err(Reject::Policy("same-origin a otro origen"));
    }
    let mut req = Request::subresource(url, &doc.url, destination(dest), doc.top_site.clone());
    req.method = method;
    req.initiator = Some(doc.origin.clone());
    req.top_level_origin = Some(doc.top_origin.clone());
    req.initiator_address_space = doc.address_space;
    req.embedder_policy = doc.isolation.coep;
    req.mode = match mode {
        p::RequestMode::SameOrigin | p::RequestMode::Navigate => Mode::SameOrigin,
        p::RequestMode::NoCors => Mode::NoCors,
        p::RequestMode::Cors => Mode::Cors,
    };
    req.credentials = match credentials {
        p::Credentials::Omit => CredentialsMode::Omit,
        p::Credentials::SameOrigin => CredentialsMode::SameOrigin,
        p::Credentials::Include => CredentialsMode::Include,
    };
    req.cache = match cache {
        p::CacheMode::Default => CacheMode::Default,
        p::CacheMode::NoStore => CacheMode::NoStore,
        p::CacheMode::Reload => CacheMode::Reload,
        p::CacheMode::NoCache => CacheMode::NoCache,
        p::CacheMode::ForceCache => CacheMode::ForceCache,
        p::CacheMode::OnlyIfCached => CacheMode::OnlyIfCached,
    };
    req.redirect = match redirect {
        p::RedirectMode::Follow => RedirectMode::Follow,
        p::RedirectMode::Error => RedirectMode::Error,
        p::RedirectMode::Manual => RedirectMode::Manual,
    };
    req.referrer = Some(doc.url.clone());
    req.referrer_policy = referrer_policy(referrer);
    req.user_activated = false;
    req.allow_http_fallback = false;
    req.allow_local_network = false;
    for (n, v) in headers {
        let lower = n.to_ascii_lowercase();
        // Cabeceras que solo puede poner el navegador (ademas de las prohibidas por Fetch).
        // `Authorization` no lo es: la pagina la pone (APIs con token, como la de X) y, hacia otro
        // origen, obliga a un preflight que el servidor debe aceptar; en `no-cors` se cae abajo.
        if matches!(lower.as_str(), "cookie" | "cookie2" | "origin" | "referer" | "host") || lower.starts_with("sec-") || lower.starts_with("proxy-") {
            continue;
        }
        // `no-cors`: solo las cabeceras "no-CORS-safelisted" de Fetch (sin CORS no hay preflight
        // que deje pasar otras hacia un servidor de otro origen); `Range` tampoco (en `cors` y
        // `same-origin` Fetch si la admite). El valor que cuenta es el combinado de todas las
        // apariciones de la cabecera, como al enviarla.
        if no_cors {
            let combined = headers.iter().filter(|(m, _)| m.eq_ignore_ascii_case(n)).map(|(_, x)| x.as_str()).collect::<Vec<_>>().join(", ");
            if !is_no_cors_safelisted(&lower, &combined) {
                continue;
            }
        }
        req.headers.append(n, v);
    }
    if let Some(b) = body {
        req.body = b;
    }
    Ok(req)
}

/// Metodo, tipo y cuerpo de una navegacion pedida por un renderer (un enlace o el envio de un
/// formulario). Solo GET y POST; en POST, solo los tres tipos de los formularios
/// (`application/x-www-form-urlencoded`, `text/plain` y `multipart/form-data` con su `boundary`).
/// Un GET va sin cuerpo ni tipo. `None`: la navegacion no se hace.
pub fn form_navigation(method: &str, content_type: Option<&str>, body: Option<Body>) -> Option<(Method, Option<String>, Option<Body>)> {
    if method.eq_ignore_ascii_case("GET") {
        return Some((Method::Get, None, None));
    }
    if !method.eq_ignore_ascii_case("POST") {
        return None;
    }
    let ct = content_type.unwrap_or("application/x-www-form-urlencoded");
    if ct.len() > 256 || ct.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return None;
    }
    let ok = match mime_essence(ct).as_str() {
        "application/x-www-form-urlencoded" | "text/plain" => {
            !ct.contains(';') || ct.split(';').skip(1).all(|p| p.trim().to_ascii_lowercase().starts_with("charset="))
        }
        "multipart/form-data" => {
            let params: Vec<&str> = ct.split(';').skip(1).map(str::trim).collect();
            params.len() == 1
                && params[0].len() > 9
                && params[0][..9].eq_ignore_ascii_case("boundary=")
                && (1..=70).contains(&params[0][9..].len())
                && params[0][9..].bytes().all(|b| b.is_ascii_alphanumeric() || b"'()+_,-./:=?".contains(&b))
        }
        _ => false,
    };
    ok.then(|| (Method::Post, Some(ct.to_string()), Some(body.unwrap_or_default())))
}

/// Aviso al renderer de lo que va saliendo del cuerpo (`upload` de XHR), como mucho veinte veces
/// por segundo y siempre al acabar. Sale del hilo de red, antes que la respuesta.
pub(crate) fn upload_progress(
    chan: Arc<AsyncChannel>,
    (page, doc, request): (p::PageId, p::DocumentId, p::RequestId),
    total: usize,
    gone: Arc<Mutex<bool>>,
) -> rsm_net::UploadProgress {
    let last = Mutex::new(None::<Instant>);
    rsm_net::UploadProgress(Arc::new(move |sent| {
        let mut last = last.lock().unwrap_or_else(|p| p.into_inner());
        if sent < total as u64 && last.is_some_and(|t| t.elapsed() < Duration::from_millis(50)) {
            return;
        }
        *last = Some(Instant::now());
        if !*gone.lock().unwrap_or_else(|p| p.into_inner()) {
            let _ = crate::delivery::post(&chan, &p::ToRenderer::UploadSent { page, doc, request, sent });
        }
    }))
}

/// Cabecera "no-CORS-safelisted" de Fetch: `accept`, `accept-language`, `content-language` y
/// `content-type`, con un valor CORS-safelisted.
fn is_no_cors_safelisted(lower_name: &str, value: &str) -> bool {
    if value.len() > 128 {
        return false;
    }
    let unsafe_byte = |c: char| (c < ' ' && c != '\t') || matches!(c, '"' | '(' | ')' | ':' | '<' | '>' | '?' | '@' | '[' | '\\' | ']' | '{' | '}' | '\x7f');
    match lower_name {
        "accept" => !value.chars().any(unsafe_byte),
        "accept-language" | "content-language" => value.chars().all(|c| c.is_ascii_alphanumeric() || " *,-.;=".contains(c)),
        "content-type" => {
            !value.chars().any(unsafe_byte)
                && matches!(mime_essence(value).as_str(), "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain")
        }
        _ => false,
    }
}

/// Esencia MIME en minusculas.
pub fn mime_essence(content_type: &str) -> String {
    content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

/// Tipos que abre el visor de PDF (`application/pdf` y `text/pdf`, como Chrome).
pub fn is_pdf_mime(content_type: &str) -> bool {
    matches!(mime_essence(content_type).as_str(), "application/pdf" | "text/pdf")
}

/// Respuestas opacas que nunca se entregan a un renderer (como CORB): documentos de datos que
/// no pueden ser subrecursos legitimos sin CORS.
fn opaque_body_blocked(content_type: &str) -> bool {
    let m = mime_essence(content_type);
    m == "text/html"
        || m == "application/json"
        || m == "text/json"
        || m.ends_with("+json")
        || m == "text/xml"
        || m == "application/xml"
        || (m.ends_with("+xml") && m != "image/svg+xml")
}

/// Cabecera filtrada para el renderer. Devuelve tambien si el cuerpo se retiene.
pub fn filter_head(h: &rsm_net::ResponseHead) -> (p::ResponseHead, bool) {
    let content_type = h.headers.get("content-type").unwrap_or("").chars().take(1024).collect::<String>();
    let kind = match h.response_type {
        rsm_net::ResponseType::Basic => p::ResponseKind::Basic,
        rsm_net::ResponseType::Cors => p::ResponseKind::Cors,
        rsm_net::ResponseType::Default => p::ResponseKind::Default,
        rsm_net::ResponseType::Opaque => p::ResponseKind::Opaque,
        rsm_net::ResponseType::OpaqueRedirect => p::ResponseKind::OpaqueRedirect,
    };
    let opaque = matches!(kind, p::ResponseKind::Opaque | p::ResponseKind::OpaqueRedirect);
    if opaque {
        let blocked = opaque_body_blocked(&content_type) || kind == p::ResponseKind::OpaqueRedirect;
        let content_type = if blocked { "application/octet-stream".to_string() } else { opaque_content_class(&content_type) };
        let headers = opaque_marks(h);
        let head = p::ResponseHead { url: String::new(), status: 0, status_text: String::new(), content_type, headers, kind, redirected: false };
        return (head, blocked);
    }
    (p::ResponseHead { kind, ..to_document_head(h) }, false)
}

/// De las cabeceras de una respuesta opaca no pasa ninguna: solo las marcas que Cache Storage
/// guarda con ella (ver [`rsm_cache_wire::MARK_EMBEDDABLE`]).
fn opaque_marks(h: &rsm_net::ResponseHead) -> Vec<(String, String)> {
    let marks = [(h.embeddable, rsm_cache_wire::MARK_EMBEDDABLE), (!h.credentials, rsm_cache_wire::MARK_NO_CREDENTIALS)];
    let opaque = h.response_type == rsm_net::ResponseType::Opaque;
    marks.iter().filter(|m| opaque && m.0).map(|(_, (n, v))| (n.to_string(), v.to_string())).collect()
}

/// Tipo que ve el renderer de una respuesta opaca que se le entrega: solo su clase (script, hoja
/// de estilo, imagen u otro), nunca el tipo real, que diria si es HTML o JSON. El `charset` se
/// conserva normalizado (el nombre canonico de su codificacion, o nada si no es una etiqueta
/// valida): hace falta para decodificar un script clasico.
pub fn opaque_content_class(content_type: &str) -> String {
    let m = mime_essence(content_type);
    let charset = content_type
        .split(';')
        .skip(1)
        .find_map(|p| p.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case("charset")).map(|(_, v)| v.trim().trim_matches('"')))
        .and_then(|c| rsm_encoding::Encoding::for_label(c.as_bytes()))
        .map(|e| e.name());
    let with_charset = |class: &str| match charset {
        Some(c) => format!("{class}; charset={c}"),
        None => class.to_string(),
    };
    if is_javascript_mime(&m) {
        with_charset("text/javascript")
    } else if m == "text/css" {
        with_charset("text/css")
    } else if m == "image/svg+xml" {
        m
    } else if m.starts_with("image/") {
        "image/*".to_string()
    } else {
        with_charset("application/octet-stream")
    }
}

/// Tipos MIME de JavaScript (MIME Sniffing).
fn is_javascript_mime(m: &str) -> bool {
    matches!(
        m,
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

/// Cabecera de un documento o respuesta no opaca: sin `Set-Cookie` y con limites.
pub fn to_document_head(h: &rsm_net::ResponseHead) -> p::ResponseHead {
    let headers = crate::csp::renderer_headers(h.headers.iter());
    p::ResponseHead {
        url: h.url.as_str().chars().take(p::limits::MAX_URL).collect(),
        status: h.status,
        status_text: h.status_text.chars().take(256).collect(),
        content_type: h.headers.get("content-type").unwrap_or("").chars().take(1024).collect(),
        headers,
        kind: p::ResponseKind::Basic,
        redirected: h.url_list.len() > 1,
    }
}

pub fn error_code(e: &NetError) -> p::NetErrorCode {
    match e {
        NetError::Blocked(_) => p::NetErrorCode::Blocked,
        NetError::Timeout(_) => p::NetErrorCode::TimedOut,
        NetError::TooLarge(_) => p::NetErrorCode::TooLarge,
        NetError::Cancelled => p::NetErrorCode::Aborted,
        _ => p::NetErrorCode::Failed,
    }
}

/// Envia con reintentos si la cola del renderer esta llena (el renderer no lee: se corta).
pub(crate) fn send(chan: &AsyncChannel, m: &p::ToRenderer, patience: &mut Option<Patience>) -> bool {
    send_unless(chan, m, patience, None)
}

/// Como [`send`], pero no envia nada si `gone` esta puesto. Lo tiene tomado mientras encola: al
/// ponerlo, el mensaje ya esta delante de lo que envie quien lo pone, o no sale.
fn send_unless(chan: &AsyncChannel, m: &p::ToRenderer, patience: &mut Option<Patience>, gone: Option<&Mutex<bool>>) -> bool {
    // Uno que no vale no sale; el renderer sigue ahi.
    if !crate::delivery::checked(m) {
        return true;
    }
    let bytes = m.encode();
    loop {
        let held = gone.map(|g| g.lock().unwrap_or_else(PoisonError::into_inner));
        if held.as_ref().is_some_and(|g| **g) {
            return false;
        }
        let sent = chan.send_below(bytes.clone(), crate::delivery::BULK_CEILING);
        drop(held);
        match sent {
            Ok(()) => {
                *patience = None;
                return true;
            }
            Err(IpcError::QueueFull) => {
                // El plazo solo corre mientras corre el navegador (ver [`Patience`]).
                let waiting = patience.get_or_insert_with(|| Patience::new(Instant::now()));
                std::thread::sleep(RETRY);
                if waiting.round(RETRY, Instant::now()) >= BACKPRESSURE_LIMIT {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
}

/// Datos de una respuesta que se juntan antes de mandarlos: hasta esto, o lo que llegue en
/// [`COALESCE_WAIT`]. La red entrega trozos de unos KB (un registro TLS); cada mensaje le cuesta
/// al renderer despertar y repartirlo, y con video eran cientos por segundo.
const COALESCE_BYTES: usize = 256 << 10;
/// Lo que puede esperar un trozo tras otro recien enviado. El primero, o uno que llega tras una
/// pausa, sale enseguida: una respuesta que llega poco a poco (eventos del servidor, una
/// conversacion) no espera nada mas.
const COALESCE_WAIT: Duration = Duration::from_millis(4);
/// Con algo juntado se pregunta a la red sin bloquear y se duerme a pasos de esto: una espera con
/// plazo en el canal dura en Windows lo que el reloj del sistema (unos 16 ms), y `sleep` usa un
/// temporizador de alta resolucion.
const COALESCE_STEP: Duration = Duration::from_millis(1);

/// Junta los trozos de cuerpo que llegan seguidos ([`COALESCE_BYTES`], [`COALESCE_WAIT`]).
#[derive(Default)]
struct Coalescer {
    pending: Vec<u8>,
    /// Cuando se envio lo ultimo.
    sent: Option<Instant>,
}

impl Coalescer {
    /// Un trozo que llega en `now`: lo que hay que enviar ya, si algo. Pasado el plazo desde el
    /// ultimo envio no se retiene nada, aunque sigan llegando trozos sin parar.
    fn data(&mut self, d: Vec<u8>, now: Instant) -> Option<Vec<u8>> {
        let due = self.sent.is_none_or(|t| now.saturating_duration_since(t) >= COALESCE_WAIT);
        if self.pending.is_empty() {
            if due {
                self.sent = Some(now);
                return Some(d);
            }
            self.pending = d;
        } else {
            self.pending.extend_from_slice(&d);
        }
        if due || self.pending.len() >= COALESCE_BYTES { self.take(now) } else { None }
    }

    /// Cuanto se puede esperar al siguiente trozo antes de enviar lo juntado (`None`: nada
    /// juntado, se espera sin plazo).
    fn wait(&self, now: Instant) -> Option<Duration> {
        if self.pending.is_empty() {
            return None;
        }
        Some(self.sent.map_or(Duration::ZERO, |t| (t + COALESCE_WAIT).saturating_duration_since(now)))
    }

    /// Lo juntado, para enviarlo ya.
    fn take(&mut self, now: Instant) -> Option<Vec<u8>> {
        if self.pending.is_empty() {
            return None;
        }
        self.sent = Some(now);
        Some(std::mem::take(&mut self.pending))
    }
}

/// Que hacer con el cuerpo de una respuesta mientras se bombea hacia el renderer.
enum Gate {
    /// Se entrega tal cual.
    Open,
    /// No se entrega nada (bloqueada): el renderer ve un cuerpo vacio.
    Withhold,
    /// Respuesta opaca en olfateo (ORB): cabecera y datos retenidos hasta decidir.
    Sniff { head: p::ResponseHead, raw_type: String, orb: rsm_net::orb::Orb, held: Vec<Vec<u8>>, timing: Box<(rsm_net::Timing, rsm_net::Headers)> },
}

/// Cabecera opaca con el tipo que corresponde a la decision: la clase (con `charset` normalizado)
/// si se entrega, `application/octet-stream` a secas si no.
fn decided_head(mut head: p::ResponseHead, raw_type: &str, allow: bool) -> p::ResponseHead {
    if matches!(head.kind, p::ResponseKind::Opaque | p::ResponseKind::OpaqueRedirect) {
        head.content_type = if allow { opaque_content_class(raw_type) } else { "application/octet-stream".into() };
    }
    head
}

/// Bytes del cuerpo sin consumir que caben en el renderer por peticion y en total por proceso (el
/// `data pipe` de Chrome es de 512 KiB por peticion).
pub const UNREAD_PER_REQUEST: usize = 1 << 20;
pub const UNREAD_PER_PROCESS: usize = 32 << 20;

/// Lo enviado al renderer de una peticion y aun sin consumir ([`p::ToBrowser::NetRead`]).
pub struct Pace {
    unread: Mutex<usize>,
    read: std::sync::Condvar,
    /// La suma de las del mismo proceso.
    process: Arc<AtomicUsize>,
    /// La pagina espera el cuerpo entero: ya no se frena.
    open: AtomicBool,
}

impl Pace {
    pub fn new(process: Arc<AtomicUsize>) -> Arc<Pace> {
        Arc::new(Pace { unread: Mutex::new(0), read: std::sync::Condvar::new(), process, open: AtomicBool::new(false) })
    }

    /// El renderer consumio `bytes`.
    pub fn consumed(&self, bytes: usize) {
        let mut unread = self.unread.lock().unwrap_or_else(PoisonError::into_inner);
        let n = bytes.min(*unread);
        *unread -= n;
        self.process.fetch_sub(n, Ordering::Relaxed);
        self.read.notify_all();
    }

    /// La pagina espera el cuerpo entero.
    pub fn release(&self) {
        self.open.store(true, Ordering::Relaxed);
        self.finish();
        self.read.notify_all();
    }

    /// Espera a que quepan `bytes` mas y los cuenta. `false`: la peticion ya no interesa. Sin nada
    /// pendiente pasa siempre, para que las que la pagina no lee no paren a las demas.
    fn admit(&self, bytes: usize, stopped: impl Fn() -> bool) -> bool {
        if self.open.load(Ordering::Relaxed) {
            return true;
        }
        let mut unread = self.unread.lock().unwrap_or_else(PoisonError::into_inner);
        while *unread > 0
            && !self.open.load(Ordering::Relaxed)
            && (*unread + bytes > UNREAD_PER_REQUEST || self.process.load(Ordering::Relaxed) + bytes > UNREAD_PER_PROCESS)
        {
            if stopped() {
                return false;
            }
            unread = self.read.wait_timeout(unread, Duration::from_millis(50)).unwrap_or_else(PoisonError::into_inner).0;
        }
        *unread += bytes;
        self.process.fetch_add(bytes, Ordering::Relaxed);
        true
    }

    /// La descarga acabo: lo que quede sin consumir ya no frena a las demas.
    fn finish(&self) {
        let left = std::mem::take(&mut *self.unread.lock().unwrap_or_else(PoisonError::into_inner));
        self.process.fetch_sub(left, Ordering::Relaxed);
    }
}

/// Bombea los eventos de una peticion hacia el renderer. Se ejecuta en su propio hilo.
///
/// Las respuestas opacas pasan por ORB ([`rsm_net::orb`]): hasta decidir no se envia ni la cabecera, y si
/// se bloquean el renderer recibe la cabecera opaca y un cuerpo vacio, igual que una respuesta
/// vacia (el cuerpo de una respuesta opaca no lo puede leer ningun script). La descarga bloqueada
/// se cancela, como en Chrome; el renderer recibe lo mismo que con una respuesta vacia: la
/// cabecera y el fin sin error.
///
/// `csp`: donde la comprobacion de las redirecciones deja el origen que nego, para avisar al
/// renderer (`NetBlocked`) antes del `NetEnd`. Con `log`, deja la peticion en el registro de
/// red de prueba al terminar.
#[allow(clippy::too_many_arguments)]
pub fn pump(
    fetch: Fetch,
    chan: Arc<AsyncChannel>,
    (page, request): (p::PageId, p::RequestId),
    csp: Option<Arc<std::sync::Mutex<Option<String>>>>,
    worker: Option<crate::csp::WorkerSlot>,
    log: Option<crate::netlog::Entry>,
    gone: &Mutex<bool>,
    // La de una peticion cuyo renderer avisa de lo que consume del cuerpo.
    pace: Option<Arc<Pace>>,
) {
    pump_parking(fetch, chan, (page, request), csp, worker, log, gone, pace, None)
}

/// Como [`pump`], para un `fetch()` sin CORS: el cuerpo de una opaca, que la pagina no lee, se
/// queda en `park` por si la da de respuesta desde un service worker o la guarda en la Cache API.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pump_parking(
    fetch: Fetch,
    chan: Arc<AsyncChannel>,
    (page, request): (p::PageId, p::RequestId),
    csp: Option<Arc<std::sync::Mutex<Option<String>>>>,
    worker: Option<crate::csp::WorkerSlot>,
    mut log: Option<crate::netlog::Entry>,
    gone: &Mutex<bool>,
    pace: Option<Arc<Pace>>,
    park: Option<(rsm_parked::Parked, rsm_parked::Owner, rsm_parked::Place)>,
) {
    // Nada sale hacia el renderer una vez que el documento que la pidio se fue (`gone`).
    let send = |chan: &AsyncChannel, m: &p::ToRenderer, patience: &mut Option<Patience>| send_unless(chan, m, patience, Some(gone));
    let cancel = fetch.canceller();
    let end = |patience: &mut Option<Patience>| {
        send(&chan, &p::ToRenderer::NetEnd { page, request, error: None, body: None }, patience);
        cancel.cancel();
    };
    // Hasta la cabecera no se entrega nada.
    let mut gate = Gate::Withhold;
    let mut patience = None;
    // Las opacas no las lee nadie: su renderer no avisa de nada y no se frenan.
    let paced = std::cell::Cell::new(true);
    let stop = fetch.canceller();
    let data = |d: &[u8], patience: &mut Option<Patience>| {
        d.chunks(p::limits::MAX_DATA_CHUNK).all(|c| {
            if let Some(pace) = pace.as_ref().filter(|_| paced.get()) {
                // Mientras no haya sitio no se lee de la red: la conexion (y en HTTP/2 la ventana del
                // flujo) se quedan llenas y el servidor deja de enviar.
                if !pace.admit(c.len(), || stop.is_cancelled() || *gone.lock().unwrap_or_else(PoisonError::into_inner)) {
                    return true;
                }
            }
            send(&chan, &p::ToRenderer::NetData { page, request, data: p::Bytes(c.to_vec()) }, patience)
        })
    };
    // Decide una respuesta en olfateo: envia la cabecera y, si pasa, lo retenido.
    let release = |gate: &mut Gate, allow: bool, patience: &mut Option<Patience>| -> bool {
        let Gate::Sniff { head, raw_type, held, timing, .. } = std::mem::replace(gate, if allow { Gate::Open } else { Gate::Withhold }) else { return true };
        let head = decided_head(head, &raw_type, allow);
        let timing = crate::timing::resource_timing(&timing.0, !allow, &timing.1);
        let ok = send(&chan, &p::ToRenderer::NetResponse { page, request, head, timing: Box::new(timing) }, patience);
        ok && (!allow || held.iter().all(|d| data(d, patience)))
    };
    let mut fetch = fetch;
    let mut joined = Coalescer::default();
    let mut opaque = None;
    loop {
        let ev = match joined.wait(Instant::now()) {
            None => fetch.recv(),
            Some(left) => match fetch.try_recv() {
                Some(ev) => Some(ev),
                // Nada mas en el plazo: sale lo juntado.
                None if left.is_zero() => {
                    if let Some(d) = joined.take(Instant::now())
                        && !data(&d, &mut patience)
                    {
                        if let Some(e) = log.as_mut() {
                            e.error("el renderer no recibe");
                        }
                        break;
                    }
                    continue;
                }
                None => {
                    std::thread::sleep(left.min(COALESCE_STEP));
                    continue;
                }
            },
        };
        let Some(ev) = ev else { break };
        if let Some(e) = log.as_mut() {
            match &ev {
                Event::Head(h) => e.response(h),
                Event::Data(d) => e.data(d.len()),
                Event::Error(NetError::Blocked(r)) => e.blocked(format!("{r:?}")),
                Event::Error(err) => e.error(err),
                _ => {}
            }
        }
        // Sin documento que la espere (una baliza que sigue), la descarga se corta al llegar la
        // cabecera, como la de un documento retirado.
        if !matches!(ev, Event::Progress { .. }) && *gone.lock().unwrap_or_else(PoisonError::into_inner) {
            break;
        }
        // Lo juntado sale antes que cualquier otra cosa (el fin, un error), en orden.
        if !matches!(ev, Event::Data(_) | Event::Progress { .. })
            && let Some(d) = joined.take(Instant::now())
            && !data(&d, &mut patience)
        {
            if let Some(e) = log.as_mut() {
                e.error("el renderer no recibe");
            }
            break;
        }
        let ok = match ev {
            Event::Head(h) if park.is_some() && matches!(h.response_type, rsm_net::ResponseType::Opaque | rsm_net::ResponseType::OpaqueRedirect) => {
                opaque = Some(h);
                break;
            }
            Event::Head(h) => {
                worker.iter().for_each(|w| crate::csp::note_worker(w, &h.url, h.status, &h.headers));
                let (head, _) = filter_head(&h);
                paced.set(!matches!(head.kind, p::ResponseKind::Opaque | p::ResponseKind::OpaqueRedirect));
                let raw_type = h.headers.get("content-type").unwrap_or("").chars().take(1024).collect::<String>();
                let decision = match head.kind {
                    p::ResponseKind::OpaqueRedirect => rsm_net::orb::Start::Block,
                    p::ResponseKind::Opaque => rsm_net::orb::start(h.status, &h.headers),
                    _ => rsm_net::orb::Start::Allow,
                };
                match decision {
                    rsm_net::orb::Start::Sniff(orb) => {
                        gate = Gate::Sniff { head, raw_type, orb, held: Vec::new(), timing: Box::new((h.timing.clone(), h.headers.clone())) };
                        true
                    }
                    d => {
                        let allow = d == rsm_net::orb::Start::Allow;
                        if !allow && let Some(e) = log.as_mut() {
                            e.blocked(if head.kind == p::ResponseKind::OpaqueRedirect {
                                "redireccion opaca (redirect: manual)"
                            } else {
                                "ORB: respuesta opaca no entregada"
                            });
                        }
                        gate = if allow { Gate::Open } else { Gate::Withhold };
                        let head = decided_head(head, &raw_type, allow);
                        let timing = crate::timing::resource_timing(&h.timing, !allow, &h.headers);
                        let ok = send(&chan, &p::ToRenderer::NetResponse { page, request, head, timing: Box::new(timing) }, &mut patience);
                        if !allow {
                            if ok {
                                end(&mut patience)
                            } else {
                                cancel.cancel()
                            }
                            break;
                        }
                        ok
                    }
                }
            }
            Event::Data(d) => match &mut gate {
                Gate::Open => joined.data(d, Instant::now()).is_none_or(|d| data(&d, &mut patience)),
                Gate::Withhold => true,
                Gate::Sniff { orb, held, .. } => {
                    let verdict = orb.feed(&d);
                    held.push(d);
                    match verdict {
                        Some(false) => {
                            if let Some(e) = log.as_mut() {
                                e.blocked("ORB: respuesta opaca no entregada");
                            }
                            if release(&mut gate, false, &mut patience) {
                                end(&mut patience)
                            } else {
                                cancel.cancel()
                            }
                            break;
                        }
                        Some(true) => release(&mut gate, true, &mut patience),
                        None => true,
                    }
                }
            },
            Event::Progress { .. } => true,
            Event::Done { timing, .. } => {
                if let Gate::Sniff { orb, .. } = &mut gate {
                    let allow = orb.finish();
                    if !allow && let Some(e) = log.as_mut() {
                        e.blocked("ORB: respuesta opaca no entregada");
                    }
                    if !release(&mut gate, allow, &mut patience) {
                        break;
                    }
                }
                let body = Some(crate::timing::body_timing(&timing, matches!(gate, Gate::Withhold)));
                send(&chan, &p::ToRenderer::NetEnd { page, request, error: None, body }, &mut patience);
                break;
            }
            Event::Error(e) => {
                if matches!(e, rsm_net::NetError::Blocked(rsm_net::BlockReason::Csp))
                    && let Some(blocked) = csp.as_ref().and_then(|c| c.lock().ok()?.take())
                {
                    send(&chan, &p::ToRenderer::NetBlocked { page, request, blocked }, &mut patience);
                }
                send(&chan, &p::ToRenderer::NetEnd { page, request, error: Some(error_code(&e)), body: None }, &mut patience);
                break;
            }
        };
        if !ok {
            if let Some(e) = log.as_mut() {
                e.error("el renderer no recibe");
            }
            break;
        }
    }
    // La opaca: el renderer recibe la cabecera y su numero ya, y el fin cuando esta entera aqui
    // (o no va a estarlo), que es cuando la puede guardar.
    if let Some((h, (store, owner, place))) = opaque.zip(park) {
        let (mut head, _) = filter_head(&h);
        paced.set(false);
        let timing = crate::timing::resource_timing(&h.timing, false, &h.headers);
        let hide = !h.timing.timing_allow_passed;
        let (token, filling) = store.open(owner, &place, h);
        head.headers.push((format!("{}{token}", rsm_cache_wire::MARK_PARKED), "1".into()));
        if send(&chan, &p::ToRenderer::NetResponse { page, request, head, timing: Box::new(timing) }, &mut patience) {
            let (error, body) = match filling.fill(fetch, || *gone.lock().unwrap_or_else(PoisonError::into_inner)) {
                Some(rsm_parked::Filled::Whole(t)) => (None, Some(crate::timing::body_timing(&t, hide))),
                Some(rsm_parked::Filled::Over) => (None, None),
                Some(rsm_parked::Filled::Failed(e)) => (Some(error_code(&e)), None),
                None => (Some(p::NetErrorCode::Aborted), None),
            };
            send(&chan, &p::ToRenderer::NetEnd { page, request, error, body }, &mut patience);
        } else {
            cancel.cancel();
        }
    }
    if let Some(pace) = pace {
        pace.finish();
    }
    if let Some(e) = log {
        e.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// El renderer recibe el tipo de cada respuesta: la pagina lo ve en `response.type`.
    #[test]
    fn the_renderer_is_told_the_type_of_the_response() {
        use rsm_net::ResponseType as T;
        let cases = [(T::Basic, p::ResponseKind::Basic), (T::Cors, p::ResponseKind::Cors), (T::Default, p::ResponseKind::Default)];
        for (ty, kind) in cases {
            let url = Url::parse("https://a.example/x").unwrap();
            let head = rsm_net::ResponseHead::supplied(url, None, 200, String::new(), rsm_net::Headers::new(), ty);
            assert_eq!(filter_head(&head).0.kind, kind);
        }
    }

    fn doc() -> DocContext {
        let url = Url::parse("https://a.example/pagina").unwrap();
        DocContext {
            origin: url.origin(),
            top_site: Site::from_url(&url),
            top_origin: url.origin(),
            url,
            address_space: rsm_net::AddressSpace::Public,
            isolation: Default::default(),
            policy: Default::default(),
            sandbox: 0,
        }
    }

    #[test]
    fn request_takes_initiator_from_browser() {
        let headers = vec![
            ("Cookie".to_string(), "robada=1".to_string()),
            ("Origin".to_string(), "https://victima.example".to_string()),
            ("Sec-Fetch-Site".to_string(), "same-origin".to_string()),
            ("X-Propia".to_string(), "1".to_string()),
            ("Authorization".to_string(), "Bearer t".to_string()),
        ];
        let r = build_request(
            &doc(),
            "https://b.example/datos",
            "GET",
            &headers,
            None,
            p::Destination::Empty,
            p::RequestMode::Cors,
            p::Credentials::Include,
            p::CacheMode::Default,
            p::RedirectMode::Follow,
            p::ReferrerPolicy::Default,
        )
        .unwrap();
        assert_eq!(r.initiator.as_ref().unwrap().serialize(), "https://a.example");
        assert_eq!(r.top_level_site.as_ref().unwrap(), &doc().top_site);
        assert_eq!(r.top_level_origin.as_ref().unwrap(), &doc().top_origin);
        // Un marco: el origen de nivel superior es el de la pestana, no el suyo.
        let top = Url::parse("https://top.example/").unwrap().origin();
        let framed = DocContext { top_origin: top.clone(), ..doc() };
        let in_frame = build_request(
            &framed,
            "https://a.example/img",
            "GET",
            &[],
            None,
            p::Destination::Image,
            p::RequestMode::NoCors,
            p::Credentials::Include,
            p::CacheMode::Default,
            p::RedirectMode::Follow,
            p::ReferrerPolicy::Default,
        )
        .unwrap();
        assert_eq!(in_frame.top_level_origin, Some(top));
        assert!(r.headers.get("cookie").is_none() && r.headers.get("origin").is_none() && r.headers.get("sec-fetch-site").is_none());
        assert_eq!(r.headers.get("x-propia"), Some("1"));
        // `Authorization` la pone la pagina (con preflight hacia otro origen); sin CORS, no.
        assert_eq!(r.headers.get("authorization"), Some("Bearer t"));
        let opaque = build_request(
            &doc(),
            "https://b.example/datos",
            "GET",
            &headers,
            None,
            p::Destination::Empty,
            p::RequestMode::NoCors,
            p::Credentials::Include,
            p::CacheMode::Default,
            p::RedirectMode::Follow,
            p::ReferrerPolicy::Default,
        )
        .unwrap();
        assert!(opaque.headers.get("authorization").is_none() && opaque.headers.get("x-propia").is_none());
        let bad = |u: &str| {
            build_request(
                &doc(),
                u,
                "GET",
                &[],
                None,
                p::Destination::Image,
                p::RequestMode::NoCors,
                p::Credentials::Omit,
                p::CacheMode::Default,
                p::RedirectMode::Follow,
                p::ReferrerPolicy::Default,
            )
        };
        assert!(bad("file:///C:/Windows/win.ini").is_err());
        assert!(bad("rsm://ajustes").is_err());
        assert!(bad("relativa.png").is_err());
        assert!(bad("https://b.example/x.png").is_ok());
    }

    #[test]
    fn opaque_documents_have_no_network_identity() {
        let u = |s: &str| Url::parse(s).unwrap();
        let mut d = doc();
        assert_eq!(d.network_url().unwrap().as_str(), "https://a.example/pagina");
        assert!(d.may_become(&u("https://a.example/otra#x")) && !d.may_become(&u("https://b.example/pagina")));
        // Marco aislado: misma URL, sin identidad; su `#ancla` sigue siendo suya.
        d.origin = Origin::new_opaque();
        assert!(d.network_url().is_none());
        assert!(d.may_become(&u("https://a.example/pagina#x")) && !d.may_become(&u("https://b.example/")));
        // `srcdoc`: hereda la identidad de quien lo escribio.
        let d = DocContext { url: u("about:srcdoc"), ..doc() };
        assert_eq!(d.network_url().unwrap().as_str(), "https://a.example/");
        assert!(d.may_become(&u("about:srcdoc#x")) && !d.may_become(&u("about:blank")) && !d.may_become(&u("data:text/html,x")));
    }

    /// Los trozos seguidos se juntan en un mensaje; el primero, y uno tras una pausa, salen ya; lo
    /// juntado sale al llenarse o al vencer el plazo.
    #[test]
    fn body_chunks_are_joined_without_delaying_the_first() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut c = Coalescer::default();
        assert_eq!(c.wait(t0), None);
        assert_eq!(c.data(vec![1; 10], t0), Some(vec![1; 10]));
        assert_eq!(c.wait(t0), None, "nada juntado: se espera sin plazo");
        // Seguidos: se juntan, con el plazo contado desde el ultimo envio.
        assert_eq!(c.data(vec![2; 5], ms(1)), None);
        assert_eq!(c.data(vec![3; 5], ms(2)), None);
        assert_eq!(c.wait(ms(3)), Some(COALESCE_WAIT - Duration::from_millis(3)));
        assert_eq!(c.wait(ms(10)), Some(Duration::ZERO));
        let mut joined = vec![2; 5];
        joined.extend_from_slice(&[3; 5]);
        assert_eq!(c.take(ms(10)), Some(joined));
        assert_eq!(c.take(ms(10)), None);
        // Uno justo tras ese envio espera; uno tras una pausa sale solo.
        assert_eq!(c.data(vec![4], ms(11)), None);
        assert_eq!(c.take(ms(14)), Some(vec![4]));
        let pause = 14 + COALESCE_WAIT.as_millis() as u64;
        assert_eq!(c.data(vec![5], ms(pause)), Some(vec![5]));
        assert_eq!(c.data(vec![6], ms(pause + COALESCE_WAIT.as_millis() as u64 - 1)), None);
        // Con algo ya juntado, uno tras la pausa se une (va detras, en orden) y sale ya.
        assert_eq!(c.data(vec![7], ms(pause + 100)), Some(vec![6, 7]));
        assert_eq!(c.take(ms(pause + 100)), None);
        // Trozos sin parar, uno por milisegundo: un mensaje cada plazo, no uno al llenarse.
        let mut c = Coalescer::default();
        let sizes: Vec<usize> = (0..13).filter_map(|i| c.data(vec![8], ms(i)).map(|d| d.len())).collect();
        assert_eq!(sizes, [1, 4, 4, 4]);
        // Al llenarse sale enseguida, sin esperar al plazo.
        let mut c = Coalescer::default();
        assert!(c.data(vec![0; 1], t0).is_some());
        let piece = 16 << 10;
        let mut messages = 0;
        for _ in 0..COALESCE_BYTES / piece * 4 {
            if let Some(d) = c.data(vec![9; piece], t0) {
                assert_eq!(d.len(), COALESCE_BYTES);
                messages += 1;
            }
        }
        assert_eq!((messages, c.take(t0)), (4, None));
    }

    #[test]
    fn opaque_documents_withheld() {
        assert!(opaque_body_blocked("text/html; charset=utf-8"));
        assert!(opaque_body_blocked("application/ld+json"));
        assert!(!opaque_body_blocked("image/png"));
        assert!(!opaque_body_blocked("image/svg+xml"));
    }

    #[test]
    fn lo_que_no_se_lee_no_para_a_las_demas() {
        let process = Arc::new(AtomicUsize::new(0));
        // Peticiones sin leer hasta el tope del proceso.
        let full: Vec<_> = (0..UNREAD_PER_PROCESS / UNREAD_PER_REQUEST)
            .map(|_| {
                let p = Pace::new(process.clone());
                assert!(p.admit(UNREAD_PER_REQUEST, || true));
                assert!(!p.admit(1, || true), "por encima del tope de la peticion");
                p
            })
            .collect();
        // Otra recibe su primer trozo, y no mas mientras no se lea.
        let p = Pace::new(process.clone());
        assert!(p.admit(1 << 16, || true));
        assert!(!p.admit(1 << 16, || true));
        p.consumed(1 << 16);
        assert!(p.admit(1 << 16, || true));
        // Avisar de mas no deja hueco para luego, y las que acaban dejan de contar.
        p.consumed(usize::MAX);
        full.iter().for_each(|f| f.finish());
        assert_eq!(process.load(Ordering::Relaxed), 0);
    }
}
