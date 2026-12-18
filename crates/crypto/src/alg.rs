//! Algoritmos registrados y normalizacion (WebCrypto, 18.4 "Normalizing an algorithm").
//!
//! Quien enlaza con JavaScript pide a [`dictionary`] el algoritmo y los miembros del diccionario que
//! corresponde a la operacion, los lee y convierte del objeto de la pagina en ese orden (el de WebIDL)
//! y los entrega en un [`Normalized`].

use crate::{Error, Hash};
use std::sync::Arc;

/// Operaciones de la tabla de algoritmos registrados.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Encrypt,
    Decrypt,
    Sign,
    Verify,
    Digest,
    GenerateKey,
    DeriveBits,
    ImportKey,
    WrapKey,
    UnwrapKey,
    GetKeyLength,
}

/// Algoritmos que se conocen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Alg {
    RsassaPkcs1,
    RsaPss,
    RsaOaep,
    Ecdsa,
    Ecdh,
    Ed25519,
    X25519,
    AesCtr,
    AesCbc,
    AesGcm,
    AesKw,
    Hmac,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
    Hkdf,
    Pbkdf2,
}

impl Alg {
    /// Nombre canonico (el de la especificacion).
    pub const fn name(self) -> &'static str {
        match self {
            Alg::RsassaPkcs1 => "RSASSA-PKCS1-v1_5",
            Alg::RsaPss => "RSA-PSS",
            Alg::RsaOaep => "RSA-OAEP",
            Alg::Ecdsa => "ECDSA",
            Alg::Ecdh => "ECDH",
            Alg::Ed25519 => "Ed25519",
            Alg::X25519 => "X25519",
            Alg::AesCtr => "AES-CTR",
            Alg::AesCbc => "AES-CBC",
            Alg::AesGcm => "AES-GCM",
            Alg::AesKw => "AES-KW",
            Alg::Hmac => "HMAC",
            Alg::Sha1 => "SHA-1",
            Alg::Sha256 => "SHA-256",
            Alg::Sha384 => "SHA-384",
            Alg::Sha512 => "SHA-512",
            Alg::Hkdf => "HKDF",
            Alg::Pbkdf2 => "PBKDF2",
        }
    }

    pub(crate) const ALL: [Alg; 18] = [
        Alg::RsassaPkcs1,
        Alg::RsaPss,
        Alg::RsaOaep,
        Alg::Ecdsa,
        Alg::Ecdh,
        Alg::Ed25519,
        Alg::X25519,
        Alg::AesCtr,
        Alg::AesCbc,
        Alg::AesGcm,
        Alg::AesKw,
        Alg::Hmac,
        Alg::Sha1,
        Alg::Sha256,
        Alg::Sha384,
        Alg::Sha512,
        Alg::Hkdf,
        Alg::Pbkdf2,
    ];

    /// Busca un nombre sin distinguir mayusculas de minusculas ASCII.
    pub fn from_name(name: &str) -> Option<Alg> {
        Alg::ALL.into_iter().find(|a| a.name().eq_ignore_ascii_case(name))
    }

    /// Funcion de resumen que nombra (`SHA-*`).
    pub fn hash(self) -> Option<Hash> {
        Some(match self {
            Alg::Sha1 => Hash::Sha1,
            Alg::Sha256 => Hash::Sha256,
            Alg::Sha384 => Hash::Sha384,
            Alg::Sha512 => Hash::Sha512,
            _ => return None,
        })
    }

    pub(crate) fn is_aes(self) -> bool {
        matches!(self, Alg::AesCtr | Alg::AesCbc | Alg::AesGcm | Alg::AesKw)
    }

    pub(crate) fn is_rsa(self) -> bool {
        matches!(self, Alg::RsassaPkcs1 | Alg::RsaPss | Alg::RsaOaep)
    }
}

/// Tipo WebIDL de un miembro de diccionario.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    /// `BufferSource` (se copian los bytes).
    Buffer,
    /// `[EnforceRange] octet`.
    Octet,
    /// `[EnforceRange] unsigned short`.
    UShort,
    /// `[EnforceRange] unsigned long`.
    ULong,
    /// `HashAlgorithmIdentifier`: se normaliza con la operacion `digest`.
    Hash,
    /// `DOMString`.
    Str,
    /// `CryptoKey`.
    Key,
    /// `BigInteger` (`Uint8Array`).
    BigInt,
}

/// Miembro de un diccionario de parametros.
#[derive(Clone, Copy, Debug)]
pub struct Member {
    pub name: &'static str,
    pub ty: Ty,
    pub required: bool,
}

const fn m(name: &'static str, ty: Ty, required: bool) -> Member {
    Member { name, ty, required }
}

// Diccionarios: miembros heredados primero y, dentro de cada uno, en orden lexicografico.
const NONE: &[Member] = &[];
const AES_CBC: &[Member] = &[m("iv", Ty::Buffer, true)];
const AES_CTR: &[Member] = &[m("counter", Ty::Buffer, true), m("length", Ty::Octet, true)];
const AES_GCM: &[Member] = &[m("additionalData", Ty::Buffer, false), m("iv", Ty::Buffer, true), m("tagLength", Ty::Octet, false)];
const AES_LEN: &[Member] = &[m("length", Ty::UShort, true)];
const HMAC_PARAMS: &[Member] = &[m("hash", Ty::Hash, true), m("length", Ty::ULong, false)];
const RSA_GEN: &[Member] = &[m("modulusLength", Ty::ULong, true), m("publicExponent", Ty::BigInt, true), m("hash", Ty::Hash, true)];
const HASHED: &[Member] = &[m("hash", Ty::Hash, true)];
const RSA_PSS: &[Member] = &[m("saltLength", Ty::ULong, true)];
const RSA_OAEP: &[Member] = &[m("label", Ty::Buffer, false)];
const EC_CURVE: &[Member] = &[m("namedCurve", Ty::Str, true)];
const ECDH_DERIVE: &[Member] = &[m("public", Ty::Key, true)];
const HKDF: &[Member] = &[m("hash", Ty::Hash, true), m("info", Ty::Buffer, true), m("salt", Ty::Buffer, true)];
const PBKDF2: &[Member] = &[m("hash", Ty::Hash, true), m("iterations", Ty::ULong, true), m("salt", Ty::Buffer, true)];

/// Diccionario de `alg` para `op`, o `None` si el algoritmo no esta registrado para ella.
fn registered(op: Op, alg: Alg) -> Option<&'static [Member]> {
    use Alg::*;
    Some(match (op, alg) {
        (Op::Encrypt | Op::Decrypt, RsaOaep) => RSA_OAEP,
        (Op::Encrypt | Op::Decrypt, AesCtr) => AES_CTR,
        (Op::Encrypt | Op::Decrypt, AesCbc) => AES_CBC,
        (Op::Encrypt | Op::Decrypt, AesGcm) => AES_GCM,
        (Op::Sign | Op::Verify, RsassaPkcs1 | Hmac | Ed25519) => NONE,
        (Op::Sign | Op::Verify, RsaPss) => RSA_PSS,
        (Op::Sign | Op::Verify, Ecdsa) => HASHED,
        (Op::Digest, Sha1 | Sha256 | Sha384 | Sha512) => NONE,
        (Op::GenerateKey, RsassaPkcs1 | RsaPss | RsaOaep) => RSA_GEN,
        (Op::GenerateKey, Ecdsa | Ecdh) => EC_CURVE,
        (Op::GenerateKey, AesCtr | AesCbc | AesGcm | AesKw) => AES_LEN,
        (Op::GenerateKey, Hmac) => HMAC_PARAMS,
        (Op::GenerateKey, Ed25519 | X25519) => NONE,
        (Op::DeriveBits, Ecdh | X25519) => ECDH_DERIVE,
        (Op::DeriveBits, Hkdf) => HKDF,
        (Op::DeriveBits, Pbkdf2) => PBKDF2,
        (Op::ImportKey, RsassaPkcs1 | RsaPss | RsaOaep) => HASHED,
        (Op::ImportKey, Ecdsa | Ecdh) => EC_CURVE,
        (Op::ImportKey, Hmac) => HMAC_PARAMS,
        (Op::ImportKey, AesCtr | AesCbc | AesGcm | AesKw | Hkdf | Pbkdf2 | Ed25519 | X25519) => NONE,
        (Op::WrapKey | Op::UnwrapKey, AesKw) => NONE,
        (Op::GetKeyLength, AesCtr | AesCbc | AesGcm | AesKw) => AES_LEN,
        (Op::GetKeyLength, Hmac) => HMAC_PARAMS,
        (Op::GetKeyLength, Hkdf | Pbkdf2) => NONE,
        _ => return None,
    })
}

/// Algoritmo registrado para `op` con ese nombre y los miembros de su diccionario, en el orden en
/// que se leen. `NotSupportedError` si no lo esta.
pub fn dictionary(op: Op, name: &str) -> Result<(Alg, &'static [Member]), Error> {
    let not = Error::NotSupported("Algorithm: Unrecognized name");
    let alg = Alg::from_name(name).ok_or(not.clone())?;
    let members = registered(op, alg).ok_or(not)?;
    Ok((alg, members))
}

/// Valor convertido de un miembro.
#[derive(Clone)]
pub enum Value {
    Bytes(Vec<u8>),
    Num(u32),
    Str(String),
    Hash(Hash),
    Key(Arc<crate::Key>),
}

/// Algoritmo normalizado: nombre canonico y los miembros presentes ya convertidos.
#[derive(Clone)]
pub struct Normalized {
    pub alg: Alg,
    pub members: Vec<(&'static str, Value)>,
}

impl Drop for Normalized {
    fn drop(&mut self) {
        for (_, v) in &mut self.members {
            if let Value::Bytes(b) = v {
                crate::wipe(b);
            }
        }
    }
}

impl Normalized {
    pub fn new(alg: Alg) -> Normalized {
        Normalized { alg, members: Vec::new() }
    }

    fn get(&self, name: &str) -> Option<&Value> {
        self.members.iter().find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    pub(crate) fn bytes(&self, name: &str) -> Option<&[u8]> {
        match self.get(name)? {
            Value::Bytes(b) => Some(b),
            _ => None,
        }
    }

    pub(crate) fn num(&self, name: &str) -> Option<u32> {
        match self.get(name)? {
            Value::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub(crate) fn str(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// `hash` (obligatorio donde se pide; si faltara, SHA-1 nunca: error de operacion).
    pub(crate) fn hash(&self) -> Result<Hash, Error> {
        match self.get("hash") {
            Some(Value::Hash(h)) => Ok(*h),
            _ => Err(Error::Operation("Missing hash")),
        }
    }

    pub(crate) fn key(&self, name: &str) -> Option<&Arc<crate::Key>> {
        match self.get(name)? {
            Value::Key(k) => Some(k),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nombres_y_registro() {
        assert_eq!(dictionary(Op::Encrypt, "aes-gcm").unwrap().0, Alg::AesGcm);
        assert!(matches!(dictionary(Op::Encrypt, "AES-KW"), Err(Error::NotSupported(_))));
        assert!(matches!(dictionary(Op::Digest, "SHA-0"), Err(Error::NotSupported(_))));
        assert_eq!(dictionary(Op::Digest, "sha-256").unwrap().0, Alg::Sha256);
        // Comparacion ASCII: la K de Kelvin no es una k.
        assert!(dictionary(Op::Encrypt, "AES-\u{212A}W").is_err());
        assert!(dictionary(Op::WrapKey, "AES-KW").is_ok());
        assert!(dictionary(Op::GenerateKey, "PBKDF2").is_err());
        assert_eq!(dictionary(Op::GenerateKey, "RSA-PSS").unwrap().1.len(), 3);
    }
}
