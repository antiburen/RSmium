//! Segmentacion de texto (UAX 29): grafemas extendidos y palabras.

use super::{gcb, grapheme_break, incb, is_extended_pictographic, wb, word_break};

/// Estado incremental para fronteras de grafema.
#[derive(Clone, Copy, Default)]
struct GState {
    prev: u8,
    ri: u32,
    /// 0 nada, 1 tras ExtPict Extend*, 2 tras ExtPict Extend* ZWJ.
    emoji: u8,
    /// 0 nada, 1 tras consonante [Extend|Linker]*, 2 ademas con algun Linker.
    conj: u8,
    started: bool,
}

impl GState {
    /// Decide si hay frontera antes de `c` y actualiza el estado.
    fn step(&mut self, c: u32) -> bool {
        let cur = grapheme_break(c);
        let ext = is_extended_pictographic(c);
        let ic = incb(c);
        let brk = if !self.started {
            true
        } else {
            let p = self.prev;
            if p == gcb::CR && cur == gcb::LF {
                false
            } else if matches!(p, gcb::CN | gcb::CR | gcb::LF) || matches!(cur, gcb::CN | gcb::CR | gcb::LF) {
                true
            } else if p == gcb::L && matches!(cur, gcb::L | gcb::V | gcb::LV | gcb::LVT)
                || matches!(p, gcb::LV | gcb::V) && matches!(cur, gcb::V | gcb::T)
                || matches!(p, gcb::LVT | gcb::T) && cur == gcb::T
                || matches!(cur, gcb::EX | gcb::ZWJ | gcb::SM)
                || p == gcb::PP
                || ic == 2 && self.conj == 2
                || self.emoji == 2 && ext
            {
                false
            } else {
                !(p == gcb::RI && cur == gcb::RI && self.ri % 2 == 1)
            }
        };
        // Actualiza estado.
        self.emoji = if ext || self.emoji == 1 && cur == gcb::EX {
            1
        } else if self.emoji == 1 && cur == gcb::ZWJ {
            2
        } else {
            0
        };
        self.conj = match ic {
            2 => 1,
            1 if self.conj >= 1 => 2,
            3 if self.conj >= 1 => self.conj,
            _ => 0,
        };
        self.ri = if cur == gcb::RI { self.ri + 1 } else { 0 };
        self.prev = cur;
        self.started = true;
        brk
    }
}

/// Fronteras de grafema (desplazamientos en bytes), incluidos 0 y `len`.
pub fn grapheme_boundaries(text: &str) -> Vec<usize> {
    let mut v = Vec::with_capacity(text.len() + 1);
    let mut st = GState::default();
    for (i, c) in text.char_indices() {
        if st.step(c as u32) {
            v.push(i);
        }
    }
    v.push(text.len());
    if text.is_empty() {
        v.truncate(1);
    }
    v
}

/// Siguiente frontera de grafema estrictamente despues de `at` (o `len`).
pub fn next_grapheme_boundary(text: &str, at: usize) -> usize {
    let mut st = GState::default();
    // Se reconstruye el estado desde el inicio del grafema anterior conocido: por sencillez,
    // se retrocede hasta un control o hasta 64 caracteres.
    let start = back_safe(text, at);
    for (i, c) in text[start..].char_indices() {
        let i = i + start;
        let b = st.step(c as u32);
        if b && i > at {
            return i;
        }
    }
    text.len()
}

/// Frontera de grafema anterior estrictamente antes de `at` (o 0).
pub fn prev_grapheme_boundary(text: &str, at: usize) -> usize {
    let start = back_safe(text, at.saturating_sub(1));
    let mut st = GState::default();
    let mut last = start;
    for (i, c) in text[start..].char_indices() {
        let i = i + start;
        if i >= at {
            break;
        }
        if st.step(c as u32) {
            last = i;
        }
    }
    last
}

fn back_safe(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    // Retrocede hasta despues de un salto de linea o a lo sumo 256 bytes de caracteres
    // que no sean regionales (las banderas necesitan contar desde su inicio).
    let mut i = at;
    let mut n = 0;
    for (k, c) in text[..at].char_indices().rev() {
        if c == '\n' || c == '\r' {
            return k + c.len_utf8();
        }
        n += 1;
        i = k;
        if n > 256 && grapheme_break(c as u32) != gcb::RI {
            break;
        }
    }
    if n <= 256 { 0 } else { i }
}

fn is_ign(w: u8) -> bool {
    matches!(w, wb::EXTEND | wb::FO | wb::ZWJ)
}
fn ahletter(w: u8) -> bool {
    w == wb::LE || w == wb::HL
}
fn midnumletq(w: u8) -> bool {
    w == wb::MB || w == wb::SQ
}

/// Fronteras de palabra (UAX 29), incluidos 0 y `len`.
pub fn word_boundaries(text: &str) -> Vec<usize> {
    let ch: Vec<(usize, u32)> = text.char_indices().map(|(i, c)| (i, c as u32)).collect();
    let n = ch.len();
    let p: Vec<u8> = ch.iter().map(|c| word_break(c.1)).collect();
    let mut out = Vec::with_capacity(n + 1);
    if n == 0 {
        out.push(0);
        return out;
    }
    out.push(0);
    // Indice "efectivo": ultimo no ignorable en o antes de k (los ignorables se pegan al anterior).
    let mut eff_prev = vec![usize::MAX; n];
    let mut last = usize::MAX;
    for k in 0..n {
        if !is_ign(p[k]) || last == usize::MAX || matches!(p[last], wb::CR | wb::LF | wb::NL) {
            last = k;
        }
        eff_prev[k] = last;
    }
    let next_eff = |k: usize| -> Option<usize> {
        let mut j = k + 1;
        while j < n && is_ign(p[j]) {
            j += 1;
        }
        if j < n { Some(j) } else { None }
    };
    // RI efectivos consecutivos que terminan en cada caracter efectivo.
    let mut ri_count = vec![0u32; n];
    for k in 0..n {
        if p[k] == wb::RI && eff_prev[k] == k {
            ri_count[k] = 1 + if k > 0 { ri_count[eff_prev[k - 1]] } else { 0 };
        }
    }
    for i in 1..n {
        let raw_prev = p[i - 1];
        let cur = p[i];
        let brk = 'r: {
            if raw_prev == wb::CR && cur == wb::LF {
                break 'r false;
            }
            if matches!(raw_prev, wb::NL | wb::CR | wb::LF) || matches!(cur, wb::NL | wb::CR | wb::LF) {
                break 'r true;
            }
            if raw_prev == wb::ZWJ && is_extended_pictographic(ch[i].1) {
                break 'r false;
            }
            if raw_prev == wb::WSEG && cur == wb::WSEG {
                break 'r false;
            }
            if is_ign(cur) {
                break 'r false;
            }
            let a = eff_prev[i - 1];
            let pa = p[a];
            let pb = if a > 0 { Some(p[eff_prev[a - 1]]) } else { None };
            let nx = next_eff(i).map(|j| p[j]);
            if ahletter(pa) && ahletter(cur) {
                break 'r false;
            }
            if ahletter(pa) && (cur == wb::ML || midnumletq(cur)) && nx.is_some_and(ahletter) {
                break 'r false;
            }
            if pb.is_some_and(ahletter) && (pa == wb::ML || midnumletq(pa)) && ahletter(cur) {
                break 'r false;
            }
            if pa == wb::HL && cur == wb::SQ {
                break 'r false;
            }
            if pa == wb::HL && cur == wb::DQ && nx == Some(wb::HL) {
                break 'r false;
            }
            if pb == Some(wb::HL) && pa == wb::DQ && cur == wb::HL {
                break 'r false;
            }
            if pa == wb::NU && cur == wb::NU || ahletter(pa) && cur == wb::NU || pa == wb::NU && ahletter(cur) {
                break 'r false;
            }
            if pb == Some(wb::NU) && (pa == wb::MN || midnumletq(pa)) && cur == wb::NU {
                break 'r false;
            }
            if pa == wb::NU && (cur == wb::MN || midnumletq(cur)) && nx == Some(wb::NU) {
                break 'r false;
            }
            if pa == wb::KA && cur == wb::KA {
                break 'r false;
            }
            if (ahletter(pa) || matches!(pa, wb::NU | wb::KA | wb::EX)) && cur == wb::EX {
                break 'r false;
            }
            if pa == wb::EX && (ahletter(cur) || matches!(cur, wb::NU | wb::KA)) {
                break 'r false;
            }
            if pa == wb::RI && cur == wb::RI {
                // Cuenta RI efectivos consecutivos antes de i.
                break 'r ri_count[a].is_multiple_of(2);
            }
            true
        };
        if brk {
            out.push(ch[i].0);
        }
    }
    out.push(text.len());
    out
}

/// Segmentos de palabra con indicador de si contienen letras o numeros.
pub fn words(text: &str) -> Vec<(std::ops::Range<usize>, bool)> {
    let b = word_boundaries(text);
    b.windows(2)
        .map(|w| {
            let s = &text[w[0]..w[1]];
            let is_word = s.chars().any(|c| {
                let p = word_break(c as u32);
                ahletter(p) || matches!(p, wb::NU | wb::KA | wb::EX) || c.is_alphanumeric()
            });
            (w[0]..w[1], is_word)
        })
        .collect()
}
