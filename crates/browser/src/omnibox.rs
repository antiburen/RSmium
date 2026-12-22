//! Omnibox: sugerencias locales (historial y marcadores), autocompletado en linea y
//! presentacion de la URL. Nada de lo escrito sale de la maquina hasta pulsar Intro.

use crate::app::nav::{Input, classify};
use crate::profile::Profile;
use crate::strings as s;
use crate::ui::edit::TextEdit;
use rsm_url::Url;

/// Sugerencias maximas.
const MAX_SUGGESTIONS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SugKind {
    Url,
    Search,
    History,
    Bookmark,
}

#[derive(Clone, Debug)]
pub struct Suggestion {
    pub kind: SugKind,
    /// Texto principal (URL visible o consulta).
    pub text: String,
    /// Texto secundario (titulo o "Buscar con...").
    pub detail: String,
    /// Destino.
    pub url: String,
    /// Texto que se pone en el omnibox al seleccionarla.
    pub fill: String,
}

#[derive(Default)]
pub struct Omnibox {
    pub edit: TextEdit,
    pub focused: bool,
    /// Lo que escribio el usuario (sin el autocompletado).
    pub typed: String,
    pub suggestions: Vec<Suggestion>,
    pub selected: usize,
    pub popup: bool,
}

/// URL tal como se muestra: sin `https://`/`http://` y sin la barra final sola.
pub fn display_url(u: &Url) -> String {
    let mut clean = u.clone();
    if clean.has_credentials() {
        clean.strip_credentials();
    }
    let u = &clean;
    let full = u.as_str();
    let mut t = match u.scheme() {
        "https" | "http" => full.split_once("://").map_or(full, |x| x.1).to_string(),
        _ => full.to_string(),
    };
    if u.path() == "/" && u.query().is_none() && u.fragment().is_none() && t.ends_with('/') {
        t.pop();
    }
    readable(&t)
}

/// Caracteres que no se ensenan descodificados, como en Chrome: los de control, los invisibles,
/// los que cambian el orden del texto, los espacios raros y los candados.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{a0}' | '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{1680}' | '\u{2000}'..='\u{200f}' | '\u{2028}'..='\u{202f}'
            | '\u{205f}'..='\u{206f}' | '\u{2800}' | '\u{3000}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
            | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1d173}'..='\u{1d17a}' | '\u{1f50f}'..='\u{1f513}'
            | '\u{e0000}'..='\u{e0fff}')
}

/// Descodifica las secuencias `%XX` que forman texto UTF-8 legible. Las que no (bytes sueltos
/// de otra codificacion, caracteres de control) se dejan como estan: asi lo mostrado sigue
/// siendo la direccion real.
fn readable(t: &str) -> String {
    let b = t.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let escape = |i: usize| match b.get(i..i + 3) {
        Some([b'%', h, l]) => hex(*h).zip(hex(*l)).map(|(h, l)| h << 4 | l),
        _ => None,
    };
    let (mut out, mut i) = (String::with_capacity(t.len()), 0);
    while i < b.len() {
        // Una racha de secuencias seguidas se descodifica junta.
        let mut run = Vec::new();
        while let Some(v) = escape(i + run.len() * 3) {
            run.push(v);
        }
        if run.is_empty() {
            let n = t[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&t[i..i + n]);
            i += n;
            continue;
        }
        let mut k = 0;
        while k < run.len() {
            let valid = match std::str::from_utf8(&run[k..]) {
                Ok(s) => s,
                Err(e) => std::str::from_utf8(&run[k..k + e.valid_up_to()]).unwrap_or(""),
            };
            match valid.chars().next() {
                Some(c) if !hidden(c) => {
                    out.push(c);
                    k += c.len_utf8();
                }
                // Byte suelto o caracter que no se ensena: tal cual estaba escrito.
                _ => {
                    out.push_str(&t[i + k * 3..i + k * 3 + 3]);
                    k += 1;
                }
            }
        }
        i += run.len() * 3;
    }
    out
}

fn strip(u: &str) -> &str {
    let u = u.split_once("://").map_or(u, |x| x.1);
    u.strip_prefix("www.").unwrap_or(u)
}

pub fn suggest(text: &str, profile: &Profile, incognito: bool) -> Vec<Suggestion> {
    let t = text.trim();
    if t.is_empty() {
        return Vec::new();
    }
    let (engine, _) = profile.settings.engine();
    let mut out = Vec::new();
    match classify(t) {
        Some(Input::Url(u)) => {
            out.push(Suggestion { kind: SugKind::Url, text: display_url(&u), detail: String::new(), url: u.as_str().into(), fill: t.into() })
        }
        Some(Input::Search(q)) => out.push(Suggestion {
            kind: SugKind::Search,
            text: q.clone(),
            detail: s::search_with(&engine),
            url: profile.settings.search_url(&q),
            fill: t.into(),
        }),
        None => {}
    }
    let lower = t.to_lowercase();
    let terms: Vec<&str> = lower.split_whitespace().collect();
    let mut cands: Vec<(i64, Suggestion)> = Vec::new();
    let now = crate::profile::now();
    let matches = |url: &str, title: &str| {
        let u = url.to_lowercase();
        let ti = title.to_lowercase();
        terms.iter().all(|term| u.contains(term) || ti.contains(term))
    };
    let _ = incognito;
    for e in profile.history.entries() {
        if !matches(&e.url, &e.title) {
            continue;
        }
        let prefix = strip(&e.url).to_lowercase().starts_with(&lower);
        let age_days = (now - e.last_visit).max(0) / 86_400;
        let score = i64::from(e.typed) * 20 + i64::from(e.visits.min(1000)) * 2 + if prefix { 200 } else { 0 } + (30 - age_days.min(30));
        let u = Url::parse(&e.url).ok();
        cands.push((
            score,
            Suggestion {
                kind: SugKind::History,
                text: u.as_ref().map(display_url).unwrap_or_else(|| e.url.clone()),
                detail: if e.title == e.url { String::new() } else { e.title.clone() },
                url: e.url.clone(),
                fill: e.url.clone(),
            },
        ));
    }
    for b in &profile.bookmarks {
        if !matches(&b.url, &b.title) {
            continue;
        }
        let prefix = strip(&b.url).to_lowercase().starts_with(&lower);
        let u = Url::parse(&b.url).ok();
        cands.push((
            150 + if prefix { 200 } else { 0 },
            Suggestion {
                kind: SugKind::Bookmark,
                text: u.as_ref().map(display_url).unwrap_or_else(|| b.url.clone()),
                detail: b.title.clone(),
                url: b.url.clone(),
                fill: b.url.clone(),
            },
        ));
    }
    cands.sort_by_key(|c| std::cmp::Reverse(c.0));
    let mut seen: Vec<String> = out.iter().map(|x| x.url.clone()).collect();
    for (score, c) in cands {
        if seen.contains(&c.url) {
            continue;
        }
        seen.push(c.url.clone());
        // Un prefijo de servidor conocido gana a la busqueda (como en Chrome).
        if score >= 200 && out.len() == 1 && out[0].kind == SugKind::Search && !t.contains(' ') {
            out.insert(0, c);
        } else {
            out.push(c);
        }
        if out.len() >= MAX_SUGGESTIONS {
            break;
        }
    }
    out
}

/// Resto que completaria en linea `typed` con la sugerencia, si es prefijo.
pub fn inline_completion(typed: &str, sug: &Suggestion) -> Option<String> {
    if typed.is_empty() || typed.contains(' ') || !matches!(sug.kind, SugKind::History | SugKind::Bookmark) {
        return None;
    }
    let target = strip(&sug.url).trim_end_matches('/');
    let lt = typed.to_lowercase();
    let lt = lt.strip_prefix("www.").unwrap_or(&lt);
    if target.to_lowercase().starts_with(lt) && target.len() > lt.len() && target.is_char_boundary(lt.len()) {
        Some(target[lt.len()..].to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_and_inline() {
        let mut p = Profile::memory();
        p.history.add_visit("https://www.example.org/docs", "Documentacion", true);
        p.history.add_visit("https://rust-lang.org/", "Rust", false);
        p.toggle_bookmark("https://example.net/", "Marcador de ejemplo");
        let v = suggest("exa", &p, false);
        assert_ne!(v[0].kind, SugKind::Search, "un prefijo conocido gana a la busqueda");
        let h = v.iter().find(|x| x.kind == SugKind::History).unwrap();
        assert_eq!(inline_completion("exa", h).as_deref(), Some("mple.org/docs"));
        assert!(v.iter().any(|x| x.kind == SugKind::Search));
        assert!(v.iter().any(|x| x.kind == SugKind::Bookmark));
        let v = suggest("rust lang", &p, false);
        assert_eq!(v[0].kind, SugKind::Search);
        assert_eq!(v[0].url, "https://duckduckgo.com/?q=rust+lang");
        assert_eq!(display_url(&Url::parse("https://example.org/").unwrap()), "example.org");
        assert_eq!(display_url(&Url::parse("http://a.example/x%20y").unwrap()), "a.example/x y");
        // Lo que no es UTF-8 valido se queda como esta, igual que los caracteres de control.
        assert_eq!(display_url(&Url::parse("http://a.example/a%F1o/ca%C3%B1a%E9%C3%A9%C3?q=%0A%e2%82%ac").unwrap()), "a.example/a%F1o/caña%E9é%C3?q=%0A€");
        assert_eq!(display_url(&Url::parse("http://a.example/100%25/%zz%4").unwrap()), "a.example/100%/%zz%4");
    }
}
