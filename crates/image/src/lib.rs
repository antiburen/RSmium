//! Decodificadores de imagen: PNG/APNG, JPEG, GIF, WebP, BMP e ICO, y codificadores PNG y JPEG. De AVIF
//! se lee el contenedor (dimensiones, transparencia, mosaico, color y transformaciones), pero
//! aun no hay decodificador de AV1: `decode` da [`Error::Unsupported`].
//!
//! Todo se decodifica a RGBA8 con alfa premultiplicado. La entrada es hostil: las
//! dimensiones declaradas se comparan con [`Limits`] antes de reservar nada, y las
//! imagenes truncadas devuelven lo decodificado hasta el punto de corte
//! (`Image::complete == false`).
//!
//! * [`detect`]: formato por firma.
//! * [`read_info`]: dimensiones sin decodificar.
//! * [`decode`] / [`decode_scaled`]: primer fotograma; el escalado 1/2, 1/4 y 1/8 es
//!   nativo en JPEG (IDCT reducida) y por promedio en el resto.
//! * [`Animation`]: fotogramas bajo demanda sobre un unico lienzo.
//! * [`encode_png`]: codificador PNG para capturas; [`encode_jpeg`]: JPEG baseline para el lienzo.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(
    clippy::needless_range_loop,
    clippy::collapsible_if,
    clippy::collapsible_else_if,
    clippy::manual_is_multiple_of,
    clippy::chunks_exact_to_as_chunks,
    clippy::manual_range_contains,
    clippy::int_plus_one,
    clippy::too_many_arguments
)]

mod anim;
mod avif;
mod bmp;
mod common;
mod gif;
mod ico;
mod jpeg;
mod jpeg_enc;
mod png;
mod png_enc;
mod vp8;
mod vp8_tables;
mod vp8l;
mod vp8l_tables;
mod webp;
mod yuv;

pub use anim::{Animation, Frame};
pub use common::{Image, Limits};
pub use jpeg_enc::{DEFAULT_JPEG_QUALITY, encode_jpeg};
pub use png_enc::{PixelFormat, encode_png};

/// Formatos reconocidos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    Gif,
    WebP,
    Bmp,
    Ico,
    Avif,
}

/// Errores de decodificacion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Firma desconocida.
    UnknownFormat,
    /// Datos invalidos y nada aprovechable.
    Corrupt(&'static str),
    /// Termina antes de decodificar nada.
    Truncated,
    /// Valido pero fuera de lo soportado.
    Unsupported(&'static str),
    /// Supera [`Limits`].
    TooLarge,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::UnknownFormat => write!(f, "formato de imagen desconocido"),
            Error::Corrupt(m) => write!(f, "imagen corrupta: {m}"),
            Error::Truncated => write!(f, "imagen truncada"),
            Error::Unsupported(m) => write!(f, "no soportado: {m}"),
            Error::TooLarge => write!(f, "imagen demasiado grande"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rsm_codec::Error> for Error {
    fn from(e: rsm_codec::Error) -> Error {
        match e {
            rsm_codec::Error::Truncated => Error::Truncated,
            rsm_codec::Error::OutputLimit => Error::TooLarge,
            rsm_codec::Error::Unsupported(m) => Error::Unsupported(m),
            _ => Error::Corrupt("flujo comprimido"),
        }
    }
}

/// Datos de cabecera, sin decodificar pixeles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub format: Format,
    /// Dimensiones tal y como se mostraran (con la orientacion EXIF ya aplicada).
    pub width: u32,
    pub height: u32,
    /// El formato puede llevar transparencia.
    pub has_alpha: bool,
    /// Tiene mas de un fotograma (o lo declara).
    pub animated: bool,
    /// Orientacion EXIF 1..=8 (1 si no hay).
    pub orientation: u8,
}

/// Hilos de mas que puede usar la decodificacion de una imagen; 0 es el valor por defecto.
static DECODE_THREADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Por defecto: los nucleos de la maquina, hasta este tope.
pub const DEFAULT_MAX_DECODE_THREADS: usize = 4;

/// Hilos que puede usar cada decodificacion, ella incluida (de momento, las teselas y los filtros
/// de AV1 en AVIF); `0` vuelve al valor por defecto, los nucleos de la maquina hasta
/// [`DEFAULT_MAX_DECODE_THREADS`]. Cada hilo de mas cuenta su memoria en `Limits::max_bytes`, y
/// las imagenes pequenas usan uno solo.
pub fn set_decode_threads(threads: usize) {
    DECODE_THREADS.store(threads, std::sync::atomic::Ordering::Relaxed);
}

/// Hilos que usara cada decodificacion (ver [`set_decode_threads`]).
pub fn decode_threads() -> usize {
    match DECODE_THREADS.load(std::sync::atomic::Ordering::Relaxed) {
        0 => std::thread::available_parallelism().map_or(1, |n| n.get()).min(DEFAULT_MAX_DECODE_THREADS),
        n => n,
    }
}

/// Identifica el formato por su firma.
pub fn detect(data: &[u8]) -> Option<Format> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(Format::Png)
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(Format::Jpeg)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some(Format::Gif)
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some(Format::WebP)
    } else if data.starts_with(&[0, 0, 1, 0]) && data.len() >= 6 && data[4] != 0 && data[5] == 0 {
        Some(Format::Ico)
    } else if data.len() >= 14 && data.starts_with(b"BM") {
        Some(Format::Bmp)
    } else if avif::is_avif(data) {
        Some(Format::Avif)
    } else {
        None
    }
}

/// Lee dimensiones y propiedades sin decodificar pixeles.
pub fn read_info(data: &[u8]) -> Result<Info, Error> {
    match detect(data).ok_or(Error::UnknownFormat)? {
        Format::Png => png::info(data),
        Format::Jpeg => jpeg::info(data),
        Format::Gif => gif::info(data),
        Format::WebP => webp::info(data),
        Format::Bmp => bmp::info(data),
        Format::Ico => ico::info(data),
        Format::Avif => avif::public_info(data),
    }
}

/// Decodifica el primer fotograma a RGBA8 premultiplicado.
pub fn decode(data: &[u8], limits: &Limits) -> Result<Image, Error> {
    match detect(data).ok_or(Error::UnknownFormat)? {
        Format::Png => png::decode(data, limits),
        Format::Jpeg => jpeg::decode(data, limits, 1),
        Format::Gif => gif::decode(data, limits),
        Format::WebP => webp::decode(data, limits),
        Format::Bmp => bmp::decode(data, limits),
        Format::Ico => ico::decode(data, limits),
        Format::Avif => avif::decode_with(data, limits, &mut avif::av1),
    }
}

/// Decodifica reducida por `denom` (1, 2, 4 u 8); el tamano resultante es `ceil(dim / denom)`.
/// En JPEG se usa IDCT reducida (mucho mas rapida); en los demas se promedia tras decodificar.
pub fn decode_scaled(data: &[u8], limits: &Limits, denom: u8) -> Result<Image, Error> {
    let denom = match denom {
        1 | 2 | 4 | 8 => denom,
        _ => return Err(Error::Unsupported("factor de reduccion")),
    };
    if detect(data) == Some(Format::Jpeg) {
        return jpeg::decode(data, limits, denom);
    }
    let img = decode(data, limits)?;
    Ok(if denom == 1 { img } else { common::box_downscale(img, denom as u32) })
}
