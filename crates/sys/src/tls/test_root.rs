//! Solo con `pruebas`: un motor de cadena de Windows que confia en la raiz de prueba que se le de,
//! sin tocar los almacenes del sistema. Asi las pruebas ven lo que hace Windows con la revocacion,
//! que con una raiz que no es de confianza no se comprueba.

use std::ffi::c_void;
use std::ptr;
use std::sync::Mutex;

use super::ffi;

static ROOT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Desde ahora la validacion confia solo en el certificado `der`. Vacio: como siempre.
pub fn set_test_root(der: &[u8]) {
    *ROOT.lock().unwrap() = der.to_vec();
}

/// Plazo de la consulta de revocacion con raiz de prueba: ninguna prueba depende de la carga.
pub(super) const TEST_TIMEOUT_MS: u32 = 60_000;

#[repr(C)]
struct EngineConfig {
    cb_size: u32,
    restricted_root: *mut c_void,
    restricted_trust: *mut c_void,
    restricted_other: *mut c_void,
    additional_count: u32,
    additional: *mut *mut c_void,
    flags: u32,
    url_retrieval_timeout: u32,
    maximum_cached_certificates: u32,
    cycle_detection_modulus: u32,
    exclusive_root: *mut c_void,
    exclusive_trusted_people: *mut c_void,
    exclusive_flags: u32,
}

#[link(name = "crypt32")]
unsafe extern "system" {
    fn CertCreateCertificateChainEngine(config: *const EngineConfig, engine: *mut *mut c_void) -> i32;
    fn CertFreeCertificateChainEngine(engine: *mut c_void);
}

/// Motor de cadena con la raiz de prueba; se libera al soltarse.
pub(super) struct Engine(pub *mut c_void);

impl Engine {
    /// `None` si no hay raiz de prueba.
    pub(super) fn new() -> Option<Engine> {
        let der = ROOT.lock().unwrap().clone();
        if der.is_empty() {
            return None;
        }
        // SAFETY: almacen en memoria sin parametros.
        let store = unsafe { ffi::CertOpenStore(ffi::CERT_STORE_PROV_MEMORY, 0, 0, 0, ptr::null()) };
        assert!(!store.is_null(), "almacen");
        // SAFETY: `der` vive durante la llamada (CryptoAPI copia los bytes); no se pide el contexto.
        let added = unsafe {
            ffi::CertAddEncodedCertificateToStore(store, ffi::X509_ASN_ENCODING, der.as_ptr(), der.len() as u32, ffi::CERT_STORE_ADD_ALWAYS, ptr::null_mut())
        };
        assert!(added != 0, "raiz de prueba");
        let config = EngineConfig {
            cb_size: size_of::<EngineConfig>() as u32,
            restricted_root: ptr::null_mut(),
            restricted_trust: ptr::null_mut(),
            restricted_other: ptr::null_mut(),
            additional_count: 0,
            additional: ptr::null_mut(),
            flags: 0,
            url_retrieval_timeout: 0,
            maximum_cached_certificates: 0,
            cycle_detection_modulus: 0,
            exclusive_root: store,
            exclusive_trusted_people: ptr::null_mut(),
            exclusive_flags: 0,
        };
        let mut engine: *mut c_void = ptr::null_mut();
        // SAFETY: `config` tiene su tamano y el almacen esta abierto durante la llamada; el motor
        // guarda su propia referencia, asi que el almacen se cierra despues.
        let created = unsafe { CertCreateCertificateChainEngine(&config, &mut engine) };
        // SAFETY: almacen abierto arriba; se cierra una vez.
        unsafe { ffi::CertCloseStore(store, 0) };
        assert!(created != 0, "motor de cadena");
        Some(Engine(engine))
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: motor creado por CertCreateCertificateChainEngine; se libera una vez.
        unsafe { CertFreeCertificateChainEngine(self.0) };
    }
}
