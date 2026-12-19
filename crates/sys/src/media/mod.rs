//! Medios del sistema: demultiplexado y decodificacion por Media Foundation y salida de audio
//! por WASAPI en modo compartido. No hay codecs propios.
//!
//! Los decodificadores son codigo nativo que procesa datos hostiles: este modulo esta pensado
//! para usarse dentro de un proceso aislado ([`crate::sandbox`]). Por eso no consulta el
//! registro ni crea objetos por COM: carga cada DLL de System32 por su nombre.

pub mod audio;
pub(crate) mod com;
mod mf;
mod stream;
mod writer;

pub use com::{error_code, startup_steps};
pub use mf::{
    AudioChunk, AudioDecoder, Codec, ColorMatrix, Container, Demuxed, Demuxer, MAX_AUDIO_CHANNELS, MAX_VIDEO_PIXELS, MAX_VIDEO_SIDE, Packet, PixelLayout,
    StreamInfo, StreamKind, TICKS_PER_SECOND, VideoDecoder, VideoFormat, VideoFrame,
};
pub use stream::ByteSource;
pub use writer::MediaWriter;
