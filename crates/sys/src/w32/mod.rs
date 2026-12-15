//! Declaraciones FFI propias a Win32 y utilidades comunes.
//!
//! Solo `kernel32`, `advapi32` y `bcrypt` se enlazan de forma estatica: no importan
//! `user32`, de modo que un proceso con win32k desactivado puede cargarlas. Todo lo
//! grafico (user32, gdi32, dwmapi, imm32, shell32, comdlg32, userenv...) se resuelve en
//! tiempo de ejecucion con [`dll_api!`] y solo lo carga quien lo usa.

#![allow(non_snake_case, non_camel_case_types, clippy::upper_case_acronyms, dead_code)]

pub(crate) mod gui;
pub(crate) mod k32;

use std::ffi::{OsStr, c_void};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};

pub(crate) type HANDLE = *mut c_void;
pub(crate) type HWND = *mut c_void;
pub(crate) type HMODULE = *mut c_void;
pub(crate) type BOOL = i32;
pub(crate) type PSID = *mut c_void;
pub(crate) type HRESULT = i32;

pub(crate) const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;

/// Convierte a UTF-16 terminado en NUL. Falla si hay un NUL interior.
pub(crate) fn wide(s: impl AsRef<OsStr>) -> io::Result<Vec<u16>> {
    let mut v: Vec<u16> = s.as_ref().encode_wide().collect();
    if v.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "NUL interior"));
    }
    v.push(0);
    Ok(v)
}

/// UTF-16 sin terminador a `String` (sustituye unidades invalidas).
pub(crate) fn from_wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

/// Toma posesion de un HANDLE devuelto por una funcion que usa NULL como error.
pub(crate) fn owned_or_null(h: HANDLE) -> io::Result<OwnedHandle> {
    if h.is_null() {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: `h` es un handle valido recien devuelto por el sistema y nadie mas lo posee.
        Ok(unsafe { OwnedHandle::from_raw_handle(h) })
    }
}

/// Igual que [`owned_or_null`] para funciones que usan INVALID_HANDLE_VALUE como error.
pub(crate) fn owned_or_invalid(h: HANDLE) -> io::Result<OwnedHandle> {
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: `h` es un handle valido recien devuelto por el sistema y nadie mas lo posee.
        Ok(unsafe { OwnedHandle::from_raw_handle(h) })
    }
}

pub(crate) fn check(ok: BOOL) -> io::Result<()> {
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

pub(crate) fn check_hr(hr: HRESULT) -> io::Result<()> {
    if hr < 0 { Err(io::Error::from_raw_os_error(hr)) } else { Ok(()) }
}

/// Carga una DLL solo desde System32 (nunca desde el directorio de la aplicacion).
pub(crate) fn load_system_library(name: &str) -> io::Result<HMODULE> {
    let w = wide(name)?;
    // SAFETY: `w` es una cadena UTF-16 terminada en NUL que vive durante la llamada.
    let m = unsafe { k32::LoadLibraryExW(w.as_ptr(), std::ptr::null_mut(), k32::LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if m.is_null() { Err(io::Error::last_os_error()) } else { Ok(m) }
}

/// Resuelve un simbolo. `name` debe terminar en NUL.
pub(crate) fn proc_address(module: HMODULE, name: &str) -> io::Result<*mut c_void> {
    debug_assert!(name.ends_with('\0'));
    // SAFETY: `module` es un modulo cargado que nunca se descarga y `name` termina en NUL.
    let p = unsafe { k32::GetProcAddress(module, name.as_ptr()) };
    if p.is_null() {
        Err(io::Error::new(io::ErrorKind::Unsupported, format!("falta {}", name.trim_end_matches('\0'))))
    } else {
        Ok(p)
    }
}

/// Genera una tabla de funciones resuelta en tiempo de ejecucion desde una DLL de System32.
/// La DLL no se descarga nunca, por lo que los punteros son validos para siempre.
macro_rules! dll_api {
    ($vis:vis struct $name:ident from $dll:literal {
        $( fn $f:ident ( $($a:ident : $t:ty),* $(,)? ) $(-> $r:ty)? ; )*
    }) => {
        #[allow(non_snake_case)]
        $vis struct $name { $( pub $f: unsafe extern "system" fn($($t),*) $(-> $r)?, )* }
        impl $name {
            fn load() -> std::io::Result<Self> {
                let module = $crate::w32::load_system_library($dll)?;
                Ok(Self { $( $f: {
                    let p = $crate::w32::proc_address(module, concat!(stringify!($f), "\0"))?;
                    // SAFETY: el simbolo exportado tiene exactamente esta firma segun la
                    // documentacion de Win32, y la DLL queda cargada para siempre.
                    unsafe { std::mem::transmute::<*mut std::ffi::c_void, unsafe extern "system" fn($($t),*) $(-> $r)?>(p) }
                }, )* })
            }
            /// Tabla compartida del proceso; el error de carga se conserva.
            pub fn get() -> std::io::Result<&'static Self> {
                static CELL: std::sync::OnceLock<Result<$name, (std::io::ErrorKind, String)>> = std::sync::OnceLock::new();
                match CELL.get_or_init(|| Self::load().map_err(|e| (e.kind(), e.to_string()))) {
                    Ok(t) => Ok(t),
                    Err((k, m)) => Err(std::io::Error::new(*k, format!("{}: {}", $dll, m))),
                }
            }
        }
    };
}
pub(crate) use dll_api;

/// Bytes aleatorios del generador del sistema (CNG).
pub(crate) fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    let len = u32::try_from(buf.len()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: `buf` es escribible durante `len` bytes; algoritmo NULL con la bandera del
    // generador preferido del sistema es el uso documentado.
    let st = unsafe { k32::BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), len, 2) };
    if st < 0 { Err(io::Error::other(format!("BCryptGenRandom 0x{st:08x}"))) } else { Ok(()) }
}

pub(crate) fn random_u64() -> io::Result<u64> {
    let mut b = [0u8; 8];
    random_bytes(&mut b)?;
    Ok(u64::from_le_bytes(b))
}
