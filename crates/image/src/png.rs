//! PNG y APNG: todos los tipos de color, 8/16 bits, interlazado Adam7, tRNS, gAMA.

use crate::common::{Canvas, Dispose, Image, Limits, alloc_rgba, be32, premul};
use crate::{Error, Format, Info};
use rsm_codec::{Crc32, Decoder, Format as Z};

const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MAX_FRAMES: usize = 100_000;
const ADAM7: [(u32, u32, u32, u32); 7] = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];

#[derive(Clone, Copy)]
struct Hdr {
    w: u32,
    h: u32,
    depth: u8,
    ctype: u8,
    interlace: bool,
}

impl Hdr {
    fn channels(&self) -> usize {
        match self.ctype {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            _ => 4,
        }
    }
    fn bits_per_pixel(&self) -> usize {
        self.channels() * self.depth as usize
    }
    fn row_bytes(&self, pw: u32) -> usize {
        (pw as usize * self.bits_per_pixel()).div_ceil(8)
    }
}

fn parse_ihdr(body: &[u8]) -> Result<Hdr, Error> {
    if body.len() < 13 {
        return Err(Error::Corrupt("IHDR"));
    }
    let h = Hdr {
        w: be32(body, 0).unwrap_or(0),
        h: be32(body, 4).unwrap_or(0),
        depth: body[8],
        ctype: body[9],
        interlace: body[12] == 1,
    };
    let ok = match h.ctype {
        0 => matches!(h.depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(h.depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(h.depth, 8 | 16),
        _ => false,
    };
    if !ok || body[10] != 0 || body[11] != 0 || body[12] > 1 {
        return Err(Error::Corrupt("IHDR invalido"));
    }
    if h.w == 0 || h.h == 0 || h.w > 0x7fff_ffff || h.h > 0x7fff_ffff {
        return Err(Error::Corrupt("dimensiones"));
    }
    Ok(h)
}

struct Chunk<'a> {
    ty: [u8; 4],
    body: &'a [u8],
    full: bool,
    crc_ok: bool,
}

struct Chunks<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Iterator for Chunks<'a> {
    type Item = Chunk<'a>;
    fn next(&mut self) -> Option<Chunk<'a>> {
        let d = self.d;
        let len = be32(d, self.p)? as usize;
        let ty: [u8; 4] = d.get(self.p + 4..self.p + 8)?.try_into().ok()?;
        let start = self.p + 8;
        let avail = d.len() - start;
        if len > avail || avail - len < 4 {
            self.p = d.len();
            return Some(Chunk { ty, body: &d[start..start + len.min(avail)], full: false, crc_ok: true });
        }
        let body = &d[start..start + len];
        let want = be32(d, start + len)?;
        let mut c = Crc32::new();
        c.update(&ty);
        c.update(body);
        self.p = start + len + 4;
        Some(Chunk { ty, body, full: true, crc_ok: c.finish() == want })
    }
}

fn chunks(d: &[u8]) -> Chunks<'_> {
    Chunks { d, p: 8 }
}

struct Meta {
    hdr: Hdr,
    pal: Vec<[u8; 4]>,
    trns: Vec<u8>,
    gamma: Option<u32>,
    actl: Option<(u32, u32)>,
}

struct FrameDesc<'a> {
    w: u32,
    h: u32,
    x: u32,
    y: u32,
    delay_ms: u32,
    dispose: Dispose,
    over: bool,
    data: Vec<&'a [u8]>,
}

struct Scan<'a> {
    meta: Meta,
    default_data: Vec<&'a [u8]>,
    frames: Vec<FrameDesc<'a>>,
    saw_idat: bool,
}

fn scan(data: &[u8], want_frames: bool) -> Result<Scan<'_>, Error> {
    if !data.starts_with(SIG) {
        return Err(Error::UnknownFormat);
    }
    let mut it = chunks(data);
    let first = it.next().ok_or(Error::Truncated)?;
    if &first.ty != b"IHDR" || !first.full {
        return Err(Error::Corrupt("falta IHDR"));
    }
    if !first.crc_ok {
        return Err(Error::Corrupt("CRC de IHDR"));
    }
    let hdr = parse_ihdr(first.body)?;
    let meta = Meta { hdr, pal: Vec::new(), trns: Vec::new(), gamma: None, actl: None };
    let mut s = Scan { meta, default_data: Vec::new(), frames: Vec::new(), saw_idat: false };
    let mut pending: Option<FrameDesc> = None;
    let mut plte_raw: Vec<u8> = Vec::new();
    let mut idat_done = false;
    for c in it {
        match &c.ty {
            b"PLTE" if !s.saw_idat && c.crc_ok => plte_raw = c.body.to_vec(),
            b"tRNS" if !s.saw_idat && c.crc_ok => s.meta.trns = c.body.to_vec(),
            b"gAMA" if !s.saw_idat && c.crc_ok && c.body.len() == 4 => s.meta.gamma = be32(c.body, 0),
            b"acTL" if !s.saw_idat && c.crc_ok && c.body.len() >= 8 => {
                s.meta.actl = Some((be32(c.body, 0).unwrap_or(0), be32(c.body, 4).unwrap_or(0)));
            }
            b"fcTL" if c.crc_ok && c.body.len() >= 26 && s.meta.actl.is_some() && want_frames => {
                if let Some(p) = pending.take() {
                    s.frames.push(p);
                }
                if s.frames.len() >= MAX_FRAMES {
                    break;
                }
                let b = c.body;
                let (num, den) = (u16::from_be_bytes([b[20], b[21]]) as u32, u16::from_be_bytes([b[22], b[23]]) as u32);
                let den = if den == 0 { 100 } else { den };
                pending = Some(FrameDesc {
                    w: be32(b, 4).unwrap_or(0),
                    h: be32(b, 8).unwrap_or(0),
                    x: be32(b, 12).unwrap_or(0),
                    y: be32(b, 16).unwrap_or(0),
                    delay_ms: (num * 1000 + den / 2) / den,
                    dispose: match b[24] {
                        1 => Dispose::Background,
                        2 => Dispose::Previous,
                        _ => Dispose::None,
                    },
                    over: b[25] == 1,
                    data: Vec::new(),
                });
            }
            b"IDAT" if !idat_done => {
                if !s.saw_idat {
                    s.saw_idat = true;
                    if s.meta.hdr.ctype == 3 && plte_raw.is_empty() {
                        return Err(Error::Corrupt("falta PLTE"));
                    }
                }
                if !c.crc_ok {
                    idat_done = true;
                    continue;
                }
                s.default_data.push(c.body);
                if let Some(p) = pending.as_mut() {
                    p.data.push(c.body);
                }
                if !c.full {
                    idat_done = true;
                }
            }
            b"fdAT" if c.crc_ok && c.body.len() > 4 => {
                if let Some(p) = pending.as_mut() {
                    if s.saw_idat {
                        p.data.push(&c.body[4..]);
                    }
                }
            }
            b"IEND" => break,
            _ => {}
        }
        if !c.full {
            break;
        }
    }
    if let Some(p) = pending.take() {
        s.frames.push(p);
    }
    if !plte_raw.is_empty() {
        let n = (plte_raw.len() / 3).min(256);
        for i in 0..n {
            let a = s.meta.trns.get(i).copied().unwrap_or(255);
            let (r, g, b) = (plte_raw[i * 3], plte_raw[i * 3 + 1], plte_raw[i * 3 + 2]);
            s.meta.pal.push([premul(r, a), premul(g, a), premul(b, a), a]);
        }
    }
    Ok(s)
}

pub(crate) fn info(data: &[u8]) -> Result<Info, Error> {
    let s = scan(data, false)?;
    let h = s.meta.hdr;
    Ok(Info {
        format: Format::Png,
        width: h.w,
        height: h.h,
        has_alpha: matches!(h.ctype, 4 | 6) || !s.meta.trns.is_empty(),
        animated: s.meta.actl.is_some_and(|(n, _)| n > 1),
        orientation: 1,
    })
}

fn unfilter(f: u8, row: &mut [u8], prev: &[u8], bpp: usize) -> Result<(), Error> {
    match f {
        0 => {}
        1 => {
            for i in bpp..row.len() {
                row[i] = row[i].wrapping_add(row[i - bpp]);
            }
        }
        2 => {
            for (r, p) in row.iter_mut().zip(prev) {
                *r = r.wrapping_add(*p);
            }
        }
        3 => {
            for i in 0..row.len() {
                let a = if i >= bpp { row[i - bpp] as u32 } else { 0 };
                row[i] = row[i].wrapping_add(((a + prev[i] as u32) / 2) as u8);
            }
        }
        4 => {
            for i in 0..row.len() {
                let (a, c) = if i >= bpp { (row[i - bpp] as i32, prev[i - bpp] as i32) } else { (0, 0) };
                let b = prev[i] as i32;
                let p = a + b - c;
                let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                let pr = if pa <= pb && pa <= pc {
                    a
                } else if pb <= pc {
                    b
                } else {
                    c
                };
                row[i] = row[i].wrapping_add(pr as u8);
            }
        }
        _ => return Err(Error::Corrupt("filtro")),
    }
    Ok(())
}

impl Meta {
    /// Convierte una fila sin filtrar a RGBA premultiplicado.
    fn convert(&self, row: &[u8], n: usize, dst: &mut [u8]) {
        let h = &self.hdr;
        let depth = h.depth as usize;
        let key16 = |i: usize| -> Option<u32> {
            if self.trns.len() >= 2 * i + 2 {
                Some(u16::from_be_bytes([self.trns[2 * i], self.trns[2 * i + 1]]) as u32)
            } else {
                None
            }
        };
        match (h.ctype, depth) {
            (0, 16) => {
                let key = key16(0);
                for i in 0..n {
                    let v = u16::from_be_bytes([row[2 * i], row[2 * i + 1]]) as u32;
                    let g = row[2 * i];
                    let a = if key == Some(v) { 0 } else { 255 };
                    dst[4 * i..4 * i + 4].copy_from_slice(&[premul(g, a), premul(g, a), premul(g, a), a]);
                }
            }
            (0, d) => {
                let key = key16(0);
                let mask = (1u32 << d) - 1;
                for i in 0..n {
                    let v = if d == 8 {
                        row[i] as u32
                    } else {
                        let bit = i * d;
                        ((row[bit / 8] as u32) >> (8 - d - bit % 8)) & mask
                    };
                    let g = (v * 255 / mask) as u8;
                    let a = if key == Some(v) { 0 } else { 255 };
                    dst[4 * i..4 * i + 4].copy_from_slice(&[premul(g, a), premul(g, a), premul(g, a), a]);
                }
            }
            (2, 8) => {
                let key = (key16(0), key16(1), key16(2));
                for i in 0..n {
                    let (r, g, b) = (row[3 * i], row[3 * i + 1], row[3 * i + 2]);
                    let a = if key == (Some(r as u32), Some(g as u32), Some(b as u32)) { 0 } else { 255 };
                    dst[4 * i..4 * i + 4].copy_from_slice(&[premul(r, a), premul(g, a), premul(b, a), a]);
                }
            }
            (2, _) => {
                let key = (key16(0), key16(1), key16(2));
                for i in 0..n {
                    let s = |k: usize| u16::from_be_bytes([row[6 * i + 2 * k], row[6 * i + 2 * k + 1]]) as u32;
                    let a = if key == (Some(s(0)), Some(s(1)), Some(s(2))) { 0 } else { 255 };
                    let (r, g, b) = (row[6 * i], row[6 * i + 2], row[6 * i + 4]);
                    dst[4 * i..4 * i + 4].copy_from_slice(&[premul(r, a), premul(g, a), premul(b, a), a]);
                }
            }
            (3, d) => {
                let mask = (1usize << d) - 1;
                for i in 0..n {
                    let idx = if d == 8 {
                        row[i] as usize
                    } else {
                        let bit = i * d;
                        ((row[bit / 8] as usize) >> (8 - d - bit % 8)) & mask
                    };
                    let p = self.pal.get(idx).copied().unwrap_or([0, 0, 0, 255]);
                    dst[4 * i..4 * i + 4].copy_from_slice(&p);
                }
            }
            (4, 8) => {
                for i in 0..n {
                    let (g, a) = (row[2 * i], row[2 * i + 1]);
                    let p = premul(g, a);
                    dst[4 * i..4 * i + 4].copy_from_slice(&[p, p, p, a]);
                }
            }
            (4, _) => {
                for i in 0..n {
                    let (g, a) = (row[4 * i], row[4 * i + 2]);
                    let p = premul(g, a);
                    dst[4 * i..4 * i + 4].copy_from_slice(&[p, p, p, a]);
                }
            }
            (_, 8) => {
                for i in 0..n {
                    let a = row[4 * i + 3];
                    if a == 255 {
                        dst[4 * i..4 * i + 4].copy_from_slice(&row[4 * i..4 * i + 4]);
                    } else {
                        dst[4 * i..4 * i + 4].copy_from_slice(&[
                            premul(row[4 * i], a),
                            premul(row[4 * i + 1], a),
                            premul(row[4 * i + 2], a),
                            a,
                        ]);
                    }
                }
            }
            _ => {
                for i in 0..n {
                    let a = row[8 * i + 6];
                    dst[4 * i..4 * i + 4].copy_from_slice(&[
                        premul(row[8 * i], a),
                        premul(row[8 * i + 2], a),
                        premul(row[8 * i + 4], a),
                        a,
                    ]);
                }
            }
        }
    }
}

/// Decodifica los datos zlib de una imagen (fotograma) de `fw` x `fh`.
fn decode_pixels(meta: &Meta, fw: u32, fh: u32, parts: &[&[u8]], limits: &Limits) -> Result<(Vec<u8>, bool), Error> {
    let h = meta.hdr;
    let mut out = alloc_rgba(limits, fw, fh)?;
    let passes: Vec<(u32, u32, u32, u32)> = if h.interlace { ADAM7.to_vec() } else { vec![(0, 0, 1, 1)] };
    // (pw, ph, rowbytes) por pasada y total esperado.
    let mut shapes = Vec::new();
    let mut expected = 0u64;
    for &(x0, y0, dx, dy) in &passes {
        let pw = if fw > x0 { (fw - x0).div_ceil(dx) } else { 0 };
        let ph = if fh > y0 { (fh - y0).div_ceil(dy) } else { 0 };
        if pw > 0 && ph > 0 {
            let rb = h.row_bytes(pw);
            expected += ph as u64 * (rb as u64 + 1);
            shapes.push((x0, y0, dx, dy, pw, ph, rb));
        }
    }
    let bpp = h.bits_per_pixel().div_ceil(8).max(1);
    let mut st = RowState {
        shapes,
        bpp,
        si: 0,
        row_i: 0,
        consumed: 0,
        prev: Vec::new(),
        cur: Vec::new(),
        tmp: Vec::new(),
        rows_done: 0,
        failed: false,
    };
    let mut dec = Decoder::new(Z::Zlib, expected.min(usize::MAX as u64) as usize);
    let mut buf: Vec<u8> = Vec::new();
    'outer: for part in parts {
        for piece in part.chunks(16384) {
            let r = dec.feed(piece, &mut buf);
            st.process(meta, fw, &mut buf, &mut out);
            if r.is_err() {
                st.failed = true;
            }
            if st.failed || st.si >= st.shapes.len() {
                break 'outer;
            }
        }
    }
    if !st.failed && st.si < st.shapes.len() {
        // Ultimo intento con lo que quede retenido.
        if dec.finish(&mut buf).is_err() && !dec.is_done() {
            // Truncado: se queda con las filas ya producidas.
        }
        st.process(meta, fw, &mut buf, &mut out);
    }
    let complete = st.si >= st.shapes.len() && !st.failed;
    if st.rows_done == 0 {
        return Err(if st.failed { Error::Corrupt("datos de imagen") } else { Error::Truncated });
    }
    Ok((out, complete))
}

struct RowState {
    shapes: Vec<(u32, u32, u32, u32, u32, u32, usize)>,
    bpp: usize,
    si: usize,
    row_i: u32,
    consumed: usize,
    prev: Vec<u8>,
    cur: Vec<u8>,
    tmp: Vec<u8>,
    rows_done: u64,
    failed: bool,
}

impl RowState {
    /// Procesa las filas completas de `buf`.
    fn process(&mut self, meta: &Meta, fw: u32, buf: &mut Vec<u8>, out: &mut [u8]) {
        while self.si < self.shapes.len() {
            let (x0, y0, dx, dy, pw, ph, rb) = self.shapes[self.si];
            if buf.len() - self.consumed < rb + 1 {
                break;
            }
            if self.row_i == 0 {
                self.prev.clear();
                self.prev.resize(rb, 0);
            }
            let f = buf[self.consumed];
            self.cur.clear();
            self.cur.extend_from_slice(&buf[self.consumed + 1..self.consumed + 1 + rb]);
            self.consumed += rb + 1;
            if unfilter(f, &mut self.cur, &self.prev, self.bpp).is_err() {
                self.failed = true;
                break;
            }
            let y = y0 + self.row_i * dy;
            if dx == 1 {
                let o = y as usize * fw as usize * 4;
                meta.convert(&self.cur, pw as usize, &mut out[o..o + pw as usize * 4]);
            } else {
                self.tmp.resize(pw as usize * 4, 0);
                meta.convert(&self.cur, pw as usize, &mut self.tmp);
                for i in 0..pw {
                    let x = x0 + i * dx;
                    let o = (y as usize * fw as usize + x as usize) * 4;
                    out[o..o + 4].copy_from_slice(&self.tmp[i as usize * 4..i as usize * 4 + 4]);
                }
            }
            std::mem::swap(&mut self.prev, &mut self.cur);
            self.rows_done += 1;
            self.row_i += 1;
            if self.row_i == ph {
                self.si += 1;
                self.row_i = 0;
            }
        }
        if self.consumed > 0 {
            buf.drain(..self.consumed);
            self.consumed = 0;
        }
    }
}

pub(crate) fn decode(data: &[u8], limits: &Limits) -> Result<Image, Error> {
    let s = scan(data, false)?;
    let h = s.meta.hdr;
    limits.check(h.w, h.h)?;
    if s.default_data.is_empty() {
        return Err(Error::Truncated);
    }
    let (rgba, complete) = decode_pixels(&s.meta, h.w, h.h, &s.default_data, limits)?;
    Ok(Image { width: h.w, height: h.h, rgba, complete, gamma: s.meta.gamma.map(|g| g as f32 / 100000.0) })
}

pub(crate) struct Anim<'a> {
    meta: Meta,
    frames: Vec<FrameDesc<'a>>,
    canvas: Canvas,
    idx: usize,
    pending: Option<(Dispose, u32, u32, u32, u32)>,
    limits: Limits,
    ended: bool,
    loops: u32,
}

impl<'a> Anim<'a> {
    pub fn new(data: &'a [u8], limits: &Limits) -> Result<Self, Error> {
        let mut s = scan(data, true)?;
        let h = s.meta.hdr;
        limits.check(h.w, h.h)?;
        let animated = s.meta.actl.is_some() && !s.frames.is_empty();
        if !animated {
            s.frames.clear();
            if s.default_data.is_empty() {
                return Err(Error::Truncated);
            }
            s.frames.push(FrameDesc {
                w: h.w,
                h: h.h,
                x: 0,
                y: 0,
                delay_ms: 0,
                dispose: Dispose::None,
                over: false,
                data: std::mem::take(&mut s.default_data),
            });
        }
        let loops = s.meta.actl.map_or(1, |(_, l)| l);
        Ok(Anim {
            canvas: Canvas::new(h.w, h.h, limits)?,
            meta: s.meta,
            frames: s.frames,
            idx: 0,
            pending: None,
            limits: *limits,
            ended: false,
            loops,
        })
    }

    pub fn width(&self) -> u32 {
        self.meta.hdr.w
    }
    pub fn height(&self) -> u32 {
        self.meta.hdr.h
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
        let (cw, ch) = (self.meta.hdr.w, self.meta.hdr.h);
        let fits = f.w > 0 && f.h > 0 && f.x as u64 + f.w as u64 <= cw as u64 && f.y as u64 + f.h as u64 <= ch as u64;
        if !fits {
            self.ended = true;
            return if self.idx == 0 { Err(Error::Corrupt("fcTL fuera del lienzo")) } else { Ok(None) };
        }
        let res = decode_pixels(&self.meta, f.w, f.h, &f.data, &self.limits);
        let (px, complete) = match res {
            Ok(v) => v,
            Err(e) => {
                self.ended = true;
                return if self.idx == 0 { Err(e) } else { Ok(None) };
            }
        };
        if let Some((d, x, y, w, h)) = self.pending.take() {
            self.canvas.apply_dispose(d, x, y, w, h);
        }
        let dispose = if self.idx == 0 && f.dispose == Dispose::Previous { Dispose::Background } else { f.dispose };
        if dispose == Dispose::Previous {
            self.canvas.save();
        }
        self.canvas.blit(f.x, f.y, f.w, f.h, &px, f.over);
        self.pending = Some((dispose, f.x, f.y, f.w, f.h));
        let delay = f.delay_ms;
        self.idx += 1;
        if !complete {
            self.ended = true;
        }
        Ok(Some(delay))
    }
}
