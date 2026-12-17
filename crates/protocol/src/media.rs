//! Mensajes entre el navegador y un proceso de medios.
//!
//! El proceso de medios ejecuta los decodificadores del sistema sobre datos hostiles: sus
//! mensajes se validan igual que los de un renderer. Nunca ve URL, cookies ni cabeceras:
//! solo los bytes del medio y ordenes de reproduccion.

use crate::types::{MAX_MEDIA_TICKS, MAX_VIDEO_SIDE, MseOp, PlayerId};
use crate::wire::{Bytes, DecodeError, Reader, Wire, Writer};
use crate::wire_enum;

/// Version de este protocolo.
pub const MEDIA_PROTOCOL_VERSION: u16 = 3;
/// Trozo maximo de datos del medio por mensaje.
pub const MAX_MEDIA_CHUNK: usize = 256 << 10;
/// Mensaje maximo en cualquiera de los dos sentidos.
pub const MAX_MEDIA_MESSAGE: usize = MAX_MEDIA_CHUNK + 1024;
/// Tamano maximo que el proceso de medios puede pedir que se le adelante.
pub const MAX_MEDIA_WINDOW: u64 = 64 << 20;
/// Formatos distintos que se anuncian.
pub const MAX_FORMATS: usize = 64;

wire_enum! {
    /// Del navegador al proceso de medios.
    pub enum ToMedia {
        /// Pide la lista de formatos que este proceso decodifica de verdad.
        Probe = 1 {},
        /// Abre un reproductor. `container`: ver `rsm_media::mime::Container`. `length` < 0:
        /// desconocida. `control` y `audio`: memoria compartida valida en este proceso.
        Open = 2 { player: PlayerId, container: u8, length: i64, seekable: bool, control: u64, audio: u64, audio_len: u64 },
        /// Bytes del medio a partir de `offset`, de la descarga numero `stream` (ver `Want`).
        Data = 3 { player: PlayerId, stream: u32, offset: u64, data: Bytes },
        /// La descarga termino en `offset` (fin del recurso si `error` es falso).
        DataEnd = 4 { player: PlayerId, stream: u32, offset: u64, error: bool },
        /// Memoria de fotogramas para el tamano pedido con `VideoConfig`.
        Frames = 5 { player: PlayerId, handle: u64, len: u64, width: u32, height: u32 },
        Seek = 6 { player: PlayerId, ticks: i64, seq: u32 },
        /// Sin verse el video no se decodifica imagen.
        Visible = 7 { player: PlayerId, visible: bool },
        Close = 8 { player: PlayerId },
        Shutdown = 9 {},
        /// Abre un reproductor de Media Source Extensions: los datos llegan con `Mse`.
        OpenMse = 10 { player: PlayerId, control: u64, audio: u64, audio_len: u64 },
        Mse = 11 { player: PlayerId, op: MseOp },
    }
}

wire_enum! {
    /// Del proceso de medios al navegador. Todo se valida como hostil.
    pub enum FromMedia {
        Hello = 1 { version: u16 },
        /// Respuesta a `Probe`: nombres de contenedores y codecs disponibles.
        Formats = 2 { formats: Vec<String> },
        /// Admite recibir bytes hasta `upto`. Si `stream` es el de la descarga en curso, solo
        /// la amplia; si es otro, empieza una descarga con ese numero desde `offset`.
        Want = 3 { player: PlayerId, stream: u32, offset: u64, upto: u64 },
        /// Necesita memoria de fotogramas para video de este tamano.
        VideoConfig = 4 { player: PlayerId, width: u32, height: u32 },
        Metadata = 5 { player: PlayerId, duration: i64, width: u32, height: u32, has_audio: bool, has_video: bool },
        Ready = 6 { player: PlayerId, state: u8 },
        /// Tramos de bytes que tiene en memoria.
        Buffered = 7 { player: PlayerId, ranges: Vec<(u64, u64)> },
        Seeked = 8 { player: PlayerId, seq: u32, ticks: i64 },
        Ended = 9 { player: PlayerId },
        Error = 10 { player: PlayerId, code: u8, message: String },
        /// Hay un fotograma nuevo publicado en la memoria compartida.
        Frame = 11 { player: PlayerId },
    }
}

fn check(ok: bool, what: &'static str) -> Result<(), DecodeError> {
    if ok { Ok(()) } else { Err(DecodeError::BadValue(what)) }
}

fn side(v: u32) -> bool {
    (1..=MAX_VIDEO_SIDE).contains(&v)
}

impl ToMedia {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(MEDIA_PROTOCOL_VERSION);
        self.put(&mut w);
        w.buf
    }

    pub fn decode(data: &[u8]) -> Result<ToMedia, DecodeError> {
        if data.len() > MAX_MEDIA_MESSAGE {
            return Err(DecodeError::TooLong("mensaje"));
        }
        let mut r = Reader::new(data);
        let v = r.u16()?;
        if v != MEDIA_PROTOCOL_VERSION {
            return Err(DecodeError::Version(v));
        }
        let m = ToMedia::get(&mut r)?;
        r.finish()?;
        m.validate()?;
        Ok(m)
    }

    pub fn validate(&self) -> Result<(), DecodeError> {
        match self {
            ToMedia::Open { length, audio_len, .. } => check(*length >= -1 && *audio_len <= 64 << 20, "apertura"),
            ToMedia::OpenMse { audio_len, .. } => check(*audio_len <= 64 << 20, "apertura"),
            ToMedia::Mse { op, .. } => check(op.is_valid(), "MediaSource"),
            ToMedia::Data { data, .. } => check(data.0.len() <= MAX_MEDIA_CHUNK, "trozo"),
            ToMedia::Frames { len, width, height, .. } => check(side(*width) && side(*height) && *len <= 1 << 30, "fotogramas"),
            ToMedia::Seek { ticks, .. } => check((0..=MAX_MEDIA_TICKS).contains(ticks), "salto"),
            _ => Ok(()),
        }
    }
}

impl FromMedia {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(MEDIA_PROTOCOL_VERSION);
        self.put(&mut w);
        w.buf
    }

    /// Decodifica y valida un mensaje del proceso de medios (hostil).
    pub fn decode(data: &[u8]) -> Result<FromMedia, DecodeError> {
        if data.len() > MAX_MEDIA_MESSAGE {
            return Err(DecodeError::TooLong("mensaje"));
        }
        let mut r = Reader::new(data);
        let v = r.u16()?;
        if v != MEDIA_PROTOCOL_VERSION {
            return Err(DecodeError::Version(v));
        }
        let m = FromMedia::get(&mut r)?;
        r.finish()?;
        m.validate()?;
        Ok(m)
    }

    pub fn validate(&self) -> Result<(), DecodeError> {
        match self {
            FromMedia::Formats { formats } => check(formats.len() <= MAX_FORMATS && formats.iter().all(|f| f.len() <= 32 && f.bytes().all(|b| b.is_ascii_alphanumeric())), "formatos"),
            FromMedia::Want { offset, upto, .. } => check(offset <= upto && upto - offset <= MAX_MEDIA_WINDOW, "ventana"),
            FromMedia::VideoConfig { width, height, .. } => check(side(*width) && side(*height), "tamano de video"),
            FromMedia::Metadata { duration, width, height, .. } => check(*duration >= -1 && *duration <= MAX_MEDIA_TICKS && *width <= MAX_VIDEO_SIDE && *height <= MAX_VIDEO_SIDE, "metadatos"),
            FromMedia::Ready { state, .. } => check((1..=4).contains(state), "estado"),
            FromMedia::Buffered { ranges, .. } => check(ranges.len() <= 16 && ranges.iter().all(|r| r.0 <= r.1), "tramos"),
            FromMedia::Seeked { ticks, .. } => check((0..=MAX_MEDIA_TICKS).contains(ticks), "salto"),
            FromMedia::Error { code, message, .. } => check((2..=4).contains(code) && message.len() <= 256, "error"),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_validation() {
        let to = [
            ToMedia::Probe {},
            ToMedia::Open { player: 3, container: 1, length: -1, seekable: true, control: 7, audio: 8, audio_len: 4096 },
            ToMedia::Data { player: 3, stream: 1, offset: 1 << 40, data: Bytes(vec![1, 2, 3]) },
            ToMedia::DataEnd { player: 3, stream: 1, offset: 9, error: true },
            ToMedia::Frames { player: 3, handle: 5, len: 1 << 20, width: 640, height: 360 },
            ToMedia::Seek { player: 3, ticks: 5, seq: 2 },
            ToMedia::Visible { player: 3, visible: false },
            ToMedia::Close { player: 3 },
            ToMedia::Shutdown {},
        ];
        for m in to {
            assert_eq!(ToMedia::decode(&m.encode()).unwrap(), m);
        }
        let from = [
            FromMedia::Hello { version: MEDIA_PROTOCOL_VERSION },
            FromMedia::Formats { formats: vec!["mp4".into(), "h264".into()] },
            FromMedia::Want { player: 1, stream: 2, offset: 10, upto: 20 },
            FromMedia::VideoConfig { player: 1, width: 1920, height: 1080 },
            FromMedia::Metadata { player: 1, duration: -1, width: 0, height: 0, has_audio: true, has_video: false },
            FromMedia::Ready { player: 1, state: 4 },
            FromMedia::Buffered { player: 1, ranges: vec![(0, 5)] },
            FromMedia::Seeked { player: 1, seq: 1, ticks: 0 },
            FromMedia::Ended { player: 1 },
            FromMedia::Error { player: 1, code: 3, message: "x".into() },
            FromMedia::Frame { player: 1 },
        ];
        for m in from {
            assert_eq!(FromMedia::decode(&m.encode()).unwrap(), m);
        }
        // Lo que un proceso de medios hostil podria intentar.
        for bad in [
            FromMedia::Want { player: 1, stream: 2, offset: 20, upto: 10 },
            FromMedia::Want { player: 1, stream: 2, offset: 0, upto: u64::MAX },
            FromMedia::VideoConfig { player: 1, width: 0, height: 10 },
            FromMedia::VideoConfig { player: 1, width: 100_000, height: 10 },
            FromMedia::Metadata { player: 1, duration: i64::MAX, width: 1, height: 1, has_audio: true, has_video: true },
            FromMedia::Ready { player: 1, state: 9 },
            FromMedia::Buffered { player: 1, ranges: vec![(5, 1)] },
            FromMedia::Error { player: 1, code: 1, message: String::new() },
            FromMedia::Formats { formats: vec!["../x".into()] },
        ] {
            assert!(FromMedia::decode(&bad.encode()).is_err(), "{bad:?}");
        }
        assert!(FromMedia::decode(&[0xFF, 0xFF, 1, 0]).is_err());
        assert!(FromMedia::decode(&FromMedia::Ended { player: 1 }.encode()[..5]).is_err());
    }
}
