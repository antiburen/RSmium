//! URL Standard (WHATWG), origenes, IDNA y percent-encoding
//!
//! - [`Url`]: analisis con todos los estados, setters de la interfaz URL, resolucion relativa
//!   y serializacion.
//! - [`Host`]: dominios (IDNA UTS #46), IPv4, IPv6, opacos y vacios.
//! - [`Origin`] y [`Site`]: origenes (tambien opacos), same-site con eTLD+1 ([`psl`]).
//! - [`UrlSearchParams`] y [`form_urlencoded`].
//! - [`ua`]: agente de usuario que anuncian la red y `navigator` (una sola fuente).

use std::fmt;

mod host;
pub mod idna;
mod origin;
mod parser;
pub mod percent;
pub mod psl;
mod search_params;
pub mod ua;
mod url;

pub use host::Host;
pub use origin::{Origin, Site};
pub use parser::{default_port, is_special_scheme};
pub use search_params::{UrlSearchParams, form_urlencoded};
pub use url::Url;

/// Longitud maxima, en bytes, de una cadena que se analiza como URL (como Chromium: 2 MiB).
pub const MAX_INPUT_LEN: usize = 2 * 1024 * 1024;

/// Longitud maxima de una URL serializada; la codificacion puede triplicar la entrada.
pub const MAX_SERIALIZED_LEN: usize = 32 * 1024 * 1024;

/// Errores de analisis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// Host vacio donde no se admite.
    EmptyHost,
    /// Falta el host tras `//` o tras credenciales.
    HostMissing,
    /// Dominio invalido (IDNA o caracter prohibido).
    InvalidDomain,
    InvalidIpv4Address,
    InvalidIpv6Address,
    InvalidPort,
    InvalidScheme,
    /// URL relativa sin base (o con base de ruta opaca).
    RelativeUrlWithoutBase,
    /// Entrada o resultado por encima de los limites.
    TooLong,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ParseError::EmptyHost => "host vacio",
            ParseError::HostMissing => "falta el host",
            ParseError::InvalidDomain => "dominio invalido",
            ParseError::InvalidIpv4Address => "direccion IPv4 invalida",
            ParseError::InvalidIpv6Address => "direccion IPv6 invalida",
            ParseError::InvalidPort => "puerto invalido",
            ParseError::InvalidScheme => "esquema invalido",
            ParseError::RelativeUrlWithoutBase => "URL relativa sin base",
            ParseError::TooLong => "URL demasiado larga",
        })
    }
}

impl std::error::Error for ParseError {}
