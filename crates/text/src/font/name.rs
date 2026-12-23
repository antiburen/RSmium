//! Tabla name: familias (incluidas las localizadas), subfamilia, nombre completo y PostScript.

use super::reader::*;

/// Maximo de registros de nombre que se examinan.
const MAX_RECORDS: usize = 2048;
/// Maximo de nombres distintos guardados por categoria.
const MAX_NAMES: usize = 16;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Names {
    /// Familia tipografica (16) o, si falta, la heredada (1), en ingles si existe.
    pub family: String,
    /// Todas las familias conocidas (16, 1 y 21, en cualquier idioma), sin repetir.
    pub families: Vec<String>,
    pub subfamily: String,
    pub full_name: String,
    pub postscript_name: String,
}

fn decode(platform: u16, raw: &[u8]) -> Option<String> {
    match platform {
        0 | 3 => {
            let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            Some(String::from_utf16_lossy(&units))
        }
        1 => Some(raw.iter().map(|&b| if b < 0x80 { b as char } else { '\u{FFFD}' }).collect()),
        _ => None,
    }
}

pub fn parse(t: &[u8]) -> Names {
    let mut out = Names::default();
    let Some(count) = u16_at(t, 2) else { return out };
    let Some(str_off) = u16_at(t, 4) else { return out };
    // (prioridad, valor) por id: preferimos Windows ingles EE. UU.
    let mut best: [(i32, String); 26] = Default::default();
    for i in 0..(count as usize).min(MAX_RECORDS) {
        let r = 6 + i * 12;
        let (Some(pid), Some(eid), Some(lang), Some(nid), Some(len), Some(off)) =
            (u16_at(t, r), u16_at(t, r + 2), u16_at(t, r + 4), u16_at(t, r + 6), u16_at(t, r + 8), u16_at(t, r + 10))
        else {
            break;
        };
        if nid as usize >= best.len() {
            continue;
        }
        if !(pid == 3 && (eid == 1 || eid == 10 || eid == 0) || pid == 0 || pid == 1 && eid == 0) {
            continue;
        }
        let Some(raw) = slice(t, str_off as usize + off as usize, len as usize) else { continue };
        let Some(s) = decode(pid, raw) else { continue };
        let s = s.trim_matches(char::from(0)).trim().to_string();
        if s.is_empty() {
            continue;
        }
        if matches!(nid, 1 | 16 | 21) && !out.families.iter().any(|f| f.eq_ignore_ascii_case(&s)) && out.families.len() < MAX_NAMES {
            out.families.push(s.clone());
        }
        let prio = match (pid, lang) {
            (3, 0x409) => 4,
            (1, 0) => 3,
            (0, _) => 2,
            (3, _) => 1,
            _ => 0,
        };
        if prio > best[nid as usize].0 || best[nid as usize].1.is_empty() {
            best[nid as usize] = (prio, s);
        }
    }
    let pick = |a: usize, b: usize, best: &[(i32, String); 26]| {
        if !best[a].1.is_empty() { best[a].1.clone() } else { best[b].1.clone() }
    };
    out.family = pick(16, 1, &best);
    out.subfamily = pick(17, 2, &best);
    out.full_name = best[4].1.clone();
    out.postscript_name = best[6].1.clone();
    // La familia principal va primero.
    if let Some(p) = out.families.iter().position(|f| *f == out.family) {
        let f = out.families.remove(p);
        out.families.insert(0, f);
    }
    out
}

/// El nombre con este identificador, en ingles de EE. UU. si lo hay.
pub fn lookup(t: &[u8], id: u16) -> Option<String> {
    let count = u16_at(t, 2)? as usize;
    let str_off = u16_at(t, 4)? as usize;
    let mut found = None;
    for i in 0..count.min(MAX_RECORDS) {
        let r = 6 + i * 12;
        if u16_at(t, r + 6)? != id {
            continue;
        }
        let (pid, lang) = (u16_at(t, r)?, u16_at(t, r + 4)?);
        let (len, off) = (u16_at(t, r + 8)? as usize, u16_at(t, r + 10)? as usize);
        let text = slice(t, str_off + off, len).and_then(|raw| decode(pid, raw));
        if let Some(text) = text.filter(|s| !s.trim().is_empty()) {
            let text = text.trim().to_string();
            if (pid, lang) == (3, 0x409) {
                return Some(text);
            }
            found.get_or_insert(text);
        }
    }
    found
}
