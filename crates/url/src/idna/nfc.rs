//! Normalizacion NFC con tablas compactas generadas desde UnicodeData.

use super::tables::{CCC, COMPOSE, DECOMP, DECOMP_POOL};

const S_BASE: u32 = 0xAC00;
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11A7;
const L_COUNT: u32 = 19;
const V_COUNT: u32 = 21;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = V_COUNT * T_COUNT;
const S_COUNT: u32 = L_COUNT * N_COUNT;

/// Clase combinatoria canonica.
pub(crate) fn ccc(c: u32) -> u8 {
    let idx = CCC.partition_point(|e| e.0 <= c);
    if idx == 0 {
        return 0;
    }
    let (start, end, v) = CCC[idx - 1];
    if c >= start && c <= end { v } else { 0 }
}

fn decompose_into(c: u32, out: &mut Vec<u32>) {
    if (S_BASE..S_BASE + S_COUNT).contains(&c) {
        let s = c - S_BASE;
        out.push(L_BASE + s / N_COUNT);
        out.push(V_BASE + (s % N_COUNT) / T_COUNT);
        let t = s % T_COUNT;
        if t != 0 {
            out.push(T_BASE + t);
        }
        return;
    }
    match DECOMP.binary_search_by_key(&c, |e| e.0) {
        Ok(i) => {
            let (_, off, len) = DECOMP[i];
            let off = usize::from(off);
            out.extend_from_slice(&DECOMP_POOL[off..off + usize::from(len)]);
        }
        Err(_) => out.push(c),
    }
}

fn compose_pair(a: u32, b: u32) -> Option<u32> {
    if (L_BASE..L_BASE + L_COUNT).contains(&a) && (V_BASE..V_BASE + V_COUNT).contains(&b) {
        return Some(S_BASE + ((a - L_BASE) * V_COUNT + (b - V_BASE)) * T_COUNT);
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&a)
        && (a - S_BASE).is_multiple_of(T_COUNT)
        && (T_BASE + 1..T_BASE + T_COUNT).contains(&b)
    {
        return Some(a + (b - T_BASE));
    }
    COMPOSE
        .binary_search_by(|e| (e.0, e.1).cmp(&(a, b)))
        .ok()
        .map(|i| COMPOSE[i].2)
}

/// Devuelve la forma NFC de `input`.
pub(crate) fn nfc(input: &[char]) -> Vec<char> {
    let mut d: Vec<u32> = Vec::with_capacity(input.len());
    for &c in input {
        decompose_into(c as u32, &mut d);
    }
    // Orden canonico: ordenacion estable de cada tramo de no iniciales.
    let mut i = 0;
    while i < d.len() {
        if ccc(d[i]) == 0 {
            i += 1;
            continue;
        }
        let start = i;
        while i < d.len() && ccc(d[i]) != 0 {
            i += 1;
        }
        if i - start > 1 {
            d[start..i].sort_by_key(|&c| ccc(c));
        }
    }
    // Composicion canonica.
    let mut result: Vec<u32> = Vec::with_capacity(d.len());
    let mut starter: Option<usize> = None;
    let mut last_class: u16 = 256;
    for &c in &d {
        let cc = u16::from(ccc(c));
        if let Some(sp) = starter
            && (last_class < cc || last_class == 0)
            && let Some(comp) = compose_pair(result[sp], c)
        {
            result[sp] = comp;
            continue;
        }
        if cc == 0 {
            starter = Some(result.len());
        }
        last_class = cc;
        result.push(c);
    }
    result.into_iter().filter_map(char::from_u32).collect()
}

/// Indica si `input` ya esta en NFC.
pub(crate) fn is_nfc(input: &[char]) -> bool {
    if input.iter().all(|c| (*c as u32) < 0x300) {
        return true;
    }
    nfc(input) == input
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(s: &str) -> String {
        nfc(&s.chars().collect::<Vec<_>>()).into_iter().collect()
    }

    #[test]
    fn basics() {
        assert_eq!(n("a\u{300}"), "\u{e0}");
        assert_eq!(n("\u{e0}"), "\u{e0}");
        assert_eq!(n("a\u{323}\u{302}"), "\u{1ead}");
        assert_eq!(n("a\u{302}\u{323}"), "\u{1ead}");
        assert_eq!(n("\u{1100}\u{1161}\u{11a8}"), "\u{ac01}");
        assert_eq!(n("\u{ac01}"), "\u{ac01}");
        // Exclusion de composicion.
        assert_eq!(n("\u{958}"), "\u{915}\u{93c}");
        assert_eq!(n("\u{212b}"), "\u{c5}");
        assert!(!is_nfc(&['a', '\u{300}']));
    }

    #[test]
    fn many_marks() {
        let mut v = vec!['a'];
        v.extend(std::iter::repeat_n('\u{301}', 50_000));
        assert_eq!(nfc(&v).len(), 50_000);
    }
}
