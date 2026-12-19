//! WOFF 1.0 (zlib) y WOFF 2.0 (brotli con transformaciones de glyf/loca y hmtx).
//! Se reconstruye un sfnt completo. Las colecciones WOFF2 no estan soportadas.

use super::FontError;
use super::reader::*;

/// Tamano maximo del sfnt reconstruido.
pub const MAX_SFNT: usize = 64 << 20;
const MAX_TABLES: usize = 512;

const WOFF2_TAGS: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm", b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", b"EBLC",
    b"gasp", b"hdmx", b"kern", b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC", b"JSTF", b"MATH", b"CBDT", b"CBLC",
    b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar", b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", b"gvar", b"hsty", b"just",
    b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat", b"Gloc", b"Feat", b"Sill",
];

/// Decodifica WOFF o WOFF2 a bytes sfnt.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, FontError> {
    match tag_at(data, 0).map(|t| t.0) {
        Some(t) if &t == b"wOFF" => woff1(data),
        Some(t) if &t == b"wOF2" => woff2(data),
        _ => Err(FontError::UnknownFormat),
    }
}

/// Construye un sfnt a partir de (etiqueta, datos) ordenados por etiqueta.
fn build_sfnt(flavor: u32, mut tables: Vec<([u8; 4], Vec<u8>)>) -> Result<Vec<u8>, FontError> {
    tables.sort_by_key(|a| a.0);
    let n = tables.len();
    let total: usize = 12 + n * 16 + tables.iter().map(|t| (t.1.len() + 3) & !3).sum::<usize>();
    if total > MAX_SFNT {
        return Err(FontError::TooLarge);
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&(n as u16).to_be_bytes());
    let mut es = 0u16;
    while (1usize << (es + 1)) <= n {
        es += 1;
    }
    let sr = (1u16 << es) * 16;
    out.extend_from_slice(&sr.to_be_bytes());
    out.extend_from_slice(&es.to_be_bytes());
    out.extend_from_slice(&((n as u16) * 16 - sr).to_be_bytes());
    let mut off = 12 + n * 16;
    for (tag, d) in &tables {
        out.extend_from_slice(tag);
        let sum = d.chunks(4).fold(0u32, |s, c| {
            let mut b = [0u8; 4];
            b[..c.len()].copy_from_slice(c);
            s.wrapping_add(u32::from_be_bytes(b))
        });
        out.extend_from_slice(&sum.to_be_bytes());
        out.extend_from_slice(&(off as u32).to_be_bytes());
        out.extend_from_slice(&(d.len() as u32).to_be_bytes());
        off += (d.len() + 3) & !3;
    }
    for (_, d) in &tables {
        out.extend_from_slice(d);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    Ok(out)
}

fn woff1(data: &[u8]) -> Result<Vec<u8>, FontError> {
    let m = FontError::Malformed;
    let flavor = u32_at(data, 4).ok_or(m)?;
    let n = u16_at(data, 12).ok_or(m)? as usize;
    if n > MAX_TABLES {
        return Err(FontError::TooLarge);
    }
    let mut tables = Vec::with_capacity(n);
    let mut budget = MAX_SFNT;
    for i in 0..n {
        let r = 44 + i * 20;
        let tag = tag_at(data, r).ok_or(m)?.0;
        let off = u32_at(data, r + 4).ok_or(m)? as usize;
        let clen = u32_at(data, r + 8).ok_or(m)? as usize;
        let olen = u32_at(data, r + 12).ok_or(m)? as usize;
        if olen > budget || clen > olen {
            return Err(FontError::TooLarge);
        }
        budget -= olen;
        let src = slice(data, off, clen).ok_or(m)?;
        let d = if clen < olen {
            let v = rsm_codec::zlib_decompress(src, olen).map_err(|_| FontError::Decompression)?;
            if v.len() != olen {
                return Err(FontError::Decompression);
            }
            v
        } else {
            src.to_vec()
        };
        tables.push((tag, d));
    }
    build_sfnt(flavor, tables)
}

fn base128(r: &mut Reader) -> Option<u32> {
    let mut v: u32 = 0;
    for i in 0..5 {
        let b = r.u8()?;
        if i == 0 && b == 0x80 {
            return None;
        }
        if v & 0xFE00_0000 != 0 {
            return None;
        }
        v = (v << 7) | (b & 0x7F) as u32;
        if b & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

fn u255(r: &mut Reader) -> Option<u16> {
    let c = r.u8()?;
    Some(match c {
        253 => r.u16()?,
        255 => r.u8()? as u16 + 253,
        254 => r.u8()? as u16 + 506,
        _ => c as u16,
    })
}

struct Entry {
    tag: [u8; 4],
    orig: usize,
    len: usize,
    transformed: bool,
}

fn woff2(data: &[u8]) -> Result<Vec<u8>, FontError> {
    let m = FontError::Malformed;
    let flavor = u32_at(data, 4).ok_or(m)?;
    if flavor == u32::from_be_bytes(*b"ttcf") {
        return Err(FontError::Decompression);
    }
    let n = u16_at(data, 12).ok_or(m)? as usize;
    if n > MAX_TABLES {
        return Err(FontError::TooLarge);
    }
    let comp_size = u32_at(data, 20).ok_or(m)? as usize;
    let mut r = Reader::at(data, 48);
    let mut entries = Vec::with_capacity(n);
    let mut total = 0usize;
    for _ in 0..n {
        let f = r.u8().ok_or(m)?;
        let tag = if f & 63 == 63 { r.tag().ok_or(m)?.0 } else { *WOFF2_TAGS[(f & 63) as usize] };
        let ver = f >> 6;
        let orig = base128(&mut r).ok_or(m)? as usize;
        let is_gl = &tag == b"glyf" || &tag == b"loca";
        let transformed = if is_gl { ver == 0 } else { ver != 0 };
        let len = if transformed { base128(&mut r).ok_or(m)? as usize } else { orig };
        if &tag == b"loca" && transformed && len != 0 {
            return Err(m);
        }
        total = total.checked_add(len).ok_or(m)?;
        if total > MAX_SFNT || orig > MAX_SFNT {
            return Err(FontError::TooLarge);
        }
        entries.push(Entry { tag, orig, len, transformed });
    }
    let comp = slice(data, r.p, comp_size).ok_or(m)?;
    let raw = rsm_codec::brotli_decompress(comp, total).map_err(|_| FontError::Decompression)?;
    if raw.len() < total {
        return Err(FontError::Decompression);
    }
    let mut pos = 0;
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(n);
    let mut glyf_t: Option<&[u8]> = None;
    let mut hmtx_t: Option<&[u8]> = None;
    let mut loca_orig = 0;
    for e in &entries {
        let d = &raw[pos..pos + e.len];
        pos += e.len;
        match (&e.tag, e.transformed) {
            (b"glyf", true) => glyf_t = Some(d),
            (b"loca", true) => loca_orig = e.orig,
            (b"hmtx", true) => hmtx_t = Some(d),
            _ => tables.push((e.tag, d.to_vec())),
        }
    }
    let mut xmins: Vec<i16> = Vec::new();
    if let Some(g) = glyf_t {
        let (glyf, offsets, xm) = reconstruct_glyf(g).ok_or(m)?;
        let short = u16_at(g, 6) == Some(0);
        if loca_orig != 0 && loca_orig != offsets.len() * if short { 2 } else { 4 } {
            return Err(m);
        }
        xmins = xm;
        let (loca, long) = build_loca(&offsets, short);
        if long && let Some(f) = tables.iter_mut().find(|t| &t.0 == b"head").and_then(|t| t.1.get_mut(50..52)) {
            f.copy_from_slice(&1u16.to_be_bytes());
        }
        tables.push((*b"glyf", glyf));
        tables.push((*b"loca", loca));
    }
    if let Some(h) = hmtx_t {
        let hhea = tables.iter().find(|t| &t.0 == b"hhea").ok_or(m)?;
        let nh = u16_at(&hhea.1, 34).ok_or(m)? as usize;
        let maxp = tables.iter().find(|t| &t.0 == b"maxp").ok_or(m)?;
        let ng = u16_at(&maxp.1, 4).ok_or(m)? as usize;
        let hm = reconstruct_hmtx(h, nh, ng, &xmins).ok_or(m)?;
        tables.push((*b"hmtx", hm));
    }
    build_sfnt(flavor, tables)
}

fn reconstruct_hmtx(d: &[u8], nh: usize, ng: usize, xmins: &[i16]) -> Option<Vec<u8>> {
    if nh == 0 || nh > ng {
        return None;
    }
    let mut r = Reader::new(d);
    let flags = r.u8()?;
    let mut adv = Vec::with_capacity(nh);
    for _ in 0..nh {
        adv.push(r.u16()?);
    }
    let mut lsb = Vec::with_capacity(ng);
    for i in 0..nh {
        lsb.push(if flags & 1 == 0 { r.i16()? } else { *xmins.get(i)? });
    }
    for i in nh..ng {
        lsb.push(if flags & 2 == 0 { r.i16()? } else { *xmins.get(i)? });
    }
    let mut out = Vec::with_capacity(nh * 4 + (ng - nh) * 2);
    for i in 0..ng {
        if i < nh {
            out.extend_from_slice(&adv[i].to_be_bytes());
        }
        out.extend_from_slice(&lsb[i].to_be_bytes());
    }
    Some(out)
}

fn with_sign(flag: u8, v: i32) -> i32 {
    if flag & 1 != 0 { v } else { -v }
}

/// Tabla loca, y si usa el formato largo. Los glifos reconstruidos ocupan mas que los
/// originales: aunque la fuente declare el corto (`short`), puede que ya no quepan en el.
fn build_loca(offsets: &[usize], short: bool) -> (Vec<u8>, bool) {
    let short = short && offsets.last().is_none_or(|&o| o / 2 <= 0xFFFF);
    let mut loca = Vec::with_capacity(offsets.len() * 4);
    for &o in offsets {
        if short {
            loca.extend_from_slice(&((o / 2) as u16).to_be_bytes());
        } else {
            loca.extend_from_slice(&(o as u32).to_be_bytes());
        }
    }
    (loca, !short)
}

/// Reconstruye glyf; devuelve tambien donde empieza cada glifo (y el final) y su xMin.
fn reconstruct_glyf(d: &[u8]) -> Option<(Vec<u8>, Vec<usize>, Vec<i16>)> {
    let ng = u16_at(d, 4)? as usize;
    let option = u16_at(d, 2)?;
    let mut off = 36usize;
    let mut stream = |i: usize| -> Option<Reader> {
        let len = u32_at(d, 8 + i * 4)? as usize;
        let s = slice(d, off, len)?;
        off += len;
        Some(Reader::new(s))
    };
    let mut ncont = stream(0)?;
    let mut npts = stream(1)?;
    let mut flags = stream(2)?;
    let mut glyphs = stream(3)?;
    let mut comps = stream(4)?;
    let mut bbox = stream(5)?;
    let mut instr = stream(6)?;
    let overlap = if option & 1 != 0 { slice(d, off, ng.div_ceil(8)) } else { None };
    let bitmap_len = 4 * ng.div_ceil(32);
    let bbox_bitmap = bbox.bytes(bitmap_len)?;
    let mut glyf = Vec::new();
    let mut offsets = Vec::with_capacity(ng + 1);
    let mut xmins = Vec::with_capacity(ng);
    for g in 0..ng {
        offsets.push(glyf.len());
        let nc = ncont.i16()?;
        let has_bbox = bbox_bitmap[g / 8] & (0x80 >> (g % 8)) != 0;
        if nc == 0 {
            if has_bbox {
                return None;
            }
            xmins.push(0);
            continue;
        }
        let start = glyf.len();
        if nc < 0 {
            if !has_bbox {
                return None;
            }
            let b = bbox.bytes(8)?;
            glyf.extend_from_slice(&(-1i16).to_be_bytes());
            glyf.extend_from_slice(b);
            xmins.push(i16_at(b, 0)?);
            let mut have_instr = false;
            loop {
                let fl = comps.u16()?;
                let gi = comps.u16()?;
                let extra = (if fl & 1 != 0 { 4 } else { 2 })
                    + if fl & 8 != 0 {
                        2
                    } else if fl & 0x40 != 0 {
                        4
                    } else if fl & 0x80 != 0 {
                        8
                    } else {
                        0
                    };
                glyf.extend_from_slice(&fl.to_be_bytes());
                glyf.extend_from_slice(&gi.to_be_bytes());
                glyf.extend_from_slice(comps.bytes(extra)?);
                if fl & 0x100 != 0 {
                    have_instr = true;
                }
                if fl & 0x20 == 0 {
                    break;
                }
                if glyf.len() - start > 1 << 20 {
                    return None;
                }
            }
            if have_instr {
                let il = u255(&mut glyphs)? as usize;
                glyf.extend_from_slice(&(il as u16).to_be_bytes());
                glyf.extend_from_slice(instr.bytes(il)?);
            }
        } else {
            let nc = nc as usize;
            let mut ends = Vec::with_capacity(nc);
            let mut total = 0usize;
            for _ in 0..nc {
                total += u255(&mut npts)? as usize;
                if total == 0 || total > 0xFFFF {
                    return None;
                }
                ends.push((total - 1) as u16);
            }
            let mut pts: Vec<(i32, i32, bool)> = Vec::with_capacity(total);
            let (mut x, mut y) = (0i32, 0i32);
            for _ in 0..total {
                let f = flags.u8()?;
                let on = f & 0x80 == 0;
                let f = f & 0x7F;
                let (dx, dy) = match f {
                    0..=9 => (0, with_sign(f, (((f & 14) as i32) << 7) + glyphs.u8()? as i32)),
                    10..=19 => (with_sign(f, ((((f - 10) & 14) as i32) << 7) + glyphs.u8()? as i32), 0),
                    20..=83 => {
                        let b = (f - 20) as i32;
                        let b0 = glyphs.u8()? as i32;
                        (with_sign(f, 1 + (b & 0x30) + (b0 >> 4)), with_sign(f >> 1, 1 + ((b & 0x0c) << 2) + (b0 & 0x0f)))
                    }
                    84..=119 => {
                        let b = (f - 84) as i32;
                        let b0 = glyphs.u8()? as i32;
                        let b1 = glyphs.u8()? as i32;
                        (with_sign(f, 1 + ((b / 12) << 8) + b0), with_sign(f >> 1, 1 + (((b % 12) >> 2) << 8) + b1))
                    }
                    120..=123 => {
                        let b0 = glyphs.u8()? as i32;
                        let b1 = glyphs.u8()? as i32;
                        let b2 = glyphs.u8()? as i32;
                        (with_sign(f, (b0 << 4) + (b1 >> 4)), with_sign(f >> 1, ((b1 & 0x0f) << 8) + b2))
                    }
                    _ => {
                        let b0 = glyphs.u8()? as i32;
                        let b1 = glyphs.u8()? as i32;
                        let b2 = glyphs.u8()? as i32;
                        let b3 = glyphs.u8()? as i32;
                        (with_sign(f, (b0 << 8) + b1), with_sign(f >> 1, (b2 << 8) + b3))
                    }
                };
                x += dx;
                y += dy;
                pts.push((x, y, on));
            }
            let il = u255(&mut glyphs)? as usize;
            let ins = instr.bytes(il)?;
            let bb = if has_bbox {
                let b = bbox.bytes(8)?;
                [i16_at(b, 0)?, i16_at(b, 2)?, i16_at(b, 4)?, i16_at(b, 6)?]
            } else {
                let cl = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                [cl(pts.iter().map(|p| p.0).min()?), cl(pts.iter().map(|p| p.1).min()?), cl(pts.iter().map(|p| p.0).max()?), cl(pts.iter().map(|p| p.1).max()?)]
            };
            xmins.push(bb[0]);
            glyf.extend_from_slice(&(nc as i16).to_be_bytes());
            for v in bb {
                glyf.extend_from_slice(&v.to_be_bytes());
            }
            for e in &ends {
                glyf.extend_from_slice(&e.to_be_bytes());
            }
            glyf.extend_from_slice(&(il as u16).to_be_bytes());
            glyf.extend_from_slice(ins);
            let ov = overlap.is_some_and(|o| o[g / 8] & (0x80 >> (g % 8)) != 0);
            for (k, p) in pts.iter().enumerate() {
                let mut f = if p.2 { 1u8 } else { 0 };
                if k == 0 && ov {
                    f |= 0x40;
                }
                glyf.push(f);
            }
            let (mut px, mut py) = (0i32, 0i32);
            for p in &pts {
                glyf.extend_from_slice(&((p.0 - px) as i16).to_be_bytes());
                px = p.0;
            }
            for p in &pts {
                glyf.extend_from_slice(&((p.1 - py) as i16).to_be_bytes());
                py = p.1;
            }
        }
        while glyf.len() % 4 != 0 {
            glyf.push(0);
        }
        if glyf.len() > MAX_SFNT {
            return None;
        }
    }
    offsets.push(glyf.len());
    Some((glyf, offsets, xmins))
}

#[cfg(test)]
mod tests {
    use super::build_loca;

    #[test]
    fn loca_grows_when_glyphs_do_not_fit() {
        assert_eq!(build_loca(&[0, 4, 0x1FFFC], true), (vec![0, 0, 0, 2, 0xFF, 0xFE], false));
        assert_eq!(build_loca(&[0, 0x20000], true), (vec![0, 0, 0, 0, 0, 2, 0, 0], true));
        assert_eq!(build_loca(&[0, 4], false), (vec![0, 0, 0, 0, 0, 0, 0, 4], true));
    }
}
