//! MP4/M4A no fragmentado (ISO/IEC 14496-12), para los decodificadores propios: la primera pista
//! de audio que se admite (AAC, MP3 u Opus), sus muestras una a una desde la tabla de `stbl` sin
//! copiarla (se lee del archivo en cada paso), y lo que dice el archivo de las muestras que sobran
//! al principio y al final (lista de edicion e `iTunSMPB`), para que quien decodifica recorte.
//!
//! Todo es hostil: las cajas se recorren con su tamano comprobado, cada tabla tiene que caber en
//! el archivo y cada muestra que se da cabe en los bytes.
use std::ops::Range;

/// Cajas que se miran como mucho dentro de una (y pistas en `moov`).
const MAX_CHILDREN: usize = 4096;
/// Profundidad de cajas que se recorre (`moov/udta/meta/ilst/----/data` son 6).
const MAX_DEPTH: usize = 8;
/// Configuracion del codec, como mucho.
pub const MAX_CONFIG: usize = 64 << 10;
/// Entradas de `stts` que se suman al abrir (cada una son 8 bytes del archivo).
const MAX_STTS: usize = 1 << 22;
/// Pasos de `next` sin dar muestra (bloques sin muestras) antes de dejarlo.
const MAX_EMPTY_CHUNKS: usize = 1 << 16;

/// Codec de la pista.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Codec {
    /// `AudioSpecificConfig` de `esds`.
    Aac(Vec<u8>),
    /// MPEG-1/2 capa III (`esds` con tipo 0x69 o 0x6B, o `.mp3`).
    Mp3,
    /// Cuerpo de `dOps`.
    Opus(Vec<u8>),
}

/// Primera edicion con contenido de la lista de edicion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit {
    /// Duracion de las ediciones vacias de delante (escala de la pelicula).
    pub empty: u64,
    /// Instante de la pista donde empieza (escala de la pista).
    pub media_time: i64,
    /// Duracion de la edicion (escala de la pelicula).
    pub duration: u64,
}

/// `iTunSMPB`: muestras de retraso y de relleno, y las que tiene el audio original.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Smpb {
    pub delay: u64,
    pub padding: u64,
    pub length: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub codec: Codec,
    /// De la descripcion de la muestra (la configuracion del codec manda).
    pub channels: u32,
    pub rate: u32,
    /// Escala de tiempo de la pista y de la pelicula.
    pub timescale: u32,
    pub movie_timescale: u32,
    /// Muestras (unidades de acceso) y su duracion total segun `stts` (escala de la pista).
    pub samples: u32,
    pub duration: u64,
    pub edit: Option<Edit>,
}

/// Una tabla del archivo: donde empieza, cuantas entradas y de cuantos bytes cada una.
#[derive(Clone, Copy, Debug)]
struct Table {
    at: usize,
    count: usize,
    width: usize,
}

impl Table {
    fn get(&self, b: &[u8], i: usize) -> Option<u64> {
        if i >= self.count {
            return None;
        }
        match self.width {
            // `stz2` de 4 bits: dos por byte, el primero en los bits altos.
            0 => b.get(self.at + i / 2).map(|v| u64::from(if i.is_multiple_of(2) { v >> 4 } else { v & 15 })),
            w => {
                let s = b.get(self.at + i * w..self.at + (i + 1) * w)?;
                Some(s.iter().fold(0u64, |a, &x| (a << 8) | u64::from(x)))
            }
        }
    }
}

/// El `OpusHead` (de Ogg) de un `dOps` de MP4: los mismos campos, en big endian. `None` si esta
/// incompleto, no es la version 0 o no tiene de 1 a 8 canales.
pub fn opus_head(d: &[u8]) -> Option<Vec<u8>> {
    if d.len() < 11 || d[0] != 0 || !(1..=8).contains(&d[1]) {
        return None;
    }
    let mut h = b"OpusHead".to_vec();
    h.extend_from_slice(&[1, d[1], d[3], d[2], d[7], d[6], d[5], d[4], d[9], d[8], d[10]]);
    h.extend_from_slice(&d[11..]);
    Some(h)
}

/// Demultiplexor de la pista de audio.
#[derive(Debug)]
pub struct Demuxer {
    pub track: Track,
    pub smpb: Option<Smpb>,
    /// Tamano fijo de las muestras (`stsz` sin tabla), o la tabla.
    fixed: Option<u32>,
    sizes: Table,
    /// `stsc`: (primer bloque, muestras por bloque, descripcion), de 12 bytes.
    stsc: Table,
    chunks: Table,
    // Donde va: muestra, bloque (desde 1; 0 antes del primero), entrada de `stsc`, muestras que
    // quedan en el bloque y posicion.
    sample: usize,
    chunk: usize,
    entry: usize,
    left: u64,
    pos: u64,
    work: usize,
    /// Bytes de las muestras dadas (las vacias cuentan uno): no pasan de los del archivo, aunque
    /// las tablas repitan la misma posicion.
    given: u64,
}

/// Una caja dentro de `b[from..to]`: tipo, cuerpo (posiciones en `b`) y donde acaba.
fn boxes(b: &[u8], from: usize, to: usize) -> impl Iterator<Item = ([u8; 4], Range<usize>)> + '_ {
    let mut at = from;
    let mut n = 0;
    std::iter::from_fn(move || {
        if n >= MAX_CHILDREN || at.checked_add(8)? > to {
            return None;
        }
        n += 1;
        let h = &b[at..at + 8];
        let size = u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]]));
        let kind = [h[4], h[5], h[6], h[7]];
        let (head, size) = match size {
            1 => {
                let l = b.get(at + 8..at + 16).filter(|_| at + 16 <= to)?;
                (16, u64::from_be_bytes(l.try_into().ok()?))
            }
            // Hasta el final de lo que la contiene.
            0 => (8, (to - at) as u64),
            s => (8, s),
        };
        let end = usize::try_from(size).ok().and_then(|s| at.checked_add(s)).filter(|&e| e <= to && size >= head as u64)?;
        let body = at + head..end;
        at = end;
        Some((kind, body))
    })
}

fn find(b: &[u8], r: &Range<usize>, kind: &[u8; 4]) -> Option<Range<usize>> {
    boxes(b, r.start, r.end).find(|(k, _)| k == kind).map(|(_, r)| r)
}

/// Una ruta de cajas desde `r`.
fn path(b: &[u8], r: &Range<usize>, kinds: &[&[u8; 4]]) -> Option<Range<usize>> {
    kinds.iter().take(MAX_DEPTH).try_fold(r.clone(), |r, k| find(b, &r, k))
}

fn be(b: &[u8], at: usize, n: usize) -> Option<u64> {
    Some(b.get(at..at.checked_add(n)?)?.iter().fold(0u64, |a, &x| (a << 8) | u64::from(x)))
}

/// Longitud de un descriptor MPEG-4 en `at` (hasta 4 bytes de 7 bits): (longitud, donde empieza).
fn desc_len(b: &[u8], mut at: usize) -> Option<(usize, usize)> {
    let mut n = 0usize;
    for _ in 0..4 {
        let v = *b.get(at)?;
        at += 1;
        n = (n << 7) | usize::from(v & 0x7F);
        if v & 0x80 == 0 {
            return Some((n, at));
        }
    }
    None
}

/// Un descriptor de etiqueta `tag` en `at`: su cuerpo.
fn descriptor(b: &[u8], at: usize, tag: u8) -> Option<&[u8]> {
    if *b.get(at)? != tag {
        return None;
    }
    let (n, at) = desc_len(b, at + 1)?;
    b.get(at..at.checked_add(n)?)
}

/// Codec de un `esds`: AAC con su configuracion, o MP3.
fn esds_codec(esds: &[u8]) -> Option<Codec> {
    // Version y banderas, y el ES_Descriptor.
    let es = descriptor(esds, 4, 0x03)?;
    let flags = *es.get(2)?;
    let mut at = 3;
    if flags & 0x80 != 0 {
        at += 2;
    }
    if flags & 0x40 != 0 {
        at += 1 + usize::from(*es.get(at)?);
    }
    if flags & 0x20 != 0 {
        at += 2;
    }
    let dc = descriptor(es, at, 0x04)?;
    match *dc.first()? {
        0x40 | 0x66..=0x68 => {
            let c = descriptor(dc, 13, 0x05)?;
            (c.len() >= 2 && c.len() <= MAX_CONFIG).then(|| Codec::Aac(c.to_vec()))
        }
        0x69 | 0x6B => Some(Codec::Mp3),
        _ => None,
    }
}

/// `iTunSMPB` de `moov/udta/meta/ilst`: texto con numeros en hexadecimal (el primero no cuenta).
fn smpb(b: &[u8], moov: &Range<usize>) -> Option<Smpb> {
    let meta = path(b, moov, &[b"udta", b"meta"])?;
    // `meta` es una caja completa (version y banderas), aunque QuickTime la escribe sin ellas.
    let meta = if find(b, &meta, b"hdlr").is_some() || find(b, &meta, b"ilst").is_some() { meta } else { meta.start + 4..meta.end };
    let ilst = find(b, &meta, b"ilst")?;
    for (k, item) in boxes(b, ilst.start, ilst.end) {
        if &k != b"----" {
            continue;
        }
        let name = find(b, &item, b"name")?;
        if b.get(name.start + 4..name.end)? != b"iTunSMPB" {
            continue;
        }
        let data = find(b, &item, b"data")?;
        let text = std::str::from_utf8(b.get(data.start + 8..data.end)?).ok()?;
        let v: Vec<u64> = text.split_ascii_whitespace().take(4).map(|w| u64::from_str_radix(w, 16).ok()).collect::<Option<_>>()?;
        return (v.len() == 4).then(|| Smpb { delay: v[1], padding: v[2], length: v[3] });
    }
    None
}

fn edit(b: &[u8], trak: &Range<usize>) -> Option<Edit> {
    let elst = path(b, trak, &[b"edts", b"elst"])?;
    let v = *b.get(elst.start)?;
    let count = be(b, elst.start + 4, 4)? as usize;
    let w = if v == 1 { 8 } else { 4 };
    let mut empty = 0u64;
    let mut at = elst.start + 8;
    for _ in 0..count.min(64) {
        let duration = be(b, at, w)?;
        let raw = be(b, at + w, w)?;
        let media_time = if v == 1 { raw as i64 } else { i64::from(raw as u32 as i32) };
        at += 2 * w + 4;
        if media_time == -1 {
            empty = empty.saturating_add(duration);
            continue;
        }
        return Some(Edit { empty, media_time, duration });
    }
    None
}

impl Demuxer {
    /// Lee `moov` y la primera pista de audio que se admite; `None` si no es un MP4 o no la hay.
    pub fn open(b: &[u8]) -> Option<Demuxer> {
        // Un MP4 empieza por `ftyp` (o, en los viejos de QuickTime, por `moov` o `mdat`).
        let first = boxes(b, 0, b.len()).next()?;
        if !matches!(&first.0, b"ftyp" | b"moov" | b"mdat" | b"wide" | b"free") {
            return None;
        }
        let moov = boxes(b, 0, b.len()).find(|(k, _)| k == b"moov")?.1;
        let movie_timescale = path(b, &moov, &[b"mvhd"]).and_then(|m| {
            let v = *b.get(m.start)?;
            be(b, m.start + if v == 1 { 20 } else { 12 }, 4)
        })? as u32;
        let smpb = smpb(b, &moov);
        for (k, trak) in boxes(b, moov.start, moov.end) {
            if &k != b"trak" {
                continue;
            }
            if let Some(d) = Self::track(b, &trak, movie_timescale, smpb) {
                return Some(d);
            }
        }
        None
    }

    fn track(b: &[u8], trak: &Range<usize>, movie_timescale: u32, smpb: Option<Smpb>) -> Option<Demuxer> {
        let mdia = find(b, trak, b"mdia")?;
        let hdlr = find(b, &mdia, b"hdlr")?;
        if b.get(hdlr.start + 8..hdlr.start + 12)? != b"soun" {
            return None;
        }
        let mdhd = find(b, &mdia, b"mdhd")?;
        let v = *b.get(mdhd.start)?;
        let timescale = be(b, mdhd.start + if v == 1 { 20 } else { 12 }, 4)? as u32;
        if timescale == 0 {
            return None;
        }
        let stbl = path(b, &mdia, &[b"minf", b"stbl"])?;
        let stsd = find(b, &stbl, b"stsd")?;
        if be(b, stsd.start + 4, 4)? == 0 {
            return None;
        }
        // Solo la primera descripcion.
        let (kind, entry) = boxes(b, stsd.start + 8, stsd.end).next()?;
        // Entrada de sonido: 8 bytes de la general, version (0, 1 o 2 de QuickTime), canales y
        // frecuencia en 16.16; la version 1 lleva 16 bytes mas y la 2, 36.
        let ver = be(b, entry.start + 8, 2)?;
        let channels = be(b, entry.start + 16, 2)? as u32;
        let rate = (be(b, entry.start + 24, 4)? >> 16) as u32;
        let ext = match ver {
            0 => 28,
            1 => 44,
            2 => 64,
            _ => return None,
        };
        let inner = entry.start.checked_add(ext).filter(|&s| s <= entry.end)?..entry.end;
        let codec = match &kind {
            b"mp4a" => esds_codec(b.get(find(b, &inner, b"esds")?)?)?,
            b".mp3" => Codec::Mp3,
            b"Opus" => {
                let d = b.get(find(b, &inner, b"dOps")?)?;
                if d.len() < 11 || d.len() > MAX_CONFIG {
                    return None;
                }
                Codec::Opus(d.to_vec())
            }
            _ => return None,
        };
        // Tablas: cada una tiene que caber en su caja.
        let table = |r: &Range<usize>, head: usize, width: usize| -> Option<Table> {
            let count = be(b, r.start + head - 4, 4)? as usize;
            let at = r.start + head;
            let bytes = if width == 0 { count.div_ceil(2) } else { count.checked_mul(width)? };
            (at.checked_add(bytes)? <= r.end).then_some(Table { at, count, width })
        };
        let (fixed, sizes) = if let Some(r) = find(b, &stbl, b"stsz") {
            let size = be(b, r.start + 4, 4)? as u32;
            if size != 0 {
                let count = be(b, r.start + 8, 4)? as usize;
                (Some(size), Table { at: 0, count, width: 4 })
            } else {
                (None, table(&r, 12, 4)?)
            }
        } else {
            let r = find(b, &stbl, b"stz2")?;
            let width = match *b.get(r.start + 7)? {
                4 => 0,
                8 => 1,
                16 => 2,
                _ => return None,
            };
            (None, table(&r, 12, width)?)
        };
        let stsc = table(&find(b, &stbl, b"stsc")?, 8, 12).filter(|t| t.count > 0)?;
        let chunks = match find(b, &stbl, b"stco") {
            Some(r) => table(&r, 8, 4)?,
            None => table(&find(b, &stbl, b"co64")?, 8, 8)?,
        };
        let stts = table(&find(b, &stbl, b"stts")?, 8, 8)?;
        let mut duration = 0u64;
        for i in 0..stts.count.min(MAX_STTS) {
            let e = stts.get(b, i)?;
            duration = duration.saturating_add((e >> 32).saturating_mul(e & 0xFFFF_FFFF));
        }
        let samples = u32::try_from(sizes.count).ok()?;
        let track = Track { codec, channels, rate, timescale, movie_timescale, samples, duration, edit: edit(b, trak) };
        Some(Demuxer { track, smpb, fixed, sizes, stsc, chunks, sample: 0, chunk: 0, entry: 0, left: 0, pos: 0, work: 0, given: 0 })
    }

    /// Lo que costo leer (entradas de las tablas).
    pub fn work(&self) -> usize {
        self.work
    }

    /// Siguiente muestra (en `b`, el mismo archivo); `None` al acabar, si la tabla no vale o
    /// cuando las muestras dadas suman ya los bytes del archivo (unas tablas que repiten la misma
    /// posicion no dan mas muestras que bytes tiene).
    pub fn next(&mut self, b: &[u8]) -> Option<Range<usize>> {
        if self.sample >= self.sizes.count || self.given >= b.len() as u64 {
            return None;
        }
        let mut empty = 0;
        while self.left == 0 {
            // Bloque siguiente (`chunk` cuenta desde 1, como `stsc`).
            self.chunk += 1;
            if self.chunk > self.chunks.count || empty > MAX_EMPTY_CHUNKS {
                return None;
            }
            empty += 1;
            self.work += 1;
            // La entrada de `stsc` que toca: la ultima cuyo primer bloque no pasa de este.
            while self.entry + 1 < self.stsc.count {
                let next_first = be(b, self.stsc.at + (self.entry + 1) * 12, 4)?;
                if next_first > self.chunk as u64 {
                    break;
                }
                self.entry += 1;
                self.work += 1;
            }
            self.left = be(b, self.stsc.at + self.entry * 12 + 4, 4)?;
            self.pos = self.chunks.get(b, self.chunk - 1)?;
        }
        let size = match self.fixed {
            Some(s) => u64::from(s),
            None => self.sizes.get(b, self.sample)?,
        };
        let start = usize::try_from(self.pos).ok()?;
        let end = start.checked_add(usize::try_from(size).ok()?).filter(|&e| e <= b.len())?;
        self.pos += size;
        self.given += size.max(1);
        self.left -= 1;
        self.sample += 1;
        self.work += 1;
        Some(start..end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend(kind);
        b.extend(body);
        b
    }

    fn full(kind: &[u8; 4], v: u8, body: &[u8]) -> Vec<u8> {
        bx(kind, &[&[v, 0, 0, 0][..], body].concat())
    }

    fn u32s(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_be_bytes()).collect()
    }

    fn esds(oti: u8, config: &[u8]) -> Vec<u8> {
        let dsi = [&[0x05, config.len() as u8][..], config].concat();
        let dc = [&[0x04, (13 + dsi.len()) as u8, oti, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0][..], &dsi].concat();
        let es = [&[0x03, (3 + dc.len()) as u8, 0, 1, 0][..], &dc].concat();
        full(b"esds", 0, &es)
    }

    fn mp4a(channels: u16, rate: u32, inner: &[u8]) -> Vec<u8> {
        let mut e = vec![0; 6];
        e.extend(1u16.to_be_bytes());
        e.extend([0; 8]);
        e.extend(channels.to_be_bytes());
        e.extend(16u16.to_be_bytes());
        e.extend([0; 4]);
        e.extend((rate << 16).to_be_bytes());
        e.extend(inner);
        bx(b"mp4a", &e)
    }

    struct Tables {
        stsz: Vec<u8>,
        stsc: Vec<u8>,
        chunks: Vec<u8>,
    }

    /// Un M4A con la pista `entry`, muestras de `sizes` en bloques (`per_chunk` muestras cada
    /// uno, como dice `stsc`) y lo que se ponga en `extra` dentro de `moov`.
    fn m4a(entry: &[u8], t: &Tables, mdat: &[u8], extra: &[u8], elst: Option<(u32, i32)>) -> Vec<u8> {
        let stts = full(b"stts", 0, &u32s(&[1, 10, 1024]));
        let stsd = full(b"stsd", 0, &[&u32s(&[1])[..], entry].concat());
        let stbl = bx(b"stbl", &[stsd, stts, t.stsc.clone(), t.stsz.clone(), t.chunks.clone()].concat());
        let minf = bx(b"minf", &stbl);
        let hdlr = full(b"hdlr", 0, &[&[0; 4][..], b"soun", &[0; 13]].concat());
        let mdhd = full(b"mdhd", 0, &u32s(&[0, 0, 44_100, 10_240, 0]));
        let mdia = bx(b"mdia", &[mdhd, hdlr, minf].concat());
        let edts = elst.map(|(d, m)| bx(b"edts", &full(b"elst", 0, &u32s(&[1, d, m as u32, 1 << 16])))).unwrap_or_default();
        let trak = bx(b"trak", &[full(b"tkhd", 0, &[0; 80]), edts, mdia].concat());
        let mvhd = full(b"mvhd", 0, &u32s(&[0, 0, 1000, 232, 1 << 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        let moov = bx(b"moov", &[mvhd, trak, extra.to_vec()].concat());
        let ftyp = bx(b"ftyp", b"M4A \0\0\0\0M4A mp42isom");
        // `mdat` tras `moov`: los desplazamientos de `stco` cuentan desde el principio del archivo.
        [ftyp, moov, bx(b"mdat", mdat)].concat()
    }

    /// Las tablas para muestras de `sizes` en bloques de `per_chunk`, con `mdat` en `base`.
    fn tables(sizes: &[u32], per_chunk: &[(u32, u32)], base: u32, co64: bool) -> Tables {
        let stsz = full(b"stsz", 0, &[u32s(&[0, sizes.len() as u32]), u32s(sizes)].concat());
        let stsc = full(b"stsc", 0, &[u32s(&[per_chunk.len() as u32]), per_chunk.iter().flat_map(|&(f, n)| u32s(&[f, n, 1])).collect()].concat());
        // Bloques: cada uno con las muestras que diga `stsc`, uno tras otro.
        let mut offs = Vec::new();
        let (mut at, mut s, mut chunk) = (base, 0usize, 1u32);
        while s < sizes.len() {
            let n = per_chunk.iter().rev().find(|e| e.0 <= chunk).unwrap().1 as usize;
            offs.push(at);
            for _ in 0..n.min(sizes.len() - s) {
                at += sizes[s];
                s += 1;
            }
            chunk += 1;
        }
        let chunks = if co64 {
            full(b"co64", 0, &[u32s(&[offs.len() as u32]), offs.iter().flat_map(|&o| u64::from(o).to_be_bytes()).collect()].concat())
        } else {
            full(b"stco", 0, &[u32s(&[offs.len() as u32]), u32s(&offs)].concat())
        };
        Tables { stsz, stsc, chunks }
    }

    /// Construye el archivo dos veces: la primera para saber donde cae `mdat`.
    fn build(sizes: &[u32], per_chunk: &[(u32, u32)], co64: bool, extra: &[u8], elst: Option<(u32, i32)>) -> (Vec<u8>, Vec<u8>) {
        let entry = mp4a(2, 44_100, &esds(0x40, &[0x12, 0x10]));
        let mdat: Vec<u8> = (0..sizes.iter().sum::<u32>()).map(|i| (i * 7) as u8).collect();
        let probe = m4a(&entry, &tables(sizes, per_chunk, 0, co64), &mdat, extra, elst);
        let base = (probe.len() - mdat.len()) as u32;
        (m4a(&entry, &tables(sizes, per_chunk, base, co64), &mdat, extra, elst), mdat)
    }

    fn all(d: &mut Demuxer, f: &[u8]) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| d.next(f)).map(|r| f[r].to_vec()).collect()
    }

    /// Tablas que repiten la misma posicion: un `stsz` de tamano fijo y 1000 bloques de 1000
    /// muestras en el mismo sitio dirian un millon de muestras en unos 4 KB; salen como
    /// mucho tantas como bytes tiene el archivo (y con el mismo trabajo). Muestras vacias de la
    /// tabla igual: cuentan un byte cada una.
    #[test]
    fn repeated_offsets_give_no_more_samples_than_bytes() {
        let entry = mp4a(2, 44_100, &esds(0x40, &[0x12, 0x10]));
        for fixed in [true, false] {
            let n = 1_000_000_000u32;
            let (stsz, count) = if fixed { (full(b"stsz", 0, &u32s(&[4, n])), n) } else { (full(b"stsz", 0, &[u32s(&[0, 200]), vec![0; 800]].concat()), 200) };
            let t = Tables { stsz, stsc: full(b"stsc", 0, &u32s(&[1, 1, 1000, 1])), chunks: full(b"stco", 0, &[u32s(&[1000]), vec![0; 4000]].concat()) };
            let f = m4a(&entry, &t, &[0; 16], &[], None);
            let mut d = Demuxer::open(&f).unwrap();
            assert_eq!(d.track.samples, count);
            let mut got = 0usize;
            while let Some(r) = d.next(&f) {
                assert!(r.end <= f.len());
                got += 1;
                assert!(got <= f.len(), "{got} muestras de {} bytes", f.len());
            }
            assert!(d.work() <= 3 * f.len(), "{}", d.work());
            assert!(got > 0);
        }
    }

    #[test]
    fn samples_come_out_in_order_across_chunks() {
        let sizes: Vec<u32> = (0..10).map(|i| 5 + i * 3).collect();
        for co64 in [false, true] {
            // Bloques de 3, luego de 1 desde el tercero, luego de 4 desde el quinto.
            let (f, mdat) = build(&sizes, &[(1, 3), (3, 1), (5, 4)], co64, &[], None);
            let mut d = Demuxer::open(&f).unwrap();
            assert_eq!(d.track.codec, Codec::Aac(vec![0x12, 0x10]));
            assert_eq!((d.track.channels, d.track.rate, d.track.timescale, d.track.movie_timescale), (2, 44_100, 44_100, 1000));
            assert_eq!((d.track.samples, d.track.duration, d.track.edit, d.smpb), (10, 10_240, None, None));
            let got = all(&mut d, &f);
            let mut at = 0;
            let want: Vec<Vec<u8>> = sizes
                .iter()
                .map(|&s| {
                    at += s as usize;
                    mdat[at - s as usize..at].to_vec()
                })
                .collect();
            assert_eq!(got, want);
            assert!(d.work() >= 10);
        }
    }

    #[test]
    fn edit_list_and_itunsmpb_are_read() {
        let text = b" 00000000 00000840 000001CA 0000000000002400 00000000";
        let data = bx(b"data", &[&[0, 0, 0, 1][..], &[0; 4], text].concat());
        let item = bx(b"----", &[full(b"mean", 0, b"com.apple.iTunes"), full(b"name", 0, b"iTunSMPB"), data].concat());
        let meta = full(b"meta", 0, &[full(b"hdlr", 0, &[&[0; 4][..], b"mdir", &[0; 13]].concat()), bx(b"ilst", &item)].concat());
        let udta = bx(b"udta", &meta);
        let (f, _) = build(&[10; 4], &[(1, 4)], false, &udta, Some((209, 2112)));
        let d = Demuxer::open(&f).unwrap();
        assert_eq!(d.smpb, Some(Smpb { delay: 0x840, padding: 0x1CA, length: 0x2400 }));
        assert_eq!(d.track.edit, Some(Edit { empty: 0, media_time: 2112, duration: 209 }));
    }

    #[test]
    fn mp3_and_opus_entries() {
        let sizes = [4u32; 3];
        let t = tables(&sizes, &[(1, 3)], 0, false);
        let f = m4a(&mp4a(1, 32_000, &esds(0x6B, &[])), &t, &[0; 12], &[], None);
        assert_eq!(Demuxer::open(&f).unwrap().track.codec, Codec::Mp3);
        let mut opus = mp4a(2, 48_000, &bx(b"dOps", &[0, 2, 1, 56, 0, 0, 187, 128, 0, 0, 0]));
        opus[4..8].copy_from_slice(b"Opus");
        let f = m4a(&opus, &t, &[0; 12], &[], None);
        assert_eq!(Demuxer::open(&f).unwrap().track.codec, Codec::Opus(vec![0, 2, 1, 56, 0, 0, 187, 128, 0, 0, 0]));
        // Otro codec, o una pista que no es de sonido: nada.
        let f = m4a(&mp4a(1, 32_000, &esds(0x21, &[])), &t, &[0; 12], &[], None);
        assert!(Demuxer::open(&f).is_none());
        assert!(Demuxer::open(b"RIFF....WAVE").is_none());
    }

    /// Tablas que dicen mas de lo que hay, desplazamientos fuera del archivo y cualquier byte
    /// cambiado: nunca un panico, y nunca una muestra fuera de los bytes.
    #[test]
    fn hostile_files_never_panic() {
        let (f, _) = build(&(0..20).map(|i| 3 + i).collect::<Vec<_>>(), &[(1, 2), (4, 3)], false, &[], Some((100, 5)));
        let mut x = 0x1234_5678u32;
        let mut opened = 0;
        for _ in 0..20_000 {
            let mut g = f.clone();
            for _ in 0..1 + x % 4 {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let i = x as usize % g.len();
                g[i] = (x >> 8) as u8;
            }
            if x.is_multiple_of(7) {
                g.truncate(x as usize % g.len());
            }
            if let Some(mut d) = Demuxer::open(&g) {
                opened += 1;
                for _ in 0..100 {
                    match d.next(&g) {
                        Some(r) => assert!(r.end <= g.len()),
                        None => break,
                    }
                }
            }
        }
        // La mayoria de los cambios caen en `mdat` o en campos que no se miran.
        assert!(opened > 5_000, "{opened}");
    }
}
