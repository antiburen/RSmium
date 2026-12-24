//! Orquestacion de renderers: un proceso en sandbox por sitio, paginas, superficies
//! compartidas, intermediario de red y vigilancia (caidas, bloqueos, memoria, inundacion).
//!
//! Todo lo que llega de un renderer se valida contra lo que el navegador SABE de el: que
//! paginas aloja, que documento muestra cada una (URL, origen y sitio que fijo el propio
//! navegador al confirmar la navegacion) y que peticiones tiene abiertas. Un mensaje
//! malformado o imposible expulsa al renderer.

mod autofill;
mod clear_on_exit;
mod clipboard;
mod coord;
mod dialogs;
use crate::delivery;
#[cfg(feature = "pruebas")]
pub use crate::delivery::TestDelivery;
pub use crate::embed;
pub use crate::frames::pip::PipVideo;
pub use crate::frames::storage_access;
use crate::frames::{self, ports};
pub use crate::graphics::gpu;
use crate::graphics::{vsync, webgl};
use crate::hang::{self, Silence, Unacked, Verdict};
pub mod fonts;
mod hints;
mod idb;
mod media_panel;
pub use media_panel::{MediaPanelSource, clean_shown};
pub mod isolation;
pub mod passkeys;
/// Plazos de los service workers ([`HostConfig::service_workers`]).
pub use rsm_sw::Timeouts as ServiceWorkerTimeouts;
pub(crate) mod storage_out;
use crate::keepalive;
use crate::network::sockets;
pub use crate::network::{broker, scripts};
pub use crate::playback::{gpu_memory, media, mixer};
pub use crate::service_workers::Asker;
use crate::service_workers::{ServiceWorkers, SwResponse};
use crate::shared_workers::{self, SharedWorkers};

use crate::inbox::{Inbox, Waker};
use crate::storage::LocalStorage;
pub(crate) use broker::DocContext;
use rsm_net::Client;
use rsm_net::permissions_policy::Feature;
use rsm_protocol::{
    BroadcastOp, Bytes, ContextMenuInfo, Cursor, DialogKind, Disposition, DocumentId, InputEvent, LoadState, NetErrorCode, PROTOCOL_VERSION, PageId,
    PermissionKind, Rect, RequestId, StopFindAction, SurfaceLayout, ToBrowser, ToRenderer, limits,
};
use rsm_sys::ipc::{AsyncChannel, IpcError, Limits, SharedAccess, SharedMemory};
use rsm_sys::sandbox::{self, SandboxConfig, SandboxedProcess};
use rsm_url::{Origin, Site, Url};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::os::windows::io::AsHandle;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Configuracion de la orquestacion.
#[derive(Clone, Debug)]
pub struct HostConfig {
    /// Argumentos con los que se relanza el propio ejecutable como renderer.
    pub launch_args: Vec<OsString>,
    /// Variables de entorno adicionales del renderer (pruebas).
    pub launch_env: Vec<(OsString, OsString)>,
    /// Limite duro de memoria comprometida (job object).
    pub memory_limit: usize,
    /// Por encima de esta memoria privada se termina el renderer.
    pub soft_memory_limit: u64,
    /// Cada cuanto se manda un latido a un proceso que solo aloja marcos y a una pestana en
    /// segundo plano (a esta solo para devolverle prioridad si no le llega CPU; de las paginas de
    /// pestana solo se avisa cuando no confirman lo que el usuario les manda).
    pub ping_interval: Duration,
    /// Sin contestar durante este tiempo, se da por colgado: el proceso que solo aloja marcos, el
    /// que se retira y (el doble) el que no saluda.
    pub hang_timeout: Duration,
    /// Entrada del usuario sin confirmar durante este tiempo: se comprueba si la pagina responde.
    pub input_hang_timeout: Duration,
    /// Lo que se le da entonces para contestar antes de avisar de que no responde.
    pub hang_probe_timeout: Duration,
    /// Donde no contestar es la muerte sin preguntar (el proceso que solo aloja marcos, el
    /// saludo), lo que se espera como mucho a uno que no gasta CPU: sin turno o paginando no
    /// gasta, y no esta colgado.
    pub hang_cap: Duration,
    /// Sin respuesta a la orden de congelarse durante este tiempo, la pagina no se congela (y el
    /// navegador la cierra, como cuando el renderer dice que no).
    pub freeze_timeout: Duration,
    /// Mensajes recibidos y aun no procesados por renderer antes de considerarlo inundacion.
    pub max_pending: usize,
    /// Mensajes que un renderer puede enviar de golpe.
    pub message_burst: u32,
    /// Mensajes por segundo que puede sostener. Sin este limite, una inundacion algo mas lenta
    /// que la rafaga tendria ocupado al navegador para siempre.
    pub message_rate: u32,
    /// Peticiones de fuentes por renderer.
    pub max_font_requests: u32,
    /// Escribe la consola de las paginas en stderr.
    pub log_console: bool,
    /// Procesos de medios y salida de audio.
    pub media: media::MediaConfig,
    /// Admite el gestor de contrasenas en `http://` de loopback (solo pruebas).
    pub autofill_loopback_http: bool,
    /// Sin bloqueador de ventanas emergentes: abrir no pide una pulsacion. Para las pruebas
    /// que no pueden pulsar (como `--disable-popup-blocking` en Chrome).
    pub popups_without_gesture: bool,
    /// Cuanto vale como gesto lo que el usuario hizo en la pagina (abrir ventanas, navegar,
    /// pantalla completa...). La aplicacion lo alarga en modo de prueba: cuenta desde que el
    /// navegador entrega la entrada, y en un equipo cargado el renderer puede tardar mas.
    pub user_activation: Duration,
    /// Bytes de cuerpos de peticion que llegan en trozos y se guardan a la vez entre todos los
    /// renderers; un sitio, como mucho la mitad.
    pub upload_budget: u64,
    /// Con otra subida esperando sitio, lo que puede estar sin mandar quien lo tiene.
    pub upload_stall: Duration,
    /// Tope de renderers que ocupan los marcos de una pestana. Pasado, un marco que necesite uno
    /// nuevo se queda en blanco; uno sin su origen va con otro que tampoco lo tenga y, si no hay
    /// ninguno, en uno mas. Las pruebas lo bajan.
    pub frame_processes: usize,
    /// Cuanto, desde que se pide, cuenta la carga de un marco que no se ve para que su proceso no
    /// pase a segundo plano con la pestana a la vista.
    pub frame_load_priority: Duration,
    /// Proceso de GPU (apagado por defecto aqui; la aplicacion lo enciende segun el ajuste).
    pub gpu: gpu::GpuConfig,
    /// Pruebas (caracteristica `pruebas`): cuantos lanzamientos de renderer fallan a proposito,
    /// con un error que el aislamiento no reconoce como pasajero.
    pub launch_failures: u32,
    /// Registro de red de diagnostico (`--registro-red=`, solo en modo de prueba). Sin el, no
    /// se registra nada.
    pub net_log: Option<Arc<crate::netlog::NetLog>>,
    /// Cuanto se sigue ensenando el documento anterior de una pestana mientras el nuevo no pinta:
    /// hasta entonces lo que hace el usuario es para el anterior. Como Chrome
    /// (`kNewContentRenderingDelay`): pasado, se quita de la vista y la entrada va al nuevo.
    pub first_paint_hold: Duration,
    /// Quien crea y usa las claves de acceso. Sin el, las paginas no ven
    /// `navigator.credentials`; la aplicacion pone el del sistema.
    pub passkeys: Option<Arc<dyn rsm_sys::webauthn::Authenticator>>,
    /// Ubicacion, mandos y demas aparatos del equipo.
    pub devices: rsm_devices::Providers,
    /// Service workers, con sus plazos (las pruebas los acortan). Sin ellos (por defecto), las
    /// paginas no ven `navigator.serviceWorker`: aun no interceptan peticiones.
    pub service_workers: Option<rsm_sw::Timeouts>,
}

const IGNORES_WINDOW: &str = "el renderer no respeta el control de flujo de sus mensajes";

/// Intentos de lanzar un renderer (esperas de 100, 200 y 400 ms entre ellos).
const LAUNCH_ATTEMPTS: u32 = 4;

impl Default for HostConfig {
    fn default() -> Self {
        HostConfig {
            launch_args: vec!["--renderer".into()],
            launch_env: Vec::new(),
            memory_limit: 2 << 30,
            soft_memory_limit: 1536 << 20,
            ping_interval: Duration::from_secs(2),
            hang_timeout: Duration::from_secs(8),
            input_hang_timeout: Duration::from_secs(15),
            hang_probe_timeout: Duration::from_secs(1),
            hang_cap: Duration::from_secs(60),
            freeze_timeout: Duration::from_secs(30),
            max_pending: 4096,
            message_burst: 20_000,
            message_rate: 2_000,
            max_font_requests: 512,
            log_console: false,
            media: media::MediaConfig::default(),
            autofill_loopback_http: false,
            popups_without_gesture: false,
            user_activation: USER_ACTIVATION,
            upload_budget: crate::uploads::BUDGET,
            upload_stall: Duration::from_secs(30),
            frame_processes: 24,
            frame_load_priority: Duration::from_secs(30),
            gpu: gpu::GpuConfig::default(),
            launch_failures: 0,
            net_log: None,
            first_paint_hold: Duration::from_secs(4),
            passkeys: None,
            devices: Default::default(),
            service_workers: None,
        }
    }
}

/// Cupo de mensajes de un renderer: se gasta con cada mensaje y se repone a ritmo constante.
struct MessageQuota {
    updated: Instant,
    left: f64,
}

impl MessageQuota {
    fn new(now: Instant, burst: u32) -> Self {
        MessageQuota { updated: now, left: f64::from(burst) }
    }

    /// Gasta un mensaje. `false` si el cupo esta agotado.
    fn take(&mut self, now: Instant, burst: u32, rate: u32) -> bool {
        let elapsed = now.saturating_duration_since(self.updated).as_secs_f64();
        self.updated = now;
        self.left = (self.left + elapsed * f64::from(rate)).min(f64::from(burst)) - 1.0;
        self.left >= 0.0
    }
}

/// Contexto de red y almacenamiento de un perfil (normal o incognito).
#[derive(Clone)]
pub struct NetContext {
    pub client: Client,
    pub storage: Arc<LocalStorage>,
    pub incognito: bool,
}

/// Prefijo del sitio de las claves del visor de PDF. Ningun sitio serializado lleva espacios
/// (`https://a.com`, `opaco:3`), asi que no se confunde con el de una pagina.
const PDF_SITE: &str = "pdf ";

/// Clave de asignacion de procesos: sitio y perfil.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SiteKey {
    pub site: String,
    pub incognito: bool,
    /// Sitio de nivel superior, si el documento es un marco de otro sitio. Un sitio incrustado
    /// no comparte proceso con sus propias pestanas ni con el mismo incrustado en otra parte:
    /// su almacenamiento esta particionado y su memoria tambien debe estarlo.
    pub within: Option<String>,
    /// Documento de un grupo aislado ([`isolation`]): por origen y aparte de los que no lo son.
    pub isolated: bool,
    /// Documento sin su origen (`sandbox` sin `allow-same-origin`, del atributo, de la CSP o de la
    /// pestana): aparte de los que si lo tienen, para que un renderer comprometido por el no pueda
    /// hacerse pasar por ellos. Como los demas, se comparte entre pestanas.
    pub sandboxed: bool,
}

impl SiteKey {
    pub fn for_url(url: &Url, incognito: bool) -> SiteKey {
        let site = Site::from_url(url);
        let s = if site.is_opaque() {
            // Cada documento opaco (data:...) va aparte.
            static N: AtomicUsize = AtomicUsize::new(0);
            format!("opaco:{}", N.fetch_add(1, Ordering::Relaxed))
        } else {
            site.serialize()
        };
        SiteKey { site: s, incognito, within: None, isolated: false, sandboxed: false }
    }

    /// Proceso del visor de PDF: uno por sitio del PDF, sitio de nivel superior y perfil, aparte
    /// de los de paginas. Un PDF de un sitio no comparte proceso con el de otro, aunque los
    /// incruste la misma pagina: un PDF hostil no debe convivir con el extracto del banco.
    pub fn for_pdf(pdf: &Url, top: &Site, incognito: bool) -> SiteKey {
        let k = SiteKey::for_url(pdf, incognito);
        SiteKey { site: format!("{PDF_SITE}{}", k.site), within: Some(top.serialize()), ..k }
    }

    /// Si es la clave de un proceso del visor de PDF.
    pub fn is_pdf(&self) -> bool {
        self.site.starts_with(PDF_SITE)
    }

    /// Un documento de `url` y tipo `content_type` puede cargarse con esta clave. Un PDF va
    /// solo en un proceso del visor, con origen opaco y sin scripts ni cookies, y del visor de
    /// su propio sitio; y ese proceso no recibe otra cosa.
    pub fn fits(&self, url: &Url, content_type: &str) -> bool {
        if !broker::is_pdf_mime(content_type) {
            return !self.is_pdf();
        }
        let Some(own) = self.site.strip_prefix(PDF_SITE) else { return false };
        let site = Site::from_url(url);
        if site.is_opaque() { own.starts_with("opaco:") } else { own == site.serialize() }
    }

    /// Clave del documento de un marco dentro de una pestana de `top`.
    pub fn for_frame(url: &Url, top: &Site, incognito: bool) -> SiteKey {
        let k = SiteKey::for_url(url, incognito);
        let top = top.serialize();
        let within = (k.site != top).then_some(top);
        SiteKey { within, ..k }
    }
}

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

pub(crate) enum HostMsg {
    Renderer {
        host: u32,
        msg: Result<Vec<u8>, String>,
    },
    FetchDone {
        page: PageId,
        request: RequestId,
        /// Numero propio de la peticion (ver [`keepalive::PageFetch::id`]).
        id: u64,
    },
    /// Termino una peticion con `keepalive` (ver [`keepalive`]).
    KeepaliveDone(u64),
    /// Termino la descarga de un script de service worker.
    SwFetched {
        token: u64,
        result: SwResponse,
    },
    /// Quien lee la respuesta de un service worker saco bytes o la dejo.
    SwFeed {
        key: u64,
        feed: rsm_net::Feed,
    },
    /// Novedad de la descarga del documento de un marco.
    Frame {
        frame: rsm_protocol::FrameId,
        nav: u64,
        ev: frames::FrameEv,
    },
    Media(media::HubEvent),
    /// Respuesta de un contexto WebGL del proceso de GPU.
    Gl {
        gid: u32,
        data: Vec<u8>,
    },
    /// El proveedor de claves de acceso termino (ver [`passkeys`]).
    Passkey {
        token: u64,
        result: Result<passkeys::Outcome, rsm_sys::webauthn::Failure>,
    },
    /// La respuesta a las consultas de disponibilidad.
    /// El proveedor de ubicacion dice algo (ver [`location`]).
    Location {
        generation: u64,
        result: Result<rsm_sys::location::Fix, rsm_sys::location::Failure>,
    },
    /// El hilo de los mandos dice lo que hay.
    Pads {
        generation: u64,
        snapshot: rsm_devices::gamepad::Snapshot,
    },
    PasskeyAvailable {
        private: bool,
        available: bool,
    },
}

#[derive(Default)]
struct Counters {
    pending: AtomicUsize,
    flooded: AtomicBool,
}

pub(crate) struct RendererHost {
    key: SiteKey,
    pub(crate) process: Arc<SandboxedProcess>,
    pub(crate) chan: Arc<AsyncChannel>,
    counters: Arc<Counters>,
    hello: bool,
    pub(crate) pages: Vec<PageId>,
    closed_pages: HashSet<PageId>,
    ping: Option<(u32, Instant)>,
    last_ping: Instant,
    /// Cuanto lleva sin contestar lo que se espera de el (el saludo o un Ping).
    silence: Silence,
    seq: u32,
    hung: bool,
    /// Entrada del usuario a una de sus pestanas, aun sin confirmar.
    unacked: Option<Unacked>,
    quota: MessageQuota,
    bulk_quota: MessageQuota,
    /// Mensaje de ventana o puerto que llega en trozos: de que pagina y documento, lo que va y el
    /// sitio de la ventana que ocupa.
    parts: Option<((PageId, DocumentId), Vec<u8>, delivery::Credit)>,
    background: Option<bool>,
    /// Estaba en segundo plano, no respondio a tiempo y se le devolvio la prioridad normal: hasta
    /// que responda (Hello o Pong) no vuelve a segundo plano ni tiene otro plazo.
    boosted: bool,
    /// Veces que se le devolvio la prioridad normal por no responder en segundo plano.
    restores: u32,
    /// Se le puede devolver la prioridad normal si no responde en segundo plano. Deja de poderse si,
    /// ya con ella, tardo en responder o no respondio (estaba ocupado en una tarea larga, no esperando CPU: no
    /// la necesita mas que una pestana visible), y vuelve a poderse al responder a tiempo.
    boost_ok: bool,
    font_requests: u32,
    fetch_threads: broker::ThreadCount,
    /// Bytes de cuerpos enviados a este proceso y aun sin consumir (ver [`broker::Pace`]).
    unread: Arc<AtomicUsize>,
    /// Sin paginas: termina al contestar al `Ping` de `retire_seq`, que va tras el ultimo
    /// `ClosePage` (los mensajes se atienden en orden: ya corrieron sus oyentes de salida y llego
    /// lo que enviaron), o en este momento si no contesta (colgado).
    retiring: Option<Silence>,
    retire_seq: Option<u32>,
    /// Contesto ya al `Ping` de retirada, pero aun faltan datos anunciados.
    drained: bool,
    /// El mensaje siguiente es un anuncio (`ToBrowser::BodyLater`).
    announcing: bool,
    /// Envios anunciados cuyos datos aun no llegaron, en orden: quien (pagina y documento) y a
    /// donde van.
    routes: VecDeque<((PageId, DocumentId), frames::Route)>,
    /// Respuestas de IndexedDB y Cache Storage que esperan sitio en su canal.
    pub(crate) storage: storage_out::StorageOut,
    /// Documentos, respuestas y mensajes en orden que esperan sitio en su canal.
    pub(crate) ordered: delivery::Ordered,
}

struct Surface {
    id: u32,
    shm: SharedMemory,
    layout: SurfaceLayout,
}

pub(crate) struct PageState {
    /// El documento actual es de un sitio cuyas cookies y datos bloqueo el usuario: no se le
    /// sirve ninguno, lo pida como lo pida.
    pub(crate) data_blocked: bool,
    pub(crate) host: u32,
    pub(crate) net: NetContext,
    pub(crate) doc: DocumentId,
    pub(crate) ctx: Option<DocContext>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) scale: f32,
    pub(crate) zoom: f32,
    pub(crate) visible: bool,
    surface: Option<Surface>,
    pub(crate) content: Option<Arc<rsm_gfx::Image>>,
    /// La pagina ya pinto en la superficie actual (`content` no es solo lo que habia antes).
    drawn: bool,
    /// Documento del ultimo fotograma recibido: el que el usuario ve. 0 sin ninguno.
    shown: DocumentId,
    /// Desde cuando una pestana sigue ensenando el documento anterior al actual, que aun no ha
    /// pintado. Los marcos no retienen nada.
    holding: Option<Instant>,
    /// Donde `content` tapa los videos; se olvida lo que la pagina repinta.
    cover: Mutex<rsm_media::scale::Cover>,
    /// Videos que se componen por debajo de `content`, y los de la superficie que viene.
    videos: Vec<rsm_protocol::VideoRect>,
    next_videos: Option<(u32, Vec<rsm_protocol::VideoRect>, Vec<rsm_protocol::GlRect>)>,
    /// Lienzos WebGL que el proceso de GPU compone por debajo de `content` (ver [`Processes::gl_layers`]).
    pub(crate) gl: Vec<rsm_protocol::GlRect>,
    /// Ultimo `ToRenderer::GlLayers` enviado a la pagina.
    pub(crate) gl_layers_on: std::sync::atomic::AtomicBool,
    pub(crate) fetches: HashMap<RequestId, keepalive::PageFetch>,
    /// Hilos de sus peticiones, tambien de las canceladas que aun no han acabado.
    fetch_threads: broker::ThreadCount,
    pub(crate) last_input: Option<Instant>,
    /// Ctrl+ruedas mandadas sin contestar: tope de los pasos de zoom que puede pedir.
    zoom_wheels: u8,
    /// Pulsacion (su `last_input`) que ya abrio una ventana emergente: cada una abre como mucho
    /// una, como el bloqueador de Chrome.
    pub(crate) popup_input: Option<Instant>,
    /// Pulsacion (su `last_input`) que ya uso la pantalla completa (ver `frames/fullscreen.rs`).
    pub(crate) fullscreen_input: Option<Instant>,
    pub(crate) pointer_lock: crate::frames::pointerlock::Page,
    /// Pulsacion que ya sirvio para registrar una clave de acceso desde un marco.
    pub(crate) passkey_input: Option<Instant>,
    /// Documento que recibio entrada del usuario, y el que tiene oyentes de `beforeunload`.
    pub(crate) activated: Option<DocumentId>,
    pub(crate) before_unload: Option<DocumentId>,
    pub(crate) pending_edits: VecDeque<(u32, Instant)>,
    /// `preconnect` y `dns-prefetch` ya hechos para el documento actual.
    hints: hints::Hints,
    pub(crate) clip: clipboard::PageClipboard,
    /// Dialogo por cuya respuesta espera su script (ver `dialogs`).
    pub(crate) dialog: Option<u32>,
    /// El `sessionStorage` de su pestana (solo las paginas de pestana, no los marcos).
    pub(crate) session_storage: Option<Arc<LocalStorage>>,
    /// Documento que obtuvo acceso a sus cookies sin particionar (Storage Access API).
    pub(crate) storage_access: Option<DocumentId>,
    /// Pregunta al usuario pendiente de `requestStorageAccess`: (peticion, documento).
    pub(crate) saa_prompt: Option<(RequestId, DocumentId)>,
    /// Lo decidido sobre las notificaciones del origen del documento que esta por cargarse.
    notification_permission: Option<bool>,
    /// Y sobre leer el portapapeles.
    clipboard_permission: Option<bool>,
    /// Como se llega al proximo documento (ver `ScriptContext::navigation_kind`).
    navigation_kind: u32,
    /// Lo que vera del historial.
    history: rsm_protocol::HistoryView,
    console: VecDeque<String>,
    /// Lugar de la pagina en el arbol de marcos de su pestana.
    pub(crate) tree: frames::Node,
    /// Lo que suena en el documento que lo dijo (ver [`Processes::media_panel`]).
    media_panel: Option<(DocumentId, rsm_protocol::MediaPanelInfo)>,
    /// El documento anterior, para sus ultimas escrituras.
    pub(crate) retired: Option<storage_access::Retired>,
    /// Prioridad (`true`: segundo plano) que tenia su proceso al mandarle la pagina.
    background_at_create: Option<bool>,
    /// Su ventana no esta en primer plano (ver [`Processes::set_window_focused`]).
    pub(crate) background_window: bool,
    /// En la cache de ida y vuelta: medios que abra o ponga a sonar una pagina congelada son de un
    /// renderer comprometido.
    pub(crate) frozen: Frozen,
}

impl PageState {
    /// El `sessionStorage` de la pestana para el origen del documento, si es suyo verlo.
    fn session_area(&self) -> Option<Vec<(String, String)>> {
        let store = self.session_storage.as_ref()?;
        let c = self.ctx.as_ref().filter(|c| !c.origin.is_opaque() && !self.data_blocked)?;
        Some(store.area("", &c.origin.serialize()))
    }

    /// Lo que el usuario haga va al documento actual. Si aun ve el anterior, el renderer lo descarta
    /// y no es un gesto para el nuevo.
    pub(crate) fn sees_current(&self) -> bool {
        self.holding.is_none()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Frozen {
    No,
    /// Pedido (y cuanto se lleva esperando): lo que abriria medios o marcos no se atiende, por si el renderer
    /// no llega a contestar; uno legitimo que lo enviase antes de recibir la orden no pierde nada,
    /// porque la pagina acaba congelada (y sus medios cerrados) o cerrada.
    Asked(Silence),
    /// Confirmado por el renderer.
    Yes,
}

/// Opciones de una pagina nueva.
pub struct PageOptions {
    pub key: SiteKey,
    pub net: NetContext,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub zoom: f32,
    pub visible: bool,
}

/// Gestor de procesos renderer y de sus paginas.
pub struct Processes {
    pub(crate) cfg: HostConfig,
    pub(crate) hosts: HashMap<u32, RendererHost>,
    pub(crate) by_key: HashMap<SiteKey, u32>,
    pub(crate) pages: HashMap<PageId, PageState>,
    pub(crate) inbox: Arc<Inbox<HostMsg>>,
    fonts: Arc<fonts::FontShare>,
    font_server: fonts::FontServer,
    next_host: u32,
    next_page: PageId,
    pub(crate) next_doc: DocumentId,
    /// Ver [`crate::service_workers`].
    pub(crate) sw: ServiceWorkers,
    pub(crate) shared: SharedWorkers,
    /// `window.open`, `opener` y lo que cada ventana puede hacer con las demas.
    pub(crate) windows: crate::windows::Windows,
    next_surface: u32,
    next_edit: u32,
    /// Las pestanas por la ultima vez que empezaron a sonar.
    sounded: Vec<PageId>,
    /// Ver [`Processes::set_system_media_keys`].
    system_media_keys: bool,
    last_memory_check: Instant,
    scheme: rsm_protocol::ColorScheme,
    /// Lo que el navegador decide sobre los scripts de las paginas.
    pub scripts: scripts::ScriptPolicy,
    /// Expulsiones registradas (diagnostico y pruebas).
    pub violations: Vec<String>,
    vsync: vsync::Vsync,
    /// Marcos de todas las pestanas (ver [`frames`]).
    pub(crate) frames: HashMap<rsm_protocol::FrameId, frames::Frame>,
    pub(crate) next_frame: rsm_protocol::FrameId,
    /// Canales de mensajes entre ventanas.
    pub(crate) ports: ports::Ports,
    /// Eventos nacidos fuera de `poll`, que salen en el siguiente.
    pub(crate) deferred: Vec<PageEvent>,
    /// Cuerpos de peticion que van llegando en trozos.
    pub(crate) uploads: crate::uploads::Uploads,
    /// El de la peticion que se esta atendiendo, si llego asi.
    pub(crate) arrived: Option<crate::uploads::Arrived>,
    /// Peticiones con `keepalive` de documentos retirados, en vuelo.
    pub(crate) keepalive: keepalive::Keepalive,
    pub(crate) pip: crate::frames::pip::Pip,
    /// Paginas cerradas cuyo documento aun puede enviar lo de un documento retirado.
    closed: storage_access::ClosedPages,
    /// Avisos de que se espera algo del navegador ([`ToBrowser::Waited`]) recibidos.
    waited_notices: u64,
    /// Preguntas de `beforeunload` en curso (ver [`frames::before_unload`]).
    pub(crate) leave: frames::before_unload::BeforeUnload,
    pub media: media::MediaHub,
    /// Proceso de GPU (ver [`gpu`]).
    pub gpu: gpu::GpuHost,
    /// El de las ventanas de incognito.
    pub gpu_incognito: gpu::GpuHost,
    /// IndexedDB de los dos perfiles.
    pub idb: crate::idb::IdbHub,
    pub coord: crate::coord::CoordHub,
    /// La peticion de `navigator.credentials` en curso (ver [`passkeys`]).
    passkeys: passkeys::Passkeys,
    /// Las peticiones de `navigator.geolocation` (ver [`location`]).
    pub(crate) location: rsm_devices::location::Location,
    pub(crate) gamepads: rsm_devices::gamepad::Gamepads,
    /// Cache Storage de los dos perfiles.
    pub cache: crate::cache::CacheHub,
    /// WebSocket de las paginas (ver [`sockets`]).
    sockets: sockets::Sockets,
    /// Lo que se apunta a cada renderer por lo que espera en orden.
    pub(crate) accounts: delivery::Accounts,
    /// Contextos WebGL de las paginas (ver [`webgl`]).
    pub(crate) gl: webgl::GlRoutes,
}

/// Mensajes maximos procesados por llamada a `poll`.
const MAX_MESSAGES_PER_POLL: usize = 2000;
/// Plazo de la activacion de usuario tras una entrada.
pub(crate) const USER_ACTIVATION: Duration = Duration::from_secs(5);
/// Mensajes de consola guardados por pagina.
const CONSOLE_LINES: usize = 200;

fn channel_limits() -> Limits {
    Limits {
        max_message: limits::MAX_TO_BROWSER.max(limits::MAX_TO_RENDERER) + 1024,
        max_queued_bytes: 64 << 20,
        write_timeout: Some(Duration::from_secs(20)),
        read_timeout: None,
    }
}

pub(crate) fn image_bytes_mut(img: &mut Arc<rsm_gfx::Image>) -> &mut [u8] {
    if Arc::get_mut(img).is_none_or(|i| Arc::get_mut(&mut i.data).is_none())
        && let Some(n) = rsm_gfx::Image::new(img.width, img.height, img.data.to_vec())
    {
        *img = n;
    }
    match Arc::get_mut(img).and_then(|i| Arc::get_mut(&mut i.data)) {
        Some(d) => d,
        None => &mut [],
    }
}

impl Processes {
    pub fn new(cfg: HostConfig, fonts: Arc<fonts::FontShare>, waker: Waker) -> Processes {
        let font_server = fonts::FontServer::new(fonts.source.clone(), fonts.files);
        let mut script_policy = scripts::ScriptPolicy::offering_passkeys(cfg.passkeys.is_some());
        script_policy.service_workers = cfg.service_workers.is_some();
        script_policy.devices = cfg.devices.any();
        let inbox = Inbox::new(waker.clone());
        let uploads = crate::uploads::Uploads::new(cfg.upload_budget, limits::UPLOAD_WINDOW, {
            let inbox = inbox.clone();
            Arc::new(move || inbox.wake())
        });
        let mut cache = crate::cache::CacheHub::new();
        let sw = crate::service_workers::ServiceWorkers::default();
        cache.set_bodies(sw.parked.profile(false), sw.parked.profile(true));
        let woken = inbox.clone();
        cache.set_waker(Arc::new(move || woken.wake()));
        let events = inbox.clone();
        let media = media::MediaHub::new(cfg.media.clone(), Arc::new(move |e| events.push(HostMsg::Media(e))));
        media.probe();
        let gpu = gpu::GpuHost::new(cfg.gpu.clone(), waker.clone(), true);
        media.set_gpu(false, gpu.clone());
        // Incognito tiene su propio proceso de GPU: nunca ve pixeles del perfil normal ni al reves.
        // Sus videos se decodifican en el, como los del normal en el suyo.
        let gpu_incognito = gpu::GpuHost::new(gpu::GpuConfig { incognito: true, ..cfg.gpu.clone() }, waker.clone(), false);
        media.set_gpu(true, gpu_incognito.clone());
        Processes {
            cfg,
            hosts: HashMap::new(),
            by_key: HashMap::new(),
            pages: HashMap::new(),
            inbox,
            fonts,
            font_server,
            next_host: 1,
            next_page: 1,
            next_doc: 1,
            sw,
            shared: Default::default(),
            windows: Default::default(),
            next_surface: 1,
            next_edit: 1,
            sounded: Vec::new(),
            system_media_keys: false,
            last_memory_check: Instant::now(),
            scheme: rsm_protocol::ColorScheme::Light,
            scripts: script_policy,
            violations: Vec::new(),
            vsync: vsync::Vsync::new(),
            frames: HashMap::new(),
            next_frame: 1,
            ports: ports::Ports::default(),
            deferred: Vec::new(),
            uploads,
            arrived: None,
            keepalive: keepalive::Keepalive::default(),
            pip: Default::default(),
            closed: Default::default(),
            waited_notices: 0,
            leave: Default::default(),
            media,
            gpu,
            gpu_incognito,
            idb: crate::idb::IdbHub::with_usage(cache.usage(false), cache.usage(true)),
            cache,
            coord: crate::coord::CoordHub::new(),
            passkeys: passkeys::Passkeys::default(),
            location: Default::default(),
            gamepads: Default::default(),
            sockets: sockets::Sockets::default(),
            accounts: Default::default(),
            gl: webgl::GlRoutes::default(),
        }
    }

    pub fn config(&self) -> &HostConfig {
        &self.cfg
    }

    pub(crate) fn send(&mut self, host: u32, m: ToRenderer) -> bool {
        self.deliver(host, &m, delivery::Payer::Receiver(host))
    }

    pub(crate) fn send_page(&mut self, page: PageId, m: ToRenderer) -> bool {
        self.pages.get(&page).map(|p| p.host).is_some_and(|host| self.send(host, m))
    }

    /// Como [`Self::send_page`], para un mensaje de ventana o puerto que un renderer manda a otro:
    /// si espera, lo paga quien lo manda, que ademas no recupera su sitio en la ventana
    /// (`credit`) hasta que salga. Los datos grandes van en trozos.
    pub(crate) fn send_message_from(
        &mut self,
        sender: u32,
        page: PageId,
        mut data: Bytes,
        credit: Option<delivery::Credit>,
        message: impl FnOnce(Bytes) -> ToRenderer,
    ) -> bool {
        let Some(host) = self.pages.get(&page).map(|p| p.host) else { return false };
        let payer = delivery::Payer::Sender(sender);
        if data.0.len() > rsm_protocol::limits::MAX_MESSAGE {
            for (i, part) in data.0.chunks(rsm_protocol::limits::MAX_MESSAGE).enumerate() {
                if !self.deliver(host, &ToRenderer::MessagePart { page, first: i == 0, data: Bytes(part.to_vec()) }, payer) {
                    return false;
                }
            }
            data = Bytes(Vec::new());
        }
        self.deliver_credited(host, &message(data), payer, credit.map(|c| std::sync::Arc::new(c) as crate::coord::Held))
    }

    /// Lanza el renderer de un sitio. Con el equipo saturado el aislamiento falla a veces con
    /// errores que no conoce como pasajeros: se reintenta unas veces con esperas crecientes antes
    /// de dar la pagina por perdida (la pestana muestra entonces la pagina de error).
    fn launch(&mut self, key: &SiteKey) -> Result<u32, String> {
        let mut last = String::new();
        for attempt in 0..LAUNCH_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(100 << (attempt - 1)));
            }
            match self.launch_once(key) {
                Ok(id) => return Ok(id),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn launch_once(&mut self, key: &SiteKey) -> Result<u32, String> {
        let cfg = SandboxConfig {
            args: self.cfg.launch_args.clone(),
            env: self.cfg.launch_env.clone(),
            memory_limit: self.cfg.memory_limit,
            limits: channel_limits(),
            ..SandboxConfig::default()
        };
        #[cfg(feature = "pruebas")]
        if self.cfg.launch_failures > 0 {
            self.cfg.launch_failures -= 1;
            return Err("fallo de lanzamiento de prueba (os error 1450)".into());
        }
        let (process, chan) = sandbox::launch(&cfg).map_err(|e| e.to_string())?;
        let id = self.next_host;
        self.next_host += 1;
        let counters = Arc::new(Counters::default());
        let inbox = self.inbox.clone();
        let c2 = counters.clone();
        let max_pending = self.cfg.max_pending;
        let chan = chan
            .spawn(move |r: Result<Vec<u8>, IpcError>| {
                if c2.flooded.load(Ordering::Relaxed) {
                    return;
                }
                if c2.pending.fetch_add(1, Ordering::AcqRel) >= max_pending {
                    c2.flooded.store(true, Ordering::Release);
                    inbox.push(HostMsg::Renderer { host: id, msg: Err("inundacion de mensajes".into()) });
                    return;
                }
                inbox.push(HostMsg::Renderer { host: id, msg: r.map_err(|e| e.to_string()) });
            })
            .map_err(|e| e.to_string())?;
        let chan = Arc::new(chan);
        let init = ToRenderer::Init {
            version: PROTOCOL_VERSION,
            font_index: rsm_protocol::Bytes(self.fonts.index.as_ref().clone()),
            font_files: self.fonts.files,
            scheme: self.scheme,
            locale: "es".into(),
        };
        let _ = chan.send(init.encode());
        let _ = chan.send(self.scripts.environment().encode());
        if let Some(f) = self.media.renderer_formats(key.incognito) {
            let _ = chan.send(ToRenderer::MediaFormats { formats: f.names().to_vec() }.encode());
        }
        let now = Instant::now();
        self.hosts.insert(
            id,
            RendererHost {
                key: key.clone(),
                process: Arc::new(process),
                chan,
                counters,
                hello: false,
                pages: Vec::new(),
                closed_pages: HashSet::new(),
                ping: None,
                last_ping: now,
                silence: Silence::new(now),
                seq: 0,
                hung: false,
                unacked: None,
                quota: MessageQuota::new(now, self.cfg.message_burst),
                bulk_quota: MessageQuota::new(now, self.cfg.message_burst.saturating_mul(4)),
                background: None,
                boosted: false,
                restores: 0,
                boost_ok: true,
                font_requests: 0,
                fetch_threads: Default::default(),
                unread: Default::default(),
                retiring: None,
                retire_seq: None,
                drained: false,
                announcing: false,
                routes: Default::default(),
                storage: Default::default(),
                ordered: Default::default(),
                parts: None,
            },
        );
        self.by_key.insert(key.clone(), id);
        Ok(id)
    }

    /// Crea una pagina en el renderer de su sitio (lanzandolo si hace falta).
    pub fn create_page(&mut self, o: PageOptions) -> Result<PageId, String> {
        self.create_page_for(o, None)
    }

    /// Como [`Self::create_page`], para la pagina del marco `frame`: se sabe que lo es antes de
    /// decidir la prioridad de su proceso, que asi la tiene desde que arranca.
    pub(crate) fn create_page_for(&mut self, o: PageOptions, frame: Option<rsm_protocol::FrameId>) -> Result<PageId, String> {
        // Un solo perfil por pagina: el del proceso (`key`) y el de la red tienen que coincidir, o
        // una pagina de incognito podria acabar en un renderer normal (o con la red normal).
        if o.key.incognito != o.net.incognito {
            return Err("el perfil de la pagina y el de su red no coinciden".into());
        }
        let host = match self.by_key.get(&o.key) {
            Some(&h) => h,
            None => self.launch(&o.key)?,
        };
        let page = self.next_page;
        self.next_page += 1;
        self.pages.insert(
            page,
            PageState {
                host,
                net: o.net,
                doc: 0,
                ctx: None,
                width: o.width.clamp(1, rsm_protocol::MAX_SIDE),
                height: o.height.clamp(1, rsm_protocol::MAX_SIDE),
                scale: o.scale.clamp(limits::MIN_SCALE, limits::MAX_SCALE),
                zoom: o.zoom.clamp(limits::MIN_ZOOM, limits::MAX_ZOOM),
                visible: o.visible,
                surface: None,
                content: None,
                drawn: false,
                shown: 0,
                holding: None,
                cover: Mutex::default(),
                videos: Vec::new(),
                next_videos: None,
                gl: Vec::new(),
                gl_layers_on: std::sync::atomic::AtomicBool::new(false),
                fetches: HashMap::new(),
                fetch_threads: Default::default(),
                last_input: None,
                zoom_wheels: 0,
                popup_input: None,
                passkey_input: None,
                fullscreen_input: None,
                pointer_lock: Default::default(),
                activated: None,
                before_unload: None,
                pending_edits: VecDeque::new(),
                hints: Default::default(),
                clip: Default::default(),
                dialog: None,
                session_storage: None,
                storage_access: None,
                data_blocked: false,
                saa_prompt: None,
                notification_permission: None,
                clipboard_permission: None,
                navigation_kind: 0,
                history: Default::default(),
                console: VecDeque::new(),
                tree: frames::Node::default(),
                media_panel: None,
                retired: None,
                background_at_create: None,
                background_window: false,
                frozen: Frozen::No,
            },
        );
        if let Some(h) = self.hosts.get_mut(&host) {
            h.pages.push(page);
            (h.retiring, h.retire_seq, h.drained) = (None, None, false);
        }
        if let Some(id) = frame {
            self.link_frame_page(id, page);
        }
        let p = &self.pages[&page];
        let m = ToRenderer::CreatePage { page, width: p.width, height: p.height, scale: p.scale, zoom: p.zoom, visible: p.visible };
        // La prioridad que le toca, antes de que el proceso empiece a trabajar en la pagina.
        self.update_priority(host);
        // Que el proceso ya la tenga al recibir la pagina no se ve desde fuera de forma fiable (la
        // de despues se pone en microsegundos): se apunta la que tenia al mandarla.
        let bg = self.hosts.get(&host).and_then(|h| h.background);
        if let Some(p) = self.pages.get_mut(&page) {
            p.background_at_create = bg;
        }
        self.send(host, m);
        if o.visible {
            self.make_surface(page);
        }
        Ok(page)
    }

    /// Cierra una pagina; si el renderer se queda sin paginas, termina.
    pub fn close_page(&mut self, page: PageId) {
        let cross = self.cross_site(page);
        self.pip_lost(page);
        self.page_closing(page);
        self.cancel_dialog(page);
        let Some(mut p) = self.pages.remove(&page) else { return };
        self.forget_before_unload(page);
        self.window_page_closing(page);
        self.closed.add(page, &mut p, cross, self.cfg.hang_cap);
        self.keepalive.release(p.host, p.net.incognito, &mut p.fetches);
        self.sockets.close_page(page);
        self.media.forget_page(page);
        let _ = self.send(p.host, ToRenderer::ClosePage { page });
        let empty = if let Some(h) = self.hosts.get_mut(&p.host) {
            h.pages.retain(|&x| x != page);
            h.closed_pages.insert(page);
            h.pages.is_empty()
        } else {
            false
        };
        if let Some(h) = self.hosts.get_mut(&p.host).filter(|_| empty) {
            // Lo que no conteste en el plazo de un renderer colgado no va a enviar ya nada.
            h.retiring = Some(Silence::new(Instant::now()));
            h.seq = h.seq.wrapping_add(1);
            h.retire_seq = Some(h.seq);
            let _ = delivery::post(&h.chan, &ToRenderer::Ping { seq: h.seq });
        } else {
            self.update_priority(p.host);
        }
    }

    /// Cierre ordenado: sus peticiones con `keepalive` siguen hasta su plazo.
    fn shutdown_host(&mut self, id: u32) {
        if let Some(h) = self.hosts.remove(&id) {
            self.idb.set_backlog(id, 0);
            let _ = delivery::post(&h.chan, &ToRenderer::Shutdown {});
            if self.by_key.get(&h.key) == Some(&id) {
                self.by_key.remove(&h.key);
            }
            self.media.close_host(id);
            // Margen breve para salir por si mismo; despues el job lo termina.
            let _ = h.process.wait(Some(Duration::from_millis(200)));
            h.chan.close();
            let _ = h.process.kill();
        }
    }

    /// Termina el renderer de una pagina (y las demas paginas de ese renderer).
    pub fn kill_page_renderer(&mut self, page: PageId, reason: GoneReason, out: &mut Vec<PageEvent>) {
        if let Some(h) = self.pages.get(&page).map(|p| p.host) {
            self.kill_host(h, reason, out);
        }
    }

    fn kill_host(&mut self, id: u32, reason: GoneReason, out: &mut Vec<PageEvent>) {
        let Some(h) = self.hosts.remove(&id) else { return };
        self.host_clients_gone(id);
        if self.by_key.get(&h.key) == Some(&id) {
            self.by_key.remove(&h.key);
        }
        h.chan.close();
        let _ = h.process.kill();
        self.media.close_host(id);
        for page in h.pages {
            if !self.pages.contains_key(&page) {
                // Era un marco de otra pagina de este renderer, que ya se llevo por delante.
                continue;
            }
            // Si era un marco, la pestana que lo contiene sigue con el marco vacio.
            let frame = self.page_lost(page, &reason, out);
            self.media.forget_page(page);
            self.sockets.close_page(page);
            if let Some(mut p) = self.pages.remove(&page) {
                // Sus `keepalive` ya son del navegador: siguen; las demas se cancelan.
                self.keepalive.release(id, p.net.incognito, &mut p.fetches);
            }
            // Ya no muestra nada: quien abrio su ventana deja de saber su direccion.
            self.window_page_closing(page);
            if !frame {
                out.push(PageEvent::Gone { page, reason: reason.clone() });
            }
        }
    }

    pub(crate) fn violation(&mut self, host: u32, what: String, out: &mut Vec<PageEvent>) {
        eprintln!("rsmium: renderer {host} expulsado: {what}");
        self.violations.push(what.clone());
        // De un renderer expulsado no sigue nada, tampoco sus `keepalive`.
        self.keepalive.close_host(host);
        for p in self.pages.values_mut().filter(|p| p.host == host) {
            for (_, f) in p.fetches.drain() {
                f.cancel.cancel();
            }
        }
        self.kill_host(host, GoneReason::Killed(what), out);
    }

    /// Un renderer pasa a segundo plano cuando no tiene ninguna pagina a la vista ni, como en
    /// Chrome, ninguna que este sonando. Ver tambien [`Self::frame_keeps_priority`].
    pub(crate) fn update_priority(&mut self, host: u32) {
        let wanted =
            self.pages.iter().any(|(&id, p)| p.host == host && (p.visible || p.tree.audible || self.is_hidden_page(id) || self.frame_keeps_priority(id)));
        if let Some(h) = self.hosts.get_mut(&host)
            && !h.boosted
            && h.background != Some(!wanted)
        {
            h.background = Some(!wanted);
            let _ = h.process.set_background(!wanted);
        }
    }

    fn make_surface(&mut self, page: PageId) {
        let id = self.next_surface;
        self.next_surface += 1;
        let Some(p) = self.pages.get_mut(&page) else { return };
        let Some(h) = self.hosts.get(&p.host) else { return };
        let Some(layout) = SurfaceLayout::new(p.width, p.height) else { return };
        let Ok(shm) = SharedMemory::create(layout.total_len()) else { return };
        let Ok(handle) = shm.share_with(h.process.as_handle(), SharedAccess::ReadWrite) else { return };
        // Copia del contenido para componer; se conserva lo que ya habia.
        let (w, hgt) = (p.width as usize, p.height as usize);
        let mut data = vec![0u8; w * hgt * 4];
        if let Some(old) = &p.content {
            let (ow, oh) = (old.width as usize, old.height as usize);
            for y in 0..hgt.min(oh) {
                let n = w.min(ow) * 4;
                data[y * w * 4..y * w * 4 + n].copy_from_slice(&old.data[y * ow * 4..y * ow * 4 + n]);
            }
        }
        p.content = rsm_gfx::Image::new(p.width, p.height, data);
        p.drawn = false;
        p.cover.get_mut().unwrap_or_else(|e| e.into_inner()).reset();
        p.surface = Some(Surface { id, shm, layout });
        let m = ToRenderer::Surface { page, surface: id, handle: handle.0, width: p.width, height: p.height };
        let _ = delivery::post(&h.chan, &m);
    }

    /// La pagina ya entrego un fotograma en su superficie actual. Tras crearla o cambiar de tamano,
    /// `content` es solo lo que habia antes (o nada) hasta que el renderer pinta.
    pub fn drawn(&self, page: PageId) -> bool {
        self.pages.get(&page).is_some_and(|p| p.drawn)
    }

    /// Contenido actual de una pagina visible (BGRA premultiplicado).
    pub fn content(&self, page: PageId) -> Option<&Arc<rsm_gfx::Image>> {
        // Con marcos, lo que se muestra es la pagina con ellos encima.
        self.pages.get(&page).and_then(|p| p.tree.composed.as_ref().or(p.content.as_ref()))
    }

    /// Videos que hay que componer por debajo de [`Self::content`].
    pub fn videos(&self, page: PageId) -> &[rsm_protocol::VideoRect] {
        self.pages.get(&page).map_or(&[], |p| &p.videos)
    }

    /// Compone los videos de la pagina en `out`: ver [`media::MediaHub::composite`].
    pub fn composite_videos(&self, page: PageId, zone: (i32, i32, i32, i32), out: &mut [u8], stride: usize, origin: (i32, i32)) {
        self.composite_videos_except(page, zone, out, stride, origin, &[]);
    }

    /// Como [`Self::composite_videos`], sin los videos de `except` (los compone el proceso de GPU).
    pub fn composite_videos_except(
        &self,
        page: PageId,
        zone: (i32, i32, i32, i32),
        out: &mut [u8],
        stride: usize,
        origin: (i32, i32),
        except: &[rsm_protocol::PlayerId],
    ) {
        let Some(p) = self.pages.get(&page).filter(|p| !p.videos.is_empty()) else { return };
        if let Some(c) = &p.content {
            let mut cover = p.cover.lock().unwrap_or_else(|e| e.into_inner());
            let layers: Vec<rsm_protocol::VideoRect> = p.videos.iter().filter(|v| !except.contains(&v.player)).copied().collect();
            if !layers.is_empty() {
                self.media.composite(page, &layers, &c.data, c.width as usize, &mut cover, zone, out, stride, origin);
            }
        }
    }

    /// Lo que se ve de la pagina: su contenido con los videos ya compuestos.
    pub fn snapshot(&self, page: PageId) -> Option<Vec<u8>> {
        let c = self.content(page)?;
        let mut out = c.data.to_vec();
        self.composite_videos(page, (0, 0, c.width as i32, c.height as i32), &mut out, c.width as usize * 4, (0, 0));
        Some(out)
    }

    pub fn has_page(&self, page: PageId) -> bool {
        self.pages.contains_key(&page)
    }

    pub fn page_key(&self, page: PageId) -> Option<&SiteKey> {
        self.pages.get(&page).and_then(|p| self.hosts.get(&p.host)).map(|h| &h.key)
    }

    pub fn page_pid(&self, page: PageId) -> Option<u32> {
        self.pages.get(&page).and_then(|p| self.hosts.get(&p.host)).map(|h| h.process.pid())
    }

    pub fn console(&self, page: PageId) -> Vec<String> {
        self.pages.get(&page).map(|p| p.console.iter().cloned().collect()).unwrap_or_default()
    }

    /// «Abrir los PDF en RSmium»: lo guarda en `permissions` y lo dice a los renderers, que
    /// lo reflejan en `navigator.pdfViewerEnabled` y `navigator.plugins`.
    pub fn set_pdf_viewer(&mut self, permissions: &mut Vec<(String, u32)>, on: bool) {
        scripts::set_pdf_viewer(permissions, on);
        self.scripts.pdf_viewer = on;
        let env = self.scripts.environment();
        let ids: Vec<u32> = self.hosts.keys().copied().collect();
        for h in ids {
            self.send(h, env.clone());
        }
    }

    pub fn set_color_scheme(&mut self, dark: bool) {
        let s = if dark { rsm_protocol::ColorScheme::Dark } else { rsm_protocol::ColorScheme::Light };
        if s == self.scheme {
            return;
        }
        self.scheme = s;
        let ids: Vec<u32> = self.hosts.keys().copied().collect();
        for h in ids {
            self.send(h, ToRenderer::SetColorScheme { scheme: s });
        }
    }

    /// Lo que el proximo documento de `page` vera del historial (`load_document`).
    pub fn set_history(&mut self, page: PageId, history: rsm_protocol::HistoryView) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.history = history;
        }
    }

    /// El usuario deja el documento `doc` desde la interfaz hacia la entrada `key`, de otro.
    pub fn traversal_leaving(&mut self, page: PageId, doc: DocumentId, key: String) {
        if self.pages.get(&page).is_some_and(|p| p.doc == doc) {
            self.send_page(page, ToRenderer::TraversalLeaving { page, doc, key });
        }
    }

    /// Las entradas cambiaron sin recorrerlas (el documento vuelve de la cache de ida y vuelta).
    pub fn history_listed(&mut self, page: PageId, doc: DocumentId, history: rsm_protocol::HistoryView) {
        if self.pages.get(&page).is_some_and(|p| p.doc == doc) {
            self.send_page(page, ToRenderer::HistoryList { page, doc, history: Box::new(history) });
        }
    }

    /// El proximo documento de `page` es una recarga (1) o sale del historial (2).
    pub fn set_navigation_kind(&mut self, page: PageId, kind: u32) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.navigation_kind = kind.min(2);
        }
    }

    /// `sessionStorage` de la pestana de `page`: el mismo para todas las paginas que tenga, asi
    /// sigue al cambiar de sitio.
    pub fn set_session_storage(&mut self, page: PageId, store: Arc<LocalStorage>) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.session_storage = Some(store);
        }
    }

    /// Lo que el usuario ya decidio sobre las notificaciones del origen del documento que se va a
    /// cargar en `page` (`Notification.permission`). Solo vale para el siguiente `load_document`.
    pub fn set_notification_permission(&mut self, page: PageId, decided: Option<bool>) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.notification_permission = decided;
        }
    }

    /// Como [`Processes::set_notification_permission`], con la decision sobre leer el
    /// portapapeles (`permissions.query({name: 'clipboard-read'})`).
    pub fn set_clipboard_permission(&mut self, page: PageId, decided: Option<bool>) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.clipboard_permission = decided;
        }
    }

    /// Las restricciones `sandbox` de un documento de `page` con esa CSP: las de su directiva y las
    /// que imponga su pestana.
    fn document_sandbox(&self, page: PageId, csp: &[String]) -> u32 {
        let from_csp = rsm_protocol::sandbox::from_csp(csp.iter().map(String::as_str));
        rsm_protocol::sandbox::inherit(self.tab_sandbox(page), from_csp)
    }

    /// Si el documento de esa respuesta tendra en `page` un origen opaco: el visor de PDF, o
    /// `sandbox` sin `allow-same-origin`. El historial lo necesita antes de cargarlo.
    pub fn opaque_document(&self, page: PageId, head: &rsm_net::ResponseHead) -> bool {
        let csp = crate::csp::document_headers(head.headers.get_all("content-security-policy"));
        broker::is_pdf_mime(head.headers.get("content-type").unwrap_or(""))
            || !rsm_protocol::sandbox::allows(self.document_sandbox(page, &csp), rsm_protocol::sandbox::SAME_ORIGIN)
    }

    /// Empieza un documento: fija lo que el navegador sabe de el y cancela lo anterior.
    pub fn load_document(&mut self, page: PageId, head: &rsm_net::ResponseHead, referrer: String, history_length: u32) -> Option<DocumentId> {
        let pdf = broker::is_pdf_mime(head.headers.get("content-type").unwrap_or(""));
        if !self.page_key(page)?.fits(&head.url, head.headers.get("content-type").unwrap_or("")) {
            return None;
        }
        let csp = crate::csp::document_headers(head.headers.get_all("content-security-policy"));
        let sandbox = self.document_sandbox(page, &csp);
        // Un documento sin su origen no entra en el proceso de los que lo tienen, ni al reves.
        if !pdf && self.page_key(page)?.sandboxed == rsm_protocol::sandbox::allows(sandbox, rsm_protocol::sandbox::SAME_ORIGIN) {
            return None;
        }
        let doc = self.next_doc;
        self.next_doc += 1;
        self.fullscreen_lost(page);
        // Los marcos del documento anterior se van con el.
        self.drop_frames(page);
        self.ports.forget(page);
        self.document_clients_gone(page);
        let old_csp = self.pages.get(&page).map(|p| p.tree.csp.clone()).unwrap_or_default();
        let opaque = self.opaque_document(page, head);
        self.set_csp(page, csp);
        self.retire_gl(page);
        self.cancel_dialog(page);
        let p = self.pages.get_mut(&page)?;
        p.frozen = Frozen::No;
        p.tree.forms.new_document();
        self.keepalive.release(p.host, p.net.incognito, &mut p.fetches);
        self.media.close_page(page);
        self.sockets.close_page(page);
        p.retired = storage_access::retire(p, false, old_csp, self.cfg.hang_cap);
        p.doc = doc;
        // Lo que se ve sigue siendo del anterior hasta que este pinte (o venza el plazo).
        p.holding = (p.shown != 0 && p.tree.link.is_none()).then(Instant::now);
        p.pending_edits.clear();
        p.hints = Default::default();
        let decided = p.notification_permission.take();
        let paste_decided = p.clipboard_permission.take();
        let kind = std::mem::take(&mut p.navigation_kind);
        let history = std::mem::take(&mut p.history);
        let url = head.url.clone();
        let origin = if opaque { Origin::new_opaque() } else { url.origin() };
        let secure = url.origin().is_potentially_trustworthy();
        // El visor de PDF no ejecuta scripts: nunca aislado.
        let isolation = if pdf { Default::default() } else { isolation::Isolation::top(&head.url, &head.headers) };
        let policy = rsm_net::permissions_policy::Policy::top(&head.headers, &origin);
        let (top_site, top_origin, address_space) = (Site::from_url(&url), url.origin(), head.address_space);
        let shown = origin.clone();
        p.ctx = Some(DocContext { top_site, top_origin, origin, address_space, url, isolation, policy, sandbox });
        // Con un origen opaco, lo decidido para el del sitio no vale.
        let opaque = p.ctx.as_ref().is_some_and(|c| c.origin.is_opaque()) && !pdf;
        let (decided, paste_decided) = if opaque { (Some(false), Some(false)) } else { (decided, paste_decided) };
        // La ventana ya enseña otro documento: se dice antes de cualquier salida de aqui, y antes
        // de que ese documento reciba nada. Primero el grupo, que la politica puede cambiar; luego
        // lo que sabe de su direccion quien la abrio.
        if !pdf {
            self.window_document(page, doc, &shown, &head.headers, secure);
        }
        self.page_address_changed(page);
        self.set_agent(page, doc);
        if let Some(p) = self.pages.get_mut(&page)
            && let Some(ctx) = &p.ctx
            && !pdf
        {
            p.hints.prepare_from_headers(&p.net.client, ctx, head);
        }
        let response = broker::to_document_head(head);
        // Antes del documento, lo que sus scripts pueden usar con respuesta inmediata.
        let p = self.pages.get(&page)?;
        let mut context = self.scripts.context(page, doc, p.ctx.as_ref()?, &p.net, referrer, history_length);
        // El documento de la pestana estrena agente: sus marcos anteriores ya no estan.
        if let ToRenderer::ScriptContext { agent, .. } = &mut context {
            *agent = doc;
        }
        if let ToRenderer::ScriptContext { enabled, cookies_allowed, cookies, local, visited, .. } = &mut context
            && pdf
        {
            (*enabled, *cookies_allowed) = (false, false);
            cookies.clear();
            local.clear();
            visited.clear();
        }
        if !pdf
            && let ToRenderer::ScriptContext { enabled: true, session, .. } = &mut context
            && let Some(items) = p.session_area()
        {
            (session.kept, session.items) = (true, items);
        }
        if !pdf && let ToRenderer::ScriptContext { notifications, clipboard_read, .. } = &mut context {
            *clipboard_read = paste_decided;
            *notifications = decided;
        }
        if !pdf && let ToRenderer::ScriptContext { history: view, .. } = &mut context {
            **view = history;
        }
        if !pdf && let ToRenderer::ScriptContext { time_origin_ms, navigation, navigation_kind, redirects, .. } = &mut context {
            *navigation = crate::timing::navigation_timing(head);
            (*navigation_kind, *redirects) = (kind, crate::timing::redirect_count(head));
            // El origen de tiempo del documento es el principio de su peticion.
            *time_origin_ms -= navigation.marks.last().map_or(0, |m| i64::from(*m / 10));
        }
        self.note_data_blocked(page, &context);
        let _ = self.send_page(page, context);
        let sent = self.send_page(page, ToRenderer::LoadDocument { page, doc, response, secure_context: secure });
        self.sw_document(page, pdf);
        sent.then_some(doc)
    }

    pub fn document_data(&mut self, page: PageId, doc: DocumentId, data: &[u8]) -> bool {
        data.chunks(limits::MAX_DATA_CHUNK).all(|c| self.send_page(page, ToRenderer::DocumentData { page, doc, data: rsm_protocol::Bytes(c.to_vec()) }))
    }

    /// Documento actual de una pagina.
    pub fn page_doc(&self, page: PageId) -> Option<DocumentId> {
        self.pages.get(&page).map(|p| p.doc)
    }

    /// Cache de ida y vuelta: oculta la pagina y le pide que se congele (responde con
    /// [`PageEvent::Frozen`]).
    pub fn freeze(&mut self, page: PageId) {
        // Una pagina en la cache no suena: sin indicador ni silencio de pestana que la alcance.
        // El motor no congela con medios abiertos, pero el renderer no es de fiar.
        self.media.close_page(page);
        self.cancel_dialog(page);
        if let Some(p) = self.pages.get_mut(&page) {
            p.frozen = Frozen::Asked(Silence::new(Instant::now()));
        }
        self.send_page(page, ToRenderer::Freeze { page });
        self.set_visible(page, false);
        self.sw_cached(page, true);
    }

    /// Saca una pagina de la cache de ida y vuelta; el llamante la hace visible antes.
    pub fn thaw(&mut self, page: PageId) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.frozen = Frozen::No;
        }
        let session = self.pages.get(&page).and_then(PageState::session_area);
        self.send_page(page, ToRenderer::Thaw { page, session });
        self.sw_cached(page, false);
    }

    /// Vuelve a la entrada `index` del historial del documento `doc`, que sigue en la pagina.
    pub fn restore_same_document(&mut self, page: PageId, doc: DocumentId, url: &Url, index: u32, history: rsm_protocol::HistoryView, by: Traversal) -> bool {
        let Some(p) = self.pages.get_mut(&page).filter(|p| p.doc == doc) else { return false };
        if let Some(c) = p.ctx.as_mut() {
            c.url = url.clone();
        }
        self.page_address_changed(page);
        self.send_page(
            page,
            ToRenderer::RestoreSameDocument {
                page,
                doc,
                url: url.as_str().into(),
                index,
                history: Box::new(history),
                user: by.user,
                cancelable: by.cancelable,
            },
        )
    }

    /// El recorrido se cancelo: la direccion del documento vuelve a ser `url`.
    pub fn restore_canceled(&mut self, page: PageId, url: &Url) {
        if let Some(c) = self.pages.get_mut(&page).and_then(|p| p.ctx.as_mut())
            && c.may_become(url)
        {
            c.url = url.clone();
            self.page_address_changed(page);
        }
    }

    /// Fin y tamanos del cuerpo del documento (Navigation Timing), antes de `document_end`.
    pub fn document_timing(&mut self, page: PageId, doc: DocumentId, body: &rsm_net::BodyTiming) {
        let body = crate::timing::body_timing(body, false);
        self.send_page(page, ToRenderer::DocumentTiming { page, doc, body });
    }

    pub fn document_end(&mut self, page: PageId, doc: DocumentId, error: Option<NetErrorCode>) {
        self.send_page(page, ToRenderer::DocumentEnd { page, doc, error });
    }

    pub fn input(&mut self, page: PageId, mut event: InputEvent) {
        event.fit();
        if let InputEvent::Key { key, pressed: true, mods, .. } = event
            && self.system_media_keys
            && (0xB0..=0xB3).contains(&key)
        {
            event = InputEvent::SystemMediaKey { key, mods };
        }
        let mut deferred = std::mem::take(&mut self.deferred);
        let routed = self.route_input(page, &event, &mut deferred);
        self.deferred = deferred;
        if routed {
            return;
        }
        if let Some(p) = self.pages.get_mut(&page)
            && matches!(
                event,
                InputEvent::MouseDown { .. } | InputEvent::Key { pressed: true, .. } | InputEvent::SystemMediaKey { .. } | InputEvent::Text { .. }
            )
            && p.sees_current()
        {
            (p.last_input, p.activated) = (Some(Instant::now()), Some(p.doc));
        }
        self.send_input(page, event);
    }

    /// El documento nuevo lleva demasiado sin pintar: el anterior se quita de la vista y lo que haga
    /// el usuario va ya al nuevo. Una pestana no lo ignora para siempre.
    fn drop_held_content(&mut self, now: Instant, out: &mut Vec<PageEvent>) {
        let late = |p: &PageState| p.holding.is_some_and(|since| now.duration_since(since) >= self.cfg.first_paint_hold);
        let pages: Vec<PageId> = self.pages.iter().filter(|(_, p)| late(p)).map(|(&id, _)| id).collect();
        for page in pages {
            let Some(p) = self.pages.get_mut(&page) else { continue };
            (p.shown, p.holding, p.drawn) = (0, None, false);
            p.videos.clear();
            p.gl.clear();
            p.cover.get_mut().unwrap_or_else(|e| e.into_inner()).reset();
            // En blanco y del mismo tamano: los fotogramas del nuevo se copian encima.
            let Some(c) = &p.content else {
                // Aun sin superficie propia: basta que la aplicacion deje de ensenar lo anterior.
                out.push(PageEvent::Frame { page, damage: Vec::new() });
                continue;
            };
            let (width, height) = (c.width, c.height);
            p.content = rsm_gfx::Image::new(width, height, vec![0xff; width as usize * height as usize * 4]);
            self.frame_painted(page, vec![Rect::new(0, 0, width as i32, height as i32)], out);
        }
    }

    /// En el sitio de `page` se sigue viendo lo ultimo de otra cosa (otra pagina, o lo que habia
    /// antes de restaurarla): lo que haga el usuario no es para ella hasta que pinte, o venza
    /// `first_paint_hold`.
    pub fn hold_input(&mut self, page: PageId) {
        if let Some(p) = self.pages.get_mut(&page).filter(|p| p.shown != p.doc) {
            p.holding = Some(Instant::now());
        }
    }

    /// Documento del ultimo fotograma recibido de `page`: el que el usuario ve.
    pub fn painted_doc(&self, page: PageId) -> Option<DocumentId> {
        self.pages.get(&page).map(|p| p.shown).filter(|&d| d != 0)
    }

    pub(crate) fn send_input(&mut self, page: PageId, event: InputEvent) {
        let Some(p) = self.pages.get_mut(&page) else { return };
        if matches!(event, InputEvent::Wheel { precise: false, mods, .. } if mods.ctrl) {
            p.zoom_wheels = p.zoom_wheels.saturating_add(1).min(32);
        }
        // El que ve mientras el actual no pinta; despues, el actual.
        let doc = if p.holding.is_some() { p.shown } else { p.doc };
        // El raton que se va y el cambio de foco no son algo que el usuario espere ver atendido.
        let awaited = !matches!(event, InputEvent::MouseLeave {} | InputEvent::Focus { .. });
        self.send_page(page, ToRenderer::Input { page, doc, event });
        if awaited {
            self.watch_input(page);
        }
    }

    /// Si de la pagina de pestana `top` se vigila que atienda: a la vista en una ventana en primer
    /// plano.
    fn watched(&self, top: PageId) -> bool {
        self.pages.get(&top).is_some_and(|p| p.visible && !p.background_window)
    }

    /// Acaba de salir entrada para `page`: detras va un `Ping` cuyo `Pong` la confirma (ver
    /// [`Unacked`]). Los procesos que solo alojan marcos ya se vigilan con latidos, y los que no
    /// han saludado tienen el plazo del saludo.
    fn watch_input(&mut self, page: PageId) {
        let top = self.top_of(page);
        if !self.watched(top) {
            return;
        }
        let Some(host) = self.pages.get(&page).map(|p| p.host) else { return };
        if self.only_hosts_frames(host) {
            return;
        }
        let Some(h) = self.hosts.get_mut(&host).filter(|h| h.hello) else { return };
        match &mut h.unacked {
            Some(u) => u.more = true,
            None => {
                h.seq = h.seq.wrapping_add(1);
                h.unacked = Some(Unacked::new(top, h.seq, Instant::now()));
                let _ = delivery::post(&h.chan, &ToRenderer::Ping { seq: h.seq });
            }
        }
    }

    /// La ventana de `page` esta o no en primer plano: en segundo plano no se vigila que atienda.
    pub fn set_window_focused(&mut self, page: PageId, focused: bool) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.background_window = !focused;
        }
        self.sw_focus(page);
    }

    /// El usuario prefiere esperar a la pagina que no responde: se vuelve a contar desde ahora, y
    /// si sigue sin contestar se le preguntara otra vez.
    pub fn keep_waiting(&mut self, page: PageId, out: &mut Vec<PageEvent>) {
        let Some(host) = self.pages.get(&page).map(|p| p.host) else { return };
        let Some(h) = self.hosts.get_mut(&host) else { return };
        let now = Instant::now();
        h.hung = false;
        h.silence = Silence::new(now);
        if let Some(u) = &mut h.unacked {
            u.restart(now);
        }
        self.emit_hung(host, false, out);
    }

    pub fn resize(&mut self, page: PageId, width: u32, height: u32, scale: f32) {
        let Some(p) = self.pages.get_mut(&page) else { return };
        let (width, height) = (width.clamp(1, rsm_protocol::MAX_SIDE), height.clamp(1, rsm_protocol::MAX_SIDE));
        let scale = scale.clamp(limits::MIN_SCALE, limits::MAX_SCALE);
        if p.width == width && p.height == height && p.scale == scale {
            return;
        }
        let size_changed = p.width != width || p.height != height;
        p.width = width;
        p.height = height;
        p.scale = scale;
        let visible = p.visible;
        self.send_page(page, ToRenderer::Resize { page, width, height, scale });
        if visible && size_changed {
            self.make_surface(page);
        }
        self.tab_changed(page);
    }

    pub fn set_visible(&mut self, page: PageId, visible: bool) {
        let Some(p) = self.pages.get_mut(&page) else { return };
        if p.visible == visible {
            return;
        }
        p.visible = visible;
        if !visible {
            p.surface = None;
            p.content = None;
            // Ya no se ve ningun documento suyo.
            (p.shown, p.holding) = (0, None);
        }
        let host = p.host;
        self.media.set_page_visible(page, visible);
        self.send_page(page, ToRenderer::Visibility { page, visible });
        if visible {
            self.make_surface(page);
        }
        self.update_priority(host);
        self.tab_changed(page);
        self.sw_focus(page);
        self.location_update();
        self.gamepads_update();
    }

    pub fn find(&mut self, page: PageId, find_id: u32, text: &str, forward: bool, match_case: bool, find_next: bool) {
        let text: String = text.chars().take(limits::MAX_FIND_TEXT / 4).collect();
        self.send_page(page, ToRenderer::Find { page, find_id, text, forward, match_case, find_next });
    }

    pub fn stop_find(&mut self, page: PageId, action: StopFindAction) {
        self.send_page(page, ToRenderer::StopFind { page, action });
    }

    pub fn set_zoom(&mut self, page: PageId, factor: f32) {
        let factor = factor.clamp(limits::MIN_ZOOM, limits::MAX_ZOOM);
        if let Some(p) = self.pages.get_mut(&page) {
            p.zoom = factor;
        }
        self.send_page(page, ToRenderer::Zoom { page, factor });
        self.tab_changed(page);
    }

    /// El boton de parar: la pagina y sus marcos dejan de cargar.
    pub fn stop(&mut self, page: PageId) {
        self.send_page(page, ToRenderer::Stop { page });
        self.stop_frames(page, 0);
    }

    /// Orden `js` del modo de prueba: el renderer evalua `code` en el documento activo.
    pub fn test_eval(&mut self, page: PageId, code: &str) {
        if code.len() <= rsm_protocol::limits::MAX_TEST_CODE {
            self.send_page(page, ToRenderer::TestEval { page, code: code.to_string() });
        }
    }

    pub fn permission_reply(&mut self, page: PageId, request: RequestId, granted: bool) {
        self.send_page(page, ToRenderer::PermissionReply { page, request, granted: Some(granted) });
    }

    /// El usuario cerro la pregunta sin contestarla: la pagina la ve sin decidir.
    pub fn permission_dismiss(&mut self, page: PageId, request: RequestId) {
        self.send_page(page, ToRenderer::PermissionReply { page, request, granted: None });
    }

    /// Memoria de cada renderer.
    pub fn memory_report(&self) -> Vec<ProcessInfo> {
        let mut v: Vec<ProcessInfo> = self
            .hosts
            .values()
            .map(|h| {
                let m = h.process.memory_usage().ok();
                ProcessInfo {
                    pid: h.process.pid(),
                    site: match &h.key.within {
                        Some(top) => format!("{} en {top}", h.key.site),
                        None => h.key.site.clone(),
                    },
                    pages: h.pages.len(),
                    private_bytes: m.as_ref().map_or(0, |m| m.private_bytes),
                    working_set: m.as_ref().map_or(0, |m| m.working_set),
                }
            })
            .collect();
        v.sort_by_key(|p| p.pid);
        v
    }

    /// Veces que el vigilante devolvio la prioridad normal al proceso de `page` (pruebas).
    pub fn priority_restores(&self, page: PageId) -> u32 {
        self.pages.get(&page).and_then(|p| self.hosts.get(&p.host)).map_or(0, |h| h.restores)
    }

    /// Si el proceso de `page` esta en segundo plano, segun el navegador (pruebas).
    pub fn page_in_background(&self, page: PageId) -> Option<bool> {
        self.pages.get(&page).and_then(|p| self.hosts.get(&p.host)).and_then(|h| h.background)
    }

    /// Prioridad (`true`: segundo plano) que tenia el proceso de `page` cuando se le mando la
    /// pagina (pruebas).
    pub fn background_at_create(&self, page: PageId) -> Option<bool> {
        self.pages.get(&page).and_then(|p| p.background_at_create)
    }

    /// El renderer de `page` esta en segundo plano (diagnostico y pruebas).
    pub fn in_background(&self, page: PageId) -> bool {
        self.pages.get(&page).and_then(|p| self.hosts.get(&p.host)).is_some_and(|h| h.background == Some(true))
    }

    /// Si el proceso de `page` tiene la prioridad devuelta y aun no ha respondido (pruebas).
    pub fn priority_boosted(&self, page: PageId) -> bool {
        self.pages.get(&page).and_then(|p| self.hosts.get(&p.host)).is_some_and(|h| h.boosted)
    }

    /// Renderers con paginas: los que se retiran tras cerrar la ultima no cuentan.
    pub fn process_count(&self) -> usize {
        self.hosts.values().filter(|h| h.retiring.is_none()).count()
    }

    /// Renderers en retirada, que aun pueden enviar lo de sus paginas cerradas (pruebas).
    #[doc(hidden)]
    pub fn retiring_count(&self) -> usize {
        self.hosts.values().filter(|h| h.retiring.is_some()).count()
    }

    /// Se cierra el perfil (la ultima ventana de incognito): corta sus peticiones con
    /// `keepalive` en vuelo, olvida lo que aun podian enviar sus documentos retirados (ver
    /// [`Self::forget_retired`]) y termina ya sus renderers en retirada, que ninguna pagina de una
    /// sesion nueva debe reutilizar. De incognito olvida ademas lo elegido sobre scripts.
    pub fn close_profile_requests(&mut self, incognito: bool) {
        self.keepalive.close_profile(incognito);
        self.forget_retired(incognito);
        if incognito {
            self.scripts.forget_incognito();
            self.sw_close_incognito();
            self.shared_clear(true, |_, _| true);
        }
        let ids: Vec<u32> = self.hosts.iter().filter(|(_, h)| h.key.incognito == incognito && h.retiring.is_some()).map(|(&id, _)| id).collect();
        for id in ids {
            self.shutdown_host(id);
        }
    }

    /// Lo que los documentos retirados y las paginas cerradas del perfil aun podian enviar
    /// (escrituras y `keepalive`) ya no sale: el perfil se cerro o se borraron sus datos.
    pub fn forget_retired(&mut self, incognito: bool) {
        self.closed.forget(incognito);
        self.keepalive.forget_queued(incognito);
        for p in self.pages.values_mut().filter(|p| p.net.incognito == incognito) {
            p.retired = None;
        }
    }

    /// Peticiones en curso del documento de `page` (diagnostico y pruebas).
    pub fn page_fetches(&self, page: PageId) -> usize {
        self.pages.get(&page).map_or(0, |p| p.fetches.len())
    }

    /// Hilos de peticion vivos de `page` y de su renderer (diagnostico y pruebas).
    pub fn fetch_threads(&self, page: PageId) -> (usize, usize) {
        let p = self.pages.get(&page);
        let h = p.and_then(|p| self.hosts.get(&p.host));
        (p.map_or(0, |p| p.fetch_threads.live()), h.map_or(0, |h| h.fetch_threads.live()))
    }

    /// Avisos recibidos de renderers parados en algo que les da el navegador (diagnostico y
    /// pruebas).
    #[doc(hidden)]
    pub fn waited_notices(&self) -> u64 {
        self.waited_notices
    }

    /// Peticiones con `keepalive` en vuelo (diagnostico y pruebas).
    pub fn keepalive_in_flight(&self) -> usize {
        self.keepalive.in_flight()
    }

    /// Termina todos los renderers.
    pub fn shutdown(&mut self) {
        self.keepalive.close_profile(false);
        self.keepalive.close_profile(true);
        let ids: Vec<u32> = self.hosts.keys().copied().collect();
        for id in ids {
            self.shutdown_host(id);
        }
        self.pages.clear();
        self.sw_shutdown();
    }

    /// Espera mensajes sin bucle de ventanas (pruebas).
    pub fn wait(&self, timeout: Duration) {
        self.inbox.wait(timeout);
    }

    /// Procesa mensajes pendientes y la vigilancia periodica.
    pub fn poll(&mut self, out: &mut Vec<PageEvent>) {
        out.append(&mut self.deferred);
        self.idb.tick();
        self.pump_storage(out);
        self.retry_gl(out);
        let msgs = self.inbox.drain(MAX_MESSAGES_PER_POLL);
        for m in msgs {
            match m {
                HostMsg::Renderer { host, msg } => {
                    if let Some(h) = self.hosts.get(&host) {
                        h.counters.pending.fetch_sub(1, Ordering::AcqRel);
                    }
                    match msg {
                        Ok(data) => self.on_message(host, &data, out),
                        Err(e) => self.on_channel_error(host, e, out),
                    }
                }
                HostMsg::Gl { gid, data } => self.on_gl_reply(gid, data, out),
                HostMsg::Media(media::HubEvent::Audible { page, audible }) => {
                    if self.pages.contains_key(&page) {
                        self.page_audible(page, audible, out);
                    }
                }
                HostMsg::Media(media::HubEvent::Frame { page }) => {
                    // La ventana flotante se pinta aunque la pagina no se vea.
                    if self.pages.get(&page).is_some_and(|p| p.visible && !p.videos.is_empty()) || self.pip.shows(page) {
                        out.push(PageEvent::VideoFrame { page });
                    }
                }
                HostMsg::Media(media::HubEvent::Formats(_)) => {
                    // Cada renderer, los del proceso de GPU de su perfil.
                    // Sin renderers de incognito no se arranca su proceso de GPU.
                    let any_incognito = self.hosts.values().any(|h| h.key.incognito);
                    let formats = [false, true].map(|incognito| (!incognito || any_incognito).then(|| self.media.renderer_formats(incognito)).flatten());
                    for h in self.hosts.values() {
                        if let Some(f) = &formats[usize::from(h.key.incognito)] {
                            let _ = delivery::post(&h.chan, &ToRenderer::MediaFormats { formats: f.names().to_vec() });
                        }
                    }
                }
                HostMsg::KeepaliveDone(id) => {
                    self.keepalive.done(id);
                    self.start_queued();
                }
                HostMsg::Passkey { token, result } => self.on_passkey_done(token, result),
                HostMsg::PasskeyAvailable { private, available } => self.on_passkey_available(private, available),
                HostMsg::Location { generation, result } => self.on_location(generation, result),
                HostMsg::Pads { generation, snapshot } => self.on_pads(generation, snapshot),
                HostMsg::FetchDone { page, request, id } => {
                    if let Some(p) = self.pages.get_mut(&page)
                        && p.fetches.get(&request).is_some_and(|f| f.id == id)
                    {
                        p.fetches.remove(&request);
                    }
                    // Si su documento se fue y seguia, libera su sitio.
                    self.keepalive.done(id);
                    self.start_queued();
                }
                HostMsg::Frame { frame, nav, ev } => self.on_frame_event(frame, nav, ev, out),
                HostMsg::SwFetched { token, result } => self.sw_fetched(token, result),
                HostMsg::SwFeed { key, feed } => self.sw_feed(key, feed),
            }
        }
        if !self.inbox.is_empty() {
            // Quedan mensajes: otra vuelta del bucle.
            self.inbox.wake();
        }
        self.housekeeping(out);
        self.location_report(out);
        self.sw_tick();
        self.return_credits();
    }

    fn on_channel_error(&mut self, host: u32, e: String, out: &mut Vec<PageEvent>) {
        let Some(h) = self.hosts.get(&host) else { return };
        if h.counters.flooded.load(Ordering::Acquire) {
            return self.violation(host, e, out);
        }
        let code = h.process.wait(Some(Duration::from_millis(500))).ok().flatten();
        // Solo la clase del mensaje: nada de lo que llevaba.
        if let Some(kind) = code.and_then(ToRenderer::unreadable_kind) {
            eprintln!("rsmium: renderer {host}: no pudo leer un mensaje del navegador ({kind})");
        }
        let reason = if code == Some(rsm_sys_job_memory_code()) { GoneReason::OutOfMemory } else { GoneReason::Crashed(code) };
        self.kill_host(host, reason, out);
    }

    fn housekeeping(&mut self, out: &mut Vec<PageEvent>) {
        let now = Instant::now();
        self.before_unload_expired(out);
        self.keepalive.expire(Instant::now());
        self.start_queued();
        self.uploads_tick();
        let mut retired: Vec<u32> = Vec::new();
        for (&id, h) in self.hosts.iter_mut() {
            if let Some(silence) = &mut h.retiring {
                silence.look(now, hang::cpu(&h.process));
                // Se le mata sin preguntar: no gastar CPU no basta.
                if silence.lost(self.cfg.hang_timeout, self.cfg.hang_cap) {
                    retired.push(id);
                }
            }
        }
        for id in retired {
            self.shutdown_host(id);
        }
        self.expire_frame_priorities(now);
        let mut hung_change: Vec<(u32, bool)> = Vec::new();
        let mut abandoned = Vec::new();
        let asking = self.hosts_in_dialog();
        let frames_only: Vec<u32> = self.hosts.keys().copied().filter(|&id| self.only_hosts_frames(id)).collect();
        for (&id, h) in self.hosts.iter_mut() {
            // Esperando al usuario: no puede contestar; el plazo cuenta desde que conteste el.
            if asking.contains(&id) {
                h.silence = Silence::new(now);
                if let Some((seq, _)) = h.ping {
                    h.ping = Some((seq, now));
                }
                if let Some(u) = &mut h.unacked {
                    u.restart(now);
                }
                continue;
            }
            let frame_only = frames_only.contains(&id);
            // Ademas de quien solo aloja marcos, recibe latidos la pestana en segundo plano: con
            // prioridad ociosa puede quedarse sin CPU, y es lo unico que se la devuelve. No se avisa de ella.
            let idle_tab = !frame_only && (h.background == Some(true) || h.boosted);
            if !frame_only && !idle_tab {
                h.ping = None;
            }
            // Entrada sin confirmar: a la pagina de una pestana solo se la vigila asi.
            if let Some(u) = &mut h.unacked {
                if !self.pages.contains_key(&u.page) {
                    (h.unacked, h.hung) = (None, false);
                } else if self.pages.get(&u.page).is_some_and(|p| p.visible && !p.background_window) {
                    match u.look(now, self.cfg.input_hang_timeout, self.cfg.hang_probe_timeout) {
                        Verdict::Probe => {
                            h.seq = h.seq.wrapping_add(1);
                            u.probed(h.seq);
                            let _ = delivery::post(&h.chan, &ToRenderer::Ping { seq: h.seq });
                        }
                        Verdict::Hung if !h.hung => {
                            h.hung = true;
                            hung_change.push((id, true));
                        }
                        _ => {}
                    }
                } else if !h.hung {
                    // Oculta o en segundo plano: no se vigila. Ya avisada, se espera su respuesta.
                    h.unacked = None;
                }
            }
            // Sin Hello (arrancando) o sin respuesta al ultimo Ping: fuera de plazo (`overdue`) y,
            // ademas, sin que la falta de CPU lo explique (`late`; ver [`Silence::hung`]). Quien solo
            // aloja marcos moriria sin preguntar a nadie, y quien no saluda no ha hecho nada aun:
            // para ellos no gastar CPU no basta (ver [`Silence::lost`]).
            let limit = if h.hello { self.cfg.hang_timeout } else { self.cfg.hang_timeout * 2 };
            let waiting = !h.hello || h.ping.is_some();
            if waiting {
                h.silence.look(now, hang::cpu(&h.process));
            }
            let patient = !h.hello || frame_only;
            let given_up = if patient { h.silence.lost(limit, self.cfg.hang_cap) } else { h.silence.hung(limit) };
            let (overdue, late) = (waiting && h.silence.overdue(limit), waiting && given_up);
            if overdue && !h.hung && !h.boosted && h.boost_ok && h.background == Some(true) {
                // En segundo plano (prioridad ociosa) un proceso sano puede no recibir CPU mientras
                // el equipo esta ocupado: no es un bloqueo. Vuelve a prioridad normal y el plazo
                // empieza de nuevo, una sola vez por espera; al responder recupera la de segundo
                // plano. Si tampoco responde asi, esta colgado.
                h.boosted = true;
                h.restores += 1;
                h.background = Some(false);
                let _ = h.process.set_background(false);
                h.silence = Silence::new(now);
                if let Some((seq, _)) = h.ping {
                    h.ping = Some((seq, now));
                }
                continue;
            }
            if !h.hello {
                if late && !h.hung {
                    h.hung = true;
                    hung_change.push((id, true));
                }
                continue;
            }
            match h.ping {
                Some(_) if late && idle_tab => {
                    // Ni con la prioridad devuelta: vuelve a la suya y no se le sube otra vez hasta
                    // que responda a tiempo.
                    h.ping = None;
                    if h.boosted {
                        (h.boosted, h.boost_ok) = (false, false);
                        abandoned.push(id);
                    }
                }
                Some(_) if late && !h.hung => {
                    h.hung = true;
                    hung_change.push((id, true));
                }
                None if (frame_only || idle_tab) && now.duration_since(h.last_ping) >= self.cfg.ping_interval => {
                    h.seq = h.seq.wrapping_add(1);
                    h.ping = Some((h.seq, now));
                    h.last_ping = now;
                    h.silence = Silence::new(now);
                    let _ = delivery::post(&h.chan, &ToRenderer::Ping { seq: h.seq });
                }
                _ => {}
            }
        }
        for id in abandoned {
            self.update_priority(id);
        }
        for (id, hung) in hung_change {
            if hung && self.only_hosts_frames(id) {
                // Nadie puede decidir por un marco colgado: se termina y queda vacio.
                self.kill_host(id, frames::hung_reason(), out);
                continue;
            }
            self.emit_hung(id, hung, out);
            // Ya se sabe que esta colgado: la prioridad subida no sirvio y vuelve a la que le toca.
            // Estaba ocupado, no sin CPU: no se le vuelve a subir hasta que responda a tiempo.
            if let Some(h) = self.hosts.get_mut(&id) {
                if h.boosted {
                    h.boost_ok = false;
                }
                h.boosted = false;
            }
            self.update_priority(id);
        }
        // Una pagina que no contesta a la orden de congelarse no se queda en la cache.
        let mut unanswered: Vec<PageId> = Vec::new();
        for (&id, p) in self.pages.iter_mut() {
            if let Frozen::Asked(silence) = &mut p.frozen {
                silence.look(now, self.hosts.get(&p.host).and_then(|h| hang::cpu(&h.process)));
                if silence.hung(self.cfg.freeze_timeout) {
                    unanswered.push(id);
                }
            }
        }
        for page in unanswered {
            if let Some(p) = self.pages.get_mut(&page) {
                // Sigue sin poder abrir medios hasta que el navegador la cierre.
                p.frozen = Frozen::Yes;
            }
            out.push(PageEvent::Frozen { page, ok: false });
        }
        if now.duration_since(self.last_memory_check) >= Duration::from_secs(2) {
            self.last_memory_check = now;
            self.media.housekeeping(now);
            let over: Vec<u32> = self
                .hosts
                .iter()
                .filter(|(_, h)| h.process.memory_usage().is_ok_and(|m| m.private_bytes > self.cfg.soft_memory_limit))
                .map(|(&id, _)| id)
                .collect();
            for id in over {
                self.kill_host(id, GoneReason::OutOfMemory, out);
            }
        }
        self.drop_held_content(now, out);
        self.evict_unread(out);
    }

    /// Lo que el contexto de un documento nuevo dice sobre el bloqueo de su sitio vale para lo
    /// que ese documento pida despues, aunque la regla cambie mientras esta abierto.
    pub(crate) fn note_data_blocked(&mut self, page: PageId, context: &ToRenderer) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.data_blocked = matches!(context, ToRenderer::ScriptContext { data_blocked: true, .. });
        }
    }

    fn emit_hung(&mut self, host: u32, hung: bool, out: &mut Vec<PageEvent>) {
        if let Some(h) = self.hosts.get(&host) {
            for &page in h.pages.iter().filter(|p| !self.is_frame_page(**p) && !self.is_hidden_page(**p)) {
                out.push(PageEvent::Unresponsive { page, hung });
            }
        }
    }

    fn on_message(&mut self, host_id: u32, data: &[u8], out: &mut Vec<PageEvent>) {
        let Some(h) = self.hosts.get_mut(&host_id) else { return };
        let msg = match ToBrowser::decode(data) {
            Ok(m) => m,
            Err(e) => return self.violation(host_id, format!("mensaje invalido: {e}"), out),
        };
        // Ritmo de mensajes. Los de ventana y puerto los acota su control de flujo (una pagina
        // puede mandarse miles seguidos a otra ventana, como en los navegadores).
        let now = Instant::now();
        // Los envios de WebSocket, los avisos de lo leido de un cuerpo (uno por trozo de una
        // descarga) y lo de service workers (una pagina y su worker se pueden cruzar miles de
        // mensajes) tienen su cupo, mas holgado: el de WebSocket esta por encima del de cada
        // conexion (`sockets`), que falla a la vista antes de que caiga el renderer.
        let (burst, rate) = (self.cfg.message_burst, self.cfg.message_rate);
        let within = match msg {
            ToBrowser::PostMessage { .. }
            | ToBrowser::PortMessage { .. }
            | ToBrowser::MessagePart { .. }
            | ToBrowser::BodyLater {}
            | ToBrowser::MessageBody { .. }
            | ToBrowser::Broadcast { op: BroadcastOp::Post { .. } | BroadcastOp::Delivered { .. }, .. } => true,
            ToBrowser::WsSend { .. } | ToBrowser::NetRead { .. } | ToBrowser::ServiceWorker { .. } | ToBrowser::UploadChunk { .. } => {
                h.bulk_quota.take(now, burst.saturating_mul(4), rate.saturating_mul(20))
            }
            _ => h.quota.take(now, burst, rate),
        };
        if !within {
            return self.violation(host_id, "demasiados mensajes por segundo".into(), out);
        }
        if !h.hello {
            return match msg {
                ToBrowser::Hello { version } if version == PROTOCOL_VERSION => {
                    h.hello = true;
                    h.boosted = false;
                    h.last_ping = now;
                    h.silence = Silence::new(now);
                    let was_hung = std::mem::take(&mut h.hung);
                    // Si se le subio la prioridad para arrancar, vuelve a la que le toca.
                    self.update_priority(host_id);
                    if was_hung {
                        self.emit_hung(host_id, false, out);
                    }
                }
                _ => self.violation(host_id, "primer mensaje distinto de Hello".into(), out),
            };
        }
        match msg {
            ToBrowser::Hello { .. } => self.violation(host_id, "Hello repetido".into(), out),
            ToBrowser::Pong { seq } if h.retire_seq == Some(seq) && h.pages.is_empty() => {
                // Ya llego todo lo de sus paginas cerradas, salvo los datos que esperen sitio.
                h.drained = true;
                self.retire_if_drained(host_id);
            }
            ToBrowser::Pong { seq } if h.unacked.as_ref().is_some_and(|u| u.answers(seq)) => {
                let was_hung = std::mem::take(&mut h.hung);
                // Si detras llego mas entrada, se sigue vigilando hasta que la confirme.
                if let Some(u) = h.unacked.take().filter(|u| u.more) {
                    h.seq = h.seq.wrapping_add(1);
                    h.unacked = Some(Unacked::new(u.page, h.seq, now));
                    let _ = delivery::post(&h.chan, &ToRenderer::Ping { seq: h.seq });
                }
                if was_hung {
                    self.emit_hung(host_id, false, out);
                }
            }
            // Parado en algo que le tiene que dar el navegador: nada de eso es culpa de la pagina.
            ToBrowser::Waited {} => {
                self.waited_notices += 1;
                h.silence = Silence::new(now);
                if let Some(s) = &mut h.retiring {
                    *s = Silence::new(now);
                }
                if let Some(u) = h.unacked.as_mut().filter(|_| !h.hung) {
                    u.restart(now);
                }
            }
            ToBrowser::Pong { seq } => {
                let mut w = Watch { ping: h.ping, boosted: h.boosted, boost_ok: h.boost_ok, hung: h.hung };
                if let Some(was_hung) = w.pong(seq, now, self.cfg.hang_timeout) {
                    (h.ping, h.boosted, h.boost_ok, h.hung) = (w.ping, w.boosted, w.boost_ok, w.hung);
                    if was_hung {
                        self.emit_hung(host_id, false, out);
                    }
                    self.update_priority(host_id);
                }
            }
            ToBrowser::FontRequest { file } => {
                h.font_requests += 1;
                if h.font_requests > self.cfg.max_font_requests {
                    let _ = delivery::post(&h.chan, &ToRenderer::FontData { file, shared: None, frozen: false });
                } else {
                    self.font_server.request(file, h.process.clone(), h.chan.clone());
                }
            }
            ToBrowser::MessagePart { page, doc, first, data } => {
                if let Err(e) = self.on_message_part(host_id, (page, doc), first, data.0) {
                    self.violation(host_id, e.into(), out);
                }
            }
            ToBrowser::BodyLater {} => {
                if h.routes.len() >= limits::MAX_ANNOUNCED || std::mem::replace(&mut h.announcing, true) {
                    self.violation(host_id, "demasiados mensajes anunciados".into(), out);
                }
            }
            ToBrowser::MessageBody { page, doc, data } => {
                if let Err(e) = self.on_message_body(host_id, (page, doc), data.0) {
                    self.violation(host_id, e.into(), out);
                }
            }
            m @ (ToBrowser::PostMessage { .. } | ToBrowser::PortMessage { .. } | ToBrowser::Broadcast { op: BroadcastOp::Post { .. }, .. }) if h.announcing => {
                h.announcing = false;
                self.on_announced(host_id, m, out);
            }
            m @ (ToBrowser::PostMessage { .. }
            | ToBrowser::PortMessage { .. }
            | ToBrowser::Broadcast { op: BroadcastOp::Post { .. }, .. }
            | ToBrowser::SharedWorker { source: Some(_), .. }) => match self.whole_message(host_id, m) {
                Ok((m, credit)) => self.on_page_message(host_id, m, Some(credit), out),
                Err(e) => self.violation(host_id, e.into(), out),
            },
            // Los envios de WebSocket ocupan la ventana hasta que se atienden.
            ToBrowser::WsSend { ref data, .. } => match self.accounts.receive(host_id, data.0.len() + rsm_protocol::limits::MESSAGE_COST, 1) {
                Some(credit) => self.on_page_message(host_id, msg, Some(credit), out),
                None => self.violation(host_id, IGNORES_WINDOW.into(), out),
            },
            m => self.on_page_message(host_id, m, None, out),
        }
    }

    /// Un envio cuyos datos esperan sitio en la ventana: a donde va se decide ya.
    fn on_announced(&mut self, host_id: u32, m: ToBrowser, out: &mut Vec<PageEvent>) {
        let (page, doc) = match &m {
            ToBrowser::PostMessage { page, doc, data, ports, .. } | ToBrowser::PortMessage { page, doc, data, ports, .. }
                if data.0.is_empty() && ports.is_empty() =>
            {
                (*page, *doc)
            }
            ToBrowser::Broadcast { page, doc, op: BroadcastOp::Post { data, .. }, .. } if data.0.is_empty() => (*page, *doc),
            _ => return self.violation(host_id, "anuncio de mensaje mal formado".into(), out),
        };
        let current = match self.pages.get(&page) {
            Some(p) if p.host == host_id => p.doc == doc,
            None if self.hosts.get(&host_id).is_some_and(|h| h.closed_pages.contains(&page)) => false,
            _ => return self.violation(host_id, format!("pagina {page} ajena"), out),
        };
        let route = match m {
            _ if !current => frames::Route::Nowhere,
            ToBrowser::PostMessage { target, target_origin, .. } => self.post_route(page, &target, &target_origin, &[]),
            ToBrowser::PortMessage { port, .. } => self.port_route(page, port, &[]),
            ToBrowser::Broadcast { ctx, op: BroadcastOp::Post { channel, .. }, .. } => {
                let targets = self.coord.targets(crate::coord::Client { host: host_id, page, doc, ctx }, channel);
                frames::Route::Broadcast { targets }
            }
            _ => frames::Route::Nowhere,
        };
        if let Some(h) = self.hosts.get_mut(&host_id) {
            h.routes.push_back(((page, doc), route));
        }
    }

    /// Los datos del anuncio mas antiguo: van a donde se decidio entonces, este o no ya el
    /// documento que los mando.
    fn on_message_body(&mut self, host_id: u32, of: (PageId, DocumentId), mut data: Vec<u8>) -> Result<(), &'static str> {
        let Some(h) = self.hosts.get_mut(&host_id) else { return Ok(()) };
        let route = h.routes.pop_front().filter(|r| r.0 == of).ok_or("datos de un mensaje sin anuncio")?.1;
        let parts = h.parts.take();
        // Sigue enviando: no esta colgado.
        if let Some(s) = h.retiring.as_mut() {
            *s = Silence::new(Instant::now());
        }
        let mut credit = self.accounts.receive(host_id, data.len() + rsm_protocol::limits::MESSAGE_COST, 1).ok_or(IGNORES_WINDOW)?;
        if let Some((at, whole, held)) = parts {
            if at != of || !data.is_empty() {
                return Err("trozo de mensaje fuera de sitio");
            }
            data = whole;
            credit.absorb(held);
        }
        if matches!(route, frames::Route::Frame { .. } | frames::Route::Port { .. }) && !rsm_webapi::validate_message(&data, 0) {
            return Err("mensaje entre ventanas mal formado");
        }
        self.send_route(host_id, route, Bytes(data), Some(credit));
        self.retire_if_drained(host_id);
        Ok(())
    }

    fn retire_if_drained(&mut self, host_id: u32) {
        if self.hosts.get(&host_id).is_some_and(|h| h.drained && h.pages.is_empty() && h.routes.is_empty()) {
            self.shutdown_host(host_id);
        }
    }

    /// Trozo de un mensaje de ventana o puerto: se junta con los demas hasta que llegue este.
    fn on_message_part(&mut self, host_id: u32, of: (PageId, DocumentId), first: bool, data: Vec<u8>) -> Result<(), &'static str> {
        let credit = self.accounts.receive(host_id, data.len(), 0).ok_or(IGNORES_WINDOW)?;
        let Some(h) = self.hosts.get_mut(&host_id) else { return Ok(()) };
        if first {
            h.parts = Some((of, data, credit));
            return Ok(());
        }
        match &mut h.parts {
            Some((at, buf, held)) if *at == of && buf.len() + data.len() <= rsm_protocol::limits::MAX_WINDOW_MESSAGE => {
                buf.extend_from_slice(&data);
                held.absorb(credit);
                Ok(())
            }
            _ => Err("trozo de mensaje fuera de sitio"),
        }
    }

    /// Un `PostMessage`, `PortMessage`, envio de `BroadcastChannel` o `SharedWorker` de un `blob:`
    /// con sus datos enteros (los que iban en trozos) y el sitio de la ventana que ocupa.
    fn whole_message(&mut self, host_id: u32, mut m: ToBrowser) -> Result<(ToBrowser, delivery::Credit), &'static str> {
        // El script de un worker puede ir vacio; un mensaje, no.
        let script = matches!(m, ToBrowser::SharedWorker { .. });
        let (ToBrowser::PostMessage { page, doc, data, .. }
        | ToBrowser::PortMessage { page, doc, data, .. }
        | ToBrowser::Broadcast { page, doc, op: BroadcastOp::Post { data, .. }, .. }
        | ToBrowser::SharedWorker { page, doc, source: Some(data), .. }) = &mut m
        else {
            return Err("no es un mensaje de ventana");
        };
        let mut credit = self.accounts.receive(host_id, data.0.len() + rsm_protocol::limits::MESSAGE_COST, 1).ok_or(IGNORES_WINDOW)?;
        // Los trozos pendientes son de este mensaje o de ninguno.
        let parts = self.hosts.get_mut(&host_id).and_then(|h| h.parts.take());
        if data.0.is_empty() {
            match parts {
                Some((at, whole, held)) if at == (*page, *doc) => {
                    data.0 = whole;
                    credit.absorb(held);
                }
                Some(_) => return Err("trozo de mensaje fuera de sitio"),
                None if script => {}
                None => return Err("mensaje sin datos"),
            }
        }
        if script && data.0.len() > rsm_protocol::limits::MAX_WORKER_SOURCE {
            return Err("script de un SharedWorker demasiado grande");
        }
        Ok((m, credit))
    }

    /// Peticion con `keepalive` (`sendBeacon`) del documento recien retirado de `page`: sale con
    /// lo que el navegador sabia de el, con la misma politica que las demas (contenido mixto, red
    /// local) y sin respuesta al renderer. Fuera de sus topes se ignora.
    fn retired_keepalive(&mut self, host_id: u32, page: PageId, doc: DocumentId, m: ToBrowser) {
        let ToBrowser::Fetch { url, method, headers, body, destination, mode, credentials, cache, redirect, referrer_policy, keepalive: true, csp_src, .. } = m
        else {
            return;
        };
        // De la pagina, o de una ya cerrada.
        let (net, retired) = match self.pages.get_mut(&page) {
            Some(p) => (&p.net, p.retired.as_mut()),
            None => match self.closed.get(host_id, page) {
                Some((n, r)) => (n, Some(r)),
                None => return,
            },
        };
        let size = body.as_ref().map_or(0, |b| b.0.len());
        let incognito = net.incognito;
        let Some((ctx, access, csp)) = retired.and_then(|r| r.keepalive(host_id, doc, size)) else { return };
        let site = Site::from_origin(&ctx.origin);
        // CSP `connect-src` del documento retirado (sus cabeceras) mas las que manda el renderer.
        let own = ctx.network_url().unwrap_or_else(|| ctx.url.clone());
        let lists = crate::csp::lists(csp, destination, csp_src);
        if Url::parse(&url).is_ok_and(|u| !crate::csp::allowed(&lists, &u, &own)) {
            return;
        }
        let Ok(mut req) = broker::build_request(
            ctx,
            &url,
            &method,
            &headers,
            body.map(|b| rsm_net::Body::from(b.0)),
            destination,
            mode,
            credentials,
            cache,
            redirect,
            referrer_policy,
        ) else {
            return;
        };
        if access {
            req.storage_access = Some(Site::from_origin(&ctx.origin));
        }
        req.timeout = Some(keepalive::TIMEOUT);
        if !lists.is_empty() {
            req.redirect_check = Some(crate::csp::redirect_check(lists, own, Arc::new(Mutex::new(None))));
        }
        // Las que hay en vuelo, acotadas por sitio y por perfil; lo que no cabe espera turno (ver
        // [`keepalive`]).
        let queued = keepalive::Queued { host: host_id, site, incognito, size, request: req, client: net.client.clone() };
        self.keepalive.expire(Instant::now());
        self.start_queued();
        if let Some(q) = self.keepalive.admit(queued) {
            self.send_keepalive(q);
        }
    }

    /// Envia una peticion con `keepalive` de un documento retirado.
    fn send_keepalive(&mut self, q: keepalive::Queued) {
        let fetch = q.client.fetch(q.request);
        let id = self.keepalive.start(q.host, q.site, q.incognito, q.size, fetch.canceller());
        let inbox = self.inbox.clone();
        // Nadie espera la respuesta: basta con que la peticion salga; la descarga se corta al
        // llegar la cabecera.
        let spawned = std::thread::Builder::new().name("rsm-keepalive".into()).stack_size(256 << 10).spawn(move || {
            for ev in fetch {
                if !matches!(ev, rsm_net::Event::Progress { .. }) {
                    break;
                }
            }
            inbox.push(HostMsg::KeepaliveDone(id));
        });
        if spawned.is_err() {
            self.keepalive.done(id);
        }
    }

    /// Envia lo que esperaba turno y ya cabe.
    fn start_queued(&mut self) {
        while let Some(q) = self.keepalive.ready() {
            self.send_keepalive(q);
        }
    }

    /// Mensajes de pagina: la pagina debe ser de este renderer y el documento el actual.
    pub(crate) fn on_page_message(&mut self, host_id: u32, mut m: ToBrowser, credit: Option<delivery::Credit>, out: &mut Vec<PageEvent>) {
        use ToBrowser as B;
        // Aparte: su script esta esperando y todos se contestan.
        if let B::Dialog { page, .. } = &m
            && self.is_hidden_page(*page)
        {
            return self.violation(host_id, "dialogo desde un worker".into(), out);
        }
        if matches!(m, B::Dialog { .. }) {
            return self.on_dialog(host_id, m, out);
        }
        if let B::Gl { page, ctx, .. } = &m {
            self.gl_asked(host_id, *page, *ctx);
        }
        let (page, doc) = match &m {
            B::FrameReady { page, .. }
            | B::FrameRequest { page }
            | B::CursorChanged { page, .. }
            | B::ZoomWheel { page, .. }
            | B::FindResult { page, .. }
            | B::CancelFetch { page, .. }
            | B::UploadChunk { page, .. }
            | B::NetRead { page, .. }
            | B::ClipboardPixels { page, .. }
            | B::MediaCommand { page, .. }
            | B::MediaClose { page, .. }
            | B::MediaMse { page, .. }
            | B::VideoLayers { page, .. }
            | B::TextInputState { page, .. } => (*page, None),
            B::TitleChanged { page, doc, .. }
            | B::FaviconChanged { page, doc, .. }
            | B::HoverLink { page, doc, .. }
            | B::Navigate { page, doc, .. }
            | B::ContextMenu { page, doc, .. }
            | B::LoadStateChanged { page, doc, .. }
            | B::GetCookies { page, doc, .. }
            | B::SetCookie { page, doc, .. }
            | B::Storage { page, doc, .. }
            | B::SessionStorage { page, doc, .. }
            | B::Console { page, doc, .. }
            | B::PermissionRequest { page, doc, .. }
            | B::ClipboardWrite { page, doc, .. }
            | B::ClipboardRead { page, doc, .. }
            | B::Fetch { page, doc, .. }
            | B::Preconnect { page, doc, .. }
            | B::MediaOpen { page, doc, .. }
            | B::MediaOpenMse { page, doc, .. }
            | B::AudioOpen { page, doc, .. }
            | B::HistoryGo { page, doc, .. }
            | B::SaveDocument { page, doc }
            | B::Reload { page, doc, .. }
            | B::SameDocumentNavigation { page, doc, .. }
            | B::ScrollPosition { page, doc, .. }
            | B::FormState { page, doc, .. }
            | B::HistoryTraverse { page, doc, .. }
            | B::HistoryTraverseCanceled { page, doc, .. }
            | B::HistoryStop { page, doc, .. }
            | B::HistoryNavigationState { page, doc, .. }
            | B::Frozen { page, doc, .. }
            | B::BeforeUnloadReply { page, doc, .. }
            | B::BeforeUnloadListeners { page, doc, .. }
            | B::MetaPolicy { page, doc, .. }
            | B::FrameNavigate { page, doc, .. }
            | B::FrameSandbox { page, doc, .. }
            | B::FrameDetach { page, doc, .. }
            | B::PostMessage { page, doc, .. }
            | B::Window { page, doc, .. }
            | B::PortMessage { page, doc, .. }
            | B::PortClose { page, doc, .. }
            | B::SharedWorker { page, doc, .. }
            | B::SharedWorkerClosed { page, doc, .. }
            | B::Idb { page, doc, .. }
            | B::Broadcast { page, doc, .. }
            | B::Locks { page, doc, .. }
            | B::Credentials { page, doc, .. }
            | B::Device { page, doc, .. }
            | B::CoordGone { page, doc, .. }
            | B::Cache { page, doc, .. }
            | B::ServiceWorker { page, doc, .. }
            | B::Gl { page, doc, .. }
            | B::FrameRendered { page, doc, .. }
            | B::Fullscreen { page, doc, .. }
            | B::PointerLock { page, doc, .. }
            | B::PictureInPicture { page, doc, .. }
            | B::MediaPanel { page, doc, .. }
            | B::FrameFullscreen { page, doc, .. }
            | B::WsOpen { page, doc, .. }
            | B::WsSend { page, doc, .. }
            | B::WsClose { page, doc, .. }
            | B::WsAbort { page, doc, .. }
            | B::NavigateFrame { page, doc, .. }
            | B::AutofillFocus { page, doc, .. }
            | B::FormSubmitted { page, doc, .. } => (*page, Some(*doc)),
            B::FramePlacements { page, .. } => (*page, None),
            // Ya atendidos (los dialogos, al principio).
            B::Hello { .. }
            | B::Pong { .. }
            | B::Waited { .. }
            | B::FontRequest { .. }
            | B::Dialog { .. }
            | B::MessagePart { .. }
            | B::BodyLater {}
            | B::MessageBody { .. } => return,
        };
        let Some(p) = self.pages.get(&page) else {
            let known = self.hosts.get(&host_id).is_some_and(|h| h.closed_pages.contains(&page));
            if !known {
                self.violation(host_id, format!("pagina {page} ajena"), out);
            } else if let B::Gl { ctx, .. } = &m {
                // WebGL espera la respuesta: de una pagina cerrada, que no hay.
                self.gl_unanswerable(host_id, page, *ctx);
            } else if let Some(d) = doc {
                // Lo que su documento retirado aun puede enviar (oyentes de salida al cerrarla).
                if matches!(m, B::Fetch { keepalive: true, .. }) {
                    return self.retired_keepalive(host_id, page, d, m);
                }
                self.closed.write(host_id, page, d, &m);
            }
            return;
        };
        if p.host != host_id {
            return self.violation(host_id, format!("pagina {page} de otro renderer"), out);
        }
        if let Some(d) = doc {
            if d > p.doc {
                return self.violation(host_id, format!("documento {d} desconocido"), out);
            }
            if d < p.doc {
                // Mensaje tardio de un documento anterior: solo cuentan las ultimas escrituras del
                // recien retirado y lo que su script pidio con `keepalive`.
                if matches!(m, B::Fetch { keepalive: true, .. }) {
                    return self.retired_keepalive(host_id, page, d, m);
                }
                if let B::Gl { ctx, .. } = &m {
                    return self.gl_unanswerable(host_id, page, *ctx);
                }
                if let Some(p) = self.pages.get_mut(&page) {
                    storage_access::retired_write(p, host_id, d, &m);
                }
                return;
            }
        }
        // El renderer envia todo lo del documento viejo antes que lo del nuevo.
        if doc.is_some()
            && p.retired.is_some()
            && let Some(p) = self.pages.get_mut(&page)
        {
            p.retired = None;
        }
        if self.arrived.is_none() && !self.uploads.is_empty() {
            self.uploads_superseded(page, &m);
        }
        // Su cuerpo viene detras: la peticion espera a tenerlo entero.
        if let Some(upload) = crate::uploads::take_announced(&mut m)
            && let Some(d) = doc
        {
            return self.upload_begin(host_id, page, d, m, upload, out);
        }
        match m {
            B::UploadChunk { request, offset, data, .. } => return self.upload_chunk(host_id, page, request, offset, &data.0, out),
            B::CancelFetch { request, .. } => self.upload_cancel(page, request),
            _ => {}
        }
        // Una pagina oculta no tiene `SharedWorker`: solo las ventanas.
        if matches!(m, B::SharedWorker { .. }) && self.is_hidden_page(page) || matches!(m, B::SharedWorkerClosed { .. }) && !self.shared.is_hidden(page) {
            return self.violation(host_id, "mensaje de SharedWorker fuera de lugar".into(), out);
        }
        let Some(m) = self.sw_hidden_message(page, m).and_then(|m| self.shared_hidden_message(page, m)) else { return };
        let Some(p) = self.pages.get(&page) else { return };
        if self.leave.waiting(page)
            && matches!(
                m,
                B::PermissionRequest { .. }
                    | B::ClipboardRead { .. }
                    | B::Navigate { .. }
                    | B::HistoryGo { .. }
                    | B::HistoryTraverse { .. }
                    | B::HistoryStop { .. }
                    | B::Reload { .. }
                    | B::Window { .. }
            )
        {
            return;
        }
        // Congelada, el motor no abre medios ni los pone a sonar (sonarian sin indicador ni
        // silencio de pestana), ni crea marcos: las paginas con marcos no se congelan, y uno creado
        // despues seria una pagina sin congelar dentro de la cache.
        let frozen = p.frozen;
        let media = matches!(
            m,
            B::AudioOpen { .. } | B::MediaOpen { .. } | B::MediaOpenMse { .. } | B::MediaCommand { command: rsm_protocol::MediaCommand::Play {}, .. }
        );
        let frames = matches!(m, B::FrameNavigate { .. } | B::FrameSandbox { .. } | B::NavigateFrame { .. } | B::Window { .. });
        match frozen {
            Frozen::Yes if media => return self.violation(host_id, format!("medios en la pagina congelada {page}"), out),
            Frozen::Yes if frames => return self.violation(host_id, format!("marcos en la pagina congelada {page}"), out),
            Frozen::Asked(_) if media || frames => return,
            _ => {}
        }
        let Some(p) = self.pages.get(&page) else { return };
        // Si la pagina es un marco, la interfaz solo oye hablar de su pestana (`top`), y lo
        // que es de la pestana entera (titulo, icono, busqueda) no sale de el.
        let framed = p.tree.link.is_some();
        let top = self.top_of(page);
        let cross = framed && self.cross_site(page);
        let flags = self.frame_sandbox(page);
        if framed {
            match &m {
                B::TitleChanged { .. } | B::FaviconChanged { .. } | B::FindResult { .. } => return,
                B::LoadStateChanged { state, .. } => return self.frame_load_state(page, *state),
                B::PermissionRequest { request, kind: PermissionKind::StorageAccess, .. } => return self.on_storage_access_request(page, *request, top, out),
                B::PermissionRequest { request, .. } => {
                    let _ = self.send(host_id, ToRenderer::PermissionReply { page, request: *request, granted: Some(false) });
                    return;
                }
                B::Reload { .. } => return self.reload_frame(page),
                _ => {}
            }
        }
        match m {
            B::FrameNavigate { frame, url, srcdoc, name, sandbox, referrer_policy, look, allow, allowfullscreen, .. } => {
                return self.on_frame_navigate(page, frame, &url, srcdoc, (name, look), (allow, allowfullscreen), sandbox, referrer_policy);
            }
            B::FrameSandbox { frame, sandbox, .. } => return self.on_frame_sandbox(page, frame, sandbox),
            B::MetaPolicy { policy, .. } => {
                if let Some(p) = self.pages.get_mut(&page) {
                    crate::csp::add_meta_policy(&mut p.tree.meta_csp, &policy);
                }
                return;
            }
            B::FrameDetach { frame, .. } => return self.on_frame_detach(page, frame, out),
            B::FramePlacements { frames, .. } => return self.on_placements(page, frames, out),
            B::PostMessage { data, ports, .. } | B::PortMessage { data, ports, .. } if !rsm_webapi::validate_message(&data.0, ports.len()) => {
                return self.violation(host_id, "mensaje entre ventanas mal formado".into(), out);
            }
            B::PostMessage { target, target_origin, data, ports, .. } => return self.on_post_message(page, &target, &target_origin, data, &ports, credit),
            B::Window { op, .. } => return self.on_window_op(page, op, out),
            B::PortMessage { port, data, ports, .. } => return self.on_port_message(page, port, data, &ports, credit),
            B::PortClose { port, .. } => return self.ports.close(page, port),
            B::SharedWorker { doc, id, url, name, module, credentials, port, peer, csp_src, source, .. } => {
                let source = source.zip(credit).map(|(bytes, held)| (bytes.0, held));
                let request = shared_workers::Request { id, url, name, module, credentials, port: (port, peer), csp_src, source };
                return self.on_shared_worker(page, doc, request);
            }
            B::Idb { doc, ctx, data, .. } => return self.on_idb(host_id, page, doc, ctx, &data.0, out),
            B::Broadcast { doc, ctx, op, .. } => return self.on_broadcast(host_id, page, doc, ctx, op, credit, out),
            B::Locks { doc, ctx, op, .. } => return self.on_locks(host_id, page, doc, ctx, op, out),
            B::Credentials { doc, op, .. } => return self.on_credentials(host_id, page, doc, op, out),
            B::Device { doc, op, .. } => return self.on_device(host_id, page, doc, op, out),
            B::CoordGone { doc, ctx, .. } => return self.on_coord_gone(host_id, page, doc, ctx),
            B::Cache { doc, ctx, data, .. } => return self.on_cache(host_id, page, doc, ctx, &data.0, out),
            B::ServiceWorker { doc, ctx, data, .. } => return self.on_service_worker(host_id, page, doc, ctx, &data.0, out),
            B::Gl { ctx, data, .. } => return self.on_gl(host_id, page, ctx, data.0, out),
            B::FrameRendered { frame, rendered, .. } => return self.on_frame_rendered(page, frame, rendered),
            B::Fullscreen { doc, request, on, .. } => return self.on_fullscreen(page, doc, request, on, out),
            B::FrameFullscreen { frame, on, .. } => return self.on_frame_fullscreen(page, frame, on),
            B::PointerLock { doc, request, on, unadjusted, .. } => return self.on_pointer_lock(page, doc, request, on, unadjusted, out),
            B::MediaPanel { doc, ref panel, .. } => self.set_media_panel(page, doc, panel.clone()),
            B::PictureInPicture { doc, player, ask, width, height, .. } => {
                return self.on_picture_in_picture((page, doc, player), ask, (width, height), out);
            }
            B::NavigateFrame { window, name, url, method, body, content_type, user_gesture, replace, form, opener, referrer_policy, .. } => {
                let arrived = self.arrived.take();
                let gesture = arrived.as_ref().map(|a| a.gesture);
                let body = arrived.map(|a| a.body).or_else(|| body.map(|b| rsm_net::Body::from(b.0)));
                return self.on_navigate_frame(
                    page,
                    window,
                    &name,
                    &url,
                    method,
                    body,
                    content_type,
                    (gesture, user_gesture, replace, form, opener, referrer_policy),
                    out,
                );
            }
            B::AutofillFocus { doc, field, .. } => return self.on_autofill_focus(page, doc, field, out),
            B::BeforeUnloadReply { doc, request, wants, .. } => return self.before_unload_reply(page, doc, request, wants, out),
            B::FormSubmitted { form, .. } => return self.on_form_submitted(page, form, out),
            _ => {}
        }
        let p = self.pages.get_mut(&page).expect("pagina existe");
        match m {
            B::VideoLayers { surface, videos, gl, .. } => p.next_videos = Some((surface, videos, gl)),
            B::FrameReady { doc, surface, buffer, damage, .. } => {
                let Some(s) = p.surface.as_ref().filter(|s| s.id == surface) else { return };
                // De un documento que ya se quito de la vista: se devuelve el bufer sin copiarlo.
                if doc != p.doc && p.holding.is_none() && p.tree.link.is_none() {
                    let _ = self.send(host_id, ToRenderer::SurfaceAck { page, surface, buffer });
                    return;
                }
                p.shown = doc;
                if doc == p.doc {
                    p.holding = None;
                }
                if let Some((_, v, gl)) = p.next_videos.take_if(|n| n.0 == surface) {
                    p.videos = v;
                    p.gl = gl;
                }
                let (w, h) = (s.layout.width, s.layout.height);
                let rects: Vec<Rect> =
                    if damage.is_empty() { vec![Rect::new(0, 0, w as i32, h as i32)] } else { damage.iter().filter_map(|r| r.clip(w, h)).collect() };
                let Some(base) = s.layout.buffer_offset(buffer) else { return };
                let stride = s.layout.stride();
                if let Some(content) = p.content.as_mut().filter(|c| c.width == w && c.height == h) {
                    let dst = image_bytes_mut(content);
                    let cover = p.cover.get_mut().unwrap_or_else(|e| e.into_inner());
                    for r in &rects {
                        cover.forget(r.y.max(0) as usize, (r.y + r.height).max(0) as usize);
                        for y in r.y..r.y + r.height {
                            let off = y as usize * stride + r.x as usize * 4;
                            let len = r.width as usize * 4;
                            if let Some(d) = dst.get_mut(off..off + len) {
                                let _ = s.shm.read(base + off, d);
                            }
                        }
                    }
                    p.drawn = true;
                }
                let _ = self.send(host_id, ToRenderer::SurfaceAck { page, surface, buffer });
                self.frame_painted(page, rects, out);
            }
            B::FrameRequest { .. } => {
                if let Some(h) = self.hosts.get(&host_id) {
                    self.vsync.request(h.chan.clone(), page);
                }
            }
            B::TitleChanged { title, .. } => out.push(PageEvent::Title { page, title: title.chars().filter(|c| !c.is_control()).take(1024).collect() }),
            B::FaviconChanged { width, height, rgba, .. } => {
                let mut bgra = rgba.0;
                for px in bgra.as_chunks_mut::<4>().0 {
                    let a = px[3] as u32;
                    let (r, g, b) = (px[0] as u32, px[1] as u32, px[2] as u32);
                    px[0] = ((b * a + 127) / 255) as u8;
                    px[1] = ((g * a + 127) / 255) as u8;
                    px[2] = ((r * a + 127) / 255) as u8;
                }
                if let Some(image) = rsm_gfx::Image::new(width, height, bgra) {
                    out.push(PageEvent::Favicon { page, image });
                }
            }
            B::CursorChanged { cursor, .. } => {
                // Solo manda el cursor de la pagina que esta bajo el raton.
                self.note_cursor(page, cursor);
                if self.pointer_page(top) == page {
                    out.push(PageEvent::Cursor { page: top, cursor });
                }
            }
            B::ZoomWheel { zoom_in, .. } => {
                if p.zoom_wheels > 0 {
                    p.zoom_wheels -= 1;
                    out.push(PageEvent::ZoomWheel { page: top, zoom_in });
                }
            }
            B::HoverLink { url, .. } => {
                let url = url.and_then(|u| Url::parse(&u).ok());
                if self.pointer_page(top) == page {
                    out.push(PageEvent::HoverLink { page: top, url });
                }
            }
            B::Navigate { url, method, body, content_type, disposition, user_gesture, replace, form, referrer_policy, .. } => {
                let Some(ctx) = &p.ctx else { return };
                let Ok(url) = Url::parse(&url) else { return };
                if !matches!(url.scheme(), "http" | "https") {
                    let line = format!("{}: {}", crate::strings::NAV_BLOCKED_SCHEME, url.scheme());
                    push_console(p, line);
                    return;
                }
                let method = method.to_ascii_uppercase();
                if !matches!(method.as_str(), "GET" | "POST") {
                    return;
                }
                // Solo un formulario navega con POST: aunque el renderer no lo marque, lo es.
                let form = form || method == "POST";
                let Ok(check) = crate::csp::form_action(form, &p.tree.policies(), &url, ctx) else { return push_console(p, "CSP form-action".into()) };
                let arrived = self.arrived.take();
                let fresh = || p.last_input.is_some_and(|t| t.elapsed() < self.cfg.user_activation);
                let gesture = user_gesture && arrived.as_ref().map_or_else(fresh, |a| a.gesture);
                let body = arrived.map(|a| a.body).or_else(|| body.map(|b| rsm_net::Body::from(b.0)));
                if form && !rsm_protocol::sandbox::allows(flags, rsm_protocol::sandbox::FORMS) {
                    return push_console(p, "sandbox sin allow-forms".into());
                }
                if framed && disposition == Disposition::CurrentTab {
                    // Un marco que navega se navega a si mismo: la pestana no se entera.
                    return self.navigate_own_frame(page, frames::Source::Net { url, method, body, content_type, check }, gesture);
                }
                if disposition != Disposition::CurrentTab && !rsm_protocol::sandbox::allows(flags, rsm_protocol::sandbox::POPUPS) {
                    return;
                }
                if disposition != Disposition::CurrentTab {
                    // Una pulsacion, una ventana: las demas de la misma se bloquean (y se avisa).
                    if !gesture || p.popup_input == p.last_input {
                        out.push(PageEvent::PopupBlocked { page: top, url, sandbox: rsm_protocol::sandbox::inherited_by_popup(flags) });
                        return;
                    }
                    p.popup_input = p.last_input;
                }
                if gesture && !p.net.incognito {
                    // El sitio llevo al usuario a este enlace: ya lo sabe, y es lo unico que
                    // vera como visitado.
                    self.scripts.visited(ctx, &url);
                }
                let nav = PageNavigation {
                    url,
                    initiator: ctx.origin.clone(),
                    referrer: ctx.url.clone(),
                    referrer_policy: broker::referrer_policy(referrer_policy),
                    body: if method == "POST" { body } else { None },
                    method,
                    content_type,
                    disposition,
                    user_gesture: gesture,
                    replace,
                    form_check: check,
                    sandbox: flags,
                };
                out.push(PageEvent::Navigate { page: top, nav: Box::new(nav) });
            }
            B::ContextMenu { mut info, .. } => {
                let ok = |u: &Option<String>| {
                    u.as_ref().and_then(|s| Url::parse(s).ok()).filter(|u| matches!(u.scheme(), "http" | "https" | "data")).map(|u| u.as_str().to_string())
                };
                info.link_url = ok(&info.link_url);
                info.src_url = ok(&info.src_url);
                // La politica de permisos del documento tambien vale para el menu.
                if !self.pages.get(&page).is_some_and(|p| p.ctx.as_ref().is_some_and(|c| c.policy.enabled(Feature::PictureInPicture))) {
                    info.media_flags &= !rsm_protocol::media_flags::PICTURE_IN_PICTURE;
                }
                (info.x, info.y) = self.to_top(page, info.x, info.y);
                out.push(PageEvent::ContextMenu { page: top, frame: page, info });
            }
            B::LoadStateChanged { state, progress, .. } => out.push(PageEvent::LoadState { page, state, progress }),
            B::FindResult { find_id, matches, active, final_update, .. } => out.push(PageEvent::FindResult { page, find_id, matches, active, final_update }),
            B::GetCookies { request, .. } => {
                let cookies = p
                    .ctx
                    .as_ref()
                    .filter(|_| !p.data_blocked)
                    .and_then(|c| {
                        let url = c.network_url()?;
                        p.net.client.cookies().cookie_header(&storage_access::script_cookies(p, c, &url, cross))
                    })
                    .unwrap_or_default();
                let _ = self.send(host_id, ToRenderer::CookieReply { page, request, cookies });
            }
            B::SetCookie { line, .. } => {
                if let Some((c, url)) = p.ctx.as_ref().filter(|_| !p.data_blocked).and_then(|c| Some((c, c.network_url()?))) {
                    p.net.client.cookies().set_from_script(&storage_access::script_cookies(p, c, &url, cross), &line);
                }
            }
            B::Storage { request, op, .. } => {
                let result = match &p.ctx {
                    Some(c) if !c.origin.is_opaque() && !p.data_blocked => {
                        p.net.storage.apply(&storage_access::storage_partition(c, &p.net), &c.origin.serialize(), &op)
                    }
                    _ => rsm_protocol::StorageResult::Failed {},
                };
                let _ = self.send(host_id, ToRenderer::StorageReply { page, request, result });
            }
            B::SessionStorage { op, .. } => {
                if let (Some(store), Some(c)) = (&p.session_storage, &p.ctx)
                    && !c.origin.is_opaque()
                    && !p.data_blocked
                    && matches!(op, rsm_protocol::StorageOp::Set { .. } | rsm_protocol::StorageOp::Remove { .. } | rsm_protocol::StorageOp::Clear {})
                {
                    let _ = store.apply("", &c.origin.serialize(), &op);
                }
            }
            B::Console { level, message, source, line, .. } => {
                let text = format!("[{level:?}] {source}:{line} {message}");
                if self.cfg.log_console {
                    eprintln!("consola {page}: {text}");
                }
                if framed {
                    let line = format!("[marco] {text}");
                    if let Some(t) = self.pages.get_mut(&top) {
                        push_console(t, line);
                    }
                    return;
                }
                push_console(p, text);
            }
            // El documento de nivel superior ya tiene acceso a lo suyo.
            B::PermissionRequest { request, kind: PermissionKind::StorageAccess, .. } => {
                let _ = self.send(host_id, ToRenderer::PermissionReply { page, request, granted: Some(true) });
            }
            // Leer el portapapeles solo se pide con `ClipboardRead`, que comprueba sus condiciones, y
            // la ubicacion con `Device`.
            B::PermissionRequest { request, kind: PermissionKind::ClipboardRead | PermissionKind::Geolocation, .. } => {
                let _ = self.send(host_id, ToRenderer::PermissionReply { page, request, granted: Some(false) });
            }
            B::PermissionRequest { request, kind, .. } => {
                let Some(c) = &p.ctx else { return };
                // Un origen opaco no tiene permisos.
                if c.origin.is_opaque() {
                    let _ = self.send(host_id, ToRenderer::PermissionReply { page, request, granted: Some(false) });
                    return;
                }
                out.push(PageEvent::Permission { page, request, kind, origin: c.origin.clone() });
            }
            B::Fetch {
                request,
                url,
                method,
                headers,
                body,
                destination,
                mode,
                credentials,
                cache,
                redirect,
                referrer_policy,
                keepalive,
                csp_src,
                worker,
                paced,
                priority,
                progress,
                ..
            } => {
                let body = self.arrived.take().map(|a| a.body).or_else(|| body.map(|b| rsm_net::Body::from(b.0)));
                if p.fetches.contains_key(&request) {
                    return self.violation(host_id, format!("peticion {request} repetida"), out);
                }
                let Some(ctx) = &p.ctx else { return };
                // CSP: las listas de sus cabeceras, que el navegador conoce, mas las que manda el
                // renderer (las de `<meta>`). Todas solo restringen.
                let own = ctx.network_url().unwrap_or_else(|| ctx.url.clone());
                // La pagina oculta de un `SharedWorker` se rige por la respuesta de su script.
                let (lists, slot) = match self.shared.is_hidden(page) {
                    true => self.shared.lists(page, (&url, destination, mode), csp_src).unwrap_or_default(),
                    false => p.tree.workers.lists((p.doc, &p.tree.csp, &own), (worker, &url, destination, mode), csp_src),
                };
                if !lists.is_empty() && Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && !crate::csp::allowed(&lists, &u, &own)) {
                    let _ = self.send(host_id, ToRenderer::NetEnd { page, request, error: Some(NetErrorCode::Blocked), body: None });
                    return;
                }
                let reply_err = |code: NetErrorCode| ToRenderer::NetEnd { page, request, error: Some(code), body: None };
                let mut log = self.cfg.net_log.as_ref().map(|l| {
                    let who = format!("{} {page:?} {}", if framed { "marco" } else { "pagina" }, ctx.url.as_str().chars().take(300).collect::<String>());
                    l.begin(&method, &url, who, format!("{destination:?} {mode:?} {credentials:?} {redirect:?}"))
                });
                let Some(h) = self.hosts.get(&host_id) else { return };
                let (chan, room) = (h.chan.clone(), p.fetches.len() < broker::MAX_FETCHES_PER_PAGE);
                let Some(thread) = room.then(|| broker::ThreadSlot::take(&p.fetch_threads, &h.fetch_threads)).flatten() else {
                    if let Some(mut e) = log {
                        e.blocked("demasiadas peticiones");
                        e.finish();
                    }
                    let _ = self.send(host_id, reply_err(NetErrorCode::TooManyRequests));
                    return;
                };
                let mut req = match broker::build_request(ctx, &url, &method, &headers, body, destination, mode, credentials, cache, redirect, referrer_policy)
                {
                    Ok(r) => r,
                    Err(broker::Reject::Policy(why)) => {
                        if let Some(mut e) = log {
                            e.blocked(format!("politica: {why}"));
                            e.finish();
                        }
                        push_console(p, format!("{}: {why}", crate::strings::FETCH_REJECTED));
                        let _ = self.send(host_id, reply_err(NetErrorCode::Rejected));
                        return;
                    }
                };
                req.priority = match priority {
                    rsm_protocol::FetchPriority::Auto => rsm_net::Priority::Auto,
                    rsm_protocol::FetchPriority::Low => rsm_net::Priority::Low,
                    rsm_protocol::FetchPriority::High => rsm_net::Priority::High,
                };
                if let Some(e) = log.as_mut() {
                    e.request(&req.headers, req.body.len());
                }
                // La pagina oculta de un `SharedWorker` no crea otros: lo que pide como worker es su
                // script y sus `import`.
                if self.shared.is_hidden(page) && destination == rsm_protocol::Destination::Worker {
                    req.destination = rsm_net::Destination::SharedWorker;
                }
                // Con acceso concedido, sus peticiones a su propio sitio llevan sus cookies.
                if storage_access::has_access(p) {
                    req.storage_access = Some(Site::from_origin(&ctx.origin));
                }
                let csp = (!lists.is_empty()).then(|| Arc::new(Mutex::new(None)));
                if let Some(c) = &csp {
                    req.redirect_check = Some(crate::csp::redirect_check(lists, own, c.clone()));
                }
                let gone = Arc::new(Mutex::new(false));
                if progress {
                    req.upload_progress = Some(broker::upload_progress(chan.clone(), (page, p.doc, request), req.body.len(), gone.clone()));
                }
                let size = req.body.len();
                let beacon = keepalive.then(|| (size, Site::from_origin(&ctx.origin)));
                let pace = paced.then(|| broker::Pace::new(h.unread.clone()));
                // Los de una pestana (y sus marcos) no dejan sin hilos de red a las demas.
                let client = p.net.client.clone();
                let doc = (worker == 0 && !keepalive).then_some(page);
                // Solo `fetch()` sin CORS deja una opaca que la pagina puede guardar.
                let script = destination == rsm_protocol::Destination::Empty && mode == rsm_protocol::RequestMode::NoCors && !keepalive;
                let place = rsm_parked::Place { incognito: p.net.incognito, key: idb::origin_key(ctx, &p.net) };
                let park = script.then(|| (self.sw.parked.clone(), (page, p.doc), place));
                let fetch = self.fetch_as(Asker::Subresource { top, client: doc }, &client, req);
                let Some(p) = self.pages.get_mut(&page) else { return };
                let id = self.keepalive.number();
                p.fetches.insert(request, keepalive::PageFetch { id, cancel: fetch.canceller(), beacon, gone: gone.clone(), pace: pace.clone() });
                let inbox = self.inbox.clone();
                let spawned = std::thread::Builder::new().name("rsm-fetch".into()).stack_size(256 << 10).spawn(move || {
                    // Ocupa su sitio en las cuentas hasta que acaba.
                    let _thread = thread;
                    broker::pump_parking(fetch, chan, (page, request), csp, slot, log, &gone, pace, park);
                    inbox.push(HostMsg::FetchDone { page, request, id });
                });
                if spawned.is_err() {
                    p.fetches.remove(&request);
                    let _ = self.send(host_id, reply_err(NetErrorCode::Failed));
                }
            }
            B::WsOpen { doc, socket, worker, url, protocols, .. } => {
                let Some(ctx) = &p.ctx else { return };
                let Some(h) = self.hosts.get(&host_id) else { return };
                // La `connect-src` de quien lo abre: el renderer ya la mira, pero no es de fiar.
                let own = ctx.network_url().unwrap_or_else(|| ctx.url.clone());
                let lists = match self.shared.policies(page) {
                    Some(csp) => crate::csp::lists(&csp, rsm_protocol::Destination::Empty, Vec::new()),
                    None => {
                        let request = (worker, url.as_str(), rsm_protocol::Destination::Empty, rsm_protocol::RequestMode::NoCors);
                        p.tree.workers.lists((doc, &p.tree.csp, &own), request, Vec::new()).0
                    }
                };
                if !crate::csp::socket_allowed(&lists, &url, &own) {
                    sockets::refuse(&h.chan, page, doc, socket);
                    return;
                }
                let verdict = self.sockets.open(h.chan.clone(), &p.net.client, p.net.incognito, ctx, page, doc, socket, &url, protocols);
                if verdict == sockets::Verdict::Duplicate {
                    self.violation(host_id, format!("WebSocket {socket} repetido"), out);
                }
            }
            B::WsSend { doc, socket, binary, data, .. } => self.sockets.send(page, doc, socket, binary, data.0),
            B::WsClose { doc, socket, code, reason, .. } => self.sockets.close(page, doc, socket, code, &reason),
            B::WsAbort { doc, socket, .. } => self.sockets.abort(page, doc, socket),
            B::MediaOpen { doc, player, url, cors, mime, csp_src, .. } => {
                let Some(ctx) = &p.ctx else { return };
                use rsm_protocol::{CacheMode, Credentials, Destination, MediaCors, RedirectMode, ReferrerPolicy, RequestMode};
                let (mode, credentials) = match cors {
                    MediaCors::None => (RequestMode::NoCors, Credentials::Include),
                    MediaCors::Anonymous => (RequestMode::Cors, Credentials::SameOrigin),
                    MediaCors::UseCredentials => (RequestMode::Cors, Credentials::Include),
                };
                let req = crate::csp::media(
                    broker::build_request(
                        ctx,
                        &url,
                        "GET",
                        &[],
                        None,
                        Destination::Media,
                        mode,
                        credentials,
                        CacheMode::Default,
                        RedirectMode::Follow,
                        ReferrerPolicy::Default,
                    ),
                    crate::csp::lists(&p.tree.csp, Destination::Media, csp_src),
                    ctx.network_url().unwrap_or_else(|| ctx.url.clone()),
                );
                match req {
                    Ok(r) => {
                        let Some(h) = self.hosts.get(&host_id) else { return };
                        self.media.open(host_id, (page, doc), player, h.process.clone(), h.chan.clone(), p.net.client.clone(), r, mime, h.key.incognito);
                    }
                    Err(broker::Reject::Policy(why)) => {
                        push_console(p, format!("{}: {why}", crate::strings::FETCH_REJECTED));
                        let event = rsm_protocol::MediaEvent::Error { code: 4, message: why.into() };
                        let _ = self.send(host_id, ToRenderer::MediaEvent { page, doc, player, event });
                    }
                }
            }
            B::MediaOpenMse { doc, player, .. } => {
                let Some(h) = self.hosts.get(&host_id) else { return };
                self.media.open_mse(host_id, (page, doc), player, h.process.clone(), h.chan.clone(), h.key.incognito);
            }
            B::MediaMse { player, op, .. } => self.media.mse(page, player, op),
            B::AudioOpen { doc, player, sample_rate, .. } => {
                let Some(h) = self.hosts.get(&host_id) else { return };
                self.media.open_audio(host_id, (page, doc), player, &h.process, &h.chan, sample_rate);
            }
            B::MediaCommand { player, command, .. } => self.media.command(page, player, command),
            B::MediaClose { player, .. } => {
                self.pip_dropped(page, player);
                self.media.close(page, player);
            }
            B::NetRead { request, bytes, .. } => {
                if let Some(pace) = p.fetches.get(&request).and_then(|f| f.pace.as_ref()) {
                    if bytes == u32::MAX {
                        pace.release();
                    } else {
                        pace.consumed(bytes as usize);
                    }
                }
            }
            B::Preconnect { url, dns_only, anonymous, .. } => {
                if let Some(ctx) = &p.ctx {
                    p.hints.prepare(&p.net.client, ctx, &url, dns_only, anonymous);
                }
            }
            B::CancelFetch { request, .. } => {
                if let Some(f) = p.fetches.remove(&request) {
                    f.cancel.cancel();
                }
            }
            B::ClipboardWrite { command_id, request, data, .. } => self.on_clipboard_write(page, command_id, request, data, out),
            B::ClipboardPixels { data, .. } => self.on_clipboard_pixels(page, &data.0),
            B::ClipboardRead { request, image, .. } => self.on_clipboard_read(page, request, image, out),
            B::SameDocumentNavigation { url, replace, key, id, state, history_state, .. } => {
                let Some(ctx) = p.ctx.as_mut() else { return };
                let Ok(url) = Url::parse(&url) else { return };
                if !ctx.may_become(&url) {
                    return self.violation(host_id, "navegacion en el documento a otro origen".into(), out);
                }
                ctx.url = url.clone();
                if !framed {
                    out.push(PageEvent::SameDocument { page, url, replace, key, id, state: state.0, history_state: history_state.0 });
                    self.page_address_changed(page);
                }
            }
            B::TextInputState { editable, mut caret, .. } => {
                // Solo cuenta el campo de la pagina que tiene el teclado.
                if self.focus_page(top) == page {
                    (caret.x, caret.y) = self.to_top(page, caret.x, caret.y);
                    out.push(PageEvent::TextInput { page: top, editable, caret });
                }
            }
            B::HistoryGo { delta, .. } => {
                if delta != 0 {
                    out.push(PageEvent::HistoryGo { page: top, delta });
                }
            }
            // Los marcos no tienen entradas propias en la pestaña.
            B::HistoryTraverse { key, .. } => {
                if !framed {
                    out.push(PageEvent::HistoryTraverse { page, key });
                }
            }
            B::HistoryTraverseCanceled { key, .. } => {
                if !framed {
                    out.push(PageEvent::HistoryTraverseCanceled { page, key });
                }
            }
            B::HistoryStop { frame, .. } => {
                if frame == 0 && !framed {
                    out.push(PageEvent::StopNavigation { page });
                }
                self.stop_frames(page, frame);
            }
            B::FormState { state, .. } if framed => self.frame_form(page, *state, out),
            B::FormState { state, .. } => out.push(PageEvent::Form { page, state }),
            B::ScrollPosition { x, y, .. } => {
                if !framed {
                    out.push(PageEvent::Scrolled { page, x, y });
                }
            }
            B::HistoryNavigationState { state, .. } => {
                if !framed {
                    out.push(PageEvent::NavigationState { page, state: state.0 });
                }
            }
            B::Reload { .. } => out.push(PageEvent::Reload { page }),
            B::SaveDocument { .. } => {
                // Solo el visor lo pide, y solo tras una pulsacion real del usuario.
                let gesture = p.last_input.is_some_and(|t| t.elapsed() < self.cfg.user_activation)
                    && rsm_protocol::sandbox::allows(flags, rsm_protocol::sandbox::DOWNLOADS);
                let pdf = self.hosts.get(&host_id).is_some_and(|h| h.key.is_pdf());
                if let Some(url) = p.ctx.as_ref().map(|c| c.url.clone()).filter(|u| gesture && pdf && matches!(u.scheme(), "http" | "https" | "file" | "data"))
                {
                    out.push(PageEvent::Download { page: top, url });
                }
            }
            B::Frozen { ok, .. } => {
                // Lo que abriera entre la orden y la respuesta, tampoco.
                if ok {
                    self.media.close_page(page);
                }
                if let Some(p) = self.pages.get_mut(&page)
                    && matches!(p.frozen, Frozen::Asked(_))
                {
                    p.frozen = if ok { Frozen::Yes } else { Frozen::No };
                }
                out.push(PageEvent::Frozen { page, ok });
            }
            B::BeforeUnloadListeners { doc, any, .. } => p.before_unload = any.then_some(doc),
            B::BeforeUnloadReply { .. } => {}
            B::Hello { .. } | B::Pong { .. } | B::Waited { .. } | B::FontRequest { .. } | B::Dialog { .. } | B::UploadChunk { .. } => {}
            B::FrameNavigate { .. }
            | B::FrameSandbox { .. }
            | B::FrameDetach { .. }
            | B::FramePlacements { .. }
            | B::PostMessage { .. }
            | B::NavigateFrame { .. } => {}
            B::MetaPolicy { .. } => {}
            B::Window { .. } => {}
            B::PortMessage { .. }
            | B::MessagePart { .. }
            | B::PortClose { .. }
            | B::SharedWorker { .. }
            | B::SharedWorkerClosed { .. }
            | B::FrameRendered { .. }
            | B::Idb { .. }
            | B::Cache { .. }
            | B::ServiceWorker { .. }
            | B::Gl { .. } => {}
            B::Broadcast { .. }
            | B::Locks { .. }
            | B::CoordGone { .. }
            | B::Credentials { .. }
            | B::Device { .. }
            | B::Fullscreen { .. }
            | B::PointerLock { .. }
            | B::PictureInPicture { .. }
            | B::MediaPanel { .. }
            | B::FrameFullscreen { .. } => {}
            B::AutofillFocus { .. } | B::FormSubmitted { .. } => {}
            // Se atienden antes (`on_message`).
            B::BodyLater {} | B::MessageBody { .. } => {}
        }
    }
}

pub(crate) fn push_console(p: &mut PageState, line: String) {
    if p.console.len() >= CONSOLE_LINES {
        p.console.pop_front();
    }
    p.console.push_back(line);
}

/// Codigo de salida de un proceso terminado por superar la memoria del job (ERROR_NOT_ENOUGH_QUOTA).
fn rsm_sys_job_memory_code() -> u32 {
    0xC000_0017
}

impl Drop for Processes {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Si a un proceso en segundo plano se le puede volver a subir la prioridad tras responder a un
/// ping que espero `waited`. Con la prioridad devuelta (el plazo cuenta desde la subida), un proceso
/// que solo esperaba CPU responde enseguida; uno ocupado tarda lo que le quede de tarea. Sin subida,
/// responder dentro del plazo es responder a tiempo; mas tarde no cambia nada.
fn boost_ok_after_pong(boosted: bool, was_ok: bool, waited: Duration, hang_timeout: Duration) -> bool {
    if boosted { waited <= hang_timeout / 4 } else { was_ok || waited <= hang_timeout }
}

/// Lo que la vigilancia de un proceso cambia al llegar un Pong.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Watch {
    ping: Option<(u32, Instant)>,
    boosted: bool,
    boost_ok: bool,
    hung: bool,
}

impl Watch {
    /// Pong `seq` llegado en `now`: si responde al ping pendiente, decide si se le podra volver a
    /// subir la prioridad, olvida el ping y la subida y lo da por despierto. Devuelve si estaba
    /// colgado, o `None` si no era la respuesta esperada (y no cambia nada).
    fn pong(&mut self, seq: u32, now: Instant, hang_timeout: Duration) -> Option<bool> {
        let (s, sent) = self.ping?;
        if s != seq {
            return None;
        }
        self.boost_ok = boost_ok_after_pong(self.boosted, self.boost_ok, now.saturating_duration_since(sent), hang_timeout);
        self.ping = None;
        self.boosted = false;
        Some(std::mem::take(&mut self.hung))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_keys_only_take_pdfs_of_their_site() {
        let u = |s: &str| Url::parse(s).unwrap();
        let (bank, evil) = (u("https://banco.example/extracto.pdf"), u("https://malo.example/a.pdf"));
        let top = Site::from_url(&evil);
        let viewer = SiteKey::for_pdf(&bank, &top, false);
        let normal = SiteKey::for_url(&bank, false);
        assert!(viewer.is_pdf() && !normal.is_pdf());
        assert!(viewer.fits(&bank, "application/pdf"));
        assert!(viewer.fits(&bank, "Application/PDF; charset=x"));
        // Otro tipo, u otro sitio, no.
        assert!(!viewer.fits(&bank, "text/html"));
        assert!(!viewer.fits(&bank, ""));
        assert!(!viewer.fits(&evil, "application/pdf"));
        assert!(!normal.fits(&bank, "application/pdf"));
        assert!(normal.fits(&bank, "text/html"));
        // Un PDF opaco (`data:`) va en un visor opaco propio.
        let data = u("data:application/pdf,x");
        let opaque = SiteKey::for_pdf(&data, &top, false);
        assert!(opaque.is_pdf() && opaque.fits(&data, "application/pdf") && !opaque.fits(&bank, "application/pdf"));
        assert!(!viewer.fits(&data, "application/pdf"));
        assert_ne!(opaque, SiteKey::for_pdf(&data, &top, false));
        // La clave separa sitio del PDF, sitio de la pestana y perfil.
        assert_ne!(viewer, SiteKey::for_pdf(&evil, &top, false));
        assert_ne!(viewer, SiteKey::for_pdf(&bank, &Site::from_url(&bank), false));
        assert_ne!(viewer, SiteKey::for_pdf(&bank, &top, true));
        assert_eq!(viewer, SiteKey::for_pdf(&u("https://www.banco.example/otro.pdf"), &top, false));
        // Ningun sitio de pagina pasa por una clave del visor.
        assert!(!SiteKey::for_url(&u("http://pdf/"), false).is_pdf());
    }

    #[test]
    fn pong_after_a_boost_decides_the_next_boost() {
        let t = Duration::from_secs(8);
        let ms = Duration::from_millis;
        // Con la prioridad subida: rapido es que esperaba CPU; entre T/4 y T, que estaba ocupado.
        assert!(boost_ok_after_pong(true, false, ms(100), t));
        assert!(boost_ok_after_pong(true, true, t / 4, t));
        assert!(!boost_ok_after_pong(true, true, t / 4 + ms(1), t));
        assert!(!boost_ok_after_pong(true, true, t / 2, t));
        assert!(!boost_ok_after_pong(true, true, t - ms(500), t));
        // Sin subida: a tiempo lo devuelve; tarde, lo deja como estaba.
        assert!(boost_ok_after_pong(false, false, t / 2, t));
        assert!(boost_ok_after_pong(false, false, t, t));
        assert!(!boost_ok_after_pong(false, false, t + ms(1), t));
        assert!(boost_ok_after_pong(false, true, t * 2, t));
    }

    /// La llamada del Pong: con la prioridad subida, tardar mas de T/4 impide la siguiente subida;
    /// el ping, la subida y el cuelgue se olvidan; un Pong que no es el esperado no cambia nada.
    #[test]
    fn pong_updates_the_watch() {
        let t = Duration::from_secs(8);
        let sent = Instant::now();
        let w = Watch { ping: Some((5, sent)), boosted: true, boost_ok: true, hung: true };
        let mut late = w;
        assert_eq!(late.pong(5, sent + t / 2, t), Some(true));
        assert_eq!(late, Watch { ping: None, boosted: false, boost_ok: false, hung: false });
        let mut quick = w;
        assert_eq!(quick.pong(5, sent + t / 8, t), Some(true));
        assert!(quick.boost_ok);
        let mut calm = Watch { boosted: false, boost_ok: false, hung: false, ..w };
        assert_eq!(calm.pong(5, sent + t / 2, t), Some(false));
        assert_eq!(calm, Watch { ping: None, boosted: false, boost_ok: true, hung: false });
        let mut other = w;
        assert_eq!(other.pong(4, sent, t), None);
        assert_eq!(other, w);
        let mut none = Watch { ping: None, ..w };
        assert_eq!(none.pong(5, sent, t), None);
        assert_eq!(none, Watch { ping: None, ..w });
    }

    /// Mensajes aceptados enviando a ritmo fijo durante `secs` segundos, o `None` si nunca se corta.
    fn cut_after(per_second: u32, secs: u32) -> Option<u32> {
        let start = Instant::now();
        let mut q = MessageQuota::new(start, 20_000);
        (0..per_second * secs).find(|&i| {
            let t = start + Duration::from_secs_f64(f64::from(i) / f64::from(per_second));
            !q.take(t, 20_000, 2_000)
        })
    }

    #[test]
    fn quota_allows_bursts_but_not_sustained_floods() {
        assert_eq!(cut_after(1_900, 60), None);
        // Por debajo de la rafaga maxima por segundo, pero sostenido: antes no se detectaba.
        assert!(cut_after(15_000, 60).is_some_and(|n| n < 15_000 * 2));
        assert!(cut_after(5_000, 60).is_some_and(|n| n < 5_000 * 7));
        // Tras una pausa el cupo vuelve, sin acumular mas que una rafaga.
        let start = Instant::now();
        let mut q = MessageQuota::new(start, 20_000);
        assert!((0..20_000).all(|_| q.take(start, 20_000, 2_000)));
        assert!(!q.take(start, 20_000, 2_000));
        let later = start + Duration::from_secs(3600);
        assert!((0..20_000).all(|_| q.take(later, 20_000, 2_000)));
        assert!(!q.take(later, 20_000, 2_000));
    }
}
