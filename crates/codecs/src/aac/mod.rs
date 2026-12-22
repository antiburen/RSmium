//! Decodificador AAC-LC (ISO/IEC 14496-3, subparte 4), escrito desde la norma.
//!
//! Recibe `raw_data_block` enteros (los separan `rsm_media::mp4` o `rsm_media::adts`) y la
//! configuracion de [`Config`]. Guarda entre tramas el solapamiento y la forma de ventana de cada
//! canal. Tramas de 1024 muestras; mono a 7.1 (`channelConfiguration` 1 a 7 o
//! `program_config_element`); todas las secuencias y formas de ventana, pulsos, TNS, M/S,
//! estereo de intensidad y PNS; elementos SCE, CPE, LFE, DSE, PCE y FIL.
//!
//! No se admiten: HE-AAC (SBR y PS, que se detectan y dan [`Error::HighEfficiency`], nunca se
//! reproduce solo su mitad grave), canales de acoplamiento (CCE), tramas de 960 ni otros perfiles.
//!
//! Toda entrada es hostil: cada trama se lee entera antes de tocar el estado, las lecturas pasado
//! el final se comprueban, el trabajo es lineal en la trama mas un coste fijo por canal y toda la
//! memoria se reserva por el numero de canales (8 como mucho).

mod config;
mod filterbank;
mod huffman;
mod ics;
mod tables;
mod tools;

#[cfg(test)]
mod synthetic;
#[cfg(test)]
mod tests;

use crate::mp3::bits::Bits;
pub use config::{Config, RATES};
use config::{Kind, Layout};
use ics::{Ics, Info, MAX_BANDS};
use tools::{Noise, Seeds};

/// Muestras por canal de una trama.
pub const FRAME: usize = 1024;
/// Canales de salida como mucho (7.1).
pub const MAX_CHANNELS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// La trama o la configuracion no son validas.
    Invalid,
    /// Valida o no, usa algo que no se admite.
    Unsupported,
    /// HE-AAC (SBR o PS): la tiene que decodificar otro, o sonaria sin los agudos.
    HighEfficiency,
}

/// Lo que se guarda de un canal de salida.
struct Channel {
    ics: Ics,
    quant: [i16; FRAME],
    spec: [f32; FRAME],
    overlap: [f32; FRAME],
    out: [f32; FRAME],
    /// Forma de ventana del bloque anterior.
    shape: u8,
    /// Si la trama de ahora lo ha llenado.
    filled: bool,
}

impl Channel {
    fn new() -> Box<Channel> {
        Box::new(Channel { ics: Ics::default(), quant: [0; FRAME], spec: [0.0; FRAME], overlap: [0.0; FRAME], out: [0.0; FRAME], shape: 0, filled: false })
    }
}

/// Estereo de un par con ventana comun.
#[derive(Clone, Copy)]
struct Stereo {
    /// `ms_mask_present` (0, 1 o 2) y `ms_used` por banda.
    present: u32,
    used: [bool; MAX_BANDS],
}

/// Un elemento leido de la trama.
#[derive(Clone, Copy)]
struct Element {
    /// Canales de salida (el segundo, solo en pares).
    out: [u8; 2],
    pair: bool,
    stereo: Stereo,
}

pub struct Decoder {
    config: Config,
    channels: Vec<Box<Channel>>,
    noise: Noise,
    /// Muestras por canal de lo ultimo decodificado.
    samples: usize,
}

impl Decoder {
    pub fn new(config: Config) -> Decoder {
        filterbank::prepare();
        tools::prepare();
        let n = config.channels().unwrap_or(0);
        Decoder { config, channels: (0..n).map(|_| Channel::new()).collect(), noise: Noise::default(), samples: 0 }
    }

    /// Memoria de un decodificador de `channels` canales (las tablas comunes aparte).
    pub fn bytes_for(channels: usize) -> usize {
        std::mem::size_of::<Decoder>() + channels.min(MAX_CHANNELS) * (std::mem::size_of::<Channel>() + 64)
    }

    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate()
    }

    /// Si la configuracion no dice la disposicion, la toma del `program_config_element` con el
    /// que empieza `block`, para saber los canales antes de decodificar.
    pub fn learn_layout(&mut self, block: &[u8]) -> Result<(), Error> {
        let mut r = Bits::new(block);
        if self.config.layout.is_none() && r.read(3) == 5 {
            let layout = config::program_config(&mut r);
            if r.pos() > block.len() * 8 {
                return Err(Error::Invalid);
            }
            self.adopt(layout.ok_or(Error::Unsupported)?);
        }
        Ok(())
    }

    /// Canales de salida; 0 mientras no se haya visto la disposicion.
    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// Muestras por canal de la ultima trama (0 o [`FRAME`]).
    pub fn samples(&self) -> usize {
        self.samples
    }

    /// Las muestras del canal `c` de la ultima trama, en el orden de WAV.
    pub fn channel(&self, c: usize) -> &[f32] {
        self.channels.get(c).map_or(&[], |ch| &ch.out[..self.samples])
    }

    /// Decodifica un `raw_data_block` y devuelve los bytes que ocupa. Las muestras quedan en
    /// [`Self::channel`]. Con un error no cambia el solapamiento.
    pub fn decode(&mut self, block: &[u8]) -> Result<usize, Error> {
        self.samples = 0;
        let mut elements = [None; MAX_CHANNELS];
        let (count, used) = self.parse(block, &mut elements)?;
        if count == 0 {
            return Ok(used);
        }
        for e in elements.iter().take(count).flatten() {
            self.reconstruct(e);
        }
        self.finish();
        Ok(used)
    }

    /// El banco de filtros de cada canal; los que la trama no trae van en silencio.
    fn finish(&mut self) {
        for ch in &mut self.channels {
            let (sequence, shape) = if ch.filled {
                (ch.ics.info.sequence, ch.ics.info.shape)
            } else {
                ch.spec.fill(0.0);
                (ics::ONLY_LONG, ch.shape)
            };
            filterbank::synthesize(&ch.spec, sequence, shape, ch.shape, &mut ch.overlap, &mut ch.out);
            ch.shape = shape;
            ch.filled = false;
            // Con una entrada hostil TNS puede desbordar: nada no finito sale ni se queda.
            for v in ch.out.iter_mut().chain(ch.overlap.iter_mut()) {
                if !v.is_finite() {
                    *v = 0.0;
                }
            }
        }
        self.samples = if self.channels.is_empty() { 0 } else { FRAME };
    }

    /// Lee la trama entera sin tocar el solapamiento: cuantos elementos con canales hay y los
    /// bytes que ocupa.
    fn parse(&mut self, block: &[u8], elements: &mut [Option<Element>; MAX_CHANNELS]) -> Result<(usize, usize), Error> {
        let bits = block.len().checked_mul(8).ok_or(Error::Invalid)?;
        let mut r = Bits::new(block);
        let mut count = 0;
        // Ranuras de la disposicion ya usadas, una por bit.
        let mut taken = 0u16;
        for ch in &mut self.channels {
            ch.filled = false;
        }
        loop {
            if r.pos() + 3 > bits {
                return Err(Error::Invalid);
            }
            let id = r.read(3);
            match id {
                // SCE, CPE y LFE.
                0 | 1 | 3 => {
                    let kind = match id {
                        0 => Kind::Single,
                        1 => Kind::Pair,
                        _ => Kind::Lfe,
                    };
                    let tag = r.read(4) as u8;
                    let out = self.slot(kind, tag, &mut taken)?;
                    let element = self.element(&mut r, bits, kind, out)?;
                    // Cada elemento usa una ranura distinta y no hay mas ranuras que canales.
                    *elements.get_mut(count).ok_or(Error::Invalid)? = Some(element);
                    count += 1;
                }
                // Canal de acoplamiento.
                2 => return Err(Error::Unsupported),
                // Flujo de datos auxiliares.
                4 => {
                    r.skip(4);
                    let align = r.bit() != 0;
                    let mut n = r.read(8);
                    if n == 255 {
                        n += r.read(8);
                    }
                    if align {
                        r.skip((8 - (r.pos() & 7) as u32) & 7);
                    }
                    r.skip(8 * n);
                }
                5 => {
                    let layout = config::program_config(&mut r);
                    if r.pos() > bits {
                        return Err(Error::Invalid);
                    }
                    // Con la disposicion ya sabida, otro PCE no la cambia.
                    if self.config.layout.is_none() {
                        self.adopt(layout.ok_or(Error::Unsupported)?);
                    }
                }
                // Relleno, donde va SBR.
                6 => {
                    let mut n = r.read(4);
                    if n == 15 {
                        // `esc_count - 1` mas: con `esc_count` 0 son 14.
                        n = n + r.read(8) - 1;
                    }
                    let end = r.pos() + 8 * n as usize;
                    if fill_has_sbr(r.clone(), end) {
                        return Err(Error::HighEfficiency);
                    }
                    r.set_pos(end);
                }
                // END.
                _ => break,
            }
            if r.pos() > bits {
                return Err(Error::Invalid);
            }
        }
        Ok((count, r.pos().div_ceil(8)))
    }

    /// La disposicion del flujo, la primera que se ve.
    fn adopt(&mut self, layout: Layout) {
        self.channels = (0..layout.channels).map(|_| Channel::new()).collect();
        self.config.layout = Some(layout);
    }

    /// Canales de salida del elemento `kind` con etiqueta `tag`.
    fn slot(&self, kind: Kind, tag: u8, taken: &mut u16) -> Result<[u8; 2], Error> {
        let layout = self.config.layout.as_ref().ok_or(Error::Invalid)?;
        let free = |i: usize| *taken & (1 << i) == 0;
        let at = layout.slots.iter().enumerate().position(|(i, s)| s.kind == kind && free(i) && (!layout.tagged || s.tag == tag)).ok_or(Error::Invalid)?;
        *taken |= 1 << at;
        Ok(layout.slots[at].out)
    }

    /// El resto de un SCE, LFE o CPE tras su etiqueta.
    fn element(&mut self, r: &mut Bits, bits: usize, kind: Kind, out: [u8; 2]) -> Result<Element, Error> {
        let rate_index = self.config.rate_index;
        let pair = kind == Kind::Pair;
        let mut stereo = Stereo { present: 0, used: [false; MAX_BANDS] };
        let mut common = None;
        if pair && r.bit() != 0 {
            let info = Info::parse(r, rate_index)?;
            stereo.present = r.read(2);
            match stereo.present {
                0 => {}
                1 => {
                    for u in &mut stereo.used[..info.groups * info.max_sfb] {
                        *u = r.bit() != 0;
                    }
                }
                2 => stereo.used = [true; MAX_BANDS],
                _ => return Err(Error::Invalid),
            }
            common = Some(info);
        }
        for &c in &out[..if pair { 2 } else { 1 }] {
            let ch = self.channels.get_mut(usize::from(c)).ok_or(Error::Invalid)?;
            ch.ics.parse(r, bits, common, rate_index, &mut ch.quant)?;
            ch.filled = true;
        }
        Ok(Element { out, pair, stereo })
    }

    /// Del elemento leido al espectro de sus canales.
    fn reconstruct(&mut self, e: &Element) {
        let rate_index = self.config.rate_index;
        let mut seeds: Seeds = [0; MAX_BANDS];
        if !e.pair {
            if let Some(ch) = self.channels.get_mut(usize::from(e.out[0])) {
                tools::dequantize(&ch.ics, rate_index, &ch.quant, &mut ch.spec, &mut self.noise, &mut seeds, None);
                tools::tns(&ch.ics, rate_index, &mut ch.spec);
            }
            return;
        }
        let Ok([a, b]) = self.channels.get_disjoint_mut([usize::from(e.out[0]), usize::from(e.out[1])]) else { return };
        tools::dequantize(&a.ics, rate_index, &a.quant, &mut a.spec, &mut self.noise, &mut seeds, None);
        // El ruido va igual en los dos canales en las bandas marcadas donde ambos son de ruido.
        let mut same = [false; MAX_BANDS];
        if e.stereo.present != 0 {
            for (i, s) in same.iter_mut().enumerate() {
                *s = e.stereo.used[i] && a.ics.book[i] == ics::NOISE_HCB;
            }
        }
        tools::dequantize(&b.ics, rate_index, &b.quant, &mut b.spec, &mut self.noise, &mut seeds, Some(&same));
        if e.stereo.present != 0 {
            tools::mid_side(&a.ics, &b.ics, &e.stereo.used, rate_index, &mut a.spec, &mut b.spec);
        }
        // La norma solo invierte con `ms_mask_present` 1; Chrome (FFmpeg), tambien con 2 (todas).
        let invert = (e.stereo.present != 0).then_some(&e.stereo.used);
        tools::intensity(&b.ics, invert, rate_index, &a.spec, &mut b.spec);
        tools::tns(&a.ics, rate_index, &mut a.spec);
        tools::tns(&b.ics, rate_index, &mut b.spec);
    }
}

/// Si entre los `extension_payload` de un relleno, que acaba en el bit `end`, va SBR: puede ir
/// detras de otros, los que dicen lo que ocupan.
fn fill_has_sbr(mut r: Bits, end: usize) -> bool {
    while r.pos() < end {
        match r.read(4) {
            // `EXT_SBR_DATA` y `EXT_SBR_DATA_CRC`.
            13 | 14 => return true,
            // `EXT_DYNAMIC_RANGE`.
            11 => skip_dynamic_range(&mut r, end),
            // `EXT_DATA_ELEMENT` con datos auxiliares (`ANC_DATA`).
            2 if r.read(4) == 0 => {
                let mut len = 0;
                loop {
                    let part = r.read(8);
                    len += part;
                    if part != 255 || r.pos() >= end {
                        break;
                    }
                }
                r.skip(8 * len);
            }
            // Los demas ocupan lo que quede.
            _ => break,
        }
    }
    false
}

/// `dynamic_range_info`, sin usarlo: solo para saber donde acaba.
fn skip_dynamic_range(r: &mut Bits, end: usize) {
    // `pce_tag_present`: etiqueta y reservados.
    if r.bit() != 0 {
        r.skip(8);
    }
    // `excluded_chns_present`: grupos de 7 canales, cada uno con un bit que dice si hay mas.
    if r.bit() != 0 {
        r.skip(7);
        while r.bit() != 0 && r.pos() < end {
            r.skip(7);
        }
    }
    // `drc_bands_present`: cuantas bandas de mas, la interpolacion y donde acaba cada una.
    let mut bands = 1;
    if r.bit() != 0 {
        bands += r.read(4);
        r.skip(4 + 8 * bands);
    }
    // `prog_ref_level_present`.
    if r.bit() != 0 {
        r.skip(8);
    }
    // Signo y ganancia de cada banda.
    r.skip(8 * bands);
}
