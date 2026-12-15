//! ICO: elige la entrada mas grande; admite PNG incrustado y DIB con mascara AND.

use crate::common::{Image, Limits, le16, le32};
use crate::{Error, Format, Info, bmp, png};

struct Entry<'a> {
    w: u32,
    h: u32,
    bpp: u32,
    data: &'a [u8],
}

fn best_entry(d: &[u8]) -> Result<Entry<'_>, Error> {
    let n = le16(d, 4).ok_or(Error::Truncated)? as usize;
    let mut best: Option<Entry> = None;
    for i in 0..n {
        let p = 6 + i * 16;
        if p + 16 > d.len() {
            break;
        }
        let w = if d[p] == 0 { 256 } else { d[p] as u32 };
        let h = if d[p + 1] == 0 { 256 } else { d[p + 1] as u32 };
        let bpp = le16(d, p + 6).unwrap_or(0);
        let size = le32(d, p + 8).unwrap_or(0) as usize;
        let off = le32(d, p + 12).unwrap_or(0) as usize;
        let Some(rest) = d.get(off..) else { continue };
        let data = &rest[..size.min(rest.len())];
        if data.len() < 8 {
            continue;
        }
        let cand = Entry { w, h, bpp, data };
        let better = match &best {
            None => true,
            Some(b) => (cand.w * cand.h, cand.bpp) > (b.w * b.h, b.bpp),
        };
        if better {
            best = Some(cand);
        }
    }
    best.ok_or(Error::Corrupt("ICO sin imagenes"))
}

pub(crate) fn info(d: &[u8]) -> Result<Info, Error> {
    let e = best_entry(d)?;
    let (w, h, alpha) = if e.data.starts_with(b"\x89PNG") {
        let i = png::info(e.data)?;
        (i.width, i.height, i.has_alpha)
    } else {
        bmp::dib_dims(e.data, true)?
    };
    Ok(Info { format: Format::Ico, width: w, height: h, has_alpha: alpha, animated: false, orientation: 1 })
}

pub(crate) fn decode(d: &[u8], limits: &Limits) -> Result<Image, Error> {
    let e = best_entry(d)?;
    if e.data.starts_with(b"\x89PNG") {
        png::decode(e.data, limits)
    } else {
        bmp::decode_dib(e.data, None, true, limits)
    }
}
