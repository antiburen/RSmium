//! ADTS (`.aac`): tramas de AAC, cada una con su cabecera (ISO/IEC 14496-3, 1.A.2.2), quiza tras
//! una etiqueta ID3v2. Una cabecera que no vale se salta buscando la siguiente, por pasos acotados.
use std::ops::Range;

/// Frecuencias de `sampling_frequency_index` (las 13 que hay; el resto no vale).
pub const RATES: [u32; 13] = [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350];
/// Bytes que se buscan como mucho en un paso al resincronizar.
pub const MAX_RESYNC_STEP: usize = 64 << 10;

/// Cabecera de una trama.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// Tipo de objeto de audio (`profile + 1`: 2 es AAC-LC).
    pub object: u8,
    pub rate_index: u8,
    /// `channel_configuration` (0: la dice un PCE dentro de la trama).
    pub channels: u8,
    /// Bytes de la trama con la cabecera, y de la cabecera (7, o 9 con CRC).
    pub len: usize,
    pub header_len: usize,
    /// Bloques de datos de la trama (`number_of_raw_data_blocks_in_frame + 1`).
    pub blocks: u8,
}

impl Header {
    /// La cabecera al principio de `b`, si vale.
    pub fn parse(b: &[u8]) -> Option<Header> {
        let h = b.get(..7)?;
        // Sincronia, capa 0.
        if h[0] != 0xFF || h[1] & 0xF6 != 0xF0 {
            return None;
        }
        let protected = h[1] & 1 == 0;
        let object = (h[2] >> 6) + 1;
        let rate_index = (h[2] >> 2) & 15;
        if usize::from(rate_index) >= RATES.len() {
            return None;
        }
        let channels = ((h[2] & 1) << 2) | (h[3] >> 6);
        let len = (usize::from(h[3] & 3) << 11) | (usize::from(h[4]) << 3) | usize::from(h[5] >> 5);
        let header_len = if protected { 9 } else { 7 };
        if len < header_len {
            return None;
        }
        Some(Header { object, rate_index, channels, len, header_len, blocks: (h[6] & 3) + 1 })
    }

    pub fn rate(&self) -> u32 {
        RATES[usize::from(self.rate_index)]
    }

    /// `AudioSpecificConfig` equivalente (tipo, frecuencia y canales).
    pub fn config(&self) -> [u8; 2] {
        [(self.object << 3) | (self.rate_index >> 1), ((self.rate_index & 1) << 7) | (self.channels << 3)]
    }
}

/// Lo que da [`Demuxer::next`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Una trama: sus datos (sin la cabecera ni el CRC) y su cabecera.
    Frame(Range<usize>, Header),
    /// Se busco la siguiente cabecera sin encontrarla aun.
    Progress,
    End,
}

/// Bytes de una etiqueta ID3v2 al principio de `b` (0 si no hay).
pub(crate) fn id3_len(b: &[u8]) -> usize {
    match b.get(..10) {
        Some(h) if h.starts_with(b"ID3") && h[6..10].iter().all(|&x| x < 0x80) => {
            let size = h[6..10].iter().fold(0usize, |a, &x| (a << 7) | usize::from(x));
            10 + size + if h[5] & 0x10 != 0 { 10 } else { 0 }
        }
        _ => 0,
    }
}

/// Las tramas de un archivo ADTS.
#[derive(Debug)]
pub struct Demuxer {
    /// La primera cabecera (la que dice el formato).
    pub first: Header,
    pos: usize,
}

impl Demuxer {
    /// Un archivo que empieza (tras ID3v2) por dos tramas seguidas con el mismo formato.
    pub fn open(b: &[u8]) -> Option<Demuxer> {
        let pos = id3_len(b);
        let first = Header::parse(b.get(pos..)?)?;
        let next = pos.checked_add(first.len)?;
        // Una sola trama vale si llega justo al final.
        if next < b.len() {
            let second = Header::parse(&b[next..])?;
            if (second.object, second.rate_index, second.channels) != (first.object, first.rate_index, first.channels) {
                return None;
            }
        } else if next > b.len() {
            return None;
        }
        Some(Demuxer { first, pos })
    }

    /// Siguiente trama de `b` (el mismo archivo).
    pub fn next(&mut self, b: &[u8]) -> Event {
        let rest = b.get(self.pos..).unwrap_or_default();
        if rest.is_empty() {
            return Event::End;
        }
        if let Some(h) = Header::parse(rest).filter(|h| h.len <= rest.len()) {
            let at = self.pos;
            self.pos += h.len;
            return Event::Frame(at + h.header_len..at + h.len, h);
        }
        if rest.len() < 7 || Header::parse(rest).is_some() {
            // Una trama cortada al final.
            self.pos = b.len();
            return Event::End;
        }
        // Basura: la siguiente cabecera del mismo formato.
        let limit = rest.len().min(MAX_RESYNC_STEP);
        let same = |h: &Header| (h.object, h.rate_index, h.channels) == (self.first.object, self.first.rate_index, self.first.channels);
        match (1..limit).find(|&i| Header::parse(&rest[i..]).is_some_and(|h| same(&h))) {
            Some(i) => self.pos += i,
            None => self.pos += limit,
        }
        Event::Progress
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(object: u8, rate_index: u8, channels: u8, payload: &[u8], crc: bool) -> Vec<u8> {
        let len = payload.len() + if crc { 9 } else { 7 };
        let mut h = vec![
            0xFF,
            0xF0 | u8::from(!crc),
            ((object - 1) << 6) | (rate_index << 2) | (channels >> 2),
            ((channels & 3) << 6) | ((len >> 11) as u8 & 3),
            (len >> 3) as u8,
            ((len as u8 & 7) << 5) | 0x1F,
            0xFC,
        ];
        if crc {
            h.extend([0xAB, 0xCD]);
        }
        h.extend(payload);
        h
    }

    #[test]
    fn frames_come_out_with_their_payload() {
        let a = frame(2, 4, 2, &[1, 2, 3], false);
        let b = frame(2, 4, 2, &[4, 5], true);
        let h = Header::parse(&a).unwrap();
        assert_eq!((h.object, h.rate(), h.channels, h.len, h.header_len, h.blocks), (2, 44_100, 2, 10, 7, 1));
        // AAC-LC, 44,1 kHz, estereo: 0x12 0x10.
        assert_eq!(h.config(), [0x12, 0x10]);
        let mut f = b"ID3\x04\x00\x00\x00\x00\x00\x02xy".to_vec();
        f.extend(&a);
        f.extend(&b);
        let mut d = Demuxer::open(&f).unwrap();
        let mut got = Vec::new();
        loop {
            match d.next(&f) {
                Event::Frame(r, _) => got.push(f[r].to_vec()),
                Event::Progress => {}
                Event::End => break,
            }
        }
        assert_eq!(got, [vec![1, 2, 3], vec![4, 5]]);
    }

    #[test]
    fn junk_is_skipped_and_cut_frames_end() {
        let a = frame(2, 3, 1, &[9; 20], false);
        let mut f = [a.clone(), a.clone()].concat();
        f.extend([0x55; 100_000]);
        f.extend(&a);
        f.extend(&a[..12]);
        let mut d = Demuxer::open(&f).unwrap();
        let (mut frames, mut progress) = (0, 0);
        loop {
            match d.next(&f) {
                Event::Frame(r, h) => {
                    assert_eq!((r.len(), h.rate()), (20, 48_000));
                    frames += 1;
                }
                Event::Progress => progress += 1,
                Event::End => break,
            }
        }
        assert_eq!((frames, progress), (3, 2));
        // Sin dos tramas seguidas iguales no es ADTS.
        assert!(Demuxer::open(&[a.clone(), frame(2, 4, 1, &[0; 3], false)].concat()).is_none());
        assert!(Demuxer::open(&[0xFF, 0xF1, 0x50]).is_none());
        assert!(Demuxer::open(&a).is_some());
    }
}
