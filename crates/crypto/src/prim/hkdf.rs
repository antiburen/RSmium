//! HMAC (RFC 2104), HKDF (RFC 5869) y `HKDF-Expand-Label` de TLS 1.3 (RFC 8446, 7.1) sobre el
//! SHA-2 propio.

use super::sha2::{HashKind, Hasher};
use crate::wipe;

/// HMAC incremental.
#[derive(Clone)]
pub struct Hmac {
    inner: Hasher,
    outer: Hasher,
}

impl Hmac {
    pub fn new(kind: HashKind, key: &[u8]) -> Hmac {
        let mut block = [0u8; 128];
        let bl = kind.block_len();
        if key.len() > bl {
            let mut k = kind.digest(key);
            block[..k.len()].copy_from_slice(&k);
            wipe(&mut k);
        } else {
            block[..key.len()].copy_from_slice(key);
        }
        let mut pad = [0u8; 128];
        for i in 0..bl {
            pad[i] = block[i] ^ 0x36;
        }
        let mut inner = Hasher::new(kind);
        inner.update(&pad[..bl]);
        for i in 0..bl {
            pad[i] = block[i] ^ 0x5c;
        }
        let mut outer = Hasher::new(kind);
        outer.update(&pad[..bl]);
        wipe(&mut block);
        wipe(&mut pad);
        Hmac { inner, outer }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.inner.update(data);
    }

    pub fn finish(self) -> Vec<u8> {
        let Hmac { inner, mut outer } = self;
        let mut i = inner.finish();
        outer.update(&i);
        wipe(&mut i);
        outer.finish()
    }
}

/// HMAC de `data` de una vez.
pub fn hmac(kind: HashKind, key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = Hmac::new(kind, key);
    m.update(data);
    m.finish()
}

/// HKDF-Extract: `PRK = HMAC(salt, IKM)`. Una sal vacia equivale a ceros de la longitud del resumen.
pub fn hkdf_extract(kind: HashKind, salt: &[u8], ikm: &[u8]) -> Vec<u8> {
    hmac(kind, salt, ikm)
}

/// HKDF-Expand. `None` si `len` pasa de 255 veces el resumen (el limite del RFC).
pub fn hkdf_expand(kind: HashKind, prk: &[u8], info: &[u8], len: usize) -> Option<Vec<u8>> {
    let hl = kind.output_len();
    if len > 255 * hl {
        return None;
    }
    let mut out = Vec::with_capacity(len);
    let mut t: Vec<u8> = Vec::new();
    let mut i = 1u8;
    while out.len() < len {
        let mut m = Hmac::new(kind, prk);
        m.update(&t);
        m.update(info);
        m.update(&[i]);
        wipe(&mut t);
        t = m.finish();
        let take = (len - out.len()).min(hl);
        out.extend_from_slice(&t[..take]);
        i = i.wrapping_add(1);
    }
    wipe(&mut t);
    Some(out)
}

/// Mayor etiqueta de `HKDF-Expand-Label` sin el prefijo `tls13 ` (el campo es de un byte).
pub const MAX_LABEL: usize = 255 - 6;

/// `HKDF-Expand-Label(secret, label, context, len)` de TLS 1.3: la etiqueta va sin el prefijo
/// `tls13 `, que se anade aqui. `None` si la etiqueta, el contexto o la longitud no caben.
pub fn hkdf_expand_label(kind: HashKind, secret: &[u8], label: &[u8], context: &[u8], len: usize) -> Option<Vec<u8>> {
    if label.len() > MAX_LABEL || context.len() > 255 || len > u16::MAX as usize {
        return None;
    }
    let mut info = Vec::with_capacity(4 + 6 + label.len() + context.len());
    info.extend_from_slice(&(len as u16).to_be_bytes());
    info.push((6 + label.len()) as u8);
    info.extend_from_slice(b"tls13 ");
    info.extend_from_slice(label);
    info.push(context.len() as u8);
    info.extend_from_slice(context);
    hkdf_expand(kind, secret, &info, len)
}

/// `Derive-Secret(secret, label, transcript_hash)`: la salida tiene la longitud del resumen.
pub fn derive_secret(kind: HashKind, secret: &[u8], label: &[u8], transcript_hash: &[u8]) -> Option<Vec<u8>> {
    hkdf_expand_label(kind, secret, label, transcript_hash, kind.output_len())
}
