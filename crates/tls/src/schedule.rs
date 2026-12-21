//! Suites de cifrado, resumen del transcript y programa de claves de TLS 1.3 (RFC 8446, 7.1).

use crate::error::Error;
use crate::record::Protection;
use rsm_crypto::prim::{AeadAlg, HashKind, Hasher, derive_secret, hkdf_expand_label, hkdf_extract, hmac};
use rsm_crypto::{ct_eq, wipe};

/// Suite de TLS 1.3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CipherSuite(pub u16);

impl CipherSuite {
    pub const AES_128_GCM_SHA256: CipherSuite = CipherSuite(0x1301);
    pub const AES_256_GCM_SHA384: CipherSuite = CipherSuite(0x1302);
    pub const CHACHA20_POLY1305_SHA256: CipherSuite = CipherSuite(0x1303);

    /// AEAD y resumen, si es una suite de TLS 1.3 que se admite.
    pub fn params(self) -> Option<(AeadAlg, HashKind)> {
        match self.0 {
            0x1301 => Some((AeadAlg::Aes128Gcm, HashKind::Sha256)),
            0x1302 => Some((AeadAlg::Aes256Gcm, HashKind::Sha384)),
            0x1303 => Some((AeadAlg::ChaCha20Poly1305, HashKind::Sha256)),
            _ => None,
        }
    }

    /// Nombre IANA.
    pub fn name(self) -> &'static str {
        match self.0 {
            0x1301 => "TLS_AES_128_GCM_SHA256",
            0x1302 => "TLS_AES_256_GCM_SHA384",
            0x1303 => "TLS_CHACHA20_POLY1305_SHA256",
            _ => "unknown",
        }
    }
}

/// Resumen del transcript. Antes de saber la suite (hasta el ServerHello) guarda los mensajes.
pub(crate) enum Transcript {
    Buffer(Vec<u8>),
    Hash(Hasher),
}

impl Transcript {
    pub(crate) fn new() -> Transcript {
        Transcript::Buffer(Vec::new())
    }

    pub(crate) fn add(&mut self, msg: &[u8]) {
        match self {
            Transcript::Buffer(b) => b.extend_from_slice(msg),
            Transcript::Hash(h) => h.update(msg),
        }
    }

    /// Fija el resumen de la suite elegida y resume lo guardado.
    pub(crate) fn start(&mut self, hash: HashKind) {
        if let Transcript::Buffer(b) = self {
            let mut h = Hasher::new(hash);
            h.update(b);
            *self = Transcript::Hash(h);
        }
    }

    /// Tras un HelloRetryRequest: el primer ClientHello se sustituye por `message_hash` (RFC 8446,
    /// 4.4.1). Se llama con el ClientHello ya anadido y antes de anadir el HelloRetryRequest.
    pub(crate) fn restart_for_retry(&mut self, hash: HashKind) {
        self.start(hash);
        let Transcript::Hash(h) = self else { return };
        let d = h.clone().finish();
        let mut n = Hasher::new(hash);
        n.update(&[254, 0, 0, d.len() as u8]);
        n.update(&d);
        *h = n;
    }

    /// Resumen actual (sin cerrar el transcript).
    pub(crate) fn current(&self) -> Vec<u8> {
        match self {
            Transcript::Hash(h) => h.clone().finish(),
            // Solo se pide tras `start`.
            Transcript::Buffer(_) => Vec::new(),
        }
    }
}

/// Secreto que se borra al soltarse.
pub(crate) struct Secret(pub Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

fn expand(hash: HashKind, secret: &[u8], label: &[u8], context: &[u8], len: usize) -> Result<Secret, Error> {
    hkdf_expand_label(hash, secret, label, context, len).map(Secret).ok_or(Error::Crypto)
}

/// Clave e IV de un secreto de trafico.
pub(crate) fn protection(aead: AeadAlg, hash: HashKind, traffic: &[u8]) -> Result<Protection, Error> {
    let key = expand(hash, traffic, b"key", b"", aead.key_len())?;
    let iv = expand(hash, traffic, b"iv", b"", 12)?;
    Protection::new(aead, &key.0, &iv.0)
}

/// Siguiente secreto de trafico tras un `KeyUpdate`.
pub(crate) fn next_traffic(hash: HashKind, traffic: &[u8]) -> Result<Secret, Error> {
    expand(hash, traffic, b"traffic upd", b"", hash.output_len())
}

/// `verify_data` de un Finished.
pub(crate) fn finished(hash: HashKind, traffic: &[u8], transcript: &[u8]) -> Result<Secret, Error> {
    let key = expand(hash, traffic, b"finished", b"", hash.output_len())?;
    Ok(Secret(hmac(hash, &key.0, transcript)))
}

/// Comprueba un Finished en tiempo constante.
pub(crate) fn finished_ok(hash: HashKind, traffic: &[u8], transcript: &[u8], got: &[u8]) -> Result<bool, Error> {
    let want = finished(hash, traffic, transcript)?;
    Ok(ct_eq(&want.0, got))
}

/// Secretos de la fase de handshake.
pub(crate) struct HandshakeSecrets {
    pub hash: HashKind,
    handshake: Secret,
    pub client: Secret,
    pub server: Secret,
}

impl HandshakeSecrets {
    /// Del secreto (EC)DHE y el resumen de ClientHello..ServerHello, sin PSK.
    pub(crate) fn new(hash: HashKind, shared: &[u8], transcript: &[u8]) -> Result<HandshakeSecrets, Error> {
        let zeros = vec![0u8; hash.output_len()];
        let early = Secret(hkdf_extract(hash, &[], &zeros));
        let empty = hash.digest(b"");
        let derived = Secret(derive_secret(hash, &early.0, b"derived", &empty).ok_or(Error::Crypto)?);
        let handshake = Secret(hkdf_extract(hash, &derived.0, shared));
        let client = Secret(derive_secret(hash, &handshake.0, b"c hs traffic", transcript).ok_or(Error::Crypto)?);
        let server = Secret(derive_secret(hash, &handshake.0, b"s hs traffic", transcript).ok_or(Error::Crypto)?);
        Ok(HandshakeSecrets { hash, handshake, client, server })
    }

    /// Secretos de aplicacion, con el resumen de ClientHello..Finished del servidor.
    pub(crate) fn application(&self, transcript: &[u8]) -> Result<(Secret, Secret, Secret), Error> {
        let h = self.hash;
        let empty = h.digest(b"");
        let derived = Secret(derive_secret(h, &self.handshake.0, b"derived", &empty).ok_or(Error::Crypto)?);
        let zeros = vec![0u8; h.output_len()];
        let master = Secret(hkdf_extract(h, &derived.0, &zeros));
        let c = Secret(derive_secret(h, &master.0, b"c ap traffic", transcript).ok_or(Error::Crypto)?);
        let s = Secret(derive_secret(h, &master.0, b"s ap traffic", transcript).ok_or(Error::Crypto)?);
        Ok((c, s, master))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suites() {
        assert_eq!(CipherSuite(0x1302).params(), Some((AeadAlg::Aes256Gcm, HashKind::Sha384)));
        assert_eq!(CipherSuite(0xc02f).params(), None);
        assert_eq!(CipherSuite::CHACHA20_POLY1305_SHA256.name(), "TLS_CHACHA20_POLY1305_SHA256");
    }

    #[test]
    fn transcript_con_reintento() {
        let mut t = Transcript::new();
        t.add(b"ch1");
        t.restart_for_retry(HashKind::Sha256);
        let d = HashKind::Sha256.digest(b"ch1");
        let mut want = vec![254, 0, 0, 32];
        want.extend_from_slice(&d);
        want.extend_from_slice(b"hrr");
        t.add(b"hrr");
        assert_eq!(t.current(), HashKind::Sha256.digest(&want));
    }
}
