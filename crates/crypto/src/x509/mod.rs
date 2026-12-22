//! Certificados X.509 (RFC 5280): lectura estricta de DER hostil y verificacion de su firma.
//!
//! Se lee lo que necesita un cliente TLS: el `TBSCertificate` tal cual (para comprobar la firma),
//! version, numero de serie, emisor y sujeto (DER sin interpretar), validez, clave publica y las
//! extensiones que deciden si sirve para un servidor (nombres alternativos, uso extendido, uso de
//! la clave y restricciones basicas). Una extension critica que no se entiende se marca; la politica
//! ([`policy`]) la rechaza. Sin recursion y con tamanos acotados por [`MAX_CERT`].

pub mod policy;

#[cfg(test)]
mod tests;

use crate::der::{self, Reader};
use crate::prim::sha2::HashKind;
use crate::prim::sig::{self, PublicKey, SigAlg};

/// Mayor certificado que se acepta.
pub const MAX_CERT: usize = der::MAX_DER;

const OID_SHA256_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const OID_SHA384_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
const OID_SHA512_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
const OID_RSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
const OID_MGF1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x08];
const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
const OID_ECDSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OID_SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
const OID_SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];

const OID_EXT_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
const OID_EXT_SAN: &[u8] = &[0x55, 0x1d, 0x11];
const OID_EXT_BASIC: &[u8] = &[0x55, 0x1d, 0x13];
const OID_EXT_EKU: &[u8] = &[0x55, 0x1d, 0x25];
/// Extensiones que se entienden aunque las procese la validacion de la cadena: restricciones de
/// nombres y de politicas, politicas e `inhibitAnyPolicy`.
const OID_EXT_CHAIN: &[&[u8]] = &[&[0x55, 0x1d, 0x1e], &[0x55, 0x1d, 0x24], &[0x55, 0x1d, 0x20], &[0x55, 0x1d, 0x36]];

/// `id-kp-serverAuth` (1.3.6.1.5.5.7.3.1) y `anyExtendedKeyUsage` (2.5.29.37.0).
pub const OID_KP_SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
pub const OID_ANY_EKU: &[u8] = &[0x55, 0x1d, 0x25, 0x00];

/// Bit `digitalSignature` de `KeyUsage` (el primero de la cadena de bits) y `keyCertSign`.
pub const KU_DIGITAL_SIGNATURE: u16 = 1 << 0;
pub const KU_KEY_CERT_SIGN: u16 = 1 << 5;

const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
const BOOLEAN: u8 = 0x01;
const CTX3: u8 = 0xA3;

/// Error al leer un certificado: DER mal formado o una estructura que RFC 5280 no permite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

/// Extensiones que interesan a un cliente TLS.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extensions<'a> {
    /// Hay extension `subjectAltName`.
    pub has_san: bool,
    /// `dNSName` de `subjectAltName`, tal cual (IA5String).
    pub dns_names: Vec<&'a [u8]>,
    /// `iPAddress` de `subjectAltName` (4 o 16 bytes).
    pub ip_addrs: Vec<&'a [u8]>,
    /// OIDs del uso extendido de la clave, si hay extension.
    pub eku: Option<Vec<&'a [u8]>>,
    /// Bits de `KeyUsage` (el bit `i` de la norma en el bit `i`), si hay extension.
    pub key_usage: Option<u16>,
    /// `basicConstraints`: (`cA`, `pathLenConstraint`).
    pub basic_constraints: Option<(bool, Option<u32>)>,
    /// Alguna extension critica que no se entiende.
    pub unknown_critical: bool,
}

/// Certificado leido. Las porciones apuntan al DER original.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Certificate<'a> {
    pub der: &'a [u8],
    /// `TBSCertificate` completo con su cabecera: lo que se firma.
    pub tbs: &'a [u8],
    /// 1 o 3 (la version 2 no se usa en la Web y no se acepta).
    pub version: u8,
    /// Contenido del entero (puede ser negativo en certificados antiguos: no se interpreta).
    pub serial: &'a [u8],
    /// Algoritmo de la firma, si se admite (`None`: la firma no se puede comprobar).
    pub signature_alg: Option<SigAlg>,
    pub signature: &'a [u8],
    /// `Name` del emisor y del sujeto, DER con cabecera.
    pub issuer: &'a [u8],
    pub subject: &'a [u8],
    /// Validez en segundos Unix (UTC).
    pub not_before: i64,
    pub not_after: i64,
    /// `SubjectPublicKeyInfo` DER con cabecera.
    pub spki: &'a [u8],
    pub extensions: Extensions<'a>,
}

const BAD: Malformed = Malformed("malformed certificate");

/// Elemento siguiente con su cabecera: (etiqueta, contenido, DER completo).
fn read_full<'a>(r: &mut Reader<'a>, all: &'a [u8]) -> Option<(u8, &'a [u8], &'a [u8])> {
    let before = r.remaining();
    let (tag, body) = r.read()?;
    let used = before.len() - r.remaining().len();
    let start = all.len() - before.len();
    Some((tag, body, &all[start..start + used]))
}

impl<'a> Certificate<'a> {
    /// Lee un certificado DER que ocupa todo `data`.
    pub fn parse(data: &'a [u8]) -> Result<Certificate<'a>, Malformed> {
        if data.len() > MAX_CERT {
            return Err(Malformed("certificate too large"));
        }
        let body = der::single(data, der::SEQUENCE).ok_or(BAD)?;
        let mut r = Reader::new(body);
        let (tag, tbs_body, tbs) = read_full(&mut r, body).ok_or(BAD)?;
        if tag != der::SEQUENCE {
            return Err(BAD);
        }
        let (tag, outer_alg_body, outer_alg) = read_full(&mut r, body).ok_or(BAD)?;
        if tag != der::SEQUENCE {
            return Err(BAD);
        }
        let signature = r.bits().ok_or(BAD)?;
        if !r.is_empty() {
            return Err(BAD);
        }

        let mut t = Reader::new(tbs_body);
        let version = match t.optional(der::CTX0).ok_or(BAD)? {
            None => 1,
            Some(v) => {
                let mut vr = Reader::new(v);
                match (vr.small(), vr.is_empty()) {
                    // DER: la version 1 no se codifica explicita.
                    (Some(2), true) => 3,
                    _ => return Err(Malformed("unsupported certificate version")),
                }
            }
        };
        let serial = t.expect(der::INTEGER).ok_or(BAD)?;
        if serial.is_empty() || serial.len() > 20 + 1 {
            return Err(Malformed("bad serial number"));
        }
        let (tag, _, inner_alg) = read_full(&mut t, tbs_body).ok_or(BAD)?;
        // RFC 5280, 4.1.1.2: el algoritmo de dentro y el de fuera son el mismo.
        if tag != der::SEQUENCE || inner_alg != outer_alg {
            return Err(Malformed("signature algorithm mismatch"));
        }
        let (tag, _, issuer) = read_full(&mut t, tbs_body).ok_or(BAD)?;
        if tag != der::SEQUENCE {
            return Err(BAD);
        }
        let validity = t.expect(der::SEQUENCE).ok_or(BAD)?;
        let mut v = Reader::new(validity);
        let not_before = read_time(&mut v).ok_or(Malformed("bad validity"))?;
        let not_after = read_time(&mut v).ok_or(Malformed("bad validity"))?;
        if !v.is_empty() {
            return Err(BAD);
        }
        let (tag, _, subject) = read_full(&mut t, tbs_body).ok_or(BAD)?;
        if tag != der::SEQUENCE {
            return Err(BAD);
        }
        let (tag, _, spki) = read_full(&mut t, tbs_body).ok_or(BAD)?;
        if tag != der::SEQUENCE {
            return Err(BAD);
        }
        // issuerUniqueID y subjectUniqueID ([1] y [2] implicitos) no se usan en la Web.
        let mut extensions = Extensions::default();
        if let Some(ext) = t.optional(CTX3).ok_or(BAD)? {
            if version != 3 {
                return Err(BAD);
            }
            extensions = parse_extensions(ext)?;
        }
        if !t.is_empty() {
            return Err(BAD);
        }
        Ok(Certificate {
            der: data,
            tbs,
            version,
            serial,
            signature_alg: parse_sig_alg(outer_alg_body),
            signature,
            issuer,
            subject,
            not_before,
            not_after,
            spki,
            extensions,
        })
    }

    /// Clave publica del sujeto, si se admite.
    pub fn public_key(&self) -> Option<PublicKey> {
        PublicKey::from_spki(self.spki)
    }

    /// La firma es de `issuer` (y su algoritmo se admite).
    pub fn signed_by(&self, issuer: &PublicKey) -> bool {
        match self.signature_alg {
            Some(alg) => sig::verify(issuer, alg, self.tbs, self.signature),
            None => false,
        }
    }
}

fn hash_of_oid(oid: &[u8]) -> Option<HashKind> {
    match oid {
        OID_SHA256 => Some(HashKind::Sha256),
        OID_SHA384 => Some(HashKind::Sha384),
        OID_SHA512 => Some(HashKind::Sha512),
        _ => None,
    }
}

/// `AlgorithmIdentifier` de un resumen: OID y parametros NULL o ausentes.
fn digest_alg(body: &[u8]) -> Option<HashKind> {
    let mut r = Reader::new(body);
    let h = hash_of_oid(r.expect(der::OID)?)?;
    if !r.is_empty() {
        let null = r.expect(der::NULL)?;
        if !null.is_empty() || !r.is_empty() {
            return None;
        }
    }
    Some(h)
}

/// Algoritmo de firma admitido. En PSS solo el caso de TLS: MGF1 con el mismo resumen, sal del
/// tamano del resumen y campo final 1.
fn parse_sig_alg(body: &[u8]) -> Option<SigAlg> {
    let mut r = Reader::new(body);
    let oid = r.expect(der::OID)?;
    let rest = r.remaining();
    // RFC 4055: NULL en RSA (se admite tambien ausente); RFC 5758: ausentes en ECDSA.
    let null_params = |b: &[u8]| -> bool { b.is_empty() || b == [der::NULL, 0] };
    match oid {
        OID_SHA256_RSA if null_params(rest) => Some(SigAlg::RsaPkcs1(HashKind::Sha256)),
        OID_SHA384_RSA if null_params(rest) => Some(SigAlg::RsaPkcs1(HashKind::Sha384)),
        OID_SHA512_RSA if null_params(rest) => Some(SigAlg::RsaPkcs1(HashKind::Sha512)),
        OID_ECDSA_SHA256 if rest.is_empty() => Some(SigAlg::Ecdsa(HashKind::Sha256)),
        OID_ECDSA_SHA384 if rest.is_empty() => Some(SigAlg::Ecdsa(HashKind::Sha384)),
        OID_ECDSA_SHA512 if rest.is_empty() => Some(SigAlg::Ecdsa(HashKind::Sha512)),
        OID_RSA_PSS => {
            let mut r = Reader::new(rest);
            let params = r.expect(der::SEQUENCE)?;
            if !r.is_empty() {
                return None;
            }
            let mut p = Reader::new(params);
            // Sin los valores por defecto (SHA-1): los tres primeros campos tienen que estar.
            let hash = digest_alg(Reader::new(p.expect(der::CTX0)?).expect(der::SEQUENCE)?)?;
            let mgf = Reader::new(p.expect(der::CTX1)?).expect(der::SEQUENCE)?;
            let mut m = Reader::new(mgf);
            if m.expect(der::OID)? != OID_MGF1 || digest_alg(m.expect(der::SEQUENCE)?)? != hash || !m.is_empty() {
                return None;
            }
            let salt = Reader::new(p.expect(0xA2)?).small()?;
            if salt as usize != hash.output_len() {
                return None;
            }
            if let Some(t) = p.optional(0xA3)? {
                Reader::new(t).small().filter(|&v| v == 1)?;
            }
            p.is_empty().then_some(SigAlg::RsaPss(hash))
        }
        _ => None,
    }
}

fn parse_extensions(body: &[u8]) -> Result<Extensions<'_>, Malformed> {
    let list = der::single(body, der::SEQUENCE).ok_or(BAD)?;
    let mut r = Reader::new(list);
    let mut out = Extensions::default();
    let mut seen: Vec<&[u8]> = Vec::new();
    if r.is_empty() {
        // RFC 5280: si esta, tiene al menos una.
        return Err(BAD);
    }
    while !r.is_empty() {
        let ext = r.expect(der::SEQUENCE).ok_or(BAD)?;
        let mut e = Reader::new(ext);
        let oid = e.expect(der::OID).ok_or(BAD)?;
        let critical = match e.optional(BOOLEAN).ok_or(BAD)? {
            None => false,
            // DER: FALSE es el valor por defecto y no se codifica.
            Some([0xFF]) => true,
            Some(_) => return Err(BAD),
        };
        let value = e.expect(der::OCTET_STRING).ok_or(BAD)?;
        if !e.is_empty() {
            return Err(BAD);
        }
        if seen.contains(&oid) {
            return Err(Malformed("duplicate extension"));
        }
        seen.push(oid);
        match oid {
            OID_EXT_SAN => {
                out.has_san = true;
                let names = der::single(value, der::SEQUENCE).ok_or(BAD)?;
                let mut n = Reader::new(names);
                if n.is_empty() {
                    return Err(BAD);
                }
                while !n.is_empty() {
                    match n.read().ok_or(BAD)? {
                        (0x82, v) => out.dns_names.push(v),
                        (0x87, v) if v.len() == 4 || v.len() == 16 => out.ip_addrs.push(v),
                        (0x87, _) => return Err(BAD),
                        // otherName, rfc822Name, directoryName, URI...: no cuentan para un servidor.
                        _ => {}
                    }
                }
            }
            OID_EXT_EKU => {
                let list = der::single(value, der::SEQUENCE).ok_or(BAD)?;
                let mut k = Reader::new(list);
                let mut v = Vec::new();
                while !k.is_empty() {
                    v.push(k.expect(der::OID).ok_or(BAD)?);
                }
                if v.is_empty() {
                    return Err(BAD);
                }
                out.eku = Some(v);
            }
            OID_EXT_KEY_USAGE => {
                let b = der::single(value, der::BIT_STRING).ok_or(BAD)?;
                out.key_usage = Some(key_usage_bits(b).ok_or(BAD)?);
            }
            OID_EXT_BASIC => {
                let seq = der::single(value, der::SEQUENCE).ok_or(BAD)?;
                let mut b = Reader::new(seq);
                let ca = match b.optional(BOOLEAN).ok_or(BAD)? {
                    None => false,
                    Some([0xFF]) => true,
                    Some(_) => return Err(BAD),
                };
                let path = if b.is_empty() { None } else { Some(b.small().ok_or(BAD)?) };
                if !b.is_empty() {
                    return Err(BAD);
                }
                out.basic_constraints = Some((ca, path));
            }
            o if OID_EXT_CHAIN.contains(&o) => {}
            _ if critical => out.unknown_critical = true,
            _ => {}
        }
    }
    Ok(out)
}

/// Bits de `KeyUsage` (`BIT STRING` con nombres: el bit 0 es el mas alto del primer byte).
fn key_usage_bits(b: &[u8]) -> Option<u16> {
    let (&unused, bytes) = b.split_first()?;
    if unused > 7 || bytes.is_empty() || bytes.len() > 2 {
        return None;
    }
    let last = *bytes.last()?;
    // DER: los bits sobrantes valen cero y no hay ceros al final.
    if last & ((1u8 << unused) - 1) != 0 || last == 0 {
        return None;
    }
    let mut v = 0u16;
    for (i, &byte) in bytes.iter().enumerate() {
        for bit in 0..8 {
            if byte & (0x80 >> bit) != 0 {
                v |= 1 << (i * 8 + bit);
            }
        }
    }
    Some(v)
}

/// `Time` de RFC 5280: `UTCTime` (`AAMMDDhhmmssZ`, anos 1950 a 2049) o `GeneralizedTime`
/// (`AAAAMMDDhhmmssZ`), siempre en UTC y con segundos.
fn read_time(r: &mut Reader<'_>) -> Option<i64> {
    let (tag, s) = r.read()?;
    let (year, rest) = match (tag, s.len()) {
        (UTC_TIME, 13) => {
            let yy = digits(&s[..2])? as i64;
            (if yy < 50 { 2000 + yy } else { 1900 + yy }, &s[2..])
        }
        (GENERALIZED_TIME, 15) => (digits(&s[..4])? as i64, &s[4..]),
        _ => return None,
    };
    if rest[10] != b'Z' {
        return None;
    }
    let month = digits(&rest[0..2])?;
    let day = digits(&rest[2..4])?;
    let hour = digits(&rest[4..6])?;
    let min = digits(&rest[6..8])?;
    let sec = digits(&rest[8..10])?;
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86400 + (hour * 3600 + min * 60 + sec) as i64)
}

fn digits(s: &[u8]) -> Option<u32> {
    s.iter().try_fold(0u32, |a, &c| c.is_ascii_digit().then(|| a * 10 + (c - b'0') as u32))
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Dias desde 1970-01-01 del dia civil (calendario gregoriano proleptico; eras de 400 anos).
pub(crate) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
