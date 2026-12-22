//! Audio de un reproductor: AAC (y lo de los archivos) con el decodificador del sistema, Opus de
//! Media Source Extensions con el propio (`rsm-codecs`).
//!
//! Opus sale siempre a 48 kHz. Como Chrome, al empezar y tras cada salto se descartan las muestras de
//! `pre_skip` de la cabecera (`OpusHead`), el retardo del codificador, y al final de cada paquete
//! las de su `DiscardPadding` (el relleno del ultimo).

use rsm_codecs::opus::{Head, MAX_PACKET_SAMPLES, MultiDecoder};
use rsm_sys::media::{AudioChunk, AudioDecoder, Packet, TICKS_PER_SECOND};
use std::io;

/// Frecuencia de salida de Opus.
const OPUS_RATE: u32 = 48_000;

/// Un decodificador de audio de cualquiera de los dos.
pub enum ADec {
    System(AudioDecoder),
    Opus(Box<SoftOpus>),
}

impl ADec {
    pub fn sample_rate(&self) -> u32 {
        match self {
            ADec::System(d) => d.sample_rate(),
            ADec::Opus(_) => OPUS_RATE,
        }
    }

    pub fn channels(&self) -> u32 {
        match self {
            ADec::System(d) => d.channels(),
            ADec::Opus(d) => d.dec.channels() as u32,
        }
    }

    /// `false` si hay que sacar antes lo decodificado.
    pub fn push(&mut self, p: &Packet) -> io::Result<bool> {
        match self {
            ADec::System(d) => d.push(p),
            ADec::Opus(d) => d.push(&p.to_vec()?, p.time, p.discard),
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
        }
    }

    /// Anade a `out` el siguiente trozo (entrelazado, [`ADec::channels`] canales); `None` si hace
    /// falta mas entrada.
    pub fn pull(&mut self, out: &mut Vec<f32>) -> io::Result<Option<AudioChunk>> {
        match self {
            ADec::System(d) => d.pull(out),
            ADec::Opus(d) => Ok(d.pull(out)),
        }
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
            self.ready = Some((AudioChunk { time: self.base.saturating_add(after), frames: end - skip }, self.pcm[skip * ch..end * ch].to_vec()));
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
