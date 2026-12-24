//! Textos de la interfaz, en espanol y en ingles. Todo lo visible esta aqui para poder traducirlo.
//!
//! Solo textos y funciones sobre tipos primitivos, sin dependencias: los usan el renderer, el broker y
//! la aplicacion. Los que necesitan tipos del broker (red, procesos, pestanas) estan en
//! `rsmium::strings`, que reexporta todo esto.
//!
//! El idioma es global al proceso ([`set_lang`]): el navegador lo elige al arrancar (opcion `--lang`,
//! ajuste del perfil o idioma de la interfaz de Windows) y se lo pasa a sus procesos hijos en
//! [`ENV_LANG`]. Cada constante es un [`Text`] con las dos versiones, que se convierte en `&str` del
//! idioma actual al usarla.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

use std::sync::atomic::{AtomicU8, Ordering};

/// Idioma de la interfaz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Es,
    En,
}

impl Lang {
    /// Etiqueta corta (`es`, `en`), la de `--lang` y [`ENV_LANG`].
    pub fn code(self) -> &'static str {
        match self {
            Lang::Es => "es",
            Lang::En => "en",
        }
    }

    /// `es`, `en` o una etiqueta BCP 47 de esos idiomas (`es-MX`, `en_GB`).
    pub fn parse(s: &str) -> Option<Lang> {
        let base = s.trim().split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
        match base.as_str() {
            "es" => Some(Lang::Es),
            "en" => Some(Lang::En),
            _ => None,
        }
    }

    /// Como Chrome: el idioma de la interfaz de Windows si lo tenemos (espanol); si no, ingles.
    pub fn from_ui_languages(preferred: &[String]) -> Lang {
        match preferred.first().and_then(|t| Lang::parse(t)) {
            Some(Lang::Es) => Lang::Es,
            _ => Lang::En,
        }
    }
}

/// Variable de entorno con la que el navegador pasa el idioma a sus procesos hijos.
pub const ENV_LANG: &str = "RSM_LANG";

static LANG: AtomicU8 = AtomicU8::new(0);

pub fn set_lang(l: Lang) {
    LANG.store(l as u8, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    if LANG.load(Ordering::Relaxed) == Lang::En as u8 { Lang::En } else { Lang::Es }
}

/// En un proceso hijo: toma el idioma de [`ENV_LANG`] (sin ella, se queda el de por defecto).
pub fn set_lang_from_env() {
    if let Some(l) = std::env::var(ENV_LANG).ok().as_deref().and_then(Lang::parse) {
        set_lang(l);
    }
}

fn en() -> bool {
    lang() == Lang::En
}

/// Texto en los dos idiomas. Se usa como `&str` (en el idioma actual) por `Deref`.
#[derive(Debug)]
pub struct Text {
    pub es: &'static str,
    pub en: &'static str,
}

impl Text {
    pub const fn new(es: &'static str, en: &'static str) -> Text {
        Text { es, en }
    }

    pub fn get(&self) -> &'static str {
        if en() { self.en } else { self.es }
    }

    pub fn in_lang(&self, l: Lang) -> &'static str {
        match l {
            Lang::Es => self.es,
            Lang::En => self.en,
        }
    }
}

impl std::ops::Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        self.get()
    }
}

impl AsRef<str> for Text {
    fn as_ref(&self) -> &str {
        self.get()
    }
}

impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.get())
    }
}

impl From<&Text> for String {
    fn from(t: &Text) -> String {
        t.get().to_string()
    }
}

impl From<&Text> for &'static str {
    fn from(t: &Text) -> &'static str {
        t.get()
    }
}

/// Elige entre las dos versiones de un texto compuesto.
pub fn tr(es: String, en: String) -> String {
    if self::en() { en } else { es }
}

pub const APP_NAME: &str = "RSmium";

// Motor provisional
pub const PROV_BANNER: &Text = &Text::new(
    "Motor provisional: se muestra el texto recibido sin interpretar (sin HTML, CSS ni JavaScript)",
    "Provisional engine: showing the received text as is (no HTML, CSS or JavaScript)",
);
pub const PROV_TYPE: &Text = &Text::new("Tipo:", "Type:");
pub const PROV_STATUS: &Text = &Text::new("Estado:", "Status:");
pub const PROV_INCOMPLETE: &Text = &Text::new("respuesta incompleta", "incomplete response");
pub const PROV_TRUNCATED: &Text = &Text::new("[Texto recortado: solo se muestra el primer MiB]", "[Text truncated: only the first MiB is shown]");

// Visor de PDF
pub const PDF_DOWNLOAD: &Text = &Text::new("Descargar", "Download");
pub const PDF_FIT: &Text = &Text::new("Ajustar", "Fit");
pub const PDF_LOADING: &Text = &Text::new("Cargando el PDF…", "Loading the PDF…");
pub const PDF_FAILED: &Text = &Text::new("No se pudo abrir el PDF", "Couldn't open the PDF");
pub const PDF_PASSWORD: &Text = &Text::new(
    "Este PDF está protegido con contraseña; el visor aún no pide contraseñas. Descárgalo para abrirlo con otro programa.",
    "This PDF is password protected; the viewer can't ask for passwords yet. Download it to open it with another program.",
);
pub const PDF_TOO_BIG: &Text = &Text::new(
    "El PDF es demasiado grande para el visor. Descárgalo para abrirlo con otro programa.",
    "The PDF is too large for the viewer. Download it to open it with another program.",
);
pub const PDF_INCOMPLETE: &Text = &Text::new("La descarga del PDF no terminó", "The PDF download didn't finish");
pub const PDF_GO_TO_PAGE: &Text = &Text::new("Ir a la página", "Go to page");

// Orquestacion
pub const NAV_BLOCKED_SCHEME: &Text = &Text::new("Navegación bloqueada: esquema no permitido", "Navigation blocked: scheme not allowed");
pub const FETCH_REJECTED: &Text = &Text::new("Petición rechazada por el navegador", "Request rejected by the browser");
pub const FRAME_BLOCKED: &Text = &Text::new("Marco bloqueado", "Frame blocked");
pub const FRAME_LIMIT: &Text = &Text::new(
    "Marco descartado: la página tiene demasiados marcos o demasiado anidados",
    "Frame discarded: the page has too many frames or they are nested too deeply",
);
pub const FRAME_CRASHED: &Text =
    &Text::new("El proceso de un marco terminó de forma inesperada; el marco queda vacío", "A frame's process ended unexpectedly; the frame is left empty");
pub const FRAME_HUNG_CLOSED: &Text = &Text::new(
    "El proceso de un marco dejó de responder y se cerró; el marco queda vacío",
    "A frame's process stopped responding and was closed; the frame is left empty",
);
pub const FRAME_HUNG: &Text = &Text::new("marco que no responde", "unresponsive frame");
pub const NAV_BLOCKED_FRAME: &Text = &Text::new("Navegación bloqueada", "Navigation blocked");

// Pestanas y ventanas
pub const NEW_TAB: &Text = &Text::new("Nueva pestaña", "New tab");
pub const NEW_WINDOW: &Text = &Text::new("Nueva ventana", "New window");
pub const NEW_INCOGNITO: &Text = &Text::new("Nueva ventana de incógnito", "New Incognito window");
pub const INCOGNITO: &Text = &Text::new("Incógnito", "Incognito");
pub const TAB_NEW_RIGHT: &Text = &Text::new("Nueva pestaña a la derecha", "New tab to the right");
pub const RELOAD: &Text = &Text::new("Volver a cargar", "Reload");
pub const DUPLICATE: &Text = &Text::new("Duplicar", "Duplicate");
pub const PIN: &Text = &Text::new("Fijar", "Pin");
pub const UNPIN: &Text = &Text::new("No fijar", "Unpin");
pub const MUTE_TAB: &Text = &Text::new("Silenciar pestaña", "Mute tab");
pub const UNMUTE_TAB: &Text = &Text::new("Activar el sonido de la pestaña", "Unmute tab");
pub const STOP_CAPTURE: &Text = &Text::new("Dejar de usar el micrófono", "Stop using the microphone");
pub const BLOCK_CAPTURE: &Text = &Text::new("Bloquear el micrófono en este sitio", "Block the microphone on this site");
pub const CLOSE: &Text = &Text::new("Cerrar", "Close");
pub const CLOSE_OTHERS: &Text = &Text::new("Cerrar otras pestañas", "Close other tabs");
pub const CLOSE_RIGHT: &Text = &Text::new("Cerrar pestañas a la derecha", "Close tabs to the right");
pub const REOPEN_CLOSED: &Text = &Text::new("Volver a abrir la pestaña cerrada", "Reopen closed tab");
pub const UNLOADED_TITLE: &Text = &Text::new("Esta pestaña no está cargada", "This tab is not loaded");

// Menu principal
pub const HISTORY: &Text = &Text::new("Historial", "History");
pub const DOWNLOADS: &Text = &Text::new("Descargas", "Downloads");
pub const BOOKMARKS: &Text = &Text::new("Marcadores", "Bookmarks");
pub const BOOKMARK_THIS: &Text = &Text::new("Añadir esta pestaña a marcadores", "Bookmark this tab");
pub const SHOW_BOOKMARKS_BAR: &Text = &Text::new("Mostrar barra de marcadores", "Show bookmarks bar");
pub const BOOKMARK_MANAGER: &Text = &Text::new("Administrador de marcadores", "Bookmark manager");
pub const ZOOM: &Text = &Text::new("Zoom", "Zoom");
pub const FIND: &Text = &Text::new("Buscar…", "Find…");
pub const CLEAR_DATA: &Text = &Text::new("Borrar datos de navegación", "Delete browsing data");
pub const SETTINGS: &Text = &Text::new("Configuración", "Settings");
pub const EXIT: &Text = &Text::new("Salir", "Exit");

// Nombres de teclas en los atajos
pub const KEY_SHIFT: &Text = &Text::new("Mayús", "Shift");
pub const KEY_DELETE: &Text = &Text::new("Supr", "Del");
pub const KEY_LEFT: &Text = &Text::new("Izquierda", "Left");
pub const KEY_RIGHT: &Text = &Text::new("Derecha", "Right");

// Menu contextual
pub const BACK: &Text = &Text::new("Atrás", "Back");
pub const FORWARD: &Text = &Text::new("Adelante", "Forward");
pub const OPEN_LINK_TAB: &Text = &Text::new("Abrir enlace en una pestaña nueva", "Open link in new tab");
pub const OPEN_LINK_WINDOW: &Text = &Text::new("Abrir enlace en una ventana nueva", "Open link in new window");
pub const OPEN_LINK_INCOGNITO: &Text = &Text::new("Abrir enlace en una ventana de incógnito", "Open link in Incognito window");
pub const COPY_LINK: &Text = &Text::new("Copiar dirección del enlace", "Copy link address");
pub const OPEN_IMAGE_TAB: &Text = &Text::new("Abrir imagen en una pestaña nueva", "Open image in new tab");
pub const COPY_IMAGE_URL: &Text = &Text::new("Copiar dirección de la imagen", "Copy image address");
pub const MEDIA_LOOP: &Text = &Text::new("Bucle", "Loop");
pub const MEDIA_CONTROLS: &Text = &Text::new("Mostrar todos los controles", "Show all controls");
pub const OPEN_VIDEO_TAB: &Text = &Text::new("Abrir vídeo en una pestaña nueva", "Open video in new tab");
pub const COPY_VIDEO_URL: &Text = &Text::new("Copiar dirección del vídeo", "Copy video address");
pub const OPEN_AUDIO_TAB: &Text = &Text::new("Abrir audio en una pestaña nueva", "Open audio in new tab");
pub const COPY_AUDIO_URL: &Text = &Text::new("Copiar dirección del audio", "Copy audio address");
pub const UNDO: &Text = &Text::new("Deshacer", "Undo");
pub const REDO: &Text = &Text::new("Rehacer", "Redo");
pub const CUT: &Text = &Text::new("Cortar", "Cut");
pub const COPY: &Text = &Text::new("Copiar", "Copy");
pub const PASTE: &Text = &Text::new("Pegar", "Paste");
pub const SELECT_ALL: &Text = &Text::new("Seleccionar todo", "Select all");

// Omnibox y seguridad
pub const NOT_SECURE: &Text = &Text::new("No es seguro", "Not secure");
pub const CONN_SECURE: &Text = &Text::new("La conexión es segura", "Connection is secure");
pub const CONN_SECURE_TEXT: &Text = &Text::new(
    "La información que envíes a este sitio, como contraseñas o números de tarjeta, es privada.",
    "Your information (for example, passwords or credit card numbers) is private when it is sent to this site.",
);
pub const CONN_INSECURE: &Text = &Text::new("La conexión con este sitio no es segura", "Your connection to this site is not secure");
pub const CONN_INSECURE_TEXT: &Text = &Text::new(
    "No escribas información sensible en este sitio, como contraseñas o tarjetas de crédito: los atacantes podrían robarla.",
    "You should not enter any sensitive information on this site (for example, passwords or credit cards), because it could be stolen by attackers.",
);
pub const CONN_DANGEROUS: &Text = &Text::new("La conexión no es privada", "Your connection is not private");
pub const CONN_DANGEROUS_TEXT: &Text = &Text::new(
    "El certificado de este sitio no es válido. RSmium no ha cargado la página.",
    "This site's certificate is not valid. RSmium has not loaded the page.",
);
pub const CONN_FILE: &Text = &Text::new("Archivo local o compartido", "Local or shared file");
pub const CONN_INTERNAL: &Text = &Text::new("Estás viendo una página interna de RSmium", "You are viewing an internal RSmium page");
pub const CERTIFICATE: &Text = &Text::new("Certificado", "Certificate");
pub const PROTOCOL: &Text = &Text::new("Protocolo:", "Protocol:");
pub const CLEAR_SITE_DATA: &Text = &Text::new("Borrar datos de este sitio", "Delete data for this site");
pub const RESET_PERMISSIONS: &Text = &Text::new("Restablecer permisos", "Reset permissions");
pub const JAVASCRIPT: &Text = &Text::new("JavaScript", "JavaScript");
pub const SET_JAVASCRIPT: &Text = &Text::new("Permitir que los sitios ejecuten JavaScript", "Sites can use JavaScript");
pub const ALLOW_HERE: &Text = &Text::new("Permitir en este sitio", "Allow on this site");
pub const BLOCK_HERE: &Text = &Text::new("Bloquear en este sitio", "Block on this site");
pub const RESET: &Text = &Text::new("Restablecer", "Reset");
pub const ALLOWED: &Text = &Text::new("permitido", "allowed");
pub const BLOCKED: &Text = &Text::new("bloqueado", "blocked");
pub const ALLOW: &Text = &Text::new("Permitir", "Allow");
pub const BLOCK: &Text = &Text::new("Bloquear", "Block");
/// Lo que pide un sitio que quiere seguir descargando sin gesto del usuario.
pub const MULTIPLE_DOWNLOADS: &Text = &Text::new("Descargar varios archivos automáticamente", "Download multiple files automatically");

// Cookies de terceros
pub const THIRD_PARTY_COOKIES: &Text = &Text::new("Cookies de terceros", "Third-party cookies");
pub const TP_BLOCKED_TITLE: &Text = &Text::new("Cookies de terceros bloqueadas", "Third-party cookies blocked");
pub const TP_ALLOWED_TITLE: &Text = &Text::new("Cookies de terceros permitidas", "Third-party cookies allowed");
pub const TP_BLOCKED_TEXT: &Text = &Text::new(
    "Este sitio no puede usar cookies ni datos de otros sitios. Si algo no funciona, como iniciar sesión con otro servicio, puedes permitirlas solo aquí.",
    "This site can't use cookies or data from other sites. If something isn't working, such as signing in with another service, you can allow them on this site only.",
);
pub const TP_ALLOWED_TEXT: &Text = &Text::new(
    "Los sitios incrustados en este pueden usar sus cookies y datos. Si lo quitas, volverán a bloquearse.",
    "Sites embedded in this one can use their cookies and data. If you remove this, they will be blocked again.",
);
pub const TP_ALLOW_BUTTON: &Text = &Text::new("Permitir cookies de terceros", "Allow third-party cookies");
pub const TP_BLOCK_BUTTON: &Text = &Text::new("Volver a bloquearlas", "Block them again");
pub const SET_THIRD_PARTY_TEXT: &Text = &Text::new(
    "Bloqueadas, no se usan salvo en los sitios de esta lista. Las cookies particionadas se permiten, separadas por sitio.",
    "When blocked, they are only used on the sites in this list. Partitioned cookies are allowed, kept separate for each site.",
);
pub const SET_THIRD_PARTY_NONE: &Text = &Text::new("No hay excepciones ni accesos recordados.", "No exceptions or remembered access.");
pub const SET_THIRD_BLOCK: &Text = &Text::new("Bloquear cookies de terceros", "Block third-party cookies");
pub const SET_THIRD_INCOGNITO: &Text = &Text::new("Bloquearlas solo en incógnito", "Block them only in Incognito");
pub const SET_THIRD_ALLOW: &Text = &Text::new("Permitir cookies de terceros", "Allow third-party cookies");
pub const SET_THIRD_ALLOW_TEXT: &Text = &Text::new(
    "Las empresas incrustadas en muchas webs podrán reconocerte y seguir lo que haces de una a otra.",
    "Companies embedded in many websites will be able to recognise you and follow what you do from one to another.",
);
pub const SET_SITE_DATA: &Text = &Text::new("Cookies y datos de sitios", "Cookies and site data");
pub const SET_SITE_DATA_TEXT: &Text = &Text::new(
    "Permitir deja que un sitio use sus cookies aunque aparezca dentro de otro. Borrar al cerrar, además, borra sus datos al cerrar todas las ventanas. Bloquear impide todas sus cookies y datos desde la siguiente carga.",
    "Allow lets a site use its cookies even inside another one. Delete on close also deletes its data when you close all windows. Block stops all its cookies and data from the next load.",
);
pub const SET_CLEAR_ON_EXIT: &Text = &Text::new("Borrar los datos de los sitios al cerrar todas las ventanas", "Delete site data when you close all windows");
pub const CLEAR_ON_EXIT_SITE: &Text = &Text::new("Borrar al cerrar", "Delete on close");
pub const COOKIES_CLEARED: &Text = &Text::new("se borran al cerrar", "deleted on close");
pub const SITE_FIELD_HINT: &Text = &Text::new("Sitio, por ejemplo ejemplo.com", "Site, for example example.com");
pub const ALLOW_SITE: &Text = &Text::new("Permitir", "Allow");
pub const BLOCK_SITE: &Text = &Text::new("Bloquear", "Block");
pub const SITE_COOKIES: &Text = &Text::new("Cookies de este sitio", "This site's cookies");
pub const SITE_COOKIES_DEFAULT: &Text = &Text::new("según los ajustes", "as set in settings");
pub const SITE_COOKIES_KEPT: &Text =
    &Text::new("Vale desde la siguiente carga. Lo ya guardado no se borra.", "Applies from the next load. Saved data is not deleted.");
pub const ZOOM_RESET: &Text = &Text::new("Restablecer", "Reset");
pub const COOKIES_ALLOWED: &Text = &Text::new("permitidas", "allowed");
pub const COOKIES_BLOCKED: &Text = &Text::new("bloqueadas", "blocked");

// Marcadores
pub const BOOKMARK_ADDED: &Text = &Text::new("Marcador añadido", "Bookmark added");
pub const BOOKMARK_REMOVED: &Text = &Text::new("Marcador eliminado", "Bookmark removed");
pub const REMOVE: &Text = &Text::new("Quitar", "Remove");
pub const DONE: &Text = &Text::new("Hecho", "Done");
pub const BOOKMARKS_EMPTY: &Text = &Text::new(
    "Todavía no hay marcadores. Pulsa la estrella de la barra de direcciones o Ctrl+D para añadir uno.",
    "No bookmarks yet. Click the star in the address bar or press Ctrl+D to add one.",
);
pub const BOOKMARKS_EMPTY_BAR: &Text = &Text::new(
    "Para acceder rápidamente, añade tus marcadores aquí, en la barra de marcadores.",
    "For quick access, place your bookmarks here on the bookmarks bar.",
);

// Dialogos
pub const OK: &Text = &Text::new("Aceptar", "OK");
pub const CANCEL: &Text = &Text::new("Cancelar", "Cancel");
pub const THIS_PAGE_SAYS: &Text = &Text::new("Esta página dice", "This page says");
pub const EMBEDDED_PAGE_SAYS: &Text = &Text::new("Una página incrustada sin dirección dice", "An embedded page with no address says");
pub const DIALOG_MUTE: &Text = &Text::new("No dejar que esta página abra más diálogos", "Don't let this page create more dialogs");
pub const HANG_TITLE: &Text = &Text::new("La página no responde", "Page unresponsive");
pub const HANG_TEXT: &Text = &Text::new("Puedes esperar a que responda o salir de la página.", "You can wait for it to become responsive or exit the page.");
pub const HANG_KILL: &Text = &Text::new("Salir de la página", "Exit page");
pub const HANG_WAIT: &Text = &Text::new("Esperar", "Wait");
/// Dialogo del navegador antes de dejar una pagina que pide confirmarlo (`beforeunload`).
pub const LEAVE_TITLE: &Text = &Text::new("¿Salir del sitio?", "Leave site?");
pub const LEAVE_RELOAD_TITLE: &Text = &Text::new("¿Volver a cargar el sitio?", "Reload site?");
pub const LEAVE_TEXT: &Text = &Text::new("Es posible que no se guarden los cambios que hayas hecho.", "Changes that you made may not be saved.");
pub const LEAVE: &Text = &Text::new("Salir", "Leave");
pub const LEAVE_RELOAD: &Text = &Text::new("Volver a cargar", "Reload");

// Descargas
pub const RECENT_DOWNLOADS: &Text = &Text::new("Descargas recientes", "Recent downloads");
pub const SHOW_ALL_DOWNLOADS: &Text = &Text::new("Mostrar todas las descargas", "Show all downloads");
pub const SHOW_FULL_HISTORY: &Text = &Text::new("Mostrar historial completo", "Show Full History");
pub const DOWNLOADS_EMPTY: &Text = &Text::new("No hay descargas.", "No downloads.");
pub const CLEAR_ALL: &Text = &Text::new("Borrar todo", "Clear all");
pub const COPY_PATH: &Text = &Text::new("Copiar ruta", "Copy path");
pub const DL_COMPLETE: &Text = &Text::new("Completada", "Complete");
pub const DL_CANCELLED: &Text = &Text::new("Cancelada", "Canceled");
pub const DL_FAILED: &Text = &Text::new("Error en la descarga", "Download failed");
pub const DL_INTERRUPTED: &Text = &Text::new("Interrumpida", "Interrupted");
pub const RESUME: &Text = &Text::new("Reanudar", "Resume");
pub const CHANGE: &Text = &Text::new("Cambiar", "Change");
pub const CHOOSE_DOWNLOAD_DIR: &Text = &Text::new("Elegir la carpeta de descargas", "Choose the downloads folder");
pub const SAVE_AS: &Text = &Text::new("Guardar como", "Save as");

// Historial
pub const SEARCH_HISTORY: &Text = &Text::new("Buscar en el historial", "Search history");
pub const CLEAR_DATA_LINK: &Text = &Text::new("Borrar datos de navegación", "Delete browsing data");
pub const HISTORY_EMPTY: &Text = &Text::new("Las páginas que visites aparecerán aquí.", "Pages you visit will appear here.");
pub const HISTORY_INCOGNITO: &Text = &Text::new("El modo de incógnito no guarda el historial.", "Incognito mode doesn't save history.");
pub const TODAY: &Text = &Text::new("Hoy", "Today");
pub const YESTERDAY: &Text = &Text::new("Ayer", "Yesterday");

// Nueva pestana e incognito
pub const INCOGNITO_TITLE: &Text = &Text::new("Estás en modo de incógnito", "You've gone Incognito");
pub const INCOGNITO_TEXT: &Text = &Text::new(
    "Las demás personas que usen este dispositivo no verán tu actividad. RSmium no guardará tu historial de navegación, las cookies ni los datos de sitios, ni la información que introduzcas en formularios: todo se borra al cerrar las ventanas de incógnito. Las descargas y los marcadores que crees sí se conservan.\n\nTu actividad puede seguir siendo visible para los sitios web que visites, tu organización o centro educativo y tu proveedor de Internet.",
    "Others who use this device won't see your activity. RSmium won't save your browsing history, cookies and site data, or information entered in forms: all of it is deleted when you close your Incognito windows. Downloads and bookmarks you create are kept.\n\nYour activity might still be visible to websites you visit, your employer or school, and your internet service provider.",
);

// Ajustes
pub const SET_APPEARANCE: &Text = &Text::new("Aspecto", "Appearance");
pub const SET_THEME: &Text = &Text::new("Tema", "Theme");
pub const THEME_SYSTEM: &Text = &Text::new("Según el sistema", "Same as the system");
pub const THEME_LIGHT: &Text = &Text::new("Claro", "Light");
pub const THEME_DARK: &Text = &Text::new("Oscuro", "Dark");
pub const SET_HOME_BUTTON: &Text = &Text::new("Mostrar el botón de página principal", "Show home button");
pub const SET_BOOKMARKS: &Text = &Text::new("Marcadores", "Bookmarks");
pub const SET_SEARCH: &Text = &Text::new("Buscador", "Search engine");
pub const SET_SEARCH_HINT: &Text = &Text::new(
    "Buscador que se usa en la barra de direcciones. Lo que escribes no sale de tu equipo hasta que pulsas Intro.",
    "Search engine used in the address bar. What you type doesn't leave your computer until you press Enter.",
);
pub const SET_STARTUP: &Text = &Text::new("Al iniciar", "On startup");
pub const SET_KEEP_FORM_TEXT: &Text = &Text::new("Guardar también el texto a medio escribir en formularios", "Also keep text typed into forms");
pub const SET_KEEP_FORM_TEXT_HINT: &Text =
    &Text::new("Se guarda cifrado en este equipo; las contraseñas, nunca.", "Saved encrypted on this computer; passwords are never saved.");
pub const STARTUP_NEW_TAB: &Text = &Text::new("Abrir la página Nueva pestaña", "Open the New tab page");
pub const STARTUP_CONTINUE: &Text = &Text::new("Seguir donde lo dejaste", "Continue where you left off");
pub const PROFILE_HUNG: &Text = &Text::new(
    "El navegador ya está abierto pero no responde. ¿Cerrarlo y volver a abrirlo?",
    "The browser is already open but is not responding. Close it and open it again?",
);
pub const PROFILE_OLDER: &Text = &Text::new(
    "Hay abierta una versión anterior del navegador, que no puede compartir tus datos con esta. Ciérrala y pulsa Reintentar.",
    "An older version of the browser is open and cannot share your data with this one. Close it, then press Retry.",
);
pub const PROFILE_BUSY: &Text = &Text::new(
    "El navegador ya está abierto y no responde. Ciérralo (si hace falta, desde el Administrador de tareas) y vuelve a intentarlo.",
    "The browser is already open and is not responding. Close it (from Task Manager if needed) and try again.",
);
pub const SET_DOWNLOAD_DIR: &Text = &Text::new("Ubicación", "Location");
pub const SET_ASK_DOWNLOAD: &Text =
    &Text::new("Preguntar dónde se guardará cada archivo antes de descargarlo", "Ask where to save each file before downloading");
pub const SET_OPEN_PDF: &Text = &Text::new("Abrir los PDF en RSmium (si no, se descargan)", "Open PDFs in RSmium (otherwise they are downloaded)");
pub const SET_WEBM: &Text = &Text::new("Permitir vídeo WebM/VP9 con un aislamiento menor", "Allow WebM/VP9 video with weaker isolation");
pub const SET_WEBM_TEXT: &Text = &Text::new(
    "Windows solo carga estos códecs en un proceso que puede leer el registro de tu usuario. Sigue sin red ni acceso a tus archivos. Desactivado, los vídeos WebM no se reproducen.",
    "Windows only loads these codecs in a process that can read your user's registry. It still has no network or access to your files. When this is off, WebM videos don't play.",
);
pub const SET_PRIVACY: &Text = &Text::new("Privacidad y seguridad", "Privacy and security");
pub const SET_PRIVACY_TEXT: &Text = &Text::new(
    "Siempre activos: HTTPS primero, almacenamiento separado por sitio, sin sugerencias remotas ni telemetría.",
    "Always on: HTTPS first, storage partitioned by site, no remote suggestions and no telemetry.",
);
pub const SET_ABOUT: &Text = &Text::new("Acerca de RSmium", "About RSmium");
pub const SET_SYSTEM: &Text = &Text::new("Sistema", "System");
pub const SET_GPU: &Text = &Text::new("Usar aceleración por hardware cuando esté disponible", "Use hardware acceleration when available");
pub const SET_GPU_TEXT: &Text = &Text::new(
    "La composición de las ventanas y el vídeo usan la tarjeta gráfica en un proceso aislado, sin red ni acceso a tus archivos. El cambio se aplica al reiniciar RSmium.",
    "Window composition and video use the graphics card in an isolated process with no network or access to your files. The change takes effect when RSmium restarts.",
);
pub const SET_LANGUAGE: &Text = &Text::new("Idioma", "Language");
pub const SET_LANGUAGE_TEXT: &Text = &Text::new(
    "Idioma de la interfaz de RSmium y el que se pide a los sitios web. El cambio se aplica al reiniciar RSmium.",
    "Language of RSmium's interface and the one requested from websites. The change takes effect when RSmium restarts.",
);
pub const LANGUAGE_SYSTEM: &Text = &Text::new("Según el sistema", "Same as the system");
pub const LANGUAGE_ENGLISH: &Text = &Text::new("English", "English");
pub const LANGUAGE_SPANISH: &Text = &Text::new("Español", "Español");

// Borrar datos
pub const CLEAR_RANGE: &Text = &Text::new("Intervalo de tiempo", "Time range");
pub const CLEAR_HISTORY: &Text = &Text::new("Historial de navegación", "Browsing history");
pub const CLEAR_COOKIES: &Text = &Text::new("Cookies y otros datos de sitios", "Cookies and other site data");
pub const CLEAR_CACHE: &Text = &Text::new("Archivos e imágenes almacenados en caché", "Cached images and files");
pub const CLEAR_DOWNLOADS: &Text = &Text::new("Historial de descargas", "Download history");
pub const CLEAR_SITE_SETTINGS: &Text = &Text::new("Permisos y excepciones de sitios", "Site permissions and exceptions");
pub const CLEAR_BUTTON: &Text = &Text::new("Borrar datos", "Delete data");
pub const RANGE_HOUR: &Text = &Text::new("Última hora", "Last hour");
pub const RANGE_DAY: &Text = &Text::new("Últimas 24 horas", "Last 24 hours");
pub const RANGE_WEEK: &Text = &Text::new("Últimos 7 días", "Last 7 days");
pub const RANGE_MONTH: &Text = &Text::new("Últimas 4 semanas", "Last 4 weeks");
pub const RANGE_ALL: &Text = &Text::new("Desde siempre", "All time");

// Errores
pub const ERR_TITLE: &Text = &Text::new("No se puede acceder a este sitio", "This site can't be reached");
pub const ERR_INVALID_URL: &Text = &Text::new("La dirección no es válida.", "The address is not valid.");
pub const ERR_FILE: &Text = &Text::new("No se ha podido leer el archivo", "The file couldn't be read");
pub const CERT_TITLE: &Text = &Text::new("La conexión no es privada", "Your connection is not private");
pub const HTTP_TITLE: &Text = &Text::new("La conexión con este sitio no es segura", "Your connection to this site is not secure");
pub const CRASH_TITLE: &Text =
    &Text::new("¡Vaya! Se ha producido un error al mostrar esta página", "Aw, Snap! Something went wrong while displaying this webpage");
pub const UNSUPPORTED_TITLE: &Text = &Text::new("No se puede abrir esta dirección", "This address can't be opened");
pub const RESUBMIT_TITLE: &Text = &Text::new("El formulario no se ha vuelto a enviar", "The form was not sent again");
pub const RESUBMIT_TEXT: &Text = &Text::new(
    "Esta página llegó al enviar un formulario. No se vuelve a pedir, para no repetir lo que hiciste (por ejemplo, un pedido o un pago). Si lo necesitas, vuelve al formulario y envíalo de nuevo.",
    "This page came from sending a form. It is not requested again, so that what you did (an order or a payment, for example) is not repeated. If you need to, go back to the form and send it again.",
);
pub const RESUBMIT_ASK_TEXT: &Text = &Text::new(
    "Esta página llegó al enviar un formulario. No se vuelve a enviar sin preguntarte, para no repetir lo que hiciste (por ejemplo, un pedido o un pago).",
    "This page came from sending a form. It is not sent again without asking you, so that what you did (an order or a payment, for example) is not repeated.",
);
pub const RESEND_TITLE: &Text = &Text::new("¿Reenviar el formulario?", "Send the form again?");
pub const RESEND: &Text = &Text::new("Reenviar", "Send again");
pub const UPLOAD: &Text = &Text::new("Subir", "Upload");
pub const ALL_FILES: &Text = &Text::new("Todos los archivos", "All files");
pub const ACCEPTED_FILES: &Text = &Text::new("Archivos admitidos", "Supported files");
pub const RESEND_FORM: &Text = &Text::new("Reenviar el formulario", "Send the form again");
pub const OPEN_ADDRESS: &Text = &Text::new("Abrir la dirección", "Open the address");
pub const BACK_TO_SAFETY: &Text = &Text::new("Volver a seguridad", "Back to safety");
pub const ADVANCED: &Text = &Text::new("Configuración avanzada", "Advanced");
pub const HIDE_DETAILS: &Text = &Text::new("Ocultar detalles", "Hide details");
pub const GO_BACK: &Text = &Text::new("Volver", "Go back");
pub const CONTINUE_HTTP: &Text = &Text::new("Continuar al sitio", "Continue to site");

// Gestor de contrasenas y autorrelleno
pub const PASSWORDS: &Text = &Text::new("Gestor de contraseñas", "Password Manager");
pub const ADDRESSES: &Text = &Text::new("Direcciones y más", "Addresses and more");
pub const AUTOFILL: &Text = &Text::new("Autocompletar y contraseñas", "Autofill and passwords");
pub const PW_SAVE_TITLE: &Text = &Text::new("¿Guardar contraseña?", "Save password?");
pub const PW_UPDATE_TITLE: &Text = &Text::new("¿Actualizar contraseña?", "Update password?");
pub const PW_SAVE: &Text = &Text::new("Guardar", "Save");
pub const PW_UPDATE: &Text = &Text::new("Actualizar", "Update");
pub const PW_NEVER: &Text = &Text::new("Nunca", "Never");
pub const PW_NOT_NOW: &Text = &Text::new("Ahora no", "Not now");
pub const PW_NO_USERNAME: &Text = &Text::new("(sin nombre de usuario)", "(no username)");
pub const PW_SUGGEST: &Text = &Text::new("Sugerir contraseña segura", "Suggest strong password");
pub const PW_SUGGEST_DETAIL: &Text =
    &Text::new("Se guardará en el Gestor de contraseñas al enviar el formulario", "It will be saved in the Password Manager when you submit the form");
pub const PW_MANAGE: &Text = &Text::new("Gestionar contraseñas…", "Manage passwords…");
pub const PW_MANAGE_ADDRESSES: &Text = &Text::new("Gestionar direcciones…", "Manage addresses…");
pub const PW_SEARCH: &Text = &Text::new("Buscar contraseñas", "Search passwords");
pub const PW_EMPTY: &Text = &Text::new("Las contraseñas que guardes aparecerán aquí.", "Passwords you save will appear here.");
pub const PW_NONE_FOUND: &Text = &Text::new("No se ha encontrado ninguna contraseña.", "No passwords found.");
pub const PW_SHOW: &Text = &Text::new("Mostrar", "Show");
pub const PW_HIDE: &Text = &Text::new("Ocultar", "Hide");
pub const PW_COPY: &Text = &Text::new("Copiar", "Copy");
pub const PW_EDIT: &Text = &Text::new("Editar", "Edit");
pub const PW_DELETE: &Text = &Text::new("Eliminar", "Delete");
pub const PW_USERNAME: &Text = &Text::new("Nombre de usuario", "Username");
pub const PW_PASSWORD: &Text = &Text::new("Contraseña", "Password");
pub const PW_EXPORT: &Text = &Text::new("Exportar contraseñas…", "Export passwords…");
pub const PW_IMPORT: &Text = &Text::new("Importar contraseñas…", "Import passwords…");
pub const PW_EXPORT_WARNING: &Text = &Text::new(
    "Las contraseñas se guardarán en un archivo de texto SIN CIFRAR. Cualquier persona o programa que pueda leer ese archivo verá todas tus contraseñas. Bórralo en cuanto termines de usarlo.",
    "Your passwords will be saved in an UNENCRYPTED text file. Anyone or any program that can read that file will see all your passwords. Delete it as soon as you're done with it.",
);
pub const PW_EXPORT_CONFIRM: &Text = &Text::new("Exportar sin cifrar", "Export unencrypted");
pub const PW_EXPORT_FILE: &Text = &Text::new("Contraseñas de RSmium.csv", "RSmium Passwords.csv");
pub const PW_IMPORT_WARNING: &Text = &Text::new(
    "Importa solo archivos CSV en los que confíes. Después borra el archivo: no va cifrado.",
    "Only import CSV files you trust. Delete the file afterwards: it isn't encrypted.",
);
pub const PW_NEVER_LIST: &Text = &Text::new("Sitios que nunca guardan contraseñas", "Sites that never save passwords");
pub const PW_OFFER_SAVE: &Text = &Text::new("Ofrecer guardar contraseñas", "Offer to save passwords");
pub const PW_INCOGNITO: &Text = &Text::new("Ofrecer lo guardado en ventanas de incógnito", "Offer saved data in Incognito windows");
pub const PW_INCOGNITO_TEXT: &Text = &Text::new(
    "En incógnito nunca se guarda nada; con esta opción se pueden rellenar las contraseñas y direcciones que ya tienes.",
    "Nothing is ever saved in Incognito; with this option, passwords and addresses you already have can be filled in.",
);
pub const PW_REAUTH_CAPTION: &Text = &Text::new("RSmium", "RSmium");
pub const PW_REAUTH_MESSAGE: &Text = &Text::new(
    "RSmium quiere mostrar o exportar tus contraseñas. Escribe la contraseña de Windows para permitirlo.",
    "RSmium is trying to show or export your passwords. Type your Windows password to allow this.",
);
pub const PW_REAUTH_UNAVAILABLE: &Text = &Text::new(
    "Windows no ofrece la comprobación de identidad: las contraseñas no se pueden mostrar, copiar ni exportar.",
    "Windows doesn't offer identity verification: passwords can't be shown, copied or exported.",
);
pub const PW_REAUTH_FAILED: &Text = &Text::new("No se ha podido comprobar tu identidad.", "Your identity couldn't be verified.");
pub const PW_COPIED: &Text =
    &Text::new("Contraseña copiada. El portapapeles se vaciará en 30 segundos.", "Password copied. The clipboard will be cleared in 30 seconds.");
pub const PW_EDIT_DUPLICATE: &Text =
    &Text::new("Ya hay una contraseña guardada con ese nombre de usuario para este sitio.", "A password with that username is already saved for this site.");
pub const PW_SAVE_CHANGES: &Text = &Text::new("Guardar cambios", "Save changes");
pub const PW_EXPORTED: &Text = &Text::new("Contraseñas exportadas.", "Passwords exported.");
pub const PW_FILE_ERROR: &Text = &Text::new("No se ha podido usar el archivo.", "The file couldn't be used.");
pub const PW_UNREAD: &Text = &Text::new(
    "Ahora no se pueden leer las contraseñas guardadas antes. No se han perdido: se volverá a intentar. Las que guardes mientras tanto se conservan.",
    "Previously saved passwords can't be read right now. They aren't lost: we'll keep trying. Anything you save meanwhile is kept.",
);
pub const ADDR_UNREAD: &Text = &Text::new(
    "Ahora no se pueden leer las direcciones guardadas antes. No se han perdido: se volverá a intentar. Las que añadas mientras tanto se conservan.",
    "Previously saved addresses can't be read right now. They aren't lost: we'll keep trying. Anything you add meanwhile is kept.",
);
pub const ADDR_ENABLE: &Text = &Text::new("Guardar y rellenar direcciones", "Save and fill addresses");
pub const ADDR_ENABLE_TEXT: &Text = &Text::new(
    "Incluye nombre, dirección, correo y teléfono. Nunca se guardan tarjetas de pago.",
    "Includes name, address, email and phone number. Payment cards are never saved.",
);
pub const ADDR_ADD: &Text = &Text::new("Añadir dirección", "Add address");
pub const ADDR_EMPTY: &Text = &Text::new("No hay direcciones guardadas.", "No saved addresses.");
pub const ADDR_NAME: &Text = &Text::new("Nombre y apellidos", "Full name");
pub const ADDR_COMPANY: &Text = &Text::new("Empresa", "Company");
pub const ADDR_STREET: &Text = &Text::new("Dirección", "Street address");
pub const ADDR_CITY: &Text = &Text::new("Ciudad", "City");
pub const ADDR_REGION: &Text = &Text::new("Provincia", "State / Province");
pub const ADDR_POSTAL: &Text = &Text::new("Código postal", "Postal code");
pub const ADDR_COUNTRY: &Text = &Text::new("País", "Country");
pub const ADDR_EMAIL: &Text = &Text::new("Correo electrónico", "Email");
pub const ADDR_PHONE: &Text = &Text::new("Teléfono", "Phone");

// Formularios de las paginas (renderer): validacion y control de archivos, como Chrome
pub const FORM_CHECKBOX: &Text = &Text::new("Marca esta casilla si quieres continuar.", "Please check this box if you want to proceed.");
pub const FORM_RADIO: &Text = &Text::new("Selecciona una de estas opciones.", "Please select one of these options.");
pub const FORM_SELECT: &Text = &Text::new("Selecciona un elemento de la lista.", "Please select an item in the list.");
pub const FORM_FILE: &Text = &Text::new("Selecciona un archivo.", "Please select a file.");
pub const FORM_REQUIRED: &Text = &Text::new("Rellena este campo.", "Please fill out this field.");
pub const FORM_EMAIL: &Text = &Text::new("Introduce una dirección de correo electrónico.", "Please enter an email address.");
pub const FORM_URL: &Text = &Text::new("Introduce una URL.", "Please enter a URL.");
pub const FORM_NUMBER: &Text = &Text::new("Introduce un número.", "Please enter a number.");
pub const FORM_INVALID: &Text = &Text::new("Introduce un valor válido.", "Please enter a valid value.");
pub const FORM_PATTERN: &Text = &Text::new("Utiliza un formato que coincida con el solicitado.", "Please match the requested format.");
pub const FILE_BUTTON: &Text = &Text::new("Seleccionar archivo", "Choose File");
pub const FILES_BUTTON: &Text = &Text::new("Seleccionar archivos", "Choose Files");
pub const FILE_NONE: &Text = &Text::new("Ningún archivo seleccionado", "No file chosen");
pub const SUBMIT_BUTTON: &Text = &Text::new("Enviar", "Submit");
pub const RESET_BUTTON: &Text = &Text::new("Restablecer", "Reset");
pub const DETAILS_SUMMARY: &Text = &Text::new("Detalles", "Details");

/// Todas las constantes de texto, para las pruebas de traduccion (una prueba comprueba que no falta
/// ninguna).
pub const ALL: &[(&str, &Text)] = &[
    ("PROV_BANNER", PROV_BANNER),
    ("PROV_TYPE", PROV_TYPE),
    ("PROV_STATUS", PROV_STATUS),
    ("PROV_INCOMPLETE", PROV_INCOMPLETE),
    ("PROV_TRUNCATED", PROV_TRUNCATED),
    ("PDF_DOWNLOAD", PDF_DOWNLOAD),
    ("PDF_FIT", PDF_FIT),
    ("PDF_LOADING", PDF_LOADING),
    ("PDF_FAILED", PDF_FAILED),
    ("PDF_PASSWORD", PDF_PASSWORD),
    ("PDF_TOO_BIG", PDF_TOO_BIG),
    ("PDF_INCOMPLETE", PDF_INCOMPLETE),
    ("PDF_GO_TO_PAGE", PDF_GO_TO_PAGE),
    ("NAV_BLOCKED_SCHEME", NAV_BLOCKED_SCHEME),
    ("FETCH_REJECTED", FETCH_REJECTED),
    ("FRAME_BLOCKED", FRAME_BLOCKED),
    ("FRAME_LIMIT", FRAME_LIMIT),
    ("FRAME_CRASHED", FRAME_CRASHED),
    ("FRAME_HUNG_CLOSED", FRAME_HUNG_CLOSED),
    ("FRAME_HUNG", FRAME_HUNG),
    ("NAV_BLOCKED_FRAME", NAV_BLOCKED_FRAME),
    ("NEW_TAB", NEW_TAB),
    ("NEW_WINDOW", NEW_WINDOW),
    ("NEW_INCOGNITO", NEW_INCOGNITO),
    ("INCOGNITO", INCOGNITO),
    ("TAB_NEW_RIGHT", TAB_NEW_RIGHT),
    ("RELOAD", RELOAD),
    ("DUPLICATE", DUPLICATE),
    ("PIN", PIN),
    ("UNPIN", UNPIN),
    ("MUTE_TAB", MUTE_TAB),
    ("UNMUTE_TAB", UNMUTE_TAB),
    ("STOP_CAPTURE", STOP_CAPTURE),
    ("BLOCK_CAPTURE", BLOCK_CAPTURE),
    ("CLOSE", CLOSE),
    ("CLOSE_OTHERS", CLOSE_OTHERS),
    ("CLOSE_RIGHT", CLOSE_RIGHT),
    ("REOPEN_CLOSED", REOPEN_CLOSED),
    ("UNLOADED_TITLE", UNLOADED_TITLE),
    ("HISTORY", HISTORY),
    ("DOWNLOADS", DOWNLOADS),
    ("BOOKMARKS", BOOKMARKS),
    ("BOOKMARK_THIS", BOOKMARK_THIS),
    ("SHOW_BOOKMARKS_BAR", SHOW_BOOKMARKS_BAR),
    ("BOOKMARK_MANAGER", BOOKMARK_MANAGER),
    ("ZOOM", ZOOM),
    ("FIND", FIND),
    ("CLEAR_DATA", CLEAR_DATA),
    ("SETTINGS", SETTINGS),
    ("EXIT", EXIT),
    ("KEY_SHIFT", KEY_SHIFT),
    ("KEY_DELETE", KEY_DELETE),
    ("KEY_LEFT", KEY_LEFT),
    ("KEY_RIGHT", KEY_RIGHT),
    ("BACK", BACK),
    ("FORWARD", FORWARD),
    ("OPEN_LINK_TAB", OPEN_LINK_TAB),
    ("OPEN_LINK_WINDOW", OPEN_LINK_WINDOW),
    ("OPEN_LINK_INCOGNITO", OPEN_LINK_INCOGNITO),
    ("COPY_LINK", COPY_LINK),
    ("OPEN_IMAGE_TAB", OPEN_IMAGE_TAB),
    ("COPY_IMAGE_URL", COPY_IMAGE_URL),
    ("MEDIA_LOOP", MEDIA_LOOP),
    ("MEDIA_CONTROLS", MEDIA_CONTROLS),
    ("OPEN_VIDEO_TAB", OPEN_VIDEO_TAB),
    ("COPY_VIDEO_URL", COPY_VIDEO_URL),
    ("OPEN_AUDIO_TAB", OPEN_AUDIO_TAB),
    ("COPY_AUDIO_URL", COPY_AUDIO_URL),
    ("UNDO", UNDO),
    ("REDO", REDO),
    ("CUT", CUT),
    ("COPY", COPY),
    ("PASTE", PASTE),
    ("SELECT_ALL", SELECT_ALL),
    ("NOT_SECURE", NOT_SECURE),
    ("CONN_SECURE", CONN_SECURE),
    ("CONN_SECURE_TEXT", CONN_SECURE_TEXT),
    ("CONN_INSECURE", CONN_INSECURE),
    ("CONN_INSECURE_TEXT", CONN_INSECURE_TEXT),
    ("CONN_DANGEROUS", CONN_DANGEROUS),
    ("CONN_DANGEROUS_TEXT", CONN_DANGEROUS_TEXT),
    ("CONN_FILE", CONN_FILE),
    ("CONN_INTERNAL", CONN_INTERNAL),
    ("CERTIFICATE", CERTIFICATE),
    ("PROTOCOL", PROTOCOL),
    ("CLEAR_SITE_DATA", CLEAR_SITE_DATA),
    ("RESET_PERMISSIONS", RESET_PERMISSIONS),
    ("JAVASCRIPT", JAVASCRIPT),
    ("SET_JAVASCRIPT", SET_JAVASCRIPT),
    ("ALLOW_HERE", ALLOW_HERE),
    ("BLOCK_HERE", BLOCK_HERE),
    ("RESET", RESET),
    ("ALLOWED", ALLOWED),
    ("BLOCKED", BLOCKED),
    ("ALLOW", ALLOW),
    ("BLOCK", BLOCK),
    ("MULTIPLE_DOWNLOADS", MULTIPLE_DOWNLOADS),
    ("THIRD_PARTY_COOKIES", THIRD_PARTY_COOKIES),
    ("TP_BLOCKED_TITLE", TP_BLOCKED_TITLE),
    ("TP_ALLOWED_TITLE", TP_ALLOWED_TITLE),
    ("TP_BLOCKED_TEXT", TP_BLOCKED_TEXT),
    ("TP_ALLOWED_TEXT", TP_ALLOWED_TEXT),
    ("TP_ALLOW_BUTTON", TP_ALLOW_BUTTON),
    ("TP_BLOCK_BUTTON", TP_BLOCK_BUTTON),
    ("SET_THIRD_PARTY_TEXT", SET_THIRD_PARTY_TEXT),
    ("SET_THIRD_PARTY_NONE", SET_THIRD_PARTY_NONE),
    ("SET_THIRD_BLOCK", SET_THIRD_BLOCK),
    ("SET_THIRD_INCOGNITO", SET_THIRD_INCOGNITO),
    ("SET_THIRD_ALLOW", SET_THIRD_ALLOW),
    ("SET_THIRD_ALLOW_TEXT", SET_THIRD_ALLOW_TEXT),
    ("SET_SITE_DATA", SET_SITE_DATA),
    ("SET_SITE_DATA_TEXT", SET_SITE_DATA_TEXT),
    ("SET_CLEAR_ON_EXIT", SET_CLEAR_ON_EXIT),
    ("CLEAR_ON_EXIT_SITE", CLEAR_ON_EXIT_SITE),
    ("COOKIES_CLEARED", COOKIES_CLEARED),
    ("SITE_FIELD_HINT", SITE_FIELD_HINT),
    ("ALLOW_SITE", ALLOW_SITE),
    ("BLOCK_SITE", BLOCK_SITE),
    ("SITE_COOKIES", SITE_COOKIES),
    ("SITE_COOKIES_DEFAULT", SITE_COOKIES_DEFAULT),
    ("SITE_COOKIES_KEPT", SITE_COOKIES_KEPT),
    ("ZOOM_RESET", ZOOM_RESET),
    ("COOKIES_ALLOWED", COOKIES_ALLOWED),
    ("COOKIES_BLOCKED", COOKIES_BLOCKED),
    ("BOOKMARK_ADDED", BOOKMARK_ADDED),
    ("BOOKMARK_REMOVED", BOOKMARK_REMOVED),
    ("REMOVE", REMOVE),
    ("DONE", DONE),
    ("BOOKMARKS_EMPTY", BOOKMARKS_EMPTY),
    ("BOOKMARKS_EMPTY_BAR", BOOKMARKS_EMPTY_BAR),
    ("OK", OK),
    ("CANCEL", CANCEL),
    ("THIS_PAGE_SAYS", THIS_PAGE_SAYS),
    ("EMBEDDED_PAGE_SAYS", EMBEDDED_PAGE_SAYS),
    ("DIALOG_MUTE", DIALOG_MUTE),
    ("HANG_TITLE", HANG_TITLE),
    ("HANG_TEXT", HANG_TEXT),
    ("HANG_KILL", HANG_KILL),
    ("HANG_WAIT", HANG_WAIT),
    ("LEAVE_TITLE", LEAVE_TITLE),
    ("LEAVE_RELOAD_TITLE", LEAVE_RELOAD_TITLE),
    ("LEAVE_TEXT", LEAVE_TEXT),
    ("LEAVE", LEAVE),
    ("LEAVE_RELOAD", LEAVE_RELOAD),
    ("RECENT_DOWNLOADS", RECENT_DOWNLOADS),
    ("SHOW_ALL_DOWNLOADS", SHOW_ALL_DOWNLOADS),
    ("SHOW_FULL_HISTORY", SHOW_FULL_HISTORY),
    ("DOWNLOADS_EMPTY", DOWNLOADS_EMPTY),
    ("CLEAR_ALL", CLEAR_ALL),
    ("COPY_PATH", COPY_PATH),
    ("DL_COMPLETE", DL_COMPLETE),
    ("DL_CANCELLED", DL_CANCELLED),
    ("DL_FAILED", DL_FAILED),
    ("DL_INTERRUPTED", DL_INTERRUPTED),
    ("RESUME", RESUME),
    ("CHANGE", CHANGE),
    ("CHOOSE_DOWNLOAD_DIR", CHOOSE_DOWNLOAD_DIR),
    ("SAVE_AS", SAVE_AS),
    ("SEARCH_HISTORY", SEARCH_HISTORY),
    ("CLEAR_DATA_LINK", CLEAR_DATA_LINK),
    ("HISTORY_EMPTY", HISTORY_EMPTY),
    ("HISTORY_INCOGNITO", HISTORY_INCOGNITO),
    ("TODAY", TODAY),
    ("YESTERDAY", YESTERDAY),
    ("INCOGNITO_TITLE", INCOGNITO_TITLE),
    ("INCOGNITO_TEXT", INCOGNITO_TEXT),
    ("SET_APPEARANCE", SET_APPEARANCE),
    ("SET_THEME", SET_THEME),
    ("THEME_SYSTEM", THEME_SYSTEM),
    ("THEME_LIGHT", THEME_LIGHT),
    ("THEME_DARK", THEME_DARK),
    ("SET_HOME_BUTTON", SET_HOME_BUTTON),
    ("SET_BOOKMARKS", SET_BOOKMARKS),
    ("SET_SEARCH", SET_SEARCH),
    ("SET_SEARCH_HINT", SET_SEARCH_HINT),
    ("SET_STARTUP", SET_STARTUP),
    ("SET_KEEP_FORM_TEXT", SET_KEEP_FORM_TEXT),
    ("SET_KEEP_FORM_TEXT_HINT", SET_KEEP_FORM_TEXT_HINT),
    ("STARTUP_NEW_TAB", STARTUP_NEW_TAB),
    ("STARTUP_CONTINUE", STARTUP_CONTINUE),
    ("PROFILE_HUNG", PROFILE_HUNG),
    ("PROFILE_OLDER", PROFILE_OLDER),
    ("PROFILE_BUSY", PROFILE_BUSY),
    ("SET_DOWNLOAD_DIR", SET_DOWNLOAD_DIR),
    ("SET_ASK_DOWNLOAD", SET_ASK_DOWNLOAD),
    ("SET_OPEN_PDF", SET_OPEN_PDF),
    ("SET_WEBM", SET_WEBM),
    ("SET_WEBM_TEXT", SET_WEBM_TEXT),
    ("SET_PRIVACY", SET_PRIVACY),
    ("SET_PRIVACY_TEXT", SET_PRIVACY_TEXT),
    ("SET_ABOUT", SET_ABOUT),
    ("SET_SYSTEM", SET_SYSTEM),
    ("SET_GPU", SET_GPU),
    ("SET_GPU_TEXT", SET_GPU_TEXT),
    ("SET_LANGUAGE", SET_LANGUAGE),
    ("SET_LANGUAGE_TEXT", SET_LANGUAGE_TEXT),
    ("LANGUAGE_SYSTEM", LANGUAGE_SYSTEM),
    ("LANGUAGE_ENGLISH", LANGUAGE_ENGLISH),
    ("LANGUAGE_SPANISH", LANGUAGE_SPANISH),
    ("CLEAR_RANGE", CLEAR_RANGE),
    ("CLEAR_HISTORY", CLEAR_HISTORY),
    ("CLEAR_COOKIES", CLEAR_COOKIES),
    ("CLEAR_CACHE", CLEAR_CACHE),
    ("CLEAR_DOWNLOADS", CLEAR_DOWNLOADS),
    ("CLEAR_SITE_SETTINGS", CLEAR_SITE_SETTINGS),
    ("CLEAR_BUTTON", CLEAR_BUTTON),
    ("RANGE_HOUR", RANGE_HOUR),
    ("RANGE_DAY", RANGE_DAY),
    ("RANGE_WEEK", RANGE_WEEK),
    ("RANGE_MONTH", RANGE_MONTH),
    ("RANGE_ALL", RANGE_ALL),
    ("ERR_TITLE", ERR_TITLE),
    ("ERR_INVALID_URL", ERR_INVALID_URL),
    ("ERR_FILE", ERR_FILE),
    ("CERT_TITLE", CERT_TITLE),
    ("HTTP_TITLE", HTTP_TITLE),
    ("CRASH_TITLE", CRASH_TITLE),
    ("UNSUPPORTED_TITLE", UNSUPPORTED_TITLE),
    ("RESUBMIT_TITLE", RESUBMIT_TITLE),
    ("RESUBMIT_TEXT", RESUBMIT_TEXT),
    ("RESUBMIT_ASK_TEXT", RESUBMIT_ASK_TEXT),
    ("RESEND_TITLE", RESEND_TITLE),
    ("RESEND", RESEND),
    ("UPLOAD", UPLOAD),
    ("ALL_FILES", ALL_FILES),
    ("ACCEPTED_FILES", ACCEPTED_FILES),
    ("RESEND_FORM", RESEND_FORM),
    ("OPEN_ADDRESS", OPEN_ADDRESS),
    ("BACK_TO_SAFETY", BACK_TO_SAFETY),
    ("ADVANCED", ADVANCED),
    ("HIDE_DETAILS", HIDE_DETAILS),
    ("GO_BACK", GO_BACK),
    ("CONTINUE_HTTP", CONTINUE_HTTP),
    ("PASSWORDS", PASSWORDS),
    ("ADDRESSES", ADDRESSES),
    ("AUTOFILL", AUTOFILL),
    ("PW_SAVE_TITLE", PW_SAVE_TITLE),
    ("PW_UPDATE_TITLE", PW_UPDATE_TITLE),
    ("PW_SAVE", PW_SAVE),
    ("PW_UPDATE", PW_UPDATE),
    ("PW_NEVER", PW_NEVER),
    ("PW_NOT_NOW", PW_NOT_NOW),
    ("PW_NO_USERNAME", PW_NO_USERNAME),
    ("PW_SUGGEST", PW_SUGGEST),
    ("PW_SUGGEST_DETAIL", PW_SUGGEST_DETAIL),
    ("PW_MANAGE", PW_MANAGE),
    ("PW_MANAGE_ADDRESSES", PW_MANAGE_ADDRESSES),
    ("PW_SEARCH", PW_SEARCH),
    ("PW_EMPTY", PW_EMPTY),
    ("PW_NONE_FOUND", PW_NONE_FOUND),
    ("PW_SHOW", PW_SHOW),
    ("PW_HIDE", PW_HIDE),
    ("PW_COPY", PW_COPY),
    ("PW_EDIT", PW_EDIT),
    ("PW_DELETE", PW_DELETE),
    ("PW_USERNAME", PW_USERNAME),
    ("PW_PASSWORD", PW_PASSWORD),
    ("PW_EXPORT", PW_EXPORT),
    ("PW_IMPORT", PW_IMPORT),
    ("PW_EXPORT_WARNING", PW_EXPORT_WARNING),
    ("PW_EXPORT_CONFIRM", PW_EXPORT_CONFIRM),
    ("PW_EXPORT_FILE", PW_EXPORT_FILE),
    ("PW_IMPORT_WARNING", PW_IMPORT_WARNING),
    ("PW_NEVER_LIST", PW_NEVER_LIST),
    ("PW_OFFER_SAVE", PW_OFFER_SAVE),
    ("PW_INCOGNITO", PW_INCOGNITO),
    ("PW_INCOGNITO_TEXT", PW_INCOGNITO_TEXT),
    ("PW_REAUTH_CAPTION", PW_REAUTH_CAPTION),
    ("PW_REAUTH_MESSAGE", PW_REAUTH_MESSAGE),
    ("PW_REAUTH_UNAVAILABLE", PW_REAUTH_UNAVAILABLE),
    ("PW_REAUTH_FAILED", PW_REAUTH_FAILED),
    ("PW_COPIED", PW_COPIED),
    ("PW_EDIT_DUPLICATE", PW_EDIT_DUPLICATE),
    ("PW_SAVE_CHANGES", PW_SAVE_CHANGES),
    ("PW_EXPORTED", PW_EXPORTED),
    ("PW_FILE_ERROR", PW_FILE_ERROR),
    ("PW_UNREAD", PW_UNREAD),
    ("ADDR_UNREAD", ADDR_UNREAD),
    ("ADDR_ENABLE", ADDR_ENABLE),
    ("ADDR_ENABLE_TEXT", ADDR_ENABLE_TEXT),
    ("ADDR_ADD", ADDR_ADD),
    ("ADDR_EMPTY", ADDR_EMPTY),
    ("ADDR_NAME", ADDR_NAME),
    ("ADDR_COMPANY", ADDR_COMPANY),
    ("ADDR_STREET", ADDR_STREET),
    ("ADDR_CITY", ADDR_CITY),
    ("ADDR_REGION", ADDR_REGION),
    ("ADDR_POSTAL", ADDR_POSTAL),
    ("ADDR_COUNTRY", ADDR_COUNTRY),
    ("ADDR_EMAIL", ADDR_EMAIL),
    ("ADDR_PHONE", ADDR_PHONE),
    ("FORM_CHECKBOX", FORM_CHECKBOX),
    ("FORM_RADIO", FORM_RADIO),
    ("FORM_SELECT", FORM_SELECT),
    ("FORM_FILE", FORM_FILE),
    ("FORM_REQUIRED", FORM_REQUIRED),
    ("FORM_EMAIL", FORM_EMAIL),
    ("FORM_URL", FORM_URL),
    ("FORM_NUMBER", FORM_NUMBER),
    ("FORM_INVALID", FORM_INVALID),
    ("FORM_PATTERN", FORM_PATTERN),
    ("FILE_BUTTON", FILE_BUTTON),
    ("FILES_BUTTON", FILES_BUTTON),
    ("FILE_NONE", FILE_NONE),
    ("SUBMIT_BUTTON", SUBMIT_BUTTON),
    ("RESET_BUTTON", RESET_BUTTON),
    ("DETAILS_SUMMARY", DETAILS_SUMMARY),
    ("CAPTIONS_OFF", CAPTIONS_OFF),
    ("CAPTIONS_UNKNOWN", CAPTIONS_UNKNOWN),
    ("PIP_TITLE", PIP_TITLE),
    ("MEDIA_INCOGNITO", MEDIA_INCOGNITO),
    ("FULLSCREEN_EXIT", FULLSCREEN_EXIT),
    ("FULLSCREEN_POINTER_EXIT", FULLSCREEN_POINTER_EXIT),
    ("POINTER_EXIT", POINTER_EXIT),
];

/// Intervalos de "Borrar datos", del mas corto al mas largo.
pub const CLEAR_RANGES: [&Text; 5] = [RANGE_HOUR, RANGE_DAY, RANGE_WEEK, RANGE_MONTH, RANGE_ALL];

/// Campos de una direccion, en el orden del formulario.
pub const ADDR_FIELDS: [&Text; 9] = [ADDR_NAME, ADDR_COMPANY, ADDR_STREET, ADDR_CITY, ADDR_REGION, ADDR_POSTAL, ADDR_COUNTRY, ADDR_EMAIL, ADDR_PHONE];

/// Atajo de teclado con los nombres de las teclas en el idioma actual. La entrada va en ingles:
/// `Ctrl+Shift+N` sale `Ctrl+Mayús+N` en espanol.
pub fn shortcut(keys: &str) -> String {
    keys.split('+')
        .map(|k| match k {
            "Shift" => KEY_SHIFT.get(),
            "Del" => KEY_DELETE.get(),
            "Left" => KEY_LEFT.get(),
            "Right" => KEY_RIGHT.get(),
            other => other,
        })
        .collect::<Vec<_>>()
        .join("+")
}

pub fn omnibox_placeholder(engine: &str) -> String {
    tr(format!("Busca con {engine} o escribe una URL"), format!("Search {engine} or type a URL"))
}

pub fn search_with(engine: &str) -> String {
    tr(format!("Buscar con {engine}"), format!("Search with {engine}"))
}

pub fn search_for(text: &str, engine: &str) -> String {
    tr(format!("Buscar \u{201C}{text}\u{201D} con {engine}"), format!("Search {engine} for \u{201C}{text}\u{201D}"))
}

pub fn waiting_for(host: &str) -> String {
    tr(format!("Esperando a {host}\u{2026}"), format!("Waiting for {host}\u{2026}"))
}

pub fn cookies_in_use(n: usize) -> String {
    match (en(), n) {
        (false, 0) => "Ninguna cookie de este sitio".into(),
        (false, 1) => "1 cookie de este sitio".into(),
        (false, n) => format!("{n} cookies de este sitio"),
        (true, 0) => "No cookies from this site".into(),
        (true, 1) => "1 cookie from this site".into(),
        (true, n) => format!("{n} cookies from this site"),
    }
}

/// Lista corta de sitios: los primeros y cuantos mas hay.
pub fn tp_sites(hosts: &[String]) -> String {
    let shown = hosts.iter().take(3).map(String::as_str).collect::<Vec<&str>>().join(", ");
    match hosts.len().saturating_sub(3) {
        0 => tr(format!("Bloqueadas: {shown}"), format!("Blocked: {shown}")),
        n => tr(format!("Bloqueadas: {shown} y {n} más"), format!("Blocked: {shown} and {n} more")),
    }
}

pub fn tp_exception(host: &str) -> String {
    tr(format!("Permitidas en {host}"), format!("Allowed on {host}"))
}

pub fn site_rule(host: &str, state: &str) -> String {
    format!("{host}: {state}")
}

/// Un tanto por ciento: el ingles no separa el signo.
pub fn percent(value: f32) -> String {
    tr(format!("{value} %"), format!("{value}%"))
}

pub fn site_cookies(state: &str) -> String {
    format!("{}: {state}", SITE_COOKIES.get())
}

pub fn tp_access(embedded: &str, top: &str, granted: bool) -> String {
    let state = if granted { ALLOWED.get() } else { BLOCKED.get() };
    tr(format!("{embedded} dentro de {top}: acceso {state}"), format!("{embedded} within {top}: access {state}"))
}

pub fn storage_access_prompt(top: &str) -> String {
    tr(format!("Usar sus cookies e información mientras navegas por {top}"), format!("Use its cookies and site data while you browse {top}"))
}

pub fn fullscreen_by(origin: &str) -> String {
    tr(format!("{origin} está a pantalla completa"), format!("{origin} is full screen"))
}
/// Menu de subtitulos de los controles de un video.
pub const CAPTIONS_OFF: &Text = &Text::new("Desactivados", "Off");
pub const CAPTIONS_UNKNOWN: &Text = &Text::new("Desconocido", "Unknown");
/// Nombre de la ventana flotante de un video.
pub const PIP_TITLE: &Text = &Text::new("Imagen en imagen", "Picture in picture");
/// Lo que el panel multimedia de Windows dice de una ventana de incognito (como Chrome).
pub const MEDIA_INCOGNITO: &Text = &Text::new("Un sitio web está reproduciendo elementos multimedia", "A site is playing media");
pub const FULLSCREEN_EXIT: &Text = &Text::new("Pulsa Esc para salir", "Press Esc to exit full screen");
/// A pantalla completa y con el puntero bloqueado a la vez.
pub const FULLSCREEN_POINTER_EXIT: &Text = &Text::new("Pulsa Esc para salir y recuperar el ratón", "Press Esc to exit full screen and get your pointer back");

pub fn pointer_locked_by(origin: &str) -> String {
    tr(format!("{origin} controla el ratón"), format!("{origin} has your mouse pointer"))
}
pub const POINTER_EXIT: &Text = &Text::new("Pulsa Esc para recuperarlo", "Press Esc to get it back");

pub fn resend_text(site: &str) -> String {
    tr(
        format!(
            "Para volver a cargar esta página hay que enviar otra vez a {site} lo que rellenaste. Lo que eso hiciera, como un pedido o un pago, puede repetirse."
        ),
        format!("Reloading this page sends what you entered to {site} again. Anything it did, such as an order or a payment, may happen again."),
    )
}

pub fn page_says(origin: &str) -> String {
    tr(format!("{origin} dice"), format!("{origin} says"))
}

/// El sitio que pide archivos, como se nombra en el selector y en sus preguntas.
fn who(origin: &str, embedded: bool) -> String {
    match (origin, embedded) {
        ("null", false) => tr("esta página".into(), "this page".into()),
        ("null", true) => tr("una página incrustada".into(), "an embedded page".into()),
        (o, false) => o.to_string(),
        (o, true) => tr(format!("una página incrustada de {o}"), format!("an embedded page at {o}")),
    }
}

/// Titulo del selector de archivos (`folder`: de carpeta).
pub fn chooser_title(origin: &str, embedded: bool, multiple: bool, folder: bool) -> String {
    let who = who(origin, embedded);
    match (folder, multiple) {
        (true, _) => tr(format!("Elegir carpeta para {who}"), format!("Choose a folder for {who}")),
        (false, true) => tr(format!("Elegir archivos para {who}"), format!("Choose files for {who}")),
        (false, false) => tr(format!("Elegir un archivo para {who}"), format!("Choose a file for {who}")),
    }
}

pub fn file_count(count: usize) -> String {
    match count {
        1 => tr("1 archivo".into(), "1 file".into()),
        n => tr(format!("{n} archivos"), format!("{n} files")),
    }
}

pub fn upload_folder_title(count: usize) -> String {
    match count {
        1 => tr("¿Subir 1 archivo?".into(), "Upload 1 file?".into()),
        n => tr(format!("¿Subir {n} archivos?"), format!("Upload {n} files?")),
    }
}

pub fn upload_folder_text(origin: &str, embedded: bool) -> String {
    let who = who(origin, embedded);
    tr(
        format!("Se darán a {who} todos los archivos de la carpeta elegida y de sus subcarpetas. Hazlo solo si confías en el sitio."),
        format!("All the files in the chosen folder and its subfolders will be given to {who}. Only do this if you trust the site."),
    )
}

pub fn embedded_page_says(origin: &str) -> String {
    tr(format!("Una página incrustada de {origin} dice"), format!("An embedded page at {origin} says"))
}

pub fn wants(origin: &str) -> String {
    tr(format!("{origin} quiere"), format!("{origin} wants to"))
}

pub fn permission_short(k: u32) -> String {
    let (es, en) = match k {
        0 => ("Ubicación", "Location"),
        1 => ("Notificaciones", "Notifications"),
        2 => ("Cámara", "Camera"),
        3 => ("Micrófono", "Microphone"),
        4 => ("Portapapeles", "Clipboard"),
        5 => ("MIDI", "MIDI"),
        6 => ("Almacenamiento", "Storage"),
        7 => ("Cookies de terceros", "Third-party cookies"),
        _ => ("Permiso", "Permission"),
    };
    if self::en() { en } else { es }.into()
}

pub fn dl_progress(received: u64, total: u64) -> String {
    tr(format!("{} de {}", bytes(received), bytes(total)), format!("{} of {}", bytes(received), bytes(total)))
}

pub fn about(version: &str) -> String {
    tr(
        format!("RSmium {version}, navegador escrito desde cero en Rust. Motor de páginas provisional."),
        format!("RSmium {version}, a web browser written from scratch in Rust. Provisional page engine."),
    )
}

pub fn err_dns(host: &str) -> String {
    tr(format!("No se ha podido encontrar la dirección IP del servidor de {host}."), format!("{host}'s server IP address could not be found."))
}
pub fn err_refused(host: &str) -> String {
    tr(format!("{host} ha rechazado la conexión."), format!("{host} refused to connect."))
}
pub fn err_connect(host: &str) -> String {
    tr(format!("No se ha podido establecer la conexión con {host}."), format!("Couldn't connect to {host}."))
}
pub fn err_timeout(host: &str) -> String {
    tr(format!("{host} ha tardado demasiado en responder."), format!("{host} took too long to respond."))
}
pub fn err_closed(host: &str) -> String {
    tr(format!("{host} ha cerrado la conexión de forma inesperada."), format!("{host} unexpectedly closed the connection."))
}
pub fn err_tls(host: &str, code: u32) -> String {
    tr(
        format!("{host} ha enviado una respuesta no válida durante la conexión segura (0x{code:08x})."),
        format!("{host} sent an invalid response during the secure connection (0x{code:08x})."),
    )
}
pub fn err_redirects(host: &str) -> String {
    tr(format!("{host} te ha redirigido demasiadas veces."), format!("{host} redirected you too many times."))
}
pub fn err_blocked(why: &str) -> String {
    tr(format!("RSmium ha bloqueado esta petición ({why})."), format!("RSmium blocked this request ({why})."))
}
pub fn err_invalid(host: &str) -> String {
    tr(format!("La respuesta de {host} no es válida."), format!("{host} sent an invalid response."))
}

pub fn cert_text(host: &str) -> String {
    tr(
        format!("Es posible que unos atacantes estén intentando robar tu información de {host} (por ejemplo, contraseñas, mensajes o tarjetas de crédito)."),
        format!("Attackers might be trying to steal your information from {host} (for example, passwords, messages, or credit cards)."),
    )
}

pub fn cert_hsts(host: &str) -> String {
    tr(
        format!(
            "{host} suele usar cifrado para proteger tu información y ha pedido que solo se acceda a él de forma segura (HSTS). Esta vez, la conexión no ha sido segura: puede que alguien esté suplantando al sitio. No puedes visitar {host} ahora mismo porque el sitio usa HSTS."
        ),
        format!(
            "{host} normally uses encryption to protect your information and has asked to be reached only securely (HSTS). This time the connection wasn't secure: someone might be pretending to be the site. You can't visit {host} right now because the site uses HSTS."
        ),
    )
}

pub fn cert_no_bypass(host: &str) -> String {
    tr(
        format!(
            "Este servidor no ha podido demostrar que es {host}: su certificado de seguridad no es de confianza. RSmium no permite continuar a sitios con certificados no válidos."
        ),
        format!(
            "This server couldn't prove that it's {host}: its security certificate is not trusted. RSmium doesn't let you continue to sites with invalid certificates."
        ),
    )
}

/// "Tls13" -> "TLS 1.3".
pub fn tls_version(v: &str) -> String {
    match v.strip_prefix("Tls") {
        Some(d) if d.len() == 2 => format!("TLS {}.{}", &d[..1], &d[1..]),
        _ => v.to_string(),
    }
}

pub fn http_text(host: &str) -> String {
    tr(
        format!(
            "{host} no admite conexiones seguras (HTTPS). Los atacantes podrían ver o cambiar la información que envíes o recibas en este sitio. Si continúas, RSmium te avisará con «No es seguro» en la barra de direcciones."
        ),
        format!(
            "{host} doesn't support secure connections (HTTPS). Attackers could see or change the information you send or receive on this site. If you continue, RSmium will warn you with \u{201C}Not secure\u{201D} in the address bar."
        ),
    )
}

pub fn unsupported_text(scheme: &str) -> String {
    tr(format!("RSmium no admite direcciones de tipo «{scheme}:»."), format!("RSmium doesn't support \u{201C}{scheme}:\u{201D} addresses."))
}

/// Tamano legible en bytes (coma decimal en espanol, punto en ingles).
pub fn bytes(n: u64) -> String {
    const K: f64 = 1024.0;
    let f = n as f64;
    let s = if f < K {
        return format!("{n} B");
    } else if f < K * K {
        format!("{:.1} KB", f / K)
    } else if f < K * K * K {
        format!("{:.1} MB", f / K / K)
    } else {
        format!("{:.2} GB", f / K / K / K)
    };
    if en() { s } else { s.replace('.', ",") }
}

/// Por que se quedo vacio un marco cuyo proceso termino: el codigo de salida (en hexadecimal si es
/// una excepcion de Windows), que no responde o que se quedo sin memoria.
pub fn frame_lost(code: Option<u32>, hung: bool, out_of_memory: bool) -> String {
    if hung {
        return FRAME_HUNG_CLOSED.to_string();
    }
    let (es, en) = if out_of_memory {
        ("se quedó sin memoria".to_string(), "ran out of memory".to_string())
    } else {
        let c = code.map(|c| if c >= 0xC000_0000 { format!("0x{c:08X}") } else { c.to_string() });
        match c {
            Some(c) => (format!("terminó de forma inesperada (código {c})"), format!("ended unexpectedly (code {c})")),
            None => ("terminó de forma inesperada".to_string(), "ended unexpectedly".to_string()),
        }
    };
    tr(format!("El proceso de un marco {es}; el marco queda vacío"), format!("A frame's process {en}; the frame is left empty"))
}

pub fn pw_imported(added: usize, skipped: usize) -> String {
    tr(format!("Importadas {added} contraseñas; {skipped} filas no válidas."), format!("Imported {added} passwords; {skipped} invalid rows."))
}

/// Validacion de formularios: longitud minima.
pub fn form_too_short(min: usize, len: usize) -> String {
    tr(
        format!("Aumenta la longitud del texto a {min} caracteres como mínimo (actualmente, el texto tiene {len})."),
        format!("Please lengthen this text to {min} characters or more (you are currently using {len} characters)."),
    )
}

/// Validacion de formularios: longitud maxima.
pub fn form_too_long(max: usize, len: usize) -> String {
    tr(
        format!("Reduce la longitud del texto a {max} caracteres como máximo (actualmente, el texto tiene {len})."),
        format!("Please shorten this text to {max} characters or less (you are currently using {len} characters)."),
    )
}

/// Validacion de formularios: numero por debajo de `min`.
pub fn form_under_min(min: &str) -> String {
    tr(format!("El valor debe ser superior o igual a {min}."), format!("Value must be greater than or equal to {min}."))
}

/// Validacion de formularios: numero por encima de `max`.
pub fn form_over_max(max: &str) -> String {
    tr(format!("El valor debe ser inferior o igual a {max}."), format!("Value must be less than or equal to {max}."))
}

#[cfg(test)]
mod tests;
