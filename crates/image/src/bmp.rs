//! BMP (DIB de 1 a 32 bits, RLE4/RLE8, mascaras de bits) y utilidades para ICO.

use crate::common::{Image, Limits, alloc_rgba, le16, le32, premul};
use crate::{Error, Format, Info};

struct Dib {
    w: u32,
    h: u32,
    top_down: bool,
    bpp: u32,
    comp: u32,
    masks: [u32; 4],
    pal: Vec<[u8; 4]>,
    data_off: usize,
}

fn parse_dib(d: &[u8], file_off: Option<usize>, ico: bool) -> Result<Dib, Error> {
    let size = le32(d, 0).ok_or(Error::Truncated)? as usize;
    let (w, hraw, bpp, comp, clrused, pal_entry) = if size == 12 {
        (le16(d, 4).ok_or(Error::Truncated)?, le16(d, 6).ok_or(Error::Truncated)? as i32, le16(d, 10).ok_or(Error::Truncated)?, 0, 0, 3)
    } else if size >= 40 && size <= 124 {
        let w = le32(d, 4).ok_or(Error::Truncated)? as i32;
        let h = le32(d, 8).ok_or(Error::Truncated)? as i32;
        if w <= 0 {
            return Err(Error::Corrupt("ancho BMP"));
        }
        (w as u32, h, le16(d, 14).ok_or(Error::Truncated)?, le32(d, 16).ok_or(Error::Truncated)?, le32(d, 32).ok_or(Error::Truncated)?, 4)
    } else {
        return Err(Error::Unsupported("cabecera DIB"));
    };
    if hraw == i32::MIN {
        return Err(Error::Corrupt("alto BMP"));
    }
    let top_down = hraw < 0;
    let mut h = hraw.unsigned_abs();
    if ico {
        h /= 2;
    }
    if !matches!(bpp, 1 | 2 | 4 | 8 | 16 | 24 | 32) {
        return Err(Error::Unsupported("bits por pixel BMP"));
    }
    if !matches!(comp, 0..=3 | 6) {
        return Err(Error::Unsupported("compresion BMP"));
    }
    if (comp == 1 && bpp != 8) || (comp == 2 && bpp != 4) || (comp == 3 || comp == 6) && !(bpp == 16 || bpp == 32) {
        return Err(Error::Corrupt("compresion/bpp BMP"));
    }
    let mut pos = size;
    let mut masks = [0u32; 4];
    if comp == 3 || comp == 6 {
        let n = if comp == 6 { 4 } else { 3 };
        if size == 40 {
            for (i, m) in masks.iter_mut().enumerate().take(n) {
                *m = le32(d, pos + 4 * i).ok_or(Error::Truncated)?;
            }
            pos += 4 * n;
        } else {
            for (i, m) in masks.iter_mut().enumerate() {
                if 40 + 4 * i + 4 <= size {
                    *m = le32(d, 40 + 4 * i).unwrap_or(0);
                }
            }
        }
    } else if bpp == 16 {
        masks = [0x7c00, 0x03e0, 0x001f, 0];
    } else if bpp == 32 {
        masks = [0xff0000, 0xff00, 0xff, 0];
    }
    let mut pal = Vec::new();
    if bpp <= 8 {
        let n = if clrused == 0 { 1usize << bpp } else { (clrused as usize).min(1 << bpp) };
        for i in 0..n {
            let p = pos + i * pal_entry;
            let Some(e) = d.get(p..p + pal_entry) else { break };
            pal.push([e[2], e[1], e[0], 255]);
        }
        pos += n * pal_entry;
    }
    let data_off = match file_off {
        Some(o) => o,
        None => pos,
    };
    Ok(Dib { w, h, top_down, bpp, comp, masks, pal, data_off })
}

fn scale_mask(px: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 255;
    }
    let sh = mask.trailing_zeros();
    let max = mask >> sh;
    let v = (px & mask) >> sh;
    (v as u64 * 255 / max as u64) as u8
}

pub(crate) fn decode_dib(d: &[u8], file_off: Option<usize>, ico: bool, limits: &Limits) -> Result<Image, Error> {
    let b = parse_dib(d, file_off, ico)?;
    let mut out = alloc_rgba(limits, b.w, b.h)?;
    let (w, h) = (b.w as usize, b.h as usize);
    let data = d.get(b.data_off..).unwrap_or(&[]);
    if data.is_empty() {
        return Err(Error::Truncated);
    }
    let mut complete = true;
    // Fila de pantalla `y` <- fila de archivo `fy`.
    let dst_row = |fy: usize| if b.top_down { fy } else { h - 1 - fy };
    let mut any_alpha = false;
    if b.comp == 1 || b.comp == 2 {
        let mut idx = vec![0xffffu16; w * h];
        decode_rle(data, b.comp == 2, w, h, &mut idx, &mut complete);
        for fy in 0..h {
            let y = dst_row(fy);
            for x in 0..w {
                let i = idx[fy * w + x];
                if i != 0xffff {
                    let p = b.pal.get(i as usize).copied().unwrap_or([0, 0, 0, 255]);
                    out[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&p);
                }
            }
        }
    } else {
        let stride = (w * b.bpp as usize).div_ceil(32) * 4;
        for fy in 0..h {
            let Some(row) = data.get(fy * stride..).filter(|r| r.len() >= (w * b.bpp as usize).div_ceil(8)) else {
                complete = false;
                break;
            };
            let y = dst_row(fy);
            let o = &mut out[y * w * 4..(y + 1) * w * 4];
            match b.bpp {
                1 | 2 | 4 | 8 => {
                    let bp = b.bpp as usize;
                    let mask = (1usize << bp) - 1;
                    for x in 0..w {
                        let bit = x * bp;
                        let i = ((row[bit / 8] as usize) >> (8 - bp - bit % 8)) & mask;
                        let p = b.pal.get(i).copied().unwrap_or([0, 0, 0, 255]);
                        o[x * 4..x * 4 + 4].copy_from_slice(&p);
                    }
                }
                16 => {
                    for x in 0..w {
                        let px = u16::from_le_bytes([row[2 * x], row[2 * x + 1]]) as u32;
                        let a = if b.masks[3] != 0 { scale_mask(px, b.masks[3]) } else { 255 };
                        any_alpha |= b.masks[3] != 0;
                        o[x * 4..x * 4 + 4].copy_from_slice(&[
                            premul(scale_mask(px, b.masks[0]), a),
                            premul(scale_mask(px, b.masks[1]), a),
                            premul(scale_mask(px, b.masks[2]), a),
                            a,
                        ]);
                    }
                }
                24 => {
                    for x in 0..w {
                        o[x * 4..x * 4 + 4].copy_from_slice(&[row[3 * x + 2], row[3 * x + 1], row[3 * x], 255]);
                    }
                }
                _ => {
                    let has_mask_alpha = b.masks[3] != 0;
                    let std_masks = b.masks[..3] == [0xff0000, 0xff00, 0xff];
                    for x in 0..w {
                        let px = u32::from_le_bytes([row[4 * x], row[4 * x + 1], row[4 * x + 2], row[4 * x + 3]]);
                        let (r, g, bl) = if std_masks {
                            ((px >> 16) as u8, (px >> 8) as u8, px as u8)
                        } else {
                            (scale_mask(px, b.masks[0]), scale_mask(px, b.masks[1]), scale_mask(px, b.masks[2]))
                        };
                        let a = if has_mask_alpha { scale_mask(px, b.masks[3]) } else { (px >> 24) as u8 };
                        any_alpha |= a != 0;
                        o[x * 4..x * 4 + 4].copy_from_slice(&[r, g, bl, a]);
                    }
                }
            }
        }
        if b.bpp == 32 {
            // Sin alfa real (todo cero) el BMP es opaco; si lo hay, premultiplica.
            for p in out.chunks_exact_mut(4) {
                if !any_alpha {
                    p[3] = 255;
                } else {
                    let a = p[3];
                    p[0] = premul(p[0], a);
                    p[1] = premul(p[1], a);
                    p[2] = premul(p[2], a);
                }
            }
        }
    }
    if ico {
        // Mascara AND de 1 bit tras el mapa XOR.
        let xor_stride = match b.comp {
            1 | 2 => 0,
            _ => (w * b.bpp as usize).div_ceil(32) * 4,
        };
        let has_alpha = b.bpp == 32 && any_alpha;
        if !has_alpha && xor_stride > 0 {
            let mstride = w.div_ceil(32) * 4;
            let base = xor_stride * h;
            for fy in 0..h {
                let Some(row) = data.get(base + fy * mstride..base + fy * mstride + w.div_ceil(8)) else { break };
                let y = dst_row(fy);
                for x in 0..w {
                    if (row[x / 8] >> (7 - x % 8)) & 1 != 0 {
                        out[(y * w + x) * 4..(y * w + x) * 4 + 4].fill(0);
                    }
                }
            }
        }
    }
    Ok(Image { width: b.w, height: b.h, rgba: out, complete, gamma: None })
}

fn decode_rle(data: &[u8], four: bool, w: usize, h: usize, idx: &mut [u16], complete: &mut bool) {
    let (mut x, mut y, mut p) = (0usize, 0usize, 0usize);
    let put = |x: usize, y: usize, v: u16, idx: &mut [u16]| {
        if x < w && y < h {
            idx[y * w + x] = v;
        }
    };
    loop {
        let (Some(&c), Some(&v)) = (data.get(p), data.get(p + 1)) else {
            *complete = false;
            return;
        };
        p += 2;
        if c > 0 {
            for i in 0..c as usize {
                let val = if four { if i % 2 == 0 { v >> 4 } else { v & 15 } } else { v } as u16;
                put(x, y, val, idx);
                x += 1;
            }
        } else {
            match v {
                0 => {
                    x = 0;
                    y += 1;
                }
                1 => return,
                2 => {
                    let (Some(&dx), Some(&dy)) = (data.get(p), data.get(p + 1)) else {
                        *complete = false;
                        return;
                    };
                    p += 2;
                    x += dx as usize;
                    y += dy as usize;
                }
                n => {
                    let n = n as usize;
                    let bytes = if four { n.div_ceil(2) } else { n };
                    let Some(run) = data.get(p..p + bytes) else {
                        *complete = false;
                        return;
                    };
                    for i in 0..n {
                        let val = if four { if i % 2 == 0 { run[i / 2] >> 4 } else { run[i / 2] & 15 } } else { run[i] } as u16;
                        put(x, y, val, idx);
                        x += 1;
                    }
                    p += bytes + (bytes & 1);
                }
            }
        }
        if y >= h {
            return;
        }
    }
}

pub(crate) fn info(d: &[u8]) -> Result<Info, Error> {
    let off = le32(d, 10).ok_or(Error::Truncated)? as usize;
    let b = parse_dib(d.get(14..).ok_or(Error::Truncated)?, Some(off.saturating_sub(14)), false)?;
    Ok(Info {
        format: Format::Bmp,
        width: b.w,
        height: b.h,
        has_alpha: b.bpp == 32 || (b.bpp == 16 && b.masks[3] != 0),
        animated: false,
        orientation: 1,
    })
}

pub(crate) fn dib_dims(d: &[u8], ico: bool) -> Result<(u32, u32, bool), Error> {
    let b = parse_dib(d, None, ico)?;
    Ok((b.w, b.h, b.bpp == 32))
}

pub(crate) fn decode(d: &[u8], limits: &Limits) -> Result<Image, Error> {
    let off = le32(d, 10).ok_or(Error::Truncated)? as usize;
    if off < 14 || off > d.len() {
        return Err(Error::Truncated);
    }
    decode_dib(&d[14..], Some(off - 14), false, limits)
}
