//! Utilidades de texto de la edicion (recortes y espacios de HTML). `rsm-engine` las reexporta en
//! su `util`.

/// Recorta a `max` bytes sin partir un caracter.
pub fn truncate(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Como `String::trim`, con los espacios de HTML.
pub fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_ascii_whitespace())
}

/// Espacios contiguos reducidos a uno y sin los de los extremos.
pub fn collapse(s: &str) -> String {
    s.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_keeps_characters() {
        assert_eq!(truncate("año", 2), "a");
        assert_eq!(truncate("año", 3), "añ");
    }
}
