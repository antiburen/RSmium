//! Content Security Policy basica para scripts: `script-src`
//! (`script-src-elem`, `script-src-attr`, `default-src`), `'self'`, `'none'`,
//! esquemas, hosts con comodin, `'unsafe-inline'`, `'unsafe-hashes'`,
//! `'unsafe-eval'` (solo para temporizadores con cadena), `'strict-dynamic'`,
//! nonces y hashes, y `worker-src` (con `child-src` de respaldo) para los workers.
//! Solo sirve para negar: el navegador aplica el resto.

use crate::host::{DigestAlgorithm, Host};
use rsm_url::Url;

#[derive(Clone, Debug, Default)]
pub struct Policy {
    directives: Vec<(String, Vec<String>)>,
}

/// Tipo de comprobacion.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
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
        Policy { directives }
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
    pub(crate) fn allows_eval(&self) -> bool {
        match self.list(Kind::Eval) {
            Some(l) => Self::has(l, "'unsafe-eval'"),
            None => true,
        }
    }

    /// Compilar WebAssembly: `'wasm-unsafe-eval'` o `'unsafe-eval'`.
    pub(crate) fn allows_wasm(&self) -> bool {
        match self.list(Kind::Eval) {
            Some(l) => Self::has(l, "'unsafe-eval'") || Self::has(l, "'wasm-unsafe-eval'"),
            None => true,
        }
    }

    fn nonce_ok(list: &[String], nonce: &str) -> bool {
        !nonce.is_empty() && list.iter().any(|s| s.strip_prefix("'nonce-").and_then(|x| x.strip_suffix('\'')) == Some(nonce))
    }
    fn hash_ok(list: &[String], source: &str, host: &mut dyn Host) -> bool {
        for s in list {
            let Some(inner) = s.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) else { continue };
            let (alg, want) = match inner.split_once('-') {
                Some(("sha256", v)) => (DigestAlgorithm::Sha256, v),
                Some(("sha384", v)) => (DigestAlgorithm::Sha384, v),
                Some(("sha512", v)) => (DigestAlgorithm::Sha512, v),
                _ => continue,
            };
            if let Some(h) = host.digest(alg, source.as_bytes()) {
                let got = crate::window_api::base64_encode(&h);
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
    pub(crate) fn allows_inline(&self, kind: Kind, nonce: &str, source: &str, host: &mut dyn Host) -> bool {
        let Some(list) = self.list(kind) else { return true };
        if kind == Kind::Element && Self::nonce_ok(list, nonce) {
            return true;
        }
        if (kind == Kind::Element || Self::has(list, "'unsafe-hashes'")) && Self::hash_ok(list, source, host) {
            return true;
        }
        // Con nonce, hash o strict-dynamic, 'unsafe-inline' se ignora.
        Self::has(list, "'unsafe-inline'") && !Self::has_nonce_or_hash(list) && !Self::has(list, "'strict-dynamic'")
    }

    /// Script de un worker: `worker-src`, con `child-src`, `script-src` y `default-src` de respaldo.
    /// Las URL `blob:` y `data:` solo pasan si la lista nombra su esquema.
    pub(crate) fn allows_worker(&self, url: &Url, doc: &Url) -> bool {
        let order = ["worker-src", "child-src", "script-src", "default-src"];
        let Some(list) = order.iter().find_map(|d| self.directives.iter().find(|(n, _)| n == d).map(|x| x.1.as_slice())) else { return true };
        if matches!(url.scheme(), "blob" | "data") {
            let want = format!("{}:", url.scheme());
            return list.iter().any(|s| s.eq_ignore_ascii_case(&want));
        }
        list.iter().any(|s| source_matches(s, url, doc))
    }

    /// Conexiones de red de la pagina (`WebSocket`): `connect-src`, con `default-src` de respaldo.
    /// `ws:` equivale a `http:` y `wss:` a `https:` al comparar con las fuentes.
    pub(crate) fn allows_connect(&self, url: &Url, doc: &Url) -> bool {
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

    /// Script externo.
    pub(crate) fn allows_url(&self, url: &Url, doc: &Url, nonce: &str, parser_inserted: bool) -> bool {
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

fn source_matches(src: &str, url: &Url, doc: &Url) -> bool {
    let s = src.to_ascii_lowercase();
    if s == "'none'" {
        return false;
    }
    if s == "'self'" {
        let o = url.origin();
        let d = doc.origin();
        return o.same_origin(&d) || (d.scheme() == Some("http") && url.scheme() == "https" && url.host_str() == doc.host_str());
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
        return url.scheme() == scheme || (scheme == "http" && url.scheme() == "https") || (scheme == "ws" && url.scheme() == "wss");
    }
    // host-source: [esquema://]host[:puerto][/ruta]
    let (scheme, rest) = match s.split_once("://") {
        Some((a, b)) => (Some(a), b),
        None => (None, s.as_str()),
    };
    if let Some(sc) = scheme {
        if !(url.scheme() == sc || (sc == "http" && url.scheme() == "https")) {
            return false;
        }
    } else if !(url.scheme() == doc.scheme() || (doc.scheme() == "http" && url.scheme() == "https")) {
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
    let host_ok = if let Some(suffix) = host.strip_prefix("*.") { uh.ends_with(&format!(".{suffix}")) } else { uh == host };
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
    if let Some(p) = path.filter(|p| *p != "/") {
        let up = url.path();
        if p.ends_with('/') { up.starts_with(p) } else { up == p }
    } else {
        true
    }
}
