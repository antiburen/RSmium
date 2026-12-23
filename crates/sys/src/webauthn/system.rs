//! El autenticador de Windows: `webauthn.dll` cargada en tiempo de ejecucion. Las
//! estructuras siguen `webauthn.h`; cuales de sus campos existen lo dice la version de la API.

use super::*;
use crate::w32::{BOOL, HRESULT, HWND, dll_api, wide};
use std::ffi::c_void;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Version minima de la API: trae cancelacion y lista de exclusion.
const MIN_API: u32 = 1;
/// Ningun campo de una respuesta legitima es mas largo.
const MAX_FIELD: u32 = 64 * 1024;
const PUBLIC_KEY: &str = "public-key";
const SHA_256: &str = "SHA-256";

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Guid {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

#[repr(C)]
pub(super) struct RpEntity {
    version: u32,
    id: *const u16,
    name: *const u16,
    icon: *const u16,
}

#[repr(C)]
pub(super) struct UserEntity {
    version: u32,
    id_len: u32,
    id: *const u8,
    name: *const u16,
    icon: *const u16,
    display_name: *const u16,
}

#[repr(C)]
pub(super) struct ClientData {
    version: u32,
    json_len: u32,
    json: *const u8,
    hash_alg: *const u16,
}

#[repr(C)]
pub(super) struct CoseParam {
    version: u32,
    credential_type: *const u16,
    alg: i32,
}

#[repr(C)]
pub(super) struct CoseParams {
    count: u32,
    params: *const CoseParam,
}

#[repr(C)]
pub(super) struct PlainCredential {
    version: u32,
    id_len: u32,
    id: *const u8,
    credential_type: *const u16,
}

#[repr(C)]
pub(super) struct PlainCredentials {
    count: u32,
    list: *const PlainCredential,
}

#[repr(C)]
pub(super) struct CredentialEx {
    version: u32,
    id_len: u32,
    id: *const u8,
    credential_type: *const u16,
    transports: u32,
}

#[repr(C)]
pub(super) struct CredentialList {
    count: u32,
    list: *const *const CredentialEx,
}

#[repr(C)]
pub(super) struct Extensions {
    count: u32,
    list: *const c_void,
}

/// `WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS` hasta su version 5.
#[repr(C)]
pub(super) struct MakeOptions {
    version: u32,
    timeout_ms: u32,
    credentials: PlainCredentials,
    extensions: Extensions,
    attachment: u32,
    require_resident_key: BOOL,
    user_verification: u32,
    attestation: u32,
    flags: u32,
    cancellation_id: *const Guid,
    exclude: *const CredentialList,
    enterprise_attestation: u32,
    large_blob_support: u32,
    prefer_resident_key: BOOL,
    private_mode: BOOL,
}

/// `WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS` hasta su version 6.
#[repr(C)]
pub(super) struct GetOptions {
    version: u32,
    timeout_ms: u32,
    credentials: PlainCredentials,
    extensions: Extensions,
    attachment: u32,
    user_verification: u32,
    flags: u32,
    u2f_app_id: *const u16,
    u2f_app_id_used: *mut BOOL,
    cancellation_id: *const Guid,
    allow: *const CredentialList,
    large_blob_operation: u32,
    large_blob_len: u32,
    large_blob: *const u8,
    hmac_salts: *const c_void,
    private_mode: BOOL,
}

/// `WEBAUTHN_CREDENTIAL_ATTESTATION` hasta su version 8. Solo se lee campo a campo y segun
/// `version`: Windows reserva solo los de la suya.
#[repr(C)]
pub(super) struct RawAttestation {
    version: u32,
    format: *const u16,
    auth_data_len: u32,
    auth_data: *const u8,
    statement_len: u32,
    statement: *const u8,
    decode_type: u32,
    decoded: *const c_void,
    object_len: u32,
    object: *const u8,
    id_len: u32,
    id: *const u8,
    // version 2
    extensions: Extensions,
    // version 3
    used_transport: u32,
    // version 4
    enterprise: BOOL,
    large_blob: BOOL,
    resident_key: BOOL,
    // version 5
    prf: BOOL,
    // version 6
    unsigned_len: u32,
    unsigned: *const u8,
    // version 7
    hmac_secret: *const c_void,
    third_party_payment: BOOL,
    // version 8
    transports: u32,
}

/// `WEBAUTHN_ASSERTION` hasta su version 4 (mismas reglas de lectura).
#[repr(C)]
pub(super) struct RawAssertion {
    version: u32,
    auth_data_len: u32,
    auth_data: *const u8,
    signature_len: u32,
    signature: *const u8,
    credential: PlainCredential,
    user_id_len: u32,
    user_id: *const u8,
    // version 2
    extensions: Extensions,
    large_blob_len: u32,
    large_blob: *const u8,
    large_blob_status: u32,
    // version 3
    hmac_secret: *const c_void,
    // version 4
    used_transport: u32,
}

dll_api! { struct WebAuthnDll from "webauthn.dll" {
    fn WebAuthNGetApiVersionNumber() -> u32;
    fn WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable(available: *mut BOOL) -> HRESULT;
    fn WebAuthNAuthenticatorMakeCredential(hwnd: HWND, rp: *const RpEntity, user: *const UserEntity, params: *const CoseParams, client: *const ClientData, options: *const MakeOptions, out: *mut *mut RawAttestation) -> HRESULT;
    fn WebAuthNAuthenticatorGetAssertion(hwnd: HWND, rp_id: *const u16, client: *const ClientData, options: *const GetOptions, out: *mut *mut RawAssertion) -> HRESULT;
    fn WebAuthNFreeCredentialAttestation(p: *mut RawAttestation);
    fn WebAuthNFreeAssertion(p: *mut RawAssertion);
    fn WebAuthNGetCancellationId(id: *mut Guid) -> HRESULT;
    fn WebAuthNCancelCurrentOperation(id: *const Guid) -> HRESULT;
}}

/// Primera pausa entre avisos de cancelacion, la mayor, y cuantos avisos como mucho (mas de
/// un cuarto de hora: pasa del plazo maximo que se da a Windows).
const CANCEL_FIRST: Duration = Duration::from_millis(100);
const CANCEL_PAUSE: Duration = Duration::from_secs(2);
const CANCEL_TRIES: u32 = 500;

/// Repite el aviso mientras la operacion siga en marcha: uno que llegue antes de que Windows la
/// registre (su dialogo puede tardar en arrancar) se pierde.
fn insist<R>(running: &AtomicBool, abort: impl Fn() -> R, mut pause: impl FnMut(Duration)) {
    let mut wait = CANCEL_FIRST;
    for _ in 0..CANCEL_TRIES {
        if !running.load(Ordering::SeqCst) {
            break;
        }
        abort();
        pause(wait);
        wait = (wait * 2).min(CANCEL_PAUSE);
    }
}

pub(super) struct WindowsAuthenticator {
    dll: &'static WebAuthnDll,
    api: u32,
}

impl std::fmt::Debug for WindowsAuthenticator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "webauthn.dll (API {})", self.api)
    }
}

/// Version de las opciones de alta que entiende la API `api`.
fn make_options_version(api: u32) -> u32 {
    match api {
        0..=2 => 3,
        3 => 4,
        _ => 5,
    }
}

/// Lo mismo para las opciones de firma.
fn get_options_version(api: u32) -> u32 {
    match api {
        0..=2 => 4,
        3 => 5,
        _ => 6,
    }
}

fn attachment(api: u32, req: &MakeRequest) -> u32 {
    // Antes de la version 4 Windows no avisa de que la clave sobrevive al perfil privado:
    // como Chrome, ahi solo se admiten llaves externas.
    if req.private_mode && api < 4 {
        return 2;
    }
    match req.attachment {
        Attachment::Any => 0,
        Attachment::Platform => 1,
        Attachment::CrossPlatform => 2,
    }
}

fn verification(r: Requirement) -> u32 {
    match r {
        Requirement::Required => 1,
        Requirement::Preferred => 2,
        Requirement::Discouraged => 3,
    }
}

fn conveyance(c: Conveyance) -> u32 {
    match c {
        Conveyance::None => 1,
        Conveyance::Indirect => 2,
        Conveyance::Direct => 3,
    }
}

/// Clases de error de `WebAuthNGetErrorName`.
fn failure(hr: HRESULT) -> Failure {
    match hr as u32 {
        0x8009_000F => Failure::InvalidState,
        0x8007_0032 | 0x8009_0029 | 0x8009_0023 => Failure::Constraint,
        0x8009_0027 => Failure::NotSupported,
        0x8009_0035 | 0x8009_0011 | 0x8007_04C7 | 0x8009_0036 | 0x8007_05B4 => Failure::NotAllowed,
        _ => Failure::Unknown,
    }
}

fn text(s: &str) -> Result<Vec<u16>, Failure> {
    wide(s).map_err(|_| Failure::NotSupported)
}

fn len32<T>(v: &[T]) -> Result<u32, Failure> {
    u32::try_from(v.len()).map_err(|_| Failure::NotSupported)
}

/// Copia `len` bytes de una respuesta.
///
/// # Safety
/// `p` apunta a `len` bytes legibles, o es nulo.
unsafe fn copy(p: *const u8, len: u32) -> Result<Vec<u8>, Failure> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if p.is_null() || len > MAX_FIELD {
        return Err(Failure::Unknown);
    }
    // SAFETY: lo garantiza quien llama; `len` esta acotado.
    Ok(unsafe { std::slice::from_raw_parts(p, len as usize) }.to_vec())
}

/// Las listas de credenciales en la forma que pide la API; los punteros miran a `creds`.
struct Lists<'a> {
    ex: Vec<CredentialEx>,
    plain: Vec<PlainCredential>,
    _creds: &'a [Credential],
}

impl<'a> Lists<'a> {
    fn new(creds: &'a [Credential], kind: *const u16) -> Result<Self, Failure> {
        let mut ex = Vec::with_capacity(creds.len());
        let mut plain = Vec::with_capacity(creds.len());
        for c in creds {
            let id_len = len32(&c.id)?;
            ex.push(CredentialEx { version: 1, id_len, id: c.id.as_ptr(), credential_type: kind, transports: c.transports });
            plain.push(PlainCredential { version: 1, id_len, id: c.id.as_ptr(), credential_type: kind });
        }
        Ok(Lists { ex, plain, _creds: creds })
    }

    fn pointers(&self) -> Vec<*const CredentialEx> {
        self.ex.iter().map(std::ptr::from_ref).collect()
    }
}

impl WindowsAuthenticator {
    pub(super) fn load() -> Option<Self> {
        let dll = WebAuthnDll::get().ok()?;
        // SAFETY: sin argumentos; solo devuelve un numero.
        let api = unsafe { (dll.WebAuthNGetApiVersionNumber)() };
        (api >= MIN_API).then_some(WindowsAuthenticator { dll, api })
    }

    /// Ejecuta una llamada bloqueante dejando en `cancel` como abortarla.
    fn call(&self, cancel: &Cancel, run: impl FnOnce(&Guid) -> HRESULT) -> Result<(), Failure> {
        let mut id = Guid { d1: 0, d2: 0, d3: 0, d4: [0; 8] };
        // SAFETY: `id` es escribible.
        let hr = unsafe { (self.dll.WebAuthNGetCancellationId)(&mut id) };
        if hr < 0 {
            return Err(failure(hr));
        }
        let running = Arc::new(AtomicBool::new(true));
        let (flag, dll) = (running.clone(), self.dll);
        let armed = cancel.arm(move || {
            let (flag, id) = (flag.clone(), id);
            // SAFETY: `id` es una copia local del identificador de la operacion.
            let abort = move || unsafe { (dll.WebAuthNCancelCurrentOperation)(&id) };
            let repeat = std::thread::Builder::new().name("rsm-passkey-cancel".into()).spawn(move || {
                insist(&flag, abort, std::thread::sleep);
            });
            // Sin hilo (sistema agotado) se avisa al menos una vez: este es el hilo de la
            // interfaz y no puede caer.
            if repeat.is_err() {
                abort();
            }
        });
        if armed.is_none() {
            return Err(Failure::NotAllowed);
        }
        let hr = run(&id);
        running.store(false, Ordering::SeqCst);
        if hr < 0 { Err(failure(hr)) } else { Ok(()) }
    }
}

impl Authenticator for WindowsAuthenticator {
    fn platform_available(&self, private_mode: bool) -> bool {
        // Sin el aviso de la version 4, un perfil privado no usa el autenticador integrado.
        if private_mode && self.api < 4 {
            return false;
        }
        let mut available: BOOL = 0;
        // SAFETY: `available` es escribible.
        let hr = unsafe { (self.dll.WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable)(&mut available) };
        hr >= 0 && available != 0
    }

    fn make_credential(&self, owner: Owner, req: &MakeRequest, cancel: &Cancel) -> Result<Attested, Failure> {
        if owner == Owner::NONE {
            return Err(Failure::NotAllowed);
        }
        let (kind, hash) = (text(PUBLIC_KEY)?, text(SHA_256)?);
        let (rp_id, rp_name) = (text(&req.rp_id)?, text(&req.rp_name)?);
        let (user_name, display) = (text(&req.user_name)?, text(&req.user_display_name)?);
        let rp = RpEntity { version: 1, id: rp_id.as_ptr(), name: rp_name.as_ptr(), icon: std::ptr::null() };
        let user = UserEntity {
            version: 1,
            id_len: len32(&req.user_id)?,
            id: req.user_id.as_ptr(),
            name: user_name.as_ptr(),
            icon: std::ptr::null(),
            display_name: display.as_ptr(),
        };
        let cose: Vec<CoseParam> = req.algorithms.iter().map(|&alg| CoseParam { version: 1, credential_type: kind.as_ptr(), alg }).collect();
        let params = CoseParams { count: len32(&cose)?, params: cose.as_ptr() };
        let client = ClientData { version: 1, json_len: len32(&req.client_data_json)?, json: req.client_data_json.as_ptr(), hash_alg: hash.as_ptr() };
        let lists = Lists::new(&req.exclude, kind.as_ptr())?;
        let pointers = lists.pointers();
        let exclude = CredentialList { count: len32(&pointers)?, list: pointers.as_ptr() };
        let mut out: *mut RawAttestation = std::ptr::null_mut();
        self.call(cancel, |id| {
            let options = MakeOptions {
                version: make_options_version(self.api),
                timeout_ms: req.timeout_ms,
                credentials: PlainCredentials { count: 0, list: std::ptr::null() },
                extensions: Extensions { count: 0, list: std::ptr::null() },
                attachment: attachment(self.api, req),
                require_resident_key: BOOL::from(req.resident_key == Requirement::Required),
                user_verification: verification(req.user_verification),
                attestation: conveyance(req.attestation),
                flags: 0,
                cancellation_id: id,
                exclude: &exclude,
                enterprise_attestation: 0,
                large_blob_support: 0,
                prefer_resident_key: BOOL::from(req.resident_key == Requirement::Preferred),
                private_mode: BOOL::from(req.private_mode),
            };
            // SAFETY: todo lo apuntado (cadenas terminadas en NUL, listas con su longitud)
            // vive durante la llamada, y `out` es escribible.
            unsafe { (self.dll.WebAuthNAuthenticatorMakeCredential)(owner.0 as HWND, &rp, &user, &params, &client, &options, &mut out) }
        })?;
        if out.is_null() {
            return Err(Failure::Unknown);
        }
        // SAFETY: `out` es la respuesta recien devuelta, sin liberar todavia.
        let result = unsafe { read_attestation(out) };
        // SAFETY: `out` vino de la llamada anterior y no se usa despues.
        unsafe { (self.dll.WebAuthNFreeCredentialAttestation)(out) };
        result
    }

    fn get_assertion(&self, owner: Owner, req: &GetRequest, cancel: &Cancel) -> Result<Asserted, Failure> {
        if owner == Owner::NONE {
            return Err(Failure::NotAllowed);
        }
        let (kind, hash, rp_id) = (text(PUBLIC_KEY)?, text(SHA_256)?, text(&req.rp_id)?);
        let client = ClientData { version: 1, json_len: len32(&req.client_data_json)?, json: req.client_data_json.as_ptr(), hash_alg: hash.as_ptr() };
        let lists = Lists::new(&req.allow, kind.as_ptr())?;
        let pointers = lists.pointers();
        let allow = CredentialList { count: len32(&pointers)?, list: pointers.as_ptr() };
        let mut out: *mut RawAssertion = std::ptr::null_mut();
        self.call(cancel, |id| {
            let options = GetOptions {
                version: get_options_version(self.api),
                timeout_ms: req.timeout_ms,
                // Windows usa ademas esta lista simple para las llaves CTAP1 (como Chrome).
                credentials: PlainCredentials { count: lists.plain.len() as u32, list: lists.plain.as_ptr() },
                extensions: Extensions { count: 0, list: std::ptr::null() },
                attachment: 0,
                user_verification: verification(req.user_verification),
                flags: 0,
                u2f_app_id: std::ptr::null(),
                u2f_app_id_used: std::ptr::null_mut(),
                cancellation_id: id,
                allow: &allow,
                large_blob_operation: 0,
                large_blob_len: 0,
                large_blob: std::ptr::null(),
                hmac_salts: std::ptr::null(),
                private_mode: BOOL::from(req.private_mode),
            };
            // SAFETY: todo lo apuntado vive durante la llamada y `out` es escribible.
            unsafe { (self.dll.WebAuthNAuthenticatorGetAssertion)(owner.0 as HWND, rp_id.as_ptr(), &client, &options, &mut out) }
        })?;
        if out.is_null() {
            return Err(Failure::Unknown);
        }
        // SAFETY: `out` es la respuesta recien devuelta, sin liberar todavia.
        let result = unsafe { read_assertion(out) };
        // SAFETY: `out` vino de la llamada anterior y no se usa despues.
        unsafe { (self.dll.WebAuthNFreeAssertion)(out) };
        result
    }
}

/// # Safety
/// `p` es una `WEBAUTHN_CREDENTIAL_ATTESTATION` valida de la version que declara.
unsafe fn read_attestation(p: *const RawAttestation) -> Result<Attested, Failure> {
    // SAFETY: cada campo se lee por su puntero (sin referencia a la estructura entera) y solo
    // si la version declarada lo incluye.
    unsafe {
        let version = (&raw const (*p).version).read();
        let mut a = Attested {
            credential_id: copy((&raw const (*p).id).read(), (&raw const (*p).id_len).read())?,
            authenticator_data: copy((&raw const (*p).auth_data).read(), (&raw const (*p).auth_data_len).read())?,
            attestation_object: copy((&raw const (*p).object).read(), (&raw const (*p).object_len).read())?,
            ..Attested::default()
        };
        if version >= 3 {
            a.used_transport = (&raw const (*p).used_transport).read();
        }
        if version >= 4 {
            a.resident_key = Some((&raw const (*p).resident_key).read() != 0);
        }
        if version >= 8 {
            a.transports = Some((&raw const (*p).transports).read());
        }
        Ok(a)
    }
}

/// # Safety
/// `p` es una `WEBAUTHN_ASSERTION` valida de la version que declara.
unsafe fn read_assertion(p: *const RawAssertion) -> Result<Asserted, Failure> {
    // SAFETY: igual que en `read_attestation`.
    unsafe {
        let version = (&raw const (*p).version).read();
        let credential = (&raw const (*p).credential).read();
        let mut a = Asserted {
            credential_id: copy(credential.id, credential.id_len)?,
            authenticator_data: copy((&raw const (*p).auth_data).read(), (&raw const (*p).auth_data_len).read())?,
            signature: copy((&raw const (*p).signature).read(), (&raw const (*p).signature_len).read())?,
            user_handle: copy((&raw const (*p).user_id).read(), (&raw const (*p).user_id_len).read())?,
            used_transport: 0,
        };
        if version >= 4 {
            a.used_transport = (&raw const (*p).used_transport).read();
        }
        Ok(a)
    }
}

#[cfg(test)]
mod tests;
