//! Punto de conexion del motor de paginas con el proceso renderer.
//!
//! El renderer crea un [`PageEngine`] por pagina con la [`EngineFactory`] que recibe
//! [`super::child_main`]. El motor no toca IPC, memoria compartida ni el rasterizador:
//! pide servicios a traves de [`EngineHost`] y entrega lo que graba en [`PageEngine::commit`],
//! que el compositor rasteriza solo en las zonas danadas y copia a la superficie compartida.
//!
//! Coordenadas: pixeles fisicos de la pagina (ya incluyen la escala del dispositivo; el zoom
//! de la pagina lo aplica el motor).

use rsm_engine::Commit;
use rsm_engine::host::{Clipboard, ClipboardOutcome};
use rsm_protocol::{
    CacheMode, ColorScheme, ConsoleLevel, ContextMenuInfo, Credentials, Cursor, Destination, Disposition, DocumentId, EditCommand, FetchPriority, FocusAt,
    InputEvent, LoadState, MediaCommand, MediaCors, MediaEvent, MediaMenuAction, NetErrorCode, PageId, PermissionKind, PlayerId, Rect, RedirectMode,
    ReferrerPolicy, RequestId, RequestMode, ResponseHead, StopFindAction, StorageOp, StorageResult,
};
use rsm_sys::ipc::Channel;
use rsm_text::FontDb;
use std::sync::Arc;
use std::time::Instant;

/// Parametros de creacion de un motor de pagina.
pub struct EngineInit {
    pub page: PageId,
    /// Fuentes del sistema servidas por el navegador bajo demanda.
    pub fonts: Arc<FontDb>,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub zoom: f32,
    pub visible: bool,
    pub scheme: ColorScheme,
    /// Despierta al hilo principal desde otro hilo: provoca un `tick` de las paginas.
    pub waker: Arc<dyn Fn() + Send + Sync>,
    pub environment: Arc<Environment>,
    /// Por donde lo que un script escribe (cookies, almacenamiento) sale en el mismo momento de
    /// escribirlo, por delante de cuanto venga despues. Sin el, sale al acabar la tarea.
    pub wire: Option<Arc<Channel>>,
}

/// Preferencias del usuario que ven las paginas.
#[derive(Debug, Clone, Default)]
pub struct Environment {
    pub reduced_motion: bool,
    /// Cambios de desplazamiento de la zona horaria: (ms UTC desde 1970, minutos al este).
    pub time_zone: Vec<(i64, i32)>,
    pub languages: Vec<String>,
    /// El usuario abre los PDF en el navegador: las paginas ven el visor y sus plugins.
    pub pdf_viewer: bool,
}

/// Lo que el navegador concede a los scripts del proximo documento de una pagina.
#[derive(Debug, Clone)]
pub struct ScriptContext {
    pub doc: DocumentId,
    pub enabled: bool,
    pub cookies_allowed: bool,
    /// El usuario bloqueo las cookies y datos del sitio.
    pub data_blocked: bool,
    pub cookies: String,
    pub local: Vec<(String, String)>,
    /// El `sessionStorage` de su pestana y origen, que guarda el navegador; `None`: solo vive aqui.
    pub session: Option<rsm_protocol::SessionStorageView>,
    pub visited: Vec<String>,
    pub referrer: String,
    pub history_length: u32,
    /// Las entradas del historial que ve el documento.
    pub history: rsm_protocol::HistoryView,
    pub time_origin_ms: i64,
    /// Tiempos de la peticion del documento.
    pub navigation: rsm_protocol::ResourceTiming,
    /// 0 una navegacion, 1 una recarga, 2 por el historial.
    pub navigation_kind: u32,
    /// Redirecciones de su peticion.
    pub redirects: u32,
    /// Lo que el usuario ya decidio sobre los permisos que ve (ver `rsm_protocol::decisions`).
    pub permissions: u32,
    /// `crossOriginIsolated`, como lo decidio el navegador.
    pub cross_origin_isolated: bool,
    /// Bits de [`rsm_protocol::frame_features`] que su politica de permisos le concede.
    pub features: u32,
    /// Banderas [`rsm_protocol::sandbox`] del documento (atributo, herencia y CSP).
    pub sandbox: u32,
}

/// Crea el motor de una pagina.
pub type EngineFactory = fn(EngineInit) -> Box<dyn PageEngine>;

/// Peticion de subrecurso. El navegador fija iniciador, sitio de nivel superior y referrer
/// segun el documento que conoce; la pagina no puede elegirlos.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Arc<[u8]>>,
    pub destination: Destination,
    pub mode: RequestMode,
    pub credentials: Credentials,
    pub cache: CacheMode,
    pub redirect: RedirectMode,
    pub referrer_policy: ReferrerPolicy,
    /// Fuentes de `connect-src` del documento para las redirecciones (ver `ToBrowser::Fetch`).
    pub csp_src: Vec<Vec<String>>,
    /// Pedida por un script con `keepalive` (ver `ToBrowser::Fetch`).
    pub keepalive: bool,
    /// Worker de la pagina que la pide (0: el documento; ver `ToBrowser::Fetch`).
    pub worker: u32,
    /// Se avisara de lo que se consuma del cuerpo (ver `ToBrowser::Fetch`).
    pub paced: bool,
    /// Lo que la pagina dice de su urgencia (ver `ToBrowser::Fetch`).
    pub priority: FetchPriority,
    /// Se avisara de lo enviado del cuerpo (ver `ToBrowser::Fetch`).
    pub progress: bool,
    /// Archivos elegidos que van dentro de `body` (ver `ToBrowser::Fetch`).
    pub files: Vec<rsm_protocol::FileSpan>,
}

impl FetchRequest {
    pub fn get(url: &str, destination: Destination) -> FetchRequest {
        FetchRequest {
            url: url.to_string(),
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            files: Vec::new(),
            destination,
            mode: RequestMode::NoCors,
            credentials: Credentials::SameOrigin,
            cache: CacheMode::Default,
            redirect: RedirectMode::Follow,
            referrer_policy: ReferrerPolicy::Default,
            csp_src: Vec::new(),
            keepalive: false,
            worker: 0,
            paced: false,
            priority: FetchPriority::Auto,
            progress: false,
        }
    }
}

/// Navegacion pedida por la pagina (enlace, formulario, `location`, `window.open`).
#[derive(Debug, Clone)]
pub struct NavigationRequest {
    pub url: String,
    pub method: String,
    pub body: Option<Vec<u8>>,
    pub content_type: Option<String>,
    pub disposition: Disposition,
    /// Lo comprueba el navegador contra la entrada real que envio.
    pub user_gesture: bool,
    pub replace: bool,
    /// Envio de un formulario (`form-action`).
    pub form: bool,
    /// Ver `ToBrowser::NavigateFrame`.
    pub opener: bool,
    pub referrer_policy: ReferrerPolicy,
    /// Como [`FetchRequest::files`].
    pub files: Vec<rsm_protocol::FileSpan>,
}

/// Servicios del proceso renderer para el motor. Todo es asincrono: las respuestas llegan
/// por los metodos correspondientes de [`PageEngine`] con el identificador devuelto.
/// Orden de `BroadcastChannel` o Web Locks para el navegador.
#[derive(Clone, Debug, PartialEq)]
pub enum CoordMsg {
    Broadcast(rsm_protocol::BroadcastOp),
    Locks(rsm_protocol::LockOp),
    /// Termino el worker.
    Gone,
}

pub trait EngineHost {
    fn page(&self) -> PageId;
    /// Documento actual (el de la ultima `load_document`).
    fn document(&self) -> DocumentId;
    fn fonts(&self) -> &Arc<FontDb>;
    fn fetch(&mut self, req: FetchRequest) -> RequestId;
    /// Peticion con `keepalive` del documento que se va: sale en su nombre y sin respuesta.
    fn fetch_keepalive(&mut self, req: FetchRequest) {
        let _ = req;
    }
    /// El documento actual tiene (o dejo de tener) oyentes de `beforeunload`.
    fn before_unload_listeners(&mut self, any: bool) {
        let _ = any;
    }
    fn cancel_fetch(&mut self, id: RequestId);
    /// La pagina consumio `bytes` del cuerpo de una peticion `paced`.
    fn net_read(&mut self, id: RequestId, bytes: usize) {
        let _ = (id, bytes);
    }
    /// El documento actual pide preparar la conexion con `url`, o solo resolver (`dns_only`).
    fn preconnect(&mut self, url: &str, dns_only: bool, anonymous: bool) {
        let _ = (url, dns_only, anonymous);
    }
    /// WebSocket `socket` del documento actual: abrir, enviar, cerrar y cortar.
    fn ws_open(&mut self, socket: u32, worker: u32, url: &str, protocols: Vec<String>) {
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
    /// Icono RGBA no premultiplicado (maximo 256x256).
    fn set_favicon(&mut self, width: u32, height: u32, rgba: Vec<u8>);
    fn set_cursor(&mut self, cursor: Cursor);
    /// Ctrl+rueda que la pagina no ha cancelado: el navegador da un paso de zoom.
    fn zoom_wheel(&mut self, zoom_in: bool);
    fn set_hover_link(&mut self, url: Option<&str>);
    fn navigate(&mut self, req: NavigationRequest);
    /// Si el documento ha pedido navegar desde la llamada anterior.
    fn take_navigated(&mut self) -> bool {
        false
    }
    /// Lo que hay escrito sin enviar en los formularios, si ha cambiado.
    fn form_state(&mut self, state: &rsm_protocol::FormState) {
        let _ = state;
    }
    fn context_menu(&mut self, info: ContextMenuInfo);
    fn load_state(&mut self, state: LoadState, progress: f32);
    fn find_result(&mut self, find_id: u32, matches: u32, active: u32, final_update: bool);
    fn set_cookie(&mut self, line: &str);
    /// Escritura numerada en el `localStorage` (ver `area`).
    fn storage(&mut self, request: RequestId, op: StorageOp);
    /// La del `sessionStorage` que guarda el navegador.
    fn session_storage(&mut self, request: RequestId, op: StorageOp);
    fn console(&mut self, level: ConsoleLevel, message: &str, source: &str, line: u32);
    fn request_permission(&mut self, kind: PermissionKind) -> RequestId;
    /// Con `command_id`, la respuesta a `edit` de copiar o cortar; sin el, lo que escribe un
    /// script. Con `request`, se contesta con `PageEngine::clipboard_reply`.
    fn clipboard_write(&mut self, command_id: u32, request: u32, data: Clipboard);
    /// `navigator.clipboard.read` (`image`) y `readText`.
    fn clipboard_read(&mut self, request: u32, image: bool);
    fn same_document_navigation(&mut self, update: &rsm_webapi::HistoryUpdate);
    /// Desplazamiento del documento que conviene recordar.
    fn scroll_position(&mut self, x: f32, y: f32) {
        let _ = (x, y);
    }
    /// Lo que la Navigation API pide al historial.
    fn history_command(&mut self, command: rsm_webapi::HistoryCommand);
    fn text_input_state(&mut self, editable: bool, caret: Rect);
    /// Marca una zona para repintar (`None` = toda la pagina).
    fn invalidate(&mut self, rect: Option<Rect>);
    /// Pide un `tick` en el proximo fotograma.
    fn request_animation_frame(&mut self);
    /// `history.go(delta)` de la pagina.
    fn history_go(&mut self, delta: i32);
    /// `location.reload()` de la pagina.
    fn reload(&mut self);
    /// El usuario pidio guardar el documento (boton «Descargar» del visor de PDF).
    fn save_document(&mut self) {}
    /// Carga algo en el marco `frame` del documento.
    fn frame_navigate(&mut self, frame: u32, req: FrameNavigation);
    /// El `sandbox` del elemento del marco `frame` cambio sin pedir otro documento.
    fn frame_sandbox(&mut self, frame: u32, sandbox: u32);
    fn frame_detach(&mut self, frame: u32);
    /// La CSP de un `<meta>` del documento.
    fn meta_policy(&mut self, policy: &str);
    /// `postMessage` a otra ventana del arbol de marcos.
    fn post_message(&mut self, target: rsm_protocol::WindowRef, target_origin: &str, data: Vec<u8>, ports: Vec<(u64, u64)>);
    /// Mensaje para un puerto que esta en otra ventana.
    fn port_message(&mut self, port: u64, data: Vec<u8>, ports: Vec<(u64, u64)>);
    fn window_op(&mut self, op: rsm_protocol::WindowOp);
    fn port_close(&mut self, port: u64);
    /// Corriente de IndexedDB del documento (`ctx` 0) o de uno de sus workers.
    fn idb(&mut self, ctx: u32, data: Vec<u8>) {
        let _ = (ctx, data);
    }
    /// Corriente de Cache Storage del documento (`ctx` 0).
    fn cache(&mut self, ctx: u32, data: Vec<u8>) {
        let _ = (ctx, data);
    }
    /// `new SharedWorker` del documento, ya dentro de los topes del protocolo.
    fn shared_worker(&mut self, request: rsm_webapi::SharedWorkerRequest) {
        let _ = request;
    }
    /// En la pagina oculta de un `SharedWorker`: su hilo termino, o su script no cargo.
    fn shared_worker_closed(&mut self, failed: bool) {
        let _ = failed;
    }
    /// Corriente de los service workers del documento (`ctx` 0) o de su hilo.
    fn service_worker(&mut self, ctx: u32, data: Vec<u8>) {
        let _ = (ctx, data);
    }
    /// `BroadcastChannel` y Web Locks del documento (`ctx` 0) o de uno de sus workers, ya
    /// validado.
    fn coord(&mut self, ctx: u32, m: CoordMsg) {
        let _ = (ctx, m);
    }
    /// Lo que el documento pide a un dispositivo del equipo.
    fn device(&mut self, op: rsm_webapi::devices::DeviceOp) {
        let _ = op;
    }
    /// Peticion de claves de acceso del documento.
    fn credentials(&mut self, op: rsm_webapi::credentials::CredentialsOp) {
        let _ = op;
    }
    /// Lo que pide `navigator.mediaDevices`.
    fn capture(&mut self, op: rsm_webapi::capture::CaptureOp) {
        let _ = op;
    }
    /// El elemento del marco tiene caja, o dejo de tenerla.
    fn frame_rendered(&mut self, frame: u32, rendered: bool);
    /// Navegacion de otra ventana, por referencia o por nombre.
    fn navigate_frame(&mut self, window: Option<rsm_protocol::WindowRef>, name: &str, req: NavigationRequest);
    /// `csp_src`: listas de `media-src` para las redirecciones.
    fn media_open(&mut self, player: PlayerId, url: &str, cors: MediaCors, mime: &str, csp_src: Vec<Vec<String>>);
    fn media_command(&mut self, player: PlayerId, command: MediaCommand);
    fn media_close(&mut self, player: PlayerId);
    /// Cambio lo que los controles de multimedia del sistema ensenan de este documento.
    fn media_panel(&mut self, panel: Option<rsm_protocol::MediaPanelInfo>);
    /// Reproductor de un `MediaSource` de la pagina, y lo que este le pasa.
    fn media_open_mse(&mut self, player: PlayerId);
    /// Salida de un `AudioContext`, como reproductor `player`.
    fn audio_open(&mut self, player: PlayerId, sample_rate: u32);
    fn media_mse(&mut self, player: PlayerId, op: rsm_protocol::MseOp);
    /// El documento pide la pantalla completa (`on`; `id` espera respuesta) o la deja.
    fn fullscreen(&mut self, id: u32, on: bool);
    /// El documento pide bloquear el puntero o soltarlo.
    fn pointer_lock(&mut self, id: u32, on: bool, unadjusted: bool);
    /// El documento pide algo de la ventana flotante para su reproductor `player`.
    fn picture_in_picture(&mut self, player: PlayerId, ask: rsm_protocol::PipAsk, width: u32, height: u32);
    /// El documento saco de la pantalla completa el elemento de su marco `frame`.
    fn frame_fullscreen_exit(&mut self, frame: u32);
    /// El foco paso a un campo rellenable (o salio, con `None`).
    fn autofill_focus(&mut self, field: Option<rsm_protocol::autofill::AutofillField>) {
        let _ = field;
    }
    /// Se va a enviar un formulario con contrasena.
    fn form_submitted(&mut self, form: rsm_protocol::autofill::SubmittedForm) {
        let _ = form;
    }
}

/// Lo que un documento pide cargar en uno de sus marcos.
#[derive(Debug, Clone)]
pub struct FrameNavigation {
    pub url: String,
    pub srcdoc: Option<String>,
    pub name: String,
    /// Bits de [`rsm_protocol::sandbox`].
    pub sandbox: u32,
    pub referrer_policy: ReferrerPolicy,
    pub replace: bool,
    pub look: rsm_protocol::FrameLook,
    /// Atributos `allow` y `allowfullscreen` del elemento.
    pub allow: String,
    pub allowfullscreen: bool,
}

/// Lo que el navegador decidio de una pagina que es un marco.
#[derive(Debug, Clone)]
pub struct FrameContext {
    pub doc: DocumentId,
    /// Agrupa los documentos de una pestana que comparten proceso.
    pub tab: PageId,
    pub depth: u8,
    /// Origenes de quienes lo contienen, del mas cercano a la pestana (`null` los opacos).
    pub ancestors: Vec<String>,
    pub origin: String,
    pub base: String,
    pub name: String,
    pub cookies_blocked: bool,
    pub look: rsm_protocol::FrameLook,
}

/// Motor de una pagina. Los metodos por defecto no hacen nada.
#[allow(unused_variables)]
pub trait PageEngine {
    /// Empieza un documento. Le seguiran `document_data` y `document_end`.
    /// Retira el documento actual antes de empezar otro: se llama con `host` aun en nombre del
    /// documento que se va.
    fn unload_document(&mut self, host: &mut dyn EngineHost) {}
    /// Pone el documento actual en un agente, como el de `page`, y entrega su runtime (ver
    /// `rsm_engine::Page::share`).
    fn share(&mut self, page: PageId) -> Option<rsm_webapi::Agent> {
        None
    }
    /// Se queda con el runtime del agente mientras se atiende algo de esta pagina.
    fn lend_agent(&mut self, agent: &mut Option<rsm_webapi::Agent>, page: PageId) {}
    fn return_agent(&mut self, agent: &mut Option<rsm_webapi::Agent>) {}
    /// Deja el documento a su ventana mientras corre otro de su agente.
    fn lend_peer(&mut self) {}
    /// Lo recupera y dice cuando hay que atender lo que ese codigo le dejo pedido.
    fn return_peer(&mut self, host: &mut dyn EngineHost, now: Instant) -> Option<Instant> {
        None
    }
    fn load_document(&mut self, host: &mut dyn EngineHost, doc: DocumentId, response: &ResponseHead, secure_context: bool);
    /// Recoge la basura del heap de sus scripts.
    fn collect_garbage(&mut self) {}
    /// Bytes en uso de ese heap (ver [`rsm_engine::Page::script_heap_bytes`]).
    fn script_heap_bytes(&mut self) -> usize {
        0
    }
    fn document_data(&mut self, host: &mut dyn EngineHost, data: &[u8]);
    fn document_end(&mut self, host: &mut dyn EngineHost, error: Option<NetErrorCode>);
    fn fetch_response(&mut self, host: &mut dyn EngineHost, id: RequestId, head: &ResponseHead) {}
    fn fetch_data(&mut self, host: &mut dyn EngineHost, id: RequestId, data: &[u8]) {}
    /// Van enviados `sent` bytes del cuerpo de la peticion `id`, pedida con `progress`.
    fn upload_sent(&mut self, host: &mut dyn EngineHost, id: RequestId, sent: u64) {}
    fn fetch_end(&mut self, host: &mut dyn EngineHost, id: RequestId, error: Option<NetErrorCode>) {}
    /// Tiempos de Resource Timing de una respuesta (antes de `fetch_response`) o el fin de su
    /// cuerpo (antes de `fetch_end`).
    fn resource_timing(
        &mut self,
        host: &mut dyn EngineHost,
        id: RequestId,
        timing: Option<&rsm_protocol::ResourceTiming>,
        body: Option<&rsm_protocol::BodyTiming>,
    ) {
    }
    /// El navegador no siguio una redireccion de `id` por la CSP; `blocked`: el origen negado.
    fn fetch_blocked(&mut self, host: &mut dyn EngineHost, id: RequestId, blocked: &str) {}
    /// Novedad de un WebSocket del documento actual.
    fn ws_notice(&mut self, host: &mut dyn EngineHost, socket: u32, notice: rsm_engine::host::WsNotice) {}
    fn resize(&mut self, host: &mut dyn EngineHost, width: u32, height: u32, scale: f32);
    fn set_zoom(&mut self, host: &mut dyn EngineHost, zoom: f32) {}
    /// Pantalla y ventana del navegador (ver `ToRenderer::Screen`).
    fn set_screen(&mut self, host: &mut dyn EngineHost, screen: rsm_webapi::ScreenInfo) {}
    fn set_visible(&mut self, host: &mut dyn EngineHost, visible: bool) {}
    /// Cuando vence el temporizador mas cercano de los scripts.
    fn timer_due(&self) -> Option<Instant> {
        None
    }
    /// La ventana presenta por el proceso de GPU: los lienzos WebGL opacos pueden ir como capa
    /// (ver `ToRenderer::GlLayers`).
    fn set_gl_layers(&mut self, host: &mut dyn EngineHost, on: bool) {}
    fn set_color_scheme(&mut self, host: &mut dyn EngineHost, scheme: ColorScheme) {}
    fn input(&mut self, host: &mut dyn EngineHost, event: &InputEvent) {}
    fn find(&mut self, host: &mut dyn EngineHost, find_id: u32, text: &str, forward: bool, match_case: bool, find_next: bool) {
        host.find_result(find_id, 0, 0, true);
    }
    fn stop_find(&mut self, host: &mut dyn EngineHost, action: StopFindAction) {}
    /// `data` es lo que hay en el portapapeles al pegar.
    fn edit(&mut self, host: &mut dyn EngineHost, command: EditCommand, command_id: u32, data: Option<&Clipboard>) {}
    fn clipboard_reply(&mut self, host: &mut dyn EngineHost, request: u32, outcome: ClipboardOutcome) {}
    fn stop(&mut self, host: &mut dyn EngineHost) {}
    /// Orden `js` del modo de prueba: evalua `code` y escribe el resultado en la consola.
    fn test_eval(&mut self, host: &mut dyn EngineHost, code: &str) {}
    /// Respuesta a `EngineHost::fullscreen` (`id`), o con `id` cero salida que decidio el
    /// navegador.
    fn fullscreen_reply(&mut self, host: &mut dyn EngineHost, id: u32, on: bool) {}
    fn pointer_lock_reply(&mut self, host: &mut dyn EngineHost, id: u32, result: u8) {}
    /// Lo elegido en el selector `request`, por lotes (`None`: se cerro sin elegir).
    fn files_chosen(&mut self, host: &mut dyn EngineHost, request: u32, files: Option<Vec<rsm_protocol::FileInfo>>, more: bool) {}
    /// El trozo de archivo de la lectura `request`.
    fn file_data(&mut self, host: &mut dyn EngineHost, request: u32, data: Option<Vec<u8>>) {}
    fn media_menu(&mut self, host: &mut dyn EngineHost, action: MediaMenuAction) {}
    /// Lo pulsado en los controles de multimedia del sistema.
    fn media_button(&mut self, host: &mut dyn EngineHost, button: rsm_protocol::MediaButton, position_ms: u64) {}
    /// Lo que pasa con la ventana flotante del reproductor `player`.
    fn picture_in_picture(&mut self, host: &mut dyn EngineHost, player: PlayerId, event: rsm_protocol::PipEvent, width: u32, height: u32) {}
    /// El elemento del marco `frame` entra o sale de pantalla completa porque su documento lo
    /// pide.
    fn frame_fullscreen(&mut self, host: &mut dyn EngineHost, frame: u32, on: bool) {}
    fn permission_reply(&mut self, host: &mut dyn EngineHost, id: RequestId, granted: Option<bool>) {}
    fn storage_reply(&mut self, host: &mut dyn EngineHost, id: RequestId, result: &StorageResult) {}
    fn restore_same_document(&mut self, host: &mut dyn EngineHost, url: &str, index: u32, history: rsm_protocol::HistoryView, user: bool, cancelable: bool) {}
    /// El usuario deja el documento desde la interfaz hacia la entrada `key` de su historial.
    fn traversal_leaving(&mut self, host: &mut dyn EngineHost, key: &str) {}
    /// Cuenta ya lo escrito en sus formularios, si algo cambio.
    fn report_forms(&mut self, host: &mut dyn EngineHost) {}
    /// Las entradas del historial cambiaron sin recorrerlas.
    fn history_listed(&mut self, host: &mut dyn EngineHost, history: rsm_protocol::HistoryView) {}
    /// Cache de ida y vuelta: `true` si el documento admite quedarse congelado.
    fn freeze(&mut self, host: &mut dyn EngineHost) -> bool {
        false
    }
    fn thaw(&mut self, host: &mut dyn EngineHost) {}
    /// El `sessionStorage` que guarda el navegador cambio mientras la pagina estaba congelada.
    fn session_storage_changed(&mut self, items: Vec<(String, String)>) {}
    /// Las cookies del navegador pudieron cambiar (ver `jar`). `true` si dejo algo por hacer.
    fn cookies_changed(&mut self, host: &mut dyn EngineHost) -> bool {
        false
    }
    /// Un area de almacenamiento del documento `doc` cambio en el navegador (ver `area`); con `tell`, lo hizo
    /// otro documento y este recibe el evento `storage`.
    fn storage_changed(&mut self, host: &mut dyn EngineHost, doc: rsm_protocol::DocumentId, change: &rsm_protocol::StorageChange, tell: bool) {}
    /// El navegador va a dejar el documento: `beforeunload`, con plazo. Verdadero si sus oyentes
    /// piden confirmar la salida.
    fn before_unload(&mut self, host: &mut dyn EngineHost) -> bool {
        false
    }
    /// Llega antes del `load_document` del documento `ctx.doc` cuando la pagina es un marco.
    fn frame_context(&mut self, host: &mut dyn EngineHost, ctx: FrameContext) {}
    /// El marco `frame` del documento termino de cargar.
    fn frame_loaded(&mut self, host: &mut dyn EngineHost, frame: u32) {}
    /// El marco `frame` del documento se queda como estaba.
    fn frame_kept(&mut self, host: &mut dyn EngineHost, frame: u32) {}
    /// Los marcos de las ventanas ajenas que el documento puede tocar; llega tras su
    /// `load_document` y cada vez que cambian.
    fn frame_tree(&mut self, host: &mut dyn EngineHost, tree: rsm_engine::host::FrameTree) {}
    /// `postMessage` de otra ventana; el origen lo puso el navegador.
    fn frame_message(&mut self, host: &mut dyn EngineHost, source: rsm_protocol::WindowRef, origin: &str, data: &[u8], ports: &[(u64, u64)]) {}
    /// Mensaje de otra ventana para un puerto de esta.
    fn port_message(&mut self, host: &mut dyn EngineHost, port: u64, data: &[u8], ports: &[(u64, u64)]) {}
    /// Lo que el navegador dice de la ventana del documento `doc` (puede no haber llegado aun).
    fn window_state(&mut self, host: &mut dyn EngineHost, doc: DocumentId, state: rsm_protocol::WindowState) {}
    /// Respuestas de IndexedDB para el documento (`ctx` 0) o uno de sus workers.
    fn idb_message(&mut self, host: &mut dyn EngineHost, ctx: u32, data: &[u8]) {}
    /// Respuestas de Cache Storage para el documento (`ctx` 0).
    fn cache_message(&mut self, host: &mut dyn EngineHost, ctx: u32, data: &[u8]) {}
    /// Mensajes de los service workers para el documento (`ctx` 0) o su hilo.
    fn sw_message(&mut self, host: &mut dyn EngineHost, ctx: u32, data: &[u8]) {}
    /// Puertos que trae el mensaje de service worker que viene detras.
    fn sw_ports_arrive(&mut self, host: &mut dyn EngineHost, ctx: u32, ports: &[(u64, u64)]) {}
    /// Arranca el hilo de un `SharedWorker` en el documento (su pagina oculta).
    fn start_shared_worker(&mut self, host: &mut dyn EngineHost, url: &str, name: &str, module: bool, credentials: &str, source: Option<Vec<u8>>) {}
    /// Otro documento se conecta al `SharedWorker` del documento.
    fn shared_worker_connect(&mut self, host: &mut dyn EngineHost, port: u64, peer: u64) {}
    /// Un `SharedWorker` del documento no se conecta, o su script fallo.
    fn shared_worker_error(&mut self, host: &mut dyn EngineHost, id: u32, message: &str) {}
    /// Arranca el hilo de un service worker en el documento (su pagina oculta).
    fn start_service_worker(&mut self, host: &mut dyn EngineHost, url: &str, module: bool, start: &[u8]) {}
    /// Novedad de `BroadcastChannel` o Web Locks para el documento (`ctx` 0) o uno de sus workers.
    fn coord_event(&mut self, host: &mut dyn EngineHost, ctx: u32, ev: rsm_webapi::CoordEvent) {}
    /// Respuesta o novedad de un dispositivo que pidio el documento.
    fn device_event(&mut self, host: &mut dyn EngineHost, ev: rsm_webapi::devices::DeviceEvent) {}
    /// Respuesta a una peticion de claves de acceso del documento.
    fn credentials_event(&mut self, host: &mut dyn EngineHost, ev: rsm_webapi::credentials::CredentialsEvent) {}
    /// Lista de dispositivos pedida, o `devicechange`.
    fn capture_event(&mut self, host: &mut dyn EngineHost, ev: rsm_webapi::capture::CaptureEvent) {}
    /// Cambio lo decidido sobre los permisos que ve el documento.
    fn permission_states(&mut self, host: &mut dyn EngineHost, permissions: u32) {}
    /// Quien contiene a este marco dejo de mostrarlo, o volvio a hacerlo.
    fn set_rendered(&mut self, host: &mut dyn EngineHost, rendered: bool) {}
    /// Donde esta el foco de la pestana respecto al documento `doc`. Puede llegar antes que su
    /// `load_document`.
    fn set_frame_focus(&mut self, host: &mut dyn EngineHost, doc: DocumentId, at: &FocusAt) {}
    /// Llega antes del `load_document` del documento `ctx.doc`.
    fn script_context(&mut self, host: &mut dyn EngineHost, ctx: ScriptContext) {}
    /// Fin y tamanos del cuerpo del documento (antes de `document_end`).
    fn document_timing(&mut self, host: &mut dyn EngineHost, body: &rsm_protocol::BodyTiming) {}
    fn set_environment(&mut self, host: &mut dyn EngineHost, env: Arc<Environment>) {}
    fn media_event(&mut self, host: &mut dyn EngineHost, player: PlayerId, event: MediaEvent) {}
    /// Formatos de medios que el sistema decodifica de verdad.
    fn set_media_formats(&mut self, formats: &[String]) {}
    /// El proceso de GPU ya no esta arrancando: los lienzos WebGL pendientes se presentan.
    fn gpu_ready(&mut self, host: &mut dyn EngineHost) {}
    /// Tras cualquier llamada que no sea `tick` ni `commit`: que salga lo que los scripts
    /// dejaron pedido y se miren sus temporizadores. La hace quien llama, una sola vez para
    /// todas, para que ninguna deje la pagina dormida.
    fn settle(&mut self, host: &mut dyn EngineHost) {}
    /// Temporizadores y animaciones. Devuelve cuando quiere el siguiente `tick`.
    fn tick(&mut self, host: &mut dyn EngineHost, now: Instant) -> Option<Instant> {
        None
    }
    /// Lo que cambio desde la ultima llamada, para el compositor. `None` si aun no hay nada que
    /// mostrar.
    fn commit(&mut self, host: &mut dyn EngineHost) -> Option<Commit>;
    /// El compositor desplazo el documento: posicion en pixeles fisicos y ultima orden atendida.
    fn scrolled(&mut self, host: &mut dyn EngineHost, to: (f32, f32), serial: u32) {
        let _ = (host, to, serial);
    }
    /// La rueda ya la atendio el compositor: solo falta que la vean los scripts.
    fn wheel_seen(&mut self, host: &mut dyn EngineHost, event: &InputEvent) {
        let _ = (host, event);
    }
    /// Rellena el formulario del campo `field` con lo que eligio el usuario en el navegador.
    fn autofill(&mut self, host: &mut dyn EngineHost, field: u32, values: &[(rsm_protocol::autofill::FieldRole, String)]) {
        let _ = (host, field, values);
    }
    /// Memoria propia aproximada en bytes (diagnostico).
    fn memory_bytes(&self) -> usize {
        0
    }
}
