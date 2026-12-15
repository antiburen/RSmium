//! Contenedor WebP (RIFF): VP8, VP8L, VP8X, ALPH y animacion (ANIM/ANMF).

use crate::common::{Canvas, Dispose, Image, Limits, alloc_rgba, le16, le32, premul};
use crate::{Error, Format, Info, vp8, vp8l};

const MAX_FRAMES: usize = 100_000;

struct Chunk<'a> {
    tag: [u8; 4],
    body: &'a [u8],
    full: bool,
}

fn chunks(d: &[u8]) -> Vec<Chunk<'_>> {
    let mut v = Vec::new();
    let mut p = 12usize;
    while p + 8 <= d.len() && v.len() < 4 * MAX_FRAMES {
        let tag = [d[p], d[p + 1], d[p + 2], d[p + 3]];
        let size = le32(d, p + 4).unwrap_or(0) as usize;
        let start = p + 8;
        let end = start.saturating_add(size);
        let full = end <= d.len();
        v.push(Chunk { tag, body: &d[start..end.min(d.len())], full });
        if !full {
            break;
        }
        p = end + (size & 1);
    }
    v
}

fn le24(d: &[u8], p: usize) -> Option<u32> {
    Some(*d.get(p)? as u32 | (*d.get(p + 1)? as u32) << 8 | (*d.get(p + 2)? as u32) << 16)
}

struct Vp8x {
    w: u32,
    h: u32,
    anim: bool,
    alpha: bool,
}

fn parse_vp8x(c: &Chunk) -> Option<Vp8x> {
    if &c.tag != b"VP8X" || c.body.len() < 10 {
        return None;
    }
    Some(Vp8x { w: le24(c.body, 4)? + 1, h: le24(c.body, 7)? + 1, anim: c.body[0] & 2 != 0, alpha: c.body[0] & 0x10 != 0 })
}

pub(crate) fn info(d: &[u8]) -> Result<Info, Error> {
    let cs = chunks(d);
    let first = cs.first().ok_or(Error::Truncated)?;
    if let Some(x) = parse_vp8x(first) {
        return Ok(Info { format: Format::WebP, width: x.w, height: x.h, has_alpha: x.alpha, animated: x.anim, orientation: 1 });
    }
    for c in &cs {
        match &c.tag {
            b"VP8 " => {
                let (w, h) = vp8::dims(c.body)?;
                return Ok(Info { format: Format::WebP, width: w, height: h, has_alpha: false, animated: false, orientation: 1 });
            }
            b"VP8L" => {
                let (w, h, a) = vp8l::header(c.body)?;
                return Ok(Info { format: Format::WebP, width: w, height: h, has_alpha: a, animated: false, orientation: 1 });
            }
            _ => {}
        }
    }
    Err(Error::Truncated)
}

/// Un fotograma decodificado: RGBA premultiplicado.
struct Frame {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
    complete: bool,
}

fn unfilter_alpha(a: &mut [u8], w: usize, h: usize, filter: u8) {
    if filter == 0 {
        return;
    }
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let pred = match (filter, x, y) {
                (_, 0, 0) => 0,
                (1, _, 0) | (2, _, 0) | (3, _, 0) => a[i - 1],
                (1, 0, _) | (2, 0, _) | (3, 0, _) => a[i - w],
                (1, _, _) => a[i - 1],
                (2, _, _) => a[i - w],
                _ => (a[i - 1] as i32 + a[i - w] as i32 - a[i - w - 1] as i32).clamp(0, 255) as u8,
            };
            a[i] = a[i].wrapping_add(pred);
        }
    }
}

fn decode_alpha(body: &[u8], w: usize, h: usize, max_pixels: u64) -> Option<Vec<u8>> {
    let hdr = *body.first()?;
    let (comp, filter) = (hdr & 3, (hdr >> 2) & 3);
    let data = &body[1..];
    let mut a = match comp {
        0 => {
            let mut v = vec![0u8; w * h];
            let n = data.len().min(w * h);
            v[..n].copy_from_slice(&data[..n]);
            v
        }
        1 => {
            let (px, _) = vp8l::decode_headerless(data, w, h, max_pixels).ok()?;
            px.iter().map(|p| (p >> 8) as u8).collect()
        }
        _ => return None,
    };
    unfilter_alpha(&mut a, w, h, filter);
    Some(a)
}

fn decode_frame(data: &[u8], limits: &Limits) -> Result<Frame, Error> {
    let cs: Vec<Chunk> = {
        // `data` es una secuencia de sub-bloques (sin cabecera RIFF).
        let mut v = Vec::new();
        let mut p = 0usize;
        while p + 8 <= data.len() {
            let tag = [data[p], data[p + 1], data[p + 2], data[p + 3]];
            let size = le32(data, p + 4).unwrap_or(0) as usize;
            let end = (p + 8).saturating_add(size);
            v.push(Chunk { tag, body: &data[p + 8..end.min(data.len())], full: end <= data.len() });
            if end > data.len() {
                break;
            }
            p = end + (size & 1);
        }
        v
    };
    let mut alph: Option<&[u8]> = None;
    for c in &cs {
        match &c.tag {
            b"ALPH" => alph = Some(c.body),
            b"VP8 " => {
                let (w, h) = vp8::dims(c.body)?;
                limits.check(w, h)?;
                let d = vp8::decode(c.body, limits.max_pixels)?;
                let mut rgba = d.rgba;
                let (wu, hu) = (w as usize, h as usize);
                if let Some(a) = alph.and_then(|b| decode_alpha(b, wu, hu, limits.max_pixels)) {
                    for (p, &al) in rgba.chunks_exact_mut(4).zip(&a) {
                        p[3] = al;
                        p[0] = premul(p[0], al);
                        p[1] = premul(p[1], al);
                        p[2] = premul(p[2], al);
                    }
                }
                let complete = d.rows >= hu && c.full;
                if d.rows < hu {
                    rgba[d.rows * wu * 4..].fill(0);
                }
                return Ok(Frame { w, h, rgba, complete });
            }
            b"VP8L" => {
                let (w, h, hint) = vp8l::header(c.body)?;
                limits.check(w, h)?;
                let mut out = alloc_rgba(limits, w, h)?;
                let dec = vp8l::decode(c.body, limits.max_pixels)?;
                for (o, &p) in out.chunks_exact_mut(4).zip(&dec.argb).take(dec.rows * dec.w) {
                    let a = if hint { (p >> 24) as u8 } else { 255 };
                    o.copy_from_slice(&[premul((p >> 16) as u8, a), premul((p >> 8) as u8, a), premul(p as u8, a), a]);
                }
                let complete = dec.rows >= dec.h && c.full;
                return Ok(Frame { w, h, rgba: out, complete });
            }
            _ => {}
        }
    }
    Err(Error::Truncated)
}

pub(crate) fn decode(d: &[u8], limits: &Limits) -> Result<Image, Error> {
    let cs = chunks(d);
    let first = cs.first().ok_or(Error::Truncated)?;
    if parse_vp8x(first).is_some_and(|x| x.anim) {
        let mut a = Anim::new(d, limits)?;
        let r = a.next()?;
        if r.is_none() {
            return Err(Error::Truncated);
        }
        let (w, h) = (a.width(), a.height());
        return Ok(Image { width: w, height: h, rgba: std::mem::take(&mut a.canvas.px), complete: true, gamma: None });
    }
    let start = if parse_vp8x(first).is_some() { 1 } else { 0 };
    let from = cs.get(start..).unwrap_or(&[]);
    // Reconstruye la secuencia de sub-bloques desde el primer bloque de imagen.
    let mut joined = Vec::new();
    for c in from {
        if matches!(&c.tag, b"ALPH" | b"VP8 " | b"VP8L") {
            joined.extend_from_slice(&c.tag);
            joined.extend_from_slice(&(c.body.len() as u32).to_le_bytes());
            joined.extend_from_slice(c.body);
            if c.body.len() & 1 == 1 {
                joined.push(0);
            }
        }
    }
    let f = decode_frame(&joined, limits)?;
    Ok(Image { width: f.w, height: f.h, rgba: f.rgba, complete: f.complete, gamma: None })
}

struct FrameDesc<'a> {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    delay: u32,
    dispose_bg: bool,
    blend: bool,
    data: &'a [u8],
}

pub(crate) struct Anim<'a> {
    cw: u32,
    ch: u32,
    loops: u32,
    frames: Vec<FrameDesc<'a>>,
    pub canvas: Canvas,
    idx: usize,
    pending: Option<(Dispose, u32, u32, u32, u32)>,
    limits: Limits,
    ended: bool,
}

impl<'a> Anim<'a> {
    pub fn new(d: &'a [u8], limits: &Limits) -> Result<Anim<'a>, Error> {
        let cs = chunks(d);
        let first = cs.first().ok_or(Error::Truncated)?;
        let vx = parse_vp8x(first);
        let mut frames = Vec::new();
        let mut loops = 1;
        let (cw, ch);
        if let Some(x) = vx.as_ref().filter(|x| x.anim) {
            cw = x.w;
            ch = x.h;
            for c in &cs[1..] {
                match &c.tag {
                    b"ANIM" if c.body.len() >= 6 => loops = le16(c.body, 4).unwrap_or(0),
                    b"ANMF" if c.body.len() > 16 => {
                        let b = c.body;
                        frames.push(FrameDesc {
                            x: le24(b, 0).unwrap_or(0) * 2,
                            y: le24(b, 3).unwrap_or(0) * 2,
                            w: le24(b, 6).unwrap_or(0) + 1,
                            h: le24(b, 9).unwrap_or(0) + 1,
                            delay: le24(b, 12).unwrap_or(0),
                            dispose_bg: b[15] & 1 != 0,
                            blend: b[15] & 2 == 0,
                            data: &b[16..],
                        });
                        if frames.len() >= MAX_FRAMES {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        } else {
            // Imagen fija: un unico fotograma que ocupa todo el lienzo.
            let i = info(d)?;
            cw = i.width;
            ch = i.height;
            let start = if vx.is_some() { 1 } else { 0 };
            // Los bloques de imagen se vuelven a empaquetar con `decode`; aqui se usa el cuerpo RIFF tal cual.
            let body = d.get(12..).unwrap_or(&[]);
            let _ = start;
            frames.push(FrameDesc { x: 0, y: 0, w: cw, h: ch, delay: 0, dispose_bg: false, blend: false, data: body });
        }
        if frames.is_empty() {
            return Err(Error::Truncated);
        }
        Ok(Anim { cw, ch, loops, frames, canvas: Canvas::new(cw, ch, limits)?, idx: 0, pending: None, limits: *limits, ended: false })
    }
    pub fn width(&self) -> u32 {
        self.cw
    }
    pub fn height(&self) -> u32 {
        self.ch
    }
    pub fn loop_count(&self) -> u32 {
        self.loops
    }
    pub fn canvas(&self) -> &[u8] {
        &self.canvas.px
    }
    pub fn rewind(&mut self) {
        self.idx = 0;
        self.pending = None;
        self.ended = false;
        self.canvas.clear();
    }
    pub fn next(&mut self) -> Result<Option<u32>, Error> {
        if self.ended || self.idx >= self.frames.len() {
            return Ok(None);
        }
        let f = &self.frames[self.idx];
        let fits = f.x as u64 + f.w as u64 <= self.cw as u64 && f.y as u64 + f.h as u64 <= self.ch as u64;
        let res = if fits { decode_frame(f.data, &self.limits) } else { Err(Error::Corrupt("fotograma fuera del lienzo")) };
        let fr = match res {
            Ok(v) if v.w == f.w && v.h == f.h => v,
            Ok(_) => {
                self.ended = true;
                return if self.idx == 0 { Err(Error::Corrupt("tamano de fotograma")) } else { Ok(None) };
            }
            Err(e) => {
                self.ended = true;
                return if self.idx == 0 { Err(e) } else { Ok(None) };
            }
        };
        if let Some((d, x, y, w, h)) = self.pending.take() {
            self.canvas.apply_dispose(d, x, y, w, h);
        }
        self.canvas.blit(f.x, f.y, f.w, f.h, &fr.rgba, f.blend);
        self.pending = Some((if f.dispose_bg { Dispose::Background } else { Dispose::None }, f.x, f.y, f.w, f.h));
        let delay = f.delay;
        self.idx += 1;
        if !fr.complete {
            self.ended = true;
        }
        Ok(Some(delay))
    }
}
