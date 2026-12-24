//! La respuesta de un service worker a un evento `fetch`, juzgada contra la peticion que hizo el
//! cliente. El hilo no es de fiar: nada de lo que dice decide el origen ni lo que se puede leer.

use crate::op;
use rsm_idb::tlv::Item;
use rsm_url::Url;

/// Tipo de la respuesta que dice dar el hilo (`Response.type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Basic,
    Cors,
    /// Construida por el script.
    Default,
    Opaque,
    OpaqueRedirect,
}

/// Lo que llego en `RESPOND`.
#[derive(Debug)]
pub struct Answer {
    pub kind: Kind,
    pub status: u16,
    pub status_text: String,
    pub url: String,
    pub redirected: bool,
    pub headers: Vec<(String, String)>,
    pub has_body: bool,
    /// Numero de la respuesta opaca que el navegador guarda por el.
    pub parked: Option<u64>,
}

/// Principio de la marca con la que el navegador numera una opaca que guarda.
pub const PARKED_MARK: &str = "rsm-parked-";

/// Lee un `RESPOND` que ya paso [`op::check`]. `None`: no es una respuesta que se pueda dar
/// (`Response.error()` o un tipo desconocido).
pub fn parse(l: &[Item]) -> Option<Answer> {
    let text = |i: usize| l.get(i).and_then(op::text).unwrap_or_default();
    let kind = match text(2).as_str() {
        "basic" => Kind::Basic,
        "cors" => Kind::Cors,
        "default" => Kind::Default,
        "opaque" => Kind::Opaque,
        "opaqueredirect" => Kind::OpaqueRedirect,
        _ => return None,
    };
    let pair = |h: &Item| {
        let h = h.list()?;
        Some((op::text(h.first()?)?, op::text(h.get(1)?)?))
    };
    let parked = text(9).split(',').find_map(|m| m.strip_prefix(PARKED_MARK)?.parse().ok());
    Some(Answer {
        kind,
        status: l.get(3)?.uint().and_then(|s| u16::try_from(s).ok())?,
        status_text: text(4),
        url: text(5),
        redirected: l.get(6)?.bool()?,
        headers: l.get(7)?.list()?.iter().map(pair).collect::<Option<_>>()?,
        has_body: l.get(8)?.bool()?,
        parked,
    })
}

/// Que se hace con una respuesta.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Se entrega lo que manda el hilo, como de `url`.
    Supplied { url: Url },
    /// Se entrega la opaca que el navegador guarda con ese numero; sin ella, la red.
    Parked(Option<u64>),
    /// Error de red.
    Refuse,
}

/// `url`, `mode` y `redirect`: los de la peticion que hizo el cliente, de origen `origin`.
pub fn judge(a: &Answer, url: &Url, origin: &str, mode: &str, redirect: &str) -> Verdict {
    if a.redirected && redirect != "follow" {
        return Verdict::Refuse;
    }
    match a.kind {
        // Del hilo no sale ni un byte de una opaca: o la que el navegador guarda o la de la red.
        Kind::Opaque if mode == "no-cors" => return Verdict::Parked(a.parked),
        Kind::Opaque => return Verdict::Refuse,
        // La redireccion de una navegacion: la `Location` es la que el navegador vio.
        Kind::OpaqueRedirect if mode == "navigate" && !a.has_body => return Verdict::Parked(a.parked),
        Kind::OpaqueRedirect if redirect == "manual" && !a.has_body => return Verdict::Supplied { url: url.clone() },
        Kind::OpaqueRedirect => return Verdict::Refuse,
        _ => {}
    }
    let token = |n: &str| !n.is_empty() && n.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c));
    let value = |v: &str| !v.contains(['\r', '\n', '\0']);
    if !(200..=599).contains(&a.status) || !value(&a.status_text) || !a.headers.iter().all(|(n, v)| token(n) && value(v)) {
        return Verdict::Refuse;
    }
    // Una construida por el script no tiene URL: es la pedida.
    if a.kind == Kind::Default || a.url.is_empty() {
        return if a.redirected { Verdict::Refuse } else { Verdict::Supplied { url: url.clone() } };
    }
    let Ok(from) = Url::parse(&a.url) else { return Verdict::Refuse };
    let allowed = match a.kind {
        Kind::Basic => from.origin().serialize() == origin,
        _ => mode != "same-origin" && matches!(from.scheme(), "http" | "https"),
    };
    if allowed { Verdict::Supplied { url: from } } else { Verdict::Refuse }
}
