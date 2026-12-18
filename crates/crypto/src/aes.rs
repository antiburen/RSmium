//! AES-CBC, AES-CTR, AES-GCM y AES-KW. CBC y GCM van enteros por CNG; CTR y AES-KW (RFC 3394) se
//! componen aqui sobre AES-ECB de CNG, y las etiquetas cortas de GCM sobre GCM completo.

use crate::alg::{Alg, Normalized};
use crate::jwk::{Jwk, b64_encode};
use crate::key::{Key, KeyAlgorithm, KeyType, Material, Usage, Usages};
use crate::ops::{Format, KeyData};
use crate::pkix::{bad_usages, jwk_bytes, jwk_checks, key_ops};
use crate::{Error, Secret, ct_eq, op_err, wipe};
use rsm_sys::crypto::keys::{self as sys, AesEcb};

/// Bloques de CTR que se cifran por llamada (acota la memoria del flujo de clave).
const CTR_CHUNK: usize = 4096;

fn allowed(alg: Alg) -> Usages {
    if alg == Alg::AesKw {
        Usages::of(&[Usage::WrapKey, Usage::UnwrapKey])
    } else {
        Usages::of(&[Usage::Encrypt, Usage::Decrypt, Usage::WrapKey, Usage::UnwrapKey])
    }
}

fn jwk_alg(alg: Alg, bytes: usize) -> String {
    let suffix = match alg {
        Alg::AesCbc => "CBC",
        Alg::AesCtr => "CTR",
        Alg::AesGcm => "GCM",
        _ => "KW",
    };
    format!("A{}{suffix}", bytes * 8)
}

fn key_length(n: &Normalized) -> Result<u16, Error> {
    match n.num("length") {
        Some(l @ (128 | 192 | 256)) => Ok(l as u16),
        _ => Err(Error::Operation("AES key length must be 128, 192 or 256 bits")),
    }
}

pub fn generate(n: &Normalized, extractable: bool, usages: Usages) -> Result<Key, Error> {
    if !usages.within(allowed(n.alg)) {
        return Err(bad_usages());
    }
    let len = key_length(n)?;
    let mut b = vec![0u8; len as usize / 8];
    rsm_sys::crypto::random_bytes(&mut b).map_err(op_err)?;
    Ok(Key::new(KeyAlgorithm::Aes(n.alg, len), KeyType::Secret, extractable, usages, Material::Secret(b)))
}

/// Longitud de la clave derivada (`get key length`).
pub fn get_key_length(n: &Normalized) -> Result<u32, Error> {
    key_length(n).map(u32::from)
}

pub fn import(format: Format, data: &KeyData, n: &Normalized, extractable: bool, usages: Usages) -> Result<Key, Error> {
    if !usages.within(allowed(n.alg)) {
        return Err(bad_usages());
    }
    let bytes = match (format, data) {
        (Format::Raw, KeyData::Bytes(b)) => {
            if !matches!(b.len(), 16 | 24 | 32) {
                return Err(Error::Data("AES key data must be 128, 192 or 256 bits"));
            }
            Secret(b.clone())
        }
        (Format::Jwk, KeyData::Jwk(j)) => import_jwk(j, n.alg, extractable, usages)?,
        (Format::Raw | Format::Jwk, _) => return Err(Error::Data("Invalid keyData")),
        _ => return Err(Error::NotSupported("Unsupported import key format for algorithm")),
    };
    let len = bytes.0.len() as u16 * 8;
    Ok(Key::new(KeyAlgorithm::Aes(n.alg, len), KeyType::Secret, extractable, usages, Material::Secret(bytes.0.clone())))
}

fn import_jwk(j: &Jwk, alg: Alg, extractable: bool, usages: Usages) -> Result<Secret, Error> {
    if j.kty.as_deref() != Some("oct") {
        return Err(Error::Data("The JWK \"kty\" member was not \"oct\""));
    }
    let b = jwk_bytes(&j.k)?;
    if !matches!(b.0.len(), 16 | 24 | 32) {
        return Err(Error::Data("AES key data must be 128, 192 or 256 bits"));
    }
    if j.alg.as_deref().is_some_and(|a| a != jwk_alg(alg, b.0.len())) {
        return Err(Error::Data("The JWK \"alg\" member was inconsistent with that specified by the Web Crypto call"));
    }
    jwk_checks(j, usages, extractable, "enc")?;
    Ok(b)
}

pub fn export(format: Format, key: &Key) -> Result<KeyData, Error> {
    let b = key.secret()?;
    match format {
        Format::Raw => Ok(KeyData::Bytes(b.to_vec())),
        Format::Jwk => Ok(KeyData::Jwk(Box::new({
            let mut j = Jwk::default();
            j.kty = Some("oct".into());
            j.k = Some(b64_encode(b));
            j.alg = Some(jwk_alg(key.algorithm.alg(), b.len()));
            j.key_ops = key_ops(key.usages);
            j.ext = Some(key.extractable);
            j
        }))),
        _ => Err(Error::NotSupported("Unsupported export key format for algorithm")),
    }
}

fn gcm_tag_len(n: &Normalized) -> Result<usize, Error> {
    match n.num("tagLength") {
        None => Ok(16),
        Some(t @ (32 | 64 | 96 | 104 | 112 | 120 | 128)) => Ok(t as usize / 8),
        Some(_) => Err(Error::Operation("The tag length is not supported")),
    }
}

fn cbc_iv(n: &Normalized) -> Result<&[u8], Error> {
    match n.bytes("iv") {
        Some(iv) if iv.len() == 16 => Ok(iv),
        _ => Err(Error::Operation("The \"iv\" member must have a length of 16 bytes")),
    }
}

/// Mayor texto de GCM: 2^39 - 256 bits.
const GCM_MAX: u64 = ((1u64 << 39) - 256) / 8;

pub fn encrypt(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    let k = key.secret()?;
    match n.alg {
        Alg::AesCbc => sys::aes_cbc_encrypt(k, cbc_iv(n)?, data).map_err(op_err),
        Alg::AesCtr => ctr(n, k, data),
        Alg::AesGcm => {
            let t = gcm_tag_len(n)?;
            if data.len() as u64 > GCM_MAX {
                return Err(Error::Operation("The plaintext is too long"));
            }
            let iv = n.bytes("iv").unwrap_or(&[]);
            if iv.is_empty() {
                return Err(Error::Operation("The \"iv\" member must not be empty"));
            }
            let (mut c, tag) = sys::aes_gcm_encrypt(k, iv, n.bytes("additionalData").unwrap_or(&[]), data).map_err(op_err)?;
            c.extend_from_slice(&tag[..t]);
            Ok(c)
        }
        _ => Err(Error::NotSupported("Algorithm: Unrecognized name")),
    }
}

pub fn decrypt(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    let k = key.secret()?;
    match n.alg {
        Alg::AesCbc => sys::aes_cbc_decrypt(k, cbc_iv(n)?, data).map_err(op_err),
        Alg::AesCtr => ctr(n, k, data),
        Alg::AesGcm => {
            let t = gcm_tag_len(n)?;
            if data.len() < t {
                return Err(Error::Operation("The ciphertext is shorter than the tag"));
            }
            let iv = n.bytes("iv").unwrap_or(&[]);
            if iv.is_empty() {
                return Err(Error::Operation("The \"iv\" member must not be empty"));
            }
            let aad = n.bytes("additionalData").unwrap_or(&[]);
            let (c, tag) = data.split_at(data.len() - t);
            if t == 16 {
                let full: [u8; 16] = tag.try_into().map_err(op_err)?;
                return sys::aes_gcm_decrypt(k, iv, aad, c, &full).map_err(op_err);
            }
            // Etiqueta corta: CNG solo comprueba etiquetas completas. GCM es CTR: cifrar el texto
            // cifrado con la misma clave y el mismo IV devuelve el claro; cifrar ese claro da la
            // etiqueta completa, cuyo prefijo se compara en tiempo constante. El claro solo sale si
            // coincide.
            let (plain, _) = sys::aes_gcm_encrypt(k, iv, &[], c).map_err(op_err)?;
            let mut plain = Secret(plain);
            let (_, full) = sys::aes_gcm_encrypt(k, iv, aad, &plain.0).map_err(op_err)?;
            if !ct_eq(&full[..t], tag) {
                return Err(Error::Operation("The operation failed for an operation-specific reason"));
            }
            Ok(std::mem::take(&mut plain.0))
        }
        _ => Err(Error::NotSupported("Algorithm: Unrecognized name")),
    }
}

/// AES-CTR (NIST SP 800-38A) con los `length` bits de la derecha del bloque como contador.
fn ctr(n: &Normalized, key: &[u8], data: &[u8]) -> Result<Vec<u8>, Error> {
    let counter: [u8; 16] =
        n.bytes("counter").and_then(|c| c.try_into().ok()).ok_or(Error::Operation("The \"counter\" member must have a length of 16 bytes"))?;
    let length = n.num("length").unwrap_or(0);
    if length == 0 || length > 128 {
        return Err(Error::Operation("The \"length\" member must be between 1 and 128"));
    }
    let blocks = data.len().div_ceil(16) as u128;
    // El contador no puede repetirse.
    if length < 128 && blocks > 1u128 << length {
        return Err(Error::Operation("The counter would wrap around"));
    }
    let mask = if length == 128 { u128::MAX } else { (1u128 << length) - 1 };
    let c = u128::from_be_bytes(counter);
    let fixed = c & !mask;
    let mut ctr = c & mask;
    let aes = AesEcb::new(key).map_err(op_err)?;
    let mut out = Vec::with_capacity(data.len());
    let mut stream = Vec::with_capacity(CTR_CHUNK.min(data.len().div_ceil(16)) * 16);
    for chunk in data.chunks(CTR_CHUNK * 16) {
        stream.clear();
        for _ in 0..chunk.len().div_ceil(16) {
            stream.extend_from_slice(&(fixed | (ctr & mask)).to_be_bytes());
            ctr = ctr.wrapping_add(1);
        }
        let mut ks = aes.encrypt(&stream).map_err(op_err)?;
        out.extend(chunk.iter().zip(&ks).map(|(a, b)| a ^ b));
        wipe(&mut ks);
    }
    Ok(out)
}

const KW_IV: [u8; 8] = [0xA6; 8];

/// AES-KW (RFC 3394, 2.2.1).
pub fn wrap(key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    if !data.len().is_multiple_of(8) || data.len() < 16 {
        return Err(Error::Operation("The data to wrap must be a multiple of 8 bytes and at least 16 bytes long"));
    }
    let aes = AesEcb::new(key.secret()?).map_err(op_err)?;
    let n = data.len() / 8;
    let mut a = KW_IV;
    let mut r = Secret(data.to_vec());
    let mut b = [0u8; 16];
    for j in 0..6u64 {
        for i in 0..n {
            b[..8].copy_from_slice(&a);
            b[8..].copy_from_slice(&r.0[i * 8..i * 8 + 8]);
            let mut e = aes.encrypt(&b).map_err(op_err)?;
            let t = (n as u64 * j + i as u64 + 1).to_be_bytes();
            for k in 0..8 {
                a[k] = e[k] ^ t[k];
            }
            r.0[i * 8..i * 8 + 8].copy_from_slice(&e[8..]);
            wipe(&mut e);
        }
    }
    wipe(&mut b);
    let mut out = a.to_vec();
    out.extend_from_slice(&r.0);
    Ok(out)
}

/// AES-KW (RFC 3394, 2.2.2): error si la comprobacion de integridad falla.
pub fn unwrap(key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    if !data.len().is_multiple_of(8) || data.len() < 24 {
        return Err(Error::Operation("The data to unwrap must be a multiple of 8 bytes and at least 24 bytes long"));
    }
    let aes = AesEcb::new(key.secret()?).map_err(op_err)?;
    let n = data.len() / 8 - 1;
    let mut a: [u8; 8] = data[..8].try_into().map_err(op_err)?;
    let mut r = Secret(data[8..].to_vec());
    let mut b = [0u8; 16];
    for j in (0..6u64).rev() {
        for i in (0..n).rev() {
            let t = (n as u64 * j + i as u64 + 1).to_be_bytes();
            for k in 0..8 {
                b[k] = a[k] ^ t[k];
            }
            b[8..].copy_from_slice(&r.0[i * 8..i * 8 + 8]);
            let mut d = aes.decrypt(&b).map_err(op_err)?;
            a.copy_from_slice(&d[..8]);
            r.0[i * 8..i * 8 + 8].copy_from_slice(&d[8..]);
            wipe(&mut d);
        }
    }
    wipe(&mut b);
    if !ct_eq(&a, &KW_IV) {
        return Err(Error::Operation("The operation failed for an operation-specific reason"));
    }
    Ok(std::mem::take(&mut r.0))
}
