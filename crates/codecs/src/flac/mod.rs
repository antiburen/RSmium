//! Decodificador FLAC (RFC 9639), escrito desde la especificacion: sin tablas de terceros (los
//! CRC se calculan y los coeficientes de prediccion van en el flujo).
//!
//! Decodifica tramas sueltas: las separa quien llama (en un archivo `.flac` buscando la cabecera
//! de trama, en Ogg y Matroska cada paquete es una). Toda entrada es hostil: la lectura de bits
//! nunca pasa del final, los tamanos se comprueban contra `STREAMINFO` y los CRC-8 de la cabecera y
//! CRC-16 de la trama tienen que cuadrar.

mod bits;

use bits::Bits;

/// Muestras por canal de una trama como mucho (el campo es de 16 bits).
pub const MAX_BLOCK: usize = 65_535;
/// Canales como mucho.
pub const MAX_CHANNELS: usize = 8;
/// Frecuencia mas alta que se admite (la de FLAC antes de RFC 9639, y la de Chrome).
pub const MAX_RATE: u32 = 655_350;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// La cabecera de trama no es valida (o su CRC-8 no cuadra).
    InvalidHeader,
    /// La trama no cuadra con el flujo (canales, bits, tamano de bloque).
    Mismatch,
    /// Los datos de la trama no son validos.
    InvalidData,
    /// El CRC-16 de la trama no cuadra.
    BadCrc,
    /// La trama sigue mas alla de los datos.
    Truncated,
}

/// El bloque `STREAMINFO`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamInfo {
    pub min_block: u32,
    pub max_block: u32,
    pub sample_rate: u32,
    pub channels: usize,
    pub bits_per_sample: u32,
    /// Muestras por canal del flujo; 0 si no se sabe.
    pub total_samples: u64,
}

impl StreamInfo {
    /// Lee el cuerpo (34 bytes) de un bloque `STREAMINFO`.
    pub fn parse(b: &[u8]) -> Option<StreamInfo> {
        let b = b.get(..34)?;
        let min_block = u32::from(u16::from_be_bytes([b[0], b[1]]));
        let max_block = u32::from(u16::from_be_bytes([b[2], b[3]]));
        let packed = u64::from_be_bytes(b[10..18].try_into().ok()?);
        let sample_rate = (packed >> 44) as u32;
        let channels = ((packed >> 41) & 7) as usize + 1;
        let bits_per_sample = ((packed >> 36) & 31) as u32 + 1;
        let total_samples = packed & ((1 << 36) - 1);
        if max_block < 16 || min_block > max_block || sample_rate == 0 || sample_rate > MAX_RATE || bits_per_sample < 4 {
            return None;
        }
        Some(StreamInfo { min_block, max_block, sample_rate, channels, bits_per_sample, total_samples })
    }
}

/// Recorre los bloques de metadatos que empiezan en `b` (tras `fLaC`): `STREAMINFO` y donde
/// empiezan las tramas. Como mucho `max_blocks` bloques.
pub fn parse_metadata(b: &[u8], max_blocks: usize) -> Option<(StreamInfo, usize)> {
    let mut pos = 0;
    let mut info = None;
    for i in 0..max_blocks {
        let h = b.get(pos..pos + 4)?;
        let last = h[0] & 0x80 != 0;
        let kind = h[0] & 0x7F;
        let len = (usize::from(h[1]) << 16) | (usize::from(h[2]) << 8) | usize::from(h[3]);
        let body = b.get(pos + 4..pos + 4 + len)?;
        if i == 0 {
            // El primero es `STREAMINFO`, siempre.
            if kind != 0 {
                return None;
            }
            info = Some(StreamInfo::parse(body)?);
        } else if kind == 127 {
            return None;
        }
        pos += 4 + len;
        if last {
            return Some((info?, pos));
        }
    }
    None
}

/// CRC-8 de FLAC: polinomio 0x07, empezando en 0.
pub fn crc8(data: &[u8]) -> u8 {
    const T: [u8; 256] = {
        let mut t = [0u8; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u8;
            let mut k = 0;
            while k < 8 {
                c = if c & 0x80 != 0 { (c << 1) ^ 0x07 } else { c << 1 };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    data.iter().fold(0u8, |c, &b| T[usize::from(c ^ b)])
}

/// `CRC16[j][b]`: el CRC del byte `b` seguido de `j` bytes a cero, para pasar de ocho en ocho.
const CRC16: [[u16; 256]; 8] = {
    let mut t = [[0u16; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u16) << 8;
        let mut k = 0;
        while k < 8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x8005 } else { c << 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut j = 1;
    while j < 8 {
        let mut i = 0;
        while i < 256 {
            let c = t[j - 1][i];
            t[j][i] = (c << 8) ^ t[0][(c >> 8) as usize];
            i += 1;
        }
        j += 1;
    }
    t
};

/// CRC-16 de FLAC: polinomio 0x8005, empezando en 0.
pub fn crc16(data: &[u8]) -> u16 {
    let at = |j: usize, b: u8| CRC16[j][usize::from(b)];
    let (eights, rest) = data.as_chunks::<8>();
    let c = eights.iter().fold(0u16, |c, b| {
        let [hi, lo] = c.to_be_bytes();
        at(7, b[0] ^ hi) ^ at(6, b[1] ^ lo) ^ at(5, b[2]) ^ at(4, b[3]) ^ at(3, b[4]) ^ at(2, b[5]) ^ at(1, b[6]) ^ at(0, b[7])
    });
    rest.iter().fold(c, |c, &b| (c << 8) ^ at(0, (c >> 8) as u8 ^ b))
}

/// Cabecera de una trama.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub block_size: usize,
    /// 0: la de `STREAMINFO`.
    pub sample_rate: u32,
    /// 0..7: independientes (n + 1 canales); 8 izquierdo/lado, 9 lado/derecho, 10 medio/lado.
    pub assignment: u8,
    /// 0: los de `STREAMINFO`.
    pub bits_per_sample: u32,
    /// Bytes de la cabecera, con su CRC-8.
    pub len: usize,
}

impl FrameHeader {
    pub fn channels(&self) -> usize {
        if self.assignment < 8 { usize::from(self.assignment) + 1 } else { 2 }
    }

    /// La cabecera al principio de `b`, si es valida y su CRC-8 cuadra.
    pub fn parse(b: &[u8]) -> Option<FrameHeader> {
        if b.len() < 6 || b[0] != 0xFF || b[1] & 0xFE != 0xF8 {
            return None;
        }
        let bs = b[2] >> 4;
        let rc = b[2] & 0xF;
        let assignment = b[3] >> 4;
        let sc = (b[3] >> 1) & 7;
        if bs == 0 || rc == 15 || assignment > 10 || sc == 3 || b[3] & 1 != 0 {
            return None;
        }
        // Numero de trama o de muestra, codificado como UTF-8 (hasta 7 bytes).
        let lead = b[4];
        let extra = match lead.leading_ones() {
            0 => 0,
            n @ 2..=7 => n as usize - 1,
            _ => return None,
        };
        let mut pos = 5;
        for _ in 0..extra {
            if *b.get(pos)? & 0xC0 != 0x80 {
                return None;
            }
            pos += 1;
        }
        let mut take = |n: usize| -> Option<u32> {
            let v = b.get(pos..pos + n)?.iter().fold(0u32, |a, &x| (a << 8) | u32::from(x));
            pos += n;
            Some(v)
        };
        let block_size = match bs {
            1 => 192,
            2..=5 => 576 << (bs - 2),
            6 => take(1)? as usize + 1,
            7 => take(2)? as usize + 1,
            _ => 256 << (bs - 8),
        };
        let sample_rate = match rc {
            0 => 0,
            1 => 88_200,
            2 => 176_400,
            3 => 192_000,
            4 => 8_000,
            5 => 16_000,
            6 => 22_050,
            7 => 24_000,
            8 => 32_000,
            9 => 44_100,
            10 => 48_000,
            11 => 96_000,
            12 => take(1)? * 1000,
            13 => take(2)?,
            _ => take(2)? * 10,
        };
        let bits_per_sample = [0, 8, 12, 0, 16, 20, 24, 32][usize::from(sc)];
        if *b.get(pos)? != crc8(&b[..pos]) {
            return None;
        }
        Some(FrameHeader { block_size, sample_rate, assignment, bits_per_sample, len: pos + 1 })
    }
}

/// Decodificador de las tramas de un flujo.
pub struct Decoder {
    info: StreamInfo,
    /// Muestras de cada canal de la ultima trama (el lado con un bit mas).
    chans: Vec<Vec<i64>>,
    /// Trabajo de la ultima trama, salga bien o no.
    work: usize,
}

impl Decoder {
    pub fn new(info: StreamInfo) -> Decoder {
        let n = info.max_block as usize;
        Decoder { info, chans: vec![vec![0; n]; info.channels.min(MAX_CHANNELS)], work: 0 }
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Trabajo de la ultima llamada a [`Decoder::decode`], haya salido bien o no: por cada muestra
    /// de cada subtrama empezada, `1 + orden / 16` (un LPC de orden 32 cuesta unas cuatro veces lo
    /// que una subtrama literal).
    pub fn work(&self) -> usize {
        self.work
    }

    /// Memoria que ocupa un decodificador de `info`.
    pub fn bytes_for(info: &StreamInfo) -> usize {
        info.max_block as usize * info.channels * 8
    }

    /// Decodifica la trama del principio de `data`: bytes que ocupa y muestras por canal, que
    /// quedan en [`Decoder::channel`]. Sin `check_crc`, un CRC-16 que no cuadra no es un error
    /// (donde el contenedor ya separa las tramas).
    pub fn decode(&mut self, data: &[u8], check_crc: bool) -> Result<(usize, usize), Error> {
        self.work = 0;
        let h = FrameHeader::parse(data).ok_or(Error::InvalidHeader)?;
        let bps = if h.bits_per_sample == 0 { self.info.bits_per_sample } else { h.bits_per_sample };
        let rate_ok = h.sample_rate == 0 || h.sample_rate == self.info.sample_rate;
        if h.channels() != self.info.channels || bps != self.info.bits_per_sample || h.block_size > self.info.max_block as usize || !rate_ok {
            return Err(Error::Mismatch);
        }
        let n = h.block_size;
        let mut r = Bits::new(&data[h.len..]);
        for (c, chan) in self.chans.iter_mut().enumerate().take(h.channels()) {
            // El canal de lado lleva un bit mas.
            let side = matches!((h.assignment, c), (8, 1) | (9, 0) | (10, 1));
            subframe(&mut r, bps + u32::from(side), &mut chan[..n], &mut self.work)?;
        }
        r.align();
        let crc_at = h.len + r.byte_pos();
        if r.overrun() || crc_at + 2 > data.len() {
            return Err(Error::Truncated);
        }
        if check_crc && crc16(&data[..crc_at]) != u16::from_be_bytes([data[crc_at], data[crc_at + 1]]) {
            return Err(Error::BadCrc);
        }
        decorrelate(h.assignment, &mut self.chans, n);
        Ok((crc_at + 2, n))
    }

    /// Las muestras del canal `c` de la ultima trama.
    pub fn channel(&self, c: usize) -> &[i64] {
        &self.chans[c]
    }
}

fn decorrelate(assignment: u8, chans: &mut [Vec<i64>], n: usize) {
    if assignment < 8 {
        return;
    }
    let (a, b) = chans.split_at_mut(1);
    let (l, r) = (&mut a[0][..n], &mut b[0][..n]);
    // Aritmetica envolvente, como en `predict`: un predictor hostil da cualquier i64.
    let pairs = l.iter_mut().zip(r.iter_mut());
    match assignment {
        // Izquierdo y lado (izquierdo - derecho).
        8 => pairs.for_each(|(x, y)| *y = x.wrapping_sub(*y)),
        // Lado y derecho.
        9 => pairs.for_each(|(x, y)| *x = x.wrapping_add(*y)),
        // Medio (sin su bit bajo) y lado.
        _ => pairs.for_each(|(x, y)| {
            let mid = (*x << 1) | (*y & 1);
            *x = mid.wrapping_add(*y) >> 1;
            *y = mid.wrapping_sub(*y) >> 1;
        }),
    }
}

/// Coeficientes de los predictores fijos de orden 0 a 4.
const FIXED: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];

/// Decodifica una subtrama en `out`, sumando su trabajo a `work` antes de leerla.
fn subframe(r: &mut Bits, bps: u32, out: &mut [i64], work: &mut usize) -> Result<(), Error> {
    if r.read(1) != 0 {
        return Err(Error::InvalidData);
    }
    let kind = r.read(6);
    let order = match kind {
        8..=12 => kind - 8,
        32..=63 => kind - 31,
        _ => 0,
    } as usize;
    *work += out.len() * (1 + order / 16);
    // Bits desperdiciados: los bajos de todas las muestras son 0.
    let wasted = if r.read(1) == 1 { r.unary() + 1 } else { 0 };
    if wasted >= bps {
        return Err(Error::InvalidData);
    }
    let bps = bps - wasted;
    let n = out.len();
    match kind {
        0 => {
            let v = r.read_signed(bps);
            out.fill(v);
        }
        1 => {
            for o in out.iter_mut() {
                *o = r.read_signed(bps);
            }
        }
        8..=12 => {
            let order = (kind - 8) as usize;
            if order > n {
                return Err(Error::InvalidData);
            }
            for o in &mut out[..order] {
                *o = r.read_signed(bps);
            }
            residual(r, order, out)?;
            predict(out, order, FIXED[order], 0);
        }
        32..=63 => {
            let order = (kind - 31) as usize;
            if order > n {
                return Err(Error::InvalidData);
            }
            for o in &mut out[..order] {
                *o = r.read_signed(bps);
            }
            let precision = r.read(4) + 1;
            if precision == 16 {
                return Err(Error::InvalidData);
            }
            let shift = r.read_signed(5);
            if shift < 0 {
                return Err(Error::InvalidData);
            }
            let mut coefs = [0i64; 32];
            for c in &mut coefs[..order] {
                *c = r.read_signed(precision);
            }
            residual(r, order, out)?;
            predict(out, order, &coefs[..order], shift as u32);
        }
        _ => return Err(Error::InvalidData),
    }
    if r.overrun() {
        return Err(Error::Truncated);
    }
    if wasted > 0 {
        for o in out.iter_mut() {
            *o <<= wasted;
        }
    }
    Ok(())
}

/// Suma a cada residuo (desde `order`) la prediccion de las muestras anteriores. Aritmetica
/// envolvente: un flujo hostil no puede desbordar, solo dar ruido.
fn predict(out: &mut [i64], order: usize, coefs: &[i64], shift: u32) {
    // Con el orden fijo en el tipo, el bucle de coeficientes se desenrolla (mismas operaciones,
    // en el mismo orden).
    macro_rules! orders {
        ($($n:literal)*) => {
            match order {
                $($n => predict_n::<$n>(out, coefs, shift),)*
                _ => {}
            }
        };
    }
    orders!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32);
}

fn predict_n<const N: usize>(out: &mut [i64], coefs: &[i64], shift: u32) {
    let Some(c) = coefs.first_chunk::<N>() else { return };
    for i in N..out.len() {
        let Some(prev) = out[i - N..i].first_chunk::<N>() else { return };
        let mut acc = 0i64;
        for j in 0..N {
            acc = acc.wrapping_add(c[j].wrapping_mul(prev[N - 1 - j]));
        }
        out[i] = out[i].wrapping_add(acc >> shift);
    }
}

/// Residuos codificados con Rice en `out[order..]`.
fn residual(r: &mut Bits, order: usize, out: &mut [i64]) -> Result<(), Error> {
    let method = r.read(2);
    let pbits = match method {
        0 => 4,
        1 => 5,
        _ => return Err(Error::InvalidData),
    };
    let escape = (1 << pbits) - 1;
    let porder = r.read(4);
    let n = out.len();
    let parts = 1usize << porder;
    if !n.is_multiple_of(parts) || n / parts < order {
        return Err(Error::InvalidData);
    }
    let mut i = order;
    for p in 0..parts {
        let end = (p + 1) * (n / parts);
        let k = r.read(pbits);
        if k == escape {
            let raw = r.read(5);
            for o in &mut out[i..end] {
                *o = r.read_signed(raw);
            }
        } else {
            // Un residuo cabe en 32 bits con signo: mas es un flujo roto.
            if !r.rice_run(k, &mut out[i..end]) {
                return Err(Error::InvalidData);
            }
            if r.overrun() {
                return Err(Error::Truncated);
            }
        }
        i = end;
    }
    Ok(())
}
