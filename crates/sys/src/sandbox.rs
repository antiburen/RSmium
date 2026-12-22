//! Sandbox del renderer: relanza el propio ejecutable dentro de un AppContainer sin
//! capacidades, con token restringido, integridad baja, job object y mitigaciones.
//!
//! Falla cerrado: si cualquier paso no se puede aplicar, el hijo no llega a ejecutar ni una
//! instruccion (se crea suspendido y se termina) y [`launch`] devuelve error. Ademas el hijo
//! debe llamar a [`verify_current`] al arrancar y negarse a seguir si no esta aislado.

use crate::ipc::{Channel, Limits, pipe_pair};
use crate::w32::gui::Userenv;
use crate::w32::{self, HANDLE, PSID, k32};
use std::ffi::{OsStr, OsString, c_void};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Variable de entorno con el valor del handle del canal en el hijo.
const ENV_IPC: &str = "RSM_SANDBOX_IPC";
/// Variable de entorno que marca un proceso lanzado por [`launch`].
const ENV_MARK: &str = "RSM_SANDBOX";

/// Mitigaciones aplicadas al crear el hijo (PROCESS_CREATION_MITIGATION_POLICY_*).
const MITIGATIONS_1: u64 = (1 << 8)  // FORCE_RELOCATE_IMAGES_ALWAYS_ON
    | (1 << 12) // HEAP_TERMINATE_ALWAYS_ON
    | (1 << 16) // BOTTOM_UP_ASLR_ALWAYS_ON
    | (1 << 20) // HIGH_ENTROPY_ASLR_ALWAYS_ON
    | (1 << 24) // STRICT_HANDLE_CHECKS_ALWAYS_ON
    | (1 << 28) // WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON
    | (1 << 32) // EXTENSION_POINT_DISABLE_ALWAYS_ON
    | (1 << 36) // PROHIBIT_DYNAMIC_CODE_ALWAYS_ON
    | (1 << 40) // CONTROL_FLOW_GUARD_ALWAYS_ON
    | (1 << 44) // BLOCK_NON_MICROSOFT_BINARIES_ALWAYS_ON
    | (1 << 48) // FONT_DISABLE_ALWAYS_ON
    | (1 << 52) // IMAGE_LOAD_NO_REMOTE_ALWAYS_ON
    | (1 << 56) // IMAGE_LOAD_NO_LOW_LABEL_ALWAYS_ON
    | (1 << 60); // IMAGE_LOAD_PREFER_SYSTEM32_ALWAYS_ON
const MITIGATIONS_2: u64 = (1 << 12) // MODULE_TAMPERING_PROTECTION_ALWAYS_ON
    | (1 << 16) // RESTRICT_INDIRECT_BRANCH_PREDICTION_ALWAYS_ON
    | (1 << 24); // SPECULATIVE_STORE_BYPASS_DISABLE_ALWAYS_ON

/// Modo de error de todo proceso aislado: SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX |
/// SEM_NOOPENFILEERRORBOX. Sin el, cuando la politica de firmas bloquea una DLL que otro
/// programa inyecta (p. ej. la captura de pantalla de un controlador), o el proceso falla,
/// Windows muestra un dialogo modal en el escritorio del usuario y el hilo espera respuesta.
pub const QUIET_ERROR_MODE: u32 = 0x0001 | 0x0002 | 0x8000;

/// Pone el modo de error silencioso en este proceso (los hijos aislados lo llaman al arrancar;
/// ademas lo heredan de [`launch`]).
pub fn quiet_errors() {
    k32::SetErrorMode(k32::GetErrorMode() | QUIET_ERROR_MODE);
}

/// Diagnostico para las pruebas de aislamiento: intenta cargar `name` desde System32 y la
/// descarga en el acto. Con «solo binarios de Microsoft», una DLL de otro fabricante falla
/// (0xC0000428 traducido a error de Win32) sin dialogo si el modo de error es el silencioso.
pub fn try_load_system_dll(name: &str) -> io::Result<()> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "nombre de biblioteca invalido"));
    }
    let m = w32::load_system_library(name)?;
    // SAFETY: modulo recien cargado por este codigo; nadie mas lo usa.
    unsafe { k32::FreeLibrary(m) };
    Ok(())
}

/// Capacidad LPAC que necesitan los saltos de Media Foundation (ver [`media_config`]).
pub const LPAC_APP_EXPERIENCE: &str = "lpacAppExperience";

/// Perfil de aislamiento de un proceso de medios.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaProfile {
    /// El sandbox del renderer mas la capacidad `registryRead`. Es el que se usa siempre que
    /// los codecs que vienen con Windows bastan (H.264, AAC, MP3, Opus, FLAC, PCM).
    Strict,
    /// Para los codecs de extension (VP8/VP9), que Windows carga desde un paquete del usuario:
    /// ademas de `registryRead`, el AppContainer deja de ser de privilegios reducidos y el
    /// token no lleva grupos de solo denegacion ni SID restrictivos (el sistema no encuentra
    /// el paquete sin la identidad del usuario; se probo a conservar cada restriccion por
    /// separado). Consecuencia que hay que conocer: puede LEER el registro del usuario.
    /// Sigue sin red, sin archivos del usuario, con integridad baja, sin win32k, sin codigo
    /// dinamico, solo binarios de Microsoft y sin procesos hijos.
    Extensions,
}

/// Configuracion base de un proceso de medios. Lo unico que cambia respecto al renderer:
///
/// - `registryRead` (ambos perfiles): `MFStartup` falla (E_NOTIMPL) si no puede leer la
///   configuracion de Media Foundation en el registro de la maquina. Da lectura, nunca
///   escritura, de las claves del sistema que admiten esa capacidad.
/// - [`LPAC_APP_EXPERIENCE`] (solo el perfil estricto, que es el LPAC): sin ella cada salto
///   de Media Foundation (`IMFSourceReader::SetCurrentPosition`) gasta 270-345 ms de CPU, casi
///   todo en el nucleo, aunque los datos ya esten en memoria; con ella, menos de 1 ms (fuera
///   del sandbox tambien es menos de 1 ms). Es una capacidad del sistema que Chromium da a su
///   proceso de Media Foundation (`kMediaFoundationCdm` en `sandbox/policy/win/sandbox_win.cc`).
///   Microsoft no documenta que abre: su SID aparece en las ACL de estados WNF del ciclo de
///   vida de las aplicaciones (arranque, ahorro de energia) y de algunas clases COM/WinRT.
///   No da red, archivos, registro del usuario ni procesos hijos (lo comprueba
///   `decodes_inside_the_media_sandbox`). Detalle y medidas en `docs/estado/medios.md`.
/// - [`MediaProfile::Extensions`]: lo descrito en su documentacion, solo para los medios
///   que lo necesitan.
pub fn media_config(profile: MediaProfile) -> SandboxConfig {
    let mut capabilities = vec!["registryRead".to_string()];
    if profile == MediaProfile::Strict {
        capabilities.push(LPAC_APP_EXPERIENCE.into());
    }
    let relax = Relax { capabilities, unrestricted_token: profile == MediaProfile::Extensions, ..Relax::default() };
    SandboxConfig { app_container: "RSmium.Medios".into(), less_privileged: profile == MediaProfile::Strict, relax, ..SandboxConfig::default() }
}

/// Como [`verify_current`], para un proceso de medios del perfil dado.
pub fn verify_current_media(profile: MediaProfile) -> io::Result<SandboxStatus> {
    let s = current_status()?;
    let ok = s.app_container
        && (s.restricted_token || profile == MediaProfile::Extensions)
        && s.integrity_rid <= 0x1000
        && s.in_job
        && s.win32k_disabled
        && s.dynamic_code_prohibited
        && s.strict_handle_checks
        && s.extension_points_disabled
        && s.quiet_errors
        && s.no_remote_images
        && s.child_processes_blocked
        && s.microsoft_signed_only;
    if ok { Ok(s) } else { Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("proceso de medios no aislado: {s:?}"))) }
}

/// Configuracion del proceso de GPU: el perfil de medios estricto (sandbox del renderer mas
/// `registryRead`) con las llamadas al sistema de win32k permitidas. Direct3D llega al nucleo
/// grafico por ellas: sin win32k no se crea ningun dispositivo, ni WARP; sin `registryRead` no
/// se encuentra el controlador. Todo lo demas se conserva: LPAC, token restringido, integridad
/// baja, solo binarios de Microsoft, sin codigo dinamico, sin procesos hijos y el job sin
/// portapapeles ni handles de ventanas ajenas (medido en `docs/GPU.md`). No lleva
/// [`LPAC_APP_EXPERIENCE`]: la GPU no usa el lector de Media Foundation.
pub fn gpu_config() -> SandboxConfig {
    let mut c = media_config(MediaProfile::Strict);
    c.app_container = "RSmium.Gpu".into();
    c.relax.win32k = true;
    c.relax.capabilities.retain(|k| k != LPAC_APP_EXPERIENCE);
    c
}

/// [`gpu_config`] en su propio AppContainer, para el proceso de GPU de las ventanas de incognito:
/// nada de lo que el perfil normal deje a su AppContainer (archivos, objetos con nombre) le llega.
pub fn gpu_incognito_config() -> SandboxConfig {
    let mut c = gpu_config();
    c.app_container = "RSmium.Gpu.Incognito".into();
    c
}

/// Como [`verify_current`], para el proceso de GPU: todo menos win32k desactivado.
pub fn verify_current_gpu() -> io::Result<SandboxStatus> {
    let s = current_status()?;
    let ok = s.app_container
        && s.restricted_token
        && s.integrity_rid <= 0x1000
        && s.in_job
        && !s.win32k_disabled
        && s.dynamic_code_prohibited
        && s.strict_handle_checks
        && s.extension_points_disabled
        && s.quiet_errors
        && s.no_remote_images
        && s.child_processes_blocked
        && s.microsoft_signed_only;
    if ok { Ok(s) } else { Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("proceso de GPU no aislado: {s:?}"))) }
}

/// Derechos que intenta [`open_probe`], uno a uno: (nombre, derecho de proceso, el de hilo
/// equivalente: leer o escribir la memoria de un hilo es leer o cambiar su contexto).
const PROBE_RIGHTS: [(&str, u32, u32); 12] = [
    ("todo", 0x001F_FFFF, 0x001F_FFFF),
    ("terminar", k32::PROCESS_TERMINATE, 0x0001),
    ("crear_hilo", 0x0002, 0x0002),
    ("operar_memoria", 0x0008, 0x0100),
    ("leer_memoria", k32::PROCESS_VM_READ, 0x0008),
    ("escribir_memoria", 0x0020, 0x0010),
    ("duplicar_handles", k32::PROCESS_DUP_HANDLE, 0x0040),
    ("cambiar", k32::PROCESS_SET_INFORMATION, 0x0020),
    ("consultar", k32::PROCESS_QUERY_INFORMATION, 0x0040),
    ("consultar_poco", k32::PROCESS_QUERY_LIMITED_INFORMATION, 0x0800),
    ("suspender", 0x0800, 0x0002),
    ("esperar_y_leer_permisos", k32::SYNCHRONIZE | 0x0002_0000, k32::SYNCHRONIZE | 0x0002_0000),
];

/// Que derechos consigue este proceso sobre otro proceso (`thread == false`, por PID) o hilo
/// (por TID): `(derecho, abierto)`. Diagnostico para las pruebas de aislamiento entre procesos
/// del sandbox.
pub fn open_probe(id: u32, thread: bool) -> Vec<(&'static str, bool)> {
    PROBE_RIGHTS
        .iter()
        .map(|&(name, p, t)| {
            // SAFETY: sin herencia; un identificador invalido o sin derechos solo da NULL.
            let h = unsafe { if thread { k32::OpenThread(t, 0, id) } else { k32::OpenProcess(p, 0, id) } };
            (name, w32::owned_or_null(h).is_ok())
        })
        .collect()
}

/// Si este proceso puede leer el registro del usuario (`true`) o el de la maquina (`false`).
/// Diagnostico para las pruebas de aislamiento.
pub fn can_read_registry(user_hive: bool) -> bool {
    let (root, key, val) = if user_hive {
        (k32::HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Explorer", "ShellState")
    } else {
        (-2147483646isize, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuild")
    };
    let (Ok(key), Ok(val)) = (w32::wide(key), w32::wide(val)) else { return false };
    let mut len = 0u32;
    // SAFETY: cadenas terminadas en NUL; sin buffer de datos, solo se pregunta el tamano.
    // RRF_RT_ANY = 0xFFFF; HKEY_LOCAL_MACHINE = 0x80000002.
    let r = unsafe { k32::RegGetValueW(root, key.as_ptr(), val.as_ptr(), 0xFFFF, std::ptr::null_mut(), std::ptr::null_mut(), &mut len) };
    r == 0
}

/// Configuracion del proceso aislado.
#[derive(Clone, Debug)]
pub struct SandboxConfig {
    /// Argumentos tras la ruta del ejecutable.
    pub args: Vec<OsString>,
    /// Variables de entorno adicionales. El hijo solo recibe estas, `SystemRoot` y las propias.
    pub env: Vec<(OsString, OsString)>,
    /// Limite de memoria comprometida del proceso.
    pub memory_limit: usize,
    /// Nombre del AppContainer (se deriva su SID; no se crea perfil).
    pub app_container: String,
    /// AppContainer de privilegios reducidos (sin acceso de "ALL APPLICATION PACKAGES").
    pub less_privileged: bool,
    /// Limites del canal del lado del padre.
    pub limits: Limits,
    /// Relajaciones respecto al sandbox completo. Vacio (lo normal) = ninguna.
    pub relax: Relax,
}

/// Lo que un proceso aislado puede tener de mas respecto al renderer. Cada campo que no sea
/// el valor por defecto es una relajacion que hay que declarar y justificar donde se use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Relax {
    /// No anade los SID restrictivos al token (sigue en AppContainer, sin privilegios y con
    /// integridad baja).
    pub unrestricted_token: bool,
    /// Capacidades con nombre del AppContainer (p. ej. `lpacCom`).
    pub capabilities: Vec<String>,
    /// No desactiva las llamadas al sistema de win32k (user32, gdi32 y el nucleo grafico).
    pub win32k: bool,
    /// Permite generar codigo en tiempo de ejecucion (sin Arbitrary Code Guard).
    pub dynamic_code: bool,
    /// Permite cargar DLL que no firma Microsoft (p. ej. los controladores de la GPU).
    pub non_microsoft_binaries: bool,
}

impl Relax {
    /// Mitigaciones de creacion de proceso con estas relajaciones.
    fn mitigations(&self) -> [u64; 2] {
        let mut m1 = MITIGATIONS_1;
        if self.win32k {
            m1 &= !(3 << 28);
        }
        if self.dynamic_code {
            m1 &= !(3 << 36);
        }
        if self.non_microsoft_binaries {
            m1 &= !(3 << 44);
        }
        [m1, MITIGATIONS_2]
    }
}

impl Default for SandboxConfig {
    fn default() -> Self {
        SandboxConfig {
            args: Vec::new(),
            env: Vec::new(),
            memory_limit: 4 << 30,
            app_container: "RSmium.Renderer".into(),
            less_privileged: true,
            limits: Limits::default(),
            relax: Relax::default(),
        }
    }
}

/// Hijo aislado. Al soltarlo se cierra el job y el sistema termina el proceso.
#[derive(Debug)]
pub struct SandboxedProcess {
    process: OwnedHandle,
    job: OwnedHandle,
    pid: u32,
    main_tid: u32,
}

impl SandboxedProcess {
    pub fn pid(&self) -> u32 {
        self.pid
    }
    /// Identificador del hilo con el que se creo el proceso.
    pub fn main_thread_id(&self) -> u32 {
        self.main_tid
    }

    /// Espera a que termine. `None` si sigue vivo al agotar `timeout`.
    pub fn wait(&self, timeout: Option<Duration>) -> io::Result<Option<u32>> {
        let ms = timeout.map_or(k32::INFINITE, |d| u32::try_from(d.as_millis()).unwrap_or(k32::INFINITE - 1).min(k32::INFINITE - 1));
        // SAFETY: handle de proceso valido.
        match unsafe { k32::WaitForSingleObject(self.process.as_raw_handle(), ms) } {
            k32::WAIT_OBJECT_0 => {
                let mut code = 0;
                // SAFETY: handle valido, `code` escribible.
                w32::check(unsafe { k32::GetExitCodeProcess(self.process.as_raw_handle(), &mut code) })?;
                Ok(Some(code))
            }
            k32::WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn kill(&self) -> io::Result<()> {
        // SAFETY: handle de proceso valido con PROCESS_TERMINATE.
        w32::check(unsafe { k32::TerminateProcess(self.process.as_raw_handle(), 1) })
    }

    pub fn memory_usage(&self) -> io::Result<crate::process::MemoryUsage> {
        crate::process::memory_usage(self.process.as_handle())
    }

    pub fn set_realtime_media(&self) -> io::Result<()> {
        crate::process::set_realtime_media(self.process.as_handle())
    }

    pub fn set_background(&self, background: bool) -> io::Result<()> {
        crate::process::set_background(self.process.as_handle(), background)
    }
}

impl AsHandle for SandboxedProcess {
    /// Handle del proceso, p. ej. para [`crate::ipc::SharedMemory::share_with`].
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.process.as_handle()
    }
}

impl Drop for SandboxedProcess {
    fn drop(&mut self) {
        // El job tiene KILL_ON_JOB_CLOSE; se termina explicitamente por si el job hubiera
        // sido duplicado en otro sitio.
        let _ = self.kill();
        let _ = &self.job;
    }
}

// ---------------------------------------------------------------------------------------
// Utilidades de SID y token
// ---------------------------------------------------------------------------------------

/// SID en un bufer alineado.
struct SidBuf([u32; 17]);

impl SidBuf {
    fn well_known(kind: i32) -> io::Result<SidBuf> {
        let mut b = SidBuf([0; 17]);
        let mut size = k32::SECURITY_MAX_SID_SIZE as u32;
        // SAFETY: el bufer tiene SECURITY_MAX_SID_SIZE bytes y esta alineado a 4.
        w32::check(unsafe { k32::CreateWellKnownSid(kind, std::ptr::null_mut(), b.0.as_mut_ptr().cast(), &mut size) })?;
        Ok(b)
    }
    /// SID aleatorio de la autoridad nula con cuatro subautoridades, como el que Chromium da a
    /// cada proceso del sandbox (`Sid::GenerateRandomSid`): ningun otro proceso lo tiene.
    fn random() -> io::Result<SidBuf> {
        let mut b = SidBuf([0; 17]);
        // Revision 1, 4 subautoridades, autoridad de 6 bytes a cero (SECURITY_NULL_SID_AUTHORITY).
        b.0[0] = 1 | (4 << 8);
        for i in 0..2 {
            let r = w32::random_u64()?;
            b.0[2 + 2 * i] = r as u32;
            b.0[3 + 2 * i] = (r >> 32) as u32;
        }
        // SAFETY: el bufer esta alineado y tiene sitio para un SID de 4 subautoridades.
        if unsafe { k32::IsValidSid(b.ptr()) } == 0 {
            return Err(io::Error::other("SID aleatorio no valido"));
        }
        Ok(b)
    }
    fn ptr(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }
}

/// SID derivado del nombre del AppContainer (se libera con FreeSid).
struct AppContainerSid(PSID);

impl AppContainerSid {
    fn derive(name: &str) -> io::Result<AppContainerSid> {
        if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "nombre de AppContainer invalido"));
        }
        let api = Userenv::get()?;
        let w = w32::wide(name)?;
        let mut sid: PSID = std::ptr::null_mut();
        // El sistema necesita el perfil (y su directorio de objetos) para crear el proceso:
        // se crea la primera vez, sin capacidades; si ya existe se deriva el SID.
        // SAFETY: cadenas validas terminadas en NUL; sin capacidades; `sid` recibe un SID
        // que se libera con FreeSid.
        // La creacion concurrente del mismo perfil falla de formas variadas (E_UNEXPECTED, acceso
        // denegado, entorno incorrecto, archivo en uso): se serializa dentro del proceso y,
        // con un mutex con nombre, entre todos los procesos de la sesion que lancen hijos.
        static PROFILE_LOCK: Mutex<()> = Mutex::new(());
        let _g = PROFILE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let _cross = ProfileMutex::acquire();
        let hr = unsafe { (api.CreateAppContainerProfile)(w.as_ptr(), w.as_ptr(), w.as_ptr(), std::ptr::null(), 0, &mut sid) };
        const HR_ALREADY_EXISTS: i32 = 0x8007_00B7u32 as i32;
        const HR_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;
        if hr == HR_ALREADY_EXISTS || hr == HR_UNEXPECTED {
            sid = std::ptr::null_mut();
            // SAFETY: igual que arriba.
            w32::check_hr(unsafe { (api.DeriveAppContainerSidFromAppContainerName)(w.as_ptr(), &mut sid) })?;
        } else {
            w32::check_hr(hr)?;
        }
        if sid.is_null() {
            return Err(io::Error::other("SID de AppContainer nulo"));
        }
        Ok(AppContainerSid(sid))
    }
}

impl Drop for AppContainerSid {
    fn drop(&mut self) {
        // SAFETY: SID devuelto por DeriveAppContainerSidFromAppContainerName.
        unsafe { k32::FreeSid(self.0) };
    }
}

/// Mutex con nombre de la sesion alrededor de la creacion de perfiles de AppContainer. Si no se
/// puede crear o esperar, se sigue sin el (los reintentos de [`launch`] cubren el choque).
struct ProfileMutex(Option<OwnedHandle>);

impl ProfileMutex {
    fn acquire() -> ProfileMutex {
        let Ok(name) = w32::wide("Local\\RSmium.PerfilesAppContainer") else { return ProfileMutex(None) };
        // SAFETY: nombre terminado en NUL; sin atributos de seguridad; no se toma al crear.
        let h = unsafe { k32::CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        let Ok(h) = w32::owned_or_null(h) else { return ProfileMutex(None) };
        // SAFETY: handle de mutex valido. WAIT_ABANDONED (0x80) tambien da la propiedad.
        let r = unsafe { k32::WaitForSingleObject(h.as_raw_handle(), 10_000) };
        if r == k32::WAIT_OBJECT_0 || r == 0x80 { ProfileMutex(Some(h)) } else { ProfileMutex(None) }
    }
}

impl Drop for ProfileMutex {
    fn drop(&mut self) {
        if let Some(h) = &self.0 {
            // SAFETY: este hilo tiene el mutex (se adquirio en `acquire`).
            unsafe { k32::ReleaseMutex(h.as_raw_handle()) };
        }
    }
}

fn sid_eq(a: PSID, b: PSID) -> bool {
    // SAFETY: ambos punteros apuntan a SID validos.
    unsafe { k32::EqualSid(a, b) != 0 }
}

fn sid_len(s: PSID) -> u32 {
    // SAFETY: `s` es un SID valido.
    unsafe { k32::GetLengthSid(s) }
}

/// Informacion de un token en un bufer alineado a 8.
fn token_info(token: HANDLE, class: i32) -> io::Result<Vec<u64>> {
    let mut len = 0u32;
    // SAFETY: consulta de tamano con bufer nulo.
    unsafe { k32::GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut len) };
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: `buf` tiene al menos `len` bytes.
    w32::check(unsafe { k32::GetTokenInformation(token, class, buf.as_mut_ptr().cast(), len, &mut len) })?;
    Ok(buf)
}

/// Grupos de un bufer TOKEN_GROUPS.
fn token_groups(buf: &[u64]) -> &[k32::SID_AND_ATTRIBUTES] {
    #[repr(C)]
    struct Hdr {
        count: u32,
        first: k32::SID_AND_ATTRIBUTES,
    }
    let count = (buf[0] & 0xFFFF_FFFF) as usize;
    let off = std::mem::offset_of!(Hdr, first);
    let max = (buf.len() * 8).saturating_sub(off) / size_of::<k32::SID_AND_ATTRIBUTES>();
    // SAFETY: el sistema escribio `count` entradas a partir de `off`; se acota al bufer.
    unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>().add(off).cast(), count.min(max)) }
}

fn integrity_rid(token: HANDLE) -> io::Result<u32> {
    let buf = token_info(token, k32::TokenIntegrityLevel)?;
    // SAFETY: TOKEN_MANDATORY_LABEL empieza por un SID_AND_ATTRIBUTES con un SID valido.
    unsafe {
        let sid = buf.as_ptr().cast::<k32::SID_AND_ATTRIBUTES>().read().Sid;
        let n = *k32::GetSidSubAuthorityCount(sid);
        if n == 0 {
            return Err(io::Error::other("SID de integridad sin subautoridades"));
        }
        Ok(*k32::GetSidSubAuthority(sid, u32::from(n) - 1))
    }
}

fn token_u32(token: HANDLE, class: i32) -> io::Result<u32> {
    let buf = token_info(token, class)?;
    Ok((buf[0] & 0xFFFF_FFFF) as u32)
}

/// Token restringido: sin privilegios, todos los grupos (y el usuario) solo para denegar
/// salvo Everyone/Users/logon, y SIDs restrictivos Everyone, Users, RESTRICTED, logon y uno
/// aleatorio propio de este proceso.
///
/// Devuelve tambien la DACL con la que se cierra el hijo ([`LockdownDacl::lock_child`]): la de su
/// proceso, sus hilos y lo que cree, como `SetLockdownDefaultDacl` + `AddRestrictingRandomSid`
/// de Chromium: SYSTEM, el usuario completo (el navegador) y el SID aleatorio. Ni RESTRICTED, ni
/// logon, ni el SID del AppContainer, que comparten todos los procesos del mismo perfil: con
/// ellos un renderer podia abrir otro renderer (o una GPU la otra) y leer su memoria. Otro
/// proceso del sandbox no pasa ni la comprobacion del AppContainer (su SID no esta en la DACL)
/// ni la restringida (su SID aleatorio es otro); `sys/tests/sandbox_vecinos.rs` lo comprueba con
/// cada perfil.
///
/// La DACL por defecto de este token es otra, la que hereda el objeto token del hijo al crearse:
/// tiene que dejar al hijo leer su propio token (`current_status`), y con la de arriba no podria.
/// Esa si nombra lo compartido, pero para abrir el token de otro proceso hace falta antes abrir
/// el proceso, que la DACL de arriba impide.
fn restricted_token(app_sid: PSID, with_lists: bool) -> io::Result<(OwnedHandle, LockdownDacl)> {
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: pseudo-handle del proceso actual; `raw` recibe un handle nuevo.
    w32::check(unsafe {
        k32::OpenProcessToken(
            k32::GetCurrentProcess(),
            k32::TOKEN_DUPLICATE | k32::TOKEN_QUERY | k32::TOKEN_ASSIGN_PRIMARY | k32::TOKEN_ADJUST_DEFAULT,
            &mut raw,
        )
    })?;
    let token = w32::owned_or_null(raw)?;
    let th = token.as_raw_handle();

    let everyone = SidBuf::well_known(k32::WinWorldSid)?;
    let users = SidBuf::well_known(k32::WinBuiltinUsersSid)?;
    let restricted = SidBuf::well_known(k32::WinRestrictedCodeSid)?;
    let system = SidBuf::well_known(k32::WinLocalSystemSid)?;
    let own = SidBuf::random()?;

    let user_buf = token_info(th, k32::TokenUser)?;
    // SAFETY: TOKEN_USER empieza por SID_AND_ATTRIBUTES.
    let user = unsafe { user_buf.as_ptr().cast::<k32::SID_AND_ATTRIBUTES>().read() };
    let groups_buf = token_info(th, k32::TokenGroups)?;
    let groups = token_groups(&groups_buf);

    let mut deny = vec![k32::SID_AND_ATTRIBUTES { Sid: user.Sid, Attributes: 0 }];
    let mut logon: Option<PSID> = None;
    for g in groups {
        if g.Attributes & k32::SE_GROUP_INTEGRITY != 0 {
            continue;
        }
        if g.Attributes & k32::SE_GROUP_LOGON_ID == k32::SE_GROUP_LOGON_ID {
            logon = Some(g.Sid);
            continue;
        }
        if sid_eq(g.Sid, everyone.ptr()) || sid_eq(g.Sid, users.ptr()) {
            continue;
        }
        deny.push(k32::SID_AND_ATTRIBUTES { Sid: g.Sid, Attributes: 0 });
    }
    let mut restrict = vec![
        k32::SID_AND_ATTRIBUTES { Sid: everyone.ptr(), Attributes: 0 },
        k32::SID_AND_ATTRIBUTES { Sid: users.ptr(), Attributes: 0 },
        k32::SID_AND_ATTRIBUTES { Sid: restricted.ptr(), Attributes: 0 },
        k32::SID_AND_ATTRIBUTES { Sid: own.ptr(), Attributes: 0 },
    ];
    if let Some(l) = logon {
        restrict.push(k32::SID_AND_ATTRIBUTES { Sid: l, Attributes: 0 });
    }
    if !with_lists {
        deny.clear();
        restrict.clear();
    }
    let mut new_raw: HANDLE = std::ptr::null_mut();
    // SAFETY: listas validas de SID que viven durante la llamada.
    w32::check(unsafe {
        k32::CreateRestrictedToken(
            th,
            k32::DISABLE_MAX_PRIVILEGE,
            deny.len() as u32,
            if deny.is_empty() { std::ptr::null() } else { deny.as_ptr() },
            0,
            std::ptr::null(),
            restrict.len() as u32,
            if restrict.is_empty() { std::ptr::null() } else { restrict.as_ptr() },
            &mut new_raw,
        )
    })?;
    let new_token = w32::owned_or_null(new_raw)?;

    // DACL por defecto (ver arriba): SYSTEM, el navegador y solo este hijo.
    let mut token_sids: Vec<PSID> = vec![system.ptr(), restricted.ptr(), app_sid];
    if let Some(l) = logon {
        token_sids.push(l);
    }
    LockdownDacl::new(&token_sids)?.set_default(new_token.as_raw_handle())?;
    // Se aplica al hijo ya creado (ver `LockdownDacl::lock_child`).
    let lock = LockdownDacl::new(&[system.ptr(), user.Sid, own.ptr()])?;
    Ok((new_token, lock))
}

/// La DACL de [`restricted_token`]: copia los SID, asi que vive sola.
struct LockdownDacl(Vec<u32>);

impl LockdownDacl {
    fn new(sids: &[PSID]) -> io::Result<LockdownDacl> {
        let acl_len: u32 = 8 + sids.iter().map(|&s| 8 + sid_len(s)).sum::<u32>();
        let mut acl = vec![0u32; (acl_len as usize).div_ceil(4)];
        let acl_ptr = acl.as_mut_ptr().cast::<k32::ACL>();
        // SAFETY: `acl` tiene `acl_len` bytes alineados a 4.
        w32::check(unsafe { k32::InitializeAcl(acl_ptr, acl_len, k32::ACL_REVISION) })?;
        for s in sids {
            // SAFETY: ACL inicializada con espacio para cada ACE; `s` es un SID valido.
            w32::check(unsafe { k32::AddAccessAllowedAce(acl_ptr, k32::ACL_REVISION, k32::GENERIC_ALL, *s) })?;
        }
        Ok(LockdownDacl(acl))
    }
    fn ptr(&self) -> *const k32::ACL {
        self.0.as_ptr().cast()
    }
    /// DACL por defecto del token.
    fn set_default(&self, token: HANDLE) -> io::Result<()> {
        let dacl = k32::TOKEN_DEFAULT_DACL { DefaultDacl: self.ptr().cast_mut() };
        // SAFETY: estructura valida que apunta a la ACL viva.
        w32::check(unsafe { k32::SetTokenInformation(token, k32::TokenDefaultDacl, (&raw const dacl).cast(), size_of::<k32::TOKEN_DEFAULT_DACL>() as u32) })
    }
    /// Sustituye la DACL de un objeto del nucleo (sin heredar nada).
    fn apply(&self, object: HANDLE) -> io::Result<()> {
        let info = k32::DACL_SECURITY_INFORMATION | k32::PROTECTED_DACL_SECURITY_INFORMATION;
        // SAFETY: handle valido con WRITE_DAC; la ACL vive durante la llamada.
        let r = unsafe { k32::SetSecurityInfo(object, k32::SE_KERNEL_OBJECT, info, std::ptr::null_mut(), std::ptr::null_mut(), self.ptr(), std::ptr::null()) };
        if r == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(r as i32)) }
    }
    /// Al crear un proceso de AppContainer, Windows anade el SID del paquete a su DACL por defecto
    /// y a la de su proceso y su hilo; en un perfil sin SID restrictivos (medios con extensiones)
    /// eso basta para que otro proceso del mismo AppContainer lo abra. Se quita de los tres antes
    /// de dejarlo correr.
    fn lock_child(&self, process: HANDLE, thread: HANDLE) -> io::Result<()> {
        let mut raw: HANDLE = std::ptr::null_mut();
        // SAFETY: handle de proceso con acceso completo; `raw` recibe un handle nuevo.
        w32::check(unsafe { k32::OpenProcessToken(process, k32::TOKEN_ADJUST_DEFAULT | k32::TOKEN_QUERY, &mut raw) })?;
        let tok = w32::owned_or_null(raw)?;
        self.set_default(tok.as_raw_handle())?;
        self.apply(process)?;
        self.apply(thread)
    }
}

w32::dll_api! { struct KernelBase from "kernelbase.dll" {
    fn DeriveCapabilitySidsFromName(name: *const u16, group_sids: *mut *mut PSID, group_count: *mut u32, sids: *mut *mut PSID, count: *mut u32) -> w32::BOOL;
}}

/// SID de capacidades con nombre; se liberan al soltar.
struct CapabilitySids {
    arrays: Vec<(*mut PSID, u32)>,
    list: Vec<k32::SID_AND_ATTRIBUTES>,
}

impl CapabilitySids {
    fn derive(names: &[String]) -> io::Result<CapabilitySids> {
        let mut c = CapabilitySids { arrays: Vec::new(), list: Vec::new() };
        if names.is_empty() {
            return Ok(c);
        }
        let api = KernelBase::get()?;
        for name in names {
            let w = w32::wide(name)?;
            let (mut groups, mut sids): (*mut PSID, *mut PSID) = (std::ptr::null_mut(), std::ptr::null_mut());
            let (mut ngroups, mut nsids) = (0u32, 0u32);
            // SAFETY: nombre terminado en NUL; las cuatro salidas reciben matrices reservadas
            // con LocalAlloc que se liberan en Drop.
            w32::check(unsafe { (api.DeriveCapabilitySidsFromName)(w.as_ptr(), &mut groups, &mut ngroups, &mut sids, &mut nsids) })?;
            c.arrays.push((groups, ngroups));
            c.arrays.push((sids, nsids));
            for i in 0..nsids as usize {
                // SAFETY: `sids` tiene `nsids` punteros a SID validos.
                let sid = unsafe { *sids.add(i) };
                c.list.push(k32::SID_AND_ATTRIBUTES { Sid: sid, Attributes: 4 }); // SE_GROUP_ENABLED
            }
        }
        Ok(c)
    }
}

impl Drop for CapabilitySids {
    fn drop(&mut self) {
        for &(array, n) in &self.arrays {
            if array.is_null() {
                continue;
            }
            // SAFETY: cada SID y la matriz se reservaron con LocalAlloc en DeriveCapabilitySidsFromName.
            unsafe {
                for i in 0..n as usize {
                    k32::LocalFree(*array.add(i));
                }
                k32::LocalFree(array.cast());
            }
        }
    }
}

fn create_job(memory_limit: usize) -> io::Result<OwnedHandle> {
    // SAFETY: job anonimo sin atributos.
    let job = w32::owned_or_null(unsafe { k32::CreateJobObjectW(std::ptr::null(), std::ptr::null()) })?;
    let mut info = k32::JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = k32::JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | k32::JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | k32::JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
        | k32::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    info.BasicLimitInformation.ActiveProcessLimit = 1;
    info.ProcessMemoryLimit = memory_limit;
    // SAFETY: estructura valida con su tamano.
    w32::check(unsafe {
        k32::SetInformationJobObject(
            job.as_raw_handle(),
            k32::JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of::<k32::JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    })?;
    let ui: u32 = k32::JOB_OBJECT_UILIMIT_ALL;
    // SAFETY: JOBOBJECT_BASIC_UI_RESTRICTIONS es un DWORD.
    w32::check(unsafe { k32::SetInformationJobObject(job.as_raw_handle(), k32::JobObjectBasicUIRestrictions, (&raw const ui).cast(), 4) })?;
    Ok(job)
}

/// Lista de atributos de creacion de proceso.
struct AttrList {
    buf: Vec<u64>,
}

impl AttrList {
    fn new(count: u32) -> io::Result<AttrList> {
        let mut size = 0usize;
        // SAFETY: consulta de tamano con lista nula (falla con ERROR_INSUFFICIENT_BUFFER).
        unsafe { k32::InitializeProcThreadAttributeList(std::ptr::null_mut(), count, 0, &mut size) };
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0u64; size.div_ceil(8)];
        // SAFETY: `buf` tiene `size` bytes.
        w32::check(unsafe { k32::InitializeProcThreadAttributeList(buf.as_mut_ptr().cast(), count, 0, &mut size) })?;
        Ok(AttrList { buf })
    }

    fn ptr(&mut self) -> *mut c_void {
        self.buf.as_mut_ptr().cast()
    }

    /// # Seguridad (interna)
    /// `value` debe seguir vivo mientras se use la lista: los llamantes lo garantizan
    /// manteniendo los valores en la pila de `launch` hasta despues de crear el proceso.
    fn set(&mut self, attr: usize, value: *const c_void, size: usize) -> io::Result<()> {
        let p = self.ptr();
        // SAFETY: lista inicializada; `value` apunta a `size` bytes que sobreviven a su uso.
        w32::check(unsafe { k32::UpdateProcThreadAttribute(p, 0, attr, value, size, std::ptr::null_mut(), std::ptr::null_mut()) })
    }
}

impl Drop for AttrList {
    fn drop(&mut self) {
        let p = self.ptr();
        // SAFETY: lista inicializada por InitializeProcThreadAttributeList.
        unsafe { k32::DeleteProcThreadAttributeList(p) };
    }
}

/// Anade un argumento con las reglas de CommandLineToArgvW.
fn push_arg(cmd: &mut Vec<u16>, arg: &OsStr) {
    let units: Vec<u16> = arg.encode_wide().collect();
    let needs_quotes = units.is_empty() || units.iter().any(|&c| c == b' ' as u16 || c == b'\t' as u16 || c == b'"' as u16 || c == b'\n' as u16);
    if !cmd.is_empty() {
        cmd.push(b' ' as u16);
    }
    if !needs_quotes {
        cmd.extend_from_slice(&units);
        return;
    }
    cmd.push(b'"' as u16);
    let mut backslashes = 0usize;
    for &c in &units {
        if c == b'\\' as u16 {
            backslashes += 1;
        } else {
            if c == b'"' as u16 {
                cmd.extend(std::iter::repeat_n(b'\\' as u16, backslashes + 1));
            }
            backslashes = 0;
        }
        cmd.push(c);
    }
    cmd.extend(std::iter::repeat_n(b'\\' as u16, backslashes));
    cmd.push(b'"' as u16);
}

fn env_block(vars: &[(OsString, OsString)]) -> io::Result<Vec<u16>> {
    let mut sorted: Vec<&(OsString, OsString)> = vars.iter().collect();
    sorted.sort_by_key(|(k, _)| k.to_string_lossy().to_uppercase());
    let mut out = Vec::new();
    for (k, v) in sorted {
        let k: Vec<u16> = k.encode_wide().collect();
        let v: Vec<u16> = v.encode_wide().collect();
        if k.is_empty() || k.contains(&0) || k.contains(&(b'=' as u16)) || v.contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "variable de entorno invalida"));
        }
        out.extend_from_slice(&k);
        out.push(b'=' as u16);
        out.extend_from_slice(&v);
        out.push(0);
    }
    out.push(0);
    if out.len() == 1 {
        out.push(0);
    }
    Ok(out)
}

fn ctx(step: &str, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{step}: {e}"))
}

/// Serializa la creacion de hijos mientras exista un handle heredable temporal.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// El sistema esta tocando a la vez el mismo perfil de AppContainer (otro navegador que
/// arranca): mientras tanto su carpeta o su clave del registro no existen.
fn transient(text: &str) -> bool {
    // 31 (ERROR_GEN_FAILURE) y 0x80070020 (ERROR_SHARING_VIOLATION): CreateProcessAsUserW y el
    // perfil del AppContainer los devuelven a veces cuando muchos procesos se crean a la vez
    // (visto con el equipo saturado); al repetirlo funciona.
    ["os error 2)", "os error 3)", "os error 31)", "os error -2147024864)", "os error -2147024894)", "os error -2147024893)", "os error -2147023878)"]
        .iter()
        .any(|c| text.ends_with(c))
}

/// Lanza el propio ejecutable aislado. Devuelve el proceso y el extremo del canal del padre.
///
/// Reintenta solo los choques pasajeros al preparar el perfil del AppContainer; cada intento
/// pasa por todas las comprobaciones, de modo que sigue fallando cerrado.
pub fn launch(cfg: &SandboxConfig) -> io::Result<(SandboxedProcess, Channel)> {
    let mut tries = 0u32;
    loop {
        match launch_once(cfg) {
            Err(e) if tries < 8 && transient(&e.to_string()) => {
                tries += 1;
                // Espera creciente y distinta en cada proceso, para no volver a coincidir.
                std::thread::sleep(Duration::from_millis(u64::from(25 * tries + std::process::id() % 40)));
            }
            r => return r,
        }
    }
}

fn launch_once(cfg: &SandboxConfig) -> io::Result<(SandboxedProcess, Channel)> {
    let exe = std::env::current_exe()?;
    let sysdir = crate::system::system_directory()?;
    let app = AppContainerSid::derive(&cfg.app_container).map_err(|e| ctx("AppContainer", e))?;
    let (token, lock) = restricted_token(app.0, !cfg.relax.unrestricted_token).map_err(|e| ctx("token restringido", e))?;
    let job = create_job(cfg.memory_limit).map_err(|e| ctx("job", e))?;
    let (server, client) = pipe_pair().map_err(|e| ctx("tuberia", e))?;

    let guard = SPAWN_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    // Copia heredable del extremo del hijo, solo durante la creacion. La lista de handles
    // garantiza que el hijo no hereda ningun otro.
    let mut inheritable: HANDLE = std::ptr::null_mut();
    // SAFETY: handles validos; se crea una copia heredable propiedad de este proceso.
    w32::check(unsafe {
        k32::DuplicateHandle(k32::GetCurrentProcess(), client.as_raw_handle(), k32::GetCurrentProcess(), &mut inheritable, 0, 1, k32::DUPLICATE_SAME_ACCESS)
    })?;
    let inheritable = w32::owned_or_null(inheritable)?;
    drop(client);
    let child_pipe_value = inheritable.as_raw_handle() as usize;

    let mut vars: Vec<(OsString, OsString)> = Vec::new();
    for k in ["SystemRoot", "windir"] {
        if let Some(v) = std::env::var_os(k) {
            vars.push((k.into(), v));
        }
    }
    // CreateProcess exige que existan (ERROR_ENVVAR_NOT_FOUND) y reescribe algunas. Se dan con
    // un valor neutro para no entregar al hijo las rutas del perfil, que incluyen el usuario.
    for k in ["LOCALAPPDATA", "TEMP", "TMP", "USERPROFILE"] {
        vars.push((k.into(), sysdir.clone().into_os_string()));
    }
    vars.push((ENV_MARK.into(), "1".into()));
    vars.push((ENV_IPC.into(), child_pipe_value.to_string().into()));
    for (k, v) in &cfg.env {
        if k.eq_ignore_ascii_case(ENV_IPC) || k.eq_ignore_ascii_case(ENV_MARK) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "variable reservada"));
        }
        vars.push((k.clone(), v.clone()));
    }
    let env = env_block(&vars)?;

    let mut cmd = Vec::new();
    push_arg(&mut cmd, exe.as_os_str());
    for a in &cfg.args {
        push_arg(&mut cmd, a);
    }
    cmd.push(0);
    let exe_w = w32::wide(&exe)?;
    let cwd_w = w32::wide(&sysdir)?;

    // Valores apuntados por la lista de atributos: viven hasta despues de CreateProcess.
    let handle_list: [HANDLE; 1] = [inheritable.as_raw_handle()];
    let job_list: [HANDLE; 1] = [job.as_raw_handle()];
    let mut cap_sids = CapabilitySids::derive(&cfg.relax.capabilities).map_err(|e| ctx("capacidades", e))?;
    let mut caps = k32::SECURITY_CAPABILITIES {
        AppContainerSid: app.0,
        Capabilities: if cap_sids.list.is_empty() { std::ptr::null_mut() } else { cap_sids.list.as_mut_ptr() },
        CapabilityCount: cap_sids.list.len() as u32,
        Reserved: 0,
    };
    let mitigations: [u64; 2] = cfg.relax.mitigations();
    let child_policy: u32 = 1; // PROCESS_CREATION_CHILD_PROCESS_RESTRICTED
    let lpac_policy: u32 = 1; // PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT

    let mut attrs = AttrList::new(if cfg.less_privileged { 6 } else { 5 })?;
    attrs.set(k32::PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handle_list.as_ptr().cast(), size_of_val(&handle_list))?;
    attrs.set(k32::PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, (&raw mut caps).cast_const().cast(), size_of::<k32::SECURITY_CAPABILITIES>())?;
    attrs.set(k32::PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, mitigations.as_ptr().cast(), size_of_val(&mitigations))?;
    attrs.set(k32::PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, (&raw const child_policy).cast(), 4)?;
    attrs.set(k32::PROC_THREAD_ATTRIBUTE_JOB_LIST, job_list.as_ptr().cast(), size_of_val(&job_list))?;
    if cfg.less_privileged {
        attrs.set(k32::PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY, (&raw const lpac_policy).cast(), 4)?;
    }

    // SAFETY: estructuras a cero son validas para STARTUPINFOEXW.
    let mut si: k32::STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo.cb = size_of::<k32::STARTUPINFOEXW>() as u32;
    // Handles estandar nulos: el hijo no recibe la consola ni las tuberias del padre.
    si.StartupInfo.dwFlags = k32::STARTF_USESTDHANDLES;
    si.lpAttributeList = attrs.ptr();
    // SAFETY: se rellena por CreateProcessAsUserW.
    let mut pi: k32::PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // El hijo hereda el modo de error del padre al crearse: se pone el silencioso solo durante
    // la creacion (bajo SPAWN_LOCK), para que ningun fallo de carga anterior a su primera
    // instruccion abra un dialogo.
    let parent_mode = k32::SetErrorMode(k32::GetErrorMode() | QUIET_ERROR_MODE);
    // SAFETY: todos los punteros (lineas de comando, entorno, atributos y lo que estos
    // referencian) viven durante la llamada; el token es una restriccion del token propio.
    let ok = unsafe {
        k32::CreateProcessAsUserW(
            token.as_raw_handle(),
            exe_w.as_ptr(),
            cmd.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            k32::EXTENDED_STARTUPINFO_PRESENT | k32::CREATE_SUSPENDED | k32::CREATE_UNICODE_ENVIRONMENT | k32::DETACHED_PROCESS,
            env.as_ptr().cast(),
            cwd_w.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        )
    };
    let create_err = io::Error::last_os_error();
    k32::SetErrorMode(parent_mode);
    drop(attrs);
    drop(inheritable);
    drop(guard);
    if ok == 0 {
        return Err(ctx("CreateProcessAsUserW", create_err));
    }
    // SAFETY: handles nuevos devueltos por CreateProcessAsUserW, propiedad nuestra.
    let (process, thread) = unsafe { (OwnedHandle::from_raw_handle(pi.hProcess), OwnedHandle::from_raw_handle(pi.hThread)) };
    let child = SandboxedProcess { process, job, pid: pi.dwProcessId, main_tid: pi.dwThreadId };

    // Falla cerrado: comprobar desde fuera antes de dejar correr al hijo. Si algo no cuadra,
    // `child` se suelta y el proceso suspendido se termina.
    lock.lock_child(child.process.as_raw_handle(), thread.as_raw_handle()).map_err(|e| ctx("DACL del hijo", e))?;
    verify_child(&child, !cfg.relax.unrestricted_token)?;
    // SAFETY: hilo principal suspendido del hijo.
    if unsafe { k32::ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    let channel = Channel::from_pipe(server, cfg.limits)?;
    Ok((child, channel))
}

fn verify_child(child: &SandboxedProcess, want_restricted: bool) -> io::Result<()> {
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: handle de proceso con acceso completo; `raw` recibe un handle nuevo.
    w32::check(unsafe { k32::OpenProcessToken(child.process.as_raw_handle(), k32::TOKEN_QUERY, &mut raw) })?;
    let tok = w32::owned_or_null(raw)?;
    let th = tok.as_raw_handle();
    let app = token_u32(th, k32::TokenIsAppContainer)? != 0;
    // SAFETY: token valido con TOKEN_QUERY.
    let restricted = unsafe { k32::IsTokenRestricted(th) } != 0;
    let il = integrity_rid(th)?;
    let mut in_job = 0;
    // SAFETY: handles validos.
    w32::check(unsafe { k32::IsProcessInJob(child.process.as_raw_handle(), child.job.as_raw_handle(), &mut in_job) })?;
    if !app || (want_restricted && !restricted) || il > 0x1000 || in_job == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("sandbox incompleto (appcontainer={app}, restringido={restricted}, integridad=0x{il:x}, job={})", in_job != 0),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Lado del hijo
// ---------------------------------------------------------------------------------------

/// Si este proceso fue lanzado por [`launch`] (no prueba que este aislado: ver
/// [`verify_current`]).
pub fn is_sandboxed_child() -> bool {
    std::env::var_os(ENV_MARK).is_some()
}

static CHANNEL_TAKEN: AtomicBool = AtomicBool::new(false);

/// Toma el canal heredado del padre. Solo funciona una vez por proceso.
pub fn child_channel(limits: Limits) -> io::Result<Channel> {
    quiet_errors();
    let v = std::env::var(ENV_IPC).map_err(|_| io::Error::new(io::ErrorKind::NotFound, "sin canal heredado"))?;
    let value: usize = v.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "valor de canal invalido"))?;
    if value == 0 || CHANNEL_TAKEN.swap(true, Ordering::AcqRel) {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "canal ya tomado o invalido"));
    }
    let raw = value as HANDLE;
    let mut flags = 0u32;
    // SAFETY: solo consulta; si el valor no es un handle valido devuelve error.
    w32::check(unsafe { k32::GetHandleInformation(raw, &mut flags) })?;
    // SAFETY: el padre hereda exactamente este handle (lista de handles) y lo anuncia en la
    // variable; se toma posesion una sola vez gracias a CHANNEL_TAKEN.
    let h = unsafe { OwnedHandle::from_raw_handle(raw) };
    Channel::from_pipe(h, limits)
}

/// Estado de aislamiento del proceso actual.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SandboxStatus {
    pub app_container: bool,
    pub restricted_token: bool,
    /// RID de integridad: 0 untrusted, 0x1000 baja, 0x2000 media.
    pub integrity_rid: u32,
    pub in_job: bool,
    pub win32k_disabled: bool,
    pub dynamic_code_prohibited: bool,
    pub strict_handle_checks: bool,
    pub extension_points_disabled: bool,
    pub no_remote_images: bool,
    pub no_low_label_images: bool,
    pub prefer_system32: bool,
    pub child_processes_blocked: bool,
    pub microsoft_signed_only: bool,
    pub cfg: bool,
    pub force_relocate_images: bool,
    pub high_entropy_aslr: bool,
    pub font_loading_disabled: bool,
    /// Modo de error sin dialogos ([`QUIET_ERROR_MODE`]).
    pub quiet_errors: bool,
}

fn policy(p: i32) -> u32 {
    let mut v = [0u32; 2];
    // SAFETY: bufer de 8 bytes; las estructuras de politica consultadas ocupan 4 (u 8 en DEP).
    let ok = unsafe { k32::GetProcessMitigationPolicy(k32::GetCurrentProcess(), p, v.as_mut_ptr().cast(), if p == 0 { 8 } else { 4 }) };
    if ok == 0 { 0 } else { v[0] }
}

pub fn current_status() -> io::Result<SandboxStatus> {
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: pseudo-handle del proceso actual; `raw` recibe un handle nuevo.
    w32::check(unsafe { k32::OpenProcessToken(k32::GetCurrentProcess(), k32::TOKEN_QUERY, &mut raw) })?;
    let tok = w32::owned_or_null(raw)?;
    let th = tok.as_raw_handle();
    let mut in_job = 0;
    // SAFETY: job nulo pregunta por cualquier job.
    w32::check(unsafe { k32::IsProcessInJob(k32::GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) })?;
    let aslr = policy(k32::ProcessASLRPolicy);
    let image = policy(k32::ProcessImageLoadPolicy);
    Ok(SandboxStatus {
        app_container: token_u32(th, k32::TokenIsAppContainer)? != 0,
        // SAFETY: token valido con TOKEN_QUERY.
        restricted_token: unsafe { k32::IsTokenRestricted(th) } != 0,
        integrity_rid: integrity_rid(th)?,
        in_job: in_job != 0,
        win32k_disabled: policy(k32::ProcessSystemCallDisablePolicy) & 1 != 0,
        dynamic_code_prohibited: policy(k32::ProcessDynamicCodePolicy) & 1 != 0,
        strict_handle_checks: policy(k32::ProcessStrictHandleCheckPolicy) & 1 != 0,
        extension_points_disabled: policy(k32::ProcessExtensionPointDisablePolicy) & 1 != 0,
        no_remote_images: image & 1 != 0,
        no_low_label_images: image & 2 != 0,
        prefer_system32: image & 4 != 0,
        child_processes_blocked: policy(k32::ProcessChildProcessPolicy) & 1 != 0,
        microsoft_signed_only: policy(k32::ProcessSignaturePolicy) & 1 != 0,
        cfg: policy(k32::ProcessControlFlowGuardPolicy) & 1 != 0,
        force_relocate_images: aslr & 2 != 0,
        high_entropy_aslr: aslr & 4 != 0,
        font_loading_disabled: policy(k32::ProcessFontDisablePolicy) & 1 != 0,
        quiet_errors: k32::GetErrorMode() & QUIET_ERROR_MODE == QUIET_ERROR_MODE,
    })
}

/// Falla si el proceso actual no esta completamente aislado. El renderer debe llamarla
/// antes de procesar ninguna entrada.
pub fn verify_current() -> io::Result<SandboxStatus> {
    let s = current_status()?;
    let ok = s.app_container
        && s.restricted_token
        && s.integrity_rid <= 0x1000
        && s.in_job
        && s.win32k_disabled
        && s.dynamic_code_prohibited
        && s.strict_handle_checks
        && s.extension_points_disabled
        && s.quiet_errors
        && s.no_remote_images
        && s.child_processes_blocked;
    if ok { Ok(s) } else { Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("proceso no aislado: {s:?}"))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quoted(args: &[&str]) -> String {
        let mut c = Vec::new();
        for a in args {
            push_arg(&mut c, OsStr::new(a));
        }
        String::from_utf16(&c).unwrap()
    }

    #[test]
    fn command_line_quoting() {
        assert_eq!(quoted(&["a", "b c", ""]), r#"a "b c" """#);
        assert_eq!(quoted(&[r#"x"y"#]), r#""x\"y""#);
        assert_eq!(quoted(&[r"C:\dir with space\"]), r#""C:\dir with space\\""#);
        assert_eq!(quoted(&[r"a\\b"]), r"a\\b");
    }

    #[test]
    fn only_profile_races_are_retried() {
        for code in [2, 3, 31, 0x8007_0020u32 as i32, 0x8007_0002u32 as i32, 0x8007_0003u32 as i32, 0x8007_03FAu32 as i32] {
            assert!(transient(&ctx("paso", io::Error::from_raw_os_error(code)).to_string()), "{code}");
        }
        for code in [5, 87, 0x8007_0005u32 as i32] {
            assert!(!transient(&ctx("paso", io::Error::from_raw_os_error(code)).to_string()), "{code}");
        }
        assert!(!transient("sandbox incompleto (appcontainer=false)"));
    }

    #[test]
    fn env_block_rules() {
        let b = env_block(&[("B".into(), "2".into()), ("a".into(), "1".into())]).unwrap();
        assert_eq!(String::from_utf16(&b).unwrap(), "a=1\0B=2\0\0");
        assert!(env_block(&[("A=B".into(), "x".into())]).is_err());
    }

    #[test]
    fn only_the_strict_media_profile_gets_app_experience() {
        let has = |c: &SandboxConfig| c.relax.capabilities.iter().any(|k| k == LPAC_APP_EXPERIENCE);
        assert!(has(&media_config(MediaProfile::Strict)));
        assert!(!has(&media_config(MediaProfile::Extensions)));
        assert!(!has(&gpu_config()));
        assert!(!has(&SandboxConfig::default()));
        assert_eq!(gpu_config().relax.capabilities, ["registryRead"]);
    }

    #[test]
    fn relaxations_only_clear_their_own_mitigation() {
        assert_eq!(Relax::default().mitigations(), [MITIGATIONS_1, MITIGATIONS_2]);
        let all = Relax { win32k: true, dynamic_code: true, non_microsoft_binaries: true, ..Relax::default() }.mitigations();
        assert_eq!(MITIGATIONS_1 & !all[0], (1 << 28) | (1 << 36) | (1 << 44));
        assert_eq!(all[1], MITIGATIONS_2);
    }

    #[test]
    fn current_process_is_not_sandboxed() {
        let s = current_status().unwrap();
        assert!(!s.app_container);
        assert!(verify_current().is_err());
        assert!(child_channel(Limits::default()).is_err());
    }
}
