//! Analisis especulativo: mientras el parser espera a un script, se mira por delante el HTML
//! ya recibido y se piden las hojas, los scripts clasicos y las imagenes que aparecen, como el
//! "preload scanner" de Chrome. Las respuestas se guardan hasta que el elemento de verdad las
//! pide (ver `Doc::start`); las que nadie reclama se descartan al terminar el analisis.
//!
//! El escaner no construye nada: reconoce etiquetas de apertura y sus atributos, salta
//! comentarios y el texto de `script`, `style`, `textarea`, `title`, `noscript` y `template`, y
//! se equivoca a favor de pedir de menos (`srcset`, `<picture>`, `loading=lazy`, `referrerpolicy` y
//! modulos no se adelantan).

use crate::host::Priority;
use std::borrow::Cow;

/// Bytes de una etiqueta a medias que se guardan entre trozos; mas, y se descarta.
const MAX_PENDING: usize = 16 << 10;

/// Recurso que el documento pedira.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Found {
    Base(String),
    /// `<meta http-equiv=Content-Security-Policy>`: rige lo que se adelante despues, como en
    /// Chrome (aunque el parser aun no haya llegado).
    Csp(String),
    /// `<meta name=referrer>`: la politica de lo que se adelante despues, como la del parser.
    Referrer(String),
    Sheet {
        href: String,
        media: Option<String>,
        cors: Option<String>,
        nonce: String,
    },
    /// `nonce`: el del elemento (para decidir con la CSP si se adelanta y con que listas).
    Script {
        src: String,
        cors: Option<String>,
        nonce: String,
        /// Con `async` o `defer`, detras; o lo que diga `fetchpriority`.
        priority: Priority,
    },
    Image {
        src: String,
        cors: Option<String>,
        priority: Priority,
    },
}

#[derive(Default)]
enum Mode {
    #[default]
    Data,
    Comment,
    /// Texto hasta `</nombre`.
    Raw(&'static str),
}

#[derive(Default)]
pub(crate) struct Scanner {
    mode: Mode,
    pending: Vec<u8>,
    /// Dentro de `<picture>`: la imagen la elige un `<source>`.
    picture: u32,
    /// Codificacion del documento, si ya se sabe: con ella se leen los valores de los atributos.
    pub encoding: Option<rsm_html::Encoding>,
}

impl Scanner {
    /// Anade bytes del documento y apunta lo que aparezca en ellos.
    pub fn feed(&mut self, data: &[u8], out: &mut Vec<Found>) {
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(data);
        let mut i = 0;
        while i < buf.len() {
            match self.mode {
                Mode::Comment => match find(&buf[i..], b"-->") {
                    Some(at) => {
                        i += at + 3;
                        self.mode = Mode::Data;
                    }
                    None => {
                        i = buf.len().saturating_sub(2).max(i);
                        break;
                    }
                },
                Mode::Raw(name) => match find_end_tag(&buf[i..], name) {
                    Some(at) => {
                        i += at;
                        self.mode = Mode::Data;
                    }
                    None => {
                        i = buf.len().saturating_sub(name.len() + 2).max(i);
                        break;
                    }
                },
                Mode::Data => {
                    let Some(lt) = buf[i..].iter().position(|b| *b == b'<') else {
                        i = buf.len();
                        break;
                    };
                    i += lt;
                    let rest = &buf[i..];
                    if rest.len() < 4 {
                        break;
                    }
                    if rest.starts_with(b"<!--") {
                        i += 4;
                        self.mode = Mode::Comment;
                        continue;
                    }
                    if !rest[1].is_ascii_alphabetic() && rest[1] != b'/' {
                        i += 1;
                        continue;
                    }
                    let Some(len) = tag_len(rest) else { break };
                    self.tag(&rest[..len], out);
                    i += len;
                }
            }
        }
        if i < buf.len() && buf.len() - i <= MAX_PENDING {
            self.pending = buf[i..].to_vec();
        }
    }

    fn tag(&mut self, tag: &[u8], out: &mut Vec<Found>) {
        let end = tag.get(1) == Some(&b'/');
        let body = &tag[if end { 2 } else { 1 }..tag.len() - 1];
        let name_len = body.iter().position(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>').unwrap_or(body.len());
        let name = String::from_utf8_lossy(&body[..name_len]).to_ascii_lowercase();
        if end {
            if name == "picture" {
                self.picture = self.picture.saturating_sub(1);
            }
            return;
        }
        let attrs = attributes(&body[name_len..], self.encoding.filter(|e| e.is_ascii_compatible()));
        let get = |n: &str| attrs.iter().find(|a| a.0 == n).map(|a| a.1.clone());
        match &*name {
            "base" => {
                if let Some(h) = get("href") {
                    out.push(Found::Base(h));
                }
            }
            "meta" => {
                if get("http-equiv").is_some_and(|h| h.trim().eq_ignore_ascii_case("content-security-policy"))
                    && let Some(c) = get("content")
                {
                    out.push(Found::Csp(c));
                }
                if get("name").is_some_and(|n| n.trim().eq_ignore_ascii_case("referrer"))
                    && let Some(c) = get("content")
                {
                    out.push(Found::Referrer(c));
                }
            }
            "link" => {
                let rel = get("rel").unwrap_or_default().to_ascii_lowercase();
                let has = |w: &str| rel.split_ascii_whitespace().any(|r| r == w);
                let css = get("type").is_none_or(|t| matches!(&*t.trim().to_ascii_lowercase(), "" | "text/css"));
                if has("stylesheet")
                    && !has("noreferrer")
                    && !has("alternate")
                    && css
                    && get("disabled").is_none()
                    && get("referrerpolicy").is_none()
                    && let Some(href) = get("href").filter(|h| !h.trim().is_empty())
                {
                    out.push(Found::Sheet { href, media: get("media"), cors: get("crossorigin"), nonce: get("nonce").unwrap_or_default() });
                }
            }
            "script" => {
                let classic = get("type").is_none_or(|t| is_js(&t)) && get("nomodule").is_none();
                if classic
                    && get("referrerpolicy").is_none()
                    && let Some(src) = get("src").filter(|s| !s.trim().is_empty())
                {
                    let later = get("async").is_some() || get("defer").is_some();
                    let hint = Priority::hint(get("fetchpriority").as_deref());
                    let priority = hint.unwrap_or(if later { Priority::Low } else { Priority::Auto });
                    out.push(Found::Script { src, cors: get("crossorigin"), nonce: get("nonce").unwrap_or_default(), priority });
                }
                self.mode = Mode::Raw("script");
            }
            "img" => {
                let lazy = get("loading").is_some_and(|l| l.trim().eq_ignore_ascii_case("lazy"));
                if self.picture == 0
                    && !lazy
                    && get("srcset").is_none()
                    && get("referrerpolicy").is_none()
                    && let Some(src) = get("src").filter(|s| !s.trim().is_empty())
                {
                    let priority = Priority::hint(get("fetchpriority").as_deref()).unwrap_or_default();
                    out.push(Found::Image { src, cors: get("crossorigin"), priority });
                }
            }
            "picture" => self.picture += 1,
            "style" => self.mode = Mode::Raw("style"),
            "textarea" => self.mode = Mode::Raw("textarea"),
            "title" => self.mode = Mode::Raw("title"),
            // Con scripts, su contenido es texto; sin ellos el escaner no se usa.
            "noscript" => self.mode = Mode::Raw("noscript"),
            "template" => self.mode = Mode::Raw("template"),
            "xmp" => self.mode = Mode::Raw("xmp"),
            "plaintext" => self.mode = Mode::Raw("\u{0}"),
            _ => {}
        }
    }
}

fn is_js(t: &str) -> bool {
    let t = t.trim().to_ascii_lowercase();
    matches!(
        &*t,
        "" | "text/javascript" | "application/javascript" | "text/ecmascript" | "application/ecmascript" | "application/x-javascript" | "text/jscript"
    )
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Posicion de `</nombre` seguido de un separador, sin distinguir mayusculas.
fn find_end_tag(hay: &[u8], name: &str) -> Option<usize> {
    let n = name.as_bytes();
    let mut i = 0;
    while let Some(at) = hay[i..].iter().position(|b| *b == b'<') {
        let s = &hay[i + at..];
        if s.len() < n.len() + 3 {
            return None;
        }
        if s[1] == b'/' && s[2..2 + n.len()].eq_ignore_ascii_case(n) && matches!(s[2 + n.len()], b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
            return Some(i + at);
        }
        i += at + 1;
    }
    None
}

/// Longitud de la etiqueta que empieza en `s[0] == b'<'`, hasta su `>` (fuera de comillas).
fn tag_len(s: &[u8]) -> Option<usize> {
    let mut quote = None;
    for (i, &b) in s.iter().enumerate().skip(1) {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => {
                // Solo abre comillas tras `=`.
                if s[..i].iter().rev().find(|c| !c.is_ascii_whitespace()) == Some(&b'=') {
                    quote = Some(b);
                }
            }
            None if b == b'>' => return Some(i + 1),
            None => {}
        }
        if i > MAX_PENDING {
            // Demasiado larga: se abandona (y con ella lo que se guardaba).
            return None;
        }
    }
    None
}

fn attributes(mut s: &[u8], encoding: Option<rsm_html::Encoding>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    while out.len() < 64 {
        while let [b, rest @ ..] = s
            && (b.is_ascii_whitespace() || *b == b'/')
        {
            s = rest;
        }
        if s.is_empty() {
            break;
        }
        let n = s.iter().position(|b| b.is_ascii_whitespace() || *b == b'=' || *b == b'>' || *b == b'/').unwrap_or(s.len()).max(1);
        let name = String::from_utf8_lossy(&s[..n]).to_ascii_lowercase();
        s = &s[n..];
        while let [b, rest @ ..] = s
            && b.is_ascii_whitespace()
        {
            s = rest;
        }
        let mut value = Cow::Borrowed("");
        if let [b'=', rest @ ..] = s {
            s = rest;
            while let [b, rest @ ..] = s
                && b.is_ascii_whitespace()
            {
                s = rest;
            }
            let (v, rest) = match s {
                [q @ (b'"' | b'\''), rest @ ..] => {
                    let e = rest.iter().position(|b| b == q).unwrap_or(rest.len());
                    (&rest[..e], &rest[(e + 1).min(rest.len())..])
                }
                _ => {
                    let e = s.iter().position(|b| b.is_ascii_whitespace() || *b == b'>').unwrap_or(s.len());
                    (&s[..e], &s[e..])
                }
            };
            value = match encoding {
                Some(e) if !v.is_ascii() => Cow::Owned(rsm_html::encoding::decode_without_bom(v, e)),
                _ => String::from_utf8_lossy(v),
            };
            s = rest;
        }
        if !out.iter().any(|a: &(String, String)| a.0 == name) {
            out.push((name, entities(&value)));
        }
    }
    out
}

/// Las referencias de caracteres que aparecen en URL.
fn entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find(';').filter(|e| *e <= 10);
        let decoded = end.and_then(|e| {
            let name = &rest[1..e];
            let c = match name {
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "lt" => Some('<'),
                "gt" => Some('>'),
                _ => name
                    .strip_prefix('#')
                    .and_then(|n| match n.strip_prefix(['x', 'X']) {
                        Some(h) => u32::from_str_radix(h, 16).ok(),
                        None => n.parse().ok(),
                    })
                    .and_then(char::from_u32),
            };
            c.map(|c| (c, e + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(chunks: &[&str]) -> Vec<Found> {
        let mut s = Scanner::default();
        let mut out = Vec::new();
        for c in chunks {
            s.feed(c.as_bytes(), &mut out);
        }
        out
    }

    #[test]
    fn finds_resources_across_chunks_and_skips_text() {
        let html = "<!DOCTYPE html><base href='/b/'><link rel=\"preload stylesheet\" href=\"a.css?x=1&amp;y=2\" media=print>\
            <!-- <img src=no.png> --><script>var s = '<img src=no2.png>';</script ><script src=b.js crossorigin></script>\
            <script type=module src=m.js></script><style>p{background:url(x.png)}</style><img alt='a > b' src=\"c.png\">\
            <img src=lazy.png loading=lazy><picture><source srcset=s.png><img src=p.png></picture><img srcset=x.png src=y.png>\
            <textarea><img src=t.png></TEXTAREA><IMG SRC=d.png>";
        let want = vec![
            Found::Base("/b/".into()),
            Found::Sheet { href: "a.css?x=1&y=2".into(), media: Some("print".into()), cors: None, nonce: String::new() },
            Found::Script { src: "b.js".into(), cors: Some(String::new()), nonce: String::new(), priority: Priority::Auto },
            Found::Image { src: "c.png".into(), cors: None, priority: Priority::Auto },
            Found::Image { src: "d.png".into(), cors: None, priority: Priority::Auto },
        ];
        assert_eq!(scan(&[html]), want);
        // El mismo documento en trozos de cualquier tamano.
        for size in [1, 3, 7, 64] {
            let chunks: Vec<&str> = html.as_bytes().chunks(size).map(|c| std::str::from_utf8(c).unwrap()).collect();
            assert_eq!(scan(&chunks), want, "trozos de {size}");
        }
    }

    #[test]
    fn referrer_policies_are_reported_or_leave_the_element_to_the_parser() {
        let html = "<meta name=Referrer content=no-referrer><img src=a.png referrerpolicy=origin>\
            <script src=b.js referrerpolicy=origin></script><link rel=stylesheet href=c.css referrerpolicy=origin><link rel='stylesheet noreferrer' href=e.css><img src=d.png>";
        assert_eq!(scan(&[html]), [Found::Referrer("no-referrer".into()), Found::Image { src: "d.png".into(), cors: None, priority: Priority::Auto }]);
    }

    #[test]
    fn hostile_input_is_bounded() {
        let mut s = Scanner::default();
        let mut out = Vec::new();
        let long = format!("<img src=\"{}", "a".repeat(100_000));
        s.feed(long.as_bytes(), &mut out);
        s.feed(b"\"><img src=ok.png>", &mut out);
        assert!(s.pending.len() <= MAX_PENDING);
        assert!(out.len() <= 1);
        assert_eq!(entities("&#xZZ;&#1114112;&amp"), "&#xZZ;&#1114112;&amp");
    }
}
