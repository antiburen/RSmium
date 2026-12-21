//! Lo que el visor necesita de los programas de fuente incrustados y que `rsm-text` no expone:
//! subtablas `cmap` concretas de TrueType, el juego de caracteres y la codificacion de CFF, y una
//! envoltura sfnt minima para que `rsm-text` lea un CFF desnudo (`/FontFile3 /Type1C`).
//!
//! Todo lee con comprobacion de limites; un programa danado da `None`, nunca un panico.

use crate::names;
use std::collections::HashMap;

fn u8_at(d: &[u8], o: usize) -> Option<u8> {
    d.get(o).copied()
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*d.get(o)?, *d.get(o + 1)?]))
}

fn i16_at(d: &[u8], o: usize) -> Option<i16> {
    u16_at(d, o).map(|v| v as i16)
}

fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*d.get(o)?, *d.get(o + 1)?, *d.get(o + 2)?, *d.get(o + 3)?]))
}

/// Subtabla `(plataforma, codificacion)` de una tabla `cmap`: posicion de su inicio.
pub fn cmap_subtable(cmap: &[u8], platform: u16, encoding: u16) -> Option<usize> {
    let n = u16_at(cmap, 2)? as usize;
    for i in 0..n.min(256) {
        let r = 4 + i * 8;
        if u16_at(cmap, r)? == platform && u16_at(cmap, r + 2)? == encoding {
            let off = u32_at(cmap, r + 4)? as usize;
            if off < cmap.len() {
                return Some(off);
            }
        }
    }
    None
}

/// Glifo de `code` en la subtabla que empieza en `off` (formatos 0, 4, 6 y 12).
pub fn cmap_lookup(cmap: &[u8], off: usize, code: u32) -> Option<u16> {
    let fmt = u16_at(cmap, off)?;
    let gid = match fmt {
        0 => {
            if code > 255 {
                return None;
            }
            u8_at(cmap, off + 6 + code as usize)? as u16
        }
        4 => {
            if code > 0xFFFF {
                return None;
            }
            let c = code as u16;
            let segs = (u16_at(cmap, off + 6)? / 2) as usize;
            let ends = off + 14;
            let starts = ends + segs * 2 + 2;
            let deltas = starts + segs * 2;
            let ranges = deltas + segs * 2;
            // Busqueda binaria del primer segmento con fin >= c.
            let (mut lo, mut hi) = (0usize, segs);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if u16_at(cmap, ends + mid * 2)? < c {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo >= segs {
                return None;
            }
            let start = u16_at(cmap, starts + lo * 2)?;
            if c < start {
                return None;
            }
            let delta = u16_at(cmap, deltas + lo * 2)?;
            let ro = u16_at(cmap, ranges + lo * 2)? as usize;
            if ro == 0 {
                c.wrapping_add(delta)
            } else {
                let at = ranges + lo * 2 + ro + (c - start) as usize * 2;
                let g = u16_at(cmap, at)?;
                if g == 0 { 0 } else { g.wrapping_add(delta) }
            }
        }
        6 => {
            let first = u16_at(cmap, off + 6)? as u32;
            let count = u16_at(cmap, off + 8)? as u32;
            if code < first || code - first >= count {
                return None;
            }
            u16_at(cmap, off + 10 + (code - first) as usize * 2)?
        }
        12 => {
            let n = u32_at(cmap, off + 12)? as usize;
            let (mut lo, mut hi) = (0usize, n.min(cmap.len() / 12));
            while lo < hi {
                let mid = (lo + hi) / 2;
                let g = off + 16 + mid * 12;
                let (s, e) = (u32_at(cmap, g)?, u32_at(cmap, g + 4)?);
                if code < s {
                    hi = mid;
                } else if code > e {
                    lo = mid + 1;
                } else {
                    let base = u32_at(cmap, g + 8)?;
                    return u16::try_from(base.checked_add(code - s)?).ok().filter(|&g| g != 0);
                }
            }
            return None;
        }
        _ => return None,
    };
    (gid != 0).then_some(gid)
}

/// INDEX de CFF: posiciones de sus elementos y fin.
struct Index {
    /// Desplazamientos absolutos `count + 1`.
    offsets: Vec<usize>,
    end: usize,
}

impl Index {
    fn parse(d: &[u8], at: usize) -> Option<Index> {
        let count = u16_at(d, at)? as usize;
        if count == 0 {
            return Some(Index { offsets: Vec::new(), end: at + 2 });
        }
        let osz = u8_at(d, at + 2)? as usize;
        if !(1..=4).contains(&osz) {
            return None;
        }
        let base = at + 3 + (count + 1) * osz - 1;
        let mut offsets = Vec::with_capacity(count + 1);
        for i in 0..=count {
            let mut v = 0usize;
            for k in 0..osz {
                v = (v << 8) | u8_at(d, at + 3 + i * osz + k)? as usize;
            }
            offsets.push(base.checked_add(v)?);
        }
        let end = *offsets.last()?;
        if end > d.len() || offsets.windows(2).any(|w| w[0] > w[1]) {
            return None;
        }
        Some(Index { offsets, end })
    }

    fn len(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    fn get<'a>(&self, d: &'a [u8], i: usize) -> Option<&'a [u8]> {
        d.get(*self.offsets.get(i)?..*self.offsets.get(i + 1)?)
    }
}

/// Operadores de un DICT de CFF con sus operandos (`12 x` como `1200 + x`).
fn parse_dict(d: &[u8], f: &mut dyn FnMut(u16, &[f64])) -> Option<()> {
    let mut ops: Vec<f64> = Vec::new();
    let mut i = 0usize;
    while i < d.len() {
        let b = d[i];
        match b {
            0..=21 => {
                let op = if b == 12 {
                    i += 1;
                    1200 + u8_at(d, i)? as u16
                } else {
                    b as u16
                };
                f(op, &ops);
                ops.clear();
                i += 1;
            }
            28 => {
                ops.push(i16_at(d, i + 1)? as f64);
                i += 3;
            }
            29 => {
                ops.push(u32_at(d, i + 1)? as i32 as f64);
                i += 5;
            }
            30 => {
                // Real en nibbles.
                let mut s = String::new();
                i += 1;
                'n: while i < d.len() {
                    for nib in [d[i] >> 4, d[i] & 15] {
                        match nib {
                            0..=9 => s.push((b'0' + nib) as char),
                            0xa => s.push('.'),
                            0xb => s.push('E'),
                            0xc => s.push_str("E-"),
                            0xe => s.push('-'),
                            0xf => {
                                i += 1;
                                break 'n;
                            }
                            _ => {}
                        }
                    }
                    i += 1;
                    if s.len() > 64 {
                        return None;
                    }
                }
                ops.push(s.parse().unwrap_or(0.0));
            }
            32..=246 => {
                ops.push(b as f64 - 139.0);
                i += 1;
            }
            247..=250 => {
                ops.push((b as f64 - 247.0) * 256.0 + u8_at(d, i + 1)? as f64 + 108.0);
                i += 2;
            }
            251..=254 => {
                ops.push(-(b as f64 - 251.0) * 256.0 - u8_at(d, i + 1)? as f64 - 108.0);
                i += 2;
            }
            _ => return None,
        }
        if ops.len() > 48 {
            return None;
        }
    }
    Some(())
}

/// Lo que el visor usa de un CFF: numero de glifos, nombres (si no es CID), codificacion propia y
/// matriz de la fuente.
#[derive(Debug, Default)]
pub struct CffInfo {
    pub glyphs: u16,
    pub cid: bool,
    pub matrix: [f64; 6],
    by_name: HashMap<Vec<u8>, u16>,
    /// Trabajo del analisis: glifos recorridos y bytes de los nombres copiados (lo cobra quien
    /// carga la fuente).
    pub work: u64,
    /// Codificacion propia: codigo -> glifo (0 = ninguno).
    pub builtin: Option<Box<[u16; 256]>>,
}

impl CffInfo {
    pub fn glyph(&self, name: &[u8]) -> Option<u16> {
        self.by_name.get(name).copied()
    }
}

fn sid_name<'a>(d: &'a [u8], strings: &Index, sid: usize) -> Option<&'a [u8]> {
    if sid < names::CFF_STRINGS.len() { Some(names::CFF_STRINGS[sid].as_bytes()) } else { strings.get(d, sid - names::CFF_STRINGS.len()) }
}

/// Lee la informacion de un CFF (el primer tipo de letra del conjunto).
pub fn cff_info(d: &[u8]) -> Option<CffInfo> {
    let hdr = u8_at(d, 2)? as usize;
    let names_ix = Index::parse(d, hdr)?;
    let tops = Index::parse(d, names_ix.end)?;
    let strings = Index::parse(d, tops.end)?;
    let top = tops.get(d, 0)?;
    let (mut charset, mut encoding, mut charstrings) = (0usize, 0usize, None);
    let mut cid = false;
    let mut matrix = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];
    parse_dict(top, &mut |op, a| match op {
        15 => charset = a.first().map_or(0, |&v| v.max(0.0) as usize),
        16 => encoding = a.first().map_or(0, |&v| v.max(0.0) as usize),
        17 => charstrings = a.first().map(|&v| v.max(0.0) as usize),
        1230 => cid = true,
        1207 if a.len() == 6 && a.iter().all(|v| v.is_finite()) => matrix.copy_from_slice(a),
        _ => {}
    })?;
    let cs = Index::parse(d, charstrings?)?;
    let n = cs.len().min(u16::MAX as usize);
    let mut info = CffInfo { glyphs: n as u16, cid, matrix, ..Default::default() };
    // Juego de caracteres: SID (o CID) de cada glifo desde el 1.
    let mut sids: Vec<usize> = vec![0; n];
    match charset {
        0 => {
            for (g, s) in sids.iter_mut().enumerate() {
                *s = if g < 229 { g } else { 0 };
            }
        }
        1 | 2 => {}
        off => {
            let fmt = u8_at(d, off)?;
            let mut p = off + 1;
            let mut g = 1usize;
            while g < n {
                match fmt {
                    0 => {
                        sids[g] = u16_at(d, p)? as usize;
                        p += 2;
                        g += 1;
                    }
                    1 | 2 => {
                        let first = u16_at(d, p)? as usize;
                        let left = if fmt == 1 { u8_at(d, p + 2)? as usize } else { u16_at(d, p + 2)? as usize };
                        p += if fmt == 1 { 3 } else { 4 };
                        for k in 0..=left {
                            if g >= n {
                                break;
                            }
                            sids[g] = first + k;
                            g += 1;
                        }
                    }
                    _ => break,
                }
            }
        }
    }
    if !cid {
        // Cada SID se mira una vez: muchos glifos con la misma cadena larga no copian ni
        // resumen la cadena cada vez (el trabajo queda en lo que ocupan las cadenas).
        let mut seen = std::collections::HashSet::with_capacity(n.min(4096));
        for (g, &s) in sids.iter().enumerate() {
            info.work += 1;
            if !seen.insert(s) {
                continue;
            }
            if let Some(name) = sid_name(d, &strings, s) {
                info.work += name.len() as u64;
                info.by_name.entry(name.to_vec()).or_insert(g as u16);
            }
        }
        let mut enc = Box::new([0u16; 256]);
        match encoding {
            0 => {
                for (code, name) in names::STANDARD.iter().enumerate() {
                    if let Some(g) = info.glyph(name.as_bytes()) {
                        enc[code] = g;
                    }
                }
            }
            1 => {}
            off => {
                let fmt = u8_at(d, off)?;
                let mut p = off + 1;
                match fmt & 0x7f {
                    0 => {
                        let nc = u8_at(d, p)? as usize;
                        p += 1;
                        for g in 1..=nc {
                            let code = u8_at(d, p)? as usize;
                            p += 1;
                            if g < n {
                                enc[code] = g as u16;
                            }
                        }
                    }
                    1 => {
                        let nr = u8_at(d, p)? as usize;
                        p += 1;
                        let mut g = 1usize;
                        for _ in 0..nr {
                            let first = u8_at(d, p)? as usize;
                            let left = u8_at(d, p + 1)? as usize;
                            p += 2;
                            for k in 0..=left {
                                if first + k < 256 && g < n {
                                    enc[first + k] = g as u16;
                                }
                                g += 1;
                            }
                        }
                    }
                    _ => {}
                }
                if fmt & 0x80 != 0 {
                    let ns = u8_at(d, p)? as usize;
                    p += 1;
                    for _ in 0..ns {
                        let code = u8_at(d, p)? as usize;
                        let sid = u16_at(d, p + 1)? as usize;
                        p += 3;
                        if let Some(g) = sid_name(d, &strings, sid).and_then(|nm| info.glyph(nm)) {
                            enc[code] = g;
                        }
                    }
                }
            }
        }
        info.builtin = Some(enc);
    }
    Some(info)
}

/// Envuelve un CFF desnudo en un sfnt minimo (`CFF `, `head`, `maxp`) que `rsm-text` sabe leer.
pub fn wrap_cff(cff: &[u8], glyphs: u16) -> Vec<u8> {
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    let mut maxp = vec![0u8; 6];
    maxp[0..4].copy_from_slice(&0x0000_5000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&glyphs.to_be_bytes());
    let tables: [(&[u8; 4], &[u8]); 3] = [(b"CFF ", cff), (b"head", &head), (b"maxp", &maxp)];
    let mut out = Vec::with_capacity(cff.len() + 128);
    out.extend_from_slice(b"OTTO");
    out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    out.extend_from_slice(&[0, 32, 0, 1, 0, 16]);
    let mut off = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        out.extend_from_slice(*tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(off as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        off += data.len().div_ceil(4) * 4;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(4) * 4, 0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmap_format_4() {
        // Un segmento 'A'..'C' -> 10..12 y el de cierre 0xFFFF.
        let mut t = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
        let sub: Vec<u8> =
            [4u16, 32, 0, 4, 4, 1, 0, 0x43, 0xFFFF, 0, 0x41, 0xFFFF, (10i32 - 0x41) as u16, 1, 0, 0].iter().flat_map(|v| v.to_be_bytes()).collect();
        t.extend_from_slice(&sub);
        let off = cmap_subtable(&t, 3, 1).unwrap();
        assert_eq!(cmap_lookup(&t, off, 0x41), Some(10));
        assert_eq!(cmap_lookup(&t, off, 0x43), Some(12));
        assert_eq!(cmap_lookup(&t, off, 0x44), None);
        assert_eq!(cmap_lookup(&t, off, 0x1_0000), None);
        assert_eq!(cmap_subtable(&t, 3, 0), None);
        // Tabla truncada: nada, sin panico.
        assert_eq!(cmap_lookup(&t[..20], off, 0x41), None);
    }

    #[test]
    fn cff_dict_numbers() {
        let mut got = Vec::new();
        // 100 (0xef), -100 (0x1b... via 251), 1000 (28), 0.001 real, op 17; luego 12 7.
        let d = [0xef, 0xfb, 0x00, 28, 0x03, 0xe8, 30, 0xa0, 0x01, 0xff, 17, 0x8b, 12, 7];
        parse_dict(&d, &mut |op, a| got.push((op, a.to_vec()))).unwrap();
        assert_eq!(got[0].0, 17);
        assert_eq!(got[0].1[..3], [100.0, -108.0, 1000.0]);
        assert!((got[0].1[3] - 0.001).abs() < 1e-9);
        assert_eq!(got[1], (1207, vec![0.0]));
        assert!(parse_dict(&[255], &mut |_, _| {}).is_none());
    }

    #[test]
    fn broken_cff_is_none() {
        assert!(cff_info(&[]).is_none());
        assert!(cff_info(&[1, 0, 4, 1, 0, 1, 1]).is_none());
        let w = wrap_cff(&[1, 2, 3], 3);
        assert_eq!(&w[..4], b"OTTO");
    }
}
