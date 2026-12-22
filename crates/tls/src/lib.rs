//! Cliente TLS 1.3 propio (RFC 8446), en Rust seguro, sobre las primitivas de `rsm_crypto::prim` y
//! los certificados de `rsm_crypto::x509`.
//!
//! - [`Client`]: la conexion sin E/S (registros, handshake, datos, KeyUpdate y alertas).
//! - [`TlsStream`]: el cliente sobre un transporte bloqueante.
//! - [`CertVerifier`]: quien valida la cadena del servidor (el sistema u otro), siempre con las
//!   comprobaciones de la hoja de Chrome ([`check_leaf`]). La validacion no se puede desactivar.
//!
//! Solo TLS 1.3: un servidor que solo habla TLS 1.2 da [`Error::Tls12Only`] para que quien llama
//! use otra implementacion; si ademas marca una rebaja, [`Error::Downgrade`], que nunca se reintenta.
//! Sin 0-RTT y, de momento, sin reanudacion.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod client;
mod codec;
mod error;
mod hello;
mod record;
mod schedule;
mod stream;
mod verify;

#[cfg(test)]
mod rfc8448;
/// Servidor TLS 1.3 de pruebas (solo 127.0.0.1). Con la caracteristica `pruebas`, para las pruebas
/// de `rsm-net`; nunca en el binario.
#[cfg(any(test, feature = "pruebas"))]
#[doc(hidden)]
pub mod server;
#[cfg(test)]
mod tests;

pub use client::{Client, ClientConfig, ConnectionInfo, KEY_UPDATE_AFTER, MAX_CHAIN, MAX_COOKIE, MAX_EMPTY_RECORDS, MAX_HANDSHAKE, MAX_MESSAGE, MAX_NOISE};
pub use error::{Alert, CertError, Error};
pub use hello::{NamedGroup, SIGNATURE_SCHEMES};
pub use record::{MAX_CIPHERTEXT, MAX_PLAINTEXT};
pub use schedule::CipherSuite;
pub use stream::TlsStream;
pub use verify::{CertVerifier, VerifiedChain, check_leaf};
