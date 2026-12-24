//! Puente con `rsm-webapi`: la ventana de scripts de un documento y el `Host` que le da el
//! motor.
//!
//! Mientras corre un script la vista esta prestada a [`Bridge`] (ver [`crate::dom::Lent`]):
//! con ella responde en el acto geometria, estilos, desplazamiento y `matchMedia`, y le aplica
//! las mutaciones del DOM, de modo que una lectura de layout tras un cambio ve el cambio. Lo
//! que necesita al anfitrion del motor (red, navegacion, consola, titulo) o al propio
//! documento del motor (hojas de estilo e imagenes de elementos nuevos) se anota en [`Queue`]
//! y se atiende al volver, en `Doc::drain`.
//!
//! Decisiones:
//! - `alert`, `confirm` y `prompt` bloquean el script hasta que se contestan
//!   (`ScriptServices::dialog`); la espera no gasta su presupuesto de tiempo, que es de CPU.
//! - `:hover` y `:active` salen de la vista; `:visited` nunca llega a los scripts.
//!
//! No soportado: la seleccion hecha por scripts no se pinta; `IntersectionObserver` no
//! descuenta los recortes de los ancestros con `overflow`; los valores usados de
//! `getComputedStyle` solo cubren `width` y `height`.

use crate::clipboard::ClipboardOp;
use crate::controls;
use crate::dom::Loan;
use crate::hooks::DomEvent;
use crate::host::{self, ConsoleLevel, Key, ScriptOptions, ScriptServices, StorageOp, StorageReply};
use crate::view::View;
use rsm_css::values::{Content, Display, TransformBox};
use rsm_css::{MediaList, PropertyValue, PseudoElement, StateFlags};
use rsm_dom::{Document, NodeId};
use rsm_html::Parser;
use rsm_url::Url;
use rsm_webapi as w;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Mensajes de consola que se guardan entre dos vaciados.
const MAX_CONSOLE: usize = 256;
/// Bytes que puede tener el texto de un dialogo (el navegador ensena menos).
const MAX_DIALOG: usize = 16 << 10;
/// Peticiones, navegaciones y demas avisos que se guardan entre dos vaciados.
const MAX_QUEUED: usize = 4096;

/// Mensaje que sale hacia otra ventana.
pub(crate) enum Outgoing {
    /// `postMessage`: destino, origen exigido, datos y puertos que lleva.
    Window(w::WindowRef, String, Vec<u8>, Vec<(u64, u64)>),
    /// Para un puerto que esta en otra ventana.
    Port(u64, Vec<u8>, Vec<(u64, u64)>),
    Close(u64),
    /// `new SharedWorker`: antes que los mensajes que se manden a su puerto.
    SharedWorker(Box<w::SharedWorkerRequest>),
    /// El hilo de esta pagina oculta termino (o su script no cargo).
    SharedWorkerClosed(bool),
    /// Para los service workers: (contexto, bytes). En orden con los mensajes de los puertos que
    /// pueda llevar dentro. Tampoco se descarta.
    ServiceWorker(u32, Vec<u8>),
    /// Abrir, cerrar o enfocar una ventana: en orden con sus mensajes.
    Op(w::WindowOp),
    /// `focus()` de un elemento, o de la ventana (`None`): en orden con sus mensajes.
    Focus(Option<NodeId>),
}

/// Llamadas a `window.stop()` de un mismo turno que separan lo pedido; las demas no.
const MAX_STOPS: usize = 4;

/// Lo que los scripts pidieron y aun no se ha atendido.
#[derive(Default)]
pub(crate) struct Queue {
    /// Algun documento en blanco de un marco tiene recursos por pedir.
    pub blank: bool,
    pub console: Vec<(ConsoleLevel, String, String, u32)>,
    pub console_dropped: u32,
    /// Con el worker que la pidio (0: el documento).
    pub fetches: Vec<(u64, w::FetchRequest, u32)>,
    pub aborts: Vec<u64>,
    /// Bytes consumidos de cuerpos de `fetch()` ([`w::Host::net_read`]), por peticion.
    pub reads: Vec<(w::RequestId, usize)>,
    /// Ordenes de WebSocket, en orden.
    pub ws: Vec<WsOp>,
    pub navigations: Vec<w::NavigationRequest>,
    /// Las pedidas desde documentos en blanco de marcos.
    pub blank_navigations: Vec<w::BlankNavigation>,
    /// `scrollIntoView` en un documento en blanco: (por donde se llega, nodo, `block`).
    pub blank_reveals: Vec<(Vec<w::FrameStep>, NodeId, String)>,
    /// Cuantas navegaciones se pidieron antes del primer `window.open`.
    pub navigations_first: Option<usize>,
    pub reload: bool,
    /// Cambios de entrada del historial dentro del documento.
    pub history: Vec<w::HistoryUpdate>,
    /// Titulo puesto antes de una entrada nueva de `history` (su posicion): es de la que se deja.
    pub history_titles: Vec<(usize, String)>,
    /// Lo que la Navigation API pide al historial, en orden.
    pub history_commands: Vec<w::HistoryCommand>,
    /// Lo pedido antes de cada `window.stop()` de este turno: sale y se abandona, y lo de
    /// despues sigue.
    pub stops: Vec<Queue>,
    pub go: Vec<i32>,
    /// Mensajes a otras ventanas y sus puertos, en orden. No se descartan y no tienen tope: son
    /// memoria del renderer como los datos que envian, y el que se pasa se cierra a la vista.
    pub messages: Vec<Outgoing>,
    /// IndexedDB: (contexto, bytes). No se descartan: sin ellos las transacciones no acaban.
    pub idb: Vec<(u32, Vec<u8>)>,
    /// Cache Storage: (contexto, bytes). Tampoco se descartan: la pagina ya conto con ellos.
    pub cache: Vec<(u32, Vec<u8>)>,
    /// `BroadcastChannel` y Web Locks: (contexto, orden). Tampoco se descartan (un lock sin
    /// soltar bloquea a otras pestanas).
    pub coord: Vec<(u32, w::CoordOp)>,
    /// Peticiones de claves de acceso.
    pub credentials: Vec<w::credentials::CredentialsOp>,
    /// Lo que pide `navigator.mediaDevices`.
    pub capture: Vec<w::capture::CaptureOp>,
    /// Lo pedido a los dispositivos del equipo.
    pub devices: Vec<w::devices::DeviceOp>,
    /// Navegaciones de otras ventanas: (destino, URL, reemplaza, con gesto).
    pub window_navs: Vec<(w::WindowRef, String, bool, bool)>,
    pub title: Option<String>,
    pub frame: bool,
    /// Pantalla completa: (numero de peticion, entrar).
    pub fullscreen: Vec<(u32, bool)>,
    /// Marcos cuyo elemento salio de la pantalla completa.
    pub frame_exits: Vec<u32>,
    /// Marcos del agente cuyo elemento salio del documento.
    pub frames_removed: Vec<u32>,
    /// Bloqueo del puntero: (numero de peticion, pedirlo, sin aceleracion).
    pub pointer_lock: Vec<(u32, bool, bool)>,
    /// Elementos insertados, o cuyo recurso cambio.
    pub resources: Vec<NodeId>,
    /// Portapapeles: lo que piden los scripts, en orden.
    pub clipboard: Vec<ClipboardOp>,
    /// Elementos a los que un script puso `src` o `srcdoc` (ver `Doc::frame_source_set`).
    pub sources_set: Vec<(NodeId, bool)>,
    /// `<iframe>` a los que un script cambio o quito el `sandbox` (ver `Doc::frame_sandbox_set`).
    pub sandboxes_set: Vec<NodeId>,
    /// `<img>` cuya imagen puede ser otra, y si la cambiaron sus atributos.
    pub images: Vec<(NodeId, bool)>,
    /// Contenido nuevo de `<canvas>` (el ultimo de cada uno).
    pub canvases: Vec<(NodeId, Option<w::Bitmap>)>,
    /// `<canvas>` que pasan a mostrar una capa del anfitrion, o dejan de hacerlo.
    pub canvas_layers: Vec<(NodeId, Option<w::CanvasLayer>)>,
    /// Se quito algun nodo.
    pub removed: bool,
    /// Elementos cuyo texto cambio.
    pub texts: Vec<NodeId>,
    /// Elementos cuyo atributo `style` cambio un script (lo juzga la CSP; el que pone el CSSOM ya
    /// queda admitido).
    pub style_attrs: Vec<NodeId>,
    /// Politicas CSP de `<meta>` puestos por scripts: se atienden antes que todo lo demas.
    pub csp: Vec<String>,
    /// Controles cuyo valor o marca cambiaron los scripts.
    pub controls: Vec<NodeId>,
    pub focus: Option<Option<NodeId>>,
    /// (elemento, alineacion vertical).
    pub reveal: Vec<(NodeId, crate::input::Align)>,
    pub scrolled: bool,
    /// Formularios que los scripts enviaron.
    pub submitted: Vec<NodeId>,
    next_fetch: u64,
    next_ws: u64,
}

/// Orden de un script sobre una conexion WebSocket.
pub(crate) enum WsOp {
    Open(u64, w::WsOpen),
    Send(u64, w::WsData),
    Close(u64, Option<u16>, String),
    Abort(u64),
}

impl Queue {
    /// Saca lo pendiente. El contador de peticiones sigue: sus identificadores no se repiten.
    pub fn take(&mut self) -> Queue {
        let (next_fetch, next_ws) = (self.next_fetch, self.next_ws);
        std::mem::replace(self, Queue { next_fetch, next_ws, ..Queue::default() })
    }

    /// Guarda algo para el portapapeles; `false` si hay demasiado pendiente. De las copias que
    /// no esperan respuesta solo queda la ultima.
    fn clipboard(&mut self, op: ClipboardOp) -> bool {
        if matches!(op, ClipboardOp::Write(0, _)) {
            self.clipboard.retain(|o| !matches!(o, ClipboardOp::Write(0, _)));
        }
        let bytes: usize = self.clipboard.iter().map(ClipboardOp::bytes).sum();
        let room = self.clipboard.len() < crate::limits::MAX_CLIPBOARD_OPS && bytes.saturating_add(op.bytes()) <= 2 * crate::limits::MAX_CLIPBOARD_PIXELS;
        if room {
            self.clipboard.push(op);
        }
        room
    }
}

/// Reloj del documento: el del sistema adelantado lo que marca `tick` (el anfitrion puede ir por
/// delante), o, con el reloj manual ([`crate::Page::set_manual_clock`], pruebas), solo el que marca
/// `tick`: entre dos `tick` no pasa el tiempo, aunque la maquina tarde.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DocTime {
    ahead: Duration,
    fixed: Option<Instant>,
    /// Con `fixed`, lo que avanza en cada lectura de los scripts (ver
    /// [`crate::Page::set_manual_clock_step`]).
    step: Duration,
    /// La rejilla de `performance.now()` del documento, si ejecuta scripts.
    grid: Option<Grid>,
}

/// Los instantes que da `performance.now()`: multiplos de su resolucion desde su origen. Lo que
/// llega a la vista y a las animaciones cae en ellos; con el instante exacto, leer una posicion
/// o una opacidad daria un reloj mucho mas fino.
#[derive(Clone, Copy, Debug)]
struct Grid {
    origin: Instant,
    res_ms: f64,
}

impl Grid {
    /// `at` como lo daria `performance.now()`: el mismo redondeo, con el mismo salto.
    fn snap(self, at: Instant) -> Instant {
        let ms = at.saturating_duration_since(self.origin).as_secs_f64() * 1000.0;
        let steps = (rsm_webapi::clamp_time(ms, self.res_ms) / self.res_ms).round();
        self.origin + Duration::from_nanos(steps as u64 * (self.res_ms * 1e6).round() as u64)
    }
}

impl DocTime {
    /// El del sistema, `ahead` por delante.
    pub(crate) fn ahead(ahead: Duration) -> DocTime {
        DocTime { ahead, fixed: None, step: Duration::ZERO, grid: None }
    }
    /// Parado en `at` hasta el siguiente `tick`.
    pub(crate) fn fixed(at: Instant) -> DocTime {
        DocTime { ahead: Duration::ZERO, fixed: Some(at), step: Duration::ZERO, grid: None }
    }
    /// El mismo, avanzando `step` en cada lectura de los scripts si esta parado.
    pub(crate) fn with_step(self, step: Duration) -> DocTime {
        DocTime { step, ..self }
    }
    /// El instante del reloj manual, si lo es.
    pub(crate) fn fixed_at(self) -> Option<Instant> {
        self.fixed
    }
    /// El mismo, con los instantes en la rejilla de un documento creado en `origin`.
    fn with_grid(self, origin: Instant, isolated: bool) -> DocTime {
        let res_ms = if isolated { rsm_webapi::limits::ISOLATED_TIMER_RESOLUTION_MS } else { rsm_webapi::limits::TIMER_RESOLUTION_MS };
        DocTime { grid: Some(Grid { origin, res_ms }), ..self }
    }
    /// El mismo, con la rejilla de `other`: la del documento no cambia con cada `tick`.
    pub(crate) fn on_grid_of(self, other: DocTime) -> DocTime {
        DocTime { grid: other.grid, ..self }
    }
    /// El instante exacto, para plazos y temporizadores.
    fn raw(self) -> Instant {
        self.fixed.unwrap_or_else(|| Instant::now() + self.ahead)
    }
    /// `at` en la rejilla del documento.
    pub(crate) fn snap(self, at: Instant) -> Instant {
        self.grid.map_or(at, |g| g.snap(at))
    }
    /// El instante de la vista.
    pub(crate) fn now(self) -> Instant {
        self.snap(self.raw())
    }
}

struct Clock {
    start: Instant,
    time: Cell<DocTime>,
    /// Instante fijo mientras corre una tarea de los scripts, para lo que hacen con la vista:
    /// una animacion puesta en un instante y su estilo leido despues en la misma tarea se
    /// muestrean en el mismo momento, como en los navegadores (el estilo no avanza dentro de una
    /// tarea). `performance.now()` sigue avanzando.
    held: Cell<Option<Instant>>,
}

impl Clock {
    fn read(&self) -> DocTime {
        let t = self.time.get();
        if let Some(at) = t.fixed
            && !t.step.is_zero()
        {
            self.time.set(DocTime { fixed: Some(at + t.step), ..t });
        }
        t
    }
    fn now(&self) -> Instant {
        self.read().now()
    }
    fn view_now(&self) -> Instant {
        self.held.get().unwrap_or_else(|| self.now())
    }
    fn ms(&self) -> f64 {
        // Sin redondear: los temporizadores lo quieren exacto, y `performance.now()` lo redondea.
        self.read().raw().saturating_duration_since(self.start).as_secs_f64() * 1000.0
    }
}

/// Del `sandbox` del documento: si lo deja con origen opaco, lo que le deja navegar (ver
/// `WindowOptions::sandbox_navigation`) y si lo deja sin formularios.
pub(crate) type Sandbox = (bool, Option<(bool, bool)>, bool);

/// Ventana de scripts de un documento, con lo que comparte con su `Host`.
pub(crate) struct Script {
    pub window: w::Window,
    pub loan: Loan<View>,
    pub q: Rc<RefCell<Queue>>,
    clock: Rc<Clock>,
}

impl Script {
    /// Crea la ventana, que se queda con el parser. `doc` es (URL, tipo, codificacion) del
    /// documento; `clock`, el origen de su reloj y el adelanto actual, y `env`, con que despertar
    /// al motor, sus fuentes y, si comparte runtime con otros documentos, su agente y su pagina.
    /// Falla si el motor JS no arranca.
    pub fn new(
        o: &ScriptOptions,
        parser: Parser,
        doc: (&Url, &str, &str),
        csp: Vec<String>,
        clock: (Instant, DocTime),
        frame: Option<&host::FrameOptions>,
        env: (host::Waker, std::sync::Arc<rsm_text::FontDb>, Option<(&mut w::Agent, u32)>, Sandbox),
    ) -> Result<Script, String> {
        let ((url, content_type, charset), (start, time), (waker, fonts, agent, (opaque, sandbox_navigation, sandboxed_forms))) = (doc, clock, env);
        let loan: Loan<View> = Rc::default();
        let q: Rc<RefCell<Queue>> = Rc::default();
        // El reloj de la pagina cuenta desde que se pidio el documento: lo que tardo la respuesta ya
        // ha pasado. `responseStart` es la ultima marca.
        let waited = o.navigation.response.marks.last().copied().unwrap_or(0.0).clamp(0.0, 3_600_000.0);
        let start = start.checked_sub(std::time::Duration::from_secs_f64(waited / 1000.0)).unwrap_or(start);
        let time = time.with_grid(start, o.cross_origin_isolated);
        let clock = Rc::new(Clock { start, time: Cell::new(time), held: Cell::new(None) });
        let bridge = Bridge {
            view: loan.clone(),
            q: q.clone(),
            services: o.services.clone(),
            clock: clock.clone(),
            waker,
            threads: None,
            kit: None,
            fonts,
            audio_thread: o.audio_thread,
        };
        let options = w::WindowOptions {
            url: url.as_str().to_string(),
            referrer: o.referrer.clone(),
            content_type: content_type.to_string(),
            charset: charset.to_string(),
            languages: o.languages.clone(),
            limits: rsm_js::Limits { heap_bytes: o.heap_bytes, ..rsm_js::Limits::default() },
            task_time_limit: o.task_time,
            budget_clock: o.budget_clock,
            csp,
            cookies_allowed: o.cookies_allowed,
            data_blocked: o.data_blocked,
            time_origin: o.time_origin_ms,
            navigation: o.navigation.clone(),
            cross_origin_isolated: o.cross_origin_isolated,
            frame_depth: frame.map_or(0, |f| f.depth.max(1)),
            ancestor_origins: frame.map(|f| f.ancestor_origins.clone()).unwrap_or_default(),
            frame_name: frame.map(|f| f.name.clone()).unwrap_or_default(),
            origin: if opaque { Some("null".to_string()) } else { frame.map(|f| f.origin.clone()) },
            sandboxed_origin: opaque,
            sandbox_navigation,
            sandboxed_forms,
            base_url: frame.filter(|f| !f.base.is_empty() && url.scheme() == "about").map(|f| f.base.clone()),
            budget: o.budget.clone(),
            canvas_noise: o.canvas_noise,
            pdf_viewer: o.pdf_viewer,
        };
        let bridge: Box<dyn w::Host> = Box::new(bridge);
        // En el runtime de su agente, si lo tiene y cabe; si no, con uno suyo.
        let made = match agent {
            Some((agent, page)) => w::Window::new_in(agent, page, bridge, options.clone(), parser)?,
            None => Err((bridge, parser)),
        };
        let mut window = match made {
            Ok(window) => window,
            Err((bridge, parser)) => w::Window::with_parser(bridge, options, parser)?,
        };
        let zone: Vec<(i64, i32)> = o.time_zone.iter().map(|c| (c.from_ms, c.offset_min)).collect();
        window.set_timezone(&zone);
        Ok(Script { window, loan, q, clock })
    }

    pub(crate) fn set_clock(&self, time: DocTime) {
        self.clock.time.set(time.on_grid_of(self.clock.time.get()));
    }

    /// El reloj tal como lo dejaron las lecturas de los scripts.
    pub(crate) fn clock_time(&self) -> DocTime {
        self.clock.time.get()
    }

    /// Fija el instante de la vista hasta [`Script::release_clock`] (ver [`Clock::held`]);
    /// dentro de otra tarea ya fijada se conserva el de fuera. Devuelve lo que habia.
    pub fn hold_clock(&self) -> Option<Instant> {
        let outer = self.clock.held.get();
        if outer.is_none() {
            self.clock.held.set(Some(self.clock.now()));
        }
        outer
    }

    pub fn release_clock(&self, outer: Option<Instant>) {
        self.clock.held.set(outer);
    }

    /// Milisegundos del reloj de los scripts.
    pub fn now_ms(&self) -> f64 {
        self.clock.ms()
    }

    /// Instante del reloj del motor que corresponde a `ms` del de los scripts.
    pub fn instant(&self, ms: f64) -> Instant {
        self.clock.start + Duration::from_secs_f64((ms.max(0.0) / 1000.0).min(1e9))
    }
}

fn level(l: w::ConsoleLevel) -> ConsoleLevel {
    match l {
        w::ConsoleLevel::Log => ConsoleLevel::Log,
        w::ConsoleLevel::Debug => ConsoleLevel::Debug,
        w::ConsoleLevel::Info => ConsoleLevel::Info,
        w::ConsoleLevel::Warn => ConsoleLevel::Warn,
        w::ConsoleLevel::Error => ConsoleLevel::Error,
    }
}

fn rect(r: rsm_layout::Rect) -> w::Rect {
    w::Rect { x: f64::from(r.x), y: f64::from(r.y), width: f64::from(r.w), height: f64::from(r.h) }
}

/// Longitud en px de un valor resuelto como `12px`.
fn px(st: &rsm_css::ComputedStyle, property: &str) -> f32 {
    st.resolved_value(property).strip_suffix("px").and_then(|v| v.parse().ok()).unwrap_or(0.0)
}

/// El nombre de un pseudoelemento sin sus dos puntos: uno o dos, no mas.
fn pseudo_name(p: &str) -> &str {
    p.strip_prefix("::").or_else(|| p.strip_prefix(':')).unwrap_or(p)
}

/// Estilo de un pseudoelemento al que no alcanza ninguna regla: hereda del elemento, y `::before`
/// y `::after` no generan contenido. `None` si el nombre no es de un pseudoelemento.
fn empty_pseudo_style(element: &rsm_css::ComputedStyle, pseudo: &str) -> Option<Rc<rsm_css::ComputedStyle>> {
    let (display, generated) = match pseudo_name(pseudo) {
        "before" | "after" => (Display::Inline, true),
        "first-line" | "first-letter" | "selection" => (Display::Inline, false),
        "marker" => (Display::InlineBlock, false),
        "backdrop" | "placeholder" => (Display::Block, false),
        _ => return None,
    };
    let mut st = rsm_css::ComputedStyle::inheriting(element, &rsm_css::ComputedStyle::initial());
    st.set(PropertyValue::display(display));
    if generated {
        st.set(PropertyValue::content(Content::None));
    }
    Some(Rc::new(st))
}

/// Posicion en bytes de un desplazamiento en unidades UTF-16.
fn utf16_to_byte(s: &str, units: u32) -> usize {
    let mut left = units as usize;
    for (i, c) in s.char_indices() {
        if left == 0 {
            return i;
        }
        left = left.saturating_sub(c.len_utf16());
    }
    s.len()
}

mod frameview;

struct Bridge {
    view: Loan<View>,
    q: Rc<RefCell<Queue>>,
    services: Rc<RefCell<dyn ScriptServices>>,
    clock: Rc<Clock>,
    waker: host::Waker,
    /// Servicios de los workers, creados con el primero.
    threads: Option<std::sync::Arc<dyn w::ThreadServices>>,
    /// Rasterizador y texto de los lienzos, creados con el primero.
    kit: Option<std::sync::Arc<crate::canvas2d::CanvasKit>>,
    fonts: std::sync::Arc<rsm_text::FontDb>,
    /// Ver `ScriptOptions::audio_thread`.
    audio_thread: Option<fn()>,
}

/// Lo que los workers piden desde su hilo: la criptografia del anfitrion y despertar al motor.
struct Threads {
    crypto: std::sync::Arc<dyn host::ThreadCrypto>,
    waker: host::Waker,
    kit: Option<std::sync::Arc<crate::canvas2d::CanvasKit>>,
    gl: Option<std::sync::Arc<dyn host::ThreadWebGl>>,
    /// Lo que decodifica el sistema, como lo tenia la pagina al crear el primer worker.
    formats: rsm_media::mime::Formats,
    files: Option<std::sync::Arc<dyn host::ThreadFiles>>,
}

impl w::ThreadServices for Threads {
    fn random_bytes(&self, out: &mut [u8]) {
        self.crypto.random_bytes(out);
    }
    fn digest(&self, algorithm: w::DigestAlgorithm, data: &[u8]) -> Option<Vec<u8>> {
        let alg = match algorithm {
            w::DigestAlgorithm::Sha1 => host::DigestAlg::Sha1,
            w::DigestAlgorithm::Sha256 => host::DigestAlg::Sha256,
            w::DigestAlgorithm::Sha384 => host::DigestAlg::Sha384,
            w::DigestAlgorithm::Sha512 => host::DigestAlg::Sha512,
        };
        self.crypto.digest(alg, data)
    }
    fn wake(&self) {
        (self.waker)();
    }
    fn canvas_backend(&self) -> Option<Box<dyn w::CanvasBackend>> {
        Some(Box::new(crate::canvas2d::GfxCanvas::new(self.kit.clone()?)))
    }
    fn decode_image(&self, bytes: &[u8]) -> Option<w::Bitmap> {
        crate::canvas2d::decode(bytes)
    }
    fn webgl_backend(&self) -> Option<Box<dyn w::WebGlBackend>> {
        self.gl.as_ref()?.backend()
    }
    fn webgl2_enabled(&self) -> bool {
        self.gl.as_ref().is_some_and(|g| g.webgl2_enabled())
    }
    fn can_play_type(&self, mime: &str) -> &'static str {
        self.formats.can_play_type(mime)
    }
    fn mse_webm(&self, mime: &str) -> bool {
        self.formats.mse_webm(mime)
    }
    fn file_read_now(&self, file: u64, offset: u64, len: u32) -> Option<Vec<u8>> {
        self.files.as_ref()?.read(file, offset, len)
    }
}

impl Bridge {
    /// Rasterizador de lienzos de la pagina (tambien para sus workers).
    fn kit(&mut self) -> Option<std::sync::Arc<crate::canvas2d::CanvasKit>> {
        if self.kit.is_none() {
            self.kit = Some(crate::canvas2d::CanvasKit::new(self.fonts.clone()));
        }
        self.kit.clone()
    }

    /// Usa la vista prestada. Fuera de un prestamo (no deberia ocurrir) responde `d`.
    /// Formatos para una respuesta que depende del proceso de GPU: si el navegador aun no sabe
    /// que decodifica, se espera a que lo diga ([`host::ScriptServices::decided_media_formats`]).
    fn gpu_formats(&mut self) -> rsm_media::mime::Formats {
        let Some(f) = self.view(None, |v, _| Some(v.shared.media.borrow().formats())) else { return rsm_media::mime::Formats::new(Vec::new()) };
        if f.gpu_decided() {
            return f;
        }
        let Some(decided) = self.services.borrow_mut().decided_media_formats() else { return f };
        self.view((), |v, _| v.shared.media.borrow_mut().set_formats(decided.clone()));
        decided
    }

    fn view<R>(&mut self, d: R, f: impl FnOnce(&mut View, Instant) -> R) -> R {
        let now = self.clock.view_now();
        match self.view.borrow_mut().as_deref_mut() {
            Some(v) => f(v, now),
            None => d,
        }
    }

    /// Como [`Bridge::view`], con estilos y layout al dia.
    fn fresh<R>(&mut self, doc: &Document, d: R, f: impl FnOnce(&mut View) -> R) -> R {
        self.view(d, |v, now| {
            v.flush_for_script(doc, now);
            f(v)
        })
    }

    fn services<R>(&mut self, d: R, f: impl FnOnce(&mut dyn ScriptServices) -> R) -> R {
        match self.services.try_borrow_mut() {
            Ok(mut s) => f(&mut *s),
            Err(_) => d,
        }
    }

    fn storage(&mut self, kind: w::StorageKind, op: StorageOp<'_>) -> Result<StorageReply, w::StorageError> {
        let session = kind == w::StorageKind::Session;
        self.services(Err(host::StorageError::Denied), |s| s.storage(session, op)).map_err(|e| match e {
            host::StorageError::Quota => w::StorageError::Quota,
            host::StorageError::Denied => w::StorageError::Denied,
        })
    }

    /// Abre un dialogo y espera la respuesta (ver `ScriptServices::dialog`).
    fn dialog(&mut self, kind: host::ScriptDialog<'_>, message: &str) -> Option<String> {
        self.services(None, |s| s.dialog(kind, crate::util::truncate(message, MAX_DIALOG)))
    }

    /// Caja de contenido de un elemento: (ancho, alto), a partir de su caja de borde.
    /// La caja de borde y la de contenido, sin transformaciones.
    fn content_size(v: &View, node: NodeId) -> Option<((f32, f32), f32, f32)> {
        let b = v.layout.border_size(node)?;
        let st = v.styles.style(node)?;
        let w = b.0 - px(&st, "border-left-width") - px(&st, "border-right-width") - px(&st, "padding-left") - px(&st, "padding-right");
        let h = b.1 - px(&st, "border-top-width") - px(&st, "border-bottom-width") - px(&st, "padding-top") - px(&st, "padding-bottom");
        Some((b, w.max(0.0), h.max(0.0)))
    }
}

/// `transform` de un elemento con transformacion: la matriz de su caja, o `none` sin ella, como
/// en Chrome. `None` deja el valor computado.
fn resolved_transform(v: &View, doc: &Document, node: NodeId, st: &rsm_css::ComputedStyle) -> Option<String> {
    match v.layout.border_size(node) {
        // Los porcentajes se refieren a la caja que dice `transform-box`.
        Some((w, h)) => {
            let content = matches!(st.effects.transform_box, TransformBox::ContentBox | TransformBox::FillBox);
            let (w, h) = content.then(|| Bridge::content_size(v, node)).flatten().map_or((w, h), |(_, cw, ch)| (cw, ch));
            Some(st.effects.transform.resolved(w, h))
        }
        // Las formas de un `<svg>` no tienen caja CSS: queda lo computado.
        None if doc.element(node).is_some_and(|e| e.namespace == rsm_dom::Namespace::Svg) => None,
        None => Some("none".into()),
    }
}

/// `min-width` y `min-height: auto` solo siguen siendo `auto` en un elemento flexible o de
/// rejilla; en los demas son `0px`, como en Chrome.
fn resolved_min_size(v: &View, doc: &Document, node: NodeId, st: &rsm_css::ComputedStyle) -> Option<String> {
    use rsm_css::values::{Display, Position};
    let boxed = !matches!(st.layout.display, Display::None | Display::Contents);
    let in_flow = !matches!(st.layout.position, Position::Absolute | Position::Fixed);
    let container = std::iter::successors(doc.flat_parent(node), |&n| doc.flat_parent(n))
        .find_map(|n| v.styles.style(n).map(|s| s.layout.display).filter(|d| *d != Display::Contents));
    let item = matches!(container, Some(Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid));
    // Con `aspect-ratio` tambien se queda en `auto` el de cualquier caja.
    let kept = boxed && (item && in_flow || st.layout.aspect_ratio.ratio.is_some());
    (!kept).then(|| "0px".to_string())
}

/// El `<svg>` mas externo que contiene a un elemento y su caja de contenido.
struct SvgOuter {
    root: NodeId,
    /// Desde la caja de borde hasta la de contenido.
    offset: (f32, f32),
    size: (f32, f32),
}

impl Bridge {
    /// `None` si el `<svg>` mas externo no tiene caja.
    fn svg_outer(v: &View, doc: &Document, node: NodeId) -> Option<SvgOuter> {
        let (mut root, mut cur) = (node, node);
        while let Some(p) = doc.get(cur).and_then(|x| x.parent()) {
            if !doc.element(p).is_some_and(|e| e.namespace == rsm_dom::Namespace::Svg) {
                break;
            }
            if doc.element(p).is_some_and(|e| e.name == *"svg") {
                root = p;
            }
            cur = p;
        }
        let border = v.layout.offset_rect(doc, root)?;
        let st = v.styles.style(root)?;
        let side = |s: &str| (px(&st, &format!("border-{s}-width")), px(&st, &format!("padding-{s}")));
        let ((bl, pl), (br, pr), (bt, pt), (bb, pb)) = (side("left"), side("right"), side("top"), side("bottom"));
        let size = ((border.w - bl - br - pl - pr).max(0.0), (border.h - bt - bb - pt - pb).max(0.0));
        Some(SvgOuter { root, offset: (bl + pl, bt + pt), size })
    }

    /// De las coordenadas de `node`, que esta dentro de un `<svg>`, a las de la ventana: (`getCTM`,
    /// `getScreenCTM`).
    fn svg_transforms(v: &View, doc: &Document, node: NodeId) -> Option<(rsm_gfx::Transform, rsm_gfx::Transform)> {
        let o = Bridge::svg_outer(v, doc, node)?;
        let shaper = v.shared.shaper();
        let (near, outer) = crate::svg::ctm(doc, Some((&v.styles, &v.svg_hidden.1)), &shaper, node, o.size)?;
        let [a, b, c, d, e, f] = v.layout.client_transform(o.root)?;
        let screen = rsm_gfx::Transform::new(a, b, c, d, e, f).pre(&rsm_gfx::Transform::translate(o.offset.0, o.offset.1)).pre(&outer);
        Some((near, screen))
    }

    /// Caja en la ventana de un elemento de dentro de un `<svg>`, que no tiene caja de maquetado:
    /// la de su geometria ya transformada. `None` si no es uno o no se dibuja.
    fn svg_client_rect(v: &View, doc: &Document, node: NodeId) -> Option<rsm_layout::Rect> {
        let svg = |n: NodeId| doc.element(n).filter(|e| e.namespace == rsm_dom::Namespace::Svg);
        let parent = |n: &NodeId| doc.get(*n).and_then(|x| x.parent()).filter(|p| svg(*p).is_some());
        svg(node)?;
        parent(&node)?;
        let apart = |n: NodeId| {
            let Some(e) = svg(n) else { return true };
            let name = e.name.as_str();
            matches!(
                &*name,
                "defs" | "symbol" | "clipPath" | "mask" | "marker" | "pattern" | "linearGradient" | "radialGradient" | "filter" | "title" | "desc" | "metadata"
            ) || e.attr("display").is_some_and(|d| d.trim() == "none")
                || v.styles.style(n).is_some_and(|s| s.layout.display == rsm_css::values::Display::None)
        };
        if std::iter::successors(Some(node), parent).any(apart) {
            return None;
        }
        let o = Bridge::svg_outer(v, doc, node)?;
        let shaper = v.shared.shaper();
        // Sin nada que dibujar (un `<g>` vacio), un punto en el origen.
        let b = crate::svg::geometry(doc, Some((&v.styles, &v.svg_hidden.1)), &shaper, node, o.size, None, Some(&*v.shared))?.bbox.unwrap_or_default();
        let screen = Bridge::svg_transforms(v, doc, node)?.1;
        let corners = [(b.x, b.y), (b.x + b.w, b.y), (b.x, b.y + b.h), (b.x + b.w, b.y + b.h)].map(|(x, y)| screen.apply(rsm_gfx::Point::new(x, y)));
        let (xs, ys) = (corners.map(|p| p.x), corners.map(|p| p.y));
        let low = |a: [f32; 4]| a.into_iter().fold(f32::MAX, f32::min);
        let high = |a: [f32; 4]| a.into_iter().fold(f32::MIN, f32::max);
        Some(rsm_layout::Rect::new(low(xs), low(ys), high(xs) - low(xs), high(ys) - low(ys)))
    }

    /// `scrollTo` (a una posicion) y `scrollBy` (con direccion), con su `scroll-snap`.
    fn scroll(&mut self, doc: &Document, node: Option<NodeId>, to: (f64, f64), behavior: w::ScrollBehavior, relative: bool) {
        let Some(n) = node.or(doc.document_element()) else { return };
        self.q.borrow_mut().scrolled = true;
        self.view((), |v, now| {
            v.flush_for_script(doc, now);
            let finite = |v: f64| if v.is_finite() { v as f32 } else { 0.0 };
            if controls::scroll_field(v, doc, n, (finite(to.0), finite(to.1))) {
                return;
            }
            let from = relative.then(|| v.layout.scroll_metrics(n)).map(|m| (m.left, m.top));
            let (x, y) = v.layout.snap_scroll(n, from, (finite(to.0), finite(to.1)));
            if behavior == w::ScrollBehavior::Smooth {
                v.glide_to(doc, n, x, y, now, Duration::from_millis(300));
            } else {
                v.stop_glide(n);
                v.root_scripted |= v.scroll_to(doc, n, x, y) && doc.document_element() == Some(n);
            }
        });
    }
}

impl w::Host for Bridge {
    fn control_synced(&mut self, doc: &Document, node: NodeId, state: &w::ControlState) {
        self.view((), |v, _| {
            v.mirror_control(doc, node, state);
        });
    }
    fn now(&mut self) -> f64 {
        self.clock.ms()
    }

    fn audio_open(&mut self, sample_rate: f32, channels: u32) -> Option<u32> {
        self.view(None, |v, _| v.shared.media.borrow_mut().audio_open(sample_rate, channels))
    }
    fn audio_write(&mut self, id: u32, samples: &[f32]) -> usize {
        self.view(0, |v, _| v.shared.media.borrow_mut().audio.write(id, samples))
    }
    fn audio_position(&mut self, id: u32) -> Option<f64> {
        self.view(None, |v, _| v.shared.media.borrow().audio.position(id))
    }
    fn audio_pause(&mut self, id: u32, paused: bool) {
        self.view((), |v, _| v.shared.media.borrow_mut().audio.pause(id, paused));
    }
    fn audio_close(&mut self, id: u32) {
        self.view((), |v, _| v.shared.media.borrow_mut().audio.close(id));
    }
    fn audio_thread(&mut self) -> Option<fn()> {
        self.audio_thread
    }
    fn audio_stream(&mut self, id: u32) -> Option<Box<dyn w::AudioStream>> {
        self.view(None, |v, _| v.shared.media.borrow().audio.stream(id).map(|s| Box::new(s) as Box<dyn w::AudioStream>))
    }

    fn console(&mut self, l: w::ConsoleLevel, message: &str, source: &str, line: u32) {
        let mut q = self.q.borrow_mut();
        if q.console.len() >= MAX_CONSOLE {
            q.console_dropped += 1;
            return;
        }
        q.console.push((level(l), crate::util::truncate(message, 4096).to_string(), crate::util::truncate(source, 1024).to_string(), line));
    }
    fn alert(&mut self, message: &str) {
        self.dialog(host::ScriptDialog::Alert, message);
    }
    fn confirm(&mut self, message: &str) -> bool {
        self.dialog(host::ScriptDialog::Confirm, message).is_some()
    }
    fn prompt(&mut self, message: &str, default: &str) -> Option<String> {
        self.dialog(host::ScriptDialog::Prompt(crate::util::truncate(default, MAX_DIALOG)), message)
    }

    fn screen_info(&mut self) -> Option<w::ScreenInfo> {
        self.view(None, |v, _| v.env.screen)
    }
    fn viewport(&mut self) -> w::Viewport {
        self.view(w::Viewport::default(), |v, _| {
            let (width, height) = v.env.css_size();
            let (x, y) = v.root.map(|r| v.layout.scroll_metrics(r)).map_or((0.0, 0.0), |m| (m.left, m.top));
            w::Viewport {
                width: f64::from(width),
                height: f64::from(height),
                scroll_x: f64::from(x),
                scroll_y: f64::from(y),
                device_pixel_ratio: f64::from(v.env.px()),
            }
        })
    }
    fn client_rects(&mut self, doc: &Document, node: NodeId) -> Vec<w::Rect> {
        self.fresh(doc, Vec::new(), |v| match Bridge::svg_client_rect(v, doc, node) {
            Some(r) => vec![rect(r)],
            None => v.layout.client_rects(node).into_iter().map(rect).collect(),
        })
    }
    fn range_rects(&mut self, doc: &Document, start: (NodeId, u32), end: (NodeId, u32)) -> Vec<w::Rect> {
        self.fresh(doc, Vec::new(), |v| {
            let text = |n: NodeId| doc.get(n).and_then(|x| x.as_text()).map(|t| t.to_string());
            if start.0 == end.0
                && let Some(t) = text(start.0)
            {
                return v.layout.range_rects(start.0, utf16_to_byte(&t, start.1)..utf16_to_byte(&t, end.1)).into_iter().map(rect).collect();
            }
            // Como en el estandar (CSSOM View): el trozo elegido de cada texto y las cajas de los
            // elementos elegidos enteros. Un `<h1>` de dos lineas da sus dos lineas de texto, no
            // su caja.
            let mut out = Vec::new();
            if let Some(t) = text(start.0) {
                out.extend(v.layout.range_rects(start.0, utf16_to_byte(&t, start.1)..t.len()).into_iter().map(rect));
            }
            let (first, stop) = range_walk(doc, start, end);
            let mut cur = first;
            let mut budget = crate::limits::MAX_RANGE_RECT_NODES;
            let mut whole = std::collections::HashSet::new();
            while let Some(n) = cur.filter(|n| Some(*n) != stop) {
                budget -= 1;
                if budget == 0 {
                    break;
                }
                let Some(node) = doc.get(n) else { break };
                if let Some(t) = node.as_text() {
                    out.extend(v.layout.range_rects(n, 0..t.len()).into_iter().map(rect));
                    cur = after(doc, n);
                } else if node.as_element().is_some() {
                    // Como Chrome: la caja de cada elemento elegido entero cuyo padre no lo esta, y
                    // ademas el texto de dentro.
                    if !stop.is_some_and(|s| doc.ancestors(s).any(|a| a == n)) {
                        if !node.parent().is_some_and(|p| whole.contains(&p)) {
                            out.extend(v.layout.client_rects(n).into_iter().map(rect));
                        }
                        whole.insert(n);
                    }
                    cur = node.first_child().or_else(|| after(doc, n));
                } else {
                    cur = after(doc, n);
                }
            }
            if let Some(t) = text(end.0) {
                out.extend(v.layout.range_rects(end.0, 0..utf16_to_byte(&t, end.1)).into_iter().map(rect));
            }
            out
        })
    }
    fn font_faces(&mut self, doc: &Document) -> Vec<w::FontFaceEntry> {
        self.fresh(doc, Vec::new(), |v| {
            let faces = v.font_faces();
            faces.iter().map(|r| crate::fonts::entry(r, v.face_key(r), v.fonts.status(r))).collect()
        })
    }
    fn font_face_create(&mut self, doc: &Document, css: &str) -> Option<usize> {
        self.view(None, |v, _| v.create_font_face(doc, css))
    }
    fn font_face_status(&mut self, key: usize) -> &'static str {
        self.view("error", |v, _| v.font_face_status(key))
    }
    fn font_face_add(&mut self, key: usize, added: bool) -> bool {
        self.view(false, |v, _| v.add_font_face(key, added))
    }
    fn font_face_load(&mut self, doc: &Document, key: usize) {
        self.view((), |v, now| v.load_font_face(doc, key, now))
    }
    fn scroll_metrics(&mut self, doc: &Document, node: Option<NodeId>) -> w::ScrollMetrics {
        self.fresh(doc, w::ScrollMetrics::default(), |v| {
            let root = doc.document_element();
            let Some(n) = node.or(root) else { return w::ScrollMetrics::default() };
            let m = v.layout.scroll_metrics(n);
            let c = v.layout.client_rect(n);
            let (cw, ch) = if Some(n) == root {
                // El viewport sin sus barras de desplazamiento (el marco de la raiz ya las resta).
                let (vw, vh) = v.env.css_size();
                let inner = |c: f32, full: f32| if c > 0.0 { c.min(full) } else { full };
                (inner(c.w, vw), inner(c.h, vh))
            } else {
                (c.w, c.h)
            };
            // Un campo de texto desplaza lo suyo, que no tiene cajas.
            let (cw, width, height, (left, top)) =
                controls::scroll_extent(v, doc, n, (cw, ch)).unwrap_or((cw, m.width.max(cw), m.height.max(ch), (m.left, m.top)));
            w::ScrollMetrics {
                scroll_left: f64::from(left),
                scroll_top: f64::from(top),
                scroll_width: f64::from(width),
                scroll_height: f64::from(height),
                client_left: if Some(n) == root { 0.0 } else { f64::from(c.x) },
                client_top: if Some(n) == root { 0.0 } else { f64::from(c.y) },
                client_width: f64::from(cw),
                client_height: f64::from(ch),
            }
        })
    }
    fn offset_box(&mut self, doc: &Document, node: NodeId) -> w::OffsetBox {
        self.fresh(doc, w::OffsetBox::default(), |v| {
            let Some(r) = v.layout.offset_rect(doc, node) else { return w::OffsetBox::default() };
            w::OffsetBox {
                parent: v.layout.offset_parent(doc, node),
                left: f64::from(r.x.round()),
                top: f64::from(r.y.round()),
                width: f64::from(r.w.round()),
                height: f64::from(r.h.round()),
            }
        })
    }
    fn scroll_to(&mut self, doc: &Document, node: Option<NodeId>, x: f64, y: f64, behavior: w::ScrollBehavior) {
        self.scroll(doc, node, (x, y), behavior, false);
    }
    fn scroll_relative(&mut self, doc: &Document, node: Option<NodeId>, x: f64, y: f64, behavior: w::ScrollBehavior) {
        self.scroll(doc, node, (x, y), behavior, true);
    }
    fn scroll_into_view(&mut self, _doc: &Document, node: NodeId, block: &str, _inline: &str, _behavior: w::ScrollBehavior) {
        let mut q = self.q.borrow_mut();
        if q.reveal.len() < 64 {
            q.reveal.push((node, align(block)));
        }
    }
    fn element_from_point(&mut self, doc: &Document, x: f64, y: f64) -> Option<NodeId> {
        self.fresh(doc, None, |v| v.hit_test(doc, x as f32, y as f32).map(|h| h.element))
    }
    fn elements_from_point(&mut self, doc: &Document, x: f64, y: f64) -> Vec<NodeId> {
        self.fresh(doc, Vec::new(), |v| v.elements_at(doc, x as f32, y as f32))
    }
    fn modify_selection(&mut self, doc: &Document, selection: [(NodeId, u32); 2], extend: bool, forward: bool, unit: w::Granularity) -> Option<(NodeId, u32)> {
        self.fresh(doc, None, |v| v.modify_selection(doc, selection[0], selection[1], extend, forward, unit))
    }
    fn caret_from_point(&mut self, doc: &Document, x: f64, y: f64) -> Option<(NodeId, u32, Option<w::Rect>)> {
        self.fresh(doc, None, |v| {
            let (node, offset, rect) = v.caret_from_point(doc, x as f32, y as f32)?;
            let rect = rect.map(|r| w::Rect { x: f64::from(r.x), y: f64::from(r.y), width: 0.0, height: f64::from(r.h) });
            Some((node, offset, rect))
        })
    }
    fn svg_geometry(&mut self, doc: &Document, node: NodeId, at: Option<f64>) -> Option<w::SvgGeometry> {
        self.fresh(doc, None, |v| {
            let vp = Bridge::svg_outer(v, doc, node).map_or((0.0, 0.0), |o| o.size);
            let shaper = v.shared.shaper();
            let g = crate::svg::geometry(doc, Some((&v.styles, &v.svg_hidden.1)), &shaper, node, vp, at.map(|a| a as f32), Some(&*v.shared))?;
            let r = |b: rsm_gfx::Rect| w::Rect { x: f64::from(b.x), y: f64::from(b.y), width: f64::from(b.w), height: f64::from(b.h) };
            Some(w::SvgGeometry { bbox: g.bbox.map(r), length: f64::from(g.length), point: g.point.map(|p| (f64::from(p.x), f64::from(p.y))) })
        })
    }
    fn svg_text(&mut self, doc: &Document, node: NodeId) -> Vec<w::SvgChar> {
        self.fresh(doc, Vec::new(), |v| {
            let Some(o) = Bridge::svg_outer(v, doc, node) else { return Vec::new() };
            let shaper = v.shared.shaper();
            let chars = crate::svg::text_chars(doc, Some((&v.styles, &v.svg_hidden.1)), &shaper, node, o.size).unwrap_or_default();
            let pt = |p: rsm_gfx::Point| (f64::from(p.x), f64::from(p.y));
            chars
                .into_iter()
                .map(|c| w::SvgChar {
                    start: pt(c.start),
                    end: pt(c.end),
                    extent: w::Rect { x: f64::from(c.extent.x), y: f64::from(c.extent.y), width: f64::from(c.extent.w), height: f64::from(c.extent.h) },
                    rotate: f64::from(c.rotate),
                    advance: f64::from(c.advance),
                    trailing: c.trailing,
                })
                .collect()
        })
    }
    fn svg_ctm(&mut self, doc: &Document, node: NodeId) -> Option<(w::Matrix2d, w::Matrix2d)> {
        self.fresh(doc, None, |v| {
            v.styles.style(node)?;
            let (near, screen) = Bridge::svg_transforms(v, doc, node)?;
            let m = |t: rsm_gfx::Transform| [t.a, t.b, t.c, t.d, t.e, t.f].map(f64::from);
            Some((m(near), m(screen)))
        })
    }
    fn svg_viewport(&mut self, doc: &Document, node: NodeId) -> (f64, f64, f64) {
        self.fresh(doc, (0.0, 0.0, 16.0), |v| {
            let size = Bridge::svg_outer(v, doc, node).map_or((0.0, 0.0), |o| o.size);
            let shaper = v.shared.shaper();
            let found = crate::svg::viewport_of(doc, Some((&v.styles, &v.svg_hidden.1)), &shaper, node, size);
            found.map_or((0.0, 0.0, 16.0), |((w, h), em)| (f64::from(w), f64::from(h), f64::from(em)))
        })
    }
    fn box_sizes(&mut self, doc: &Document, node: NodeId) -> Option<w::BoxSizes> {
        self.fresh(doc, None, |v| {
            let (b, cw, ch) = Bridge::content_size(v, node)?;
            let s = f64::from(v.env.px());
            let (cw, ch) = (f64::from(cw), f64::from(ch));
            Some(w::BoxSizes {
                content: w::Rect { x: 0.0, y: 0.0, width: cw, height: ch },
                border_box: (f64::from(b.0), f64::from(b.1)),
                content_box: (cw, ch),
                device_pixel_content_box: ((cw * s).round(), (ch * s).round()),
            })
        })
    }
    fn intersection(&mut self, doc: &Document, target: NodeId, root: Option<NodeId>, margin: w::RootMargin, scroll: w::RootMargin) -> Option<w::Intersection> {
        // La raiz implicita es el viewport sin sus barras: lo que mide `clientWidth` en la raiz.
        let page = root.is_none().then(|| self.scroll_metrics(doc, None));
        self.fresh(doc, None, |v| {
            // Una forma de un `<svg>` no tiene caja: la recortan la de su `<svg>` y las de mas arriba.
            let boxed = v.layout.has_box(target);
            let host = if boxed { target } else { doc.ancestors(target).find(|&n| v.layout.has_box(n))? };
            let b = v.layout.bounding_client_rect(target).or_else(|| Bridge::svg_client_rect(v, doc, target))?;
            let base = match root {
                Some(r) => v.layout.intersection_root_rect(r)?,
                None => rsm_layout::Rect::new(0.0, 0.0, page?.client_width as f32, page?.client_height as f32),
            };
            // Sin la raiz entre sus bloques contenedores no hay nada que comparar: todo a cero,
            // como Chrome.
            let grow = |w: f32, h: f32| scroll.resolve(f64::from(w), f64::from(h)).map(|x| if x.is_finite() { x as f32 } else { 0.0 });
            let Some(seen) = v.layout.clip_to_root(host, !boxed, root, b, &grow) else { return Some(w::Intersection::default()) };
            let m = margin.resolve(f64::from(base.w), f64::from(base.h)).map(|x| if x.is_finite() { x as f32 } else { 0.0 });
            let r = rsm_layout::Rect::new(base.x - m[3], base.y - m[0], (base.w + m[1] + m[3]).max(0.0), (base.h + m[0] + m[2]).max(0.0));
            // Tocarse por un borde tambien cuenta.
            let i = seen.and_then(|b| {
                let (x0, y0) = (b.x.max(r.x), b.y.max(r.y));
                let (x1, y1) = ((b.x + b.w).min(r.x + r.w), (b.y + b.h).min(r.y + r.h));
                (x1 >= x0 && y1 >= y0).then(|| rsm_layout::Rect::new(x0, y0, x1 - x0, y1 - y0))
            });
            let shown = rect(i.unwrap_or_default());
            Some(w::Intersection { bounding: rect(b), root_bounds: rect(r), intersection: shown, is_intersecting: i.is_some() })
        })
    }
    fn image_state(&mut self, doc: &Document, node: NodeId) -> w::ImageState {
        self.view(w::ImageState::default(), |v, _| v.picture_state(doc, node))
    }
    fn image_changed(&mut self, _doc: &Document, node: NodeId, forced: bool) {
        if forced {
            self.view((), |v, _| {
                v.shared.dirty_images.borrow_mut().insert(node);
            });
        }
        let mut q = self.q.borrow_mut();
        // Sin tope: la imagen que se quedara fuera no cargaria nunca.
        if q.images.last() != Some(&(node, forced)) {
            q.images.push((node, forced));
        }
    }

    fn register_property(&mut self, registration: rsm_css::Registration) -> bool {
        self.view(false, |v, _| {
            let new = v.styles.register_property(registration);
            if new {
                v.sheets_changed();
            }
            new
        })
    }

    fn computed_style(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>) -> Option<Rc<rsm_css::ComputedStyle>> {
        // Los valores computados no dependen del layout: no hace falta esperarlo.
        self.view(None, |v, now| {
            v.flush_style(doc, now, node);
            match pseudo {
                None => v.styles.style(node),
                Some(p) => {
                    let p = match pseudo_name(p) {
                        "before" => PseudoElement::Before,
                        "after" => PseudoElement::After,
                        "marker" => PseudoElement::Marker,
                        "backdrop" => PseudoElement::Backdrop,
                        "placeholder" => PseudoElement::Placeholder,
                        _ => return None,
                    };
                    v.styles.pseudo_style(node, p)
                }
            }
        })
    }
    fn resolved_style(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>) -> Option<Rc<rsm_css::ComputedStyle>> {
        if let Some(st) = self.computed_style(doc, node, pseudo) {
            return Some(st);
        }
        // `computed_style` ya puso los estilos al dia.
        self.view(None, |v, _| {
            let element = v.styles.style(node);
            let Some(p) = pseudo else { return element.or_else(|| v.unrendered_style(doc, node)) };
            let pseudo = match pseudo_name(p) {
                "before" => Some(PseudoElement::Before),
                "after" => Some(PseudoElement::After),
                "marker" => Some(PseudoElement::Marker),
                "backdrop" => Some(PseudoElement::Backdrop),
                "placeholder" => Some(PseudoElement::Placeholder),
                "first-line" => Some(PseudoElement::FirstLine),
                "first-letter" => Some(PseudoElement::FirstLetter),
                _ => None,
            };
            let rendered = element.is_some();
            let element = match element {
                Some(e) => e,
                None => v.unrendered_style(doc, node)?,
            };
            let own = pseudo.and_then(|pe| match rendered {
                // Con caja solo llega aqui lo que `computed_style` no dio.
                true => v.styles.matched_pseudo_style(node, pe),
                false => v.unrendered_pseudo_style(doc, node, pe),
            });
            own.or_else(|| empty_pseudo_style(&element, p))
        })
    }
    fn used_value(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>, property: &str) -> Option<String> {
        if pseudo.is_some() {
            return None;
        }
        // Las logicas que no dependen del sentido del texto, con el modo de escritura horizontal
        // que usa la maqueta.
        let property = match property {
            "block-size" => "height",
            "inline-size" => "width",
            "min-block-size" => "min-height",
            "min-inline-size" => "min-width",
            "margin-block-start" => "margin-top",
            "margin-block-end" => "margin-bottom",
            p => p,
        };
        if matches!(property, "transform" | "min-width" | "min-height") {
            // Lo que no tiene estilo guardado (dentro de `display: none`) queda con lo computado.
            let st = self.computed_style(doc, node, None)?;
            if property != "transform" {
                let auto = st.resolved_value(property) == "auto";
                return auto.then(|| self.view(None, |v, _| resolved_min_size(v, doc, node, &st))).flatten();
            }
            // Sin transformacion es `none` con caja o sin ella: no hace falta colocar.
            if st.effects.transform.is_none() {
                return None;
            }
            return self.fresh(doc, None, |v| resolved_transform(v, doc, node, &st));
        }
        if let Some(side) = ["margin-top", "margin-right", "margin-bottom", "margin-left"].iter().position(|p| *p == property) {
            let value = self.computed_style(doc, node, None)?.resolved_value(property);
            if value != "auto" && !value.contains('%') {
                return None;
            }
            return self.fresh(doc, None, |v| {
                let m = v.layout.used_margin(node, side)?;
                Some(format!("{}px", (f64::from(m) * 1000.0).round() / 1000.0))
            });
        }
        if property == "line-height" {
            let st = self.computed_style(doc, node, None)?;
            return self.view(None, |v, _| {
                let used = controls::raised_line_height(doc, node, &st, &v.shared.shaper(), &v.shared.forms.borrow())?;
                Some(format!("{}px", (f64::from(used) * 1000.0).round() / 1000.0))
            });
        }
        if matches!(property, "grid-template-columns" | "grid-template-rows") {
            // Las pistas reales, incluidas las implicitas; los nombres de linea no se escriben.
            return self.fresh(doc, None, |v| {
                let (cols, rows) = v.layout.grid_tracks(node)?;
                let t = if property.ends_with("rows") { rows } else { cols };
                let px = |x: &f32| format!("{}px", (f64::from(*x) * 1000.0).round() / 1000.0);
                (!t.is_empty()).then(|| t.iter().map(px).collect::<Vec<_>>().join(" "))
            });
        }
        if !matches!(property, "width" | "height") {
            return None;
        }
        self.fresh(doc, None, |v| {
            let (b, cw, ch) = Bridge::content_size(v, node)?;
            let st = v.styles.style(node)?;
            // Las cajas en linea no tienen ancho ni alto propios.
            if st.resolved_value("display") == "inline" && !doc.element(node).is_some_and(|e| e.is_html("fieldset")) {
                return None;
            }
            let border = st.resolved_value("box-sizing") == "border-box";
            let x = match (property, border) {
                ("width", true) => b.0,
                ("width", false) => cw,
                (_, true) => b.1,
                (_, false) => ch,
            };
            Some(format!("{}px", (f64::from(x) * 1000.0).round() / 1000.0))
        })
    }
    fn media_matches(&mut self, query: &str) -> bool {
        self.view(false, |v, _| MediaList::parse_str(query).matches(v.styles.device()))
    }
    fn style_sheets(&mut self, doc: &Document) -> Vec<w::SheetInfo> {
        self.view(Vec::new(), |v, _| {
            v.install_pending_styles(doc);
            let list = v.slots.iter().enumerate().filter(|(_, s)| s.id.is_some() || s.scoped.is_some());
            list.map(|(i, s)| w::SheetInfo {
                id: i as u64,
                owner: s.owner,
                href: s.href.clone(),
                title: None,
                media: s.media.clone().unwrap_or_default(),
                disabled: s.scoped.as_ref().or_else(|| v.styles.sheet(s.id?)).is_some_and(|x| x.disabled),
            })
            .collect()
        })
    }
    fn style_sheet(&mut self, id: u64) -> Option<Rc<rsm_css::StyleSheet>> {
        self.view(None, |v, _| {
            let s = v.slots.get(usize::try_from(id).ok()?)?;
            s.scoped.as_ref().or_else(|| v.styles.sheet(s.id?)).cloned()
        })
    }
    fn modify_style_sheet(&mut self, id: u64, f: &mut dyn FnMut(&mut rsm_css::StyleSheet)) -> bool {
        self.view(false, |v, _| {
            let Some(slot) = usize::try_from(id).ok().and_then(|i| v.slots.get_mut(i)) else { return false };
            if let Some(s) = &mut slot.scoped {
                f(Rc::make_mut(s));
                v.shadow_changed();
                return true;
            }
            let Some(sid) = slot.id else { return false };
            let Some(s) = v.styles.sheet_mut(sid) else { return false };
            f(s);
            v.sheets_changed();
            true
        })
    }

    fn fetch(&mut self, request: w::FetchRequest) -> Option<w::RequestId> {
        self.fetch_from_worker(request, 0)
    }
    fn fetch_from_worker(&mut self, request: w::FetchRequest, worker: u32) -> Option<w::RequestId> {
        let mut q = self.q.borrow_mut();
        if q.fetches.len() >= MAX_QUEUED {
            return None;
        }
        q.next_fetch += 1;
        let id = q.next_fetch;
        q.fetches.push((id, request, worker));
        Some(id)
    }
    fn net_read(&mut self, id: w::RequestId, bytes: usize) {
        let mut q = self.q.borrow_mut();
        match q.reads.iter_mut().find(|r| r.0 == id) {
            Some(r) => r.1 = r.1.saturating_add(bytes),
            None => q.reads.push((id, bytes)),
        }
    }
    fn abort_fetch(&mut self, id: w::RequestId) {
        let mut q = self.q.borrow_mut();
        let before = q.fetches.len();
        q.fetches.retain(|f| f.0 != id);
        if q.fetches.len() == before && q.aborts.len() < MAX_QUEUED {
            q.aborts.push(id);
        }
    }

    fn ws_open(&mut self, request: w::WsOpen) -> Option<w::WsId> {
        let mut q = self.q.borrow_mut();
        if q.ws.len() >= MAX_QUEUED {
            return None;
        }
        // Numeros de 32 bits: son los del protocolo.
        q.next_ws = (q.next_ws + 1) & 0xFFFF_FFFF;
        let id = q.next_ws.max(1);
        q.ws.push(WsOp::Open(id, request));
        Some(id)
    }
    fn ws_send(&mut self, id: w::WsId, data: w::WsData) {
        // Sin tope: `send` ya cierra la conexion a la vista si pasa de lo que puede tener
        // pendiente, y lo admitido ya esta contado en `bufferedAmount`.
        self.q.borrow_mut().ws.push(WsOp::Send(id, data));
    }
    fn ws_close(&mut self, id: w::WsId, code: Option<u16>, reason: &str) {
        self.q.borrow_mut().ws.push(WsOp::Close(id, code, reason.to_string()));
    }
    fn ws_abort(&mut self, id: w::WsId) {
        self.q.borrow_mut().ws.push(WsOp::Abort(id));
    }

    fn navigate(&mut self, request: w::NavigationRequest) {
        let mut q = self.q.borrow_mut();
        if q.navigations.len() < 16 {
            q.navigations.push(request);
        }
    }
    fn navigate_blank(&mut self, navigation: w::BlankNavigation) {
        let mut q = self.q.borrow_mut();
        if q.blank_navigations.len() < 16 {
            q.blank_navigations.push(navigation);
        }
    }
    fn reveal_blank(&mut self, chain: &[w::FrameStep], node: NodeId, block: &str) {
        let mut q = self.q.borrow_mut();
        if q.blank_reveals.len() < 64 {
            q.blank_reveals.push((chain.to_vec(), node, block.to_string()));
            q.scrolled = true;
        }
    }
    fn reload(&mut self) {
        self.q.borrow_mut().reload = true;
    }
    fn form_submitted(&mut self, form: NodeId) {
        let mut q = self.q.borrow_mut();
        if q.submitted.len() < 16 {
            q.submitted.push(form);
        }
    }
    fn post_message(&mut self, target: w::WindowRef, target_origin: &str, data: Vec<u8>, ports: Vec<(u64, u64)>) {
        self.q.borrow_mut().messages.push(Outgoing::Window(target, target_origin.to_string(), data, ports));
    }
    fn focus_wanted(&mut self, node: Option<NodeId>) {
        self.q.borrow_mut().messages.push(Outgoing::Focus(node));
    }
    fn window_op(&mut self, op: w::WindowOp) {
        let mut q = self.q.borrow_mut();
        if matches!(op, w::WindowOp::Open { .. }) && q.navigations_first.is_none() {
            q.navigations_first = Some(q.navigations.len());
        }
        q.messages.push(Outgoing::Op(op));
    }
    fn port_message(&mut self, port: u64, data: Vec<u8>, ports: Vec<(u64, u64)>) {
        self.q.borrow_mut().messages.push(Outgoing::Port(port, data, ports));
    }
    fn port_close(&mut self, port: u64) {
        self.q.borrow_mut().messages.push(Outgoing::Close(port));
    }
    fn shared_worker(&mut self, request: w::SharedWorkerRequest) -> bool {
        self.q.borrow_mut().messages.push(Outgoing::SharedWorker(Box::new(request)));
        true
    }
    fn shared_worker_closed(&mut self, failed: bool) {
        self.q.borrow_mut().messages.push(Outgoing::SharedWorkerClosed(failed));
    }
    fn idb_send(&mut self, ctx: u32, data: Vec<u8>) {
        self.q.borrow_mut().idb.push((ctx, data));
    }
    fn cache_send(&mut self, ctx: u32, data: Vec<u8>) {
        self.q.borrow_mut().cache.push((ctx, data));
    }
    fn coord_send(&mut self, ctx: u32, op: w::CoordOp) {
        self.q.borrow_mut().coord.push((ctx, op));
    }
    fn sw_send(&mut self, ctx: u32, data: Vec<u8>) {
        self.q.borrow_mut().messages.push(Outgoing::ServiceWorker(ctx, data));
    }
    fn navigate_window(&mut self, target: w::WindowRef, url: &str, replace: bool, user_gesture: bool) {
        let mut q = self.q.borrow_mut();
        if q.window_navs.len() < 16 {
            q.window_navs.push((target, url.to_string(), replace, user_gesture));
        }
    }
    fn history_update(&mut self, update: w::HistoryUpdate) {
        let mut q = self.q.borrow_mut();
        // De una rafaga de cambios solo interesa el ultimo que no reemplaza y el estado final. Con
        // la lista llena tambien se pisa el ultimo: la URL que queda es la del documento.
        let full = q.history.len() >= 64;
        match q.history.last_mut() {
            Some(last) if update.replace || full => {
                let (replace, scroll) = (last.replace, last.scroll || update.scroll);
                let left_at = if update.replace { last.left_at } else { update.left_at };
                *last = w::HistoryUpdate { replace, scroll, left_at, ..update };
            }
            _ => {
                if !update.replace
                    && let Some(t) = q.title.take()
                {
                    let at = q.history.len();
                    q.history_titles.push((at, t));
                }
                q.history.push(update);
            }
        }
    }
    fn history_command(&mut self, command: w::HistoryCommand) {
        let mut q = self.q.borrow_mut();
        // `window.stop()`: lo pedido antes a otro documento ya no sale.
        if matches!(command, w::HistoryCommand::Stop) {
            q.navigations.clear();
            q.blank_navigations.clear();
            q.navigations_first = None;
            q.submitted.clear();
            q.reload = false;
            if q.stops.len() < MAX_STOPS {
                let mut stops = std::mem::take(&mut q.stops);
                stops.push(q.take());
                q.stops = stops;
            }
        }
        if q.history_commands.len() < 64 {
            q.history_commands.push(command);
        }
    }
    fn history_list(&mut self) -> w::HistoryList {
        self.services(w::HistoryList { length: 1, ..Default::default() }, |s| s.history_list())
    }
    fn history_go(&mut self, delta: i32) {
        let mut q = self.q.borrow_mut();
        if q.go.len() < 16 {
            q.go.push(delta);
        }
    }
    fn history_length(&mut self) -> u32 {
        self.services(1, |s| s.history_length())
    }

    fn storage_get(&mut self, kind: w::StorageKind, key: &str) -> Result<Option<String>, w::StorageError> {
        match self.storage(kind, StorageOp::Get(key))? {
            StorageReply::Value(v) => Ok(v),
            _ => Ok(None),
        }
    }
    fn storage_set(&mut self, kind: w::StorageKind, key: &str, value: &str) -> Result<(), w::StorageError> {
        self.storage(kind, StorageOp::Set(key, value)).map(|_| ())
    }
    fn storage_remove(&mut self, kind: w::StorageKind, key: &str) -> Result<(), w::StorageError> {
        self.storage(kind, StorageOp::Remove(key)).map(|_| ())
    }
    fn storage_clear(&mut self, kind: w::StorageKind) -> Result<(), w::StorageError> {
        self.storage(kind, StorageOp::Clear).map(|_| ())
    }
    fn storage_keys(&mut self, kind: w::StorageKind) -> Result<Vec<String>, w::StorageError> {
        match self.storage(kind, StorageOp::Keys)? {
            StorageReply::Keys(k) => Ok(k),
            _ => Ok(Vec::new()),
        }
    }
    fn cookie_get(&mut self) -> String {
        self.services(String::new(), |s| s.cookies())
    }
    fn cookie_set(&mut self, cookie: &str) {
        self.services((), |s| s.set_cookie(cookie));
    }
    fn has_storage_access(&mut self) -> bool {
        self.services(false, |s| s.storage_access())
    }
    fn request_storage_access(&mut self, id: u32) -> Option<bool> {
        self.services(Some(false), |s| s.request_storage_access(id))
    }
    fn fullscreen_allowed(&mut self) -> bool {
        self.services(false, |s| s.fullscreen_allowed())
    }
    fn picture_in_picture_allowed(&mut self) -> bool {
        self.services(false, |s| s.picture_in_picture_allowed())
    }
    fn picture_in_picture(&mut self, _doc: &Document, node: NodeId, on: bool) {
        self.view((), |v, _| v.shared.media.borrow_mut().pip_asked(node, on));
    }
    fn picture_in_picture_element(&mut self, doc: &Document, target: Option<NodeId>) {
        self.view((), |v, _| v.set_picture_in_picture(doc, target));
    }
    fn passkeys(&mut self) -> bool {
        self.services(false, |s| s.passkeys())
    }
    fn devices(&mut self) -> bool {
        self.services(false, |s| s.devices())
    }
    fn device_allowed(&mut self, what: w::devices::Policy) -> bool {
        self.services(false, |s| s.device_allowed(what))
    }
    fn device_send(&mut self, op: w::devices::DeviceOp) {
        let mut q = self.q.borrow_mut();
        // La API no deja mas peticiones que estas.
        if q.devices.len() < MAX_QUEUED {
            q.devices.push(op);
        }
    }
    fn credentials_send(&mut self, op: w::credentials::CredentialsOp) {
        let mut q = self.q.borrow_mut();
        // La API no deja mas peticiones sin contestar que estas.
        if q.credentials.len() < MAX_QUEUED {
            q.credentials.push(op);
        }
    }
    fn capture(&mut self) -> bool {
        self.services(false, |s| s.capture())
    }
    fn capture_streams(&mut self) -> bool {
        self.services(false, |s| s.capture_streams())
    }
    fn capture_send(&mut self, op: w::capture::CaptureOp) {
        let mut q = self.q.borrow_mut();
        // La API no deja mas peticiones sin contestar que estas.
        if q.capture.len() < MAX_QUEUED {
            q.capture.push(op);
        }
    }
    fn fullscreen(&mut self, id: u32, on: bool) {
        let mut q = self.q.borrow_mut();
        if q.fullscreen.len() < MAX_QUEUED {
            q.fullscreen.push((id, on));
        }
    }
    fn fullscreen_stack(&mut self, doc: &Document, stack: &[NodeId]) {
        self.view((), |v, _| v.set_fullscreen(doc, stack));
    }
    fn pointer_lock(&mut self, id: u32, on: bool, unadjusted: bool) {
        let mut q = self.q.borrow_mut();
        if q.pointer_lock.len() < MAX_QUEUED {
            q.pointer_lock.push((id, on, unadjusted));
        }
    }
    fn pointer_locked(&mut self, _doc: &Document, target: Option<NodeId>) {
        self.view((), |v, _| v.ui.pointer_lock = target);
    }
    fn frame_removed(&mut self, frame: u32) {
        let mut q = self.q.borrow_mut();
        if q.frames_removed.len() < MAX_QUEUED {
            q.frames_removed.push(frame);
        }
    }
    fn frame_fullscreen_exit(&mut self, frame: u32) {
        let mut q = self.q.borrow_mut();
        if q.frame_exits.len() < MAX_QUEUED {
            q.frame_exits.push(frame);
        }
    }
    fn clipboard_allowed(&mut self, write: bool) -> bool {
        self.services(false, |s| s.clipboard_allowed(write))
    }
    fn clipboard_write(&mut self, request: u32, data: w::ClipboardData) -> bool {
        crate::clipboard::from_web(data).is_some_and(|c| self.q.borrow_mut().clipboard(ClipboardOp::Write(request, c)))
    }
    fn clipboard_read(&mut self, request: u32, image: bool) -> bool {
        self.q.borrow_mut().clipboard(ClipboardOp::Read(request, image))
    }
    fn permission_state(&mut self, what: rsm_webapi::Permission) -> Option<bool> {
        self.services(None, |s| s.permission_state(what))
    }
    fn permission_allowed(&mut self, what: rsm_webapi::Permission) -> Option<bool> {
        self.services(None, |s| s.permission_allowed(what))
    }
    fn request_permission(&mut self, what: rsm_webapi::Permission, id: u32) -> Option<bool> {
        self.services(Some(false), |s| s.request_permission(what, id))
    }

    fn title_changed(&mut self, title: &str) {
        self.q.borrow_mut().title = Some(title.to_string());
    }
    fn request_animation_frame(&mut self) {
        self.q.borrow_mut().frame = true;
    }
    fn css_animations(&mut self, doc: &Document, target: Option<NodeId>, subtree: bool) -> Vec<w::CssAnimation> {
        self.view(Vec::new(), |v, now| v.css_animations(doc, target, subtree, now))
    }
    fn css_animation(&mut self, doc: &Document, id: u64) -> Option<w::CssAnimation> {
        self.view(None, |v, now| v.css_animation(doc, id, now))
    }
    fn css_keyframes(&mut self, doc: &Document, id: u64) -> Vec<w::CssKeyframe> {
        self.view(Vec::new(), |v, now| v.css_keyframes(doc, id, now))
    }
    fn css_control(&mut self, doc: &Document, id: u64, control: w::CssControl) -> Option<u32> {
        self.view(None, |v, now| v.css_control(doc, id, control, now))
    }
    fn script_animation(&mut self, doc: &Document, node: NodeId, id: u64, animation: Option<&w::ScriptAnimation>) {
        self.view((), |v, now| v.script_animation(doc, node, id, animation, now));
    }

    fn focus_changed(&mut self, doc: &Document, node: Option<NodeId>) {
        self.q.borrow_mut().focus = Some(node);
        self.view((), |v, _| {
            let text = node.is_some_and(|n| v.shared.forms.borrow().kind(n).is_some_and(crate::forms::Kind::is_text));
            let visible = text || (v.ui.focus_visible && v.ui.focus.is_some());
            v.set_focus(doc, node, visible);
        });
    }
    fn has_focus(&mut self) -> bool {
        self.view(true, |v, _| v.ui.window_focus)
    }
    fn interaction_state(&self, node: NodeId) -> StateFlags {
        let Ok(slot) = self.view.try_borrow() else { return StateFlags::NONE };
        let Some(v) = slot.as_deref() else { return StateFlags::NONE };
        let mut f = StateFlags::NONE;
        if v.ui.hover.contains(&node) {
            f = f | StateFlags::HOVER;
        }
        if v.ui.active.contains(&node) {
            f = f | StateFlags::ACTIVE;
        }
        if v.ui.target == Some(node) {
            f = f | StateFlags::TARGET;
        }
        f
    }

    fn random_bytes(&mut self, out: &mut [u8]) {
        self.services((), |s| s.random_bytes(out));
    }
    fn canvas_backend(&mut self) -> Option<Box<dyn w::CanvasBackend>> {
        Some(Box::new(crate::canvas2d::GfxCanvas::new(self.kit()?)))
    }
    fn webgl_backend(&mut self) -> Option<Box<dyn w::WebGlBackend>> {
        self.services(None, |s| s.webgl_backend())
    }
    fn webgl2_enabled(&mut self) -> bool {
        self.services(false, |s| s.webgl2_enabled())
    }
    fn service_workers(&mut self) -> bool {
        self.services(false, |s| s.service_workers())
    }
    fn video_player(&mut self, doc: &Document, node: NodeId) -> Option<(u32, u32, u32)> {
        self.view(None, |v, _| {
            if !doc.element(node).is_some_and(|e| e.is_html("video")) {
                return None;
            }
            let m = v.shared.media.borrow();
            if !m.origin_clean(node) {
                return None;
            }
            // La textura lleva los pixeles del fotograma tal cual.
            let (width, height) = m.frame_size(node).unwrap_or_default();
            Some((m.gpu_player(node)?, width, height))
        })
    }
    fn image_bitmap(&mut self, doc: &Document, node: NodeId) -> Option<w::ImageSource> {
        // Video decodificado en la GPU: su fotograma lo lee el navegador del proceso de GPU. Con
        // video por software no se pregunta (ida y vuelta sincrona para nada).
        // Los de otro origen tambien se dibujan (como por software y en Chrome): lo que los protege
        // es que el lienzo queda contaminado.
        let player =
            self.view(None, |v, _| if doc.element(node).is_some_and(|e| e.is_html("video")) { v.shared.media.borrow().gpu_player(node) } else { None });
        let gpu = player.and_then(|p| self.services(None, |s| s.video_frame(p)));
        self.view(None, |v, _| {
            let e = doc.element(node)?;
            // Limpia o no segun la respuesta que trajo los pixeles (modo con que se pidio,
            // redirecciones y origen real del documento), no segun el `crossorigin` de ahora.
            if e.is_html("video") {
                let clean = v.shared.media.borrow().origin_clean(node);
                if let Some((w, h, px)) = gpu {
                    return Some(w::ImageSource { bitmap: w::Bitmap::new(w, h, px.into())?, clean });
                }
                let img = v.shared.media.borrow_mut().picture(node, f32::MAX)?;
                return Some(w::ImageSource { bitmap: w::Bitmap::new(img.width, img.height, img.data.clone())?, clean });
            }
            let (img, status, _) = v.shared.node_image(node)?;
            if status != crate::images::Status::Ready {
                return None;
            }
            let clean = v.shared.images.borrow().origin_clean(&img.key);
            let b = v.shared.images.borrow_mut().natural_bitmap(&img.key)?;
            Some(w::ImageSource { bitmap: w::Bitmap::new(b.width, b.height, b.data.clone())?, clean })
        })
    }
    fn video_tainted(&mut self, doc: &Document, node: NodeId) -> bool {
        self.view(false, |v, _| doc.element(node).is_some_and(|e| e.is_html("video")) && v.shared.media.borrow().tainted(node))
    }
    fn canvas_frame(&mut self, _doc: &Document, node: NodeId, frame: Option<w::Bitmap>) {
        let mut q = self.q.borrow_mut();
        q.canvases.retain(|c| c.0 != node);
        if q.canvases.len() < MAX_QUEUED {
            q.canvases.push((node, frame));
        }
    }
    fn gl_layers(&mut self) -> bool {
        self.view(false, |v, _| v.env.gl_overlay)
    }
    fn canvas_layer(&mut self, _doc: &Document, node: NodeId, layer: Option<w::CanvasLayer>) {
        let mut q = self.q.borrow_mut();
        q.canvas_layers.retain(|c| c.0 != node);
        if q.canvas_layers.len() < MAX_QUEUED {
            q.canvas_layers.push((node, layer));
        }
    }
    fn decode_image(&mut self, bytes: &[u8]) -> Option<w::Bitmap> {
        crate::canvas2d::decode(bytes)
    }
    fn file_choose(&mut self, multiple: bool, directory: bool, accept: &str) -> Option<u32> {
        self.services(None, |s| s.file_choose(multiple, directory, accept))
    }
    fn file_read(&mut self, file: u64, offset: u64, len: u32) -> Option<u32> {
        self.services(None, |s| s.file_read(file, offset, len))
    }
    fn file_read_now(&mut self, file: u64, offset: u64, len: u32) -> Option<Vec<u8>> {
        self.services(None, |s| s.thread_files())?.read(file, offset, len)
    }
    fn thread_services(&mut self) -> Option<std::sync::Arc<dyn w::ThreadServices>> {
        if self.threads.is_none() {
            let crypto = self.services(None, |s| s.thread_crypto())?;
            let kit = self.kit();
            let gl = self.services(None, |s| s.thread_webgl());
            let formats = self.view(Default::default(), |v, _| v.shared.media.borrow().formats());
            let files = self.services(None, |s| s.thread_files());
            self.threads = Some(std::sync::Arc::new(Threads { crypto, waker: self.waker.clone(), kit, gl, formats, files }));
        }
        self.threads.clone()
    }
    fn digest(&mut self, algorithm: w::DigestAlgorithm, data: &[u8]) -> Option<Vec<u8>> {
        let alg = match algorithm {
            w::DigestAlgorithm::Sha1 => host::DigestAlg::Sha1,
            w::DigestAlgorithm::Sha256 => host::DigestAlg::Sha256,
            w::DigestAlgorithm::Sha384 => host::DigestAlg::Sha384,
            w::DigestAlgorithm::Sha512 => host::DigestAlg::Sha512,
        };
        self.services(None, |s| s.digest(alg, data))
    }

    fn text_tracks_changed(&mut self, doc: &Document, node: NodeId) {
        self.view((), |v, _| v.shared.media.borrow_mut().tracks_changed(doc, node));
    }
    fn video_frame_requested(&mut self, doc: &Document, node: NodeId) {
        self.view((), |v, _| v.shared.media.borrow_mut().frame_requested(doc, node));
    }
    fn media_state(&mut self, _doc: &Document, node: NodeId) -> Option<w::MediaState> {
        self.view(None, |v, _| v.shared.media.borrow().state(node))
    }
    fn media_ranges(&mut self, _doc: &Document, node: NodeId, kind: w::MediaRanges) -> Vec<(f64, f64)> {
        self.view(Vec::new(), |v, _| v.shared.media.borrow().ranges(node, kind))
    }
    fn media_action(&mut self, doc: &Document, node: NodeId, action: w::MediaAction) -> bool {
        self.view(true, |v, _| {
            let base = v.shared.base();
            v.canvas.stale = true;
            v.shared.media.borrow_mut().action(doc, node, &base, action)
        })
    }
    fn can_play_type(&mut self, mime: &str) -> &'static str {
        if rsm_media::mime::depends_on_gpu(mime) {
            return self.gpu_formats().can_play_type(mime);
        }
        self.view("", |v, _| v.shared.media.borrow().formats().can_play_type(mime))
    }
    fn mse_webm(&mut self, mime: &str) -> bool {
        // Solo VP9 depende del proceso de GPU: Opus responde sin esperarlo.
        if rsm_media::mime::webm_depends_on_gpu(mime) {
            return self.gpu_formats().mse_webm(mime);
        }
        self.view(false, |v, _| v.shared.media.borrow().formats().mse_webm(mime))
    }
    fn media_source(&mut self, doc: &Document, node: NodeId, request: w::MseRequest) {
        self.view((), |v, _| {
            let base = v.shared.base();
            v.canvas.stale = true;
            v.shared.media.borrow_mut().media_source(doc, node, &base, request);
        })
    }

    fn node_inserted(&mut self, doc: &Document, node: NodeId) {
        self.view((), |v, _| v.node_inserted(doc, node));
        // Sin tope: el elemento que se quedara fuera no cargaria ni se ejecutaria nunca.
        self.q.borrow_mut().resources.push(node);
    }
    fn node_removed(&mut self, doc: &Document, parent: NodeId, node: NodeId, prev: Option<NodeId>, next: Option<NodeId>) {
        self.view((), |v, _| v.node_removed(doc, parent, node, prev, next));
        let mut q = self.q.borrow_mut();
        q.removed = true;
        q.texts.push(parent);
    }
    fn attribute_changed(&mut self, doc: &Document, node: NodeId, name: &str, old: Option<&str>) {
        if name.is_empty() {
            // Cambio de estado de un control (valor, marca, opcion elegida).
            self.view((), |v, _| v.control_noted(doc, node));
            let mut q = self.q.borrow_mut();
            // Sin tope: el que se quedara fuera ensenaria (y mandaria al teclear) su valor viejo.
            if q.controls.last() != Some(&node) {
                q.controls.push(node);
            }
            return;
        }
        if name == "src" || name == "srcdoc" {
            let mut q = self.q.borrow_mut();
            let e = (node, name == "srcdoc");
            if q.sources_set.last() != Some(&e) && doc.element(node).is_some_and(crate::frames::is_frame) {
                q.sources_set.push(e);
            }
        }
        if name == "sandbox" {
            let mut q = self.q.borrow_mut();
            if q.sandboxes_set.last() != Some(&node) && doc.element(node).is_some_and(|e| e.is_html("iframe")) {
                q.sandboxes_set.push(node);
            }
        }
        if name == "style" {
            self.q.borrow_mut().style_attrs.push(node);
        }
        self.view((), |v, _| v.attribute_changed(doc, node, name, old));
    }
    fn cssom_style(&mut self, node: NodeId, text: &str) {
        self.view((), |v, _| v.styles.admit_style_attr(node, Some(text)));
    }
    fn style_attr_applied(&mut self, doc: &Document, node: NodeId) -> bool {
        let text = doc.attr(node, "style").unwrap_or("");
        self.view(true, |v, _| v.styles.style_attr_admitted(node, text))
    }
    fn text_changed(&mut self, doc: &Document, parent: NodeId) {
        self.view((), |v, _| v.text_changed(doc, parent));
        let mut q = self.q.borrow_mut();
        if q.texts.last() != Some(&parent) {
            q.texts.push(parent);
        }
    }
    fn csp_added(&mut self, doc: &Document, header: &str) {
        // Los estilos se calculan tambien a mitad del script: la vista la sabe ya; el resto, al
        // atender la cola.
        let policies = rsm_webapi::CspPolicy::parse_list(header);
        self.view((), |v, _| v.add_style_csp(doc, &policies));
        self.q.borrow_mut().csp.push(header.to_string());
    }
    fn blank_changed(&mut self) {
        self.q.borrow_mut().blank = true;
    }
    fn open_frame_view(
        &mut self,
        chain: &[w::FrameStep],
        outer: &Document,
        step: w::FrameStep,
        inner: &Document,
        policies: &[w::CspPolicy],
        paint: bool,
    ) -> bool {
        self.open_frame(chain, outer, step, inner, policies, paint)
    }
    fn frame_content_changed(&mut self) {
        self.view((), |v, _| v.blank.changed());
    }
    fn frame_view(&mut self, chain: &[w::FrameStep], f: &mut dyn FnMut(&mut dyn w::FrameView)) {
        self.with_frame(chain, f);
    }
    fn close_frame_view(&mut self, chain: &[w::FrameStep], step: w::FrameStep) {
        self.close_frame(chain, step);
    }
    fn resource_element_changed(&mut self, doc: &Document, node: NodeId) {
        if doc.element(node).is_some_and(|e| e.is_style()) {
            self.view((), |v, _| v.style_changed(doc, node));
        }
        self.q.borrow_mut().resources.push(node);
    }
}

/// El `block` de `scrollIntoView`.
pub(crate) fn align(block: &str) -> crate::input::Align {
    use crate::input::Align;
    match block {
        "center" => Align::Center,
        "end" => Align::End,
        "nearest" => Align::Nearest,
        "center-if-needed" => Align::CenterIfNeeded,
        _ => Align::Start,
    }
}

// --- Eventos del usuario ---

fn mods(m: host::Modifiers) -> w::Modifiers {
    w::Modifiers { ctrl: m.ctrl, shift: m.shift, alt: m.alt, meta: m.meta }
}

/// `KeyboardEvent.key`, `.code` y `keyCode` de una tecla. `vk` es el codigo virtual de
/// Windows; las letras y cifras se nombran por el, con la distribucion de teclado de EE. UU.
/// para el resto de signos.
fn key_names(key: Key, vk: u16, shift: bool) -> (String, String, u32) {
    let named = |k: &str, code: &str, kc: u32| (k.to_string(), code.to_string(), kc);
    match key {
        Key::Tab => named("Tab", "Tab", 9),
        Key::Enter => named("Enter", "Enter", 13),
        Key::Escape => named("Escape", "Escape", 27),
        Key::Space => named(" ", "Space", 32),
        Key::Backspace => named("Backspace", "Backspace", 8),
        Key::Delete => named("Delete", "Delete", 46),
        Key::Left => named("ArrowLeft", "ArrowLeft", 37),
        Key::Right => named("ArrowRight", "ArrowRight", 39),
        Key::Up => named("ArrowUp", "ArrowUp", 38),
        Key::Down => named("ArrowDown", "ArrowDown", 40),
        Key::Home => named("Home", "Home", 36),
        Key::End => named("End", "End", 35),
        Key::PageUp => named("PageUp", "PageUp", 33),
        Key::PageDown => named("PageDown", "PageDown", 34),
        Key::F4 => named("F4", "F4", 115),
        Key::Other => match vk {
            0x41..=0x5a => {
                let c = char::from(vk as u8);
                (if shift { c.to_string() } else { c.to_ascii_lowercase().to_string() }, format!("Key{c}"), u32::from(vk))
            }
            0x30..=0x39 => {
                let c = char::from(vk as u8);
                let k = if shift { [')', '!', '@', '#', '$', '%', '^', '&', '*', '('][usize::from(vk - 0x30)] } else { c };
                (k.to_string(), format!("Digit{c}"), u32::from(vk))
            }
            0x60..=0x69 => (char::from(b'0' + (vk - 0x60) as u8).to_string(), format!("Numpad{}", vk - 0x60), u32::from(vk)),
            0x70..=0x7b => (format!("F{}", vk - 0x6f), format!("F{}", vk - 0x6f), u32::from(vk)),
            0x10 => named("Shift", "ShiftLeft", 16),
            0x11 => named("Control", "ControlLeft", 17),
            0x12 => named("Alt", "AltLeft", 18),
            0x5b | 0x5c => named("Meta", "MetaLeft", 91),
            0x14 => named("CapsLock", "CapsLock", 20),
            0xad => named("AudioVolumeMute", "AudioVolumeMute", 173),
            0xae => named("AudioVolumeDown", "AudioVolumeDown", 174),
            0xaf => named("AudioVolumeUp", "AudioVolumeUp", 175),
            0xb0 => named("MediaTrackNext", "MediaTrackNext", 176),
            0xb1 => named("MediaTrackPrevious", "MediaTrackPrevious", 177),
            0xb2 => named("MediaStop", "MediaStop", 178),
            0xb3 => named("MediaPlayPause", "MediaPlayPause", 179),
            0x2d => named("Insert", "Insert", 45),
            0xba => named(if shift { ":" } else { ";" }, "Semicolon", 186),
            0xbb => named(if shift { "+" } else { "=" }, "Equal", 187),
            0xbc => named(if shift { "<" } else { "," }, "Comma", 188),
            0xbd => named(if shift { "_" } else { "-" }, "Minus", 189),
            0xbe => named(if shift { ">" } else { "." }, "Period", 190),
            0xbf => named(if shift { "?" } else { "/" }, "Slash", 191),
            0xc0 => named(if shift { "~" } else { "`" }, "Backquote", 192),
            0xdb => named(if shift { "{" } else { "[" }, "BracketLeft", 219),
            0xdc => named(if shift { "|" } else { "\\" }, "Backslash", 220),
            0xdd => named(if shift { "}" } else { "]" }, "BracketRight", 221),
            0xde => named(if shift { "\"" } else { "'" }, "Quote", 222),
            _ => named("Unidentified", "", u32::from(vk)),
        },
    }
}

/// Pone en `ev` cuanto se movio el raton, si es de los que lo dicen.
pub(crate) fn moved(mut ev: w::TrustedEvent, (x, y): (f32, f32)) -> w::TrustedEvent {
    use w::TrustedEvent as T;
    if let T::Mouse { kind, data } | T::Pointer { kind, data, .. } = &mut ev
        && matches!(kind.as_str(), "mousemove" | "pointermove")
    {
        (data.movement_x, data.movement_y) = (f64::from(x), f64::from(y));
    }
    ev
}

/// Traduce un evento del motor al de confianza que despacha la ventana. `m` son las teclas
/// modificadoras pulsadas y `left` si el boton izquierdo sigue abajo.
pub(crate) fn trusted(e: &DomEvent, m: host::Modifiers, left: bool) -> w::TrustedEvent {
    use w::TrustedEvent as T;
    let mouse = |x: f32, y: f32, button: u8, clicks: u8, related: Option<NodeId>| w::MouseData {
        client_x: f64::from(x),
        client_y: f64::from(y),
        screen_x: f64::from(x),
        screen_y: f64::from(y),
        button: i16::from(button),
        buttons: u16::from(left),
        detail: i32::from(clicks),
        modifiers: mods(m),
        related,
        ..w::MouseData::default()
    };
    match e {
        DomEvent::Mouse { kind, x, y, button, clicks } => {
            let data = mouse(*x, *y, *button, *clicks, None);
            let mut data = data;
            // Al moverse sin boton pulsado no hay boton (`which` 0; `PointerEvent.button` -1).
            if *kind == "pointermove" || (*kind == "mousemove" && !left) {
                data.button = -1;
            }
            if matches!(*kind, "click" | "auxclick" | "contextmenu") || kind.starts_with("pointer") {
                T::Pointer {
                    kind: (*kind).into(),
                    data,
                    pointer_id: 1,
                    pointer_type: "mouse".into(),
                    width: 1.0,
                    height: 1.0,
                    pressure: if left { 0.5 } else { 0.0 },
                    is_primary: true,
                }
            } else {
                T::Mouse { kind: (*kind).into(), data }
            }
        }
        DomEvent::Hover { kind, x, y, related } => {
            let mut data = mouse(*x, *y, 0, 0, *related);
            if kind.starts_with("pointer") {
                data.button = -1;
                let pressure = if left { 0.5 } else { 0.0 };
                let kind = (*kind).into();
                return T::Pointer { kind, data, pointer_id: 1, pointer_type: "mouse".into(), width: 1.0, height: 1.0, pressure, is_primary: true };
            }
            data.button = if left { 0 } else { -1 };
            T::Mouse { kind: (*kind).into(), data }
        }
        DomEvent::Wheel { x, y, dx, dy } => {
            let mut data = mouse(*x, *y, 0, 0, None);
            data.button = -1;
            T::Wheel { data, delta_x: f64::from(*dx), delta_y: f64::from(*dy), delta_z: 0.0, delta_mode: 0 }
        }
        DomEvent::Key { kind, key, vk } => {
            let (name, code, key_code) = key_names(*key, *vk, m.shift);
            T::Keyboard { kind: (*kind).into(), key: name, code, location: 0, repeat: false, is_composing: false, modifiers: mods(m), key_code, char_code: 0 }
        }
        DomEvent::KeyPress(c) => T::Keyboard {
            kind: "keypress".into(),
            key: if *c == '\r' { "Enter".into() } else { c.to_string() },
            code: String::new(),
            location: 0,
            repeat: false,
            is_composing: false,
            modifiers: mods(m),
            key_code: *c as u32,
            char_code: *c as u32,
        },
        DomEvent::BeforeInput(text, input_type) => {
            T::Input { kind: "beforeinput".into(), data: Some(text.clone()), input_type: (*input_type).into(), is_composing: false }
        }
        DomEvent::Input(input_type) => T::Input { kind: "input".into(), data: None, input_type: (*input_type).into(), is_composing: false },
        // Al milisegundo, como lo dan los demas navegadores (0.1 y no 0.10000000149).
        DomEvent::Anim { kind, name, elapsed, pseudo, id } => {
            // Sin cero negativo.
            let elapsed = (f64::from(*elapsed) * 1000.0).round() / 1000.0 + 0.0;
            let pseudo = pseudo.map_or_else(String::new, |p| format!("::{}", p.name()));
            match kind.starts_with("transition") {
                true => T::Transition { kind: (*kind).into(), property: name.to_string(), elapsed, pseudo, animation: *id },
                false => T::Animation { kind: (*kind).into(), name: name.to_string(), elapsed, pseudo, animation: *id },
            }
        }
        DomEvent::BoxScroll(kind) => T::Simple { kind: (*kind).into(), bubbles: false, cancelable: false },
        DomEvent::Simple("input") => T::Input { kind: "input".into(), data: None, input_type: "insertText".into(), is_composing: false },
        DomEvent::Simple(kind) => {
            let bubbles = !matches!(*kind, "load" | "error" | "toggle");
            let cancelable = matches!(*kind, "submit" | "reset" | "selectstart");
            T::Simple { kind: (*kind).into(), bubbles, cancelable }
        }
    }
}

/// Peticion de un script en los terminos del anfitrion del motor.
pub(crate) fn fetch_request(r: &w::FetchRequest) -> host::FetchRequest {
    use host::{CacheMode as C, Credentials as K, RedirectMode as R, RequestMode as M};
    host::FetchRequest {
        url: r.url.clone(),
        destination: match r.destination {
            w::Destination::Script | w::Destination::Module => host::Destination::Script,
            w::Destination::Worker => host::Destination::Worker,
            w::Destination::Style => host::Destination::Style,
            w::Destination::Image => host::Destination::Image,
            w::Destination::Empty | w::Destination::Document => host::Destination::Empty,
        },
        mode: match r.mode.as_str() {
            "no-cors" => M::NoCors,
            "same-origin" => M::SameOrigin,
            "navigate" => M::Navigate,
            _ => M::Cors,
        },
        credentials: match r.credentials.as_str() {
            "omit" => K::Omit,
            "include" => K::Include,
            _ => K::SameOrigin,
        },
        referrer_policy: host::ReferrerPolicy::parse(&r.referrer_policy),
        method: r.method.clone(),
        headers: r.headers.clone(),
        body: r.body.clone(),
        files: r.files.clone(),
        cache: match r.cache.as_str() {
            "no-store" => C::NoStore,
            "reload" => C::Reload,
            "no-cache" => C::NoCache,
            "force-cache" => C::ForceCache,
            "only-if-cached" => C::OnlyIfCached,
            _ => C::Default,
        },
        redirect: match r.redirect.as_str() {
            "error" => R::Error,
            "manual" => R::Manual,
            _ => R::Follow,
        },
        keepalive: r.keepalive,
        worker: 0,
        paced: r.paced,
        priority: r.priority,
        progress: r.progress,
    }
}

/// Cabecera de respuesta tal como la ve el script.
pub(crate) fn response_head(h: &host::ResponseHead) -> w::ResponseHead {
    let mut headers = h.headers.clone();
    if !h.opaque && !h.content_type.is_empty() && !headers.iter().any(|x| x.0.eq_ignore_ascii_case("content-type")) {
        headers.push(("content-type".into(), h.content_type.clone()));
    }
    w::ResponseHead {
        url: h.url.clone(),
        status: h.status,
        status_text: h.status_text.clone(),
        headers,
        response_type: if h.opaque_redirect {
            "opaqueredirect"
        } else if h.opaque {
            "opaque"
        } else if h.cors {
            "cors"
        } else if h.constructed {
            "default"
        } else {
            "basic"
        }
        .into(),
        redirected: h.redirected,
    }
}

/// Nodos que un rango recorre para sus rectangulos: el primero tras su principio y el primero
/// que ya no esta dentro (`None`: hasta el final del documento).
fn range_walk(doc: &Document, start: (NodeId, u32), end: (NodeId, u32)) -> (Option<NodeId>, Option<NodeId>) {
    let point = |(n, o): (NodeId, u32)| {
        if doc.get(n).is_some_and(|x| x.as_text().is_some()) {
            return None;
        }
        doc.children(n).nth(o as usize).or_else(|| after(doc, n))
    };
    let first = if doc.get(start.0).is_some_and(|x| x.as_text().is_some()) { after(doc, start.0) } else { point(start) };
    let stop = if doc.get(end.0).is_some_and(|x| x.as_text().is_some()) { Some(end.0) } else { point(end) };
    (first, stop)
}

/// Siguiente nodo en orden de documento que no esta dentro de `n`.
fn after(doc: &Document, n: NodeId) -> Option<NodeId> {
    let mut x = n;
    loop {
        let node = doc.get(x)?;
        if let Some(s) = node.next_sibling() {
            return Some(s);
        }
        x = node.parent()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_dom_names() {
        assert_eq!(key_names(Key::Enter, 13, false), ("Enter".into(), "Enter".into(), 13));
        assert_eq!(key_names(Key::Other, 0x41, false), ("a".into(), "KeyA".into(), 65));
        assert_eq!(key_names(Key::Other, 0x41, true).0, "A");
        assert_eq!(key_names(Key::Other, 0x31, true).0, "!");
        assert_eq!(key_names(Key::Other, 0xbf, false), ("/".into(), "Slash".into(), 191));
        assert_eq!(key_names(Key::Other, 0x07, false).0, "Unidentified");
        assert_eq!(key_names(Key::Other, 0xb3, false), ("MediaPlayPause".into(), "MediaPlayPause".into(), 179));
    }

    #[test]
    fn utf16_offsets_map_to_bytes() {
        assert_eq!(utf16_to_byte("añ😀b", 0), 0);
        assert_eq!(utf16_to_byte("añ😀b", 2), 3);
        assert_eq!(utf16_to_byte("añ😀b", 4), 7);
        assert_eq!(utf16_to_byte("añ😀b", 99), 8);
    }
}
