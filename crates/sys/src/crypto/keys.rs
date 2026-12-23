//! Primitivas con clave de CNG para WebCrypto: AES (ECB, CBC, GCM), HMAC, PBKDF2, ECDSA y ECDH
//! (P-256, P-384 y P-521) y RSA (PKCS #1 v1.5, PSS y OAEP).
//!
//! Las claves entran y salen como bytes (big-endian, como en las estructuras de CNG): cada operacion
//! importa la clave a un objeto de CNG, lo usa y lo destruye. Los bloques que llevan material privado
//! se sobrescriben antes de liberarse.

use super::ffi;
use super::{CryptoError, HashAlg};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, OnceLock};

/// `STATUS_INVALID_PARAMETER`: argumentos que CNG no aceptaria.
const INVALID: CryptoError = CryptoError(0xC000_000D);
/// `STATUS_INVALID_SIGNATURE`.
const BAD_SIGNATURE: u32 = 0xC000_A000;
/// Mayor entrada que se pasa de una vez (las longitudes de CNG son de 32 bits).
const MAX_INPUT: usize = u32::MAX as usize / 2;

/// Sobrescribe `buf` con ceros de forma que el compilador no lo elimine.
pub fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` es una referencia valida y exclusiva a un byte.
        unsafe { ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Vector de bytes secretos que se borra al soltarse.
struct Secret(Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

fn status(st: ffi::NtStatus) -> Result<(), CryptoError> {
    if st < 0 { Err(CryptoError(st as u32)) } else { Ok(()) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn len32(b: &[u8]) -> Result<u32, CryptoError> {
    if b.len() > MAX_INPUT { Err(INVALID) } else { Ok(b.len() as u32) }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Prov {
    AesEcb,
    AesCbc,
    AesGcm,
    Rc4,
    Hmac(HashAlg),
    Ecdsa(Curve),
    Ecdh(Curve),
    Rsa,
}

static PROVIDERS: OnceLock<Mutex<HashMap<Prov, usize>>> = OnceLock::new();

/// Manejador de algoritmo abierto una vez por proceso y que vive hasta el final (CNG permite usarlo
/// desde varios hilos; las propiedades se fijan antes de compartirlo).
fn provider(p: Prov) -> Result<ffi::BcryptHandle, CryptoError> {
    let map = PROVIDERS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = map.get(&p) {
        return Ok(*h as ffi::BcryptHandle);
    }
    let (name, flags, prop): (&str, u32, Option<(&str, &str)>) = match p {
        Prov::AesEcb => ("AES", 0, Some(("ChainingMode", "ChainingModeECB"))),
        Prov::AesCbc => ("AES", 0, Some(("ChainingMode", "ChainingModeCBC"))),
        Prov::AesGcm => ("AES", 0, Some(("ChainingMode", "ChainingModeGCM"))),
        Prov::Rc4 => ("RC4", 0, None),
        Prov::Hmac(a) => (hash_name(a), ffi::BCRYPT_ALG_HANDLE_HMAC_FLAG, None),
        Prov::Ecdsa(Curve::P256) => ("ECDSA_P256", 0, None),
        Prov::Ecdsa(Curve::P384) => ("ECDSA_P384", 0, None),
        Prov::Ecdsa(Curve::P521) => ("ECDSA_P521", 0, None),
        Prov::Ecdh(Curve::P256) => ("ECDH_P256", 0, None),
        Prov::Ecdh(Curve::P384) => ("ECDH_P384", 0, None),
        Prov::Ecdh(Curve::P521) => ("ECDH_P521", 0, None),
        Prov::Rsa => ("RSA", 0, None),
    };
    let wname = wide(name);
    let mut h: ffi::BcryptHandle = ptr::null_mut();
    // SAFETY: `wname` es UTF-16 terminado en cero y vive durante la llamada; `h` es una salida valida.
    status(unsafe { ffi::BCryptOpenAlgorithmProvider(&mut h, wname.as_ptr(), ptr::null(), flags) })?;
    if h.is_null() {
        return Err(INVALID);
    }
    if let Some((prop, value)) = prop {
        let wprop = wide(prop);
        let wvalue = wide(value);
        // SAFETY: `h` es un proveedor recien abierto que nadie mas usa; el valor es una cadena
        // UTF-16 terminada en cero de `wvalue.len() * 2` bytes.
        let st = unsafe { ffi::BCryptSetProperty(h, wprop.as_ptr(), wvalue.as_ptr() as *const u8, (wvalue.len() * 2) as u32, 0) };
        if let Err(e) = status(st) {
            // SAFETY: `h` se abrio arriba, no se ha compartido y se cierra una sola vez.
            unsafe {
                ffi::BCryptCloseAlgorithmProvider(h, 0);
            }
            return Err(e);
        }
    }
    map.insert(p, h as usize);
    Ok(h)
}

fn hash_name(a: HashAlg) -> &'static str {
    match a {
        HashAlg::Sha1 => "SHA1",
        HashAlg::Sha256 => "SHA256",
        HashAlg::Sha384 => "SHA384",
        HashAlg::Sha512 => "SHA512",
        HashAlg::Md5 => "MD5",
    }
}

/// Objeto de clave de CNG que se destruye al soltarse.
struct Key(ffi::BcryptHandle);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: el manejador salio de una creacion o importacion correcta y se destruye una vez.
        unsafe {
            ffi::BCryptDestroyKey(self.0);
        }
    }
}

fn symmetric_key(p: Prov, secret: &[u8]) -> Result<Key, CryptoError> {
    let prov = provider(p)?;
    let mut h: ffi::BcryptHandle = ptr::null_mut();
    // SAFETY: `prov` es un proveedor abierto; con objeto nulo CNG reserva la memoria de la clave y
    // copia el secreto, que vive durante la llamada.
    status(unsafe { ffi::BCryptGenerateSymmetricKey(prov, &mut h, ptr::null_mut(), 0, secret.as_ptr(), len32(secret)?, 0) })?;
    if h.is_null() {
        return Err(INVALID);
    }
    Ok(Key(h))
}

fn aes_key_ok(key: &[u8]) -> Result<(), CryptoError> {
    if matches!(key.len(), 16 | 24 | 32) { Ok(()) } else { Err(INVALID) }
}

/// Clave AES en modo ECB, sin relleno, para componer otros modos (CTR, AES-KW) bloque a bloque sin
/// preparar la clave en cada llamada.
pub struct AesEcb(Key);

impl AesEcb {
    pub fn new(key: &[u8]) -> Result<AesEcb, CryptoError> {
        aes_key_ok(key)?;
        Ok(AesEcb(symmetric_key(Prov::AesEcb, key)?))
    }

    /// Cifra `data`, de longitud multiplo de 16.
    pub fn encrypt(&self, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if !data.len().is_multiple_of(16) {
            return Err(INVALID);
        }
        crypt(&self.0, data, None, ptr::null_mut(), 0, true)
    }

    /// Descifra `data`, de longitud multiplo de 16.
    pub fn decrypt(&self, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if !data.len().is_multiple_of(16) {
            return Err(INVALID);
        }
        crypt(&self.0, data, None, ptr::null_mut(), 0, false)
    }
}

/// Llama a `BCryptEncrypt` o `BCryptDecrypt` con una salida del tamano de la entrada (sin relleno).
fn crypt(k: &Key, data: &[u8], iv: Option<&mut [u8]>, info: *mut c_void, flags: u32, encrypt: bool) -> Result<Vec<u8>, CryptoError> {
    let mut out = vec![0u8; data.len()];
    let mut got = 0u32;
    let (ivp, ivl) = match iv {
        Some(v) => (v.as_mut_ptr(), v.len() as u32),
        None => (ptr::null_mut(), 0),
    };
    let n = len32(data)?;
    // SAFETY: la clave esta viva; entrada, salida y vector de inicio son slices validos de las
    // longitudes indicadas (la salida tiene la de la entrada, que basta sin relleno); `info` es nulo o
    // apunta a una estructura de modo autenticado viva durante la llamada.
    let st = unsafe {
        if encrypt {
            ffi::BCryptEncrypt(k.0, data.as_ptr(), n, info, ivp, ivl, out.as_mut_ptr(), n, &mut got, flags)
        } else {
            ffi::BCryptDecrypt(k.0, data.as_ptr(), n, info, ivp, ivl, out.as_mut_ptr(), n, &mut got, flags)
        }
    };
    if let Err(e) = status(st) {
        wipe(&mut out);
        return Err(e);
    }
    out.truncate(got as usize);
    Ok(out)
}

/// AES-CBC con relleno PKCS #7 al cifrar. `iv` de 16 bytes.
pub fn aes_cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    aes_key_ok(key)?;
    if iv.len() != 16 {
        return Err(INVALID);
    }
    let pad = 16 - data.len() % 16;
    let mut padded = Secret(Vec::with_capacity(data.len() + pad));
    padded.0.extend_from_slice(data);
    padded.0.resize(data.len() + pad, pad as u8);
    let k = symmetric_key(Prov::AesCbc, key)?;
    let mut ivc = iv.to_vec();
    crypt(&k, &padded.0, Some(&mut ivc), ptr::null_mut(), 0, true)
}

/// AES-CBC: descifra y quita el relleno PKCS #7. Un relleno invalido es un error.
pub fn aes_cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    aes_key_ok(key)?;
    if iv.len() != 16 || data.is_empty() || !data.len().is_multiple_of(16) {
        return Err(INVALID);
    }
    let k = symmetric_key(Prov::AesCbc, key)?;
    let mut ivc = iv.to_vec();
    let mut out = crypt(&k, data, Some(&mut ivc), ptr::null_mut(), 0, false)?;
    // Comprobacion del relleno sin ramas que dependan de los bytes descifrados.
    let n = out.len();
    let p = out[n - 1];
    let mut bad = u8::from(p == 0) | u8::from(p > 16);
    for i in 0..16 {
        let b = out[n - 1 - i];
        let inside = u8::from((i as u8) < p);
        bad |= inside & u8::from(b != p);
    }
    if bad != 0 {
        wipe(&mut out);
        return Err(CryptoError(0xC000_003E)); // STATUS_DATA_ERROR
    }
    out.truncate(n - p as usize);
    Ok(out)
}

/// AES-CBC sin relleno: `data` de longitud multiplo de 16 e `iv` de 16 bytes. Para formatos que
/// fijan su propio relleno o no lo llevan (el manejador de seguridad de PDF, ISO 32000 7.6.4).
pub fn aes_cbc_raw(key: &[u8], iv: &[u8], data: &[u8], encrypt: bool) -> Result<Vec<u8>, CryptoError> {
    aes_key_ok(key)?;
    if iv.len() != 16 || !data.len().is_multiple_of(16) {
        return Err(INVALID);
    }
    let k = symmetric_key(Prov::AesCbc, key)?;
    let mut ivc = iv.to_vec();
    crypt(&k, data, Some(&mut ivc), ptr::null_mut(), 0, encrypt)
}

/// RC4, HEREDADO: solo para descifrar PDF del manejador de seguridad estandar (ISO 32000 7.6.2,
/// revisiones 2 a 4). Roto como cifrado; nunca se expone a WebCrypto ni se usa para nada mas.
/// Clave de 5 a 16 bytes. Cifrar y descifrar son la misma operacion.
pub fn rc4_legacy_pdf(key: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if !(5..=16).contains(&key.len()) {
        return Err(INVALID);
    }
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let k = symmetric_key(Prov::Rc4, key)?;
    crypt(&k, data, None, ptr::null_mut(), 0, false)
}

fn gcm(key: &[u8], iv: &[u8], aad: &[u8], data: &[u8], tag: &mut [u8; 16], encrypt: bool) -> Result<Vec<u8>, CryptoError> {
    aes_key_ok(key)?;
    let k = symmetric_key(Prov::AesGcm, key)?;
    let mut nonce = iv.to_vec();
    let mut a = aad.to_vec();
    let mut info = ffi::AuthInfo {
        cb_size: std::mem::size_of::<ffi::AuthInfo>() as u32,
        dw_info_version: ffi::BCRYPT_AUTH_MODE_INFO_VERSION,
        pb_nonce: nonce.as_mut_ptr(),
        cb_nonce: len32(&nonce)?,
        pb_auth_data: if a.is_empty() { ptr::null_mut() } else { a.as_mut_ptr() },
        cb_auth_data: len32(&a)?,
        pb_tag: tag.as_mut_ptr(),
        cb_tag: 16,
        pb_mac_context: ptr::null_mut(),
        cb_mac_context: 0,
        cb_aad: 0,
        cb_data: 0,
        dw_flags: 0,
    };
    crypt(&k, data, None, &mut info as *mut ffi::AuthInfo as *mut c_void, 0, encrypt)
}

/// AES-GCM: devuelve el texto cifrado y la etiqueta completa de 16 bytes (una etiqueta mas corta es
/// su prefijo). El vector de inicio puede tener cualquier longitud no nula.
pub fn aes_gcm_encrypt(key: &[u8], iv: &[u8], aad: &[u8], data: &[u8]) -> Result<(Vec<u8>, [u8; 16]), CryptoError> {
    let mut tag = [0u8; 16];
    let out = gcm(key, iv, aad, data, &mut tag, true)?;
    Ok((out, tag))
}

/// AES-GCM: descifra y comprueba la etiqueta completa; si no coincide, error y nada descifrado.
pub fn aes_gcm_decrypt(key: &[u8], iv: &[u8], aad: &[u8], data: &[u8], tag: &[u8; 16]) -> Result<Vec<u8>, CryptoError> {
    let mut t = *tag;
    gcm(key, iv, aad, data, &mut t, false)
}

/// HMAC de `data` con `key`.
pub fn hmac(alg: HashAlg, key: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let prov = provider(Prov::Hmac(alg))?;
    // Longitudes antes de crear el objeto: un error despues no debe dejarlo vivo.
    let (klen, dlen) = (len32(key)?, len32(data)?);
    let mut h: ffi::BcryptHandle = ptr::null_mut();
    // SAFETY: `prov` es un proveedor HMAC abierto; CNG reserva el objeto y copia la clave.
    status(unsafe { ffi::BCryptCreateHash(prov, &mut h, ptr::null_mut(), 0, key.as_ptr(), klen, 0) })?;
    if h.is_null() {
        return Err(INVALID);
    }
    let mut out = vec![0u8; alg.output_len()];
    // SAFETY: `h` es un objeto de resumen vivo; entrada y salida son slices validos.
    let r = unsafe {
        let st = ffi::BCryptHashData(h, data.as_ptr(), dlen, 0);
        let st = if st < 0 { st } else { ffi::BCryptFinishHash(h, out.as_mut_ptr(), out.len() as u32, 0) };
        ffi::BCryptDestroyHash(h);
        st
    };
    status(r)?;
    Ok(out)
}

/// PBKDF2 (RFC 8018) con HMAC de `alg`. `iterations` mayor que cero.
pub fn pbkdf2(alg: HashAlg, password: &[u8], salt: &[u8], iterations: u64, out: &mut [u8]) -> Result<(), CryptoError> {
    pbkdf2_stoppable(alg, password, salt, iterations, out, &|| false).map(|_| ())
}

/// Cada cuantas iteraciones pregunta [`pbkdf2_stoppable`] si debe parar.
const STOP_EVERY: u64 = 4096;

/// Un objeto HMAC de CNG con su clave, que sirve para un resumen tras otro.
struct ReusableHmac(ffi::BcryptHandle);

impl ReusableHmac {
    fn new(alg: HashAlg, key: &[u8]) -> Result<ReusableHmac, CryptoError> {
        let prov = provider(Prov::Hmac(alg))?;
        let klen = len32(key)?;
        let mut h: ffi::BcryptHandle = ptr::null_mut();
        // SAFETY: `prov` es un proveedor HMAC abierto; CNG reserva el objeto y copia la clave.
        status(unsafe { ffi::BCryptCreateHash(prov, &mut h, ptr::null_mut(), 0, key.as_ptr(), klen, ffi::BCRYPT_HASH_REUSABLE_FLAG) })?;
        if h.is_null() { Err(INVALID) } else { Ok(ReusableHmac(h)) }
    }

    fn update(&mut self, data: &[u8]) -> Result<(), CryptoError> {
        let n = len32(data)?;
        // SAFETY: objeto vivo de este valor, que nadie mas usa (`&mut`); `data` es un slice de `n` bytes.
        status(unsafe { ffi::BCryptHashData(self.0, data.as_ptr(), n, 0) })
    }

    /// Escribe el HMAC de lo dado en `out` (del tamano del resumen) y queda listo para otro.
    fn finish(&mut self, out: &mut [u8]) -> Result<(), CryptoError> {
        let n = len32(out)?;
        // SAFETY: objeto vivo de este valor (`&mut`); `out` es un slice escribible de `n` bytes.
        status(unsafe { ffi::BCryptFinishHash(self.0, out.as_mut_ptr(), n, 0) })
    }
}

impl Drop for ReusableHmac {
    fn drop(&mut self) {
        // SAFETY: el objeto se creo en `new`, es solo de este valor y se destruye una vez.
        unsafe {
            ffi::BCryptDestroyHash(self.0);
        }
    }
}

/// Como [`pbkdf2`], pudiendo dejarlo a medias: pregunta `stop` cada [`STOP_EVERY`] iteraciones y,
/// si dice que si, para, borra `out` y devuelve `false`. Sobre un HMAC reutilizable de CNG, que
/// ademas tarda la mitad que su `BCryptDeriveKeyPBKDF2` (medido con SHA-1, SHA-256 y SHA-512).
pub fn pbkdf2_stoppable(alg: HashAlg, password: &[u8], salt: &[u8], iterations: u64, out: &mut [u8], stop: &dyn Fn() -> bool) -> Result<bool, CryptoError> {
    if iterations == 0 {
        return Err(INVALID);
    }
    let hl = alg.output_len();
    let mut h = ReusableHmac::new(alg, password)?;
    let mut u = Secret(vec![0u8; hl]);
    let mut t = Secret(vec![0u8; hl]);
    let mut done = 0u64;
    for i in 0..out.len().div_ceil(hl) {
        let index = u32::try_from(i + 1).map_err(|_| INVALID)?;
        h.update(salt)?;
        h.update(&index.to_be_bytes())?;
        h.finish(&mut u.0)?;
        t.0.copy_from_slice(&u.0);
        for _ in 1..iterations {
            done += 1;
            if done.is_multiple_of(STOP_EVERY) && stop() {
                wipe(out);
                return Ok(false);
            }
            h.update(&u.0)?;
            h.finish(&mut u.0)?;
            t.0.iter_mut().zip(&u.0).for_each(|(t, u)| *t ^= u);
        }
        let block = &mut out[i * hl..];
        let n = block.len().min(hl);
        block[..n].copy_from_slice(&t.0[..n]);
    }
    Ok(true)
}

// ---- curvas elipticas ----

/// Curvas de NIST.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Curve {
    P256,
    P384,
    P521,
}

impl Curve {
    /// Bytes de una coordenada o de la clave privada.
    pub const fn size(self) -> usize {
        match self {
            Curve::P256 => 32,
            Curve::P384 => 48,
            Curve::P521 => 66,
        }
    }

    /// Magias de `BCRYPT_ECCKEY_BLOB` (publica, privada) para ECDSA o ECDH.
    fn magic(self, ecdh: bool) -> (u32, u32) {
        let base: u32 = if ecdh { 0x314B_4345 } else { 0x3153_4345 };
        let k = match self {
            Curve::P256 => 0,
            Curve::P384 => 2,
            Curve::P521 => 4,
        };
        (base + (k << 24), base + ((k + 1) << 24))
    }
}

/// Clave privada de curva eliptica: escalar `d` y punto publico (`x`, `y`), big-endian y del tamano
/// de la curva.
pub struct EcPrivate {
    pub d: Vec<u8>,
    pub x: Vec<u8>,
    pub y: Vec<u8>,
}

impl Drop for EcPrivate {
    fn drop(&mut self) {
        wipe(&mut self.d);
    }
}

fn ecc_blob(magic: u32, size: usize, parts: &[&[u8]]) -> Result<Secret, CryptoError> {
    let mut b = Secret(Vec::with_capacity(8 + size * parts.len()));
    b.0.extend_from_slice(&magic.to_le_bytes());
    b.0.extend_from_slice(&(size as u32).to_le_bytes());
    for p in parts {
        if p.len() != size {
            return Err(INVALID);
        }
        b.0.extend_from_slice(p);
    }
    Ok(b)
}

fn import_pair(p: Prov, blob_type: &str, blob: &[u8]) -> Result<Key, CryptoError> {
    let prov = provider(p)?;
    let t = wide(blob_type);
    let mut h: ffi::BcryptHandle = ptr::null_mut();
    // SAFETY: proveedor abierto, tipo UTF-16 terminado en cero y bloque valido de esa longitud;
    // CNG valida su contenido y lo copia.
    status(unsafe { ffi::BCryptImportKeyPair(prov, ptr::null_mut(), t.as_ptr(), &mut h, blob.as_ptr(), len32(blob)?, 0) })?;
    if h.is_null() {
        return Err(INVALID);
    }
    Ok(Key(h))
}

fn export(k: &Key, blob_type: &str) -> Result<Secret, CryptoError> {
    let t = wide(blob_type);
    let mut need = 0u32;
    // SAFETY: clave viva; con salida nula CNG solo informa del tamano.
    status(unsafe { ffi::BCryptExportKey(k.0, ptr::null_mut(), t.as_ptr(), ptr::null_mut(), 0, &mut need, 0) })?;
    let mut out = Secret(vec![0u8; need as usize]);
    // SAFETY: la salida tiene el tamano que CNG acaba de pedir.
    status(unsafe { ffi::BCryptExportKey(k.0, ptr::null_mut(), t.as_ptr(), out.0.as_mut_ptr(), need, &mut need, 0) })?;
    out.0.truncate(need as usize);
    Ok(out)
}

fn generate_pair(p: Prov, bits: u32) -> Result<Key, CryptoError> {
    let prov = provider(p)?;
    let mut h: ffi::BcryptHandle = ptr::null_mut();
    // SAFETY: proveedor abierto y salida valida.
    status(unsafe { ffi::BCryptGenerateKeyPair(prov, &mut h, bits, 0) })?;
    if h.is_null() {
        return Err(INVALID);
    }
    let k = Key(h);
    // SAFETY: clave recien creada, aun sin finalizar.
    status(unsafe { ffi::BCryptFinalizeKeyPair(k.0, 0) })?;
    Ok(k)
}

/// Lee un `BCRYPT_ECCKEY_BLOB` privado: (x, y, d).
fn parse_ecc_private(b: &[u8], size: usize) -> Result<EcPrivate, CryptoError> {
    if b.len() < 8 + 3 * size || u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize != size {
        return Err(INVALID);
    }
    let p = &b[8..];
    Ok(EcPrivate { x: p[..size].to_vec(), y: p[size..2 * size].to_vec(), d: p[2 * size..3 * size].to_vec() })
}

/// Genera una clave de la curva.
pub fn ec_generate(curve: Curve) -> Result<EcPrivate, CryptoError> {
    let bits = match curve {
        Curve::P256 => 256,
        Curve::P384 => 384,
        Curve::P521 => 521,
    };
    let k = generate_pair(Prov::Ecdsa(curve), bits)?;
    let b = export(&k, "ECCPRIVATEBLOB")?;
    parse_ecc_private(&b.0, curve.size())
}

/// El punto esta en la curva (y no es el infinito): CNG lo comprueba al importarlo.
pub fn ec_public_valid(curve: Curve, x: &[u8], y: &[u8]) -> bool {
    let Ok(blob) = ecc_blob(curve.magic(false).0, curve.size(), &[x, y]) else {
        return false;
    };
    import_pair(Prov::Ecdsa(curve), "ECCPUBLICBLOB", &blob.0).is_ok()
}

/// Comprueba la clave privada y calcula su punto publico (CNG lo hace si se importa con el punto a
/// cero).
pub fn ec_public_from_private(curve: Curve, d: &[u8]) -> Result<EcPrivate, CryptoError> {
    let zero = vec![0u8; curve.size()];
    let blob = ecc_blob(curve.magic(false).1, curve.size(), &[&zero, &zero, d])?;
    let k = import_pair(Prov::Ecdsa(curve), "ECCPRIVATEBLOB", &blob.0)?;
    let b = export(&k, "ECCPRIVATEBLOB")?;
    parse_ecc_private(&b.0, curve.size())
}

fn ec_private_key(curve: Curve, key: &EcPrivate, ecdh: bool) -> Result<Key, CryptoError> {
    let blob = ecc_blob(curve.magic(ecdh).1, curve.size(), &[&key.x, &key.y, &key.d])?;
    let p = if ecdh { Prov::Ecdh(curve) } else { Prov::Ecdsa(curve) };
    import_pair(p, "ECCPRIVATEBLOB", &blob.0)
}

/// Firma ECDSA de un resumen ya calculado: `r || s`, cada uno del tamano de la curva.
pub fn ecdsa_sign(curve: Curve, key: &EcPrivate, digest: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let k = ec_private_key(curve, key, false)?;
    sign(&k, ptr::null_mut(), digest, 2 * curve.size(), 0)
}

/// Verifica una firma ECDSA `r || s` sobre un resumen.
pub fn ecdsa_verify(curve: Curve, x: &[u8], y: &[u8], digest: &[u8], sig: &[u8]) -> Result<bool, CryptoError> {
    let blob = ecc_blob(curve.magic(false).0, curve.size(), &[x, y])?;
    let k = import_pair(Prov::Ecdsa(curve), "ECCPUBLICBLOB", &blob.0)?;
    verify(&k, ptr::null_mut(), digest, sig, 0)
}

fn sign(k: &Key, info: *mut c_void, digest: &[u8], max: usize, flags: u32) -> Result<Vec<u8>, CryptoError> {
    let mut out = vec![0u8; max];
    let mut got = 0u32;
    // SAFETY: clave viva; `info` es nulo o una estructura de relleno viva; resumen y salida son
    // slices validos y la salida tiene el tamano maximo de la firma.
    status(unsafe { ffi::BCryptSignHash(k.0, info, digest.as_ptr(), len32(digest)?, out.as_mut_ptr(), out.len() as u32, &mut got, flags) })?;
    out.truncate(got as usize);
    Ok(out)
}

fn verify(k: &Key, info: *mut c_void, digest: &[u8], sig: &[u8], flags: u32) -> Result<bool, CryptoError> {
    // SAFETY: clave viva; `info` es nulo o una estructura de relleno viva; slices validos.
    let st = unsafe { ffi::BCryptVerifySignature(k.0, info, digest.as_ptr(), len32(digest)?, sig.as_ptr(), len32(sig)?, flags) };
    if st >= 0 {
        Ok(true)
    } else if st as u32 == BAD_SIGNATURE {
        Ok(false)
    } else {
        Err(CryptoError(st as u32))
    }
}

/// Secreto compartido sin derivar: la abscisa del punto en el orden de la curva (CNG la da al reves).
fn agree(private: &Key, public: &Key) -> Result<Vec<u8>, CryptoError> {
    let mut s: ffi::BcryptHandle = ptr::null_mut();
    // SAFETY: las dos claves estan vivas y son del mismo algoritmo.
    status(unsafe { ffi::BCryptSecretAgreement(private.0, public.0, &mut s, 0) })?;
    struct Agreed(ffi::BcryptHandle);
    impl Drop for Agreed {
        fn drop(&mut self) {
            // SAFETY: secreto creado por BCryptSecretAgreement, destruido una vez.
            unsafe {
                ffi::BCryptDestroySecret(self.0);
            }
        }
    }
    let s = Agreed(s);
    let kdf = wide("TRUNCATE");
    let mut need = 0u32;
    // SAFETY: secreto vivo; con salida nula CNG informa del tamano.
    status(unsafe { ffi::BCryptDeriveKey(s.0, kdf.as_ptr(), ptr::null_mut(), ptr::null_mut(), 0, &mut need, 0) })?;
    let mut out = vec![0u8; need as usize];
    // SAFETY: salida del tamano pedido.
    status(unsafe { ffi::BCryptDeriveKey(s.0, kdf.as_ptr(), ptr::null_mut(), out.as_mut_ptr(), need, &mut need, 0) })?;
    out.truncate(need as usize);
    out.reverse();
    Ok(out)
}

/// ECDH: abscisa big-endian del punto `d * (px, py)`.
pub fn ecdh(curve: Curve, key: &EcPrivate, px: &[u8], py: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let k = ec_private_key(curve, key, true)?;
    let blob = ecc_blob(curve.magic(true).0, curve.size(), &[px, py])?;
    let p = import_pair(Prov::Ecdh(curve), "ECCPUBLICBLOB", &blob.0)?;
    agree(&k, &p)
}

// ---- RSA ----

/// Clave publica RSA: modulo y exponente, big-endian sin ceros a la izquierda.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RsaPublic {
    pub n: Vec<u8>,
    pub e: Vec<u8>,
}

/// Clave privada RSA con sus parametros CRT, big-endian.
pub struct RsaPrivate {
    pub n: Vec<u8>,
    pub e: Vec<u8>,
    pub d: Vec<u8>,
    pub p: Vec<u8>,
    pub q: Vec<u8>,
    pub dp: Vec<u8>,
    pub dq: Vec<u8>,
    pub qi: Vec<u8>,
}

impl Drop for RsaPrivate {
    fn drop(&mut self) {
        for v in [&mut self.d, &mut self.p, &mut self.q, &mut self.dp, &mut self.dq, &mut self.qi] {
            wipe(v);
        }
    }
}

/// Relleno de una firma RSA.
#[derive(Clone, Copy, Debug)]
pub enum RsaSignPad {
    Pkcs1,
    Pss { salt: u32 },
}

fn strip(b: &[u8]) -> &[u8] {
    let i = b.iter().position(|&x| x != 0).unwrap_or(b.len());
    &b[i..]
}

/// `b` con ceros a la izquierda hasta `len` bytes (error si no cabe).
fn left_pad(b: &[u8], len: usize, out: &mut Vec<u8>) -> Result<(), CryptoError> {
    let b = strip(b);
    if b.len() > len {
        return Err(INVALID);
    }
    out.resize(out.len() + len - b.len(), 0);
    out.extend_from_slice(b);
    Ok(())
}

fn rsa_header(magic: u32, n: &[u8], e: &[u8], p: usize, q: usize) -> Result<Secret, CryptoError> {
    let n = strip(n);
    let e = strip(e);
    if n.is_empty() || e.is_empty() || n.len() > 2048 || e.len() > 16 {
        return Err(INVALID);
    }
    let bits = n.len() * 8 - n[0].leading_zeros() as usize;
    let mut b = Secret(Vec::new());
    for v in [magic, bits as u32, e.len() as u32, n.len() as u32, p as u32, q as u32] {
        b.0.extend_from_slice(&v.to_le_bytes());
    }
    b.0.extend_from_slice(e);
    b.0.extend_from_slice(n);
    Ok(b)
}

fn rsa_public_key(key: &RsaPublic) -> Result<Key, CryptoError> {
    let b = rsa_header(0x3141_5352, &key.n, &key.e, 0, 0)?;
    import_pair(Prov::Rsa, "RSAPUBLICBLOB", &b.0)
}

fn rsa_private_key(key: &RsaPrivate) -> Result<Key, CryptoError> {
    let (p, q) = (strip(&key.p), strip(&key.q));
    let nlen = strip(&key.n).len();
    let mut b = rsa_header(0x3341_5352, &key.n, &key.e, p.len(), q.len())?;
    b.0.extend_from_slice(p);
    b.0.extend_from_slice(q);
    left_pad(&key.dp, p.len(), &mut b.0)?;
    left_pad(&key.dq, q.len(), &mut b.0)?;
    left_pad(&key.qi, p.len(), &mut b.0)?;
    left_pad(&key.d, nlen, &mut b.0)?;
    import_pair(Prov::Rsa, "RSAFULLPRIVATEBLOB", &b.0)
}

/// Lee un `RSAFULLPRIVATEBLOB`.
fn parse_rsa_full(b: &[u8]) -> Result<RsaPrivate, CryptoError> {
    let u = |i: usize| -> Result<usize, CryptoError> {
        let s = b.get(i * 4..i * 4 + 4).ok_or(INVALID)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize)
    };
    let (el, nl, pl, ql) = (u(2)?, u(3)?, u(4)?, u(5)?);
    let mut at = 24;
    let mut take = |len: usize| -> Result<Vec<u8>, CryptoError> {
        let s = b.get(at..at + len).ok_or(INVALID)?;
        at += len;
        Ok(s.to_vec())
    };
    let e = take(el)?;
    let n = take(nl)?;
    let p = take(pl)?;
    let q = take(ql)?;
    let dp = take(pl)?;
    let dq = take(ql)?;
    let qi = take(pl)?;
    let d = take(nl)?;
    Ok(RsaPrivate { n, e, d, p, q, dp, dq, qi })
}

/// Genera una clave RSA de `bits` bits con exponente 65537.
pub fn rsa_generate(bits: u32) -> Result<RsaPrivate, CryptoError> {
    let k = generate_pair(Prov::Rsa, bits)?;
    let b = export(&k, "RSAFULLPRIVATEBLOB")?;
    parse_rsa_full(&b.0)
}

/// Comprueba que CNG acepta la clave privada (formas y longitudes coherentes).
pub fn rsa_private_valid(key: &RsaPrivate) -> bool {
    rsa_private_key(key).is_ok()
}

/// La clave tal como la guarda CNG tras importarla (sus parametros CRT pueden ser los recalculados).
pub fn rsa_private_roundtrip(key: &RsaPrivate) -> Result<RsaPrivate, CryptoError> {
    let k = rsa_private_key(key)?;
    let b = export(&k, "RSAFULLPRIVATEBLOB")?;
    parse_rsa_full(&b.0)
}

/// Comprueba que CNG acepta la clave publica.
pub fn rsa_public_valid(key: &RsaPublic) -> bool {
    rsa_public_key(key).is_ok()
}

fn modulus_len(n: &[u8]) -> usize {
    strip(n).len()
}

/// Firma RSA de un resumen calculado con `hash`.
pub fn rsa_sign(key: &RsaPrivate, hash: HashAlg, digest: &[u8], pad: RsaSignPad) -> Result<Vec<u8>, CryptoError> {
    let k = rsa_private_key(key)?;
    let alg = wide(hash_name(hash));
    let max = modulus_len(&key.n);
    match pad {
        RsaSignPad::Pkcs1 => {
            let mut info = ffi::Pkcs1Info { psz_alg_id: alg.as_ptr() };
            sign(&k, &mut info as *mut _ as *mut c_void, digest, max, ffi::BCRYPT_PAD_PKCS1)
        }
        RsaSignPad::Pss { salt } => {
            let mut info = ffi::PssInfo { psz_alg_id: alg.as_ptr(), cb_salt: salt };
            sign(&k, &mut info as *mut _ as *mut c_void, digest, max, ffi::BCRYPT_PAD_PSS)
        }
    }
}

/// Verifica una firma RSA.
pub fn rsa_verify(key: &RsaPublic, hash: HashAlg, digest: &[u8], sig: &[u8], pad: RsaSignPad) -> Result<bool, CryptoError> {
    let k = rsa_public_key(key)?;
    let alg = wide(hash_name(hash));
    let r = match pad {
        RsaSignPad::Pkcs1 => {
            let mut info = ffi::Pkcs1Info { psz_alg_id: alg.as_ptr() };
            verify(&k, &mut info as *mut _ as *mut c_void, digest, sig, ffi::BCRYPT_PAD_PKCS1)
        }
        RsaSignPad::Pss { salt } => {
            let mut info = ffi::PssInfo { psz_alg_id: alg.as_ptr(), cb_salt: salt };
            verify(&k, &mut info as *mut _ as *mut c_void, digest, sig, ffi::BCRYPT_PAD_PSS)
        }
    };
    // Una firma mal formada (longitud o valor fuera de rango) es simplemente invalida.
    match r {
        Err(CryptoError(0xC000_000D)) => Ok(false),
        r => r,
    }
}

fn oaep(k: &Key, hash: HashAlg, label: &[u8], data: &[u8], out_len: usize, encrypt: bool) -> Result<Vec<u8>, CryptoError> {
    let alg = wide(hash_name(hash));
    let mut l = label.to_vec();
    let mut info = ffi::OaepInfo { psz_alg_id: alg.as_ptr(), pb_label: if l.is_empty() { ptr::null_mut() } else { l.as_mut_ptr() }, cb_label: len32(&l)? };
    let mut out = vec![0u8; out_len];
    let mut got = 0u32;
    let info_p = &mut info as *mut ffi::OaepInfo as *mut c_void;
    let n = len32(data)?;
    // SAFETY: clave viva; `info` y la etiqueta viven durante la llamada; la salida tiene el tamano
    // del modulo, que es el maximo de los dos sentidos.
    let st = unsafe {
        if encrypt {
            ffi::BCryptEncrypt(k.0, data.as_ptr(), n, info_p, ptr::null_mut(), 0, out.as_mut_ptr(), out_len as u32, &mut got, ffi::BCRYPT_PAD_OAEP)
        } else {
            ffi::BCryptDecrypt(k.0, data.as_ptr(), n, info_p, ptr::null_mut(), 0, out.as_mut_ptr(), out_len as u32, &mut got, ffi::BCRYPT_PAD_OAEP)
        }
    };
    if let Err(e) = status(st) {
        wipe(&mut out);
        return Err(e);
    }
    out.truncate(got as usize);
    Ok(out)
}

/// RSA-OAEP: cifra `data` con la clave publica.
pub fn rsa_oaep_encrypt(key: &RsaPublic, hash: HashAlg, label: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let k = rsa_public_key(key)?;
    oaep(&k, hash, label, data, modulus_len(&key.n), true)
}

/// RSA-OAEP: descifra con la clave privada.
pub fn rsa_oaep_decrypt(key: &RsaPrivate, hash: HashAlg, label: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let k = rsa_private_key(key)?;
    oaep(&k, hash, label, data, modulus_len(&key.n), false)
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
