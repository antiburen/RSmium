//! `AudioSpecificConfig` (ISO/IEC 14496-3, 1.6.2) y la disposicion de canales: las
//! configuraciones fijas y `program_config_element` (4.4.1.1).
use super::{Error, MAX_CHANNELS};
use crate::mp3::bits::Bits;

/// Frecuencias de `samplingFrequencyIndex`.
pub const RATES: [u32; 13] = [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350];

/// Tipo de elemento con canales.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Single,
    Pair,
    Lfe,
}

/// Un elemento de la disposicion y los canales de salida que llena.
#[derive(Clone, Copy, Debug)]
pub(super) struct Slot {
    pub kind: Kind,
    pub tag: u8,
    pub out: [u8; 2],
}

/// Elementos que lleva cada trama. La salida va en el orden de WAV (el de Web Audio).
#[derive(Clone, Debug)]
pub(super) struct Layout {
    pub slots: Vec<Slot>,
    pub channels: usize,
    /// Con `program_config_element` los elementos se buscan por su etiqueta; en las
    /// configuraciones fijas, por el orden en que llegan.
    pub tagged: bool,
}

/// Posiciones de altavoz en el orden de WAV.
const FL: u8 = 0;
const FR: u8 = 1;
const FC: u8 = 2;
const LFE: u8 = 3;
const BL: u8 = 4;
const BR: u8 = 5;
const FLC: u8 = 6;
const FRC: u8 = 7;
const BC: u8 = 8;
const SL: u8 = 9;
const SR: u8 = 10;

/// De posiciones de altavoz a canales de salida (su orden entre las presentes). `None` si hay dos
/// en el mismo sitio o mas de `MAX_CHANNELS`.
fn layout(elements: &[(Kind, u8, [u8; 2])], tagged: bool) -> Option<Layout> {
    let mut used = 0u16;
    let mut channels = 0;
    for &(kind, _, at) in elements {
        for &p in &at[..if kind == Kind::Pair { 2 } else { 1 }] {
            if used & (1 << p) != 0 {
                return None;
            }
            used |= 1 << p;
            channels += 1;
        }
    }
    if channels == 0 || channels > MAX_CHANNELS {
        return None;
    }
    let rank = |p: u8| (used & ((1u16 << p) - 1)).count_ones() as u8;
    let slots = elements.iter().map(|&(kind, tag, at)| Slot { kind, tag, out: [rank(at[0]), rank(at[1])] }).collect();
    Some(Layout { slots, channels, tagged })
}

/// `channelConfiguration` 1 a 7. En la 7, los pares se toman como delanteros, laterales y
/// traseros (7.1), que es como los lee Chrome.
pub(super) fn standard(configuration: u8) -> Option<Layout> {
    use Kind::{Lfe, Pair, Single};
    let centre = (Single, 0, [FC, FC]);
    let front = (Pair, 0, [FL, FR]);
    let lfe = (Lfe, 0, [LFE, LFE]);
    let back = (Pair, 0, [BL, BR]);
    match configuration {
        1 => layout(&[centre], false),
        2 => layout(&[front], false),
        3 => layout(&[centre, front], false),
        4 => layout(&[centre, front, (Single, 0, [BC, BC])], false),
        5 => layout(&[centre, front, back], false),
        6 => layout(&[centre, front, back, lfe], false),
        7 => layout(&[centre, front, (Pair, 0, [SL, SR]), back, lfe], false),
        _ => None,
    }
}

/// `program_config_element`: la disposicion que describe, o `None` si no se admite (mas de
/// `MAX_CHANNELS` canales o dos en el mismo altavoz). La alineacion de su comentario es respecto
/// al principio del flujo que se lee.
pub(super) fn program_config(r: &mut Bits) -> Option<Layout> {
    // Etiqueta, tipo de objeto y frecuencia (manda la del flujo).
    r.skip(4 + 2 + 4);
    let front = r.read(4) as usize;
    let side = r.read(4) as usize;
    let back = r.read(4) as usize;
    let lfe = r.read(2) as usize;
    let data = r.read(3);
    let coupling = r.read(4);
    // Mezclas a mono, estereo y matriz.
    if r.bit() != 0 {
        r.skip(4);
    }
    if r.bit() != 0 {
        r.skip(4);
    }
    if r.bit() != 0 {
        r.skip(3);
    }
    let mut groups: [Vec<(bool, u8)>; 3] = Default::default();
    for (group, n) in groups.iter_mut().zip([front, side, back]) {
        for _ in 0..n {
            let pair = r.bit() != 0;
            group.push((pair, r.read(4) as u8));
        }
    }
    let lfes: Vec<u8> = (0..lfe).map(|_| r.read(4) as u8).collect();
    r.skip(data * 4 + coupling * 5);
    r.skip((8 - (r.pos() & 7) as u32) & 7);
    let comment = r.read(8);
    r.skip(8 * comment);

    let [front, side, back] = groups;
    let mut elements = Vec::new();
    let pairs = front.iter().filter(|e| e.0).count();
    let mut seen = 0;
    let mut singles = 0;
    for &(pair, tag) in &front {
        if pair {
            // Con dos pares delanteros, el primero es el interior.
            let at = if pairs > 1 && seen == 0 { [FLC, FRC] } else { [FL, FR] };
            seen += 1;
            elements.push((Kind::Pair, tag, at));
        } else {
            // Dos canales sueltos sin par (doble mono) son izquierdo y derecho.
            let at = if pairs == 0 && front.len() == 2 { [FL, FR][singles.min(1)] } else { FC };
            singles += 1;
            elements.push((Kind::Single, tag, [at, at]));
        }
    }
    let back_pairs = back.iter().filter(|e| e.0).count();
    let mut seen = 0;
    for &(pair, tag) in &side {
        elements.push(if pair { (Kind::Pair, tag, [SL, SR]) } else { (Kind::Single, tag, [SL, SL]) });
    }
    for &(pair, tag) in &back {
        if pair {
            // Sin laterales, de dos pares traseros el primero hace de lateral.
            let at = if back_pairs > 1 && seen == 0 && side.is_empty() { [SL, SR] } else { [BL, BR] };
            seen += 1;
            elements.push((Kind::Pair, tag, at));
        } else {
            elements.push((Kind::Single, tag, [BC, BC]));
        }
    }
    // Dos LFE irian al mismo sitio: `layout` no los admite.
    elements.extend(lfes.iter().map(|&tag| (Kind::Lfe, tag, [LFE, LFE])));
    layout(&elements, true)
}

/// Lo que dice la configuracion de un flujo AAC-LC.
#[derive(Clone, Debug)]
pub struct Config {
    pub(super) rate_index: usize,
    /// `None`: la dira un `program_config_element` en la primera trama.
    pub(super) layout: Option<Layout>,
}

fn object_type(r: &mut Bits) -> u32 {
    let t = r.read(5);
    if t == 31 { 32 + r.read(6) } else { t }
}

impl Config {
    /// Frecuencia de salida en hercios.
    pub fn sample_rate(&self) -> u32 {
        RATES[self.rate_index]
    }

    /// Canales, si la configuracion ya lo dice.
    pub fn channels(&self) -> Option<usize> {
        self.layout.as_ref().map(|l| l.channels)
    }

    /// Lee un `AudioSpecificConfig`. HE-AAC declarado (SBR o PS) da `Error::HighEfficiency`.
    pub fn parse(asc: &[u8]) -> Result<Config, Error> {
        let bits = asc.len().checked_mul(8).ok_or(Error::Invalid)?;
        let mut r = Bits::new(asc);
        let object = object_type(&mut r);
        let rate_index = r.read(4) as usize;
        if rate_index == 15 {
            // Frecuencia explicita de 24 bits: no se admite.
            return Err(Error::Unsupported);
        }
        let configuration = r.read(4) as u8;
        match object {
            2 => {}
            5 | 29 => return Err(Error::HighEfficiency),
            _ => return Err(Error::Unsupported),
        }
        if rate_index >= RATES.len() {
            return Err(Error::Invalid);
        }
        // GASpecificConfig: tramas de 960, codificador base y extensiones de otros tipos.
        if r.bit() != 0 || r.bit() != 0 {
            return Err(Error::Unsupported);
        }
        let extension = r.bit() != 0;
        let layout = match configuration {
            0 => program_config(&mut r),
            c => standard(c),
        };
        if extension {
            r.skip(1);
        }
        if r.pos() > bits {
            return Err(Error::Invalid);
        }
        let layout = Some(layout.ok_or(Error::Unsupported)?);
        // Senalizacion de SBR compatible hacia atras, al final.
        if bits - r.pos() >= 16 && r.read(11) == 0x2B7 && object_type(&mut r) == 5 && r.bit() != 0 {
            return Err(Error::HighEfficiency);
        }
        Ok(Config { rate_index, layout })
    }

    /// La configuracion que dice una cabecera ADTS (`profile + 1`, indice de frecuencia y
    /// `channel_configuration`).
    pub fn from_adts(object: u8, rate_index: u8, configuration: u8) -> Result<Config, Error> {
        if object != 2 {
            return Err(Error::Unsupported);
        }
        if usize::from(rate_index) >= RATES.len() {
            return Err(Error::Invalid);
        }
        let layout = match configuration {
            0 => None,
            c => Some(standard(c).ok_or(Error::Unsupported)?),
        };
        Ok(Config { rate_index: usize::from(rate_index), layout })
    }
}
