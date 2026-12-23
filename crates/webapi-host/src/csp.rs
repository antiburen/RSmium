//! Content Security Policy basica: `script-src` (`script-src-elem`, `script-src-attr`,
//! `default-src`), `'self'`, `'none'`, esquemas, hosts con comodin, `'unsafe-inline'`,
//! `'unsafe-hashes'`, `'unsafe-eval'` (`eval`, `Function` y temporizadores con cadena), `'strict-dynamic'`,
//! nonces y hashes, `worker-src` (con `child-src` de respaldo) y `connect-src` (con
//! `default-src`). Solo sirve para negar: el navegador aplica el resto. Los avisos y lo que toca
//! la ventana estan en `rsm-webapi-core` (`csp.rs`).

use crate::host::{DigestAlgorithm, Host};
use rsm_url::Url;

/// Que se hace con lo que una politica niega.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Disposition {
    /// `Content-Security-Policy`: se bloquea y se avisa.
    #[default]
    Enforce,
    /// `Content-Security-Policy-Report-Only`: solo se avisa; nunca bloquea.
    Report,
}

#[derive(Clone, Debug, Default)]
pub struct Policy {
    directives: Vec<(String, Vec<String>)>,
    /// El texto de la politica, para los avisos de violacion (`originalPolicy`).
    text: String,
    disposition: Disposition,
}

impl Policy {
    /// El texto de la politica (`originalPolicy` de los avisos).
    pub fn text(&self) -> &str {
        &self.text
    }
    /// Una cabecera `Content-Security-Policy-Report-Only`: avisa de lo que negaria, sin
    /// bloquear nada. (En un `<meta>` no vale: el estandar la ignora.)
    pub fn parse_report_only(header: &str) -> Policy {
        Policy { disposition: Disposition::Report, ..Policy::parse(header) }
    }
    /// Una cabecera (o `<meta>`) puede traer varias politicas separadas por comas: cada una
    /// restringe por su cuenta. Las vacias no cuentan.
    pub fn parse_list(header: &str) -> Vec<Policy> {
        header.split(',').filter(|p| !p.trim().is_empty()).map(Policy::parse).collect()
    }
    /// Como [`Policy::parse_list`], de solo aviso.
    pub fn parse_report_only_list(header: &str) -> Vec<Policy> {
        header.split(',').filter(|p| !p.trim().is_empty()).map(Policy::parse_report_only).collect()
    }
    pub fn disposition(&self) -> Disposition {
        self.disposition
    }
    /// Fuentes de la primera directiva de `names` que declara (`None`: no restringe).
    pub fn effective(&self, names: &[&str]) -> Option<&[String]> {
        names.iter().find_map(|d| self.directives.iter().find(|(n, _)| n == d).map(|x| x.1.as_slice()))
    }
    /// `url` cumple las fuentes de la primera directiva de `names` (sin ella, no restringe).
    pub fn allows(&self, names: &[&str], url: &Url, doc: &Url) -> bool {
        self.allows_nonced(names, url, doc, "")
    }
    /// Como [`Policy::allows`], para un elemento con `nonce` (una hoja de estilo): si la lista lo
    /// nombra, pasa sin mirar la URL.
    pub fn allows_nonced(&self, names: &[&str], url: &Url, doc: &Url, nonce: &str) -> bool {
        self.url_list(names, nonce).is_none_or(|l| l.iter().any(|s| source_matches(s, url, doc)))
    }
    /// Fuentes con las que se juzga por su URL (y la de cada redireccion) un recurso de `names`
    /// con `nonce`: `None` si no restringe o si su nonce lo admite.
    pub fn url_list(&self, names: &[&str], nonce: &str) -> Option<&[String]> {
        self.effective(names).filter(|l| !Self::nonce_ok(l, nonce))
    }
}

/// Lo que dicen unas politicas de algo: si se permite (solo cuentan las que bloquean) y cuales
/// lo niegan, para avisar (las de solo aviso tambien).
pub struct Verdict<'a> {
    pub allowed: bool,
    pub violated: Vec<&'a Policy>,
}

/// Comprueba `ok` con cada politica. Las de solo aviso nunca hacen que se bloquee.
pub fn evaluate<'a>(policies: &'a [Policy], mut ok: impl FnMut(&Policy) -> bool) -> Verdict<'a> {
    let violated: Vec<&Policy> = policies.iter().filter(|p| !ok(p)).collect();
    let allowed = violated.iter().all(|p| p.disposition == Disposition::Report);
    Verdict { allowed, violated }
}

/// Tipo de comprobacion.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Element,
    Attribute,
    /// `eval`, temporizadores con cadena y WebAssembly: `script-src` y `default-src` (no `script-src-elem`).
    Eval,
}

impl Policy {
    /// Analiza el valor de una cabecera `Content-Security-Policy` (o `<meta>`).
    pub fn parse(header: &str) -> Policy {
        let mut directives = Vec::new();
        for part in header.split(';') {
            let mut tokens = part.split_ascii_whitespace();
            let Some(name) = tokens.next() else { continue };
            let name = name.to_ascii_lowercase();
            if directives.iter().any(|(n, _): &(String, Vec<String>)| *n == name) {
                continue;
            }
            directives.push((name, tokens.map(str::to_string).collect()));
        }
        Policy { directives, text: header.trim().to_string(), disposition: Disposition::Enforce }
    }

    /// Fuentes con las que se juzga por su URL un script externo (y cada redireccion suya), o
    /// `None` si esta politica no lo juzga por la URL: no restringe scripts, el script lleva su
    /// nonce, o hay `'strict-dynamic'` (el script ya paso o ya se nego antes de pedirlo).
    pub fn script_url_list(&self, nonce: &str) -> Option<&[String]> {
        let list = self.list(Kind::Element)?;
        if Self::nonce_ok(list, nonce) || Self::has(list, "'strict-dynamic'") {
            return None;
        }
        Some(list)
    }

    fn list(&self, kind: Kind) -> Option<&[String]> {
        let order: &[&str] = match kind {
            Kind::Element => &["script-src-elem", "script-src", "default-src"],
            Kind::Attribute => &["script-src-attr", "script-src", "default-src"],
            Kind::Eval => &["script-src", "default-src"],
        };
        order.iter().find_map(|d| self.directives.iter().find(|(n, _)| n == d).map(|x| x.1.as_slice()))
    }
    fn has(list: &[String], kw: &str) -> bool {
        list.iter().any(|s| s.eq_ignore_ascii_case(kw))
    }

    /// `eval` y temporizadores con cadena.
    pub fn allows_eval(&self) -> bool {
        match self.list(Kind::Eval) {
            Some(l) => Self::has(l, "'unsafe-eval'"),
            None => true,
        }
    }

    /// `require-trusted-types-for 'script'`: los sumideros piden valores de Trusted Types.
    pub fn requires_trusted_types(&self) -> bool {
        self.effective(&["require-trusted-types-for"]).is_some_and(|l| Self::has(l, "'script'"))
    }

    /// Si niega compilar una cadena: la directiva que lo hace (nombre y fuentes) y si pide una
    /// muestra del codigo en el aviso (`'report-sample'`). `trusted`: alguna politica que bloquea
    /// exige Trusted Types, y entonces `'trusted-types-eval'` lo permite.
    pub fn eval_violation(&self, trusted: bool) -> Option<(String, bool)> {
        if self.allows_eval() || trusted && self.list(Kind::Eval).is_some_and(|l| Self::has(l, "'trusted-types-eval'")) {
            return None;
        }
        let (name, list) = ["script-src", "default-src"].iter().find_map(|d| self.directives.iter().find(|(n, _)| n == d))?;
        let text = std::iter::once(name).chain(list).map(String::as_str).collect::<Vec<_>>().join(" ");
        Some((text, Self::has(list, "'report-sample'")))
    }

    /// Compilar WebAssembly: `'wasm-unsafe-eval'` o `'unsafe-eval'`.
    pub fn allows_wasm(&self) -> bool {
        match self.list(Kind::Eval) {
            Some(l) => Self::has(l, "'unsafe-eval'") || Self::has(l, "'wasm-unsafe-eval'"),
            None => true,
        }
    }

    fn nonce_ok(list: &[String], nonce: &str) -> bool {
        !nonce.is_empty() && list.iter().any(|s| s.strip_prefix("'nonce-").and_then(|x| x.strip_suffix('\'')) == Some(nonce))
    }
    fn hash_ok(list: &[String], source: &str, digest: &mut dyn FnMut(DigestAlgorithm, &[u8]) -> Option<Vec<u8>>) -> bool {
        for s in list {
            let Some(inner) = s.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) else { continue };
            let (alg, want) = match inner.split_once('-') {
                Some(("sha256", v)) => (DigestAlgorithm::Sha256, v),
                Some(("sha384", v)) => (DigestAlgorithm::Sha384, v),
                Some(("sha512", v)) => (DigestAlgorithm::Sha512, v),
                _ => continue,
            };
            if let Some(h) = digest(alg, source.as_bytes()) {
                let got = base64(&h);
                let norm = |x: &str| x.replace('-', "+").replace('_', "/").trim_end_matches('=').to_string();
                if norm(&got) == norm(want) {
                    return true;
                }
            }
        }
        false
    }
    fn has_nonce_or_hash(list: &[String]) -> bool {
        list.iter().any(|s| {
            let l = s.to_ascii_lowercase();
            l.starts_with("'nonce-") || l.starts_with("'sha256-") || l.starts_with("'sha384-") || l.starts_with("'sha512-")
        })
    }

    /// Script en linea (`<script>` sin `src`) o manejador `on*`.
    pub fn allows_inline(&self, kind: Kind, nonce: &str, source: &str, host: &mut dyn Host) -> bool {
        let Some(list) = self.list(kind) else { return true };
        if kind == Kind::Element && Self::nonce_ok(list, nonce) {
            return true;
        }
        if (kind == Kind::Element || Self::has(list, "'unsafe-hashes'")) && Self::hash_ok(list, source, &mut |a, d| host.digest(a, d)) {
            return true;
        }
        // Con nonce, hash o strict-dynamic, 'unsafe-inline' se ignora.
        Self::has(list, "'unsafe-inline'") && !Self::has_nonce_or_hash(list) && !Self::has(list, "'strict-dynamic'")
    }

    /// Navegar a una URL `javascript:` (`url` entera): decide `script-src-elem`, el nonce no vale y
    /// un hash solo con `'unsafe-hashes'`. `script-src-attr` no cuenta (CSP3, navegacion).
    pub fn allows_javascript_url(&self, url: &str, host: &mut dyn Host) -> bool {
        let Some(list) = self.list(Kind::Element) else { return true };
        if Self::has(list, "'unsafe-hashes'") && Self::hash_ok(list, url, &mut |a, d| host.digest(a, d)) {
            return true;
        }
        Self::has(list, "'unsafe-inline'") && !Self::has_nonce_or_hash(list) && !Self::has(list, "'strict-dynamic'")
    }

    /// Estilo en linea: un `<style>` (`attr` falso, con su `nonce`) o un atributo `style` (solo
    /// con hash y `'unsafe-hashes'`). `digest`: el resumen de su texto, para los hashes.
    pub fn allows_inline_style(&self, attr: bool, nonce: &str, source: &str, digest: &mut dyn FnMut(DigestAlgorithm, &[u8]) -> Option<Vec<u8>>) -> bool {
        let Some(list) = self.effective(if attr { STYLE_ATTR } else { STYLE }) else { return true };
        if !attr && Self::nonce_ok(list, nonce) {
            return true;
        }
        if (!attr || Self::has(list, "'unsafe-hashes'")) && Self::hash_ok(list, source, digest) {
            return true;
        }
        Self::has(list, "'unsafe-inline'") && !Self::has_nonce_or_hash(list)
    }

    /// Script de un worker: `worker-src`, con `child-src`, `script-src` y `default-src` de respaldo.
    /// Las URL `blob:` y `data:` solo pasan si la lista nombra su esquema.
    pub fn allows_worker(&self, url: &Url, doc: &Url) -> bool {
        self.worker_list().is_none_or(|l| l.iter().any(|s| source_matches(s, url, doc)))
    }

    /// La lista que juzga la URL del script de un worker (y sus redirecciones): `None` sin
    /// directiva o si lleva `'strict-dynamic'`. CSP3 (comprobacion previa de las directivas de
    /// scripts, que `worker-src` tambien hace): lo que no inserta el parser, como un worker, se
    /// admite con `'strict-dynamic'`; los nonces no cuentan (un worker no lleva).
    pub fn worker_list(&self) -> Option<&[String]> {
        self.effective(WORKER).filter(|l| !Self::has(l, "'strict-dynamic'"))
    }

    /// Conexiones de red de la pagina (`WebSocket`): `connect-src`, con `default-src` de respaldo.
    /// `ws:` equivale a `http:` y `wss:` a `https:` al comparar con las fuentes.
    pub fn allows_connect(&self, url: &Url, doc: &Url) -> bool {
        let order = ["connect-src", "default-src"];
        let Some(list) = order.iter().find_map(|d| self.directives.iter().find(|(n, _)| n == d).map(|x| x.1.as_slice())) else { return true };
        let mut web = url.clone();
        let _ = web.set_scheme(match url.scheme() {
            "ws" => "http",
            "wss" => "https",
            s => s,
        });
        list.iter().any(|s| source_matches(s, url, doc) || source_matches(s, &web, doc))
    }

    /// Medios y sus subtitulos: `media-src`, con `default-src` de respaldo.
    pub fn allows_media(&self, url: &Url, doc: &Url) -> bool {
        self.effective(MEDIA).is_none_or(|l| l.iter().any(|s| source_matches(s, url, doc)))
    }

    /// Script externo.
    pub fn allows_url(&self, url: &Url, doc: &Url, nonce: &str, parser_inserted: bool) -> bool {
        let Some(list) = self.list(Kind::Element) else { return true };
        if Self::nonce_ok(list, nonce) {
            return true;
        }
        if Self::has(list, "'strict-dynamic'") {
            return !parser_inserted;
        }
        list.iter().any(|s| source_matches(s, url, doc))
    }
}

impl Policy {
    /// Fuentes efectivas de `connect-src` (con `default-src` de respaldo); `None` si no restringe.
    pub fn connect_list(&self) -> Option<&[String]> {
        ["connect-src", "default-src"].iter().find_map(|d| self.directives.iter().find(|(n, _)| n == d).map(|x| x.1.as_slice()))
    }
}

/// CSP3 (§6.7.2.8, como Chrome): el esquema `a` de una fuente admite el `b` de una URL. Una
/// fuente `http` admite `https`; una `ws`, tambien `wss`, `http` y `https`; una `wss`, `https`
/// (las conexiones `WebSocket` se comprueban con su URL `http(s)`, como en Fetch).
fn scheme_part_matches(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || matches!((a.to_ascii_lowercase().as_str(), b), ("http", "https") | ("ws", "wss" | "http" | "https") | ("wss", "https"))
}

fn source_matches(src: &str, url: &Url, doc: &Url) -> bool {
    source_matches_with(src, url, doc, true)
}

/// `paths`: comparar tambien el camino de la fuente (no tras una redireccion: la CSP no lo hace).
fn source_matches_with(src: &str, url: &Url, doc: &Url, paths: bool) -> bool {
    let s = src.to_ascii_lowercase();
    if s == "'none'" {
        return false;
    }
    // CSP3 (como Chrome): `'self'` y `*` no admiten los esquemas locales; solo una fuente que
    // nombre el esquema (`blob:`, `data:`, `filesystem:`).
    if matches!(url.scheme(), "blob" | "data" | "filesystem") && (s == "'self'" || s == "*") {
        return false;
    }
    if s == "'self'" {
        // CSP3: el mismo origen, o el mismo servidor (con el mismo puerto o los dos por defecto)
        // con `https:`/`wss:`, o `http:`/`ws:` desde un documento `http:`.
        let ports = url.port() == doc.port() || (url.port().is_none_or(|p| p == 443) && doc.port().is_none_or(|p| p == 80));
        let schemes = matches!(url.scheme(), "https" | "wss") || (doc.scheme() == "http" && matches!(url.scheme(), "http" | "ws"));
        return url.origin().same_origin(&doc.origin()) || (url.host_str() == doc.host_str() && ports && schemes);
    }
    if s.starts_with('\'') {
        return false;
    }
    if s == "*" {
        return matches!(url.scheme(), "http" | "https" | "ws" | "wss") || url.scheme() == doc.scheme();
    }
    if let Some(scheme) = s.strip_suffix(':')
        && !scheme.contains('/')
    {
        return scheme_part_matches(scheme, url.scheme());
    }
    // host-source: [esquema://]host[:puerto][/ruta]
    let (scheme, rest) = match s.split_once("://") {
        Some((a, b)) => (Some(a), b),
        None => (None, s.as_str()),
    };
    if !scheme_part_matches(scheme.unwrap_or(doc.scheme()), url.scheme()) {
        return false;
    }
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], Some(&rest[i..])),
        None => (rest, None),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && !h.ends_with(']') || p.chars().all(|c| c.is_ascii_digit() || c == '*') => (h, Some(p)),
        _ => (hostport, None),
    };
    let uh = url.host_str().unwrap_or("").to_ascii_lowercase();
    // `*` como servidor (`https://*`, `*:8080`): cualquiera que tenga servidor.
    let host_ok = if host == "*" {
        url.host_str().is_some_and(|h| !h.is_empty())
    } else if let Some(suffix) = host.strip_prefix("*.") {
        uh.ends_with(&format!(".{suffix}"))
    } else {
        uh == host
    };
    if !host_ok {
        return false;
    }
    match port {
        Some("*") => {}
        Some(p) => {
            if url.port_or_default().map(|x| x.to_string()).as_deref() != Some(p) {
                return false;
            }
        }
        None => {
            let default_ok = url.port().is_none() || (url.scheme() == "https" && url.port() == Some(443));
            if !default_ok {
                return false;
            }
        }
    }
    if let Some(p) = path.filter(|p| paths && *p != "/") {
        let up = url.path();
        if p.ends_with('/') { up.starts_with(p) } else { up == p }
    } else {
        true
    }
}

/// Una URL a la que lleva una redireccion cumple todas estas listas de `connect-src` (las del
/// documento `doc`). Sin comparar caminos: tras una redireccion la CSP no los mira.
pub fn redirect_allowed(lists: &[Vec<String>], url: &Url, doc: &Url) -> bool {
    lists.iter().all(|l| l.iter().any(|s| source_matches_with(s, url, doc, false)))
}

/// Base64 estandar con relleno (para comparar los hashes de la politica).
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `connect-src`, `script-src` de un script externo y `worker-src`, con sus respaldos.
pub const CONNECT: &[&str] = &["connect-src", "default-src"];
pub const SCRIPT: &[&str] = &["script-src-elem", "script-src", "default-src"];
pub const WORKER: &[&str] = &["worker-src", "child-src", "script-src", "default-src"];
/// Imagenes, hojas de estilo externas y fuentes que pide el motor.
pub const IMG: &[&str] = &["img-src", "default-src"];
pub const STYLE: &[&str] = &["style-src-elem", "style-src", "default-src"];
pub const FONT: &[&str] = &["font-src", "default-src"];
/// Audio y video.
pub const MEDIA: &[&str] = &["media-src", "default-src"];
/// Atributos `style`.
pub const STYLE_ATTR: &[&str] = &["style-src-attr", "style-src", "default-src"];

/// La politica que lo niega todo, para cuando una no cabe o hay demasiadas. `base-uri`,
/// `form-action` y `frame-ancestors` no caen en `default-src`: van una a una.
pub const DENY_ALL: &str = "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; sandbox";

/// Politicas, fuentes por politica y longitud de fuente que caben en una peticion al
/// integrador (los topes del mensaje).
const MAX_LISTS: usize = 8;
const MAX_SOURCES: usize = 64;
const MAX_SOURCE: usize = 256;

/// Politicas de las cabeceras de una respuesta (`Content-Security-Policy` y la de solo aviso),
/// como las de un worker de red. Con mas de las que caben, una que lo niega todo.
pub fn response_policies(headers: &[(String, String)]) -> Vec<Policy> {
    let mut out = Vec::new();
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-security-policy") {
            out.extend(Policy::parse_list(value));
        } else if name.eq_ignore_ascii_case("content-security-policy-report-only") {
            out.extend(Policy::parse_report_only_list(value));
        }
    }
    if out.len() > MAX_LISTS { Policy::parse_list(DENY_ALL) } else { out }
}

/// Directiva con la que se avisa de una peticion de `destination` que se nego, y los nombres
/// de su directiva efectiva.
pub fn destination_directive(destination: crate::host::Destination) -> (&'static str, &'static [&'static str]) {
    use crate::host::Destination as D;
    match destination {
        D::Script | D::Module => ("script-src-elem", SCRIPT),
        D::Worker => ("worker-src", WORKER),
        D::Style => ("style-src-elem", STYLE),
        D::Image => ("img-src", IMG),
        D::Empty | D::Document => ("connect-src", CONNECT),
    }
}

/// Lo que se nombra (`blockedURI`) de algo negado que llega del navegador: solo su origen, y
/// solo de una URL de red.
pub fn blocked_origin(blocked: &str) -> Option<Url> {
    let u = Url::parse(blocked).ok().filter(|u| matches!(u.scheme(), "http" | "https" | "ws" | "wss"))?;
    Url::parse(&u.origin().serialize()).ok()
}

/// Las listas que da `pick` de cada politica que bloquea (las de solo aviso no se mandan: el
/// integrador no debe bloquear con ellas), dentro de los topes del mensaje. Quitar fuentes (o
/// las demasiado largas) solo hace una lista mas estricta; con mas politicas de las que caben,
/// una lista vacia, que lo niega todo (recortar politicas quitaria restricciones).
pub fn enforced_lists<'a>(policies: &'a [Policy], pick: impl FnMut(&'a Policy) -> Option<&'a [String]>) -> Vec<Vec<String>> {
    let lists: Vec<&[String]> = policies.iter().filter(|p| p.disposition == Disposition::Enforce).filter_map(pick).collect();
    if lists.len() > MAX_LISTS {
        return vec![Vec::new()];
    }
    lists.into_iter().map(|l| l.iter().filter(|s| !s.is_empty() && s.len() <= MAX_SOURCE).take(MAX_SOURCES).cloned().collect()).collect()
}

/// La politica que bloquea a la que se atribuye una redireccion negada a `url` (un origen): la
/// primera que lo niega o, sin camino que comparar, la primera que restringe.
pub fn blocking_policy<'a>(policies: &'a [Policy], names: &[&str], url: &Url, doc: &Url) -> Option<&'a Policy> {
    let enforcing = || policies.iter().filter(|p| p.disposition == Disposition::Enforce);
    enforcing().find(|p| !p.allows(names, url, doc)).or_else(|| enforcing().find(|p| p.effective(names).is_some()))
}

/// Texto del aviso en la consola, como el de Chrome.
pub fn violation_message(directive: &str, blocked: &str, report_only: bool) -> String {
    let prefix = if report_only { "[Report Only] " } else { "" };
    let what = match (directive, blocked) {
        ("script-src-attr", "inline") => "execute inline event handler".to_string(),
        (d, "inline") if d.starts_with("style-src") => "apply inline style".to_string(),
        (_, "inline") => "execute inline script".to_string(),
        (_, "eval") => "evaluate a string as JavaScript".to_string(),
        (_, "wasm-eval") => "compile or instantiate WebAssembly module".to_string(),
        ("connect-src", b) => format!("connect to '{b}'"),
        ("worker-src", b) => format!("create a worker from '{b}'"),
        (d, b) if d.starts_with("script-src") => format!("load the script '{b}'"),
        (_, b) => format!("load '{b}'"),
    };
    format!("{prefix}Refused to {what} because it violates the following Content Security Policy directive: \"{directive}\".")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `*` como servidor solo casa URL que tienen servidor.
    #[test]
    fn host_wildcard_needs_a_host() {
        let doc = Url::parse("data:text/html,x").unwrap();
        let blob = Url::parse("data:text/plain,y").unwrap();
        assert!(!source_matches("*:*", &blob, &doc));
        let web = Url::parse("https://a.test/").unwrap();
        assert!(source_matches("https://*", &Url::parse("https://b.test/").unwrap(), &web));
    }

    /// `eval` y WebAssembly miran `script-src` (o `default-src`), nunca `script-src-elem`.
    #[test]
    fn eval_and_wasm_ignore_script_src_elem() {
        let p = Policy::parse("script-src-elem 'unsafe-eval' 'wasm-unsafe-eval'; script-src 'self'");
        assert!(!p.allows_eval() && !p.allows_wasm());
        let p = Policy::parse("script-src-elem 'self'; script-src 'self' 'unsafe-eval'");
        assert!(p.allows_eval() && p.allows_wasm());
        let p = Policy::parse("default-src 'self' 'wasm-unsafe-eval'");
        assert!(!p.allows_eval() && p.allows_wasm());
    }

    /// `'self'` y `*` no admiten `blob:`, `data:` ni `filesystem:` (aunque una `blob:` tenga el
    /// origen del documento); una fuente con el esquema, si.
    #[test]
    fn local_schemes_need_their_name() {
        let doc = Url::parse("https://a.test/p").unwrap();
        for u in ["blob:https://a.test/0b1c", "data:image/png,x", "filesystem:https://a.test/temporary/f"] {
            let url = Url::parse(u).unwrap();
            for src in ["'self'", "*"] {
                assert!(!source_matches(src, &url, &doc), "{src} {u}");
            }
            assert!(source_matches(&format!("{}:", url.scheme()), &url, &doc), "{u}");
        }
        let p = Policy::parse("img-src 'self' *");
        assert!(!p.allows(IMG, &Url::parse("blob:https://a.test/0b1c").unwrap(), &doc));
        assert!(p.allows(IMG, &Url::parse("https://a.test/i.png").unwrap(), &doc));
    }

    /// Comparacion de esquemas de CSP3 (§6.7.2.8), como Chrome: el `connect-src` real de
    /// lichess.org (`ws://*.lichess.org`) admite su `wss://socket3.lichess.org`; `'self'` en un
    /// documento https admite `wss:` del mismo servidor (no `ws:`); una fuente `https://` admite
    /// `wss://`. Las listas que viajan al navegador para las redirecciones comparan igual.
    #[test]
    fn websocket_schemes_match_like_csp3() {
        let doc = Url::parse("https://lichess.org/").unwrap();
        let p = Policy::parse("connect-src 'self' blob: data: ws://*.lichess.org https://explorer.lichess.org https://tablebase.lichess.org");
        let ok = |u: &str| p.allows_connect(&Url::parse(u).unwrap(), &doc);
        assert!(ok("wss://socket3.lichess.org/socket/v5"));
        assert!(ok("wss://lichess.org/x"));
        assert!(ok("wss://explorer.lichess.org/x"));
        assert!(!ok("ws://lichess.org/x"), "'self' no baja de https a ws");
        assert!(!ok("wss://otro.test/x"));
        let lists = [vec!["ws://*.lichess.org".to_string()]];
        assert!(redirect_allowed(&lists, &Url::parse("wss://socket3.lichess.org/").unwrap(), &doc));
        assert!(redirect_allowed(&lists, &Url::parse("https://socket3.lichess.org/").unwrap(), &doc));
        assert!(redirect_allowed(&[vec!["'self'".to_string()]], &Url::parse("wss://lichess.org/").unwrap(), &doc));
        assert!(!redirect_allowed(&[vec!["wss://*.lichess.org".to_string()]], &Url::parse("http://a.lichess.org/").unwrap(), &doc));
    }

    /// Una cabecera con varias politicas separadas por comas: cada una cuenta.
    #[test]
    fn comma_separated_policies() {
        let ps = Policy::parse_list("connect-src 'self', script-src 'none'");
        assert_eq!(ps.len(), 2);
        assert!(!ps[1].allows_eval());
        assert!(!ps[1].allows_wasm());
        assert_eq!(Policy::parse_report_only_list("img-src *,").len(), 1);
    }
}
