//! Textos de la interfaz que necesitan tipos del broker (red, procesos, pestanas). El resto esta en
//! `rsm-strings` y se reexporta aqui, asi que `crate::strings::X` sigue valiendo para todo. Los dos
//! idiomas van juntos, como alli.

pub use rsm_strings::*;

use crate::app::tab::Internal;
use crate::host::GoneReason;
use rsm_net::{CertErrorKind, CertificateInfo};
use rsm_protocol::PermissionKind;

/// Por que falla una descarga que no puede esperar turno (ver `download_queue`).
pub(crate) fn dl_too_many_waiting() -> &'static str {
    pick(
        "No se pudo descargar: hay demasiadas descargas esperando turno y esta no se puede volver a pedir",
        "Couldn't download: too many downloads are waiting their turn and this one can't be requested again",
    )
}

/// La barra de los ajustes que no se pueden leer (ver `notice`).
pub(crate) fn settings_unread_notice() -> &'static str {
    pick(
        "No se pueden leer los ajustes: otro programa puede tener el archivo. Hasta entonces, sin JavaScript.",
        "Your settings can't be read: another program may be using the file. JavaScript is off until then.",
    )
}

pub(crate) fn settings_retry() -> &'static str {
    pick("Reintentar", "Try again")
}

/// Una de las dos versiones segun el idioma actual.
fn pick(es: &'static str, en: &'static str) -> &'static str {
    if lang() == Lang::En { en } else { es }
}

pub fn permission_name(k: PermissionKind) -> &'static str {
    match k {
        PermissionKind::Geolocation => pick("Conocer tu ubicación", "Know your location"),
        PermissionKind::Notifications => pick("Mostrar notificaciones", "Show notifications"),
        PermissionKind::Camera => pick("Usar tu cámara", "Use your camera"),
        PermissionKind::Microphone => pick("Usar tu micrófono", "Use your microphone"),
        PermissionKind::ClipboardRead => pick("Ver el texto y las imágenes copiados en el portapapeles", "See text and images copied to the clipboard"),
        PermissionKind::Midi => pick("Usar tus dispositivos MIDI", "Use your MIDI devices"),
        PermissionKind::PersistentStorage => pick("Almacenar datos de forma persistente", "Store data persistently"),
        PermissionKind::StorageAccess => pick("Usar cookies e información del sitio", "Use cookies and site data"),
    }
}

/// Estado de la aceleración por hardware para Configuración.
pub fn gpu_status(status: &crate::host::gpu::GpuStatus, enabled: bool) -> String {
    use crate::host::gpu::GpuStatus;
    match status {
        GpuStatus::Off if enabled => pick("Se activará al reiniciar.", "It will turn on after a restart.").into(),
        GpuStatus::Off => pick("Desactivada: todo se dibuja y decodifica en el procesador.", "Off: everything is drawn and decoded on the CPU.").into(),
        GpuStatus::Starting => pick("Iniciando…", "Starting…").into(),
        GpuStatus::Idle => pick("Se iniciará cuando haga falta.", "It will start when needed.").into(),
        GpuStatus::Running(_) if !enabled => pick("Se desactivará al reiniciar.", "It will turn off after a restart.").into(),
        GpuStatus::Running(a) => format!(
            "{}{}{}",
            pick("En uso: ", "In use: "),
            a.description,
            match (a.dxva_h264, a.dxva_hevc) {
                (true, true) => pick(", con decodificación de vídeo H.264 y HEVC", ", with H.264 and HEVC video decoding"),
                (true, false) => pick(", con decodificación de vídeo H.264", ", with H.264 video decoding"),
                (false, true) => pick(", con decodificación de vídeo HEVC", ", with HEVC video decoding"),
                (false, false) => "",
            }
        ),
        GpuStatus::Unavailable(why) => format!("{}{why}", pick("No disponible: ", "Unavailable: ")),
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
    let en = lang() == Lang::En;
    let date = |t: i64| {
        let (y, m, d, _, _) = crate::app::local_civil(t);
        if en { format!("{m:02}/{d:02}/{y}") } else { format!("{d:02}/{m:02}/{y}") }
    };
    let fp: String = c.sha256.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().chunks(8).map(|ch| ch.join(":")).collect::<Vec<_>>().join(" ");
    vec![
        format!("{} {}", pick("Emitido para:", "Issued to:"), c.subject),
        format!("{} {}", pick("Emitido por:", "Issued by:"), c.issuer),
        if en {
            format!("Valid from {} to {}", date(c.not_before), date(c.not_after))
        } else {
            format!("Válido desde el {} hasta el {}", date(c.not_before), date(c.not_after))
        },
        format!("{} {}", pick("Número de serie:", "Serial number:"), c.serial_hex),
        pick("Huella SHA-256:", "SHA-256 fingerprint:").to_string(),
        fp,
    ]
}

pub fn crash_text(r: &GoneReason) -> String {
    match r {
        GoneReason::Crashed(Some(c)) => tr(
            format!("El proceso de la página se ha cerrado (código {c:#x}). Vuelve a cargarla para intentarlo de nuevo."),
            format!("The page's process has closed (code {c:#x}). Reload it to try again."),
        ),
        GoneReason::Crashed(None) => {
            pick("El proceso de la página se ha cerrado. Vuelve a cargarla para intentarlo de nuevo.", "The page's process has closed. Reload it to try again.")
                .into()
        }
        GoneReason::Killed(why) => tr(
            format!("RSmium ha cerrado el proceso de la página porque envió un mensaje no permitido ({why})."),
            format!("RSmium closed the page's process because it sent a message that isn't allowed ({why})."),
        ),
        GoneReason::OutOfMemory => pick(
            "Sin memoria: la página ha superado el límite de memoria y se ha cerrado.",
            "Out of memory: the page went over its memory limit and was closed.",
        )
        .into(),
        GoneReason::UserKilled => pick("Has salido de la página porque no respondía.", "You exited the page because it wasn't responding.").into(),
        GoneReason::LaunchFailed(e) => {
            tr(format!("No se ha podido iniciar el proceso aislado de la página: {e}"), format!("The page's isolated process couldn't be started: {e}"))
        }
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
