//! AES-CBC, AES-CTR, AES-GCM y AES-KW sobre el AES propio de `prim` (bitsliced, en tiempo constante):
//! CBC con relleno PKCS #7 (SP 800-38A, 6.2), CTR (6.5), GCM con IV de cualquier longitud y etiquetas
//! cortas (`prim::AesGcm`) y AES-KW (RFC 3394).

use crate::alg::{Alg, Normalized};
use crate::jwk::{Jwk, b64_encode};
use crate::key::{Key, KeyAlgorithm, KeyType, Material, Usage, Usages};
use crate::ops::{Format, KeyData};
use crate::pkix::{bad_usages, jwk_bytes, jwk_checks, key_ops};
use crate::prim::{Aes, AesGcm};
use crate::{Error, Secret, ct_eq, op_err, wipe};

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
        Alg::AesCbc => cbc_encrypt(k, cbc_iv(n)?, data),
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
            let g = AesGcm::with_any_key(k)?;
            let mut c = data.to_vec();
            let tag = g.seal_iv(iv, n.bytes("additionalData").unwrap_or(&[]), &mut c)?;
            c.extend_from_slice(&tag[..t]);
            Ok(c)
        }
        _ => Err(Error::NotSupported("Algorithm: Unrecognized name")),
    }
}

pub fn decrypt(n: &Normalized, key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    let k = key.secret()?;
    match n.alg {
        Alg::AesCbc => cbc_decrypt(k, cbc_iv(n)?, data),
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
            let g = AesGcm::with_any_key(k)?;
            let mut plain = Secret(c.to_vec());
            // La etiqueta (completa o su prefijo) se compara en tiempo constante antes de descifrar.
            if !g.open_iv(iv, aad, &mut plain.0, tag)? {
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
    let aes = aes_key(key)?;
    let mut out = Vec::with_capacity(data.len());
    let mut stream = Vec::with_capacity(CTR_CHUNK.min(data.len().div_ceil(16)) * 16);
    for chunk in data.chunks(CTR_CHUNK * 16) {
        stream.clear();
        for _ in 0..chunk.len().div_ceil(16) {
            stream.extend_from_slice(&(fixed | (ctr & mask)).to_be_bytes());
            ctr = ctr.wrapping_add(1);
        }
        aes.encrypt_blocks(&mut stream);
        out.extend(chunk.iter().zip(&stream).map(|(a, b)| a ^ b));
    }
    wipe(&mut stream);
    Ok(out)
}

fn aes_key(key: &[u8]) -> Result<Aes, Error> {
    Aes::new(key).ok_or(Error::Data("AES key data must be 128, 192 or 256 bits"))
}

/// AES-CBC con relleno PKCS #7 (lo que define WebCrypto).
fn cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, Error> {
    let aes = aes_key(key)?;
    let pad = 16 - data.len() % 16;
    let mut out = Vec::with_capacity(data.len() + pad);
    out.extend_from_slice(data);
    out.resize(data.len() + pad, pad as u8);
    let mut prev = [0u8; 16];
    prev.copy_from_slice(iv);
    for block in out.as_chunks_mut::<16>().0 {
        for (b, p) in block.iter_mut().zip(&prev) {
            *b ^= p;
        }
        aes.encrypt_blocks(block);
        prev.copy_from_slice(block);
    }
    Ok(out)
}

/// Descifra AES-CBC y quita el relleno PKCS #7. El relleno se comprueba sin ramas que dependan de su
/// contenido; uno malo es `OperationError`.
fn cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, Error> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err(Error::Operation("The operation failed for an operation-specific reason"));
    }
    let aes = aes_key(key)?;
    let mut plain = Secret(data.to_vec());
    aes.decrypt_blocks(&mut plain.0);
    for (i, block) in plain.0.as_chunks_mut::<16>().0.iter_mut().enumerate() {
        let prev = if i == 0 { iv } else { &data[16 * (i - 1)..16 * i] };
        for (b, p) in block.iter_mut().zip(prev) {
            *b ^= p;
        }
    }
    let n = plain.0.len();
    let pad = plain.0[n - 1];
    // `bad` acaba en 0 solo si 1 <= pad <= 16 y los `pad` ultimos bytes valen `pad`.
    let mut bad = (pad.wrapping_sub(1) >> 4) as u32;
    for (i, &b) in plain.0[n - 16..].iter().rev().enumerate() {
        // Mascara de "este byte es de relleno" (i < pad) sin comparar con ramas.
        let in_pad = ((i as u32).wrapping_sub(pad as u32) >> 31) & 1;
        bad |= in_pad * u32::from(b ^ pad);
    }
    if std::hint::black_box(bad) != 0 {
        return Err(Error::Operation("The operation failed for an operation-specific reason"));
    }
    plain.0.truncate(n - pad as usize);
    Ok(std::mem::take(&mut plain.0))
}

const KW_IV: [u8; 8] = [0xA6; 8];

/// AES-KW (RFC 3394, 2.2.1).
pub fn wrap(key: &Key, data: &[u8]) -> Result<Vec<u8>, Error> {
    if !data.len().is_multiple_of(8) || data.len() < 16 {
        return Err(Error::Operation("The data to wrap must be a multiple of 8 bytes and at least 16 bytes long"));
    }
    let aes = aes_key(key.secret()?)?;
    let n = data.len() / 8;
    let mut a = KW_IV;
    let mut r = Secret(data.to_vec());
    let mut b = [0u8; 16];
    for j in 0..6u64 {
        for i in 0..n {
            b[..8].copy_from_slice(&a);
            b[8..].copy_from_slice(&r.0[i * 8..i * 8 + 8]);
            aes.encrypt_blocks(&mut b);
            let t = (n as u64 * j + i as u64 + 1).to_be_bytes();
            for k in 0..8 {
                a[k] = b[k] ^ t[k];
            }
            r.0[i * 8..i * 8 + 8].copy_from_slice(&b[8..]);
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
    let aes = aes_key(key.secret()?)?;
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
            aes.decrypt_blocks(&mut b);
            a.copy_from_slice(&b[..8]);
            r.0[i * 8..i * 8 + 8].copy_from_slice(&b[8..]);
        }
    }
    wipe(&mut b);
    if !ct_eq(&a, &KW_IV) {
        return Err(Error::Operation("The operation failed for an operation-specific reason"));
    }
    Ok(std::mem::take(&mut r.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_sys::crypto::keys as sys;

    /// Bytes deterministas para las pruebas.
    fn datos(seed: u64, len: usize) -> Vec<u8> {
        let mut x = seed | 1;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    /// AES-CBC propio contra el de CNG: mismas salidas en muchas longitudes y, con el ultimo bloque
    /// alterado, el mismo veredicto sobre el relleno.
    #[test]
    fn cbc_igual_que_cng() {
        for klen in [16, 24, 32] {
            let key = datos(klen as u64, klen);
            let iv = datos(7, 16);
            for len in 0..70 {
                let msg = datos(len as u64 + 100, len);
                let want = sys::aes_cbc_encrypt(&key, &iv, &msg).unwrap();
                assert_eq!(cbc_encrypt(&key, &iv, &msg).unwrap(), want, "{klen} {len}");
                assert_eq!(cbc_decrypt(&key, &iv, &want).unwrap(), msg, "{klen} {len}");
                // Cambiar el penultimo bloque (o el IV) cambia el relleno del ultimo.
                for pos in 0..16 {
                    for bit in [1u8, 0x10, 0x80] {
                        let (mut c, mut v) = (want.clone(), iv.clone());
                        let n = c.len();
                        if n >= 32 {
                            c[n - 32 + pos] ^= bit;
                        } else {
                            v[pos] ^= bit;
                        }
                        let mine = cbc_decrypt(&key, &v, &c).ok();
                        let cng = sys::aes_cbc_decrypt(&key, &v, &c).ok();
                        assert_eq!(mine, cng, "{klen} {len} {pos} {bit}");
                    }
                }
            }
            // Ultimo bloque claro con todos los bytes iguales: de 1 a 16 es relleno bueno; 0 y mas de
            // 16, no (y nunca se recorta mas de lo que hay).
            let aes = aes_key(&key).unwrap();
            for v in [0u8, 1, 15, 16, 17, 32, 0x80, 0xff] {
                let mut c: Vec<u8> = iv.iter().map(|b| b ^ v).collect();
                aes.encrypt_blocks(&mut c);
                let mine = cbc_decrypt(&key, &iv, &c);
                assert_eq!(mine.as_ref().ok(), sys::aes_cbc_decrypt(&key, &iv, &c).ok().as_ref(), "{v}");
                assert_eq!(mine.is_ok(), (1..=16).contains(&v), "{v}");
            }
            assert!(cbc_decrypt(&key, &iv, &[]).is_err());
            assert!(cbc_decrypt(&key, &iv, &[0; 17]).is_err());
        }
    }

    /// AES-GCM propio con IV de cualquier longitud y etiquetas cortas, contra CNG.
    #[test]
    fn gcm_iv_y_etiquetas_igual_que_cng() {
        for klen in [16, 24, 32] {
            let key = datos(klen as u64 + 3, klen);
            let g = AesGcm::with_any_key(&key).unwrap();
            for (i, ivlen) in [1usize, 8, 12, 13, 16, 60].into_iter().enumerate() {
                let iv = datos(i as u64 + 50, ivlen);
                let aad = datos(i as u64 + 60, i * 5);
                let msg = datos(i as u64 + 70, 17 * i + 3);
                let (want, want_tag) = sys::aes_gcm_encrypt(&key, &iv, &aad, &msg).unwrap();
                let mut c = msg.clone();
                let tag = g.seal_iv(&iv, &aad, &mut c).unwrap();
                assert_eq!((c.clone(), tag), (want.clone(), want_tag), "{klen} {ivlen}");
                for t in [4, 8, 12, 13, 14, 15, 16] {
                    let mut p = c.clone();
                    assert!(g.open_iv(&iv, &aad, &mut p, &tag[..t]).unwrap(), "{klen} {ivlen} {t}");
                    assert_eq!(p, msg);
                    for pos in 0..t {
                        let mut bad = tag[..t].to_vec();
                        bad[pos] ^= 1;
                        let mut p = c.clone();
                        assert!(!g.open_iv(&iv, &aad, &mut p, &bad).unwrap(), "{klen} {ivlen} {t} {pos}");
                        assert_eq!(p, c, "sin tocar los datos");
                    }
                }
            }
        }
    }
}
