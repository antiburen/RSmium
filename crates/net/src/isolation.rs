//! Aislamiento de origen cruzado (HTML 7.1.3 y 7.1.4; Fetch 3.5 y 4.6): las cabeceras
//! `Cross-Origin-Opener-Policy` y `Cross-Origin-Embedder-Policy`, la capacidad
//! `crossOriginIsolated` que dan juntas con el rasgo `cross-origin-isolated` de Permissions Policy
//! ([`crate::permissions_policy`]).
//!
//! Las dos cabeceras son elementos de "structured fields" (RFC 8941): un token, que distingue
//! mayusculas, con parametros que no se usan (`report-to`). Repetidas, con otra cosa detras, mal
//! formadas o fuera de un contexto seguro, la politica es `unsafe-none`, como en Chrome.
//!
//! Lo que hace cumplir `rsm-net` con la politica del documento que pide
//! ([`crate::Request::embedder_policy`]):
//!
//! - `require-corp`: una respuesta `no-cors` de otro origen sin `Cross-Origin-Resource-Policy`
//!   cuenta como `same-origin`, asi que no llega.
//! - `credentialless`: las peticiones `no-cors` a otro origen salen sin cookies (ni guardan las
//!   que lleguen); la respuesta no necesita CORP.
//! - El guion de un worker dedicado de un documento con COEP tiene que traer COEP.
//!
//! No soportado: las variantes `-Report-Only` y los informes (`report-to`) y los marcos
//! `credentialless`.

use crate::error::BlockReason;
use crate::headers::Headers;
use crate::permissions_policy::{Feature, Policy};
use rsm_url::{Origin, Site, Url};

/// `Cross-Origin-Opener-Policy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Coop {
    #[default]
    UnsafeNone,
    SameOriginAllowPopups,
    SameOrigin,
    NoopenerAllowPopups,
}

/// `Cross-Origin-Embedder-Policy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Coep {
    #[default]
    UnsafeNone,
    RequireCorp,
    Credentialless,
}

impl Coep {
    /// "Compatible with cross-origin isolation": `require-corp` o `credentialless`.
    pub fn isolates(self) -> bool {
        self != Coep::UnsafeNone
    }
}

/// COOP de una respuesta de documento; `secure` si su URL es de un contexto seguro.
pub fn coop(headers: &Headers, secure: bool) -> Coop {
    match item(headers, "cross-origin-opener-policy").filter(|_| secure) {
        Some("same-origin") => Coop::SameOrigin,
        Some("same-origin-allow-popups") => Coop::SameOriginAllowPopups,
        Some("noopener-allow-popups") => Coop::NoopenerAllowPopups,
        _ => Coop::UnsafeNone,
    }
}

/// COEP de una respuesta de documento o de worker; `secure` si su URL es de un contexto seguro.
pub fn coep(headers: &Headers, secure: bool) -> Coep {
    match item(headers, "cross-origin-embedder-policy").filter(|_| secure) {
        Some("require-corp") => Coep::RequireCorp,
        Some("credentialless") => Coep::Credentialless,
        _ => Coep::UnsafeNone,
    }
}

/// El documento de nivel superior abre un grupo de contextos aislado ("cross-origin isolated").
pub fn isolated(coop: Coop, coep: Coep) -> bool {
    coop == Coop::SameOrigin && coep.isolates()
}

/// El token de la unica cabecera `name`, si es un elemento de structured fields valido.
fn item<'a>(headers: &'a Headers, name: &'a str) -> Option<&'a str> {
    let mut all = headers.get_all(name);
    let v = all.next()?;
    if all.next().is_some() {
        return None;
    }
    let mut p = Sf::new(v);
    let t = p.token()?;
    p.params()?;
    p.end().then_some(t)
}

/// Analizador minimo de structured fields (RFC 8941): tokens, cadenas, numeros, booleanos,
/// listas internas, parametros y diccionarios.
pub(crate) struct Sf<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> Sf<'a> {
    pub(crate) fn new(s: &'a str) -> Sf<'a> {
        Sf { s: s.trim_matches([' ', '\t']), i: 0 }
    }
    fn peek(&self) -> Option<u8> {
        #[cfg(test)]
        tests::WORK.with(|w| w.set(w.get() + 1));
        self.s.as_bytes().get(self.i).copied()
    }
    fn eat(&mut self, c: u8) -> bool {
        let hit = self.peek() == Some(c);
        self.i += hit as usize;
        hit
    }
    fn sp(&mut self) {
        while self.eat(b' ') {}
    }
    fn ows(&mut self) {
        while self.eat(b' ') || self.eat(b'\t') {}
    }
    fn end(&self) -> bool {
        self.i == self.s.len()
    }
    fn take_while(&mut self, f: impl Fn(u8) -> bool) -> &'a str {
        let start = self.i;
        while self.peek().is_some_and(&f) {
            self.i += 1;
        }
        &self.s[start..self.i]
    }
    fn token(&mut self) -> Option<&'a str> {
        let c = self.peek()?;
        if !(c.is_ascii_alphabetic() || c == b'*') {
            return None;
        }
        Some(self.take_while(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~:/".contains(&c)))
    }
    fn key(&mut self) -> Option<&'a str> {
        let c = self.peek()?;
        if !(c.is_ascii_lowercase() || c == b'*') {
            return None;
        }
        Some(self.take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-' | b'.' | b'*')))
    }
    fn string(&mut self) -> Option<String> {
        if !self.eat(b'"') {
            return None;
        }
        let mut out = String::new();
        loop {
            match self.peek()? {
                b'\\' => {
                    self.i += 1;
                    let c = self.peek().filter(|c| matches!(c, b'"' | b'\\'))?;
                    out.push(c as char);
                    self.i += 1;
                }
                b'"' => {
                    self.i += 1;
                    return Some(out);
                }
                c if (0x20..0x7f).contains(&c) => {
                    out.push(c as char);
                    self.i += 1;
                }
                _ => return None,
            }
        }
    }
    /// Un elemento simple; `Some(Bare::Other)` para los que no son token ni cadena.
    fn bare(&mut self) -> Option<Bare<'a>> {
        match self.peek()? {
            b'"' => self.string().map(Bare::Str),
            b'?' => {
                self.i += 1;
                (self.eat(b'0') || self.eat(b'1')).then_some(Bare::Other)
            }
            b':' => {
                self.i += 1;
                self.take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='));
                self.eat(b':').then_some(Bare::Other)
            }
            b'-' | b'0'..=b'9' => {
                self.eat(b'-');
                let n = self.take_while(|c| c.is_ascii_digit() || c == b'.');
                (!n.is_empty() && n.as_bytes()[0].is_ascii_digit() && !n.ends_with('.') && n.matches('.').count() <= 1).then_some(Bare::Other)
            }
            _ => self.token().map(Bare::Token),
        }
    }
    fn params(&mut self) -> Option<()> {
        while self.eat(b';') {
            self.sp();
            self.key()?;
            if self.eat(b'=') {
                self.bare()?;
            }
        }
        Some(())
    }
    /// Una lista interna o un elemento, con sus parametros.
    fn member(&mut self) -> Option<Vec<Bare<'a>>> {
        let mut out = Vec::new();
        if self.eat(b'(') {
            loop {
                self.sp();
                if self.eat(b')') {
                    break;
                }
                out.push(self.bare()?);
                self.params()?;
                if !matches!(self.peek(), Some(b' ' | b')')) {
                    return None;
                }
            }
        } else {
            out.push(self.bare()?);
        }
        self.params()?;
        Some(out)
    }
    /// El valor de `want` en un diccionario (el ultimo si se repite); `Some(None)` si no esta y
    /// `None` si el diccionario no es valido. Una pasada: cada byte se mira un numero fijo de veces.
    pub(crate) fn dictionary_member(&mut self, want: &str) -> Option<Option<Vec<Bare<'a>>>> {
        let mut out = None;
        while !self.end() {
            let k = self.key()?;
            let v = if self.eat(b'=') {
                self.member()?
            } else {
                self.params()?;
                vec![Bare::Other]
            };
            #[cfg(test)]
            tests::WORK.with(|w| w.set(w.get() + 1));
            if k == want {
                out = Some(v);
            }
            self.ows();
            if self.end() {
                break;
            }
            if !self.eat(b',') {
                return None;
            }
            self.ows();
            if self.end() {
                return None;
            }
        }
        Some(out)
    }
}

pub(crate) enum Bare<'a> {
    Token(&'a str),
    Str(String),
    Other,
}

/// Lo que el navegador sabe del aislamiento de un documento.
#[derive(Clone, Copy, Debug, Default)]
pub struct Isolation {
    /// Politica COEP con la que salen sus peticiones.
    pub coep: Coep,
    /// Esta en un grupo de contextos aislado (el de su pestana lo es).
    pub cluster: bool,
}

impl Isolation {
    /// `crossOriginIsolated`: grupo aislado y rasgo habilitado.
    pub fn capability(&self, policy: &Policy) -> bool {
        self.cluster && policy.enabled(Feature::CrossOriginIsolated)
    }

    /// Si un documento de nivel superior con esta respuesta abre un grupo aislado (sin mirar
    /// `Permissions-Policy`).
    pub fn opens_cluster(url: &Url, headers: &Headers) -> bool {
        let secure = url.is_potentially_trustworthy();
        isolated(coop(headers, secure), coep(headers, secure))
    }

    /// Documento de nivel superior con la URL y las cabeceras de su respuesta.
    pub fn top(url: &Url, headers: &Headers) -> Isolation {
        Isolation { coep: coep(headers, url.is_potentially_trustworthy()), cluster: Isolation::opens_cluster(url, headers) }
    }

    /// Documento de un marco, de URL `url`, dentro de un documento `parent`. Los documentos sin red
    /// (`about:srcdoc`, `data:`) heredan la COEP de quien los crea.
    pub fn frame(parent: &Isolation, url: &Url, headers: &Headers) -> Isolation {
        let network = matches!(url.scheme(), "http" | "https");
        let coep = if network { coep(headers, url.is_potentially_trustworthy()) } else { parent.coep };
        Isolation { coep, cluster: parent.cluster }
    }
}

/// "Cross-origin resource policy internal check" (Fetch 3.5). `include_credentials`: la peticion
/// llevo credenciales; `navigation`: es la de un marco y `initiator` es quien lo contiene.
pub(crate) fn corp_allows(
    initiator: &Origin,
    url: &Url,
    headers: &Headers,
    coep: Coep,
    include_credentials: bool,
    navigation: bool,
) -> Result<(), BlockReason> {
    if navigation && !coep.isolates() {
        return Ok(());
    }
    let target = url.origin();
    if initiator.same_origin(&target) {
        return Ok(());
    }
    // Como hasta ahora en `rsm-net`, el valor sin distinguir mayusculas.
    let mut policy = match headers.get("cross-origin-resource-policy").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("same-origin") => Some(Corp::SameOrigin),
        Some("same-site") => Some(Corp::SameSite),
        Some("cross-origin") => Some(Corp::CrossOrigin),
        _ => None,
    };
    if policy.is_none() && (coep == Coep::RequireCorp || coep == Coep::Credentialless && (include_credentials || navigation)) {
        policy = Some(Corp::SameOrigin);
    }
    match policy {
        Some(Corp::SameOrigin) => Err(BlockReason::Corp),
        Some(Corp::SameSite) => {
            // Un iniciador seguro no acepta una respuesta insegura aunque sea del mismo sitio.
            if Site::from_origin(initiator) != Site::from_origin(&target) || (initiator.is_potentially_trustworthy() && !crate::policy::is_trustworthy(url)) {
                Err(BlockReason::Corp)
            } else {
                Ok(())
            }
        }
        _ => Ok(()),
    }
}

#[derive(Clone, Copy)]
enum Corp {
    SameOrigin,
    SameSite,
    CrossOrigin,
}

/// La respuesta de navegacion de un marco puede ir dentro de un documento con COEP `parent`
/// ("check a navigation response's adherence to its embedder policy" mas la comprobacion CORP
/// de las navegaciones): tiene que traer COEP y, si es de otro origen, CORP que lo permita. Los
/// documentos sin red (`data:`, `about:`) heredan la politica de quien los crea.
pub fn frame_response_allowed(parent: Coep, parent_origin: &Origin, url: &Url, headers: &Headers) -> Result<(), BlockReason> {
    if !parent.isolates() || !matches!(url.scheme(), "http" | "https") {
        return Ok(());
    }
    if !coep(headers, crate::policy::is_trustworthy(url)).isolates() {
        return Err(BlockReason::Coep);
    }
    corp_allows(parent_origin, url, headers, parent, false, true)
}

/// El guion de un worker dedicado puede servir a un documento con COEP `owner` ("check a global
/// object's embedder policy"): si el documento la exige, el worker tambien.
pub(crate) fn worker_allowed(owner: Coep, url: &Url, headers: &Headers) -> Result<(), BlockReason> {
    if owner.isolates() && !coep(headers, crate::policy::is_trustworthy(url)).isolates() {
        return Err(BlockReason::Coep);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions_policy::{Allowlist, Container, declared_allowlist};
    use rsm_url::Origin;

    fn h(pairs: &[(&str, &str)]) -> Headers {
        let mut h = Headers::new();
        for (k, v) in pairs {
            h.append(k, v);
        }
        h
    }
    fn o(s: &str) -> Origin {
        Url::parse(s).unwrap().origin()
    }
    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn headers_are_structured_tokens() {
        let c = |v: &str| coep(&h(&[("cross-origin-embedder-policy", v)]), true);
        assert_eq!(c("require-corp"), Coep::RequireCorp);
        assert_eq!(c(" credentialless "), Coep::Credentialless);
        assert_eq!(c("require-corp; report-to=\"x\""), Coep::RequireCorp);
        assert_eq!(c("require-corp;report-to=\"x\";a=?1;b=1.5"), Coep::RequireCorp);
        // Distingue mayusculas, sin listas ni basura detras.
        assert_eq!(c("Require-Corp"), Coep::UnsafeNone);
        assert_eq!(c("require-corp, require-corp"), Coep::UnsafeNone);
        assert_eq!(c("require-corp x"), Coep::UnsafeNone);
        assert_eq!(c("require-corp;"), Coep::UnsafeNone);
        assert_eq!(c("\"require-corp\""), Coep::UnsafeNone);
        assert_eq!(c("unknown"), Coep::UnsafeNone);
        // Repetida: nada.
        let two = h(&[("cross-origin-embedder-policy", "require-corp"), ("cross-origin-embedder-policy", "require-corp")]);
        assert_eq!(coep(&two, true), Coep::UnsafeNone);
        // Fuera de un contexto seguro no cuenta.
        assert_eq!(coep(&h(&[("cross-origin-embedder-policy", "require-corp")]), false), Coep::UnsafeNone);
        let p = |v: &str| coop(&h(&[("cross-origin-opener-policy", v)]), true);
        assert_eq!(p("same-origin"), Coop::SameOrigin);
        assert_eq!(p("same-origin-allow-popups"), Coop::SameOriginAllowPopups);
        assert_eq!(p("noopener-allow-popups"), Coop::NoopenerAllowPopups);
        assert_eq!(p("unsafe-none"), Coop::UnsafeNone);
        assert_eq!(p("same-origin;report-to=\"r\""), Coop::SameOrigin);
        assert_eq!(p("same-origin, unsafe-none"), Coop::UnsafeNone);
        assert!(isolated(Coop::SameOrigin, Coep::Credentialless));
        assert!(isolated(Coop::SameOrigin, Coep::RequireCorp));
        assert!(!isolated(Coop::SameOriginAllowPopups, Coep::RequireCorp));
        assert!(!isolated(Coop::SameOrigin, Coep::UnsafeNone));
    }

    thread_local! {
        /// Pasos del analizador de structured fields (cada byte mirado y cada clave comparada).
        pub(super) static WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn work(f: impl FnOnce()) -> usize {
        WORK.with(|w| w.set(0));
        f();
        WORK.with(|w| w.get())
    }

    /// Una cabecera enorme con miles de claves cuesta lo que mide, no su cuadrado, y sigue valiendo
    /// (sin tope que la convierta en "no declarada").
    #[test]
    fn permissions_policy_work_is_linear_and_bounded() {
        let me = o("https://a.com");
        let dict = |n: usize| (0..n).map(|i| format!("k{i}=()")).collect::<Vec<_>>().join(", ") + ", cross-origin-isolated=()";
        let declared = |v: &str| declared_allowlist(&h(&[("permissions-policy", v)]), Feature::CrossOriginIsolated, &me);
        let steps = |v: &str| work(|| assert_eq!(declared(v), Some(Allowlist::default())));
        let (small, big) = (dict(100), dict(1500));
        let (s, b) = (steps(&small), steps(&big));
        assert!(b <= 4 * big.len() && b * small.len() <= 2 * s * big.len(), "{s} pasos para {} bytes, {b} para {}", small.len(), big.len());
        // 17 KiB con `=()` al final: el rasgo queda quitado. Y 40 000 claves (unos 300 KiB, mas de lo
        // que deja pasar la red), lineal.
        let k17 = dict(2000);
        assert!(k17.len() > 17 * 1024, "{}", k17.len());
        assert!(steps(&k17) <= 4 * k17.len());
        let huge = dict(40_000);
        assert!(steps(&huge) <= 4 * huge.len());
        // La politica de un documento la mira una vez por rasgo, haya o no grupo aislado.
        let (hs, rasgos) = (h(&[("permissions-policy", &huge)]), Feature::ALL.len());
        assert!(work(|| assert!(!Policy::top(&hs, &me).enabled(Feature::CrossOriginIsolated))) <= 4 * rasgos * huge.len());
    }

    #[test]
    fn corp_with_embedder_policy() {
        let a = o("https://a.com");
        let x = u("https://b.com/x.png");
        let none = h(&[]);
        let cross = h(&[("cross-origin-resource-policy", "cross-origin")]);
        let same_site = h(&[("cross-origin-resource-policy", "same-site")]);
        assert!(corp_allows(&a, &x, &none, Coep::UnsafeNone, true, false).is_ok());
        assert_eq!(corp_allows(&a, &x, &none, Coep::RequireCorp, false, false), Err(BlockReason::Corp));
        assert!(corp_allows(&a, &x, &cross, Coep::RequireCorp, true, false).is_ok());
        assert!(corp_allows(&a, &u("https://a.com/y"), &none, Coep::RequireCorp, true, false).is_ok());
        // `credentialless`: sin credenciales no hace falta CORP; con ellas, si.
        assert!(corp_allows(&a, &x, &none, Coep::Credentialless, false, false).is_ok());
        assert_eq!(corp_allows(&a, &x, &none, Coep::Credentialless, true, false), Err(BlockReason::Corp));
        assert!(corp_allows(&a, &u("https://cdn.a.com/x"), &same_site, Coep::RequireCorp, true, false).is_ok());
        assert_eq!(corp_allows(&a, &x, &same_site, Coep::RequireCorp, true, false), Err(BlockReason::Corp));
        // Marcos.
        let doc = h(&[("cross-origin-embedder-policy", "require-corp")]);
        let doc_cross = h(&[("cross-origin-embedder-policy", "credentialless"), ("cross-origin-resource-policy", "cross-origin")]);
        let frame = u("https://b.com/f.html");
        assert!(frame_response_allowed(Coep::UnsafeNone, &a, &frame, &none).is_ok());
        assert_eq!(frame_response_allowed(Coep::RequireCorp, &a, &u("https://a.com/f"), &none), Err(BlockReason::Coep));
        assert!(frame_response_allowed(Coep::RequireCorp, &a, &u("https://a.com/f"), &doc).is_ok());
        assert_eq!(frame_response_allowed(Coep::RequireCorp, &a, &frame, &doc), Err(BlockReason::Corp));
        assert_eq!(frame_response_allowed(Coep::Credentialless, &a, &frame, &doc), Err(BlockReason::Corp));
        assert!(frame_response_allowed(Coep::Credentialless, &a, &frame, &doc_cross).is_ok());
        assert!(frame_response_allowed(Coep::RequireCorp, &a, &u("data:text/html,x"), &none).is_ok());
        // Workers.
        assert!(worker_allowed(Coep::UnsafeNone, &frame, &none).is_ok());
        assert_eq!(worker_allowed(Coep::RequireCorp, &frame, &none), Err(BlockReason::Coep));
        assert!(worker_allowed(Coep::RequireCorp, &frame, &doc).is_ok());
        assert!(worker_allowed(Coep::Credentialless, &frame, &doc).is_ok());
    }

    fn page(url: &str, headers: &[(&str, &str)]) -> (Url, Headers) {
        (Url::parse(url).unwrap(), h(headers))
    }
    fn top(d: (Url, Headers)) -> Isolation {
        Isolation::top(&d.0, &d.1)
    }

    const COI: &[(&str, &str)] = &[("cross-origin-opener-policy", "same-origin"), ("cross-origin-embedder-policy", "require-corp")];

    #[test]
    fn top_level_documents() {
        // Con la politica de sus propias cabeceras.
        let capable = |url: &str, headers: &[(&str, &str)]| {
            let (url, hs) = page(url, headers);
            Isolation::top(&url, &hs).capability(&Policy::top(&hs, &url.origin()))
        };
        assert!(capable("https://a.example/", COI) && top(page("https://a.example/", COI)).coep == Coep::RequireCorp);
        // COEP sin COOP: politica de peticiones, pero sin grupo aislado.
        let i = top(page("https://a.example/", &COI[1..]));
        assert!(!capable("https://a.example/", &COI[1..]) && !i.cluster && i.coep == Coep::RequireCorp);
        // Contexto no seguro: nada, ni COOP ni COEP por separado.
        let i = top(page("http://a.example/", COI));
        assert!(!capable("http://a.example/", COI) && !i.cluster && i.coep == Coep::UnsafeNone);
        let (_, hs) = page("http://a.example/", COI);
        assert_eq!((coop(&hs, false), coep(&hs, false)), (Coop::UnsafeNone, Coep::UnsafeNone));
        assert_eq!((coop(&hs, true), coep(&hs, true)), (Coop::SameOrigin, Coep::RequireCorp));
        assert!(!Isolation::opens_cluster(&u("http://a.example/"), &hs) && Isolation::opens_cluster(&u("https://a.example/"), &hs));
        // Loopback es seguro.
        assert!(capable("http://127.0.0.1:8000/", COI));
        // La cabecera `Permissions-Policy` puede quitar la capacidad.
        let mut h = COI.to_vec();
        h.push(("permissions-policy", "cross-origin-isolated=()"));
        assert!(top(page("https://a.example/", &h)).cluster && !capable("https://a.example/", &h));
    }

    #[test]
    fn frames_follow_permissions_policy() {
        let t = top(page("https://a.example/", COI));
        let (a, b) = (o("https://a.example/"), o("https://b.example/f"));
        let doc = Headers::new();
        let policy = Policy::top(&doc, &a);
        let frame = |parent: &Isolation, url: &str, origin: &Origin, allow: &str| {
            let container = Container::new(allow, false, &a, &o(url));
            Isolation::frame(parent, &u(url), &doc).capability(&policy.frame(&a, &container, origin, &doc))
        };
        assert!(frame(&t, "https://a.example/f", &a, ""));
        assert!(!frame(&t, "https://b.example/f", &b, ""));
        assert!(frame(&t, "https://b.example/f", &b, "cross-origin-isolated"));
        // Un documento sin red hereda COEP.
        assert_eq!(Isolation::frame(&t, &u("data:text/html,x"), &doc).coep, Coep::RequireCorp);
        // Sin grupo aislado arriba, nada abajo.
        let plain = top(page("https://a.example/", &[]));
        assert!(!frame(&plain, "https://a.example/f", &a, ""));
    }
}
