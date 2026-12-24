//! Tipos comunes de los mensajes.

use crate::wire::Bytes;
use crate::{wire_enum, wire_struct, wire_unit_enum};

/// Identificador de pagina (una pestana dentro de un renderer), asignado por el navegador.
pub type PageId = u32;
/// Identificador de documento: cambia en cada navegacion; lo asigna el navegador.
pub type DocumentId = u64;
/// Identificador de peticion, elegido por quien la inicia; unico por pagina.
pub type RequestId = u32;

/// Lado maximo de una superficie o pagina en pixeles.
pub const MAX_SIDE: u32 = 16_384;

wire_struct! {
    /// Rectangulo en pixeles fisicos de la superficie.
    #[derive(Copy, Default, Eq)]
    pub struct Rect {
        pub x: i32,
        pub y: i32,
        pub width: i32,
        pub height: i32,
    }
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }
    /// Dimensiones no negativas y coordenadas acotadas.
    pub fn is_sane(&self) -> bool {
        let side = MAX_SIDE as i32;
        (0..=side).contains(&self.width) && (0..=side).contains(&self.height) && (-side..=2 * side).contains(&self.x) && (-side..=2 * side).contains(&self.y)
    }
    /// Interseccion con `0..w` x `0..h`; `None` si queda vacia.
    pub fn clip(&self, w: u32, h: u32) -> Option<Rect> {
        let x0 = self.x.max(0);
        let y0 = self.y.max(0);
        let x1 = self.x.saturating_add(self.width).min(w.min(MAX_SIDE) as i32);
        let y1 = self.y.saturating_add(self.height).min(h.min(MAX_SIDE) as i32);
        (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }
}

wire_struct! {
    /// Un archivo que el usuario eligio: `id` es el permiso para leerlo (ver `ToBrowser::FileRead`).
    pub struct FileInfo {
        pub id: u64,
        pub name: String,
        /// En una carpeta elegida, su ruta desde ella; si no, vacia.
        pub relative: String,
        pub size: u64,
        /// Milisegundos desde 1970.
        pub modified: i64,
        pub mime: String,
    }
}

wire_struct! {
    /// Un rango de un archivo elegido que va dentro del cuerpo de una peticion, despues de `at`
    /// bytes de los que manda el renderer. El navegador lo lee del disco.
    #[derive(Copy, Eq)]
    pub struct FileSpan {
        pub at: u64,
        pub file: u64,
        pub offset: u64,
        pub len: u64,
    }
}

wire_struct! {
    /// Teclas modificadoras.
    #[derive(Copy, Default, Eq)]
    pub struct Modifiers {
        pub shift: bool,
        pub ctrl: bool,
        pub alt: bool,
        pub meta: bool,
    }
}

wire_unit_enum! {
    pub enum MouseButton { Left = 0, Right = 1, Middle = 2, Back = 3, Forward = 4 }
}

wire_enum! {
    /// Donde esta el foco de la pestana respecto a un documento (ver `ToRenderer::FrameFocus`).
    pub enum FocusAt {
        /// Lo tiene este documento.
        Here = 1 {},
        /// Lo tiene el marco `frame` de este documento, o uno de dentro.
        Child = 2 { frame: u32 },
        /// Ni el ni sus marcos.
        Elsewhere = 3 {},
    }
}

wire_enum! {
    /// Entrada del usuario dirigida a la pagina. Coordenadas fisicas relativas al contenido.
    pub enum InputEvent {
        MouseMove = 1 { x: i32, y: i32, /** Botones pulsados: bit 0 izquierdo, 1 derecho, 2 central. */ buttons: u8, mods: Modifiers },
        MouseDown = 2 { button: MouseButton, x: i32, y: i32, clicks: u8, mods: Modifiers },
        MouseUp = 3 { button: MouseButton, x: i32, y: i32, mods: Modifiers },
        MouseLeave = 4 {},
        /// Rueda en muescas (1.0 = una muesca); positivo hacia arriba/izquierda como Windows.
        Wheel = 5 { x: i32, y: i32, dx: f32, dy: f32, precise: bool, mods: Modifiers },
        Key = 6 { key: u16, scancode: u16, pressed: bool, repeat: bool, mods: Modifiers },
        Text = 7 { text: String },
        ImeStart = 8 {},
        /// `cursor` en bytes UTF-8 dentro de `text`.
        ImePreedit = 9 { text: String, cursor: Option<u32> },
        ImeCommit = 10 { text: String },
        ImeEnd = 11 {},
        Focus = 12 { focused: bool },
        /// Con el puntero bloqueado: cuanto se movio el raton, en pixeles fisicos.
        MouseMotion = 13 { dx: i32, dy: i32, buttons: u8, mods: Modifiers },
        /// Una tecla multimedia pulsada cuando el sistema ya la entrega por su panel: la pagina
        /// la ve, pero no actua sobre sus medios (lo haria dos veces).
        SystemMediaKey = 14 { key: u16, mods: Modifiers },
    }
}

impl InputEvent {
    /// Hace algo en el documento que se esta viendo (teclas, texto, botones, rueda). Seguir al raton
    /// y el foco valen para cualquiera.
    pub fn acts_on_document(&self) -> bool {
        !matches!(self, InputEvent::MouseMove { .. } | InputEvent::MouseLeave {} | InputEvent::Focus { .. })
    }
}

wire_unit_enum! {
    /// Destino de una peticion de subrecurso. Las navegaciones no van por aqui.
    pub enum Destination { Script = 0, Style = 1, Image = 2, Font = 3, Media = 4, Worker = 5, Manifest = 6, Empty = 7 }
}

wire_unit_enum! {
    pub enum RequestMode { SameOrigin = 0, NoCors = 1, Cors = 2, Navigate = 3 }
}

wire_unit_enum! {
    pub enum Credentials { Omit = 0, SameOrigin = 1, Include = 2 }
}

wire_unit_enum! {
    pub enum CacheMode { Default = 0, NoStore = 1, Reload = 2, NoCache = 3, ForceCache = 4, OnlyIfCached = 5 }
}

wire_unit_enum! {
    pub enum RedirectMode { Follow = 0, Error = 1, Manual = 2 }
}

wire_unit_enum! {
    /// Lo que la pagina dice de la urgencia de una peticion. Solo ordena las colas de red del
    /// navegador: la cabecera `priority` que sale no cambia.
    pub enum FetchPriority { Auto = 0, Low = 1, High = 2 }
}

wire_unit_enum! {
    /// `Default` = la politica del documento.
    pub enum ReferrerPolicy {
        Default = 0, NoReferrer = 1, NoReferrerWhenDowngrade = 2, SameOrigin = 3, Origin = 4,
        StrictOrigin = 5, OriginWhenCrossOrigin = 6, StrictOriginWhenCrossOrigin = 7, UnsafeUrl = 8,
    }
}

wire_unit_enum! {
    /// Error de red tal como lo ve la pagina: sin detalles que filtren informacion de otros origenes.
    pub enum NetErrorCode {
        Failed = 0, Aborted = 1, Blocked = 2, TimedOut = 3, TooLarge = 4,
        /// La peticion no cumple la politica del navegador (esquema, cabeceras, tamano...).
        Rejected = 5,
        /// Demasiadas peticiones simultaneas.
        TooManyRequests = 6,
    }
}

wire_unit_enum! {
    pub enum ResponseKind { Basic = 0, Cors = 1, Opaque = 2, OpaqueRedirect = 3, Default = 4 }
}

wire_struct! {
    /// Cabecera de respuesta ya filtrada por el navegador (sin `Set-Cookie`).
    pub struct ResponseHead {
        pub url: String,
        pub status: u16,
        pub status_text: String,
        /// Tipo MIME declarado (`Content-Type` completo).
        pub content_type: String,
        pub headers: Vec<(String, String)>,
        pub kind: ResponseKind,
        pub redirected: bool,
    }
}

wire_struct! {
    /// Tiempos de una respuesta para Resource Timing, en decimas de milisegundo desde que empezo
    /// la peticion. El navegador ya los da opacos (todo a 0) si no paso `Timing-Allow-Origin`: el
    /// renderer no decide nada. `marks`, en el orden de la interfaz: redirectStart, redirectEnd,
    /// fetchStart, domainLookupStart, domainLookupEnd, connectStart, connectEnd,
    /// secureConnectionStart, requestStart, firstInterimResponseStart, responseStart.
    #[derive(Default)]
    pub struct ResourceTiming {
        pub marks: Vec<u32>,
        pub next_hop_protocol: String,
        pub from_cache: bool,
        pub timing_allow_passed: bool,
        /// El tipo MIME abreviado de Resource Timing (`contentType`) y la codificacion con la
        /// que llego el cuerpo (`contentEncoding`).
        pub content_type: String,
        pub content_encoding: String,
        /// Los valores de `Server-Timing`, juntados.
        pub server_timing: String,
    }
}

wire_struct! {
    /// Una entrada del historial de sesion que un documento ve (`navigation.entries()`): clave,
    /// identificador, URL y estado de la Navigation API.
    pub struct HistoryItem {
        pub key: String,
        pub id: String,
        pub url: String,
        pub same_document: bool,
        pub state: Bytes,
    }
}

wire_struct! {
    /// Lo que se dejo en un control sin enviar: la firma de su formulario, su nombre, su tipo y
    /// cual es entre los que comparten los tres.
    pub struct SavedControl {
        pub form: String,
        pub name: String,
        pub kind: String,
        pub nth: u32,
        pub values: Vec<String>,
        /// Por su nombre es un codigo de tarjeta o un IBAN.
        pub card_code: bool,
    }
}

wire_struct! {
    /// Lo que se dejo en los formularios de un documento, para devolverselo al volver atras o al
    /// restaurar la sesion. `url`: la del documento; a otro no se le da.
    #[derive(Default)]
    pub struct FormState {
        pub url: String,
        pub controls: Vec<SavedControl>,
    }
}

impl FormState {
    /// Bytes de texto que lleva.
    pub fn size(&self) -> usize {
        let control = |c: &SavedControl| c.form.len() + c.name.len() + c.kind.len() + c.values.iter().map(String::len).sum::<usize>();
        self.url.len() + self.controls.iter().map(control).sum::<usize>()
    }

    pub fn is_valid(&self) -> bool {
        self.url.len() <= crate::limits::MAX_URL
            && self.controls.len() <= crate::limits::MAX_FORM_CONTROLS
            && self.controls.iter().all(|c| c.values.iter().all(|v| v.len() <= crate::limits::MAX_FORM_VALUE))
            && self.size() - self.url.len() <= crate::limits::MAX_FORM_STATE
    }
}

wire_struct! {
    /// Lo que un documento sabe del historial de su pestaña. `entries`: las contiguas de su
    /// origen (vacia: no las ve); nunca hay URL de otro origen ni cuantas son.
    #[derive(Default)]
    pub struct HistoryView {
        pub entries: Vec<HistoryItem>,
        pub current: u32,
        /// Entradas por delante de la actual y `history.length`.
        pub position: u32,
        pub length: u32,
        /// `history.state` de la actual.
        pub history_state: Bytes,
        /// Desplazamiento al que volver al cargar la actual: al recorrer el historial, recargar o
        /// restaurar la sesion.
        pub scroll: Option<(f32, f32)>,
        /// `navigation.activation`: de donde se venia y como (0 `push`, 1 `replace`, 2 `reload`,
        /// 3 `traverse`).
        pub from: Option<HistoryItem>,
        pub kind: u32,
        /// Lo que se dejo en los formularios de la actual, al volver a ella con un documento
        /// nuevo (atras, adelante o sesion restaurada).
        pub form: FormState,
    }
}

impl HistoryItem {
    pub fn is_valid(&self) -> bool {
        self.key.len() <= crate::limits::MAX_HISTORY_KEY
            && self.id.len() <= crate::limits::MAX_HISTORY_KEY
            && self.url.len() <= crate::limits::MAX_URL
            && self.state.0.len() <= crate::limits::MAX_HISTORY_STATE
    }
}

impl HistoryView {
    pub fn is_valid(&self) -> bool {
        self.entries.len() <= crate::limits::MAX_HISTORY_ENTRIES
            && (self.current as usize) < self.entries.len().max(1)
            && self.kind <= 3
            && self.history_state.0.len() <= crate::limits::MAX_HISTORY_STATE
            && self.form.is_valid()
            && self.entries.iter().chain(&self.from).all(HistoryItem::is_valid)
    }
}

wire_struct! {
    /// Fin (decimas de milisegundo desde que empezo la peticion) y tamanos del cuerpo; a 0 si la
    /// respuesta es opaca o no paso `Timing-Allow-Origin`.
    pub struct BodyTiming {
        pub response_end: u32,
        pub transfer_size: u64,
        pub encoded_body_size: u64,
        pub decoded_body_size: u64,
    }
}

wire_unit_enum! {
    pub enum Disposition { CurrentTab = 0, NewForegroundTab = 1, NewBackgroundTab = 2, NewWindow = 3, NewPopup = 4 }
}

wire_unit_enum! {
    pub enum Cursor {
        Arrow = 0, Text = 1, Hand = 2, Wait = 3, Progress = 4, Crosshair = 5, Move = 6, ResizeNS = 7,
        ResizeEW = 8, ResizeNWSE = 9, ResizeNESW = 10, NotAllowed = 11, Help = 12, Hidden = 13,
    }
}

wire_unit_enum! {
    pub enum LoadState { Started = 0, Interactive = 1, Complete = 2, Failed = 3 }
}

wire_unit_enum! {
    pub enum ConsoleLevel { Debug = 0, Log = 1, Info = 2, Warning = 3, Error = 4 }
}

wire_unit_enum! {
    pub enum DialogKind { Alert = 0, Confirm = 1, Prompt = 2, BeforeUnload = 3 }
}

wire_unit_enum! {
    pub enum PermissionKind {
        Geolocation = 0, Notifications = 1, Camera = 2, Microphone = 3, ClipboardRead = 4, Midi = 5,
        PersistentStorage = 6, StorageAccess = 7,
    }
}

wire_unit_enum! {
    pub enum EditCommand { Undo = 0, Redo = 1, Cut = 2, Copy = 3, Paste = 4, Delete = 5, SelectAll = 6, Unselect = 7 }
}

wire_struct! {
    /// Contenido del portapapeles en un mensaje. Si lleva imagen (`width > 0`), sus pixeles (BGRA sin
    /// premultiplicar, `width * height * 4` bytes) llegan antes en trozos `ClipboardPixels`.
    #[derive(Default)]
    pub struct ClipboardData {
        pub text: Option<String>,
        pub html: Option<String>,
        pub width: u32,
        pub height: u32,
    }
}

impl ClipboardData {
    /// Bytes de pixeles que le corresponden; `None` si el tamano de la imagen no es admisible.
    pub fn pixel_bytes(&self) -> Option<usize> {
        if (self.width == 0) != (self.height == 0) || self.width.max(self.height) > crate::limits::MAX_CLIPBOARD_SIDE {
            return None;
        }
        (self.width as usize).checked_mul(self.height as usize)?.checked_mul(4).filter(|n| *n <= crate::limits::MAX_CLIPBOARD_PIXELS)
    }

    /// Cumple los limites del protocolo.
    pub fn is_valid(&self) -> bool {
        let len = self.text.as_ref().map_or(0, String::len) + self.html.as_ref().map_or(0, String::len);
        len <= crate::limits::MAX_CLIPBOARD_TEXT && self.pixel_bytes().is_some()
    }
}

wire_unit_enum! {
    /// Como acaba una peticion del portapapeles de la pagina. `Blocked`: el usuario no lo permite.
    pub enum ClipboardStatus { Ok = 0, Blocked = 1, NotAllowed = 2, NotFocused = 3, Failed = 4 }
}

wire_unit_enum! {
    pub enum MediaKind { None = 0, Image = 1, Video = 2, Audio = 3, Canvas = 4 }
}

wire_unit_enum! {
    pub enum ColorScheme { Light = 0, Dark = 1 }
}

wire_unit_enum! {
    pub enum StopFindAction { Clear = 0, KeepSelection = 1, ActivateSelection = 2 }
}

/// Bits de `ContextMenuInfo::edit_flags`.
pub mod edit_flags {
    pub const CAN_UNDO: u8 = 1;
    pub const CAN_REDO: u8 = 2;
    pub const CAN_CUT: u8 = 4;
    pub const CAN_COPY: u8 = 8;
    pub const CAN_PASTE: u8 = 16;
    pub const CAN_DELETE: u8 = 32;
    pub const CAN_SELECT_ALL: u8 = 64;
}

/// Bits de `ContextMenuInfo::media_flags`, de un `<video>` o un `<audio>`.
pub mod media_flags {
    pub const LOOP: u8 = 1;
    pub const CONTROLS: u8 = 2;
    /// Puede ir a la ventana flotante.
    pub const PICTURE_IN_PICTURE: u8 = 4;
    pub const IN_PICTURE_IN_PICTURE: u8 = 8;
}

wire_unit_enum! {
    /// Lo pulsado en los controles de multimedia del sistema. `SeekTo` va con su posicion.
    pub enum MediaButton { Play = 0, Pause = 1, Stop = 2, Next = 3, Previous = 4, SeekTo = 5 }
}

wire_struct! {
    /// Lo que suena en un documento, para los controles de multimedia del sistema. Los textos
    /// son de la pagina: el navegador los limpia antes de ensenarlos.
    pub struct MediaPanelInfo {
        pub title: String,
        pub artist: String,
        pub album: String,
        pub playing: bool,
        pub next: bool,
        pub previous: bool,
        pub seek: bool,
        /// Cero, sin duracion conocida.
        pub duration_ms: u64,
        pub position_ms: u64,
        pub rate_milli: u32,
    }
}

wire_unit_enum! {
    /// Lo que se eligio en el menu contextual de un medio.
    pub enum MediaMenuAction { Loop = 0, Controls = 1, PictureInPicture = 2 }
}

wire_struct! {
    /// Contexto del menu contextual que pide la pagina.
    pub struct ContextMenuInfo {
        pub x: i32,
        pub y: i32,
        pub link_url: Option<String>,
        pub link_text: String,
        pub src_url: Option<String>,
        pub media: MediaKind,
        pub selection: String,
        pub editable: bool,
        pub edit_flags: u8,
        pub media_flags: u8,
    }
}

/// Claves y valores de un area de almacenamiento.
pub type StorageItems = Vec<(String, String)>;

wire_struct! {
    /// El `sessionStorage` de la pestana y el origen de un documento. `kept`: lo guarda el
    /// navegador, y lo comparten los documentos de la pestana con su origen y su `partition` (el sitio
    /// de nivel superior en un marco de otro sitio; vacia en los demas); si no, vive solo en el
    /// renderer.
    #[derive(Default)]
    pub struct SessionStorageView {
        pub kept: bool,
        pub partition: String,
        pub items: StorageItems,
    }
}

wire_enum! {
    /// Operacion de `localStorage` sobre el origen del documento (lo decide el navegador).
    pub enum StorageOp {
        Get = 1 { key: String },
        Set = 2 { key: String, value: String },
        Remove = 3 { key: String },
        Clear = 4 {},
        Keys = 5 {},
    }
}

wire_struct! {
    /// Un cambio de un area de `localStorage` o `sessionStorage`, contado a un proceso que la tiene: la
    /// escritura de un documento, o el borrado de los datos por el usuario. Es tambien la respuesta a
    /// cada escritura.
    #[derive(Default)]
    pub struct StorageChange {
        /// El numero de la escritura de este proceso que se contesta, o 0.
        pub write: RequestId,
        /// El documento que escribio, si es de este proceso, o 0: a el no se le avisa.
        pub writer: DocumentId,
        /// `None`: se vacio el area.
        pub key: Option<String>,
        /// El valor anterior. Con `old_omitted`, no cabia en el mensaje: es el que el proceso tenia.
        pub old: Option<String>,
        pub old_omitted: bool,
        /// El que tiene ahora (con una escritura rechazada, el que manda).
        pub new: Option<String>,
        /// La direccion del documento que escribio.
        pub url: String,
        /// Si sus documentos reciben el evento `storage` (cambio algo que hizo un script).
        pub event: bool,
        /// Es del `sessionStorage` de la pestana de esos documentos.
        pub session: bool,
    }
}

wire_enum! {
    pub enum StorageResult {
        Value = 1 { value: Option<String> },
        Keys = 2 { keys: Vec<String> },
        Done = 3 {},
        /// Cuota superada o almacenamiento no disponible.
        Failed = 4 {},
    }
}

/// Identificador estable de un marco dentro de su pestana; lo asigna el navegador.
pub type FrameId = u32;

wire_enum! {
    /// Otra ventana del mismo arbol de marcos, vista desde quien envia o recibe el mensaje.
    /// El navegador la resuelve contra el arbol que solo el conoce: un renderer no puede
    /// nombrar una ventana de otra pestana.
    pub enum WindowRef {
        Top = 1 {},
        Parent = 2 {},
        /// Marco hijo, por la clave que eligio el documento que lo contiene.
        Child = 3 { frame: u32 },
        /// Cualquier otro marco del arbol, por su identificador estable.
        Frame = 4 { id: FrameId },
        /// Marco de otra ventana por su nombre o su posicion (`w.frames[x]`): `base` es esa
        /// ventana ([`window_base`]), con `id` si es un hijo o un marco; `index` es la posicion,
        /// o `u32::MAX` si cuenta `name`.
        Named = 5 { base: u8, id: u32, index: u32, name: String },
        /// La que abrio la ventana de este documento (`window.opener`).
        Opener = 6 {},
        /// La que este documento abrio con `window.open`, por la clave que eligio.
        Popup = 7 { key: u32 },
        /// Otra ventana de su grupo, por el identificador que le dio el navegador (`e.source`).
        Window = 8 { id: u32 },
        /// Un documento del mismo agente (ver `ScriptContext::agent`), por su pagina: el navegador
        /// solo lo admite si de verdad comparten agente.
        Member = 9 { page: PageId },
    }
}

wire_struct! {
    /// Tamano y sitio que pide `window.open` para una ventana emergente, en px CSS.
    #[derive(Copy, Default, Eq)]
    pub struct PopupFeatures {
        pub width: Option<u32>,
        pub height: Option<u32>,
        pub left: Option<i32>,
        pub top: Option<i32>,
    }
}

wire_enum! {
    /// Lo que un documento pide hacer con las ventanas que abre o que lo abrieron. Todo lo
    /// decide el navegador.
    pub enum WindowOp {
        /// `window.open`; `key` la elige el documento para nombrar la ventana despues. `url`
        /// puede ser `about:blank`. `features`: pide una ventana emergente.
        Open = 1 {
            key: u32, url: String, name: String, features: Option<PopupFeatures>, noopener: bool,
            referrer_policy: ReferrerPolicy, user_gesture: bool,
        },
        /// `close()` de la propia ventana (`None`) o de la que se diga.
        Close = 2 { target: Option<WindowRef> },
        Focus = 3 { target: WindowRef },
        /// `window.opener = null`.
        Disown = 4 {},
        /// `focus()` de la propia ventana o de un elemento suyo, sin tener el foco.
        FocusSelf = 5 {},
    }
}

wire_enum! {
    /// Lo que el navegador dice a un documento sobre su ventana y las que conoce.
    pub enum WindowState {
        /// Antes del documento: si tiene `opener`, si puede cerrarse, su nombre y si su marco
        /// tiene prohibido abrir ventanas.
        Context = 1 { opener: bool, script_opened: bool, name: String, popups_blocked: bool, unblocked: bool },
        Closed = 2 { window: WindowRef },
        /// La direccion de una ventana que abrio este documento, mientras muestra uno de su
        /// mismo origen; vacia si ya no.
        Location = 3 { window: WindowRef, url: String },
    }
}

impl WindowOp {
    /// Los textos, acotados, y las referencias con sentido.
    pub fn is_valid(&self) -> bool {
        match self {
            WindowOp::Open { url, name, .. } => {
                !url.is_empty() && url.len() <= crate::limits::MAX_URL && name.len() <= crate::limits::MAX_FRAME_NAME && !name.chars().any(char::is_control)
            }
            WindowOp::Close { target } => target.as_ref().is_none_or(WindowRef::is_valid),
            WindowOp::Focus { target } => target.is_valid(),
            WindowOp::Disown {} | WindowOp::FocusSelf {} => true,
        }
    }
}

/// Ventana sobre la que se busca un marco de [`WindowRef::Named`].
pub mod window_base {
    pub const TOP: u8 = 1;
    pub const PARENT: u8 = 2;
    pub const CHILD: u8 = 3;
    pub const FRAME: u8 = 4;
}

impl WindowRef {
    /// La referencia tiene sentido (los nombres, acotados).
    pub fn is_valid(&self) -> bool {
        match self {
            WindowRef::Named { base, index, name, .. } => {
                (window_base::TOP..=window_base::FRAME).contains(base) && name.len() <= crate::limits::MAX_FRAME_NAME && (*index == u32::MAX) != name.is_empty()
            }
            _ => true,
        }
    }
}

wire_unit_enum! {
    /// Como queda una peticion de bloqueo del puntero. `Released` tambien es la orden de soltarlo.
    pub enum PointerLockResult { Released = 0, Locked = 1, NoGesture = 2, NotFocused = 3, Sandboxed = 4, InUse = 5, Cooldown = 6 }
}

wire_unit_enum! {
    /// Que pide un documento sobre la ventana flotante para un video suyo: abrirla, decir que el
    /// video cambio (otra fuente u otro tamano) o cerrarla.
    pub enum PipAsk { Exit = 0, Request = 1, Update = 2 }
}

wire_unit_enum! {
    /// Lo que el navegador cuenta al documento de la ventana flotante: negada, abierta, con otro
    /// tamano, cerrada (con `Closed`, ademas, el usuario quiere el video parado) o su boton de
    /// reproducir y parar.
    pub enum PipEvent { Refused = 0, Entered = 1, Resized = 2, Left = 3, Closed = 4, Toggle = 5 }
}

/// Funciones que la politica de permisos da al documento de un marco (`FrameContext`).
pub mod frame_features {
    pub const FULLSCREEN: u32 = 1;
    pub const PICTURE_IN_PICTURE: u32 = 1 << 1;
    pub const CLIPBOARD_READ: u32 = 1 << 2;
    pub const CLIPBOARD_WRITE: u32 = 1 << 3;
    /// El navegador tiene un proveedor de claves de acceso: `navigator.credentials` existe.
    pub const CREDENTIALS: u32 = 1 << 4;
    pub const PUBLICKEY_CREATE: u32 = 1 << 5;
    pub const PUBLICKEY_GET: u32 = 1 << 6;
    /// El integrador ofrece service workers (opcion apagada): `navigator.serviceWorker` existe.
    pub const SERVICE_WORKERS: u32 = 1 << 7;
    /// El navegador tiene acceso a los dispositivos del equipo: `navigator.geolocation` existe.
    pub const DEVICES: u32 = 1 << 8;
    /// La politica de permisos del documento incluye `geolocation`.
    pub const GEOLOCATION: u32 = 1 << 9;
    /// La politica de permisos del documento incluye `gamepad`.
    pub const GAMEPAD: u32 = 1 << 10;
    pub const CAMERA: u32 = 1 << 13;
    pub const MICROPHONE: u32 = 1 << 14;
    /// El navegador ofrece camara y microfono: `navigator.mediaDevices` existe.
    pub const CAPTURE: u32 = 1 << 15;
    /// El navegador puede abrirlos: `navigator.mediaDevices.getUserMedia` existe.
    pub const CAPTURE_STREAMS: u32 = 1 << 16;
    /// La politica de permisos del documento incluye `accelerometer`, `gyroscope` y `magnetometer`.
    pub const ACCELEROMETER: u32 = 1 << 11;
    pub const GYROSCOPE: u32 = 1 << 12;
    pub const MAGNETOMETER: u32 = 1 << 17;
    pub const ALL: u32 = (1 << 18) - 1;
}

/// Lo que el usuario ya decidio sobre los permisos de un sitio, en una palabra: dos bits por
/// [`PermissionKind`] (el par decidido y concedido).
pub mod decisions {
    use super::PermissionKind;

    /// Todos los bits con significado.
    pub const ALL: u32 = (1 << (2 * (PermissionKind::StorageAccess as u32 + 1))) - 1;
    /// Los que un marco puede ver: los de la pestana que la politica de permisos puede delegar.
    pub const DELEGABLE: u32 = pair(PermissionKind::Geolocation) | pair(PermissionKind::Camera) | pair(PermissionKind::Microphone);

    const fn pair(kind: PermissionKind) -> u32 {
        3 << (2 * kind as u32)
    }

    pub fn get(states: u32, kind: PermissionKind) -> Option<bool> {
        let v = states >> (2 * kind as u32);
        (v & 1 != 0).then_some(v & 2 != 0)
    }

    pub fn with(states: u32, kind: PermissionKind, decided: Option<bool>) -> u32 {
        let bits = match decided {
            None => 0,
            Some(false) => 1,
            Some(true) => 3,
        };
        (states & !pair(kind)) | (bits << (2 * kind as u32))
    }
}

/// Bits del atributo `sandbox` de un marco y de la directiva `sandbox` de CSP. Sin
/// [`sandbox::ON`] el documento no esta aislado y el resto de bits no cuenta; con el, cada bit
/// es un permiso concedido.
pub mod sandbox {
    pub const ON: u32 = 1;
    pub const SCRIPTS: u32 = 1 << 1;
    pub const SAME_ORIGIN: u32 = 1 << 2;
    pub const FORMS: u32 = 1 << 3;
    pub const POPUPS: u32 = 1 << 4;
    pub const POPUPS_ESCAPE: u32 = 1 << 5;
    pub const TOP_NAVIGATION: u32 = 1 << 6;
    pub const TOP_NAVIGATION_BY_USER: u32 = 1 << 7;
    pub const MODALS: u32 = 1 << 8;
    pub const DOWNLOADS: u32 = 1 << 9;
    pub const POINTER_LOCK: u32 = 1 << 10;
    pub const ORIENTATION_LOCK: u32 = 1 << 11;
    pub const PRESENTATION: u32 = 1 << 12;
    pub const STORAGE_ACCESS_BY_USER: u32 = 1 << 13;
    pub const TOP_NAVIGATION_CUSTOM: u32 = 1 << 14;
    pub const ALL: u32 = (1 << 15) - 1;

    /// Con el documento aislado, si puede navegar la ventana de arriba: siempre y solo con un
    /// gesto del usuario. `None`, sin aislar.
    pub fn navigation(flags: u32) -> Option<(bool, bool)> {
        (flags & ON != 0).then_some((flags & TOP_NAVIGATION != 0, flags & TOP_NAVIGATION_BY_USER != 0))
    }

    /// Valor del atributo: `None` si el marco no lo lleva.
    pub fn parse(attr: Option<&str>) -> u32 {
        let Some(a) = attr else { return 0 };
        let mut f = ON;
        for t in a.split_ascii_whitespace().take(64) {
            f |= match t.to_ascii_lowercase().as_str() {
                "allow-scripts" => SCRIPTS,
                "allow-same-origin" => SAME_ORIGIN,
                "allow-forms" => FORMS,
                "allow-popups" => POPUPS,
                "allow-popups-to-escape-sandbox" => POPUPS_ESCAPE,
                "allow-top-navigation" => TOP_NAVIGATION,
                "allow-top-navigation-by-user-activation" => TOP_NAVIGATION_BY_USER,
                "allow-modals" => MODALS,
                "allow-downloads" => DOWNLOADS,
                "allow-pointer-lock" => POINTER_LOCK,
                "allow-orientation-lock" => ORIENTATION_LOCK,
                "allow-presentation" => PRESENTATION,
                "allow-storage-access-by-user-activation" => STORAGE_ACCESS_BY_USER,
                "allow-top-navigation-to-custom-protocols" => TOP_NAVIGATION_CUSTOM,
                _ => 0,
            };
        }
        f
    }

    /// El marco puede hacer lo que concede `bit`: no esta aislado o lo lleva.
    pub fn allows(flags: u32, bit: u32) -> bool {
        flags & ON == 0 || flags & bit != 0
    }

    /// Banderas que impone la directiva `sandbox` de CSP en las cabeceras
    /// `Content-Security-Policy` de un documento (ni `<meta>` ni `-Report-Only`). En cada
    /// politica (separadas por comas) cuenta la primera; las de todas se unen.
    pub fn from_csp<'a>(headers: impl IntoIterator<Item = &'a str>) -> u32 {
        let space = |c: char| c.is_ascii_whitespace();
        headers
            .into_iter()
            .flat_map(|h| h.split(','))
            .filter_map(|policy| {
                policy.split(';').find_map(|d| {
                    let d = d.trim_matches(space);
                    let (name, value) = d.split_once(space).unwrap_or((d, ""));
                    name.eq_ignore_ascii_case("sandbox").then(|| parse(Some(value)))
                })
            })
            .fold(0, inherit)
    }

    /// Lo que hereda la ventana que abre un documento con `flags`: todo, salvo con
    /// `allow-popups-to-escape-sandbox`.
    pub fn inherited_by_popup(flags: u32) -> u32 {
        if allows(flags, POPUPS_ESCAPE) { 0 } else { flags }
    }

    /// Un marco no puede tener mas permisos que quien lo contiene. Une dos juegos de
    /// restricciones cualesquiera.
    pub fn inherit(parent: u32, own: u32) -> u32 {
        match (parent & ON != 0, own & ON != 0) {
            (false, _) => own,
            (true, false) => parent,
            (true, true) => ON | (parent & own),
        }
    }
}

wire_struct! {
    /// Lo que el elemento de un marco dice de como se ve el documento que carga: lo unico suyo que
    /// llega a ese documento, sea del origen que sea.
    #[derive(Copy, Default, Eq)]
    pub struct FrameLook {
        /// `scrolling="no"`: el viewport no tiene barras.
        pub no_scrollbars: bool,
        /// `marginwidth` y `marginheight`: margenes del `body` del documento, en px CSS.
        pub margin: (Option<u32>, Option<u32>),
    }
}

impl FrameLook {
    pub fn is_valid(&self) -> bool {
        [self.margin.0, self.margin.1].iter().flatten().all(|m| *m <= crate::limits::MAX_FRAME_MARGIN)
    }
}

wire_struct! {
    /// Donde muestra un documento a uno de sus marcos, en pixeles fisicos de su superficie.
    pub struct FramePlacement {
        /// Clave del marco.
        pub frame: u32,
        /// Caja de contenido del marco; puede salirse de la superficie.
        pub rect: Rect,
        /// Parte de `rect` que dejan ver los recortes de sus ancestros.
        pub clip: Rect,
        /// Zonas en las que el documento pinta algo por encima del marco.
        pub covers: Vec<Rect>,
    }
}

/// Disposicion de una superficie compartida con doble buffer: cabecera de 64 bytes y dos
/// buferes BGRA premultiplicados de `width * height * 4` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceLayout {
    pub width: u32,
    pub height: u32,
}

impl SurfaceLayout {
    pub const HEADER: usize = 64;
    pub const BUFFERS: u8 = 2;
    /// Tamano maximo de una superficie completa.
    pub const MAX_BYTES: usize = 1 << 30;

    /// `None` si las dimensiones son nulas o excesivas.
    pub fn new(width: u32, height: u32) -> Option<SurfaceLayout> {
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return None;
        }
        let l = SurfaceLayout { width, height };
        (l.total_len() <= Self::MAX_BYTES).then_some(l)
    }
    pub fn stride(&self) -> usize {
        self.width as usize * 4
    }
    pub fn buffer_len(&self) -> usize {
        self.stride() * self.height as usize
    }
    pub fn total_len(&self) -> usize {
        Self::HEADER + self.buffer_len() * Self::BUFFERS as usize
    }
    pub fn buffer_offset(&self, buffer: u8) -> Option<usize> {
        (buffer < Self::BUFFERS).then(|| Self::HEADER + self.buffer_len() * buffer as usize)
    }
}

/// Identificador de un reproductor de medios, elegido por el renderer; unico por pagina.
pub type PlayerId = u32;

/// Unidades de tiempo de los medios por segundo (100 ns).
pub const MEDIA_TICKS: i64 = 10_000_000;
/// Duracion maxima creible de un medio (un ano).
pub const MAX_MEDIA_TICKS: i64 = 366 * 24 * 3600 * MEDIA_TICKS;
/// Frecuencias de muestreo de una salida de Web Audio (las de `AudioContext`).
pub const MIN_AUDIO_RATE: u32 = 3000;
pub const MAX_AUDIO_RATE: u32 = 768_000;
/// Bytes del anillo de una salida de Web Audio (medio segundo a la frecuencia mas alta sobra).
pub const MAX_AUDIO_RING: u64 = 16 << 20;
/// Lado maximo de un fotograma de video.
pub const MAX_VIDEO_SIDE: u32 = 8192;

wire_unit_enum! {
    /// Modo CORS de la descarga de un medio (atributo `crossorigin`).
    pub enum MediaCors { None = 0, Anonymous = 1, UseCredentials = 2 }
}

wire_enum! {
    /// Orden de la pagina a uno de sus reproductores.
    pub enum MediaCommand {
        Play = 1 {},
        /// `at`: posicion (ticks) en la que la pagina vio el video al pararlo con `pause()`, o < 0.
        /// La orden tarda en llegar y el reloj avanza algo mas: el navegador vuelve a `at`, para
        /// que la imagen parada sea la de `currentTime`.
        Pause = 2 { at: i64 },
        /// Salto a `ticks`; `seq` vuelve en `MediaEvent::Seeked`.
        Seek = 3 { ticks: i64, seq: u32 },
        Rate = 4 { rate: f32 },
        Volume = 5 { volume: f32, muted: bool },
        /// Si el video se ve: sin verse no se decodifica imagen.
        Visible = 6 { visible: bool },
        /// Atributo `loop`: al llegar al final, el navegador vuelve al principio por su cuenta
        /// (sin esperar a la pagina, que puede estar ocupada) y lo avisa con `Looped`.
        Loop = 7 { on: bool },
        /// `preservesPitch`: a otra velocidad, el sonido conserva el tono.
        PreservesPitch = 8 { on: bool },
    }
}

wire_enum! {
    /// Novedad de un reproductor para su pagina.
    pub enum MediaEvent {
        /// Memoria compartida del reproductor, valida en el renderer: bloque de control (solo
        /// lectura) con el reloj y el numero de fotograma.
        Control = 1 { handle: u64 },
        /// `duration` < 0: desconocida. `width` y `height`: tamano natural del video.
        Metadata = 2 { duration: i64, width: u32, height: u32, has_audio: bool, has_video: bool, seekable: bool },
        /// Memoria de fotogramas (solo lectura) para video de `width` x `height`.
        Frames = 3 { handle: u64, len: u64, width: u32, height: u32 },
        /// `readyState` alcanzado (2 a 4).
        Ready = 4 { state: u8 },
        /// Tramos de tiempo descargados.
        Buffered = 5 { ranges: Vec<(i64, i64)>, done: bool },
        Seeked = 6 { seq: u32, ticks: i64 },
        Ended = 7 {},
        /// `code` como `MediaError.code` (2 red, 3 decodificacion, 4 fuente no admitida).
        Error = 8 { code: u8, message: String },
        /// Llego al final con `loop` y ya vuelve a empezar desde 0.
        Looped = 9 {},
        /// Como quedo la descarga: opaca si algun salto fue a otro origen sin CORS (o el
        /// documento tiene origen opaco). Llega antes que los fotogramas; sin ella, la pagina
        /// trata el video como de otro origen.
        Origin = 10 { opaque: bool },
        /// El video pasa a decodificarse en el proceso de GPU (`gpu`) o vuelve a software.
        Decoder = 11 { gpu: bool },
        /// Anillo de muestras de una salida de `AudioOpen` (lectura y escritura en el renderer: lo
        /// escribe el y lo lee el navegador, que no se fia de lo que encuentra).
        AudioRing = 12 { handle: u64, len: u64 },
        /// El tamano natural del video cambio (otra calidad del mismo flujo).
        Resize = 13 { width: u32, height: u32 },
    }
}

wire_struct! {
    /// Video que el navegador compone por debajo de la pagina, donde su superficie es
    /// transparente. En pixeles de la superficie.
    #[derive(Copy, Eq)]
    pub struct VideoRect {
        pub player: PlayerId,
        /// Donde va el fotograma entero.
        pub dest: Rect,
        /// Parte de la superficie en la que puede verse.
        pub area: Rect,
    }
}

wire_struct! {
    /// Lienzo WebGL (`ctx`, el numero de `ToBrowser::Gl`) cuya ultima imagen presentada compone el
    /// proceso de GPU por debajo de la pagina, donde su superficie es transparente. En pixeles de
    /// la superficie.
    #[derive(Copy, Eq)]
    pub struct GlRect {
        pub ctx: u32,
        /// Donde va la imagen entera.
        pub dest: Rect,
        /// Parte de la superficie en la que puede verse.
        pub area: Rect,
        /// Color liso RGBA opaco (`0xRRGGBBFF`) que la pagina tiene debajo del lienzo en `area`,
        /// o 0 si no lo hay (solo vale para un lienzo opaco).
        pub backdrop: u32,
        /// Cuantos de los `videos` del mensaje van debajo del lienzo.
        pub after: u8,
    }
}

/// Pistas de un `MediaSource`, como mucho.
pub const MAX_MSE_TRACKS: usize = 8;
/// Muestras por mensaje `MseOp::Frames`.
pub const MAX_MSE_FRAMES: usize = 4096;
/// Bytes por mensaje `MseOp::Data`.
pub const MAX_MSE_DATA: usize = 256 << 10;
/// Configuracion de codec de una pista (`avcC`, AudioSpecificConfig).
pub const MAX_MSE_CONFIG: usize = 16 << 10;
/// Muestra mas grande que se acepta.
pub const MAX_MSE_FRAME: u32 = 16 << 20;

/// Codecs de una pista de Media Source Extensions ([`MseTrack::codec`]).
pub const MSE_CODEC_H264: u8 = 1;
pub const MSE_CODEC_AAC: u8 = 2;
/// VP9 (en WebM o MP4): muestras tal cual (supertramas incluidas), sin configuracion previa.
pub const MSE_CODEC_VP9: u8 = 3;
/// Opus (en WebM o MP4): `config` es el `OpusHead`.
pub const MSE_CODEC_OPUS: u8 = 4;
/// HEVC (`hvc1`/`hev1`): `config` es el `hvcC`; solo lo decodifica el proceso de GPU.
pub const MSE_CODEC_HEVC: u8 = 5;
/// FLAC (en MP4): `config` es el bloque `STREAMINFO`.
pub const MSE_CODEC_FLAC: u8 = 6;
/// MP3 suelto: cada muestra es una trama entera, sin configuracion.
pub const MSE_CODEC_MP3: u8 = 7;
/// Vorbis en WebM: `config` son sus tres cabeceras, como el `CodecPrivate`.
pub const MSE_CODEC_VORBIS: u8 = 8;

wire_struct! {
    /// Pista de Media Source Extensions: `a` y `b` son ancho y alto (video) o frecuencia y
    /// canales (audio); `config` el `avcC`, el `hvcC`, el AudioSpecificConfig o el `CodecPrivate` de WebM.
    /// `par_h`:`par_v`, la proporcion de los pixeles de un video segun su contenedor.
    pub struct MseTrack { pub id: u32, pub video: bool, pub codec: u8, pub a: u32, pub b: u32, pub config: Bytes, pub par_h: u32, pub par_v: u32 }
}

wire_struct! {
    /// Muestra codificada: tiempos en 100 ns; sus `size` bytes son los siguientes de su pista.
    /// `discard`: lo que sobra al final de la muestra ya decodificada (`DiscardPadding`).
    pub struct MseFrame { pub pts: i64, pub dts: i64, pub duration: i64, pub size: u32, pub key: bool, pub discard: i64 }
}

wire_enum! {
    /// Lo que un `MediaSource` de la pagina le da a su reproductor.
    pub enum MseOp {
        /// Pistas de todos los `SourceBuffer` (la primera vez, o cuando cambia un codec).
        Tracks = 1 { tracks: Vec<MseTrack> },
        /// Bytes de muestras de una pista, en orden.
        Data = 2 { track: u32, data: Bytes },
        /// Muestras de una pista, que consumen los bytes ya enviados.
        Frames = 3 { track: u32, frames: Vec<MseFrame> },
        /// Quita las muestras que se presentan en [start, end) y las que dependen de ellas.
        Remove = 4 { track: u32, start: i64, end: i64 },
        /// `endOfStream()` (o se volvio a abrir anadiendo datos).
        End = 5 { ended: bool },
    }
}

impl MseOp {
    pub fn is_valid(&self) -> bool {
        let time = |t: i64| (-MAX_MEDIA_TICKS..=MAX_MEDIA_TICKS).contains(&t);
        match self {
            MseOp::Tracks { tracks } => {
                tracks.len() <= MAX_MSE_TRACKS
                    && tracks.iter().all(|t| {
                        let codec = if t.video {
                            matches!(t.codec, MSE_CODEC_H264 | MSE_CODEC_VP9 | MSE_CODEC_HEVC)
                        } else {
                            matches!(t.codec, MSE_CODEC_AAC | MSE_CODEC_OPUS | MSE_CODEC_FLAC | MSE_CODEC_MP3 | MSE_CODEC_VORBIS)
                        };
                        codec && t.config.0.len() <= MAX_MSE_CONFIG && t.a <= 1 << 20 && t.b <= 1 << 20
                    })
                    && tracks.iter().enumerate().all(|(i, t)| tracks[..i].iter().all(|o| o.id != t.id))
            }
            MseOp::Data { data, .. } => data.0.len() <= MAX_MSE_DATA,
            MseOp::Frames { frames, .. } => {
                frames.len() <= MAX_MSE_FRAMES
                    && frames.iter().all(|f| {
                        time(f.pts)
                            && time(f.dts)
                            && (0..=MAX_MEDIA_TICKS).contains(&f.duration)
                            && (0..=MAX_MEDIA_TICKS).contains(&f.discard)
                            && f.size <= MAX_MSE_FRAME
                    })
            }
            MseOp::Remove { start, end, .. } => time(*start) && time(*end) && start <= end,
            MseOp::End { .. } => true,
        }
    }
}

impl MediaCommand {
    pub fn is_valid(&self) -> bool {
        match self {
            MediaCommand::Seek { ticks, .. } => (0..=MAX_MEDIA_TICKS).contains(ticks),
            MediaCommand::Rate { rate } => rate.is_finite() && (0.0625..=16.0).contains(rate),
            MediaCommand::Volume { volume, .. } => volume.is_finite() && (0.0..=1.0).contains(volume),
            _ => true,
        }
    }
}

impl MediaEvent {
    pub fn is_valid(&self) -> bool {
        match self {
            MediaEvent::Metadata { duration, width, height, .. } => *duration <= MAX_MEDIA_TICKS && *width <= MAX_VIDEO_SIDE && *height <= MAX_VIDEO_SIDE,
            MediaEvent::Resize { width, height } => (1..=MAX_VIDEO_SIDE).contains(width) && (1..=MAX_VIDEO_SIDE).contains(height),
            MediaEvent::Frames { len, width, height, .. } => (1..=MAX_VIDEO_SIDE).contains(width) && (1..=MAX_VIDEO_SIDE).contains(height) && *len <= 1 << 30,
            MediaEvent::Ready { state } => (1..=4).contains(state),
            MediaEvent::Buffered { ranges, .. } => ranges.len() <= 64 && ranges.iter().all(|r| 0 <= r.0 && r.0 <= r.1 && r.1 <= MAX_MEDIA_TICKS),
            MediaEvent::Seeked { ticks, .. } => (0..=MAX_MEDIA_TICKS).contains(ticks),
            MediaEvent::Error { code, message } => (1..=4).contains(code) && message.len() <= 512,
            MediaEvent::AudioRing { len, .. } => *len <= MAX_AUDIO_RING,
            _ => true,
        }
    }
}

wire_enum! {
    /// Orden de un `BroadcastChannel`. `channel` lo elige el renderer, unico en su documento o
    /// worker.
    pub enum BroadcastOp {
        Open = 1 { channel: u32, name: String },
        Close = 2 { channel: u32 },
        /// Mensaje ya serializado (structured clone, sin transferencias).
        Post = 3 { channel: u32, data: Bytes },
        /// Ya se entrego a la pagina un mensaje recibido, de `bytes` bytes: el navegador deja de
        /// contarlo como pendiente.
        Delivered = 4 { bytes: u64 },
    }
}

wire_enum! {
    /// Orden de Web Locks. `id` lo elige el renderer, unico en su documento o worker.
    pub enum LockOp {
        Request = 1 { id: u32, name: String, exclusive: bool, if_available: bool, steal: bool },
        /// Suelta el lock concedido o retira la peticion pendiente.
        Release = 2 { id: u32 },
        /// `navigator.locks.query()`: responde con `LockEvent::Snapshot`.
        Query = 3 { id: u32 },
        /// La pagina ya leyo una `LockEvent::Snapshot`: el navegador puede contestar la siguiente
        /// consulta (tiene pocas en vuelo por cliente).
        SnapshotRead = 4 {},
    }
}

wire_struct! {
    /// Lock concedido o pedido, para `query()`. `client` es el `clientId` del que lo tiene.
    pub struct LockInfo {
        pub name: String,
        pub exclusive: bool,
        pub client: String,
    }
}

wire_enum! {
    /// Novedad de una peticion de Web Locks.
    pub enum LockEvent {
        Granted = 1 { id: u32 },
        /// `ifAvailable` y no se podia conceder ya.
        NotAvailable = 2 { id: u32 },
        /// Otro lo pidio con `steal`: el lock concedido ya no es suyo.
        Stolen = 3 { id: u32 },
        /// Demasiados locks o peticiones en el proceso.
        Failed = 4 { id: u32 },
        Snapshot = 5 { id: u32, held: Vec<LockInfo>, pending: Vec<LockInfo> },
    }
}

impl BroadcastOp {
    pub fn is_valid(&self) -> bool {
        match self {
            BroadcastOp::Open { name, .. } => name.len() <= crate::limits::MAX_COORD_NAME,
            BroadcastOp::Post { data, .. } => data.0.len() <= crate::limits::MAX_MESSAGE,
            BroadcastOp::Close { .. } | BroadcastOp::Delivered { .. } => true,
        }
    }
}

impl LockOp {
    pub fn is_valid(&self) -> bool {
        match self {
            // Los nombres que empiezan por `-` estan reservados: con `-` solo van los que llevan
            // sustitutos sueltos, en unidades UTF-16 en hexadecimal. `steal` no va con
            // `ifAvailable` ni en modo compartido.
            LockOp::Request { name, exclusive, if_available, steal, .. } => {
                name.len() <= crate::limits::MAX_COORD_NAME
                    && name.strip_prefix('-').is_none_or(|h| !h.is_empty() && h.len() % 4 == 0 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                    && !(*steal && (*if_available || !*exclusive))
            }
            LockOp::Release { .. } | LockOp::Query { .. } | LockOp::SnapshotRead {} => true,
        }
    }
}

impl LockEvent {
    pub fn is_valid(&self) -> bool {
        let ok = |l: &Vec<LockInfo>| {
            l.len() <= crate::limits::MAX_LOCK_SNAPSHOT
                && l.iter().all(|i| i.name.len() <= crate::limits::MAX_COORD_NAME && i.client.len() <= crate::limits::MAX_CLIENT_ID)
        };
        match self {
            LockEvent::Snapshot { held, pending, .. } => ok(held) && ok(pending),
            _ => true,
        }
    }
}
