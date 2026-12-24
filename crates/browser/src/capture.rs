//! Camara y microfono en el navegador: que proveedor de dispositivos se usa, la clave con la que
//! se hacen los identificadores que ven los sitios y lo decidido sobre los permisos que se manda
//! a los documentos.

use crate::host::capture::Config;
use crate::permission_policy::saved;
use crate::profile::{self, Settings};
use rsm_protocol::{PermissionKind, decisions};
use std::path::Path;

/// La clave del perfil, en su directorio.
const KEY_FILE: &str = "dispositivos.bin";

/// Con que capturan las paginas. En modo de prueba, con `pruebas`, un proveedor de mentira: ahi
/// nunca se enumeran los aparatos reales.
///
/// Fuera del modo de prueba todavia no se ofrece: la enumeracion del sistema
/// (`rsm_capture::system`) esta escrita pero falta comprobarla en un equipo con el usuario
/// delante. Hasta entonces las paginas no ven `navigator.mediaDevices`.
pub(crate) fn config(test: bool, dir: Option<&Path>) -> Option<Config> {
    #[cfg(feature = "pruebas")]
    if test {
        return Some(Config { provider: std::sync::Arc::new(rsm_capture::fake::Fake::default()), key: key(dir)? });
    }
    let _ = (test, dir);
    None
}

/// La clave guardada en `dir`, o una nueva que se guarda. Sin directorio, una para esta sesion.
#[cfg(feature = "pruebas")]
fn key(dir: Option<&Path>) -> Option<rsm_capture::IdKey> {
    let kept = dir.and_then(|d| profile::load_file(&d.join(KEY_FILE), None)).and_then(|k| <[u8; 32]>::try_from(k).ok());
    match kept {
        Some(bytes) => Some(rsm_capture::IdKey::new(bytes)),
        None => new_key(dir),
    }
}

/// Una clave nueva, guardada en `dir`: al borrar las cookies los sitios ven otros identificadores.
pub(crate) fn new_key(dir: Option<&Path>) -> Option<rsm_capture::IdKey> {
    let key = rsm_capture::IdKey::random()?;
    if let Some(d) = dir {
        // Sin poder guardarla vale para esta sesion.
        let _ = profile::save_file(&d.join(KEY_FILE), None, &key.bytes());
    }
    Some(key)
}

/// Lo decidido sobre `origin` en una ventana normal o de incognito, como va a sus documentos (ver
/// `rsm_protocol::decisions`).
pub(crate) fn decided(normal: &Settings, private: &Settings, incognito: bool, origin: &str) -> u32 {
    use PermissionKind as K;
    let kinds = [K::Geolocation, K::Notifications, K::Camera, K::Microphone, K::ClipboardRead];
    kinds.into_iter().fold(0, |all, k| decisions::with(all, k, saved(normal, private, incognito, origin, k as u32)))
}
