//! Lo que el crate pide al integrador: geometria, estilos, red, navegacion,
//! almacenamiento, consola, dialogos, reloj, portapapeles, foco y avisos de
//! mutacion. Todo tiene un valor por defecto conservador, para que un `Host`
//! de pruebas solo implemente lo que necesita.
//!
//! Las decisiones de seguridad (CORS, cookies, origen, cuotas) las toma el
//! integrador o el proceso navegador: este crate solo niega antes, nunca
//! concede.

pub use crate::files::FileSpan;
use crate::history::HistoryList;
use rsm_dom::{Document, NodeId};
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

/// Rectangulo en px CSS, relativo al viewport salvo que se indique otra cosa.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Estado de un control de formulario.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControlState {
    pub value: String,
    pub checked: bool,
    /// `<option>` elegidas de un `<select>`, en orden de documento.
    pub selected: Vec<NodeId>,
    /// Seleccion de un campo de texto (inicio, fin, hacia atras) si la acaba de cambiar un
    /// script, en unidades UTF-16.
    pub selection: Option<(u32, u32, bool)>,
    /// Los estados que solo saben los scripts, como [`rsm_css::StateFlags`]: `indeterminate` y el
    /// error puesto con `setCustomValidity`.
    pub flags: u32,
}

/// Cara de `@font-face` del documento, para `document.fonts`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontFaceEntry {
    /// Identifica la regla mientras exista (la misma cara da el mismo `FontFace`).
    pub key: usize,
    pub family: String,
    pub style: String,
    pub weight: String,
    pub stretch: String,
    pub unicode_range: String,
    pub display: String,
    pub feature_settings: String,
    /// `unloaded`, `loading`, `loaded` o `error`.
    pub status: &'static str,
}

/// Medidas de desplazamiento y cliente de un elemento (o del documento).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollMetrics {
    pub scroll_left: f64,
    pub scroll_top: f64,
    pub scroll_width: f64,
    pub scroll_height: f64,
    pub client_left: f64,
    pub client_top: f64,
    pub client_width: f64,
    pub client_height: f64,
}

/// Caja de `offsetTop`, `offsetLeft`... y su `offsetParent`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OffsetBox {
    pub parent: Option<NodeId>,
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

/// Viewport y escala del dispositivo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: f64,
    pub height: f64,
    pub scroll_x: f64,
    pub scroll_y: f64,
    /// Pixeles fisicos por px CSS.
    pub device_pixel_ratio: f64,
}
impl Default for Viewport {
    fn default() -> Self {
        Viewport { width: 1280.0, height: 720.0, scroll_x: 0.0, scroll_y: 0.0, device_pixel_ratio: 1.0 }
    }
}

/// Pantalla y ventana del navegador que contiene la pagina, en pixeles fisicos y coordenadas de
/// pantalla. Es la misma para todos los marcos de una pestana.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScreenInfo {
    /// Monitor de la ventana.
    pub screen: Rect,
    /// Su area de trabajo (sin la barra de tareas).
    pub avail: Rect,
    /// La ventana entera, con la interfaz del navegador.
    pub window: Rect,
}

/// Geometria de un elemento de SVG en sus unidades de usuario.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SvgGeometry {
    /// Caja de lo que dibuja, sin trazo. `None` si no dibuja nada.
    pub bbox: Option<Rect>,
    /// Longitud de su trazado (0 si no es una forma).
    pub length: f64,
    /// Punto a la distancia pedida a lo largo del trazado.
    pub point: Option<(f64, f64)>,
}

/// Un caracter (una unidad UTF-16) de un texto de SVG, en unidades de usuario del `<text>`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SvgChar {
    /// Donde empieza y acaba su avance sobre la linea base.
    pub start: (f64, f64),
    pub end: (f64, f64),
    /// Caja de su celda, ya girada.
    pub extent: Rect,
    /// Grados.
    pub rotate: f64,
    pub advance: f64,
    /// Segunda unidad de un par sustituto: repite la anterior.
    pub trailing: bool,
}

/// Una transformacion 2D como [a, b, c, d, e, f].
pub type Matrix2d = [f64; 6];

/// Tamanos que observa `ResizeObserver`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoxSizes {
    pub content: Rect,
    /// (inline, block) de la caja de borde.
    pub border_box: (f64, f64),
    /// (inline, block) de la caja de contenido.
    pub content_box: (f64, f64),
    /// (inline, block) en pixeles de dispositivo.
    pub device_pixel_content_box: (f64, f64),
}

/// `rootMargin` (arriba, derecha, abajo, izquierda): pixeles mas un porcentaje de la raiz (de su
/// alto arriba y abajo, de su ancho a los lados, como Chrome).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RootMargin {
    pub px: [f64; 4],
    pub percent: [f64; 4],
}

impl RootMargin {
    /// Los margenes en pixeles para una raiz de `width` por `height`.
    pub fn resolve(&self, width: f64, height: f64) -> [f64; 4] {
        std::array::from_fn(|i| self.px[i] + self.percent[i] / 100.0 * if i % 2 == 0 { height } else { width })
    }
}

/// Geometria para `IntersectionObserver`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Intersection {
    pub bounding: Rect,
    pub root_bounds: Rect,
    pub intersection: Rect,
    pub is_intersecting: bool,
}

/// Comportamiento de desplazamiento pedido por el script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollBehavior {
    Auto,
    Instant,
    Smooth,
}

/// Nivel de un mensaje de consola.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleLevel {
    Log,
    Debug,
    Info,
    Warn,
    Error,
}

/// Almacenamiento web.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageKind {
    Local,
    Session,
}

/// Fallo de una escritura en el almacenamiento.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageError {
    /// Se supero la cuota: el script recibe `QuotaExceededError`.
    Quota,
    /// Almacenamiento no disponible para este documento: `SecurityError`.
    Denied,
}

/// Codec de una pista de un `MediaSource`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MseCodec {
    H264,
    Hevc,
    Aac,
    Vp9,
    Opus,
    Flac,
    Mp3,
    Vorbis,
}

/// Pista de un `MediaSource`: `a` y `b` son ancho y alto (video) o frecuencia y canales;
/// `config`, el `avcC` (H.264), el `hvcC` (HEVC), el AudioSpecificConfig (AAC), el `OpusHead`
/// (Opus), el `STREAMINFO` (FLAC) o las tres cabeceras (Vorbis, como el `CodecPrivate` de WebM).
#[derive(Clone, Debug, PartialEq)]
pub struct MseTrackInfo {
    pub id: u32,
    pub video: bool,
    pub codec: MseCodec,
    pub a: u32,
    pub b: u32,
    pub config: Vec<u8>,
    /// Proporcion de los pixeles (video) segun el contenedor: ancho, alto.
    pub par: (u32, u32),
}

/// Muestra codificada de un `MediaSource`, en unidades de 100 ns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MseSample {
    pub pts: i64,
    pub dts: i64,
    pub duration: i64,
    pub size: u32,
    pub key: bool,
    /// Lo que sobra al final de la muestra decodificada (`DiscardPadding` de WebM).
    pub discard: i64,
}

/// Lo que un `MediaSource` adjunto le pasa al reproductor de su elemento.
#[derive(Clone, Debug, PartialEq)]
pub enum MseRequest {
    /// Pistas de todos sus `SourceBuffer`, cuando ya las tienen todos (o cambia un codec).
    Tracks(Vec<MseTrackInfo>),
    /// Muestras de una pista y sus bytes seguidos.
    Samples { track: u32, samples: Vec<MseSample>, data: Vec<u8> },
    /// Quita lo que se presenta en [start, end) (100 ns) y lo que depende de ello.
    Remove { track: u32, start: i64, end: i64 },
    /// `endOfStream()` sin error, o se reabrio.
    Ended(bool),
    /// `duration` en segundos (infinita si no se sabe).
    Duration(f64),
    /// Tramos que tiene, en segundos.
    Buffered(Vec<(f64, f64)>),
    /// `endOfStream("network")` (2) o `"decode"` (3), o un segmento que no se pudo usar.
    Error(u8, String),
    /// Termino el worker dueno del `MediaSource`: no llegara nada mas y lo guardado se suelta.
    Gone,
}

/// Estado de un elemento `<audio>` o `<video>`, tal como lo ven los scripts.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaState {
    pub paused: bool,
    pub ended: bool,
    pub seeking: bool,
    pub muted: bool,
    pub network: u8,
    pub ready: u8,
    pub current_time: f64,
    /// `NaN` si no se conoce.
    pub duration: f64,
    pub volume: f64,
    pub rate: f64,
    pub default_rate: f64,
    /// `preservesPitch` esta apagado.
    pub varies_pitch: bool,
    pub current_src: String,
    /// Codigo y mensaje de `MediaError`.
    pub error: Option<(u8, String)>,
    pub width: u32,
    pub height: u32,
    /// Fotogramas de video decodificados y perdidos por llegar tarde (`getVideoPlaybackQuality`).
    pub decoded_frames: u32,
    pub dropped_frames: u32,
}
impl Default for MediaState {
    fn default() -> Self {
        MediaState {
            paused: true,
            ended: false,
            seeking: false,
            muted: false,
            network: 0,
            ready: 0,
            current_time: 0.0,
            duration: f64::NAN,
            volume: 1.0,
            varies_pitch: false,
            rate: 1.0,
            default_rate: 1.0,
            current_src: String::new(),
            error: None,
            width: 0,
            height: 0,
            decoded_frames: 0,
            dropped_frames: 0,
        }
    }
}

/// Tramos de tiempo de un elemento multimedia.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaRanges {
    Buffered,
    Played,
    Seekable,
}

/// Lo que el motor pide a la web API sobre el sonido de un elemento cuyo `srcObject` es un
/// `MediaStream`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StreamPlayback {
    Open,
    Run(bool),
    /// De 0 a 1.
    Volume(f64),
    Close,
    /// Si al flujo le queda alguna pista viva.
    Active,
}

/// Lo que un script pide a un elemento multimedia.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MediaAction {
    /// `load()`.
    Load,
    /// El atributo `src` cambio.
    Source,
    /// `play()`: el resultado llega con [`MediaNotice`] y este identificador.
    Play {
        promise: u32,
    },
    Pause,
    Seek(f64),
    Rate(f64),
    DefaultRate(f64),
    Volume(f64),
    Muted(bool),
    PreservesPitch(bool),
    /// `srcObject` pasa a ser un `MediaStream`: el elemento vuelve a cargar, y lo hace sonar la web
    /// API (ver [`StreamPlayback`]).
    Stream,
    /// `srcObject` pasa a ser el `MediaSourceHandle` con ese numero (o deja de tener objeto): el
    /// elemento vuelve a cargar.
    Object(Option<u64>),
}

/// Lo que el integrador cuenta a los scripts de un elemento multimedia (ver
/// [`crate::Window::media_notice`]).
#[derive(Clone, Debug, PartialEq)]
pub enum MediaNotice {
    /// Evento simple, sin burbuja.
    Fire(&'static str),
    /// Promesas de `play()` que se cumplen.
    Resolve(Vec<u32>),
    /// Promesas que se rechazan con un `DOMException` de ese nombre y mensaje.
    Reject(Vec<u32>, &'static str, &'static str),
}

/// Lo que el integrador cuenta a los scripts de la ventana flotante de un `<video>` (ver
/// [`crate::Window::picture_in_picture_notice`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipNotice {
    /// No se puede abrir la ventana.
    Refused,
    /// El video esta en ella; su tamano.
    Entered { width: u32, height: u32 },
    /// La ventana cambio de tamano.
    Resized { width: u32, height: u32 },
    /// El video ya no esta en ella.
    Left,
}

/// Algoritmos de `crypto.subtle.digest`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DigestAlgorithm {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

/// Identificador de una peticion de red hecha a traves del `Host`.
pub type RequestId = u64;

/// Identificador de una conexion WebSocket abierta a traves del `Host`.
pub type WsId = u64;

/// Conexion WebSocket que la pagina quiere abrir (`ws:` o `wss:`, sin fragmento).
#[derive(Clone, Debug)]
pub struct WsOpen {
    /// El worker que la abre (0, el documento): el navegador la juzga con su `connect-src`.
    pub worker: u32,
    pub url: String,
    pub protocols: Vec<String>,
}

/// Mensaje que la pagina envia por una conexion.
#[derive(Clone, Debug)]
pub enum WsData {
    Text(String),
    Binary(Vec<u8>),
}

/// Lo que el integrador cuenta de una conexion (ver [`crate::Window::ws_notice`]).
#[derive(Clone, Debug, PartialEq)]
pub enum WsNotice {
    Opened {
        protocol: String,
        extensions: String,
    },
    Text(String),
    Binary(Vec<u8>),
    /// Salieron `n` bytes de los mensajes enviados (para `bufferedAmount`).
    Sent(usize),
    /// Fallo: va seguido de `Closed`.
    Error,
    Closed {
        code: u16,
        reason: String,
        clean: bool,
    },
}

/// Lo que la pagina dice de la urgencia de una peticion (`fetchpriority`, `priority` de `fetch`,
/// `async`, `defer`). Solo ordena las colas de red.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Priority {
    #[default]
    Auto,
    Low,
    High,
}

impl Priority {
    /// El valor de un atributo `fetchpriority`; `None` si no pide nada.
    pub fn hint(value: Option<&str>) -> Option<Priority> {
        match value? {
            v if v.eq_ignore_ascii_case("high") => Some(Priority::High),
            v if v.eq_ignore_ascii_case("low") => Some(Priority::Low),
            _ => None,
        }
    }
}

/// Destino de una peticion (Fetch `destination`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    Empty,
    Script,
    /// Modulo ES (o JSON): como `Script`, pero no retrasa por si mismo el evento `load`.
    Module,
    /// Script principal de un worker (clasico o de modulo) y los `import` estaticos de un worker de
    /// modulo (`worker-src`). Al principal, que va en modo `same-origin`, el navegador le exige la
    /// COEP de quien lo crea.
    Worker,
    Style,
    Image,
    Document,
}

/// Peticion de red que el script quiere hacer. El integrador (y el proceso
/// navegador) aplican CORS, cookies, cabeceras prohibidas y politicas; lo que se
/// descarta aqui solo es lo que ya se sabe prohibido.
#[derive(Clone, Debug)]
pub struct FetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Arc<[u8]>>,
    /// `cors`, `no-cors`, `same-origin` o `navigate`.
    pub mode: String,
    /// `omit`, `same-origin` o `include`.
    pub credentials: String,
    /// `default`, `no-store`, `reload`, `no-cache`, `force-cache`, `only-if-cached`.
    pub cache: String,
    /// `follow`, `error` o `manual`.
    pub redirect: String,
    pub referrer_policy: String,
    pub integrity: String,
    pub keepalive: bool,
    pub destination: Destination,
    /// Fuentes de `connect-src` (o `default-src`) de cada politica del documento, para que el
    /// integrador compruebe cada redireccion antes de seguirla. Vacio si no aplica.
    pub csp_src: Vec<Vec<String>>,
    /// Quien la pide avisa de lo que consume del cuerpo ([`Host::net_read`]): el integrador no le
    /// entrega mucho mas de lo consumido.
    pub paced: bool,
    pub priority: Priority,
    /// Hay quien escucha la subida (`XMLHttpRequest.upload`): se avisa de lo enviado.
    pub progress: bool,
    /// Archivos elegidos que van dentro del cuerpo.
    pub files: Vec<FileSpan>,
}

/// `new SharedWorker` de un documento. El navegador decide a que worker lo conecta.
#[derive(Clone, Debug)]
pub struct SharedWorkerRequest {
    /// Numero del objeto en su documento, para [`crate::host::Host::shared_worker`].
    pub id: u32,
    pub url: String,
    pub name: String,
    pub module: bool,
    /// `omit`, `same-origin` o `include`.
    pub credentials: String,
    /// El puerto que se entrega al worker, y su par, que se queda en el documento.
    pub port: u64,
    pub peer: u64,
    /// Fuentes de `worker-src` de las politicas del documento que bloquean.
    pub csp_src: Vec<Vec<String>>,
    /// Los bytes del script de un `blob:`, que viven en la ventana.
    pub source: Option<Vec<u8>>,
}

/// Cabecera de la respuesta, tal como el integrador la deja ver al script
/// (ya filtrada segun su tipo).
#[derive(Clone, Debug, Default)]
pub struct ResponseHead {
    pub url: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    /// `basic`, `cors`, `opaque`, `opaqueredirect`, `default` o `error`.
    pub response_type: String,
    pub redirected: bool,
}

/// Tiempos de Resource Timing de una respuesta, como los da el navegador (ya opacos si no paso
/// `Timing-Allow-Origin`): milisegundos desde que empezo la peticion, sin acotar (la linea de
/// tiempo los ancla a su reloj y los acota). `marks`, en el orden de la interfaz: redirectStart,
/// redirectEnd, fetchStart, domainLookupStart, domainLookupEnd, connectStart, connectEnd,
/// secureConnectionStart, requestStart, firstInterimResponseStart, responseStart.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResourceTiming {
    pub marks: Vec<f64>,
    pub next_hop_protocol: String,
    pub from_cache: bool,
    pub timing_allow_passed: bool,
    /// `contentType` y `contentEncoding`, y los valores de `Server-Timing` juntados.
    pub content_type: String,
    pub content_encoding: String,
    pub server_timing: String,
}

/// Fin del cuerpo (ms desde que empezo la peticion) y sus tamanos.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BodyTiming {
    pub response_end: f64,
    pub transfer_size: u64,
    pub encoded_body_size: u64,
    pub decoded_body_size: u64,
}

/// Tiempos de la peticion del propio documento (Navigation Timing). El origen de tiempo de la
/// ventana es el principio de esa peticion.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NavigationTiming {
    pub response: ResourceTiming,
    pub body: BodyTiming,
    /// Como se llego: 0 una navegacion, 1 una recarga, 2 por el historial.
    pub kind: u8,
    /// Redirecciones de la peticion (0 si alguna fue a otro origen).
    pub redirects: u32,
}

/// Algo con contenido (un bloque de texto o una imagen) que se pinta por primera vez, para las
/// entradas de rendimiento. Las medidas van en px CSS del viewport.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintedContent {
    /// El elemento.
    pub node: NodeId,
    /// Su parte visible: `x`, `y`, ancho y alto.
    pub rect: [f64; 4],
    /// El area que cuenta para Largest Contentful Paint.
    pub size: f64,
    /// Valor de su atributo `elementtiming`.
    pub identifier: Option<String>,
    /// Si es una imagen: su URL y su tamano natural.
    pub image: Option<(String, f64, f64)>,
}

/// Una caja que ya estaba y se movio al volver a maquetar (Layout Instability).
#[derive(Clone, Debug, PartialEq)]
pub struct ShiftedBox {
    pub node: Option<NodeId>,
    pub previous: [f64; 4],
    pub current: [f64; 4],
}

/// Otra ventana del arbol de marcos de la pestana, vista desde este documento. El navegador
/// la resuelve contra el arbol que solo el conoce.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum WindowRef {
    Top,
    Parent,
    /// Marco de este documento, por la clave de su elemento (ver [`crate::frame_key`]).
    Child(u32),
    /// Otro marco del arbol, por el identificador que le dio el navegador.
    Frame(u32),
    /// Marco de otra ventana por su nombre o su posicion (`w.frames[x]`). Existe o no segun el
    /// arbol en el momento de usarla.
    Named(NamedBase, FrameSel),
    /// La que abrio la ventana de este documento.
    Opener,
    /// La que este documento abrio, por la clave que eligio.
    Popup(u32),
    /// Otra ventana, por el identificador que le dio el navegador.
    Window(u32),
    /// Un documento del mismo agente, por su pagina.
    Member(u32),
}

/// Tamano y sitio que pide `window.open` para una ventana emergente, en px CSS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PopupFeatures {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub left: Option<i32>,
    pub top: Option<i32>,
}

/// Lo que un documento pide hacer con las ventanas que abre o que lo abrieron
/// ([`Host::window_op`]); el navegador decide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowOp {
    /// `window.open`: `key` nombra despues la ventana ([`WindowRef::Popup`]); `user_gesture`,
    /// como lo ve la pagina.
    Open {
        key: u32,
        url: String,
        name: String,
        features: Option<PopupFeatures>,
        noopener: bool,
        noreferrer: bool,
        user_gesture: bool,
    },
    /// `close()` de la propia ventana (`None`) o de otra.
    Close(Option<WindowRef>),
    Focus(WindowRef),
    /// `window.opener = null`.
    Disown,
    /// `focus()` de la propia ventana o de un elemento suyo sin tener el foco.
    FocusSelf,
}

/// Lo que el navegador dice de la ventana del documento y de las que conoce
/// ([`crate::Window::window_state`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowState {
    /// La direccion de una ventana que abrio este documento, mientras muestra uno de su mismo
    /// origen; vacia si ya no.
    Location(WindowRef, String),
    /// `unblocked`: abrir ventanas no pide una pulsacion (solo en pruebas).
    Context {
        opener: bool,
        script_opened: bool,
        name: String,
        popups_blocked: bool,
        unblocked: bool,
    },
    Closed(WindowRef),
}

/// Nombres de los marcos que hay en las ventanas ajenas que este documento puede tocar, en el
/// orden de `w.frames[i]`; "" el que no tiene nombre. Lo dice el navegador, que es quien conoce
/// el arbol: con ello `length` y los accesos por nombre o posicion responden como en la norma.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameTree {
    /// Posicion de este documento entre los marcos de su padre.
    pub self_index: u32,
    pub top: Vec<String>,
    pub parent: Vec<String>,
    /// Los marcos de cada marco de este documento, por la clave de su elemento.
    pub children: Vec<(u32, Vec<String>)>,
    /// Ventanas cuyo documento es del mismo agente que este, con la pagina de cada una: la
    /// superior; la que lo contiene, con la clave que su documento dio a este marco; sus
    /// hermanos, por posicion; los marcos suyos, por clave; y los marcos de estos.
    pub same_top: Option<u32>,
    pub same_parent: Option<(u32, u32)>,
    pub same_siblings: Vec<(u32, u32)>,
    pub same_children: Vec<(u32, u32)>,
    pub same_grandchildren: Vec<(u32, (u32, u32))>,
}

/// Orden de `BroadcastChannel` o de Web Locks de la ventana o de un worker para el navegador
/// ([`Host::coord_send`]). Los numeros de canal y de peticion los elige la pagina, unicos en su
/// ventana o worker; el ambito (origen y particion) lo pone el navegador.
#[derive(Clone, Debug, PartialEq)]
pub enum CoordOp {
    Open {
        channel: u32,
        name: String,
    },
    Close {
        channel: u32,
    },
    /// Mensaje ya serializado (clonado estructurado, sin transferencias).
    Post {
        channel: u32,
        data: Vec<u8>,
    },
    /// Un mensaje recibido, de `bytes` bytes, ya se entrego a la pagina (o se descarto).
    Delivered {
        bytes: u64,
    },
    Request {
        id: u32,
        name: String,
        exclusive: bool,
        if_available: bool,
        steal: bool,
    },
    /// Suelta el lock concedido o retira la peticion pendiente.
    Release {
        id: u32,
    },
    Query {
        id: u32,
    },
    /// Ya se leyo una respuesta a `Query` (o se descarto).
    SnapshotRead,
    /// Termino el worker (solo con un numero de worker): se van sus canales y locks.
    Gone,
}

/// Lock concedido o pedido, para `navigator.locks.query()`.
#[derive(Clone, Debug, PartialEq)]
pub struct LockEntry {
    pub name: String,
    pub exclusive: bool,
    pub client: String,
}

/// Novedad de `BroadcastChannel` o de Web Locks para la ventana o un worker
/// ([`crate::Window::coord_event`]).
#[derive(Clone, Debug, PartialEq)]
pub enum CoordEvent {
    /// Mensaje para esos canales.
    Message {
        channels: Vec<u32>,
        data: Vec<u8>,
    },
    Granted(u32),
    /// `ifAvailable` y no se podia conceder ya.
    NotAvailable(u32),
    /// Otro lo pidio con `steal`.
    Stolen(u32),
    /// Demasiados locks o peticiones en el proceso.
    Failed(u32),
    Snapshot {
        id: u32,
        held: Vec<LockEntry>,
        pending: Vec<LockEntry>,
    },
}

/// Ventana en la que se busca un [`WindowRef::Named`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NamedBase {
    Top,
    Parent,
    Child(u32),
    Frame(u32),
}

/// Como se elige el marco de un [`WindowRef::Named`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FrameSel {
    Index(u32),
    Name(std::rc::Rc<str>),
}

/// Cambio de la entrada actual del historial sin cambiar de documento.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryUpdate {
    pub url: String,
    /// Sustituye la entrada actual (si no, añade una).
    pub replace: bool,
    /// Es una navegacion a un fragmento: la vista va a el.
    pub scroll: bool,
    /// Clave e identificador de la entrada (la clave no cambia al sustituir).
    pub key: String,
    pub id: String,
    /// Estado de la Navigation API y `history.state`, serializados.
    pub state: Vec<u8>,
    pub history_state: Vec<u8>,
    /// Al anadir una entrada desde la pagina, donde estaba desplazada en ese momento: es de la que se
    /// deja, aunque el script siga desplazando antes de que el motor lo atienda.
    pub left_at: Option<(f32, f32)>,
}

/// Peticion de la Navigation API al historial.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryCommand {
    /// `traverseTo(key)`, `back()` y `forward()`.
    Traverse { key: String },
    /// `preventDefault()` de un recorrido: la pestaña se queda donde estaba.
    CancelTraverse { key: String },
    /// Un recorrido que esperaba a `precommitHandler` ya se hizo en el documento: la entrada
    /// `index` de las suyas.
    Traversed { url: String, index: u32 },
    /// Estado de la Navigation API de la navegacion entre documentos que se pide a continuacion.
    NavigationState { state: Vec<u8> },
    /// `window.stop()`: se abandona la navegacion pedida y lo que el documento aun cargaba.
    Stop,
    /// `stop()` en la ventana en blanco de un marco que aun carga: se abandona la carga del marco
    /// `frame`.
    StopFrame { frame: u32 },
    /// Desplazamiento pendiente de un recorrido o una navegacion interceptada.
    Scroll(HistoryScroll),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryScroll {
    /// La posicion guardada de la entrada actual.
    Restore,
    /// Al fragmento de la URL, o arriba si no tiene.
    Fragment,
}

/// Navegacion pedida por la pagina (enlace, formulario, `location`, `window.open`).
#[derive(Clone, Debug)]
pub struct NavigationRequest {
    pub url: String,
    pub method: String,
    pub body: Option<Vec<u8>>,
    pub content_type: Option<String>,
    /// `_self`, `_blank`, nombre de destino...
    pub target: String,
    /// Iniciada durante una activacion del usuario (evento de confianza).
    pub user_gesture: bool,
    /// Reemplazar la entrada actual del historial.
    pub replace: bool,
    /// Envio de un formulario (`form-action`).
    pub form: bool,
    /// Enlace o formulario que la pide: su `rel` y su `referrerpolicy` la rigen.
    pub source: Option<NodeId>,
    /// Archivos elegidos que van dentro de `body`.
    pub files: Vec<FileSpan>,
}
/// Lo que dejan hacer los `sandbox` de los marcos en blanco desde los que se pide una navegacion:
/// el del que la pide y los de los que lo contienen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlankSandbox {
    /// Alguno lleva el atributo.
    pub sandboxed: bool,
    pub forms: bool,
    /// Ventanas nuevas: la pestana no hereda el aislamiento, asi que hacen falta las dos banderas.
    pub popups: bool,
    pub top: bool,
    pub top_by_user: bool,
}

impl Default for BlankSandbox {
    fn default() -> BlankSandbox {
        BlankSandbox { sandboxed: false, forms: true, popups: true, top: true, top_by_user: true }
    }
}

impl BlankSandbox {
    /// Manda lo mas estricto.
    pub fn and(self, o: BlankSandbox) -> BlankSandbox {
        BlankSandbox {
            sandboxed: self.sandboxed || o.sandboxed,
            forms: self.forms && o.forms,
            popups: self.popups && o.popups,
            top: self.top && o.top,
            top_by_user: self.top_by_user && o.top_by_user,
        }
    }
}

/// Navegacion pedida desde el documento en blanco de un marco, o desde uno de dentro.
#[derive(Clone, Debug)]
pub struct BlankNavigation {
    /// Sin `source`: el elemento es de otro documento.
    pub request: NavigationRequest,
    /// El marco de quien recibe por el que llega.
    pub frame: NodeId,
    /// Documentos en blanco entre quien recibe y el que la pide, sin contar este.
    pub depth: u8,
    /// `rel` y `referrerpolicy` del enlace o formulario que la pide.
    pub rel: String,
    pub referrer_policy: Option<String>,
    pub sandbox: BlankSandbox,
    /// En una pestana detras (boton central): lo pone el integrador.
    pub background: bool,
}

/// El integrador. Lo implementa `rsm-engine`; en las pruebas, un `Host` de mentira.
///
/// Ningun metodo puede volver a entrar en la [`crate::Window`]: se llaman con
/// el documento prestado.
/// Estado de la imagen de un `<img>`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageState {
    /// Tamano natural en px CSS, con la densidad ya descontada, si se puede mostrar.
    pub natural: Option<(u32, u32)>,
    /// URL de la imagen actual.
    pub current_src: String,
    /// No queda nada por cargar, haya salido bien o mal.
    pub complete: bool,
}

/// Un recurso que pide el documento en blanco de un marco, ya juzgado por su CSP.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlankLoad {
    /// Con el que se avisa al terminar (`Window::blank_done`).
    pub id: u32,
    pub url: String,
    /// Hoja de estilo; si no, imagen.
    pub style: bool,
    /// Atributos `crossorigin` y `referrerpolicy` del elemento.
    pub cors: Option<String>,
    pub referrer_policy: Option<String>,
    /// Listas de fuentes de la CSP con las que se juzga cada redireccion.
    pub csp: Vec<Vec<String>>,
}

/// Permiso que una pagina pide al usuario (ver [`Host::request_permission`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Permission {
    /// `Notification.requestPermission()`.
    Notifications,
    /// `navigator.clipboard.read()` y `readText()` (solo se consulta: se pide al leer).
    ClipboardRead,
    /// Ubicacion, camara y microfono: por ahora solo se consulta lo decidido.
    Geolocation,
    Camera,
    Microphone,
}

/// Contenido del portapapeles tal como lo ven los scripts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardData {
    pub text: Option<String>,
    pub html: Option<String>,
    /// Imagen como archivo PNG.
    pub png: Option<Vec<u8>>,
}

/// Como acaba una peticion de `navigator.clipboard`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardOutcome {
    /// Escrito, o leido lo que va dentro.
    Ok(ClipboardData),
    /// El usuario no lo permite.
    Blocked,
    /// No se admite (politica de permisos, contexto, falta de una pulsacion).
    NotAllowed,
    /// El documento no tiene el foco.
    NotFocused,
    /// El portapapeles del sistema fallo.
    Failed,
}

/// Animacion de `Element.animate()`, tal como la describe el script en este instante.
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptAnimation {
    /// Posicion (0 a 1), curva hasta el siguiente y declaraciones CSS de cada fotograma clave.
    pub keyframes: Vec<(f32, Option<String>, String)>,
    /// Segundos.
    pub duration: f32,
    pub delay: f32,
    pub iterations: f32,
    pub direction: rsm_css::values::AnimationDirection,
    pub fill: rsm_css::values::AnimationFillMode,
    pub easing: String,
    /// Tiempo local, en segundos, en el instante del cambio.
    pub current_time: f32,
    pub rate: f32,
    pub paused: bool,
    /// El `pseudoElement` del efecto, si no es el elemento.
    pub pseudo: Option<rsm_css::PseudoElement>,
}

/// Una transicion o animacion de CSS, para `getAnimations()`. Los tiempos, en segundos.
#[derive(Clone, Debug, PartialEq)]
pub struct CssAnimation {
    pub id: u64,
    pub node: NodeId,
    pub pseudo: Option<rsm_css::PseudoElement>,
    pub transition: bool,
    /// La propiedad que transiciona o el nombre de la animacion.
    pub name: Rc<str>,
    /// Orden entre las del mismo elemento: la pasada en que empezo la transicion, o el lugar en
    /// `animation-name`.
    pub order: u32,
    /// Tiempo actual.
    pub time: f32,
    pub paused: bool,
    pub rate: f32,
    /// Cambia cada vez que el reloj cambia sin que el script lo sepa.
    pub rev: u32,
    pub delay: f32,
    pub duration: f32,
    pub count: f32,
    pub direction: rsm_css::values::AnimationDirection,
    pub fill: rsm_css::values::AnimationFillMode,
    /// La curva del efecto.
    pub easing: rsm_css::values::Easing,
    /// La cancelo el script: `play()` la revive.
    pub cancelled: bool,
    /// La transicion termino.
    pub finished: bool,
    /// El motor ya no la tiene: la quito el estilo, o era una transicion y se cancelo.
    pub removed: bool,
}

/// Fotograma clave de una transicion o animacion de CSS, con los valores serializados.
#[derive(Clone, Debug, PartialEq)]
pub struct CssKeyframe {
    pub offset: f32,
    pub easing: rsm_css::values::Easing,
    /// El `animation-composition` que declara el fotograma.
    pub composite: Option<rsm_css::values::AnimationComposition>,
    pub values: Vec<(String, String)>,
}

/// Lo que un script le pide a una transicion o animacion de CSS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CssControl {
    /// Tiempo actual, velocidad y pausa. Con `own`, la pausa deja de mandarla el CSS.
    Playback {
        time: f32,
        rate: f32,
        paused: bool,
        own: bool,
    },
    /// Solo lo que el script dio: lo demas sigue en manos del estilo.
    Timing {
        delay: Option<f32>,
        duration: Option<f32>,
        count: Option<f32>,
        direction: Option<rsm_css::values::AnimationDirection>,
        fill: Option<rsm_css::values::AnimationFillMode>,
    },
    Cancel,
    /// El script la sustituye por una suya: deja de moverse, sin avisos.
    Detach,
}

/// La salida de un `AudioContext` vista desde el hilo de audio: lo mismo que
/// [`Host::audio_write`] y [`Host::audio_position`].
pub trait AudioStream: Send {
    /// Muestras entrelazadas; devuelve las tramas aceptadas.
    fn write(&mut self, samples: &[f32]) -> usize;
    /// Segundos ya sonados, si hay reloj de dispositivo.
    fn position(&mut self) -> Option<f64>;
    /// La salida ya no existe (se cerro, o el documento se fue): el contexto deja de calcularse.
    fn closed(&self) -> bool;
}

/// Unidad de `Selection.modify`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Granularity {
    Character,
    Word,
    Sentence,
    Line,
    Paragraph,
    LineBoundary,
    SentenceBoundary,
    ParagraphBoundary,
    DocumentBoundary,
}

/// Los valores computados de un elemento y las reglas de una hoja, para quien los pasa sin
/// mirarlos.
pub type Computed = Rc<rsm_css::ComputedStyle>;
pub type SheetRules = rsm_css::StyleSheet;

/// El elemento de marco que muestra un documento en blanco, y cual de sus documentos: el mismo
/// elemento puede mostrar otro despues.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameStep {
    pub element: NodeId,
    pub document: u32,
}

/// Lo que un documento en blanco pide a la vista que le hace quien lo contiene: su estilo, su
/// geometria y los cambios de su arbol. Es una lista cerrada; lo demas no le llega.
pub trait FrameView {
    fn viewport(&mut self) -> Viewport;
    fn client_rects(&mut self, doc: &Document, node: NodeId) -> Vec<Rect>;
    fn range_rects(&mut self, doc: &Document, start: (NodeId, u32), end: (NodeId, u32)) -> Vec<Rect>;
    fn scroll_metrics(&mut self, doc: &Document, node: Option<NodeId>) -> ScrollMetrics;
    /// `scrollTo` (o `scrollBy`, con `relative`) de `node`, o del documento.
    fn scroll(&mut self, doc: &Document, node: Option<NodeId>, to: (f64, f64), behavior: ScrollBehavior, relative: bool);
    fn offset_box(&mut self, doc: &Document, node: NodeId) -> OffsetBox;
    fn box_sizes(&mut self, doc: &Document, node: NodeId) -> Option<BoxSizes>;
    fn element_from_point(&mut self, doc: &Document, x: f64, y: f64) -> Option<NodeId>;
    fn elements_from_point(&mut self, doc: &Document, x: f64, y: f64) -> Vec<NodeId>;
    fn computed_style(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>) -> Option<Rc<rsm_css::ComputedStyle>>;
    fn resolved_style(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>) -> Option<Rc<rsm_css::ComputedStyle>>;
    fn used_value(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>, property: &str) -> Option<String>;
    fn media_matches(&mut self, query: &str) -> bool;
    fn style_sheets(&mut self, doc: &Document) -> Vec<SheetInfo>;
    fn style_sheet(&mut self, id: u64) -> Option<Rc<rsm_css::StyleSheet>>;
    fn modify_style_sheet(&mut self, id: u64, f: &mut dyn FnMut(&mut rsm_css::StyleSheet)) -> bool;
    fn node_inserted(&mut self, doc: &Document, node: NodeId);
    fn node_removed(&mut self, doc: &Document, parent: NodeId, node: NodeId, prev: Option<NodeId>, next: Option<NodeId>);
    fn attribute_changed(&mut self, doc: &Document, node: NodeId, name: &str, old: Option<&str>);
    fn text_changed(&mut self, doc: &Document, parent: NodeId);
    /// Como [`Host::control_synced`].
    fn control_synced(&mut self, doc: &Document, node: NodeId, state: &ControlState);
    fn cssom_style(&mut self, node: NodeId, text: &str);
    fn style_attr_applied(&mut self, doc: &Document, node: NodeId) -> bool;
    fn csp_added(&mut self, doc: &Document, header: &str);
    /// Se va a pintar la pagina: la vista pone al dia lo que se ve de `doc`.
    fn prepare_paint(&mut self, doc: &Document);
}

/// Lo que los `MediaSource` de un proceso pueden mandar a sus reproductores sin esperar.
#[derive(Clone, Copy, Debug)]
pub struct SendBudget {
    /// Instante de la ultima cuenta, en milisegundos.
    pub at: f64,
    /// Mensajes y bytes que quedan; negativos si se debe.
    pub messages: f64,
    pub bytes: f64,
}

pub trait Host {
    /// Un control que cambio un script (ya avisado con `attribute_changed` de nombre vacio), con
    /// su estado de ahora: llega justo antes de la siguiente consulta, no en cada escritura.
    fn control_synced(&mut self, doc: &Document, node: NodeId, state: &ControlState) {
        let _ = (doc, node, state);
    }
    /// El cupo de envios de los `MediaSource` (`None`: entero) y su hora en milisegundos. Es del
    /// proceso, como el del navegador: lo comparten sus documentos y sus workers, asi que no vale
    /// el reloj de cada uno (`now`). Las pruebas dan el suyo, con un reloj que ellas mueven.
    fn media_budget(&mut self) -> (Arc<Mutex<Option<SendBudget>>>, f64) {
        static BUDGET: LazyLock<Arc<Mutex<Option<SendBudget>>>> = LazyLock::new(Arc::default);
        static START: LazyLock<Instant> = LazyLock::new(Instant::now);
        (BUDGET.clone(), START.elapsed().as_secs_f64() * 1000.0)
    }
    // ---- reloj ----
    /// Milisegundos monotonicos desde el inicio de la navegacion.
    fn now(&mut self) -> f64;

    /// En un worker de modulo: su politica niega una importacion estatica (con `redirected`,
    /// adonde redirige). Lo avisa quien lo creo.
    fn refused_import(&mut self, _url: &str, _redirected: bool) {}

    // ---- consola y dialogos ----
    /// `source` y `line` situan el mensaje (vacio y 0 si no se conocen).
    fn console(&mut self, level: ConsoleLevel, message: &str, source: &str, line: u32) {
        let _ = (level, message, source, line);
    }
    /// `alert`. El integrador puede mostrarlo sin esperar respuesta.
    fn alert(&mut self, message: &str) {
        let _ = message;
    }
    /// `confirm`. Si el integrador no puede esperar la respuesta, devuelve
    /// falso (como un dialogo suprimido).
    fn confirm(&mut self, message: &str) -> bool {
        let _ = message;
        false
    }
    fn prompt(&mut self, message: &str, default: &str) -> Option<String> {
        let _ = (message, default);
        None
    }

    // ---- geometria y desplazamiento ----
    fn viewport(&mut self) -> Viewport {
        Viewport::default()
    }
    /// Pantalla y ventana reales (`screen`, `outerWidth`, `screenX`...). Sin ella, la pagina ve
    /// una pantalla y una ventana del tamano del viewport.
    fn screen_info(&mut self) -> Option<ScreenInfo> {
        None
    }
    /// Rectangulos de borde de las cajas del elemento, relativos al viewport.
    /// Vacio si no tiene caja.
    fn client_rects(&mut self, doc: &Document, node: NodeId) -> Vec<Rect> {
        let _ = (doc, node);
        Vec::new()
    }
    /// Rectangulos de un rango de texto o de nodos (`Range.getClientRects`).
    fn range_rects(&mut self, doc: &Document, start: (NodeId, u32), end: (NodeId, u32)) -> Vec<Rect> {
        let _ = (doc, start, end);
        Vec::new()
    }
    /// Caras de `document.fonts`, en orden: las de `@font-face` de las hojas y, detras, las que
    /// los scripts anadieron.
    fn font_faces(&mut self, doc: &Document) -> Vec<FontFaceEntry> {
        let _ = doc;
        Vec::new()
    }
    /// `new FontFace(...)`, con el texto de la regla `@font-face` equivalente. Devuelve su clave,
    /// o `None` si la regla no vale (la cara queda en `error`).
    fn font_face_create(&mut self, doc: &Document, css: &str) -> Option<usize> {
        let _ = (doc, css);
        None
    }
    /// Estado de la cara `key`: `unloaded`, `loading`, `loaded` o `error`.
    fn font_face_status(&mut self, key: usize) -> &'static str {
        let _ = key;
        "error"
    }
    /// Mete (`added`) o saca de `document.fonts` una cara creada por un script. `false` si no
    /// cambio nada.
    fn font_face_add(&mut self, key: usize, added: bool) -> bool {
        let _ = (key, added);
        false
    }
    /// `FontFace.load()`: empieza a descargar la cara.
    fn font_face_load(&mut self, doc: &Document, key: usize) {
        let _ = (doc, key);
    }
    /// Medidas de desplazamiento. `None` es el elemento de desplazamiento del documento.
    fn scroll_metrics(&mut self, doc: &Document, node: Option<NodeId>) -> ScrollMetrics {
        let _ = (doc, node);
        ScrollMetrics::default()
    }
    fn offset_box(&mut self, doc: &Document, node: NodeId) -> OffsetBox {
        let _ = (doc, node);
        OffsetBox::default()
    }
    /// Desplaza un elemento (o el viewport con `None`) a la posicion dada.
    fn scroll_to(&mut self, doc: &Document, node: Option<NodeId>, x: f64, y: f64, behavior: ScrollBehavior) {
        let _ = (doc, node, x, y, behavior);
    }
    /// `scrollBy`: como [`Host::scroll_to`], pero con direccion (`scroll-snap` pasa a la
    /// siguiente posicion en ese sentido).
    fn scroll_relative(&mut self, doc: &Document, node: Option<NodeId>, x: f64, y: f64, behavior: ScrollBehavior) {
        self.scroll_to(doc, node, x, y, behavior);
    }
    /// `scrollIntoView`: `block` e `inline` son `start`, `center`, `end` o `nearest`.
    fn scroll_into_view(&mut self, doc: &Document, node: NodeId, block: &str, inline: &str, behavior: ScrollBehavior) {
        let _ = (doc, node, block, inline, behavior);
    }
    /// `document.pictureInPictureEnabled`: el documento puede pedir la ventana flotante. Sin
    /// navegador que tenga una, no.
    fn picture_in_picture_allowed(&mut self) -> bool {
        false
    }
    /// El video `node` pide la ventana flotante (`on`) o la devuelve. Se contesta con
    /// `Window::picture_in_picture_notice`.
    fn picture_in_picture(&mut self, doc: &Document, node: NodeId, on: bool) {
        let _ = (doc, node, on);
    }
    /// El video en la ventana flotante es ahora `target` (`:picture-in-picture`).
    fn picture_in_picture_element(&mut self, doc: &Document, target: Option<NodeId>) {
        let _ = (doc, target);
    }
    /// `document.fullscreenEnabled`: el documento puede pedir la pantalla completa. Sin
    /// navegador que tenga una ventana, no.
    fn fullscreen_allowed(&mut self) -> bool {
        false
    }
    /// La pagina pide la pantalla completa (`on`) o la deja. `id` distinto de cero espera
    /// respuesta con `Window::fullscreen_reply(id, ..)`; cero solo avisa de que la deja.
    fn fullscreen(&mut self, id: u32, on: bool) {
        let _ = (id, on);
    }
    /// Los elementos a pantalla completa son ahora estos, en orden de entrada.
    fn fullscreen_stack(&mut self, doc: &Document, stack: &[NodeId]) {
        let _ = (doc, stack);
    }
    /// El documento saco de la pantalla completa el elemento del marco `frame`.
    fn frame_fullscreen_exit(&mut self, frame: u32) {
        let _ = frame;
    }
    /// El elemento del marco `frame`, con un documento del mismo agente, salio del documento: ese
    /// documento ya no hace nada y, si el elemento vuelve, el marco se carga de nuevo.
    fn frame_removed(&mut self, frame: u32) {
        let _ = frame;
    }
    /// La pagina pide bloquear el puntero (`on`; `unadjusted`: sin la aceleracion del sistema) o
    /// soltarlo. La respuesta llega con `Window::pointer_lock_reply(id, ..)`.
    fn pointer_lock(&mut self, id: u32, on: bool, unadjusted: bool) {
        let _ = (id, on, unadjusted);
    }
    /// El elemento que tiene el puntero bloqueado es ahora `target`: el raton va a el.
    fn pointer_locked(&mut self, doc: &Document, target: Option<NodeId>) {
        let _ = (doc, target);
    }
    fn element_from_point(&mut self, doc: &Document, x: f64, y: f64) -> Option<NodeId> {
        let _ = (doc, x, y);
        None
    }
    /// Los elementos con una caja bajo un punto del viewport, el de encima primero.
    fn elements_from_point(&mut self, doc: &Document, x: f64, y: f64) -> Vec<NodeId> {
        let _ = (doc, x, y);
        Vec::new()
    }
    /// `Selection.modify`: el foco nuevo al mover una unidad el de la seleccion `[ancla, foco]`.
    fn modify_selection(&mut self, doc: &Document, selection: [(NodeId, u32); 2], extend: bool, forward: bool, unit: Granularity) -> Option<(NodeId, u32)> {
        let _ = (doc, selection, extend, forward, unit);
        None
    }
    /// Donde caeria el cursor de texto al pulsar en un punto del viewport: nodo y desplazamiento
    /// en unidades UTF-16. En un campo de texto, el propio campo, el desplazamiento en su valor y
    /// el rectangulo del cursor.
    fn caret_from_point(&mut self, doc: &Document, x: f64, y: f64) -> Option<(NodeId, u32, Option<Rect>)> {
        let _ = (doc, x, y);
        None
    }
    fn box_sizes(&mut self, doc: &Document, node: NodeId) -> Option<BoxSizes> {
        let _ = (doc, node);
        None
    }
    /// Geometria de un elemento de SVG (`getBBox`, `getTotalLength`); con `at`, tambien el punto
    /// a esa distancia del trazado. `None` si no hay.
    fn svg_geometry(&mut self, doc: &Document, node: NodeId, at: Option<f64>) -> Option<SvgGeometry> {
        let _ = (doc, node, at);
        None
    }
    /// Caracteres de un `<text>` o `<tspan>` ya colocados; vacio si no se dibuja.
    fn svg_text(&mut self, doc: &Document, node: NodeId) -> Vec<SvgChar> {
        let _ = (doc, node);
        Vec::new()
    }
    /// `getCTM()` y `getScreenCTM()`. `None` si no se dibuja.
    fn svg_ctm(&mut self, doc: &Document, node: NodeId) -> Option<(Matrix2d, Matrix2d)> {
        let _ = (doc, node);
        None
    }
    /// Ancho y alto del viewport de SVG de `node` y su tamano de letra, para las longitudes
    /// relativas.
    fn svg_viewport(&mut self, doc: &Document, node: NodeId) -> (f64, f64, f64) {
        let _ = (doc, node);
        (0.0, 0.0, 16.0)
    }
    /// `root` es `None` para el viewport. `margin` es el `rootMargin` y `scroll` el `scrollMargin`
    /// (lo que crece cada contenedor con desplazamiento por debajo de la raiz), con sus
    /// porcentajes aun sin resolver.
    fn intersection(&mut self, doc: &Document, target: NodeId, root: Option<NodeId>, margin: RootMargin, scroll: RootMargin) -> Option<Intersection> {
        let _ = (doc, target, root, margin, scroll);
        None
    }
    /// Estado de la imagen de un `<img>`, este o no en el documento.
    fn image_state(&mut self, doc: &Document, node: NodeId) -> ImageState {
        let _ = (doc, node);
        ImageState::default()
    }
    /// Un `<img>` puede tener otra imagen: cambio un atributo de los que la eligen
    /// (`forced`, que la vuelve a cargar aunque salga la misma) o aparecio ya con ellos en un
    /// arbol separado. El integrador avisa con [`crate::Window::element_loaded`] al terminar,
    /// o con [`crate::Window::image_idle`] si no hay nada que cargar.
    fn image_changed(&mut self, doc: &Document, node: NodeId, forced: bool) {
        let _ = (doc, node, forced);
    }

    // ---- medios ----
    /// Estado de un `<audio>` o `<video>`. `None` si no se reproducen medios.
    fn media_state(&mut self, doc: &Document, node: NodeId) -> Option<MediaState> {
        let _ = (doc, node);
        None
    }
    fn media_ranges(&mut self, doc: &Document, node: NodeId, kind: MediaRanges) -> Vec<(f64, f64)> {
        let _ = (doc, node, kind);
        Vec::new()
    }
    /// Ejecuta una orden. `false` si el valor no se admite.
    fn media_action(&mut self, doc: &Document, node: NodeId, action: MediaAction) -> bool {
        let _ = (doc, node, action);
        true
    }
    /// Las pistas de texto de `node` cambiaron: el integrador vuelve a repasarlas
    /// (`Window::update_text_tracks`).
    fn text_tracks_changed(&mut self, doc: &Document, node: NodeId) {
        let _ = (doc, node);
    }
    /// Hay un `requestVideoFrameCallback` esperando el siguiente fotograma de `node`.
    fn video_frame_requested(&mut self, doc: &Document, node: NodeId) {
        let _ = (doc, node);
    }
    /// Datos o cambios del `MediaSource` adjunto a `node`.
    fn media_source(&mut self, doc: &Document, node: NodeId, request: MseRequest) {
        let _ = (doc, node, request);
    }
    /// `canPlayType`: `""`, `"maybe"` o `"probably"`.
    fn can_play_type(&mut self, mime: &str) -> &'static str {
        let _ = mime;
        ""
    }
    /// `MediaSource.isTypeSupported` de un tipo WebM: Opus, y VP9 que decodifica el proceso de
    /// GPU (`rsm_media::mime::Formats::mse_webm`).
    fn mse_webm(&mut self, mime: &str) -> bool {
        let _ = mime;
        false
    }

    // ---- Web Audio ----
    /// Abre una salida para un `AudioContext`: muestras entrelazadas de `channels` canales a
    /// `sample_rate`. `None` si no hay donde sonar; el contexto sigue entonces con su propio reloj
    /// y lo que genera se descarta (como Chrome sin dispositivo).
    fn audio_open(&mut self, sample_rate: f32, channels: u32) -> Option<u32> {
        let _ = (sample_rate, channels);
        None
    }
    /// Muestras entrelazadas para la salida `id`. Devuelve las tramas que acepto (las demas no
    /// caben: el contexto va demasiado por delante).
    fn audio_write(&mut self, id: u32, samples: &[f32]) -> usize {
        let _ = id;
        samples.len()
    }
    /// Segundos que ya ha sonado la salida `id` desde lo primero que acepto (el reloj del
    /// dispositivo). `None` mientras no tenga dispositivo: el contexto sigue con el del `Host`.
    fn audio_position(&mut self, id: u32) -> Option<f64> {
        let _ = id;
        None
    }
    /// Pausa (`suspend()`) o reanuda la salida: en pausa no consume ni suena.
    fn audio_pause(&mut self, id: u32, paused: bool) {
        let _ = (id, paused);
    }
    /// Cierra la salida (`close()` o el documento se va).
    fn audio_close(&mut self, id: u32) {
        let _ = id;
    }
    /// Con `Some`, los `AudioContext` en marcha se calculan en el hilo de audio del proceso, que no
    /// para mientras los scripts estan ocupados; la funcion la ejecuta ese hilo al nacer (su
    /// prioridad). Con `None` (lo de por defecto: pruebas con reloj propio) se calculan en el hilo
    /// de los scripts a golpe de temporizador, con `audio_write` y `audio_position`.
    fn audio_thread(&mut self) -> Option<fn()> {
        None
    }
    /// La salida `id` para el hilo de audio (con `audio_thread`).
    fn audio_stream(&mut self, id: u32) -> Option<Box<dyn AudioStream>> {
        let _ = id;
        None
    }

    // ---- estilos ----
    /// `CSS.registerProperty`. `false` si la propiedad ya estaba registrada asi.
    fn register_property(&mut self, registration: rsm_css::Registration) -> bool {
        let _ = registration;
        false
    }
    /// Estilo computado (resolviendo `restyle` si hace falta). `pseudo` es
    /// `before`, `after`, `marker`... `None` para lo que no tiene caja.
    fn computed_style(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>) -> Option<Rc<rsm_css::ComputedStyle>> {
        let _ = (doc, node, pseudo);
        None
    }
    /// El estilo que ve `getComputedStyle`: tambien el de lo que no tiene caja.
    fn resolved_style(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>) -> Option<Rc<rsm_css::ComputedStyle>> {
        self.computed_style(doc, node, pseudo)
    }
    /// Valor usado que solo conoce el layout (`width`, `margin-top`...). `None`
    /// deja el valor computado.
    fn used_value(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>, property: &str) -> Option<String> {
        let _ = (doc, node, pseudo, property);
        None
    }
    /// Evalua una consulta de medios con el dispositivo actual.
    fn media_matches(&mut self, query: &str) -> bool {
        let _ = query;
        false
    }
    /// Hojas de estilo del documento, en orden (para `document.styleSheets`).
    fn style_sheets(&mut self, doc: &Document) -> Vec<SheetInfo> {
        let _ = doc;
        Vec::new()
    }
    fn style_sheet(&mut self, id: u64) -> Option<Rc<rsm_css::StyleSheet>> {
        let _ = id;
        None
    }
    /// Modifica una hoja (CSSOM). Devuelve falso si ya no existe.
    fn modify_style_sheet(&mut self, id: u64, f: &mut dyn FnMut(&mut rsm_css::StyleSheet)) -> bool {
        let _ = (id, f);
        false
    }

    // ---- red ----
    /// Empieza una peticion. La respuesta llega con [`crate::Window::fetch_response`],
    /// [`crate::Window::fetch_data`] y [`crate::Window::fetch_finished`].
    fn fetch(&mut self, request: FetchRequest) -> Option<RequestId> {
        let _ = request;
        None
    }
    /// Como [`Host::fetch`], de parte del worker `worker` de la pagina: el navegador la juzga
    /// con la CSP de la respuesta del script principal de ese worker, si la conoce.
    fn fetch_from_worker(&mut self, request: FetchRequest, worker: u32) -> Option<RequestId> {
        let _ = worker;
        self.fetch(request)
    }
    /// La pagina consumio `bytes` del cuerpo de una peticion [`FetchRequest::paced`];
    /// `usize::MAX`: lo quiere entero, sin esperar mas avisos.
    fn net_read(&mut self, id: RequestId, bytes: usize) {
        let _ = (id, bytes);
    }
    fn abort_fetch(&mut self, id: RequestId) {
        let _ = id;
    }
    /// Abre una conexion WebSocket. Sus novedades llegan con [`crate::Window::ws_notice`].
    /// `None` si no hay red: la pagina ve el fallo de la conexion.
    fn ws_open(&mut self, request: WsOpen) -> Option<WsId> {
        let _ = request;
        None
    }
    fn ws_send(&mut self, id: WsId, data: WsData) {
        let _ = (id, data);
    }
    /// Empieza el cierre ordenado.
    fn ws_close(&mut self, id: WsId, code: Option<u16>, reason: &str) {
        let _ = (id, code, reason);
    }
    /// Corta la conexion sin cerrar el protocolo (y deja de contar nada de ella).
    fn ws_abort(&mut self, id: WsId) {
        let _ = id;
    }

    // ---- navegacion e historial ----
    fn navigate(&mut self, request: NavigationRequest) {
        let _ = request;
    }
    /// Una navegacion pedida desde el documento en blanco de un marco. Sale como de este
    /// documento, con su origen, resuelta desde el sitio de quien la pide.
    fn navigate_blank(&mut self, navigation: BlankNavigation) {
        let _ = navigation;
    }
    /// `scrollIntoView` de `node`, en el documento en blanco al final de `chain` (ver
    /// [`Host::open_frame_view`]).
    fn reveal_blank(&mut self, chain: &[FrameStep], node: NodeId, block: &str) {
        let _ = (chain, node, block);
    }
    /// Se va a enviar el formulario `form` (antes de su `navigate`): el integrador puede
    /// ofrecer guardar la contrasena.
    fn form_submitted(&mut self, form: NodeId) {
        let _ = form;
    }
    /// `postMessage` a otra ventana, ya serializado. `target_origin` es `*` o un origen. El
    /// origen del remitente lo pone el navegador.
    ///
    /// `ports` son los puertos que lleva: (identificador, el de su otro extremo).
    fn post_message(&mut self, target: WindowRef, target_origin: &str, data: Vec<u8>, ports: Vec<(u64, u64)>) {
        let _ = (target, target_origin, data, ports);
    }
    /// Abrir, cerrar o enfocar una ventana.
    fn window_op(&mut self, op: WindowOp) {
        let _ = op;
    }

    // ---- archivos elegidos (ver [`crate::files`]) ----
    /// Abre el selector de archivos, con la pulsacion del usuario. Contesta
    /// [`crate::Window::files_chosen`] con el numero devuelto; `None`: no hay selector.
    fn file_choose(&mut self, multiple: bool, directory: bool, accept: &str) -> Option<u32> {
        let _ = (multiple, directory, accept);
        None
    }
    /// Pide `len` bytes (hasta 1 MiB) desde `offset` del archivo `file`. Contesta
    /// [`crate::Window::file_data`] con el numero devuelto; `None`: aqui no se lee sin esperar.
    fn file_read(&mut self, file: u64, offset: u64, len: u32) -> Option<u32> {
        let _ = (file, offset, len);
        None
    }
    /// Lo mismo, esperando: para lo que no puede seguir sin los bytes (`FileReaderSync`, lo que se
    /// guarda o se manda a otro proceso).
    fn file_read_now(&mut self, file: u64, offset: u64, len: u32) -> Option<Vec<u8>> {
        let _ = (file, offset, len);
        None
    }
    /// Mensaje para el puerto `port`, que esta en otra ventana.
    fn port_message(&mut self, port: u64, data: Vec<u8>, ports: Vec<(u64, u64)>) {
        let _ = (port, data, ports);
    }
    /// El puerto `port`, que esta en otra ventana, ya no tiene a nadie al otro lado.
    fn port_close(&mut self, port: u64) {
        let _ = port;
    }
    /// Conecta un `SharedWorker`. Falso: el integrador no los tiene. Si no puede conectarlo
    /// despues, lo dice con `Window::shared_worker_error`.
    fn shared_worker(&mut self, request: SharedWorkerRequest) -> bool {
        let _ = request;
        false
    }
    /// En la pagina oculta de un `SharedWorker`: su hilo termino (`close()`) o su script no se
    /// pudo cargar (`failed`).
    fn shared_worker_closed(&mut self, failed: bool) {
        let _ = failed;
    }
    /// Navega otra ventana (`otra.location = url`).
    fn navigate_window(&mut self, target: WindowRef, url: &str, replace: bool, user_gesture: bool) {
        let _ = (target, url, replace, user_gesture);
    }
    fn reload(&mut self) {}

    /// Navegacion en el mismo documento (`pushState`, `replaceState`, cambio
    /// de `location.hash`, `intercept()`) ya validada.
    fn history_update(&mut self, update: HistoryUpdate) {
        let _ = update;
    }
    /// Lo que la Navigation API pide al historial de la pestaña.
    fn history_command(&mut self, command: HistoryCommand) {
        let _ = command;
    }
    /// El historial al cargar el documento (sin entradas si el integrador no lo lleva).
    fn history_list(&mut self) -> HistoryList {
        HistoryList { length: self.history_length(), ..Default::default() }
    }
    /// `history.go(delta)`; el integrador avisa luego con `popstate`.
    fn history_go(&mut self, delta: i32) {
        let _ = delta;
    }
    fn history_length(&mut self) -> u32 {
        1
    }

    // ---- almacenamiento y cookies ----
    fn storage_get(&mut self, kind: StorageKind, key: &str) -> Result<Option<String>, StorageError> {
        let _ = (kind, key);
        Err(StorageError::Denied)
    }
    fn storage_set(&mut self, kind: StorageKind, key: &str, value: &str) -> Result<(), StorageError> {
        let _ = (kind, key, value);
        Err(StorageError::Denied)
    }
    fn storage_remove(&mut self, kind: StorageKind, key: &str) -> Result<(), StorageError> {
        let _ = (kind, key);
        Err(StorageError::Denied)
    }
    fn storage_clear(&mut self, kind: StorageKind) -> Result<(), StorageError> {
        let _ = kind;
        Err(StorageError::Denied)
    }
    /// Claves en orden estable.
    fn storage_keys(&mut self, kind: StorageKind) -> Result<Vec<String>, StorageError> {
        let _ = kind;
        Err(StorageError::Denied)
    }
    /// Mensajes de IndexedDB para el proceso navegador (corriente de `rsm_idb::tlv`). `ctx` es
    /// 0 para la ventana y el numero del worker para los suyos. Las respuestas llegan con
    /// [`crate::Window::idb_message`]. Sin integrador que las atienda, las peticiones no
    /// terminan nunca.
    fn idb_send(&mut self, ctx: u32, data: Vec<u8>) {
        let _ = (ctx, data);
    }
    /// Mensajes de Cache Storage para el proceso navegador (corriente de `rsm_idb::tlv` con las
    /// llamadas de `rsm-cache-wire`), como [`Host::idb_send`]. Las respuestas llegan con
    /// [`crate::Window::cache_message`].
    fn cache_send(&mut self, ctx: u32, data: Vec<u8>) {
        let _ = (ctx, data);
    }
    /// Mensajes de los service workers para el navegador (corriente de `rsm_idb::tlv` con los
    /// codigos de `rsm_sw::op`), como [`Host::idb_send`]. Las respuestas llegan con
    /// `Window::sw_message`.
    fn sw_send(&mut self, ctx: u32, data: Vec<u8>) {
        let _ = (ctx, data);
    }
    /// El integrador ofrece service workers a este documento: existe `navigator.serviceWorker`.
    fn service_workers(&mut self) -> bool {
        false
    }
    /// `BroadcastChannel` y Web Locks: orden para el navegador. `ctx` como en
    /// [`Host::idb_send`]; las novedades llegan con [`crate::Window::coord_event`].
    fn coord_send(&mut self, ctx: u32, op: CoordOp) {
        let _ = (ctx, op);
    }
    /// El integrador ofrece claves de acceso (WebAuthn) a este documento: sin ellas,
    /// `navigator.credentials` y `PublicKeyCredential` no existen.
    fn passkeys(&mut self) -> bool {
        false
    }
    /// Una peticion de claves de acceso; contesta con `Window::credentials_event`.
    fn credentials_send(&mut self, op: crate::credentials::CredentialsOp) {
        let _ = op;
    }
    /// El integrador da acceso a los dispositivos del equipo a este documento: sin el,
    /// `navigator.geolocation` y sus interfaces no existen.
    fn devices(&mut self) -> bool {
        false
    }
    /// Si la politica de permisos del documento le deja usar `what`.
    fn device_allowed(&mut self, what: crate::devices::Policy) -> bool {
        let _ = what;
        false
    }
    /// Lo que el documento pide a un dispositivo; contesta con `Window::device_event`.
    fn device_send(&mut self, op: crate::devices::DeviceOp) {
        let _ = op;
    }
    /// `document.cookie` (solo cookies no `HttpOnly`, decididas por el navegador).
    fn cookie_get(&mut self) -> String {
        String::new()
    }
    /// `document.hasStorageAccess()` en un marco: puede usar sus cookies sin particionar.
    fn has_storage_access(&mut self) -> bool {
        true
    }
    /// `document.requestStorageAccess()` en un marco. `Some` si la respuesta ya se sabe; si
    /// no, llega despues con `Window::storage_access_reply(id, ..)`.
    fn request_storage_access(&mut self, id: u32) -> Option<bool> {
        let _ = id;
        Some(self.has_storage_access())
    }
    /// Lo que el usuario ya decidio sobre `what` para el origen del documento, sin preguntar nada
    /// (`Notification.permission`, `permissions.query`); `None`, nada.
    fn permission_state(&mut self, what: Permission) -> Option<bool> {
        let _ = what;
        None
    }
    /// Si la politica de permisos del documento concede `what`; `None` si el integrador no lo sabe
    /// (un marco se trata entonces como uno de otro origen sin `allow`).
    fn permission_allowed(&mut self, what: Permission) -> Option<bool> {
        let _ = what;
        None
    }
    /// El integrador ofrece camara y microfono a este documento: sin ello,
    /// `navigator.mediaDevices` no existe.
    fn capture(&mut self) -> bool {
        false
    }
    /// El integrador puede abrirlos: con ello existe `getUserMedia`.
    fn capture_streams(&mut self) -> bool {
        false
    }
    /// Lo que pide `navigator.mediaDevices`; contesta con `Window::capture_event`.
    fn capture_send(&mut self, op: crate::capture::CaptureOp) {
        let _ = op;
    }
    /// Un permiso que pide la pagina (`Notification.requestPermission()`...). `Some` si la respuesta
    /// ya se sabe; si no, llega despues con `Window::permission_reply(id, ..)`. Sin navegador que
    /// pregunte, denegado.
    fn request_permission(&mut self, what: Permission, id: u32) -> Option<bool> {
        let _ = (what, id);
        Some(false)
    }
    fn cookie_set(&mut self, cookie: &str) {
        let _ = cookie;
    }

    // ---- portapapeles ----
    /// La politica de permisos concede `clipboard-write` (`write`) o `clipboard-read` al documento.
    fn clipboard_allowed(&mut self, write: bool) -> bool {
        let _ = write;
        true
    }
    /// Escribe en el portapapeles. Con `request` distinto de 0 (`navigator.clipboard`) la respuesta
    /// llega con `Window::clipboard_reply`; con 0 (`execCommand`, evento `copy`) no hay respuesta.
    /// `false`: la imagen no es un PNG valido o el contenido no cabe.
    fn clipboard_write(&mut self, request: u32, data: ClipboardData) -> bool {
        let _ = (request, data);
        false
    }
    /// Lee el portapapeles (con la imagen solo si `image`): la respuesta, con el permiso del
    /// usuario, llega con `Window::clipboard_reply(request, ..)`. `false`: no hay quien conteste.
    fn clipboard_read(&mut self, request: u32, image: bool) -> bool {
        let _ = (request, image);
        false
    }

    // ---- pagina ----
    /// El titulo del documento cambio.
    fn title_changed(&mut self, title: &str) {
        let _ = title;
    }
    /// Hay callbacks de `requestAnimationFrame` pendientes: pedir un fotograma.
    fn request_animation_frame(&mut self) {}
    /// Las transiciones y animaciones de CSS de `target` (con `subtree`, tambien las de sus
    /// pseudoelementos y descendientes), o de todo el documento, en su orden de composicion.
    fn css_animations(&mut self, doc: &Document, target: Option<NodeId>, subtree: bool) -> Vec<CssAnimation> {
        let _ = (doc, target, subtree);
        Vec::new()
    }
    /// Como esta ahora la transicion o animacion `id`; `None` si ya no existe.
    fn css_animation(&mut self, doc: &Document, id: u64) -> Option<CssAnimation> {
        let _ = (doc, id);
        None
    }
    fn css_keyframes(&mut self, doc: &Document, id: u64) -> Vec<CssKeyframe> {
        let _ = (doc, id);
        Vec::new()
    }
    /// Devuelve la revision en que queda, o `None` si ya no existe.
    fn css_control(&mut self, doc: &Document, id: u64, control: CssControl) -> Option<u32> {
        let _ = (doc, id, control);
        None
    }
    /// Crea, cambia (`Some`) o retira (`None`) la animacion `id` de `Element.animate()` en
    /// `node`. Sin integrador, las animaciones no se ven pero su reloj avanza igual.
    fn script_animation(&mut self, doc: &Document, node: NodeId, id: u64, animation: Option<&ScriptAnimation>) {
        let _ = (doc, node, id, animation);
    }

    // ---- foco ----
    /// El foco del documento cambio por un script.
    fn focus_changed(&mut self, doc: &Document, node: Option<NodeId>) {
        let _ = (doc, node);
    }
    /// Un script llamo a `focus()` en el elemento `node`, o en su ventana (`None`): quien integra
    /// decide si el teclado de la pestana cambia de documento.
    fn focus_wanted(&mut self, node: Option<NodeId>) {
        let _ = node;
    }
    /// `document.hasFocus()`.
    fn has_focus(&mut self) -> bool {
        true
    }
    /// Estado de interaccion que solo conoce el integrador (`HOVER`, `ACTIVE`,
    /// `TARGET`...). El foco y el estado de los formularios los pone este crate.
    fn interaction_state(&self, node: NodeId) -> rsm_css::StateFlags {
        let _ = node;
        rsm_css::StateFlags::NONE
    }

    // ---- criptografia (por CNG en el integrador) ----
    fn random_bytes(&mut self, out: &mut [u8]);
    fn digest(&mut self, algorithm: DigestAlgorithm, data: &[u8]) -> Option<Vec<u8>> {
        let _ = (algorithm, data);
        None
    }

    /// Servicios que pueden usarse desde otros hilos (workers). Sin ellos no hay workers:
    /// `new Worker` lanza `NotSupportedError`.
    fn thread_services(&mut self) -> Option<Arc<dyn ThreadServices>> {
        None
    }

    // ---- canvas ----
    /// Lienzo nuevo para un contexto 2D. Sin el, `getContext('2d')` da un contexto sin pixeles.
    fn canvas_backend(&mut self) -> Option<Box<dyn crate::CanvasBackend>> {
        None
    }
    /// Contexto WebGL nuevo (en el proceso de GPU). Sin el, `getContext('webgl')` da null.
    fn webgl_backend(&mut self) -> Option<Box<dyn crate::WebGlBackend>> {
        None
    }
    /// Reproductor de la pagina y tamano natural de un `<video>`, para copiar su fotograma a una
    /// textura WebGL sin pasar por el renderer. `None` si no es un video con reproductor o si
    /// su respuesta no permite leer los pixeles desde la pagina (otro origen sin CORS).
    fn video_player(&mut self, doc: &Document, node: NodeId) -> Option<(u32, u32, u32)> {
        let _ = (doc, node);
        None
    }
    /// `getContext('webgl2')` da un contexto (si no, null y sin sus interfaces). Oculto por
    /// defecto mientras WebGL 2 no este completo.
    fn webgl2_enabled(&mut self) -> bool {
        false
    }
    /// Imagen actual de un `<img>` (o fotograma de un `<video>`) a su tamano natural, para
    /// dibujarla. `None` si aun no esta decodificada.
    fn image_bitmap(&mut self, doc: &Document, node: NodeId) -> Option<crate::ImageSource> {
        let _ = (doc, node);
        None
    }
    /// Un `<video>` con fotograma actual (`readyState` de 2 en adelante) que no es del mismo
    /// origen. Lo usa un lienzo cuando [`Host::image_bitmap`] no tiene sus pixeles a mano (en la
    /// GPU sin respuesta, o al cambiar de decodificador): no dibuja nada, pero queda contaminado.
    fn video_tainted(&mut self, doc: &Document, node: NodeId) -> bool {
        let _ = (doc, node);
        false
    }
    /// Nuevo contenido de un `<canvas>` (`None`: sin pixeles).
    fn canvas_frame(&mut self, doc: &Document, node: NodeId, frame: Option<crate::Bitmap>) {
        let _ = (doc, node, frame);
    }
    /// El anfitrion compone por su cuenta la imagen presentada de los contextos WebGL opacos
    /// ([`crate::WebGlBackend::layer`]): basta presentarla ([`crate::WebGlBackend::snapshot`]),
    /// sin leerla, y anunciar el `<canvas>` con [`Host::canvas_layer`].
    fn gl_layers(&mut self) -> bool {
        false
    }
    /// El `<canvas>` muestra la capa `layer` del anfitrion (`None`: deja de mostrarla; su
    /// contenido vuelve a llegar por [`Host::canvas_frame`]). Si el anfitrion no puede ponerla
    /// (dentro de un giro, una capa con opacidad...), lo dice con `Window::gl_layers_changed`.
    fn canvas_layer(&mut self, doc: &Document, node: NodeId, layer: Option<crate::gl_backend::CanvasLayer>) {
        let _ = (doc, node, layer);
    }
    /// Decodifica una imagen (`createImageBitmap(blob)`).
    fn decode_image(&mut self, bytes: &[u8]) -> Option<crate::Bitmap> {
        let _ = bytes;
        None
    }

    // ---- avisos de mutacion (para `StyleEngine` y el layout) ----
    /// Un nodo (con su subarbol) entro en el arbol.
    fn node_inserted(&mut self, doc: &Document, node: NodeId) {
        let _ = (doc, node);
    }
    /// Un nodo salio de `parent`, donde estaba entre `prev` y `next`.
    fn node_removed(&mut self, doc: &Document, parent: NodeId, node: NodeId, prev: Option<NodeId>, next: Option<NodeId>) {
        let _ = (doc, parent, node, prev, next);
    }
    /// Cambio un atributo; `old` es el valor anterior.
    fn attribute_changed(&mut self, doc: &Document, node: NodeId, name: &str, old: Option<&str>) {
        let _ = (doc, node, name, old);
    }
    /// El atributo `style` de `node` va a pasar a ser `text` por el CSSOM (`el.style`): la CSP no
    /// lo rige (a un `setAttribute`, si).
    fn cssom_style(&mut self, node: NodeId, text: &str) {
        let _ = (node, text);
    }
    /// El atributo `style` actual de `node` se aplica (no lo nego la CSP): si no, el CSSOM
    /// empieza sin sus declaraciones, como en Chrome (no las blanquea al escribir otra).
    fn style_attr_applied(&mut self, doc: &Document, node: NodeId) -> bool {
        let _ = (doc, node);
        true
    }
    /// Cambio el texto de un nodo de caracteres hijo de `parent`.
    fn text_changed(&mut self, doc: &Document, parent: NodeId) {
        let _ = (doc, parent);
    }
    /// Un elemento conectado que carga recursos (`img`, `link`, `style`, `iframe`...)
    /// cambio de forma relevante (insertado, `src` o `href` nuevo).
    fn resource_element_changed(&mut self, doc: &Document, node: NodeId) {
        let _ = (doc, node);
    }
    /// Un `<meta>` puesto por un script anadio la `Content-Security-Policy` `header` al
    /// documento: el integrador la aplica a lo que pida y pinte desde ahora.
    fn csp_added(&mut self, doc: &Document, header: &str) {
        let _ = (doc, header);
    }
    // ---- las vistas de los documentos en blanco de los marcos ----
    /// Hace, si no la hay, la vista del documento en blanco `inner` que muestra `step.element`,
    /// un marco de `outer`, y le da el tamano que tiene ahora. `chain` son los marcos en blanco
    /// desde este documento hasta `outer` (vacia: `outer` es este) y `policies`, las de `inner`.
    /// `false` si el elemento no tiene caja o aqui no hay vistas; con `paint` (es para
    /// pintarlo) tambien si no se ve.
    fn open_frame_view(
        &mut self,
        chain: &[FrameStep],
        outer: &Document,
        step: FrameStep,
        inner: &Document,
        policies: &[crate::csp::Policy],
        paint: bool,
    ) -> bool {
        let _ = (chain, outer, step, inner, policies, paint);
        false
    }
    /// Esta ventana, un documento en blanco, con el documento `doc`: se va a pintar la pagina.
    fn prepare_frame_paint(&mut self, doc: &Document) {
        let _ = doc;
    }
    /// Cambio algo en un documento en blanco de un marco (o en uno de dentro): puede haber que
    /// pintarlo.
    fn frame_content_changed(&mut self) {}
    /// En un documento en blanco: su numero ([`FrameStep::document`]). Con `open`, su arbol, le
    /// hace antes la vista si no la tiene: la entrada la necesita aunque no dibuje nada. `None` si
    /// no es un documento en blanco o no la puede tener.
    fn input_frame(&mut self, open: Option<&Document>) -> Option<u32> {
        let _ = open;
        None
    }
    /// Llama a `f` con la vista del documento en blanco al final de `chain`, si la hay.
    fn frame_view(&mut self, chain: &[FrameStep], f: &mut dyn FnMut(&mut dyn FrameView)) {
        let _ = (chain, f);
    }
    /// El documento en blanco de `step` (marco del documento al final de `chain`) ya no esta: su
    /// vista se suelta.
    fn close_frame_view(&mut self, chain: &[FrameStep], step: FrameStep) {
        let _ = (chain, step);
    }
    /// Esta ventana, un documento en blanco, se retira.
    fn retire_frame(&mut self) {}
    /// El documento en blanco de un marco (o de uno de dentro) tiene recursos por pedir: el
    /// integrador los recoge con `Window::blank_loads`.
    fn blank_changed(&mut self) {}
    /// La seleccion cambio.
    fn selection_changed(&mut self, doc: &Document) {
        let _ = doc;
    }
}

/// Hoja de estilo que muestra `document.styleSheets`.
#[derive(Clone, Debug)]
pub struct SheetInfo {
    /// Identificador estable que entiende [`Host::style_sheet`].
    pub id: u64,
    /// `<style>` o `<link>` propietario.
    pub owner: Option<NodeId>,
    pub href: Option<String>,
    pub title: Option<String>,
    pub media: String,
    pub disabled: bool,
}

/// Lo que un worker necesita del integrador desde su propio hilo.
pub trait ThreadServices: Send + Sync {
    /// Aleatoriedad del sistema (CNG), como [`Host::random_bytes`].
    fn random_bytes(&self, out: &mut [u8]);
    fn digest(&self, algorithm: DigestAlgorithm, data: &[u8]) -> Option<Vec<u8>> {
        let _ = (algorithm, data);
        None
    }
    /// Un worker dejo algo para la pagina: el integrador debe volver a consultar
    /// [`crate::Window::next_wakeup`] (y ejecutar sus tareas) cuanto antes.
    fn wake(&self);
    /// `MediaSource.isTypeSupported` para WebM (como [`Host::mse_webm`]).
    fn mse_webm(&self, mime: &str) -> bool {
        let _ = mime;
        false
    }
    /// Lienzo para un `OffscreenCanvas` del worker.
    fn canvas_backend(&self) -> Option<Box<dyn crate::CanvasBackend>> {
        None
    }
    fn decode_image(&self, bytes: &[u8]) -> Option<crate::Bitmap> {
        let _ = bytes;
        None
    }
    /// Contexto WebGL nuevo para un `OffscreenCanvas` del worker.
    fn webgl_backend(&self) -> Option<Box<dyn crate::WebGlBackend>> {
        None
    }
    fn webgl2_enabled(&self) -> bool {
        false
    }
    /// `canPlayType` para los workers (`navigator.mediaCapabilities`, como [`Host::can_play_type`]).
    fn can_play_type(&self, mime: &str) -> &'static str {
        let _ = mime;
        ""
    }
    /// Como [`Host::file_read_now`].
    fn file_read_now(&self, file: u64, offset: u64, len: u32) -> Option<Vec<u8>> {
        let _ = (file, offset, len);
        None
    }
}
