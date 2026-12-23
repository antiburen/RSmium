//! Cliente TLS 1.2/1.3 sobre Schannel (SSPI).
//!
//! La validacion de la cadena y del nombre del servidor se hace siempre, de forma
//! manual tras el apreton de manos y antes de entregar cualquier dato de aplicacion.
//! No existe ninguna opcion para desactivarla.
//!
//! La revocacion se comprueba con un tiempo maximo acumulado corto: si no hay
//! respuesta (OCSP/CRL inalcanzables) la conexion sigue y `revocation_checked`
//! queda en `false`; un certificado revocado es siempre un error.

mod ffi;
#[cfg(feature = "pruebas")]
mod test_root;
#[cfg(feature = "pruebas")]
pub use test_root::set_test_root;

use std::ffi::c_void;
use std::fmt;
use std::io::{self, Read, Write};
use std::ptr;
use std::sync::{Arc, Mutex};

use ffi::{SecBuffer, SecBufferDesc, SecHandle};

/// Tamano maximo de los datos acumulados durante un apreton de manos.
const MAX_HANDSHAKE_BUFFER: usize = 256 * 1024;
/// Rondas maximas de InitializeSecurityContext en un apreton de manos.
const MAX_HANDSHAKE_ROUNDS: u32 = 256;
/// Margen sobre el registro maximo (TLS 1.2 permite 2^14 + 2048 de texto cifrado).
const RECORD_SLACK: usize = 2048 + 1024;
/// Lectura maxima de una vez desde el flujo subyacente.
const READ_CHUNK: usize = 32 * 1024;
/// Tiempo maximo acumulado para descargar OCSP/CRL/intermedios al validar.
const REVOCATION_TIMEOUT_MS: u32 = 2500;
/// Opciones con las que se construye la cadena de una conexion.
const CHAIN_FLAGS: u32 = ffi::CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT | ffi::CERT_CHAIN_REVOCATION_ACCUMULATIVE_TIMEOUT | ffi::CERT_CHAIN_CACHE_END_CERT;
/// Las de [`prepare_verifier`]: nada de raices de Windows Update ni de emisores por AIA, la
/// revocacion solo con lo que ya hay en el equipo, y sin guardar el certificado en la cache del motor
/// de cadenas. Sin `CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL`: con ella no se prepara la descarga de URL,
/// que es lo que cuesta; el certificado no lleva ninguna.
const PREPARE_FLAGS: u32 = ffi::CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
    | ffi::CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY
    | ffi::CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE
    | ffi::CERT_CHAIN_DISABLE_AIA;
/// Certificado de juguete para [`prepare_verifier`]: lo firma un emisor que no existe (las claves se
/// tiraron al generarlo), asi que ninguna validacion puede aceptarlo. Sin AIA ni CRL.
const PREPARE_CERT: &[u8] = include_bytes!("tls/calentar.bin");
const PREPARE_NAME: &str = "calentar.invalid";
/// Longitud maxima del nombre del servidor.
const MAX_SERVER_NAME: usize = 255;
/// Longitud maxima de un nombre leido de un certificado (en caracteres UTF-16).
const MAX_CERT_NAME: u32 = 64 * 1024;

const ISC_FLAGS: u32 = ffi::ISC_REQ_SEQUENCE_DETECT
    | ffi::ISC_REQ_REPLAY_DETECT
    | ffi::ISC_REQ_CONFIDENTIALITY
    | ffi::ISC_REQ_ALLOCATE_MEMORY
    | ffi::ISC_REQ_EXTENDED_ERROR
    | ffi::ISC_REQ_STREAM
    | 0x0000_0080; // ISC_REQ_USE_SUPPLIED_CREDS: nunca enviar certificados de cliente por cuenta propia

/// Version de TLS negociada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsVersion {
    Tls12,
    Tls13,
    /// Mascara `SP_PROT_*` no reconocida.
    Other(u32),
}

impl fmt::Display for TlsVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TlsVersion::Tls12 => f.write_str("TLS 1.2"),
            TlsVersion::Tls13 => f.write_str("TLS 1.3"),
            TlsVersion::Other(v) => write!(f, "TLS (0x{v:X})"),
        }
    }
}

/// Datos de un certificado, para mostrarlos en la interfaz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateInfo {
    /// Nombre X.500 del sujeto (`CN=..., O=..., C=..`).
    pub subject: String,
    pub issuer: String,
    /// Inicio de validez, segundos Unix.
    pub not_before: i64,
    /// Fin de validez, segundos Unix.
    pub not_after: i64,
    /// Numero de serie en hexadecimal (orden de red, mayusculas).
    pub serial_hex: String,
    /// Huella SHA-256 del DER.
    pub sha256: [u8; 32],
    /// Nombres DNS del certificado (SAN, o el CN si no hay SAN).
    pub dns_names: Vec<String>,
    pub der: Vec<u8>,
}

/// Informacion de seguridad de una conexion establecida.
#[derive(Debug, Clone)]
pub struct ConnectionInfo {
    pub version: TlsVersion,
    /// Nombre IANA de la suite, p. ej. `TLS_AES_128_GCM_SHA256`.
    pub cipher_suite: String,
    /// Protocolo ALPN elegido por el servidor.
    pub alpn: Option<Vec<u8>>,
    /// Cadena validada, la hoja primero.
    pub chain: Vec<CertificateInfo>,
    /// `false` si no se pudo confirmar la revocacion (sin respuesta del servidor OCSP/CRL).
    pub revocation_checked: bool,
}

/// Error de TLS. Los de certificado llevan los datos de la hoja cuando se conocen.
#[derive(Debug)]
pub enum TlsError {
    Expired(Option<Box<CertificateInfo>>),
    NameMismatch(Option<Box<CertificateInfo>>),
    UntrustedRoot(Option<Box<CertificateInfo>>),
    Revoked(Option<Box<CertificateInfo>>),
    InvalidCertificate {
        code: u32,
        cert: Option<Box<CertificateInfo>>,
    },
    /// Fallo de Schannel (SECURITY_STATUS).
    Handshake(u32),
    Io(io::Error),
    Protocol(&'static str),
}

impl TlsError {
    /// Certificado de la hoja asociado al error, si lo hay.
    pub fn certificate(&self) -> Option<&CertificateInfo> {
        match self {
            TlsError::Expired(c)
            | TlsError::NameMismatch(c)
            | TlsError::UntrustedRoot(c)
            | TlsError::Revoked(c)
            | TlsError::InvalidCertificate { cert: c, .. } => c.as_deref(),
            _ => None,
        }
    }

    /// `true` si el error es de validacion del certificado.
    pub fn is_certificate_error(&self) -> bool {
        matches!(
            self,
            TlsError::Expired(_) | TlsError::NameMismatch(_) | TlsError::UntrustedRoot(_) | TlsError::Revoked(_) | TlsError::InvalidCertificate { .. }
        )
    }
}

impl fmt::Display for TlsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TlsError::Expired(_) => f.write_str("certificado caducado o aun no valido"),
            TlsError::NameMismatch(_) => f.write_str("el certificado no corresponde al nombre del servidor"),
            TlsError::UntrustedRoot(_) => f.write_str("certificado emitido por una raiz no fiable"),
            TlsError::Revoked(_) => f.write_str("certificado revocado"),
            TlsError::InvalidCertificate { code, .. } => {
                write!(f, "certificado no valido (0x{code:08X})")
            }
            TlsError::Handshake(c) => write!(f, "fallo del apreton de manos TLS (0x{c:08X})"),
            TlsError::Io(e) => write!(f, "error de E/S en TLS: {e}"),
            TlsError::Protocol(m) => write!(f, "error de protocolo TLS: {m}"),
        }
    }
}

impl std::error::Error for TlsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TlsError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for TlsError {
    fn from(e: io::Error) -> Self {
        TlsError::Io(e)
    }
}

impl From<TlsError> for io::Error {
    fn from(e: TlsError) -> Self {
        match e {
            TlsError::Io(e) => e,
            other => io::Error::other(other),
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

// ---------------------------------------------------------------------------
// Manejadores con liberacion automatica.

/// Credenciales de Schannel compartidas por el proceso: compartirlas permite que
/// Schannel reanude sesiones TLS entre conexiones al mismo servidor.
struct Credentials(SecHandle);

impl Drop for Credentials {
    fn drop(&mut self) {
        // SAFETY: el manejador se obtuvo de AcquireCredentialsHandleW y se libera una vez.
        unsafe {
            ffi::FreeCredentialsHandle(&mut self.0);
        }
    }
}

fn acquire_credentials() -> Result<Credentials, TlsError> {
    let enabled = ffi::SP_PROT_TLS1_2_CLIENT | ffi::SP_PROT_TLS1_2_SERVER | ffi::SP_PROT_TLS1_3_CLIENT | ffi::SP_PROT_TLS1_3_SERVER;
    let mut params = ffi::TLS_PARAMETERS {
        cAlpnIds: 0,
        rgstrAlpnIds: ptr::null_mut(),
        grbitDisabledProtocols: !enabled,
        cDisabledCrypto: 0,
        pDisabledCrypto: ptr::null_mut(),
        dwFlags: 0,
    };
    let mut creds = ffi::SCH_CREDENTIALS {
        dwVersion: ffi::SCH_CREDENTIALS_VERSION,
        dwCredFormat: 0,
        cCreds: 0,
        paCred: ptr::null_mut(),
        hRootStore: ptr::null_mut(),
        cMappers: 0,
        aphMappers: ptr::null_mut(),
        dwSessionLifespan: 0,
        // Con validacion manual Schannel no comprueba nada: el indicador de revocacion solo hace que pida la
        // respuesta OCSP grapada, que queda en el certificado y con la que la cadena no pregunta fuera.
        dwFlags: ffi::SCH_CRED_MANUAL_CRED_VALIDATION
            | ffi::SCH_CRED_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
            | ffi::SCH_CRED_NO_DEFAULT_CREDS
            | ffi::SCH_USE_STRONG_CRYPTO,
        cTlsParameters: 1,
        pTlsParameters: &mut params,
    };
    let package = wide("Microsoft Unified Security Protocol Provider");
    let mut handle = SecHandle::default();
    let mut expiry = 0i64;
    // SAFETY: todas las estructuras viven en esta pila durante la llamada; Schannel copia
    // lo que necesita. `handle` y `expiry` son salidas validas.
    let st = unsafe {
        ffi::AcquireCredentialsHandleW(
            ptr::null(),
            package.as_ptr(),
            ffi::SECPKG_CRED_OUTBOUND,
            ptr::null_mut(),
            &mut creds as *mut _ as *mut c_void,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut handle,
            &mut expiry,
        )
    };
    if st != ffi::SEC_E_OK {
        return Err(TlsError::Handshake(st as u32));
    }
    Ok(Credentials(handle))
}

fn shared_credentials() -> Result<Arc<Credentials>, TlsError> {
    static SHARED: Mutex<Option<Arc<Credentials>>> = Mutex::new(None);
    let mut g = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = g.as_ref() {
        return Ok(c.clone());
    }
    let c = Arc::new(acquire_credentials()?);
    *g = Some(c.clone());
    Ok(c)
}

struct Context(SecHandle);

impl Drop for Context {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: contexto creado por InitializeSecurityContextW; se borra una vez.
            unsafe {
                ffi::DeleteSecurityContext(&mut self.0);
            }
        }
    }
}

struct CertGuard(*const ffi::CERT_CONTEXT);

impl Drop for CertGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: contexto de certificado propiedad de esta guarda.
            unsafe {
                ffi::CertFreeCertificateContext(self.0);
            }
        }
    }
}

struct ChainGuard(*const ffi::CERT_CHAIN_CONTEXT);

impl Drop for ChainGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: cadena devuelta por CertGetCertificateChain; se libera una vez.
            unsafe {
                ffi::CertFreeCertificateChain(self.0);
            }
        }
    }
}

/// Copia y libera un buffer de salida reservado por SSPI.
fn take_output(b: &mut SecBuffer) -> Vec<u8> {
    let out = if b.pvBuffer.is_null() || b.cbBuffer == 0 {
        Vec::new()
    } else {
        // SAFETY: SSPI reservo `cbBuffer` bytes en `pvBuffer` (ISC_REQ_ALLOCATE_MEMORY).
        unsafe { std::slice::from_raw_parts(b.pvBuffer as *const u8, b.cbBuffer as usize) }.to_vec()
    };
    if !b.pvBuffer.is_null() {
        // SAFETY: memoria reservada por SSPI; se libera una vez y se anula el puntero.
        unsafe {
            ffi::FreeContextBuffer(b.pvBuffer);
        }
        b.pvBuffer = ptr::null_mut();
        b.cbBuffer = 0;
    }
    out
}

fn empty_buffer(kind: u32) -> SecBuffer {
    SecBuffer { cbBuffer: 0, BufferType: kind, pvBuffer: ptr::null_mut() }
}

fn desc(bufs: &mut [SecBuffer]) -> SecBufferDesc {
    SecBufferDesc { ulVersion: ffi::SECBUFFER_VERSION, cBuffers: bufs.len() as u32, pBuffers: bufs.as_mut_ptr() }
}

/// Codifica la lista ALPN en el formato SEC_APPLICATION_PROTOCOLS.
fn alpn_buffer(alpn: &[&[u8]]) -> Result<Vec<u8>, TlsError> {
    if alpn.is_empty() {
        return Ok(Vec::new());
    }
    let mut list = Vec::new();
    for p in alpn {
        if p.is_empty() || p.len() > 255 {
            return Err(TlsError::Protocol("identificador ALPN no valido"));
        }
        list.push(p.len() as u8);
        list.extend_from_slice(p);
    }
    if list.len() > 0x1000 {
        return Err(TlsError::Protocol("lista ALPN demasiado larga"));
    }
    let mut out = Vec::with_capacity(list.len() + 10);
    out.extend_from_slice(&((list.len() + 6) as u32).to_ne_bytes());
    out.extend_from_slice(&ffi::SEC_APPLICATION_PROTOCOL_NEGOTIATION_EXT_ALPN.to_ne_bytes());
    out.extend_from_slice(&(list.len() as u16).to_ne_bytes());
    out.extend_from_slice(&list);
    Ok(out)
}

fn filetime_to_unix(ft: ffi::FILETIME) -> i64 {
    let t = ((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64) as i64;
    t / 10_000_000 - 11_644_473_600
}

fn hex_upper(b: impl Iterator<Item = u8>) -> String {
    const H: &[u8; 16] = b"0123456789ABCDEF";
    let mut s = String::new();
    for x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 15) as usize] as char);
    }
    s
}

/// `CertGetNameStringW` con un tamano acotado. Devuelve la cadena UTF-16 sin el cero final
/// (puede contener ceros intermedios si es una multicadena).
fn cert_name(cert: *const ffi::CERT_CONTEXT, kind: u32, flags: u32, para: *const c_void) -> Vec<u16> {
    // SAFETY: `cert` es un contexto vivo; con buffer nulo solo se consulta el tamano.
    let n = unsafe { ffi::CertGetNameStringW(cert, kind, flags, para, ptr::null_mut(), 0) };
    if n <= 1 || n > MAX_CERT_NAME {
        return Vec::new();
    }
    let mut buf = vec![0u16; n as usize];
    // SAFETY: `buf` tiene `n` caracteres, el tamano que pidio la llamada anterior.
    let m = unsafe { ffi::CertGetNameStringW(cert, kind, flags, para, buf.as_mut_ptr(), n) };
    let m = (m as usize).min(buf.len());
    buf.truncate(m);
    while buf.last() == Some(&0) {
        buf.pop();
    }
    buf
}

fn certificate_info(cert: *const ffi::CERT_CONTEXT) -> Option<CertificateInfo> {
    if cert.is_null() {
        return None;
    }
    // SAFETY: `cert` es un contexto de certificado vivo durante esta funcion.
    let c = unsafe { &*cert };
    if c.pbCertEncoded.is_null() || c.pCertInfo.is_null() {
        return None;
    }
    // SAFETY: CryptoAPI garantiza `cbCertEncoded` bytes en `pbCertEncoded`.
    let der = unsafe { std::slice::from_raw_parts(c.pbCertEncoded, c.cbCertEncoded as usize) }.to_vec();
    // SAFETY: `pCertInfo` apunta a la informacion decodificada del mismo contexto.
    let info = unsafe { &*c.pCertInfo };
    let serial = if info.SerialNumber.pbData.is_null() {
        Vec::new()
    } else {
        // SAFETY: el blob del numero de serie es valido mientras viva el contexto.
        unsafe { std::slice::from_raw_parts(info.SerialNumber.pbData, info.SerialNumber.cbData as usize) }.to_vec()
    };
    let x500: u32 = ffi::CERT_X500_NAME_STR;
    let para = &x500 as *const u32 as *const c_void;
    let subject = String::from_utf16_lossy(&cert_name(cert, ffi::CERT_NAME_RDN_TYPE, 0, para));
    let issuer = String::from_utf16_lossy(&cert_name(cert, ffi::CERT_NAME_RDN_TYPE, ffi::CERT_NAME_ISSUER_FLAG, para));
    let dns_raw = cert_name(cert, ffi::CERT_NAME_DNS_TYPE, ffi::CERT_NAME_SEARCH_ALL_NAMES_FLAG, ptr::null());
    let dns_names = dns_raw.split(|&u| u == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).take(1000).collect();
    let sha256 = crate::crypto::sha256(&der).unwrap_or([0; 32]);
    Some(CertificateInfo {
        subject,
        issuer,
        not_before: filetime_to_unix(info.NotBefore),
        not_after: filetime_to_unix(info.NotAfter),
        serial_hex: hex_upper(serial.iter().rev().copied()),
        sha256,
        dns_names,
        der,
    })
}

fn last_error() -> u32 {
    // SAFETY: sin requisitos.
    unsafe { ffi::GetLastError() }
}

/// Valida el certificado remoto del contexto contra el nombre `server_name`.
/// Devuelve la cadena (hoja primero) y si la revocacion quedo comprobada.
fn validate(ctx: &mut SecHandle, server_name: &str) -> Result<(Vec<CertificateInfo>, bool), TlsError> {
    let mut raw: *const ffi::CERT_CONTEXT = ptr::null();
    // SAFETY: `ctx` es un contexto completo; la salida es un puntero a CERT_CONTEXT que
    // pasa a ser nuestro y se libera con la guarda.
    let st = unsafe { ffi::QueryContextAttributesW(ctx, ffi::SECPKG_ATTR_REMOTE_CERT_CONTEXT, &mut raw as *mut _ as *mut c_void) };
    if st != ffi::SEC_E_OK || raw.is_null() {
        return Err(TlsError::Protocol("el servidor no presento certificado"));
    }
    let cert = CertGuard(raw);
    validate_cert(&cert, server_name, CHAIN_FLAGS)
}

/// Almacen de certificados en memoria; se cierra al soltarse.
struct StoreGuard(*mut c_void);

impl Drop for StoreGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: almacen abierto con CertOpenStore; se cierra una vez. Los contextos que
            // siguen vivos mantienen el almacen hasta liberarse.
            unsafe {
                ffi::CertCloseStore(self.0, 0);
            }
        }
    }
}

/// Mayor numero de certificados que acepta [`verify_chain`].
pub const MAX_CHAIN: usize = 16;
/// Mayor tamano de un certificado para [`verify_chain`].
pub const MAX_CERT_DER: usize = 64 * 1024;

/// Valida con la cadena de certificados de Windows una cadena DER recibida por otro cliente TLS (la
/// hoja primero, los demas como intermedios posibles), con las mismas reglas que [`TlsStream`]:
/// uso `serverAuth`, nombre `server_name`, revocacion con fallo suave. Devuelve la cadena construida
/// (hoja primero) y si la revocacion quedo comprobada.
pub fn verify_chain(server_name: &str, chain: &[Vec<u8>]) -> Result<(Vec<CertificateInfo>, bool), TlsError> {
    check_chain(server_name, chain, CHAIN_FLAGS)
}

/// La primera cadena que construye un proceso paga la preparacion de CryptoAPI (con el equipo
/// cargado, cientos de milisegundos de espera), sea del sitio que sea. Llamada al arrancar desde un
/// hilo de fondo, no la paga la primera conexion. Construye una que no puede ser de confianza, sin
/// nada que pedir a la red, y descarta el resultado: las validaciones de despues no cambian.
pub fn prepare_verifier() {
    let _ = check_chain(PREPARE_NAME, &[PREPARE_CERT.to_vec()], PREPARE_FLAGS);
}

fn check_chain(server_name: &str, chain: &[Vec<u8>], flags: u32) -> Result<(Vec<CertificateInfo>, bool), TlsError> {
    if chain.is_empty() || chain.len() > MAX_CHAIN || chain.iter().any(|c| c.is_empty() || c.len() > MAX_CERT_DER) {
        return Err(TlsError::Protocol("cadena de certificados no valida"));
    }
    if server_name.is_empty() || server_name.len() > MAX_SERVER_NAME || server_name.contains('\0') {
        return Err(TlsError::Protocol("nombre de servidor no valido"));
    }
    // SAFETY: almacen en memoria sin parametros; se cierra con la guarda.
    let store = StoreGuard(unsafe { ffi::CertOpenStore(ffi::CERT_STORE_PROV_MEMORY, 0, 0, 0, ptr::null()) });
    if store.0.is_null() {
        return Err(TlsError::InvalidCertificate { code: last_error(), cert: None });
    }
    let mut leaf: *const ffi::CERT_CONTEXT = ptr::null();
    for (i, der) in chain.iter().enumerate() {
        let out: *mut *const ffi::CERT_CONTEXT = if i == 0 { &mut leaf } else { ptr::null_mut() };
        // SAFETY: `der` vive durante la llamada (CryptoAPI copia los bytes); la salida, solo para la
        // hoja, es un contexto que pasa a ser nuestro y se libera con la guarda.
        let ok = unsafe {
            ffi::CertAddEncodedCertificateToStore(
                store.0,
                ffi::X509_ASN_ENCODING | ffi::PKCS_7_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
                ffi::CERT_STORE_ADD_ALWAYS,
                out,
            )
        };
        if ok == 0 {
            if !leaf.is_null() {
                drop(CertGuard(leaf));
            }
            return Err(TlsError::InvalidCertificate { code: last_error(), cert: None });
        }
    }
    if leaf.is_null() {
        return Err(TlsError::Protocol("el servidor no presento certificado"));
    }
    let cert = CertGuard(leaf);
    let r = validate_cert(&cert, server_name, flags);
    drop(cert);
    drop(store);
    r
}

/// Construye y comprueba la cadena de `cert` (con los intermedios de su almacen) para `server_name`.
fn validate_cert(cert: &CertGuard, server_name: &str, flags: u32) -> Result<(Vec<CertificateInfo>, bool), TlsError> {
    let leaf = certificate_info(cert.0).map(Box::new);

    let server_auth = b"1.3.6.1.5.5.7.3.1\0";
    let mut usages = [server_auth.as_ptr()];
    // El motor de cadena del sistema (nulo) y su plazo; con `pruebas`, quiza el de la raiz de prueba.
    let (engine, timeout) = (ptr::null_mut(), REVOCATION_TIMEOUT_MS);
    #[cfg(feature = "pruebas")]
    let test_engine = test_root::Engine::new();
    #[cfg(feature = "pruebas")]
    let (engine, timeout) = match &test_engine {
        Some(e) => (e.0, test_root::TEST_TIMEOUT_MS),
        None => (engine, timeout),
    };
    let para = ffi::CERT_CHAIN_PARA {
        cbSize: size_of::<ffi::CERT_CHAIN_PARA>() as u32,
        RequestedUsage: ffi::CERT_USAGE_MATCH {
            dwType: ffi::USAGE_MATCH_TYPE_AND,
            Usage: ffi::CERT_ENHKEY_USAGE { cUsageIdentifier: 1, rgpszUsageIdentifier: usages.as_mut_ptr() },
        },
        RequestedIssuancePolicy: ffi::CERT_USAGE_MATCH {
            dwType: ffi::USAGE_MATCH_TYPE_AND,
            Usage: ffi::CERT_ENHKEY_USAGE { cUsageIdentifier: 0, rgpszUsageIdentifier: ptr::null_mut() },
        },
        dwUrlRetrievalTimeout: timeout,
        fCheckRevocationFreshnessTime: 0,
        dwRevocationFreshnessTime: 0,
        pftCacheResync: ptr::null_mut(),
    };
    let mut chain_ptr: *const ffi::CERT_CHAIN_CONTEXT = ptr::null();
    // SAFETY: `cert` es valido; su almacen contiene los intermedios enviados por el servidor.
    // `para` y `usages` viven durante la llamada. La cadena se libera con la guarda.
    let ok = unsafe { ffi::CertGetCertificateChain(engine, cert.0, ptr::null(), (*cert.0).hCertStore, &para, flags, ptr::null_mut(), &mut chain_ptr) };
    if ok == 0 || chain_ptr.is_null() {
        return Err(TlsError::InvalidCertificate { code: last_error(), cert: leaf });
    }
    let chain = ChainGuard(chain_ptr);

    // Cadena para la interfaz.
    let mut infos = Vec::new();
    // SAFETY: estructura de cadena valida mientras viva la guarda; se respetan los recuentos.
    unsafe {
        let cc = &*chain.0;
        if cc.cChain > 0 && !cc.rgpChain.is_null() {
            let simple = *cc.rgpChain;
            if !simple.is_null() {
                let s = &*simple;
                if !s.rgpElement.is_null() {
                    for i in 0..(s.cElement as usize).min(32) {
                        let el = *s.rgpElement.add(i);
                        if el.is_null() {
                            continue;
                        }
                        if let Some(ci) = certificate_info((*el).pCertContext) {
                            infos.push(ci);
                        }
                    }
                }
            }
        }
    }
    if infos.is_empty()
        && let Some(l) = leaf.as_deref().cloned()
    {
        infos.push(l);
    }

    // SAFETY: lectura de un campo de la cadena viva.
    let status = unsafe { (*chain.0).TrustStatus.dwErrorStatus };
    if status & ffi::CERT_TRUST_IS_REVOKED != 0 {
        return Err(TlsError::Revoked(leaf));
    }
    let rev_unknown = status & (ffi::CERT_TRUST_REVOCATION_STATUS_UNKNOWN | ffi::CERT_TRUST_IS_OFFLINE_REVOCATION) != 0;

    let name = wide(server_name);
    let mut extra = ffi::SSL_EXTRA_CERT_CHAIN_POLICY_PARA {
        cbSize: size_of::<ffi::SSL_EXTRA_CERT_CHAIN_POLICY_PARA>() as u32,
        dwAuthType: ffi::AUTHTYPE_SERVER,
        // Solo se ignora la revocacion cuando no se pudo determinar (fallo suave);
        // la revocacion confirmada ya se rechazo arriba.
        fdwChecks: if rev_unknown { ffi::SECURITY_FLAG_IGNORE_REVOCATION } else { 0 },
        pwszServerName: name.as_ptr(),
    };
    let ppara = ffi::CERT_CHAIN_POLICY_PARA {
        cbSize: size_of::<ffi::CERT_CHAIN_POLICY_PARA>() as u32,
        dwFlags: ffi::CERT_CHAIN_POLICY_IGNORE_ALL_REV_UNKNOWN_FLAGS,
        pvExtraPolicyPara: &mut extra as *mut _ as *mut c_void,
    };
    let mut pstatus = ffi::CERT_CHAIN_POLICY_STATUS {
        cbSize: size_of::<ffi::CERT_CHAIN_POLICY_STATUS>() as u32,
        dwError: 0,
        lChainIndex: 0,
        lElementIndex: 0,
        pvExtraPolicyStatus: ptr::null_mut(),
    };
    // SAFETY: la cadena es valida; los parametros viven en esta pila durante la llamada.
    let ok = unsafe { ffi::CertVerifyCertificateChainPolicy(ffi::CERT_CHAIN_POLICY_SSL, chain.0, &ppara, &mut pstatus) };
    if ok == 0 {
        return Err(TlsError::InvalidCertificate { code: last_error(), cert: leaf });
    }
    let checked = !rev_unknown;
    match pstatus.dwError {
        0 => Ok((infos, checked)),
        ffi::CRYPT_E_NO_REVOCATION_CHECK | ffi::CRYPT_E_REVOCATION_OFFLINE => Ok((infos, false)),
        ffi::CERT_E_EXPIRED => Err(TlsError::Expired(leaf)),
        ffi::CERT_E_CN_NO_MATCH => Err(TlsError::NameMismatch(leaf)),
        ffi::CERT_E_UNTRUSTEDROOT | ffi::CERT_E_CHAINING => Err(TlsError::UntrustedRoot(leaf)),
        ffi::CRYPT_E_REVOKED | ffi::CERT_E_REVOKED => Err(TlsError::Revoked(leaf)),
        code => Err(TlsError::InvalidCertificate { code, cert: leaf }),
    }
}

fn query_version(ctx: &mut SecHandle) -> TlsVersion {
    let mut ci = ffi::SecPkgContext_ConnectionInfo::default();
    // SAFETY: la salida es la estructura documentada para este atributo.
    let st = unsafe { ffi::QueryContextAttributesW(ctx, ffi::SECPKG_ATTR_CONNECTION_INFO, &mut ci as *mut _ as *mut c_void) };
    if st != ffi::SEC_E_OK {
        return TlsVersion::Other(0);
    }
    if ci.dwProtocol & (ffi::SP_PROT_TLS1_3_CLIENT | ffi::SP_PROT_TLS1_3_SERVER) != 0 {
        TlsVersion::Tls13
    } else if ci.dwProtocol & (ffi::SP_PROT_TLS1_2_CLIENT | ffi::SP_PROT_TLS1_2_SERVER) != 0 {
        TlsVersion::Tls12
    } else {
        TlsVersion::Other(ci.dwProtocol)
    }
}

fn query_cipher_suite(ctx: &mut SecHandle) -> String {
    // SAFETY: estructura de enteros y arrays de u16: el patron de ceros es valido.
    let mut ci: ffi::SecPkgContext_CipherInfo = unsafe { std::mem::zeroed() };
    ci.dwVersion = 1;
    // SAFETY: la salida es la estructura documentada para este atributo.
    let st = unsafe { ffi::QueryContextAttributesW(ctx, ffi::SECPKG_ATTR_CIPHER_INFO, &mut ci as *mut _ as *mut c_void) };
    if st != ffi::SEC_E_OK {
        return String::new();
    }
    let n = ci.szCipherSuite.iter().position(|&c| c == 0).unwrap_or(ci.szCipherSuite.len());
    String::from_utf16_lossy(&ci.szCipherSuite[..n])
}

fn query_alpn(ctx: &mut SecHandle) -> Option<Vec<u8>> {
    let mut ap = ffi::SecPkgContext_ApplicationProtocol { ProtoNegoStatus: 0, ProtoNegoExt: 0, ProtocolIdSize: 0, ProtocolId: [0; 255] };
    // SAFETY: la salida es la estructura documentada para este atributo.
    let st = unsafe { ffi::QueryContextAttributesW(ctx, ffi::SECPKG_ATTR_APPLICATION_PROTOCOL, &mut ap as *mut _ as *mut c_void) };
    if st != ffi::SEC_E_OK || ap.ProtoNegoStatus != ffi::SEC_APPLICATION_PROTOCOL_NEGOTIATION_STATUS_SUCCESS || ap.ProtocolIdSize == 0 {
        return None;
    }
    Some(ap.ProtocolId[..ap.ProtocolIdSize as usize].to_vec())
}

// ---------------------------------------------------------------------------

/// Tramos descifrados y bytes sobrantes tras `DecryptMessage`, a partir de los buffers
/// (tipo, desplazamiento en la entrada, tamano, puntero nulo). El primer buffer es el de
/// entrada: Schannel lo deja como `SECBUFFER_DATA` con el registro cifrado cuando no lo
/// reescribe (un `close_notify`, `SEC_I_CONTEXT_EXPIRED`), asi que nunca cuenta como texto
/// claro; lo descifrado va en los siguientes. `None` si un tramo se sale de la entrada.
fn decrypted_parts(bufs: &[(u32, usize, usize, bool)], len: usize) -> Option<(Vec<(usize, usize)>, usize)> {
    let mut data = Vec::new();
    let mut extra = 0usize;
    for &(kind, off, n, null) in bufs.iter().skip(1) {
        if kind == ffi::SECBUFFER_DATA && n > 0 && !null {
            if off > len || n > len - off {
                return None;
            }
            data.push((off, n));
        } else if kind == ffi::SECBUFFER_EXTRA {
            extra = n.min(len);
        }
    }
    Some((data, extra))
}

enum Decrypted {
    Data,
    NeedMore,
    Closed,
    Renegotiate,
}

/// Flujo TLS de cliente sobre cualquier transporte `Read + Write`.
pub struct TlsStream<S> {
    // Orden de campos = orden de liberacion: el contexto antes que las credenciales.
    ctx: Context,
    cred: Arc<Credentials>,
    stream: S,
    /// Nombre del servidor (UTF-16, terminado en cero) para SNI; vacio para IP literales.
    target: Vec<u16>,
    server_name: String,
    sizes: ffi::SecPkgContext_StreamSizes,
    /// Texto cifrado recibido y aun no procesado.
    incoming: Vec<u8>,
    /// Texto claro descifrado pendiente de entregar.
    plain: Vec<u8>,
    plain_pos: usize,
    /// Buffer reutilizable para cifrar.
    wbuf: Vec<u8>,
    eof: bool,
    broken: bool,
    renegotiating: bool,
    info: ConnectionInfo,
}

impl<S: Read + Write> TlsStream<S> {
    /// Establece TLS sobre `stream` contra `server_name` (nombre ASCII o IP literal sin
    /// corchetes), ofreciendo `alpn`. La validacion del certificado es obligatoria.
    pub fn connect(stream: S, server_name: &str, alpn: &[&[u8]]) -> Result<TlsStream<S>, TlsError> {
        if server_name.is_empty() || server_name.len() > MAX_SERVER_NAME || !server_name.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(TlsError::Protocol("nombre de servidor no valido"));
        }
        let is_ip = server_name.parse::<std::net::IpAddr>().is_ok();
        let alpn_buf = alpn_buffer(alpn)?;
        let cred = shared_credentials()?;
        let mut s = TlsStream {
            ctx: Context(SecHandle::default()),
            cred,
            stream,
            target: if is_ip { Vec::new() } else { wide(server_name) },
            server_name: server_name.to_owned(),
            sizes: ffi::SecPkgContext_StreamSizes::default(),
            incoming: Vec::new(),
            plain: Vec::new(),
            plain_pos: 0,
            wbuf: Vec::new(),
            eof: false,
            broken: false,
            renegotiating: false,
            info: ConnectionInfo { version: TlsVersion::Other(0), cipher_suite: String::new(), alpn: None, chain: Vec::new(), revocation_checked: false },
        };
        s.handshake(Some(&alpn_buf))?;

        // SAFETY: contexto completo; la salida es la estructura de tamanos de flujo.
        let st = unsafe { ffi::QueryContextAttributesW(&mut s.ctx.0, ffi::SECPKG_ATTR_STREAM_SIZES, &mut s.sizes as *mut _ as *mut c_void) };
        if st != ffi::SEC_E_OK {
            return Err(TlsError::Handshake(st as u32));
        }
        if s.sizes.cbMaximumMessage == 0 || s.sizes.cbMaximumMessage > 1 << 16 || s.sizes.cbHeader > 1024 || s.sizes.cbTrailer > 1024 {
            return Err(TlsError::Protocol("tamanos de registro inesperados"));
        }

        let (chain, revocation_checked) = validate(&mut s.ctx.0, server_name)?;
        s.info = ConnectionInfo {
            version: query_version(&mut s.ctx.0),
            cipher_suite: query_cipher_suite(&mut s.ctx.0),
            alpn: query_alpn(&mut s.ctx.0),
            chain,
            revocation_checked,
        };
        Ok(s)
    }

    pub fn info(&self) -> &ConnectionInfo {
        &self.info
    }

    pub fn get_ref(&self) -> &S {
        &self.stream
    }

    pub fn get_mut(&mut self) -> &mut S {
        &mut self.stream
    }

    /// Envia `close_notify`. Despues no se puede escribir mas.
    pub fn shutdown(&mut self) -> io::Result<()> {
        if self.broken {
            return Ok(());
        }
        self.broken = true;
        let mut token: u32 = ffi::SCHANNEL_SHUTDOWN;
        let mut b = [SecBuffer { cbBuffer: 4, BufferType: ffi::SECBUFFER_TOKEN, pvBuffer: &mut token as *mut u32 as *mut c_void }];
        let mut d = desc(&mut b);
        // SAFETY: contexto valido y descriptor con un token de 4 bytes vivo durante la llamada.
        let st = unsafe { ffi::ApplyControlToken(&mut self.ctx.0, &mut d) };
        if st != ffi::SEC_E_OK {
            return Err(io::Error::other(TlsError::Handshake(st as u32)));
        }
        let mut out = [empty_buffer(ffi::SECBUFFER_TOKEN)];
        let mut od = desc(&mut out);
        let mut attrs = 0u32;
        // SAFETY: llamada de cierre documentada: sin entrada, salida reservada por SSPI.
        let st = unsafe {
            ffi::InitializeSecurityContextW(
                &self.cred.0 as *const SecHandle as *mut SecHandle,
                &mut self.ctx.0,
                self.target_ptr(),
                ISC_FLAGS,
                0,
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &mut od,
                &mut attrs,
                ptr::null_mut(),
            )
        };
        let token = take_output(&mut out[0]);
        if st != ffi::SEC_E_OK && st != ffi::SEC_I_CONTEXT_EXPIRED {
            return Err(io::Error::other(TlsError::Handshake(st as u32)));
        }
        if !token.is_empty() {
            self.stream.write_all(&token)?;
            self.stream.flush()?;
        }
        Ok(())
    }

    fn target_ptr(&self) -> *const u16 {
        if self.target.is_empty() { ptr::null() } else { self.target.as_ptr() }
    }

    /// Lee del transporte anadiendo a `incoming` sin pasar de `limit`.
    /// Ante error deja `incoming` intacto (reintentable tras un tiempo de espera).
    fn fill_incoming(&mut self, limit: usize) -> io::Result<usize> {
        let old = self.incoming.len();
        if old >= limit {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "mensaje TLS demasiado grande"));
        }
        let want = (limit - old).min(READ_CHUNK);
        self.incoming.resize(old + want, 0);
        loop {
            match self.stream.read(&mut self.incoming[old..]) {
                Ok(n) => {
                    let n = n.min(want);
                    self.incoming.truncate(old + n);
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.incoming.truncate(old);
                    return Err(e);
                }
            }
        }
    }

    /// Bucle de InitializeSecurityContext. `alpn` es `Some` solo en el primer apreton de
    /// manos; en renegociaciones parte de lo que haya en `incoming`.
    fn handshake(&mut self, alpn: Option<&[u8]>) -> Result<(), TlsError> {
        let mut first = alpn.is_some();
        let mut need_read = !first && self.incoming.is_empty();
        let mut rounds = 0;
        loop {
            rounds += 1;
            if rounds > MAX_HANDSHAKE_ROUNDS {
                return Err(TlsError::Protocol("apreton de manos sin fin"));
            }
            if need_read {
                let n = self.fill_incoming(MAX_HANDSHAKE_BUFFER)?;
                if n == 0 {
                    return Err(TlsError::Protocol("conexion cerrada durante el apreton de manos"));
                }
            }

            let mut inb = [empty_buffer(ffi::SECBUFFER_EMPTY), empty_buffer(ffi::SECBUFFER_EMPTY)];
            let mut has_input = false;
            let mut n_in = 0usize;
            if first {
                if let Some(a) = alpn
                    && !a.is_empty()
                {
                    inb[0] = SecBuffer { cbBuffer: a.len() as u32, BufferType: ffi::SECBUFFER_APPLICATION_PROTOCOLS, pvBuffer: a.as_ptr() as *mut c_void };
                    n_in = 1;
                }
            } else {
                inb[0] =
                    SecBuffer { cbBuffer: self.incoming.len() as u32, BufferType: ffi::SECBUFFER_TOKEN, pvBuffer: self.incoming.as_mut_ptr() as *mut c_void };
                has_input = true;
                n_in = 2;
            }
            let mut ind = desc(&mut inb[..n_in]);
            let pinput: *mut SecBufferDesc = if n_in == 0 { ptr::null_mut() } else { &mut ind };
            let mut outb = [empty_buffer(ffi::SECBUFFER_TOKEN), empty_buffer(ffi::SECBUFFER_ALERT), empty_buffer(ffi::SECBUFFER_EMPTY)];
            let mut outd = desc(&mut outb);
            let mut attrs = 0u32;
            let cred = &self.cred.0 as *const SecHandle as *mut SecHandle;
            // SAFETY: credenciales y contexto validos (o contexto nulo en la primera llamada,
            // que entonces lo crea en `self.ctx`); los buffers de entrada apuntan a memoria
            // propia viva durante la llamada; los de salida los reserva SSPI.
            let st = unsafe {
                if first {
                    ffi::InitializeSecurityContextW(
                        cred,
                        ptr::null_mut(),
                        self.target_ptr(),
                        ISC_FLAGS,
                        0,
                        0,
                        pinput,
                        0,
                        &mut self.ctx.0,
                        &mut outd,
                        &mut attrs,
                        ptr::null_mut(),
                    )
                } else {
                    ffi::InitializeSecurityContextW(
                        cred,
                        &mut self.ctx.0,
                        self.target_ptr(),
                        ISC_FLAGS,
                        0,
                        0,
                        pinput,
                        0,
                        ptr::null_mut(),
                        &mut outd,
                        &mut attrs,
                        ptr::null_mut(),
                    )
                }
            };
            first = false;
            let token = take_output(&mut outb[0]);
            let _ = take_output(&mut outb[1]);
            let _ = take_output(&mut outb[2]);

            let ok = st == ffi::SEC_E_OK || st == ffi::SEC_I_CONTINUE_NEEDED || st == ffi::SEC_I_INCOMPLETE_CREDENTIALS;
            if !token.is_empty() {
                if ok {
                    self.stream.write_all(&token)?;
                    self.stream.flush()?;
                } else {
                    // Alerta de error: mejor esfuerzo.
                    let _ = self.stream.write_all(&token);
                }
            }
            let extra = if has_input && inb[1].BufferType == ffi::SECBUFFER_EXTRA { (inb[1].cbBuffer as usize).min(self.incoming.len()) } else { 0 };
            match st {
                ffi::SEC_E_OK => {
                    if has_input {
                        let used = self.incoming.len() - extra;
                        self.incoming.drain(..used);
                    }
                    return Ok(());
                }
                ffi::SEC_I_CONTINUE_NEEDED => {
                    if has_input {
                        let used = self.incoming.len() - extra;
                        self.incoming.drain(..used);
                    }
                    need_read = self.incoming.is_empty();
                }
                ffi::SEC_E_INCOMPLETE_MESSAGE => need_read = true,
                ffi::SEC_I_INCOMPLETE_CREDENTIALS => {
                    // El servidor pide certificado de cliente: se continua sin el.
                    need_read = false;
                }
                e => return Err(TlsError::Handshake(e as u32)),
            }
        }
    }

    /// Procesa la renegociacion (TLS 1.2) o los mensajes posteriores al apreton de manos
    /// (TLS 1.3: tickets, KeyUpdate). Si el certificado del servidor cambia, se valida de nuevo.
    fn renegotiate(&mut self) -> io::Result<()> {
        self.renegotiating = true;
        self.handshake(None)?;
        self.renegotiating = false;
        let leaf = self.info.chain.first().map(|c| c.sha256);
        let mut raw: *const ffi::CERT_CONTEXT = ptr::null();
        // SAFETY: igual que en `validate`; el certificado se libera con la guarda.
        let st = unsafe { ffi::QueryContextAttributesW(&mut self.ctx.0, ffi::SECPKG_ATTR_REMOTE_CERT_CONTEXT, &mut raw as *mut _ as *mut c_void) };
        let cert = CertGuard(if st == ffi::SEC_E_OK { raw } else { ptr::null() });
        let now = certificate_info(cert.0).map(|c| c.sha256);
        drop(cert);
        if now.is_some() && now != leaf {
            let server_name = self.server_name.clone();
            match validate(&mut self.ctx.0, &server_name) {
                Ok((chain, checked)) => {
                    self.info.chain = chain;
                    self.info.revocation_checked = checked;
                }
                Err(e) => {
                    self.broken = true;
                    return Err(e.into());
                }
            }
        }
        Ok(())
    }

    fn decrypt_one(&mut self) -> io::Result<Decrypted> {
        let len = self.incoming.len();
        let mut b = [
            SecBuffer { cbBuffer: len as u32, BufferType: ffi::SECBUFFER_DATA, pvBuffer: self.incoming.as_mut_ptr() as *mut c_void },
            empty_buffer(ffi::SECBUFFER_EMPTY),
            empty_buffer(ffi::SECBUFFER_EMPTY),
            empty_buffer(ffi::SECBUFFER_EMPTY),
        ];
        let mut d = desc(&mut b);
        // SAFETY: el contexto es valido y el buffer de datos es `incoming`, que Schannel
        // descifra en el sitio; los punteros devueltos apuntan dentro de `incoming`.
        let st = unsafe { ffi::DecryptMessage(&mut self.ctx.0, &mut d, 0, ptr::null_mut()) };
        match st {
            ffi::SEC_E_OK | ffi::SEC_I_RENEGOTIATE | ffi::SEC_I_CONTEXT_EXPIRED => {
                let base = self.incoming.as_ptr() as usize;
                let bufs = b.map(|x| (x.BufferType, (x.pvBuffer as usize).wrapping_sub(base), x.cbBuffer as usize, x.pvBuffer.is_null()));
                let Some((data, extra)) = decrypted_parts(&bufs, len) else {
                    self.broken = true;
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "buffer TLS inesperado"));
                };
                for (off, n) in data {
                    self.plain.extend_from_slice(&self.incoming[off..off + n]);
                }
                self.incoming.drain(..len - extra);
                Ok(match st {
                    ffi::SEC_E_OK => Decrypted::Data,
                    ffi::SEC_I_RENEGOTIATE => Decrypted::Renegotiate,
                    _ => Decrypted::Closed,
                })
            }
            ffi::SEC_E_INCOMPLETE_MESSAGE => Ok(Decrypted::NeedMore),
            e => {
                self.broken = true;
                Err(io::Error::new(io::ErrorKind::InvalidData, TlsError::Handshake(e as u32)))
            }
        }
    }

    fn record_limit(&self) -> usize {
        (self.sizes.cbHeader + self.sizes.cbMaximumMessage + self.sizes.cbTrailer) as usize + RECORD_SLACK
    }
}

impl<S: Read + Write> Read for TlsStream<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.plain_pos < self.plain.len() {
                let n = buf.len().min(self.plain.len() - self.plain_pos);
                buf[..n].copy_from_slice(&self.plain[self.plain_pos..self.plain_pos + n]);
                self.plain_pos += n;
                if self.plain_pos == self.plain.len() {
                    self.plain.clear();
                    self.plain_pos = 0;
                }
                return Ok(n);
            }
            if self.eof {
                return Ok(0);
            }
            if self.broken {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "conexion TLS no utilizable"));
            }
            if self.renegotiating {
                self.renegotiate()?;
                continue;
            }
            if !self.incoming.is_empty() {
                match self.decrypt_one()? {
                    Decrypted::Data => continue,
                    Decrypted::Closed => {
                        self.eof = true;
                        continue;
                    }
                    Decrypted::Renegotiate => {
                        self.renegotiate()?;
                        continue;
                    }
                    Decrypted::NeedMore => {}
                }
            }
            let limit = self.record_limit();
            if self.fill_incoming(limit)? == 0 {
                if self.incoming.is_empty() {
                    // Cierre sin close_notify: el protocolo superior detecta truncamientos.
                    self.eof = true;
                    return Ok(0);
                }
                self.broken = true;
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "registro TLS truncado"));
            }
        }
    }
}

impl<S: Read + Write> Write for TlsStream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.broken {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "conexion TLS no utilizable"));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        if self.renegotiating {
            self.renegotiate()?;
        }
        let h = self.sizes.cbHeader as usize;
        let t = self.sizes.cbTrailer as usize;
        let n = buf.len().min(self.sizes.cbMaximumMessage as usize);
        self.wbuf.clear();
        self.wbuf.resize(h + n + t, 0);
        self.wbuf[h..h + n].copy_from_slice(&buf[..n]);
        let base = self.wbuf.as_mut_ptr();
        // SAFETY: los tres buffers son tramos disjuntos de `wbuf`, vivo durante la llamada.
        let mut b = unsafe {
            [
                SecBuffer { cbBuffer: h as u32, BufferType: ffi::SECBUFFER_STREAM_HEADER, pvBuffer: base as *mut c_void },
                SecBuffer { cbBuffer: n as u32, BufferType: ffi::SECBUFFER_DATA, pvBuffer: base.add(h) as *mut c_void },
                SecBuffer { cbBuffer: t as u32, BufferType: ffi::SECBUFFER_STREAM_TRAILER, pvBuffer: base.add(h + n) as *mut c_void },
                empty_buffer(ffi::SECBUFFER_EMPTY),
            ]
        };
        let mut d = desc(&mut b);
        // SAFETY: contexto valido; el descriptor apunta a `b`, que apunta a `wbuf`.
        let st = unsafe { ffi::EncryptMessage(&mut self.ctx.0, 0, &mut d, 0) };
        if st != ffi::SEC_E_OK {
            self.broken = true;
            return Err(io::Error::other(TlsError::Handshake(st as u32)));
        }
        let total = (b[0].cbBuffer as usize + b[1].cbBuffer as usize + b[2].cbBuffer as usize).min(self.wbuf.len());
        if let Err(e) = self.stream.write_all(&self.wbuf[..total]) {
            // El registro ya consumio un numero de secuencia: no se puede reintentar.
            self.broken = true;
            return Err(e);
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

impl<S> fmt::Debug for TlsStream<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsStream").field("server_name", &self.server_name).field("info", &self.info).finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests;
