//! Certificados construidos aqui mismo (DER propio y firma ECDSA de CNG): sin datos de terceros.

use super::policy::{LeafError, check_dates, check_leaf, matches_host, validity_too_long};
use super::*;
use crate::der::{tlv, wrap};
use rsm_sys::crypto::keys::{self as sys, Curve, EcPrivate};

const OID_CN: &[u8] = &[0x55, 0x04, 0x03];

fn name(cn: &str) -> Vec<u8> {
    let mut atv = Vec::new();
    tlv(der::OID, OID_CN, &mut atv);
    tlv(0x0C, cn.as_bytes(), &mut atv);
    wrap(der::SEQUENCE, &wrap(0x31, &wrap(der::SEQUENCE, &atv)))
}

fn utc(s: &str) -> Vec<u8> {
    wrap(UTC_TIME, s.as_bytes())
}

fn ext(oid: &[u8], critical: bool, value: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    tlv(der::OID, oid, &mut b);
    if critical {
        tlv(BOOLEAN, &[0xFF], &mut b);
    }
    tlv(der::OCTET_STRING, value, &mut b);
    wrap(der::SEQUENCE, &b)
}

fn san(dns: &[&str], ips: &[&[u8]]) -> Vec<u8> {
    let mut b = Vec::new();
    for d in dns {
        tlv(0x82, d.as_bytes(), &mut b);
    }
    for i in ips {
        tlv(0x87, i, &mut b);
    }
    ext(OID_EXT_SAN, false, &wrap(der::SEQUENCE, &b))
}

fn eku(oids: &[&[u8]]) -> Vec<u8> {
    let mut b = Vec::new();
    for o in oids {
        tlv(der::OID, o, &mut b);
    }
    ext(OID_EXT_EKU, false, &wrap(der::SEQUENCE, &b))
}

fn ecdsa_sha256_alg() -> Vec<u8> {
    wrap(der::SEQUENCE, &wrap(der::OID, OID_ECDSA_SHA256))
}

struct Spec {
    not_before: Vec<u8>,
    not_after: Vec<u8>,
    exts: Vec<Vec<u8>>,
    inner_alg: Vec<u8>,
    /// Otra clave del sujeto (SubjectPublicKeyInfo DER) en lugar de la ECDSA generada.
    spki: Option<Vec<u8>>,
}

impl Default for Spec {
    fn default() -> Spec {
        Spec {
            not_before: utc("240101000000Z"),
            not_after: utc("240401000000Z"),
            exts: vec![san(&["www.example.com", "*.example.org"], &[&[127, 0, 0, 1]])],
            inner_alg: ecdsa_sha256_alg(),
            spki: None,
        }
    }
}

fn spki_of(k: &EcPrivate) -> Vec<u8> {
    let mut p = vec![4];
    p.extend_from_slice(&k.x);
    p.extend_from_slice(&k.y);
    crate::pkix::spki(crate::pkix::OID_EC, Some((der::OID, crate::pkix::OID_P256)), &p)
}

fn tbs(spec: &Spec, subject: &EcPrivate) -> Vec<u8> {
    let mut t = Vec::new();
    tlv(der::CTX0, &wrap(der::INTEGER, &[2]), &mut t);
    tlv(der::INTEGER, &[0x01, 0x23], &mut t);
    t.extend_from_slice(&spec.inner_alg);
    t.extend_from_slice(&name("Emisor de prueba"));
    let mut v = spec.not_before.clone();
    v.extend_from_slice(&spec.not_after);
    tlv(der::SEQUENCE, &v, &mut t);
    t.extend_from_slice(&name("www.example.com"));
    t.extend_from_slice(spec.spki.as_deref().unwrap_or(&spki_of(subject)));
    if !spec.exts.is_empty() {
        tlv(CTX3, &wrap(der::SEQUENCE, &spec.exts.concat()), &mut t);
    }
    wrap(der::SEQUENCE, &t)
}

fn sign(tbs: &[u8], issuer: &EcPrivate) -> Vec<u8> {
    let raw = sys::ecdsa_sign(Curve::P256, issuer, &crate::prim::Sha256::digest(tbs)).unwrap();
    let mut b = tbs.to_vec();
    b.extend_from_slice(&ecdsa_sha256_alg());
    der::bits(&crate::prim::tests::raw_to_der(&raw), &mut b);
    wrap(der::SEQUENCE, &b)
}

fn build(spec: &Spec) -> (Vec<u8>, EcPrivate) {
    let issuer = sys::ec_generate(Curve::P256).unwrap();
    let subject = sys::ec_generate(Curve::P256).unwrap();
    (sign(&tbs(spec, &subject), &issuer), issuer)
}

fn issuer_key(k: &EcPrivate) -> PublicKey {
    PublicKey::from_spki(&spki_of(k)).unwrap()
}

#[test]
fn lectura_y_firma() {
    let (der, issuer) = build(&Spec::default());
    let c = Certificate::parse(&der).unwrap();
    assert_eq!(c.version, 3);
    assert_eq!(c.serial, &[0x01, 0x23]);
    assert_eq!(c.signature_alg, Some(SigAlg::Ecdsa(HashKind::Sha256)));
    assert_eq!(c.not_before, 1_704_067_200);
    assert_eq!(c.not_after, 1_704_067_200 + 91 * 86400);
    assert_eq!(c.extensions.dns_names, vec![&b"www.example.com"[..], b"*.example.org"]);
    assert_eq!(c.extensions.ip_addrs, vec![&[127u8, 0, 0, 1][..]]);
    assert!(c.public_key().is_some());
    assert!(c.signed_by(&issuer_key(&issuer)));
    // Otra clave, o un byte del TBS cambiado: la firma no vale.
    let other = sys::ec_generate(Curve::P256).unwrap();
    assert!(!c.signed_by(&issuer_key(&other)));
    let mut t = der.clone();
    let pos = t.windows(15).position(|w| w == b"www.example.com").unwrap();
    t[pos] = b'v';
    assert!(!Certificate::parse(&t).unwrap().signed_by(&issuer_key(&issuer)));
}

#[test]
fn nombres_como_chrome() {
    let (der, _) = build(&Spec::default());
    let c = Certificate::parse(&der).unwrap();
    for ok in ["www.example.com", "WWW.Example.COM", "www.example.com.", "a.example.org", "x-y.example.org", "127.0.0.1"] {
        assert!(matches_host(&c, ok), "{ok}");
    }
    for bad in ["example.com", "w.www.example.com", "example.org", "a.b.example.org", ".example.org", "127.0.0.2", "::1", "www..example.com", ""] {
        assert!(!matches_host(&c, bad), "{bad}");
    }
    // Comodines no admitidos: parcial, en medio, sobre un solo nivel.
    let spec = Spec { exts: vec![san(&["w*.example.com", "a.*.example.com", "*.com", "*"], &[])], ..Spec::default() };
    let (der, _) = build(&spec);
    let c = Certificate::parse(&der).unwrap();
    for bad in ["www.example.com", "a.b.example.com", "foo.com", "x"] {
        assert!(!matches_host(&c, bad), "{bad}");
    }
    // Sin subjectAltName el CN no cuenta.
    let (der, _) = build(&Spec { exts: vec![], ..Spec::default() });
    let c = Certificate::parse(&der).unwrap();
    assert_eq!(c.version, 3);
    assert!(!matches_host(&c, "www.example.com"));
    assert_eq!(check_leaf(&c, "www.example.com", c.not_before), Err(LeafError::NameMismatch));
}

/// SubjectPublicKeyInfo RSA con un modulo de `bits` bits (impar, sin que tenga que ser una clave
/// real: `check_leaf` solo mira su tamano) y exponente 65537.
fn rsa_spki(bits: usize) -> Vec<u8> {
    let mut n = vec![0xA5u8; bits.div_ceil(8)];
    let top = bits - (n.len() - 1) * 8;
    n[0] = (1u8 << (top - 1)) | 1;
    *n.last_mut().unwrap() |= 1;
    let mut key = Vec::new();
    der::uint(&n, &mut key);
    der::uint(&[1, 0, 1], &mut key);
    crate::pkix::spki(crate::pkix::OID_RSA, Some((der::NULL, &[])), &wrap(der::SEQUENCE, &key))
}

#[test]
fn comodines_y_sufijos_publicos_como_chrome() {
    // Seccion ICANN (*.co.uk) o un TLD desconocido: el comodin no vale. Seccion PRIVATE (*.github.io,
    // *.appspot.com) o un dominio registrable: si.
    let spec =
        Spec { exts: vec![san(&["*.co.uk", "*.github.io", "*.appspot.com", "*.example.co.uk", "*.Example.ORG", "*.x.intranet"], &[])], ..Spec::default() };
    let (der, _) = build(&spec);
    let c = Certificate::parse(&der).unwrap();
    for ok in ["usuario.github.io", "app.appspot.com", "www.example.co.uk", "a.example.org", "b.x.intranet"] {
        assert!(matches_host(&c, ok), "{ok}");
    }
    for bad in ["example.co.uk", "github.io", "co.uk"] {
        assert!(!matches_host(&c, bad), "{bad}");
    }
    let spec = Spec { exts: vec![san(&["*.jp", "*.kobe.jp", "*.intranet"], &[])], ..Spec::default() };
    let (der, _) = build(&spec);
    let c = Certificate::parse(&der).unwrap();
    for bad in ["a.jp", "a.intranet"] {
        assert!(!matches_host(&c, bad), "{bad}");
    }
    // La regla `*.kobe.jp` hace sufijos a los hijos de kobe.jp, no a kobe.jp: `*.kobe.jp` vale.
    assert!(matches_host(&c, "x.kobe.jp"));
    // En mayusculas tampoco.
    let (der, _) = build(&Spec { exts: vec![san(&["*.CO.UK"], &[])], ..Spec::default() });
    assert!(!matches_host(&Certificate::parse(&der).unwrap(), "example.co.uk"));
    let spec = Spec { exts: vec![san(&["*.city.kobe.jp"], &[])], ..Spec::default() };
    let (der, _) = build(&spec);
    assert!(matches_host(&Certificate::parse(&der).unwrap(), "www.city.kobe.jp"));
}

#[test]
fn claves_rsa_cortas() {
    for (bits, want) in [(1024, Err(LeafError::WeakKey)), (2047, Err(LeafError::WeakKey)), (2048, Ok(())), (3072, Ok(()))] {
        let (der, _) = build(&Spec { spki: Some(rsa_spki(bits)), ..Spec::default() });
        let c = Certificate::parse(&der).unwrap();
        assert_eq!(c.public_key().map(|k| k.bits()), Some(bits));
        assert_eq!(check_leaf(&c, "www.example.com", c.not_before), want, "{bits}");
    }
}

#[test]
fn fechas() {
    assert_eq!(days_from_civil(1970, 1, 1), 0);
    assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    assert_eq!(days_from_civil(2024, 2, 29), 19_782);
    let parse = |nb: Vec<u8>, na: Vec<u8>| {
        let (der, _) = build(&Spec { not_before: nb, not_after: na, ..Spec::default() });
        Certificate::parse(&der).map(|c| (c.not_before, c.not_after))
    };
    // UTCTime: 49 es 2049 y 50 es 1950; GeneralizedTime para el resto.
    let (a, b) = parse(utc("500101000000Z"), utc("491231235959Z")).unwrap();
    assert_eq!(a, days_from_civil(1950, 1, 1) * 86400);
    assert_eq!(b, days_from_civil(2050, 1, 1) * 86400 - 1);
    let (_, b) = parse(utc("240101000000Z"), wrap(GENERALIZED_TIME, b"20991231000000Z")).unwrap();
    assert_eq!(b, days_from_civil(2099, 12, 31) * 86400);
    for bad in [utc("230229000000Z"), utc("2401010000Z"), utc("240101000000+0100"), utc("241301000000Z"), utc("240101240000Z"), wrap(0x13, b"240101000000Z")] {
        assert!(parse(bad, utc("250101000000Z")).is_err());
    }
    let (der, _) = build(&Spec::default());
    let c = Certificate::parse(&der).unwrap();
    assert_eq!(check_dates(&c, c.not_before - 1), Err(LeafError::NotYetValid));
    assert_eq!(check_dates(&c, c.not_before), Ok(()));
    assert_eq!(check_dates(&c, c.not_after), Ok(()));
    assert_eq!(check_dates(&c, c.not_after + 1), Err(LeafError::Expired));
    assert_eq!(check_leaf(&c, "www.example.com", c.not_after + 1), Err(LeafError::Expired));
    assert_eq!(check_leaf(&c, "www.example.com", c.not_after), Ok(()));
}

#[test]
fn validez_maxima() {
    let too_long = |nb: &str, na: &str| {
        let (der, _) = build(&Spec { not_before: utc(nb), not_after: utc(na), ..Spec::default() });
        validity_too_long(&Certificate::parse(&der).unwrap())
    };
    // Desde 2020-09-01: 398 dias.
    assert!(!too_long("210101000000Z", "220203000000Z"));
    assert!(too_long("210101000000Z", "220204000000Z"));
    // 2018-03-01 a 2020-09-01: 825 dias.
    assert!(!too_long("190101000000Z", "210405000000Z"));
    assert!(too_long("190101000000Z", "210406000000Z"));
    // 2015-04-01 a 2018-03-01: 39 meses.
    assert!(!too_long("160101000000Z", "190401000000Z"));
    assert!(too_long("160101000000Z", "190402000000Z"));
    // Antes: 120 meses.
    assert!(!too_long("100101000000Z", "200101000000Z"));
    assert!(too_long("100101000000Z", "200102000000Z"));
    // Fin antes que el principio.
    assert!(too_long("210101000000Z", "201231000000Z"));
}

#[test]
fn usos_y_extensiones() {
    let base = || san(&["www.example.com"], &[]);
    let leaf = |exts: Vec<Vec<u8>>| {
        let (der, _) = build(&Spec { exts, ..Spec::default() });
        let c = Certificate::parse(&der).map_err(|_| None)?;
        check_leaf(&c, "www.example.com", c.not_before).map_err(Some)
    };
    let client_auth: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02];
    assert_eq!(leaf(vec![base(), eku(&[OID_KP_SERVER_AUTH, client_auth])]), Ok(()));
    assert_eq!(leaf(vec![base(), eku(&[client_auth])]), Err(Some(LeafError::NotForServerAuth)));
    // anyExtendedKeyUsage sola no basta.
    assert_eq!(leaf(vec![base(), eku(&[OID_ANY_EKU])]), Err(Some(LeafError::NotForServerAuth)));
    // KeyUsage: digitalSignature (bit 0) si; solo keyEncipherment (bit 2), no.
    assert_eq!(leaf(vec![base(), ext(OID_EXT_KEY_USAGE, true, &[0x03, 0x02, 0x07, 0x80])]), Ok(()));
    assert_eq!(leaf(vec![base(), ext(OID_EXT_KEY_USAGE, true, &[0x03, 0x02, 0x05, 0x20])]), Err(Some(LeafError::KeyUsage)));
    // KeyUsage sin DER minimo (bits sobrantes a uno).
    assert_eq!(leaf(vec![base(), ext(OID_EXT_KEY_USAGE, true, &[0x03, 0x02, 0x07, 0x81])]), Err(None));
    // Desconocida: critica no, normal si.
    let unknown: &[u8] = &[0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x99, 0x01];
    assert_eq!(leaf(vec![base(), ext(unknown, false, &[0x05, 0x00])]), Ok(()));
    assert_eq!(leaf(vec![base(), ext(unknown, true, &[0x05, 0x00])]), Err(Some(LeafError::UnknownCriticalExtension)));
    // Duplicada, o critica codificada como FALSE explicito: mal formado.
    assert_eq!(leaf(vec![base(), base()]), Err(None));
    let mut falso = Vec::new();
    tlv(der::OID, unknown, &mut falso);
    tlv(BOOLEAN, &[0x00], &mut falso);
    tlv(der::OCTET_STRING, &[0x05, 0x00], &mut falso);
    assert_eq!(leaf(vec![base(), wrap(der::SEQUENCE, &falso)]), Err(None));
    // basicConstraints.
    let mut bc = Vec::new();
    tlv(BOOLEAN, &[0xFF], &mut bc);
    tlv(der::INTEGER, &[0], &mut bc);
    let (d, _) = build(&Spec { exts: vec![base(), ext(OID_EXT_BASIC, true, &wrap(der::SEQUENCE, &bc))], ..Spec::default() });
    assert_eq!(Certificate::parse(&d).unwrap().extensions.basic_constraints, Some((true, Some(0))));
}

#[test]
fn algoritmos() {
    // El de dentro y el de fuera difieren.
    let (der, _) = build(&Spec { inner_alg: wrap(der::SEQUENCE, &wrap(der::OID, OID_ECDSA_SHA384)), ..Spec::default() });
    assert_eq!(Certificate::parse(&der), Err(Malformed("signature algorithm mismatch")));
    // RSA-PSS con SHA-256: solo los parametros de TLS.
    let pss = |hash: &[u8], mgf_hash: &[u8], salt: u8| {
        let h = wrap(der::SEQUENCE, &wrap(der::OID, hash));
        let mut m = wrap(der::OID, OID_MGF1);
        m.extend_from_slice(&wrap(der::SEQUENCE, &wrap(der::OID, mgf_hash)));
        let mut p = wrap(der::CTX0, &h);
        p.extend_from_slice(&wrap(der::CTX1, &wrap(der::SEQUENCE, &m)));
        p.extend_from_slice(&wrap(0xA2, &wrap(der::INTEGER, &[salt])));
        let mut b = wrap(der::OID, OID_RSA_PSS);
        b.extend_from_slice(&wrap(der::SEQUENCE, &p));
        parse_sig_alg(&b)
    };
    assert_eq!(pss(OID_SHA256, OID_SHA256, 32), Some(SigAlg::RsaPss(HashKind::Sha256)));
    assert_eq!(pss(OID_SHA384, OID_SHA384, 48), Some(SigAlg::RsaPss(HashKind::Sha384)));
    assert_eq!(pss(OID_SHA256, OID_SHA256, 20), None);
    assert_eq!(pss(OID_SHA256, OID_SHA384, 32), None);
    let mut rsa = wrap(der::OID, OID_SHA256_RSA);
    rsa.extend_from_slice(&wrap(der::NULL, &[]));
    assert_eq!(parse_sig_alg(&rsa), Some(SigAlg::RsaPkcs1(HashKind::Sha256)));
    // SHA-1 con RSA no se admite.
    assert_eq!(parse_sig_alg(&wrap(der::OID, &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05])), None);
}

#[test]
fn der_hostil_sin_panico() {
    let (der, _) = build(&Spec::default());
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..5000 {
        let mut d = der.clone();
        for _ in 0..(next() % 4 + 1) {
            let i = (next() as usize) % d.len();
            d[i] = next() as u8;
        }
        let cut = (next() as usize) % (d.len() + 1);
        if let Ok(c) = Certificate::parse(&d[..cut]) {
            let _ = matches_host(&c, "www.example.com");
            let _ = check_leaf(&c, "www.example.com", 0);
            let _ = validity_too_long(&c);
            let _ = c.public_key();
        }
    }
    assert!(Certificate::parse(&[]).is_err());
    assert!(Certificate::parse(&vec![0x30; MAX_CERT + 1]).is_err());
}
