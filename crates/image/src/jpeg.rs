//! JPEG: baseline, extendido y progresivo (Huffman), todos los submuestreos, marcadores de
//! reinicio, escala de grises, YCbCr, RGB, CMYK/YCCK (Adobe), orientacion EXIF y
//! decodificacion reducida a 1/2, 1/4 y 1/8.

use crate::common::{Image, Limits, be16, orient_dest, premul};
use crate::{Error, Format, Info};

pub(crate) const ZZ: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29,
    22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

#[derive(Clone)]
struct Huff {
    look: [u16; 512],
    maxcode: [i32; 18],
    mincode: [i32; 17],
    valptr: [usize; 17],
    vals: Vec<u8>,
}

impl Huff {
    fn build(counts: &[u8; 16], vals: &[u8]) -> Result<Huff, Error> {
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        if total > 256 || vals.len() < total {
            return Err(Error::Corrupt("DHT"));
        }
        let mut h = Huff { look: [0; 512], maxcode: [-1; 18], mincode: [0; 17], valptr: [0; 17], vals: vals[..total].to_vec() };
        let mut code = 0i32;
        let mut k = 0usize;
        for len in 1..=16usize {
            let n = counts[len - 1] as usize;
            h.valptr[len] = k;
            h.mincode[len] = code;
            for _ in 0..n {
                if len <= 9 {
                    let sh = 9 - len;
                    let base = (code as usize) << sh;
                    if base + (1 << sh) > 512 {
                        return Err(Error::Corrupt("DHT sobresuscrita"));
                    }
                    for e in &mut h.look[base..base + (1 << sh)] {
                        *e = ((len as u16) << 8) | h.vals[k] as u16;
                    }
                }
                code += 1;
                k += 1;
            }
            if code > (1 << len) {
                return Err(Error::Corrupt("DHT sobresuscrita"));
            }
            h.maxcode[len] = if n > 0 { code - 1 } else { -1 };
            code <<= 1;
        }
        Ok(h)
    }
}

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
    nreal: u32,
    fake: u32,
    marker: bool,
}

impl<'a> Bits<'a> {
    fn new(d: &'a [u8], pos: usize) -> Self {
        Bits { d, pos, acc: 0, n: 0, nreal: 0, fake: 0, marker: false }
    }
    fn fill(&mut self) {
        while self.n <= 56 {
            let mut real = false;
            let mut b = 0u8;
            if !self.marker {
                match self.d.get(self.pos) {
                    None => self.marker = true,
                    Some(&0xff) => match self.d.get(self.pos + 1) {
                        Some(0) => {
                            b = 0xff;
                            self.pos += 2;
                            real = true;
                        }
                        Some(0xff) => {
                            self.pos += 1;
                            continue;
                        }
                        _ => self.marker = true,
                    },
                    Some(&x) => {
                        b = x;
                        self.pos += 1;
                        real = true;
                    }
                }
            }
            self.acc |= (b as u64) << (56 - self.n);
            self.n += 8;
            if real {
                self.nreal += 8;
            }
        }
    }
    #[inline]
    fn consume(&mut self, k: u32) {
        self.acc <<= k;
        self.n -= k;
        let r = k.min(self.nreal);
        self.nreal -= r;
        self.fake += k - r;
    }
    #[inline]
    fn take(&mut self, k: u32) -> u32 {
        if k == 0 {
            return 0;
        }
        if self.n < 32 {
            self.fill();
        }
        let v = (self.acc >> (64 - k)) as u32;
        self.consume(k);
        v
    }
    fn decode(&mut self, h: &Huff) -> Option<u8> {
        if self.n < 32 {
            self.fill();
        }
        let e = h.look[(self.acc >> 55) as usize];
        if e != 0 {
            self.consume((e >> 8) as u32);
            return Some(e as u8);
        }
        for len in 10..=16usize {
            let code = (self.acc >> (64 - len)) as i32;
            if h.maxcode[len] >= 0 && code <= h.maxcode[len] && code >= h.mincode[len] {
                let idx = h.valptr[len] + (code - h.mincode[len]) as usize;
                self.consume(len as u32);
                return h.vals.get(idx).copied();
            }
        }
        None
    }
    /// Descarta los bits pendientes y busca el siguiente marcador RSTn; devuelve si lo hay.
    fn restart(&mut self) -> bool {
        self.acc = 0;
        self.n = 0;
        self.nreal = 0;
        self.fake = 0;
        self.marker = false;
        let mut p = self.pos;
        while p + 1 < self.d.len() {
            if self.d[p] == 0xff {
                let m = self.d[p + 1];
                if (0xd0..=0xd7).contains(&m) {
                    self.pos = p + 2;
                    return true;
                }
                if m != 0 && m != 0xff {
                    return false;
                }
            }
            p += 1;
        }
        false
    }
}

#[inline]
fn extend(v: u32, s: u32) -> i32 {
    if s == 0 {
        0
    } else if v < (1 << (s - 1)) {
        v as i32 - (1 << s) + 1
    } else {
        v as i32
    }
}

struct Comp {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    bw: usize,
    bh: usize,
    coef: Vec<i16>,
    q: [u16; 64],
    qlatched: bool,
    pred: i32,
    dc: usize,
    ac: usize,
}

struct Frame {
    w: u32,
    h: u32,
    progressive: bool,
    comps: Vec<Comp>,
    hmax: usize,
    vmax: usize,
    mcux: usize,
    mcuy: usize,
}

#[derive(Default)]
struct Meta {
    orientation: u8,
    adobe: Option<u8>,
    jfif: bool,
}

fn parse_exif(seg: &[u8]) -> Option<u8> {
    let t = seg.strip_prefix(b"Exif\0\0")?;
    let le = match t.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let r16 = |p: usize| -> Option<u32> {
        let b = [*t.get(p)?, *t.get(p + 1)?];
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) } as u32)
    };
    let r32 = |p: usize| -> Option<u32> {
        let b = [*t.get(p)?, *t.get(p + 1)?, *t.get(p + 2)?, *t.get(p + 3)?];
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let ifd = r32(4)? as usize;
    let n = r16(ifd)? as usize;
    for i in 0..n.min(256) {
        let e = ifd + 2 + i * 12;
        if r16(e)? == 0x112 {
            let v = r16(e + 8)?;
            return if (1..=8).contains(&v) { Some(v as u8) } else { None };
        }
    }
    None
}

/// Dimensiones y orientacion: la del EXIF que haya antes del primer scan, como al decodificar.
/// Tras el SOF, lo que no se pueda leer deja la orientacion que hubiera.
fn sof_info(d: &[u8]) -> Result<(u32, u32, Meta), Error> {
    let mut meta = Meta { orientation: 1, ..Default::default() };
    let mut dims = None;
    let r = walk_to_sos(d, &mut meta, &mut dims);
    match (r, dims) {
        (Err(e @ Error::Unsupported(_)), _) | (Err(e), None) => Err(e),
        (_, Some((w, h))) => Ok((w, h, meta)),
        (Ok(()), None) => Err(Error::Corrupt("sin SOF")),
    }
}

/// Recorre los segmentos como `Dec::run`: lo que no es un marcador se salta (resincroniza).
fn walk_to_sos(d: &[u8], meta: &mut Meta, dims: &mut Option<(u32, u32)>) -> Result<(), Error> {
    let mut p = 2;
    loop {
        while p < d.len() && d[p] != 0xff {
            p += 1;
        }
        while d.get(p) == Some(&0xff) && d.get(p + 1) == Some(&0xff) {
            p += 1;
        }
        let m = *d.get(p + 1).ok_or(Error::Truncated)?;
        if m == 0 || m == 0xd8 || m == 0x01 || (0xd0..=0xd7).contains(&m) {
            p += 2;
            continue;
        }
        let len = be16(d, p + 2).ok_or(Error::Truncated)? as usize;
        if len < 2 {
            return Err(Error::Corrupt("longitud de segmento"));
        }
        let seg = &d[(p + 4).min(d.len())..(p + 2 + len).min(d.len())];
        match m {
            0xe1 => {
                if let Some(o) = parse_exif(seg) {
                    meta.orientation = o;
                }
            }
            0xc0..=0xc2 => {
                if seg.len() < 6 {
                    return Err(Error::Truncated);
                }
                if dims.is_none() {
                    *dims = Some((be16(seg, 3).unwrap_or(0), be16(seg, 1).unwrap_or(0)));
                }
            }
            0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                return Err(Error::Unsupported("JPEG aritmetico, jerarquico o sin perdida"));
            }
            0xda | 0xd9 => return Ok(()),
            _ => {}
        }
        p += 2 + len;
    }
}

pub(crate) fn info(d: &[u8]) -> Result<Info, Error> {
    let (w, h, meta) = sof_info(d)?;
    if w == 0 || h == 0 {
        return Err(Error::Corrupt("dimensiones JPEG"));
    }
    let (w, h) = if meta.orientation >= 5 { (h, w) } else { (w, h) };
    Ok(Info { format: Format::Jpeg, width: w, height: h, has_alpha: false, animated: false, orientation: meta.orientation })
}

struct Dec<'a> {
    d: &'a [u8],
    limits: Limits,
    qt: [[u16; 64]; 4],
    dc: [Option<Huff>; 4],
    ac: [Option<Huff>; 4],
    ri: usize,
    frame: Option<Frame>,
    meta: Meta,
    complete: bool,
    scans: u32,
    eoi: bool,
    denom: usize,
    /// Salida por bandas; en un baseline de un solo scan se va llenando mientras se decodifica.
    out: Option<Out>,
    /// El unico scan ya se emitio: lo que venga detras se ignora.
    streamed: bool,
}

/// Scans que se aceptan en una imagen, como Chrome; el siguiente hace fallar la decodificacion.
const MAX_SCANS: u32 = 99;

pub(crate) fn decode(d: &[u8], limits: &Limits, denom: u8) -> Result<Image, Error> {
    let mut dec = Dec {
        d,
        limits: *limits,
        qt: [[1; 64]; 4],
        dc: [None, None, None, None],
        ac: [None, None, None, None],
        ri: 0,
        frame: None,
        meta: Meta { orientation: 1, ..Default::default() },
        complete: true,
        scans: 0,
        eoi: false,
        denom: denom as usize,
        out: None,
        streamed: false,
    };
    dec.run()?;
    dec.finish()
}

impl Dec<'_> {
    fn run(&mut self) -> Result<(), Error> {
        let d = self.d;
        let mut p = 2usize;
        loop {
            while p < d.len() && d[p] != 0xff {
                p += 1;
            }
            while d.get(p) == Some(&0xff) && d.get(p + 1) == Some(&0xff) {
                p += 1;
            }
            let Some(&m) = d.get(p + 1) else {
                self.complete = false;
                break;
            };
            if m == 0 || m == 0x01 || (0xd0..=0xd8).contains(&m) {
                p += 2;
                continue;
            }
            if m == 0xd9 {
                self.eoi = true;
                break;
            }
            let Some(len) = be16(d, p + 2).map(|l| l as usize) else {
                self.complete = false;
                break;
            };
            if len < 2 {
                if self.scans > 0 {
                    self.complete = false;
                    break;
                }
                return Err(Error::Corrupt("longitud de segmento"));
            }
            let seg_end = p + 2 + len;
            let seg = &d[(p + 4).min(d.len())..seg_end.min(d.len())];
            let short = seg_end > d.len();
            // Orientacion y color quedan fijados por lo visto antes del primer scan (como en
            // `info`), lo decodifique el camino que lo decodifique.
            let r = match m {
                0xe0 | 0xe1 | 0xee if self.scans > 0 => Ok(()),
                0xdb => self.dqt(seg),
                0xc4 => self.dht(seg),
                0xdd => {
                    self.ri = be16(seg, 0).unwrap_or(0) as usize;
                    Ok(())
                }
                0xe1 => {
                    if let Some(o) = parse_exif(seg) {
                        self.meta.orientation = o;
                    }
                    Ok(())
                }
                0xe0 => {
                    if seg.starts_with(b"JFIF") {
                        self.meta.jfif = true;
                    }
                    Ok(())
                }
                0xee => {
                    if seg.len() >= 12 && seg.starts_with(b"Adobe") {
                        self.meta.adobe = Some(seg[11]);
                    }
                    Ok(())
                }
                0xc0..=0xc2 => self.sof(m, seg),
                0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => Err(Error::Unsupported("JPEG aritmetico, jerarquico o sin perdida")),
                0xda if self.streamed => break,
                0xda => {
                    // Cada scan recorre la imagen entera: sin tope, un archivo pequeno con miles de scans cuesta
                    // un tiempo sin limite. Chrome (ProgressMonitor de su decodificador JPEG) falla la imagen
                    // entera al empezar el scan 100; medido: con 99 se pinta y con 100 no se pinta nada.
                    if self.scans >= MAX_SCANS {
                        return Err(Error::Corrupt("demasiados scans"));
                    }
                    if short {
                        self.complete = false;
                        break;
                    }
                    match self.scan(seg, seg_end) {
                        Ok(np) => {
                            p = np;
                            continue;
                        }
                        Err(e) => {
                            if self.scans == 0 {
                                return Err(e);
                            }
                            self.complete = false;
                            break;
                        }
                    }
                }
                _ => Ok(()),
            };
            if let Err(e) = r {
                if self.frame.is_some() && self.scans > 0 && !matches!(e, Error::Unsupported(_)) {
                    self.complete = false;
                    break;
                }
                return Err(e);
            }
            if short {
                self.complete = false;
                break;
            }
            p = seg_end;
        }
        if self.frame.is_none() || self.scans == 0 {
            return Err(Error::Truncated);
        }
        if !self.eoi && self.frame.as_ref().is_some_and(|f| f.progressive) {
            self.complete = false;
        }
        Ok(())
    }

    fn dqt(&mut self, mut s: &[u8]) -> Result<(), Error> {
        while !s.is_empty() {
            let (pq, tq) = (s[0] >> 4, (s[0] & 15) as usize);
            if tq > 3 || pq > 1 {
                return Err(Error::Corrupt("DQT"));
            }
            let sz = if pq == 0 { 64 } else { 128 };
            if s.len() < 1 + sz {
                return Err(Error::Corrupt("DQT corta"));
            }
            for i in 0..64 {
                let v = if pq == 0 { s[1 + i] as u16 } else { be16(s, 1 + 2 * i).unwrap_or(1) as u16 };
                self.qt[tq][ZZ[i] as usize] = v;
            }
            s = &s[1 + sz..];
        }
        Ok(())
    }

    fn dht(&mut self, mut s: &[u8]) -> Result<(), Error> {
        while s.len() >= 17 {
            let (tc, th) = (s[0] >> 4, (s[0] & 15) as usize);
            if tc > 1 || th > 3 {
                return Err(Error::Corrupt("DHT"));
            }
            let mut counts = [0u8; 16];
            counts.copy_from_slice(&s[1..17]);
            let n: usize = counts.iter().map(|&c| c as usize).sum();
            if s.len() < 17 + n {
                return Err(Error::Corrupt("DHT corta"));
            }
            let h = Huff::build(&counts, &s[17..17 + n])?;
            if tc == 0 {
                self.dc[th] = Some(h);
            } else {
                self.ac[th] = Some(h);
            }
            s = &s[17 + n..];
        }
        Ok(())
    }

    fn sof(&mut self, m: u8, s: &[u8]) -> Result<(), Error> {
        if self.frame.is_some() {
            return Err(Error::Corrupt("SOF repetido"));
        }
        if s.len() < 6 || s[0] != 8 {
            return Err(Error::Unsupported("precision JPEG"));
        }
        let (h, w, n) = (be16(s, 1).unwrap_or(0), be16(s, 3).unwrap_or(0), s[5] as usize);
        if w == 0 || h == 0 {
            return Err(Error::Corrupt("dimensiones JPEG"));
        }
        if !matches!(n, 1 | 3 | 4) || s.len() < 6 + 3 * n {
            return Err(Error::Unsupported("numero de componentes"));
        }
        self.limits.check(w, h)?;
        let mut comps = Vec::new();
        let (mut hmax, mut vmax) = (1, 1);
        for i in 0..n {
            let (id, hv, tq) = (s[6 + 3 * i], s[7 + 3 * i], (s[8 + 3 * i] & 3) as usize);
            let (ch, cv) = ((hv >> 4) as usize, (hv & 15) as usize);
            if !(1..=4).contains(&ch) || !(1..=4).contains(&cv) {
                return Err(Error::Corrupt("factores de muestreo"));
            }
            hmax = hmax.max(ch);
            vmax = vmax.max(cv);
            comps.push(Comp { id, h: ch, v: cv, tq, bw: 0, bh: 0, coef: Vec::new(), q: [1; 64], qlatched: false, pred: 0, dc: 0, ac: 0 });
        }
        let mcux = (w as usize).div_ceil(8 * hmax);
        let mcuy = (h as usize).div_ceil(8 * vmax);
        for c in &mut comps {
            c.bw = mcux * c.h;
            c.bh = mcuy * c.v;
        }
        // Los coeficientes se reservan en el primer scan, cuando se sabe si hay que guardarlos.
        self.frame = Some(Frame { w, h, progressive: m == 0xc2, comps, hmax, vmax, mcux, mcuy });
        Ok(())
    }

    /// Decodifica un scan; devuelve la posicion tras sus datos.
    fn scan(&mut self, hdr: &[u8], data_start: usize) -> Result<usize, Error> {
        let Some(f) = self.frame.as_mut() else { return Err(Error::Corrupt("SOS sin SOF")) };
        let n = *hdr.first().ok_or(Error::Corrupt("SOS"))? as usize;
        if n == 0 || n > 4 || hdr.len() < 1 + 2 * n + 3 {
            return Err(Error::Corrupt("SOS"));
        }
        let mut idx = Vec::new();
        for i in 0..n {
            let (cid, t) = (hdr[1 + 2 * i], hdr[2 + 2 * i]);
            let ci = f.comps.iter().position(|c| c.id == cid).ok_or(Error::Corrupt("componente de SOS"))?;
            if idx.contains(&ci) {
                return Err(Error::Corrupt("componente repetido"));
            }
            f.comps[ci].dc = (t >> 4) as usize & 3;
            f.comps[ci].ac = (t & 15) as usize & 3;
            if !f.comps[ci].qlatched {
                f.comps[ci].q = self.qt[f.comps[ci].tq];
                f.comps[ci].qlatched = true;
            }
            idx.push(ci);
        }
        let (mut ss, mut se, ahl) = (hdr[1 + 2 * n] as usize, hdr[2 + 2 * n] as usize, hdr[3 + 2 * n]);
        let (ah, al) = ((ahl >> 4) as u32, (ahl & 15) as u32);
        let prog = f.progressive;
        if !prog {
            ss = 0;
            se = 63;
        } else if ss > se || se > 63 || al > 13 || (ss == 0 && se != 0) || (ss > 0 && n != 1) {
            return Err(Error::Corrupt("parametros de scan progresivo"));
        }
        if f.comps[0].coef.is_empty() {
            // Un baseline cuyo primer scan lleva todos los componentes esta completo con el: se
            // decodifica por filas de MCU guardando solo los coeficientes de una (como libjpeg).
            // Si no, hacen falta los de toda la imagen (2 bytes por muestra) hasta el ultimo scan.
            // Lo que se reserva (muestras de los coeficientes guardados y los anillos de muestras,
            // que la salida usa por los dos caminos) cuenta contra `max_bytes`.
            let stream = !prog && idx.len() == f.comps.len();
            let kept = |c: &Comp| if stream { c.v } else { c.bh } * c.bw * 64;
            let samples: u64 = f.comps.iter().map(|c| kept(c) as u64).sum();
            let rings: u64 = f.comps.iter().map(|c| ring_bytes(f, c, 8 / self.denom) as u64).sum();
            if samples.saturating_add(rings) > self.limits.max_bytes {
                return Err(Error::TooLarge);
            }
            for i in 0..f.comps.len() {
                let n = kept(&f.comps[i]);
                f.comps[i].coef = vec![0i16; n];
            }
            if stream {
                self.out = Some(Out::new(f, &self.meta, self.denom, true));
            }
        }
        let mut br = Bits::new(self.d, data_start);
        let ok = match self.out.as_mut() {
            Some(out) => {
                let single = idx.len() == 1;
                let v = f.comps[idx[0]].v;
                let mut row_done = |f: &mut Frame, uy: usize| {
                    if !single {
                        out.advance(f, uy + 1);
                    } else if (uy + 1) % v == 0 {
                        out.advance(f, (uy + 1) / v);
                    }
                };
                let ok = decode_scan(&mut br, f, &idx, &self.dc, &self.ac, self.ri, ss, se, ah, al, prog, &mut row_done);
                // Lo que falte (si se corto) sale con los coeficientes que hubiera.
                out.advance(f, f.mcuy);
                self.streamed = true;
                ok
            }
            None => decode_scan(&mut br, f, &idx, &self.dc, &self.ac, self.ri, ss, se, ah, al, prog, &mut |_, _| {}),
        };
        self.scans += 1;
        if !ok {
            self.complete = false;
        }
        Ok(br.pos.min(self.d.len()))
    }

    fn finish(mut self) -> Result<Image, Error> {
        let mut f = self.frame.take().ok_or(Error::Truncated)?;
        let mut out = match self.out.take() {
            Some(out) => out,
            None => {
                let mut out = Out::new(&f, &self.meta, self.denom, false);
                let rows = f.mcuy;
                out.advance(&mut f, rows);
                out
            }
        };
        let (w, h) = if (5..=8).contains(&out.orientation) { (out.oh, out.ow) } else { (out.ow, out.oh) };
        Ok(Image { width: w as u32, height: h as u32, rgba: std::mem::take(&mut out.rgba), complete: self.complete, gamma: None })
    }
}

/// Lado de la IDCT de un componente: como libjpeg, los submuestreados usan una IDCT mayor para no
/// tener que ampliar.
fn idct_side(f: &Frame, c: &Comp, n: usize) -> usize {
    let mut ss = n;
    while ss < 8 && (f.hmax * n) % (c.h * ss * 2) == 0 && (f.vmax * n) % (c.v * ss * 2) == 0 {
        ss *= 2;
    }
    ss
}

/// Bytes del anillo de muestras de un componente (tres filas de MCU).
fn ring_bytes(f: &Frame, c: &Comp, n: usize) -> usize {
    let ss = idct_side(f, c, n);
    c.bw * ss * 3 * c.v * ss
}

/// Las muestras de un componente de tres filas de MCU (la anterior, la que se emite y la
/// siguiente, que hace falta para el submuestreo suave), en anillo.
struct Ring {
    buf: Vec<u8>,
    stride: usize,
    rows: usize,
    /// Lado de la IDCT del componente.
    ss: usize,
    cw: usize,
    ch: usize,
    ratio: Ratio,
}

/// Salida por bandas: IDCT de cada fila de MCU, ampliacion y color hasta el RGBA, ya orientado.
/// Ni planos de la imagen entera ni copia para orientarla.
struct Out {
    n: usize,
    ow: usize,
    oh: usize,
    mode: Mode,
    orientation: u8,
    /// Los coeficientes son los de una sola fila de MCU y se ponen a cero tras usarlos.
    stream: bool,
    rings: Vec<Ring>,
    rows: Vec<Vec<u8>>,
    scratch: Vec<i32>,
    line: Vec<u8>,
    rgba: Vec<u8>,
    idct_done: usize,
    out_done: usize,
}

impl Out {
    fn new(f: &Frame, meta: &Meta, denom: usize, stream: bool) -> Out {
        let n = 8 / denom;
        let (w, h) = (f.w as usize, f.h as usize);
        let (ow, oh) = (w.div_ceil(denom), h.div_ceil(denom));
        let mut rings = Vec::new();
        for c in &f.comps {
            let ss = idct_side(f, c, n);
            let stride = c.bw * ss;
            let rows = 3 * c.v * ss;
            let (nh, dh, nv, dv) = (f.hmax * n, c.h * ss, f.vmax * n, c.v * ss);
            rings.push(Ring {
                buf: vec![0u8; ring_bytes(f, c, n)],
                stride,
                rows,
                ss,
                cw: (ow * c.h * ss).div_ceil(f.hmax * n),
                ch: (oh * c.v * ss).div_ceil(f.vmax * n),
                ratio: Ratio { hx: nh / dh, vy: nv / dv, odd: nh % dh != 0 || nv % dv != 0, fancy: n > 1, hv: (dh, dv, nh, nv) },
            });
        }
        let ncomp = f.comps.len();
        let ids: Vec<u8> = f.comps.iter().map(|c| c.id).collect();
        let mode = match ncomp {
            1 => Mode::Gray,
            3 => {
                if meta.adobe == Some(0) || (!meta.jfif && meta.adobe.is_none() && ids == *b"RGB") {
                    Mode::Rgb
                } else {
                    Mode::Ycc
                }
            }
            _ => match meta.adobe {
                Some(2) => Mode::Ycck,
                Some(_) => Mode::CmykInv,
                None => Mode::Cmyk,
            },
        };
        Out {
            n,
            ow,
            oh,
            mode,
            orientation: meta.orientation,
            stream,
            rings,
            rows: vec![vec![0u8; ow]; ncomp],
            scratch: Vec::new(),
            line: Vec::new(),
            rgba: vec![0u8; ow * oh * 4],
            idct_done: 0,
            out_done: 0,
        }
    }

    /// Hace la IDCT hasta tener `upto` filas de MCU y emite las que ya tienen la siguiente (o
    /// todas, al llegar a la ultima).
    fn advance(&mut self, f: &mut Frame, upto: usize) {
        while self.idct_done < upto.min(f.mcuy) {
            self.idct_row(f, self.idct_done);
            self.idct_done += 1;
            while self.out_done + 1 < self.idct_done {
                self.emit(f, self.out_done);
                self.out_done += 1;
            }
        }
        if self.idct_done == f.mcuy {
            while self.out_done < f.mcuy {
                self.emit(f, self.out_done);
                self.out_done += 1;
            }
        }
    }

    fn idct_row(&mut self, f: &mut Frame, m: usize) {
        let mut out = [0u8; 64];
        for (c, r) in f.comps.iter_mut().zip(&mut self.rings) {
            let stored = c.coef.len() / (c.bw * 64);
            let ss = r.ss;
            for by in m * c.v..(m + 1) * c.v {
                for bx in 0..c.bw {
                    let b = &c.coef[((by % stored) * c.bw + bx) * 64..][..64];
                    idct(b, &c.q, ss, &mut out);
                    for y in 0..ss {
                        let o = ((by * ss + y) % r.rows) * r.stride + bx * ss;
                        r.buf[o..o + ss].copy_from_slice(&out[y * ss..y * ss + ss]);
                    }
                }
            }
            if self.stream {
                c.coef.fill(0);
            }
        }
    }

    fn emit(&mut self, f: &Frame, m: usize) {
        let per = f.vmax * self.n;
        let ow = self.ow;
        for y in m * per..((m + 1) * per).min(self.oh) {
            for (ci, r) in self.rings.iter().enumerate() {
                upsample_row(r, y, &mut self.rows[ci], &mut self.scratch);
            }
            if !(2..=8).contains(&self.orientation) {
                convert_row(self.mode, &self.rows, &mut self.rgba[y * ow * 4..(y + 1) * ow * 4]);
                continue;
            }
            self.line.resize(ow * 4, 0);
            convert_row(self.mode, &self.rows, &mut self.line);
            let nw = if self.orientation >= 5 { self.oh } else { ow };
            for x in 0..ow {
                let (dx, dy) = orient_dest(self.orientation, x, y, ow, self.oh);
                let d = (dy * nw + dx) * 4;
                self.rgba[d..d + 4].copy_from_slice(&self.line[x * 4..x * 4 + 4]);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Gray,
    Rgb,
    Ycc,
    Ycck,
    Cmyk,
    CmykInv,
}

struct Ratio {
    hx: usize,
    vy: usize,
    odd: bool,
    fancy: bool,
    hv: (usize, usize, usize, usize),
}

/// Fila `y` de la salida de un componente, ampliada desde sus muestras (filas absolutas, en el
/// anillo).
fn upsample_row(ring: &Ring, y: usize, out: &mut [u8], scratch: &mut Vec<i32>) {
    let (stride, r) = (ring.stride, &ring.ratio);
    let ch = ring.ch.max(1);
    let cw = ring.cw.max(1).min(stride);
    let row = |i: usize| &ring.buf[(i.min(ch - 1) % ring.rows) * stride..][..cw];
    if r.odd {
        let (h, v, hm, vm) = r.hv;
        let src = row(y * v / vm);
        for (x, o) in out.iter_mut().enumerate() {
            *o = src[(x * h / hm).min(src.len() - 1)];
        }
        return;
    }
    match (r.hx, r.vy) {
        (1, 1) => {
            let s = row(y);
            for (x, o) in out.iter_mut().enumerate() {
                *o = s[x.min(s.len() - 1)];
            }
        }
        (2, 1) | (2, 2) if r.fancy => {
            scratch.clear();
            if r.vy == 2 {
                let i = y / 2;
                let near = row(i);
                let far = if y % 2 == 0 { row(i.saturating_sub(1)) } else { row(i + 1) };
                scratch.extend(near.iter().zip(far).map(|(&a, &b)| 3 * a as i32 + b as i32));
            } else {
                scratch.extend(row(y).iter().map(|&a| a as i32));
            }
            let t = &scratch[..];
            let n = t.len();
            for (x, o) in out.iter_mut().enumerate() {
                let i = (x / 2).min(n - 1);
                let left = x % 2 == 0;
                let edge = if left { i == 0 } else { i + 1 >= n };
                let nb = if left { t[i.saturating_sub(1)] } else { t[(i + 1).min(n - 1)] };
                let cur = t[i];
                *o = if r.vy == 2 {
                    let bias = if left { 8 } else { 7 };
                    if edge { ((cur * 4 + bias) >> 4) as u8 } else { ((cur * 3 + nb + bias) >> 4) as u8 }
                } else if edge {
                    cur as u8
                } else {
                    ((cur * 3 + nb + if left { 1 } else { 2 }) >> 2) as u8
                };
            }
        }
        (1, 2) if r.fancy => {
            let i = y / 2;
            let (near, far, bias) = if y % 2 == 0 { (row(i), row(i.saturating_sub(1)), 1) } else { (row(i), row(i + 1), 2) };
            for (x, o) in out.iter_mut().enumerate() {
                let x = x.min(near.len() - 1);
                *o = ((3 * near[x] as i32 + far[x] as i32 + bias) >> 2) as u8;
            }
        }
        (hx, vy) => {
            let s = row(y / vy);
            for (x, o) in out.iter_mut().enumerate() {
                *o = s[(x / hx).min(s.len() - 1)];
            }
        }
    }
}

#[inline]
fn clamp(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn ycc(y: u8, cb: u8, cr: u8) -> (u8, u8, u8) {
    let (y, cb, cr) = (y as i32, cb as i32 - 128, cr as i32 - 128);
    let r = y + ((91881 * cr + 32768) >> 16);
    let g = y - ((22554 * cb + 46802 * cr + 32768) >> 16);
    let b = y + ((116130 * cb + 32768) >> 16);
    (clamp(r), clamp(g), clamp(b))
}

fn mul255(a: u8, k: u8) -> u8 {
    ((a as u32 * k as u32 + 127) / 255) as u8
}

fn convert_row(mode: Mode, rows: &[Vec<u8>], o: &mut [u8]) {
    let w = o.len() / 4;
    for x in 0..w {
        let (r, g, b) = match mode {
            Mode::Gray => (rows[0][x], rows[0][x], rows[0][x]),
            Mode::Rgb => (rows[0][x], rows[1][x], rows[2][x]),
            Mode::Ycc => ycc(rows[0][x], rows[1][x], rows[2][x]),
            Mode::Ycck => {
                let (r, g, b) = ycc(rows[0][x], rows[1][x], rows[2][x]);
                let k = rows[3][x];
                (mul255(r, k), mul255(g, k), mul255(b, k))
            }
            Mode::CmykInv => {
                let k = rows[3][x];
                (mul255(rows[0][x], k), mul255(rows[1][x], k), mul255(rows[2][x], k))
            }
            Mode::Cmyk => {
                let k = 255 - rows[3][x];
                (mul255(255 - rows[0][x], k), mul255(255 - rows[1][x], k), mul255(255 - rows[2][x], k))
            }
        };
        o[4 * x..4 * x + 4].copy_from_slice(&[premul(r, 255), premul(g, 255), premul(b, 255), 255]);
    }
}

// ---------------------------------------------------------------- IDCT

fn idct(b: &[i16], q: &[u16; 64], n: usize, out: &mut [u8; 64]) {
    if n == 8 {
        idct8(b, q, out);
        return;
    }
    // Reducida: solo la esquina NxN de coeficientes, IDCT de N puntos con la escala de 8.
    let mut m = [[0f32; 8]; 8];
    for (x, row) in m.iter_mut().enumerate().take(n) {
        for (u, e) in row.iter_mut().enumerate().take(n) {
            let a = if u == 0 { 0.353_553_4 } else { 0.5 };
            *e = a * (((2 * x + 1) * u) as f32 * std::f32::consts::PI / (2 * n) as f32).cos();
        }
    }
    let mut tmp = [[0f32; 8]; 8];
    for v in 0..n {
        for x in 0..n {
            let mut s = 0.0;
            for u in 0..n {
                s += m[x][u] * (b[v * 8 + u] as i32 * q[v * 8 + u] as i32) as f32;
            }
            tmp[v][x] = s;
        }
    }
    for y in 0..n {
        for x in 0..n {
            let mut s = 0.0;
            for v in 0..n {
                s += m[y][v] * tmp[v][x];
            }
            out[y * n + x] = (s + 128.5).floor().clamp(0.0, 255.0) as u8;
        }
    }
}

fn f2f(x: f32) -> i32 {
    (x * 4096.0 + 0.5) as i32
}

struct Idct1 {
    x: [i32; 4],
    t: [i32; 4],
}

#[inline(always)]
fn idct_1d(s: [i32; 8]) -> Idct1 {
    let (p2, p3) = (s[2], s[6]);
    let p1 = (p2 + p3).wrapping_mul(f2f(0.541_196_1));
    let t2 = p1.wrapping_add(p3.wrapping_mul(f2f(-1.847_759)));
    let t3 = p1.wrapping_add(p2.wrapping_mul(f2f(0.765_366_9)));
    let (p2, p3) = (s[0], s[4]);
    let t0 = (p2 + p3).wrapping_mul(4096);
    let t1 = (p2 - p3).wrapping_mul(4096);
    let x = [t0.wrapping_add(t3), t1.wrapping_add(t2), t1.wrapping_sub(t2), t0.wrapping_sub(t3)];
    let (mut t0, mut t1, mut t2, mut t3) = (s[7], s[5], s[3], s[1]);
    let mut p3 = t0 + t2;
    let mut p4 = t1 + t3;
    let p1 = t0 + t3;
    let p2 = t1 + t2;
    let p5 = (p3 + p4).wrapping_mul(f2f(1.175_875_6));
    t0 = t0.wrapping_mul(f2f(0.298_631_34));
    t1 = t1.wrapping_mul(f2f(2.053_12));
    t2 = t2.wrapping_mul(f2f(3.072_711));
    t3 = t3.wrapping_mul(f2f(1.501_321_1));
    let p1 = p5.wrapping_add(p1.wrapping_mul(f2f(-0.899_976_2)));
    let p2 = p5.wrapping_add(p2.wrapping_mul(f2f(-2.562_915_4)));
    p3 = p3.wrapping_mul(f2f(-1.961_570_6));
    p4 = p4.wrapping_mul(f2f(-0.390_180_64));
    t3 = t3.wrapping_add(p1).wrapping_add(p4);
    t2 = t2.wrapping_add(p2).wrapping_add(p3);
    t1 = t1.wrapping_add(p2).wrapping_add(p4);
    t0 = t0.wrapping_add(p1).wrapping_add(p3);
    Idct1 { x, t: [t3, t2, t1, t0] }
}

fn idct8(b: &[i16], q: &[u16; 64], out: &mut [u8; 64]) {
    let mut v = [0i32; 64];
    for c in 0..8 {
        let mut s = [0i32; 8];
        for r in 0..8 {
            s[r] = b[r * 8 + c] as i32 * q[r * 8 + c] as i32;
        }
        if s[1..].iter().all(|&z| z == 0) {
            let dc = s[0] << 2;
            for r in 0..8 {
                v[r * 8 + c] = dc;
            }
            continue;
        }
        let o = idct_1d(s);
        let x = [o.x[0].wrapping_add(512), o.x[1].wrapping_add(512), o.x[2].wrapping_add(512), o.x[3].wrapping_add(512)];
        for k in 0..4 {
            v[k * 8 + c] = x[k].wrapping_add(o.t[k]) >> 10;
            v[(7 - k) * 8 + c] = x[k].wrapping_sub(o.t[k]) >> 10;
        }
    }
    for r in 0..8 {
        let mut s = [0i32; 8];
        s.copy_from_slice(&v[r * 8..r * 8 + 8]);
        let o = idct_1d(s);
        let bias = 65536 + (128 << 17);
        for k in 0..4 {
            let x = o.x[k].wrapping_add(bias);
            out[r * 8 + k] = clamp(x.wrapping_add(o.t[k]) >> 17);
            out[r * 8 + 7 - k] = clamp(x.wrapping_sub(o.t[k]) >> 17);
        }
    }
}

// ---------------------------------------------------------------- scans

/// Decodifica un scan. Devuelve `false` si termino antes de tiempo (truncado o corrupto).
#[allow(clippy::too_many_arguments)]
fn decode_scan(
    br: &mut Bits,
    f: &mut Frame,
    idx: &[usize],
    dct: &[Option<Huff>; 4],
    act: &[Option<Huff>; 4],
    ri: usize,
    ss: usize,
    se: usize,
    ah: u32,
    al: u32,
    prog: bool,
    row_done: &mut dyn FnMut(&mut Frame, usize),
) -> bool {
    for &ci in idx {
        f.comps[ci].pred = 0;
    }
    let mut eobrun = 0u32;
    let single = idx.len() == 1;
    let (total_units, sw) = if single {
        let c = &f.comps[idx[0]];
        let cw = (f.w as usize * c.h).div_ceil(f.hmax).div_ceil(8);
        let chh = (f.h as usize * c.v).div_ceil(f.vmax).div_ceil(8);
        (cw * chh, cw)
    } else {
        (f.mcux * f.mcuy, f.mcux)
    };
    let mut since_restart = 0usize;
    for unit in 0..total_units {
        if ri > 0 && since_restart == ri {
            if !br.restart() {
                return false;
            }
            for &ci in idx {
                f.comps[ci].pred = 0;
            }
            eobrun = 0;
            since_restart = 0;
        }
        since_restart += 1;
        let (ux, uy) = (unit % sw, unit / sw);
        for &ci in idx {
            let c = &mut f.comps[ci];
            let stored = c.coef.len() / (c.bw * 64);
            let (bwn, bhn) = if single { (1, 1) } else { (c.h, c.v) };
            for by in 0..bhn {
                for bx in 0..bwn {
                    let (x, y) = if single { (ux, uy) } else { (ux * c.h + bx, uy * c.v + by) };
                    if x >= c.bw || y >= c.bh {
                        continue;
                    }
                    let off = ((y % stored) * c.bw + x) * 64;
                    let blk = &mut c.coef[off..off + 64];
                    let dc = dct[c.dc].as_ref();
                    let ac = act[c.ac].as_ref();
                    let ok = if !prog {
                        block_seq(br, blk, dc, ac, &mut c.pred)
                    } else if ss == 0 {
                        if ah == 0 { block_dc_first(br, blk, dc, &mut c.pred, al) } else { block_dc_refine(br, blk, al) }
                    } else if ah == 0 {
                        block_ac_first(br, blk, ac, ss, se, al, &mut eobrun)
                    } else {
                        block_ac_refine(br, blk, ac, ss, se, al, &mut eobrun)
                    };
                    if !ok || br.fake > 0 {
                        return false;
                    }
                }
            }
        }
        if ux + 1 == sw {
            row_done(f, uy);
        }
    }
    true
}

fn block_seq(br: &mut Bits, blk: &mut [i16], dc: Option<&Huff>, ac: Option<&Huff>, pred: &mut i32) -> bool {
    let (Some(dc), Some(ac)) = (dc, ac) else { return false };
    let Some(t) = br.decode(dc) else { return false };
    if t > 16 {
        return false;
    }
    let diff = extend(br.take(t as u32), t as u32);
    *pred = pred.wrapping_add(diff);
    blk[0] = *pred as i16;
    let mut k = 1;
    while k < 64 {
        let Some(rs) = br.decode(ac) else { return false };
        let (r, s) = ((rs >> 4) as usize, (rs & 15) as u32);
        if s == 0 {
            if r != 15 {
                break;
            }
            k += 16;
            continue;
        }
        k += r;
        if k > 63 {
            return false;
        }
        blk[ZZ[k] as usize] = extend(br.take(s), s) as i16;
        k += 1;
    }
    true
}

fn block_dc_first(br: &mut Bits, blk: &mut [i16], dc: Option<&Huff>, pred: &mut i32, al: u32) -> bool {
    let Some(dc) = dc else { return false };
    let Some(t) = br.decode(dc) else { return false };
    if t > 16 {
        return false;
    }
    let diff = extend(br.take(t as u32), t as u32);
    *pred = pred.wrapping_add(diff);
    blk[0] = (*pred << al) as i16;
    true
}

fn block_dc_refine(br: &mut Bits, blk: &mut [i16], al: u32) -> bool {
    if br.take(1) != 0 {
        blk[0] |= 1 << al;
    }
    true
}

fn block_ac_first(br: &mut Bits, blk: &mut [i16], ac: Option<&Huff>, ss: usize, se: usize, al: u32, eobrun: &mut u32) -> bool {
    if *eobrun > 0 {
        *eobrun -= 1;
        return true;
    }
    let Some(ac) = ac else { return false };
    let mut k = ss;
    while k <= se {
        let Some(rs) = br.decode(ac) else { return false };
        let (r, s) = ((rs >> 4) as usize, (rs & 15) as u32);
        if s == 0 {
            if r < 15 {
                *eobrun = (1 << r) - 1;
                if r > 0 {
                    *eobrun += br.take(r as u32);
                }
                break;
            }
            k += 16;
            continue;
        }
        k += r;
        if k > 63 {
            return false;
        }
        blk[ZZ[k] as usize] = (extend(br.take(s), s) << al) as i16;
        k += 1;
    }
    true
}

fn block_ac_refine(br: &mut Bits, blk: &mut [i16], ac: Option<&Huff>, ss: usize, se: usize, al: u32, eobrun: &mut u32) -> bool {
    let p1 = 1i32 << al;
    let m1 = -1i32 << al;
    let mut k = ss;
    let refine = |br: &mut Bits, c: &mut i16| {
        if br.take(1) != 0 && (*c as i32 & p1) == 0 {
            *c = (*c as i32 + if *c >= 0 { p1 } else { m1 }) as i16;
        }
    };
    if *eobrun == 0 {
        let Some(ac) = ac else { return false };
        while k <= se {
            let Some(rs) = br.decode(ac) else { return false };
            let (mut r, s) = ((rs >> 4) as i32, (rs & 15) as u32);
            let mut val = 0i32;
            if s != 0 {
                if s != 1 {
                    return false;
                }
                val = if br.take(1) != 0 { p1 } else { m1 };
            } else if r != 15 {
                *eobrun = 1 << r;
                if r > 0 {
                    *eobrun += br.take(r as u32);
                }
                break;
            }
            while k <= se {
                let c = &mut blk[ZZ[k] as usize];
                if *c != 0 {
                    refine(br, c);
                } else {
                    r -= 1;
                    if r < 0 {
                        break;
                    }
                }
                k += 1;
            }
            if val != 0 && k <= se {
                blk[ZZ[k] as usize] = val as i16;
            }
            k += 1;
            if br.fake > 0 {
                return false;
            }
        }
    }
    if *eobrun > 0 {
        while k <= se {
            let c = &mut blk[ZZ[k] as usize];
            if *c != 0 {
                refine(br, c);
            }
            k += 1;
        }
        *eobrun -= 1;
    }
    true
}
