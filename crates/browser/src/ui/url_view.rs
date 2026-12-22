//! Como se ensena una URL a quien tiene que fiarse de ella (omnibox, globo de estado, pestanas y
//! listas): sin usuario ni clave, con el dominio registrable siempre a la vista y destacado, y lo
//! demas recortado a su alrededor. El dominio va en punycode, como en la URL.

use crate::omnibox::display_url;
use crate::ui::{Painter, origin};
use rsm_gfx::{Color, Rect};
use rsm_url::Url;

/// Caracteres que se miran como mucho de cada trozo: mas no caben en ninguna pantalla.
const MAX_PART: usize = 2048;

/// Una URL partida en lo que se ensena.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    /// Esquema a la vista (`blob:https://`, `ftp://`); vacio en http y https.
    pub scheme: String,
    /// Subdominios, con su punto.
    pub sub: String,
    /// Dominio registrable, o el host entero si no lo tiene; vacio si la URL no tiene host.
    pub domain: String,
    /// Puerto, ruta, consulta y fragmento; la URL entera si no tiene host.
    pub rest: String,
}

/// Los primeros caracteres de `s` (hasta [`MAX_PART`]).
fn head(s: &str) -> String {
    s.chars().take(MAX_PART).collect()
}

/// Los ultimos.
fn tail(s: &str) -> String {
    let skip = s.len().saturating_sub(MAX_PART);
    let start = (skip..=s.len()).find(|&i| s.is_char_boundary(i)).unwrap_or(s.len());
    s[start..].to_string()
}

impl Shown {
    pub(crate) fn of(u: &Url) -> Shown {
        // El de un `blob:` es el de dentro.
        if u.scheme() == "blob"
            && let Some(inner) = Url::parse(u.path()).ok().filter(|i| matches!(i.scheme(), "http" | "https"))
        {
            let mut shown = Shown::of(&inner);
            shown.scheme = format!("blob:{}://", inner.scheme());
            return shown;
        }
        let text = display_url(u);
        if let Some(host) = u.host_str().filter(|h| !h.is_empty()) {
            let skip = if matches!(u.scheme(), "http" | "https") { 0 } else { u.scheme().len() + 3 };
            if let Some(rest) = text.get(skip..).and_then(|t| t.strip_prefix(host)) {
                let start = origin::kept_start(host);
                return Shown { scheme: text[..skip].to_string(), sub: tail(&host[..start]), domain: tail(&host[start..]), rest: head(rest) };
            }
        }
        Shown { rest: head(&text), ..Shown::default() }
    }

    pub(crate) fn text(&self) -> String {
        [self.scheme.as_str(), &self.sub, &self.domain, &self.rest].concat()
    }

    /// El puerto, si lo lleva: el principio de `rest`.
    fn port_len(&self) -> usize {
        match self.rest.strip_prefix(':') {
            Some(r) if !self.domain.is_empty() => 1 + r.bytes().take_while(u8::is_ascii_digit).count(),
            _ => 0,
        }
    }

    /// Lo que no puede faltar: el dominio y su puerto.
    pub(crate) fn essential(&self) -> String {
        [self.domain.as_str(), &self.rest[..self.port_len()]].concat()
    }

    /// Recortada a lo que `fits` admite. Se sacrifica, por este orden: el final de la ruta, el
    /// principio de los subdominios, el esquema y, si ni el dominio cabe, su principio (nunca el
    /// final, que es lo que dice de quien es).
    pub(crate) fn fit(&self, fits: impl Fn(&str) -> bool) -> Shown {
        let mut out = self.clone();
        if fits(&out.text()) {
            return out;
        }
        if out.domain.is_empty() {
            out.rest = cut_end(&self.rest, &fits);
            return out;
        }
        let (port, path) = self.rest.split_at(self.port_len());
        let host = [self.scheme.as_str(), &self.sub, &self.domain, port].concat();
        if fits(&host) {
            out.rest = [port, &cut_end(path, |p| fits(&[host.as_str(), p].concat()))].concat();
            return out;
        }
        out.rest = port.to_string();
        let essential = self.essential();
        if fits(&[self.scheme.as_str(), "\u{2026}", &essential].concat()) && !self.sub.is_empty() {
            out.sub = cut_start(&self.sub, |s| fits(&[self.scheme.as_str(), s, &essential].concat()));
            return out;
        }
        out.sub.clear();
        if fits(&[self.scheme.as_str(), &essential].concat()) {
            return out;
        }
        out.scheme.clear();
        if !fits(&essential) {
            out.domain = cut_start(&self.domain, |d| fits(&[d, port].concat()));
        }
        out
    }

    /// Pinta en la linea base `base`: el dominio en `strong` y lo demas en `dim`.
    pub(crate) fn paint<H: Copy>(&self, p: &mut Painter<H>, x: f32, base: f32, size: f32, strong: Color, dim: Color) {
        if self.domain.is_empty() {
            p.text(&self.rest, x, base, size, strong, false);
            return;
        }
        let mut x = x;
        for (part, color) in [(&self.scheme, dim), (&self.sub, dim), (&self.domain, strong), (&self.rest, dim)] {
            x += p.text(part, x, base, size, color, false);
        }
    }
}

/// `s` entero si cabe; si no, su principio y puntos suspensivos (o nada).
fn cut_end(s: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(s) {
        return s.to_string();
    }
    let ends: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    let cut = |n: usize| format!("{}\u{2026}", &s[..ends.get(n).copied().unwrap_or(s.len())]);
    let n = last_that(ends.len(), |n| fits(&cut(n)));
    if fits(&cut(n)) { cut(n) } else { String::new() }
}

/// `s` entero si cabe; si no, puntos suspensivos y su final.
pub(crate) fn cut_start(s: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(s) {
        return s.to_string();
    }
    let starts: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    let cut = |n: usize| format!("\u{2026}{}", &s[starts.len().checked_sub(n).and_then(|i| starts.get(i)).copied().unwrap_or(s.len())..]);
    cut(last_that(starts.len(), |n| fits(&cut(n))))
}

/// El mayor `n` de `0..=max` que cumple `ok`, que deja de cumplirse a partir de alguno; 0 si
/// ninguno.
fn last_that(max: usize, ok: impl Fn(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (0, max);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if ok(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// La URL en una linea de anchura `width`, con la medida de `p`.
pub(crate) fn fit<H: Copy>(u: &Url, p: &Painter<H>, size: f32, width: f32) -> String {
    Shown::of(u).fit(|t| p.fonts.measure(t, size, false) <= width).text()
}

/// Como [`fit`] para un texto que es una URL (un origen guardado); si no lo es, tal cual.
pub(crate) fn fit_str<H: Copy>(url: &str, p: &Painter<H>, size: f32, width: f32) -> String {
    Url::parse(url).map_or_else(|_| url.to_string(), |u| fit(&u, p, size, width))
}

/// Para donde no se sabe la anchura (el titulo de la ventana): unos 64 caracteres.
pub(crate) fn short(u: &Url) -> String {
    Shown::of(u).fit(|t| t.chars().count() <= 64).text()
}

/// La URL que se edita en el omnibox: entera, pero sin usuario ni clave.
pub(crate) fn editable(u: &Url) -> String {
    let mut u = u.clone();
    if u.has_credentials() {
        u.strip_credentials();
    }
    u.as_str().to_string()
}

/// Una URL entera dentro de `r`, en un color.
pub(crate) fn text_in<H: Copy>(p: &mut Painter<H>, url: &str, r: Rect, size: f32, c: Color) -> f32 {
    let shown = fit_str(url, p, size, r.w);
    p.text_in(&shown, r, size, c, false, crate::ui::Align::Left)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Anchura de prueba: un caracter, una unidad.
    fn at(url: &str, width: usize) -> Shown {
        Shown::of(&Url::parse(url).unwrap()).fit(|s| s.chars().count() <= width)
    }

    fn parts(url: &str, width: usize) -> (String, String, String, String) {
        let s = at(url, width);
        (s.scheme, s.sub, s.domain, s.rest)
    }

    fn of(scheme: &str, sub: &str, domain: &str, rest: &str) -> (String, String, String, String) {
        (scheme.into(), sub.into(), domain.into(), rest.into())
    }

    #[test]
    fn the_registrable_domain_is_never_cut_away() {
        let spoof = "https://accounts.google.com.attacker.example/signin/very/long/path";
        assert_eq!(parts(spoof, 200), of("", "accounts.google.com.", "attacker.example", "/signin/very/long/path"));
        // Primero la ruta, despues los subdominios, al final el propio dominio por la izquierda.
        assert_eq!(at(spoof, 40).text(), "accounts.google.com.attacker.example/si\u{2026}");
        assert_eq!(at(spoof, 36).text(), "accounts.google.com.attacker.example");
        assert_eq!(parts(spoof, 24), of("", "\u{2026}le.com.", "attacker.example", ""));
        assert_eq!(parts(spoof, 17), of("", "\u{2026}", "attacker.example", ""));
        assert_eq!(parts(spoof, 16), of("", "", "attacker.example", ""));
        assert_eq!(parts(spoof, 10), of("", "", "\u{2026}r.example", ""));
    }

    #[test]
    fn ports_addresses_and_long_labels() {
        assert_eq!(at("http://login.bank.co.uk:8443/x", 18).text(), "\u{2026}n.bank.co.uk:8443");
        assert_eq!(parts("http://192.168.100.200:8080/a", 30), of("", "", "192.168.100.200", ":8080/a"));
        assert_eq!(parts("http://[2001:db8::1]:8080/a", 18), of("", "", "[2001:db8::1]", ":8080"));
        let long = format!("https://{}.example/p", "a".repeat(63));
        assert_eq!(at(&long, 20).text(), format!("\u{2026}{}.example", "a".repeat(11)));
        // Punycode, tal cual va en la URL.
        assert_eq!(parts("https://www.b\u{fc}cher.example/", 80), of("", "www.", "xn--bcher-kva.example", ""));
    }

    #[test]
    fn credentials_bidi_and_other_schemes() {
        // El usuario no se ensena: es lo primero que se usa para enganar.
        let user = "https://accounts.google.com:secret@attacker.example/";
        assert_eq!(parts(user, 80), of("", "", "attacker.example", ""));
        assert_eq!(editable(&Url::parse(user).unwrap()), "https://attacker.example/");
        // Las marcas de direccion y los invisibles de la ruta no se descodifican; las letras si.
        let bidi = at("https://a.example/%E2%80%AE%D7%90%E2%80%8B", 80);
        assert_eq!(bidi.rest, "/%E2%80%AE\u{5d0}%E2%80%8B");
        assert_eq!(parts("blob:https://x.attacker.example/1234", 80), of("blob:https://", "x.", "attacker.example", "/1234"));
        assert_eq!(at("blob:https://accounts.google.com.attacker.example/1234", 33).text(), "blob:https://\u{2026}om.attacker.example");
        assert_eq!(parts("ftp://files.a.example/x", 80), of("ftp://", "files.", "a.example", "/x"));
        // Sin host se ve el principio.
        assert_eq!(at("data:text/html,https://accounts.google.com", 14).text(), "data:text/htm\u{2026}");
        assert_eq!(parts("file:///C:/a.txt", 80), of("", "", "", "file:///C:/a.txt"));
    }

    #[test]
    fn short_titles_keep_the_domain() {
        let u = Url::parse(&format!("https://{}.attacker.example/{}", "google.com".repeat(9), "p".repeat(100))).unwrap();
        let s = short(&u);
        assert!(s.chars().count() <= 64 && s.starts_with('\u{2026}') && s.ends_with(".attacker.example"), "{s}");
    }
}
