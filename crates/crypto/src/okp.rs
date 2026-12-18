//! Ed25519 (RFC 8032) y X25519 (RFC 7748), los dos en `ed25519.rs`: claves de 32 bytes.

use crate::alg::{Alg, Normalized};
use crate::der;
use crate::ec::{check_peer, truncate};
use crate::ed25519;
use crate::jwk::{Jwk, b64_encode};
use crate::key::{Key, KeyAlgorithm, KeyType, Material, Usage, Usages};
use crate::ops::{Format, Generated, KeyData};
use crate::pkix::{self, BAD_DER, bad_usages, jwk_bytes, jwk_checks, key_ops};
use crate::{Error, Secret, op_err};

fn private_usages(alg: Alg) -> Usages {
    if alg == Alg::Ed25519 { Usages::of(&[Usage::Sign]) } else { Usages::of(&[Usage::DeriveKey, Usage::DeriveBits]) }
}

fn public_usages(alg: Alg) -> Usages {
    if alg == Alg::Ed25519 { Usages::of(&[Usage::Verify]) } else { Usages::empty() }
}

fn oid(alg: Alg) -> &'static [u8] {
    if alg == Alg::Ed25519 { pkix::OID_ED25519 } else { pkix::OID_X25519 }
}

fn arr(b: &[u8]) -> Result<[u8; 32], Error> {
    b.try_into().map_err(|_| Error::Data("The key must be 32 bytes long"))
}

/// Clave publica de una privada.
fn public_of(alg: Alg, secret: &[u8; 32]) -> Result<[u8; 32], Error> {
    if alg == Alg::Ed25519 { ed25519::public_key(secret) } else { Ok(ed25519::x25519_public(secret)) }
}

pub fn generate(n: &Normalized, extractable: bool, usages: Usages) -> Result<Generated, Error> {
    let (pu, su) = (public_usages(n.alg), private_usages(n.alg));
    if !usages.within(pu.union(su)) {
        return Err(bad_usages());
    }
    let (secret, public) = if n.alg == Alg::Ed25519 {
        let mut seed = [0u8; 32];
        rsm_sys::crypto::random_bytes(&mut seed).map_err(op_err)?;
        let p = ed25519::public_key(&seed)?;
        (seed, p)
    } else {
        let mut k = [0u8; 32];
        rsm_sys::crypto::random_bytes(&mut k).map_err(op_err)?;
        let p = ed25519::x25519_public(&k);
        (k, p)
    };
    let alg = KeyAlgorithm::Plain(n.alg);
    let pk = Key::new(alg.clone(), KeyType::Public, true, usages.intersect(pu), Material::OkpPublic(public));
    let sk = Key::new(alg, KeyType::Private, extractable, usages.intersect(su), Material::OkpPrivate { secret, public });
    Ok(Generated::Pair { public: Box::new(pk), private: Box::new(sk) })
}

pub fn import(format: Format, data: &KeyData, n: &Normalized, extractable: bool, usages: Usages) -> Result<Key, Error> {
    let (pu, su) = (public_usages(n.alg), private_usages(n.alg));
    let material = match (format, data) {
        (Format::Spki, KeyData::Bytes(b)) => {
            if !usages.within(pu) {
                return Err(bad_usages());
            }
            let (o, params, key) = pkix::parse_spki(b)?;
            if o != oid(n.alg) || params.is_some() {
                return Err(BAD_DER);
            }
            Material::OkpPublic(arr(key)?)
        }
        (Format::Raw, KeyData::Bytes(b)) => {
            if !usages.within(pu) {
                return Err(bad_usages());
            }
            Material::OkpPublic(arr(b)?)
        }
        (Format::Pkcs8, KeyData::Bytes(b)) => {
            if !usages.within(su) {
                return Err(bad_usages());
            }
            let (o, params, body) = pkix::parse_pkcs8(b)?;
            if o != oid(n.alg) || params.is_some() {
                return Err(BAD_DER);
            }
            // CurvePrivateKey ::= OCTET STRING (RFC 8410).
            let secret = arr(der::single(body, der::OCTET_STRING).ok_or(BAD_DER)?)?;
            let public = public_of(n.alg, &secret)?;
            Material::OkpPrivate { secret, public }
        }
        (Format::Jwk, KeyData::Jwk(j)) => import_jwk(j, n.alg, extractable, usages)?,
        _ => return Err(Error::Data("Invalid keyData")),
    };
    let ty = if matches!(material, Material::OkpPublic(_)) { KeyType::Public } else { KeyType::Private };
    Ok(Key::new(KeyAlgorithm::Plain(n.alg), ty, extractable, usages, material))
}

fn import_jwk(j: &Jwk, alg: Alg, extractable: bool, usages: Usages) -> Result<Material, Error> {
    let private = j.d.is_some();
    if !usages.within(if private { private_usages(alg) } else { public_usages(alg) }) {
        return Err(bad_usages());
    }
    if j.kty.as_deref() != Some("OKP") {
        return Err(Error::Data("The JWK \"kty\" member was not \"OKP\""));
    }
    if j.crv.as_deref() != Some(alg.name()) {
        return Err(Error::Data("The JWK \"crv\" member was inconsistent with that specified by the Web Crypto call"));
    }
    if alg == Alg::Ed25519 && j.alg.as_deref().is_some_and(|a| a != "Ed25519" && a != "EdDSA") {
        return Err(Error::Data("The JWK \"alg\" member was inconsistent with that specified by the Web Crypto call"));
    }
    jwk_checks(j, usages, extractable, if alg == Alg::Ed25519 { "sig" } else { "enc" })?;
    let x = arr(&jwk_bytes(&j.x)?.0)?;
    if !private {
        return Ok(Material::OkpPublic(x));
    }
    let secret = arr(&jwk_bytes(&j.d)?.0)?;
    let public = public_of(alg, &secret)?;
    if public != x {
        return Err(Error::Data("The public key does not match the private key"));
    }
    Ok(Material::OkpPrivate { secret, public })
}

pub fn export(format: Format, key: &Key) -> Result<KeyData, Error> {
    let alg = key.algorithm.alg();
    let (public, secret) = match &key.material {
        Material::OkpPublic(p) => (p, None),
        Material::OkpPrivate { secret, public } => (public, Some(secret)),
        _ => return Err(op_err(())),
    };
    let wrong = Error::InvalidAccess("The key is not of the expected type");
    match format {
        Format::Spki if secret.is_none() => Ok(KeyData::Bytes(pkix::spki(oid(alg), None, public))),
        Format::Raw if secret.is_none() => Ok(KeyData::Bytes(public.to_vec())),
        Format::Pkcs8 => {
            let s = secret.ok_or(wrong)?;
            let inner = Secret(der::wrap(der::OCTET_STRING, s));
            Ok(KeyData::Bytes(pkix::pkcs8(oid(alg), None, &inner.0)))
        }
        Format::Spki | Format::Raw => Err(wrong),
        Format::Jwk => Ok(KeyData::Jwk(Box::new({
            let mut j = Jwk::default();
            j.kty = Some("OKP".into());
            j.crv = Some(alg.name().into());
            j.alg = (alg == Alg::Ed25519).then(|| "Ed25519".into());
            j.x = Some(b64_encode(public));
            j.d = secret.map(|s| b64_encode(s));
            j.key_ops = key_ops(key.usages);
            j.ext = Some(key.extractable);
            j
        }))),
    }
}

pub fn sign(key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    let Material::OkpPrivate { secret, public } = &key.material else {
        return Err(Error::InvalidAccess("The key is not a private key"));
    };
    Ok(ed25519::sign(secret, public, data)?.to_vec())
}

pub fn verify(key: &Key, signature: &[u8], data: &[u8]) -> Result<bool, Error> {
    let Material::OkpPublic(public) = &key.material else {
        return Err(Error::InvalidAccess("The key is not a public key"));
    };
    let Ok(sig) = <&[u8; 64]>::try_from(signature) else { return Ok(false) };
    Ok(ed25519::verify(public, data, sig))
}

pub fn derive(n: &Normalized, key: &Key, length: Option<u32>) -> Result<Vec<u8>, Error> {
    let peer = check_peer(n, key)?;
    let (Material::OkpPrivate { secret, .. }, Material::OkpPublic(p)) = (&key.material, &peer.material) else {
        return Err(op_err(()));
    };
    let mut s = ed25519::x25519(secret, p);
    // Punto de orden pequeno: secreto nulo (RFC 7748, 6.1).
    if s.iter().fold(0u8, |a, b| a | b) == 0 {
        return Err(Error::Operation("The derived secret is zero"));
    }
    let out = s.to_vec();
    crate::wipe(&mut s);
    truncate(out, length)
}
