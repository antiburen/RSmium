//! Quien puede mostrar a quien dentro de un marco. Lo decide el navegador con las cabeceras
//! que el mismo recibio y con los origenes del arbol de marcos que solo el conoce: un renderer
//! no participa, asi que no puede saltarselo.
//!
//! - `X-Frame-Options` y la directiva `frame-ancestors` de `Content-Security-Policy` del
//!   documento que se va a incrustar ([`embedding_allowed`]). Si hay `frame-ancestors`, manda
//!   ella y `X-Frame-Options` se ignora, como en el estandar.
//! - `frame-src` (o `child-src`, o `default-src`) de la `Content-Security-Policy` del
//!   documento que incrusta ([`frame_src_allowed`]). Solo cuentan las cabeceras, y
//!   la politica que hereda un documento `about:srcdoc` o `data:`.
//! - `object-src` (o `default-src`) para un PDF en un marco, que muestra el visor como un
//!   complemento ([`object_src_allowed`]).
//!
//! No soportado: `frame-src` en un `<meta>`, la directiva `sandbox`, `report-uri`/`report-to`, `Content-Security-Policy-Report-Only` y
//! `ALLOW-FROM` de `X-Frame-Options` (obsoleto: se ignora, como en Chrome).

use rsm_url::{Origin, Url};

/// Directivas y fuentes que se leen de una cabecera; el resto se ignora.
const MAX_DIRECTIVES: usize = 64;
const MAX_SOURCES: usize = 128;

/// Fuentes de la directiva `name` en una politica (una cabecera puede traer varias separadas
/// por comas). `None` si la politica no la declara.
fn directive<'a>(policy: &'a str, name: &str) -> Option<Vec<&'a str>> {
    for d in policy.split(';').take(MAX_DIRECTIVES) {
        let mut parts = d.split_ascii_whitespace();
        if parts.next().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Some(parts.take(MAX_SOURCES).collect());
        }
    }
    None
}

fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        _ => None,
    }
}

/// Una fuente de CSP admite `url`. `own` es el origen del documento que declara la politica.
fn source_matches(source: &str, url: &Url, own: &Url) -> bool {
    let s = source.trim();
    if s.eq_ignore_ascii_case("'none'") || s.is_empty() {
        return false;
    }
    if s.eq_ignore_ascii_case("'self'") {
        return url.origin().same_origin(&own.origin());
    }
    if s.starts_with('\'') {
        // Palabras clave que no son fuentes de marcos ('unsafe-inline', hashes...).
        return false;
    }
    let network = matches!(url.scheme(), "http" | "https");
    if s == "*" {
        return network;
    }
    // Solo esquema: `https:`, `data:`.
    if let Some(scheme) = s.strip_suffix(':').filter(|x| !x.contains(['/', '.', ':'])) {
        return url.scheme().eq_ignore_ascii_case(scheme) || (scheme.eq_ignore_ascii_case("http") && url.scheme() == "https");
    }
    if !network {
        return false;
    }
    let (scheme, rest) = match s.split_once("://") {
        Some((a, b)) => (Some(a.to_ascii_lowercase()), b),
        None => (None, s),
    };
    match scheme.as_deref() {
        Some(sc) if sc == url.scheme() || (sc == "http" && url.scheme() == "https") => {}
        Some(_) => return false,
        // Sin esquema vale el del documento, y `https` desde uno `http`.
        None if url.scheme() == own.scheme() || url.scheme() == "https" => {}
        None => return false,
    }
    let authority = rest.split('/').next().unwrap_or("");
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p == "*" || (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) => (h, Some(p)),
        _ => (authority, None),
    };
    let Some(target) = url.host_str().map(|h| h.to_ascii_lowercase()) else { return false };
    let host = host.to_ascii_lowercase();
    let host_ok = match host.strip_prefix("*.") {
        Some(suffix) => target.len() > suffix.len() + 1 && target.ends_with(suffix) && target.as_bytes()[target.len() - suffix.len() - 1] == b'.',
        None if host == "*" => true,
        None => host == target,
    };
    if !host_ok {
        return false;
    }
    let target_port = url.port().or_else(|| default_port(url.scheme()));
    match port {
        Some("*") => true,
        Some(p) => p.parse::<u16>().ok() == target_port,
        None => target_port == default_port(url.scheme()),
    }
}

/// URL con la que se compara un ancestro: solo importan su esquema, servidor y puerto.
fn origin_url(o: &Origin) -> Option<Url> {
    if o.is_opaque() { None } else { Url::parse(&o.serialize()).ok() }
}

/// Las cabeceras del documento `url` permiten que lo muestren sus `ancestors` (del padre
/// directo al de nivel superior). Devuelve el motivo si no.
pub fn embedding_allowed(headers: &[(&str, &str)], url: &Url, ancestors: &[Origin]) -> Result<(), &'static str> {
    let named = |name: &'static str| headers.iter().filter(move |h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1);
    let mut declared = false;
    for header in named("content-security-policy") {
        for policy in header.split(',') {
            let Some(sources) = directive(policy, "frame-ancestors") else { continue };
            declared = true;
            for a in ancestors {
                // Un ancestro de origen opaco solo lo admite `*`.
                let ok = match origin_url(a) {
                    Some(au) => sources.iter().any(|s| source_matches(s, &au, url)),
                    None => sources.contains(&"*"),
                };
                if !ok {
                    return Err("frame-ancestors");
                }
            }
        }
    }
    if declared {
        return Ok(());
    }
    let mut deny = false;
    let mut same = false;
    for v in named("x-frame-options").flat_map(|v| v.split(',')) {
        match v.trim().to_ascii_lowercase().as_str() {
            "deny" => deny = true,
            "sameorigin" => same = true,
            _ => {}
        }
    }
    let own = url.origin();
    if deny || (same && !ancestors.iter().all(|a| a.same_origin(&own))) {
        return Err("X-Frame-Options");
    }
    Ok(())
}

/// La politica (cabeceras `Content-Security-Policy`) del documento `own` le permite cargar
/// `target` en un marco.
pub fn frame_src_allowed(policies: &[String], own: &Url, target: &Url) -> bool {
    for header in policies {
        for policy in header.split(',') {
            let sources = ["frame-src", "child-src", "default-src"].iter().find_map(|d| directive(policy, d));
            if let Some(sources) = sources
                && !sources.iter().any(|s| source_matches(s, target, own))
            {
                return false;
            }
        }
    }
    true
}

/// `object-src` (o `default-src`) de las politicas del documento que incrusta admite mostrar
/// `target` con el visor de PDF. Como en Chrome, el visor es un complemento: un PDF en un marco
/// (`<embed>`, `<object>` o `<iframe>`) cumple tambien esta directiva.
pub fn object_src_allowed(policies: &[String], own: &Url, target: &Url) -> bool {
    for header in policies {
        for policy in header.split(',') {
            let sources = ["object-src", "default-src"].iter().find_map(|d| directive(policy, d));
            if let Some(sources) = sources
                && !sources.iter().any(|s| source_matches(s, target, own))
            {
                return false;
            }
        }
    }
    true
}

/// El atributo `allow` de un marco (y `allowfullscreen`, con `legacy`) deja `feature` al documento
/// de origen `child` que hay dentro. Vale para las funciones que por defecto son `self`
/// (Permissions Policy): lo que `allow` diga de la funcion; si no la nombra, `allowfullscreen` la
/// deja a cualquiera y, sin el, solo al mismo origen que quien lo contiene. `src` es la URL que
/// pidio el elemento (`None`: `srcdoc` o ninguna) y `parent`, el origen de quien lo contiene.
pub fn frame_allows(feature: &str, allow: &str, legacy: bool, parent: &Origin, src: Option<&Url>, child: &Origin) -> bool {
    let declared = allow.split(';').take(64).find_map(|policy| {
        let mut words = policy.split_ascii_whitespace();
        words.next().filter(|name| name.eq_ignore_ascii_case(feature)).map(|_| words.take(64).collect::<Vec<_>>())
    });
    let same = |a: &Origin| !a.is_opaque() && !child.is_opaque() && a.serialize() == child.serialize();
    // `'src'`: el origen de lo que pide el elemento. Un marco aislado tiene un origen opaco que la
    // politica si nombra.
    let from_src = || match src {
        Some(u) if matches!(u.scheme(), "http" | "https") => child.is_opaque() || same(&u.origin()),
        Some(_) => true,
        None => child.is_opaque() || same(parent),
    };
    match declared {
        Some(list) if list.is_empty() => from_src(),
        Some(list) => list.iter().any(|item| match *item {
            "*" => true,
            "'self'" => same(parent),
            "'src'" => from_src(),
            "'none'" => false,
            origin => Url::parse(origin).is_ok_and(|u| same(&u.origin())),
        }),
        None => legacy || same(parent),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }
    fn o(s: &str) -> Origin {
        u(s).origin()
    }
    fn allowed(headers: &[(&str, &str)], url: &str, ancestors: &[&str]) -> bool {
        let a: Vec<Origin> = ancestors.iter().map(|x| o(x)).collect();
        embedding_allowed(headers, &u(url), &a).is_ok()
    }

    #[test]
    fn frame_allow_attribute() {
        let parent = o("https://a.example");
        let allows = |allow: &str, legacy: bool, src: &str, child: &str| frame_allows("fullscreen", allow, legacy, &parent, Some(&u(src)), &o(child));
        let (own, other) = ("https://a.example/v", "https://v.example/v");
        // Sin nada, solo el mismo origen.
        assert!(allows("", false, own, "https://a.example"));
        assert!(!allows("", false, other, "https://v.example"));
        assert!(!allows("autoplay; camera *", false, other, "https://v.example"));
        // `allowfullscreen` y `allow="fullscreen"`; lo segundo solo para el origen de `src`.
        assert!(allows("", true, other, "https://v.example"));
        assert!(allows("autoplay; fullscreen", false, other, "https://v.example"));
        assert!(!allows("fullscreen", false, other, "https://otro.example"));
        assert!(allows("fullscreen *", false, other, "https://otro.example"));
        assert!(allows("Fullscreen https://v.example", false, other, "https://v.example"));
        assert!(!allows("fullscreen 'self'", false, other, "https://v.example"));
        // `allow` manda sobre `allowfullscreen`.
        assert!(!allows("fullscreen 'none'", true, own, "https://a.example"));
        assert!(!allows("fullscreen https://otro.example", true, other, "https://v.example"));
        // Aislado (origen opaco): solo si `allow` la nombra.
        let opaque = Origin::new_opaque();
        assert!(!frame_allows("fullscreen", "", false, &parent, Some(&u(own)), &opaque));
        assert!(frame_allows("fullscreen", "fullscreen", false, &parent, Some(&u(own)), &opaque));
        // `srcdoc` es del origen de quien lo escribe.
        assert!(frame_allows("fullscreen", "", false, &parent, None, &parent));
    }

    #[test]
    fn x_frame_options() {
        let page = "https://banco.example/pago";
        assert!(allowed(&[], page, &["https://otro.example"]));
        assert!(!allowed(&[("X-Frame-Options", "DENY")], page, &["https://banco.example"]));
        assert!(allowed(&[("x-frame-options", "SAMEORIGIN")], page, &["https://banco.example"]));
        assert!(!allowed(&[("x-frame-options", "sameorigin")], page, &["https://otro.example"]));
        // Todos los ancestros cuentan, no solo el padre: un marco propio dentro de una pagina ajena.
        assert!(!allowed(&[("x-frame-options", "SAMEORIGIN")], page, &["https://banco.example", "https://otro.example"]));
        // Mismo sitio no es mismo origen.
        assert!(!allowed(&[("x-frame-options", "SAMEORIGIN")], page, &["https://www.banco.example"]));
        assert!(!allowed(&[("x-frame-options", "SAMEORIGIN")], page, &["http://banco.example"]));
        // Valores repetidos o en lista: gana el mas estricto; lo desconocido se ignora.
        assert!(!allowed(&[("x-frame-options", "SAMEORIGIN, DENY")], page, &["https://banco.example"]));
        assert!(!allowed(&[("x-frame-options", "SAMEORIGIN"), ("x-frame-options", "DENY")], page, &["https://banco.example"]));
        assert!(allowed(&[("x-frame-options", "ALLOW-FROM https://otro.example")], page, &["https://mas.example"]));
        assert!(allowed(&[("x-frame-options", "bobadas")], page, &["https://otro.example"]));
    }

    #[test]
    fn frame_ancestors() {
        let page = "https://widget.example/caja";
        let csp = |v: &'static str| [("Content-Security-Policy", v)];
        assert!(!allowed(&csp("frame-ancestors 'none'"), page, &["https://widget.example"]));
        assert!(allowed(&csp("default-src 'none'; frame-ancestors 'self'"), page, &["https://widget.example"]));
        assert!(!allowed(&csp("frame-ancestors 'self'"), page, &["https://cliente.example"]));
        assert!(allowed(&csp("frame-ancestors https://cliente.example"), page, &["https://cliente.example"]));
        assert!(!allowed(&csp("frame-ancestors https://cliente.example"), page, &["https://cliente.example", "https://malo.example"]));
        assert!(allowed(&csp("frame-ancestors https://*.cliente.example"), page, &["https://tienda.cliente.example"]));
        assert!(!allowed(&csp("frame-ancestors https://*.cliente.example"), page, &["https://cliente.example"]));
        assert!(!allowed(&csp("frame-ancestors https://*.cliente.example"), page, &["https://malocliente.example"]));
        assert!(!allowed(&csp("frame-ancestors https://cliente.example"), page, &["http://cliente.example"]));
        assert!(allowed(&csp("frame-ancestors https://cliente.example:8443"), page, &["https://cliente.example:8443"]));
        assert!(!allowed(&csp("frame-ancestors https://cliente.example"), page, &["https://cliente.example:8443"]));
        assert!(allowed(&csp("frame-ancestors https:"), page, &["https://x.example"]));
        assert!(allowed(&csp("frame-ancestors *"), page, &["https://x.example"]));
        // Con `frame-ancestors`, `X-Frame-Options` no cuenta.
        assert!(allowed(&[("x-frame-options", "DENY"), ("content-security-policy", "frame-ancestors *")], page, &["https://x.example"]));
        // Varias politicas: deben permitirlo todas.
        assert!(!allowed(
            &[("content-security-policy", "frame-ancestors *"), ("content-security-policy", "frame-ancestors 'none'")],
            page,
            &["https://x.example"]
        ));
        assert!(!allowed(&csp("frame-ancestors *, frame-ancestors 'self'"), page, &["https://x.example"]));
        // Un ancestro de origen opaco (aislado) solo pasa con `*`.
        let opaque = [Origin::new_opaque()];
        assert!(embedding_allowed(&csp("frame-ancestors 'self' https:"), &u(page), &opaque).is_err());
        assert!(embedding_allowed(&csp("frame-ancestors *"), &u(page), &opaque).is_ok());
    }

    #[test]
    fn frame_src() {
        let own = u("https://tienda.example/carro");
        let p = |v: &str| vec![v.to_string()];
        assert!(frame_src_allowed(&[], &own, &u("https://pagos.example/")));
        assert!(frame_src_allowed(&p("frame-src https://pagos.example"), &own, &u("https://pagos.example/caja?x=1")));
        assert!(!frame_src_allowed(&p("frame-src https://pagos.example"), &own, &u("https://otro.example/")));
        assert!(!frame_src_allowed(&p("frame-src 'none'"), &own, &u("https://tienda.example/")));
        assert!(frame_src_allowed(&p("frame-src 'self'"), &own, &u("https://tienda.example/otra")));
        // Sin `frame-src` valen `child-src` y luego `default-src`.
        assert!(!frame_src_allowed(&p("child-src 'self'"), &own, &u("https://pagos.example/")));
        assert!(!frame_src_allowed(&p("default-src 'self'"), &own, &u("https://pagos.example/")));
        assert!(frame_src_allowed(&p("default-src 'self'; frame-src pagos.example"), &own, &u("https://pagos.example/")));
        assert!(frame_src_allowed(&p("script-src 'self'"), &own, &u("https://pagos.example/")));
        // `data:` solo si se nombra; `*` no lo incluye.
        assert!(!frame_src_allowed(&p("frame-src *"), &own, &u("data:text/html,x")));
        assert!(frame_src_allowed(&p("frame-src data:"), &own, &u("data:text/html,x")));
        // Una fuente sin esquema no baja de `https` a `http`.
        assert!(!frame_src_allowed(&p("frame-src pagos.example"), &own, &u("http://pagos.example/")));
    }

    #[test]
    fn object_src() {
        let own = u("https://tienda.example/carro");
        let p = |v: &str| vec![v.to_string()];
        let pdf = u("https://docs.example/a.pdf");
        assert!(object_src_allowed(&[], &own, &pdf));
        assert!(!object_src_allowed(&p("object-src 'none'"), &own, &pdf));
        assert!(object_src_allowed(&p("object-src docs.example"), &own, &pdf));
        // Sin `object-src` vale `default-src`; `frame-src` y `child-src` no cuentan.
        assert!(!object_src_allowed(&p("default-src 'self'"), &own, &pdf));
        assert!(object_src_allowed(&p("default-src 'self'; object-src *"), &own, &pdf));
        assert!(object_src_allowed(&p("frame-src 'none'; child-src 'none'"), &own, &pdf));
        // Varias politicas: deben admitirlo todas.
        assert!(!object_src_allowed(&["object-src *".into(), "object-src 'self'".into()], &own, &pdf));
        assert!(!object_src_allowed(&p("object-src *, object-src 'none'"), &own, &pdf));
    }
}
