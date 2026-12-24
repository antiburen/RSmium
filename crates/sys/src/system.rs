//! Sistema: memoria global, aviso de memoria baja, carpetas, instancia unica, escritura
//! atomica de archivos, tema del sistema y apertura de esquemas externos.

use crate::w32::gui::{self, Ole32, Shell32};
use crate::w32::{self, k32};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::Duration;

w32::dll_api! { struct Wtsapi32 from "wtsapi32.dll" {
    fn WTSQuerySessionInformationW(server: w32::HANDLE, session: u32, class: i32, buffer: *mut *mut u32, len: *mut u32) -> i32;
    fn WTSFreeMemory(p: *mut u32);
}}

/// Si la sesion de este proceso esta desconectada (sin pantalla ni escritorio remoto que la
/// muestre). Entonces Windows puede no componer lo que DirectComposition pone en una ventana
/// nueva hasta que se vuelve a conectar. La sesion 0, la de los servicios, nunca cuenta como
/// desconectada.
pub fn session_disconnected() -> bool {
    const CURRENT_SESSION: u32 = u32::MAX;
    const SESSION_INFO_EX: i32 = 25;
    const DISCONNECTED: u32 = 4; // WTSDisconnected
    let Ok(api) = Wtsapi32::get() else { return false };
    let (mut info, mut len) = (std::ptr::null_mut::<u32>(), 0u32);
    // SAFETY: las dos salidas son escribibles; NULL es este equipo.
    if unsafe { (api.WTSQuerySessionInformationW)(std::ptr::null_mut(), CURRENT_SESSION, SESSION_INFO_EX, &mut info, &mut len) } == 0 || info.is_null() {
        return false;
    }
    // WTSINFOEXW de nivel 1: Level (0), relleno, SessionId (8) y SessionState (12).
    // SAFETY: con al menos 16 bytes devueltos, los cuatro `u32` estan dentro del bloque.
    let disconnected = len >= 16 && unsafe { *info == 1 && *info.add(2) != 0 && *info.add(3) == DISCONNECTED };
    // SAFETY: bloque que devolvio la consulta.
    unsafe { (api.WTSFreeMemory)(info) };
    disconnected
}

/// Memoria fisica del sistema en bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryStatus {
    pub total_physical: u64,
    pub available_physical: u64,
    /// Porcentaje de memoria fisica en uso (0-100).
    pub load_percent: u32,
}

pub fn memory_status() -> io::Result<MemoryStatus> {
    let mut s = k32::MEMORYSTATUSEX { dwLength: size_of::<k32::MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: `s` es escribible y lleva su tamano.
    w32::check(unsafe { k32::GlobalMemoryStatusEx(&mut s) })?;
    Ok(MemoryStatus { total_physical: s.ullTotalPhys, available_physical: s.ullAvailPhys, load_percent: s.dwMemoryLoad })
}

/// Espacio del volumen que contiene `dir`, en bytes: (libre para este usuario, total).
pub fn disk_space(dir: &Path) -> io::Result<(u64, u64)> {
    let w = w32::wide(dir.as_os_str())?;
    let (mut free, mut total, mut all_free) = (0u64, 0u64, 0u64);
    // SAFETY: `w` termina en NUL y las tres salidas son escribibles.
    w32::check(unsafe { k32::GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, &mut all_free) })?;
    Ok((free, total))
}

/// Version de Windows: (mayor, menor, compilacion). `None` si no se pudo leer.
pub fn windows_version() -> Option<(u32, u32, u32)> {
    let mut v = k32::OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<k32::OSVERSIONINFOW>() as u32,
        dwMajorVersion: 0,
        dwMinorVersion: 0,
        dwBuildNumber: 0,
        dwPlatformId: 0,
        szCSDVersion: [0; 128],
    };
    // SAFETY: `v` es escribible y lleva su tamano.
    let status = unsafe { k32::RtlGetVersion(&mut v) };
    (status == 0).then_some((v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber))
}

/// Aviso del sistema de memoria fisica baja.
#[derive(Debug)]
pub struct LowMemoryMonitor {
    handle: OwnedHandle,
}

impl LowMemoryMonitor {
    pub fn new() -> io::Result<LowMemoryMonitor> {
        // SAFETY: llamada sin punteros.
        let h = unsafe { k32::CreateMemoryResourceNotification(k32::LowMemoryResourceNotification) };
        Ok(LowMemoryMonitor { handle: w32::owned_or_null(h)? })
    }

    /// Estado actual.
    pub fn is_low(&self) -> io::Result<bool> {
        let mut b = 0;
        // SAFETY: handle valido y `b` escribible.
        w32::check(unsafe { k32::QueryMemoryResourceNotification(self.handle.as_raw_handle(), &mut b) })?;
        Ok(b != 0)
    }

    /// Espera hasta que la memoria este baja o pase `timeout`. Devuelve si esta baja.
    /// Pensado para un hilo de vigilancia; `None` espera sin limite.
    pub fn wait(&self, timeout: Option<Duration>) -> io::Result<bool> {
        let ms = timeout.map_or(k32::INFINITE, |d| u32::try_from(d.as_millis()).unwrap_or(k32::INFINITE - 1).min(k32::INFINITE - 1));
        // SAFETY: handle valido.
        match unsafe { k32::WaitForSingleObject(self.handle.as_raw_handle(), ms) } {
            k32::WAIT_OBJECT_0 => Ok(true),
            k32::WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

/// Carpeta System32.
pub fn system_directory() -> io::Result<PathBuf> {
    let mut buf = [0u16; 512];
    // SAFETY: `buf` es escribible durante su longitud.
    let n = unsafe { k32::GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&buf[..n])))
}

/// Si `path` empieza por la letra de una unidad fija y local (`C:\...` o `\\?\C:\...`): no de
/// red, ni extraible, ni optica. Una ruta de otra forma no lo es.
pub fn on_fixed_drive(path: &Path) -> bool {
    let Some(Component::Prefix(p)) = path.components().next() else { return false };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = p.kind() else { return false };
    let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: cadena terminada en NUL que vive durante la llamada.
    unsafe { k32::GetDriveTypeW(root.as_ptr()) == k32::DRIVE_FIXED }
}

/// Carpeta de datos locales del usuario (FOLDERID_LocalAppData), consultada al sistema.
pub fn local_data_dir() -> io::Result<PathBuf> {
    let shell = Shell32::get()?;
    let ole = Ole32::get()?;
    let mut p: *mut u16 = std::ptr::null_mut();
    // SAFETY: GUID constante valido; `p` recibe una cadena que hay que liberar con CoTaskMemFree.
    let hr = unsafe { (shell.SHGetKnownFolderPath)(&gui::FOLDERID_LOCAL_APP_DATA, 0, std::ptr::null_mut(), &mut p) };
    let result = if hr < 0 || p.is_null() {
        Err(io::Error::from_raw_os_error(hr))
    } else {
        let mut n = 0usize;
        // SAFETY: el sistema devuelve una cadena terminada en NUL; se recorre hasta el NUL.
        while unsafe { *p.add(n) } != 0 && n < 32_768 {
            n += 1;
        }
        // SAFETY: `n` unidades validas leidas arriba.
        let s = unsafe { std::slice::from_raw_parts(p, n) };
        Ok(PathBuf::from(OsString::from_wide(s)))
    };
    if !p.is_null() {
        // SAFETY: memoria reservada por SHGetKnownFolderPath para el llamante.
        unsafe { (ole.CoTaskMemFree)(p.cast()) };
    }
    result
}

/// Garantia de instancia unica en la sesion del usuario. Mientras viva, otra llamada a
/// [`SingleInstance::acquire`] con el mismo identificador devuelve `None`.
#[derive(Debug)]
pub struct SingleInstance {
    _mutex: OwnedHandle,
}

impl SingleInstance {
    /// `app_id`: solo letras, digitos, `.`, `-` y `_` (maximo 100).
    pub fn acquire(app_id: &str) -> io::Result<Option<SingleInstance>> {
        if app_id.is_empty() || app_id.len() > 100 || !app_id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "identificador invalido"));
        }
        let name = w32::wide(format!("Local\\{app_id}.single-instance"))?;
        // SAFETY: nombre valido terminado en NUL; sin atributos (DACL por defecto del usuario).
        let h = unsafe { k32::CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        let err = io::Error::last_os_error();
        let handle = w32::owned_or_null(h)?;
        if err.raw_os_error() == Some(k32::ERROR_ALREADY_EXISTS) {
            return Ok(None);
        }
        Ok(Some(SingleInstance { _mutex: handle }))
    }
}

/// Escribe `data` en `path` de forma atomica: archivo temporal en la misma carpeta,
/// volcado a disco y sustitucion con un solo renombrado. Ante un fallo, `path` conserva
/// su contenido anterior.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = write_temp(path, data)?;
    let result = rename_over(&tmp, path);
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Un temporal junto a `path` con `data`, ya en disco.
pub(crate) fn write_temp(path: &Path, data: &[u8]) -> io::Result<PathBuf> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let name = path.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "ruta sin nombre"))?;
    let mut tmp_name = OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".{:016x}.tmp", w32::random_u64()?));
    let tmp = dir.join(tmp_name);
    let written = File::create_new(&tmp).and_then(|mut f| {
        f.write_all(data)?;
        f.sync_all()
    });
    match written {
        Ok(()) => Ok(tmp),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Renombra `from` sobre `to`, sustituyendolo, sin volver hasta que esta en disco.
pub(crate) fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    let from = w32::wide(from)?;
    let to = w32::wide(to)?;
    // SAFETY: rutas validas terminadas en NUL.
    w32::check(unsafe { k32::MoveFileExW(from.as_ptr(), to.as_ptr(), k32::MOVEFILE_REPLACE_EXISTING | k32::MOVEFILE_WRITE_THROUGH) })
}

/// Idiomas maximos que se devuelven.
const MAX_LANGUAGES: usize = 64;
/// Unidades UTF-16 maximas de la lista de idiomas.
const MAX_LANGUAGE_UNITS: u32 = 16 * 1024;

/// Idiomas que el usuario prefiere para la interfaz segun Windows, del mas al menos
/// preferido, como etiquetas BCP 47 (`es-ES`, `en-US`...). Con ellos la aplicacion decide
/// en que idioma mostrarse y cual pide a los sitios.
pub fn preferred_languages() -> io::Result<Vec<String>> {
    let (mut count, mut len) = (0u32, 0u32);
    // SAFETY: con bufer nulo solo se escribe el tamano necesario en `len`.
    w32::check(unsafe { k32::GetUserPreferredUILanguages(k32::MUI_LANGUAGE_NAME, &mut count, std::ptr::null_mut(), &mut len) })?;
    if len == 0 {
        return Ok(Vec::new());
    }
    if len > MAX_LANGUAGE_UNITS {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "lista de idiomas demasiado larga"));
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` es escribible durante `len` unidades.
    w32::check(unsafe { k32::GetUserPreferredUILanguages(k32::MUI_LANGUAGE_NAME, &mut count, buf.as_mut_ptr(), &mut len) })?;
    buf.truncate(len as usize);
    Ok(parse_multi_sz(&buf))
}

/// Lista `a\0b\0\0` a cadenas, sin vacias ni repetidas.
fn parse_multi_sz(buf: &[u16]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in buf.split(|&c| c == 0).filter(|p| !p.is_empty()) {
        let s = String::from_utf16_lossy(part);
        if !out.contains(&s) && out.len() < MAX_LANGUAGES {
            out.push(s);
        }
    }
    out
}

/// Si el usuario prefiere el tema oscuro para aplicaciones.
pub fn prefers_dark_theme() -> bool {
    let key = w32::wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").unwrap_or_default();
    let val = w32::wide("AppsUseLightTheme").unwrap_or_default();
    let mut data: u32 = 1;
    let mut len = 4u32;
    // SAFETY: cadenas terminadas en NUL; `data` tiene 4 bytes y se pide un DWORD.
    let r = unsafe {
        k32::RegGetValueW(k32::HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), k32::RRF_RT_REG_DWORD, std::ptr::null_mut(), (&raw mut data).cast(), &mut len)
    };
    r == 0 && data == 0
}

/// Motivo por el que se rechaza un URL externo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalUrlError {
    Empty,
    TooLong,
    NoScheme,
    ControlCharacter,
    /// Esquema que abriria archivos locales, ejecutables o el espacio de nombres del shell.
    ForbiddenScheme,
}

/// Longitud maxima de un URL externo.
pub const MAX_EXTERNAL_URL: usize = 2048;

/// Valida un URL para [`open_external`]: un esquema explicito (de al menos dos letras, para
/// no confundirlo con una unidad), sin caracteres de control y fuera de la lista prohibida.
/// Devuelve el esquema en minusculas.
pub fn validate_external_url(url: &str) -> Result<String, ExternalUrlError> {
    if url.is_empty() {
        return Err(ExternalUrlError::Empty);
    }
    if url.len() > MAX_EXTERNAL_URL {
        return Err(ExternalUrlError::TooLong);
    }
    if url.chars().any(|c| c.is_control() || c == ' ' || c == '"') {
        return Err(ExternalUrlError::ControlCharacter);
    }
    let colon = url.find(':').ok_or(ExternalUrlError::NoScheme)?;
    let scheme = &url[..colon];
    let valid = scheme.len() >= 2 && scheme.as_bytes()[0].is_ascii_alphabetic() && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    if !valid {
        return Err(ExternalUrlError::NoScheme);
    }
    let scheme = scheme.to_ascii_lowercase();
    const FORBIDDEN: &[&str] = &[
        "file",
        "shell",
        "javascript",
        "vbscript",
        "data",
        "about",
        "res",
        "mk",
        "its",
        "ms-its",
        "hcp",
        "search-ms",
        "search",
        "ms-msdt",
        "ms-officecmd",
        "ms-appinstaller",
        "ms-cxh",
        "ms-cxh-full",
        "jar",
    ];
    if FORBIDDEN.contains(&scheme.as_str()) {
        return Err(ExternalUrlError::ForbiddenScheme);
    }
    Ok(scheme)
}

/// Abre `url` en la aplicacion registrada por el sistema para su esquema. El llamante es
/// responsable de haber pedido confirmacion al usuario.
pub fn open_external(url: &str) -> io::Result<()> {
    validate_external_url(url).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("{e:?}")))?;
    let shell = Shell32::get()?;
    let verb = w32::wide("open")?;
    let file = w32::wide(url)?;
    // SAFETY: estructura inicializada a cero con su tamano; las cadenas viven durante la llamada.
    let mut info: gui::SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<gui::SHELLEXECUTEINFOW>() as u32;
    info.fMask = 0x100; // SEE_MASK_NOASYNC
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.nShow = 1;
    // SAFETY: `info` es valida y sus punteros viven durante la llamada.
    w32::check(unsafe { (shell.ShellExecuteExW)(&mut info) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory() {
        let s = memory_status().unwrap();
        assert!(s.total_physical > 0 && s.available_physical <= s.total_physical);
        let m = LowMemoryMonitor::new().unwrap();
        let _ = m.is_low().unwrap();
        let _ = m.wait(Some(Duration::from_millis(1))).unwrap();
    }

    #[test]
    fn languages() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(parse_multi_sz(&w("es-ES\0en-US\0es-ES\0\0")), ["es-ES", "en-US"]);
        assert!(parse_multi_sz(&w("\0\0")).is_empty());
        let langs = preferred_languages().unwrap();
        assert!(!langs.is_empty());
        assert!(langs.iter().all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')), "{langs:?}");
    }

    #[test]
    fn local_data() {
        let p = local_data_dir().unwrap();
        assert!(p.is_absolute() && p.is_dir(), "{p:?}");
    }

    #[test]
    fn single_instance() {
        let id = format!("rsm-sys-test-{}", w32::random_u64().unwrap());
        let a = SingleInstance::acquire(&id).unwrap();
        assert!(a.is_some());
        assert!(SingleInstance::acquire(&id).unwrap().is_none());
        drop(a);
        assert!(SingleInstance::acquire(&id).unwrap().is_some());
        assert!(SingleInstance::acquire("a\\b").is_err());
    }

    #[test]
    fn atomic_write() {
        let dir = std::env::temp_dir().join(format!("rsm-sys-aw-{}", w32::random_u64().unwrap()));
        std::fs::create_dir(&dir).unwrap();
        let f = dir.join("datos.json");
        write_atomic(&f, b"uno").unwrap();
        write_atomic(&f, b"dos").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"dos");
        assert!(write_atomic(&dir.join("no-existe").join("x"), b"x").is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "sin temporales sueltos");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn external_urls() {
        assert_eq!(validate_external_url("mailto:a@b.c").unwrap(), "mailto");
        assert_eq!(validate_external_url("Zoommtg:join?x=1").unwrap(), "zoommtg");
        assert_eq!(validate_external_url("file:///c:/x"), Err(ExternalUrlError::ForbiddenScheme));
        assert_eq!(validate_external_url("C:\\Windows\\x.exe"), Err(ExternalUrlError::NoScheme));
        assert_eq!(validate_external_url("shell:startup"), Err(ExternalUrlError::ForbiddenScheme));
        assert_eq!(validate_external_url("ms-msdt:/id"), Err(ExternalUrlError::ForbiddenScheme));
        assert_eq!(validate_external_url("calc.exe"), Err(ExternalUrlError::NoScheme));
        assert_eq!(validate_external_url("a b:c"), Err(ExternalUrlError::ControlCharacter));
        assert_eq!(validate_external_url("x\n:y"), Err(ExternalUrlError::ControlCharacter));
        assert_eq!(validate_external_url(""), Err(ExternalUrlError::Empty));
        assert_eq!(validate_external_url(&"a".repeat(3000)), Err(ExternalUrlError::TooLong));
        // No se prueba open_external: abriria una aplicacion del usuario.
    }

    #[test]
    fn theme_query_does_not_fail() {
        let _ = prefers_dark_theme();
    }
}
