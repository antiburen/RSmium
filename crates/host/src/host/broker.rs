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
        if matches!(lower.as_str(), "cookie" | "cookie2" | "origin" | "referer" | "host" | "authorization")
            || lower.starts_with("sec-")
            || lower.starts_with("proxy-")
        {
            continue;
        }
        req.headers.append(n, v);
    }
    if let Some(b) = body {
        req.body = Body::from(b);
    }
    Ok(req)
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
        let head = p::ResponseHead { url: String::new(), status: 0, status_text: String::new(), content_type, headers: Vec::new(), kind, redirected: false };
        return (head, blocked);
    }
    (to_document_head(h), false)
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

/// Directiva de las cabeceras CSP que el navegador aplica por su cuenta a una peticion de una
/// pagina, segun su destino. Los scripts no: una politica con nonces o `'strict-dynamic'` admite
/// URL que el navegador no puede juzgar (sus listas las manda el renderer cuando valen).
pub(super) fn header_directive(d: p::Destination) -> Option<&'static [&'static str]> {
    match d {
        p::Destination::Empty => Some(&["connect-src", "default-src"]),
        _ => None,
    }
}

/// Listas de la CSP de una peticion: las de las cabeceras que conoce el navegador (segun su
/// destino) mas las que manda el renderer.
pub(super) fn csp_lists(headers: &[String], dest: p::Destination, from_renderer: Vec<Vec<String>>) -> Vec<Vec<String>> {
    let mut lists = header_directive(dest).map(|n| super::embed::source_lists(headers, n)).unwrap_or_default();
    lists.extend(from_renderer);
    lists
}

/// Comprobacion de las redirecciones de una peticion con `connect-src` (las listas de sus
/// cabeceras y las del renderer). Al negar deja en `blocked` solo el origen del destino.
pub fn csp_redirect_check(lists: Vec<Vec<String>>, own: Url, blocked: Arc<std::sync::Mutex<Option<String>>>) -> rsm_net::RedirectCheck {
    rsm_net::RedirectCheck(Arc::new(move |u: &Url| {
        let ok = rsm_webapi::csp_redirect_allowed(&lists, u, &own);
        if !ok && let Ok(mut b) = blocked.lock() {
            *b = Some(u.origin().serialize());
        }
        ok
    }))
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
/// `csp`: donde la comprobacion de las redirecciones deja el origen que nego, para avisar al
/// renderer (`NetBlocked`) antes del `NetEnd`.
pub fn pump(fetch: Fetch, chan: Arc<AsyncChannel>, page: p::PageId, request: p::RequestId, csp: Option<Arc<std::sync::Mutex<Option<String>>>>) {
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
                if matches!(e, rsm_net::NetError::Blocked(rsm_net::BlockReason::Csp))
                    && let Some(blocked) = csp.as_ref().and_then(|c| c.lock().ok()?.take())
                {
                    send(&chan, &p::ToRenderer::NetBlocked { page, request, blocked }, &mut deadline);
                }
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

    /// El navegador compara la CSP como el renderer (CSP3): `'self'` admite la subida de http a
    /// https del mismo servidor, y `*` y `https://*` lo mismo que en el renderer. Las cabeceras
    /// solo cuentan para el destino que les toca, y las listas del renderer siempre se suman.
    #[test]
    fn csp_lists_match_like_the_renderer() {
        let own = Url::parse("http://a.test/p").unwrap();
        let u = |s: &str| Url::parse(s).unwrap();
        let headers = vec!["connect-src 'self'".to_string()];
        let lists = csp_lists(&headers, p::Destination::Empty, Vec::new());
        assert!(rsm_webapi::csp_redirect_allowed(&lists, &u("https://a.test/otra"), &own), "subida a https del mismo servidor");
        assert!(rsm_webapi::csp_redirect_allowed(&lists, &u("http://a.test/x"), &own));
        assert!(!rsm_webapi::csp_redirect_allowed(&lists, &u("https://b.test/"), &own));
        let star = vec![vec!["*".to_string()]];
        assert!(rsm_webapi::csp_redirect_allowed(&star, &u("https://b.test/"), &own));
        let https_any = vec![vec!["https://*".to_string()]];
        assert!(rsm_webapi::csp_redirect_allowed(&https_any, &u("https://b.c.test/"), &own));
        assert!(!rsm_webapi::csp_redirect_allowed(&https_any, &u("http://b.test/"), &own));
        // Una imagen no se juzga con `connect-src` de las cabeceras (aun); lo del renderer, si.
        assert!(csp_lists(&headers, p::Destination::Image, Vec::new()).is_empty());
        let r = vec![vec!["https://ok.test".to_string()]];
        assert_eq!(csp_lists(&headers, p::Destination::Script, r.clone()), r);
        // Una lista vacia lo niega todo (mas politicas de las que caben en el mensaje).
        assert!(!rsm_webapi::csp_redirect_allowed(&[Vec::new()], &u("http://a.test/x"), &own));
    }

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

    #[test]
    fn opaque_documents_withheld() {
        assert!(opaque_body_blocked("text/html; charset=utf-8"));
        assert!(opaque_body_blocked("application/ld+json"));
        assert!(!opaque_body_blocked("image/png"));
        assert!(!opaque_body_blocked("image/svg+xml"));
    }
}
