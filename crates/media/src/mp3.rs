//! MP3 (y MPEG audio capas I y II): formato y duracion de un archivo, y sus tramas para el
//! decodificador propio ([`Demuxer`], solo capa III, con el recorte sin huecos de LAME e
//! `iTunSMPB`).
//!
//! Para el elemento de medios lo decodifica Windows; [`probe`] solo lee lo que hace falta para
//! conocer el medio: salta la etiqueta ID3v2 del principio (sin pasar de lo que hay), encuentra la primera trama (y exige
//! que la siguiente cuadre, para no tomar por cabecera un trozo de la etiqueta o basura), y da la
//! duracion por la cabecera Xing/Info o VBRI si la hay o contando tramas. Toda entrada es hostil:
//! la busqueda, el recuento y lo que se acepta de las cabeceras estan acotados.

/// Bytes en los que se busca la primera trama tras la etiqueta ID3v2.
pub const MAX_SYNC_SEARCH: usize = 64 << 10;
/// Tramas que se cuentan como mucho; mas alla la duracion se estima por el tamano.
pub const MAX_FRAMES: usize = 1 << 20;
/// Tramas que puede declarar una cabecera Xing o VBRI (unas 24 h a 44,1 kHz).
pub const MAX_DECLARED_FRAMES: u32 = 4 << 20;

/// Lo que se sabe de un archivo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Info {
    pub sample_rate: u32,
    pub channels: u32,
    /// 1, 2 o 3.
    pub layer: u8,
    /// Duracion en segundos.
    pub duration: f64,
    /// Donde empieza la primera trama.
    pub start: usize,
}

/// Cabecera de una trama.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    /// 1 (MPEG-1), 2 (MPEG-2) o 25 (MPEG-2.5).
    version: u8,
    pub(crate) layer: u8,
    pub(crate) sample_rate: u32,
    pub(crate) channels: u32,
    /// Bytes de la trama, con la propia cabecera.
    pub(crate) len: usize,
    pub(crate) samples: u32,
}

const RATES: [u32; 3] = [44_100, 48_000, 32_000];
const V1_L1: [u32; 14] = [32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448];
const V1_L2: [u32; 14] = [32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];
const V1_L3: [u32; 14] = [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
const V2_L1: [u32; 14] = [32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256];
const V2_L23: [u32; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

pub(crate) fn header(b: &[u8]) -> Option<Header> {
    let h = u32::from_be_bytes(b.get(..4)?.try_into().ok()?);
    if h >> 21 != 0x7FF {
        return None;
    }
    let version = match (h >> 19) & 3 {
        0 => 25,
        2 => 2,
        3 => 1,
        _ => return None,
    };
    let layer = match (h >> 17) & 3 {
        1 => 3,
        2 => 2,
        3 => 1,
        _ => return None,
    };
    // 0 es «libre» (sin tamano en la cabecera) y 15 no es valido.
    let bi = ((h >> 12) & 0xF) as usize;
    let ri = ((h >> 10) & 3) as usize;
    if bi == 0 || bi == 15 || ri == 3 {
        return None;
    }
    let table = match (version, layer) {
        (1, 1) => &V1_L1,
        (1, 2) => &V1_L2,
        (1, _) => &V1_L3,
        (_, 1) => &V2_L1,
        _ => &V2_L23,
    };
    let kbps = table[bi - 1];
    let sample_rate = RATES[ri]
        / if version == 1 {
            1
        } else if version == 2 {
            2
        } else {
            4
        };
    let pad = (h >> 9) & 1;
    let samples = match (version, layer) {
        (_, 1) => 384,
        (1, _) | (_, 2) => 1152,
        _ => 576,
    };
    let len = if layer == 1 { (12 * kbps * 1000 / sample_rate + pad) * 4 } else { samples / 8 * kbps * 1000 / sample_rate + pad };
    let channels = if (h >> 6) & 3 == 3 { 1 } else { 2 };
    Some(Header { version, layer, sample_rate, channels, len: len as usize, samples })
}

/// Tamano de la etiqueta ID3v2 del principio (con su cabecera y pie), si la hay. `None` si dice
/// medir mas de lo que hay o su tamano no es valido.
fn id3_len(data: &[u8]) -> Option<usize> {
    if !data.starts_with(b"ID3") {
        return Some(0);
    }
    let h = data.get(..10)?;
    if h[6..10].iter().any(|b| b & 0x80 != 0) {
        return None;
    }
    let size = h[6..10].iter().fold(0usize, |a, b| (a << 7) | usize::from(*b));
    let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
    let total = 10 + size + footer;
    (total <= data.len()).then_some(total)
}

/// Si la trama `frame` no lleva sonido sino la cabecera Xing/Info o VBRI del archivo.
pub(crate) fn is_info_frame(frame: &[u8]) -> bool {
    header(frame).is_some_and(|h| {
        h.layer == 3 && (matches!(frame.get(4 + side_len(&h)..8 + side_len(&h)), Some(b"Xing" | b"Info")) || frame.get(36..40) == Some(b"VBRI"))
    })
}

/// Tramas que declara la cabecera Xing/Info o VBRI de la primera trama, si la tiene.
fn declared_frames(frame: &[u8], h: &Header) -> Option<u32> {
    let at = 4 + side_len(h);
    let n = if h.layer == 3 && matches!(frame.get(at..at + 4), Some(b"Xing" | b"Info")) {
        let flags = u32::from_be_bytes(frame.get(at + 4..at + 8)?.try_into().ok()?);
        if flags & 1 == 0 {
            return None;
        }
        u32::from_be_bytes(frame.get(at + 8..at + 12)?.try_into().ok()?)
    } else if frame.get(36..40) == Some(b"VBRI") {
        u32::from_be_bytes(frame.get(50..54)?.try_into().ok()?)
    } else {
        return None;
    };
    (n > 0 && n <= MAX_DECLARED_FRAMES).then_some(n)
}

/// Formato y duracion de `data` (el archivo entero, o lo que haya). `None` si no es MPEG audio.
pub fn probe(data: &[u8]) -> Option<Info> {
    let skip = id3_len(data)?;
    let end = if data.len() >= 128 && data[data.len() - 128..].starts_with(b"TAG") { data.len() - 128 } else { data.len() };
    let audio = data.get(skip..end)?;
    // La primera trama: una cabecera valida seguida de otra igual (o del final).
    let limit = audio.len().min(MAX_SYNC_SEARCH);
    let (start, first) = (0..limit).find_map(|i| {
        let h = header(&audio[i..])?;
        let next = i + h.len;
        let follows = next >= audio.len() || header(&audio[next..]).is_some_and(|n| (n.version, n.layer, n.sample_rate) == (h.version, h.layer, h.sample_rate));
        (follows && next <= audio.len()).then_some((i, h))
    })?;
    let info = |frames: u64| Info {
        sample_rate: first.sample_rate,
        channels: first.channels,
        layer: first.layer,
        duration: frames as f64 * f64::from(first.samples) / f64::from(first.sample_rate),
        start: skip + start,
    };
    if let Some(n) = declared_frames(&audio[start..(start + first.len).min(audio.len())], &first) {
        return Some(info(u64::from(n)));
    }
    // Sin cabecera de VBR: se cuentan las tramas hasta la primera que no lo es.
    let mut at = start;
    let mut frames = 0u64;
    while let Some(h) = audio.get(at..).and_then(header) {
        if at + h.len > audio.len() || h.sample_rate != first.sample_rate {
            break;
        }
        at += h.len;
        frames += 1;
        if frames as usize >= MAX_FRAMES {
            // Demasiadas: lo que queda, al ritmo medio de lo contado.
            let rest = (audio.len() - at) as f64 / (at - start) as f64;
            return Some(info(frames + (frames as f64 * rest) as u64));
        }
    }
    Some(info(frames))
}

/// Muestras que ya trae de retraso el decodificador (las que suma a la cuenta de LAME).
pub const DECODER_DELAY: u64 = 529;
/// Bytes que se recorren de una vez buscando la trama siguiente tras una cabecera rota.
pub const MAX_RESYNC_STEP: usize = 64 << 10;
/// Marcos de la etiqueta ID3v2 que se miran buscando `iTunSMPB`.
const MAX_ID3_FRAMES: usize = 256;

/// Muestras de relleno que quitar (reproduccion sin huecos), con las reglas de Chrome: la
/// etiqueta LAME quita `retraso + 529` al principio y `relleno - 529` al final; `iTunSMPB` (en un
/// comentario ID3v2) quita su retraso al principio y deja su longitud.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gapless {
    /// Muestras que se quitan al principio.
    pub skip: u64,
    /// Muestras que se quedan (tras las quitadas), si se sabe.
    pub keep: Option<u64>,
    /// Muestras que se quitan al final.
    pub end_trim: u64,
}

/// Lo que da [`Demuxer::next`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Una trama entera. `after_gap`: se ha saltado algo antes (los datos que una trama toma de
    /// las anteriores ya no valen).
    Frame {
        range: std::ops::Range<usize>,
        after_gap: bool,
    },
    /// Se han recorrido bytes sin trama.
    Progress,
    End,
}

/// Tramas de capa III de un archivo MP3 en memoria, para decodificarlas.
#[derive(Clone, Debug)]
pub struct Demuxer {
    /// 1 (MPEG-1), 2 (MPEG-2) o 25 (MPEG-2.5).
    pub version: u8,
    pub sample_rate: u32,
    /// Los de la primera trama.
    pub channels: u32,
    pub samples_per_frame: u32,
    pub gapless: Gapless,
    pos: usize,
    end: usize,
    gap: bool,
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Bytes de informacion lateral de una trama de capa III.
fn side_len(h: &Header) -> usize {
    match (h.version, h.channels) {
        (1, 1) => 17,
        (1, _) => 32,
        (_, 1) => 9,
        _ => 17,
    }
}

/// Cabecera Xing/Info de la primera trama: si la hay, si la trama es audio y lo que diga LAME.
/// Como Chrome, una cabecera sin numero de tramas ni de bytes no cuenta: la trama es audio (en
/// silencio) y de LAME solo vale lo del principio.
fn xing(frame: &[u8], h: &Header) -> Option<(bool, Option<Gapless>)> {
    let at = 4 + side_len(h);
    if !matches!(frame.get(at..at + 4), Some(b"Xing" | b"Info")) {
        return None;
    }
    let Some(flags) = be32(frame, at + 4) else { return Some((false, None)) };
    let audio = flags & 3 == 0;
    // Campos presentes: tramas, bytes, tabla de 100 y calidad.
    let mut p = at + 8;
    for (bit, len) in [(1, 4), (2, 4), (4, 100), (8, 4)] {
        if flags & bit != 0 {
            p += len;
        }
    }
    let Some(lame) = frame.get(p..p + 24) else { return Some((audio, None)) };
    if !(lame.starts_with(b"LAME") || lame.starts_with(b"Lavf") || lame.starts_with(b"Lavc")) {
        return Some((audio, None));
    }
    let v = u32::from_be_bytes([0, lame[21], lame[22], lame[23]]);
    let (delay, padding) = (u64::from(v >> 12), u64::from(v & 0xFFF));
    let end_trim = if audio { 0 } else { padding.saturating_sub(DECODER_DELAY) };
    Some((audio, Some(Gapless { skip: delay + DECODER_DELAY, keep: None, end_trim })))
}

/// Texto de un marco de texto o comentario de ID3v2 (latin-1, UTF-16 o UTF-8), acotado.
fn id3_text(enc: u8, b: &[u8]) -> String {
    let b = &b[..b.len().min(1024)];
    match enc {
        1 | 2 => {
            let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|&c| if enc == 2 { u16::from_be_bytes(c) } else { u16::from_le_bytes(c) }).collect();
            String::from_utf16_lossy(&units).trim_start_matches('\u{FEFF}').to_string()
        }
        3 => String::from_utf8_lossy(b).into_owned(),
        _ => b.iter().map(|&c| char::from(c)).collect(),
    }
}

/// `iTunSMPB` de la etiqueta ID3v2 (`tag`, con su cabecera), si lo tiene.
fn itunes(tag: &[u8]) -> Option<Gapless> {
    let ver = *tag.get(3)?;
    let flags = *tag.get(5)?;
    // Con «desincronizacion» los marcos estan alterados: no se leen.
    if flags & 0x80 != 0 || !(2..=4).contains(&ver) {
        return None;
    }
    let mut p = 10;
    if flags & 0x40 != 0 && ver >= 3 {
        let n = be32(tag, 10)? as usize;
        // En 2.4 el tamano es «syncsafe» y se cuenta a si mismo; en 2.3, no.
        p += if ver == 4 { tag.get(10..14)?.iter().fold(0usize, |a, b| (a << 7) | usize::from(*b & 0x7F)) } else { n + 4 };
    }
    let (id_len, head) = if ver == 2 { (3, 6) } else { (4, 10) };
    for _ in 0..MAX_ID3_FRAMES {
        let h = tag.get(p..p + head)?;
        if h[0] == 0 {
            return None;
        }
        let size = match ver {
            2 => usize::from(h[3]) << 16 | usize::from(h[4]) << 8 | usize::from(h[5]),
            3 => be32(h, 4)? as usize,
            _ => h[4..8].iter().fold(0usize, |a, b| (a << 7) | usize::from(*b & 0x7F)),
        };
        let body = tag.get(p + head..(p + head).checked_add(size)?)?;
        if (&h[..id_len] == b"COMM" || &h[..id_len] == b"COM")
            && let Some(g) = smpb(body)
        {
            return Some(g);
        }
        p += head + size;
    }
    None
}

/// Comentario `iTunSMPB`: « 00000000 RETRASO RELLENO LONGITUD ...» en hexadecimal.
fn smpb(body: &[u8]) -> Option<Gapless> {
    let enc = *body.first()?;
    let rest = body.get(4..)?;
    // Descripcion terminada en un 0 (dos en UTF-16, alineados).
    let wide = enc == 1 || enc == 2;
    let end = if wide { rest.as_chunks::<2>().0.iter().position(|c| c == &[0, 0])? * 2 } else { rest.iter().position(|&c| c == 0)? };
    if id3_text(enc, &rest[..end]) != "iTunSMPB" {
        return None;
    }
    let text = id3_text(enc, &rest[end + if wide { 2 } else { 1 }..]);
    let words: Vec<u64> = text.split_whitespace().take(4).map(|w| u64::from_str_radix(w, 16).ok()).collect::<Option<_>>()?;
    let [_, delay, _, length] = words[..] else { return None };
    // La longitud cabe en 32 bits en archivos reales; lo demas es absurdo.
    let length = (length > 0 && length < 1 << 40).then_some(length);
    Some(Gapless { skip: delay.min(1 << 20), keep: length, end_trim: 0 })
}

impl Demuxer {
    /// Primera trama de capa III (una cabecera seguida de otra que cuadre) y lo que digan las
    /// etiquetas. `None` si no es MP3 de capa III.
    pub fn open(data: &[u8]) -> Option<Demuxer> {
        let skip = id3_len(data)?;
        let end = if data.len() >= skip + 128 && data[data.len() - 128..].starts_with(b"TAG") { data.len() - 128 } else { data.len() };
        let audio = data.get(skip..end)?;
        let limit = audio.len().min(MAX_SYNC_SEARCH);
        let (start, first) = (0..limit).find_map(|i| {
            let h = header(&audio[i..]).filter(|h| h.layer == 3)?;
            let n = header(audio.get(i + h.len..)?)?;
            ((n.version, n.layer, n.sample_rate) == (h.version, h.layer, h.sample_rate)).then_some((i, h))
        })?;
        let mut d = Demuxer {
            version: first.version,
            sample_rate: first.sample_rate,
            channels: first.channels,
            samples_per_frame: first.samples,
            gapless: itunes(&data[..skip]).unwrap_or_default(),
            pos: skip + start,
            end,
            gap: false,
        };
        if let Some((is_audio, lame)) = xing(&audio[start..start + first.len], &first) {
            // La trama Xing/Info no es audio (salvo sin numero de tramas ni de bytes).
            if !is_audio {
                d.pos += first.len;
            }
            if let Some(g) = lame {
                d.gapless = g;
            }
        }
        Some(d)
    }

    /// Trama que cuadra con la primera en `at`, si cabe.
    fn frame_at(&self, data: &[u8], at: usize) -> Option<Header> {
        let h = header(data.get(at..self.end)?)?;
        ((h.version, h.layer, h.sample_rate) == (self.version, 3, self.sample_rate) && at + h.len <= self.end).then_some(h)
    }

    /// Siguiente trama; tras una cabecera rota se busca la siguiente (una cabecera seguida de otra,
    /// o del final), por trozos de [`MAX_RESYNC_STEP`].
    pub fn next(&mut self, data: &[u8]) -> Event {
        let end = self.end.min(data.len());
        if self.pos >= end {
            return Event::End;
        }
        if let Some(h) = self.frame_at(data, self.pos) {
            let range = self.pos..self.pos + h.len;
            self.pos = range.end;
            let after_gap = std::mem::take(&mut self.gap);
            return Event::Frame { range, after_gap };
        }
        if header(&data[self.pos..end]).is_some_and(|h| h.layer == 3 && h.sample_rate == self.sample_rate && self.pos + h.len > end) {
            // La ultima trama, cortada: se descarta.
            self.pos = end;
            return Event::End;
        }
        self.gap = true;
        let stop = end.min(self.pos + MAX_RESYNC_STEP);
        let found = (self.pos + 1..stop).find(|&i| {
            self.frame_at(data, i).is_some_and(|h| {
                let next = i + h.len;
                next == end || self.frame_at(data, next).is_some()
            })
        });
        self.pos = found.unwrap_or(stop);
        Event::Progress
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trama MPEG-1 capa III de 128 kb/s a 44,1 kHz, estereo (417 bytes; 418 con relleno).
    fn frame(pad: bool) -> Vec<u8> {
        let h: u32 = 0xFFFB_9000 | (u32::from(pad) << 9);
        let mut f = h.to_be_bytes().to_vec();
        f.resize(417 + usize::from(pad), 0);
        f
    }

    fn stream(n: usize) -> Vec<u8> {
        (0..n).flat_map(|i| frame(i % 3 == 0)).collect()
    }

    fn id3(body: usize) -> Vec<u8> {
        let s = [(body >> 21) & 0x7F, (body >> 14) & 0x7F, (body >> 7) & 0x7F, body & 0x7F].map(|x| x as u8);
        let mut t = [b'I', b'D', b'3', 4, 0, 0, s[0], s[1], s[2], s[3]].to_vec();
        // El cuerpo imita una cabecera de trama: no debe tomarse por audio.
        t.extend((0..body).map(|i| if i % 2 == 0 { 0xFF } else { 0xFB }));
        t
    }

    const SECONDS_PER_FRAME: f64 = 1152.0 / 44_100.0;

    #[test]
    fn duration_by_counting_frames_after_id3_and_before_id3v1() {
        let mut f = id3(300);
        f.extend(stream(100));
        f.extend(b"TAG");
        f.resize(f.len() + 125, b'x');
        let i = probe(&f).unwrap();
        assert_eq!((i.sample_rate, i.channels, i.layer, i.start), (44_100, 2, 3, 310));
        assert!((i.duration - 100.0 * SECONDS_PER_FRAME).abs() < 1e-9, "{}", i.duration);
    }

    #[test]
    fn xing_and_vbri_headers_give_the_frame_count() {
        // Xing en la primera trama (MPEG-1 estereo: tras 32 bytes de informacion lateral).
        let mut f = stream(10);
        f[36..40].copy_from_slice(b"Xing");
        f[40..44].copy_from_slice(&1u32.to_be_bytes());
        f[44..48].copy_from_slice(&5000u32.to_be_bytes());
        assert!((probe(&f).unwrap().duration - 5000.0 * SECONDS_PER_FRAME).abs() < 1e-9);
        let mut f = stream(10);
        f[36..40].copy_from_slice(b"VBRI");
        f[50..54].copy_from_slice(&700u32.to_be_bytes());
        assert!((probe(&f).unwrap().duration - 700.0 * SECONDS_PER_FRAME).abs() < 1e-9);
        // Una cuenta absurda no se cree: se cuentan las tramas.
        let mut f = stream(10);
        f[36..40].copy_from_slice(b"Xing");
        f[40..44].copy_from_slice(&1u32.to_be_bytes());
        f[44..48].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!((probe(&f).unwrap().duration - 10.0 * SECONDS_PER_FRAME).abs() < 1e-9);
    }

    #[test]
    fn hostile_headers_and_truncations() {
        // ID3 que dice medir mas de lo que hay, o con un tamano que no es «syncsafe».
        let mut f = id3(50);
        f[6] = 0x7F;
        f.extend(stream(5));
        assert_eq!(probe(&f), None);
        let mut f = id3(50);
        f[9] = 0x80;
        f.extend(stream(5));
        assert_eq!(probe(&f), None);
        // Nada que se parezca a MP3, o una sola cabecera suelta seguida de basura.
        assert_eq!(probe(b""), None);
        assert_eq!(probe(&[0xFF; 64]), None);
        let mut f = frame(false);
        f.extend([0x12; 600]);
        assert_eq!(probe(&f), None);
        // Cortado a mitad de una trama: cuenta las enteras.
        let f = stream(20);
        let i = probe(&f[..f.len() - 100]).unwrap();
        assert!((i.duration - 19.0 * SECONDS_PER_FRAME).abs() < 1e-9);
        // La primera trama mas alla de lo que se busca no se encuentra.
        let mut f = vec![0u8; MAX_SYNC_SEARCH + 10];
        f.extend(stream(3));
        assert_eq!(probe(&f), None);
    }

    /// Generador pseudoaleatorio con semilla fija.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    /// Miles de variantes mutadas y cortadas con semilla fija: ni panicos ni duraciones raras.
    #[test]
    fn mutations_never_panic() {
        let mut base = id3(40);
        base.extend(stream(60));
        let mut rng = Rng(0x0006_D3F3);
        for _ in 0..6000 {
            let mut f = base.clone();
            match rng.next() % 4 {
                0 => {
                    for _ in 0..1 + rng.next() % 8 {
                        let at = (rng.next() as usize) % f.len();
                        f[at] = rng.next() as u8;
                    }
                }
                1 => f.truncate((rng.next() as usize) % f.len()),
                2 => {
                    let at = (rng.next() as usize) % f.len();
                    f[at] = [0x00, 0xFF, 0x7F, 0x80, 0xFB][(rng.next() % 5) as usize];
                }
                _ => {
                    let at = (rng.next() as usize) % f.len();
                    let junk: Vec<u8> = (0..1 + rng.next() % 32).map(|_| rng.next() as u8).collect();
                    f.splice(at..at, junk);
                }
            }
            if let Some(i) = probe(&f) {
                assert!(i.duration.is_finite() && i.duration >= 0.0 && i.duration < 1e6, "{i:?}");
                assert!(i.start < f.len());
            }
        }
    }

    /// Todas las tramas (rango y si vienen tras un salto) hasta el final.
    fn frames(d: &mut Demuxer, data: &[u8]) -> Vec<(std::ops::Range<usize>, bool)> {
        let mut out = Vec::new();
        for _ in 0..100_000 {
            match d.next(data) {
                Event::Frame { range, after_gap } => out.push((range, after_gap)),
                Event::Progress => {}
                Event::End => return out,
            }
        }
        panic!("no acaba");
    }

    #[test]
    fn demuxer_gives_whole_layer_3_frames() {
        // Basura delante, ID3v1 detras y la ultima trama cortada.
        let mut f = vec![0x12u8; 700];
        f.extend(stream(10));
        let audio_end = f.len();
        f.extend(frame(false)[..200].to_vec());
        let mut d = Demuxer::open(&f).unwrap();
        assert_eq!((d.version, d.sample_rate, d.channels, d.samples_per_frame), (1, 44_100, 2, 1152));
        assert_eq!(d.gapless, Gapless::default());
        let fr = frames(&mut d, &f);
        assert_eq!(fr.len(), 10);
        assert_eq!(fr[0].0.start, 700);
        assert_eq!(fr[9].0.end, audio_end);
        assert!(fr.iter().all(|(_, gap)| !gap));
        let mut f = stream(4);
        f.extend(b"TAG");
        f.resize(f.len() + 125, 0xFF);
        assert_eq!(frames(&mut Demuxer::open(&f).unwrap(), &f).len(), 4);
        // Una sola trama no basta para reconocerlo (como Chrome); dos, si.
        assert!(Demuxer::open(&frame(false)).is_none());
        assert_eq!(frames(&mut Demuxer::open(&stream(2)).unwrap(), &stream(2)).len(), 2);
        // Capa II: no.
        let l2: Vec<u8> = (0..5)
            .flat_map(|_| {
                let mut v = 0xFFFD_8000u32.to_be_bytes().to_vec();
                v.resize(417, 0);
                v
            })
            .collect();
        assert!(Demuxer::open(&l2).is_none());
    }

    #[test]
    fn resync_needs_the_next_frame_to_line_up() {
        // Tras basura, una cabecera valida con algo que no es trama detras no se toma: se sigue
        // buscando hasta una que tenga otra (o el final) donde acaba.
        let mut f = stream(3);
        f.extend([0u8; 50]);
        let fake = f.len();
        f.extend(frame(false));
        f.extend([0x55u8; 30]);
        let real = f.len();
        f.extend(stream(3));
        let fr = frames(&mut Demuxer::open(&f).unwrap(), &f);
        assert_eq!(fr.len(), 6);
        assert!(fr.iter().all(|(r, _)| r.start != fake));
        assert_eq!((fr[3].0.start, fr[3].1), (real, true));
    }

    #[test]
    fn broken_headers_are_skipped_with_a_gap() {
        let mut f = stream(12);
        // Cabecera de la trama 5 rota.
        let at = (0..5).map(|i| 417 + usize::from(i % 3 == 0)).sum::<usize>();
        f[at] = 0;
        let fr = frames(&mut Demuxer::open(&f).unwrap(), &f);
        assert_eq!(fr.len(), 11);
        assert_eq!(fr.iter().filter(|(_, g)| *g).count(), 1);
        assert!(fr[5].1 && fr[5].0.start > at);
    }

    /// Trama Xing/Info con campos `flags` y, si `lame`, etiqueta LAME con su retraso y relleno.
    fn xing_frame(tag: &[u8; 4], flags: u32, lame: Option<(u32, u32)>) -> Vec<u8> {
        let mut f = frame(false);
        f[36..40].copy_from_slice(tag);
        f[40..44].copy_from_slice(&flags.to_be_bytes());
        let mut p = 44;
        for (bit, len) in [(1, 4), (2, 4), (4, 100), (8, 4)] {
            if flags & bit != 0 {
                p += len;
            }
        }
        if let Some((delay, pad)) = lame {
            f[p..p + 9].copy_from_slice(b"LAME3.100");
            f[p + 21..p + 24].copy_from_slice(&((delay << 12) | pad).to_be_bytes()[1..]);
        }
        f
    }

    #[test]
    fn xing_and_lame_frames_are_not_audio_and_set_the_trim() {
        for (tag, flags) in [(b"Info", 15), (b"Xing", 1), (b"Xing", 2)] {
            let mut f = xing_frame(tag, flags, Some((576, 1000)));
            f.extend(stream(5));
            let mut d = Demuxer::open(&f).unwrap();
            assert_eq!(d.gapless, Gapless { skip: 576 + 529, keep: None, end_trim: 1000 - 529 });
            let fr = frames(&mut d, &f);
            assert_eq!((fr.len(), fr[0].0.start), (5, 417));
        }
        // Sin numero de tramas ni de bytes, como en Chrome: la trama es audio y del final no se
        // quita nada (medido: 4 tramas, retraso 2000 y relleno 2000 dan 4608 - 2529 muestras).
        for flags in [0, 4, 8, 12] {
            let mut f = xing_frame(b"Xing", flags, Some((2000, 2000)));
            f.extend(stream(3));
            let mut d = Demuxer::open(&f).unwrap();
            assert_eq!(d.gapless, Gapless { skip: 2000 + 529, keep: None, end_trim: 0 }, "{flags}");
            let fr = frames(&mut d, &f);
            assert_eq!((fr.len(), fr[0].0.start), (4, 0), "{flags}");
        }
        // Relleno menor que el retraso del decodificador: nada al final.
        let mut f = xing_frame(b"Info", 15, Some((0, 100)));
        f.extend(stream(3));
        assert_eq!(Demuxer::open(&f).unwrap().gapless, Gapless { skip: 529, keep: None, end_trim: 0 });
        // Sin LAME: no se recorta, pero la trama sigue sin ser audio.
        let mut f = xing_frame(b"Info", 15, None);
        f.extend(stream(3));
        let mut d = Demuxer::open(&f).unwrap();
        assert_eq!(d.gapless, Gapless::default());
        assert_eq!(frames(&mut d, &f).len(), 3);
    }

    /// Etiqueta ID3v2 de version `ver` con un comentario `iTunSMPB` en la codificacion `enc`.
    fn id3_smpb(ver: u8, enc: u8, text: &str) -> Vec<u8> {
        let wide = |s: &str| -> Vec<u8> { [0xFF, 0xFE].into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect() };
        let mut body = vec![enc, b'e', b'n', b'g'];
        if enc == 1 {
            body.extend(wide("iTunSMPB"));
            body.extend([0, 0]);
            body.extend(wide(text));
        } else {
            body.extend(b"iTunSMPB\0");
            body.extend(text.as_bytes());
        }
        let mut fr = b"TXXX".to_vec();
        fr.extend(if ver == 4 { [0, 0, 0, 2] } else { 2u32.to_be_bytes() });
        fr.extend([0, 0, b'x', b'y']);
        fr.extend(b"COMM");
        let n = body.len();
        fr.extend(if ver == 4 { [(n >> 21) as u8 & 0x7F, (n >> 14) as u8 & 0x7F, (n >> 7) as u8 & 0x7F, n as u8 & 0x7F] } else { (n as u32).to_be_bytes() });
        fr.extend([0, 0]);
        fr.extend(body);
        let n = fr.len();
        let mut t = vec![b'I', b'D', b'3', ver, 0, 0, (n >> 21) as u8 & 0x7F, (n >> 14) as u8 & 0x7F, (n >> 7) as u8 & 0x7F, n as u8 & 0x7F];
        t.extend(fr);
        t
    }

    #[test]
    fn itunsmpb_in_id3_sets_the_trim() {
        let text = " 00000000 000002A0 000007BC 000000000000AC44 00000000 00004128";
        for (ver, enc) in [(3, 0), (4, 1), (4, 3)] {
            let mut f = id3_smpb(ver, enc, text);
            f.extend(stream(3));
            assert_eq!(Demuxer::open(&f).unwrap().gapless, Gapless { skip: 672, keep: Some(44_100), end_trim: 0 }, "v2.{ver} {enc}");
        }
        // Otra descripcion, o texto que no es hexadecimal: nada.
        let mut f = id3_smpb(3, 0, " 00000000 zz 0 0");
        f.extend(stream(3));
        assert_eq!(Demuxer::open(&f).unwrap().gapless, Gapless::default());
        // LAME manda sobre iTunSMPB.
        let mut f = id3_smpb(3, 0, text);
        f.extend(xing_frame(b"Info", 15, Some((576, 1000))));
        f.extend(stream(3));
        assert_eq!(Demuxer::open(&f).unwrap().gapless.skip, 1105);
    }

    #[test]
    fn demuxer_mutations_never_panic_and_always_end() {
        let mut base = id3_smpb(4, 1, " 00000000 000002A0 000007BC 000000000000AC44");
        base.extend(xing_frame(b"Info", 15, Some((576, 1000))));
        base.extend(stream(30));
        let mut rng = Rng(0x00D3_3F00);
        for _ in 0..4000 {
            let mut f = base.clone();
            for _ in 0..1 + rng.next() % 6 {
                let at = (rng.next() as usize) % f.len();
                f[at] = [rng.next() as u8, 0xFF, 0xFB, 0x00][(rng.next() % 4) as usize];
            }
            if rng.next().is_multiple_of(3) {
                f.truncate((rng.next() as usize) % f.len());
            }
            let Some(mut d) = Demuxer::open(&f) else { continue };
            assert!(d.gapless.skip <= (1 << 20) + 4095 + 529);
            for (r, _) in frames(&mut d, &f) {
                assert!(r.start < r.end && r.end <= f.len());
            }
        }
    }
}
