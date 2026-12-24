//! Lo que el navegador le cuenta a la interfaz sobre sus paginas y procesos. Se usa como
//! `rsm_host::host::PageEvent`, etc.

#[cfg(doc)]
use crate::host::Processes;
use rsm_protocol::{ContextMenuInfo, Cursor, DialogKind, Disposition, DocumentId, LoadState, PageId, PermissionKind, Rect, RequestId};
use rsm_url::{Origin, Url};
use std::sync::Arc;
/// Por que una pagina perdio su renderer.
#[derive(Debug, Clone, PartialEq)]
pub enum GoneReason {
    Crashed(Option<u32>),
    /// Expulsado por enviar un mensaje invalido o fuera de su competencia.
    Killed(String),
    OutOfMemory,
    /// Terminado a peticion del usuario (pagina que no responde).
    UserKilled,
    LaunchFailed(String),
}

/// Quien pidio un recorrido del historial (`user`: la interfaz, no la pagina) y si esta puede
/// cancelarlo.
#[derive(Clone, Copy, Debug)]
pub struct Traversal {
    pub user: bool,
    pub cancelable: bool,
}

/// Navegacion pedida por una pagina, ya validada; el iniciador es el origen que conoce el navegador.
#[derive(Debug, Clone)]
pub struct PageNavigation {
    pub url: Url,
    pub initiator: Origin,
    pub referrer: Url,
    pub referrer_policy: Option<rsm_net::ReferrerPolicy>,
    pub method: String,
    pub body: Option<rsm_net::Body>,
    pub content_type: Option<String>,
    pub disposition: Disposition,
    pub user_gesture: bool,
    pub replace: bool,
    /// Envio de un formulario: `form-action` de sus cabeceras en cada redireccion.
    pub form_check: Option<rsm_net::RedirectCheck>,
    /// Banderas `sandbox` del documento que la pide: la pestana nueva las hereda (ver
    /// `Processes::sandbox_tab`) y sin `allow-downloads` no puede acabar en una descarga.
    pub sandbox: u32,
}

/// Eventos hacia la interfaz.
#[derive(Debug, Clone)]
pub enum PageEvent {
    /// Pixeles nuevos en `content(page)` en estas zonas.
    Frame {
        page: PageId,
        damage: Vec<Rect>,
    },
    Title {
        page: PageId,
        title: String,
    },
    /// BGRA premultiplicado.
    Favicon {
        page: PageId,
        image: Arc<rsm_gfx::Image>,
    },
    Cursor {
        page: PageId,
        cursor: Cursor,
    },
    /// Un paso de zoom por una Ctrl+rueda que la pagina no se ha quedado.
    ZoomWheel {
        page: PageId,
        zoom_in: bool,
    },
    HoverLink {
        page: PageId,
        url: Option<Url>,
    },
    Navigate {
        page: PageId,
        nav: Box<PageNavigation>,
    },
    /// La ventana `window` que abrio un documento de la pestana de `page`: se navega su pestana
    /// (ver [`Processes::window_tab`]) o se crea. `nav` falta en `about:blank`; `features`, si
    /// pide una ventana emergente.
    Window {
        page: PageId,
        window: u32,
        nav: Option<Box<PageNavigation>>,
        features: Option<rsm_protocol::PopupFeatures>,
    },
    /// Un script cierra la ventana `window`.
    CloseWindow {
        page: PageId,
        window: u32,
    },
    /// Un script pide ver la ventana `window`.
    FocusWindow {
        page: PageId,
        window: u32,
    },
    PopupBlocked {
        page: PageId,
        url: Url,
        /// Banderas `sandbox` que hereda si el usuario la abre.
        sandbox: u32,
    },
    /// La pestana `page` pide elegir archivos: se contesta con [`Processes::files_chosen`].
    FileChooser {
        page: PageId,
        chooser: u32,
        multiple: bool,
        directory: bool,
        /// El atributo `accept`, tal cual.
        accept: String,
        /// Como en [`PageEvent::Dialog`].
        origin: String,
        embedded: bool,
    },
    /// La carpeta elegida tiene `count` archivos: se contesta con [`Processes::folder_confirmed`].
    FolderConfirm {
        page: PageId,
        chooser: u32,
        count: usize,
        origin: String,
    },
    Dialog {
        page: PageId,
        dialog: u32,
        kind: DialogKind,
        message: String,
        default_text: String,
        /// Origen de quien pregunta (`null` si no tiene direccion que ensenar).
        origin: String,
        /// Pregunta un marco que no es del origen de la pestana.
        embedded: bool,
    },
    ContextMenu {
        page: PageId,
        /// El marco que lo abrio (ver [`Processes::media_menu`]).
        frame: PageId,
        info: ContextMenuInfo,
    },
    LoadState {
        page: PageId,
        state: LoadState,
        progress: f32,
    },
    FindResult {
        page: PageId,
        find_id: u32,
        matches: u32,
        active: u32,
        final_update: bool,
    },
    Permission {
        page: PageId,
        request: RequestId,
        kind: PermissionKind,
        origin: Origin,
    },
    /// La pestana `page` pide crear o usar una clave de acceso: si tiene el foco se responde
    /// con [`Processes::passkey_reply`] y la ventana que va debajo del dialogo del sistema.
    PasskeyRequest {
        page: PageId,
        token: u64,
    },
    /// Un documento de la pestana `page`, del origen `origin`, pide la ubicacion: se contesta, con
    /// el permiso guardado o preguntando, con [`Processes::location_decision`].
    LocationRequest {
        page: PageId,
        token: RequestId,
        origin: Origin,
    },
    /// La pestana `page` empieza o deja de usar la ubicacion.
    LocationInUse {
        page: PageId,
        on: bool,
    },
    /// El documento de `origin` en el marco `frame` pide acceso a sus cookies de terceros
    /// (`requestStorageAccess`) y hay que preguntar al usuario: se responde con
    /// [`Processes::storage_access_reply`].
    StorageAccess {
        page: PageId,
        frame: PageId,
        request: RequestId,
        origin: Origin,
    },
    /// El documento de la pestana `page` (o uno de sus marcos) escribe en el portapapeles:
    /// Copiar, Cortar o un script. Con `reply` se contesta con
    /// [`Processes::clipboard_write_reply`].
    Clipboard {
        page: PageId,
        data: rsm_sys::window::clipboard::Contents,
        reply: Option<(PageId, DocumentId, u32)>,
    },
    /// Lo escrito sin enviar en los formularios del documento (ver `ToBrowser::FormState`).
    Form {
        page: PageId,
        state: Box<rsm_protocol::FormState>,
    },
    /// Lo mismo de un marco del mismo sitio que la pestana `page` (ver `crate::frame_forms`), en
    /// su documento `doc`; con `fresh`, el marco estrena documento o ya no esta.
    FrameForm {
        page: PageId,
        doc: DocumentId,
        frame: Box<crate::frame_forms::FrameForm>,
        fresh: bool,
    },
    /// Desplazamiento del documento (ver `ToBrowser::ScrollPosition`).
    Scrolled {
        page: PageId,
        x: f32,
        y: f32,
    },
    SameDocument {
        page: PageId,
        url: Url,
        replace: bool,
        /// Clave, identificador y estados de la entrada (vacios: los pone el navegador).
        key: String,
        id: String,
        state: Vec<u8>,
        history_state: Vec<u8>,
    },
    /// `navigation.traverseTo(key)`, `back()` y `forward()` de la pagina.
    HistoryTraverse {
        page: PageId,
        key: String,
    },
    /// La pagina cancelo el recorrido que se le pidio.
    HistoryTraverseCanceled {
        page: PageId,
        key: String,
    },
    /// `window.stop()` de la pagina.
    StopNavigation {
        page: PageId,
    },
    /// Estado de la Navigation API de la navegacion que la pagina pide a continuacion.
    NavigationState {
        page: PageId,
        state: Vec<u8>,
    },
    TextInput {
        page: PageId,
        editable: bool,
        caret: Rect,
    },
    Unresponsive {
        page: PageId,
        hung: bool,
    },
    /// `history.go(delta)` de la pagina.
    HistoryGo {
        page: PageId,
        delta: i32,
    },
    /// `location.reload()` de la pagina.
    Reload {
        page: PageId,
    },
    /// El usuario pulso «Descargar» en el visor de PDF de `page` (o de uno de sus marcos):
    /// descargar `url`, la del documento.
    Download {
        page: PageId,
        url: Url,
    },
    Gone {
        page: PageId,
        reason: GoneReason,
    },
    /// Un documento pide el microfono (`getUserMedia`): preguntar y contestar con
    /// [`Processes::capture_permission`]. `page`: la pestana; `origin`: el sitio de arriba.
    CapturePermission {
        page: PageId,
        token: u64,
        origin: Origin,
    },
    /// `Some`: la pestana va a capturar; ensenar que captura y decir si se ve con
    /// [`Processes::capture_indicator`]. `None`: ya no queda nada capturando en ella.
    CaptureIndicator {
        page: PageId,
        token: Option<u64>,
    },
    /// Respuesta a [`Processes::freeze`].
    Frozen {
        page: PageId,
        ok: bool,
    },
    /// Respuesta a [`Processes::before_unload`]: `ask`, preguntar al usuario antes de seguir.
    /// `frame`: la pregunta es por la carga de un marco de la pestana, que espera a
    /// [`Processes::frame_leave_answer`].
    BeforeUnload {
        page: PageId,
        ask: bool,
        frame: bool,
    },
    /// La pagina empezo o dejo de emitir sonido.
    Audible {
        page: PageId,
        audible: bool,
    },
    /// Hay un fotograma de video nuevo que componer en la pagina.
    VideoFrame {
        page: PageId,
    },
    /// Un lienzo WebGL de la pagina presento una imagen nueva para su capa (la compone el proceso
    /// de GPU): la ventana tiene que presentar de nuevo.
    GlFrame {
        page: PageId,
    },
    /// Un documento de la pestana `page` pide la pantalla completa (`origin` es el que hay que
    /// ensenar): se contesta con [`Processes::fullscreen_reply`].
    FullscreenRequest {
        page: PageId,
        origin: String,
    },
    /// La pestana `page` deja la pantalla completa porque la pagina o su documento lo decidieron.
    FullscreenEnded {
        page: PageId,
    },
    /// Un documento de la pestana `page` pide bloquear el puntero (`origin` es el que hay que
    /// ensenar): se contesta con [`Processes::pointer_lock_reply`].
    PointerLockRequest {
        page: PageId,
        origin: String,
        unadjusted: bool,
    },
    /// Un documento de la pestana `page` pide la ventana flotante para un video
    /// ([`Processes::picture_in_picture_asked`]): se contesta con
    /// [`Processes::picture_in_picture_reply`].
    PictureInPictureRequest {
        page: PageId,
    },
    /// La pestana `page` suelta el puntero porque la pagina o su documento lo decidieron.
    PointerLockEnded {
        page: PageId,
        /// Lo solto la propia pagina (`exitPointerLock`), no un cambio de documento.
        by_page: bool,
    },
    /// El foco del teclado paso a un campo rellenable del documento `doc` de `frame` (la propia
    /// pestana o uno de sus marcos), o salio de el. `origin` lo fijo el navegador; la caja ya
    /// esta en coordenadas de la pestana.
    AutofillFocus {
        page: PageId,
        frame: PageId,
        doc: DocumentId,
        field: Option<rsm_protocol::autofill::AutofillField>,
        origin: Origin,
    },
    /// Se envio un formulario con contrasena en un documento que admite el autorrelleno.
    FormSubmitted {
        page: PageId,
        origin: Origin,
        url: Url,
        form: rsm_protocol::autofill::SubmittedForm,
        incognito: bool,
    },
}

/// Memoria de un proceso renderer.
#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub pid: u32,
    pub site: String,
    pub pages: usize,
    pub private_bytes: u64,
    pub working_set: u64,
}
