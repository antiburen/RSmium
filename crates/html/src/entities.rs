//! Referencias de caracteres con nombre (tabla del HTML Standard en formato compacto).

#[path = "entities_data.rs"]
mod data;

use data::{COUNT, ENDS, NAMES, SECONDS, VALUES};

/// Longitud maxima de un nombre de la tabla, sin `&`.
pub(crate) const MAX_NAME_LEN: usize = 32;

fn name(i: usize) -> &'static [u8] {
    let start = if i == 0 { 0 } else { ENDS[i - 1] as usize };
    &NAMES.as_bytes()[start..ENDS[i] as usize]
}

/// Busca el nombre mas largo de la tabla que sea prefijo de `s` (sin `&`).
/// Devuelve la longitud consumida y los caracteres que produce.
pub(crate) fn longest_match(s: &[u8]) -> Option<(usize, char, Option<char>)> {
    let (mut lo, mut hi) = (0usize, COUNT);
    let mut best = None;
    for (k, &b) in s.iter().enumerate() {
        crate::work::add(1);
        // Dentro de [lo, hi) todos comparten los primeros k bytes; los de longitud k van primero.
        let first = lo + partition(lo..hi, |i| byte_at(i, k) < Some(b));
        let end = first + partition(first..hi, |i| byte_at(i, k) == Some(b));
        lo = first;
        hi = end;
        if lo >= hi {
            break;
        }
        if name(lo).len() == k + 1 {
            best = Some((k + 1, lo));
        }
    }
    let (len, i) = best?;
    let v = VALUES[i];
    let first = char::from_u32(v & 0x1F_FFFF)?;
    let second = match v >> 21 {
        0 => None,
        n => SECONDS.get(n as usize - 1).and_then(|&c| char::from_u32(c)),
    };
    Some((len, first, second))
}

fn byte_at(i: usize, k: usize) -> Option<u8> {
    name(i).get(k).copied()
}

/// Numero de indices iniciales de `range` que cumplen `pred` (monotono: true... false).
fn partition(range: std::ops::Range<usize>, pred: impl Fn(usize) -> bool) -> usize {
    let (mut a, mut b) = (range.start, range.end);
    while a < b {
        crate::work::add(1);
        let m = a + (b - a) / 2;
        if pred(m) { a = m + 1 } else { b = m }
    }
    a - range.start
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_bounded() {
        for i in 1..COUNT {
            crate::work::add(1);
            assert!(name(i - 1) < name(i));
        }
        assert!((0..COUNT).all(|i| name(i).len() <= MAX_NAME_LEN + 1));
    }

    #[test]
    fn lookups() {
        assert_eq!(longest_match(b"amp;x"), Some((4, '&', None)));
        assert_eq!(longest_match(b"ampx"), Some((3, '&', None)));
        assert_eq!(longest_match(b"notin;"), Some((6, '\u{2209}', None)));
        assert_eq!(longest_match(b"notit;"), Some((3, '\u{AC}', None)));
        assert_eq!(longest_match(b"NotEqualTilde;"), Some((14, '\u{2242}', Some('\u{338}'))));
        assert_eq!(longest_match(b"zz"), None);
        assert_eq!(longest_match(b""), None);
    }
}
