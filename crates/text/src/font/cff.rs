//! Contornos CFF (Type 2) y CFF2 (con blend de variaciones).

use super::reader::*;
use super::var::ItemVariationStore;
use super::{Font, OutlineSink};

/// Profundidad maxima de llamadas a subrutinas (la especificacion fija 10).
const MAX_SUBR_DEPTH: u32 = 10;
/// Operadores maximos interpretados por glifo.
const MAX_OPS: u32 = 50_000;
/// Maximo de FDs en fuentes CID.
const MAX_FDS: usize = 256;

#[derive(Debug, Clone, Copy, Default)]
struct Index {
    count: u32,
    off_size: u8,
    offsets: usize,
    data: usize,
}

impl Index {
    fn parse(d: &[u8], at: usize, cff2: bool) -> Option<(Index, usize)> {
        let (count, hdr) = if cff2 { (u32_at(d, at)?, 4) } else { (u16_at(d, at)? as u32, 2) };
        if count == 0 {
            return Some((Index::default(), at + hdr));
        }
        let off_size = u8_at(d, at + hdr)?;
        if !(1..=4).contains(&off_size) {
            return None;
        }
        let offsets = at + hdr + 1;
        let data = offsets.checked_add((count as usize + 1).checked_mul(off_size as usize)?)? - 1;
        let idx = Index { count, off_size, offsets, data };
        let last = idx.offset(d, count)?;
        let end = data.checked_add(last)?;
        if end > d.len() {
            return None;
        }
        Some((idx, end))
    }
    fn offset(&self, d: &[u8], i: u32) -> Option<usize> {
        let p = self.offsets + i as usize * self.off_size as usize;
        let mut v = 0usize;
        for k in 0..self.off_size as usize {
            v = (v << 8) | u8_at(d, p + k)? as usize;
        }
        Some(v)
    }
    fn get<'a>(&self, d: &'a [u8], i: u32) -> Option<&'a [u8]> {
        if i >= self.count {
            return None;
        }
        let a = self.offset(d, i)?;
        let b = self.offset(d, i + 1)?;
        if a == 0 || b < a {
            return None;
        }
        d.get(self.data + a..self.data + b)
    }
}

fn subr_bias(count: u32) -> i32 {
    if count < 1240 {
        107
    } else if count < 33900 {
        1131
    } else {
        32768
    }
}

/// Recorre un DICT; llama a `f(op, operandos)`.
fn parse_dict(d: &[u8], f: &mut dyn FnMut(u16, &[f64])) -> Option<()> {
    let mut ops: Vec<f64> = Vec::with_capacity(16);
    let mut p = 0usize;
    while p < d.len() {
        let b = d[p];
        p += 1;
        match b {
            0..=21 => {
                let op = if b == 12 {
                    let b1 = *d.get(p)?;
                    p += 1;
                    1200 + b1 as u16
                } else {
                    b as u16
                };
                f(op, &ops);
                ops.clear();
            }
            22..=24 => {
                // vsindex / blend en CFF2: se reducen los operandos de forma simplificada.
                if b == 23 && !ops.is_empty() {
                    let n = *ops.last()? as usize;
                    ops.truncate(n.min(ops.len()));
                } else {
                    f(b as u16, &ops);
                    ops.clear();
                }
            }
            28 => {
                ops.push(i16_at(d, p)? as f64);
                p += 2;
            }
            29 => {
                ops.push(i32_at(d, p)? as f64);
                p += 4;
            }
            30 => {
                let mut s = String::new();
                'outer: loop {
                    let byte = *d.get(p)?;
                    p += 1;
                    for nib in [byte >> 4, byte & 15] {
                        match nib {
                            0..=9 => s.push((b'0' + nib) as char),
                            0xa => s.push('.'),
                            0xb => s.push('E'),
                            0xc => s.push_str("E-"),
                            0xe => s.push('-'),
                            0xf => break 'outer,
                            _ => {}
                        }
                    }
                    if s.len() > 64 {
                        return None;
                    }
                }
                ops.push(s.parse::<f64>().unwrap_or(0.0));
            }
            32..=246 => ops.push(b as f64 - 139.0),
            247..=250 => {
                ops.push((b as f64 - 247.0) * 256.0 + *d.get(p)? as f64 + 108.0);
                p += 1;
            }
            251..=254 => {
                ops.push(-(b as f64 - 251.0) * 256.0 - *d.get(p)? as f64 - 108.0);
                p += 1;
            }
            _ => return None,
        }
        if ops.len() > 513 {
            return None;
        }
    }
    Some(())
}

#[derive(Debug)]
pub(crate) struct Cff {
    cff2: bool,
    charstrings: Index,
    gsubrs: Index,
    /// Subrs locales por FD (o una sola entrada).
    subrs: Vec<Index>,
    fdselect: Option<usize>,
    vstore: Option<usize>,
}

fn private_subrs(d: &[u8], size: usize, off: usize, cff2: bool) -> Index {
    let Some(pd) = slice(d, off, size) else { return Index::default() };
    let mut subrs = None;
    parse_dict(pd, &mut |op, a| {
        if op == 19
            && let Some(&v) = a.first()
            && v >= 0.0
        {
            subrs = Some(v as usize);
        }
    });
    match subrs {
        Some(s) => Index::parse(d, off + s, cff2).map(|x| x.0).unwrap_or_default(),
        None => Index::default(),
    }
}

impl Cff {
    pub(crate) fn parse(d: &[u8], cff2: bool) -> Option<Cff> {
        let hdr = u8_at(d, 2)? as usize;
        let (top, gsub_at) = if cff2 {
            let len = u16_at(d, 3)? as usize;
            (slice(d, hdr, len)?, hdr + len)
        } else {
            let (_names, p) = Index::parse(d, hdr, false)?;
            let (tops, p) = Index::parse(d, p, false)?;
            let (_strings, p) = Index::parse(d, p, false)?;
            (tops.get(d, 0)?, p)
        };
        let (gsubrs, _) = Index::parse(d, gsub_at, cff2)?;
        let mut cs = None;
        let mut private = None;
        let mut fdarray = None;
        let mut fdselect = None;
        let mut vstore = None;
        parse_dict(top, &mut |op, a| match op {
            17 => cs = a.first().map(|&v| v as usize),
            18 if a.len() >= 2 => private = Some((a[0] as usize, a[1] as usize)),
            1236 => fdarray = a.first().map(|&v| v as usize),
            1237 => fdselect = a.first().map(|&v| v as usize),
            24 => vstore = a.first().map(|&v| v as usize),
            _ => {}
        })?;
        let (charstrings, _) = Index::parse(d, cs?, cff2)?;
        let mut subrs = Vec::new();
        if let Some(fa) = fdarray {
            let (fds, _) = Index::parse(d, fa, cff2)?;
            for i in 0..(fds.count as usize).min(MAX_FDS) {
                let Some(fd) = fds.get(d, i as u32) else {
                    subrs.push(Index::default());
                    continue;
                };
                let mut pr = None;
                parse_dict(fd, &mut |op, a| {
                    if op == 18 && a.len() >= 2 {
                        pr = Some((a[0] as usize, a[1] as usize));
                    }
                });
                subrs.push(match pr {
                    Some((sz, off)) => private_subrs(d, sz, off, cff2),
                    None => Index::default(),
                });
            }
        } else if let Some((sz, off)) = private {
            subrs.push(private_subrs(d, sz, off, cff2));
        }
        Some(Cff { cff2, charstrings, gsubrs, subrs, fdselect: if fdarray.is_some() { fdselect } else { None }, vstore })
    }

    fn fd_for(&self, d: &[u8], gid: u16) -> usize {
        let Some(fs) = self.fdselect else { return 0 };
        let g = gid as u32;
        match u8_at(d, fs) {
            Some(0) => u8_at(d, fs + 1 + gid as usize).unwrap_or(0) as usize,
            Some(3) => {
                let n = u16_at(d, fs + 1).unwrap_or(0) as usize;
                for i in 0..n {
                    let r = fs + 3 + i * 3;
                    let first = u16_at(d, r).unwrap_or(0) as u32;
                    let next = u16_at(d, r + 3).unwrap_or(0) as u32;
                    if g >= first && g < next {
                        return u8_at(d, r + 2).unwrap_or(0) as usize;
                    }
                }
                0
            }
            Some(4) => {
                let n = u32_at(d, fs + 1).unwrap_or(0) as usize;
                for i in 0..n.min(65536) {
                    let r = fs + 5 + i * 6;
                    let first = u32_at(d, r).unwrap_or(0);
                    let next = u32_at(d, r + 6).unwrap_or(0);
                    if g >= first && g < next {
                        return u16_at(d, r + 4).unwrap_or(0) as usize;
                    }
                }
                0
            }
            _ => 0,
        }
    }

    pub(crate) fn outline(&self, font: &Font, gid: u16, sink: &mut dyn OutlineSink) -> bool {
        let tag = if self.cff2 { b"CFF2" } else { b"CFF " };
        let Some(d) = font.t(tag) else { return false };
        let Some(cs) = self.charstrings.get(d, gid as u32) else { return false };
        let fd = self.fd_for(d, gid);
        let local = self.subrs.get(fd).copied().unwrap_or_default();
        let store = self.vstore.and_then(|v| ItemVariationStore::new(d, v));
        let mut st = State {
            d,
            cff2: self.cff2,
            gsubrs: self.gsubrs,
            lsubrs: local,
            stack: Vec::with_capacity(48),
            x: 0.0,
            y: 0.0,
            nstems: 0,
            width_done: self.cff2,
            open: false,
            ops: 0,
            sink,
            store,
            coords: font.coords(),
            scalars: Vec::new(),
            vsindex: 0,
            scalars_ready: false,
            ended: false,
        };
        let ok = st.run(cs, 0).is_some();
        if st.open {
            st.sink.close();
        }
        ok
    }
}

struct State<'a, 's> {
    d: &'a [u8],
    cff2: bool,
    gsubrs: Index,
    lsubrs: Index,
    stack: Vec<f32>,
    x: f32,
    y: f32,
    nstems: usize,
    width_done: bool,
    open: bool,
    ops: u32,
    sink: &'s mut dyn OutlineSink,
    store: Option<ItemVariationStore<'a>>,
    coords: &'a [f32],
    scalars: Vec<f32>,
    vsindex: u16,
    scalars_ready: bool,
    ended: bool,
}

impl State<'_, '_> {
    fn max_stack(&self) -> usize {
        if self.cff2 { 513 } else { 48 }
    }
    fn take_width(&mut self, expected_even: bool) {
        if !self.width_done {
            self.width_done = true;
            let odd = self.stack.len() % 2 == 1;
            if odd == expected_even && !self.stack.is_empty() {
                self.stack.remove(0);
            }
        }
    }
    fn move_to(&mut self, dx: f32, dy: f32) {
        if self.open {
            self.sink.close();
        }
        self.x += dx;
        self.y += dy;
        self.sink.move_to(self.x, self.y);
        self.open = true;
    }
    fn line(&mut self, dx: f32, dy: f32) {
        if !self.open {
            self.sink.move_to(self.x, self.y);
            self.open = true;
        }
        self.x += dx;
        self.y += dy;
        self.sink.line_to(self.x, self.y);
    }
    fn curve(&mut self, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) {
        if !self.open {
            self.sink.move_to(self.x, self.y);
            self.open = true;
        }
        let x1 = self.x + a;
        let y1 = self.y + b;
        let x2 = x1 + c;
        let y2 = y1 + d;
        self.x = x2 + e;
        self.y = y2 + f;
        self.sink.cubic_to(x1, y1, x2, y2, self.x, self.y);
    }

    fn run(&mut self, code: &[u8], depth: u32) -> Option<()> {
        if depth > MAX_SUBR_DEPTH {
            return None;
        }
        let mut p = 0usize;
        while p < code.len() {
            if self.ended {
                return Some(());
            }
            self.ops += 1;
            if self.ops > MAX_OPS {
                return None;
            }
            let b = code[p];
            p += 1;
            match b {
                32..=246 => self.push(b as f32 - 139.0)?,
                247..=250 => {
                    let v = (b as f32 - 247.0) * 256.0 + *code.get(p)? as f32 + 108.0;
                    p += 1;
                    self.push(v)?;
                }
                251..=254 => {
                    let v = -(b as f32 - 251.0) * 256.0 - *code.get(p)? as f32 - 108.0;
                    p += 1;
                    self.push(v)?;
                }
                28 => {
                    let v = i16_at(code, p)? as f32;
                    p += 2;
                    self.push(v)?;
                }
                255 => {
                    let v = i32_at(code, p)? as f32 / 65536.0;
                    p += 4;
                    self.push(v)?;
                }
                1 | 3 | 18 | 23 => {
                    self.take_width(true);
                    self.nstems += self.stack.len() / 2;
                    self.stack.clear();
                }
                19 | 20 => {
                    self.take_width(true);
                    self.nstems += self.stack.len() / 2;
                    self.stack.clear();
                    p += self.nstems.div_ceil(8);
                }
                21 => {
                    self.take_width(true);
                    let s = &self.stack;
                    if s.len() < 2 {
                        return None;
                    }
                    let (a, b) = (s[s.len() - 2], s[s.len() - 1]);
                    self.stack.clear();
                    self.move_to(a, b);
                }
                22 => {
                    self.take_width(false);
                    let a = *self.stack.last()?;
                    self.stack.clear();
                    self.move_to(a, 0.0);
                }
                4 => {
                    self.take_width(false);
                    let a = *self.stack.last()?;
                    self.stack.clear();
                    self.move_to(0.0, a);
                }
                5 => {
                    let s = std::mem::take(&mut self.stack);
                    for c in s.as_chunks::<2>().0.iter() {
                        self.line(c[0], c[1]);
                    }
                }
                6 | 7 => {
                    let s = std::mem::take(&mut self.stack);
                    let mut horiz = b == 6;
                    for &v in &s {
                        if horiz {
                            self.line(v, 0.0)
                        } else {
                            self.line(0.0, v)
                        }
                        horiz = !horiz;
                    }
                }
                8 => {
                    let s = std::mem::take(&mut self.stack);
                    for c in s.as_chunks::<6>().0.iter() {
                        self.curve(c[0], c[1], c[2], c[3], c[4], c[5]);
                    }
                }
                24 => {
                    let s = std::mem::take(&mut self.stack);
                    if s.len() < 8 {
                        return None;
                    }
                    let n = (s.len() - 2) / 6;
                    for c in s[..n * 6].as_chunks::<6>().0.iter() {
                        self.curve(c[0], c[1], c[2], c[3], c[4], c[5]);
                    }
                    self.line(s[n * 6], s[n * 6 + 1]);
                }
                25 => {
                    let s = std::mem::take(&mut self.stack);
                    if s.len() < 8 {
                        return None;
                    }
                    let n = (s.len() - 6) / 2;
                    for c in s[..n * 2].as_chunks::<2>().0.iter() {
                        self.line(c[0], c[1]);
                    }
                    let c = &s[n * 2..];
                    self.curve(c[0], c[1], c[2], c[3], c[4], c[5]);
                }
                26 => {
                    let s = std::mem::take(&mut self.stack);
                    let (mut dx1, rest) = if s.len() % 4 == 1 { (s[0], &s[1..]) } else { (0.0, &s[..]) };
                    for c in rest.as_chunks::<4>().0.iter() {
                        self.curve(dx1, c[0], c[1], c[2], 0.0, c[3]);
                        dx1 = 0.0;
                    }
                }
                27 => {
                    let s = std::mem::take(&mut self.stack);
                    let (mut dy1, rest) = if s.len() % 4 == 1 { (s[0], &s[1..]) } else { (0.0, &s[..]) };
                    for c in rest.as_chunks::<4>().0.iter() {
                        self.curve(c[0], dy1, c[1], c[2], c[3], 0.0);
                        dy1 = 0.0;
                    }
                }
                30 | 31 => {
                    let s = std::mem::take(&mut self.stack);
                    let mut horiz = b == 31;
                    let mut i = 0;
                    while i + 4 <= s.len() {
                        let last = i + 4 + 1 == s.len();
                        let extra = if last { s[i + 4] } else { 0.0 };
                        if horiz {
                            self.curve(s[i], 0.0, s[i + 1], s[i + 2], extra, s[i + 3]);
                        } else {
                            self.curve(0.0, s[i], s[i + 1], s[i + 2], s[i + 3], extra);
                        }
                        horiz = !horiz;
                        i += 4;
                        if last {
                            break;
                        }
                    }
                }
                10 | 29 => {
                    let idx = self.stack.pop()? as i32;
                    let subrs = if b == 10 { self.lsubrs } else { self.gsubrs };
                    let i = idx + subr_bias(subrs.count);
                    if i < 0 {
                        return None;
                    }
                    let sub = subrs.get(self.d, i as u32)?;
                    self.run(sub, depth + 1)?;
                }
                11 => return Some(()),
                14 => {
                    if !self.cff2 {
                        self.take_width(true);
                        self.stack.clear();
                        self.ended = true;
                        return Some(());
                    }
                }
                15 => {
                    self.vsindex = self.stack.pop()? as u16;
                    self.scalars_ready = false;
                    self.stack.clear();
                }
                16 => self.blend()?,
                12 => {
                    let b1 = *code.get(p)?;
                    p += 1;
                    let s = std::mem::take(&mut self.stack);
                    match b1 {
                        35 if s.len() >= 12 => {
                            self.curve(s[0], s[1], s[2], s[3], s[4], s[5]);
                            self.curve(s[6], s[7], s[8], s[9], s[10], s[11]);
                        }
                        34 if s.len() >= 7 => {
                            let y0 = self.y;
                            self.curve(s[0], 0.0, s[1], s[2], s[3], 0.0);
                            let dy = y0 - (self.y);
                            self.curve(s[4], 0.0, s[5], dy, s[6], 0.0);
                        }
                        36 if s.len() >= 9 => {
                            let y0 = self.y;
                            self.curve(s[0], s[1], s[2], s[3], s[4], 0.0);
                            let dy = y0 - (self.y + s[7]);
                            self.curve(s[5], 0.0, s[6], s[7], s[8], dy);
                        }
                        37 if s.len() >= 11 => {
                            let (x0, y0) = (self.x, self.y);
                            let dx = s[0] + s[2] + s[4] + s[6] + s[8];
                            let dy = s[1] + s[3] + s[5] + s[7] + s[9];
                            self.curve(s[0], s[1], s[2], s[3], s[4], s[5]);
                            if dx.abs() > dy.abs() {
                                let ly = y0 - (self.y + s[7] + s[9]);
                                self.curve(s[6], s[7], s[8], s[9], s[10], ly);
                            } else {
                                let lx = x0 - (self.x + s[6] + s[8]);
                                self.curve(s[6], s[7], s[8], s[9], lx, s[10]);
                            }
                        }
                        _ => {}
                    }
                }
                _ => return None,
            }
        }
        Some(())
    }

    fn push(&mut self, v: f32) -> Option<()> {
        if self.stack.len() >= self.max_stack() {
            return None;
        }
        self.stack.push(v);
        Some(())
    }

    fn blend(&mut self) -> Option<()> {
        let n = self.stack.pop()? as usize;
        if !self.scalars_ready {
            self.scalars.clear();
            if let Some(st) = &self.store {
                st.scalars(self.vsindex, self.coords, &mut self.scalars);
            }
            self.scalars_ready = true;
        }
        let k = match &self.store {
            Some(st) => st.region_count(self.vsindex).unwrap_or(0) as usize,
            None => 0,
        };
        let total = n.checked_mul(k + 1)?;
        if total > self.stack.len() {
            return None;
        }
        let base = self.stack.len() - total;
        for i in 0..n {
            let mut v = self.stack[base + i];
            for r in 0..k {
                let delta = self.stack[base + n + i * k + r];
                v += delta * self.scalars.get(r).copied().unwrap_or(0.0);
            }
            self.stack[base + i] = v;
        }
        self.stack.truncate(base + n);
        Some(())
    }
}
