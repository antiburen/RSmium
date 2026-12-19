//! Intermediario de red para los renderers: construye la peticion con lo que el navegador
//! sabe del documento (iniciador, sitio de nivel superior, espacio de direcciones, referrer),
//! filtra la respuesta y la entrega solo a la pagina que la pidio.

use rsm_net::{Body, CacheMode, CredentialsMode, Destination, Event, Fetch, Method, Mode, NetError, RedirectMode, ReferrerPolicy, Request};
use rsm_protocol as p;
use rsm_sys::ipc::{AsyncChannel, IpcError};
use rsm_url::{Origin, Site, Url};
use std::sync::Arc;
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

pub(super) fn referrer_policy(r: p::ReferrerPolicy) -> Option<ReferrerPolicy> {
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
        // `Range` solo lo pone el navegador (los medios, en `mediastream`).
        if matches!(lower.as_str(), "cookie" | "cookie2" | "origin" | "referer" | "host" | "authorization" | "range")
            || lower.starts_with("sec-")
            || lower.starts_with("proxy-")
        {
            continue;
        }
        // `no-cors`: solo las cabeceras "no-CORS-safelisted" de Fetch (sin CORS no hay preflight
        // que deje pasar otras hacia un servidor de otro origen).
        if no_cors && !is_no_cors_safelisted(&lower, v) {
            continue;
        }
        req.headers.append(n, v);
    }
    if let Some(b) = body {
        req.body = Body::from(b);
    }
    Ok(req)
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
        let content_type = opaque_content_class(&content_type);
        let head = p::ResponseHead { url: String::new(), status: 0, status_text: String::new(), content_type, headers: Vec::new(), kind, redirected: false };
        return (head, blocked);
    }
    (to_document_head(h), false)
}

/// Tipo que ve el renderer de una respuesta opaca: solo su clase (script, hoja de estilo, imagen
/// u otro), nunca el tipo real, que diria si es HTML o JSON. El `charset` (una etiqueta corta) se
/// conserva en los scripts y en lo demas: hace falta para decodificar un script clasico.
fn opaque_content_class(content_type: &str) -> String {
    let m = mime_essence(content_type);
    let charset = content_type
        .split(';')
        .skip(1)
        .find_map(|p| p.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case("charset")).map(|(_, v)| v.trim().trim_matches('"')))
        .filter(|c| !c.is_empty() && c.len() <= 40 && c.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b)));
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
    let headers = h
        .headers
        .iter()
        .filter(|(n, _)| !n.eq_ignore_ascii_case("set-cookie") && !n.eq_ignore_ascii_case("set-cookie2"))
        .filter(|(n, v)| n.len() <= p::limits::MAX_HEADER_NAME && v.len() <= p::limits::MAX_HEADER_VALUE)
        .take(p::limits::MAX_HEADERS)
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect();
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
pub(super) fn send(chan: &AsyncChannel, m: &p::ToRenderer, deadline: &mut Option<Instant>) -> bool {
    let bytes = m.encode();
    loop {
        match chan.send(bytes.clone()) {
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

/// Bombea los eventos de una peticion hacia el renderer. Se ejecuta en su propio hilo.
pub fn pump(fetch: Fetch, chan: Arc<AsyncChannel>, page: p::PageId, request: p::RequestId) {
    let mut withhold = false;
    let mut deadline = None;
    for ev in fetch {
        let ok = match ev {
            Event::Head(h) => {
                let (head, blocked) = filter_head(&h);
                withhold = blocked;
                send(&chan, &p::ToRenderer::NetResponse { page, request, head }, &mut deadline)
            }
            Event::Data(d) if !withhold => {
                d.chunks(p::limits::MAX_DATA_CHUNK).all(|c| send(&chan, &p::ToRenderer::NetData { page, request, data: p::Bytes(c.to_vec()) }, &mut deadline))
            }
            Event::Data(_) | Event::Progress { .. } => true,
            Event::Done { .. } => {
                send(&chan, &p::ToRenderer::NetEnd { page, request, error: None }, &mut deadline);
                break;
            }
            Event::Error(e) => {
                send(&chan, &p::ToRenderer::NetEnd { page, request, error: Some(error_code(&e)) }, &mut deadline);
                break;
            }
        };
        if !ok {
            break;
        }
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

    /// Servidor HTTP en 127.0.0.1 que guarda la cabecera de cada peticion y responde con `body`
    /// del tipo `ct`.
    fn recording_server(ct: &'static str, body: &'static [u8]) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let rec = seen.clone();
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut buf = Vec::new();
                let mut b = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                rec.lock().unwrap().push(String::from_utf8_lossy(&buf).to_ascii_lowercase());
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body);
            }
        });
        (port, seen)
    }

    fn local_doc(port: u16) -> DocContext {
        let url = Url::parse(&format!("http://127.0.0.1:{port}/pagina")).unwrap();
        DocContext { origin: url.origin(), top_site: Site::from_url(&url), url, address_space: rsm_net::AddressSpace::Local }
    }

    fn no_cors(doc: &DocContext, url: &str, method: &str, headers: &[(&str, &str)]) -> Result<Request, Reject> {
        let headers: Vec<(String, String)> = headers.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let body = (method == "POST").then(|| b"x=1".to_vec());
        build_request(
            doc,
            url,
            method,
            &headers,
            body,
            p::Destination::Script,
            p::RequestMode::NoCors,
            p::Credentials::Include,
            p::CacheMode::NoStore,
            p::RedirectMode::Follow,
            p::ReferrerPolicy::Default,
        )
    }

    fn client() -> rsm_net::Client {
        let c = rsm_net::Client::new(rsm_net::Config {
            response_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(10),
            ..rsm_net::Config::default()
        })
        .unwrap();
        c.allow_http("127.0.0.1");
        c.allow_http("localhost");
        c
    }

    /// En `no-cors` solo salen las cabeceras no-CORS-safelisted y los metodos GET, HEAD y POST;
    /// `Range` no la pone nunca el renderer.
    #[test]
    fn no_cors_requests_only_carry_safelisted_headers() {
        let (port, seen) = recording_server("text/javascript", b"var a = 1;");
        let doc = local_doc(port);
        let url = format!("http://localhost:{port}/s.js");
        let hs = [
            ("X-Requested-With", "XMLHttpRequest"),
            ("Range", "bytes=0-10"),
            ("Accept", "text/plain"),
            ("Accept-Language", "es"),
            ("Content-Type", "application/json"),
            ("X-Propia", "1"),
        ];
        for method in ["PUT", "DELETE", "PATCH", "OPTIONS", "CONNECT"] {
            assert!(no_cors(&doc, &url, method, &hs).is_err(), "{method}");
        }
        let c = client();
        let req = no_cors(&doc, &url, "POST", &hs).unwrap();
        let _ = c.fetch(req).collect();
        let req = no_cors(&doc, &url, "GET", &[("Content-Type", "text/plain"), ("Range", "bytes=5-")]).unwrap();
        let _ = c.fetch(req).collect();
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(seen[0].starts_with("post /s.js"), "{}", seen[0]);
        for h in &seen {
            assert!(!h.contains("x-requested-with") && !h.contains("x-propia") && !h.contains("\r\nrange:"), "{h}");
            assert!(!h.contains("application/json"), "{h}");
        }
        assert!(seen[0].contains("\r\naccept: text/plain") && seen[0].contains("\r\naccept-language: es"), "{}", seen[0]);
        assert!(seen[1].contains("\r\ncontent-type: text/plain"), "{}", seen[1]);
        // En `cors` las demas siguen saliendo (el preflight las autoriza), salvo `Range`.
        let r = build_request(
            &doc,
            &url,
            "GET",
            &[("X-Propia".into(), "1".into()), ("Range".into(), "bytes=0-1".into())],
            None,
            p::Destination::Empty,
            p::RequestMode::Cors,
            p::Credentials::Omit,
            p::CacheMode::Default,
            p::RedirectMode::Follow,
            p::ReferrerPolicy::Default,
        )
        .unwrap();
        assert_eq!(r.headers.get("x-propia"), Some("1"));
        assert!(r.headers.get("range").is_none());
    }

    /// El renderer solo ve la clase de una respuesta opaca, no si es HTML o JSON.
    #[test]
    fn opaque_response_reveals_only_its_class() {
        for (ct, class) in [
            ("text/html; charset=utf-8", "application/octet-stream; charset=utf-8"),
            ("application/json", "application/octet-stream"),
            ("text/javascript; charset=gbk", "text/javascript; charset=gbk"),
            ("application/x-javascript", "text/javascript"),
            ("text/css", "text/css"),
            ("image/png", "image/*"),
            ("image/svg+xml", "image/svg+xml"),
            ("text/plain; charset=\"x\\\"; evil=1\"", "application/octet-stream"),
        ] {
            assert_eq!(opaque_content_class(ct), class, "{ct}");
        }
        let (port, _) = recording_server("application/json; charset=utf-8", b"{\"secreto\":1}");
        let doc = local_doc(port);
        let req = no_cors(&doc, &format!("http://localhost:{port}/d"), "GET", &[]).unwrap();
        let mut head = None;
        for ev in client().fetch(req) {
            if let Event::Head(h) = ev {
                head = Some(filter_head(&h));
            }
        }
        let (h, withheld) = head.expect("respuesta");
        assert_eq!(h.kind, p::ResponseKind::Opaque);
        assert!(withheld);
        assert_eq!(h.content_type, "application/octet-stream; charset=utf-8");
        assert!(h.headers.is_empty() && h.url.is_empty() && h.status == 0);
    }

    #[test]
    fn opaque_documents_withheld() {
        assert!(opaque_body_blocked("text/html; charset=utf-8"));
        assert!(opaque_body_blocked("application/ld+json"));
        assert!(!opaque_body_blocked("image/png"));
        assert!(!opaque_body_blocked("image/svg+xml"));
    }
}
