//! MP3 (y MPEG audio capas I y II): formato y duracion de un archivo, sin decodificar.
//!
//! Lo decodifica Windows; esto solo lee lo que hace falta para conocer el medio: salta la
//! etiqueta ID3v2 del principio (sin pasar de lo que hay), encuentra la primera trama (y exige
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
struct Header {
    /// 1 (MPEG-1), 2 (MPEG-2) o 25 (MPEG-2.5).
    version: u8,
    layer: u8,
    sample_rate: u32,
    channels: u32,
    /// Bytes de la trama, con la propia cabecera.
    len: usize,
    samples: u32,
}

const RATES: [u32; 3] = [44_100, 48_000, 32_000];
const V1_L1: [u32; 14] = [32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448];
const V1_L2: [u32; 14] = [32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];
const V1_L3: [u32; 14] = [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
const V2_L1: [u32; 14] = [32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256];
const V2_L23: [u32; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

fn header(b: &[u8]) -> Option<Header> {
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

/// Tramas que declara la cabecera Xing/Info o VBRI de la primera trama, si la tiene.
fn declared_frames(frame: &[u8], h: &Header) -> Option<u32> {
    let side = match (h.version, h.channels) {
        (1, 1) => 17,
        (1, _) => 32,
        (_, 1) => 9,
        _ => 17,
    };
    let at = 4 + side;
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
}
