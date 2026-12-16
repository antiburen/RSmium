//! Utilidades: URL `data:`, base64 y conversion de colores.

use rsm_css::AbsColor;
use rsm_gfx::Color;

pub(crate) fn base64(s: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in s {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Contenido de una URL `data:`: (tipo MIME completo, bytes).
pub(crate) fn data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, body) = rest.split_once(',')?;
    let body = body.split('#').next().unwrap_or("");
    let raw = rsm_url::percent::percent_decode(body.as_bytes());
    let trimmed = meta.trim_end();
    let cut = trimmed.len().saturating_sub(6);
    let b64 = trimmed.get(cut..).is_some_and(|t| t.eq_ignore_ascii_case("base64"));
    if b64 {
        let mime = trimmed[..cut].trim_end().trim_end_matches(';');
        return Some((mime.to_string(), base64(&raw)?));
    }
    let mime = if trimmed.is_empty() { "text/plain;charset=US-ASCII" } else { trimmed };
    Some((mime.to_string(), raw))
}

pub(crate) fn color(c: AbsColor) -> Color {
    let [r, g, b, a] = c.to_rgba8();
    Color::rgba(r, g, b, a)
}

/// Recorta a `max` bytes sin partir un caracter.
pub(crate) fn truncate(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Como `String::trim`, con los espacios de HTML.
pub(crate) fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_ascii_whitespace())
}

/// Espacios contiguos reducidos a uno y sin los de los extremos.
pub(crate) fn collapse(s: &str) -> String {
    s.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_urls() {
        assert_eq!(data_url("data:text/css,a%20b"), Some(("text/css".into(), b"a b".to_vec())));
        assert_eq!(data_url("data:image/png;base64,aG9sYQ=="), Some(("image/png".into(), b"hola".to_vec())));
        assert_eq!(data_url("data:image/svg+xml;charset=utf8,%3Csvg%3E"), Some(("image/svg+xml;charset=utf8".into(), b"<svg>".to_vec())));
        assert_eq!(data_url("data:sin-coma"), None);
        assert_eq!(data_url("data:x;base64,%%%"), None);
        assert_eq!(data_url("data:,x").unwrap().1, b"x");
    }

    #[test]
    fn truncation_keeps_characters() {
        assert_eq!(truncate("año", 2), "a");
        assert_eq!(truncate("año", 3), "añ");
    }
}
