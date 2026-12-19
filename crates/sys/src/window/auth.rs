//! Comprobacion de identidad del usuario de Windows antes de mostrar un secreto (como hace
//! Chrome al mostrar o exportar contrasenas): el dialogo de credenciales del sistema limitado al
//! usuario actual y la comprobacion de lo que escribe con `LogonUserW`.
//!
//! [`ReauthPrompt::config`] prepara el dialogo sin mostrarlo (las pruebas solo llegan ahi);
//! [`ReauthPrompt::show`] lo muestra y espera al usuario. Si el sistema no ofrece el dialogo,
//! [`available`] es `false` y quien lo usa no debe revelar nada.

use super::Window;
use crate::w32::gui::Ole32;
use crate::w32::{BOOL, HANDLE, HWND, dll_api};
use std::ffi::c_void;
use std::io;

/// Solo el usuario que tiene abierta la sesion.
pub const CREDUIWIN_ENUMERATE_CURRENT_USER: u32 = 0x200;
/// Credenciales empaquetadas protegidas (como las pide Chrome).
const CRED_PACK_PROTECTED_CREDENTIALS: u32 = 0x1;
const LOGON32_LOGON_NETWORK: u32 = 3;
const LOGON32_PROVIDER_DEFAULT: u32 = 0;
const ERROR_CANCELLED: u32 = 1223;
/// Longitudes maximas de CredUI (`CREDUI_MAX_CAPTION_LENGTH`, `CREDUI_MAX_MESSAGE_LENGTH`).
pub const MAX_CAPTION: usize = 128;
pub const MAX_MESSAGE: usize = 1024;
/// Unidades UTF-16 de los buferes de usuario, dominio y contrasena.
const FIELD_UNITS: usize = 1024;

#[repr(C)]
struct CredUiInfoW {
    cb_size: u32,
    hwnd_parent: HWND,
    psz_message_text: *const u16,
    psz_caption_text: *const u16,
    hbm_banner: HANDLE,
}

dll_api! { struct CredUi from "credui.dll" {
    fn CredUIPromptForWindowsCredentialsW(info: *const CredUiInfoW, auth_error: u32, auth_package: *mut u32, in_buf: *const c_void, in_size: u32, out_buf: *mut *mut c_void, out_size: *mut u32, save: *mut BOOL, flags: u32) -> u32;
    fn CredUnPackAuthenticationBufferW(flags: u32, buf: *const c_void, size: u32, user: *mut u16, user_len: *mut u32, domain: *mut u16, domain_len: *mut u32, password: *mut u16, password_len: *mut u32) -> BOOL;
    fn CredUIParseUserNameW(user: *const u16, name: *mut u16, name_len: u32, domain: *mut u16, domain_len: u32) -> u32;
}}

dll_api! { struct Logon from "advapi32.dll" {
    fn LogonUserW(user: *const u16, domain: *const u16, password: *const u16, logon_type: u32, provider: u32, token: *mut HANDLE) -> BOOL;
}}

dll_api! { struct Kernel from "kernel32.dll" {
    fn CloseHandle(h: HANDLE) -> BOOL;
}}

/// El sistema ofrece el dialogo de credenciales y la comprobacion.
pub fn available() -> bool {
    CredUi::get().is_ok() && Logon::get().is_ok() && Ole32::get().is_ok()
}

/// Resultado de pedir la credencial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reauth {
    /// El usuario escribio la credencial correcta de su cuenta.
    Verified,
    Cancelled,
    /// Credencial incorrecta o que no se puede comprobar (p. ej. solo PIN).
    Failed,
}

/// Dialogo de comprobacion de identidad.
#[derive(Debug, Clone)]
pub struct ReauthPrompt {
    pub caption: String,
    pub message: String,
}

/// Lo que se le pasara al sistema, ya validado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptConfig {
    pub caption: Vec<u16>,
    pub message: Vec<u16>,
    pub flags: u32,
    /// Paquete de autenticacion de entrada (0: el que elija el sistema).
    pub auth_package: u32,
    /// Casilla de «recordar»: nunca.
    pub save_checkbox: bool,
}

fn wide_limited(s: &str, max: usize) -> io::Result<Vec<u16>> {
    if s.contains('\0') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "NUL interior"));
    }
    let mut v: Vec<u16> = s.encode_utf16().take(max - 1).collect();
    v.push(0);
    Ok(v)
}

/// Borra un bufer con escrituras que el compilador no puede quitar.
fn wipe(buf: &mut [u16]) {
    for c in buf.iter_mut() {
        // SAFETY: `c` es una referencia valida y alineada dentro de `buf`.
        unsafe { std::ptr::write_volatile(c, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

impl ReauthPrompt {
    /// Prepara el dialogo sin mostrarlo.
    pub fn config(&self) -> io::Result<PromptConfig> {
        Ok(PromptConfig {
            caption: wide_limited(&self.caption, MAX_CAPTION)?,
            message: wide_limited(&self.message, MAX_MESSAGE)?,
            flags: CREDUIWIN_ENUMERATE_CURRENT_USER,
            auth_package: 0,
            save_checkbox: false,
        })
    }

    /// Muestra el dialogo (modal para `owner`) y comprueba la credencial. Bloquea hasta que el
    /// usuario responde: nunca se llama en las pruebas.
    pub fn show(&self, owner: Option<&Window>) -> io::Result<Reauth> {
        let cfg = self.config()?;
        let ui = CredUi::get()?;
        let logon = Logon::get()?;
        let ole = Ole32::get()?;
        let info = CredUiInfoW {
            cb_size: size_of::<CredUiInfoW>() as u32,
            hwnd_parent: owner.map_or(std::ptr::null_mut(), |w| w.hwnd()),
            psz_message_text: cfg.message.as_ptr(),
            psz_caption_text: cfg.caption.as_ptr(),
            hbm_banner: std::ptr::null_mut(),
        };
        let mut package = cfg.auth_package;
        let mut out: *mut c_void = std::ptr::null_mut();
        let mut out_size = 0u32;
        // SAFETY: `info` y sus cadenas viven durante la llamada; sin bufer de entrada ni casilla
        // de guardar; el sistema reserva `out` con CoTaskMemAlloc.
        let r = unsafe {
            (ui.CredUIPromptForWindowsCredentialsW)(&info, 0, &mut package, std::ptr::null(), 0, &mut out, &mut out_size, std::ptr::null_mut(), cfg.flags)
        };
        if r == ERROR_CANCELLED {
            return Ok(Reauth::Cancelled);
        }
        if r != 0 || out.is_null() {
            return Ok(Reauth::Failed);
        }
        let mut user = vec![0u16; FIELD_UNITS];
        let mut domain = vec![0u16; FIELD_UNITS];
        let mut password = vec![0u16; FIELD_UNITS];
        let (mut ul, mut dl, mut pl) = (FIELD_UNITS as u32, FIELD_UNITS as u32, FIELD_UNITS as u32);
        // SAFETY: `out` es el bufer de `out_size` bytes que devolvio el sistema; los de salida
        // tienen las longitudes indicadas (en unidades UTF-16).
        let ok = unsafe {
            (ui.CredUnPackAuthenticationBufferW)(
                CRED_PACK_PROTECTED_CREDENTIALS,
                out,
                out_size,
                user.as_mut_ptr(),
                &mut ul,
                domain.as_mut_ptr(),
                &mut dl,
                password.as_mut_ptr(),
                &mut pl,
            )
        };
        // SAFETY: `out` tiene `out_size` bytes escribibles; se borra y se devuelve una sola vez.
        unsafe {
            let bytes = std::slice::from_raw_parts_mut(out.cast::<u8>(), out_size as usize);
            for b in bytes.iter_mut() {
                std::ptr::write_volatile(b, 0);
            }
            (ole.CoTaskMemFree)(out);
        }
        let verdict = if ok == 0 {
            Reauth::Failed
        } else {
            let mut name = vec![0u16; FIELD_UNITS];
            let mut dom = vec![0u16; FIELD_UNITS];
            user[FIELD_UNITS - 1] = 0;
            // SAFETY: `user` termina en NUL; los buferes de salida tienen esas longitudes.
            let parsed = unsafe { (ui.CredUIParseUserNameW)(user.as_ptr(), name.as_mut_ptr(), FIELD_UNITS as u32, dom.as_mut_ptr(), FIELD_UNITS as u32) } == 0;
            let (n, d) = if parsed { (&name, &dom) } else { (&user, &domain) };
            password[FIELD_UNITS - 1] = 0;
            let mut token: HANDLE = std::ptr::null_mut();
            // SAFETY: cadenas UTF-16 terminadas en NUL que viven durante la llamada.
            let logged = unsafe {
                (logon.LogonUserW)(
                    n.as_ptr(),
                    if d[0] == 0 { std::ptr::null() } else { d.as_ptr() },
                    password.as_ptr(),
                    LOGON32_LOGON_NETWORK,
                    LOGON32_PROVIDER_DEFAULT,
                    &mut token,
                )
            } != 0;
            if logged && !token.is_null() {
                if let Ok(k) = Kernel::get() {
                    // SAFETY: `token` lo acaba de devolver LogonUserW y se cierra una vez.
                    unsafe { (k.CloseHandle)(token) };
                }
                Reauth::Verified
            } else {
                Reauth::Failed
            }
        };
        wipe(&mut password);
        wipe(&mut user);
        wipe(&mut domain);
        Ok(verdict)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_is_prepared_without_showing_anything() {
        let p = ReauthPrompt { caption: "RSmium".into(), message: "Confirma que eres tú para ver la contraseña".into() };
        let c = p.config().unwrap();
        assert_eq!(c.flags, CREDUIWIN_ENUMERATE_CURRENT_USER);
        assert!(!c.save_checkbox);
        assert_eq!(c.auth_package, 0);
        assert_eq!(*c.caption.last().unwrap(), 0);
        assert_eq!(String::from_utf16_lossy(&c.message[..c.message.len() - 1]), p.message);
        // Largos de mas: se recortan a lo que admite CredUI.
        let long = ReauthPrompt { caption: "x".repeat(500), message: "y".repeat(5000) }.config().unwrap();
        assert_eq!(long.caption.len(), MAX_CAPTION);
        assert_eq!(long.message.len(), MAX_MESSAGE);
        assert!(ReauthPrompt { caption: "a\0b".into(), message: String::new() }.config().is_err());
        // Windows 10 y 11 traen CredUI y LogonUserW.
        assert!(available());
        assert_eq!(size_of::<CredUiInfoW>(), 40);
    }
}
