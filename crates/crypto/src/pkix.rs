//! `SubjectPublicKeyInfo` (RFC 5280) y `PrivateKeyInfo` (PKCS #8, RFC 5208 y 5958), y las
//! comprobaciones comunes de las claves JWK.

use crate::der::{self, Reader};
use crate::jwk::{Jwk, b64_decode};
use crate::key::Usages;
use crate::{Error, Secret};

pub const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
pub const OID_EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
pub const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
pub const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
pub const OID_P521: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x23];
pub const OID_X25519: &[u8] = &[0x2b, 0x65, 0x6e];
pub const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];

pub(crate) const BAD_DER: Error = Error::Data("Invalid keyData");

/// Parametros de un `AlgorithmIdentifier`: ausentes o un elemento (etiqueta, contenido).
pub type Params<'a> = Option<(u8, &'a [u8])>;

fn algorithm_identifier(body: &[u8]) -> Option<(&[u8], Params<'_>)> {
    let mut r = Reader::new(body);
    let oid = r.expect(der::OID)?;
    let params = if r.is_empty() { None } else { Some(r.read()?) };
    r.is_empty().then_some((oid, params))
}

/// SPKI: (OID del algoritmo, parametros, clave publica).
pub fn parse_spki(data: &[u8]) -> Result<(&[u8], Params<'_>, &[u8]), Error> {
    let seq = der::single(data, der::SEQUENCE).ok_or(BAD_DER)?;
    let mut r = Reader::new(seq);
    let ai = r.expect(der::SEQUENCE).ok_or(BAD_DER)?;
    let key = r.bits().ok_or(BAD_DER)?;
    if !r.is_empty() {
        return Err(BAD_DER);
    }
    let (oid, params) = algorithm_identifier(ai).ok_or(BAD_DER)?;
    Ok((oid, params, key))
}

/// PKCS #8: (OID del algoritmo, parametros, contenido de `privateKey`). Admite la version 2 de
/// RFC 5958 con atributos o clave publica, que se ignoran.
pub fn parse_pkcs8(data: &[u8]) -> Result<(&[u8], Params<'_>, &[u8]), Error> {
    let seq = der::single(data, der::SEQUENCE).ok_or(BAD_DER)?;
    let mut r = Reader::new(seq);
    let version = r.small().ok_or(BAD_DER)?;
    if version > 1 {
        return Err(BAD_DER);
    }
    let ai = r.expect(der::SEQUENCE).ok_or(BAD_DER)?;
    let key = r.expect(der::OCTET_STRING).ok_or(BAD_DER)?;
    r.optional(der::CTX0).ok_or(BAD_DER)?;
    if version == 1 {
        r.optional(0x81).ok_or(BAD_DER)?;
    }
    if !r.is_empty() {
        return Err(BAD_DER);
    }
    let (oid, params) = algorithm_identifier(ai).ok_or(BAD_DER)?;
    Ok((oid, params, key))
}

fn alg_id(oid: &[u8], params: Option<(u8, &[u8])>) -> Vec<u8> {
    let mut b = Vec::new();
    der::tlv(der::OID, oid, &mut b);
    if let Some((t, p)) = params {
        der::tlv(t, p, &mut b);
    }
    der::wrap(der::SEQUENCE, &b)
}

/// SPKI con ese algoritmo y esa clave publica.
pub fn spki(oid: &[u8], params: Option<(u8, &[u8])>, key: &[u8]) -> Vec<u8> {
    let mut b = alg_id(oid, params);
    der::bits(key, &mut b);
    der::wrap(der::SEQUENCE, &b)
}

/// PKCS #8 (version 1) con ese algoritmo y ese contenido de `privateKey`.
pub fn pkcs8(oid: &[u8], params: Option<(u8, &[u8])>, private: &[u8]) -> Vec<u8> {
    let mut b = Secret(Vec::new());
    der::uint(&[], &mut b.0);
    b.0.extend_from_slice(&alg_id(oid, params));
    der::tlv(der::OCTET_STRING, private, &mut b.0);
    der::wrap(der::SEQUENCE, &b.0)
}

/// Pasos comunes de la importacion JWK: `use`, `key_ops` y `ext`.
pub fn jwk_checks(jwk: &Jwk, usages: Usages, extractable: bool, expected_use: &str) -> Result<(), Error> {
    if !usages.is_empty() && jwk.use_.as_deref().is_some_and(|u| u != expected_use) {
        return Err(Error::Data("The JWK \"use\" member was inconsistent with that specified by the Web Crypto call"));
    }
    if let Some(ops) = &jwk.key_ops {
        for (i, o) in ops.iter().enumerate() {
            if ops[..i].contains(o) {
                return Err(Error::Data("The JWK \"key_ops\" member contains a duplicate value"));
            }
        }
        if usages.list().iter().any(|u| !ops.iter().any(|o| o == u.name())) {
            return Err(Error::Data("The JWK \"key_ops\" member was inconsistent with that specified by the Web Crypto call"));
        }
    }
    if jwk.ext == Some(false) && extractable {
        return Err(Error::Data("The JWK \"ext\" member was inconsistent with that specified by the Web Crypto call"));
    }
    Ok(())
}

/// Miembro base64url obligatorio de un JWK.
pub fn jwk_bytes(v: &Option<String>) -> Result<Secret, Error> {
    let s = v.as_deref().ok_or(Error::Data("A required JWK member is missing"))?;
    b64_decode(s).map(Secret).ok_or(Error::Data("A JWK member is not valid base64url"))
}

/// Usos de una clave exportada a JWK.
pub fn key_ops(usages: Usages) -> Option<Vec<String>> {
    Some(usages.names().into_iter().map(String::from).collect())
}

pub(crate) fn bad_usages() -> Error {
    Error::Syntax("Cannot create a key using the specified key usages")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::Usage;

    #[test]
    fn spki_y_pkcs8_ida_y_vuelta() {
        let s = spki(OID_ED25519, None, &[7; 32]);
        let (oid, params, key) = parse_spki(&s).unwrap();
        assert_eq!((oid, params, key), (OID_ED25519, None, &[7u8; 32][..]));
        let p = pkcs8(OID_EC, Some((der::OID, OID_P256)), b"clave");
        let (oid, params, key) = parse_pkcs8(&p).unwrap();
        assert_eq!((oid, params, key), (OID_EC, Some((der::OID, OID_P256)), &b"clave"[..]));
        // Basura detras, truncados y version desconocida.
        let mut q = p.clone();
        q.push(0);
        assert!(parse_pkcs8(&q).is_err());
        assert!(parse_pkcs8(&p[..p.len() - 1]).is_err());
        let mut v = p.clone();
        v[4] = 5;
        assert!(parse_pkcs8(&v).is_err());
        assert!(parse_spki(&[]).is_err());
    }

    #[test]
    fn comprobaciones_jwk() {
        let u = Usages::of(&[Usage::Sign]);
        let mut j = Jwk::default();
        j.use_ = Some("enc".into());
        assert!(jwk_checks(&j, u, true, "sig").is_err());
        assert!(jwk_checks(&j, Usages::empty(), true, "sig").is_ok());
        j.use_ = None;
        j.key_ops = Some(vec!["sign".into(), "sign".into()]);
        assert!(jwk_checks(&j, u, true, "sig").is_err());
        j.key_ops = Some(vec!["verify".into()]);
        assert!(jwk_checks(&j, u, true, "sig").is_err());
        j.key_ops = Some(vec!["verify".into(), "sign".into()]);
        assert!(jwk_checks(&j, u, true, "sig").is_ok());
        j.ext = Some(false);
        assert!(jwk_checks(&j, u, true, "sig").is_err());
        assert!(jwk_checks(&j, u, false, "sig").is_ok());
    }
}
