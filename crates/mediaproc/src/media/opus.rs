//! Audio de un reproductor: AAC (y lo de los archivos) con el decodificador del sistema, Opus de
//! Media Source Extensions con el propio (`rsm-codecs`).
//!
//! Opus sale siempre a 48 kHz. Como Chrome, al empezar y tras cada salto se descartan las muestras de
//! `pre_skip` de la cabecera (`OpusHead`), el retardo del codificador, y al final de cada paquete
//! las de su `DiscardPadding` (el relleno del ultimo).

use rsm_codecs::flac;
use rsm_codecs::mp3;
use rsm_codecs::opus::{Head, MAX_PACKET_SAMPLES, MultiDecoder};
use rsm_codecs::vorbis;
use rsm_sys::media::{AudioChunk, AudioDecoder, Packet, TICKS_PER_SECOND};
use std::io;

/// Frecuencia de salida de Opus.
const OPUS_RATE: u32 = 48_000;

/// Un decodificador de audio: el del sistema o uno de los propios.
pub enum ADec {
    System(AudioDecoder),
    Opus(Box<SoftOpus>),
    Flac(Box<SoftFlac>),
    Mp3(Box<SoftMp3>),
    Vorbis(Box<SoftVorbis>),
}

impl ADec {
    pub fn sample_rate(&self) -> u32 {
        match self {
            ADec::System(d) => d.sample_rate(),
            ADec::Opus(_) => OPUS_RATE,
            ADec::Flac(d) => d.rate,
            ADec::Mp3(d) => d.rate,
            ADec::Vorbis(d) => d.dec.ident().sample_rate,
        }
    }

    pub fn channels(&self) -> u32 {
        match self {
            ADec::System(d) => d.channels(),
            ADec::Opus(d) => d.dec.channels() as u32,
            ADec::Flac(d) => d.channels,
            ADec::Mp3(d) => d.channels,
            ADec::Vorbis(d) => d.dec.ident().channels as u32,
        }
    }

    /// `false` si hay que sacar antes lo decodificado.
    pub fn push(&mut self, p: &Packet) -> io::Result<bool> {
        match self {
            ADec::System(d) => d.push(p),
            ADec::Opus(d) => d.push(&p.to_vec()?, p.time, p.discard),
            ADec::Flac(d) => d.push(&p.to_vec()?, p.time),
            ADec::Mp3(d) => d.push(&p.to_vec()?, p.time),
            ADec::Vorbis(d) => d.push(&p.to_vec()?, p.time, p.discard),
        }
    }

    pub fn drain(&mut self) {
        if let ADec::System(d) = self {
            d.drain();
        }
    }

    pub fn flush(&mut self) {
        match self {
            ADec::System(d) => d.flush(),
            ADec::Opus(d) => d.flush(),
            ADec::Flac(d) => d.ready = None,
            ADec::Mp3(d) => {
                d.dec.reset();
                d.ready = None;
            }
            ADec::Vorbis(d) => {
                d.dec.reset();
                d.ready = None;
            }
        }
    }

    /// Anade a `out` el siguiente trozo (entrelazado, [`ADec::channels`] canales); `None` si hace
    /// falta mas entrada.
    pub fn pull(&mut self, out: &mut Vec<f32>) -> io::Result<Option<AudioChunk>> {
        match self {
            ADec::System(d) => d.pull(out),
            ADec::Opus(d) => Ok(d.pull(out)),
            ADec::Flac(d) => Ok(take(&mut d.ready, out)),
            ADec::Mp3(d) => Ok(take(&mut d.ready, out)),
            ADec::Vorbis(d) => Ok(take(&mut d.ready, out)),
        }
    }
}

/// Saca el trozo decodificado sin entregar, con sus muestras al final de `out`.
fn take(ready: &mut Option<(AudioChunk, Vec<f32>)>, out: &mut Vec<f32>) -> Option<AudioChunk> {
    ready.take().map(|(chunk, pcm)| {
        out.extend_from_slice(&pcm);
        chunk
    })
}

/// Canales como mucho.
const MAX_CHANNELS: usize = 8;

/// Para cada numero de canales, que canal de Vorbis (y de Opus, que usa su orden) va en cada
/// sitio del orden habitual (L, R, C, LFE, traseros, laterales), que es el que espera la mezcla.
const WAVE_ORDER: [&[usize]; MAX_CHANNELS + 1] =
    [&[], &[0], &[0, 1], &[0, 2, 1], &[0, 1, 2, 3], &[0, 2, 1, 3, 4], &[0, 2, 1, 5, 3, 4], &[0, 2, 1, 6, 5, 3, 4], &[0, 2, 1, 7, 5, 6, 3, 4]];

/// Pasa muestras entrelazadas del orden de Vorbis al habitual.
fn wave_order(pcm: &mut [f32], channels: usize) {
    if !(3..=MAX_CHANNELS).contains(&channels) {
        return;
    }
    let mut frame = [0.0; MAX_CHANNELS];
    for f in pcm.chunks_exact_mut(channels) {
        frame[..channels].copy_from_slice(f);
        for (out, &from) in f.iter_mut().zip(WAVE_ORDER[channels]) {
            *out = frame[from];
        }
    }
}

/// Vorbis con el decodificador propio.
pub struct SoftVorbis {
    dec: vorbis::Decoder,
    ready: Option<(AudioChunk, Vec<f32>)>,
}

impl SoftVorbis {
    /// `config`: las tres cabeceras como el `CodecPrivate` de Matroska (encaje de Xiph).
    pub fn new(config: &[u8]) -> io::Result<SoftVorbis> {
        let [ident, comment, setup] = rsm_media::webm::xiph_headers(config).ok_or_else(|| invalid("cabeceras de Vorbis invalidas"))?;
        let ident = vorbis::Ident::parse(&ident)
            .filter(|i| i.channels <= MAX_CHANNELS && vorbis::is_comment(&comment))
            .ok_or_else(|| invalid("cabecera de Vorbis invalida"))?;
        let mut setup = vorbis::Setup::parse(&ident, &setup).map_err(|_| invalid("configuracion de Vorbis invalida"))?;
        setup.precompute_vectors(1 << 16);
        Ok(SoftVorbis { dec: vorbis::Decoder::new(ident, setup), ready: None })
    }

    /// Un paquete da las muestras que solapan con el anterior: el primero tras empezar o saltar no
    /// da ninguna. `discard` (ticks) es lo que sobra al final.
    fn push(&mut self, data: &[u8], time: i64, discard: i64) -> io::Result<bool> {
        if self.ready.is_some() {
            return Ok(false);
        }
        // Un paquete que no se puede decodificar se salta.
        let Ok(n) = self.dec.decode(data) else { return Ok(true) };
        let channels = self.dec.ident().channels;
        let tail = (i128::from(discard.max(0)) * i128::from(self.dec.ident().sample_rate) + i128::from(TICKS_PER_SECOND) / 2) / i128::from(TICKS_PER_SECOND);
        let frames = n - usize::try_from(tail).unwrap_or(usize::MAX).min(n);
        if frames > 0 {
            let mut pcm = vec![0.0; frames * channels];
            for c in 0..channels {
                for (out, &s) in pcm[c..].iter_mut().step_by(channels).zip(self.dec.channel(c)) {
                    *out = s;
                }
            }
            wave_order(&mut pcm, channels);
            self.ready = Some((AudioChunk { time, frames }, pcm));
        }
        Ok(true)
    }
}

/// MP3 suelto (capa III) con el decodificador propio: cada paquete es una trama entera.
pub struct SoftMp3 {
    dec: mp3::Decoder,
    rate: u32,
    channels: u32,
    ready: Option<(AudioChunk, Vec<f32>)>,
}

impl SoftMp3 {
    pub fn new(rate: u32, channels: u32) -> io::Result<SoftMp3> {
        if rate == 0 || !(1..=2).contains(&channels) {
            return Err(invalid("formato de MP3 invalido"));
        }
        Ok(SoftMp3 { dec: mp3::Decoder::new(), rate, channels, ready: None })
    }

    fn push(&mut self, data: &[u8], time: i64) -> io::Result<bool> {
        if self.ready.is_some() {
            return Ok(false);
        }
        let h = mp3::Header::parse(data).ok_or_else(|| invalid("trama MP3 invalida"))?;
        // La pista dice el formato: una trama de otro es de otra configuracion.
        if h.sample_rate != self.rate || h.channels() != self.channels as usize {
            return Err(invalid("trama MP3 de otro formato"));
        }
        let mut pcm = vec![0.0; h.samples() * h.channels()];
        let frames = match self.dec.decode(data, &mut pcm) {
            Ok(n) => n,
            // Una trama rota sale como silencio, para no mover el tiempo.
            Err(_) => h.samples(),
        };
        pcm.truncate(frames * h.channels());
        self.ready = Some((AudioChunk { time, frames }, pcm));
        Ok(true)
    }
}

/// FLAC en un contenedor que separa las tramas (MP4): cada paquete es una trama.
pub struct SoftFlac {
    /// Se crea con `STREAMINFO` o, si no se tiene, con lo que dice la primera trama.
    dec: Option<flac::Decoder>,
    rate: u32,
    channels: u32,
    ready: Option<(AudioChunk, Vec<f32>)>,
}

/// Lo que dice el contenedor de un flujo de FLAC cuando no se tiene su `STREAMINFO`: cada trama
/// repite la frecuencia, los canales y los bits; `rate`, `channels` y 16 bits solo valen para la
/// que no lo haga.
fn info_from_frame(data: &[u8], rate: u32, channels: u32) -> Option<flac::StreamInfo> {
    let h = flac::FrameHeader::parse(data)?;
    Some(flac::StreamInfo {
        min_block: 16,
        max_block: 65_535,
        sample_rate: if h.sample_rate == 0 { rate } else { h.sample_rate },
        channels: if h.assignment < 8 { h.channels() } else { channels.max(2) as usize },
        bits_per_sample: if h.bits_per_sample == 0 { 16 } else { h.bits_per_sample },
        total_samples: 0,
    })
}

impl SoftFlac {
    /// Con el bloque `STREAMINFO` del contenedor.
    pub fn new(info: &[u8]) -> io::Result<SoftFlac> {
        let info = flac::StreamInfo::parse(info).filter(|i| i.channels <= flac::MAX_CHANNELS).ok_or_else(|| invalid("STREAMINFO invalido"))?;
        let (rate, channels) = (info.sample_rate, info.channels as u32);
        Ok(SoftFlac { dec: Some(flac::Decoder::new(info)), rate, channels, ready: None })
    }

    /// Sin el: con la frecuencia y los canales que dice el contenedor.
    pub fn headerless(rate: u32, channels: u32) -> io::Result<SoftFlac> {
        if rate == 0 || channels == 0 || channels as usize > flac::MAX_CHANNELS {
            return Err(invalid("formato de FLAC invalido"));
        }
        Ok(SoftFlac { dec: None, rate, channels, ready: None })
    }

    fn push(&mut self, data: &[u8], time: i64) -> io::Result<bool> {
        if self.ready.is_some() {
            return Ok(false);
        }
        if self.dec.is_none() {
            let info = info_from_frame(data, self.rate, self.channels).ok_or_else(|| invalid("trama FLAC invalida"))?;
            (self.rate, self.channels) = (info.sample_rate, info.channels as u32);
            self.dec = Some(flac::Decoder::new(info));
        }
        let Some(dec) = &mut self.dec else { return Err(invalid("sin decodificador FLAC")) };
        // El contenedor ya separa las tramas: un CRC que no cuadra no la descarta.
        let (_, frames) = dec.decode(data, false).map_err(|_| invalid("trama FLAC invalida"))?;
        let (channels, scale) = (dec.info().channels, 1.0 / (1u64 << (dec.info().bits_per_sample.clamp(1, 32) - 1)) as f32);
        let mut pcm = vec![0.0; frames * channels];
        for c in 0..channels {
            for (out, &s) in pcm[c..].iter_mut().step_by(channels).zip(dec.channel(c)) {
                *out = s as f32 * scale;
            }
        }
        self.ready = Some((AudioChunk { time, frames }, pcm));
        Ok(true)
    }
}

pub struct SoftOpus {
    dec: MultiDecoder,
    /// Trozo decodificado sin entregar.
    ready: Option<(AudioChunk, Vec<f32>)>,
    /// Aun no se ha decodificado nada desde el principio o un salto.
    fresh: bool,
    /// Muestras del retardo del codificador que faltan por descartar (puede pasar de un paquete).
    skip: usize,
    /// Tiempo del primer paquete desde el principio o el salto, y muestras entregadas desde
    /// entonces: como en Chrome (`AudioDiscardHelper`), lo que sale va seguido desde ahi y lo
    /// descartado al principio no cuenta.
    base: i64,
    emitted: u64,
    pcm: Vec<f32>,
}

fn invalid(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

impl SoftOpus {
    /// `config`: la `CodecPrivate` de la pista (`OpusHead`).
    pub fn new(config: &[u8]) -> io::Result<SoftOpus> {
        let head = Head::parse(config).ok_or_else(|| invalid("OpusHead invalido"))?;
        let channels = head.channels;
        Ok(SoftOpus { dec: MultiDecoder::new(head), ready: None, fresh: true, skip: 0, base: 0, emitted: 0, pcm: vec![0.0; MAX_PACKET_SAMPLES * channels] })
    }

    /// `time` y `discard` (lo que sobra al final) en ticks de [`TICKS_PER_SECOND`].
    fn push(&mut self, data: &[u8], time: i64, discard: i64) -> io::Result<bool> {
        if self.ready.is_some() {
            return Ok(false);
        }
        let n = self.dec.decode(data, &mut self.pcm).map_err(|_| invalid("paquete Opus invalido"))?;
        let ch = self.dec.channels();
        // Al empezar y tras cada salto (el decodificador vuelve de cero), como Chrome: el retardo
        // del codificador no se oye.
        if std::mem::replace(&mut self.fresh, false) {
            (self.skip, self.base, self.emitted) = (self.dec.head().pre_skip, time, 0);
        }
        let skip = self.skip.min(n);
        self.skip -= skip;
        // Redondeado como Chrome (`AudioDiscardHelper::TimeDeltaToFrames`).
        let tail = (i128::from(discard.max(0)) * i128::from(OPUS_RATE) + i128::from(TICKS_PER_SECOND) / 2) / i128::from(TICKS_PER_SECOND);
        let end = n - usize::try_from(tail).unwrap_or(usize::MAX).min(n - skip);
        if skip < end {
            let after = i64::try_from(i128::from(self.emitted) * i128::from(TICKS_PER_SECOND) / i128::from(OPUS_RATE)).unwrap_or(i64::MAX);
            let mut pcm = self.pcm[skip * ch..end * ch].to_vec();
            wave_order(&mut pcm, ch);
            self.ready = Some((AudioChunk { time: self.base.saturating_add(after), frames: end - skip }, pcm));
            self.emitted += (end - skip) as u64;
        }
        Ok(true)
    }

    fn pull(&mut self, out: &mut Vec<f32>) -> Option<AudioChunk> {
        let (chunk, pcm) = self.ready.take()?;
        out.extend_from_slice(&pcm);
        Some(chunk)
    }

    fn flush(&mut self) {
        self.dec.reset();
        self.ready = None;
        self.fresh = true;
        self.skip = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cabecera Opus de familia 0.
    fn head(channels: u8, pre_skip: u16) -> Vec<u8> {
        let mut h = b"OpusHead".to_vec();
        h.extend_from_slice(&[1, channels]);
        h.extend_from_slice(&pre_skip.to_le_bytes());
        h.extend_from_slice(&48_000u32.to_le_bytes());
        h.extend_from_slice(&[0, 0, 0]);
        h
    }

    /// Paquete CELT de 20 ms en silencio (TOC 0xF8 mono / 0xFC estereo, sin datos).
    fn silence(stereo: bool) -> Vec<u8> {
        vec![if stereo { 0xFC } else { 0xF8 }]
    }

    /// El retardo del codificador se descarta al empezar y tras cada salto, y lo que sale va
    /// seguido desde el tiempo del primer paquete (como Chrome: YouTube pone sus paquetes de
    /// 20 ms a 0, 21, 41... ms y se oyen sin huecos).
    #[test]
    fn skips_the_encoder_delay_after_every_reset() {
        let mut d = SoftOpus::new(&head(2, 312)).unwrap();
        let mut out = Vec::new();
        assert!(d.push(&silence(true), 0, 0).unwrap());
        assert!(!d.push(&silence(true), 210_000, 0).unwrap(), "sin sacar lo anterior no entra mas");
        let c = d.pull(&mut out).unwrap();
        assert_eq!((c.frames, c.time, out.len()), (960 - 312, 0, (960 - 312) * 2));
        assert!(d.push(&silence(true), 210_000, 0).unwrap());
        let c = d.pull(&mut out).unwrap();
        assert_eq!((c.frames, c.time), (960, 135_000), "seguido de lo anterior: 648 muestras");
        // Tras un salto a la mitad, igual.
        d.flush();
        assert!(d.push(&silence(true), 5_000_000, 0).unwrap());
        let c = d.pull(&mut out).unwrap();
        assert_eq!((c.frames, c.time), (960 - 312, 5_000_000));
        assert!(d.pull(&mut out).is_none());
        // Sin desbordar al final de la escala.
        d.flush();
        assert!(d.push(&silence(true), i64::MAX - 1, 0).unwrap());
        assert!(d.push(&silence(true), 0, 0).is_ok());
        assert_eq!(d.pull(&mut out).unwrap().time, i64::MAX - 1);
        assert!(d.push(&silence(true), 0, 0).unwrap());
        assert_eq!(d.pull(&mut out).unwrap().time, i64::MAX);
    }

    /// CELT con bytes cualesquiera tras el TOC se decodifica (ruido): asi lo usa la prueba de
    /// extremo a extremo, que no tiene codificador.
    #[test]
    fn arbitrary_celt_payloads_decode_to_sound() {
        let mut d = SoftOpus::new(&head(2, 0)).unwrap();
        let mut x = 0x2545_F491_u32;
        let mut energy = 0.0f64;
        let mut out = Vec::new();
        for i in 0..50 {
            let mut p = vec![0xFC];
            p.extend((0..80).map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            }));
            assert!(d.push(&p, i * 200_000, 0).unwrap());
            out.clear();
            assert_eq!(d.pull(&mut out).unwrap().frames, 960);
            energy += out.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
        }
        assert!(energy / (50.0 * 1920.0) > 1e-4, "{energy}");
    }

    /// El `DiscardPadding` quita muestras del final del paquete (redondeadas a la mas cercana);
    /// si pasa del paquete, lo deja vacio. Junto al retardo inicial, se suman.
    /// Una trama de FLAC de 192 muestras estereo de 16 bits a 48 kHz, con subtramas constantes.
    fn flac_frame(left: i16, right: i16) -> Vec<u8> {
        let mut f = vec![0xFF, 0xF8, 0x1A, 0x18, 0];
        f.push(flac::crc8(&f));
        for v in [left, right] {
            f.push(0);
            f.extend_from_slice(&v.to_be_bytes());
        }
        let crc = flac::crc16(&f);
        f.extend_from_slice(&crc.to_be_bytes());
        f
    }

    #[test]
    fn flac_frames_with_and_without_streaminfo() {
        let mut info = [0u8; 34];
        info[..4].copy_from_slice(&[0, 192, 0, 192]);
        // 48000 Hz, 2 canales, 16 bits.
        info[10..14].copy_from_slice(&[0x0B, 0xB8, 0x02, 0xF0]);
        for mut d in [SoftFlac::new(&info).unwrap(), SoftFlac::headerless(48_000, 2).unwrap()] {
            assert!(d.push(&flac_frame(16_384, -8_192), 7).unwrap());
            assert!(!d.push(&flac_frame(0, 0), 8).unwrap(), "antes hay que sacar lo decodificado");
            let mut a = ADec::Flac(Box::new(d));
            assert_eq!((a.sample_rate(), a.channels()), (48_000, 2));
            let mut out = Vec::new();
            let c = a.pull(&mut out).unwrap().unwrap();
            assert_eq!((c.time, c.frames, out.len()), (7, 192, 384));
            assert!(out.chunks(2).all(|s| s == [0.5, -0.25]));
        }
        assert!(SoftFlac::new(&info[..20]).is_err());
        assert!(SoftFlac::headerless(0, 2).is_err());
        assert!(SoftFlac::headerless(48_000, 9).is_err());
        assert!(SoftFlac::headerless(48_000, 2).unwrap().push(b"nada de nada", 0).is_err());
    }

    #[test]
    fn mp3_frames_keep_their_time_and_length() {
        // MPEG-1 capa III a 48 kHz estereo, 128 kb/s: 384 bytes y 1152 muestras; a ceros, silencio.
        let mut frame = vec![0xFF, 0xFB, 0x94, 0x00];
        frame.resize(384, 0);
        let mut d = SoftMp3::new(48_000, 2).unwrap();
        assert!(d.push(&frame, 5).unwrap());
        assert!(!d.push(&frame, 6).unwrap(), "antes hay que sacar lo decodificado");
        let mut a = ADec::Mp3(Box::new(d));
        assert_eq!((a.sample_rate(), a.channels()), (48_000, 2));
        let mut out = Vec::new();
        let c = a.pull(&mut out).unwrap().unwrap();
        assert_eq!((c.time, c.frames, out.len()), (5, 1152, 2304));
        assert!(out.iter().all(|&s| s == 0.0));
        // Otra frecuencia, o algo que no es una trama.
        assert!(SoftMp3::new(44_100, 2).unwrap().push(&frame, 0).is_err());
        assert!(SoftMp3::new(48_000, 2).unwrap().push(b"nada de nada", 0).is_err());
        assert!(SoftMp3::new(48_000, 3).is_err());
    }

    #[test]
    fn surround_comes_out_in_the_order_the_mix_expects() {
        // Vorbis y Opus: L, C, R, traseros, LFE. La mezcla: L, R, C, LFE, traseros.
        let mut pcm = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0];
        wave_order(&mut pcm, 6);
        assert_eq!(pcm, [1.0, 3.0, 2.0, 6.0, 4.0, 5.0, 11.0, 13.0, 12.0, 16.0, 14.0, 15.0]);
        let mut stereo = [1.0, 2.0];
        wave_order(&mut stereo, 2);
        assert_eq!(stereo, [1.0, 2.0]);
        assert!(SoftVorbis::new(b"").is_err());
        assert!(SoftVorbis::new(&[2, 1, 1, 0, 0, 0]).is_err());
    }

    #[test]
    fn discard_padding_trims_the_end() {
        let mut d = SoftOpus::new(&head(1, 0)).unwrap();
        let mut out = Vec::new();
        // 10 ms = 480 muestras.
        assert!(d.push(&silence(false), 1_000_000, 100_000).unwrap());
        let c = d.pull(&mut out).unwrap();
        assert_eq!((c.frames, c.time, out.len()), (480, 1_000_000, 480));
        // 1 tick son 0,0048 muestras: nada.
        assert!(d.push(&silence(false), 1_200_000, 1).unwrap());
        assert_eq!(d.pull(&mut out).unwrap().frames, 960);
        assert!(d.push(&silence(false), 1_400_000, 400_000).unwrap());
        assert!(d.pull(&mut out).is_none(), "todo el paquete");
        let mut d = SoftOpus::new(&head(1, 312)).unwrap();
        assert!(d.push(&silence(false), 0, 100_000).unwrap());
        assert_eq!(d.pull(&mut out).unwrap().frames, 960 - 312 - 480);
    }

    /// Un retardo mayor que un paquete se descarta a lo largo de los siguientes.
    #[test]
    fn long_encoder_delay_spans_packets() {
        let mut d = SoftOpus::new(&head(1, 2000)).unwrap();
        let mut out = Vec::new();
        assert!(d.push(&silence(false), 0, 0).unwrap());
        assert!(d.pull(&mut out).is_none(), "960 de 2000");
        assert!(d.push(&silence(false), 200_000, 0).unwrap());
        assert!(d.pull(&mut out).is_none(), "1920 de 2000");
        assert!(d.push(&silence(false), 400_000, 0).unwrap());
        let c = d.pull(&mut out).unwrap();
        assert_eq!((c.frames, c.time), (960 - 80, 0), "lo descartado no cuenta");
    }

    #[test]
    fn rejects_bad_headers_and_packets() {
        assert!(SoftOpus::new(b"OpusHea").is_err());
        assert!(SoftOpus::new(&head(0, 0)).is_err());
        assert!(SoftOpus::new(&head(3, 0)).is_err(), "familia 0 con mas de dos canales");
        let mut d = SoftOpus::new(&head(1, 0)).unwrap();
        // Codigo 3 con 0 tramas.
        assert_eq!(d.push(&[0xFB, 0x00], 0, 0).unwrap_err().kind(), io::ErrorKind::InvalidData);
        let mut a = ADec::Opus(Box::new(SoftOpus::new(&head(1, 0)).unwrap()));
        assert_eq!((a.sample_rate(), a.channels()), (48_000, 1));
        let p = Packet::new(0, &silence(false), 0, 200_000, true).unwrap();
        assert!(a.push(&p).unwrap());
        let mut out = Vec::new();
        assert_eq!(a.pull(&mut out).unwrap().unwrap().frames, 960);
        assert_eq!(out.len(), 960);
        // El relleno del paquete llega al decodificador.
        let mut p = Packet::new(0, &silence(false), 200_000, 200_000, true).unwrap();
        p.discard = 100_000;
        assert!(a.push(&p).unwrap());
        assert_eq!(a.pull(&mut out).unwrap().unwrap().frames, 480);
    }
}
