//! Codificador PNG (8 bits, RGB o RGBA segun haya transparencia) para capturas.

use crate::Error;
use rsm_codec::{adler32, crc32, deflate};

/// Disposicion del alfa en el buffer de entrada del codificador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    /// RGBA con alfa recto.
    Straight,
    /// RGBA con alfa premultiplicado (se desmultiplica al codificar).
    Premultiplied,
}

fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(ty);
    out.extend_from_slice(body);
    let c = crc32(&out[start..]);
    out.extend_from_slice(&c.to_be_bytes());
}

fn filter_row(f: u8, row: &[u8], prev: &[u8], bpp: usize, out: &mut Vec<u8>) {
    for i in 0..row.len() {
        let a = if i >= bpp { row[i - bpp] } else { 0 };
        let b = prev[i];
        let c = if i >= bpp { prev[i - bpp] } else { 0 };
        let p = match f {
            0 => 0,
            1 => a,
            2 => b,
            3 => ((a as u16 + b as u16) / 2) as u8,
            _ => {
                let (ia, ib, ic) = (a as i32, b as i32, c as i32);
                let pp = ia + ib - ic;
                let (pa, pb, pc) = ((pp - ia).abs(), (pp - ib).abs(), (pp - ic).abs());
                if pa <= pb && pa <= pc {
                    a
                } else if pb <= pc {
                    b
                } else {
                    c
                }
            }
        };
        out.push(row[i].wrapping_sub(p));
    }
}

/// Codifica `rgba` (`width * height * 4` bytes) como PNG. Si todos los pixeles son opacos
/// escribe RGB; si no, RGBA.
pub fn encode_png(width: u32, height: u32, rgba: &[u8], format: PixelFormat) -> Result<Vec<u8>, Error> {
    if width == 0 || height == 0 || width > 0x7fff_ffff || height > 0x7fff_ffff {
        return Err(Error::Corrupt("dimensiones"));
    }
    let need = (width as u64).checked_mul(height as u64).and_then(|n| n.checked_mul(4));
    if need != Some(rgba.len() as u64) {
        return Err(Error::Corrupt("tamano del buffer"));
    }
    let opaque = rgba.chunks_exact(4).all(|p| p[3] == 255);
    let (ct, bpp) = if opaque { (2u8, 3usize) } else { (6u8, 4usize) };
    let w = width as usize;
    let rb = w * bpp;
    let mut raw = Vec::with_capacity((rb + 1) * height as usize);
    let mut prev = vec![0u8; rb];
    let mut cur = vec![0u8; rb];
    let mut cand = Vec::with_capacity(rb);
    for y in 0..height as usize {
        let src = &rgba[y * w * 4..(y + 1) * w * 4];
        for (i, p) in src.chunks_exact(4).enumerate() {
            let a = p[3] as u32;
            let px = if format == PixelFormat::Premultiplied && a != 255 && a != 0 {
                [
                    ((p[0] as u32 * 255 + a / 2) / a).min(255) as u8,
                    ((p[1] as u32 * 255 + a / 2) / a).min(255) as u8,
                    ((p[2] as u32 * 255 + a / 2) / a).min(255) as u8,
                    p[3],
                ]
            } else {
                [p[0], p[1], p[2], p[3]]
            };
            cur[i * bpp..i * bpp + bpp].copy_from_slice(&px[..bpp]);
        }
        let (mut best, mut best_cost) = (0u8, u64::MAX);
        let mut best_row: Vec<u8> = Vec::new();
        for f in 0..5u8 {
            cand.clear();
            filter_row(f, &cur, &prev, bpp, &mut cand);
            let cost: u64 = cand.iter().map(|&b| (b as i8).unsigned_abs() as u64).sum();
            if cost < best_cost {
                best_cost = cost;
                best = f;
                std::mem::swap(&mut best_row, &mut cand);
            }
        }
        raw.push(best);
        raw.extend_from_slice(&best_row);
        std::mem::swap(&mut prev, &mut cur);
    }
    let mut z = vec![0x78, 0x5e];
    z.extend_from_slice(&deflate::compress_level(&raw, 4));
    z.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut out = Vec::with_capacity(z.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, ct, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    for part in z.chunks(1 << 20) {
        chunk(&mut out, b"IDAT", part);
    }
    chunk(&mut out, b"IEND", &[]);
    Ok(out)
}
