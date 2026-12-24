//! Anfitrion de mentira: guarda lo que pide la pagina y sirve los recursos de un mapa.
#![allow(dead_code)]

pub mod player;

use rsm_dom::NodeId;
use rsm_engine::Page;
use rsm_engine::host::*;
use rsm_gfx::{Color, DisplayList, IRect, Item, Paint};
use rsm_text::FontDb;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub fn fonts() -> Arc<FontDb> {
    static DB: OnceLock<Arc<FontDb>> = OnceLock::new();
    DB.get_or_init(|| Arc::new(FontDb::system(128 << 20))).clone()
}

/// Orden de WebSocket de la pagina.
#[derive(Debug, Clone)]
pub enum WsCall {
    Open { socket: u32, url: String, protocols: Vec<String> },
    Send { socket: u32, binary: bool, data: Vec<u8> },
    Close { socket: u32, code: Option<u16>, reason: String },
    Abort { socket: u32 },
}

/// Puertos de un mensaje: (identificador, el de su otro extremo).
pub type PortPairs = Vec<(u64, u64)>;

#[derive(Default)]
pub struct Fake {
    pub next: RequestId,
    pub requests: Vec<(RequestId, FetchRequest)>,
    /// `connect-src` de las peticiones que lo llevan (para las redirecciones), por su numero.
    pub csp_src: std::collections::HashMap<RequestId, Vec<Vec<String>>>,
    /// Redirecciones que sigue `serve` (URL pedida -> URL final).
    pub redirects: std::collections::HashMap<String, String>,
    /// No comprobar las redirecciones con las listas CSP (un navegador que no lo hiciera): para
    /// probar la comprobacion del renderer sola.
    pub no_browser_csp: bool,
    /// Lo contrario: las respuestas no dicen que se redirigieron, y el renderer no puede
    /// comprobarlas; solo protege el navegador (con las listas que recibio).
    pub no_renderer_csp: bool,
    /// Cabeceras de mas de la respuesta de una URL.
    pub resource_headers: std::collections::HashMap<String, Vec<(String, String)>>,
    pub cancelled: Vec<RequestId>,
    /// URL que se piden y no se contestan nunca.
    pub stalled: Vec<String>,
    /// Origenes de `preconnect` y `dns-prefetch`: (origen, solo DNS, sin credenciales).
    pub preconnects: Vec<(String, bool, bool)>,
    pub titles: Vec<String>,
    pub favicons: Vec<(u32, u32)>,
    pub cursors: Vec<Cursor>,
    pub links: Vec<Option<String>>,
    pub navigations: Vec<NavigationRequest>,
    pub menus: Vec<ContextMenu>,
    pub window_ops: Vec<WindowOp>,
    pub states: Vec<LoadState>,
    pub finds: Vec<(u32, u32, u32)>,
    pub warnings: Vec<String>,
    pub clipboard: Vec<String>,
    /// Escrituras completas en el portapapeles (orden, peticion, contenido) y lecturas pedidas.
    pub clipboard_writes: Vec<(u32, u32, Clipboard)>,
    pub clipboard_reads: Vec<(u32, bool)>,
    pub same_document: Vec<String>,
    /// Titulos y cambios de entrada en el orden en que llegan.
    pub entry_log: Vec<String>,
    pub text_input: Vec<bool>,
    pub damage: Vec<Option<IRect>>,
    pub frames: u32,
    pub console: Vec<(ConsoleLevel, String)>,
    /// Fuente y linea de cada mensaje de `console`.
    pub console_at: Vec<(String, u32)>,
    pub history: Vec<i32>,
    pub reloads: u32,
    /// Lo que el documento pide para sus marcos: (clave, peticion), claves retiradas,
    /// mensajes a otras ventanas y navegaciones de otras ventanas.
    pub frame_loads: Vec<(u32, FrameRequest)>,
    pub frame_detached: Vec<u32>,
    pub messages: Vec<(WindowRef, String, Vec<u8>, PortPairs)>,
    /// Mensajes para puertos que estan en otra ventana, y puertos cerrados.
    pub port_messages: Vec<(u64, Vec<u8>, PortPairs)>,
    pub port_closed: Vec<u64>,
    pub frame_rendered: Vec<(u32, bool)>,
    pub frame_navigations: Vec<(Option<WindowRef>, String, NavigationRequest)>,
    /// Recursos por URL: (tipo, bytes).
    pub resources: HashMap<String, (String, Vec<u8>)>,
    /// Lo que no esta en `resources` se busca en disco: (origen, carpeta raiz).
    pub disk: Option<(String, std::path::PathBuf)>,
    /// Ordenes de WebSocket de la pagina, por orden; las contesta quien use el anfitrion.
    pub sockets: Vec<WsCall>,
    served: usize,
    /// URL del documento: las respuestas sin CORS de otro origen llegan opacas, como en el
    /// navegador.
    pub doc_url: String,
    /// Campos rellenables anunciados y formularios con contrasena enviados.
    pub autofill: Vec<Option<rsm_engine::autofill::FocusedField>>,
    pub submitted: Vec<rsm_engine::autofill::Submitted>,
    /// Reproductores de los medios de la pagina ([`player`]) y lo que les pidio.
    pub media_calls: Vec<player::Call>,
    /// Listas de `media-src` con las que se abrio cada reproductor (por la URL).
    pub media_csp: Vec<(String, Vec<Vec<String>>)>,
    pub players: player::Players,
    /// Corrientes de Cache Storage enviadas: (contexto, bytes); las atiende quien use el anfitrion.
    pub cache: Vec<(u32, Vec<u8>)>,
    /// Salidas de Web Audio pedidas: (reproductor, frecuencia).
    pub audio_opens: Vec<(u32, u32)>,
    /// Reproductores cerrados, en orden (las llamadas de `media_calls` se consumen al servirlas).
    pub media_closed: Vec<u32>,
    /// Pantalla completa pedida o dejada: (numero, entrar). La atiende quien use el anfitrion.
    pub fullscreen: Vec<(u32, bool)>,
    /// Peticiones de bloqueo del puntero: (numero, pedirlo, sin aceleracion).
    pub pointer_lock: Vec<(u32, bool, bool)>,
    /// Pasos de zoom pedidos por Ctrl+rueda.
    pub zooms: Vec<bool>,
    /// Lo pedido de la ventana flotante: (reproductor, que, ancho, alto del video).
    pub pip: Vec<(u32, rsm_engine::host::PictureInPictureAsk, u32, u32)>,
    /// Lo pedido a `BroadcastChannel` y Web Locks.
    pub coord: Vec<rsm_webapi::CoordOp>,
    /// Peticiones de claves de acceso de la pagina.
    pub credentials: Vec<rsm_webapi::credentials::CredentialsOp>,
}

impl Fake {
    /// Recurso de la carpeta de `disk`, si la URL es de su origen.
    pub fn disk_resource(&self, url: &str) -> Option<(String, Vec<u8>)> {
        let (origin, root) = self.disk.as_ref()?;
        let path = url.strip_prefix(origin.as_str())?.split(['?', '#']).next()?;
        if path.contains("..") {
            return None;
        }
        let body = std::fs::read(root.join(path.trim_start_matches('/'))).ok()?;
        let ct = match path.rsplit('.').next().unwrap_or("") {
            "js" => "text/javascript",
            "css" => "text/css",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "svg" => "image/svg+xml",
            "ttf" => "font/ttf",
            "woff" => "font/woff",
            "woff2" => "font/woff2",
            "json" => "application/json",
            "txt" => "text/plain",
            _ => "text/html",
        };
        Some((ct.into(), body))
    }
}

impl Host for Fake {
    fn credentials_send(&mut self, op: rsm_webapi::credentials::CredentialsOp) {
        self.credentials.push(op);
    }
    fn fullscreen(&mut self, id: u32, on: bool) {
        self.fullscreen.push((id, on));
    }
    fn wheel_zoom(&mut self, zoom_in: bool) {
        self.zooms.push(zoom_in);
    }
    fn pointer_lock(&mut self, id: u32, on: bool, unadjusted: bool) {
        self.pointer_lock.push((id, on, unadjusted));
    }
    fn picture_in_picture(&mut self, player: u32, ask: rsm_engine::host::PictureInPictureAsk, width: u32, height: u32) {
        self.pip.push((player, ask, width, height));
    }
    fn media_open(&mut self, player: u32, url: &str, cors: MediaCors, _mime: &str) {
        self.media_calls.push(player::Call::Open { player, url: url.into(), cors });
    }
    fn media_open_csp(&mut self, player: u32, url: &str, cors: MediaCors, mime: &str, csp_src: Vec<Vec<String>>) {
        self.media_csp.push((url.into(), csp_src));
        self.media_open(player, url, cors, mime);
    }
    fn media_open_mse(&mut self, player: u32) {
        self.media_calls.push(player::Call::OpenMse { player });
    }
    fn audio_open(&mut self, player: u32, sample_rate: u32) {
        self.audio_opens.push((player, sample_rate));
    }
    fn media_source(&mut self, player: u32, request: MseRequest) {
        self.media_calls.push(player::Call::Source { player, request });
    }
    fn media_command(&mut self, player: u32, command: rsm_media::element::Command) {
        self.media_calls.push(player::Call::Command { player, command });
    }
    fn media_close(&mut self, player: u32) {
        self.media_closed.push(player);
        self.media_calls.push(player::Call::Close { player });
    }
    fn fetch(&mut self, req: FetchRequest) -> RequestId {
        self.next += 1;
        self.requests.push((self.next, req));
        self.next
    }
    fn fetch_csp(&mut self, req: FetchRequest, csp_src: Vec<Vec<String>>) -> RequestId {
        let id = self.fetch(req);
        self.csp_src.insert(id, csp_src);
        id
    }
    fn fetch_keepalive(&mut self, req: FetchRequest, csp_src: Vec<Vec<String>>) {
        let _ = self.fetch_csp(req, csp_src);
    }
    fn cancel_fetch(&mut self, id: RequestId) {
        self.cancelled.push(id);
    }
    fn preconnect(&mut self, origin: &str, dns_only: bool, anonymous: bool) {
        self.preconnects.push((origin.into(), dns_only, anonymous));
    }
    fn ws_open(&mut self, socket: u32, _worker: u32, url: &str, protocols: &[String]) {
        self.sockets.push(WsCall::Open { socket, url: url.into(), protocols: protocols.to_vec() });
    }
    fn ws_send(&mut self, socket: u32, binary: bool, data: Vec<u8>) {
        self.sockets.push(WsCall::Send { socket, binary, data });
    }
    fn ws_close(&mut self, socket: u32, code: Option<u16>, reason: &str) {
        self.sockets.push(WsCall::Close { socket, code, reason: reason.into() });
    }
    fn ws_abort(&mut self, socket: u32) {
        self.sockets.push(WsCall::Abort { socket });
    }
    fn coord_send(&mut self, _ctx: u32, op: rsm_webapi::CoordOp) {
        self.coord.push(op);
    }
    fn set_title(&mut self, title: &str) {
        self.titles.push(title.into());
        self.entry_log.push(title.into());
    }
    fn set_favicon(&mut self, width: u32, height: u32, rgba: Vec<u8>) {
        assert_eq!(rgba.len(), (width * height * 4) as usize);
        self.favicons.push((width, height));
    }
    fn set_cursor(&mut self, cursor: Cursor) {
        self.cursors.push(cursor);
    }
    fn set_hover_link(&mut self, url: Option<&str>) {
        self.links.push(url.map(str::to_string));
    }
    fn navigate(&mut self, req: NavigationRequest) {
        self.navigations.push(req);
    }
    fn window_op(&mut self, op: WindowOp, _: Option<ReferrerPolicy>) {
        self.window_ops.push(op);
    }
    fn context_menu(&mut self, menu: ContextMenu) {
        self.menus.push(menu);
    }
    fn load_state(&mut self, state: LoadState, progress: f32) {
        assert!((0.0..=1.0).contains(&progress));
        self.states.push(state);
    }
    fn find_result(&mut self, find_id: u32, matches: u32, active: u32) {
        self.finds.push((find_id, matches, active));
    }
    fn warn(&mut self, message: &str, _source: &str) {
        self.warnings.push(message.into());
    }
    fn clipboard_write(&mut self, command_id: u32, request: u32, data: Clipboard) {
        self.clipboard.extend(data.text.clone());
        self.clipboard_writes.push((command_id, request, data));
    }
    fn clipboard_read(&mut self, request: u32, image: bool) {
        self.clipboard_reads.push((request, image));
    }
    fn same_document_navigation(&mut self, update: &rsm_webapi::HistoryUpdate) {
        self.same_document.push(update.url.clone());
        let hash = update.url.find('#').map_or("", |i| &update.url[i..]);
        self.entry_log.push(if update.replace { format!("={hash}") } else { format!("+{hash}") });
    }
    fn text_input_state(&mut self, editable: bool, _caret: IRect) {
        self.text_input.push(editable);
    }
    fn invalidate(&mut self, rect: Option<IRect>) {
        self.damage.push(rect);
    }
    fn request_frame(&mut self) {
        self.frames += 1;
    }
    fn digest(&mut self, alg: HashAlg, data: &[u8]) -> Option<Vec<u8>> {
        use rsm_sys::crypto::HashAlg as H;
        let alg = match alg {
            HashAlg::Sha256 => H::Sha256,
            HashAlg::Sha384 => H::Sha384,
            HashAlg::Sha512 => H::Sha512,
        };
        test_digest(alg, data)
    }
    fn console(&mut self, level: ConsoleLevel, message: &str, source: &str, line: u32) {
        self.console.push((level, message.into()));
        self.console_at.push((source.into(), line));
    }
    fn history_go(&mut self, delta: i32) {
        self.history.push(delta);
    }
    fn reload(&mut self) {
        self.reloads += 1;
    }
    fn frame_navigate(&mut self, key: u32, req: FrameRequest) {
        self.frame_loads.push((key, req));
    }
    fn frame_detach(&mut self, key: u32) {
        self.frame_detached.push(key);
    }
    fn post_message(&mut self, target: WindowRef, target_origin: &str, data: Vec<u8>, ports: Vec<(u64, u64)>) {
        self.messages.push((target, target_origin.into(), data, ports));
    }
    fn port_message(&mut self, port: u64, data: Vec<u8>, ports: Vec<(u64, u64)>) {
        self.port_messages.push((port, data, ports));
    }
    fn port_close(&mut self, port: u64) {
        self.port_closed.push(port);
    }
    fn cache_send(&mut self, ctx: u32, data: Vec<u8>) {
        self.cache.push((ctx, data));
    }
    fn frame_rendered(&mut self, key: u32, rendered: bool) {
        self.frame_rendered.push((key, rendered));
    }
    fn navigate_frame(&mut self, window: Option<WindowRef>, name: &str, req: NavigationRequest) {
        self.frame_navigations.push((window, name.into(), req));
    }
    fn autofill_focus(&mut self, field: Option<rsm_engine::autofill::FocusedField>) {
        self.autofill.push(field);
    }
    fn form_submitted(&mut self, form: rsm_engine::autofill::Submitted) {
        self.submitted.push(form);
    }
}

/// Servicios sincronos de mentira para los scripts: almacenamiento y cookies en memoria.
#[derive(Default)]
pub struct Services {
    /// Dialogos que abrieron los scripts y lo que se les contesta, en orden (sin respuesta, se
    /// cancelan).
    pub dialogs: Vec<String>,
    pub answers: VecDeque<Option<String>>,
    pub local: BTreeMap<String, String>,
    pub session: BTreeMap<String, String>,
    pub cookies: Vec<String>,
    /// WebGL con un ejecutor WARP en el proceso (y WebGL 2 activado).
    pub webgl: bool,
    /// Se ofrecen claves de acceso.
    pub passkeys: bool,
}

/// El arnes de WPT pide resumenes de verdad (hashes de CSP y `integrity`); a las demas pruebas les
/// basta uno de mentira, con el que comprueban que se compara.
pub static REAL_DIGEST: AtomicBool = AtomicBool::new(false);

fn test_digest(alg: rsm_sys::crypto::HashAlg, data: &[u8]) -> Option<Vec<u8>> {
    if REAL_DIGEST.load(Ordering::Relaxed) { rsm_sys::crypto::hash(alg, data).ok() } else { Some(vec![data.len() as u8; 4]) }
}

fn script_digest(alg: DigestAlg, data: &[u8]) -> Option<Vec<u8>> {
    use rsm_sys::crypto::HashAlg as H;
    let alg = match alg {
        DigestAlg::Sha1 => H::Sha1,
        DigestAlg::Sha256 => H::Sha256,
        DigestAlg::Sha384 => H::Sha384,
        DigestAlg::Sha512 => H::Sha512,
    };
    test_digest(alg, data)
}

/// Criptografia de mentira para los workers de las pruebas.
pub struct TestCrypto;

/// WebGL de los workers en las pruebas: cada contexto con su propio ejecutor WARP.
pub struct TestGl;
impl rsm_engine::host::ThreadWebGl for TestGl {
    fn backend(&self) -> Option<Box<dyn rsm_webapi::WebGlBackend>> {
        let mut server = rsm_webgl_gpu::Server::warp();
        Some(Box::new(rsm_webapi::RemoteGl::new(Box::new(move |m| Some(server.handle(m))))))
    }
    fn webgl2_enabled(&self) -> bool {
        true
    }
}
impl rsm_engine::host::ThreadCrypto for TestCrypto {
    fn random_bytes(&self, out: &mut [u8]) {
        test_random(out, 17, 3);
    }
    fn digest(&self, alg: DigestAlg, data: &[u8]) -> Option<Vec<u8>> {
        script_digest(alg, data)
    }
}

impl ScriptServices for Services {
    fn passkeys(&mut self) -> bool {
        self.passkeys
    }
    fn dialog(&mut self, kind: ScriptDialog<'_>, message: &str) -> Option<String> {
        let default = match kind {
            ScriptDialog::Prompt(d) => format!(" [{d}]"),
            _ => String::new(),
        };
        let name = match kind {
            ScriptDialog::Alert => "alert",
            ScriptDialog::Confirm => "confirm",
            ScriptDialog::Prompt(_) => "prompt",
        };
        self.dialogs.push(format!("{name} {message}{default}"));
        self.answers.pop_front().flatten()
    }
    fn webgl_backend(&mut self) -> Option<Box<dyn rsm_webapi::WebGlBackend>> {
        if !self.webgl {
            return None;
        }
        let mut server = rsm_webgl_gpu::Server::warp();
        Some(Box::new(rsm_webapi::RemoteGl::new(Box::new(move |m| Some(server.handle(m))))))
    }
    fn webgl2_enabled(&mut self) -> bool {
        self.webgl
    }
    fn thread_crypto(&mut self) -> Option<std::sync::Arc<dyn rsm_engine::host::ThreadCrypto>> {
        Some(std::sync::Arc::new(TestCrypto))
    }
    fn thread_webgl(&mut self) -> Option<std::sync::Arc<dyn rsm_engine::host::ThreadWebGl>> {
        self.webgl.then(|| std::sync::Arc::new(TestGl) as std::sync::Arc<dyn rsm_engine::host::ThreadWebGl>)
    }
    fn random_bytes(&mut self, out: &mut [u8]) {
        test_random(out, 31, 7);
    }
    fn digest(&mut self, alg: DigestAlg, data: &[u8]) -> Option<Vec<u8>> {
        script_digest(alg, data)
    }
    fn cookies(&mut self) -> String {
        self.cookies.join("; ")
    }
    fn set_cookie(&mut self, line: &str) {
        self.cookies.push(line.split(';').next().unwrap_or("").trim().to_string());
    }
    fn storage(&mut self, session: bool, op: StorageOp<'_>) -> Result<StorageReply, StorageError> {
        let area = if session { &mut self.session } else { &mut self.local };
        Ok(match op {
            StorageOp::Get(k) => StorageReply::Value(area.get(k).cloned()),
            StorageOp::Set(k, v) => {
                if v.len() > 1000 {
                    return Err(StorageError::Quota);
                }
                area.insert(k.into(), v.into());
                StorageReply::Done
            }
            StorageOp::Remove(k) => {
                area.remove(k);
                StorageReply::Done
            }
            StorageOp::Clear => {
                area.clear();
                StorageReply::Done
            }
            StorageOp::Keys => StorageReply::Keys(area.keys().cloned().collect()),
        })
    }
}

pub const W: u32 = 800;
pub const H: u32 = 600;

pub struct Test {
    pub page: Page,
    pub host: Fake,
    pub now: Instant,
    /// Con que ejecutar los scripts de los documentos; `None`, sin JavaScript.
    pub script: Option<ScriptOptions>,
    pub services: Rc<RefCell<Services>>,
    /// Cabeceras extra de la respuesta del documento.
    pub headers: Vec<(String, String)>,
}

/// `esquema://anfitrion:puerto` de una URL.
fn origin_of(url: &str) -> &str {
    let start = url.find("://").map_or(0, |i| i + 3);
    url[start..].find('/').map_or(url, |i| &url[..start + i])
}

pub fn head(url: &str, content_type: &str) -> ResponseHead {
    ResponseHead { url: url.into(), status: 200, content_type: content_type.into(), status_text: "OK".into(), ..ResponseHead::default() }
}

impl Test {
    pub fn new() -> Test {
        Self::sized(W, H, 1.0)
    }

    fn options(width: u32, height: u32, scale: f32) -> PageOptions {
        PageOptions {
            fonts: fonts(),
            width,
            height,
            scale,
            zoom: 1.0,
            visible: true,
            dark: false,
            reduced_motion: false,
            composited: false,
            waker: Arc::new(|| {}),
        }
    }

    /// Cambia la pagina por una con el reloj del sistema (antes de cargar el documento), para lo que
    /// espera a que pase el tiempo sin salir de un script.
    pub fn system_clock(&mut self) {
        self.page = Page::new(Self::options(W, H, 1.0));
    }

    pub fn sized(width: u32, height: u32, scale: f32) -> Test {
        let o = Self::options(width, height, scale);
        // Reloj manual: la pagina ve solo el tiempo que marca `tick` (regla 9), no lo que tarda la
        // maquina entre medias.
        let now = Instant::now();
        let mut page = Page::new(o);
        page.set_manual_clock(now);
        Test { page, host: Fake::default(), now, script: None, services: Rc::default(), headers: Vec::new() }
    }

    /// Pagina cuyo desplazamiento presenta un compositor.
    pub fn composited() -> Test {
        let mut t = Self::new();
        let o = PageOptions {
            fonts: fonts(),
            width: W,
            height: H,
            scale: 1.0,
            zoom: 1.0,
            visible: true,
            dark: false,
            reduced_motion: false,
            composited: true,
            waker: Arc::new(|| {}),
        };
        t.page = Page::new(o);
        t.page.set_manual_clock(t.now);
        t
    }

    /// Pagina que ejecuta los scripts de sus documentos.
    pub fn scripted() -> Test {
        let mut t = Self::new();
        t.script = Some(ScriptOptions {
            services: t.services.clone(),
            referrer: String::new(),
            languages: vec!["es-ES".into(), "es".into()],
            cookies_allowed: true,
            data_blocked: false,
            heap_bytes: 64 << 20,
            // Holgado: un script pesado de una prueba en debug no debe cortarse; las pruebas del plazo
            // ponen el suyo. El plazo cuenta CPU del hilo, no reloj de pared (RULES, regla 9).
            task_time: Duration::from_secs(120),
            // Como en el renderer: el presupuesto cuenta CPU del hilo (regla 9).
            budget_clock: Some(|| rsm_sys::process::current_thread_cpu_time().ok()),
            time_origin_ms: 1_700_000_000_000.0,
            navigation: Default::default(),
            cross_origin_isolated: false,
            budget: Default::default(),
            canvas_noise: true,
            pdf_viewer: true,
            audio_thread: None,
            time_zone: vec![
                TimeChange { from_ms: 0, offset_min: 60 },
                TimeChange { from_ms: 1_711_846_800_000, offset_min: 120 },
                TimeChange { from_ms: 1_729_990_800_000, offset_min: 60 },
            ],
        });
        t
    }

    /// Con scripts y compositor.
    pub fn scripted_composited() -> Test {
        Test { page: Self::composited().page, ..Self::scripted() }
    }

    /// Ejecuta codigo en la pagina y devuelve su resultado como texto.
    pub fn js(&mut self, src: &str) -> String {
        match self.page.eval(&mut self.host, src) {
            Some(Ok(v)) => v,
            Some(Err(e)) => panic!("el script lanzo: {e}"),
            None => panic!("la pagina no tiene scripts"),
        }
    }

    /// Mensajes de `console.log`.
    pub fn logs(&self) -> Vec<&str> {
        self.host.console.iter().filter(|c| c.0 == ConsoleLevel::Log).map(|c| c.1.as_str()).collect()
    }

    /// Errores y avisos de la consola.
    pub fn errors(&self) -> Vec<&str> {
        self.host.console.iter().filter(|c| matches!(c.0, ConsoleLevel::Error | ConsoleLevel::Warn)).map(|c| c.1.as_str()).collect()
    }

    pub fn resource(&mut self, url: &str, content_type: &str, body: impl AsRef<[u8]>) -> &mut Self {
        self.host.resources.insert(url.into(), (content_type.into(), body.as_ref().to_vec()));
        self
    }

    /// Carga un documento HTML completo y sirve todo lo que pida.
    pub fn load(&mut self, html: &str) -> &mut Self {
        self.load_as("https://example.test/dir/page.html", "text/html; charset=utf-8", html.as_bytes())
    }

    pub fn load_as(&mut self, url: &str, content_type: &str, body: &[u8]) -> &mut Self {
        self.send_document(url, content_type, body);
        self.settle()
    }

    /// Como `load`, sin esperar a que la carga termine: para la que depende de algo que no llega.
    pub fn load_pending(&mut self, html: &str) -> &mut Self {
        self.send_document("https://example.test/dir/page.html", "text/html; charset=utf-8", html.as_bytes());
        for _ in 0..8 {
            self.serve();
            self.tick(0);
            self.paint();
        }
        self
    }

    /// Lo que no se contestaba ([`Fake::stalled`]) vuelve a la cola: la siguiente [`Test::serve`]
    /// lo contesta con lo que haya, o lo da por fallido.
    pub fn unstall(&mut self) {
        let first = self.host.requests.iter().position(|r| self.host.stalled.contains(&r.1.url));
        self.host.served = first.unwrap_or(self.host.served);
        self.host.stalled.clear();
    }

    fn send_document(&mut self, url: &str, content_type: &str, body: &[u8]) {
        let mut h = head(url, content_type);
        h.headers = self.headers.clone();
        self.host.doc_url = url.into();
        self.page.load_document(&mut self.host, &h, self.script.clone());
        // Con el reloj manual, entre crear el documento y recibir sus bytes pasa 1 ms, como poco
        // pasa siempre en un navegador: sus scripts y fotogramas no ocurren en el instante 0. Sin
        // `tick`: aun no hay nada que hacer, y hacerlo ya contaria como haber ejecutado JS.
        self.now += Duration::from_millis(1);
        self.page.set_manual_clock(self.now);
        self.page.document_data(&mut self.host, body);
        self.page.document_end(&mut self.host, false);
    }

    /// Responde a las peticiones pendientes. Devuelve cuantas atendio.
    pub fn serve(&mut self) -> usize {
        let mut n = 0;
        while self.host.served < self.host.requests.len() {
            let (id, req) = self.host.requests[self.host.served].clone();
            self.host.served += 1;
            n += 1;
            if self.host.cancelled.contains(&id) || self.host.stalled.contains(&req.url) {
                continue;
            }
            let to = self.host.redirects.get(&req.url).cloned();
            let url = to.clone().unwrap_or_else(|| req.url.clone());
            // Como el navegador: una redireccion se comprueba con las listas de la CSP de la
            // peticion antes de seguirla; negada, `fetch_blocked` con el origen y fallo.
            if let (Some(t), Some(lists)) = (&to, self.host.csp_src.get(&id).filter(|_| !self.host.no_browser_csp))
                && let (Ok(t), Ok(doc)) = (rsm_url::Url::parse(t), rsm_url::Url::parse(&self.host.doc_url))
                && !rsm_webapi::csp_redirect_allowed(lists, &t, &doc)
            {
                self.page.fetch_blocked(&mut self.host, id, &t.origin().serialize());
                self.page.fetch_end(&mut self.host, id, false);
                continue;
            }
            match self.host.resources.get(&url).cloned().or_else(|| self.host.disk_resource(&url)) {
                Some((ct, body)) => {
                    let mut h = head(&url, &ct);
                    h.redirected = to.is_some() && !self.host.no_renderer_csp;
                    h.headers.extend(self.host.resource_headers.get(&url).cloned().unwrap_or_default());
                    h.opaque = req.mode == RequestMode::NoCors && origin_of(&req.url) != origin_of(&self.host.doc_url);
                    // Tiempos de Resource Timing como los daria el navegador (sin TAO si es opaca).
                    let tao = !h.opaque;
                    let marks = if tao { vec![0.0, 0.0, 0.0, 0.1, 0.2, 0.2, 0.3, 0.0, 0.3, 0.0, 0.5] } else { vec![0.0; 11] };
                    let next_hop_protocol = if tao { "http/1.1".into() } else { String::new() };
                    self.page.resource_timing(
                        id,
                        rsm_webapi::ResourceTiming { marks, next_hop_protocol, from_cache: false, timing_allow_passed: tao, ..Default::default() },
                    );
                    // Como el navegador: una respuesta opaca no deja ver su URL ni si se redirigio.
                    if h.opaque {
                        h.url.clear();
                        h.redirected = false;
                    }
                    self.page.fetch_response(&mut self.host, id, &h);
                    for c in body.chunks(1000) {
                        self.page.fetch_data(&mut self.host, id, c);
                    }
                    let size = if tao { body.len() as u64 } else { 0 };
                    let b = rsm_webapi::BodyTiming {
                        response_end: 0.6,
                        transfer_size: if tao { size + 300 } else { 0 },
                        encoded_body_size: size,
                        decoded_body_size: size,
                    };
                    self.page.body_timing(id, b);
                    self.page.fetch_end(&mut self.host, id, true);
                }
                None => self.page.fetch_end(&mut self.host, id, false),
            }
        }
        n + self.pump_media()
    }

    /// Lo que pidieron los medios de la pagina y el paso de sus relojes ([`player`]).
    pub fn pump_media(&mut self) -> usize {
        let host = self.host.resources.clone();
        let disk = self.host.disk.clone();
        let doc = self.host.doc_url.clone();
        let probe = Fake { disk, ..Fake::default() };
        self.pump_media_with(&mut |url: &str, cors: MediaCors| {
            let body = host.get(url).cloned().or_else(|| probe.disk_resource(url))?.1;
            Some((body, cors == MediaCors::None && origin_of(url) != origin_of(&doc)))
        })
    }

    /// Como [`Self::pump_media`], con los bytes de los medios de `fetch` (otro servidor).
    pub fn pump_media_with(&mut self, fetch: &mut player::Fetch<'_>) -> usize {
        let mut calls = std::mem::take(&mut self.host.media_calls);
        // Un medio que no contesta: su reproductor no dice nada.
        calls.retain(|c| !matches!(c, player::Call::Open { url, .. } if self.host.stalled.contains(url)));
        let mut players = std::mem::take(&mut self.host.players);
        let updates = players.pump(calls, self.now, fetch);
        self.host.players = players;
        let n = updates.len();
        for (p, u) in updates {
            self.page.media_event(&mut self.host, p, u);
        }
        n
    }

    /// Sirve recursos y deja pasar el tiempo hasta que no quede trabajo en otros hilos.
    pub fn settle(&mut self) -> &mut Self {
        for i in 0..6000 {
            let served = self.serve();
            self.tick(0);
            self.paint();
            let done = self.host.states.last() == Some(&LoadState::Complete) || self.host.states.last() == Some(&LoadState::Failed);
            if served == 0 && done && self.host.served == self.host.requests.len() && self.page.idle() {
                break;
            }
            // Una carga que no puede terminar (un recurso sin servir) se deja pronto; mientras
            // quede decodificacion en otros hilos se espera, por lenta que sea la maquina.
            if i >= 200 && served == 0 && self.page.idle() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.tick(0);
        self
    }

    /// Atiende la pagina, con su reloj avanzando, hasta que `listo`: para lo que llega en tareas
    /// que una sola vuelta puede no alcanzar. El tope solo corta un cuelgue; quien llama comprueba
    /// despues lo que esperaba.
    pub fn wait_until(&mut self, mut listo: impl FnMut(&mut Test) -> bool) -> &mut Self {
        let end = Instant::now() + Duration::from_secs(120);
        while !listo(self) && Instant::now() < end {
            self.settle().tick(10);
            std::thread::sleep(Duration::from_millis(1));
        }
        self
    }

    /// Avanza el reloj de la pagina `ms` (reloj manual: nada mas pasa entre dos `tick`).
    pub fn tick(&mut self, ms: u64) -> &mut Self {
        self.now += Duration::from_millis(ms);
        self.page.tick(&mut self.host, self.now);
        self
    }

    pub fn paint(&mut self) -> Arc<DisplayList> {
        self.host.damage.clear();
        self.page.paint(&mut self.host).list
    }

    pub fn id(&self, id: &str) -> NodeId {
        self.page.document().and_then(|d| d.element_by_id(id)).unwrap_or_else(|| panic!("no hay #{id}"))
    }

    pub fn rect(&mut self, id: &str) -> [f32; 4] {
        let n = self.id(id);
        self.page.node_rect(n).unwrap_or_else(|| panic!("#{id} no tiene caja"))
    }

    pub fn style(&mut self, id: &str, property: &str) -> String {
        let n = self.id(id);
        self.page.computed(n, property).unwrap_or_default()
    }

    pub fn input(&mut self, e: InputEvent) -> &mut Self {
        self.page.input(&mut self.host, &e);
        self
    }

    pub fn move_to(&mut self, x: i32, y: i32) -> &mut Self {
        self.input(InputEvent::MouseMove { x, y, left: false, mods: Modifiers::default() })
    }

    pub fn click_with(&mut self, x: i32, y: i32, button: MouseButton, mods: Modifiers) -> &mut Self {
        self.move_to(x, y);
        self.input(InputEvent::MouseDown { button, x, y, clicks: 1, mods });
        self.input(InputEvent::MouseUp { button, x, y, mods })
    }

    pub fn click(&mut self, x: i32, y: i32) -> &mut Self {
        self.click_with(x, y, MouseButton::Left, Modifiers::default())
    }

    /// Clic en el centro de un elemento.
    pub fn click_on(&mut self, id: &str) -> &mut Self {
        let r = self.rect(id);
        self.click((r[0] + r[2] / 2.0) as i32, (r[1] + r[3] / 2.0) as i32)
    }

    pub fn key(&mut self, key: Key) -> &mut Self {
        self.key_with(key, Modifiers::default())
    }

    pub fn key_with(&mut self, key: Key, mods: Modifiers) -> &mut Self {
        self.input(InputEvent::KeyDown { key, vk: 0, mods });
        self.input(InputEvent::KeyUp { key, vk: 0, mods })
    }

    pub fn text(&mut self, t: &str) -> &mut Self {
        self.input(InputEvent::Text(t.into()))
    }

    pub fn value(&self, id: &str) -> String {
        self.page.control_value(self.id(id)).unwrap_or_default()
    }

    pub fn urls(&self) -> Vec<&str> {
        self.host.requests.iter().map(|r| r.1.url.as_str()).collect()
    }
}

/// Hay algun relleno solido de ese color.
pub fn has_fill(list: &DisplayList, c: Color) -> bool {
    list.items.iter().any(|i| matches!(i, Item::Rect { paint: Paint::Solid(p), .. } | Item::RoundedRect { paint: Paint::Solid(p), .. } if *p == c))
}

/// Rectangulos rellenos con un color.
pub fn fills(list: &DisplayList, c: Color) -> Vec<rsm_gfx::Rect> {
    list.items
        .iter()
        .filter_map(|i| match i {
            Item::Rect { rect, paint: Paint::Solid(p) } | Item::RoundedRect { rect, paint: Paint::Solid(p), .. } if *p == c => Some(*rect),
            _ => None,
        })
        .collect()
}

pub fn glyph_runs(list: &DisplayList) -> usize {
    list.items.iter().filter(|i| matches!(i, Item::Glyphs { .. })).count()
}

pub fn images(list: &DisplayList) -> usize {
    list.items.iter().filter(|i| matches!(i, Item::Image { .. })).count()
}

/// Rasteriza una lista para comprobar pixeles (BGRA).
pub fn raster(list: &DisplayList, w: u32, h: u32) -> Vec<u8> {
    let r = rsm_gfx::Renderer::new(rsm_gfx::RenderOptions { threads: 1, ..Default::default() }, 4 << 20, 1 << 20);
    let mut px = vec![0u8; (w * h * 4) as usize];
    r.render(list, &mut px, w, h, w as usize * 4, &[]);
    px
}

pub fn pixel(px: &[u8], w: u32, x: u32, y: u32) -> (u8, u8, u8) {
    let at = ((y * w + x) * 4) as usize;
    (px[at + 2], px[at + 1], px[at])
}

/// PNG de un solo color, para las pruebas de imagenes.
pub fn png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    let px: Vec<u8> = std::iter::repeat_n(rgba, (w * h) as usize).flatten().collect();
    rsm_image::encode_png(w, h, &px, rsm_image::PixelFormat::Straight).unwrap()
}

/// Bytes "aleatorios" de las pruebas: los de siempre (`i * mul + add`) mezclados con un contador
/// de llamadas por hilo, asi que nunca se repiten (dos `URL.createObjectURL` dan URLs distintas,
/// como con un generador de verdad) y son los mismos en cada ejecucion. La primera llamada de
/// cada hilo da lo de antes.
fn test_random(out: &mut [u8], mul: u8, add: u8) {
    thread_local!(static CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
    let n = CALLS.with(|c| {
        let n = c.get();
        c.set(n.wrapping_add(1));
        n
    });
    for (i, b) in out.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(mul).wrapping_add(add) ^ (n >> (8 * (i % 8))) as u8;
    }
}

/// Sustituye por chivatos todo lo que la pagina puede sustituir: los metodos y lectores de los
/// prototipos de fabrica y del DOM, los constructores globales y `Object.prototype`. Cada llamada
/// o acceso anota su nombre en `seen`.
pub const TRAPS: &str = include_str!("traps.js");
