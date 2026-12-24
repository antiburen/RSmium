//! `Host` de mentira para las pruebas y utilidades comunes.
#![allow(dead_code)]

pub mod coord_hub;

use rsm_dom::{Document, NodeId};
use rsm_webapi::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Estado observable del `Host` de pruebas.
#[derive(Default)]
pub struct Shared {
    pub now: Cell<f64>,
    /// El integrador ofrece lienzos (en blanco: no dibujan).
    pub canvas: Cell<bool>,
    /// El integrador ofrece service workers.
    pub service_workers: Cell<bool>,
    /// `getComputedStyle` da los estilos de la cascada (hoja del agente, `<style>` y atributos),
    /// sin layout: el motor y las hojas con las que se hizo.
    pub styles: Cell<bool>,
    pub style_engine: RefCell<Option<(String, rsm_css::StyleEngine)>>,
    /// El cupo de envios de `MediaSource` de esta ventana (con el reloj de la prueba) y lo que
    /// mando a su reproductor.
    pub media_budget: Arc<Mutex<Option<SendBudget>>>,
    pub mse: RefCell<Vec<MseRequest>>,
    /// Cuanto avanza el reloj en cada lectura (0: solo lo mueve el test).
    pub step: Cell<f64>,
    pub console: RefCell<Vec<(ConsoleLevel, String)>>,
    pub navigations: RefCell<Vec<NavigationRequest>>,
    /// URL que se ha pedido cargar en otra ventana por su referencia.
    pub window_navigations: RefCell<Vec<String>>,
    pub history: RefCell<Vec<(String, bool)>>,
    /// Navigation API: los cambios de entrada con sus datos, lo que se pidio al historial y lo que
    /// el navegador dice de el al cargar.
    pub history_updates: RefCell<Vec<HistoryUpdate>>,
    pub history_commands: RefCell<Vec<HistoryCommand>>,
    pub history_list: RefCell<Option<HistoryList>>,
    pub fetches: RefCell<Vec<(RequestId, FetchRequest)>>,
    pub aborted: RefCell<Vec<RequestId>>,
    pub local: RefCell<BTreeMap<String, String>>,
    pub session: RefCell<BTreeMap<String, String>>,
    pub cookies: RefCell<Vec<String>>,
    pub alerts: RefCell<Vec<String>>,
    pub focus: RefCell<Option<NodeId>>,
    pub mutations: Cell<u32>,
    pub frames_requested: Cell<u32>,
    pub rects: RefCell<Vec<(String, Rect)>>,
    pub media: RefCell<Vec<String>>,
    pub titles: RefCell<Vec<String>>,
    /// WebSocket: lo que pidieron las paginas, como texto (`open:url|p1,p2`, `send:id:texto`...).
    pub ws: RefCell<Vec<String>>,
    /// Web Audio: con `audio_sink`, salida nula que solo cuenta; lo que se pidio (`open:48000:2`,
    /// `pause:1:true`, `close:1`) y las muestras recibidas.
    pub audio_sink: Cell<bool>,
    /// Web Audio calculado en el hilo de audio (con su propio reloj, no el de la prueba).
    pub audio_threaded: Cell<bool>,
    pub audio: RefCell<Vec<String>>,
    pub audio_samples: Cell<usize>,
    pub audio_peak: Cell<f32>,
    /// Reloj del "dispositivo" de la salida nula (segundos sonados), si lo tiene.
    pub audio_clock: Cell<Option<f64>>,
    pub next_id: Cell<u64>,
    pub seed: Cell<u64>,
    pub threads: Arc<TestThreads>,
    /// Contextos WebGL con un ejecutor WARP en el propio proceso.
    pub webgl: Cell<bool>,
    /// WebGL 2 activado.
    pub webgl2: Cell<bool>,
    /// Contextos WebGL que se han pedido al `Host`.
    pub gl_backends: Cell<u32>,
    /// El "proceso de GPU" deja de contestar: los contextos se pierden en su siguiente mensaje.
    pub gl_dead: Cell<bool>,
    /// Ultimo estado de cada animacion de `Element.animate()` que se paso al `Host`.
    pub animations: RefCell<BTreeMap<u64, Option<ScriptAnimation>>>,
    /// Corrientes de IndexedDB enviadas: (contexto, bytes).
    pub idb: RefCell<Vec<(u32, Vec<u8>)>>,
    /// Corrientes de Cache Storage enviadas: (contexto, bytes).
    pub cache: RefCell<Vec<(u32, Vec<u8>)>>,
    /// Ordenes de `BroadcastChannel` y Web Locks: (contexto, orden).
    pub coord: RefCell<Vec<(u32, CoordOp)>>,
    /// Claves de acceso: si se ofrecen, y lo que pidieron las paginas.
    pub passkeys: std::cell::Cell<bool>,
    /// El integrador captura (`navigator.mediaDevices`), lo que pidio y lo que dice la politica
    /// de permisos de camara y microfono (`None`: no la sabe).
    pub capture: std::cell::Cell<bool>,
    pub capture_streams: std::cell::Cell<bool>,
    pub capture_ops: RefCell<Vec<rsm_webapi::capture::CaptureOp>>,
    pub capture_allowed: std::cell::Cell<Option<bool>>,
    pub credentials: RefCell<Vec<rsm_webapi::credentials::CredentialsOp>>,
    /// El integrador da acceso a los dispositivos; lo pedido queda aqui.
    pub devices: std::cell::Cell<bool>,
    /// La politica de permisos quita los mandos.
    pub gamepads_blocked: std::cell::Cell<bool>,
    /// La politica de permisos quita los sensores.
    pub sensors_blocked: std::cell::Cell<bool>,
    pub device_ops: RefCell<Vec<rsm_webapi::devices::DeviceOp>>,
    /// Error de todos los elementos multimedia (`MediaError`): codigo y mensaje.
    pub media_error: RefCell<Option<(u8, String)>>,
    /// Los `srcObject` que se han puesto: elemento y numero del handle.
    pub media_objects: RefCell<Vec<(NodeId, u64)>>,
    /// `canPlayType` contesta "probably" a todo (para crear `SourceBuffer`).
    pub can_play: Cell<bool>,
    /// Pantalla y ventana del navegador que da el `Host`, y su viewport.
    pub screen: Cell<Option<ScreenInfo>>,
    pub viewport: Cell<Option<Viewport>>,
    /// Respuesta de `has_storage_access` (sin fijar, la del `Host` por defecto: si).
    pub storage_access: Cell<Option<bool>>,
    /// Permisos pedidos al navegador (`request_permission`): que y con que numero.
    pub permissions: RefCell<Vec<(Permission, u32)>>,
    /// Respuesta inmediata a `request_permission`; `None`, la respuesta llega despues.
    pub permission_answer: Cell<Option<bool>>,
    /// Lo que el usuario ya habia decidido (`permission_state`).
    pub permission_saved: Cell<Option<bool>>,
    /// Portapapeles de mentira: lo que hay en el y lo que se pidio escribir (peticion, contenido).
    pub clipboard: RefCell<ClipboardData>,
    pub clipboard_writes: RefCell<Vec<(u32, ClipboardData)>>,
    /// Peticiones de `navigator.clipboard` por contestar (ver [`answer_clipboard`]).
    pub clipboard_replies: RefCell<Vec<(u32, ClipboardOutcome)>>,
    /// Lo que contesta el "navegador" en vez de hacer lo pedido.
    pub clipboard_refusal: RefCell<Option<ClipboardOutcome>>,
    /// La politica de permisos no concede el portapapeles.
    pub clipboard_forbidden: Cell<bool>,
    /// El documento no tiene el foco.
    pub unfocused: Cell<bool>,
}

/// Contesta las peticiones del portapapeles hasta que no quede ninguna.
pub fn answer_clipboard(w: &mut Window, sh: &Shared) {
    for _ in 0..100 {
        w.run_tasks(100);
        let replies = std::mem::take(&mut *sh.clipboard_replies.borrow_mut());
        if replies.is_empty() {
            return;
        }
        for (id, outcome) in replies {
            w.clipboard_reply(id, outcome);
        }
    }
}

pub struct TestHost(pub Rc<Shared>);

/// Un lienzo que no dibuja: basta para que la ventana ofrezca `ImageData` e `ImageBitmap`.
struct BlankCanvas;
impl CanvasBackend for BlankCanvas {
    fn resize(&mut self, _: u32, _: u32) -> bool {
        true
    }
    fn draw(&mut self, _: &DrawState, _: DrawOp<'_>) {}
    fn read(&self, _: i32, _: i32, w: u32, h: u32) -> Vec<u8> {
        vec![0; w as usize * h as usize * 4]
    }
    fn write(&mut self, _: i32, _: i32, _: u32, _: u32, _: &[u8]) {}
    fn snapshot(&self) -> Option<Bitmap> {
        None
    }
    fn measure_text(&mut self, _: &str, _: &FontSpec) -> TextMeasure {
        TextMeasure::default()
    }
    fn encode(&self, _: &[u8], _: u32, _: u32, _: &str, _: Option<f64>) -> Option<(String, Vec<u8>)> {
        None
    }
    fn hit(&mut self, _: &CanvasPath, _: bool, _: Option<(&StrokeStyle, &Matrix)>, _: f32, _: f32) -> bool {
        false
    }
}

/// Resumen no criptografico para probar CSP con hashes.
pub fn fake_digest(data: &[u8]) -> Vec<u8> {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut out = Vec::with_capacity(32);
    for round in 0..4u64 {
        for &b in data {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= round;
        out.extend_from_slice(&h.to_le_bytes());
    }
    out
}

/// WebGL sobre WARP en el propio proceso de pruebas.
pub struct WarpGl(Option<rsm_webgl_gpu::Executor>);

impl WebGlBackend for WarpGl {
    fn submit(&mut self, cmds: &[u8]) -> bool {
        self.0.as_mut().is_some_and(|e| e.submit(cmds).is_ok())
    }
    fn read_pixels(&mut self, x: i32, y: i32, w: u32, h: u32) -> Option<GlPixels> {
        let r = self.0.as_mut()?.read_pixels(x, y, w, h)?;
        Some(GlPixels { width: r.width, height: r.height, format: gl_format(r.storage), data: r.data })
    }
    fn frame(&mut self) -> Option<GlPixels> {
        let r = self.0.as_mut()?.frame()?;
        Some(GlPixels { width: r.width, height: r.height, format: gl_format(r.storage), data: r.data })
    }
    fn reset(&mut self) -> bool {
        self.0 = rsm_webgl_gpu::Executor::new(rsm_sys::gpu::gl::Driver::Warp).ok();
        self.0.is_some()
    }
}

fn gl_format(s: rsm_webgl::gl::formats::Storage) -> GlPixelFormat {
    match s {
        rsm_webgl::gl::formats::Storage::Rgba32F => GlPixelFormat::Rgba32F,
        rsm_webgl::gl::formats::Storage::Rgba16F => GlPixelFormat::Rgba16F,
        _ => GlPixelFormat::Rgba8,
    }
}

impl Host for TestHost {
    fn screen_info(&mut self) -> Option<ScreenInfo> {
        self.0.screen.get()
    }
    fn viewport(&mut self) -> Viewport {
        self.0.viewport.get().unwrap_or_default()
    }
    fn media_action(&mut self, _doc: &Document, node: NodeId, action: MediaAction) -> bool {
        if let MediaAction::Object(Some(id)) = action {
            self.0.media_objects.borrow_mut().push((node, id));
        }
        true
    }
    fn media_state(&mut self, _doc: &Document, _node: NodeId) -> Option<MediaState> {
        let error = self.0.media_error.borrow().clone()?;
        Some(MediaState { error: Some(error), ..Default::default() })
    }
    fn can_play_type(&mut self, _mime: &str) -> &'static str {
        if self.0.can_play.get() { "probably" } else { "" }
    }
    fn webgl2_enabled(&mut self) -> bool {
        self.0.webgl2.get()
    }
    fn canvas_backend(&mut self) -> Option<Box<dyn CanvasBackend>> {
        self.0.canvas.get().then(|| Box::new(BlankCanvas) as _)
    }
    fn webgl_backend(&mut self) -> Option<Box<dyn WebGlBackend>> {
        self.0.gl_backends.set(self.0.gl_backends.get() + 1);
        if !self.0.webgl.get() {
            return None;
        }
        // Por mensajes, como con el proceso de GPU, con su servidor en el propio proceso.
        let mut server = rsm_webgl_gpu::Server::new(rsm_sys::gpu::gl::Driver::Warp);
        let s = self.0.clone();
        Some(Box::new(RemoteGl::new(Box::new(move |m| (!s.gl_dead.get()).then(|| server.handle(m))))))
    }
    fn media_budget(&mut self) -> (Arc<Mutex<Option<SendBudget>>>, f64) {
        (self.0.media_budget.clone(), self.0.now.get())
    }
    fn media_source(&mut self, _doc: &Document, _node: NodeId, request: MseRequest) {
        self.0.mse.borrow_mut().push(request);
    }
    fn now(&mut self) -> f64 {
        let t = self.0.now.get();
        self.0.now.set(t + self.0.step.get());
        t
    }
    fn audio_thread(&mut self) -> Option<fn()> {
        self.0.audio_threaded.get().then_some(|| {})
    }
    fn audio_open(&mut self, sample_rate: f32, channels: u32) -> Option<u32> {
        self.0.audio.borrow_mut().push(format!("open:{sample_rate}:{channels}"));
        self.0.audio_sink.get().then_some(1)
    }
    fn audio_write(&mut self, id: u32, samples: &[f32]) -> usize {
        assert_eq!(id, 1);
        self.0.audio_samples.set(self.0.audio_samples.get() + samples.len());
        let peak = samples.iter().fold(self.0.audio_peak.get(), |m, x| m.max(x.abs()));
        self.0.audio_peak.set(peak);
        samples.len() / 2
    }
    fn audio_position(&mut self, _id: u32) -> Option<f64> {
        self.0.audio_clock.get()
    }
    fn audio_pause(&mut self, id: u32, paused: bool) {
        self.0.audio.borrow_mut().push(format!("pause:{id}:{paused}"));
    }
    fn audio_close(&mut self, id: u32) {
        self.0.audio.borrow_mut().push(format!("close:{id}"));
    }
    fn console(&mut self, level: ConsoleLevel, message: &str, _source: &str, _line: u32) {
        self.0.console.borrow_mut().push((level, message.to_string()));
    }
    fn alert(&mut self, message: &str) {
        self.0.alerts.borrow_mut().push(message.to_string());
    }
    fn script_animation(&mut self, _doc: &Document, _node: NodeId, id: u64, animation: Option<&ScriptAnimation>) {
        self.0.animations.borrow_mut().insert(id, animation.cloned());
    }
    fn confirm(&mut self, _message: &str) -> bool {
        true
    }
    fn prompt(&mut self, _message: &str, default: &str) -> Option<String> {
        Some(format!("{default}!"))
    }
    fn client_rects(&mut self, doc: &Document, node: NodeId) -> Vec<Rect> {
        let id = doc.attr(node, "id").unwrap_or("").to_string();
        self.0.rects.borrow().iter().filter(|r| r.0 == id).map(|r| r.1).collect()
    }
    fn box_sizes(&mut self, doc: &Document, node: NodeId) -> Option<BoxSizes> {
        let r = self.client_rects(doc, node).first().copied()?;
        Some(BoxSizes { content: r, border_box: (r.width, r.height), content_box: (r.width, r.height), device_pixel_content_box: (r.width, r.height) })
    }
    fn intersection(
        &mut self,
        doc: &Document,
        target: NodeId,
        _root: Option<NodeId>,
        margin: rsm_webapi::RootMargin,
        _scroll: rsm_webapi::RootMargin,
    ) -> Option<Intersection> {
        let b = self.client_rects(doc, target).first().copied()?;
        let margin = margin.resolve(1280.0, 720.0);
        let root = Rect { x: -margin[3], y: -margin[0], width: 1280.0 + margin[1] + margin[3], height: 720.0 + margin[0] + margin[2] };
        let x0 = b.x.max(root.x);
        let y0 = b.y.max(root.y);
        let x1 = (b.x + b.width).min(root.x + root.width);
        let y1 = (b.y + b.height).min(root.y + root.height);
        let hit = x1 >= x0 && y1 >= y0;
        let inter = if hit { Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 } } else { Rect::default() };
        Some(Intersection { bounding: b, root_bounds: root, intersection: inter, is_intersecting: hit })
    }
    fn media_matches(&mut self, query: &str) -> bool {
        self.0.media.borrow().iter().any(|m| m == query)
    }
    fn computed_style(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>) -> Option<Rc<rsm_css::ComputedStyle>> {
        if !self.0.styles.get() || pseudo.is_some() {
            return None;
        }
        let elements = doc.descendants(doc.root()).filter(|&n| doc.element(n).is_some_and(|e| &*e.name.as_str() == "style"));
        let sheets: String = elements.map(|n| doc.text_content(n) + "\n").collect();
        let mut kept = self.0.style_engine.borrow_mut();
        if kept.as_ref().is_none_or(|k| k.0 != sheets) {
            let mut engine = rsm_css::StyleEngine::new(rsm_css::Device::default());
            engine.add_sheet(Rc::new(rsm_css::StyleSheet::parse(&sheets, Default::default())), rsm_css::Origin::Author);
            *kept = Some((sheets, engine));
        }
        kept.as_mut()?.1.computed_style(doc, &rsm_css::NoState, node, None)
    }
    fn fetch(&mut self, request: FetchRequest) -> Option<RequestId> {
        let id = self.0.next_id.get() + 1;
        self.0.next_id.set(id);
        self.0.fetches.borrow_mut().push((id, request));
        Some(id)
    }
    fn abort_fetch(&mut self, id: RequestId) {
        self.0.aborted.borrow_mut().push(id);
    }
    fn ws_open(&mut self, request: WsOpen) -> Option<WsId> {
        let id = self.0.next_id.get() + 1;
        self.0.next_id.set(id);
        self.0.ws.borrow_mut().push(format!("open:{id}:{}|{}", request.url, request.protocols.join(",")));
        Some(id)
    }
    fn ws_send(&mut self, id: WsId, data: WsData) {
        let d = match data {
            WsData::Text(s) => format!("text:{s}"),
            WsData::Binary(b) => format!("bin:{b:?}"),
        };
        self.0.ws.borrow_mut().push(format!("send:{id}:{d}"));
    }
    fn ws_close(&mut self, id: WsId, code: Option<u16>, reason: &str) {
        self.0.ws.borrow_mut().push(format!("close:{id}:{code:?}:{reason}"));
    }
    fn ws_abort(&mut self, id: WsId) {
        self.0.ws.borrow_mut().push(format!("abort:{id}"));
    }
    fn navigate(&mut self, request: NavigationRequest) {
        self.0.navigations.borrow_mut().push(request);
    }
    fn navigate_window(&mut self, _target: rsm_webapi::WindowRef, url: &str, _replace: bool, _user_gesture: bool) {
        self.0.window_navigations.borrow_mut().push(url.to_string());
    }
    /// Las ventanas abiertas se apuntan como las navegaciones.
    fn window_op(&mut self, op: WindowOp) {
        if let WindowOp::Open { url, name, user_gesture, .. } = op {
            self.0.navigations.borrow_mut().push(NavigationRequest {
                files: Vec::new(),
                url,
                method: "GET".into(),
                body: None,
                content_type: None,
                target: name,
                user_gesture,
                replace: false,
                form: false,
                source: None,
            });
        }
    }
    fn history_update(&mut self, update: HistoryUpdate) {
        self.0.history.borrow_mut().push((update.url.clone(), update.replace));
        self.0.history_updates.borrow_mut().push(update);
    }
    fn history_command(&mut self, command: HistoryCommand) {
        self.0.history_commands.borrow_mut().push(command);
    }
    fn history_list(&mut self) -> HistoryList {
        self.0.history_list.borrow().clone().unwrap_or(HistoryList { length: 1, ..Default::default() })
    }
    fn storage_get(&mut self, kind: StorageKind, key: &str) -> Result<Option<String>, StorageError> {
        Ok(self.store(kind).borrow().get(key).cloned())
    }
    fn storage_set(&mut self, kind: StorageKind, key: &str, value: &str) -> Result<(), StorageError> {
        let s = self.store(kind);
        let used: usize = s.borrow().iter().map(|(k, v)| k.len() + v.len()).sum();
        if used + key.len() + value.len() > 5000 {
            return Err(StorageError::Quota);
        }
        s.borrow_mut().insert(key.into(), value.into());
        Ok(())
    }
    fn storage_remove(&mut self, kind: StorageKind, key: &str) -> Result<(), StorageError> {
        self.store(kind).borrow_mut().remove(key);
        Ok(())
    }
    fn storage_clear(&mut self, kind: StorageKind) -> Result<(), StorageError> {
        self.store(kind).borrow_mut().clear();
        Ok(())
    }
    fn storage_keys(&mut self, kind: StorageKind) -> Result<Vec<String>, StorageError> {
        Ok(self.store(kind).borrow().keys().cloned().collect())
    }
    fn has_storage_access(&mut self) -> bool {
        self.0.storage_access.get().unwrap_or(true)
    }
    fn cookie_get(&mut self) -> String {
        self.0.cookies.borrow().iter().map(|c| c.split(';').next().unwrap_or("").trim().to_string()).collect::<Vec<_>>().join("; ")
    }
    fn permission_state(&mut self, _what: Permission) -> Option<bool> {
        self.0.permission_saved.get()
    }
    fn request_permission(&mut self, what: Permission, id: u32) -> Option<bool> {
        self.0.permissions.borrow_mut().push((what, id));
        self.0.permission_answer.get()
    }
    fn cookie_set(&mut self, cookie: &str) {
        let name = cookie.split('=').next().unwrap_or("").trim().to_string();
        let mut c = self.0.cookies.borrow_mut();
        c.retain(|x| x.split('=').next().unwrap_or("").trim() != name);
        c.push(cookie.to_string());
    }
    fn has_focus(&mut self) -> bool {
        !self.0.unfocused.get()
    }
    fn clipboard_allowed(&mut self, _write: bool) -> bool {
        !self.0.clipboard_forbidden.get()
    }
    fn clipboard_write(&mut self, request: u32, data: ClipboardData) -> bool {
        if data.png.as_ref().is_some_and(|p| !p.starts_with(b"\x89PNG")) {
            return false;
        }
        self.0.clipboard_writes.borrow_mut().push((request, data.clone()));
        let refusal = self.0.clipboard_refusal.borrow().clone();
        if refusal.is_none() {
            *self.0.clipboard.borrow_mut() = data;
        }
        if request != 0 {
            self.0.clipboard_replies.borrow_mut().push((request, refusal.unwrap_or_else(|| ClipboardOutcome::Ok(ClipboardData::default()))));
        }
        true
    }
    fn clipboard_read(&mut self, request: u32, image: bool) -> bool {
        let mut data = self.0.clipboard.borrow().clone();
        if !image {
            data.png = None;
        }
        let refusal = self.0.clipboard_refusal.borrow().clone();
        self.0.clipboard_replies.borrow_mut().push((request, refusal.unwrap_or(ClipboardOutcome::Ok(data))));
        true
    }
    fn focus_changed(&mut self, _doc: &Document, node: Option<NodeId>) {
        *self.0.focus.borrow_mut() = node;
    }
    fn random_bytes(&mut self, out: &mut [u8]) {
        let mut x = self.0.seed.get() | 1;
        for b in out.iter_mut() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
        self.0.seed.set(x);
    }
    fn digest(&mut self, _algorithm: DigestAlgorithm, data: &[u8]) -> Option<Vec<u8>> {
        Some(fake_digest(data))
    }
    fn node_inserted(&mut self, _doc: &Document, _node: NodeId) {
        self.0.mutations.set(self.0.mutations.get() + 1);
    }
    fn request_animation_frame(&mut self) {
        self.0.frames_requested.set(self.0.frames_requested.get() + 1);
    }
    fn title_changed(&mut self, title: &str) {
        self.0.titles.borrow_mut().push(title.to_string());
    }
    fn service_workers(&mut self) -> bool {
        self.0.service_workers.get()
    }
    fn thread_services(&mut self) -> Option<Arc<dyn ThreadServices>> {
        Some(self.0.threads.clone())
    }
    fn idb_send(&mut self, ctx: u32, data: Vec<u8>) {
        self.0.idb.borrow_mut().push((ctx, data));
    }
    fn cache_send(&mut self, ctx: u32, data: Vec<u8>) {
        self.0.cache.borrow_mut().push((ctx, data));
    }
    fn passkeys(&mut self) -> bool {
        self.0.passkeys.get()
    }
    fn capture(&mut self) -> bool {
        self.0.capture.get()
    }
    fn capture_streams(&mut self) -> bool {
        self.0.capture_streams.get()
    }
    fn capture_send(&mut self, op: rsm_webapi::capture::CaptureOp) {
        self.0.capture_ops.borrow_mut().push(op);
    }
    fn permission_allowed(&mut self, what: Permission) -> Option<bool> {
        matches!(what, Permission::Camera | Permission::Microphone).then(|| self.0.capture_allowed.get()).flatten()
    }
    fn credentials_send(&mut self, op: rsm_webapi::credentials::CredentialsOp) {
        self.0.credentials.borrow_mut().push(op);
    }
    fn device_allowed(&mut self, what: rsm_webapi::devices::Policy) -> bool {
        match what {
            rsm_webapi::devices::Policy::Gamepad => !self.0.gamepads_blocked.get(),
            _ => !self.0.sensors_blocked.get(),
        }
    }
    fn devices(&mut self) -> bool {
        self.0.devices.get()
    }
    fn device_send(&mut self, op: rsm_webapi::devices::DeviceOp) {
        self.0.device_ops.borrow_mut().push(op);
    }
    fn coord_send(&mut self, ctx: u32, op: CoordOp) {
        self.0.coord.borrow_mut().push((ctx, op));
    }
}

/// Servicios de hilo de pruebas: aleatoriedad no criptografica y un contador de avisos.
pub struct TestThreads {
    /// Los workers tienen lienzos (en blanco: no dibujan).
    pub canvas: std::sync::atomic::AtomicBool,
    pub seed: AtomicU64,
    pub wakes: AtomicU64,
}
impl Default for TestThreads {
    fn default() -> Self {
        TestThreads { canvas: Default::default(), seed: AtomicU64::new(0x2545F4914F6CDD1D), wakes: AtomicU64::new(0) }
    }
}
impl ThreadServices for TestThreads {
    fn random_bytes(&self, out: &mut [u8]) {
        for b in out.iter_mut() {
            let mut x = self.seed.load(Ordering::Relaxed);
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.seed.store(x, Ordering::Relaxed);
            *b = x as u8;
        }
    }
    fn digest(&self, _algorithm: DigestAlgorithm, data: &[u8]) -> Option<Vec<u8>> {
        Some(fake_digest(data))
    }
    fn wake(&self) {
        self.wakes.fetch_add(1, Ordering::Relaxed);
    }
    fn canvas_backend(&self) -> Option<Box<dyn CanvasBackend>> {
        self.canvas.load(Ordering::Relaxed).then(|| Box::new(BlankCanvas) as _)
    }
}

impl TestHost {
    fn store(&self, kind: StorageKind) -> &RefCell<BTreeMap<String, String>> {
        match kind {
            StorageKind::Local => &self.0.local,
            StorageKind::Session => &self.0.session,
        }
    }
}

/// Ventana con un documento HTML vacio (`<html><head></head><body></body></html>`).
pub fn window() -> (Window, Rc<Shared>) {
    window_with(
        "<!DOCTYPE html><html><head><title>prueba</title></head><body></body></html>",
        WindowOptions { url: "https://example.test/dir/page.html".into(), ..Default::default() },
    )
}

/// Ventana con el documento analizado a partir de `html` (los scripts del
/// marcado se ejecutan como lo haria el motor).
pub fn window_with(html: &str, opts: WindowOptions) -> (Window, Rc<Shared>) {
    window_with_shared(html, opts, Rc::new(Shared { seed: Cell::new(0x9e3779b97f4a7c15), ..Default::default() }))
}

/// Como [`window_with`], con el estado del `Host` ya preparado.
pub fn window_with_shared(html: &str, mut opts: WindowOptions, shared: Rc<Shared>) -> (Window, Rc<Shared>) {
    // Un marco de las pruebas es de otro origen sin `allow`: la politica no le da el portapapeles.
    if opts.frame_depth > 0 {
        shared.clipboard_forbidden.set(true);
    }
    // Como en el renderer: el presupuesto de cada tarea cuenta CPU del hilo (regla 9), no lo que
    // la prueba pasa sin turno con el equipo cargado.
    opts.budget_clock.get_or_insert(|| rsm_sys::process::current_thread_cpu_time().ok());
    let mut parser = rsm_html::Parser::new(rsm_html::ParserOptions::default());
    parser.feed_str(html);
    parser.finish();
    let mut w = Window::with_parser(Box::new(TestHost(shared.clone())), opts, parser).expect("ventana");
    loop {
        let ev = w.parser().expect("parser").run();
        match ev {
            rsm_html::ParseEvent::Script(n) => {
                let out = w.parser_script(n);
                if out == ScriptOutcome::Blocking {
                    // Sin red en estas pruebas: se da por fallido.
                    w.fail_pending_fetches();
                    w.run_blocking_script();
                }
                w.parser().expect("parser").script_finished();
            }
            rsm_html::ParseEvent::Done => break,
            _ => {}
        }
    }
    w.finish_parsing();
    (w, shared)
}

/// Ejecuta JS y falla la prueba si lanza.
pub fn js(w: &mut Window, src: &str) -> String {
    match w.eval(src, "prueba.js") {
        Ok(s) => s,
        Err(e) => panic!("error JS: {e}\n--- codigo ---\n{src}"),
    }
}

/// Prelude de aserciones para las pruebas en JS.
pub const ASSERT: &str = r#"
function assert(c, m) { if (!c) throw new Error('assert: ' + (m || '')); }
function eq(a, b, m) { if (a !== b && !(a !== a && b !== b)) throw new Error('eq: ' + (m || '') + ' got ' + String(a) + ' want ' + String(b)); }
function throws(f, name, m) { try { f(); } catch (e) { if (name && e.name !== name) throw new Error('throws: ' + (m || '') + ' got ' + e.name + ' want ' + name); return; } throw new Error('throws: ' + (m || '') + ' no lanzo'); }
"#;

/// Ejecuta un bloque de pruebas en JS con el prelude de aserciones.
pub fn check(w: &mut Window, src: &str) {
    let code = format!("{ASSERT}\n(function(){{\n{src}\n}})(); 'ok'");
    let r = js(w, &code);
    assert_eq!(r, "ok");
}

/// Mensajes de consola de nivel error.
pub fn errors(s: &Shared) -> Vec<String> {
    s.console.borrow().iter().filter(|c| c.0 == ConsoleLevel::Error).map(|c| c.1.clone()).collect()
}
