//! Textos de la interfaz que necesitan tipos del broker (red, procesos, pestanas). El resto esta en
//! `rsm-strings` y se reexporta aqui, asi que `crate::strings::X` sigue valiendo para todo.

pub use rsm_strings::*;

use crate::app::tab::Internal;
use crate::host::GoneReason;
use rsm_net::{CertErrorKind, CertificateInfo};
use rsm_protocol::PermissionKind;

pub fn permission_name(k: PermissionKind) -> &'static str {
    match k {
        PermissionKind::Geolocation => "Conocer tu ubicación",
        PermissionKind::Notifications => "Mostrar notificaciones",
        PermissionKind::Camera => "Usar tu cámara",
        PermissionKind::Microphone => "Usar tu micrófono",
        PermissionKind::ClipboardRead => "Ver el texto y las imágenes copiados en el portapapeles",
        PermissionKind::Midi => "Usar tus dispositivos MIDI",
        PermissionKind::PersistentStorage => "Almacenar datos de forma persistente",
        PermissionKind::StorageAccess => "Usar cookies e información del sitio",
    }
}

/// Estado de la aceleración por hardware para Configuración.
pub fn gpu_status(status: &crate::host::gpu::GpuStatus, enabled: bool) -> String {
    use crate::host::gpu::GpuStatus;
    match status {
        GpuStatus::Off if enabled => "Se activará al reiniciar.".into(),
        GpuStatus::Off => "Desactivada: todo se dibuja y decodifica en el procesador.".into(),
        GpuStatus::Starting => "Iniciando…".into(),
        GpuStatus::Idle => "Se iniciará cuando haga falta.".into(),
        GpuStatus::Running(_) if !enabled => "Se desactivará al reiniciar.".into(),
        GpuStatus::Running(a) => format!(
            "En uso: {}{}",
            a.description,
            match (a.dxva_h264, a.dxva_hevc) {
                (true, true) => ", con decodificación de vídeo H.264 y HEVC",
                (true, false) => ", con decodificación de vídeo H.264",
                (false, true) => ", con decodificación de vídeo HEVC",
                (false, false) => "",
            }
        ),
        GpuStatus::Unavailable(why) => format!("No disponible: {why}"),
    }
}

pub fn cert_code(k: CertErrorKind) -> &'static str {
    match k {
        CertErrorKind::Expired => "NET::ERR_CERT_DATE_INVALID",
        CertErrorKind::NameMismatch => "NET::ERR_CERT_COMMON_NAME_INVALID",
        CertErrorKind::UntrustedRoot => "NET::ERR_CERT_AUTHORITY_INVALID",
        CertErrorKind::Revoked => "NET::ERR_CERT_REVOKED",
        CertErrorKind::Invalid(_) => "NET::ERR_CERT_INVALID",
    }
}

pub fn cert_lines(c: &CertificateInfo) -> Vec<String> {
    let date = |t: i64| {
        let (y, m, d, _, _) = crate::app::local_civil(t);
        format!("{d:02}/{m:02}/{y}")
    };
    let fp: String = c.sha256.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().chunks(8).map(|ch| ch.join(":")).collect::<Vec<_>>().join(" ");
    vec![
        format!("Emitido para: {}", c.subject),
        format!("Emitido por: {}", c.issuer),
        format!("Válido desde el {} hasta el {}", date(c.not_before), date(c.not_after)),
        format!("Número de serie: {}", c.serial_hex),
        "Huella SHA-256:".to_string(),
        fp,
    ]
}

pub fn crash_text(r: &GoneReason) -> String {
    match r {
        GoneReason::Crashed(Some(c)) => format!("El proceso de la página se ha cerrado (código {c:#x}). Vuelve a cargarla para intentarlo de nuevo."),
        GoneReason::Crashed(None) => "El proceso de la página se ha cerrado. Vuelve a cargarla para intentarlo de nuevo.".into(),
        GoneReason::Killed(why) => format!("RSmium ha cerrado el proceso de la página porque envió un mensaje no permitido ({why})."),
        GoneReason::OutOfMemory => "Sin memoria: la página ha superado el límite de memoria y se ha cerrado.".into(),
        GoneReason::UserKilled => "Has salido de la página porque no respondía.".into(),
        GoneReason::LaunchFailed(e) => format!("No se ha podido iniciar el proceso aislado de la página: {e}"),
    }
}

pub fn internal_title(i: Internal) -> &'static str {
    match i {
        Internal::NewTab => NEW_TAB,
        Internal::History => HISTORY,
        Internal::Bookmarks => BOOKMARKS,
        Internal::Downloads => DOWNLOADS,
        Internal::Settings => SETTINGS,
        Internal::ClearData => CLEAR_DATA,
        Internal::Passwords => PASSWORDS,
        Internal::Addresses => ADDRESSES,
    }
}
