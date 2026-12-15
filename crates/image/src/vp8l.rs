//! Decodificador VP8L (WebP sin perdida), segun la especificacion RFC 9649.

use crate::Error;
use crate::vp8l_tables::PLANE_CODES;

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
    /// Bits leidos mas alla del final de los datos.
    over: u32,
}

impl<'a> Bits<'a> {
    fn new(d: &'a [u8]) -> Self {
        Bits { d, pos: 0, acc: 0, n: 0, over: 0 }
    }
    #[inline]
    fn fill(&mut self) {
        while self.n <= 56 {
            let b = match self.d.get(self.pos) {
                Some(&b) => {
                    self.pos += 1;
                    b
                }
                None => {
                    self.over += 8;
                    0
                }
            };
            self.acc |= (b as u64) << self.n;
            self.n += 8;
        }
    }
    #[inline]
    fn peek(&mut self) -> u32 {
        if self.n < 32 {
            self.fill();
        }
        self.acc as u32
    }
    #[inline]
    fn skip(&mut self, k: u32) {
        self.acc >>= k;
        self.n -= k;
    }
    #[inline]
    fn read(&mut self, k: u32) -> u32 {
        if k == 0 {
            return 0;
        }
        if self.n < 32 {
            self.fill();
        }
        let v = (self.acc & ((1u64 << k) - 1)) as u32;
        self.skip(k);
        v
    }
    /// Se leyeron bits que no existen.
    fn eos(&self) -> bool {
        self.over > 0 && self.over > self.n
    }
}

const ROOT: u32 = 8;
/// Grupos de codigos maximos por imagen (acota la memoria de tablas ante entrada hostil).
const MAX_GROUPS: usize = 8192;

struct Code {
    table: Vec<u32>,
    // Para codigos largos: canonico por longitud.
    count: [u16; 16],
    syms: Vec<u16>,
    single: Option<u16>,
}

impl Code {
    fn build(lens: &[u8]) -> Result<Code, Error> {
        let mut count = [0u16; 16];
        let mut used = 0;
        let mut last = 0;
        for (s, &l) in lens.iter().enumerate() {
            if l > 15 {
                return Err(Error::Corrupt("longitud de codigo"));
            }
            if l > 0 {
                count[l as usize] += 1;
                used += 1;
                last = s;
            }
        }
        if used == 0 {
            return Err(Error::Corrupt("codigo vacio"));
        }
        if used == 1 {
            return Ok(Code { table: Vec::new(), count, syms: Vec::new(), single: Some(last as u16) });
        }
        let mut left = 1i32;
        for c in &count[1..] {
            left = (left << 1) - *c as i32;
            if left < 0 {
                return Err(Error::Corrupt("codigo sobresuscrito"));
            }
        }
        if left != 0 {
            return Err(Error::Corrupt("codigo incompleto"));
        }
        let mut offs = [0u16; 17];
        for l in 1..16 {
            offs[l + 1] = offs[l] + count[l];
        }
        let mut syms = vec![0u16; used];
        let mut o = offs;
        for (s, &l) in lens.iter().enumerate() {
            if l > 0 {
                syms[o[l as usize] as usize] = s as u16;
                o[l as usize] += 1;
            }
        }
        let mut table = vec![0u32; 1 << ROOT];
        let mut code = 0u32;
        let mut k = 0usize;
        for l in 1..=15u32 {
            for _ in 0..count[l as usize] {
                if l <= ROOT {
                    let rev = code.reverse_bits() >> (32 - l);
                    let e = (syms[k] as u32) << 8 | l;
                    let mut i = rev as usize;
                    while i < table.len() {
                        table[i] = e;
                        i += 1 << l;
                    }
                }
                code += 1;
                k += 1;
            }
            code <<= 1;
        }
        Ok(Code { table, count, syms, single: None })
    }

    #[inline]
    fn read(&self, b: &mut Bits) -> u32 {
        if let Some(s) = self.single {
            return s as u32;
        }
        let v = b.peek();
        let e = self.table[(v & ((1 << ROOT) - 1)) as usize];
        if e != 0 {
            b.skip(e & 0xff);
            return e >> 8;
        }
        // Camino lento: decodificacion canonica bit a bit.
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for l in 1..16 {
            code |= ((v >> (l - 1)) & 1) as i32;
            let c = self.count[l] as i32;
            if code - c < first {
                b.skip(l as u32);
                return self.syms[(index + (code - first)) as usize] as u32;
            }
            index += c;
            first += c;
            first <<= 1;
            code <<= 1;
        }
        b.skip(15);
        0
    }
}

const CL_ORDER: [usize; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

fn read_code(b: &mut Bits, alpha: usize) -> Result<Code, Error> {
    let mut lens = vec![0u8; alpha];
    if b.read(1) == 1 {
        let n = b.read(1) + 1;
        let first_bits = if b.read(1) == 0 { 1 } else { 8 };
        let s0 = b.read(first_bits) as usize;
        if s0 >= alpha {
            return Err(Error::Corrupt("simbolo fuera de alfabeto"));
        }
        lens[s0] = 1;
        if n == 2 {
            let s1 = b.read(8) as usize;
            if s1 >= alpha {
                return Err(Error::Corrupt("simbolo fuera de alfabeto"));
            }
            lens[s1] = 1;
            if s1 == s0 {
                return Err(Error::Corrupt("simbolos repetidos"));
            }
        }
        return Code::build(&lens);
    }
    let ncl = 4 + b.read(4) as usize;
    if ncl > 19 {
        return Err(Error::Corrupt("longitudes de codigo"));
    }
    let mut cl = [0u8; 19];
    for &o in CL_ORDER.iter().take(ncl) {
        cl[o] = b.read(3) as u8;
    }
    let clc = Code::build(&cl)?;
    let mut max_symbol = if b.read(1) == 1 {
        let nbits = 2 + 2 * b.read(3);
        2 + b.read(nbits) as usize
    } else {
        alpha
    };
    let (mut sym, mut prev) = (0usize, 8u8);
    while sym < alpha {
        if max_symbol == 0 {
            break;
        }
        max_symbol -= 1;
        let c = clc.read(b);
        if c < 16 {
            lens[sym] = c as u8;
            sym += 1;
            if c != 0 {
                prev = c as u8;
            }
        } else {
            let (rep, val) = match c {
                16 => (3 + b.read(2) as usize, prev),
                17 => (3 + b.read(3) as usize, 0),
                _ => (11 + b.read(7) as usize, 0),
            };
            if sym + rep > alpha {
                return Err(Error::Corrupt("repeticion de longitudes"));
            }
            lens[sym..sym + rep].fill(val);
            sym += rep;
        }
        if b.eos() {
            return Err(Error::Truncated);
        }
    }
    Code::build(&lens)
}

struct Group {
    green: Code,
    red: Code,
    blue: Code,
    alpha: Code,
    dist: Code,
}

enum Tr {
    Predictor { bits: u32, data: Vec<u32> },
    Cross { bits: u32, data: Vec<u32> },
    SubGreen,
    Palette { bits: u32, pal: Vec<u32> },
}

fn div_ceil_bits(v: usize, bits: u32) -> usize {
    (v + (1 << bits) - 1) >> bits
}

struct Ctx<'a, 'b> {
    b: &'a mut Bits<'b>,
    max_pixels: u64,
}

/// Decodifica una imagen codificada por entropia. `level0` permite transformaciones y meta-codigos.
/// Devuelve los pixeles y cuantos se decodificaron completos.
fn decode_stream(c: &mut Ctx, xsize: usize, ysize: usize, level0: bool, trs: Option<&mut Vec<Tr>>) -> Result<(Vec<u32>, usize), Error> {
    let (mut xs, ys) = (xsize, ysize);
    if (xs as u64) * (ys as u64) > c.max_pixels {
        return Err(Error::TooLarge);
    }
    if level0 {
        let trs = trs.ok_or(Error::Corrupt("estado"))?;
        let mut seen = [false; 4];
        while c.b.read(1) == 1 {
            let t = c.b.read(2) as usize;
            if seen[t] {
                return Err(Error::Corrupt("transformacion repetida"));
            }
            seen[t] = true;
            match t {
                0 | 1 => {
                    let bits = c.b.read(3) + 2;
                    let (bw, bh) = (div_ceil_bits(xs, bits), div_ceil_bits(ys, bits));
                    let (data, got) = decode_stream(c, bw, bh, false, None)?;
                    if got < data.len() {
                        return Err(Error::Truncated);
                    }
                    trs.push(if t == 0 { Tr::Predictor { bits, data } } else { Tr::Cross { bits, data } });
                }
                2 => trs.push(Tr::SubGreen),
                _ => {
                    let n = c.b.read(8) as usize + 1;
                    let bits = if n <= 2 {
                        3
                    } else if n <= 4 {
                        2
                    } else if n <= 16 {
                        1
                    } else {
                        0
                    };
                    let (mut pal, got) = decode_stream(c, n, 1, false, None)?;
                    if got < n {
                        return Err(Error::Truncated);
                    }
                    for i in 1..n {
                        pal[i] = add_px(pal[i], pal[i - 1]);
                    }
                    xs = div_ceil_bits(xs, bits);
                    trs.push(Tr::Palette { bits, pal });
                }
            }
            if c.b.eos() {
                return Err(Error::Truncated);
            }
        }
    }
    let cache_bits = if c.b.read(1) == 1 {
        let n = c.b.read(4);
        if !(1..=11).contains(&n) {
            return Err(Error::Corrupt("tamano de cache de color"));
        }
        n
    } else {
        0
    };
    let (mut meta_bits, mut meta): (u32, Vec<u32>) = (0, Vec::new());
    let mut ngroups = 1usize;
    if level0 && c.b.read(1) == 1 {
        meta_bits = c.b.read(3) + 2;
        let (bw, bh) = (div_ceil_bits(xs, meta_bits), div_ceil_bits(ys, meta_bits));
        let (data, got) = decode_stream(c, bw, bh, false, None)?;
        if got < data.len() {
            return Err(Error::Truncated);
        }
        meta = data.iter().map(|p| (p >> 8) & 0xffff).collect();
        ngroups = meta.iter().copied().max().unwrap_or(0) as usize + 1;
        if ngroups > MAX_GROUPS {
            return Err(Error::Corrupt("demasiados grupos"));
        }
    }
    let cache_size = if cache_bits > 0 { 1usize << cache_bits } else { 0 };
    let mut groups: Vec<Group> = Vec::new();
    for _ in 0..ngroups {
        groups.push(Group {
            green: read_code(c.b, 256 + 24 + cache_size)?,
            red: read_code(c.b, 256)?,
            blue: read_code(c.b, 256)?,
            alpha: read_code(c.b, 256)?,
            dist: read_code(c.b, 40)?,
        });
        if c.b.eos() {
            return Err(Error::Truncated);
        }
    }
    let total = xs * ys;
    let mut px = vec![0u32; total];
    let mut cache = vec![0u32; cache_size];
    let shift = 32 - cache_bits;
    let (mut x, mut y, mut pos) = (0usize, 0usize, 0usize);
    let mask = if meta_bits > 0 { (1usize << meta_bits) - 1 } else { 0 };
    let mw = if meta_bits > 0 { div_ceil_bits(xs, meta_bits) } else { 0 };
    let mut g = &groups[0];
    let mut last_cached = 0usize;
    while pos < total {
        if (x & mask) == 0 && meta_bits > 0 {
            let idx = meta.get((y >> meta_bits) * mw + (x >> meta_bits)).copied().unwrap_or(0) as usize;
            g = groups.get(idx).unwrap_or(&groups[0]);
        }
        let s = g.green.read(c.b);
        if s < 256 {
            let r = g.red.read(c.b);
            let bl = g.blue.read(c.b);
            let a = g.alpha.read(c.b);
            px[pos] = a << 24 | r << 16 | s << 8 | bl;
            pos += 1;
            x += 1;
            if x >= xs {
                x = 0;
                y += 1;
            }
        } else if s < 280 {
            let len = prefix_value(c.b, s - 256);
            let ds = g.dist.read(c.b);
            let dc = prefix_value(c.b, ds);
            let dist = plane_dist(dc as usize, xs);
            if dist > pos || pos + len as usize > total {
                if c.b.eos() {
                    break;
                }
                return Err(Error::Corrupt("copia fuera de rango"));
            }
            for i in 0..len as usize {
                px[pos + i] = px[pos + i - dist];
            }
            pos += len as usize;
            x += len as usize;
            while x >= xs {
                x -= xs;
                y += 1;
            }
            if pos < total && (x & mask) != 0 && meta_bits > 0 {
                let idx = meta.get((y >> meta_bits) * mw + (x >> meta_bits)).copied().unwrap_or(0) as usize;
                g = groups.get(idx).unwrap_or(&groups[0]);
            }
        } else {
            let idx = (s - 280) as usize;
            if idx >= cache_size {
                return Err(Error::Corrupt("indice de cache"));
            }
            // Antes de usar la cache, se insertan los pixeles pendientes.
            while last_cached < pos {
                let p = px[last_cached];
                cache[(0x1e35a7bdu32.wrapping_mul(p) >> shift) as usize] = p;
                last_cached += 1;
            }
            px[pos] = cache[idx];
            pos += 1;
            x += 1;
            if x >= xs {
                x = 0;
                y += 1;
            }
        }
        if cache_bits > 0 && (pos - last_cached) > 4096 {
            while last_cached < pos {
                let p = px[last_cached];
                cache[(0x1e35a7bdu32.wrapping_mul(p) >> shift) as usize] = p;
                last_cached += 1;
            }
        }
        if c.b.eos() {
            // El ultimo pixel pudo salir de bits inexistentes: no cuenta.
            pos = pos.saturating_sub(1);
            break;
        }
    }
    Ok((px, pos))
}

fn prefix_value(b: &mut Bits, sym: u32) -> u32 {
    if sym < 4 {
        return sym + 1;
    }
    let extra = (sym - 2) >> 1;
    let off = (2 + (sym & 1)) << extra;
    off + b.read(extra) + 1
}

fn plane_dist(code: usize, xs: usize) -> usize {
    if code > 120 {
        return code - 120;
    }
    let (dx, dy) = PLANE_CODES[code - 1];
    let d = dx as isize + dy as isize * xs as isize;
    if d < 1 { 1 } else { d as usize }
}

#[inline]
fn add_px(a: u32, b: u32) -> u32 {
    let ag = (a & 0xff00ff00).wrapping_add(b & 0xff00ff00) & 0xff00ff00;
    let rb = (a & 0x00ff00ff).wrapping_add(b & 0x00ff00ff) & 0x00ff00ff;
    ag | rb
}

#[inline]
fn avg2(a: u32, b: u32) -> u32 {
    (((a ^ b) & 0xfefefefe) >> 1).wrapping_add(a & b)
}

#[inline]
fn ch(p: u32, s: u32) -> i32 {
    ((p >> s) & 0xff) as i32
}

fn select(l: u32, t: u32, tl: u32) -> u32 {
    let (mut pl, mut pt) = (0, 0);
    for s in [0, 8, 16, 24] {
        let p = ch(l, s) + ch(t, s) - ch(tl, s);
        pl += (p - ch(l, s)).abs();
        pt += (p - ch(t, s)).abs();
    }
    if pl < pt { l } else { t }
}

fn clamp_add_sub_full(a: u32, b: u32, c: u32) -> u32 {
    let mut o = 0;
    for s in [0, 8, 16, 24] {
        o |= ((ch(a, s) + ch(b, s) - ch(c, s)).clamp(0, 255) as u32) << s;
    }
    o
}

fn clamp_add_sub_half(a: u32, b: u32) -> u32 {
    let mut o = 0;
    for s in [0, 8, 16, 24] {
        o |= ((ch(a, s) + (ch(a, s) - ch(b, s)) / 2).clamp(0, 255) as u32) << s;
    }
    o
}

fn predict(mode: u32, l: u32, t: u32, tr: u32, tl: u32) -> u32 {
    match mode {
        0 => 0xff00_0000,
        1 => l,
        2 => t,
        3 => tr,
        4 => tl,
        5 => avg2(avg2(l, tr), t),
        6 => avg2(l, tl),
        7 => avg2(l, t),
        8 => avg2(tl, t),
        9 => avg2(t, tr),
        10 => avg2(avg2(l, tl), avg2(t, tr)),
        11 => select(l, t, tl),
        12 => clamp_add_sub_full(l, t, tl),
        13 => clamp_add_sub_half(avg2(l, t), tl),
        _ => 0xff00_0000,
    }
}

fn inverse(trs: &[Tr], mut px: Vec<u32>, w: usize, h: usize, packed_w: usize) -> Result<Vec<u32>, Error> {
    // Anchos: se va deshaciendo en orden inverso; el ancho solo cambia con la paleta.
    let mut cur_w = packed_w;
    for t in trs.iter().rev() {
        match t {
            Tr::SubGreen => {
                for p in px.iter_mut() {
                    let g = (*p >> 8) & 0xff;
                    let rb = ((*p & 0x00ff00ff).wrapping_add((g << 16) | g)) & 0x00ff00ff;
                    *p = (*p & 0xff00ff00) | rb;
                }
            }
            Tr::Cross { bits, data } => {
                let bw = div_ceil_bits(cur_w, *bits);
                for y in 0..h {
                    for x in 0..cur_w {
                        let t = data[(y >> bits) * bw + (x >> bits)];
                        let (g2r, g2b, r2b) = ((t & 0xff) as i8 as i32, ((t >> 8) & 0xff) as i8 as i32, ((t >> 16) & 0xff) as i8 as i32);
                        let p = px[y * cur_w + x];
                        let green = ((p >> 8) & 0xff) as i8 as i32;
                        let mut red = ((p >> 16) & 0xff) as i32;
                        let mut blue = (p & 0xff) as i32;
                        red = (red + ((g2r * green) >> 5)) & 0xff;
                        blue += (g2b * green) >> 5;
                        blue += (r2b * (red as i8 as i32)) >> 5;
                        px[y * cur_w + x] = (p & 0xff00ff00) | ((red as u32) << 16) | (blue as u32 & 0xff);
                    }
                }
            }
            Tr::Predictor { bits, data } => {
                let bw = div_ceil_bits(cur_w, *bits);
                for y in 0..h {
                    for x in 0..cur_w {
                        let i = y * cur_w + x;
                        let pred = if y == 0 {
                            if x == 0 { 0xff00_0000 } else { px[i - 1] }
                        } else if x == 0 {
                            px[i - cur_w]
                        } else {
                            let mode = (data[(y >> bits) * bw + (x >> bits)] >> 8) & 0xf;
                            let tr = if x + 1 < cur_w { px[i - cur_w + 1] } else { px[y * cur_w] };
                            predict(mode, px[i - 1], px[i - cur_w], tr, px[i - cur_w - 1])
                        };
                        px[i] = add_px(px[i], pred);
                    }
                }
            }
            Tr::Palette { bits, pal } => {
                // `px` tiene ancho empaquetado `cur_w`; se expande a `w_out`.
                let w_out = w_after_palette(trs, w);
                let per = 1usize << bits;
                let nb = 8 >> bits;
                let mask = (1u32 << nb) - 1;
                let mut out = vec![0u32; w_out * h];
                for y in 0..h {
                    for x in 0..w_out {
                        let p = px[y * cur_w + x / per];
                        let idx = if *bits == 0 { (p >> 8) & 0xff } else { ((p >> 8) >> (nb * (x % per) as u32)) & mask };
                        out[y * w_out + x] = pal.get(idx as usize).copied().unwrap_or(0);
                    }
                }
                px = out;
                cur_w = w_out;
            }
        }
    }
    Ok(px)
}

fn w_after_palette(_trs: &[Tr], w: usize) -> usize {
    w
}

/// Resultado: ARGB sin premultiplicar y numero de filas completas.
pub(crate) struct Decoded {
    pub w: usize,
    pub h: usize,
    pub argb: Vec<u32>,
    pub rows: usize,
}

pub(crate) fn header(d: &[u8]) -> Result<(u32, u32, bool), Error> {
    if d.len() < 5 {
        return Err(Error::Truncated);
    }
    if d[0] != 0x2f {
        return Err(Error::Corrupt("firma VP8L"));
    }
    let v = u32::from_le_bytes([d[1], d[2], d[3], d[4]]);
    if v >> 29 != 0 {
        return Err(Error::Unsupported("version VP8L"));
    }
    Ok(((v & 0x3fff) + 1, ((v >> 14) & 0x3fff) + 1, (v >> 28) & 1 == 1))
}

pub(crate) fn decode(d: &[u8], max_pixels: u64) -> Result<Decoded, Error> {
    let (w, h, _) = header(d)?;
    let mut b = Bits::new(&d[5..]);
    decode_image(&mut b, w as usize, h as usize, max_pixels).map(|(argb, rows)| Decoded { w: w as usize, h: h as usize, argb, rows })
}

/// Imagen VP8L sin cabecera (usada por ALPH): dimensiones conocidas.
pub(crate) fn decode_headerless(d: &[u8], w: usize, h: usize, max_pixels: u64) -> Result<(Vec<u32>, usize), Error> {
    let mut b = Bits::new(d);
    decode_image(&mut b, w, h, max_pixels)
}

fn decode_image(b: &mut Bits, w: usize, h: usize, max_pixels: u64) -> Result<(Vec<u32>, usize), Error> {
    let mut c = Ctx { b, max_pixels };
    let mut trs = Vec::new();
    // Ancho empaquetado tras la paleta.
    let (px, got) = {
        let (px, got) = decode_stream(&mut c, w, h, true, Some(&mut trs))?;
        (px, got)
    };
    let packed_w = match trs.iter().find_map(|t| if let Tr::Palette { bits, .. } = t { Some(*bits) } else { None }) {
        Some(bits) => div_ceil_bits(w, bits),
        None => w,
    };
    let rows_done = got.checked_div(packed_w).unwrap_or(0);
    let mut px = px;
    // Lo no decodificado se deja en cero y se descarta tras las transformaciones.
    for p in px.iter_mut().skip(rows_done * packed_w) {
        *p = 0;
    }
    let out = inverse(&trs, px, w, h, packed_w)?;
    Ok((out, rows_done))
}
