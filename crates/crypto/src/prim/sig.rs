//! Claves publicas de certificados (`SubjectPublicKeyInfo`) y verificacion de firmas de TLS y X.509:
//! ECDSA en P-256 y P-384 con firma DER, y RSA PKCS #1 v1.5 y PSS (sal del tamano del resumen y MGF1
//! con el mismo resumen, lo unico que admite TLS 1.3). El resumen es el propio; la operacion de clave
//! publica, de CNG de momento.
//!
//! Todo lo que entra es publico (clave, mensaje y firma): no hace falta tiempo constante, pero si
//! limites: modulos RSA de 1024 a 8192 bits, exponente impar de 3 a 2^32 - 1, firmas RSA de la
//! longitud exacta del modulo y escalares ECDSA en forma DER minima y de como mucho el tamano de la
//! curva.

use super::sha2::HashKind;
use crate::der::{self, Reader};
use crate::pkix::{self, OID_EC, OID_P256, OID_P384, OID_RSA};
use rsm_sys::crypto::HashAlg;
use rsm_sys::crypto::keys::{self as sys, Curve, RsaPublic, RsaSignPad};

/// Menor y mayor modulo RSA que se acepta, en bits.
pub const MIN_RSA_BITS: usize = 1024;
pub const MAX_RSA_BITS: usize = 8192;

/// Curvas de las claves ECDSA y ECDH.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EcCurve {
    P256,
    P384,
}

impl EcCurve {
    /// Bytes de una coordenada.
    pub const fn size(self) -> usize {
        match self {
            EcCurve::P256 => 32,
            EcCurve::P384 => 48,
        }
    }

    pub(crate) fn sys(self) -> Curve {
        match self {
            EcCurve::P256 => Curve::P256,
            EcCurve::P384 => Curve::P384,
        }
    }
}

/// Clave publica de un certificado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublicKey {
    /// Modulo y exponente big-endian sin ceros a la izquierda.
    Rsa { n: Vec<u8>, e: Vec<u8> },
    /// Punto sin comprimir, cada coordenada del tamano de la curva.
    Ec { curve: EcCurve, x: Vec<u8>, y: Vec<u8> },
}

impl PublicKey {
    /// Lee un `SubjectPublicKeyInfo` DER. `None` si esta mal formado, si el algoritmo o la curva no
    /// se admiten, si el punto no esta en la curva o si la clave RSA se sale de los limites.
    pub fn from_spki(spki: &[u8]) -> Option<PublicKey> {
        let (oid, params, key) = pkix::parse_spki(spki).ok()?;
        if oid == OID_RSA {
            // Los parametros son NULL (RFC 3279); sin ellos la clave no se acepta.
            if params != Some((der::NULL, &[][..])) {
                return None;
            }
            let seq = der::single(key, der::SEQUENCE)?;
            let mut r = Reader::new(seq);
            let n = r.uint()?;
            let e = r.uint()?;
            if !r.is_empty() {
                return None;
            }
            let bits = n.len() * 8 - n.first().map_or(8, |b| b.leading_zeros() as usize);
            if !(MIN_RSA_BITS..=MAX_RSA_BITS).contains(&bits) || e.len() > 4 || e.last().is_none_or(|b| b & 1 == 0) {
                return None;
            }
            if e.len() == 1 && e[0] < 3 {
                return None;
            }
            return Some(PublicKey::Rsa { n: n.to_vec(), e: e.to_vec() });
        }
        if oid == OID_EC {
            let curve = match params {
                Some((der::OID, c)) if c == OID_P256 => EcCurve::P256,
                Some((der::OID, c)) if c == OID_P384 => EcCurve::P384,
                _ => return None,
            };
            let (x, y) = parse_point(curve, key)?;
            return Some(PublicKey::Ec { curve, x, y });
        }
        None
    }

    /// Tamano de la clave en bits (modulo RSA u orden de la curva).
    pub fn bits(&self) -> usize {
        match self {
            PublicKey::Rsa { n, .. } => n.len() * 8 - n.first().map_or(8, |b| b.leading_zeros() as usize),
            PublicKey::Ec { curve, .. } => curve.size() * 8,
        }
    }
}

/// Punto sin comprimir (`04 || x || y`) que esta en la curva.
pub(crate) fn parse_point(curve: EcCurve, b: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let s = curve.size();
    if b.len() != 1 + 2 * s || b[0] != 4 {
        return None;
    }
    let (x, y) = (&b[1..1 + s], &b[1 + s..]);
    sys::ec_public_valid(curve.sys(), x, y).then(|| (x.to_vec(), y.to_vec()))
}

/// Esquema de firma.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SigAlg {
    /// ECDSA con firma DER (`SEQUENCE { r, s }`).
    Ecdsa(HashKind),
    RsaPkcs1(HashKind),
    /// RSASSA-PSS con MGF1 del mismo resumen y sal de su tamano.
    RsaPss(HashKind),
}

fn sys_hash(h: HashKind) -> HashAlg {
    match h {
        HashKind::Sha256 => HashAlg::Sha256,
        HashKind::Sha384 => HashAlg::Sha384,
        HashKind::Sha512 => HashAlg::Sha512,
    }
}

/// Firma ECDSA DER a `r || s` del tamano de la curva. `None` si no es DER estricto, si un escalar es
/// cero o si no cabe.
pub(crate) fn ecdsa_der_to_raw(curve: EcCurve, sig: &[u8]) -> Option<Vec<u8>> {
    let s = curve.size();
    let seq = der::single(sig, der::SEQUENCE)?;
    let mut r = Reader::new(seq);
    let a = r.uint()?;
    let b = r.uint()?;
    if !r.is_empty() || a.is_empty() || b.is_empty() || a.len() > s || b.len() > s {
        return None;
    }
    let mut out = vec![0u8; 2 * s];
    out[s - a.len()..s].copy_from_slice(a);
    out[2 * s - b.len()..].copy_from_slice(b);
    Some(out)
}

/// Verifica `sig` sobre `msg` con `key` y `alg`. Una firma mal formada, o un esquema que no casa
/// con la clave, es simplemente invalida.
pub fn verify(key: &PublicKey, alg: SigAlg, msg: &[u8], sig: &[u8]) -> bool {
    match (key, alg) {
        (PublicKey::Ec { curve, x, y }, SigAlg::Ecdsa(h)) => {
            let Some(raw) = ecdsa_der_to_raw(*curve, sig) else { return false };
            let digest = h.digest(msg);
            sys::ecdsa_verify(curve.sys(), x, y, &digest, &raw).unwrap_or(false)
        }
        (PublicKey::Rsa { n, e }, SigAlg::RsaPkcs1(h) | SigAlg::RsaPss(h)) => {
            if sig.len() != n.len() {
                return false;
            }
            let pad = if matches!(alg, SigAlg::RsaPss(_)) { RsaSignPad::Pss { salt: h.output_len() as u32 } } else { RsaSignPad::Pkcs1 };
            let digest = h.digest(msg);
            let k = RsaPublic { n: n.clone(), e: e.clone() };
            sys::rsa_verify(&k, sys_hash(h), &digest, sig, pad).unwrap_or(false)
        }
        _ => false,
    }
}
