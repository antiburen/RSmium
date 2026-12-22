//! Decodificador Opus (RFC 6716 con las correcciones de RFC 8251), salida a 48 kHz en `f32`.
//!
//! Capas: [`range`] (decodificador de rango), [`silk`] (voz, punto fijo), [`celt`]
//! (transformada, coma flotante) y aqui el empaquetado, los modos hibridos, la redundancia y las
//! transiciones entre modos. Un paquete invalido es un error; nunca un panico.

mod celt;
mod celt_tables;
mod fixed;
pub mod range;
mod silk;
mod silk_tables;

use celt::CeltDecoder;
use range::RangeDecoder;
use silk::{DecControl, SilkDecoder};

/// Muestras por canal mas largas que puede dar un paquete (120 ms a 48 kHz).
pub const MAX_PACKET_SAMPLES: usize = 5760;
/// Bytes maximos de una trama.
const MAX_FRAME_BYTES: usize = 1275;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// El paquete no sigue el formato de RFC 6716.
    InvalidPacket,
    /// `pcm` no tiene sitio para el paquete.
    BufferTooSmall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Silk,
    Hybrid,
    Celt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Bandwidth {
    Narrow,
    Medium,
    Wide,
    SuperWide,
    Full,
}

/// Lo que dice el primer byte de un paquete.
#[derive(Clone, Copy, Debug)]
struct Toc {
    mode: Mode,
    bandwidth: Bandwidth,
    /// Muestras por trama a 48 kHz.
    frame_size: usize,
    stereo: bool,
}

fn parse_toc(b: u8) -> Toc {
    let config = b >> 3;
    let (mode, bandwidth, frame_size) = match config {
        0..=11 => {
            let bw = match config >> 2 {
                0 => Bandwidth::Narrow,
                1 => Bandwidth::Medium,
                _ => Bandwidth::Wide,
            };
            let fs = if config & 3 == 3 { 2880 } else { 480 << (config & 3) };
            (Mode::Silk, bw, fs)
        }
        12..=15 => (Mode::Hybrid, if config < 14 { Bandwidth::SuperWide } else { Bandwidth::Full }, if config & 1 == 1 { 960 } else { 480 }),
        _ => {
            let bw = match (config - 16) >> 2 {
                0 => Bandwidth::Narrow,
                1 => Bandwidth::Wide,
                2 => Bandwidth::SuperWide,
                _ => Bandwidth::Full,
            };
            (Mode::Celt, bw, 120 << (config & 3))
        }
    };
    Toc { mode, bandwidth, frame_size, stereo: b & 4 != 0 }
}

fn parse_size(d: &[u8]) -> Option<(usize, usize)> {
    match d {
        [] => None,
        [a, ..] if *a < 252 => Some((1, usize::from(*a))),
        [_] => None,
        [a, b, ..] => Some((2, 4 * usize::from(*b) + usize::from(*a))),
    }
}

/// Tramas de un paquete (RFC 6716, seccion 3.2): devuelve sus rangos dentro de `packet`.
fn parse_packet(packet: &[u8], frames: &mut Vec<std::ops::Range<usize>>) -> Result<Toc, Error> {
    parse_packet_ext(packet, frames, false).map(|(t, _)| t)
}

/// Como [`parse_packet`]; con `self_delimited` (paquetes de un multiflujo salvo el ultimo, RFC 6716
/// apendice B) devuelve tambien cuantos bytes ocupa el paquete.
fn parse_packet_ext(packet: &[u8], frames: &mut Vec<std::ops::Range<usize>>, self_delimited: bool) -> Result<(Toc, usize), Error> {
    frames.clear();
    let (&toc_byte, _) = packet.split_first().ok_or(Error::InvalidPacket)?;
    let toc = parse_toc(toc_byte);
    let mut pos = 1usize;
    let mut len = packet.len() - 1;
    let mut sizes = [0usize; 48];
    let count;
    let mut cbr = false;
    let mut last_size = len;
    match toc_byte & 3 {
        0 => count = 1,
        1 => {
            count = 2;
            cbr = true;
            if !self_delimited {
                if len & 1 != 0 {
                    return Err(Error::InvalidPacket);
                }
                sizes[0] = len / 2;
                last_size = len / 2;
            }
        }
        2 => {
            count = 2;
            let (bytes, s0) = parse_size(&packet[pos..]).ok_or(Error::InvalidPacket)?;
            len -= bytes;
            pos += bytes;
            if s0 > len {
                return Err(Error::InvalidPacket);
            }
            sizes[0] = s0;
            last_size = len - s0;
        }
        _ => {
            if len < 1 {
                return Err(Error::InvalidPacket);
            }
            let ch = packet[pos];
            pos += 1;
            len -= 1;
            count = usize::from(ch & 0x3F);
            if count == 0 || toc.frame_size * count > MAX_PACKET_SAMPLES {
                return Err(Error::InvalidPacket);
            }
            if ch & 0x40 != 0 {
                // Relleno: se descuenta del final sin sumar en un contador que pueda desbordar.
                loop {
                    if len == 0 {
                        return Err(Error::InvalidPacket);
                    }
                    let p = usize::from(packet[pos]);
                    pos += 1;
                    len -= 1;
                    let pad = if p == 255 { 254 } else { p };
                    len = len.checked_sub(pad).ok_or(Error::InvalidPacket)?;
                    if p != 255 {
                        break;
                    }
                }
            }
            cbr = ch & 0x80 == 0;
            if !cbr {
                last_size = len;
                for s in sizes.iter_mut().take(count - 1) {
                    let (bytes, sz) = parse_size(&packet[pos..pos + len]).ok_or(Error::InvalidPacket)?;
                    len -= bytes;
                    pos += bytes;
                    if sz > len {
                        return Err(Error::InvalidPacket);
                    }
                    *s = sz;
                    last_size = last_size.checked_sub(bytes + sz).ok_or(Error::InvalidPacket)?;
                }
            } else if !self_delimited {
                last_size = len / count;
                if last_size * count != len {
                    return Err(Error::InvalidPacket);
                }
                for s in sizes.iter_mut().take(count - 1) {
                    *s = last_size;
                }
            }
        }
    }
    if self_delimited {
        let (bytes, sz) = parse_size(&packet[pos..pos + len]).ok_or(Error::InvalidPacket)?;
        len -= bytes;
        pos += bytes;
        if sz > len {
            return Err(Error::InvalidPacket);
        }
        // Lo que queda para la ultima trama tambien pierde los bytes de su tamano (libopus:
        // `bytes + size > last_size`).
        last_size = last_size.checked_sub(bytes).ok_or(Error::InvalidPacket)?;
        sizes[count - 1] = sz;
        if cbr {
            if sz * count > len {
                return Err(Error::InvalidPacket);
            }
            for s in sizes.iter_mut().take(count - 1) {
                *s = sz;
            }
        } else if sz > last_size {
            return Err(Error::InvalidPacket);
        }
    } else {
        sizes[count - 1] = last_size;
    }
    for &s in sizes.iter().take(count) {
        // Defensa general: ninguna trama sale del paquete.
        if s > MAX_FRAME_BYTES || pos + s > packet.len() {
            return Err(Error::InvalidPacket);
        }
        frames.push(pos..pos + s);
        pos += s;
    }
    Ok((toc, pos))
}

/// Ventana de CELT al cuadrado: mezcla `in1` hacia `in2` en 2,5 ms.
fn smooth_fade(in1: &[f32], in2: &[f32], out: &mut [f32], overlap: usize, channels: usize) {
    for c in 0..channels {
        for i in 0..overlap {
            let w = celt_tables_window(i);
            let w = w * w;
            let k = i * channels + c;
            out[k] = w * in2[k] + (1.0 - w) * in1[k];
        }
    }
}

fn celt_tables_window(i: usize) -> f32 {
    celt_tables::WINDOW[i]
}

/// Decodificador de un flujo Opus de uno o dos canales (familia de canales 0).
pub struct OpusDecoder {
    channels: usize,
    silk: SilkDecoder,
    celt: CeltDecoder,
    prev_mode: Option<Mode>,
    prev_redundancy: bool,
    frame_size: usize,
    stream_channels: usize,
    bandwidth: Bandwidth,
    mode: Mode,
    range_final: u32,
    frames: Vec<std::ops::Range<usize>>,
}

const F20: usize = 960;
const F10: usize = 480;
const F5: usize = 240;
const F2_5: usize = 120;

impl OpusDecoder {
    pub fn new(channels: usize) -> OpusDecoder {
        let channels = channels.clamp(1, 2);
        OpusDecoder {
            channels,
            silk: SilkDecoder::new(),
            celt: CeltDecoder::new(channels),
            prev_mode: None,
            prev_redundancy: false,
            frame_size: F2_5,
            stream_channels: channels,
            bandwidth: Bandwidth::Full,
            mode: Mode::Celt,
            range_final: 0,
            frames: Vec::with_capacity(48),
        }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Estado del decodificador de rango al terminar el ultimo paquete (para conformidad).
    pub fn final_range(&self) -> u32 {
        self.range_final
    }

    pub fn reset(&mut self) {
        *self = OpusDecoder::new(self.channels);
    }

    /// Muestras por canal que contiene un paquete.
    pub fn packet_samples(packet: &[u8]) -> Result<usize, Error> {
        let mut frames = Vec::with_capacity(48);
        let toc = parse_packet(packet, &mut frames)?;
        Ok(toc.frame_size * frames.len())
    }

    /// Decodifica un paquete en `pcm` (entrelazado, `channels` canales, valores en [-1, 1]
    /// aproximadamente). Devuelve las muestras por canal.
    pub fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
        if packet.is_empty() {
            return self.decode_lost(self.frame_size, pcm);
        }
        self.decode_ext(packet, pcm, false).map(|(n, _)| n)
    }

    /// Paquete normal o autodelimitado; devuelve muestras por canal y bytes consumidos.
    fn decode_ext(&mut self, packet: &[u8], pcm: &mut [f32], self_delimited: bool) -> Result<(usize, usize), Error> {
        let mut frames = std::mem::take(&mut self.frames);
        let parsed = parse_packet_ext(packet, &mut frames, self_delimited);
        let result = parsed.and_then(|(toc, used)| {
            let total = toc.frame_size * frames.len();
            if pcm.len() < total * self.channels {
                return Err(Error::BufferTooSmall);
            }
            self.mode = toc.mode;
            self.bandwidth = toc.bandwidth;
            self.frame_size = toc.frame_size;
            self.stream_channels = if toc.stereo { 2 } else { 1 };
            let mut done = 0;
            for r in frames.iter() {
                let out = &mut pcm[done * self.channels..];
                done += self.decode_frame(Some(&packet[r.clone()]), out, total - done)?;
            }
            Ok((done, used))
        });
        self.frames = frames;
        result
    }

    /// Oculta `samples` muestras perdidas (multiplo de 2,5 ms).
    pub fn decode_lost(&mut self, samples: usize, pcm: &mut [f32]) -> Result<usize, Error> {
        let samples = samples.min(MAX_PACKET_SAMPLES);
        if pcm.len() < samples * self.channels {
            return Err(Error::BufferTooSmall);
        }
        let mut done = 0;
        while done < samples {
            let n = self.decode_frame(None, &mut pcm[done * self.channels..], samples - done)?;
            if n == 0 {
                break;
            }
            done += n;
        }
        Ok(done)
    }

    fn decode_frame(&mut self, data: Option<&[u8]>, pcm: &mut [f32], frame_size: usize) -> Result<usize, Error> {
        let ch = self.channels;
        let data = data.filter(|d| d.len() > 1);
        let mut frame_size = frame_size;
        if frame_size < F2_5 {
            return Err(Error::BufferTooSmall);
        }
        let (audiosize, mode) = match data {
            Some(_) => (self.frame_size, self.mode),
            None => {
                frame_size = frame_size.min(self.frame_size);
                match self.prev_mode {
                    None => {
                        pcm[..frame_size * ch].fill(0.0);
                        return Ok(frame_size);
                    }
                    Some(m) => (frame_size, m),
                }
            }
        };
        if data.is_none() && frame_size > F20 && mode != Mode::Silk {
            let mut n = 0;
            while n < frame_size {
                let r = self.decode_frame(None, &mut pcm[n * ch..], F20)?;
                if r != F20 {
                    return Err(Error::InvalidPacket);
                }
                n += F20;
            }
            return Ok(frame_size);
        }
        let mut transition = false;
        let mut pcm_transition = [0f32; F5 * 2];
        if data.is_some()
            && let Some(prev) = self.prev_mode
            && ((mode == Mode::Celt && prev != Mode::Celt && !self.prev_redundancy) || (mode != Mode::Celt && prev == Mode::Celt))
        {
            transition = true;
            if mode == Mode::Celt {
                self.decode_frame(None, &mut pcm_transition, audiosize.min(F5))?;
            }
        }
        if audiosize > frame_size {
            return Err(Error::BufferTooSmall);
        }
        let frame_size = audiosize;
        let mut rd_storage = RangeDecoder::new(data.unwrap_or(&[]));
        let mut len = data.map_or(0, <[u8]>::len);

        let mut pcm_silk = [0i16; F20 * 3 * 2];
        if mode != Mode::Celt {
            if self.prev_mode == Some(Mode::Celt) {
                self.silk.reset();
            }
            let payload_ms = (1000 * audiosize / 48000).max(10) as i32;
            let internal_rate = if mode == Mode::Silk {
                match self.bandwidth {
                    Bandwidth::Narrow => 8000,
                    Bandwidth::Medium => 12000,
                    _ => 16000,
                }
            } else {
                16000
            };
            let ctrl = DecControl { channels_api: ch, channels_internal: self.stream_channels, internal_rate, payload_ms };
            let lost = data.is_none();
            let mut decoded = 0;
            while decoded < frame_size {
                let first = decoded == 0;
                let out = &mut pcm_silk[decoded * ch..];
                match self.silk.decode(&ctrl, lost, first, &mut rd_storage, out) {
                    Ok(n) if n > 0 => decoded += n,
                    _ => {
                        if lost {
                            pcm_silk[decoded * ch..frame_size * ch].fill(0);
                            decoded = frame_size;
                        } else {
                            return Err(Error::InvalidPacket);
                        }
                    }
                }
            }
        }
        let mut redundancy = false;
        let mut celt_to_silk = false;
        let mut redundancy_bytes = 0usize;
        if mode != Mode::Celt && data.is_some() && rd_storage.tell() + 17 + 20 * i32::from(self.mode == Mode::Hybrid) <= 8 * len as i32 {
            redundancy = if mode == Mode::Hybrid { rd_storage.bit_logp(12) } else { true };
            if redundancy {
                celt_to_silk = rd_storage.bit_logp(1);
                redundancy_bytes =
                    if mode == Mode::Hybrid { rd_storage.uint(256) as usize + 2 } else { len.saturating_sub(((rd_storage.tell() + 7) >> 3) as usize) };
                len = len.saturating_sub(redundancy_bytes);
                if (len * 8) < rd_storage.tell().max(0) as usize {
                    len = 0;
                    redundancy_bytes = 0;
                    redundancy = false;
                }
                rd_storage.shrink(len);
            }
        }
        let start_band = if mode != Mode::Celt { 17 } else { 0 };
        self.celt.end = match self.bandwidth {
            Bandwidth::Narrow => 13,
            Bandwidth::Medium | Bandwidth::Wide => 17,
            Bandwidth::SuperWide => 19,
            Bandwidth::Full => 21,
        };
        self.celt.stream_channels = self.stream_channels;
        if redundancy {
            transition = false;
        }
        if transition && mode != Mode::Celt {
            self.decode_frame(None, &mut pcm_transition, audiosize.min(F5))?;
        }
        let red_data = data.map(|d| &d[len.min(d.len())..(len + redundancy_bytes).min(d.len())]);
        let mut redundant_audio = [0f32; F5 * 2];
        let mut redundant_rng = 0u32;
        if redundancy && celt_to_silk {
            self.celt.start = 0;
            let _ = self.celt.decode(red_data, None, &mut redundant_audio, F5);
            redundant_rng = self.celt.rng;
        }
        self.celt.start = start_band;
        if mode != Mode::Silk {
            let celt_frame_size = F20.min(frame_size);
            if Some(mode) != self.prev_mode && self.prev_mode.is_some() && !self.prev_redundancy {
                self.celt.reset();
            }
            let d = data.map(|d| &d[..len.min(d.len())]);
            let ext = if d.is_some() { Some(&mut rd_storage) } else { None };
            self.celt.decode(d, ext, pcm, celt_frame_size).map_err(|_| Error::InvalidPacket)?;
        } else {
            pcm[..frame_size * ch].fill(0.0);
            if self.prev_mode == Some(Mode::Hybrid) && !(redundancy && celt_to_silk && self.prev_redundancy) {
                self.celt.start = 0;
                let silence = [0xFFu8, 0xFF];
                let _ = self.celt.decode(Some(&silence), None, pcm, F2_5);
            }
        }
        if mode != Mode::Celt {
            for i in 0..frame_size * ch {
                pcm[i] += (1.0 / 32768.0) * f32::from(pcm_silk[i]);
            }
        }
        if redundancy && !celt_to_silk {
            self.celt.reset();
            self.celt.start = 0;
            let _ = self.celt.decode(red_data, None, &mut redundant_audio, F5);
            redundant_rng = self.celt.rng;
            let s = ch * (frame_size - F2_5);
            let a: Vec<f32> = pcm[s..s + F2_5 * ch].to_vec();
            smooth_fade(&a, &redundant_audio[ch * F2_5..], &mut pcm[s..], F2_5, ch);
        }
        if redundancy && celt_to_silk {
            pcm[..F2_5 * ch].copy_from_slice(&redundant_audio[..F2_5 * ch]);
            let b: Vec<f32> = pcm[ch * F2_5..ch * 2 * F2_5].to_vec();
            smooth_fade(&redundant_audio[ch * F2_5..], &b, &mut pcm[ch * F2_5..], F2_5, ch);
        }
        if transition {
            if audiosize >= F5 {
                pcm[..ch * F2_5].copy_from_slice(&pcm_transition[..ch * F2_5]);
                let b: Vec<f32> = pcm[ch * F2_5..ch * 2 * F2_5].to_vec();
                smooth_fade(&pcm_transition[ch * F2_5..], &b, &mut pcm[ch * F2_5..], F2_5, ch);
            } else {
                let b: Vec<f32> = pcm[..ch * F2_5].to_vec();
                smooth_fade(&pcm_transition, &b, pcm, F2_5, ch);
            }
        }
        self.range_final = if len <= 1 { 0 } else { rd_storage.range() ^ redundant_rng };
        self.prev_mode = Some(mode);
        self.prev_redundancy = redundancy && !celt_to_silk;
        let _ = F10;
        Ok(audiosize)
    }
}

/// Cabecera `OpusHead` (RFC 7845, seccion 5.1): la `CodecPrivate` de una pista Opus de WebM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub channels: usize,
    /// Muestras (a 48 kHz) que se descartan al principio.
    pub pre_skip: usize,
    /// Ganancia de salida en dB, Q7.8.
    pub output_gain_q8: i16,
    pub family: u8,
    pub streams: usize,
    pub coupled: usize,
    pub mapping: Vec<u8>,
}

/// Canales de salida que se admiten (familia 1 llega a 8).
pub const MAX_CHANNELS: usize = 8;

impl Head {
    pub fn parse(d: &[u8]) -> Option<Head> {
        if d.len() < 19 || &d[..8] != b"OpusHead" || d[8] >> 4 != 0 {
            return None;
        }
        let channels = usize::from(d[9]);
        let pre_skip = usize::from(u16::from_le_bytes([d[10], d[11]]));
        let output_gain_q8 = i16::from_le_bytes([d[16], d[17]]);
        let family = d[18];
        if channels == 0 || channels > MAX_CHANNELS {
            return None;
        }
        let (streams, coupled, mapping) = if family == 0 {
            if channels > 2 {
                return None;
            }
            (1, channels - 1, (0..channels as u8).collect())
        } else {
            let t = d.get(19..21 + channels)?;
            let streams = usize::from(t[0]);
            let coupled = usize::from(t[1]);
            if streams == 0 || coupled > streams || streams + coupled > 255 {
                return None;
            }
            let mapping = t[2..].to_vec();
            if mapping.iter().any(|&m| m != 255 && usize::from(m) >= streams + coupled) {
                return None;
            }
            (streams, coupled, mapping)
        };
        Some(Head { channels, pre_skip, output_gain_q8, family, streams, coupled, mapping })
    }
}

/// Decodificador de multiflujo (varios flujos Opus en cada paquete) con la cabecera de la pista.
/// La salida usa el orden de canales de Vorbis que define RFC 7845 para la familia 1.
pub struct MultiDecoder {
    head: Head,
    decoders: Vec<OpusDecoder>,
    tmp: Vec<f32>,
    gain: f32,
}

/// Memoria de cada flujo (sus decodificadores SILK y CELT), de sobra: unos 254 KiB medidos con un
/// asignador que cuenta (`tests/opus_memoria.rs`).
const STREAM_BYTES: usize = 264 << 10;
/// Lo que ocupa un multiflujo ademas de sus flujos (y lo que asigna al decodificar), de sobra.
const MULTI_BYTES: usize = 64 << 10;

impl MultiDecoder {
    /// Memoria que ocupa un decodificador de `head`, decodificando.
    pub fn bytes_for(head: &Head) -> usize {
        head.streams.saturating_mul(STREAM_BYTES) + MULTI_BYTES
    }

    pub fn new(head: Head) -> MultiDecoder {
        let decoders = (0..head.streams).map(|s| OpusDecoder::new(if s < head.coupled { 2 } else { 1 })).collect();
        let gain = 10f32.powf(f32::from(head.output_gain_q8) / (20.0 * 256.0));
        MultiDecoder { decoders, tmp: vec![0.0; MAX_PACKET_SAMPLES * 2], gain, head }
    }

    pub fn head(&self) -> &Head {
        &self.head
    }

    pub fn channels(&self) -> usize {
        self.head.channels
    }

    pub fn reset(&mut self) {
        for d in &mut self.decoders {
            d.reset();
        }
    }

    /// Decodifica un paquete (vacio = perdido) en `pcm`, entrelazado con `channels()` canales.
    pub fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
        let ch = self.head.channels;
        let mut pos = 0usize;
        let mut samples: Option<usize> = None;
        let streams = self.head.streams;
        for s in 0..streams {
            let last = s + 1 == streams;
            let dec = &mut self.decoders[s];
            let (n, used) = if packet.is_empty() {
                let lost = samples.unwrap_or(dec.frame_size);
                (dec.decode_lost(lost, &mut self.tmp)?, 0)
            } else if last {
                (dec.decode(&packet[pos..], &mut self.tmp)?, packet.len() - pos)
            } else {
                dec.decode_ext(&packet[pos..], &mut self.tmp, true)?
            };
            pos += used;
            if samples.is_some_and(|m| m != n) {
                return Err(Error::InvalidPacket);
            }
            samples = Some(n);
            if pcm.len() < n * ch {
                return Err(Error::BufferTooSmall);
            }
            let sc = dec.channels();
            for (out_c, &m) in self.head.mapping.iter().enumerate() {
                let m = usize::from(m);
                let src = if m == 255 {
                    None
                } else if m < 2 * self.head.coupled {
                    (m / 2 == s).then_some(m % 2)
                } else {
                    (m - self.head.coupled == s).then_some(0)
                };
                if let Some(sch) = src {
                    for i in 0..n {
                        pcm[i * ch + out_c] = self.tmp[i * sc + sch] * self.gain;
                    }
                } else if m == 255 && s == 0 {
                    for i in 0..n {
                        pcm[i * ch + out_c] = 0.0;
                    }
                }
            }
        }
        Ok(samples.unwrap_or(0))
    }
}

#[cfg(test)]
mod tests;
