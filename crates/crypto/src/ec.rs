//! ECDSA y ECDH sobre P-256, P-384 y P-521 (CNG). Se importan puntos comprimidos y sin comprimir; se
//! exportan sin comprimir.

use crate::alg::{Alg, Normalized};
use crate::der::{self, Reader};
use crate::jwk::{Jwk, b64_encode};
use crate::key::{Key, KeyAlgorithm, KeyType, Material, Usage, Usages, curve_from_name, curve_name};
use crate::ops::{Format, Generated, KeyData};
use crate::pkix::{self, BAD_DER, bad_usages, jwk_bytes, jwk_checks, key_ops};
use crate::{Error, Secret, op_err};
use rsm_sys::crypto::keys::{self as sys, Curve, EcPrivate};

fn private_usages(alg: Alg) -> Usages {
    if alg == Alg::Ecdsa { Usages::of(&[Usage::Sign]) } else { Usages::of(&[Usage::DeriveKey, Usage::DeriveBits]) }
}

fn public_usages(alg: Alg) -> Usages {
    if alg == Alg::Ecdsa { Usages::of(&[Usage::Verify]) } else { Usages::empty() }
}

fn curve_oid(c: Curve) -> &'static [u8] {
    match c {
        Curve::P256 => pkix::OID_P256,
        Curve::P384 => pkix::OID_P384,
        Curve::P521 => pkix::OID_P521,
    }
}

fn curve_of_oid(oid: &[u8]) -> Option<Curve> {
    [Curve::P256, Curve::P384, Curve::P521].into_iter().find(|c| curve_oid(*c) == oid)
}

fn requested_curve(n: &Normalized) -> Option<Curve> {
    n.str("namedCurve").and_then(curve_from_name)
}

pub fn generate(n: &Normalized, extractable: bool, usages: Usages) -> Result<Generated, Error> {
    let (pu, su) = (public_usages(n.alg), private_usages(n.alg));
    if !usages.within(pu.union(su)) {
        return Err(bad_usages());
    }
    let curve = requested_curve(n).ok_or(Error::NotSupported("The named curve is not supported"))?;
    let k = sys::ec_generate(curve).map_err(op_err)?;
    let alg = KeyAlgorithm::Ec { alg: n.alg, curve };
    let public = Key::new(alg.clone(), KeyType::Public, true, usages.intersect(pu), Material::EcPublic { x: k.x.clone(), y: k.y.clone() });
    let private = Key::new(alg, KeyType::Private, extractable, usages.intersect(su), Material::EcPrivate(k));
    Ok(Generated::Pair { public: Box::new(public), private: Box::new(private) })
}

/// Punto `04 || x || y` o comprimido `02|03 || x`.
fn parse_point(curve: Curve, p: &[u8]) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let s = curve.size();
    let (x, y) = match p.first() {
        Some(4) if p.len() == 1 + 2 * s => (p[1..1 + s].to_vec(), p[1 + s..].to_vec()),
        Some(&c @ (2 | 3)) if p.len() == 1 + s => {
            let y = crate::ecpoint::decompress(curve, c, &p[1..]).ok_or(Error::Data("Invalid EC point"))?;
            (p[1..].to_vec(), y)
        }
        _ => return Err(Error::Data("Invalid EC point")),
    };
    if !sys::ec_public_valid(curve, &x, &y) {
        return Err(Error::Data("Invalid EC point"));
    }
    Ok((x, y))
}

fn point(x: &[u8], y: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(1 + x.len() + y.len());
    p.push(4);
    p.extend_from_slice(x);
    p.extend_from_slice(y);
    p
}

/// Clave privada a partir del escalar: CNG la valida y calcula su punto.
fn private_from(curve: Curve, d: &[u8]) -> Result<EcPrivate, Error> {
    let s = curve.size();
    if d.len() > s {
        return Err(Error::Data("Invalid EC private key"));
    }
    let mut padded = Secret(vec![0u8; s - d.len()]);
    padded.0.extend_from_slice(d);
    sys::ec_public_from_private(curve, &padded.0).map_err(|_| Error::Data("Invalid EC private key"))
}

pub fn import(format: Format, data: &KeyData, n: &Normalized, extractable: bool, usages: Usages) -> Result<Key, Error> {
    let (pu, su) = (public_usages(n.alg), private_usages(n.alg));
    let want = requested_curve(n);
    let wrong_curve = Error::Data("The imported curve does not match the requested one");
    let (ty, material, curve) = match (format, data) {
        (Format::Spki, KeyData::Bytes(b)) => {
            if !usages.within(pu) {
                return Err(bad_usages());
            }
            let (oid, params, key) = pkix::parse_spki(b)?;
            if oid != pkix::OID_EC {
                return Err(BAD_DER);
            }
            let curve = match params {
                Some((der::OID, c)) => curve_of_oid(c).ok_or(BAD_DER)?,
                _ => return Err(BAD_DER),
            };
            if Some(curve) != want {
                return Err(wrong_curve);
            }
            let (x, y) = parse_point(curve, key)?;
            (KeyType::Public, Material::EcPublic { x, y }, curve)
        }
        (Format::Raw, KeyData::Bytes(b)) => {
            if !usages.within(pu) {
                return Err(bad_usages());
            }
            let curve = want.ok_or(Error::Data("The named curve is not supported"))?;
            let (x, y) = parse_point(curve, b)?;
            (KeyType::Public, Material::EcPublic { x, y }, curve)
        }
        (Format::Pkcs8, KeyData::Bytes(b)) => {
            if !usages.within(su) {
                return Err(bad_usages());
            }
            let (oid, params, body) = pkix::parse_pkcs8(b)?;
            if oid != pkix::OID_EC {
                return Err(BAD_DER);
            }
            let curve = match params {
                Some((der::OID, c)) => curve_of_oid(c).ok_or(BAD_DER)?,
                _ => return Err(BAD_DER),
            };
            // ECPrivateKey (RFC 5915).
            let seq = der::single(body, der::SEQUENCE).ok_or(BAD_DER)?;
            let mut r = Reader::new(seq);
            if r.small() != Some(1) {
                return Err(BAD_DER);
            }
            let d = r.expect(der::OCTET_STRING).ok_or(BAD_DER)?;
            if let Some(p) = r.optional(der::CTX0).ok_or(BAD_DER)?
                && der::single(p, der::OID) != Some(curve_oid(curve))
            {
                return Err(BAD_DER);
            }
            let public = match r.optional(der::CTX1).ok_or(BAD_DER)? {
                Some(p) => Some(Reader::new(p).bits().ok_or(BAD_DER)?),
                None => None,
            };
            if !r.is_empty() {
                return Err(BAD_DER);
            }
            if Some(curve) != want {
                return Err(wrong_curve);
            }
            let k = private_from(curve, d)?;
            if let Some(p) = public
                && parse_point(curve, p)? != (k.x.clone(), k.y.clone())
            {
                return Err(Error::Data("The public key does not match the private key"));
            }
            (KeyType::Private, Material::EcPrivate(k), curve)
        }
        (Format::Jwk, KeyData::Jwk(j)) => import_jwk(j, n.alg, want, extractable, usages)?,
        (Format::Spki | Format::Raw | Format::Pkcs8 | Format::Jwk, _) => return Err(Error::Data("Invalid keyData")),
    };
    let u = if ty == KeyType::Public { usages.intersect(pu) } else { usages };
    Ok(Key::new(KeyAlgorithm::Ec { alg: n.alg, curve }, ty, extractable, u, material))
}

fn import_jwk(j: &Jwk, alg: Alg, want: Option<Curve>, extractable: bool, usages: Usages) -> Result<(KeyType, Material, Curve), Error> {
    let private = j.d.is_some();
    let allowed = if private { private_usages(alg) } else { public_usages(alg) };
    if !usages.within(allowed) {
        return Err(bad_usages());
    }
    if j.kty.as_deref() != Some("EC") {
        return Err(Error::Data("The JWK \"kty\" member was not \"EC\""));
    }
    jwk_checks(j, usages, extractable, if alg == Alg::Ecdsa { "sig" } else { "enc" })?;
    let curve = j.crv.as_deref().and_then(curve_from_name);
    if curve.is_none() || curve != want {
        return Err(Error::Data("The JWK \"crv\" member was inconsistent with that specified by the Web Crypto call"));
    }
    let curve = curve.ok_or(op_err(()))?;
    if alg == Alg::Ecdsa
        && let Some(a) = j.alg.as_deref()
    {
        let c = match a {
            "ES256" => Some(Curve::P256),
            "ES384" => Some(Curve::P384),
            "ES512" => Some(Curve::P521),
            _ => None,
        };
        if c != Some(curve) {
            return Err(Error::Data("The JWK \"alg\" member was inconsistent with that specified by the Web Crypto call"));
        }
    }
    let s = curve.size();
    let x = jwk_bytes(&j.x)?;
    let y = jwk_bytes(&j.y)?;
    if x.0.len() != s || y.0.len() != s {
        return Err(Error::Data("Invalid EC point"));
    }
    if !sys::ec_public_valid(curve, &x.0, &y.0) {
        return Err(Error::Data("Invalid EC point"));
    }
    if private {
        let d = jwk_bytes(&j.d)?;
        if d.0.len() != s {
            return Err(Error::Data("Invalid EC private key"));
        }
        let k = private_from(curve, &d.0)?;
        if k.x != x.0 || k.y != y.0 {
            return Err(Error::Data("The public key does not match the private key"));
        }
        Ok((KeyType::Private, Material::EcPrivate(k), curve))
    } else {
        Ok((KeyType::Public, Material::EcPublic { x: x.0.clone(), y: y.0.clone() }, curve))
    }
}

pub fn export(format: Format, key: &Key) -> Result<KeyData, Error> {
    let KeyAlgorithm::Ec { curve, .. } = key.algorithm else { return Err(op_err(())) };
    let (x, y, d) = match &key.material {
        Material::EcPublic { x, y } => (x, y, None),
        Material::EcPrivate(k) => (&k.x, &k.y, Some(&k.d)),
        _ => return Err(op_err(())),
    };
    let need = |t: KeyType| if key.ty == t { Ok(()) } else { Err(Error::InvalidAccess("The key is not of the expected type")) };
    let params = Some((der::OID, curve_oid(curve)));
    match format {
        Format::Spki => {
            need(KeyType::Public)?;
            Ok(KeyData::Bytes(pkix::spki(pkix::OID_EC, params, &point(x, y))))
        }
        Format::Raw => {
            need(KeyType::Public)?;
            Ok(KeyData::Bytes(point(x, y)))
        }
        Format::Pkcs8 => {
            need(KeyType::Private)?;
            let d = d.ok_or(op_err(()))?;
            let mut body = Secret(Vec::new());
            der::uint(&[1], &mut body.0);
            der::tlv(der::OCTET_STRING, d, &mut body.0);
            let mut pubk = Vec::new();
            der::bits(&point(x, y), &mut pubk);
            der::tlv(der::CTX1, &pubk, &mut body.0);
            let inner = Secret(der::wrap(der::SEQUENCE, &body.0));
            Ok(KeyData::Bytes(pkix::pkcs8(pkix::OID_EC, params, &inner.0)))
        }
        Format::Jwk => Ok(KeyData::Jwk(Box::new({
            let mut j = Jwk::default();
            j.kty = Some("EC".into());
            j.crv = Some(curve_name(curve).into());
            j.x = Some(b64_encode(x));
            j.y = Some(b64_encode(y));
            j.d = d.map(|d| b64_encode(d));
            j.key_ops = key_ops(key.usages);
            j.ext = Some(key.extractable);
            j
        }))),
    }
}

pub fn sign(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    let (KeyAlgorithm::Ec { curve, .. }, Material::EcPrivate(k)) = (&key.algorithm, &key.material) else {
        return Err(Error::InvalidAccess("The key is not a private key"));
    };
    let digest = n.hash()?.digest(data)?;
    sys::ecdsa_sign(*curve, k, &digest).map_err(op_err)
}

pub fn verify(n: &Normalized, key: &Key, signature: &[u8], data: &[u8]) -> Result<bool, Error> {
    let (KeyAlgorithm::Ec { curve, .. }, Material::EcPublic { x, y }) = (&key.algorithm, &key.material) else {
        return Err(Error::InvalidAccess("The key is not a public key"));
    };
    if signature.len() != 2 * curve.size() {
        return Ok(false);
    }
    let digest = n.hash()?.digest(data)?;
    sys::ecdsa_verify(*curve, x, y, &digest, signature).map_err(op_err)
}

/// Comprobaciones comunes de ECDH y X25519 sobre la clave publica del otro lado.
pub fn check_peer<'a>(n: &'a Normalized, key: &Key) -> Result<&'a Key, Error> {
    let peer = n.key("public").ok_or(op_err(()))?;
    if peer.ty != KeyType::Public {
        return Err(Error::InvalidAccess("The public member is not a public key"));
    }
    if peer.algorithm.alg() != key.algorithm.alg() {
        return Err(Error::InvalidAccess("The public key algorithm does not match the private key"));
    }
    if key.ty != KeyType::Private {
        return Err(Error::InvalidAccess("The key is not a private key"));
    }
    Ok(peer)
}

/// Recorta un secreto a `length` bits (todo si no se pide longitud).
pub fn truncate(mut secret: Vec<u8>, length: Option<u32>) -> Result<Vec<u8>, Error> {
    let Some(l) = length else { return Ok(secret) };
    if l as usize > secret.len() * 8 {
        crate::wipe(&mut secret);
        return Err(Error::Operation("The length is larger than the derived secret"));
    }
    let bytes = (l as usize).div_ceil(8);
    crate::wipe(&mut secret[bytes..]);
    secret.truncate(bytes);
    if !l.is_multiple_of(8)
        && let Some(last) = secret.last_mut()
    {
        *last &= 0xFFu8 << (8 - l % 8);
    }
    Ok(secret)
}

pub fn derive(n: &Normalized, key: &Key, length: Option<u32>) -> Result<Vec<u8>, Error> {
    let peer = check_peer(n, key)?;
    let (KeyAlgorithm::Ec { curve, .. }, KeyAlgorithm::Ec { curve: pc, .. }) = (&key.algorithm, &peer.algorithm) else {
        return Err(op_err(()));
    };
    if curve != pc {
        return Err(Error::InvalidAccess("The public key curve does not match the private key"));
    }
    let (Material::EcPrivate(k), Material::EcPublic { x, y }) = (&key.material, &peer.material) else {
        return Err(op_err(()));
    };
    let s = sys::ecdh(*curve, k, x, y).map_err(op_err)?;
    truncate(s, length)
}
