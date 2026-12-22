//! Manejador de seguridad estandar (ISO 32000-2, 7.6.4): revisiones 2 a 6, RC4 de 40 a 128 bits,
//! AES-128 (AESV2) y AES-256 (AESV3). Las primitivas son las de CNG en `rsm-sys` (NORMAS, regla 2):
//! MD5, SHA-2, AES-CBC y RC4, este ultimo solo como herencia para PDF. Aqui solo se componen los
//! algoritmos que define la norma. Los manejadores de clave publica no se soportan.

use crate::Error;
use crate::object::{Dict, Object, Ref};
use rsm_sys::crypto::keys::{aes_cbc_decrypt, aes_cbc_raw, rc4_legacy_pdf};
use rsm_sys::crypto::{HashAlg, hash};

/// Relleno de las contrasenas (algoritmo 2, paso a).
const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08, 0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C,
    0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Sin cifrar (`Identity` o `None`).
    Identity,
    Rc4,
    Aes128,
    Aes256,
}

/// Claves y metodos de un documento cifrado, ya autenticado.
#[derive(Debug)]
pub struct Handler {
    key: Vec<u8>,
    streams: Method,
    strings: Method,
    encrypt_metadata: bool,
}

fn crypto_err(_: rsm_sys::crypto::CryptoError) -> Error {
    Error::Unsupported("primitiva criptografica del sistema")
}

fn md5(parts: &[&[u8]]) -> Result<Vec<u8>, Error> {
    let mut h = rsm_sys::crypto::Hasher::new(HashAlg::Md5).map_err(crypto_err)?;
    for p in parts {
        h.update(p);
    }
    h.finish().map_err(crypto_err)
}

fn bytes<'a>(d: &'a Dict, k: &str) -> &'a [u8] {
    d.get(k).and_then(Object::as_str).unwrap_or(&[])
}

/// Contrasena rellenada o cortada a 32 bytes.
fn padded(pw: &[u8]) -> [u8; 32] {
    let mut out = PAD;
    let n = pw.len().min(32);
    out[..n].copy_from_slice(&pw[..n]);
    out[n..].copy_from_slice(&PAD[..32 - n]);
    out
}

impl Handler {
    /// Autentica `password` (de usuario o de propietario; la vacia es la habitual) con el
    /// diccionario `/Encrypt` ya resuelto y el primer elemento de `/ID`.
    pub fn new(enc: &Dict, id0: &[u8], password: &[u8]) -> Result<Handler, Error> {
        if enc.name("Filter") != Some(b"Standard") {
            return Err(Error::Unsupported("manejador de seguridad que no es el estandar"));
        }
        let v = enc.int("V").unwrap_or(0);
        let r = enc.int("R").unwrap_or(0);
        let encrypt_metadata = enc.get("EncryptMetadata").and_then(Object::as_bool).unwrap_or(true);
        let (streams, strings) = match v {
            1 | 2 => (Method::Rc4, Method::Rc4),
            4 | 5 => (crypt_filter(enc, "StmF")?, crypt_filter(enc, "StrF")?),
            _ => return Err(Error::Unsupported("version de cifrado")),
        };
        let key = match r {
            2..=4 => {
                let len = if r == 2 { 5 } else { (enc.int("Length").unwrap_or(40) / 8).clamp(5, 16) as usize };
                legacy_key(enc, id0, password, r, len, encrypt_metadata)
            }
            5 | 6 => aes256_key(enc, password, r),
            _ => return Err(Error::Unsupported("revision de cifrado")),
        };
        let key = match key {
            Ok(k) => k,
            // Solo los adjuntos piden contrasena (`/AuthEvent /EFOpen`, 7.6.6) y el resto va sin
            // cifrar: el documento se abre; los adjuntos no se soportan.
            Err(Error::Password) if streams == Method::Identity && strings == Method::Identity && ef_open(enc) => Vec::new(),
            Err(e) => return Err(e),
        };
        // Con V 4 y clave corta, los lectores la extienden con ceros a 16 bytes (sin documentar;
        // lo hacen pdf.js y Acrobat con archivos reales que solo abren asi).
        let key = if v == 4 && !key.is_empty() && key.len() < 16 { [&key[..], &[0u8; 16][key.len()..]].concat() } else { key };
        Ok(Handler { key, streams, strings, encrypt_metadata })
    }

    pub fn encrypt_metadata(&self) -> bool {
        self.encrypt_metadata
    }

    /// Clave de un objeto (algoritmo 1); en AES-256 es la del documento.
    fn object_key(&self, id: Ref, method: Method) -> Result<Vec<u8>, Error> {
        if method == Method::Aes256 {
            return Ok(self.key.clone());
        }
        let n = id.num.to_le_bytes();
        let g = id.generation.to_le_bytes();
        let salt: &[u8] = if method == Method::Aes128 { b"sAlT" } else { b"" };
        let mut k = md5(&[&self.key, &n[..3], &g, salt])?;
        k.truncate((self.key.len() + 5).min(16));
        Ok(k)
    }

    fn decrypt(&self, id: Ref, data: &[u8], method: Method) -> Result<Vec<u8>, Error> {
        match method {
            Method::Identity => Ok(data.to_vec()),
            Method::Rc4 => rc4_legacy_pdf(&self.object_key(id, method)?, data).map_err(crypto_err),
            Method::Aes128 | Method::Aes256 => {
                let k = self.object_key(id, method)?;
                // Vector de inicio en los 16 primeros bytes; el resto, bloques con relleno PKCS #7.
                if data.len() < 16 {
                    return Ok(Vec::new());
                }
                let (iv, body) = data.split_at(16);
                let body = &body[..body.len() - body.len() % 16];
                if body.is_empty() {
                    return Ok(Vec::new());
                }
                // Relleno roto (frecuente en archivos reales): se descifra sin quitarlo.
                aes_cbc_decrypt(&k, iv, body).or_else(|_| aes_cbc_raw(&k, iv, body, false)).map_err(crypto_err)
            }
        }
    }

    pub fn decrypt_string(&self, id: Ref, data: &[u8]) -> Result<Vec<u8>, Error> {
        self.decrypt(id, data, self.strings)
    }

    /// Descifra un stream; `filter` es el filtro de cifrado propio del stream (`/Crypt` con
    /// `/Name`), si lo tiene. Solo se admite `Identity` como filtro propio distinto del general.
    /// Bytes cifrados por paso que cuesta [`Handler::decrypt_stream`] (medido: RC4 de 1,7 a 4 ns por
    /// byte; AES por debajo de 1; `Identity` es una copia).
    pub fn stream_bytes_per_step(&self, filter: Option<&[u8]>) -> u64 {
        match (filter, self.streams) {
            (Some(b"Identity"), _) | (_, Method::Identity) => 16,
            (_, Method::Rc4) => 4,
            (_, Method::Aes128 | Method::Aes256) => 8,
        }
    }

    pub fn decrypt_stream(&self, id: Ref, data: &[u8], filter: Option<&[u8]>) -> Result<Vec<u8>, Error> {
        match filter {
            Some(b"Identity") => Ok(data.to_vec()),
            _ => self.decrypt(id, data, self.streams),
        }
    }

    /// Descifra en su sitio todas las cadenas de un objeto indirecto (7.6.2). Recorre como mucho la
    /// profundidad que ya limito el analizador.
    pub fn decrypt_object(&self, id: Ref, obj: &mut Object) -> Result<(), Error> {
        let mut stack: Vec<&mut Object> = vec![obj];
        while let Some(o) = stack.pop() {
            match o {
                Object::Str(s) => *s = self.decrypt_string(id, s)?,
                Object::Array(a) => stack.extend(a.iter_mut()),
                Object::Dict(d) => stack.extend(d.0.iter_mut().map(|(_, v)| v)),
                Object::Stream(s) => stack.extend(s.dict.0.iter_mut().map(|(_, v)| v)),
                _ => {}
            }
        }
        Ok(())
    }
}

/// El filtro de los adjuntos (`/EFF`) solo se autentica al abrir un adjunto.
fn ef_open(enc: &Dict) -> bool {
    let eff = enc.name("EFF").or_else(|| enc.name("StmF")).unwrap_or(b"Identity");
    let cf = enc.get("CF").and_then(Object::as_dict).and_then(|d| d.get(std::str::from_utf8(eff).unwrap_or(""))).and_then(Object::as_dict);
    cf.and_then(|d| d.name("AuthEvent")) == Some(b"EFOpen")
}

/// Metodo de un filtro de cifrado con nombre (`/StmF`, `/StrF`) segun `/CF` (tabla 25).
fn crypt_filter(enc: &Dict, which: &str) -> Result<Method, Error> {
    let name = enc.name(which).unwrap_or(b"Identity");
    if name == b"Identity" {
        return Ok(Method::Identity);
    }
    let cf = enc.get("CF").and_then(Object::as_dict).and_then(|d| d.get(std::str::from_utf8(name).unwrap_or(""))).and_then(Object::as_dict);
    match cf.and_then(|d| d.name("CFM")) {
        Some(b"V2") => Ok(Method::Rc4),
        Some(b"AESV2") => Ok(Method::Aes128),
        Some(b"AESV3") => Ok(Method::Aes256),
        Some(b"None") | None => Ok(Method::Identity),
        Some(_) => Err(Error::Unsupported("filtro de cifrado")),
    }
}

/// Algoritmo 2: clave del archivo para las revisiones 2 a 4.
fn file_key(enc: &Dict, id0: &[u8], user_pw: &[u8], r: i64, len: usize, encrypt_metadata: bool) -> Result<Vec<u8>, Error> {
    let p = (enc.int("P").unwrap_or(0) as i32).to_le_bytes();
    let o = bytes(enc, "O");
    let o = &o[..o.len().min(32)];
    let tail: &[u8] = if r >= 4 && !encrypt_metadata { &[0xff; 4] } else { &[] };
    let mut k = md5(&[&padded(user_pw), o, &p, id0, tail])?;
    if r >= 3 {
        for _ in 0..50 {
            k = md5(&[&k[..len]])?;
        }
    }
    k.truncate(len);
    Ok(k)
}

/// Algoritmos 4 y 5: valor `/U` que produce una clave.
fn user_hash(key: &[u8], id0: &[u8], r: i64) -> Result<Vec<u8>, Error> {
    if r == 2 {
        return rc4_legacy_pdf(key, &PAD).map_err(crypto_err);
    }
    let mut x = rc4_legacy_pdf(key, &md5(&[&PAD, id0])?).map_err(crypto_err)?;
    for i in 1..=19u8 {
        let k: Vec<u8> = key.iter().map(|b| b ^ i).collect();
        x = rc4_legacy_pdf(&k, &x).map_err(crypto_err)?;
    }
    Ok(x)
}

/// Revisiones 2 a 4: prueba la contrasena como de usuario y, si no, como de propietario
/// (algoritmo 7: de `/O` se recupera la de usuario).
fn legacy_key(enc: &Dict, id0: &[u8], pw: &[u8], r: i64, len: usize, em: bool) -> Result<Vec<u8>, Error> {
    let u = bytes(enc, "U");
    let check = |k: &[u8]| -> Result<bool, Error> {
        let h = user_hash(k, id0, r)?;
        let n = if r == 2 { 32 } else { 16 };
        Ok(u.len() >= n && h.len() >= n && h[..n] == u[..n])
    };
    let k = file_key(enc, id0, pw, r, len, em)?;
    if check(&k)? {
        return Ok(k);
    }
    // Contrasena de propietario: clave RC4 del MD5 de la contrasena rellenada.
    let mut ok = md5(&[&padded(pw)])?;
    if r >= 3 {
        for _ in 0..50 {
            ok = md5(&[&ok])?;
        }
    }
    ok.truncate(len);
    let o = bytes(enc, "O");
    let mut user = o[..o.len().min(32)].to_vec();
    if r == 2 {
        user = rc4_legacy_pdf(&ok, &user).map_err(crypto_err)?;
    } else {
        for i in (0..=19u8).rev() {
            let k: Vec<u8> = ok.iter().map(|b| b ^ i).collect();
            user = rc4_legacy_pdf(&k, &user).map_err(crypto_err)?;
        }
    }
    let k = file_key(enc, id0, &user, r, len, em)?;
    if check(&k)? { Ok(k) } else { Err(Error::Password) }
}

/// Algoritmo 2.B (revision 6) o SHA-256 simple (revision 5).
/// Rondas como maximo del hash de la revision 6: la norma no pone tope (acaba en la practica
/// tras unas 64), pero unos datos manipulados no deben alargar el bucle.
const MAX_R6_ROUNDS: u32 = 2048;

fn hash_r6(pw: &[u8], salt: &[u8], udata: &[u8], r: i64) -> Result<Vec<u8>, Error> {
    hash_r6_capped(pw, salt, udata, r, MAX_R6_ROUNDS).map(|(k, _)| k)
}

/// [`hash_r6`] con `max_rounds` rondas como mucho; devuelve tambien las hechas.
fn hash_r6_capped(pw: &[u8], salt: &[u8], udata: &[u8], r: i64, max_rounds: u32) -> Result<(Vec<u8>, u32), Error> {
    let mut input = Vec::with_capacity(pw.len() + salt.len() + udata.len());
    input.extend_from_slice(pw);
    input.extend_from_slice(salt);
    input.extend_from_slice(udata);
    let mut k = hash(HashAlg::Sha256, &input).map_err(crypto_err)?;
    if r == 5 {
        return Ok((k, 0));
    }
    let mut round = 0u32;
    loop {
        let mut k1 = Vec::with_capacity(64 * (pw.len() + k.len() + udata.len()));
        for _ in 0..64 {
            k1.extend_from_slice(pw);
            k1.extend_from_slice(&k);
            k1.extend_from_slice(udata);
        }
        let e = aes_cbc_raw(&k[..16], &k[16..32], &k1, true).map_err(crypto_err)?;
        let sum: u32 = e[..16].iter().map(|&b| b as u32).sum();
        let alg = match sum % 3 {
            0 => HashAlg::Sha256,
            1 => HashAlg::Sha384,
            _ => HashAlg::Sha512,
        };
        k = hash(alg, &e).map_err(crypto_err)?;
        round += 1;
        // Al menos 64 rondas; termina cuando el ultimo byte de E no supera ronda - 32.
        if (round >= 64 && (*e.last().unwrap_or(&0) as u32) <= round - 32) || round >= max_rounds {
            break;
        }
    }
    k.truncate(32);
    Ok((k, round))
}

/// Revisiones 5 y 6 (algoritmo 2.A): contrasena de usuario o de propietario, en UTF-8 y cortada a
/// 127 bytes (sin SASLprep: las contrasenas ASCII, la inmensa mayoria, no cambian).
fn aes256_key(enc: &Dict, pw: &[u8], r: i64) -> Result<Vec<u8>, Error> {
    let pw = &pw[..pw.len().min(127)];
    let (u, o) = (bytes(enc, "U"), bytes(enc, "O"));
    if u.len() < 48 || o.len() < 48 {
        return Err(Error::Syntax("/U u /O de AES-256", 0));
    }
    let zero = [0u8; 16];
    let unwrap = |wrapped: &[u8], k: &[u8]| -> Result<Vec<u8>, Error> {
        if wrapped.len() < 32 {
            return Err(Error::Syntax("/UE u /OE", 0));
        }
        aes_cbc_raw(k, &zero, &wrapped[..32], false).map_err(crypto_err)
    };
    if hash_r6(pw, &o[32..40], &u[..48], r)? == o[..32] {
        let k = hash_r6(pw, &o[40..48], &u[..48], r)?;
        return unwrap(bytes(enc, "OE"), &k);
    }
    if hash_r6(pw, &u[32..40], &[], r)? == u[..32] {
        let k = hash_r6(pw, &u[40..48], &[], r)?;
        return unwrap(bytes(enc, "UE"), &k);
    }
    Err(Error::Password)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_r6_rounds_are_capped() {
        // Sin tope el bucle hace al menos 64 rondas; con tope 3 se para ahi.
        let (_, free) = hash_r6_capped(b"x", b"saltsalt", &[], 6, MAX_R6_ROUNDS).unwrap();
        assert!((64..=MAX_R6_ROUNDS).contains(&free));
        let (_, capped) = hash_r6_capped(b"x", b"saltsalt", &[], 6, 3).unwrap();
        assert_eq!(capped, 3);
    }

    #[test]
    fn padding_follows_the_specification() {
        assert_eq!(padded(b""), PAD);
        let p = padded(b"abc");
        assert_eq!(&p[..3], b"abc");
        assert_eq!(&p[3..], &PAD[..29]);
        assert_eq!(padded(&[1u8; 40]), [1u8; 32]);
    }

    #[test]
    fn object_keys_add_salt_for_aes() {
        let h = Handler { key: vec![1, 2, 3, 4, 5], streams: Method::Rc4, strings: Method::Rc4, encrypt_metadata: true };
        let a = h.object_key(Ref::new(7, 0), Method::Rc4).unwrap();
        let b = h.object_key(Ref::new(7, 0), Method::Aes128).unwrap();
        assert_eq!(a.len(), 10);
        assert_ne!(a, b[..10]);
        assert_eq!(h.object_key(Ref::new(7, 0), Method::Aes256).unwrap(), h.key);
    }
}
