//! Tabla kern clasica (formato 0, version Windows y Apple), usada si GPOS no tiene kern.

use super::reader::*;

/// Ajuste horizontal entre dos glifos en unidades de fuente.
pub fn pair_kerning(t: &[u8], left: u16, right: u16) -> Option<i16> {
    let ver = u16_at(t, 0)?;
    let (n, mut p) = if ver == 0 { (u16_at(t, 2)? as u32, 4usize) } else { (u32_at(t, 4)?, 8usize) };
    let key = ((left as u32) << 16) | right as u32;
    let mut total: Option<i16> = None;
    for _ in 0..n.min(64) {
        let (len, coverage, hdr) = if ver == 0 {
            (u16_at(t, p + 2)? as usize, u16_at(t, p + 4)?, 6usize)
        } else {
            (u32_at(t, p)? as usize, u16_at(t, p + 4)?, 8usize)
        };
        let (format, horizontal, cross) = if ver == 0 {
            (coverage >> 8, coverage & 1 != 0, coverage & 4 != 0)
        } else {
            (coverage & 0xFF, coverage & 0x8000 == 0, coverage & 0x4000 != 0)
        };
        if format == 0 && horizontal && !cross {
            let s = p + hdr;
            let np = u16_at(t, s)? as usize;
            let (mut lo, mut hi) = (0usize, np);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let r = s + 8 + mid * 6;
                let k = u32_at(t, r)?;
                if key < k {
                    hi = mid;
                } else if key > k {
                    lo = mid + 1;
                } else {
                    let v = i16_at(t, r + 4)?;
                    total = Some(total.unwrap_or(0).saturating_add(v));
                    break;
                }
            }
        }
        if len < hdr {
            break;
        }
        p = p.checked_add(len)?;
    }
    total
}
