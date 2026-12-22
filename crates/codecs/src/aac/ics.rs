//! Sintaxis de `individual_channel_stream` (ISO/IEC 14496-3, 4.4.2 y 4.6): `ics_info`, secciones,
//! factores de escala, pulsos, datos de TNS y coeficientes espectrales cuantizados.
//!
//! Los coeficientes se dejan ya en su sitio (ventana por ventana), sin el entrelazado por grupos
//! del flujo.
use super::tables::{SWB_LONG, SWB_SHORT, TNS_MAX_ORDER_LONG, TNS_MAX_ORDER_SHORT};
use super::{Error, FRAME, huffman};
use crate::mp3::bits::Bits;

/// Bandas que se guardan por canal: 51 en ventanas largas, u 8 grupos de 15 en cortas.
pub(super) const MAX_BANDS: usize = 128;
/// Muestras de una ventana corta.
pub(super) const SHORT: usize = FRAME / 8;

/// Libros de codigos con significado propio.
pub(super) const ZERO_HCB: u8 = 0;
const ESC_HCB: u8 = 11;
pub(super) const NOISE_HCB: u8 = 13;
pub(super) const INTENSITY_HCB2: u8 = 14;
pub(super) const INTENSITY_HCB: u8 = 15;

/// `window_sequence`.
pub(super) const ONLY_LONG: u8 = 0;
pub(super) const LONG_START: u8 = 1;
pub(super) const EIGHT_SHORT: u8 = 2;
pub(super) const LONG_STOP: u8 = 3;

/// `ics_info`.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Info {
    pub sequence: u8,
    /// 0: seno; 1: KBD.
    pub shape: u8,
    pub max_sfb: usize,
    /// Grupos de ventanas y cuantas tiene cada uno.
    pub groups: usize,
    pub group_len: [u8; 8],
}

impl Info {
    pub(super) fn short(&self) -> bool {
        self.sequence == EIGHT_SHORT
    }

    /// Limites de las bandas en una ventana (la frecuencia, ya comprobada).
    pub(super) fn offsets(&self, rate_index: usize) -> &'static [u16] {
        if self.short() { SWB_SHORT[rate_index] } else { SWB_LONG[rate_index] }
    }

    /// Lee `ics_info`.
    pub(super) fn parse(r: &mut Bits, rate_index: usize) -> Result<Info, Error> {
        // `ics_reserved_bit`.
        r.skip(1);
        let sequence = r.read(2) as u8;
        let shape = r.bit() as u8;
        let mut info = Info { sequence, shape, max_sfb: 0, groups: 1, group_len: [1, 0, 0, 0, 0, 0, 0, 0] };
        if info.short() {
            info.max_sfb = r.read(4) as usize;
            let grouping = r.read(7);
            for i in 0..7 {
                if grouping & (64 >> i) != 0 {
                    info.group_len[info.groups - 1] += 1;
                } else {
                    info.group_len[info.groups] = 1;
                    info.groups += 1;
                }
            }
        } else {
            info.max_sfb = r.read(6) as usize;
            // Prediccion (perfil Main) o LTP: no existen en LC.
            if r.bit() != 0 {
                return Err(Error::Invalid);
            }
        }
        if info.max_sfb >= info.offsets(rate_index).len() {
            return Err(Error::Invalid);
        }
        Ok(info)
    }
}

/// Un filtro de TNS: bandas que cubre, orden, sentido y coeficientes (indices con signo).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Filter {
    pub length: u8,
    pub order: u8,
    pub backward: bool,
    /// Bits de resolucion de los indices (3 o 4).
    pub res: u8,
    pub coef: [i8; TNS_MAX_ORDER_LONG],
}

/// `tns_data`: hasta 3 filtros en una ventana larga y 1 en cada corta.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Tns {
    pub present: bool,
    pub count: [u8; 8],
    pub filters: [[Filter; 3]; 8],
}

impl Tns {
    fn parse(&mut self, r: &mut Bits, short: bool) -> Result<(), Error> {
        let (windows, count_bits, length_bits, order_bits, max_order) =
            if short { (8, 1, 4, 3, TNS_MAX_ORDER_SHORT) } else { (1, 2, 6, 5, TNS_MAX_ORDER_LONG) };
        self.present = true;
        for w in 0..windows {
            let n = r.read(count_bits) as usize;
            self.count[w] = n as u8;
            let res = if n > 0 { 3 + r.bit() } else { 0 };
            for f in &mut self.filters[w][..n] {
                f.length = r.read(length_bits) as u8;
                let order = r.read(order_bits) as usize;
                if order > max_order {
                    return Err(Error::Invalid);
                }
                f.order = order as u8;
                f.res = res as u8;
                if order == 0 {
                    continue;
                }
                f.backward = r.bit() != 0;
                let bits = res - r.bit();
                for c in &mut f.coef[..order] {
                    // Complemento a dos de `bits` bits.
                    *c = ((r.read(bits) as i32) << (32 - bits) >> (32 - bits)) as i8;
                }
            }
        }
        Ok(())
    }
}

/// Lo leido de un canal, sin los coeficientes.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ics {
    pub info: Info,
    /// Libro de cada banda (`grupo * max_sfb + banda`).
    pub book: [u8; MAX_BANDS],
    /// Factor de escala, posicion de intensidad o energia de ruido, segun el libro.
    pub sf: [i16; MAX_BANDS],
    pub tns: Tns,
}

impl Default for Ics {
    fn default() -> Ics {
        Ics { info: Info::default(), book: [0; MAX_BANDS], sf: [0; MAX_BANDS], tns: Tns::default() }
    }
}

/// Posiciones y amplitudes de `pulse_data`.
struct Pulses {
    count: usize,
    at: [u16; 4],
    amp: [u8; 4],
}

fn over(r: &Bits, bits: usize) -> Result<(), Error> {
    if r.pos() > bits { Err(Error::Invalid) } else { Ok(()) }
}

impl Ics {
    /// Lee un `individual_channel_stream` de un flujo de `bits` bits. `common` es el `ics_info`
    /// compartido de un par de canales. Los coeficientes cuantizados quedan en `quant`.
    pub(super) fn parse(&mut self, r: &mut Bits, bits: usize, common: Option<Info>, rate_index: usize, quant: &mut [i16; FRAME]) -> Result<(), Error> {
        let global_gain = r.read(8) as i32;
        self.info = match common {
            Some(i) => i,
            None => Info::parse(r, rate_index)?,
        };
        self.sections(r, bits)?;
        self.scalefactors(r, bits, global_gain)?;
        let pulses = if r.bit() != 0 { Some(self.pulses(r, rate_index)?) } else { None };
        self.tns.present = false;
        if r.bit() != 0 {
            self.tns.parse(r, self.info.short())?;
        }
        // `gain_control_data` es del perfil SSR.
        if r.bit() != 0 {
            return Err(Error::Invalid);
        }
        over(r, bits)?;
        self.spectrum(r, rate_index, quant)?;
        if let Some(p) = pulses {
            for i in 0..p.count {
                let q = &mut quant[p.at[i] as usize];
                let a = i16::from(p.amp[i]);
                *q = if *q > 0 { q.saturating_add(a) } else { q.saturating_sub(a) };
            }
        }
        over(r, bits)
    }

    fn sections(&mut self, r: &mut Bits, bits: usize) -> Result<(), Error> {
        let width = if self.info.short() { 3 } else { 5 };
        let escape = (1 << width) - 1;
        let max = self.info.max_sfb;
        for g in 0..self.info.groups {
            let mut k = 0;
            while k < max {
                let book = r.read(4) as u8;
                if book == 12 {
                    return Err(Error::Invalid);
                }
                let mut len = 0;
                loop {
                    let step = r.read(width);
                    len += step as usize;
                    over(r, bits)?;
                    if step != escape || len > max {
                        break;
                    }
                }
                if len > max - k {
                    return Err(Error::Invalid);
                }
                self.book[g * max + k..g * max + k + len].fill(book);
                k += len;
            }
        }
        Ok(())
    }

    fn scalefactors(&mut self, r: &mut Bits, bits: usize, global_gain: i32) -> Result<(), Error> {
        let lut = huffman::scale();
        let mut sf = global_gain;
        let mut intensity = 0i32;
        let mut noise = global_gain - 90;
        let mut first_noise = true;
        for i in 0..self.info.groups * self.info.max_sfb {
            let v = match self.book[i] {
                ZERO_HCB => 0,
                INTENSITY_HCB | INTENSITY_HCB2 => {
                    intensity += lut.decode(r) as i32 - 60;
                    intensity
                }
                NOISE_HCB => {
                    // La primera energia de ruido va en PCM de 9 bits.
                    noise += if std::mem::take(&mut first_noise) { r.read(9) as i32 - 256 } else { lut.decode(r) as i32 - 60 };
                    noise
                }
                _ => {
                    sf += lut.decode(r) as i32 - 60;
                    if !(0..=255).contains(&sf) {
                        return Err(Error::Invalid);
                    }
                    sf
                }
            };
            // Cada paso suma a lo mas 256 y hay 128 bandas: cabe de sobra.
            self.sf[i] = v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        }
        over(r, bits)
    }

    fn pulses(&self, r: &mut Bits, rate_index: usize) -> Result<Pulses, Error> {
        if self.info.short() {
            return Err(Error::Invalid);
        }
        let offsets = self.info.offsets(rate_index);
        let count = r.read(2) as usize + 1;
        let start = r.read(6) as usize;
        if start + 1 >= offsets.len() {
            return Err(Error::Invalid);
        }
        let mut p = Pulses { count, at: [0; 4], amp: [0; 4] };
        let mut k = offsets[start];
        for i in 0..count {
            k += r.read(5) as u16;
            if usize::from(k) >= FRAME {
                return Err(Error::Invalid);
            }
            p.at[i] = k;
            p.amp[i] = r.read(4) as u8;
        }
        Ok(p)
    }

    /// `spectral_data`: tuplas de las bandas con libro espectral.
    fn spectrum(&self, r: &mut Bits, rate_index: usize, quant: &mut [i16; FRAME]) -> Result<(), Error> {
        quant.fill(0);
        let offsets = self.info.offsets(rate_index);
        let books = huffman::spectral();
        let mut window = 0;
        for g in 0..self.info.groups {
            let len = usize::from(self.info.group_len[g]);
            for sfb in 0..self.info.max_sfb {
                let book = self.book[g * self.info.max_sfb + sfb];
                if book == ZERO_HCB || book > ESC_HCB {
                    continue;
                }
                let lut = &books[usize::from(book - 1)];
                let (from, to) = (usize::from(offsets[sfb]), usize::from(offsets[sfb + 1]));
                for w in window..window + len {
                    let at = w * SHORT;
                    let Some(out) = quant.get_mut(at + from..at + to) else { return Err(Error::Invalid) };
                    match book {
                        1 | 2 => {
                            for q in out.as_chunks_mut::<4>().0 {
                                let v = lut.decode(r);
                                for (k, c) in q.iter_mut().enumerate() {
                                    *c = ((v << (28 - 4 * k)) as i32 >> 28) as i16;
                                }
                            }
                        }
                        3 | 4 => {
                            for q in out.as_chunks_mut::<4>().0 {
                                let v = lut.decode(r);
                                for (k, c) in q.iter_mut().enumerate() {
                                    let m = ((v >> (4 * k)) & 15) as i16;
                                    *c = if m != 0 && r.bit() != 0 { -m } else { m };
                                }
                            }
                        }
                        5 | 6 => {
                            for q in out.as_chunks_mut::<2>().0 {
                                let v = lut.decode(r);
                                *q = [i16::from(v as u8 as i8), i16::from((v >> 8) as u8 as i8)];
                            }
                        }
                        _ => {
                            for q in out.as_chunks_mut::<2>().0 {
                                let v = lut.decode(r);
                                let mut m = [(v & 255) as i16, ((v >> 8) & 255) as i16];
                                let mut neg = [false; 2];
                                for k in 0..2 {
                                    neg[k] = m[k] != 0 && r.bit() != 0;
                                }
                                if book == ESC_HCB {
                                    for x in &mut m {
                                        if *x == 16 {
                                            *x = escape(r)?;
                                        }
                                    }
                                }
                                for k in 0..2 {
                                    q[k] = if neg[k] { -m[k] } else { m[k] };
                                }
                            }
                        }
                    }
                }
            }
            window += len;
        }
        Ok(())
    }
}

/// Secuencia de escape del libro 11: `n` unos, un cero y `n + 4` bits; hasta 8191.
fn escape(r: &mut Bits) -> Result<i16, Error> {
    let n = (!r.peek(32)).leading_zeros();
    if n > 8 {
        return Err(Error::Invalid);
    }
    r.skip(n + 1);
    Ok(((1u32 << (n + 4)) + r.read(n + 4)) as i16)
}
