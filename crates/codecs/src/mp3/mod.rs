//! Decodificador MPEG audio capa III (MP3: MPEG-1, MPEG-2 y MPEG-2.5), escrito desde ISO/IEC
//! 11172-3 y 13818-3.
//!
//! Recibe tramas enteras (las separa `rsm_media::mp3::Demuxer`) y guarda el deposito de bits
//! (`main_data_begin`) entre ellas. Toda entrada es hostil: las longitudes de la informacion
//! lateral se comprueban contra lo que hay, la lectura de bits nunca pasa del final y el deposito
//! tiene tope.

mod bits;
mod huffman;
mod layer3;
mod synth;
mod tables;

use bits::Bits;
use layer3::{Layout, Scalefactors};
use synth::Synth;

/// Muestras por canal de un granulo.
pub const GRANULE: usize = 576;
/// Muestras por canal de una trama como mucho (MPEG-1: dos granulos).
pub const MAX_FRAME_SAMPLES: usize = 2 * GRANULE;
/// Bytes del deposito que puede pedir una trama (`main_data_begin` tiene 9 bits).
const MAX_MAIN_DATA_BEGIN: usize = 511;
/// Bytes de datos principales de una trama como mucho (capa III a 320 kb/s y 32 kHz con relleno,
/// o el formato libre que no se admite): de sobra.
const MAX_MAIN_DATA: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No es una trama de capa III valida.
    InvalidFrame,
    /// Pide datos del deposito que no estan (tras un salto o al empezar a mitad de flujo).
    MissingReservoir,
    /// `pcm` no tiene sitio para la trama.
    BufferTooSmall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    Mpeg1,
    Mpeg2,
    Mpeg25,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Stereo,
    JointStereo,
    DualChannel,
    Mono,
}

/// Cabecera de una trama de capa III.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub version: Version,
    /// Lleva CRC de 16 bits tras la cabecera.
    pub crc: bool,
    pub bitrate_kbps: u32,
    /// Indice de la frecuencia (0..9: 44,1/48/32 kHz de MPEG-1, luego MPEG-2 y MPEG-2.5).
    pub rate_index: usize,
    pub sample_rate: u32,
    pub mode: Mode,
    /// `mode_extension`: bit 1 estereo intensidad, bit 2 estereo medio/lado (solo estereo conjunto).
    pub mode_ext: u8,
    /// Bytes de la trama, con la cabecera.
    pub len: usize,
}

const RATES: [u32; 9] = [44_100, 48_000, 32_000, 22_050, 24_000, 16_000, 11_025, 12_000, 8_000];
const KBPS_V1: [u32; 14] = [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
const KBPS_V2: [u32; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

impl Header {
    /// La cabecera de los 4 primeros bytes de `b`, si es de capa III con tasa conocida.
    pub fn parse(b: &[u8]) -> Option<Header> {
        let h = u32::from_be_bytes(b.get(..4)?.try_into().ok()?);
        if h >> 21 != 0x7FF || (h >> 17) & 3 != 1 {
            return None;
        }
        let version = match (h >> 19) & 3 {
            0 => Version::Mpeg25,
            2 => Version::Mpeg2,
            3 => Version::Mpeg1,
            _ => return None,
        };
        let bi = ((h >> 12) & 0xF) as usize;
        let ri = ((h >> 10) & 3) as usize;
        if bi == 0 || bi == 15 || ri == 3 {
            return None;
        }
        let rate_index = ri
            + match version {
                Version::Mpeg1 => 0,
                Version::Mpeg2 => 3,
                Version::Mpeg25 => 6,
            };
        let sample_rate = RATES[rate_index];
        let bitrate_kbps = if version == Version::Mpeg1 { KBPS_V1[bi - 1] } else { KBPS_V2[bi - 1] };
        let per_frame = if version == Version::Mpeg1 { 144 } else { 72 };
        let len = (per_frame * bitrate_kbps * 1000 / sample_rate + ((h >> 9) & 1)) as usize;
        let mode = match (h >> 6) & 3 {
            0 => Mode::Stereo,
            1 => Mode::JointStereo,
            2 => Mode::DualChannel,
            _ => Mode::Mono,
        };
        Some(Header { version, crc: (h >> 16) & 1 == 0, bitrate_kbps, rate_index, sample_rate, mode, mode_ext: ((h >> 4) & 3) as u8, len })
    }

    pub fn channels(&self) -> usize {
        if self.mode == Mode::Mono { 1 } else { 2 }
    }

    pub fn granules(&self) -> usize {
        if self.version == Version::Mpeg1 { 2 } else { 1 }
    }

    /// Muestras por canal de la trama.
    pub fn samples(&self) -> usize {
        self.granules() * GRANULE
    }

    /// Bytes de informacion lateral.
    pub fn side_len(&self) -> usize {
        match (self.version, self.channels()) {
            (Version::Mpeg1, 1) => 17,
            (Version::Mpeg1, _) => 32,
            (_, 1) => 9,
            _ => 17,
        }
    }
}

/// Informacion de un granulo y un canal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Granule {
    pub part2_3_length: u32,
    pub big_values: u32,
    pub global_gain: u32,
    pub scalefac_compress: u32,
    /// 0 normal, 1 inicio, 2 corto, 3 final.
    pub block_type: u8,
    pub mixed_block: bool,
    pub table_select: [u8; 3],
    pub subblock_gain: [u8; 3],
    pub region0_count: u32,
    pub region1_count: u32,
    pub preflag: bool,
    pub scalefac_scale: bool,
    pub count1table_select: bool,
}

/// Informacion lateral de una trama.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SideInfo {
    pub main_data_begin: usize,
    /// Reutilizar los factores de escala del granulo 0 por grupos de bandas (MPEG-1).
    pub scfsi: [[bool; 4]; 2],
    pub granules: [[Granule; 2]; 2],
}

impl SideInfo {
    /// Lee la informacion lateral (tras la cabecera y el CRC). Comprueba lo que se puede sin el
    /// resto de la trama: `big_values`, tipos de bloque y tablas.
    pub fn parse(h: &Header, b: &[u8]) -> Result<SideInfo, Error> {
        if b.len() < h.side_len() {
            return Err(Error::InvalidFrame);
        }
        let mut r = Bits::new(&b[..h.side_len()]);
        let ch = h.channels();
        let v1 = h.version == Version::Mpeg1;
        let mut s = SideInfo { main_data_begin: r.read(if v1 { 9 } else { 8 }) as usize, ..SideInfo::default() };
        r.read(match (v1, ch) {
            (true, 1) => 5,
            (true, _) => 3,
            (false, 1) => 1,
            (false, _) => 2,
        });
        if v1 {
            for c in &mut s.scfsi[..ch] {
                for band in c.iter_mut() {
                    *band = r.bit() == 1;
                }
            }
        }
        for gr in &mut s.granules[..h.granules()] {
            for g in &mut gr[..ch] {
                g.part2_3_length = r.read(12);
                g.big_values = r.read(9);
                g.global_gain = r.read(8);
                g.scalefac_compress = r.read(if v1 { 4 } else { 9 });
                if r.bit() == 1 {
                    g.block_type = r.read(2) as u8;
                    g.mixed_block = r.bit() == 1;
                    for t in &mut g.table_select[..2] {
                        *t = r.read(5) as u8;
                    }
                    for sg in &mut g.subblock_gain {
                        *sg = r.read(3) as u8;
                    }
                    // Implicitas (seccion 2.4.2.7): la region 0 llega a la banda 8 (o 9 en
                    // bloques cortos, 36 muestras), y la 1 hasta el final.
                    g.region0_count = if g.block_type == 2 && !g.mixed_block { 8 } else { 7 };
                    g.region1_count = 20 - g.region0_count;
                    // El tipo 0 no puede ir con conmutacion de ventana.
                    if g.block_type == 0 {
                        return Err(Error::InvalidFrame);
                    }
                } else {
                    for t in &mut g.table_select {
                        *t = r.read(5) as u8;
                    }
                    g.region0_count = r.read(4);
                    g.region1_count = r.read(3);
                }
                if v1 {
                    g.preflag = r.bit() == 1;
                }
                g.scalefac_scale = r.bit() == 1;
                g.count1table_select = r.bit() == 1;
                // 576 lineas: como mucho 288 pares. Las tablas 4 y 14 no existen.
                if g.big_values > 288 || g.table_select.iter().any(|&t| t == 4 || t == 14) {
                    return Err(Error::InvalidFrame);
                }
            }
        }
        Ok(s)
    }
}

/// Deposito de bits: los datos principales de las tramas anteriores que puede pedir la siguiente.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reservoir {
    buf: Vec<u8>,
    /// Bytes del deposito que vienen de tramas seguidas (tras un salto no valen).
    valid: usize,
}

impl Reservoir {
    /// Olvida lo guardado (tras un salto en el flujo).
    pub(crate) fn clear(&mut self) {
        self.buf.clear();
        self.valid = 0;
    }

    /// Junta los `main_data_begin` bytes del final del deposito con los datos de esta trama en
    /// `out`, y guarda los de esta trama para las siguientes. `Err` si el deposito no tiene
    /// tantos (la trama no se puede decodificar, pero sus datos si se guardan).
    pub(crate) fn assemble(&mut self, main_data_begin: usize, main: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let main = &main[..main.len().min(MAX_MAIN_DATA)];
        out.clear();
        let ok = main_data_begin <= self.valid;
        if ok {
            out.extend_from_slice(&self.buf[self.buf.len() - main_data_begin..]);
            out.extend_from_slice(main);
        }
        self.buf.extend_from_slice(main);
        self.valid += main.len();
        // Solo hace falta lo que pueda pedir la trama siguiente.
        if self.buf.len() > MAX_MAIN_DATA_BEGIN {
            self.buf.drain(..self.buf.len() - MAX_MAIN_DATA_BEGIN);
        }
        self.valid = self.valid.min(self.buf.len());
        if ok { Ok(()) } else { Err(Error::MissingReservoir) }
    }
}

/// Decodificador de un flujo de capa III.
pub struct Decoder {
    reservoir: Reservoir,
    main: Vec<u8>,
    /// Lineas de frecuencia (y luego muestras de subbanda) del granulo en curso.
    xr: Box<[[f32; GRANULE]; 2]>,
    overlap: Box<[[f32; GRANULE]; 2]>,
    synth: [Synth; 2],
}

impl Default for Decoder {
    fn default() -> Self {
        Decoder::new()
    }
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder {
            reservoir: Reservoir::default(),
            main: Vec::with_capacity(MAX_MAIN_DATA_BEGIN + MAX_MAIN_DATA),
            xr: Box::new([[0.0; GRANULE]; 2]),
            overlap: Box::new([[0.0; GRANULE]; 2]),
            synth: [Synth::new(), Synth::new()],
        }
    }

    /// Olvida el deposito de bits (tras un salto en el flujo: lo que pidan las tramas siguientes
    /// de las anteriores ya no vale, y salen en silencio hasta que no lo pidan).
    pub fn forget_reservoir(&mut self) {
        self.reservoir.clear();
    }

    /// Olvida todo el estado (para empezar otro flujo).
    pub fn reset(&mut self) {
        self.reservoir.clear();
        *self.overlap = [[0.0; GRANULE]; 2];
        self.synth = [Synth::new(), Synth::new()];
    }

    /// Decodifica la trama entera del principio de `frame`: da las muestras por canal, y las
    /// deja entrelazadas en `pcm` (tantos canales como diga la cabecera), sin recortar a [-1, 1]
    /// (como Chrome). Si faltan datos del deposito (al empezar a mitad de flujo) los granulos
    /// salen en silencio, para no mover el tiempo.
    pub fn decode(&mut self, frame: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
        let h = Header::parse(frame).ok_or(Error::InvalidFrame)?;
        if frame.len() < h.len {
            return Err(Error::InvalidFrame);
        }
        let nch = h.channels();
        let samples = h.samples();
        if pcm.len() < samples * nch {
            return Err(Error::BufferTooSmall);
        }
        let side_at = 4 + if h.crc { 2 } else { 0 };
        let si = SideInfo::parse(&h, frame.get(side_at..h.len).ok_or(Error::InvalidFrame)?)?;
        let main_at = side_at + h.side_len();
        let main = frame.get(main_at..h.len).ok_or(Error::InvalidFrame)?;
        let mut data = std::mem::take(&mut self.main);
        let have = self.reservoir.assemble(si.main_data_begin, main, &mut data).is_ok();
        let mut r = Bits::new(&data);
        let xr = &mut *self.xr;
        let mut is = [0i32; GRANULE];
        let mut prev = [Scalefactors::default(); 2];
        let intensity = h.mode == Mode::JointStereo && h.mode_ext & 1 != 0;
        for gr in 0..h.granules() {
            let mut sf_right = Scalefactors::default();
            let layouts: [Layout; 2] = std::array::from_fn(|ch| Layout::new(h.rate_index, &si.granules[gr][ch]));
            for ch in 0..nch {
                let g = &si.granules[gr][ch];
                if !have {
                    xr[ch].fill(0.0);
                    continue;
                }
                let end = r.pos() + g.part2_3_length as usize;
                let sf = if h.version == Version::Mpeg1 {
                    layer3::scalefactors_v1(&mut r, g, &si.scfsi[ch], gr, &prev[ch])
                } else {
                    layer3::scalefactors_v2(&mut r, g, h.rate_index, intensity && ch == 1)
                };
                let n = layer3::huffman(&mut r, g, &layouts[ch], end, &mut is);
                layer3::requantize(g, &sf, &layouts[ch], &is, n, &mut xr[ch]);
                r.set_pos(end);
                prev[ch] = sf;
                sf_right = sf;
            }
            if nch == 2 && h.mode == Mode::JointStereo && have {
                layer3::stereo(&h, &sf_right, &layouts[1], xr);
            }
            for ch in 0..nch {
                let g = &si.granules[gr][ch];
                layer3::reorder(&layouts[ch], &mut xr[ch]);
                layer3::antialias(g, &mut xr[ch]);
                layer3::imdct(g, &mut xr[ch], &mut self.overlap[ch]);
                let base = gr * GRANULE * nch + ch;
                for t in 0..18 {
                    let s: [f32; 32] = std::array::from_fn(|sb| xr[ch][18 * sb + t]);
                    self.synth[ch].step(&s, &mut pcm[base + t * 32 * nch..], nch);
                }
            }
        }
        self.main = data;
        Ok(samples)
    }
}

#[cfg(test)]
pub(crate) mod synthetic;
#[cfg(test)]
mod tests;
