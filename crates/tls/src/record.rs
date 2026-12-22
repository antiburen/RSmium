//! Capa de registros de TLS 1.3 (RFC 8446, 5): troceo de lo recibido en registros y proteccion
//! AEAD con nonce por registro.
//!
//! Limites frente a un servidor hostil: un registro cifrado tiene como mucho 2^14 + 256 bytes y su
//! texto claro como mucho 2^14 mas el tipo; uno mayor es `record_overflow` sin leer su contenido. El
//! buffer de entrada nunca pasa de un registro completo mas una lectura, porque quien llama solo lee
//! cuando hace falta ([`Deframer::wants_more`]).

use crate::error::{Alert, Error};
use rsm_crypto::prim::{Aead, AeadAlg};
use rsm_crypto::wipe;

pub const HEADER_LEN: usize = 5;
/// Mayor texto claro de un registro.
pub const MAX_PLAINTEXT: usize = 1 << 14;
/// Mayor texto cifrado de un registro de TLS 1.3 (RFC 8446, 5.2).
pub const MAX_CIPHERTEXT: usize = MAX_PLAINTEXT + 256;
const TAG_LEN: usize = 16;

/// Tipos de contenido.
pub const CHANGE_CIPHER_SPEC: u8 = 20;
pub const ALERT: u8 = 21;
pub const HANDSHAKE: u8 = 22;
pub const APPLICATION_DATA: u8 = 23;

/// Registro recibido sin descifrar.
#[derive(Debug)]
pub(crate) struct RawRecord {
    pub header: [u8; HEADER_LEN],
    pub body: Vec<u8>,
}

impl RawRecord {
    pub(crate) fn content_type(&self) -> u8 {
        self.header[0]
    }
}

/// Bytes recibidos y aun no troceados.
#[derive(Default)]
pub(crate) struct Deframer {
    buf: Vec<u8>,
}

impl Deframer {
    pub(crate) fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Hace falta leer mas para tener un registro completo.
    pub(crate) fn wants_more(&self) -> bool {
        match self.buf.get(3..5) {
            Some(l) => self.buf.len() < HEADER_LEN + u16::from_be_bytes([l[0], l[1]]) as usize,
            None => true,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// Siguiente registro completo. Comprueba la cabecera antes de esperar al contenido.
    pub(crate) fn next(&mut self) -> Result<Option<RawRecord>, Error> {
        if self.buf.len() < HEADER_LEN {
            return Ok(None);
        }
        let t = self.buf[0];
        if !matches!(t, CHANGE_CIPHER_SPEC | ALERT | HANDSHAKE | APPLICATION_DATA) {
            return Err(Error::unexpected("unknown record type"));
        }
        // `legacy_record_version`: 0x0303, o 0x0301 en los primeros registros sin cifrar.
        if self.buf[1] != 3 || !matches!(self.buf[2], 1 | 3) {
            return Err(Error::proto(Alert::PROTOCOL_VERSION, "bad record version"));
        }
        let len = u16::from_be_bytes([self.buf[3], self.buf[4]]) as usize;
        if len > MAX_CIPHERTEXT {
            return Err(Error::proto(Alert::RECORD_OVERFLOW, "record too long"));
        }
        if self.buf.len() < HEADER_LEN + len {
            return Ok(None);
        }
        let mut header = [0u8; HEADER_LEN];
        header.copy_from_slice(&self.buf[..HEADER_LEN]);
        let body = self.buf[HEADER_LEN..HEADER_LEN + len].to_vec();
        self.buf.drain(..HEADER_LEN + len);
        Ok(Some(RawRecord { header, body }))
    }
}

/// Proteccion de un sentido de la conexion: clave AEAD, IV y numero de secuencia.
pub(crate) struct Protection {
    aead: Aead,
    iv: [u8; 12],
    seq: u64,
}

impl Protection {
    pub(crate) fn new(alg: AeadAlg, key: &[u8], iv: &[u8]) -> Result<Protection, Error> {
        let aead = Aead::new(alg, key).map_err(|_| Error::Crypto)?;
        let mut v = [0u8; 12];
        v.copy_from_slice(iv);
        Ok(Protection { aead, iv: v, seq: 0 })
    }

    pub(crate) fn seq(&self) -> u64 {
        self.seq
    }

    /// Nonce del registro: el IV con la secuencia (64 bits big-endian) a la derecha por XOR.
    fn nonce(&self) -> [u8; 12] {
        let mut n = self.iv;
        for (a, b) in n[4..].iter_mut().zip(self.seq.to_be_bytes()) {
            *a ^= b;
        }
        n
    }

    fn advance(&mut self) -> Result<(), Error> {
        // RFC 8446, 5.3: la secuencia no da la vuelta.
        self.seq = self.seq.checked_add(1).ok_or(Error::proto(Alert::INTERNAL_ERROR, "sequence number exhausted"))?;
        Ok(())
    }

    /// Cifra `payload` (como mucho [`MAX_PLAINTEXT`]) de tipo `ty` y anade el registro a `out`.
    pub(crate) fn seal(&mut self, ty: u8, payload: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        debug_assert!(payload.len() <= MAX_PLAINTEXT);
        let len = payload.len() + 1 + TAG_LEN;
        let header = [APPLICATION_DATA, 3, 3, (len >> 8) as u8, len as u8];
        let start = out.len();
        out.extend_from_slice(&header);
        out.extend_from_slice(payload);
        out.push(ty);
        let nonce = self.nonce();
        let tag = self.aead.seal(&nonce, &header, &mut out[start + HEADER_LEN..]).map_err(|_| Error::Crypto)?;
        out.extend_from_slice(&tag);
        self.advance()
    }

    /// Descifra un registro `application_data`: devuelve el tipo real y deja en `rec.body` el texto
    /// claro sin relleno.
    pub(crate) fn open(&mut self, rec: &mut RawRecord) -> Result<u8, Error> {
        if rec.content_type() != APPLICATION_DATA || rec.header[2] != 3 {
            return Err(Error::unexpected("unprotected record after keys"));
        }
        if rec.body.len() < TAG_LEN + 1 {
            return Err(Error::decode("record too short"));
        }
        // RFC 8446, 5.4: TLSInnerPlaintext entero (contenido, tipo y relleno) de como mucho 2^14 + 1.
        if rec.body.len() - TAG_LEN > MAX_PLAINTEXT + 1 {
            return Err(Error::proto(Alert::RECORD_OVERFLOW, "inner plaintext too long"));
        }
        let split = rec.body.len() - TAG_LEN;
        let mut tag = [0u8; TAG_LEN];
        tag.copy_from_slice(&rec.body[split..]);
        rec.body.truncate(split);
        let nonce = self.nonce();
        if !self.aead.open(&nonce, &rec.header, &mut rec.body, &tag).map_err(|_| Error::Crypto)? {
            return Err(Error::proto(Alert::BAD_RECORD_MAC, "record failed authentication"));
        }
        self.advance()?;
        // TLSInnerPlaintext: contenido, tipo y ceros de relleno.
        let Some(end) = rec.body.iter().rposition(|&b| b != 0) else {
            return Err(Error::unexpected("record without content type"));
        };
        let ty = rec.body[end];
        rec.body.truncate(end);
        if rec.body.len() > MAX_PLAINTEXT {
            return Err(Error::proto(Alert::RECORD_OVERFLOW, "plaintext too long"));
        }
        Ok(ty)
    }
}

impl Drop for Protection {
    fn drop(&mut self) {
        wipe(&mut self.iv);
    }
}

/// Registros sin cifrar (ClientHello, ServerHello, el CCS de compatibilidad y alertas antes de las
/// claves): `payload` troceado en registros de como mucho [`MAX_PLAINTEXT`] (un ClientHello con una
/// `cookie` larga no cabe en uno).
pub(crate) fn plaintext(ty: u8, version_minor: u8, payload: &[u8], out: &mut Vec<u8>) {
    for chunk in payload.chunks(MAX_PLAINTEXT) {
        out.extend_from_slice(&[ty, 3, version_minor, (chunk.len() >> 8) as u8, chunk.len() as u8]);
        out.extend_from_slice(chunk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn troceo_y_limites() {
        let mut d = Deframer::default();
        d.push(&[22, 3, 1, 0, 2, 1]);
        assert!(d.wants_more());
        assert!(d.next().unwrap().is_none());
        d.push(&[2, 23]);
        let r = d.next().unwrap().unwrap();
        assert_eq!((r.content_type(), &r.body[..]), (22, &[1u8, 2][..]));
        assert_eq!(d.buffered(), 1);
        // Demasiado largo: error con solo la cabecera.
        let mut d = Deframer::default();
        d.push(&[23, 3, 3, 0x41, 0x01]);
        assert!(matches!(d.next(), Err(Error::Protocol { alert: Alert::RECORD_OVERFLOW, .. })));
        let mut d = Deframer::default();
        d.push(&[24, 3, 3, 0, 0]);
        assert!(d.next().is_err());
        let mut d = Deframer::default();
        d.push(&[22, 2, 0, 0, 0]);
        assert!(d.next().is_err());
    }

    #[test]
    fn registros_sin_cifrar_troceados() {
        let msg: Vec<u8> = (0..2 * MAX_PLAINTEXT + 10).map(|i| i as u8).collect();
        let mut out = Vec::new();
        plaintext(HANDSHAKE, 3, &msg, &mut out);
        let mut d = Deframer::default();
        d.push(&out);
        let mut lens = Vec::new();
        let mut got = Vec::new();
        while let Some(r) = d.next().unwrap() {
            assert_eq!(r.content_type(), HANDSHAKE);
            lens.push(r.body.len());
            got.extend_from_slice(&r.body);
        }
        assert_eq!(lens, [MAX_PLAINTEXT, MAX_PLAINTEXT, 10]);
        assert_eq!(got, msg);
    }

    /// Registro cifrado con `inner` (TLSInnerPlaintext ya montado) tal cual, sin el limite de `seal`.
    fn seal_inner(p: &mut Protection, inner: &[u8]) -> Vec<u8> {
        let len = inner.len() + TAG_LEN;
        let header = [APPLICATION_DATA, 3, 3, (len >> 8) as u8, len as u8];
        let mut out = header.to_vec();
        out.extend_from_slice(inner);
        let nonce = p.nonce();
        let tag = p.aead.seal(&nonce, &header, &mut out[HEADER_LEN..]).unwrap();
        out.extend_from_slice(&tag);
        p.advance().unwrap();
        out
    }

    #[test]
    fn relleno_hasta_el_limite() {
        let key = [3u8; 16];
        // TLSInnerPlaintext: contenido, tipo y relleno; como mucho 2^14 + 1 en total.
        let cases = [(MAX_PLAINTEXT, 0, true), (MAX_PLAINTEXT, 1, false), (100, MAX_PLAINTEXT - 100, true), (100, MAX_PLAINTEXT - 99, false), (0, 200, true)];
        for (content, pad, ok) in cases {
            let mut inner = vec![b'a'; content];
            inner.push(APPLICATION_DATA);
            inner.resize(content + 1 + pad, 0);
            let mut tx = Protection::new(AeadAlg::Aes128Gcm, &key, &[0; 12]).unwrap();
            let mut rx = Protection::new(AeadAlg::Aes128Gcm, &key, &[0; 12]).unwrap();
            let mut d = Deframer::default();
            d.push(&seal_inner(&mut tx, &inner));
            let mut r = d.next().unwrap().unwrap();
            let res = rx.open(&mut r);
            if ok {
                assert_eq!(res.unwrap(), APPLICATION_DATA, "{content} {pad}");
                assert_eq!(r.body.len(), content);
            } else {
                assert!(matches!(res, Err(Error::Protocol { alert: Alert::RECORD_OVERFLOW, .. })), "{content} {pad}");
            }
        }
    }

    #[test]
    fn proteccion_ida_y_vuelta() {
        for alg in [AeadAlg::Aes128Gcm, AeadAlg::Aes256Gcm, AeadAlg::ChaCha20Poly1305] {
            let key = vec![7u8; alg.key_len()];
            let mut tx = Protection::new(alg, &key, &[1; 12]).unwrap();
            let mut rx = Protection::new(alg, &key, &[1; 12]).unwrap();
            let mut wire = Vec::new();
            tx.seal(HANDSHAKE, b"hola", &mut wire).unwrap();
            tx.seal(APPLICATION_DATA, b"", &mut wire).unwrap();
            let mut d = Deframer::default();
            d.push(&wire);
            let mut r = d.next().unwrap().unwrap();
            assert_eq!(rx.open(&mut r).unwrap(), HANDSHAKE);
            assert_eq!(r.body, b"hola");
            let mut r = d.next().unwrap().unwrap();
            assert_eq!(rx.open(&mut r).unwrap(), APPLICATION_DATA);
            assert!(r.body.is_empty());
            // Fuera de orden (la secuencia no casa) o alterado: bad_record_mac.
            let mut wire = Vec::new();
            tx.seal(APPLICATION_DATA, b"x", &mut wire).unwrap();
            wire[7] ^= 1;
            d.push(&wire);
            let mut r = d.next().unwrap().unwrap();
            assert!(matches!(rx.open(&mut r), Err(Error::Protocol { alert: Alert::BAD_RECORD_MAC, .. })));
        }
    }
}
