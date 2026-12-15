//! Public Suffix List: sufijo publico y dominio registrable (eTLD+1).
//!
//! Los datos (`data/public_suffix_list.txt`) son la lista de publicsuffix.org,
//! sujeta a la Mozilla Public License 2.0; ver la cabecera de ese archivo.
//! Se buscan por busqueda binaria directamente sobre el texto ordenado, sin indices
//! ni reservas de memoria.

use std::cmp::Ordering;

static DATA: &str = include_str!("../data/public_suffix_list.txt");

/// Numero maximo de etiquetas de una regla de la lista (comprobado en las pruebas).
const MAX_RULE_LABELS: usize = 7;

fn body() -> &'static [u8] {
    let bytes = DATA.as_bytes();
    let mut i = 0;
    while bytes[i..].starts_with(b"//") {
        match bytes[i..].iter().position(|&b| b == b'\n') {
            Some(p) => i += p + 1,
            None => return &[],
        }
    }
    &bytes[i..]
}

fn cmp_line(line: &[u8], prefix: &[u8], key: &[u8]) -> Ordering {
    line.iter().cmp(prefix.iter().chain(key.iter()))
}

fn contains(prefix: &str, key: &str) -> bool {
    let data = body();
    let (prefix, key) = (prefix.as_bytes(), key.as_bytes());
    let (mut lo, mut hi) = (0usize, data.len());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let mut start = mid;
        while start > lo && data[start - 1] != b'\n' {
            start -= 1;
        }
        let end = data[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(data.len(), |p| start + p);
        match cmp_line(&data[start..end], prefix, key) {
            Ordering::Equal => return true,
            Ordering::Less => lo = end + 1,
            Ordering::Greater => hi = start,
        }
    }
    false
}

/// Inicio del sufijo publico dentro de `d` (sin punto final) y si lo dicta una regla listada.
fn suffix_start(d: &str) -> Option<(usize, bool)> {
    if d.is_empty() || d.starts_with('[') || d.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    // Inicios de etiqueta, de la mas a la izquierda a la mas a la derecha.
    let mut starts: Vec<usize> = Vec::with_capacity(MAX_RULE_LABELS);
    let mut end = d.len();
    while starts.len() < MAX_RULE_LABELS {
        match d[..end].rfind('.') {
            Some(p) => {
                starts.push(p + 1);
                end = p;
            }
            None => {
                starts.push(0);
                break;
            }
        }
    }
    starts.reverse();
    // Las reglas de excepcion tienen prioridad sobre todas las demas.
    for &s in &starts {
        let cand = &d[s..];
        if contains("!", cand) {
            return cand.find('.').map(|p| (s + p + 1, true));
        }
    }
    for &s in &starts {
        let cand = &d[s..];
        if contains("", cand) {
            return Some((s, true));
        }
        if let Some(p) = cand.find('.')
            && contains("*.", &cand[p + 1..])
        {
            return Some((s, true));
        }
    }
    // Regla implicita "*": la ultima etiqueta.
    Some((d.rfind('.').map_or(0, |p| p + 1), false))
}

fn split_trailing_dot(domain: &str) -> &str {
    domain.strip_suffix('.').unwrap_or(domain)
}

/// Sufijo publico de `domain` (ASCII en minusculas, ya canonicalizado), como parte de la entrada.
/// Incluye la regla implicita `*`. Conserva un punto final si lo hay.
pub fn public_suffix(domain: &str) -> Option<&str> {
    let d = split_trailing_dot(domain);
    suffix_start(d).map(|(s, _)| &domain[s..])
}

/// Como [`public_suffix`] pero solo si lo dicta una regla de la lista (no la implicita `*`).
pub fn listed_public_suffix(domain: &str) -> Option<&str> {
    let d = split_trailing_dot(domain);
    match suffix_start(d) {
        Some((s, true)) => Some(&domain[s..]),
        _ => None,
    }
}

/// Dominio registrable (eTLD+1). `None` si `domain` es un sufijo publico o una IP.
pub fn registrable_domain(domain: &str) -> Option<&str> {
    let d = split_trailing_dot(domain);
    let (s, _) = suffix_start(d)?;
    if s == 0 {
        return None;
    }
    // `s - 1` es el punto que precede al sufijo.
    let before = &d[..s - 1];
    let label_start = before.rfind('.').map_or(0, |p| p + 1);
    if label_start == s - 1 {
        return None;
    }
    Some(&domain[label_start..])
}

/// Indica si `domain` es en si mismo un sufijo publico (incluida la regla implicita).
pub fn is_public_suffix(domain: &str) -> bool {
    public_suffix(domain).is_some_and(|s| s.len() == domain.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_is_sorted_and_bounded() {
        let body = std::str::from_utf8(body()).unwrap();
        let lines: Vec<&str> = body.lines().collect();
        assert!(lines.len() > 5000);
        assert!(lines.windows(2).all(|w| w[0].as_bytes() < w[1].as_bytes()));
        let max = lines
            .iter()
            .map(|l| l.trim_start_matches('!').split('.').count())
            .max()
            .unwrap();
        assert!(max <= MAX_RULE_LABELS);
        assert!(DATA.contains("MAX_LABELS 7"));
        assert!(
            DATA.starts_with(
                "// This Source Code Form is subject to the terms of the Mozilla Public"
            )
        );
    }

    #[test]
    fn rules() {
        assert_eq!(public_suffix("example.com"), Some("com"));
        assert_eq!(registrable_domain("www.example.com"), Some("example.com"));
        assert_eq!(registrable_domain("example.co.uk"), Some("example.co.uk"));
        assert_eq!(
            registrable_domain("a.b.example.co.uk"),
            Some("example.co.uk")
        );
        assert_eq!(registrable_domain("co.uk"), None);
        assert!(is_public_suffix("co.uk"));
        assert!(is_public_suffix("com"));
        assert!(!is_public_suffix("example.com"));
        // Seccion privada.
        assert_eq!(registrable_domain("foo.github.io"), Some("foo.github.io"));
        assert!(is_public_suffix("github.io"));
        // Comodin y excepcion.
        assert_eq!(public_suffix("a.b.ck"), Some("b.ck"));
        assert_eq!(public_suffix("www.ck"), Some("ck"));
        assert_eq!(registrable_domain("www.ck"), Some("www.ck"));
        assert_eq!(registrable_domain("a.www.ck"), Some("www.ck"));
        assert_eq!(public_suffix("city.kobe.jp"), Some("kobe.jp"));
        assert_eq!(public_suffix("x.y.kobe.jp"), Some("y.kobe.jp"));
        // Regla implicita.
        assert_eq!(public_suffix("foo.unknowntld"), Some("unknowntld"));
        assert_eq!(listed_public_suffix("foo.unknowntld"), None);
        assert_eq!(registrable_domain("localhost"), None);
        assert_eq!(registrable_domain("a.localhost"), Some("a.localhost"));
        // Punto final.
        assert_eq!(public_suffix("example.com."), Some("com."));
        assert_eq!(registrable_domain("www.example.com."), Some("example.com."));
        // IDN en punycode.
        assert!(is_public_suffix("xn--55qx5d.cn"));
        // IP y vacios.
        assert_eq!(registrable_domain("192.168.0.1"), None);
        assert_eq!(public_suffix(""), None);
        assert_eq!(registrable_domain(".com"), None);
        assert_eq!(registrable_domain("a..com"), None);
    }

    #[test]
    fn many_labels() {
        let d = "a.".repeat(100_000) + "example.com";
        assert_eq!(registrable_domain(&d), Some("example.com"));
    }
}
