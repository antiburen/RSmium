//! Reproduccion de medios: todo lo que no depende del sistema operativo.
//!
//! Los codecs son los de Windows (Media Foundation, en `rsm-sys`) y se ejecutan en un proceso
//! de medios aislado; aqui vive la logica que comparten el renderer, el navegador y ese proceso:
//!
//! - [`element`]: maquina de estados de `HTMLMediaElement` (eventos en su orden, promesas de
//!   `play()`, politica de reproduccion automatica), sin DOM ni scripts.
//! - [`ranges`]: los tramos de `TimeRanges`.
//! - [`mime`]: contenedores, codecs, deteccion por contenido y `canPlayType`.
//! - [`fmp4`]: MP4 fragmentado para Media Source Extensions.
//! - [`hevc`]: analisis de HEVC y estado del decodificador para decodificar por hardware (DXVA).
//! - [`webm`]: demultiplexor WebM propio, para los decodificadores propios.
//! - [`ogg`]: demultiplexor Ogg propio (paginas y paquetes de un flujo).
//! - [`mp3`]: formato y duracion de un MP3 (para quien no tiene el demultiplexor del sistema).
//! - [`mp4`]: MP4/M4A no fragmentado: la pista de audio y sus muestras, para los decodificadores
//!   propios.
//! - [`adts`]: tramas ADTS de AAC (`.aac`).
//! - [`yuv`]: conversion de 4:2:0 a BGRA.
//! - [`scale`]: coloca un fotograma en su rectangulo de destino, fila a fila.
//! - [`shared`]: formato de la memoria compartida (reloj, fotogramas y audio).
//! - [`audio`]: mezcla a estereo y cambio de velocidad.

pub mod adts;
pub mod audio;
pub mod element;
pub mod fmp4;
pub mod hevc;
pub mod mime;
pub mod mp3;
pub mod mp4;
pub mod ogg;
pub mod ranges;
pub mod scale;
pub mod shared;
pub mod webm;
pub mod yuv;

/// Unidades de tiempo de los medios por segundo (100 ns).
pub const TICKS: i64 = 10_000_000;

/// Segundos a unidades de 100 ns, saturando y sin NaN.
pub fn to_ticks(seconds: f64) -> i64 {
    if seconds.is_nan() { 0 } else { (seconds * TICKS as f64).clamp(0.0, 9.0e18) as i64 }
}

pub fn to_seconds(ticks: i64) -> f64 {
    ticks as f64 / TICKS as f64
}
