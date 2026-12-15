//! GIF87a/89a: LZW, entrelazado, transparencia, animacion con disposal.

use crate::common::{Canvas, Dispose, Image, Limits, le16};
use crate::{Error, Format, Info};

const MAX_FRAMES: usize = 100_000;

struct Header {
    w: u32,
    h: u32,
    gpal: Vec<[u8; 3]>,
    body: usize,
}

fn read_pal(d: &[u8], p: usize, n: usize) -> Option<Vec<[u8; 3]>> {
    let s = d.get(p..p + n * 3)?;
    Some(s.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect())
}

fn header(d: &[u8]) -> Result<Header, Error> {
    if d.len() < 13 {
        return Err(Error::Truncated);
    }
    let (w, h) = (le16(d, 6).unwrap_or(0), le16(d, 8).unwrap_or(0));
    let flags = d[10];
    let mut p = 13;
    let mut gpal = Vec::new();
    if flags & 0x80 != 0 {
        let n = 2usize << (flags & 7);
        gpal = read_pal(d, p, n).ok_or(Error::Truncated)?;
        p += n * 3;
    }
    Ok(Header { w, h, gpal, body: p })
}

pub(crate) struct Anim<'a> {
    d: &'a [u8],
    hdr: Header,
    w: u32,
    h: u32,
    canvas: Canvas,
    pos: usize,
    idx: usize,
    pending: Option<(Dispose, u32, u32, u32, u32)>,
    loops: u32,
    ended: bool,
    limits: Limits,
    pub complete: bool,
}

struct Gce {
    delay: u32,
    transp: Option<u8>,
    dispose: Dispose,
}

/// Recorre bloques hasta el primer descriptor de imagen; devuelve su posicion.
fn first_image(d: &[u8], mut p: usize) -> Option<usize> {
    loop {
        match *d.get(p)? {
            0x2c => return Some(p),
            0x21 => {
                p += 2;
                loop {
                    let n = *d.get(p)? as usize;
                    p += 1 + n;
                    if n == 0 {
                        break;
                    }
                }
            }
            _ => return None,
        }
    }
}

impl<'a> Anim<'a> {
    pub fn new(d: &'a [u8], limits: &Limits) -> Result<Anim<'a>, Error> {
        let hdr = header(d)?;
        let (mut w, mut h) = (hdr.w, hdr.h);
        if w == 0 || h == 0 {
            let p = first_image(d, hdr.body).ok_or(Error::Truncated)?;
            w = le16(d, p + 1).unwrap_or(0) + le16(d, p + 5).unwrap_or(0);
            h = le16(d, p + 3).unwrap_or(0) + le16(d, p + 7).unwrap_or(0);
        }
        let canvas = Canvas::new(w, h, limits)?;
        let body = hdr.body;
        Ok(Anim {
            d,
            hdr,
            w,
            h,
            canvas,
            pos: body,
            idx: 0,
            pending: None,
            loops: 1,
            ended: false,
            limits: *limits,
            complete: true,
        })
    }
    pub fn width(&self) -> u32 {
        self.w
    }
    pub fn height(&self) -> u32 {
        self.h
    }
    pub fn loop_count(&self) -> u32 {
        self.loops
    }
    pub fn canvas(&self) -> &[u8] {
        &self.canvas.px
    }
    pub fn rewind(&mut self) {
        self.pos = self.hdr.body;
        self.idx = 0;
        self.pending = None;
        self.ended = false;
        self.canvas.clear();
    }

    pub fn next(&mut self) -> Result<Option<u32>, Error> {
        if self.ended || self.idx >= MAX_FRAMES {
            return Ok(None);
        }
        let r = self.next_inner();
        match r {
            Ok(Some(v)) => {
                self.idx += 1;
                Ok(Some(v))
            }
            Ok(None) => {
                self.ended = true;
                Ok(None)
            }
            Err(e) => {
                self.ended = true;
                if self.idx == 0 { Err(e) } else { Ok(None) }
            }
        }
    }

    fn next_inner(&mut self) -> Result<Option<u32>, Error> {
        let d = self.d;
        let mut gce = Gce { delay: 0, transp: None, dispose: Dispose::None };
        let mut p = self.pos;
        loop {
            match d.get(p).copied() {
                None => return Err(Error::Truncated),
                Some(0x3b) => return Ok(None),
                Some(0x21) => {
                    let label = *d.get(p + 1).ok_or(Error::Truncated)?;
                    p += 2;
                    let first = p;
                    loop {
                        let n = *d.get(p).ok_or(Error::Truncated)? as usize;
                        p += 1 + n;
                        if n == 0 {
                            break;
                        }
                    }
                    if label == 0xf9 && d.get(first) == Some(&4) && first + 5 <= d.len() {
                        let f = d[first + 1];
                        let mut delay = le16(d, first + 2).unwrap_or(0) * 10;
                        if delay <= 10 {
                            delay = 100;
                        }
                        gce = Gce {
                            delay,
                            transp: if f & 1 != 0 { Some(d[first + 4]) } else { None },
                            dispose: match (f >> 2) & 7 {
                                2 => Dispose::Background,
                                3 => Dispose::Previous,
                                _ => Dispose::None,
                            },
                        };
                    } else if label == 0xff && d.get(first) == Some(&11) && d.get(first + 1..first + 12) == Some(b"NETSCAPE2.0") {
                        if d.get(first + 12) == Some(&3) && d.get(first + 13) == Some(&1) {
                            let n = le16(d, first + 14).unwrap_or(0);
                            self.loops = if n == 0 { 0 } else { n + 1 };
                        }
                    }
                }
                Some(0x2c) => break,
                Some(_) => return Err(Error::Corrupt("bloque GIF")),
            }
        }
        // Descriptor de imagen.
        let (fx, fy) = (le16(d, p + 1).ok_or(Error::Truncated)?, le16(d, p + 3).ok_or(Error::Truncated)?);
        let (fw, fh) = (le16(d, p + 5).ok_or(Error::Truncated)?, le16(d, p + 7).ok_or(Error::Truncated)?);
        let flags = *d.get(p + 9).ok_or(Error::Truncated)?;
        p += 10;
        let mut lpal = None;
        if flags & 0x80 != 0 {
            let n = 2usize << (flags & 7);
            lpal = Some(read_pal(d, p, n).ok_or(Error::Truncated)?);
            p += n * 3;
        }
        let min = *d.get(p).ok_or(Error::Truncated)? as u32;
        p += 1;
        if !(1..=11).contains(&min) {
            return Err(Error::Corrupt("tamano minimo LZW"));
        }
        if fw == 0 || fh == 0 {
            return Err(Error::Corrupt("fotograma vacio"));
        }
        self.limits.check(fw, fh)?;
        // Reune sub-bloques.
        let mut lz = Vec::new();
        let mut trunc = false;
        loop {
            let Some(&n) = d.get(p) else {
                trunc = true;
                break;
            };
            p += 1;
            if n == 0 {
                break;
            }
            let end = p + n as usize;
            if end > d.len() {
                lz.extend_from_slice(&d[p..]);
                p = d.len();
                trunc = true;
                break;
            }
            lz.extend_from_slice(&d[p..end]);
            p = end;
        }
        let total = fw as usize * fh as usize;
        let mut idx = vec![0u8; total];
        let got = lzw(&lz, min, &mut idx);
        let ok = got == total && !trunc;
        if got == 0 && !ok {
            return Err(if trunc { Error::Truncated } else { Error::Corrupt("datos LZW") });
        }
        // Prepara el lienzo.
        if let Some((dsp, x, y, w, h)) = self.pending.take() {
            self.canvas.apply_dispose(dsp, x, y, w, h);
        }
        let mut dsp = gce.dispose;
        if dsp == Dispose::Previous {
            if self.idx == 0 {
                dsp = Dispose::Background;
            } else {
                self.canvas.save();
            }
        }
        let pal = lpal.as_ref().unwrap_or(&self.hdr.gpal);
        let interlaced = flags & 0x40 != 0;
        let order = row_order(fh as usize, interlaced);
        let (cw, ch) = (self.w as usize, self.h as usize);
        for (src_row, &dy) in order.iter().enumerate() {
            let y = fy as usize + dy;
            if y >= ch {
                continue;
            }
            for x in 0..fw as usize {
                let cx = fx as usize + x;
                if cx >= cw {
                    break;
                }
                let i = idx[src_row * fw as usize + x];
                if Some(i) == gce.transp {
                    continue;
                }
                let c = pal.get(i as usize).copied().unwrap_or([0, 0, 0]);
                let o = (y * cw + cx) * 4;
                self.canvas.px[o..o + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        self.pending = Some((dsp, fx, fy, fw, fh));
        self.pos = p;
        if !ok {
            self.complete = false;
            self.ended = true;
        }
        Ok(Some(gce.delay))
    }
}

fn row_order(h: usize, interlaced: bool) -> Vec<usize> {
    if !interlaced {
        return (0..h).collect();
    }
    let mut v = Vec::with_capacity(h);
    for (start, step) in [(0, 8), (4, 8), (2, 4), (1, 2)] {
        let mut y = start;
        while y < h {
            v.push(y);
            y += step;
        }
    }
    v
}

/// LZW de GIF. Devuelve cuantos indices se escribieron.
fn lzw(data: &[u8], min: u32, out: &mut [u8]) -> usize {
    let clear = 1u32 << min;
    let eoi = clear + 1;
    let mut prefix = [0u16; 4096];
    let mut suffix = [0u8; 4096];
    let mut lens = [0u16; 4096];
    for i in 0..clear as usize {
        suffix[i] = i as u8;
        lens[i] = 1;
    }
    let mut size = min + 1;
    let mut next = eoi + 1;
    let mut prev: Option<u32> = None;
    let (mut acc, mut nb, mut pos) = (0u32, 0u32, 0usize);
    let mut o = 0usize;
    loop {
        while nb < size {
            let Some(&b) = data.get(pos) else { return o };
            acc |= (b as u32) << nb;
            nb += 8;
            pos += 1;
        }
        let code = acc & ((1 << size) - 1);
        acc >>= size;
        nb -= size;
        if code == clear {
            size = min + 1;
            next = eoi + 1;
            prev = None;
            continue;
        }
        if code == eoi {
            return o;
        }
        let first;
        let len;
        if code < next {
            len = lens[code as usize] as usize;
            if o + len > out.len() {
                let part = out.len() - o;
                // Escribe solo lo que cabe.
                let mut c = code as usize;
                let mut tmp = Vec::with_capacity(len);
                for _ in 0..len {
                    tmp.push(suffix[c]);
                    c = prefix[c] as usize;
                }
                tmp.reverse();
                out[o..].copy_from_slice(&tmp[..part]);
                return out.len();
            }
            let mut c = code as usize;
            for k in (0..len).rev() {
                out[o + k] = suffix[c];
                c = prefix[c] as usize;
            }
            first = out[o];
        } else if code == next && prev.is_some() {
            let Some(pc) = prev else { return o };
            let pl = lens[pc as usize] as usize;
            len = pl + 1;
            if o + len > out.len() {
                return o;
            }
            let mut c = pc as usize;
            for k in (0..pl).rev() {
                out[o + k] = suffix[c];
                c = prefix[c] as usize;
            }
            first = out[o];
            out[o + pl] = first;
        } else {
            return o;
        }
        o += len;
        if let Some(pc) = prev {
            if next < 4096 {
                prefix[next as usize] = pc as u16;
                suffix[next as usize] = first;
                lens[next as usize] = lens[pc as usize] + 1;
                next += 1;
                if next == (1 << size) && size < 12 {
                    size += 1;
                }
            }
        }
        prev = Some(code);
        if o == out.len() {
            return o;
        }
    }
}

pub(crate) fn info(d: &[u8]) -> Result<Info, Error> {
    let h = header(d)?;
    let (mut w, mut hh) = (h.w, h.h);
    if w == 0 || hh == 0 {
        let p = first_image(d, h.body).ok_or(Error::Truncated)?;
        w = le16(d, p + 1).unwrap_or(0) + le16(d, p + 5).unwrap_or(0);
        hh = le16(d, p + 3).unwrap_or(0) + le16(d, p + 7).unwrap_or(0);
    }
    // Animado si hay un segundo descriptor de imagen (recorrido ligero de bloques).
    let mut animated = false;
    let mut p = h.body;
    let mut images = 0;
    while let Some(&b) = d.get(p) {
        match b {
            0x21 => {
                p += 2;
                while let Some(&n) = d.get(p) {
                    p += 1 + n as usize;
                    if n == 0 {
                        break;
                    }
                }
            }
            0x2c => {
                images += 1;
                if images > 1 {
                    animated = true;
                    break;
                }
                let Some(&fl) = d.get(p + 9) else { break };
                p += 10;
                if fl & 0x80 != 0 {
                    p += (2usize << (fl & 7)) * 3;
                }
                p += 1;
                while let Some(&n) = d.get(p) {
                    p += 1 + n as usize;
                    if n == 0 {
                        break;
                    }
                }
            }
            _ => break,
        }
    }
    Ok(Info { format: Format::Gif, width: w, height: hh, has_alpha: true, animated, orientation: 1 })
}

pub(crate) fn decode(d: &[u8], limits: &Limits) -> Result<Image, Error> {
    let mut a = Anim::new(d, limits)?;
    let r = a.next()?;
    if r.is_none() {
        return Err(Error::Truncated);
    }
    let w = a.w;
    let h = a.h;
    let mut rgba = std::mem::take(&mut a.canvas.px);
    // El lienzo ya es premultiplicado (pixeles opacos o transparentes).
    rgba.shrink_to_fit();
    Ok(Image { width: w, height: h, rgba, complete: a.complete, gamma: None })
}
