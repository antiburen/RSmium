//! HMAC, y HKDF (RFC 5869) y PBKDF2 (RFC 8018), compuestos sobre HMAC de CNG.

use crate::alg::{Alg, Normalized};
use crate::jwk::{Jwk, b64_encode};
use crate::key::{Key, KeyAlgorithm, KeyType, Material, Usage, Usages};
use crate::ops::{Format, KeyData};
use crate::pkix::{bad_usages, jwk_bytes, jwk_checks, key_ops};
use crate::{Error, Hash, Secret, ct_eq, op_err};
use rsm_sys::crypto::keys as sys;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Mayor clave HMAC que se genera o se deriva, en bits (64 KiB). Las paginas usan claves del tamano
/// del bloque del resumen; sin tope, una longitud de 2^32 bits pediria 512 MiB por clave.
pub const MAX_HMAC_BITS: u32 = 1 << 19;
/// Mayor salida de PBKDF2, en bytes (64 KiB).
pub const MAX_PBKDF2_BYTES: usize = 64 * 1024;
/// Mayor trabajo de PBKDF2: iteraciones por bloques de salida (unos segundos de CPU). Acota lo que
/// tarda una operacion: 600.000 iteraciones de un bloque (lo que usan los gestores de contrasenas)
/// caben de sobra.
pub const MAX_PBKDF2_WORK: u64 = 1 << 24;
/// El error de una operacion que [`stoppable`] dejo a medias.
pub const STOPPED: &str = "The operation was stopped";

thread_local! {
    static STOP: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Ejecuta `f` pudiendo dejar a medias lo largo de este hilo (hoy, PBKDF2 con muchas iteraciones):
/// en cuanto `stop` vale `true`, la operacion en curso acaba con `Error::Operation` ([`STOPPED`]).
pub fn stoppable<R>(stop: Arc<AtomicBool>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Arc<AtomicBool>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            STOP.set(self.0.take());
        }
    }
    let _restore = Restore(STOP.replace(Some(stop)));
    f()
}

const SIGN_VERIFY: Usages = Usages::of(&[Usage::Sign, Usage::Verify]);
const DERIVE: Usages = Usages::of(&[Usage::DeriveKey, Usage::DeriveBits]);

fn jwk_alg(h: Hash) -> &'static str {
    match h {
        Hash::Sha1 => "HS1",
        Hash::Sha256 => "HS256",
        Hash::Sha384 => "HS384",
        Hash::Sha512 => "HS512",
    }
}

pub fn generate(n: &Normalized, extractable: bool, usages: Usages) -> Result<Key, Error> {
    if !usages.within(SIGN_VERIFY) {
        return Err(bad_usages());
    }
    let hash = n.hash()?;
    let length = match n.num("length") {
        None => hash.block_bits(),
        Some(0) => return Err(Error::Operation("The HMAC key length must not be zero")),
        Some(l) if l > MAX_HMAC_BITS => return Err(Error::Operation("The HMAC key length is too large")),
        Some(l) => l,
    };
    let mut b = vec![0u8; length.div_ceil(8) as usize];
    rsm_sys::crypto::random_bytes(&mut b).map_err(op_err)?;
    if !length.is_multiple_of(8)
        && let Some(last) = b.last_mut()
    {
        *last &= 0xFFu8 << (8 - length % 8);
    }
    Ok(Key::new(KeyAlgorithm::Hmac { hash, length }, KeyType::Secret, extractable, usages, Material::Secret(b)))
}

/// Longitud de la clave derivada (`get key length`).
pub fn get_key_length(n: &Normalized) -> Result<u32, Error> {
    match n.num("length") {
        None => Ok(n.hash()?.block_bits()),
        Some(0) => Err(Error::Type("The HMAC key length must not be zero")),
        Some(l) if l > MAX_HMAC_BITS => Err(Error::Operation("The HMAC key length is too large")),
        Some(l) => Ok(l),
    }
}

pub fn import(format: Format, data: &KeyData, n: &Normalized, extractable: bool, usages: Usages) -> Result<Key, Error> {
    if !usages.within(SIGN_VERIFY) {
        return Err(bad_usages());
    }
    let hash = n.hash()?;
    let bytes = match (format, data) {
        (Format::Raw, KeyData::Bytes(b)) => Secret(b.clone()),
        (Format::Jwk, KeyData::Jwk(j)) => {
            if j.kty.as_deref() != Some("oct") {
                return Err(Error::Data("The JWK \"kty\" member was not \"oct\""));
            }
            let b = jwk_bytes(&j.k)?;
            if j.alg.as_deref().is_some_and(|a| a != jwk_alg(hash)) {
                return Err(Error::Data("The JWK \"alg\" member was inconsistent with that specified by the Web Crypto call"));
            }
            jwk_checks(j, usages, extractable, "sig")?;
            b
        }
        (Format::Raw | Format::Jwk, _) => return Err(Error::Data("Invalid keyData")),
        _ => return Err(Error::NotSupported("Unsupported import key format for algorithm")),
    };
    let bits = bytes.0.len() as u64 * 8;
    if bits == 0 {
        return Err(Error::Data("The key length must not be zero"));
    }
    if bits > MAX_HMAC_BITS as u64 {
        return Err(Error::Data("The HMAC key is too large"));
    }
    let length = match n.num("length") {
        None => bits,
        Some(l) if l as u64 > bits || (l as u64) + 8 <= bits => return Err(Error::Data("The key length is inconsistent with the key data")),
        Some(l) => l as u64,
    };
    let length = u32::try_from(length).map_err(|_| Error::Data("The key is too long"))?;
    Ok(Key::new(KeyAlgorithm::Hmac { hash, length }, KeyType::Secret, extractable, usages, Material::Secret(bytes.0.clone())))
}

pub fn export(format: Format, key: &Key) -> Result<KeyData, Error> {
    let b = key.secret()?;
    let KeyAlgorithm::Hmac { hash, .. } = key.algorithm else { return Err(op_err(())) };
    match format {
        Format::Raw => Ok(KeyData::Bytes(b.to_vec())),
        Format::Jwk => Ok(KeyData::Jwk(Box::new({
            let mut j = Jwk::default();
            j.kty = Some("oct".into());
            j.k = Some(b64_encode(b));
            j.alg = Some(jwk_alg(hash).into());
            j.key_ops = key_ops(key.usages);
            j.ext = Some(key.extractable);
            j
        }))),
        _ => Err(Error::NotSupported("Unsupported export key format for algorithm")),
    }
}

fn mac(key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    let KeyAlgorithm::Hmac { hash, .. } = key.algorithm else { return Err(op_err(())) };
    sys::hmac(hash.sys(), key.secret()?, data).map_err(op_err)
}

pub fn sign(key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    mac(key, data)
}

pub fn verify(key: &Key, signature: &[u8], data: &[u8]) -> Result<bool, Error> {
    let m = mac(key, data)?;
    Ok(ct_eq(&m, signature))
}

// ---- HKDF y PBKDF2 ----

pub fn import_kdf(format: Format, data: &KeyData, n: &Normalized, extractable: bool, usages: Usages) -> Result<Key, Error> {
    let KeyData::Bytes(b) = data else {
        return Err(Error::NotSupported("Unsupported import key format for algorithm"));
    };
    if format != Format::Raw {
        return Err(Error::NotSupported("Unsupported import key format for algorithm"));
    }
    if !usages.within(DERIVE) {
        return Err(bad_usages());
    }
    if extractable {
        return Err(Error::Syntax("KDF keys must not be extractable"));
    }
    Ok(Key::new(KeyAlgorithm::Plain(n.alg), KeyType::Secret, false, usages, Material::Secret(b.clone())))
}

/// Bytes pedidos por `deriveBits` en HKDF y PBKDF2: `length` obligatorio y multiplo de 8.
fn derive_len(length: Option<u32>) -> Result<usize, Error> {
    match length {
        None => Err(Error::Operation("The length must be provided")),
        Some(l) if !l.is_multiple_of(8) => Err(Error::Operation("The length must be a multiple of 8")),
        Some(l) => Ok(l as usize / 8),
    }
}

pub fn derive(n: &Normalized, key: &Key, length: Option<u32>) -> Result<Vec<u8>, Error> {
    let len = derive_len(length)?;
    let hash = n.hash()?;
    let ikm = key.secret()?;
    let salt = n.bytes("salt").unwrap_or(&[]);
    match n.alg {
        Alg::Hkdf => hkdf(hash, ikm, salt, n.bytes("info").unwrap_or(&[]), len),
        Alg::Pbkdf2 => {
            let iterations = n.num("iterations").unwrap_or(0);
            if iterations == 0 {
                return Err(Error::Operation("The iterations must not be zero"));
            }
            let blocks = len.div_ceil(hash.len()) as u64;
            if len > MAX_PBKDF2_BYTES || (iterations as u64).saturating_mul(blocks) > MAX_PBKDF2_WORK {
                return Err(Error::Operation("The PBKDF2 parameters are too large"));
            }
            let mut out = vec![0u8; len];
            if len > 0 {
                let stop = STOP.with_borrow(Clone::clone);
                let stop = || stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed));
                if !sys::pbkdf2_stoppable(hash.sys(), ikm, salt, iterations as u64, &mut out, &stop).map_err(op_err)? {
                    return Err(Error::Operation(STOPPED));
                }
            }
            Ok(out)
        }
        _ => Err(Error::NotSupported("Algorithm: Unrecognized name")),
    }
}

/// HKDF (RFC 5869): extraccion y expansion con HMAC.
fn hkdf(hash: Hash, ikm: &[u8], salt: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>, Error> {
    let hl = hash.len();
    if len > 255 * hl {
        return Err(Error::Operation("The length is too large for HKDF"));
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    // Una sal vacia equivale a HashLen ceros: HMAC rellena la clave con ceros.
    let prk = Secret(sys::hmac(hash.sys(), salt, ikm).map_err(op_err)?);
    let mut out = Vec::with_capacity(len + hl);
    let mut t = Secret(Vec::new());
    let mut i = 1u8;
    while out.len() < len {
        let mut m = Secret(Vec::with_capacity(t.0.len() + info.len() + 1));
        m.0.extend_from_slice(&t.0);
        m.0.extend_from_slice(info);
        m.0.push(i);
        t = Secret(sys::hmac(hash.sys(), &prk.0, &m.0).map_err(op_err)?);
        out.extend_from_slice(&t.0);
        i = i.wrapping_add(1);
    }
    out.truncate(len);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn topes_de_trabajo() {
        use crate::alg::{Op, Value, dictionary};
        use crate::key::Usage;
        let norm = |op, name, m: Vec<(&'static str, Value)>| {
            let mut n = Normalized::new(dictionary(op, name).unwrap().0);
            n.members = m;
            n
        };
        // Clave HMAC demasiado larga: se rechaza sin reservarla.
        let g = norm(Op::GenerateKey, "HMAC", vec![("hash", Value::Hash(Hash::Sha256)), ("length", Value::Num(MAX_HMAC_BITS + 8))]);
        assert!(matches!(generate(&g, false, Usages::of(&[Usage::Sign])), Err(Error::Operation(_))));
        let g = norm(Op::GenerateKey, "HMAC", vec![("hash", Value::Hash(Hash::Sha256)), ("length", Value::Num(MAX_HMAC_BITS))]);
        assert!(generate(&g, false, Usages::of(&[Usage::Sign])).is_ok());
        // PBKDF2: iteraciones por bloques acotadas, y la salida.
        let k = import_kdf(Format::Raw, &KeyData::Bytes(vec![1; 8]), &Normalized::new(Alg::Pbkdf2), false, Usages::of(&[Usage::DeriveBits])).unwrap();
        let p = |it: u32| {
            norm(Op::DeriveBits, "PBKDF2", vec![("hash", Value::Hash(Hash::Sha1)), ("iterations", Value::Num(it)), ("salt", Value::Bytes(vec![2; 8]))])
        };
        // Importar: HMAC de mas de 64 KiB y cualquier dato de mas de 1 MiB, `DataError`.
        let imp = norm(Op::ImportKey, "HMAC", vec![("hash", Value::Hash(Hash::Sha256))]);
        let raw = |n: usize| crate::ops::import_key(Format::Raw, &KeyData::Bytes(vec![1; n]), &imp, false, Usages::of(&[Usage::Sign]));
        assert!(raw(MAX_HMAC_BITS as usize / 8).is_ok());
        assert!(matches!(raw(MAX_HMAC_BITS as usize / 8 + 1), Err(Error::Data(_))));
        let pb =
            |n: usize| crate::ops::import_key(Format::Raw, &KeyData::Bytes(vec![1; n]), &Normalized::new(Alg::Pbkdf2), false, Usages::of(&[Usage::DeriveBits]));
        assert!(pb(crate::ops::MAX_KEY_DATA).is_ok());
        assert!(matches!(pb(crate::ops::MAX_KEY_DATA + 1), Err(Error::Data(_))));
        assert!(matches!(derive(&p(u32::MAX), &k, Some(160)), Err(Error::Operation(_))));
        assert!(derive(&p(1 << 23), &k, Some(320)).is_ok());
        assert!(matches!(derive(&p(1 << 23), &k, Some(480)), Err(Error::Operation(_))));
        assert!(matches!(derive(&p(1), &k, Some((MAX_PBKDF2_BYTES as u32 + 1) * 8)), Err(Error::Operation(_))));
    }

    #[test]
    fn hkdf_rfc5869() {
        // Caso 1.
        let okm = hkdf(Hash::Sha256, &[0x0b; 22], &hex("000102030405060708090a0b0c"), &hex("f0f1f2f3f4f5f6f7f8f9"), 42).unwrap();
        assert_eq!(okm, hex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"));
        // Caso 3: sal e info vacias.
        let okm = hkdf(Hash::Sha256, &[0x0b; 22], &[], &[], 42).unwrap();
        assert_eq!(okm, hex("8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8"));
        assert!(hkdf(Hash::Sha256, &[1], &[], &[], 255 * 32 + 1).is_err());
        assert_eq!(hkdf(Hash::Sha256, &[1], &[], &[], 255 * 32).unwrap().len(), 255 * 32);
    }
}
