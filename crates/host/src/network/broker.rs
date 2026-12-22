//! Intermediario de red para los renderers: construye la peticion con lo que el navegador
//! sabe del documento (iniciador, sitio de nivel superior, espacio de direcciones, referrer),
//! filtra la respuesta y la entrega solo a la pagina que la pidio.

use rsm_net::{Body, CacheMode, CredentialsMode, Destination, Event, Fetch, Method, Mode, NetError, RedirectMode, ReferrerPolicy, Request};
use rsm_protocol as p;
use rsm_sys::ipc::{AsyncChannel, IpcError};
use rsm_url::{Origin, Site, Url};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Peticiones simultaneas por pagina.
pub const MAX_FETCHES_PER_PAGE: usize = 256;
/// Espera maxima cuando la cola hacia el renderer esta llena.
const BACKPRESSURE_LIMIT: Duration = Duration::from_secs(20);

/// Lo que el navegador sabe del documento que pide.
pub struct DocContext {
    pub url: Url,
    pub origin: Origin,
    pub top_site: Site,
    pub address_space: rsm_net::AddressSpace,
}

impl DocContext {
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
    body: Option<Vec<u8>>,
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
    if mode == p::RequestMode::SameOrigin && url.scheme() != "data" && !doc.origin.same_origin(&url.origin()) {
        return Err(Reject::Policy("same-origin a otro origen"));
    }
    let mut req = Request::subresource(url, &doc.url, destination(dest), doc.top_site.clone());
    req.method = method;
    req.initiator = Some(doc.origin.clone());
    req.initiator_address_space = doc.address_space;
    req.mode = match mode {
        p::RequestMode::SameOrigin => Mode::SameOrigin,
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
        req.body = Body::from(b);
    }
    Ok(req)
}

/// Metodo, tipo y cuerpo de una navegacion pedida por un renderer (un enlace o el envio de un
/// formulario). Solo GET y POST; en POST, solo los tres tipos de los formularios
/// (`application/x-www-form-urlencoded`, `text/plain` y `multipart/form-data` con su `boundary`).
/// Un GET va sin cuerpo ni tipo. `None`: la navegacion no se hace.
pub fn form_navigation(method: &str, content_type: Option<&str>, body: Option<Vec<u8>>) -> Option<(Method, Option<String>, Option<Vec<u8>>)> {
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
        rsm_net::ResponseType::Opaque => p::ResponseKind::Opaque,
        rsm_net::ResponseType::OpaqueRedirect => p::ResponseKind::OpaqueRedirect,
    };
    let opaque = matches!(kind, p::ResponseKind::Opaque | p::ResponseKind::OpaqueRedirect);
    if opaque {
        let blocked = opaque_body_blocked(&content_type) || kind == p::ResponseKind::OpaqueRedirect;
        let content_type = if blocked { "application/octet-stream".to_string() } else { opaque_content_class(&content_type) };
        let head = p::ResponseHead { url: String::new(), status: 0, status_text: String::new(), content_type, headers: Vec::new(), kind, redirected: false };
        return (head, blocked);
    }
    (to_document_head(h), false)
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
pub(crate) fn send(chan: &AsyncChannel, m: &p::ToRenderer, deadline: &mut Option<Instant>) -> bool {
    send_unless(chan, m, deadline, None)
}

/// Como [`send`], pero no envia nada si `gone` esta puesto. Lo tiene tomado mientras encola: al
/// ponerlo, el mensaje ya esta delante de lo que envie quien lo pone, o no sale.
fn send_unless(chan: &AsyncChannel, m: &p::ToRenderer, deadline: &mut Option<Instant>, gone: Option<&Mutex<bool>>) -> bool {
    let bytes = m.encode();
    loop {
        let held = gone.map(|g| g.lock().unwrap_or_else(PoisonError::into_inner));
        if held.as_ref().is_some_and(|g| **g) {
            return false;
        }
        let sent = chan.send(bytes.clone());
        drop(held);
        match sent {
            Ok(()) => {
                *deadline = None;
                return true;
            }
            Err(IpcError::QueueFull) => {
                let d = *deadline.get_or_insert_with(|| Instant::now() + BACKPRESSURE_LIMIT);
                if Instant::now() >= d {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return false,
        }
    }
}

/// Que hacer con el cuerpo de una respuesta mientras se bombea hacia el renderer.
enum Gate {
    /// Se entrega tal cual.
    Open,
    /// No se entrega nada (bloqueada): el renderer ve un cuerpo vacio.
    Withhold,
    /// Respuesta opaca en olfateo (ORB): cabecera y datos retenidos hasta decidir.
    Sniff { head: p::ResponseHead, raw_type: String, orb: rsm_net::orb::Orb, held: Vec<Vec<u8>>, timing: Box<rsm_net::Timing> },
}

/// Cabecera opaca con el tipo que corresponde a la decision: la clase (con `charset` normalizado)
/// si se entrega, `application/octet-stream` a secas si no.
fn decided_head(mut head: p::ResponseHead, raw_type: &str, allow: bool) -> p::ResponseHead {
    if matches!(head.kind, p::ResponseKind::Opaque | p::ResponseKind::OpaqueRedirect) {
        head.content_type = if allow { opaque_content_class(raw_type) } else { "application/octet-stream".into() };
    }
    head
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
pub fn pump(
    fetch: Fetch,
    chan: Arc<AsyncChannel>,
    (page, request): (p::PageId, p::RequestId),
    csp: Option<Arc<std::sync::Mutex<Option<String>>>>,
    worker: Option<crate::csp::WorkerSlot>,
    mut log: Option<crate::netlog::Entry>,
    gone: &Mutex<bool>,
) {
    // Nada sale hacia el renderer una vez que el documento que la pidio se fue (`gone`).
    let send = |chan: &AsyncChannel, m: &p::ToRenderer, deadline: &mut Option<Instant>| send_unless(chan, m, deadline, Some(gone));
    let cancel = fetch.canceller();
    let end = |deadline: &mut Option<Instant>| {
        send(&chan, &p::ToRenderer::NetEnd { page, request, error: None, body: None }, deadline);
        cancel.cancel();
    };
    // Hasta la cabecera no se entrega nada.
    let mut gate = Gate::Withhold;
    let mut deadline = None;
    let data = |d: &[u8], deadline: &mut Option<Instant>| {
        d.chunks(p::limits::MAX_DATA_CHUNK).all(|c| send(&chan, &p::ToRenderer::NetData { page, request, data: p::Bytes(c.to_vec()) }, deadline))
    };
    // Decide una respuesta en olfateo: envia la cabecera y, si pasa, lo retenido.
    let release = |gate: &mut Gate, allow: bool, deadline: &mut Option<Instant>| -> bool {
        let Gate::Sniff { head, raw_type, held, timing, .. } = std::mem::replace(gate, if allow { Gate::Open } else { Gate::Withhold }) else { return true };
        let head = decided_head(head, &raw_type, allow);
        let timing = crate::timing::resource_timing(&timing, !allow);
        let ok = send(&chan, &p::ToRenderer::NetResponse { page, request, head, timing }, deadline);
        ok && (!allow || held.iter().all(|d| data(d, deadline)))
    };
    for ev in fetch {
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
        let ok = match ev {
            Event::Head(h) => {
                worker.iter().for_each(|w| crate::csp::note_worker(w, &h.url, h.status, &h.headers));
                let (head, _) = filter_head(&h);
                let raw_type = h.headers.get("content-type").unwrap_or("").chars().take(1024).collect::<String>();
                let decision = match head.kind {
                    p::ResponseKind::OpaqueRedirect => rsm_net::orb::Start::Block,
                    p::ResponseKind::Opaque => rsm_net::orb::start(h.status, &h.headers),
                    _ => rsm_net::orb::Start::Allow,
                };
                match decision {
                    rsm_net::orb::Start::Sniff(orb) => {
                        gate = Gate::Sniff { head, raw_type, orb, held: Vec::new(), timing: Box::new(h.timing.clone()) };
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
                        let timing = crate::timing::resource_timing(&h.timing, !allow);
                        let ok = send(&chan, &p::ToRenderer::NetResponse { page, request, head, timing }, &mut deadline);
                        if !allow {
                            if ok {
                                end(&mut deadline)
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
                Gate::Open => data(&d, &mut deadline),
                Gate::Withhold => true,
                Gate::Sniff { orb, held, .. } => {
                    let verdict = orb.feed(&d);
                    held.push(d);
                    match verdict {
                        Some(false) => {
                            if let Some(e) = log.as_mut() {
                                e.blocked("ORB: respuesta opaca no entregada");
                            }
                            if release(&mut gate, false, &mut deadline) {
                                end(&mut deadline)
                            } else {
                                cancel.cancel()
                            }
                            break;
                        }
                        Some(true) => release(&mut gate, true, &mut deadline),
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
                    if !release(&mut gate, allow, &mut deadline) {
                        break;
                    }
                }
                let body = Some(crate::timing::body_timing(&timing, matches!(gate, Gate::Withhold)));
                send(&chan, &p::ToRenderer::NetEnd { page, request, error: None, body }, &mut deadline);
                break;
            }
            Event::Error(e) => {
                if matches!(e, rsm_net::NetError::Blocked(rsm_net::BlockReason::Csp))
                    && let Some(blocked) = csp.as_ref().and_then(|c| c.lock().ok()?.take())
                {
                    send(&chan, &p::ToRenderer::NetBlocked { page, request, blocked }, &mut deadline);
                }
                send(&chan, &p::ToRenderer::NetEnd { page, request, error: Some(error_code(&e)), body: None }, &mut deadline);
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
    if let Some(e) = log {
        e.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> DocContext {
        let url = Url::parse("https://a.example/pagina").unwrap();
        DocContext { origin: url.origin(), top_site: Site::from_url(&url), url, address_space: rsm_net::AddressSpace::Public }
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

    #[test]
    fn opaque_documents_withheld() {
        assert!(opaque_body_blocked("text/html; charset=utf-8"));
        assert!(opaque_body_blocked("application/ld+json"));
        assert!(!opaque_body_blocked("image/png"));
        assert!(!opaque_body_blocked("image/svg+xml"));
    }
}
