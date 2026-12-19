//! Los metodos de `SubtleCrypto` (WebCrypto, 14.3) a partir de algoritmos ya normalizados: las
//! comprobaciones comunes (nombre del algoritmo de la clave, usos, `extractable`, usos vacios) en el
//! orden de la especificacion, y el reparto por algoritmo.

use crate::alg::{Alg, Normalized};
use crate::jwk::Jwk;
use crate::key::{Key, KeyType, Usage, Usages};
use crate::{Error, aes, ec, hmac, okp, rsa};

/// Mayor dato de clave que se importa (bytes, o texto de un JWK): 1 MiB. La mayor clave real (RSA de
/// 16384 bits en JWK) ronda los 15 KiB; lo que pase de esto solo retendria memoria.
pub const MAX_KEY_DATA: usize = 1 << 20;

/// `KeyFormat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Raw,
    Spki,
    Pkcs8,
    Jwk,
}

impl Format {
    /// Valor del enumerado WebIDL.
    pub fn from_name(s: &str) -> Option<Format> {
        Some(match s {
            "raw" => Format::Raw,
            "spki" => Format::Spki,
            "pkcs8" => Format::Pkcs8,
            "jwk" => Format::Jwk,
            _ => return None,
        })
    }
}

/// Datos de una clave: bytes (raw, SPKI, PKCS #8) o un JWK.
pub enum KeyData {
    Bytes(Vec<u8>),
    Jwk(Box<Jwk>),
}

impl Drop for KeyData {
    fn drop(&mut self) {
        if let KeyData::Bytes(b) = self {
            crate::wipe(b);
        }
    }
}

/// Resultado de `generateKey`.
pub enum Generated {
    Key(Box<Key>),
    Pair { public: Box<Key>, private: Box<Key> },
}

fn invalid_access() -> Error {
    Error::InvalidAccess("The requested operation is not valid for the provided key")
}

/// El algoritmo pedido es el de la clave y la clave admite el uso.
fn check(n: &Normalized, key: &Key, usage: Usage) -> Result<(), Error> {
    if key.algorithm.alg() != n.alg || !key.usages.contains(usage) {
        return Err(invalid_access());
    }
    Ok(())
}

fn encrypt_op(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    match n.alg {
        Alg::RsaOaep => rsa::encrypt(n, key, data),
        Alg::AesCbc | Alg::AesCtr | Alg::AesGcm => aes::encrypt(n, key, data),
        _ => Err(Error::NotSupported("Algorithm: Unrecognized name")),
    }
}

fn decrypt_op(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    match n.alg {
        Alg::RsaOaep => rsa::decrypt(n, key, data),
        Alg::AesCbc | Alg::AesCtr | Alg::AesGcm => aes::decrypt(n, key, data),
        _ => Err(Error::NotSupported("Algorithm: Unrecognized name")),
    }
}

/// `encrypt` (`n` normalizado con la operacion `encrypt`).
pub fn encrypt(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    check(n, key, Usage::Encrypt)?;
    encrypt_op(n, key, data)
}

/// `decrypt`.
pub fn decrypt(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    check(n, key, Usage::Decrypt)?;
    decrypt_op(n, key, data)
}

/// `sign`.
pub fn sign(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    check(n, key, Usage::Sign)?;
    match n.alg {
        Alg::RsassaPkcs1 | Alg::RsaPss => rsa::sign(n, key, data),
        Alg::Ecdsa => ec::sign(n, key, data),
        Alg::Hmac => hmac::sign(key, data),
        Alg::Ed25519 => okp::sign(key, data),
        _ => Err(Error::NotSupported("Algorithm: Unrecognized name")),
    }
}

/// `verify`.
pub fn verify(n: &Normalized, key: &Key, signature: &[u8], data: &[u8]) -> Result<bool, Error> {
    check(n, key, Usage::Verify)?;
    match n.alg {
        Alg::RsassaPkcs1 | Alg::RsaPss => rsa::verify(n, key, signature, data),
        Alg::Ecdsa => ec::verify(n, key, signature, data),
        Alg::Hmac => hmac::verify(key, signature, data),
        Alg::Ed25519 => okp::verify(key, signature, data),
        _ => Err(Error::NotSupported("Algorithm: Unrecognized name")),
    }
}

/// `digest`.
pub fn digest(n: &Normalized, data: &[u8]) -> Result<Vec<u8>, Error> {
    n.alg.hash().ok_or(Error::NotSupported("Algorithm: Unrecognized name"))?.digest(data)
}

/// `generateKey`.
pub fn generate_key(n: &Normalized, extractable: bool, usages: Usages) -> Result<Generated, Error> {
    let g = match n.alg {
        a if a.is_aes() => Generated::Key(Box::new(aes::generate(n, extractable, usages)?)),
        Alg::Hmac => Generated::Key(Box::new(hmac::generate(n, extractable, usages)?)),
        a if a.is_rsa() => rsa::generate(n, extractable, usages)?,
        Alg::Ecdsa | Alg::Ecdh => ec::generate(n, extractable, usages)?,
        Alg::Ed25519 | Alg::X25519 => okp::generate(n, extractable, usages)?,
        _ => return Err(Error::NotSupported("Algorithm: Unrecognized name")),
    };
    let empty = match &g {
        Generated::Key(k) => k.usages.is_empty(),
        Generated::Pair { private, .. } => private.usages.is_empty(),
    };
    if empty {
        return Err(Error::Syntax("Usages cannot be empty when creating a key"));
    }
    Ok(g)
}

fn derive_op(n: &Normalized, key: &Key, length: Option<u32>) -> Result<Vec<u8>, Error> {
    match n.alg {
        Alg::Ecdh => ec::derive(n, key, length),
        Alg::X25519 => okp::derive(n, key, length),
        Alg::Hkdf | Alg::Pbkdf2 => hmac::derive(n, key, length),
        _ => Err(Error::NotSupported("Algorithm: Unrecognized name")),
    }
}

/// `deriveBits`.
pub fn derive_bits(n: &Normalized, key: &Key, length: Option<u32>) -> Result<Vec<u8>, Error> {
    check(n, key, Usage::DeriveBits)?;
    derive_op(n, key, length)
}

/// `get key length` de un algoritmo normalizado con esa operacion.
fn key_length(n: &Normalized) -> Result<Option<u32>, Error> {
    match n.alg {
        a if a.is_aes() => aes::get_key_length(n).map(Some),
        Alg::Hmac => hmac::get_key_length(n).map(Some),
        Alg::Hkdf | Alg::Pbkdf2 => Ok(None),
        _ => Err(Error::NotSupported("Algorithm: Unrecognized name")),
    }
}

/// `deriveKey`: `import` y `length` son `derivedKeyType` normalizado con `importKey` y con
/// `get key length`.
pub fn derive_key(n: &Normalized, base: &Key, import: &Normalized, length: &Normalized, extractable: bool, usages: Usages) -> Result<Key, Error> {
    check(n, base, Usage::DeriveKey)?;
    let len = key_length(length)?;
    let secret = KeyData::Bytes(derive_op(n, base, len)?);
    import_key(Format::Raw, &secret, import, extractable, usages)
}

/// `importKey`.
pub fn import_key(format: Format, data: &KeyData, n: &Normalized, extractable: bool, usages: Usages) -> Result<Key, Error> {
    let size = match data {
        KeyData::Bytes(b) => b.len(),
        KeyData::Jwk(j) => j.text_len(),
    };
    if size > MAX_KEY_DATA {
        return Err(Error::Data("The key data is too large"));
    }
    let key = import_any(format, data, n, extractable, usages)?;
    if key.ty != KeyType::Public && key.usages.is_empty() {
        return Err(Error::Syntax("Usages cannot be empty when creating a key"));
    }
    Ok(key)
}

/// Importacion de cada algoritmo, sin la comprobacion final de usos vacios.
pub(crate) fn import_any(format: Format, data: &KeyData, n: &Normalized, extractable: bool, usages: Usages) -> Result<Key, Error> {
    Ok(match n.alg {
        a if a.is_aes() => aes::import(format, data, n, extractable, usages)?,
        Alg::Hmac => hmac::import(format, data, n, extractable, usages)?,
        Alg::Hkdf | Alg::Pbkdf2 => hmac::import_kdf(format, data, n, extractable, usages)?,
        a if a.is_rsa() => rsa::import(format, data, n, extractable, usages)?,
        Alg::Ecdsa | Alg::Ecdh => ec::import(format, data, n, extractable, usages)?,
        Alg::Ed25519 | Alg::X25519 => okp::import(format, data, n, extractable, usages)?,
        _ => return Err(Error::NotSupported("Algorithm: Unrecognized name")),
    })
}

fn exportable(key: &Key) -> Result<(), Error> {
    if matches!(key.algorithm.alg(), Alg::Hkdf | Alg::Pbkdf2) {
        return Err(Error::NotSupported("The key algorithm does not support exporting"));
    }
    if !key.extractable {
        return Err(Error::InvalidAccess("The key is not extractable"));
    }
    Ok(())
}

pub(crate) fn export_op(format: Format, key: &Key) -> Result<KeyData, Error> {
    match key.algorithm.alg() {
        a if a.is_aes() => aes::export(format, key),
        Alg::Hmac => hmac::export(format, key),
        a if a.is_rsa() => rsa::export(format, key),
        Alg::Ecdsa | Alg::Ecdh => ec::export(format, key),
        Alg::Ed25519 | Alg::X25519 => okp::export(format, key),
        _ => Err(Error::NotSupported("The key algorithm does not support exporting")),
    }
}

/// `exportKey`.
pub fn export_key(format: Format, key: &Key) -> Result<KeyData, Error> {
    exportable(key)?;
    export_op(format, key)
}

/// `wrapKey`: `n` normalizado con `wrapKey` o, si no estaba registrado para ella, con `encrypt`.
pub fn wrap_key(format: Format, key: &Key, wrapping: &Key, n: &Normalized) -> Result<Vec<u8>, Error> {
    check(n, wrapping, Usage::WrapKey)?;
    exportable(key)?;
    let data = export_op(format, key)?;
    let bytes = match &data {
        KeyData::Bytes(b) => crate::Secret(b.clone()),
        KeyData::Jwk(j) => crate::Secret(j.to_json()),
    };
    if n.alg == Alg::AesKw { aes::wrap(wrapping, &bytes.0) } else { encrypt_op(n, wrapping, &bytes.0) }
}

/// `unwrapKey`: `n` como en [`wrap_key`] (con `unwrapKey` o `decrypt`) e `import` normalizado con
/// `importKey`.
#[allow(clippy::too_many_arguments)]
pub fn unwrap_key(
    format: Format,
    wrapped: &[u8],
    unwrapping: &Key,
    n: &Normalized,
    import: &Normalized,
    extractable: bool,
    usages: Usages,
) -> Result<Key, Error> {
    check(n, unwrapping, Usage::UnwrapKey)?;
    let bytes = crate::Secret(if n.alg == Alg::AesKw { aes::unwrap(unwrapping, wrapped)? } else { decrypt_op(n, unwrapping, wrapped)? });
    let data = if format == Format::Jwk {
        KeyData::Jwk(Box::new(Jwk::from_json(&bytes.0).ok_or(Error::Data("The unwrapped key is not valid JWK"))?))
    } else {
        KeyData::Bytes(bytes.0.clone())
    };
    import_key(format, &data, import, extractable, usages)
}
