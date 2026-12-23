//! WebCrypto (`crypto.subtle`) sin JavaScript: algoritmos registrados y normalizacion, claves con
//! sus usos y su `extractable`, formatos (raw, SPKI, PKCS #8 y JWK) y las operaciones de la
//! especificacion de W3C con sus errores exactos.
//!
//! WebCrypto usa las primitivas de CNG (`rsm_sys::crypto`) con composicion de modos propia (CTR y
//! AES-KW sobre AES, HKDF sobre HMAC, etiquetas cortas de GCM), Ed25519 y X25519 propios. `prim` y
//! `x509` son la base de TLS: primitivas propias o, mientras no lo sean, de CNG detras de una interfaz
//! que no depende del sistema, y certificados X.509 con las comprobaciones de la hoja de Chrome. Los
//! formatos llegan de la pagina o del servidor: se leen sin panicos, sin recursion sin limite y con
//! tamanos acotados. El material secreto se sobrescribe al soltarse.
#![doc(test(attr(forbid(unsafe_code))))]
#![forbid(unsafe_code)]

mod aes;
pub mod alg;
pub mod der;
mod ec;
mod ecpoint;
mod ed25519;
mod hmac;
pub mod jwk;
mod key;
mod okp;
mod ops;
mod pkix;
pub mod prim;
mod rsa;
mod store;
pub mod x509;

pub use alg::{Alg, Member, Normalized, Op, Ty, Value, dictionary};
pub use hmac::{MAX_HMAC_BITS, MAX_PBKDF2_BYTES, MAX_PBKDF2_WORK, STOPPED, stoppable};
pub use jwk::Jwk;
pub use key::{AlgValue, Key, KeyAlgorithm, KeyType, Usage, Usages};
pub use ops::{
    Format, Generated, KeyData, MAX_KEY_DATA, decrypt, derive_bits, derive_key, digest, encrypt, export_key, generate_key, import_key, sign, unwrap_key,
    verify, wrap_key,
};
pub use rsa::MAX_GENERATE_BITS;

use rsm_sys::crypto::HashAlg;

/// Errores de la especificacion (el nombre de la `DOMException`, o `TypeError`) con un mensaje.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    NotSupported(&'static str),
    Syntax(&'static str),
    InvalidAccess(&'static str),
    Data(&'static str),
    Operation(&'static str),
    Type(&'static str),
}

impl Error {
    /// Nombre de la `DOMException` (`None` para `TypeError`).
    pub fn dom_name(&self) -> Option<&'static str> {
        Some(match self {
            Error::NotSupported(_) => "NotSupportedError",
            Error::Syntax(_) => "SyntaxError",
            Error::InvalidAccess(_) => "InvalidAccessError",
            Error::Data(_) => "DataError",
            Error::Operation(_) => "OperationError",
            Error::Type(_) => return None,
        })
    }

    pub fn message(&self) -> &'static str {
        match self {
            Error::NotSupported(m) | Error::Syntax(m) | Error::InvalidAccess(m) | Error::Data(m) | Error::Operation(m) | Error::Type(m) => m,
        }
    }
}

/// Funciones de resumen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    pub fn name(self) -> &'static str {
        match self {
            Hash::Sha1 => "SHA-1",
            Hash::Sha256 => "SHA-256",
            Hash::Sha384 => "SHA-384",
            Hash::Sha512 => "SHA-512",
        }
    }

    pub(crate) fn sys(self) -> HashAlg {
        match self {
            Hash::Sha1 => HashAlg::Sha1,
            Hash::Sha256 => HashAlg::Sha256,
            Hash::Sha384 => HashAlg::Sha384,
            Hash::Sha512 => HashAlg::Sha512,
        }
    }

    pub(crate) fn len(self) -> usize {
        self.sys().output_len()
    }

    /// Bloque de la funcion en bits (longitud por defecto de las claves HMAC).
    pub(crate) fn block_bits(self) -> u32 {
        match self {
            Hash::Sha1 | Hash::Sha256 => 512,
            Hash::Sha384 | Hash::Sha512 => 1024,
        }
    }

    pub(crate) fn digest(self, data: &[u8]) -> Result<Vec<u8>, Error> {
        rsm_sys::crypto::hash(self.sys(), data).map_err(|_| Error::Operation("The digest could not be computed"))
    }
}

/// Sobrescribe un buffer con ceros sin que el compilador lo elimine.
pub fn wipe(buf: &mut [u8]) {
    rsm_sys::crypto::keys::wipe(buf);
}

/// Sobrescribe palabras secretas con ceros.
pub(crate) fn wipe_u64(buf: &mut [u64]) {
    for w in buf.iter_mut() {
        *w = 0;
    }
    std::hint::black_box(buf);
}

/// Bytes secretos que se borran al soltarse.
pub(crate) struct Secret(pub Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Compara en tiempo constante (respecto al contenido) dos cadenas de la misma longitud.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for (x, y) in a.iter().zip(b) {
        d |= x ^ y;
    }
    std::hint::black_box(d) == 0
}

/// Fallo del sistema al operar: siempre `OperationError`.
pub(crate) fn op_err<E>(_: E) -> Error {
    Error::Operation("The operation failed for an operation-specific reason")
}
