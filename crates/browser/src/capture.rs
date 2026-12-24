//! Camara y microfono en el navegador: de donde salen los dispositivos, la clave con la que
//! se hacen los identificadores que ven los sitios y lo decidido sobre los permisos que se manda
//! a los documentos.

use crate::host::capture::Config;
use crate::permission_policy::saved;
use crate::profile::{self, Settings};
use rsm_protocol::{PermissionKind, decisions};
use std::ffi::OsString;
use std::path::Path;

/// La clave del perfil, en su directorio.
const KEY_FILE: &str = "dispositivos.bin";

/// Con que capturan las paginas. En modo de prueba, con `pruebas`, una lista inventada: ahi
/// nunca se leen los aparatos reales. `launch_args`: los del proceso de captura si no es el
/// ejecutable del navegador.
///
/// Fuera del modo de prueba todavia no se ofrece: leer la lista del sistema desde el proceso de
/// captura falta comprobarlo en un equipo con el usuario delante. Hasta entonces las paginas no
/// ven `navigator.mediaDevices`.
pub(crate) fn config(test: bool, dir: Option<&Path>, launch_args: Option<Vec<OsString>>) -> Option<Config> {
    #[cfg(feature = "pruebas")]
    if test {
        return Some(Config { source: rsm_capture::broker::Source::Fake, key: key(dir)?, launch_args });
    }
    let _ = (test, dir, launch_args);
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
