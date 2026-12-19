//! `CryptoKey`: tipo, `extractable`, usos, algoritmo y material.

use crate::alg::Alg;
use crate::{Error, Hash, wipe};
use rsm_sys::crypto::keys::{Curve, EcPrivate, RsaPrivate, RsaPublic};

/// `KeyType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyType {
    Secret,
    Public,
    Private,
}

impl KeyType {
    pub fn name(self) -> &'static str {
        match self {
            KeyType::Secret => "secret",
            KeyType::Public => "public",
            KeyType::Private => "private",
        }
    }
}

/// `KeyUsage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Usage {
    Encrypt,
    Decrypt,
    Sign,
    Verify,
    DeriveKey,
    DeriveBits,
    WrapKey,
    UnwrapKey,
    /// Usos de los algoritmos de encapsulado (KEM): validos en el enumerado aunque ningun algoritmo
    /// de los que hay los admita.
    EncapsulateKey,
    EncapsulateBits,
    DecapsulateKey,
    DecapsulateBits,
}

const ALL_USAGES: [Usage; 12] = [
    Usage::Encrypt,
    Usage::Decrypt,
    Usage::Sign,
    Usage::Verify,
    Usage::DeriveKey,
    Usage::DeriveBits,
    Usage::WrapKey,
    Usage::UnwrapKey,
    Usage::EncapsulateKey,
    Usage::EncapsulateBits,
    Usage::DecapsulateKey,
    Usage::DecapsulateBits,
];

impl Usage {
    pub fn name(self) -> &'static str {
        match self {
            Usage::Encrypt => "encrypt",
            Usage::Decrypt => "decrypt",
            Usage::Sign => "sign",
            Usage::Verify => "verify",
            Usage::DeriveKey => "deriveKey",
            Usage::DeriveBits => "deriveBits",
            Usage::WrapKey => "wrapKey",
            Usage::UnwrapKey => "unwrapKey",
            Usage::EncapsulateKey => "encapsulateKey",
            Usage::EncapsulateBits => "encapsulateBits",
            Usage::DecapsulateKey => "decapsulateKey",
            Usage::DecapsulateBits => "decapsulateBits",
        }
    }

    /// Valor del enumerado WebIDL (sensible a mayusculas).
    pub fn from_name(s: &str) -> Option<Usage> {
        ALL_USAGES.into_iter().find(|u| u.name() == s)
    }

    const fn bit(self) -> u16 {
        1 << self as u16
    }
}

/// Conjunto de usos (sin repetidos, en el orden de la especificacion).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usages(u16);

impl Usages {
    pub const fn empty() -> Usages {
        Usages(0)
    }

    pub const fn of(list: &[Usage]) -> Usages {
        let mut b = 0;
        let mut i = 0;
        while i < list.len() {
            b |= list[i].bit();
            i += 1;
        }
        Usages(b)
    }

    pub fn from_list(list: &[Usage]) -> Usages {
        Usages::of(list)
    }

    /// Mascara de bits (en el orden de la especificacion).
    pub fn bits(self) -> u16 {
        self.0
    }

    /// Conjunto de una mascara; `None` si tiene bits que no son usos.
    pub fn from_bits(b: u16) -> Option<Usages> {
        (b >> ALL_USAGES.len() == 0).then_some(Usages(b))
    }

    pub fn contains(self, u: Usage) -> bool {
        self.0 & u.bit() != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Todos los usos estan en `allowed`.
    pub fn within(self, allowed: Usages) -> bool {
        self.0 & !allowed.0 == 0
    }

    pub const fn union(self, other: Usages) -> Usages {
        Usages(self.0 | other.0)
    }

    pub fn intersect(self, other: Usages) -> Usages {
        Usages(self.0 & other.0)
    }

    pub fn list(self) -> Vec<Usage> {
        ALL_USAGES.into_iter().filter(|u| self.contains(*u)).collect()
    }

    pub fn names(self) -> Vec<&'static str> {
        self.list().into_iter().map(Usage::name).collect()
    }
}

/// `[[algorithm]]` de una clave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyAlgorithm {
    /// Solo nombre: HKDF, PBKDF2, Ed25519, X25519.
    Plain(Alg),
    /// AES con su longitud en bits.
    Aes(Alg, u16),
    Hmac {
        hash: Hash,
        length: u32,
    },
    Rsa {
        alg: Alg,
        modulus_length: u32,
        public_exponent: Vec<u8>,
        hash: Hash,
    },
    Ec {
        alg: Alg,
        curve: Curve,
    },
}

/// Valor de un miembro del objeto `algorithm` que ve la pagina.
#[derive(Clone, Debug, PartialEq)]
pub enum AlgValue {
    Str(&'static str),
    Num(u32),
    /// `{name: ...}` de un resumen.
    Hash(&'static str),
    /// `Uint8Array`.
    Bytes(Vec<u8>),
}

pub(crate) fn curve_name(c: Curve) -> &'static str {
    match c {
        Curve::P256 => "P-256",
        Curve::P384 => "P-384",
        Curve::P521 => "P-521",
    }
}

pub(crate) fn curve_from_name(s: &str) -> Option<Curve> {
    match s {
        "P-256" => Some(Curve::P256),
        "P-384" => Some(Curve::P384),
        "P-521" => Some(Curve::P521),
        _ => None,
    }
}

impl KeyAlgorithm {
    pub fn alg(&self) -> Alg {
        match self {
            KeyAlgorithm::Plain(a) | KeyAlgorithm::Aes(a, _) => *a,
            KeyAlgorithm::Hmac { .. } => Alg::Hmac,
            KeyAlgorithm::Rsa { alg, .. } | KeyAlgorithm::Ec { alg, .. } => *alg,
        }
    }

    /// Miembros del diccionario `KeyAlgorithm` derivado, con `name` primero.
    pub fn describe(&self) -> Vec<(&'static str, AlgValue)> {
        let mut v = vec![("name", AlgValue::Str(self.alg().name()))];
        match self {
            KeyAlgorithm::Plain(_) => {}
            KeyAlgorithm::Aes(_, len) => v.push(("length", AlgValue::Num(*len as u32))),
            KeyAlgorithm::Hmac { hash, length } => {
                v.push(("length", AlgValue::Num(*length)));
                v.push(("hash", AlgValue::Hash(hash.name())));
            }
            KeyAlgorithm::Rsa { modulus_length, public_exponent, hash, .. } => {
                v.push(("modulusLength", AlgValue::Num(*modulus_length)));
                v.push(("publicExponent", AlgValue::Bytes(public_exponent.clone())));
                v.push(("hash", AlgValue::Hash(hash.name())));
            }
            KeyAlgorithm::Ec { curve, .. } => v.push(("namedCurve", AlgValue::Str(curve_name(*curve)))),
        }
        v
    }
}

/// Material de una clave.
pub(crate) enum Material {
    Secret(Vec<u8>),
    RsaPublic(RsaPublic),
    RsaPrivate(RsaPrivate),
    EcPublic {
        x: Vec<u8>,
        y: Vec<u8>,
    },
    EcPrivate(EcPrivate),
    /// Ed25519 o X25519: clave publica de 32 bytes.
    OkpPublic([u8; 32]),
    /// Ed25519 (semilla) o X25519 (escalar) y su publica.
    OkpPrivate {
        secret: [u8; 32],
        public: [u8; 32],
    },
}

impl Drop for Material {
    fn drop(&mut self) {
        match self {
            Material::Secret(b) => wipe(b),
            Material::OkpPrivate { secret, .. } => wipe(secret),
            _ => {}
        }
    }
}

/// Una `CryptoKey`.
pub struct Key {
    pub(crate) algorithm: KeyAlgorithm,
    pub(crate) ty: KeyType,
    pub(crate) extractable: bool,
    pub(crate) usages: Usages,
    pub(crate) material: Material,
}

impl Key {
    pub(crate) fn new(algorithm: KeyAlgorithm, ty: KeyType, extractable: bool, usages: Usages, material: Material) -> Key {
        Key { algorithm, ty, extractable, usages, material }
    }

    pub fn algorithm(&self) -> &KeyAlgorithm {
        &self.algorithm
    }
    pub fn key_type(&self) -> KeyType {
        self.ty
    }
    pub fn extractable(&self) -> bool {
        self.extractable
    }
    pub fn usages(&self) -> Usages {
        self.usages
    }

    /// Bytes de su material (para acotar lo que ocupa exportarla o envolverla).
    pub fn material_len(&self) -> usize {
        match &self.material {
            Material::Secret(b) => b.len(),
            Material::RsaPublic(k) => k.n.len() + k.e.len(),
            Material::RsaPrivate(k) => k.n.len() * 4 + k.e.len(),
            Material::EcPublic { x, y } => x.len() + y.len(),
            Material::EcPrivate(k) => k.d.len() + k.x.len() + k.y.len(),
            Material::OkpPublic(_) => 32,
            Material::OkpPrivate { .. } => 64,
        }
    }

    pub(crate) fn secret(&self) -> Result<&[u8], Error> {
        match &self.material {
            Material::Secret(b) => Ok(b),
            _ => Err(Error::InvalidAccess("The key is not a secret key")),
        }
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Nunca el material.
        f.debug_struct("Key")
            .field("algorithm", &self.algorithm)
            .field("type", &self.ty)
            .field("extractable", &self.extractable)
            .field("usages", &self.usages)
            .finish()
    }
}
