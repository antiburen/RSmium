//! Textos de la interfaz (espanol). Todo lo visible esta aqui para poder traducirlo.

use crate::app::tab::Internal;
use crate::host::GoneReason;
use rsm_net::{CertErrorKind, CertificateInfo};
use rsm_protocol::PermissionKind;

pub const APP_NAME: &str = "RSmium";

// Motor provisional
pub const PROV_BANNER: &str = "Motor provisional: se muestra el texto recibido sin interpretar (sin HTML, CSS ni JavaScript)";
pub const PROV_TYPE: &str = "Tipo:";
pub const PROV_STATUS: &str = "Estado:";
pub const PROV_INCOMPLETE: &str = "respuesta incompleta";
pub const PROV_TRUNCATED: &str = "[Texto recortado: solo se muestra el primer MiB]";

// Orquestacion
pub const NAV_BLOCKED_SCHEME: &str = "Navegación bloqueada: esquema no permitido";
pub const FETCH_REJECTED: &str = "Petición rechazada por el navegador";
pub const FRAME_BLOCKED: &str = "Marco bloqueado";
pub const FRAME_LIMIT: &str = "Marco descartado: la página tiene demasiados marcos o demasiado anidados";
pub const FRAME_CRASHED: &str = "El proceso de un marco terminó de forma inesperada; el marco queda vacío";
pub const FRAME_HUNG: &str = "marco que no responde";
pub const NAV_BLOCKED_FRAME: &str = "Navegación bloqueada";

// Pestanas y ventanas
pub const NEW_TAB: &str = "Nueva pestaña";
pub const NEW_WINDOW: &str = "Nueva ventana";
pub const NEW_INCOGNITO: &str = "Nueva ventana de incógnito";
pub const INCOGNITO: &str = "Incógnito";
pub const TAB_NEW_RIGHT: &str = "Nueva pestaña a la derecha";
pub const RELOAD: &str = "Volver a cargar";
pub const DUPLICATE: &str = "Duplicar";
pub const PIN: &str = "Fijar";
pub const UNPIN: &str = "No fijar";
pub const MUTE_TAB: &str = "Silenciar pestaña";
pub const UNMUTE_TAB: &str = "Activar el sonido de la pestaña";
pub const CLOSE: &str = "Cerrar";
pub const CLOSE_OTHERS: &str = "Cerrar otras pestañas";
pub const CLOSE_RIGHT: &str = "Cerrar pestañas a la derecha";
pub const REOPEN_CLOSED: &str = "Volver a abrir la pestaña cerrada";
pub const UNLOADED_TITLE: &str = "Esta pestaña no está cargada";

// Menu principal
pub const HISTORY: &str = "Historial";
pub const DOWNLOADS: &str = "Descargas";
pub const BOOKMARKS: &str = "Marcadores";
pub const BOOKMARK_THIS: &str = "Añadir esta pestaña a marcadores";
pub const SHOW_BOOKMARKS_BAR: &str = "Mostrar barra de marcadores";
pub const BOOKMARK_MANAGER: &str = "Administrador de marcadores";
pub const ZOOM: &str = "Zoom";
pub const FIND: &str = "Buscar…";
pub const CLEAR_DATA: &str = "Borrar datos de navegación";
pub const SETTINGS: &str = "Configuración";
pub const EXIT: &str = "Salir";

// Menu contextual
pub const BACK: &str = "Atrás";
pub const FORWARD: &str = "Adelante";
pub const OPEN_LINK_TAB: &str = "Abrir enlace en una pestaña nueva";
pub const OPEN_LINK_WINDOW: &str = "Abrir enlace en una ventana nueva";
pub const OPEN_LINK_INCOGNITO: &str = "Abrir enlace en una ventana de incógnito";
pub const COPY_LINK: &str = "Copiar dirección del enlace";
pub const OPEN_IMAGE_TAB: &str = "Abrir imagen en una pestaña nueva";
pub const COPY_IMAGE_URL: &str = "Copiar dirección de la imagen";
pub const UNDO: &str = "Deshacer";
pub const REDO: &str = "Rehacer";
pub const CUT: &str = "Cortar";
pub const COPY: &str = "Copiar";
pub const PASTE: &str = "Pegar";
pub const SELECT_ALL: &str = "Seleccionar todo";

// Omnibox y seguridad
pub const NOT_SECURE: &str = "No es seguro";
pub const CONN_SECURE: &str = "La conexión es segura";
pub const CONN_SECURE_TEXT: &str = "La información que envíes a este sitio, como contraseñas o números de tarjeta, es privada.";
pub const CONN_INSECURE: &str = "La conexión con este sitio no es segura";
pub const CONN_INSECURE_TEXT: &str = "No escribas información sensible en este sitio, como contraseñas o tarjetas de crédito: los atacantes podrían robarla.";
pub const CONN_DANGEROUS: &str = "La conexión no es privada";
pub const CONN_DANGEROUS_TEXT: &str = "El certificado de este sitio no es válido. RSmium no ha cargado la página.";
pub const CONN_FILE: &str = "Archivo local o compartido";
pub const CONN_INTERNAL: &str = "Estás viendo una página interna de RSmium";
pub const CERTIFICATE: &str = "Certificado";
pub const PROTOCOL: &str = "Protocolo:";
pub const CLEAR_SITE_DATA: &str = "Borrar datos de este sitio";
pub const RESET_PERMISSIONS: &str = "Restablecer permisos";
pub const JAVASCRIPT: &str = "JavaScript";
pub const SET_JAVASCRIPT: &str = "Permitir que los sitios ejecuten JavaScript";
pub const ALLOW_HERE: &str = "Permitir en este sitio";
pub const BLOCK_HERE: &str = "Bloquear en este sitio";
pub const RESET: &str = "Restablecer";
pub const ALLOWED: &str = "permitido";
pub const BLOCKED: &str = "bloqueado";
pub const ALLOW: &str = "Permitir";
pub const BLOCK: &str = "Bloquear";

pub fn omnibox_placeholder(engine: &str) -> String {
    format!("Busca con {engine} o escribe una URL")
}

pub fn search_with(engine: &str) -> String {
    format!("Buscar con {engine}")
}

pub fn search_for(text: &str, engine: &str) -> String {
    format!("Buscar \u{201C}{text}\u{201D} con {engine}")
}

pub fn waiting_for(host: &str) -> String {
    format!("Esperando a {host}\u{2026}")
}

pub fn cookies_in_use(n: usize) -> String {
    match n {
        0 => "Ninguna cookie de este sitio".into(),
        1 => "1 cookie de este sitio".into(),
        n => format!("{n} cookies de este sitio"),
    }
}

// Cookies de terceros
pub const THIRD_PARTY_COOKIES: &str = "Cookies de terceros";
pub const TP_BLOCKED_TITLE: &str = "Cookies de terceros bloqueadas";
pub const TP_ALLOWED_TITLE: &str = "Cookies de terceros permitidas";
pub const TP_BLOCKED_TEXT: &str = "Este sitio no puede usar cookies ni datos de otros sitios. Si algo no funciona, como iniciar sesión con otro servicio, puedes permitirlas solo aquí.";
pub const TP_ALLOWED_TEXT: &str = "Los sitios incrustados en este pueden usar sus cookies y datos. Si lo quitas, volverán a bloquearse.";
pub const TP_ALLOW_BUTTON: &str = "Permitir cookies de terceros";
pub const TP_BLOCK_BUTTON: &str = "Volver a bloquearlas";
pub const SET_THIRD_PARTY_TEXT: &str = "Bloqueadas en todos los sitios salvo en los de esta lista. Las cookies particionadas se permiten, separadas por sitio.";
pub const SET_THIRD_PARTY_NONE: &str = "No hay excepciones ni accesos recordados.";

/// Lista corta de sitios: los primeros y cuantos mas hay.
pub fn tp_sites(hosts: &[String]) -> String {
    let shown: Vec<&str> = hosts.iter().take(3).map(String::as_str).collect();
    match hosts.len().saturating_sub(3) {
        0 => format!("Bloqueadas: {}", shown.join(", ")),
        n => format!("Bloqueadas: {} y {n} más", shown.join(", ")),
    }
}

pub fn tp_exception(host: &str) -> String {
    format!("Permitidas en {host}")
}

pub fn tp_access(embedded: &str, top: &str, granted: bool) -> String {
    format!("{embedded} dentro de {top}: acceso {}", if granted { ALLOWED } else { BLOCKED })
}

pub fn storage_access_prompt(top: &str) -> String {
    format!("Usar sus cookies e información mientras navegas por {top}")
}

// Marcadores
pub const BOOKMARK_ADDED: &str = "Marcador añadido";
pub const BOOKMARK_REMOVED: &str = "Marcador eliminado";
pub const REMOVE: &str = "Quitar";
pub const DONE: &str = "Hecho";
pub const BOOKMARKS_EMPTY: &str = "Todavía no hay marcadores. Pulsa la estrella de la barra de direcciones o Ctrl+D para añadir uno.";
pub const BOOKMARKS_EMPTY_BAR: &str = "Para acceder rápidamente, añade tus marcadores aquí, en la barra de marcadores.";

// Dialogos
pub const OK: &str = "Aceptar";
pub const CANCEL: &str = "Cancelar";
pub const HANG_TITLE: &str = "La página no responde";
pub const HANG_TEXT: &str = "Puedes esperar a que responda o salir de la página.";
pub const HANG_KILL: &str = "Salir de la página";
pub const HANG_WAIT: &str = "Esperar";

pub fn page_says(origin: &str) -> String {
    format!("{origin} dice")
}

pub fn wants(origin: &str) -> String {
    format!("{origin} quiere")
}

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

pub fn permission_short(k: u32) -> String {
    match k {
        0 => "Ubicación",
        1 => "Notificaciones",
        2 => "Cámara",
        3 => "Micrófono",
        4 => "Portapapeles",
        5 => "MIDI",
        6 => "Almacenamiento",
        7 => "Cookies de terceros",
        _ => "Permiso",
    }
    .into()
}

// Descargas
pub const RECENT_DOWNLOADS: &str = "Descargas recientes";
pub const SHOW_ALL_DOWNLOADS: &str = "Mostrar todas las descargas";
pub const DOWNLOADS_EMPTY: &str = "No hay descargas.";
pub const CLEAR_ALL: &str = "Borrar todo";
pub const COPY_PATH: &str = "Copiar ruta";
pub const DL_COMPLETE: &str = "Completada";
pub const DL_CANCELLED: &str = "Cancelada";
pub const DL_FAILED: &str = "Error en la descarga";
pub const DL_INTERRUPTED: &str = "Interrumpida";
pub const RESUME: &str = "Reanudar";
pub const CHANGE: &str = "Cambiar";
pub const CHOOSE_DOWNLOAD_DIR: &str = "Elegir la carpeta de descargas";
pub const SAVE_AS: &str = "Guardar como";

pub fn dl_progress(received: u64, total: u64) -> String {
    format!("{} de {}", bytes(received), bytes(total))
}

// Historial
pub const SEARCH_HISTORY: &str = "Buscar en el historial";
pub const CLEAR_DATA_LINK: &str = "Borrar datos de navegación";
pub const HISTORY_EMPTY: &str = "Las páginas que visites aparecerán aquí.";
pub const HISTORY_INCOGNITO: &str = "El modo de incógnito no guarda el historial.";
pub const TODAY: &str = "Hoy";
pub const YESTERDAY: &str = "Ayer";

// Nueva pestana e incognito
pub const INCOGNITO_TITLE: &str = "Estás en modo de incógnito";
pub const INCOGNITO_TEXT: &str = "Las demás personas que usen este dispositivo no verán tu actividad. RSmium no guardará tu historial de navegación, las cookies ni los datos de sitios, ni la información que introduzcas en formularios: todo se borra al cerrar las ventanas de incógnito. Las descargas y los marcadores que crees sí se conservan.\n\nTu actividad puede seguir siendo visible para los sitios web que visites, tu organización o centro educativo y tu proveedor de Internet.";

// Ajustes
pub const SET_APPEARANCE: &str = "Aspecto";
pub const SET_THEME: &str = "Tema";
pub const THEME_SYSTEM: &str = "Según el sistema";
pub const THEME_LIGHT: &str = "Claro";
pub const THEME_DARK: &str = "Oscuro";
pub const SET_HOME_BUTTON: &str = "Mostrar el botón de página principal";
pub const SET_BOOKMARKS: &str = "Marcadores";
pub const SET_SEARCH: &str = "Buscador";
pub const SET_SEARCH_HINT: &str = "Buscador que se usa en la barra de direcciones. Lo que escribes no sale de tu equipo hasta que pulsas Intro.";
pub const SET_STARTUP: &str = "Al iniciar";
pub const STARTUP_NEW_TAB: &str = "Abrir la página Nueva pestaña";
pub const STARTUP_CONTINUE: &str = "Seguir donde lo dejaste (las pestañas se cargan al seleccionarlas)";
pub const SET_DOWNLOAD_DIR: &str = "Ubicación";
pub const SET_ASK_DOWNLOAD: &str = "Preguntar dónde se guardará cada archivo antes de descargarlo";
pub const SET_WEBM: &str = "Permitir vídeo WebM/VP9 con un aislamiento menor";
pub const SET_WEBM_TEXT: &str = "Windows solo carga estos códecs en un proceso que puede leer el registro de tu usuario. Sigue sin red ni acceso a tus archivos. Desactivado, los vídeos WebM no se reproducen.";
pub const SET_PRIVACY: &str = "Privacidad y seguridad";
pub const SET_PRIVACY_TEXT: &str = "Siempre activos: HTTPS primero, cookies de terceros bloqueadas, almacenamiento separado por sitio, sin sugerencias remotas ni telemetría.";
pub const SET_ABOUT: &str = "Acerca de RSmium";
pub const SET_SYSTEM: &str = "Sistema";
pub const SET_GPU: &str = "Usar aceleración por hardware cuando esté disponible";
pub const SET_GPU_TEXT: &str = "La composición de las ventanas y el vídeo usan la tarjeta gráfica en un proceso aislado, sin red ni acceso a tus archivos. El cambio se aplica al reiniciar RSmium.";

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

pub fn about(version: &str) -> String {
    format!("RSmium {version}, navegador escrito desde cero en Rust. Motor de páginas provisional.")
}

// Borrar datos
pub const CLEAR_RANGE: &str = "Intervalo de tiempo";
pub const CLEAR_RANGES: [&str; 5] = ["Última hora", "Últimas 24 horas", "Últimos 7 días", "Últimas 4 semanas", "Desde siempre"];
pub const CLEAR_HISTORY: &str = "Historial de navegación";
pub const CLEAR_COOKIES: &str = "Cookies y otros datos de sitios";
pub const CLEAR_CACHE: &str = "Archivos e imágenes almacenados en caché";
pub const CLEAR_DOWNLOADS: &str = "Historial de descargas";
pub const CLEAR_SITE_SETTINGS: &str = "Permisos y excepciones de sitios";
pub const CLEAR_BUTTON: &str = "Borrar datos";

// Errores
pub const ERR_TITLE: &str = "No se puede acceder a este sitio";
pub const ERR_INVALID_URL: &str = "La dirección no es válida.";
pub const ERR_FILE: &str = "No se ha podido leer el archivo";
pub const CERT_TITLE: &str = "La conexión no es privada";
pub const HTTP_TITLE: &str = "La conexión con este sitio no es segura";
pub const CRASH_TITLE: &str = "¡Vaya! Se ha producido un error al mostrar esta página";
pub const UNSUPPORTED_TITLE: &str = "No se puede abrir esta dirección";
pub const BACK_TO_SAFETY: &str = "Volver a seguridad";
pub const ADVANCED: &str = "Configuración avanzada";
pub const HIDE_DETAILS: &str = "Ocultar detalles";
pub const GO_BACK: &str = "Volver";
pub const CONTINUE_HTTP: &str = "Continuar al sitio";

pub fn err_dns(host: &str) -> String {
    format!("No se ha podido encontrar la dirección IP del servidor de {host}.")
}
pub fn err_refused(host: &str) -> String {
    format!("{host} ha rechazado la conexión.")
}
pub fn err_connect(host: &str) -> String {
    format!("No se ha podido establecer la conexión con {host}.")
}
pub fn err_timeout(host: &str) -> String {
    format!("{host} ha tardado demasiado en responder.")
}
pub fn err_closed(host: &str) -> String {
    format!("{host} ha cerrado la conexión de forma inesperada.")
}
pub fn err_tls(host: &str, code: u32) -> String {
    format!("{host} ha enviado una respuesta no válida durante la conexión segura (0x{code:08x}).")
}
pub fn err_redirects(host: &str) -> String {
    format!("{host} te ha redirigido demasiadas veces.")
}
pub fn err_blocked(why: &str) -> String {
    format!("RSmium ha bloqueado esta petición ({why}).")
}
pub fn err_invalid(host: &str) -> String {
    format!("La respuesta de {host} no es válida.")
}

pub fn cert_text(host: &str) -> String {
    format!("Es posible que unos atacantes estén intentando robar tu información de {host} (por ejemplo, contraseñas, mensajes o tarjetas de crédito).")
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

pub fn cert_hsts(host: &str) -> String {
    format!(
        "{host} suele usar cifrado para proteger tu información y ha pedido que solo se acceda a él de forma segura (HSTS). Esta vez, la conexión no ha sido segura: puede que alguien esté suplantando al sitio. No puedes visitar {host} ahora mismo porque el sitio usa HSTS."
    )
}

pub fn cert_no_bypass(host: &str) -> String {
    format!("Este servidor no ha podido demostrar que es {host}: su certificado de seguridad no es de confianza. RSmium no permite continuar a sitios con certificados no válidos.")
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

/// "Tls13" -> "TLS 1.3".
pub fn tls_version(v: &str) -> String {
    match v.strip_prefix("Tls") {
        Some(d) if d.len() == 2 => format!("TLS {}.{}", &d[..1], &d[1..]),
        _ => v.to_string(),
    }
}

pub fn http_text(host: &str) -> String {
    format!(
        "{host} no admite conexiones seguras (HTTPS). Los atacantes podrían ver o cambiar la información que envíes o recibas en este sitio. Si continúas, RSmium te avisará con «No es seguro» en la barra de direcciones."
    )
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

pub fn unsupported_text(scheme: &str) -> String {
    format!("RSmium no admite direcciones de tipo «{scheme}:».")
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

/// Tamano legible en bytes.
pub fn bytes(n: u64) -> String {
    const K: f64 = 1024.0;
    let f = n as f64;
    if f < K {
        format!("{n} B")
    } else if f < K * K {
        format!("{:.1} KB", f / K).replace('.', ",")
    } else if f < K * K * K {
        format!("{:.1} MB", f / K / K).replace('.', ",")
    } else {
        format!("{:.2} GB", f / K / K / K).replace('.', ",")
    }
}

// --- Gestor de contrasenas y autorrelleno ---
pub const PASSWORDS: &str = "Gestor de contraseñas";
pub const ADDRESSES: &str = "Direcciones y más";
pub const AUTOFILL: &str = "Autocompletar y contraseñas";
pub const PW_SAVE_TITLE: &str = "¿Guardar contraseña?";
pub const PW_UPDATE_TITLE: &str = "¿Actualizar contraseña?";
pub const PW_SAVE: &str = "Guardar";
pub const PW_UPDATE: &str = "Actualizar";
pub const PW_NEVER: &str = "Nunca";
pub const PW_NOT_NOW: &str = "Ahora no";
pub const PW_NO_USERNAME: &str = "(sin nombre de usuario)";
pub const PW_SUGGEST: &str = "Sugerir contraseña segura";
pub const PW_SUGGEST_DETAIL: &str = "Se guardará en el Gestor de contraseñas al enviar el formulario";
pub const PW_MANAGE: &str = "Gestionar contraseñas…";
pub const PW_MANAGE_ADDRESSES: &str = "Gestionar direcciones…";
pub const PW_SEARCH: &str = "Buscar contraseñas";
pub const PW_EMPTY: &str = "Las contraseñas que guardes aparecerán aquí.";
pub const PW_NONE_FOUND: &str = "No se ha encontrado ninguna contraseña.";
pub const PW_SHOW: &str = "Mostrar";
pub const PW_HIDE: &str = "Ocultar";
pub const PW_COPY: &str = "Copiar";
pub const PW_EDIT: &str = "Editar";
pub const PW_DELETE: &str = "Eliminar";
pub const PW_USERNAME: &str = "Nombre de usuario";
pub const PW_PASSWORD: &str = "Contraseña";
pub const PW_EXPORT: &str = "Exportar contraseñas…";
pub const PW_IMPORT: &str = "Importar contraseñas…";
pub const PW_EXPORT_WARNING: &str = "Las contraseñas se guardarán en un archivo de texto SIN CIFRAR. Cualquier persona o programa que pueda leer ese archivo verá todas tus contraseñas. Bórralo en cuanto termines de usarlo.";
pub const PW_EXPORT_CONFIRM: &str = "Exportar sin cifrar";
pub const PW_IMPORT_WARNING: &str = "Importa solo archivos CSV en los que confíes. Después borra el archivo: no va cifrado.";
pub const PW_NEVER_LIST: &str = "Sitios que nunca guardan contraseñas";
pub const PW_OFFER_SAVE: &str = "Ofrecer guardar contraseñas";
pub const PW_INCOGNITO: &str = "Ofrecer lo guardado en ventanas de incógnito";
pub const PW_INCOGNITO_TEXT: &str = "En incógnito nunca se guarda nada; con esta opción se pueden rellenar las contraseñas y direcciones que ya tienes.";
pub const PW_REAUTH_CAPTION: &str = "RSmium";
pub const PW_REAUTH_MESSAGE: &str = "RSmium quiere mostrar o exportar tus contraseñas. Escribe la contraseña de Windows para permitirlo.";
pub const PW_REAUTH_UNAVAILABLE: &str = "Windows no ofrece la comprobación de identidad: las contraseñas no se pueden mostrar, copiar ni exportar.";
pub const PW_REAUTH_FAILED: &str = "No se ha podido comprobar tu identidad.";
pub const PW_COPIED: &str = "Contraseña copiada. El portapapeles se vaciará en 30 segundos.";
pub const PW_EDIT_DUPLICATE: &str = "Ya hay una contraseña guardada con ese nombre de usuario para este sitio.";
pub const PW_SAVE_CHANGES: &str = "Guardar cambios";
pub const PW_EXPORTED: &str = "Contraseñas exportadas.";
pub const PW_FILE_ERROR: &str = "No se ha podido usar el archivo.";
pub const ADDR_ENABLE: &str = "Guardar y rellenar direcciones";
pub const ADDR_ENABLE_TEXT: &str = "Incluye nombre, dirección, correo y teléfono. Nunca se guardan tarjetas de pago.";
pub const ADDR_ADD: &str = "Añadir dirección";
pub const ADDR_EMPTY: &str = "No hay direcciones guardadas.";
pub const ADDR_FIELDS: [&str; 9] = ["Nombre y apellidos", "Empresa", "Dirección", "Ciudad", "Provincia", "Código postal", "País", "Correo electrónico", "Teléfono"];

pub fn pw_imported(added: usize, skipped: usize) -> String {
    format!("Importadas {added} contraseñas; {skipped} filas no válidas.")
}
