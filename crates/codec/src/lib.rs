//! Compresion y sumas: inflate, zlib, gzip, brotli, zstd, crc32, adler32, base64.
//!
//! Dos formas de uso:
//! * de una vez: [`decompress`] (limite maximo de salida obligatorio);
//! * en streaming: [`Decoder`], al que se le dan trozos de entrada y devuelve
//!   la salida disponible. Es la que usa la red.
//!
//! Toda entrada se trata como hostil: la salida nunca supera `max_output`, no hay
//! recursion y ninguna reserva depende de tamanos declarados en la entrada
//! (salvo la ventana de brotli, acotada a 16 MiB por el propio formato, y la de zstd, a 8 MiB
//! como en Chrome).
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

pub mod base64;
mod bits;
mod brotli;
mod brotli_tables;
pub mod checksum;
mod container;
pub mod deflate;
mod huff;
mod inflate;
mod window;
mod zstd;

pub use checksum::{Adler32, Crc32, adler32, crc32};
pub use container::{Decoder, Status};

/// Formato del flujo comprimido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// DEFLATE crudo (RFC 1951).
    Deflate,
    /// zlib (RFC 1950), con Adler-32.
    Zlib,
    /// gzip (RFC 1952), varios miembros, con CRC-32.
    Gzip,
    /// Brotli (RFC 7932).
    Brotli,
    /// Zstandard (RFC 8878), varias tramas, sin diccionario y con ventana de hasta 8 MiB.
    Zstd,
    /// `Content-Encoding: deflate` real: zlib, o DEFLATE crudo si la cabecera zlib no es valida.
    HttpDeflate,
    /// `Content-Encoding: gzip` como Chrome: un solo miembro, sin comprobar CRC-32 ni longitud;
    /// el pie de 8 bytes se salta (puede faltar) y lo que siga se ignora.
    HttpGzip,
}

/// Errores de descompresion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// La entrada termina antes que el flujo.
    Truncated,
    /// Datos invalidos (motivo corto).
    Corrupt(&'static str),
    /// CRC-32 o Adler-32 no coincide.
    ChecksumMismatch,
    /// La salida superaria `max_output`.
    OutputLimit,
    /// Caracteristica valida pero no soportada.
    Unsupported(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Truncated => write!(f, "flujo truncado"),
            Error::Corrupt(m) => write!(f, "datos corruptos: {m}"),
            Error::ChecksumMismatch => write!(f, "suma de verificacion incorrecta"),
            Error::OutputLimit => write!(f, "limite de salida superado"),
            Error::Unsupported(m) => write!(f, "no soportado: {m}"),
        }
    }
}

impl std::error::Error for Error {}

/// Descomprime `input` entero. Falla con `OutputLimit` si la salida supera `max_output` bytes.
pub fn decompress(format: Format, input: &[u8], max_output: usize) -> Result<Vec<u8>, Error> {
    let (out, r) = decompress_partial(format, input, max_output);
    r.map(|()| out)
}

/// Como [`decompress`], pero devuelve siempre lo descomprimido hasta el punto de fallo
/// junto al resultado (util para imagenes truncadas).
pub fn decompress_partial(format: Format, input: &[u8], max_output: usize) -> (Vec<u8>, Result<(), Error>) {
    let mut out = Vec::new();
    let mut d = Decoder::new(format, max_output);
    let r = d.feed(input, &mut out).and_then(|_| d.finish(&mut out));
    (out, r)
}

/// DEFLATE crudo de una vez.
pub fn inflate(input: &[u8], max_output: usize) -> Result<Vec<u8>, Error> {
    decompress(Format::Deflate, input, max_output)
}

/// zlib de una vez.
pub fn zlib_decompress(input: &[u8], max_output: usize) -> Result<Vec<u8>, Error> {
    decompress(Format::Zlib, input, max_output)
}

/// gzip (multi-miembro) de una vez.
pub fn gzip_decompress(input: &[u8], max_output: usize) -> Result<Vec<u8>, Error> {
    decompress(Format::Gzip, input, max_output)
}

/// Brotli de una vez.
pub fn brotli_decompress(input: &[u8], max_output: usize) -> Result<Vec<u8>, Error> {
    decompress(Format::Brotli, input, max_output)
}

/// Zstandard de una vez.
pub fn zstd_decompress(input: &[u8], max_output: usize) -> Result<Vec<u8>, Error> {
    decompress(Format::Zstd, input, max_output)
}

/// `true` si el error es el de una ventana zstd mayor que la que admite Chrome (8 MiB).
pub fn is_zstd_window_error(e: Error) -> bool {
    e == zstd::WINDOW_TOO_BIG
}
