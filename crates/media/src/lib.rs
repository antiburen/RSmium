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
//! - [`vp9`]: analisis de VP9 y estado del decodificador para decodificar por hardware (DXVA).
//! - [`webm`]: demultiplexor WebM propio, para los decodificadores propios, y WebM por trozos
//!   para Media Source Extensions ([`webm::stream`]).
//! - [`ogg`]: demultiplexor Ogg propio (paginas y paquetes de un flujo).
//! - [`mp3`]: formato y duracion de un MP3 (para quien no tiene el demultiplexor del sistema).
//! - [`mp4`]: MP4/M4A no fragmentado: la pista de audio y sus muestras, para los decodificadores
//!   propios.
//! - [`adts`]: tramas ADTS de AAC (`.aac`).
//! - [`yuv`]: conversion de 4:2:0 a BGRA.
//! - [`scale`]: coloca un fotograma en su rectangulo de destino, fila a fila.
//! - [`shared`]: formato de la memoria compartida (reloj, fotogramas y audio).
//! - [`audio`]: mezcla a estereo y cambio de velocidad.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

/// Pixeles de un fotograma de video que se decodifica, como mucho (8192x4352, el nivel 6.2 de
/// VP9 y HEVC). Junto al lado maximo de cada codec, acota la memoria de video que un flujo hostil
/// puede reservar.
pub const MAX_VIDEO_PIXELS: u64 = 8192 * 4352;
/// Lado de un fotograma de video que se decodifica, como mucho (el de VP9 y HEVC; nivel 6.2).
pub const MAX_VIDEO_SIDE: u32 = 8192;

/// La proporcion de pixel (ancho, alto) con la que un video de `w`x`h` pixeles se ve con la
/// proporcion `dw`:`dh`, reducida. 1:1 si falta algun dato.
pub fn pixel_aspect_for_display(w: u32, h: u32, dw: u32, dh: u32) -> (u32, u32) {
    let (mut n, mut d) = (u64::from(dw) * u64::from(h), u64::from(dh) * u64::from(w));
    if n == 0 || d == 0 {
        return (1, 1);
    }
    let (mut a, mut b) = (n, d);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    (n, d) = (n / a, d / a);
    while n > u64::from(u32::MAX) || d > u64::from(u32::MAX) {
        (n, d) = ((n / 2).max(1), (d / 2).max(1));
    }
    (n as u32, d as u32)
}

/// Tamano natural (`videoWidth`) de un video de `w`x`h` con pixeles de proporcion `par`, como en
/// Chrome: crece el lado que haga falta, nunca se encoge el otro.
pub fn natural_size(w: u32, h: u32, (n, d): (u32, u32)) -> (u32, u32) {
    if n == 0 || d == 0 || n == d {
        return (w, h);
    }
    let grown = |side: u32, by: u32, over: u32| {
        let v = (u64::from(side) * u64::from(by) + u64::from(over) / 2) / u64::from(over);
        v.clamp(1, u64::from(MAX_VIDEO_SIDE)) as u32
    };
    if n > d { (grown(w, n, d), h) } else { (w, grown(h, d, n)) }
}

pub mod adts;
pub mod audio;
pub mod element;
pub mod fmp4;
pub mod hevc;
pub mod mime;
pub mod mp3;
pub mod mp4;
pub mod mpeg;
pub mod ogg;
pub mod ranges;
pub mod scale;
pub mod shared;
pub mod vp9;
pub mod vtt;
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
