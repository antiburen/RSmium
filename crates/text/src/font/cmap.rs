//! Tabla cmap: formatos 0, 4, 6, 10, 12, 13 y 14 (selectores de variacion).

use super::reader::*;

/// Limite de pares que se recorren al enumerar el cmap.
const MAX_ENUM: usize = 1 << 20;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Cmap {
    /// Desplazamiento absoluto de la subtabla elegida.
    sub: usize,
    format: u16,
    /// Fuente de simbolos (3,0): los caracteres se buscan tambien en F000+.
    symbol: bool,
    uvs: Option<usize>,
}

pub(crate) enum Variant {
    Default,
    Glyph(u16),
}

impl Cmap {
    pub(crate) fn parse(d: &[u8], off: usize, len: usize) -> Option<Cmap> {
        let t = slice(d, off, len)?;
        let n = u16_at(t, 2)? as usize;
        let mut best: Option<(u32, usize, u16, bool)> = None;
        let mut uvs = None;
        for i in 0..n.min(256) {
            let r = 4 + i * 8;
            let (pid, eid) = (u16_at(t, r)?, u16_at(t, r + 2)?);
            let so = u32_at(t, r + 4)? as usize;
            let Some(fmt) = u16_at(t, so) else { continue };
            if fmt == 14 {
                uvs = Some(off + so);
                continue;
            }
            if !matches!(fmt, 0 | 4 | 6 | 10 | 12 | 13) {
                continue;
            }
            let score = match (pid, eid, fmt) {
                (3, 10, 12) => 10,
                (0, 4 | 6, 12) => 9,
                (0, _, 12) => 8,
                (3, 1, 4) => 7,
                (0, 3, 4) => 6,
                (0, _, 4) => 5,
                (3, 1, _) => 4,
                (0, _, _) => 3,
                (3, 0, _) => 2,
                (1, 0, _) => 1,
                _ => 0,
            };
            if score > 0 && best.is_none_or(|b| score > b.0) {
                best = Some((score, off + so, fmt, pid == 3 && eid == 0));
            }
        }
        let (_, sub, format, symbol) = best?;
        Some(Cmap { sub, format, symbol, uvs })
    }

    pub(crate) fn map(&self, d: &[u8], c: u32) -> u16 {
        let g = self.map_raw(d, c).unwrap_or(0);
        if g == 0 && self.symbol && c < 0x100 {
            return self.map_raw(d, c + 0xF000).unwrap_or(0);
        }
        g
    }

    fn map_raw(&self, d: &[u8], c: u32) -> Option<u16> {
        let s = self.sub;
        match self.format {
            0 => {
                if c < 256 {
                    u8_at(d, s + 6 + c as usize).map(|v| v as u16)
                } else {
                    None
                }
            }
            4 => {
                if c > 0xFFFF {
                    return None;
                }
                let seg2 = u16_at(d, s + 6)? as usize;
                let segs = seg2 / 2;
                let ends = s + 14;
                let starts = ends + seg2 + 2;
                let deltas = starts + seg2;
                let ranges = deltas + seg2;
                // Busqueda binaria del primer segmento con end >= c.
                let (mut lo, mut hi) = (0usize, segs);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    if (u16_at(d, ends + mid * 2)? as u32) < c {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                if lo >= segs {
                    return None;
                }
                let start = u16_at(d, starts + lo * 2)? as u32;
                if c < start {
                    return None;
                }
                let delta = u16_at(d, deltas + lo * 2)?;
                let ro = u16_at(d, ranges + lo * 2)? as usize;
                if ro == 0 {
                    Some((c as u16).wrapping_add(delta))
                } else {
                    let a = ranges + lo * 2 + ro + 2 * (c - start) as usize;
                    let g = u16_at(d, a)?;
                    if g == 0 { None } else { Some(g.wrapping_add(delta)) }
                }
            }
            6 => {
                let first = u16_at(d, s + 6)? as u32;
                let count = u16_at(d, s + 8)? as u32;
                if c < first || c >= first + count {
                    return None;
                }
                u16_at(d, s + 10 + 2 * (c - first) as usize)
            }
            10 => {
                let first = u32_at(d, s + 12)?;
                let count = u32_at(d, s + 16)?;
                let i = c.checked_sub(first)?;
                if i >= count {
                    return None;
                }
                u16_at(d, s + 20 + 2 * i as usize)
            }
            12 | 13 => {
                let n = u32_at(d, s + 12)? as usize;
                let groups = s + 16;
                let (mut lo, mut hi) = (0usize, n);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let g = groups + mid * 12;
                    let st = u32_at(d, g)?;
                    let en = u32_at(d, g + 4)?;
                    if c < st {
                        hi = mid;
                    } else if c > en {
                        lo = mid + 1;
                    } else {
                        let gid = u32_at(d, g + 8)?;
                        let r = if self.format == 12 { gid.checked_add(c - st)? } else { gid };
                        return u16::try_from(r).ok();
                    }
                }
                None
            }
            _ => None,
        }
    }

    pub(crate) fn variant(&self, d: &[u8], c: u32, vs: u32) -> Option<Variant> {
        let s = self.uvs?;
        let n = u32_at(d, s + 6)? as usize;
        let (mut lo, mut hi) = (0usize, n);
        let mut rec = None;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let r = s + 10 + mid * 11;
            let sel = u24_at(d, r)?;
            if vs < sel {
                hi = mid;
            } else if vs > sel {
                lo = mid + 1;
            } else {
                rec = Some(r);
                break;
            }
        }
        let r = rec?;
        if let Some(def) = off32(d, s, r + 3) {
            let n = u32_at(d, def)? as usize;
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let e = def + 4 + mid * 4;
                let st = u24_at(d, e)?;
                let add = u8_at(d, e + 3)? as u32;
                if c < st {
                    hi = mid;
                } else if c > st + add {
                    lo = mid + 1;
                } else {
                    return Some(Variant::Default);
                }
            }
        }
        if let Some(nd) = off32(d, s, r + 7) {
            let n = u32_at(d, nd)? as usize;
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let e = nd + 4 + mid * 5;
                let u = u24_at(d, e)?;
                if c < u {
                    hi = mid;
                } else if c > u {
                    lo = mid + 1;
                } else {
                    return Some(Variant::Glyph(u16_at(d, e + 3)?));
                }
            }
        }
        None
    }

    pub(crate) fn for_each(&self, d: &[u8], f: &mut dyn FnMut(u32, u16)) {
        let s = self.sub;
        let mut budget = MAX_ENUM;
        let mut emit = |c: u32, g: u16, f: &mut dyn FnMut(u32, u16)| -> bool {
            if budget == 0 {
                return false;
            }
            budget -= 1;
            if g != 0 {
                f(c, g);
            }
            true
        };
        match self.format {
            4 => {
                let Some(seg2) = u16_at(d, s + 6) else { return };
                let segs = seg2 as usize / 2;
                let ends = s + 14;
                let starts = ends + seg2 as usize + 2;
                for i in 0..segs {
                    let (Some(st), Some(en)) = (u16_at(d, starts + i * 2), u16_at(d, ends + i * 2)) else { return };
                    if st > en || st == 0xFFFF {
                        continue;
                    }
                    for c in st as u32..=en as u32 {
                        let g = self.map_raw(d, c).unwrap_or(0);
                        if !emit(c, g, f) {
                            return;
                        }
                    }
                }
            }
            12 | 13 => {
                let Some(n) = u32_at(d, s + 12) else { return };
                for i in 0..n as usize {
                    let g = s + 16 + i * 12;
                    let (Some(st), Some(en), Some(gid)) = (u32_at(d, g), u32_at(d, g + 4), u32_at(d, g + 8)) else { return };
                    if st > en || en > 0x10FFFF {
                        continue;
                    }
                    for c in st..=en {
                        let r = if self.format == 12 { gid.wrapping_add(c - st) } else { gid };
                        if !emit(c, u16::try_from(r).unwrap_or(0), f) {
                            return;
                        }
                    }
                }
            }
            _ => {
                for c in 0..0x10000u32 {
                    let g = self.map_raw(d, c).unwrap_or(0);
                    if g != 0 && !emit(c, g, f) {
                        return;
                    }
                }
            }
        }
    }
}
