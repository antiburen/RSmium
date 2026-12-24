//! Sandbox del renderer: relanza el propio ejecutable dentro de un AppContainer sin
//! capacidades (propio de cada proceso, sin perfil), con token restringido, integridad baja,
//! job object y mitigaciones.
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
///
/// No lleva `lpacCom` (ni debe llevarlo sin una revision aparte): esa capacidad deja al proceso
/// activar servidores COM fuera de proceso, y algunos corren como SYSTEM o con el usuario
/// completo; cada uno seria superficie de ataque al alcance de un decodificador comprometido.
pub fn media_config(profile: MediaProfile) -> SandboxConfig {
    let mut capabilities = vec!["registryRead".to_string()];
    if profile == MediaProfile::Strict {
        capabilities.push(LPAC_APP_EXPERIENCE.into());
    }
    let relax = Relax { capabilities, unrestricted_token: profile == MediaProfile::Extensions, ..Relax::default() };
    // El nombre es solo diagnostico (cada proceso tiene su propio AppContainer); el de extensiones
    // se distingue porque carga codigo de terceros.
    let app_container = if profile == MediaProfile::Extensions { "RSmium.Medios.Extensiones" } else { "RSmium.Medios" };
    SandboxConfig { app_container: app_container.into(), less_privileged: profile == MediaProfile::Strict, relax, ..SandboxConfig::default() }
}

/// Configuracion del proceso de captura: el perfil de medios estricto sin
/// [`LPAC_APP_EXPERIENCE`], en su propio AppContainer. No lleva las capacidades de microfono ni
/// de camara: con ellas todavia no se ha comprobado que un aparato se abra ni que enumerarlos
/// funcione. Se comprueba con [`verify_current_media`]`(MediaProfile::Strict)`.
pub fn capture_config() -> SandboxConfig {
    let mut c = media_config(MediaProfile::Strict);
    c.app_container = "RSmium.Captura".into();
    c.relax.capabilities.retain(|k| k != LPAC_APP_EXPERIENCE);
    c
}

/// Como [`verify_current`], para un proceso de medios del perfil dado.
pub fn verify_current_media(profile: MediaProfile) -> io::Result<SandboxStatus> {
    let s = current_status()?;
    let ok = s.app_container
        && (s.less_privileged || profile == MediaProfile::Extensions)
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
        && s.less_privileged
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
const PROBE_RIGHTS: [(&str, u32, u32); 15] = [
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
    ("leer_permisos", k32::READ_CONTROL, k32::READ_CONTROL),
    ("cambiar_permisos", k32::WRITE_DAC, k32::WRITE_DAC),
    ("cambiar_dueno", k32::WRITE_OWNER, k32::WRITE_OWNER),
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

/// Como [`open_probe`], pero desde un proceso cualquiera del usuario de integridad baja (ver
/// [`as_low_integrity`]).
pub fn open_probe_low_integrity(id: u32, thread: bool) -> io::Result<Vec<(&'static str, bool)>> {
    as_low_integrity(|| open_probe(id, thread))
}

/// Ejecuta `f` como lo haria un proceso cualquiera del usuario de integridad baja: el hilo actual
/// se hace pasar por una copia del token del proceso con la etiqueta baja (el usuario completo,
/// sin AppContainer ni SID restrictivos) y vuelve a si mismo al acabar. Diagnostico para las
/// pruebas de aislamiento.
pub fn as_low_integrity<R>(f: impl FnOnce() -> R) -> io::Result<R> {
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: pseudo-handle del proceso actual; `raw` recibe un handle nuevo.
    w32::check(unsafe { k32::OpenProcessToken(k32::GetCurrentProcess(), k32::TOKEN_DUPLICATE | k32::TOKEN_QUERY, &mut raw) })?;
    let own = w32::owned_or_null(raw)?;
    let mut dup: HANDLE = std::ptr::null_mut();
    // SAFETY: token valido con TOKEN_DUPLICATE; `dup` recibe un handle nuevo.
    w32::check(unsafe {
        k32::DuplicateTokenEx(own.as_raw_handle(), k32::TOKEN_ALL_ACCESS, std::ptr::null(), k32::SecurityImpersonation, k32::TokenImpersonation, &mut dup)
    })?;
    let dup = w32::owned_or_null(dup)?;
    let low = SidBuf::well_known(k32::WinLowLabelSid)?;
    let label = k32::SID_AND_ATTRIBUTES { Sid: low.ptr(), Attributes: k32::SE_GROUP_INTEGRITY };
    // SAFETY: `TOKEN_MANDATORY_LABEL` es un `SID_AND_ATTRIBUTES`; el SID vive durante la llamada.
    w32::check(unsafe {
        k32::SetTokenInformation(dup.as_raw_handle(), k32::TokenIntegrityLevel, (&raw const label).cast(), size_of::<k32::SID_AND_ATTRIBUTES>() as u32)
    })?;
    // SAFETY: token de suplantacion valido para el hilo actual (NULL = este hilo).
    w32::check(unsafe { k32::SetThreadToken(std::ptr::null(), dup.as_raw_handle()) })?;
    let r = f();
    // SAFETY: deja de suplantar; no falla para un hilo que suplantaba.
    w32::check(unsafe { k32::RevertToSelf() })?;
    Ok(r)
}

/// Barre los PID de 8 a `max_pid` (de cuatro en cuatro, uno de cada `stride` empezando por
/// `first`) hasta que `stop` se active, como lo haria un proceso comprometido que busca vecinos.
/// Cada proceso que abre para leer memoria lo lee en `address` (la de un dato estatico del mismo
/// ejecutable, que con ASLR esta en la misma direccion en todos) y, si encuentra `want`, apunta
/// su PID. Diagnostico para las pruebas de aislamiento entre procesos del sandbox.
pub fn scan_read_probe(address: usize, want: &[u8], first: u32, stride: u32, max_pid: u32, stop: &std::sync::atomic::AtomicBool) -> Vec<u32> {
    let me = k32::GetCurrentProcessId();
    let mut hits = Vec::new();
    let mut buf = vec![0u8; want.len()];
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        let mut pid = 8 + 4 * first;
        while pid <= max_pid {
            if pid != me && !hits.contains(&pid) {
                // SAFETY: sin herencia; un PID invalido o sin derechos solo da NULL.
                let h = unsafe { k32::OpenProcess(k32::PROCESS_VM_READ | k32::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
                if let Ok(h) = w32::owned_or_null(h) {
                    let mut read = 0usize;
                    // SAFETY: `buf` tiene `want.len()` bytes; una direccion sin mapear solo da error.
                    let ok = unsafe { k32::ReadProcessMemory(h.as_raw_handle(), address as *const c_void, buf.as_mut_ptr().cast(), buf.len(), &mut read) };
                    if ok != 0 && read == want.len() && buf == want {
                        hits.push(pid);
                    }
                }
            }
            pid += 4 * stride.max(1);
        }
    }
    hits
}

/// Un evento y una seccion con nombre (`Local\rsm-vecino-<tag>-...`) creados sin descriptor,
/// como los crearia cualquier biblioteca del hijo. Diagnostico de las pruebas de aislamiento.
pub struct NamedProbe {
    event: OwnedHandle,
    _section: OwnedHandle,
}

fn probe_names(dir: &str, tag: &str) -> io::Result<(Vec<u16>, Vec<u16>)> {
    Ok((w32::wide(format!("Local\\{dir}rsm-vecino-{tag}-evento"))?, w32::wide(format!("Local\\{dir}rsm-vecino-{tag}-seccion"))?))
}

/// Directorio de objetos con nombre del AppContainer de este proceso, relativo al de la sesion
/// (`AppContainerNamedObjects\<SID de paquete>`): con el se nombran desde fuera sus objetos.
/// Diagnostico de las pruebas de aislamiento.
pub fn app_container_object_path() -> io::Result<String> {
    let mut buf = [0u16; 512];
    let mut needed = 0u32;
    // SAFETY: token y SID nulos son los de este proceso; `buf` tiene los elementos que se dicen.
    w32::check(unsafe { k32::GetAppContainerNamedObjectPath(std::ptr::null_mut(), std::ptr::null_mut(), buf.len() as u32, buf.as_mut_ptr(), &mut needed) })?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(String::from_utf16_lossy(&buf[..len]))
}

impl NamedProbe {
    pub fn create(tag: &str) -> io::Result<NamedProbe> {
        let (e, s) = probe_names("", tag)?;
        // SAFETY: nombres terminados en NUL; sin descriptor (el por defecto).
        let event = w32::owned_or_null(unsafe { k32::CreateEventW(std::ptr::null(), 1, 0, e.as_ptr()) })?;
        // SAFETY: seccion respaldada por el archivo de paginacion (-1), de 4 KiB.
        let section = w32::owned_or_null(unsafe { k32::CreateFileMappingW(-1isize as HANDLE, std::ptr::null(), k32::PAGE_READWRITE, 0, 4096, s.as_ptr()) })?;
        Ok(NamedProbe { event, _section: section })
    }
    /// Si la DACL del evento (la que hereda de su directorio) tiene alguna entrada para el usuario
    /// de este proceso.
    pub fn names_user(&self) -> io::Result<bool> {
        Ok(self.mask_of(&current_user()?)?.is_some())
    }
    /// La mascara que esa DACL da a `OWNER RIGHTS`, si lo nombra.
    pub fn owner_rights(&self) -> io::Result<Option<u32>> {
        self.mask_of(&SidBuf::well_known(k32::WinCreatorOwnerRightsSid)?)
    }
    fn mask_of(&self, sid: &SidBuf) -> io::Result<Option<u32>> {
        let mut dacl: *mut k32::ACL = std::ptr::null_mut();
        let mut sd: *mut c_void = std::ptr::null_mut();
        // SAFETY: handle propio con READ_CONTROL (lo creo este proceso); `dacl` apunta dentro de
        // `sd`, que se libera al final.
        let r = unsafe {
            k32::GetSecurityInfo(
                self.event.as_raw_handle(),
                k32::SE_KERNEL_OBJECT,
                k32::DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        if r != 0 {
            return Err(io::Error::from_raw_os_error(r as i32));
        }
        let mut found = None;
        // SAFETY: `dacl` es la DACL valida que devolvio GetSecurityInfo (o nula: sin DACL).
        let count = if dacl.is_null() { 0 } else { unsafe { (*dacl).AceCount } };
        for i in 0..u32::from(count) {
            let mut ace: *mut c_void = std::ptr::null_mut();
            // SAFETY: indice dentro de la ACL; `ace` apunta dentro de ella. Las ACE de permiso y
            // de denegacion llevan el SID tras la cabecera (4 bytes) y la mascara (4).
            if unsafe { k32::GetAce(dacl, i, &mut ace) } != 0 && unsafe { k32::EqualSid(ace.cast::<u8>().add(8).cast(), sid.ptr()) } != 0 {
                // SAFETY: la mascara esta tras la cabecera, alineada a 4.
                found = Some(unsafe { ace.cast::<u32>().add(1).read() });
            }
        }
        // SAFETY: bloque reservado por GetSecurityInfo.
        unsafe { k32::LocalFree(sd) };
        Ok(found)
    }
    /// Si este proceso abre el evento y la seccion de otro que hizo `create(tag)`, aunque solo sea
    /// para esperar el uno y leer la otra.
    pub fn open(tag: &str) -> (bool, bool) {
        NamedProbe::open_in("", tag)
    }
    /// Como [`open`](Self::open), desde fuera del AppContainer de quien los creo: `dir` es su
    /// [`app_container_object_path`].
    pub fn open_in(dir: &str, tag: &str) -> (bool, bool) {
        let dir = if dir.is_empty() { String::new() } else { format!("{dir}\\") };
        let Ok((e, s)) = probe_names(&dir, tag) else { return (false, false) };
        // SAFETY: nombres terminados en NUL; sin herencia.
        let event = unsafe { k32::OpenEventW(k32::SYNCHRONIZE, 0, e.as_ptr()) };
        // SAFETY: igual.
        let section = unsafe { k32::OpenFileMappingW(k32::FILE_MAP_READ, 0, s.as_ptr()) };
        (w32::owned_or_null(event).is_ok(), w32::owned_or_null(section).is_ok())
    }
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
    /// Nombre del tipo de AppContainer, para diagnostico. No comparte nada entre procesos: cada
    /// hijo recibe un SID de paquete aleatorio y su propio espacio de nombres de objetos, sin
    /// perfil (ver `PrivateNamespace`).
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

    /// Comparte `memory` con este proceso; el valor devuelto es valido en el.
    pub fn share(&self, memory: &crate::ipc::SharedMemory, access: crate::ipc::SharedAccess) -> io::Result<crate::ipc::SharedHandle> {
        memory.share_with(self.process.as_handle(), access)
    }

    /// Tiempo de CPU que lleva gastado el proceso, con todos sus hilos.
    pub fn cpu_time(&self) -> io::Result<Duration> {
        crate::process::cpu_time(self.process.as_handle())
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
    /// cada proceso del sandbox (`Sid::GenerateRandomSid`): ningun otro proceso lo tiene. Es
    /// defensa en profundidad: por si solo no aisla nada (un perfil sin SID restrictivos ni lo
    /// lleva); lo que separa a los vecinos es que la DACL no nombra nada que compartan.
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
    /// SID de paquete de AppContainer aleatorio (`S-1-15-2-` y siete subautoridades, como los
    /// que Windows deriva de un nombre): cada proceso del sandbox tiene el suyo, sin perfil.
    /// Por eso ningun ACL puede nombrar un SID de paquete fijo: no lo tendria ningun hijo.
    fn random_package() -> io::Result<SidBuf> {
        let mut b = SidBuf([0; 17]);
        // Revision 1, 8 subautoridades, autoridad 15 (SECURITY_APP_PACKAGE_AUTHORITY, el ultimo
        // de sus 6 bytes big endian), primera subautoridad 2 (SECURITY_APP_PACKAGE_BASE_RID).
        b.0[0] = 1 | (8 << 8);
        b.0[1] = 15 << 24;
        b.0[2] = 2;
        for i in 0..7 {
            b.0[3 + i] = w32::random_u64()? as u32;
        }
        // SAFETY: el bufer esta alineado y tiene sitio para un SID de 8 subautoridades.
        if unsafe { k32::IsValidSid(b.ptr()) } == 0 {
            return Err(io::Error::other("SID de paquete aleatorio no valido"));
        }
        Ok(b)
    }
    fn ptr(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }
    /// Forma `S-1-15-2-...` de un SID de [`SidBuf::random_package`].
    fn package_string(&self) -> String {
        let subs: Vec<String> = self.0[2..10].iter().map(u32::to_string).collect();
        format!("S-1-15-{}", subs.join("-"))
    }
}

/// Espacio de nombres de objetos propio de un hijo: el directorio
/// `\Sessions\<n>\AppContainerNamedObjects\<SID de paquete>` que Windows le asigna por su
/// SID, con lo que espera dentro (`Local` y `Session` apuntando a el, `Global` y `RPC Control`).
///
/// Como el SID de paquete es aleatorio y no hay perfil, nadie mas crea ese directorio: lo crea el
/// navegador, y sus handles pasan al token del hijo (`NtCreateLowBoxToken`), que los mantiene
/// vivos lo que viva el token. Son objetos temporales del nucleo: si el navegador se cae no queda
/// nada (ni registro ni archivos, a diferencia de un perfil de AppContainer). Es lo que hace
/// Chromium con sus tokens lowbox (`CreateLowBoxObjectDirectory`).
///
/// Con un AppContainer con nombre compartido por todos los procesos del mismo tipo, su directorio
/// (creado por Windows) deja crear a cualquiera y hereda el SID del paquete: un evento o una
/// seccion con nombre de un renderer lo abria cualquier otro renderer.
struct PrivateNamespace(Vec<OwnedHandle>);

impl PrivateNamespace {
    fn create(package: &SidBuf) -> io::Result<PrivateNamespace> {
        let mut session = 0u32;
        // SAFETY: `session` recibe el valor.
        w32::check(unsafe { k32::ProcessIdToSessionId(k32::GetCurrentProcessId(), &mut session) })?;
        let base = format!("\\Sessions\\{session}\\AppContainerNamedObjects\\{}", package.package_string());
        let mut out = vec![nt_object(std::ptr::null_mut(), &base, None)?];
        let root = out[0].as_raw_handle();
        out.push(nt_object(root, "RPC Control", None)?);
        out.push(nt_object(root, "Global", None)?);
        out.push(nt_object(root, "Local", Some(&base))?);
        out.push(nt_object(root, "Session", Some(&base))?);
        // Se crean con la DACL por defecto del navegador (que si puede crear dentro) y despues se
        // cierran como Windows cierra el de un perfil, pero sin nada compartido: SYSTEM y el
        // navegador del todo; el hijo solo recorre, consulta y crea. Lo que cree hereda acceso
        // completo para SYSTEM, el SID de logon (para las comprobaciones normal y restringida del
        // token del hijo, que lo lleva en las dos) y su SID de paquete (para la de AppContainer):
        // asi el hijo vuelve a abrir sus propios objetos, y ningun vecino pasa la de AppContainer,
        // porque su SID de paquete es otro. El usuario no: con el SID de logon basta, y sin el un
        // proceso del mismo usuario en otra sesion de logon tampoco los abre. Sin SID de logon (no
        // deberia faltar en una sesion interactiva) se usa `Everyone`, con el mismo limite.
        let system = SidBuf::well_known(k32::WinLocalSystemSid)?;
        let everyone = SidBuf::well_known(k32::WinWorldSid)?;
        let user = current_user()?;
        let logon = current_logon()?;
        let shared = logon.as_ref().unwrap_or(&everyone);
        let child = k32::DIRECTORY_QUERY | k32::DIRECTORY_TRAVERSE | k32::DIRECTORY_CREATE_OBJECT | k32::DIRECTORY_CREATE_SUBDIRECTORY;
        let inherit = k32::OBJECT_INHERIT_ACE | k32::CONTAINER_INHERIT_ACE | k32::INHERIT_ONLY_ACE;
        let all = k32::GENERIC_ALL;
        let dacl = LockdownDacl::with_aces(&[
            (system.ptr(), all, 0),
            (user.ptr(), all, 0),
            (shared.ptr(), child, 0),
            (package.ptr(), child, 0),
            (system.ptr(), all, inherit),
            (shared.ptr(), all, inherit),
            (package.ptr(), all, inherit),
        ])?;
        for h in &out {
            dacl.apply(h.as_raw_handle())?;
        }
        Ok(PrivateNamespace(out))
    }
    fn handles(&self) -> Vec<HANDLE> {
        self.0.iter().map(|h| h.as_raw_handle()).collect()
    }
}

/// Crea un directorio (o, con `link`, un enlace simbolico) del espacio de objetos del nucleo, sin
/// nombre permanente: desaparece al cerrarse el ultimo handle.
fn nt_object(root: HANDLE, path: &str, link: Option<&str>) -> io::Result<OwnedHandle> {
    let name: Vec<u16> = path.encode_utf16().collect();
    let name_us = k32::UNICODE_STRING { Length: (name.len() * 2) as u16, MaximumLength: (name.len() * 2) as u16, Buffer: name.as_ptr() };
    let oa = k32::OBJECT_ATTRIBUTES {
        Length: size_of::<k32::OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: root,
        ObjectName: &name_us,
        Attributes: k32::OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut h: HANDLE = std::ptr::null_mut();
    let status = match link {
        // SAFETY: estructuras validas que viven durante la llamada; `h` recibe un handle nuevo.
        None => unsafe { k32::NtCreateDirectoryObject(&mut h, k32::DIRECTORY_ALL_ACCESS, &oa) },
        Some(target) => {
            let t: Vec<u16> = target.encode_utf16().collect();
            let t_us = k32::UNICODE_STRING { Length: (t.len() * 2) as u16, MaximumLength: (t.len() * 2) as u16, Buffer: t.as_ptr() };
            // SAFETY: igual; el destino vive durante la llamada (el nucleo lo copia).
            unsafe { k32::NtCreateSymbolicLinkObject(&mut h, k32::SYMBOLIC_LINK_ALL_ACCESS, &oa, &t_us) }
        }
    };
    if status < 0 {
        return Err(io::Error::other(format!("{path}: NTSTATUS {status:#x}")));
    }
    w32::owned_or_null(h)
}

/// SID de logon de este proceso, si lo tiene.
fn current_logon() -> io::Result<Option<SidBuf>> {
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: pseudo-handle del proceso actual; `raw` recibe un handle nuevo.
    w32::check(unsafe { k32::OpenProcessToken(k32::GetCurrentProcess(), k32::TOKEN_QUERY, &mut raw) })?;
    let token = w32::owned_or_null(raw)?;
    let buf = token_info(token.as_raw_handle(), k32::TokenGroups)?;
    for g in token_groups(&buf) {
        if g.Attributes & k32::SE_GROUP_LOGON_ID == k32::SE_GROUP_LOGON_ID {
            return copy_sid(g.Sid).map(Some);
        }
    }
    Ok(None)
}

/// Copia un SID a un [`SidBuf`].
fn copy_sid(sid: PSID) -> io::Result<SidBuf> {
    let len = sid_len(sid) as usize;
    if len > size_of::<SidBuf>() {
        return Err(io::Error::other("SID demasiado largo"));
    }
    let mut b = SidBuf([0; 17]);
    // SAFETY: `sid` apunta a un SID valido de `len` bytes; caben en `b`.
    unsafe { std::ptr::copy_nonoverlapping(sid.cast::<u8>(), b.0.as_mut_ptr().cast::<u8>(), len) };
    Ok(b)
}

/// SID del usuario de este proceso.
fn current_user() -> io::Result<SidBuf> {
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: pseudo-handle del proceso actual; `raw` recibe un handle nuevo.
    w32::check(unsafe { k32::OpenProcessToken(k32::GetCurrentProcess(), k32::TOKEN_QUERY, &mut raw) })?;
    let token = w32::owned_or_null(raw)?;
    let buf = token_info(token.as_raw_handle(), k32::TokenUser)?;
    // SAFETY: TOKEN_USER empieza por SID_AND_ATTRIBUTES.
    let user = unsafe { buf.as_ptr().cast::<k32::SID_AND_ATTRIBUTES>().read() };
    // `user.Sid` apunta dentro de `buf`, que sigue vivo.
    copy_sid(user.Sid)
}

/// Token lowbox (de AppContainer) del hijo a partir de su token restringido: el SID de paquete
/// propio, sus capacidades y los handles de su espacio de nombres (que el token conserva).
///
/// `NtCreateLowBoxToken` (ntdll) no esta documentada. Es la que usa el camino lowbox de Chromium
/// (`sandbox/win`: `CreateLowBoxToken`, con el directorio de `CreateLowBoxObjectDirectory`) desde
/// Windows 8, y la que usa por dentro `CreateProcess` con `SECURITY_CAPABILITIES`. Probada en
/// Windows 11 10.0.26300. Si falla (o si algun dia desaparece), devuelve error y [`launch`] no
/// lanza al hijo: falla cerrado, no se cae a un sandbox menor.
fn lowbox_token(base: &OwnedHandle, package: &SidBuf, caps: &CapabilitySids, ns: &PrivateNamespace) -> io::Result<OwnedHandle> {
    let handles = ns.handles();
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: token base valido; SID y listas validos durante la llamada (el nucleo los copia y
    // duplica los handles); lista de capacidades nula si esta vacia (si no, falla).
    let status = unsafe {
        k32::NtCreateLowBoxToken(
            &mut raw,
            base.as_raw_handle(),
            k32::TOKEN_ALL_ACCESS,
            std::ptr::null(),
            package.ptr(),
            caps.list.len() as u32,
            if caps.list.is_empty() { std::ptr::null() } else { caps.list.as_ptr() },
            handles.len() as u32,
            handles.as_ptr(),
        )
    };
    if status < 0 {
        return Err(io::Error::other(format!("NtCreateLowBoxToken: NTSTATUS {status:#x}")));
    }
    w32::owned_or_null(raw)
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
/// Devuelve tambien las DACL con las que se cierra el hijo ([`LockdownDacl::lock_child`]), como
/// `SetLockdownDefaultDacl` + `AddRestrictingRandomSid` de Chromium: la de su proceso y su hilo
/// inicial (SYSTEM, el usuario completo, que es el navegador, y el SID aleatorio) y la de lo que
/// cree despues (la misma sin el usuario: el navegador no abre nada de eso). Ni RESTRICTED, ni
/// logon (los comparten todos los procesos del sandbox), ni el SID del paquete (aunque ya es
/// propio de cada proceso): cuando los procesos de un perfil compartian AppContainer, con ellos
/// un renderer podia abrir otro renderer (o una GPU la otra) y leer su memoria. Otro proceso del
/// sandbox no pasa ni la comprobacion del AppContainer (su SID de paquete no esta en la DACL) ni
/// la restringida (su SID aleatorio es otro); `sys/tests/sandbox_vecinos.rs` lo comprueba con
/// cada perfil.
///
/// La DACL por defecto de este token es otra, la que hereda el objeto token del hijo al crearse:
/// tiene que dejar al hijo leer su propio token (`current_status`), y con la de arriba no podria.
/// Esa si nombra lo compartido, pero para abrir el token de otro proceso hace falta antes abrir
/// el proceso, que la DACL de arriba impide.
fn restricted_token(app_sid: PSID, with_lists: bool) -> io::Result<(OwnedHandle, LockdownDacl, LockdownDacl)> {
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
    // Se aplican al hijo ya creado (ver `LockdownDacl::lock_child`).
    let lock = LockdownDacl::new(&[system.ptr(), user.Sid, own.ptr()])?;
    let default = LockdownDacl::new(&[system.ptr(), own.ptr()])?;
    Ok((new_token, lock, default))
}

/// La DACL de [`restricted_token`]: copia los SID, asi que vive sola.
struct LockdownDacl(Vec<u32>);

impl LockdownDacl {
    fn new(sids: &[PSID]) -> io::Result<LockdownDacl> {
        Self::with_aces(&sids.iter().map(|&s| (s, k32::GENERIC_ALL, 0)).collect::<Vec<_>>())
    }
    /// ACE de permiso: SID, mascara y banderas de herencia.
    ///
    /// A las pedidas se anade siempre una para `OWNER RIGHTS` (S-1-3-4) sin ningun derecho. El dueno
    /// de lo que crean el navegador y sus hijos es el usuario, y sin esa entrada Windows le concede
    /// `READ_CONTROL` y `WRITE_DAC` aunque la DACL no lo nombre: un proceso suyo de integridad baja
    /// los pedia sobre un hijo recien nacido y el handle le seguia valiendo. Cambiar despues el dueno a
    /// SYSTEM pide un privilegio que un usuario normal no tiene (`ERROR_INVALID_OWNER`). La entrada
    /// se hereda: tambien la llevan los objetos que se creen dentro de un directorio.
    fn with_aces(aces: &[(PSID, u32, u32)]) -> io::Result<LockdownDacl> {
        let owner = SidBuf::well_known(k32::WinCreatorOwnerRightsSid)?;
        let mut aces = aces.to_vec();
        aces.push((owner.ptr(), 0, k32::OBJECT_INHERIT_ACE | k32::CONTAINER_INHERIT_ACE));
        let acl_len: u32 = 8 + aces.iter().map(|&(s, _, _)| 8 + sid_len(s)).sum::<u32>();
        let mut acl = vec![0u32; (acl_len as usize).div_ceil(4)];
        let acl_ptr = acl.as_mut_ptr().cast::<k32::ACL>();
        // SAFETY: `acl` tiene `acl_len` bytes alineados a 4.
        w32::check(unsafe { k32::InitializeAcl(acl_ptr, acl_len, k32::ACL_REVISION) })?;
        for &(s, mask, flags) in &aces {
            // SAFETY: ACL inicializada con espacio para cada ACE; `s` es un SID valido.
            w32::check(unsafe { k32::AddAccessAllowedAceEx(acl_ptr, k32::ACL_REVISION, flags, mask, s) })?;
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
    /// Al crear un proceso de AppContainer, Windows anade el SID del paquete a su DACL por defecto;
    /// en un perfil sin SID restrictivos (medios con extensiones) eso basta para que otro proceso
    /// del mismo AppContainer abra lo que cree. Se quita antes de dejarlo correr.
    ///
    /// El proceso y su hilo nacen con una DACL que solo nombra a SYSTEM ([`ChildDescriptor`]);
    /// aqui reciben primero la etiqueta media y despues esta DACL, que deja entrar al usuario: en
    /// ese orden ningun proceso del usuario de integridad baja tiene un instante en que la DACL
    /// le deje pasar y la etiqueta aun no le cierre el paso.
    ///
    /// `default` pasa a ser la DACL por defecto del token del hijo, la de los hilos y objetos sin
    /// nombre que cree. Esos no llevan la etiqueta media, asi que no puede nombrar al usuario.
    fn lock_child(&self, default: &LockdownDacl, process: HANDLE, thread: HANDLE) -> io::Result<()> {
        let mut raw: HANDLE = std::ptr::null_mut();
        // SAFETY: handle de proceso con acceso completo; `raw` recibe un handle nuevo.
        w32::check(unsafe { k32::OpenProcessToken(process, k32::TOKEN_ADJUST_DEFAULT | k32::TOKEN_QUERY, &mut raw) })?;
        let tok = w32::owned_or_null(raw)?;
        default.set_default(tok.as_raw_handle())?;
        let label = medium_label()?;
        set_label(process, &label)?;
        set_label(thread, &label)?;
        self.apply(process)?;
        self.apply(thread)
    }
}

/// Descriptor con el que nacen el proceso hijo y su hilo inicial (`psa` y `tsa` de
/// `CreateProcessAsUserW`): una DACL que solo nombra a SYSTEM (y `OWNER RIGHTS` sin derechos, ver
/// [`LockdownDacl::with_aces`]). Si el proceso naciera con la DACL
/// por defecto y se cerrara despues, un vecino que barriera PIDs podria abrirlo en ese hueco y el
/// handle le seguiria valiendo (se midio: la memoria de 39 de 300 renderers). Tampoco puede nacer
/// con la DACL final, que deja entrar al usuario: la etiqueta de integridad no puede ir aqui (una
/// SACL al crear pide `SeSecurityPrivilege`), y hasta que la pone [`LockdownDacl::lock_child`] un
/// proceso del usuario de integridad baja lo abria (206 de 600 en la revision). El navegador no
/// necesita la DACL: `CreateProcessAsUserW` le devuelve handles con todo el acceso.
///
/// Salvo en un caso: si el token del hijo tiene al usuario habilitado (sin SID restrictivos ni
/// grupos de solo denegacion: medios con extensiones) el hijo tambien es dueno de lo suyo, y con
/// la entrada de `OWNER RIGHTS` Windows quita `WRITE_DAC` y `WRITE_OWNER` a esos handles (se
/// midio: 0x13FFFF), de modo que `lock_child` no podria cerrarlo. Ese hijo nace con `owner` como
/// dueno. Cambiarlo despues pide un privilegio, pero al crear el proceso Windows lo acepta; si
/// algun dia no, `launch` falla y el hijo no corre.
struct ChildDescriptor {
    sd: [u64; k32::SECURITY_DESCRIPTOR_LEN / 8],
}

impl ChildDescriptor {
    /// `dacl` y el SID de `owner` tienen que vivir mientras se use el descriptor.
    fn new(dacl: &LockdownDacl, owner: Option<PSID>) -> io::Result<Box<ChildDescriptor>> {
        let mut d = Box::new(ChildDescriptor { sd: [0; k32::SECURITY_DESCRIPTOR_LEN / 8] });
        let sd = d.sd.as_mut_ptr().cast::<c_void>();
        // SAFETY: bufer de SECURITY_DESCRIPTOR_LEN bytes alineado a 8; la ACL y el SID los
        // conserva el llamador.
        unsafe {
            w32::check(k32::InitializeSecurityDescriptor(sd, k32::SECURITY_DESCRIPTOR_REVISION))?;
            w32::check(k32::SetSecurityDescriptorDacl(sd, 1, dacl.ptr(), 0))?;
            if let Some(owner) = owner {
                w32::check(k32::SetSecurityDescriptorOwner(sd, owner, 0))?;
            }
        }
        Ok(d)
    }
    fn attributes(&mut self) -> k32::SECURITY_ATTRIBUTES {
        k32::SECURITY_ATTRIBUTES { nLength: size_of::<k32::SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: self.sd.as_mut_ptr().cast(), bInheritHandle: 0 }
    }
}

/// Perfiles de AppContainer que creaban versiones anteriores (uno por tipo de proceso, compartido
/// por todos los de ese tipo). Ya no se usan: cada hijo tiene su AppContainer sin perfil.
pub const LEGACY_PROFILES: [&str; 5] = ["RSmium.Renderer", "RSmium.Medios", "RSmium.Medios.Extensiones", "RSmium.Gpu", "RSmium.Gpu.Incognito"];

/// Borra los perfiles de [`LEGACY_PROFILES`] (sus claves del registro y su carpeta en
/// `%LOCALAPPDATA%\Packages`). Solo esos nombres exactos, nunca por patron; uno que no existe no
/// es error (Windows devuelve exito). Devuelve los que no se pudieron borrar, con su error.
pub fn remove_legacy_profiles() -> io::Result<Vec<(&'static str, io::Error)>> {
    let api = Userenv::get()?;
    let mut failed = Vec::new();
    for name in LEGACY_PROFILES {
        let w = w32::wide(name)?;
        // SAFETY: nombre terminado en NUL.
        if let Err(e) = w32::check_hr(unsafe { (api.DeleteAppContainerProfile)(w.as_ptr()) }) {
            failed.push((name, e));
        }
    }
    Ok(failed)
}

/// Etiqueta de integridad media con `NO_READ_UP | NO_WRITE_UP | NO_EXECUTE_UP` para el proceso
/// y el hilo inicial del hijo: deja fuera a cualquier otro proceso del usuario de integridad
/// baja, que la DACL dejaria pasar por el usuario (sin `NO_EXECUTE_UP` aun podria terminarlo,
/// que para un proceso es un derecho de ejecucion). El navegador, de integridad media, si llega.
fn medium_label() -> io::Result<Vec<u32>> {
    let medium = SidBuf::well_known(k32::WinMediumLabelSid)?;
    let len = 8 + 8 + sid_len(medium.ptr());
    let mut sacl = vec![0u32; (len as usize).div_ceil(4)];
    let p = sacl.as_mut_ptr().cast::<k32::ACL>();
    // SAFETY: `sacl` tiene `len` bytes alineados a 4, con sitio para la ACE de etiqueta.
    w32::check(unsafe { k32::InitializeAcl(p, len, k32::ACL_REVISION) })?;
    let policy = k32::SYSTEM_MANDATORY_LABEL_NO_WRITE_UP | k32::SYSTEM_MANDATORY_LABEL_NO_READ_UP | k32::SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP;
    // SAFETY: ACL inicializada; el SID se copia.
    w32::check(unsafe { k32::AddMandatoryAce(p, k32::ACL_REVISION, 0, policy, medium.ptr()) })?;
    Ok(sacl)
}

fn set_label(object: HANDLE, sacl: &[u32]) -> io::Result<()> {
    // SAFETY: handle valido con WRITE_OWNER; la ACL vive durante la llamada.
    let r = unsafe {
        k32::SetSecurityInfo(
            object,
            k32::SE_KERNEL_OBJECT,
            k32::LABEL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            sacl.as_ptr().cast(),
        )
    };
    if r == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(r as i32)) }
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

/// Fallos pasajeros al crear el hijo. Vienen de cuando los hijos usaban un perfil de
/// AppContainer compartido (otro navegador que arrancaba lo estaba tocando); ya no hay perfil,
/// pero se conservan por si CreateProcessAsUserW los da con el equipo saturado.
fn transient(text: &str) -> bool {
    // 31 (ERROR_GEN_FAILURE) y 0x80070020 (ERROR_SHARING_VIOLATION): vistos con el equipo
    // saturado; al repetirlo funciona.
    ["os error 2)", "os error 3)", "os error 31)", "os error -2147024864)", "os error -2147024894)", "os error -2147024893)", "os error -2147023878)"]
        .iter()
        .any(|c| text.ends_with(c))
}

/// Lanza el propio ejecutable aislado. Devuelve el proceso y el extremo del canal del padre.
///
/// Reintenta solo los fallos pasajeros ([`transient`]); cada intento pasa por todas las
/// comprobaciones, de modo que sigue fallando cerrado.
pub fn launch(cfg: &SandboxConfig) -> io::Result<(SandboxedProcess, Channel)> {
    launch_probed(cfg, &mut |_, _| {})
}

/// Como [`launch`], y llama a `before_lock(pid, tid)` en cada intento con el hijo recien creado,
/// suspendido y todavia con la DACL de nacimiento. Diagnostico para las pruebas de aislamiento:
/// lo que se comprueba en ese punto no depende de acertar una carrera.
pub fn launch_probed(cfg: &SandboxConfig, before_lock: &mut dyn FnMut(u32, u32)) -> io::Result<(SandboxedProcess, Channel)> {
    let mut tries = 0u32;
    loop {
        match launch_once(cfg, before_lock) {
            Err(e) if tries < 8 && transient(&e.to_string()) => {
                tries += 1;
                // Espera creciente y distinta en cada proceso, para no volver a coincidir.
                std::thread::sleep(Duration::from_millis(u64::from(25 * tries + std::process::id() % 40)));
            }
            r => return r,
        }
    }
}

fn valid_kind(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn launch_once(cfg: &SandboxConfig, before_lock: &mut dyn FnMut(u32, u32)) -> io::Result<(SandboxedProcess, Channel)> {
    let exe = std::env::current_exe()?;
    let sysdir = crate::system::system_directory()?;
    if !valid_kind(&cfg.app_container) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "nombre de AppContainer invalido"));
    }
    // Cada proceso su AppContainer: SID de paquete aleatorio y espacio de nombres propio.
    let package = SidBuf::random_package().map_err(|e| ctx("AppContainer", e))?;
    let namespace = PrivateNamespace::create(&package).map_err(|e| ctx("espacio de nombres", e))?;
    let (restricted, lock, default_dacl) = restricted_token(package.ptr(), !cfg.relax.unrestricted_token).map_err(|e| ctx("token restringido", e))?;
    let cap_sids = CapabilitySids::derive(&cfg.relax.capabilities).map_err(|e| ctx("capacidades", e))?;
    let token = lowbox_token(&restricted, &package, &cap_sids, &namespace).map_err(|e| ctx("token de AppContainer", e))?;
    drop(restricted);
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
    let mitigations: [u64; 2] = cfg.relax.mitigations();
    let child_policy: u32 = 1; // PROCESS_CREATION_CHILD_PROCESS_RESTRICTED
    let lpac_policy: u32 = 1; // PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT

    // Sin PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES: el token ya es de AppContainer (y con esa
    // lista Windows exigiria un perfil). La politica de LPAC si se aplica a un token lowbox: anade
    // al token del hijo el atributo `WIN://NOALLAPPPKG` (lo comprueba `lpac_attribute`).
    let mut attrs = AttrList::new(if cfg.less_privileged { 5 } else { 4 })?;
    attrs.set(k32::PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handle_list.as_ptr().cast(), size_of_val(&handle_list))?;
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
    let system = SidBuf::well_known(k32::WinLocalSystemSid).map_err(|e| ctx("SID de SYSTEM", e))?;
    let birth = LockdownDacl::new(&[system.ptr()]).map_err(|e| ctx("DACL de nacimiento", e))?;
    let owner = cfg.relax.unrestricted_token.then_some(system.ptr());
    let mut descriptor = ChildDescriptor::new(&birth, owner).map_err(|e| ctx("descriptor del hijo", e))?;
    let child_sa = descriptor.attributes();
    let parent_mode = k32::SetErrorMode(k32::GetErrorMode() | QUIET_ERROR_MODE);
    // SAFETY: todos los punteros (lineas de comando, entorno, atributos y lo que estos
    // referencian) viven durante la llamada; el token es una restriccion del token propio.
    let ok = unsafe {
        k32::CreateProcessAsUserW(
            token.as_raw_handle(),
            exe_w.as_ptr(),
            cmd.as_mut_ptr(),
            &child_sa,
            &child_sa,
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

    before_lock(child.pid, child.main_tid);
    // Falla cerrado: comprobar desde fuera antes de dejar correr al hijo. Si algo no cuadra,
    // `child` se suelta y el proceso suspendido se termina.
    lock.lock_child(&default_dacl, child.process.as_raw_handle(), thread.as_raw_handle()).map_err(|e| ctx("DACL del hijo", e))?;
    verify_child(&child, !cfg.relax.unrestricted_token, cfg.less_privileged)?;
    // SAFETY: hilo principal suspendido del hijo.
    if unsafe { k32::ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    let channel = Channel::from_pipe(server, cfg.limits)?;
    Ok((child, channel))
}

/// Lo que se comprueba del hijo antes de dejarlo correr; `want_lpac`: se pidio LPAC
/// (`less_privileged`), y sin el atributo en el token el hijo veria lo de "ALL APPLICATION
/// PACKAGES" (antes solo lo notaban las pruebas de medios).
#[derive(Clone, Copy)]
struct ChildCheck {
    app: bool,
    restricted: bool,
    lpac: bool,
    il: u32,
    in_job: bool,
}

impl ChildCheck {
    fn ok(&self, want_restricted: bool, want_lpac: bool) -> bool {
        self.app && (!want_restricted || self.restricted) && (!want_lpac || self.lpac) && self.il <= 0x1000 && self.in_job
    }
}

fn verify_child(child: &SandboxedProcess, want_restricted: bool, want_lpac: bool) -> io::Result<()> {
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
    let check = ChildCheck { app, restricted, lpac: has_lpac_attribute(th)?, il, in_job: in_job != 0 };
    if !check.ok(want_restricted, want_lpac) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("sandbox incompleto (appcontainer={app}, restringido={restricted}, lpac={}, integridad=0x{il:x}, job={})", check.lpac, check.in_job),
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
    /// AppContainer de privilegios reducidos (LPAC): el token lleva `WIN://NOALLAPPPKG`.
    pub less_privileged: bool,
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

/// Si el token lleva el atributo de seguridad `WIN://NOALLAPPPKG` (LPAC: los ACE de "ALL
/// APPLICATION PACKAGES" no le valen).
fn has_lpac_attribute(token: HANDLE) -> io::Result<bool> {
    const NAME: &str = "WIN://NOALLAPPPKG";
    let buf = match token_info(token, k32::TokenSecurityAttributes) {
        Ok(b) => b,
        Err(_) => return Ok(false),
    };
    // TOKEN_SECURITY_ATTRIBUTES_INFORMATION: version y reservado (u16), cuantos (u32) y el
    // puntero a la tabla de TOKEN_SECURITY_ATTRIBUTE_V1 (40 bytes; el nombre, un UNICODE_STRING,
    // al principio). Todo dentro de `buf`.
    if buf.len() < 2 {
        return Ok(false);
    }
    let count = (buf[0] >> 32) as usize;
    let table = buf[1] as *const u8;
    let range = buf.as_ptr() as usize..buf.as_ptr() as usize + buf.len() * 8;
    for i in 0..count {
        let entry = table.wrapping_add(i * 40);
        if !range.contains(&(entry as usize)) || !range.contains(&(entry as usize + 39)) {
            return Ok(false);
        }
        // SAFETY: la entrada esta dentro de `buf` (comprobado) y alineada a 8.
        let name = unsafe { entry.cast::<k32::UNICODE_STRING>().read() };
        let len = usize::from(name.Length) / 2;
        let start = name.Buffer as usize;
        if len != NAME.len() || !range.contains(&start) || !range.contains(&(start + len * 2 - 1)) {
            continue;
        }
        // SAFETY: el texto esta dentro de `buf` (comprobado).
        let text = unsafe { std::slice::from_raw_parts(name.Buffer, len) };
        if NAME.encode_utf16().eq(text.iter().copied()) {
            return Ok(true);
        }
    }
    Ok(false)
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
        less_privileged: has_lpac_attribute(th)?,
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
    if renderer_isolated(&s) { Ok(s) } else { Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("proceso no aislado: {s:?}"))) }
}

/// Lo que exige [`verify_current`]: tambien LPAC, que el renderer siempre pide.
fn renderer_isolated(s: &SandboxStatus) -> bool {
    s.app_container
        && s.less_privileged
        && s.restricted_token
        && s.integrity_rid <= 0x1000
        && s.in_job
        && s.win32k_disabled
        && s.dynamic_code_prohibited
        && s.strict_handle_checks
        && s.extension_points_disabled
        && s.quiet_errors
        && s.no_remote_images
        && s.child_processes_blocked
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

    /// Sin el atributo de LPAC, un hijo que lo pidio no arranca, y un renderer sin el no se da
    /// por aislado (antes solo lo notaban las pruebas de medios).
    #[test]
    fn lpac_is_required_where_it_was_asked() {
        let good = ChildCheck { app: true, restricted: true, lpac: true, il: 0x1000, in_job: true };
        assert!(good.ok(true, true));
        let no_lpac = ChildCheck { lpac: false, ..good };
        assert!(!no_lpac.ok(true, true));
        assert!(no_lpac.ok(true, false), "medios con extensiones no piden LPAC");
        let full = SandboxStatus {
            app_container: true,
            less_privileged: true,
            restricted_token: true,
            integrity_rid: 0x1000,
            in_job: true,
            win32k_disabled: true,
            dynamic_code_prohibited: true,
            strict_handle_checks: true,
            extension_points_disabled: true,
            quiet_errors: true,
            no_remote_images: true,
            child_processes_blocked: true,
            ..SandboxStatus::default()
        };
        assert!(renderer_isolated(&full));
        assert!(!renderer_isolated(&SandboxStatus { less_privileged: false, ..full }));
    }

    #[test]
    fn current_process_is_not_sandboxed() {
        let s = current_status().unwrap();
        assert!(!s.app_container);
        assert!(verify_current().is_err());
        assert!(child_channel(Limits::default()).is_err());
    }

    /// Los perfiles que dejaban versiones anteriores se borran (registro y carpeta), y volver a
    /// borrar lo que ya no existe no es un fallo.
    #[test]
    fn los_perfiles_antiguos_se_borran() {
        let api = Userenv::get().unwrap();
        let name = LEGACY_PROFILES[4];
        let w = w32::wide(name).unwrap();
        let mut sid: PSID = std::ptr::null_mut();
        // SAFETY: cadenas terminadas en NUL; sin capacidades; el SID se libera con FreeSid.
        let hr = unsafe { (api.CreateAppContainerProfile)(w.as_ptr(), w.as_ptr(), w.as_ptr(), std::ptr::null(), 0, &mut sid) };
        if !sid.is_null() {
            // SAFETY: SID devuelto por CreateAppContainerProfile.
            unsafe { k32::FreeSid(sid) };
        }
        const HR_ALREADY_EXISTS: i32 = 0x8007_00B7u32 as i32;
        assert!(hr == 0 || hr == HR_ALREADY_EXISTS, "{hr:#x}");
        let folder = std::path::Path::new(&std::env::var_os("LOCALAPPDATA").unwrap()).join("Packages").join(name.to_ascii_lowercase());
        assert!(folder.exists(), "{folder:?}");
        let failed = remove_legacy_profiles().unwrap();
        assert!(failed.is_empty(), "{failed:?}");
        assert!(!folder.exists(), "{folder:?}");
        assert!(remove_legacy_profiles().unwrap().is_empty());
    }
}
