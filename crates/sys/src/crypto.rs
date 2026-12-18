//! Criptografia del sistema: aleatoriedad y resumenes por CNG, y DPAPI para
//! cifrar secretos del perfil con la clave del usuario actual.
//!
//! No hay criptografia propia: todo va a `bcrypt.dll` y `crypt32.dll`.

mod ffi;
pub mod keys;

use std::ffi::c_void;
use std::fmt;
use std::ptr;
use std::sync::OnceLock;

/// Error de una llamada criptografica: NTSTATUS (CNG) o codigo de `GetLastError` (DPAPI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CryptoError(pub u32);

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "error criptografico del sistema 0x{:08X}", self.0)
    }
}

impl std::error::Error for CryptoError {}

/// Fragmento maximo por llamada (las API usan longitudes de 32 bits).
const MAX_CHUNK: usize = 1 << 30;

/// Rellena `buf` con bytes aleatorios del generador preferido del sistema.
pub fn random_bytes(buf: &mut [u8]) -> Result<(), CryptoError> {
    for chunk in buf.chunks_mut(MAX_CHUNK) {
        // SAFETY: el puntero y la longitud describen un trozo valido y mutable de `buf`;
        // con BCRYPT_USE_SYSTEM_PREFERRED_RNG el manejador de algoritmo debe ser nulo.
        let st = unsafe {
            ffi::BCryptGenRandom(
                ptr::null_mut(),
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                ffi::BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if st < 0 {
            return Err(CryptoError(st as u32));
        }
    }
    Ok(())
}

/// Un `u64` aleatorio criptograficamente seguro.
pub fn random_u64() -> Result<u64, CryptoError> {
    let mut b = [0u8; 8];
    random_bytes(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

/// Algoritmos de resumen disponibles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HashAlg {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
    /// Solo para comprobar sumas publicadas (vectores de conformidad); no es seguro.
    Md5,
}

impl HashAlg {
    /// Longitud del resumen en bytes.
    pub const fn output_len(self) -> usize {
        match self {
            HashAlg::Sha1 => 20,
            HashAlg::Sha256 => 32,
            HashAlg::Sha384 => 48,
            HashAlg::Sha512 => 64,
            HashAlg::Md5 => 16,
        }
    }

    fn cng_name(self) -> &'static str {
        match self {
            HashAlg::Sha1 => "SHA1",
            HashAlg::Sha256 => "SHA256",
            HashAlg::Sha384 => "SHA384",
            HashAlg::Sha512 => "SHA512",
            HashAlg::Md5 => "MD5",
        }
    }

    fn index(self) -> usize {
        match self {
            HashAlg::Sha1 => 0,
            HashAlg::Sha256 => 1,
            HashAlg::Sha384 => 2,
            HashAlg::Sha512 => 3,
            HashAlg::Md5 => 4,
        }
    }
}

/// Manejadores de proveedor abiertos una sola vez por proceso (CNG permite usarlos
/// desde varios hilos para crear objetos de resumen). Se guardan como direccion.
static PROVIDERS: [OnceLock<Result<usize, CryptoError>>; 5] = [
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
];

fn provider(alg: HashAlg) -> Result<ffi::BcryptHandle, CryptoError> {
    let r = PROVIDERS[alg.index()].get_or_init(|| {
        let name: Vec<u16> = alg.cng_name().encode_utf16().chain(Some(0)).collect();
        let mut h: ffi::BcryptHandle = ptr::null_mut();
        // SAFETY: `name` es una cadena UTF-16 terminada en cero que vive durante la llamada
        // y `h` es una salida valida. El proveedor no se cierra nunca (vive todo el proceso).
        let st = unsafe { ffi::BCryptOpenAlgorithmProvider(&mut h, name.as_ptr(), ptr::null(), 0) };
        if st < 0 || h.is_null() {
            Err(CryptoError(st as u32))
        } else {
            Ok(h as usize)
        }
    });
    match r {
        Ok(h) => Ok(*h as ffi::BcryptHandle),
        Err(e) => Err(*e),
    }
}

/// Resumen incremental.
pub struct Hasher {
    handle: ffi::BcryptHandle,
    alg: HashAlg,
    error: Option<CryptoError>,
}

// SAFETY: un objeto de resumen CNG no esta ligado a un hilo; `Hasher` exige `&mut` para usarlo.
unsafe impl Send for Hasher {}

impl Hasher {
    pub fn new(alg: HashAlg) -> Result<Hasher, CryptoError> {
        let prov = provider(alg)?;
        let mut h: ffi::BcryptHandle = ptr::null_mut();
        // SAFETY: `prov` es un proveedor abierto; con objeto nulo y longitud 0 CNG reserva
        // la memoria del objeto de resumen (Windows 7 o posterior).
        let st =
            unsafe { ffi::BCryptCreateHash(prov, &mut h, ptr::null_mut(), 0, ptr::null(), 0, 0) };
        if st < 0 || h.is_null() {
            return Err(CryptoError(st as u32));
        }
        Ok(Hasher {
            handle: h,
            alg,
            error: None,
        })
    }

    pub fn algorithm(&self) -> HashAlg {
        self.alg
    }

    /// Anade datos. Un fallo del sistema se guarda y lo devuelve `finish`.
    pub fn update(&mut self, data: &[u8]) {
        if self.error.is_some() {
            return;
        }
        for chunk in data.chunks(MAX_CHUNK) {
            // SAFETY: `handle` es un resumen vivo; el puntero y la longitud son de `chunk`.
            let st =
                unsafe { ffi::BCryptHashData(self.handle, chunk.as_ptr(), chunk.len() as u32, 0) };
            if st < 0 {
                self.error = Some(CryptoError(st as u32));
                return;
            }
        }
    }

    pub fn finish(self) -> Result<Vec<u8>, CryptoError> {
        if let Some(e) = self.error {
            return Err(e);
        }
        let mut out = vec![0u8; self.alg.output_len()];
        // SAFETY: `out` tiene exactamente la longitud del resumen del algoritmo.
        let st =
            unsafe { ffi::BCryptFinishHash(self.handle, out.as_mut_ptr(), out.len() as u32, 0) };
        if st < 0 {
            return Err(CryptoError(st as u32));
        }
        Ok(out)
    }
}

impl Drop for Hasher {
    fn drop(&mut self) {
        // SAFETY: `handle` se creo con BCryptCreateHash y se destruye una sola vez.
        unsafe {
            ffi::BCryptDestroyHash(self.handle);
        }
    }
}

/// Resumen de `data` en una sola llamada.
pub fn hash(alg: HashAlg, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let mut h = Hasher::new(alg)?;
    h.update(data);
    h.finish()
}

/// SHA-256 de `data`.
pub fn sha256(data: &[u8]) -> Result<[u8; 32], CryptoError> {
    let v = hash(HashAlg::Sha256, data)?;
    let mut out = [0u8; 32];
    out.copy_from_slice(&v);
    Ok(out)
}

/// Tamano maximo aceptado por DPAPI en esta API (los blobs usan longitudes de 32 bits).
const MAX_DPAPI: usize = u32::MAX as usize / 2;

fn blob(data: &[u8]) -> ffi::DataBlob {
    ffi::DataBlob {
        cb_data: data.len() as u32,
        pb_data: data.as_ptr() as *mut u8,
    }
}

/// Copia y libera un blob devuelto por DPAPI.
fn take_blob(b: ffi::DataBlob) -> Vec<u8> {
    let out = if b.pb_data.is_null() {
        Vec::new()
    } else {
        // SAFETY: DPAPI devuelve `cb_data` bytes validos en `pb_data`.
        unsafe { std::slice::from_raw_parts(b.pb_data, b.cb_data as usize) }.to_vec()
    };
    if !b.pb_data.is_null() {
        // SAFETY: la memoria la reservo DPAPI con LocalAlloc y se libera una vez.
        unsafe {
            ffi::LocalFree(b.pb_data as *mut c_void);
        }
    }
    out
}

/// Cifra `plain` con DPAPI para el usuario actual. `entropy` es un secreto adicional
/// que hara falta para descifrar (puede estar vacio).
pub fn protect(plain: &[u8], entropy: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if plain.len() > MAX_DPAPI || entropy.len() > MAX_DPAPI {
        return Err(CryptoError(0x8007_0057)); // E_INVALIDARG
    }
    let input = blob(plain);
    let ent = blob(entropy);
    let mut out = ffi::DataBlob {
        cb_data: 0,
        pb_data: ptr::null_mut(),
    };
    // SAFETY: los blobs de entrada apuntan a slices vivos durante la llamada, DPAPI no los
    // modifica; la salida la reserva DPAPI y se libera en `take_blob`.
    let ok = unsafe {
        ffi::CryptProtectData(
            &input,
            ptr::null(),
            if entropy.is_empty() {
                ptr::null()
            } else {
                &ent
            },
            ptr::null_mut(),
            ptr::null_mut(),
            ffi::CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        // SAFETY: sin requisitos.
        return Err(CryptoError(unsafe { ffi::GetLastError() }));
    }
    Ok(take_blob(out))
}

/// Descifra un blob de [`protect`]. Falla si el blob se ha alterado, si la entropia no
/// coincide o si pertenece a otro usuario.
pub fn unprotect(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if data.len() > MAX_DPAPI || entropy.len() > MAX_DPAPI {
        return Err(CryptoError(0x8007_0057));
    }
    let input = blob(data);
    let ent = blob(entropy);
    let mut out = ffi::DataBlob {
        cb_data: 0,
        pb_data: ptr::null_mut(),
    };
    // SAFETY: igual que en `protect`; no se pide la descripcion.
    let ok = unsafe {
        ffi::CryptUnprotectData(
            &input,
            ptr::null_mut(),
            if entropy.is_empty() {
                ptr::null()
            } else {
                &ent
            },
            ptr::null_mut(),
            ptr::null_mut(),
            ffi::CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        // SAFETY: sin requisitos.
        return Err(CryptoError(unsafe { ffi::GetLastError() }));
    }
    Ok(take_blob(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn vectores_conocidos() {
        assert_eq!(
            hex(&hash(HashAlg::Sha1, b"abc").unwrap()),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex(&sha256(b"abc").unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(b"").unwrap()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&hash(HashAlg::Sha384, b"abc").unwrap()),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed\
             8086072ba1e7cc2358baeca134c825a7"
        );
        assert_eq!(
            hex(&hash(HashAlg::Sha512, b"abc").unwrap()),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
    }

    #[test]
    fn incremental_igual_que_directo() {
        let data: Vec<u8> = (0..10_000u32).map(|i| (i * 7) as u8).collect();
        let mut h = Hasher::new(HashAlg::Sha256).unwrap();
        for c in data.chunks(333) {
            h.update(c);
        }
        assert_eq!(h.finish().unwrap(), hash(HashAlg::Sha256, &data).unwrap());
    }

    #[test]
    fn aleatoriedad() {
        let mut a = [0u8; 64];
        let mut b = [0u8; 64];
        random_bytes(&mut a).unwrap();
        random_bytes(&mut b).unwrap();
        assert_ne!(a, b);
        assert_ne!(random_u64().unwrap(), random_u64().unwrap());
        random_bytes(&mut []).unwrap();
    }

    #[test]
    fn dpapi_ida_y_vuelta() {
        let secreto = b"cookie=valor; otra=cosa";
        let c = protect(secreto, b"perfil").unwrap();
        assert_ne!(&c[..], &secreto[..]);
        assert_eq!(unprotect(&c, b"perfil").unwrap(), secreto);
        // Entropia distinta: rechazo.
        assert!(unprotect(&c, b"otro").is_err());
        // Blob alterado: rechazo.
        let mut t = c.clone();
        let n = t.len();
        t[n - 5] ^= 0x40;
        assert!(unprotect(&t, b"perfil").is_err());
        assert!(unprotect(&c[..c.len() / 2], b"perfil").is_err());
        // Vacio.
        let v = protect(b"", b"").unwrap();
        assert_eq!(unprotect(&v, b"").unwrap(), b"");
    }
}
