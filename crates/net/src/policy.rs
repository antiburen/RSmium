//! Politicas de Fetch: Referrer-Policy, contenido mixto, CORS, CORP, `nosniff`, puertos
//! vetados y cabeceras de metadatos.

use crate::error::BlockReason;
use crate::headers::Headers;
use crate::request::{CredentialsMode, Destination, Method, Mode, ReferrerPolicy};
use rsm_url::{Origin, Site, Url};

/// Version mayor de Chrome que se anuncia (la misma que ve `navigator`: [`rsm_url::ua`]).
pub use rsm_url::ua::CHROME_MAJOR;

/// User-Agent reducido de Chrome: sin version real del sistema ni datos de la maquina. Es el
/// mismo que da `navigator.userAgent` ([`rsm_url::ua::USER_AGENT`]).
pub fn default_user_agent() -> String {
    rsm_url::ua::USER_AGENT.to_string()
}

/// Longitud maxima del Referer completo; por encima se envia solo el origen (como Chromium).
const MAX_REFERRER: usize = 4096;
/// Plazo maximo de la cache de preflight (Chromium usa 2 horas).
pub const MAX_PREFLIGHT_AGE: i64 = 7200;
/// Plazo por defecto de la cache de preflight.
pub const DEFAULT_PREFLIGHT_AGE: i64 = 5;

/// Puertos vetados por Fetch.
const BAD_PORTS: &[u16] = &[
    0, 1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102, 103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135,
    137, 139, 143, 161, 179, 389, 427, 465, 512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990, 993, 995, 1719, 1720,
    1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668, 6669, 6679, 6697, 10080,
];

pub fn is_bad_port(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "ws" | "wss") && url.port().is_some_and(|p| BAD_PORTS.contains(&p))
}

/// URL potencialmente confiable (contexto seguro).
pub fn is_trustworthy(url: &Url) -> bool {
    matches!(url.scheme(), "about" | "data") || url.origin().is_potentially_trustworthy()
}

/// Valor del Referer segun la politica (Referrer Policy, seccion 8.3).
pub fn compute_referrer(referrer: Option<&Url>, target: &Url, policy: Option<ReferrerPolicy>) -> Option<String> {
    let r = referrer?;
    if !matches!(r.scheme(), "http" | "https") {
        return None;
    }
    let mut full = r.clone();
    full.strip_credentials();
    full.set_fragment(None);
    let origin_only = {
        let o = r.origin();
        if o.is_opaque() {
            return None;
        }
        format!("{}/", o.serialize())
    };
    let mut full_s = full.as_str().to_string();
    if full_s.len() > MAX_REFERRER {
        full_s = origin_only.clone();
    }
    let same_origin = r.origin().same_origin(&target.origin());
    let downgrade = is_trustworthy(r) && !is_trustworthy(target);
    let policy = policy.unwrap_or(ReferrerPolicy::StrictOriginWhenCrossOrigin);
    match policy {
        ReferrerPolicy::NoReferrer => None,
        ReferrerPolicy::Origin => Some(origin_only),
        ReferrerPolicy::UnsafeUrl => Some(full_s),
        ReferrerPolicy::StrictOrigin => (!downgrade).then_some(origin_only),
        ReferrerPolicy::NoReferrerWhenDowngrade => (!downgrade).then_some(full_s),
        ReferrerPolicy::SameOrigin => same_origin.then_some(full_s),
        ReferrerPolicy::OriginWhenCrossOrigin => Some(if same_origin { full_s } else { origin_only }),
        ReferrerPolicy::StrictOriginWhenCrossOrigin => {
            if same_origin {
                Some(full_s)
            } else if downgrade {
                None
            } else {
                Some(origin_only)
            }
        }
    }
}

/// Contenido mixto: recurso no confiable pedido desde un contexto seguro (salvo la navegacion
/// de nivel superior, que cambia de contexto).
pub fn is_mixed_content(initiator: Option<&Origin>, destination: Destination, target: &Url) -> bool {
    if destination == Destination::Document {
        return false;
    }
    match initiator {
        Some(o) => o.is_potentially_trustworthy() && !is_trustworthy(target),
        None => false,
    }
}

/// `Sec-Fetch-Site` entre el iniciador y la URL.
pub fn fetch_site(initiator: Option<&Origin>, url: &Url) -> &'static str {
    match initiator {
        None => "none",
        Some(o) if o.same_origin(&url.origin()) => "same-origin",
        Some(o) if o.same_site(&url.origin()) => "same-site",
        Some(_) => "cross-site",
    }
}

/// Combina el valor acumulado a lo largo de redirecciones (el peor gana).
pub fn worse_site(a: &'static str, b: &'static str) -> &'static str {
    let rank = |s: &str| match s {
        "none" => 0,
        "same-origin" => 1,
        "same-site" => 2,
        _ => 3,
    };
    if rank(b) > rank(a) { b } else { a }
}

pub fn mode_str(m: Mode) -> &'static str {
    match m {
        Mode::Navigate => "navigate",
        Mode::SameOrigin => "same-origin",
        Mode::NoCors => "no-cors",
        Mode::Cors => "cors",
    }
}

/// `Accept` por defecto, el de Chrome: AVIF, WebP y APNG se decodifican, asi que se anuncian
/// (los servidores eligen formato con esta cabecera).
pub fn default_accept(d: Destination) -> &'static str {
    match d {
        Destination::Document | Destination::Iframe => {
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7"
        }
        Destination::Image => "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        Destination::Style => "text/css,*/*;q=0.1",
        _ => "*/*",
    }
}

/// Esencia del tipo MIME (`text/html; charset=x` -> `text/html`), en minusculas.
pub fn mime_essence(content_type: Option<&str>) -> Option<String> {
    let ct = content_type?;
    let ess = ct.split(';').next()?.trim().to_ascii_lowercase();
    if ess.is_empty() || !ess.contains('/') { None } else { Some(ess) }
}

pub fn is_javascript_mime(m: &str) -> bool {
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

fn has_nosniff(h: &Headers) -> bool {
    h.get_list("x-content-type-options").first().is_some_and(|v| v.eq_ignore_ascii_case("nosniff"))
}

/// Bloqueo por tipo MIME (Fetch 4.3 "should response be blocked due to MIME type" + nosniff).
pub fn check_mime(destination: Destination, headers: &Headers) -> Result<(), BlockReason> {
    let mime = mime_essence(headers.get("content-type"));
    if destination.is_script_like()
        && let Some(m) = &mime
        && (m.starts_with("audio/") || m.starts_with("image/") || m.starts_with("video/") || m == "text/csv")
    {
        return Err(BlockReason::Nosniff);
    }
    if !has_nosniff(headers) {
        return Ok(());
    }
    match destination {
        d if d.is_script_like() => match &mime {
            Some(m) if is_javascript_mime(m) => Ok(()),
            _ => Err(BlockReason::Nosniff),
        },
        Destination::Style => match mime.as_deref() {
            Some("text/css") => Ok(()),
            _ => Err(BlockReason::Nosniff),
        },
        _ => Ok(()),
    }
}

/// Cross-Origin-Resource-Policy para respuestas `no-cors` (Fetch 3.5).
pub fn check_corp(initiator: Option<&Origin>, mode: Mode, response_url: &Url, headers: &Headers) -> Result<(), BlockReason> {
    if mode != Mode::NoCors {
        return Ok(());
    }
    let Some(init) = initiator else { return Ok(()) };
    let target = response_url.origin();
    if init.same_origin(&target) {
        return Ok(());
    }
    match headers.get("cross-origin-resource-policy").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("same-origin") => Err(BlockReason::Corp),
        Some("same-site") => {
            // Un iniciador seguro no acepta una respuesta insegura aunque sea del mismo sitio.
            if !Site::from_origin(init).eq(&Site::from_origin(&target)) || (init.is_potentially_trustworthy() && !is_trustworthy(response_url)) {
                Err(BlockReason::Corp)
            } else {
                Ok(())
            }
        }
        _ => Ok(()),
    }
}

/// Comprobacion CORS de una respuesta (Fetch 4.9).
pub fn cors_check(request_origin: &str, credentials: CredentialsMode, headers: &Headers) -> Result<(), BlockReason> {
    let acao: Vec<&str> = headers.get_all("access-control-allow-origin").collect();
    if acao.len() != 1 {
        return Err(BlockReason::Cors("Access-Control-Allow-Origin ausente o repetida".into()));
    }
    let v = acao[0].trim();
    if credentials != CredentialsMode::Include && v == "*" {
        return Ok(());
    }
    if v != request_origin {
        return Err(BlockReason::Cors(format!("origen no permitido: {v}")));
    }
    if credentials != CredentialsMode::Include {
        return Ok(());
    }
    if headers.get("access-control-allow-credentials").map(str::trim) != Some("true") {
        return Err(BlockReason::Cors("faltan credenciales permitidas".into()));
    }
    Ok(())
}

/// Cabecera de peticion "CORS-safelisted" (Fetch 2.2.2).
pub fn is_cors_safelisted_header(name: &str, value: &str) -> bool {
    if value.len() > 128 {
        return false;
    }
    let unsafe_byte = |c: char| (c < ' ' && c != '\t') || matches!(c, '"' | '(' | ')' | ':' | '<' | '>' | '?' | '@' | '[' | '\\' | ']' | '{' | '}' | '\x7f');
    match name.to_ascii_lowercase().as_str() {
        "accept" => !value.chars().any(unsafe_byte),
        "accept-language" | "content-language" => value.chars().all(|c| c.is_ascii_alphanumeric() || " *,-.;=".contains(c)),
        "content-type" => {
            if value.chars().any(unsafe_byte) {
                return false;
            }
            matches!(mime_essence(Some(value)).as_deref(), Some("application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"))
        }
        "range" => {
            let Some(r) = value.strip_prefix("bytes=") else { return false };
            let Some((a, b)) = r.split_once('-') else { return false };
            !a.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) && b.bytes().all(|c| c.is_ascii_digit())
        }
        _ => false,
    }
}

/// Nombres de cabeceras que obligan a un preflight, ordenados y en minusculas.
pub fn unsafe_request_headers(h: &Headers) -> Vec<String> {
    let mut total = 0usize;
    let mut out: Vec<String> = Vec::new();
    for (n, v) in h.iter() {
        if is_cors_safelisted_header(n, v) {
            total += v.len();
        } else if !out.iter().any(|x| x == n) {
            out.push(n.to_string());
        }
    }
    if total > 1024 {
        for (n, _) in h.iter() {
            if !out.iter().any(|x| x == n) {
                out.push(n.to_string());
            }
        }
    }
    out.sort();
    out
}

pub fn needs_preflight(method: &Method, h: &Headers) -> bool {
    !method.is_cors_safelisted() || !unsafe_request_headers(h).is_empty()
}

/// Comprueba la respuesta del preflight. Devuelve el plazo de cache en segundos.
pub fn check_preflight(
    request_origin: &str,
    credentials: CredentialsMode,
    method: &Method,
    unsafe_headers: &[String],
    status: u16,
    headers: &Headers,
) -> Result<i64, BlockReason> {
    if !(200..300).contains(&status) {
        return Err(BlockReason::Cors(format!("preflight con estado {status}")));
    }
    cors_check(request_origin, credentials, headers)?;
    let methods = headers.get_list("access-control-allow-methods");
    let any_method = methods.iter().any(|m| m == "*") && credentials != CredentialsMode::Include;
    if !method.is_cors_safelisted() && !any_method && !methods.iter().any(|m| m == method.as_str()) {
        return Err(BlockReason::Cors(format!("metodo {} no permitido", method.as_str())));
    }
    let allowed: Vec<String> = headers.get_list("access-control-allow-headers").into_iter().map(|h| h.to_ascii_lowercase()).collect();
    let any_header = allowed.iter().any(|h| h == "*") && credentials != CredentialsMode::Include;
    for h in unsafe_headers {
        let ok = allowed.iter().any(|a| a == h) || (any_header && h != "authorization");
        if !ok {
            return Err(BlockReason::Cors(format!("cabecera {h} no permitida")));
        }
    }
    let age = headers.get("access-control-max-age").and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(DEFAULT_PREFLIGHT_AGE).clamp(0, MAX_PREFLIGHT_AGE);
    Ok(age)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn referrer_policies() {
        let r = u("https://user:pw@a.com/path?q#frag");
        let same = u("https://a.com/other");
        let cross = u("https://b.com/");
        let down = u("http://b.com/");
        assert_eq!(compute_referrer(Some(&r), &same, None).as_deref(), Some("https://a.com/path?q"));
        assert_eq!(compute_referrer(Some(&r), &cross, None).as_deref(), Some("https://a.com/"));
        assert_eq!(compute_referrer(Some(&r), &down, None), None);
        assert_eq!(compute_referrer(Some(&r), &down, Some(ReferrerPolicy::UnsafeUrl)).as_deref(), Some("https://a.com/path?q"));
        assert_eq!(compute_referrer(Some(&r), &cross, Some(ReferrerPolicy::NoReferrer)), None);
        assert_eq!(compute_referrer(Some(&r), &cross, Some(ReferrerPolicy::SameOrigin)), None);
        assert_eq!(compute_referrer(Some(&u("data:text/html,x")), &cross, None), None);
        let long = u(&format!("https://a.com/{}", "x".repeat(5000)));
        assert_eq!(compute_referrer(Some(&long), &same, None).as_deref(), Some("https://a.com/"));
    }

    #[test]
    fn mixed_content() {
        let secure = u("https://a.com/").origin();
        assert!(is_mixed_content(Some(&secure), Destination::Image, &u("http://b.com/x.png")));
        assert!(is_mixed_content(Some(&secure), Destination::Iframe, &u("http://b.com/")));
        assert!(!is_mixed_content(Some(&secure), Destination::Document, &u("http://b.com/")));
        assert!(!is_mixed_content(Some(&secure), Destination::Image, &u("http://localhost/x.png")));
        assert!(!is_mixed_content(Some(&u("http://a.com/").origin()), Destination::Image, &u("http://b.com/")));
    }

    #[test]
    fn bad_ports() {
        assert!(is_bad_port(&u("http://a.com:25/")));
        assert!(!is_bad_port(&u("http://a.com:8080/")));
        assert!(!is_bad_port(&u("http://a.com/")));
    }

    fn h(pairs: &[(&str, &str)]) -> Headers {
        let mut x = Headers::new();
        for (n, v) in pairs {
            x.append(n, v);
        }
        x
    }

    #[test]
    fn cors() {
        let o = "https://a.com";
        assert!(cors_check(o, CredentialsMode::SameOrigin, &h(&[("access-control-allow-origin", "*")])).is_ok());
        assert!(cors_check(o, CredentialsMode::Include, &h(&[("access-control-allow-origin", "*")])).is_err());
        assert!(cors_check(o, CredentialsMode::Include, &h(&[("access-control-allow-origin", o)])).is_err());
        assert!(cors_check(o, CredentialsMode::Include, &h(&[("access-control-allow-origin", o), ("access-control-allow-credentials", "true")])).is_ok());
        assert!(cors_check(o, CredentialsMode::Omit, &h(&[])).is_err());
        assert!(cors_check(o, CredentialsMode::Omit, &h(&[("access-control-allow-origin", "*"), ("access-control-allow-origin", "*")])).is_err());
    }

    #[test]
    fn preflight() {
        let req = h(&[("content-type", "application/json"), ("x-a", "1"), ("accept", "*/*")]);
        assert_eq!(unsafe_request_headers(&req), vec!["content-type".to_string(), "x-a".to_string()]);
        assert!(needs_preflight(&Method::Get, &req));
        assert!(!needs_preflight(&Method::Post, &h(&[("content-type", "text/plain;charset=utf-8")])));
        assert!(needs_preflight(&Method::Put, &Headers::new()));
        assert!(needs_preflight(&Method::Get, &h(&[("authorization", "Bearer t")])));
        let o = "https://a.com";
        let resp = h(&[
            ("access-control-allow-origin", o),
            ("access-control-allow-methods", "PUT, DELETE"),
            ("access-control-allow-headers", "Content-Type, X-A"),
            ("access-control-max-age", "999999"),
        ]);
        let hs = vec!["content-type".to_string(), "x-a".to_string()];
        assert_eq!(check_preflight(o, CredentialsMode::SameOrigin, &Method::Put, &hs, 204, &resp), Ok(MAX_PREFLIGHT_AGE));
        assert!(check_preflight(o, CredentialsMode::SameOrigin, &Method::Patch, &hs, 204, &resp).is_err());
        assert!(check_preflight(o, CredentialsMode::SameOrigin, &Method::Put, &["x-b".into()], 204, &resp).is_err());
        assert!(check_preflight(o, CredentialsMode::SameOrigin, &Method::Put, &hs, 500, &resp).is_err());
    }

    #[test]
    fn mime_and_corp() {
        let js = h(&[("content-type", "text/javascript"), ("x-content-type-options", "nosniff")]);
        let html = h(&[("content-type", "text/html"), ("x-content-type-options", "nosniff")]);
        assert!(check_mime(Destination::Script, &js).is_ok());
        assert!(check_mime(Destination::Script, &html).is_err());
        assert!(check_mime(Destination::Style, &html).is_err());
        assert!(check_mime(Destination::Image, &html).is_ok());
        assert!(check_mime(Destination::Script, &h(&[("content-type", "image/png")])).is_err());
        let a = u("https://a.com/").origin();
        let corp = h(&[("cross-origin-resource-policy", "same-origin")]);
        assert!(check_corp(Some(&a), Mode::NoCors, &u("https://b.com/x"), &corp).is_err());
        assert!(check_corp(Some(&a), Mode::NoCors, &u("https://a.com/x"), &corp).is_ok());
        let ss = h(&[("cross-origin-resource-policy", "same-site")]);
        assert!(check_corp(Some(&a), Mode::NoCors, &u("https://cdn.a.com/x"), &ss).is_ok());
        assert!(check_corp(Some(&a), Mode::NoCors, &u("http://cdn.a.com/x"), &ss).is_err());
        assert!(check_corp(Some(&a), Mode::Cors, &u("https://b.com/x"), &corp).is_ok());
    }

    /// Se anuncia lo que se decodifica, en el orden de Chrome: los servidores eligen AVIF o WebP
    /// con esta cabecera.
    #[test]
    fn accept_announces_decoded_formats() {
        // Las cadenas exactas de Chrome por destino.
        let nav = "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7";
        assert_eq!(default_accept(Destination::Document), nav);
        assert_eq!(default_accept(Destination::Iframe), nav);
        assert_eq!(default_accept(Destination::Image), "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8");
        assert_eq!(default_accept(Destination::Style), "text/css,*/*;q=0.1");
        for d in [Destination::Script, Destination::Font, Destination::Media, Destination::Worker, Destination::Manifest, Destination::Empty] {
            assert_eq!(default_accept(d), "*/*", "{d:?}");
        }
    }

    #[test]
    fn sec_fetch_site() {
        let a = u("https://www.a.com/").origin();
        assert_eq!(fetch_site(None, &u("https://a.com/")), "none");
        assert_eq!(fetch_site(Some(&a), &u("https://www.a.com/x")), "same-origin");
        assert_eq!(fetch_site(Some(&a), &u("https://cdn.a.com/x")), "same-site");
        assert_eq!(fetch_site(Some(&a), &u("https://b.com/x")), "cross-site");
        assert_eq!(worse_site("same-origin", "cross-site"), "cross-site");
    }
}
