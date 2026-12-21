//! Primitivas para TLS y X.509, con una interfaz que no depende del sistema operativo.
//!
//! Propias, en Rust seguro: SHA-256/384/512, HMAC, HKDF (con `HKDF-Expand-Label` de TLS 1.3),
//! ChaCha20-Poly1305, GHASH y X25519. De CNG de momento, detras de esta misma interfaz: el cifrado de
//! bloque AES (sobre el que se montan el contador y GHASH de GCM), ECDH en P-256 y P-384, la operacion
//! de clave publica de ECDSA y RSA, y el generador aleatorio. Cada pieza de CNG se cambiara por una
//! propia sin tocar a quien la usa.
//!
//! Lo que toca secretos va en tiempo constante (sin ramas ni indices que dependan de ellos) y se
//! borra al soltarse.

pub mod chacha;
pub mod gcm;
pub mod hkdf;
pub mod sha2;
pub mod sig;

#[cfg(test)]
pub(crate) mod tests;

pub use chacha::ChaCha20Poly1305;
pub use gcm::AesGcm;
pub use hkdf::{Hmac, derive_secret, hkdf_expand, hkdf_expand_label, hkdf_extract, hmac};
pub use sha2::{HashKind, Hasher, Sha256, Sha512};
pub use sig::{EcCurve, PublicKey, SigAlg, verify};

use crate::{Error, op_err, wipe};
use rsm_sys::crypto::keys::{self as sys, EcPrivate};

/// Llena `buf` con bytes aleatorios del sistema.
pub fn random(buf: &mut [u8]) -> Result<(), Error> {
    rsm_sys::crypto::random_bytes(buf).map_err(op_err)
}

/// Algoritmos AEAD de TLS 1.3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AeadAlg {
    Aes128Gcm,
    Aes256Gcm,
    ChaCha20Poly1305,
}

impl AeadAlg {
    pub const fn key_len(self) -> usize {
        match self {
            AeadAlg::Aes128Gcm => 16,
            AeadAlg::Aes256Gcm | AeadAlg::ChaCha20Poly1305 => 32,
        }
    }

    /// Longitud del nonce (las tres usan 96 bits) y de la etiqueta.
    pub const NONCE_LEN: usize = 12;
    pub const TAG_LEN: usize = 16;
}

/// Clave AEAD preparada.
pub enum Aead {
    AesGcm(AesGcm),
    ChaCha(ChaCha20Poly1305),
}

impl Aead {
    /// `key` debe tener la longitud del algoritmo.
    pub fn new(alg: AeadAlg, key: &[u8]) -> Result<Aead, Error> {
        if key.len() != alg.key_len() {
            return Err(Error::Data("AEAD key has the wrong length"));
        }
        Ok(match alg {
            AeadAlg::Aes128Gcm | AeadAlg::Aes256Gcm => Aead::AesGcm(AesGcm::new(key)?),
            AeadAlg::ChaCha20Poly1305 => {
                let mut k = [0u8; 32];
                k.copy_from_slice(key);
                let a = Aead::ChaCha(ChaCha20Poly1305::new(&k));
                wipe(&mut k);
                a
            }
        })
    }

    /// Cifra `data` en su sitio y devuelve la etiqueta.
    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> Result<[u8; 16], Error> {
        match self {
            Aead::AesGcm(k) => k.seal(nonce, aad, data),
            Aead::ChaCha(k) => k.seal(nonce, aad, data).ok_or(Error::Operation("AEAD input too long")),
        }
    }

    /// Comprueba la etiqueta y descifra en su sitio; `Ok(false)` si no es autentico (los datos
    /// quedan como estaban).
    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8], tag: &[u8; 16]) -> Result<bool, Error> {
        match self {
            Aead::AesGcm(k) => k.open(nonce, aad, data, tag),
            Aead::ChaCha(k) => Ok(k.open(nonce, aad, data, tag)),
        }
    }
}

/// Clave efimera X25519 (RFC 7748) para un intercambio.
pub struct X25519Key {
    secret: [u8; 32],
}

impl X25519Key {
    pub fn generate() -> Result<X25519Key, Error> {
        let mut secret = [0u8; 32];
        random(&mut secret)?;
        Ok(X25519Key { secret })
    }

    /// Clave a partir de un escalar dado (pruebas con vectores, como los de RFC 8448).
    pub fn from_secret(secret: [u8; 32]) -> X25519Key {
        X25519Key { secret }
    }

    pub fn public(&self) -> [u8; 32] {
        crate::ed25519::x25519_public(&self.secret)
    }

    /// Secreto compartido. `None` si sale todo ceros (punto de orden pequeno: RFC 7748, 6.1, y
    /// RFC 8446, 7.4.2), comprobado en tiempo constante.
    pub fn agree(&self, peer: &[u8; 32]) -> Option<[u8; 32]> {
        let mut s = crate::ed25519::x25519(&self.secret, peer);
        let mut acc = 0u8;
        for b in s {
            acc |= b;
        }
        if std::hint::black_box(acc) == 0 {
            wipe(&mut s);
            return None;
        }
        Some(s)
    }
}

impl Drop for X25519Key {
    fn drop(&mut self) {
        wipe(&mut self.secret);
    }
}

/// Clave efimera ECDH en P-256 o P-384.
pub struct EcdhKey {
    curve: EcCurve,
    key: EcPrivate,
}

impl EcdhKey {
    pub fn generate(curve: EcCurve) -> Result<EcdhKey, Error> {
        Ok(EcdhKey { curve, key: sys::ec_generate(curve.sys()).map_err(op_err)? })
    }

    /// Clave a partir de un escalar dado, big-endian del tamano de la curva (pruebas con vectores,
    /// como los de RFC 8448). `None` si no es un escalar valido.
    pub fn from_private(curve: EcCurve, d: &[u8]) -> Option<EcdhKey> {
        if d.len() != curve.size() {
            return None;
        }
        Some(EcdhKey { curve, key: sys::ec_public_from_private(curve.sys(), d).ok()? })
    }

    pub fn curve(&self) -> EcCurve {
        self.curve
    }

    /// Punto publico sin comprimir (`04 || x || y`), como va en `key_share`.
    pub fn public(&self) -> Vec<u8> {
        let mut p = Vec::with_capacity(1 + 2 * self.curve.size());
        p.push(4);
        p.extend_from_slice(&self.key.x);
        p.extend_from_slice(&self.key.y);
        p
    }

    /// Secreto compartido (la abscisa) con el punto sin comprimir del otro lado. `None` si el punto
    /// esta mal formado o no esta en la curva.
    pub fn agree(&self, peer: &[u8]) -> Option<Vec<u8>> {
        let (x, y) = sig::parse_point(self.curve, peer)?;
        sys::ecdh(self.curve.sys(), &self.key, &x, &y).ok()
    }
}
