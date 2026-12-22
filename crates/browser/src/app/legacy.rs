//! Limpieza, una vez por perfil, de lo que dejaban versiones anteriores fuera del perfil.

use std::path::Path;

/// Marca en el perfil: los perfiles de AppContainer antiguos ya se borraron.
const MARKER: &str = "appcontainer-antiguos-borrados";

/// Borra los perfiles de AppContainer de versiones anteriores
/// (`rsm_sys::sandbox::LEGACY_PROFILES`) la primera vez que este perfil arranca con esta version, y
/// deja la marca para no repetirlo. Si alguno no se pudo borrar no deja la marca: se reintenta en
/// el siguiente arranque. Devuelve si llego a intentarlo.
pub fn remove_old_sandbox_profiles_once(profile_dir: &Path, remove: impl FnOnce() -> bool) -> bool {
    let marker = profile_dir.join(MARKER);
    if marker.exists() {
        return false;
    }
    if remove() {
        let _ = std::fs::write(&marker, b"");
    }
    true
}

/// Lo de [`remove_old_sandbox_profiles_once`] con el borrado real, en un hilo aparte para no
/// retrasar el arranque.
pub fn spawn_cleanup(profile_dir: &Path) {
    let dir = profile_dir.to_path_buf();
    let _ = std::thread::Builder::new().name("limpieza-appcontainer".into()).spawn(move || {
        remove_old_sandbox_profiles_once(&dir, || rsm_sys::sandbox::remove_legacy_profiles().is_ok_and(|failed| failed.is_empty()));
    });
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn se_borran_una_vez_por_perfil_y_se_reintenta_si_falla() {
        let dir = std::env::temp_dir().join(format!("rsm-limpieza-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut calls = 0;
        // Falla: no queda marca y el siguiente arranque lo intenta otra vez.
        assert!(remove_old_sandbox_profiles_once(&dir, || {
            calls += 1;
            false
        }));
        assert!(remove_old_sandbox_profiles_once(&dir, || {
            calls += 1;
            true
        }));
        // Ya hecho: no se vuelve a llamar.
        assert!(!remove_old_sandbox_profiles_once(&dir, || {
            calls += 1;
            true
        }));
        assert_eq!(calls, 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
