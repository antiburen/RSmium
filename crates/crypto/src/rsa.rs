//! RSASSA-PKCS1-v1_5, RSA-PSS y RSA-OAEP (CNG).

use crate::alg::{Alg, Normalized};
use crate::der::{self, Reader};
use crate::jwk::{Jwk, b64_encode};
use crate::key::{Key, KeyAlgorithm, KeyType, Material, Usage, Usages};
use crate::ops::{Format, Generated, KeyData};
use crate::pkix::{self, BAD_DER, bad_usages, jwk_bytes, jwk_checks, key_ops};
use crate::{Error, Hash, Secret, op_err};
use rsm_sys::crypto::keys::{self as sys, RsaPrivate, RsaPublic, RsaSignPad};

/// Mayor modulo que se genera, en bits.
pub const MAX_GENERATE_BITS: u32 = 8192;
/// Mayor modulo que se acepta, en bytes (16384 bits, como Chrome).
const MAX_MODULUS: usize = 2048;
/// Mayor exponente publico, en bytes.
const MAX_EXPONENT: usize = 8;

fn private_usages(alg: Alg) -> Usages {
    if alg == Alg::RsaOaep { Usages::of(&[Usage::Decrypt, Usage::UnwrapKey]) } else { Usages::of(&[Usage::Sign]) }
}

fn public_usages(alg: Alg) -> Usages {
    if alg == Alg::RsaOaep { Usages::of(&[Usage::Encrypt, Usage::WrapKey]) } else { Usages::of(&[Usage::Verify]) }
}

fn strip(b: &[u8]) -> &[u8] {
    let i = b.iter().position(|&x| x != 0).unwrap_or(b.len());
    &b[i..]
}

fn bits(n: &[u8]) -> u32 {
    let n = strip(n);
    if n.is_empty() { 0 } else { (n.len() * 8) as u32 - n[0].leading_zeros() }
}

fn jwk_alg(alg: Alg, h: Hash) -> &'static str {
    match (alg, h) {
        (Alg::RsassaPkcs1, Hash::Sha1) => "RS1",
        (Alg::RsassaPkcs1, Hash::Sha256) => "RS256",
        (Alg::RsassaPkcs1, Hash::Sha384) => "RS384",
        (Alg::RsassaPkcs1, Hash::Sha512) => "RS512",
        (Alg::RsaPss, Hash::Sha1) => "PS1",
        (Alg::RsaPss, Hash::Sha256) => "PS256",
        (Alg::RsaPss, Hash::Sha384) => "PS384",
        (Alg::RsaPss, Hash::Sha512) => "PS512",
        (_, Hash::Sha1) => "RSA-OAEP",
        (_, Hash::Sha256) => "RSA-OAEP-256",
        (_, Hash::Sha384) => "RSA-OAEP-384",
        (_, Hash::Sha512) => "RSA-OAEP-512",
    }
}

fn algorithm(alg: Alg, n: &[u8], e: &[u8], hash: Hash) -> KeyAlgorithm {
    KeyAlgorithm::Rsa { alg, modulus_length: bits(n), public_exponent: strip(e).to_vec(), hash }
}

pub fn generate(n: &Normalized, extractable: bool, usages: Usages) -> Result<Generated, Error> {
    let (pu, su) = (public_usages(n.alg), private_usages(n.alg));
    if !usages.within(pu.union(su)) {
        return Err(bad_usages());
    }
    let hash = n.hash()?;
    let len = n.num("modulusLength").unwrap_or(0);
    // CNG genera modulos de 512 a 16384 bits en pasos de 64; mas de 8192 puede tardar minutos y no se
    // puede interrumpir, asi que se generan hasta 8192 (se importan hasta 16384).
    if !(512..=MAX_GENERATE_BITS).contains(&len) || !len.is_multiple_of(64) {
        return Err(Error::Operation("The modulus length is not supported"));
    }
    // CNG solo genera claves con exponente 65537.
    if strip(n.bytes("publicExponent").unwrap_or(&[])) != [1, 0, 1] {
        return Err(Error::Operation("The public exponent is not supported"));
    }
    let k = sys::rsa_generate(len).map_err(op_err)?;
    let alg = algorithm(n.alg, &k.n, &k.e, hash);
    let public =
        Key::new(alg.clone(), KeyType::Public, true, usages.intersect(pu), Material::RsaPublic(RsaPublic { n: strip(&k.n).to_vec(), e: strip(&k.e).to_vec() }));
    let private = Key::new(alg, KeyType::Private, extractable, usages.intersect(su), Material::RsaPrivate(k));
    Ok(Generated::Pair { public: Box::new(public), private: Box::new(private) })
}

fn check_public(n: &[u8], e: &[u8]) -> Result<RsaPublic, Error> {
    let (n, e) = (strip(n), strip(e));
    if n.is_empty() || e.is_empty() || n.len() > MAX_MODULUS || e.len() > MAX_EXPONENT {
        return Err(Error::Data("Invalid RSA key"));
    }
    // El exponente publico es impar y mayor que 1; el modulo, impar.
    if e == [1] || e[e.len() - 1] & 1 == 0 || n[n.len() - 1] & 1 == 0 {
        return Err(Error::Data("Invalid RSA key"));
    }
    let k = RsaPublic { n: n.to_vec(), e: e.to_vec() };
    if !sys::rsa_public_valid(&k) {
        return Err(Error::Data("Invalid RSA key"));
    }
    Ok(k)
}

/// Limbs little-endian de un entero big-endian.
fn limbs(b: &[u8], n: usize) -> Vec<u64> {
    let mut l = vec![0u64; n];
    for (i, x) in b.iter().rev().enumerate() {
        if i / 8 < n {
            l[i / 8] |= (*x as u64) << (8 * (i % 8));
        }
    }
    l
}

/// `x mod m` bit a bit, restando siempre y eligiendo con mascara: el tiempo no depende de `x` (que es
/// `d`, secreto) mas que por su longitud.
fn ct_mod(x: &[u8], m: &[u8]) -> Vec<u64> {
    let n = m.len().div_ceil(8) + 1;
    let ml = limbs(m, n);
    let mut r = vec![0u64; n];
    let mut t = vec![0u64; n];
    for bit in (0..x.len() * 8).rev() {
        let b = ((x[x.len() - 1 - bit / 8] >> (bit % 8)) & 1) as u64;
        let mut carry = b;
        for w in r.iter_mut() {
            let next = *w >> 63;
            *w = (*w << 1) | carry;
            carry = next;
        }
        let mut borrow = 0u64;
        for i in 0..n {
            let (s1, b1) = r[i].overflowing_sub(ml[i]);
            let (s2, b2) = s1.overflowing_sub(borrow);
            t[i] = s2;
            borrow = (b1 | b2) as u64;
        }
        let mask = std::hint::black_box(borrow.wrapping_sub(1));
        for i in 0..n {
            r[i] = (r[i] & !mask) | (t[i] & mask);
        }
    }
    crate::wipe_u64(&mut t);
    r
}

/// `d mod (f - 1) == df` (f es un primo impar), en tiempo constante.
fn crt_matches(d: &[u8], f: &[u8], df: &[u8]) -> bool {
    let f = strip(f);
    let Some((&last, head)) = f.split_last() else { return false };
    if last & 1 == 0 {
        return false;
    }
    let mut fm1 = head.to_vec();
    fm1.push(last - 1);
    let mut r = ct_mod(d, &fm1);
    let mut want = limbs(strip(df), r.len());
    let mut diff = 0u64;
    for (a, b) in r.iter().zip(&want) {
        diff |= a ^ b;
    }
    let ok = strip(df).len() <= r.len() * 8;
    crate::wipe_u64(&mut r);
    crate::wipe_u64(&mut want);
    ok && std::hint::black_box(diff) == 0
}

/// Ademas de que CNG la acepte, la privada debe ser coherente con su publica (d y los parametros
/// CRT): una firma de prueba con la privada se verifica con la publica.
fn check_private(k: RsaPrivate) -> Result<RsaPrivate, Error> {
    let public = check_public(&k.n, &k.e)?;
    if !sys::rsa_private_valid(&k) {
        return Err(Error::Data("Invalid RSA key"));
    }
    let digest = [0x5Au8; 32];
    let hash = rsm_sys::crypto::HashAlg::Sha256;
    let ok = sys::rsa_sign(&k, hash, &digest, RsaSignPad::Pkcs1)
        .ok()
        .is_some_and(|s| sys::rsa_verify(&public, hash, &digest, &s, RsaSignPad::Pkcs1).unwrap_or(false));
    // CNG firma con los parametros CRT y no usa `d`: se comprueba aparte (d = dp mod p-1, dq mod q-1).
    // Y lo que CNG guarda (puede recalcular `qi`) debe ser lo importado.
    let same = sys::rsa_private_roundtrip(&k)
        .is_ok_and(|c| [(&c.dp, &k.dp), (&c.dq, &k.dq), (&c.qi, &k.qi), (&c.p, &k.p), (&c.q, &k.q)].iter().all(|(a, b)| crate::ct_eq(strip(a), strip(b))));
    if !ok || !same || !crt_matches(&k.d, &k.p, &k.dp) || !crt_matches(&k.d, &k.q, &k.dq) {
        return Err(Error::Data("The RSA private key is inconsistent"));
    }
    Ok(k)
}

fn private_from_der(body: &[u8]) -> Result<RsaPrivate, Error> {
    let seq = der::single(body, der::SEQUENCE).ok_or(BAD_DER)?;
    let mut r = Reader::new(seq);
    // Version 0: dos primos (la 1, con varios primos, no se admite).
    if r.small() != Some(0) {
        return Err(BAD_DER);
    }
    let mut next = || r.uint().map(<[u8]>::to_vec).ok_or(BAD_DER);
    let (n, e, d, p, q, dp, dq, qi) = (next()?, next()?, next()?, next()?, next()?, next()?, next()?, next()?);
    if !r.is_empty() {
        return Err(BAD_DER);
    }
    check_private(RsaPrivate { n, e, d, p, q, dp, dq, qi })
}

pub fn import(format: Format, data: &KeyData, n: &Normalized, extractable: bool, usages: Usages) -> Result<Key, Error> {
    let (pu, su) = (public_usages(n.alg), private_usages(n.alg));
    let hash = n.hash()?;
    let (ty, material) = match (format, data) {
        (Format::Spki, KeyData::Bytes(b)) => {
            if !usages.within(pu) {
                return Err(bad_usages());
            }
            let (oid, params, key) = pkix::parse_spki(b)?;
            if oid != pkix::OID_RSA || !matches!(params, None | Some((der::NULL, []))) {
                return Err(BAD_DER);
            }
            let seq = der::single(key, der::SEQUENCE).ok_or(BAD_DER)?;
            let mut r = Reader::new(seq);
            let (m, e) = (r.uint().ok_or(BAD_DER)?, r.uint().ok_or(BAD_DER)?);
            if !r.is_empty() {
                return Err(BAD_DER);
            }
            (KeyType::Public, Material::RsaPublic(check_public(m, e)?))
        }
        (Format::Pkcs8, KeyData::Bytes(b)) => {
            if !usages.within(su) {
                return Err(bad_usages());
            }
            let (oid, params, body) = pkix::parse_pkcs8(b)?;
            if oid != pkix::OID_RSA || !matches!(params, None | Some((der::NULL, []))) {
                return Err(BAD_DER);
            }
            (KeyType::Private, Material::RsaPrivate(private_from_der(body)?))
        }
        (Format::Jwk, KeyData::Jwk(j)) => import_jwk(j, n.alg, hash, extractable, usages)?,
        (Format::Spki | Format::Pkcs8 | Format::Jwk, _) => return Err(Error::Data("Invalid keyData")),
        (Format::Raw, _) => return Err(Error::NotSupported("Unsupported import key format for algorithm")),
    };
    let (m, e) = match &material {
        Material::RsaPublic(k) => (k.n.clone(), k.e.clone()),
        Material::RsaPrivate(k) => (k.n.clone(), k.e.clone()),
        _ => return Err(op_err(())),
    };
    Ok(Key::new(algorithm(n.alg, &m, &e, hash), ty, extractable, usages, material))
}

fn import_jwk(j: &Jwk, alg: Alg, hash: Hash, extractable: bool, usages: Usages) -> Result<(KeyType, Material), Error> {
    let private = j.d.is_some();
    if !usages.within(if private { private_usages(alg) } else { public_usages(alg) }) {
        return Err(bad_usages());
    }
    if j.kty.as_deref() != Some("RSA") {
        return Err(Error::Data("The JWK \"kty\" member was not \"RSA\""));
    }
    if j.alg.as_deref().is_some_and(|a| a != jwk_alg(alg, hash)) {
        return Err(Error::Data("The JWK \"alg\" member was inconsistent with that specified by the Web Crypto call"));
    }
    jwk_checks(j, usages, extractable, if alg == Alg::RsaOaep { "enc" } else { "sig" })?;
    if j.oth {
        return Err(Error::NotSupported("The JWK \"oth\" member is not supported"));
    }
    let m = jwk_bytes(&j.n)?;
    let e = jwk_bytes(&j.e)?;
    if !private {
        return Ok((KeyType::Public, Material::RsaPublic(check_public(&m.0, &e.0)?)));
    }
    let get = |v: &Option<String>| jwk_bytes(v).map(|s| s.0.clone());
    let k = RsaPrivate { n: m.0.clone(), e: e.0.clone(), d: get(&j.d)?, p: get(&j.p)?, q: get(&j.q)?, dp: get(&j.dp)?, dq: get(&j.dq)?, qi: get(&j.qi)? };
    Ok((KeyType::Private, Material::RsaPrivate(check_private(k)?)))
}

pub fn export(format: Format, key: &Key) -> Result<KeyData, Error> {
    let KeyAlgorithm::Rsa { alg, hash, .. } = key.algorithm else { return Err(op_err(())) };
    let null = Some((der::NULL, &[][..]));
    match (format, &key.material) {
        (Format::Spki, Material::RsaPublic(k)) => {
            let mut b = Vec::new();
            der::uint(&k.n, &mut b);
            der::uint(&k.e, &mut b);
            Ok(KeyData::Bytes(pkix::spki(pkix::OID_RSA, null, &der::wrap(der::SEQUENCE, &b))))
        }
        (Format::Pkcs8, Material::RsaPrivate(k)) => {
            let mut b = Secret(Vec::new());
            der::uint(&[], &mut b.0);
            for v in [&k.n, &k.e, &k.d, &k.p, &k.q, &k.dp, &k.dq, &k.qi] {
                der::uint(v, &mut b.0);
            }
            let inner = Secret(der::wrap(der::SEQUENCE, &b.0));
            Ok(KeyData::Bytes(pkix::pkcs8(pkix::OID_RSA, null, &inner.0)))
        }
        (Format::Spki | Format::Pkcs8, _) => Err(Error::InvalidAccess("The key is not of the expected type")),
        (Format::Jwk, m) => {
            let b = |v: &[u8]| Some(b64_encode(strip(v)));
            let mut j = {
                let mut j = Jwk::default();
                j.kty = Some("RSA".into());
                j.alg = Some(jwk_alg(alg, hash).into());
                j.key_ops = key_ops(key.usages);
                j.ext = Some(key.extractable);
                j
            };
            match m {
                Material::RsaPublic(k) => {
                    j.n = b(&k.n);
                    j.e = b(&k.e);
                }
                Material::RsaPrivate(k) => {
                    j.n = b(&k.n);
                    j.e = b(&k.e);
                    j.d = b(&k.d);
                    j.p = b(&k.p);
                    j.q = b(&k.q);
                    j.dp = b(&k.dp);
                    j.dq = b(&k.dq);
                    j.qi = b(&k.qi);
                }
                _ => return Err(op_err(())),
            }
            Ok(KeyData::Jwk(Box::new(j)))
        }
        (Format::Raw, _) => Err(Error::NotSupported("Unsupported export key format for algorithm")),
    }
}

fn key_hash(key: &Key) -> Result<Hash, Error> {
    match key.algorithm {
        KeyAlgorithm::Rsa { hash, .. } => Ok(hash),
        _ => Err(op_err(())),
    }
}

fn pad(n: &Normalized) -> RsaSignPad {
    if n.alg == Alg::RsaPss { RsaSignPad::Pss { salt: n.num("saltLength").unwrap_or(0) } } else { RsaSignPad::Pkcs1 }
}

pub fn sign(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    let Material::RsaPrivate(k) = &key.material else {
        return Err(Error::InvalidAccess("The key is not a private key"));
    };
    let hash = key_hash(key)?;
    let digest = hash.digest(data)?;
    sys::rsa_sign(k, hash.sys(), &digest, pad(n)).map_err(op_err)
}

pub fn verify(n: &Normalized, key: &Key, signature: &[u8], data: &[u8]) -> Result<bool, Error> {
    let Material::RsaPublic(k) = &key.material else {
        return Err(Error::InvalidAccess("The key is not a public key"));
    };
    let hash = key_hash(key)?;
    let digest = hash.digest(data)?;
    // Una firma mal formada o de otra longitud es una firma invalida, no un error.
    Ok(sys::rsa_verify(k, hash.sys(), &digest, signature, pad(n)).unwrap_or(false))
}

pub fn encrypt(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    let Material::RsaPublic(k) = &key.material else {
        return Err(Error::InvalidAccess("The key is not a public key"));
    };
    sys::rsa_oaep_encrypt(k, key_hash(key)?.sys(), n.bytes("label").unwrap_or(&[]), data).map_err(op_err)
}

pub fn decrypt(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    let Material::RsaPrivate(k) = &key.material else {
        return Err(Error::InvalidAccess("The key is not a private key"));
    };
    // RFC 8017, 7.1.2, paso 1: el texto cifrado mide exactamente lo que el modulo (CNG acepta mas).
    if data.len() != strip(&k.n).len() {
        return Err(op_err(()));
    }
    sys::rsa_oaep_decrypt(k, key_hash(key)?.sys(), n.bytes("label").unwrap_or(&[]), data).map_err(op_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alg::{Op, Value, dictionary};

    #[test]
    fn oaep_rechaza_texto_de_otra_longitud() {
        let (alg, _) = dictionary(Op::GenerateKey, "RSA-OAEP").unwrap();
        let mut n = Normalized::new(alg);
        n.members = vec![("modulusLength", Value::Num(1024)), ("publicExponent", Value::Bytes(vec![1, 0, 1])), ("hash", Value::Hash(Hash::Sha256))];
        let usages = Usages::of(&[Usage::Encrypt, Usage::Decrypt]);
        let Generated::Pair { public, private } = generate(&n, false, usages).unwrap() else { panic!() };
        let p = Normalized::new(Alg::RsaOaep);
        let mut c = encrypt(&p, &public, b"hola").unwrap();
        assert_eq!(decrypt(&p, &private, &c).unwrap(), b"hola");
        c.push(0);
        assert!(decrypt(&p, &private, &c).is_err());
        c.truncate(c.len() - 2);
        assert!(decrypt(&p, &private, &c).is_err());
    }

    #[test]
    fn rechaza_exponentes_y_privadas_incoherentes() {
        let good = sys::rsa_generate(1024).unwrap();
        assert!(check_public(&good.n, &good.e).is_ok());
        assert!(check_public(&good.n, &[1]).is_err());
        assert!(check_public(&good.n, &[1, 0, 0]).is_err());
        let copy = |f: &dyn Fn(&mut RsaPrivate)| {
            let mut k = RsaPrivate {
                n: good.n.clone(),
                e: good.e.clone(),
                d: good.d.clone(),
                p: good.p.clone(),
                q: good.q.clone(),
                dp: good.dp.clone(),
                dq: good.dq.clone(),
                qi: good.qi.clone(),
            };
            f(&mut k);
            k
        };
        assert!(check_private(copy(&|_| {})).is_ok());
        assert!(check_private(copy(&|k| k.d[10] ^= 1)).is_err());
        assert!(check_private(copy(&|k| k.dp[5] ^= 1)).is_err());
        assert!(check_private(copy(&|k| k.qi[5] ^= 1)).is_err());
    }
}
