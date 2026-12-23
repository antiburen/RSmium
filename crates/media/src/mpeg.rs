//! MPEG audio (capa III) y AAC en ADTS sueltos, a trozos y sin contenedor: lo que Media Source
//! Extensions admite como `audio/mpeg` y `audio/aac`. Cada trama es una muestra; las etiquetas
//! ID3 y la trama de informacion (`Xing`, `Info`, `VBRI`) se saltan, como en Chrome, y lo que no
//! es una trama se descarta hasta la siguiente.
//!
//! Toda entrada es hostil: cada trama cabe en 8 KiB y lo que no se ha podido leer aun es como
//! mucho eso mas lo ultimo anadido.

use crate::adts;
use crate::mp3;

/// Formato del flujo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// MPEG-1/2/2.5 capa III.
    Mp3,
    /// AAC con cabeceras ADTS.
    Adts,
}

/// Lo que da [`Stream::next`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// Formato de las tramas que siguen (al empezar y cuando cambia). `config`: el
    /// `AudioSpecificConfig` de AAC; vacio en MP3.
    Format { rate: u32, channels: u32, config: Vec<u8> },
    /// Una trama: en MP3 entera (la cabecera va con ella), en AAC sin la cabecera ADTS.
    Frame { data: Vec<u8>, samples: u32 },
}

/// Analizador de un flujo que llega a trozos.
#[derive(Debug)]
pub struct Stream {
    kind: Kind,
    buf: Vec<u8>,
    at: usize,
    /// Bytes de una etiqueta que faltan por saltar.
    skip: usize,
    /// El ultimo formato dado: frecuencia, canales y `AudioSpecificConfig`.
    format: Option<(u32, u32, Vec<u8>)>,
    /// Se ha descartado algo: la siguiente cabecera solo vale si tras su trama hay otra.
    lost: bool,
}

/// Lo que dice una cabecera de trama.
struct Frame {
    len: usize,
    /// Bytes de la cabecera que no van con la muestra.
    header: usize,
    samples: u32,
    rate: u32,
    channels: u32,
    config: Vec<u8>,
}

impl Stream {
    pub fn new(kind: Kind) -> Stream {
        Stream { kind, buf: Vec::new(), at: 0, skip: 0, format: None, lost: false }
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Frecuencia del ultimo formato dado (0 antes del primero).
    pub fn rate(&self) -> u32 {
        self.format.as_ref().map_or(0, |f| f.0)
    }

    pub fn push(&mut self, data: &[u8]) {
        self.buf.drain(..self.at);
        self.at = 0;
        self.buf.extend_from_slice(data);
    }

    /// Tras dar todo lo que se podia (`next`), queda una trama a medias. Las etiquetas no son
    /// parte de ningun segmento: una a medias no cuenta.
    pub fn mid_frame(&self) -> bool {
        let rest = &self.buf[self.at..];
        let tag = |t: &[u8]| rest.starts_with(t) || t.starts_with(rest);
        !rest.is_empty() && !tag(b"ID3") && !(self.kind == Kind::Mp3 && tag(b"TAG"))
    }

    /// Olvida lo que estuviera a medias; el formato ya dado sigue valiendo.
    pub fn reset(&mut self) {
        self.buf.clear();
        (self.at, self.skip, self.lost) = (0, 0, false);
    }

    /// Bytes de la cabecera mas corta.
    fn header_min(&self) -> usize {
        match self.kind {
            Kind::Mp3 => 4,
            Kind::Adts => 7,
        }
    }

    /// La trama que empieza en `b`; `Err(())` si ahi no hay una cabecera valida.
    fn frame(&self, b: &[u8]) -> Result<Frame, ()> {
        match self.kind {
            Kind::Mp3 => {
                let h = mp3::header(b).filter(|h| h.layer == 3).ok_or(())?;
                Ok(Frame { len: h.len, header: 0, samples: h.samples, rate: h.sample_rate, channels: h.channels, config: Vec::new() })
            }
            Kind::Adts => {
                // Con `channel_configuration` 0 los canales van dentro de la trama, y varios
                // bloques por trama no se pueden separar sin decodificarlos: no se admiten.
                let h = adts::Header::parse(b).filter(|h| h.channels != 0 && h.blocks == 1).ok_or(())?;
                let channels = if h.channels == 7 { 8 } else { u32::from(h.channels) };
                Ok(Frame { len: h.len, header: h.header_len, samples: 1024, rate: h.rate(), channels, config: h.config().to_vec() })
            }
        }
    }

    /// Descarta hasta el siguiente byte que puede empezar algo.
    fn resync(&mut self) {
        let rest = &self.buf[self.at..];
        let next = rest.iter().skip(1).position(|&b| b == 0xFF || b == b'I').map_or(rest.len(), |i| i + 1);
        self.at += next;
        self.lost = true;
    }

    /// La siguiente trama o cambio de formato; `None` si faltan bytes.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Item> {
        loop {
            let skipped = self.skip.min(self.buf.len() - self.at);
            self.at += skipped;
            self.skip -= skipped;
            let rest = &self.buf[self.at..];
            if self.skip > 0 || rest.is_empty() {
                return None;
            }
            // Etiquetas ID3v2 (delante o en medio) e ID3v1 (al final de un archivo MP3).
            if rest.starts_with(b"ID3") || b"ID3".starts_with(rest) {
                if rest.len() < 10 {
                    return None;
                }
                match adts::id3_len(rest) {
                    0 => self.resync(),
                    n => self.skip = n,
                }
                continue;
            }
            if self.kind == Kind::Mp3 && rest.starts_with(b"TAG") {
                self.skip = 128;
                continue;
            }
            if rest.len() < self.header_min() {
                return None;
            }
            let Ok(f) = self.frame(rest) else {
                self.resync();
                continue;
            };
            if rest.len() < f.len {
                return None;
            }
            if self.lost {
                let after = &rest[f.len..];
                if after.len() < self.header_min() {
                    return None;
                }
                if self.frame(after).is_err() {
                    self.resync();
                    continue;
                }
                self.lost = false;
            }
            if self.kind == Kind::Mp3 && mp3::is_info_frame(&rest[..f.len]) {
                self.at += f.len;
                continue;
            }
            let format = (f.rate, f.channels, f.config);
            if self.format.as_ref() != Some(&format) {
                self.format = Some(format.clone());
                let (rate, channels, config) = format;
                return Some(Item::Format { rate, channels, config });
            }
            let data = rest[f.header..f.len].to_vec();
            self.at += f.len;
            return Some(Item::Frame { data, samples: f.samples });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MPEG-1 capa III, 128 kb/s, 44,1 kHz, estereo: 417 bytes.
    fn mp3_frame(mark: u8) -> Vec<u8> {
        let mut f = vec![0xFF, 0xFB, 0x90, 0x00];
        f.resize(417, 0);
        f[416] = mark;
        f
    }

    /// AAC-LC estereo a 48 kHz con `n` bytes de datos.
    fn adts_frame(n: usize, mark: u8) -> Vec<u8> {
        let len = n + 7;
        let mut f = vec![0xFF, 0xF1, 0x4C, 0x80 | (len >> 11) as u8, (len >> 3) as u8, (len as u8) << 5 | 0x1F, 0xFC];
        f.resize(len, mark);
        f
    }

    /// Formatos dados: frecuencia, canales y `AudioSpecificConfig`.
    type Formats = Vec<(u32, u32, Vec<u8>)>;

    /// Todo lo que sale dando `data` en trozos de `step`: (formatos, ultimo byte de cada trama).
    fn run(kind: Kind, data: &[u8], step: usize) -> (Formats, Vec<u8>) {
        let mut s = Stream::new(kind);
        let (mut formats, mut marks) = (Vec::new(), Vec::new());
        for chunk in data.chunks(step) {
            s.push(chunk);
            while let Some(i) = s.next() {
                match i {
                    Item::Format { rate, channels, config } => formats.push((rate, channels, config)),
                    Item::Frame { data, .. } => marks.push(data[data.len() - 1]),
                }
            }
        }
        (formats, marks)
    }

    #[test]
    fn only_a_frame_left_halfway_counts_as_mid_segment() {
        let tag = [&b"ID3\x04\x00\x00\x00\x00\x00\x0a"[..], &[0; 10]].concat();
        for (data, halfway) in [
            (&mp3_frame(1)[..], false),
            (&mp3_frame(1)[..2], true),
            (&mp3_frame(1)[..100], true),
            (&tag[..2], false),
            (&tag[..15], false),
            (&tag[..], false),
            (&b"TA"[..], false),
        ] {
            let mut s = Stream::new(Kind::Mp3);
            s.push(data);
            while s.next().is_some() {}
            assert_eq!(s.mid_frame(), halfway, "{data:?}");
        }
    }

    #[test]
    fn mp3_frames_in_any_pieces_without_tags_or_the_info_frame() {
        let mut info = mp3_frame(0);
        info[36..40].copy_from_slice(b"Info");
        let id3 = [&b"ID3\x04\x00\x00\x00\x00\x00\x05"[..], &[0xFF; 5]].concat();
        let tag = [&b"TAG"[..], &[0; 125]].concat();
        // Basura en medio, con un falso principio de trama.
        let junk = [0, 1, 0xFF, 0xFB, 0x90, 0x00, 2, 3];
        let data = [&id3[..], &info, &mp3_frame(1), &mp3_frame(2), &tag, &id3, &info, &mp3_frame(3), &junk, &mp3_frame(4), &mp3_frame(5)].concat();
        for step in [1, 3, 100, 417, data.len()] {
            let (formats, marks) = run(Kind::Mp3, &data, step);
            assert_eq!(formats, [(44_100, 2, Vec::new())], "{step}");
            assert_eq!(marks, [1, 2, 3, 4, 5], "{step}");
        }
    }

    #[test]
    fn adts_frames_without_their_headers() {
        let data = [adts_frame(5, 1), adts_frame(9, 2), vec![0x12; 20], adts_frame(3, 3), adts_frame(4, 4)].concat();
        for step in [1, 7, data.len()] {
            let (formats, marks) = run(Kind::Adts, &data, step);
            assert_eq!(formats, [(48_000, 2, vec![0x11, 0x90])], "{step}");
            assert_eq!(marks, [1, 2, 3, 4], "{step}");
        }
        let mut s = Stream::new(Kind::Adts);
        s.push(&adts_frame(5, 9));
        assert!(matches!(s.next(), Some(Item::Format { .. })));
        assert_eq!(s.next(), Some(Item::Frame { data: vec![9; 5], samples: 1024 }));
    }

    #[test]
    fn hostile_input_ends_without_panic() {
        let good = [b"ID3\x04\x00\x00\x00\x00\x00\x02ab".to_vec(), mp3_frame(1), adts_frame(30, 2), mp3_frame(3)].concat();
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for round in 0..2000 {
            let mut d = good.clone();
            for _ in 0..1 + round % 16 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let i = (x as usize) % d.len();
                d[i] = (x >> 32) as u8;
            }
            for kind in [Kind::Mp3, Kind::Adts] {
                run(kind, &d, 1 + round % 97);
            }
        }
        // Una etiqueta que dice medir mucho solo se salta segun llega.
        let (formats, _) = run(Kind::Mp3, &[&b"ID3\x04\x00\x00\x7F\x7F\x7F\x7F"[..], &mp3_frame(1)].concat(), 50);
        assert!(formats.is_empty());
    }
}
