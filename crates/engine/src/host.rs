//! Lo que el motor pide al proceso que lo aloja y los tipos con los que se comunican.
//!
//! Todo es asincrono: las respuestas llegan por los metodos de [`crate::Page`] con el
//! identificador devuelto. El anfitrion decide la politica (iniciador, cookies, origenes
//! permitidos); el motor solo describe lo que la pagina pide.
//!
//! Coordenadas: pixeles fisicos de la pagina, con la escala del dispositivo incluida.

use rsm_gfx::{DisplayList, IRect};
use rsm_text::FontDb;
pub use rsm_webapi::{MseCodec, MseRequest};
use std::sync::Arc;

pub type RequestId = u32;

/// Despierta al hilo del motor desde otro hilo; provoca una llamada a [`crate::Page::tick`].
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Parametros de creacion de una pagina.
pub struct PageOptions {
    pub fonts: Arc<FontDb>,
    pub width: u32,
    pub height: u32,
    /// Pixeles fisicos por px CSS con zoom 1.
    pub scale: f32,
    pub zoom: f32,
    pub visible: bool,
    pub dark: bool,
    pub reduced_motion: bool,
    /// El anfitrion presenta la pagina con un [`crate::compose::Composer`]: recoge lo grabado
    /// con [`crate::Page::commit`] y avisa de los desplazamientos con [`crate::Page::scrolled`].
    pub composited: bool,
    pub waker: Waker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Style,
    Image,
    Font,
    /// `<script src>`.
    Script,
    /// `fetch` y `XMLHttpRequest`.
    Empty,
    /// Audio, video y pistas (`<link rel=preload as=video>`...).
    Media,
    /// Script de un worker: el principal, sus `import` estaticos y `<link rel=preload as=worker>`
    /// (`worker-src`).
    Worker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestMode {
    NoCors,
    Cors,
    SameOrigin,
    /// La peticion de navegacion que un service worker vuelve a hacer (`fetch(event.request)`).
    Navigate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CacheMode {
    #[default]
    Default,
    NoStore,
    Reload,
    NoCache,
    ForceCache,
    OnlyIfCached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RedirectMode {
    #[default]
    Follow,
    Error,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credentials {
    Omit,
    SameOrigin,
    Include,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginWhenCrossOrigin,
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

impl ReferrerPolicy {
    /// Valor de una cabecera o atributo: vale la ultima politica conocida de la lista.
    pub fn parse(s: &str) -> Option<ReferrerPolicy> {
        use ReferrerPolicy as R;
        let one = |s: &str| {
            Some(match s.trim().to_ascii_lowercase().as_str() {
                "no-referrer" | "never" => R::NoReferrer,
                "no-referrer-when-downgrade" => R::NoReferrerWhenDowngrade,
                "same-origin" => R::SameOrigin,
                "origin" => R::Origin,
                "strict-origin" => R::StrictOrigin,
                "origin-when-cross-origin" | "origin-when-crossorigin" => R::OriginWhenCrossOrigin,
                "strict-origin-when-cross-origin" | "default" => R::StrictOriginWhenCrossOrigin,
                "unsafe-url" | "always" => R::UnsafeUrl,
                _ => return None,
            })
        };
        s.split(',').filter_map(one).next_back()
    }
}

pub use rsm_webapi::Priority;

/// Peticion de un subrecurso. Las del propio motor son siempre `GET` sin cabeceras ni cuerpo;
/// las de los scripts (`fetch`, XHR) traen lo que pidio la pagina, que el anfitrion valida.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub url: String,
    pub destination: Destination,
    pub mode: RequestMode,
    pub credentials: Credentials,
    /// `None`: la politica por defecto.
    pub referrer_policy: Option<ReferrerPolicy>,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<std::sync::Arc<[u8]>>,
    pub cache: CacheMode,
    pub redirect: RedirectMode,
    /// El script la pidio con `keepalive` (`sendBeacon`, `fetch`): sigue aunque su documento se
    /// vaya antes de que termine. Las del motor nunca.
    pub keepalive: bool,
    /// Worker de la pagina que la pide (0: el documento; ver `ToBrowser::Fetch`).
    pub worker: u32,
    /// El script avisa de lo que consume del cuerpo ([`Host::net_read`]).
    pub paced: bool,
    /// Lo que la pagina dice de su urgencia.
    pub priority: Priority,
    /// Hay quien escucha la subida: se avisa de lo enviado ([`Page::upload_sent`]).
    pub progress: bool,
    /// Archivos elegidos que van dentro de `body`: el navegador pone ahi sus bytes.
    pub files: Vec<FileSpan>,
}

/// Cabecera de una respuesta. Las opacas llegan con `url` vacia y estado 0.
#[derive(Debug, Clone, Default)]
pub struct ResponseHead {
    pub url: String,
    pub status: u16,
    pub content_type: String,
    pub headers: Vec<(String, String)>,
    pub opaque: bool,
    /// Opaca por ser una redireccion sin seguir (`type` `opaqueredirect`).
    pub opaque_redirect: bool,
    pub status_text: String,
    /// Hubo al menos una redireccion.
    pub redirected: bool,
    /// Respuesta de otro origen admitida por CORS.
    pub cors: bool,
    /// La construyo el script de un service worker (`type` `default`).
    pub constructed: bool,
}

impl ResponseHead {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.as_str())
    }
    pub fn ok(&self) -> bool {
        self.opaque || (200..300).contains(&self.status)
    }
    /// Tipo MIME en minusculas, sin parametros.
    pub fn mime(&self) -> String {
        self.content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
    }
    pub fn charset(&self) -> Option<String> {
        self.content_type.split(';').skip(1).find_map(|p| {
            let (k, v) = p.split_once('=')?;
            let v = v.trim().trim_matches(['"', '\'']).trim();
            (k.trim().eq_ignore_ascii_case("charset") && !v.is_empty()).then(|| v.to_string())
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    CurrentTab,
    ForegroundTab,
    BackgroundTab,
    NewWindow,
}

#[derive(Debug, Clone)]
pub struct NavigationRequest {
    pub url: String,
    /// `GET` o `POST`.
    pub method: &'static str,
    pub body: Option<Vec<u8>>,
    pub content_type: Option<String>,
    pub disposition: Disposition,
    pub user_gesture: bool,
    pub replace: bool,
    /// Envio de un formulario (lo rige `form-action`).
    pub form: bool,
    /// La ventana nueva que abra un destino con nombre tiene `opener`.
    pub opener: bool,
    /// La del documento, o la del enlace o formulario que la pide. `None`: la de por defecto.
    pub referrer_policy: Option<ReferrerPolicy>,
    /// Como [`FetchRequest::files`].
    pub files: Vec<FileSpan>,
}

pub use rsm_webapi::{ChosenFile, FileSpan};

pub use crate::clipboard::{Clipboard, ClipboardImage, ClipboardOutcome};
pub use rsm_webapi::{FrameSel, FrameTree, NamedBase, PageBudget, Permission, PopupFeatures, WindowOp, WindowRef, WindowState, WsNotice, validate_message};

/// Lo que un documento pide cargar en uno de sus marcos.
#[derive(Debug, Clone)]
pub struct FrameRequest {
    /// `http`, `https`, `data`, `about:blank` o `about:srcdoc`.
    pub url: String,
    pub srcdoc: Option<String>,
    pub name: String,
    /// Valor del atributo `sandbox`, si lo lleva.
    pub sandbox: Option<String>,
    pub referrer_policy: Option<ReferrerPolicy>,
    /// No anade una entrada al historial (la primera carga del marco).
    pub replace: bool,
    /// `scrolling="no"`: el documento del marco no muestra barras.
    pub no_scrollbars: bool,
    /// `marginwidth` y `marginheight`: margenes del `body` del documento del marco, en px CSS.
    pub margin: (Option<u32>, Option<u32>),
    /// Atributo `allow` de un `<iframe>` (Permissions Policy), recortado a 4096 bytes por
    /// directivas enteras, y si lleva `allowfullscreen`: que permisos delega.
    pub allow: String,
    pub allowfullscreen: bool,
}

/// Lo que el anfitrion decidio de la pagina cuando es un marco dentro de otra.
#[derive(Debug, Clone, Default)]
pub struct FrameOptions {
    /// Profundidad en el arbol de marcos; 1 si la contiene la pagina de nivel superior.
    pub depth: u8,
    /// Origenes serializados de quienes lo contienen, del mas cercano a la pestana. Los fija el
    /// anfitrion.
    pub ancestor_origins: Vec<String>,
    /// Origen serializado del documento (`null` si es opaco). Lo fija el anfitrion.
    pub origin: String,
    /// URL base de un documento `about:`; vacia en los demas.
    pub base: String,
    pub name: String,
    /// `scrolling="no"` en el elemento del marco: sin barras en el viewport.
    pub no_scrollbars: bool,
    /// `marginwidth` y `marginheight` del elemento del marco: margenes de `body`, en px CSS.
    pub margin: (Option<u32>, Option<u32>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cursor {
    #[default]
    Arrow,
    Text,
    Hand,
    Wait,
    Progress,
    Crosshair,
    Move,
    ResizeNS,
    ResizeEW,
    ResizeNWSE,
    ResizeNESW,
    NotAllowed,
    Help,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadState {
    Started,
    /// El arbol esta completo; pueden faltar recursos.
    Interactive,
    Complete,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EditFlags {
    pub undo: bool,
    pub redo: bool,
    pub cut: bool,
    pub copy: bool,
    pub paste: bool,
    pub delete: bool,
    pub select_all: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ContextMenu {
    pub x: i32,
    pub y: i32,
    pub link_url: Option<String>,
    pub link_text: String,
    pub image_url: Option<String>,
    pub selection: String,
    pub editable: bool,
    pub flags: EditFlags,
    pub media: Option<ContextMedia>,
}

/// El `<video>` o `<audio>` sobre el que se abre el menu.
#[derive(Debug, Clone, Default)]
pub struct ContextMedia {
    pub audio: bool,
    pub url: Option<String>,
    pub loops: bool,
    pub controls: bool,
    /// Puede ir a la ventana flotante.
    pub pip: bool,
    pub in_pip: bool,
}

/// Lo que suena en el documento, para los controles de multimedia del sistema.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaPanel {
    /// Lo que la pagina pone en `mediaSession.metadata`; vacios si no pone nada.
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    /// Hay «siguiente», «anterior» y se puede saltar.
    pub next: bool,
    pub previous: bool,
    pub seek: bool,
    /// Cero, sin duracion conocida (directo).
    pub duration_ms: u64,
    pub position_ms: u64,
    pub rate_milli: u32,
}

/// Lo pulsado en esos controles (ver [`crate::Page::media_button`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaButton {
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    /// Saltar a esos milisegundos.
    SeekTo(u64),
}

/// Lo elegido en ese menu (ver [`crate::Page::media_menu`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaMenuAction {
    Loop,
    Controls,
    PictureInPicture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Other,
}

/// Teclas con significado propio para el motor. El texto llega aparte, con
/// [`InputEvent::Text`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Tab,
    Enter,
    Escape,
    Space,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    F4,
    Other,
}

/// Donde esta el foco de la pestana respecto a un documento ([`crate::Page::set_frame_focus`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameFocus {
    /// Lo tiene este documento.
    Here,
    /// Lo tiene el marco de clave `0` de este documento, o uno de dentro.
    Child(u32),
    /// Ni el ni sus marcos.
    Elsewhere,
}

#[derive(Debug, Clone)]
pub enum InputEvent {
    /// `left` indica si el boton izquierdo sigue pulsado.
    MouseMove {
        x: i32,
        y: i32,
        left: bool,
        mods: Modifiers,
    },
    MouseDown {
        button: MouseButton,
        x: i32,
        y: i32,
        clicks: u8,
        mods: Modifiers,
    },
    MouseUp {
        button: MouseButton,
        x: i32,
        y: i32,
        mods: Modifiers,
    },
    MouseLeave,
    /// Con el puntero bloqueado: cuanto se movio el raton, en px fisicos.
    MouseMotion {
        dx: i32,
        dy: i32,
        left: bool,
        mods: Modifiers,
    },
    /// Muescas; positivo hacia arriba y hacia la izquierda.
    Wheel {
        x: i32,
        y: i32,
        dx: f32,
        dy: f32,
        precise: bool,
        mods: Modifiers,
    },
    /// `vk` es el codigo virtual de la tecla, con el que los scripts la identifican.
    KeyDown {
        key: Key,
        vk: u16,
        mods: Modifiers,
    },
    KeyUp {
        key: Key,
        vk: u16,
        mods: Modifiers,
    },
    /// Como `KeyDown`, de una tecla multimedia cuya accion entrega el sistema por su panel: la
    /// pagina la ve, pero no actua sobre sus medios.
    SystemMediaKey {
        key: Key,
        vk: u16,
        mods: Modifiers,
    },
    Text(String),
    ImePreedit {
        text: String,
        cursor: Option<usize>,
    },
    ImeCommit(String),
    ImeEnd,
    Focus(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditCommand {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
    Unselect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopFind {
    Clear,
    KeepSelection,
    Activate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashAlg {
    Sha256,
    Sha384,
    Sha512,
}

/// Resultado de pintar.
pub struct Painted {
    pub list: Arc<DisplayList>,
    /// Desplazamiento (dx, dy, zona) que se aplica a los pixeles anteriores antes de pintar.
    pub scroll: Option<(i32, i32, IRect)>,
}

/// Servicios del proceso para una pagina.
pub trait Host {
    fn fetch(&mut self, req: FetchRequest) -> RequestId;
    /// Como [`Host::fetch`], con las fuentes de `connect-src` del documento: el anfitrion no
    /// sigue una redireccion a donde no dejan conectar (y lo avisa con
    /// [`crate::Page::fetch_blocked`]). Solo restringen.
    fn fetch_csp(&mut self, req: FetchRequest, csp_src: Vec<Vec<String>>) -> RequestId {
        let _ = csp_src;
        self.fetch(req)
    }
    /// Peticion que un script pidio con `keepalive` (`sendBeacon`, `fetch`) mientras su documento
    /// se iba: sale sin respuesta. Solo la usa el motor, con lo que pidio el script.
    fn fetch_keepalive(&mut self, req: FetchRequest, csp_src: Vec<Vec<String>>) {
        let _ = (req, csp_src);
    }
    fn cancel_fetch(&mut self, id: RequestId);
    /// La pagina consumio `bytes` del cuerpo de una peticion [`FetchRequest::paced`].
    fn net_read(&mut self, id: RequestId, bytes: usize) {
        let _ = (id, bytes);
    }
    /// El documento pide preparar la conexion con `origin` (`<link rel=preconnect>`), o solo
    /// resolver su nombre (`dns_only`, `dns-prefetch`).
    fn preconnect(&mut self, origin: &str, dns_only: bool, anonymous: bool) {
        let _ = (origin, dns_only, anonymous);
    }
    /// Abre el WebSocket `socket` (numero unico en el documento). Lo que llegue de el entra
    /// con [`crate::Page::ws_notice`].
    fn ws_open(&mut self, socket: u32, worker: u32, url: &str, protocols: &[String]) {
        let _ = (socket, worker, url, protocols);
    }
    fn ws_send(&mut self, socket: u32, binary: bool, data: Vec<u8>) {
        let _ = (socket, binary, data);
    }
    fn ws_close(&mut self, socket: u32, code: Option<u16>, reason: &str) {
        let _ = (socket, code, reason);
    }
    fn ws_abort(&mut self, socket: u32) {
        let _ = socket;
    }
    fn set_title(&mut self, title: &str);
    /// Icono RGBA no premultiplicado, de 64x64 como mucho.
    fn set_favicon(&mut self, width: u32, height: u32, rgba: Vec<u8>);
    fn set_cursor(&mut self, cursor: Cursor);
    /// Ctrl+rueda que la pagina no ha cancelado: el navegador da un paso de zoom.
    fn wheel_zoom(&mut self, zoom_in: bool);
    fn set_hover_link(&mut self, url: Option<&str>);
    fn navigate(&mut self, req: NavigationRequest);
    fn context_menu(&mut self, menu: ContextMenu);
    fn load_state(&mut self, state: LoadState, progress: f32);
    fn find_result(&mut self, find_id: u32, matches: u32, active: u32);
    fn warn(&mut self, message: &str, source: &str);
    /// Escribe en el portapapeles: la respuesta a Copiar o Cortar (`command_id`) o lo que pide
    /// un script (`command_id` 0). Con `request` distinto de 0 se contesta con
    /// [`crate::Page::clipboard_reply`].
    fn clipboard_write(&mut self, command_id: u32, request: u32, data: Clipboard);
    /// Un script quiere leer el portapapeles (con la imagen si `image`).
    fn clipboard_read(&mut self, request: u32, image: bool);
    /// Cambio de entrada del historial sin cambiar de documento.
    fn same_document_navigation(&mut self, update: &rsm_webapi::HistoryUpdate);
    /// Lo que la Navigation API pide al historial.
    fn history_command(&mut self, command: rsm_webapi::HistoryCommand) {
        let _ = command;
    }
    /// El foco esta en un campo editable, con el cursor en `caret`.
    fn text_input_state(&mut self, editable: bool, caret: IRect);
    /// Zona que hay que repintar; `None` es toda la pagina.
    fn invalidate(&mut self, rect: Option<IRect>);
    /// Pide una llamada a `tick` en el proximo fotograma, si la pagina esta visible.
    fn request_frame(&mut self);
    /// Resumen criptografico para comprobar `integrity`; `None` si no esta disponible.
    fn digest(&mut self, alg: HashAlg, data: &[u8]) -> Option<Vec<u8>>;
    /// Mensaje de la consola de la pagina.
    fn console(&mut self, level: ConsoleLevel, message: &str, source: &str, line: u32) {
        let _ = (level, message, source, line);
    }
    /// Desplazamiento del documento que se va a dejar por otra entrada suya.
    fn scroll_position(&mut self, x: f32, y: f32) {
        let _ = (x, y);
    }
    /// `history.go(delta)`.
    fn history_go(&mut self, delta: i32) {
        let _ = delta;
    }
    /// `location.reload()`.
    fn reload(&mut self) {}
    /// Carga algo en el marco `key` del documento, creandolo si no existia. El anfitrion
    /// avisa con [`crate::Page::frame_loaded`] al terminar.
    fn frame_navigate(&mut self, key: u32, req: FrameRequest) {
        let _ = (key, req);
    }
    /// Un `<meta>` del documento puso la `Content-Security-Policy` `policy`: quien decide que
    /// entra en los marcos tambien tiene que cumplirla.
    fn meta_policy(&mut self, policy: &str) {
        let _ = policy;
    }
    /// El `sandbox` del elemento del marco `key` cambio sin pedir otro documento: rige desde la
    /// siguiente carga del marco.
    fn frame_sandbox(&mut self, key: u32, sandbox: Option<&str>) {
        let _ = (key, sandbox);
    }
    /// El elemento del marco `key` salio del documento.
    fn frame_detach(&mut self, key: u32) {
        let _ = key;
    }
    /// `postMessage` a otra ventana. El origen del remitente lo pone el anfitrion.
    /// `ports`: los puertos que lleva, que el anfitrion sustituye por los del destino.
    fn post_message(&mut self, target: WindowRef, target_origin: &str, data: Vec<u8>, ports: Vec<(u64, u64)>) {
        let _ = (target, target_origin, data, ports);
    }
    /// Mensaje para un puerto que esta en otra ventana.
    /// `window.open`, `close`, `focus` u `opener = null`; `referrer_policy` rige lo que abra.
    fn window_op(&mut self, op: WindowOp, referrer_policy: Option<ReferrerPolicy>) {
        let _ = (op, referrer_policy);
    }
    fn port_message(&mut self, port: u64, data: Vec<u8>, ports: Vec<(u64, u64)>) {
        let _ = (port, data, ports);
    }
    /// Nadie queda en este documento al otro lado del puerto `port`.
    fn port_close(&mut self, port: u64) {
        let _ = port;
    }
    /// `new SharedWorker`: el navegador lo conecta. Si no puede, la respuesta llega con
    /// [`crate::Page::shared_worker_error`].
    fn shared_worker(&mut self, request: rsm_webapi::SharedWorkerRequest) {
        let _ = request;
    }
    /// En la pagina oculta de un `SharedWorker`: su hilo termino, o su script no cargo.
    fn shared_worker_closed(&mut self, failed: bool) {
        let _ = failed;
    }
    /// Mensajes de IndexedDB del documento (`ctx` 0) o de un worker suyo para el navegador;
    /// las respuestas llegan con [`crate::Page::idb_message`].
    fn idb_send(&mut self, ctx: u32, data: Vec<u8>) {
        let _ = (ctx, data);
    }
    /// Mensajes de Cache Storage del documento (`ctx` 0) para el navegador; las respuestas llegan
    /// con [`crate::Page::cache_message`].
    fn cache_send(&mut self, ctx: u32, data: Vec<u8>) {
        let _ = (ctx, data);
    }
    /// Mensajes de los service workers del documento (`ctx` 0) o de su hilo; las respuestas
    /// llegan con `Page::sw_message`.
    fn sw_send(&mut self, ctx: u32, data: Vec<u8>) {
        let _ = (ctx, data);
    }
    /// `BroadcastChannel` y Web Locks del documento (`ctx` 0) o de un worker suyo; las
    /// novedades llegan con [`crate::Page::coord_event`].
    fn coord_send(&mut self, ctx: u32, op: rsm_webapi::CoordOp) {
        let _ = (ctx, op);
    }
    /// Peticion de claves de acceso del documento; la respuesta llega con
    /// [`crate::Page::credentials_event`].
    fn credentials_send(&mut self, op: rsm_webapi::credentials::CredentialsOp) {
        let _ = op;
    }
    /// Lo que pide `navigator.mediaDevices`; se contesta con [`crate::Page::capture_event`].
    fn capture_send(&mut self, op: rsm_webapi::capture::CaptureOp) {
        let _ = op;
    }
    /// Lo que el documento pide a un dispositivo; la respuesta llega con
    /// [`crate::Page::device_event`].
    fn device_send(&mut self, op: rsm_webapi::devices::DeviceOp) {
        let _ = op;
    }
    /// El elemento del marco `key` tiene caja en la pagina, o dejo de tenerla.
    fn frame_rendered(&mut self, key: u32, rendered: bool) {
        let _ = (key, rendered);
    }
    /// Navegacion de otra ventana: `window`, o la que se llame `name` (`_parent`, `_top` o un
    /// marco). Sin arbol de marcos, es una navegacion corriente.
    fn navigate_frame(&mut self, window: Option<WindowRef>, name: &str, req: NavigationRequest) {
        let _ = name;
        if window.is_none() {
            self.navigate(req);
        }
    }
    /// Abre un reproductor para `url`; sus novedades llegan con [`crate::Page::media_event`].
    fn media_open(&mut self, player: u32, url: &str, cors: MediaCors, mime: &str) {
        let _ = (player, url, cors, mime);
    }
    /// Como [`Self::media_open`], con las listas de `media-src` de la CSP que cada redireccion
    /// tiene que cumplir (como [`Self::fetch_csp`]).
    fn media_open_csp(&mut self, player: u32, url: &str, cors: MediaCors, mime: &str, csp_src: Vec<Vec<String>>) {
        let _ = csp_src;
        self.media_open(player, url, cors, mime);
    }
    /// Salida de un `AudioContext` como reproductor `player`: el bloque de control y el anillo llegan
    /// con [`crate::Page::media_event`]; suena y se para con `media_command`, se cierra con
    /// `media_close`.
    fn audio_open(&mut self, player: u32, sample_rate: u32) {
        let _ = (player, sample_rate);
    }
    /// Abre un reproductor alimentado por un `MediaSource` de la pagina (ver [`Self::media_source`]).
    fn media_open_mse(&mut self, player: u32) {
        let _ = player;
    }
    /// Datos del `MediaSource` de un reproductor abierto con [`Self::media_open_mse`].
    fn media_source(&mut self, player: u32, request: MseRequest) {
        let _ = (player, request);
    }
    fn media_command(&mut self, player: u32, command: rsm_media::element::Command) {
        let _ = (player, command);
    }
    fn media_close(&mut self, player: u32) {
        let _ = player;
    }
    /// Cambio lo que los controles de multimedia del sistema ensenan de este documento (`None`:
    /// ya nada).
    fn media_panel(&mut self, panel: Option<MediaPanel>) {
        let _ = panel;
    }
    /// El documento pide la pantalla completa (`on`) o la deja. Con `id` distinto de cero se
    /// responde con [`crate::Page::fullscreen_reply`]; cero solo avisa de que la deja.
    fn fullscreen(&mut self, id: u32, on: bool) {
        let _ = (id, on);
    }
    /// El documento pide algo de la ventana flotante para su reproductor `player`, de tamano
    /// natural `width` x `height`. Se contesta con [`crate::Page::picture_in_picture`].
    fn picture_in_picture(&mut self, player: u32, ask: PictureInPictureAsk, width: u32, height: u32) {
        let _ = (player, ask, width, height);
    }
    /// El documento pide bloquear el puntero (`on`; `unadjusted`: sin la aceleracion del
    /// sistema) o soltarlo. Se responde con [`crate::Page::pointer_lock_reply`].
    fn pointer_lock(&mut self, id: u32, on: bool, unadjusted: bool) {
        let _ = (id, on, unadjusted);
    }
    /// El documento saco de la pantalla completa el elemento del marco `frame`.
    fn frame_fullscreen_exit(&mut self, frame: u32) {
        let _ = frame;
    }
    /// El foco paso a un campo que se puede autorrellenar (o salio de el, con `None`).
    fn autofill_focus(&mut self, field: Option<crate::autofill::FocusedField>) {
        let _ = field;
    }
    /// Se va a enviar un formulario con contrasena.
    fn form_submitted(&mut self, form: crate::autofill::Submitted) {
        let _ = form;
    }
}

/// Modo de la descarga de un medio (atributo `crossorigin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCors {
    None,
    Anonymous,
    UseCredentials,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleLevel {
    Debug,
    Log,
    Info,
    Warn,
    Error,
}

/// Algoritmos de `crypto.subtle.digest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigestAlg {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

/// Operacion sobre un area de almacenamiento web.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageOp<'a> {
    Get(&'a str),
    Set(&'a str, &'a str),
    Remove(&'a str),
    Clear,
    Keys,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageReply {
    Value(Option<String>),
    Keys(Vec<String>),
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageError {
    Quota,
    Denied,
}

/// Aleatoriedad y resumenes que se pueden usar desde otros hilos (los workers).
pub trait ThreadCrypto: Send + Sync {
    fn random_bytes(&self, out: &mut [u8]);
    fn digest(&self, alg: DigestAlg, data: &[u8]) -> Option<Vec<u8>>;
}

/// WebGL para los workers (`OffscreenCanvas`): se usa desde sus hilos.
pub trait ThreadWebGl: Send + Sync {
    /// Contexto nuevo en el proceso de GPU.
    fn backend(&self) -> Option<Box<dyn rsm_webapi::WebGlBackend>>;
    fn webgl2_enabled(&self) -> bool;
}

/// Que dialogo abre un script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptDialog<'a> {
    Alert,
    Confirm,
    /// `prompt`, con el texto que trae el campo.
    Prompt(&'a str),
}

/// Lo que un documento pide de la ventana flotante: cerrarla, abrirla para un video o decir
/// que este cambio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureInPictureAsk {
    Exit,
    Request,
    Update,
}

/// Lo que el anfitrion cuenta de la ventana flotante: negada, abierta, con otro tamano, cerrada
/// (con `Closed`, ademas, el usuario quiere el video parado) o su boton de reproducir y parar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureInPictureEvent {
    Refused,
    Entered,
    Resized,
    Left,
    Closed,
    Toggle,
}

/// Lectura de un trozo de archivo elegido esperando la respuesta, desde cualquier hilo.
pub trait ThreadFiles: Send + Sync {
    /// Los `len` bytes desde `offset`; `None` si no se pueden leer.
    fn read(&self, file: u64, offset: u64, len: u32) -> Option<Vec<u8>>;
}

/// Servicios que los scripts necesitan con respuesta inmediata. El motor los llama mientras
/// corre un script, asi que no pueden esperar al proceso navegador: quien los implementa
/// responde con lo que ya tiene (una cache que el navegador valida y corrige despues). Salvo
/// [`ScriptServices::dialog`], que espera al usuario como manda HTML.
pub trait ScriptServices {
    /// `document.pictureInPictureEnabled`: el documento puede pedir la ventana flotante.
    fn picture_in_picture_allowed(&mut self) -> bool {
        true
    }
    /// `alert`, `confirm` o `prompt`: no vuelve hasta que el usuario (o el navegador) contesta.
    /// `Some` si se acepto (con lo escrito, en `prompt`); `None` si se cancelo o no se muestra.
    fn dialog(&mut self, kind: ScriptDialog<'_>, message: &str) -> Option<String> {
        let _ = (kind, message);
        None
    }
    fn random_bytes(&mut self, out: &mut [u8]);
    fn digest(&mut self, alg: DigestAlg, data: &[u8]) -> Option<Vec<u8>>;
    /// `document.cookie`: las cookies visibles para los scripts.
    fn cookies(&mut self) -> String {
        String::new()
    }
    fn set_cookie(&mut self, line: &str) {
        let _ = line;
    }
    /// `document.hasStorageAccess()` en un marco.
    fn storage_access(&mut self) -> bool {
        true
    }
    /// `document.requestStorageAccess()` en un marco: `Some` si ya se sabe; si no, la
    /// respuesta llega con `Page::storage_access_reply(id, ..)`.
    fn request_storage_access(&mut self, id: u32) -> Option<bool> {
        let _ = id;
        Some(self.storage_access())
    }
    /// La politica de permisos deja al documento usar `navigator.clipboard` (escribir o leer).
    fn clipboard_allowed(&mut self, write: bool) -> bool {
        let _ = write;
        true
    }
    /// El documento puede pedir la pantalla completa: en un marco, si todos los que lo
    /// contienen se la delegan.
    fn fullscreen_allowed(&mut self) -> bool {
        true
    }
    /// El integrador ofrece claves de acceso (WebAuthn) a este documento.
    fn passkeys(&mut self) -> bool {
        false
    }
    /// El integrador da acceso a los dispositivos del equipo a este documento.
    fn devices(&mut self) -> bool {
        false
    }
    /// Si la politica de permisos del documento le deja usar `what`.
    fn device_allowed(&mut self, what: rsm_webapi::devices::Policy) -> bool {
        let _ = what;
        false
    }
    /// Lo que el usuario ya decidio sobre `what` para el origen del documento; `None`, nada.
    fn permission_state(&mut self, what: Permission) -> Option<bool> {
        let _ = what;
        None
    }
    /// Si la politica de permisos del documento concede `what`; `None` si no se sabe.
    fn permission_allowed(&mut self, what: Permission) -> Option<bool> {
        let _ = what;
        None
    }
    /// El integrador ofrece camara y microfono a este documento.
    fn capture(&mut self) -> bool {
        false
    }
    /// El integrador puede abrirlos (`getUserMedia`).
    fn capture_streams(&mut self) -> bool {
        false
    }
    /// Un permiso que pide la pagina (`Notification.requestPermission()`): `Some` si ya se sabe;
    /// si no, la respuesta llega con `Page::permission_reply(id, ..)`. Sin navegador, denegado.
    fn request_permission(&mut self, what: Permission, id: u32) -> Option<bool> {
        let _ = (what, id);
        Some(false)
    }
    /// `session` elige `sessionStorage`.
    fn storage(&mut self, session: bool, op: StorageOp<'_>) -> Result<StorageReply, StorageError> {
        let _ = (session, op);
        Err(StorageError::Denied)
    }
    fn history_length(&mut self) -> u32 {
        1
    }
    /// El historial al cargar el documento (sin entradas si el integrador no las lleva).
    fn history_list(&mut self) -> rsm_webapi::HistoryList {
        rsm_webapi::HistoryList { length: self.history_length(), ..Default::default() }
    }
    /// Criptografia para los workers. Sin ella la pagina no puede crear workers.
    fn thread_crypto(&mut self) -> Option<Arc<dyn ThreadCrypto>> {
        None
    }
    /// Abre el selector de archivos; la respuesta llega con `Page::files_chosen` y el numero
    /// devuelto. `None`: no hay selector.
    fn file_choose(&mut self, multiple: bool, directory: bool, accept: &str) -> Option<u32> {
        let _ = (multiple, directory, accept);
        None
    }
    /// Pide un trozo de archivo sin esperar: llega con `Page::file_data`. `None`: no se puede.
    fn file_read(&mut self, file: u64, offset: u64, len: u32) -> Option<u32> {
        let _ = (file, offset, len);
        None
    }
    /// La lectura esperando, para la pagina y sus workers.
    fn thread_files(&mut self) -> Option<Arc<dyn ThreadFiles>> {
        None
    }
    /// WebGL para los workers. Sin el, `getContext` da null en ellos.
    fn thread_webgl(&mut self) -> Option<Arc<dyn ThreadWebGl>> {
        None
    }
    /// Formatos de medios en cuanto el navegador sepa que decodifica el proceso de GPU
    /// ([`rsm_media::mime::Formats::gpu_decided`]). La unica espera de esta interfaz, acotada:
    /// como Chrome, `canPlayType` de HEVC e `isTypeSupported` de VP9 no responden antes de
    /// saberlo. `None` si no llegan a tiempo (y entonces no se vuelve a esperar).
    fn decided_media_formats(&mut self) -> Option<rsm_media::mime::Formats> {
        None
    }
    /// Contexto WebGL nuevo en el proceso de GPU.
    fn webgl_backend(&mut self) -> Option<Box<dyn rsm_webapi::WebGlBackend>> {
        None
    }
    /// Fotograma actual del video `player` de la pagina en BGRA si se decodifica en la GPU (el
    /// renderer no tiene sus pixeles): (ancho, alto, pixeles). `None` si no.
    fn video_frame(&mut self, player: u32) -> Option<(u32, u32, Vec<u8>)> {
        let _ = player;
        None
    }
    /// WebGL 2 activado (oculto por defecto mientras no este completo).
    fn webgl2_enabled(&mut self) -> bool {
        false
    }
    /// El navegador ofrece service workers a este documento.
    fn service_workers(&mut self) -> bool {
        false
    }
}

/// Cambio de desplazamiento horario de la zona del usuario: desde `from_ms` (UTC, ms desde
/// 1970) la hora local es UTC mas `offset_min` minutos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeChange {
    pub from_ms: i64,
    pub offset_min: i32,
}

/// Lo que hace falta para ejecutar los scripts de un documento. Sin esto, la pagina se
/// comporta como con JavaScript desactivado.
#[derive(Clone)]
pub struct ScriptOptions {
    pub services: std::rc::Rc<std::cell::RefCell<dyn ScriptServices>>,
    pub referrer: String,
    /// Idiomas que el usuario expone, el preferido primero.
    pub languages: Vec<String>,
    pub cookies_allowed: bool,
    /// El usuario bloqueo las cookies y datos del sitio: IndexedDB y Cache fallan.
    pub data_blocked: bool,
    /// Bytes maximos del heap de JavaScript de la pagina.
    pub heap_bytes: usize,
    /// Tiempo maximo de una tarea; al superarlo el script se corta.
    pub task_time: std::time::Duration,
    /// Reloj con el que se mide `task_time` (ver `rsm_webapi::WindowOptions::budget_clock`).
    pub budget_clock: Option<rsm_js::BudgetClock>,
    /// Milisegundos desde 1970 (UTC) al empezar la navegacion.
    pub time_origin_ms: f64,
    /// Tiempos de la peticion del documento, contados desde `time_origin_ms`.
    pub navigation: rsm_webapi::NavigationTiming,
    /// `crossOriginIsolated` (lo decide el anfitrion): tambien da a los relojes su resolucion.
    pub cross_origin_isolated: bool,
    /// Cambios de hora de la zona del usuario, por orden. Vacia: UTC.
    pub time_zone: Vec<TimeChange>,
    /// Presupuesto de workers y lienzos, comun a los documentos de una pagina y sus marcos.
    pub budget: PageBudget,
    /// Perturbar los pixeles que leen los scripts de los lienzos (defensa contra la huella
    /// digital). Solo se desactiva para medir conformidad.
    pub canvas_noise: bool,
    /// El navegador abre los PDF: `navigator.pdfViewerEnabled` y la lista fija de plugins.
    pub pdf_viewer: bool,
    /// Con `Some`, Web Audio se calcula en el hilo de audio del proceso, que sigue mientras los
    /// scripts estan ocupados; la funcion la ejecuta ese hilo al nacer (ver
    /// `rsm_webapi::Host::audio_thread`). Con `None` (pruebas con reloj propio), a golpe de
    /// temporizador en el de los scripts.
    pub audio_thread: Option<fn()>,
}
