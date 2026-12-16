//! Proceso renderer (en sandbox): un proceso por sitio, varias paginas por proceso.
//!
//! Hilos: el lector decodifica los mensajes del navegador (las respuestas de fuentes van
//! directas a [`fonts::FontReplies`]); el principal ejecuta los motores y pinta. Cada pagina
//! rasteriza su display list en un buffer local solo en las zonas danadas y copia esas zonas
//! a uno de los dos buferes de la superficie compartida que no tenga el navegador.

pub mod engine;
pub mod fonts;
pub mod page;
pub mod provisional;

use engine::{EngineFactory, EngineHost, EngineInit, Environment, FetchRequest, NavigationRequest, PageEngine, ScriptContext};
use rsm_gfx::IRect;
use rsm_protocol::{
    Bytes, ColorScheme, ConsoleLevel, ContextMenuInfo, Cursor, DialogKind, DocumentId, LoadState, PROTOCOL_VERSION, PageId,
    PermissionKind, Rect, RequestId, StorageOp, SurfaceLayout, ToBrowser, ToRenderer, limits,
};
use rsm_sys::ipc::{Channel, Limits, SharedAccess, SharedHandle, SharedMemory};
use rsm_sys::sandbox;
use rsm_text::FontDb;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Motor que usa el ejecutable: `rsm-engine`, a traves de su adaptador.
pub const ENGINE: EngineFactory = page::create;

/// Intervalo minimo entre fotogramas de una pagina.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// Fotogramas entre dos resumenes de tiempos de pintado.
const FRAMES_PER_REPORT: u32 = 60;
/// Zonas danadas a partir de las cuales se unen en una.
const MAX_DAMAGE: usize = 16;
/// Presupuesto de fuentes cargadas en el renderer.
const FONT_BUDGET: usize = 48 << 20;
/// Espera maxima del mensaje `Init`.
const INIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Limites del canal del lado del renderer.
pub fn channel_limits() -> Limits {
    Limits { max_message: limits::MAX_TO_RENDERER.max(limits::MAX_TO_BROWSER) + 1024, max_queued_bytes: 64 << 20, write_timeout: Some(Duration::from_secs(20)), read_timeout: None }
}

/// Punto de entrada del proceso hijo. Comprueba el aislamiento antes de leer nada.
pub fn child_main(factory: EngineFactory) -> ! {
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = match sandbox::child_channel(channel_limits()) {
        Ok(c) => Arc::new(c),
        Err(_) => std::process::exit(3),
    };
    let code = run(chan, factory);
    std::process::exit(code)
}

fn run(chan: Arc<Channel>, factory: EngineFactory) -> i32 {
    if chan.send(&ToBrowser::Hello { version: PROTOCOL_VERSION }.encode()).is_err() {
        return 4;
    }
    let replies = Arc::new(fonts::FontReplies::default());
    let (tx, rx) = mpsc::channel::<Wake>();
    // Aviso de los hilos del motor: como mucho uno en cola.
    let woken = Arc::new(AtomicBool::new(false));
    let waker: Arc<dyn Fn() + Send + Sync> = {
        let (tx, woken) = (tx.clone(), woken.clone());
        Arc::new(move || {
            if !woken.swap(true, Ordering::AcqRel) {
                let _ = tx.send(Wake::Engine);
            }
        })
    };
    let rchan = chan.clone();
    let rrep = replies.clone();
    let reader = std::thread::Builder::new().name("rsm-renderer-ipc".into()).spawn(move || {
        while let Ok(b) = rchan.recv() {
            match ToRenderer::decode(&b) {
                Ok(ToRenderer::FontData { file, shared }) => rrep.deliver(file, shared),
                Ok(m) => {
                    if tx.send(Wake::Message(m)).is_err() {
                        break;
                    }
                }
                // El navegador nunca envia mensajes invalidos: el canal no es fiable.
                Err(_) => break,
            }
        }
        let _ = tx.send(Wake::Message(ToRenderer::Shutdown {}));
    });
    if reader.is_err() {
        return 5;
    }
    let (index, files, scheme) = match rx.recv_timeout(INIT_TIMEOUT) {
        Ok(Wake::Message(ToRenderer::Init { version, font_index, font_files, scheme, .. })) if version == PROTOCOL_VERSION => (font_index, font_files, scheme),
        _ => return 6,
    };
    let faces = rsm_text::db::decode_index(&index.0).unwrap_or_default();
    let source = Arc::new(fonts::IpcFontSource::new(files, chan.clone(), replies));
    let fonts = Arc::new(FontDb::new(faces, source, FONT_BUDGET));
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 4);
    let raster = rsm_gfx::Renderer::new(rsm_gfx::RenderOptions { threads, ..Default::default() }, 4 << 20, 1 << 20);
    let mut p = Process { chan, fonts, raster, pages: HashMap::new(), factory, scheme, waker, environment: Arc::default() };
    loop {
        let timeout = p.next_deadline().map_or(Duration::from_secs(5), |d| d.saturating_duration_since(Instant::now()));
        match rx.recv_timeout(timeout) {
            Ok(m) => {
                if !p.wake(m, &woken) {
                    break;
                }
                // Procesa lo que ya este en cola antes de pintar.
                let mut n = 0;
                while let Ok(m) = rx.try_recv() {
                    if !p.wake(m, &woken) {
                        return 0;
                    }
                    n += 1;
                    if n > 256 {
                        break;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        p.tick_and_paint();
    }
    0
}

/// Lo que despierta al hilo principal.
enum Wake {
    Message(ToRenderer),
    /// Un hilo del motor termino un trabajo.
    Engine,
}

/// Estado del motor visible para el [`EngineHost`]: mensajes salientes y dano.
struct PageCtx {
    id: PageId,
    doc: DocumentId,
    fonts: Arc<FontDb>,
    out: Vec<ToBrowser>,
    damage: Vec<Rect>,
    full: bool,
    raf: bool,
    next_id: u32,
}

impl PageCtx {
    fn id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }
}

impl EngineHost for PageCtx {
    fn page(&self) -> PageId {
        self.id
    }
    fn document(&self) -> DocumentId {
        self.doc
    }
    fn fonts(&self) -> &Arc<FontDb> {
        &self.fonts
    }
    fn fetch(&mut self, req: FetchRequest) -> RequestId {
        let request = self.id();
        self.out.push(ToBrowser::Fetch {
            page: self.id,
            doc: self.doc,
            request,
            url: req.url,
            method: req.method,
            headers: req.headers,
            body: req.body.map(Bytes),
            destination: req.destination,
            mode: req.mode,
            credentials: req.credentials,
            cache: req.cache,
            redirect: req.redirect,
            referrer_policy: req.referrer_policy,
        });
        request
    }
    fn cancel_fetch(&mut self, id: RequestId) {
        self.out.push(ToBrowser::CancelFetch { page: self.id, request: id });
    }
    fn set_title(&mut self, title: &str) {
        let mut t: String = title.chars().filter(|c| !c.is_control()).collect();
        if t.len() > limits::MAX_TITLE {
            let mut end = limits::MAX_TITLE;
            while !t.is_char_boundary(end) {
                end -= 1;
            }
            t.truncate(end);
        }
        self.out.push(ToBrowser::TitleChanged { page: self.id, doc: self.doc, title: t });
    }
    fn set_favicon(&mut self, width: u32, height: u32, rgba: Vec<u8>) {
        self.out.push(ToBrowser::FaviconChanged { page: self.id, doc: self.doc, width, height, rgba: Bytes(rgba) });
    }
    fn set_cursor(&mut self, cursor: Cursor) {
        self.out.push(ToBrowser::CursorChanged { page: self.id, cursor });
    }
    fn set_hover_link(&mut self, url: Option<&str>) {
        self.out.push(ToBrowser::HoverLink { page: self.id, doc: self.doc, url: url.map(str::to_string) });
    }
    fn navigate(&mut self, req: NavigationRequest) {
        self.out.push(ToBrowser::Navigate {
            page: self.id,
            doc: self.doc,
            url: req.url,
            method: req.method,
            body: req.body.map(Bytes),
            content_type: req.content_type,
            disposition: req.disposition,
            user_gesture: req.user_gesture,
            replace: req.replace,
        });
    }
    fn dialog(&mut self, kind: DialogKind, message: &str, default_text: &str) -> u32 {
        let dialog = self.id();
        self.out.push(ToBrowser::Dialog { page: self.id, doc: self.doc, dialog, kind, message: message.into(), default_text: default_text.into() });
        dialog
    }
    fn context_menu(&mut self, info: ContextMenuInfo) {
        self.out.push(ToBrowser::ContextMenu { page: self.id, doc: self.doc, info });
    }
    fn load_state(&mut self, state: LoadState, progress: f32) {
        self.out.push(ToBrowser::LoadStateChanged { page: self.id, doc: self.doc, state, progress: progress.clamp(0.0, 1.0) });
    }
    fn find_result(&mut self, find_id: u32, matches: u32, active: u32, final_update: bool) {
        self.out.push(ToBrowser::FindResult { page: self.id, find_id, matches, active: active.min(matches), final_update });
    }
    fn get_cookies(&mut self) -> RequestId {
        let request = self.id();
        self.out.push(ToBrowser::GetCookies { page: self.id, doc: self.doc, request });
        request
    }
    fn set_cookie(&mut self, line: &str) {
        self.out.push(ToBrowser::SetCookie { page: self.id, doc: self.doc, line: line.into() });
    }
    fn storage(&mut self, op: StorageOp) -> RequestId {
        let request = self.id();
        self.out.push(ToBrowser::Storage { page: self.id, doc: self.doc, request, op });
        request
    }
    fn console(&mut self, level: ConsoleLevel, message: &str, source: &str, line: u32) {
        self.out.push(ToBrowser::Console { page: self.id, doc: self.doc, level, message: message.into(), source: source.into(), line });
    }
    fn request_permission(&mut self, kind: PermissionKind) -> RequestId {
        let request = self.id();
        self.out.push(ToBrowser::PermissionRequest { page: self.id, doc: self.doc, request, kind });
        request
    }
    fn clipboard_write(&mut self, command_id: u32, text: &str) {
        self.out.push(ToBrowser::ClipboardWrite { page: self.id, command_id, text: text.into() });
    }
    fn same_document_navigation(&mut self, url: &str, replace: bool) {
        self.out.push(ToBrowser::SameDocumentNavigation { page: self.id, doc: self.doc, url: url.into(), replace });
    }
    fn text_input_state(&mut self, editable: bool, caret: Rect) {
        self.out.push(ToBrowser::TextInputState { page: self.id, editable, caret });
    }
    fn invalidate(&mut self, rect: Option<Rect>) {
        match rect {
            None => self.full = true,
            Some(r) if !self.full => {
                self.damage.push(r);
                if self.damage.len() > MAX_DAMAGE {
                    self.full = true;
                    self.damage.clear();
                }
            }
            Some(_) => {}
        }
    }
    fn request_animation_frame(&mut self) {
        self.raf = true;
    }
    fn history_go(&mut self, delta: i32) {
        self.out.push(ToBrowser::HistoryGo { page: self.id, doc: self.doc, delta: delta.clamp(-1000, 1000) });
    }
    fn reload(&mut self) {
        self.out.push(ToBrowser::Reload { page: self.id, doc: self.doc });
    }
}

struct Surface {
    id: u32,
    shm: SharedMemory,
    layout: SurfaceLayout,
    busy: [bool; 2],
}

struct Page {
    engine: Box<dyn PageEngine>,
    ctx: PageCtx,
    width: u32,
    height: u32,
    visible: bool,
    surface: Option<Surface>,
    pixels: Vec<u8>,
    seq: u32,
    last_paint: Option<Instant>,
    next_tick: Option<Instant>,
    /// Ultimo `tick` pedido con `request_animation_frame`.
    last_frame: Option<Instant>,
    /// Fotogramas pintados desde el ultimo resumen: cuantos, tiempo total y maximo.
    frames: (u32, Duration, Duration),
}

struct Process {
    chan: Arc<Channel>,
    fonts: Arc<FontDb>,
    raster: rsm_gfx::Renderer,
    pages: HashMap<PageId, Page>,
    factory: EngineFactory,
    scheme: ColorScheme,
    waker: Arc<dyn Fn() + Send + Sync>,
    environment: Arc<Environment>,
}

impl Process {
    /// Devuelve `false` para terminar.
    fn wake(&mut self, w: Wake, woken: &AtomicBool) -> bool {
        match w {
            Wake::Message(m) => self.handle(m),
            Wake::Engine => {
                woken.store(false, Ordering::Release);
                let now = Instant::now();
                for p in self.pages.values_mut() {
                    p.next_tick = Some(now);
                }
                true
            }
        }
    }

    fn send(&self, m: &ToBrowser) {
        let _ = self.chan.send(&m.encode());
    }

    fn flush(chan: &Channel, ctx: &mut PageCtx) {
        for m in ctx.out.drain(..) {
            let _ = chan.send(&m.encode());
        }
    }

    /// Devuelve `false` para terminar.
    fn handle(&mut self, m: ToRenderer) -> bool {
        use ToRenderer as T;
        let page_id = match &m {
            T::Shutdown {} => return false,
            T::Ping { seq } => {
                self.send(&ToBrowser::Pong { seq: *seq });
                return true;
            }
            T::Init { .. } | T::FontData { .. } => return true,
            T::Environment { reduced_motion, time_zone, languages } => {
                self.environment = Arc::new(Environment { reduced_motion: *reduced_motion, time_zone: time_zone.clone(), languages: languages.clone() });
                for p in self.pages.values_mut() {
                    p.engine.set_environment(&mut p.ctx, self.environment.clone());
                    Self::flush(&self.chan, &mut p.ctx);
                }
                return true;
            }
            T::SetColorScheme { scheme } => {
                self.scheme = *scheme;
                for p in self.pages.values_mut() {
                    p.engine.set_color_scheme(&mut p.ctx, *scheme);
                    Self::flush(&self.chan, &mut p.ctx);
                }
                return true;
            }
            T::CreatePage { page, width, height, scale, zoom, visible } => {
                let engine = (self.factory)(EngineInit {
                    page: *page,
                    fonts: self.fonts.clone(),
                    width: *width,
                    height: *height,
                    scale: *scale,
                    zoom: *zoom,
                    visible: *visible,
                    scheme: self.scheme,
                    waker: self.waker.clone(),
                    environment: self.environment.clone(),
                });
                let ctx = PageCtx { id: *page, doc: 0, fonts: self.fonts.clone(), out: Vec::new(), damage: Vec::new(), full: true, raf: false, next_id: 0 };
                self.pages.insert(
                    *page,
                    Page { engine, ctx, width: *width, height: *height, visible: *visible, surface: None, pixels: Vec::new(), seq: 0, last_paint: None, next_tick: None, last_frame: None, frames: (0, Duration::ZERO, Duration::ZERO) },
                );
                return true;
            }
            T::ClosePage { page } => {
                self.pages.remove(page);
                return true;
            }
            T::Surface { page, .. }
            | T::SurfaceAck { page, .. }
            | T::LoadDocument { page, .. }
            | T::DocumentData { page, .. }
            | T::DocumentEnd { page, .. }
            | T::NetResponse { page, .. }
            | T::NetData { page, .. }
            | T::NetEnd { page, .. }
            | T::Input { page, .. }
            | T::Resize { page, .. }
            | T::Visibility { page, .. }
            | T::Find { page, .. }
            | T::StopFind { page, .. }
            | T::Zoom { page, .. }
            | T::Stop { page }
            | T::Edit { page, .. }
            | T::DialogReply { page, .. }
            | T::PermissionReply { page, .. }
            | T::CookieReply { page, .. }
            | T::StorageReply { page, .. }
            | T::ScriptContext { page, .. }
            | T::RestoreSameDocument { page, .. } => *page,
        };
        let Some(p) = self.pages.get_mut(&page_id) else { return true };
        let (e, h) = (&mut p.engine, &mut p.ctx);
        match m {
            T::Surface { surface, handle, width, height, .. } => {
                let Some(layout) = SurfaceLayout::new(width, height) else { return true };
                if let Ok(shm) = SharedMemory::open_received(SharedHandle(handle), layout.total_len(), SharedAccess::ReadWrite) {
                    p.surface = Some(Surface { id: surface, shm, layout, busy: [false; 2] });
                    h.full = true;
                }
            }
            T::SurfaceAck { surface, buffer, .. } => {
                if let Some(s) = p.surface.as_mut().filter(|s| s.id == surface) {
                    s.busy[buffer as usize & 1] = false;
                }
            }
            T::LoadDocument { doc, response, secure_context, .. } => {
                h.doc = doc;
                e.load_document(h, doc, &response, secure_context);
            }
            T::DocumentData { doc, data, .. } if doc == h.doc => e.document_data(h, &data.0),
            T::DocumentEnd { doc, error, .. } if doc == h.doc => e.document_end(h, error),
            T::NetResponse { request, head, .. } => e.fetch_response(h, request, &head),
            T::NetData { request, data, .. } => e.fetch_data(h, request, &data.0),
            T::NetEnd { request, error, .. } => e.fetch_end(h, request, error),
            T::Input { event, .. } => e.input(h, &event),
            T::Resize { width, height, scale, .. } => {
                p.width = width;
                p.height = height;
                if p.surface.as_ref().is_some_and(|s| s.layout.width != width || s.layout.height != height) {
                    p.surface = None;
                }
                e.resize(h, width, height, scale);
                h.full = true;
            }
            T::Visibility { visible, .. } => {
                p.visible = visible;
                if !visible {
                    // Sin superficie ni pixeles mientras esta oculta: el navegador enviara otra.
                    p.surface = None;
                    p.pixels = Vec::new();
                }
                e.set_visible(h, visible);
                h.full = true;
            }
            T::Find { find_id, text, forward, match_case, find_next, .. } => e.find(h, find_id, &text, forward, match_case, find_next),
            T::StopFind { action, .. } => e.stop_find(h, action),
            T::Zoom { factor, .. } => e.set_zoom(h, factor),
            T::Stop { .. } => e.stop(h),
            T::Edit { command, command_id, text, .. } => e.edit(h, command, command_id, text.as_deref()),
            T::DialogReply { dialog, accepted, text, .. } => e.dialog_reply(h, dialog, accepted, text.as_deref()),
            T::PermissionReply { request, granted, .. } => e.permission_reply(h, request, granted),
            T::CookieReply { request, cookies, .. } => e.cookies_reply(h, request, &cookies),
            T::StorageReply { request, result, .. } => e.storage_reply(h, request, &result),
            T::RestoreSameDocument { doc, url, .. } if doc == h.doc => e.restore_same_document(h, &url),
            T::ScriptContext { doc, enabled, cookies_allowed, cookies, local, visited, referrer, history_length, time_origin_ms, .. } => {
                e.script_context(h, ScriptContext { doc, enabled, cookies_allowed, cookies, local, visited, referrer, history_length, time_origin_ms });
            }
            _ => {}
        }
        Self::flush(&self.chan, &mut p.ctx);
        true
    }

    fn next_deadline(&self) -> Option<Instant> {
        let mut best: Option<Instant> = None;
        for p in self.pages.values() {
            let mut cand = p.next_tick;
            if p.ctx.raf && p.visible {
                let t = p.last_frame.map_or_else(Instant::now, |l| l + FRAME_INTERVAL);
                cand = Some(cand.map_or(t, |c| c.min(t)));
            }
            let dirty = p.ctx.full || !p.ctx.damage.is_empty();
            if dirty && p.visible && p.surface.as_ref().is_some_and(|s| s.busy.contains(&false)) {
                let t = p.last_paint.map_or_else(Instant::now, |l| l + FRAME_INTERVAL);
                cand = Some(cand.map_or(t, |c| c.min(t)));
            }
            if let Some(c) = cand {
                best = Some(best.map_or(c, |b| b.min(c)));
            }
        }
        best
    }

    fn tick_and_paint(&mut self) {
        let now = Instant::now();
        for p in self.pages.values_mut() {
            // Los fotogramas de animacion van al ritmo de pintado, no al de los mensajes.
            let frame = p.ctx.raf && p.visible && p.last_frame.is_none_or(|l| l + FRAME_INTERVAL <= now);
            if p.next_tick.is_some_and(|t| t <= now) || frame {
                if frame {
                    p.ctx.raf = false;
                    p.last_frame = Some(now);
                }
                p.next_tick = p.engine.tick(&mut p.ctx, now);
                Self::flush(&self.chan, &mut p.ctx);
            }
            if p.last_paint.is_some_and(|l| now < l + FRAME_INTERVAL) {
                continue;
            }
            if paint_page(&self.raster, p) {
                p.last_paint = Some(now);
                // Diagnostico de fluidez: un resumen en la consola cada cierto numero de fotogramas.
                let took = now.elapsed();
                p.frames = (p.frames.0 + 1, p.frames.1 + took, p.frames.2.max(took));
                if p.frames.0 == FRAMES_PER_REPORT {
                    let (n, total, max) = std::mem::replace(&mut p.frames, (0, Duration::ZERO, Duration::ZERO));
                    let text = format!("{n} fotogramas: media {:.2} ms, maximo {:.2} ms", total.as_secs_f64() * 1000.0 / f64::from(n), max.as_secs_f64() * 1000.0);
                    p.ctx.console(ConsoleLevel::Debug, &text, "rsm:tiempos", 0);
                }
                Self::flush(&self.chan, &mut p.ctx);
            }
        }
    }
}

/// Pinta una pagina si esta visible, tiene superficie de su tamano y un buffer libre.
fn paint_page(raster: &rsm_gfx::Renderer, p: &mut Page) -> bool {
    if !p.visible || !(p.ctx.full || !p.ctx.damage.is_empty()) {
        return false;
    }
    let Some(s) = p.surface.as_mut() else { return false };
    if s.layout.width != p.width || s.layout.height != p.height {
        return false;
    }
    let Some(buffer) = s.busy.iter().position(|b| !b) else { return false };
    let (w, h) = (p.width, p.height);
    let stride = s.layout.stride();
    if p.pixels.len() != s.layout.buffer_len() {
        p.pixels = vec![0; s.layout.buffer_len()];
        p.ctx.full = true;
    }
    let full = Rect::new(0, 0, w as i32, h as i32);
    let mut damage: Vec<Rect> = if p.ctx.full { vec![full] } else { p.ctx.damage.iter().filter_map(|r| r.clip(w, h)).collect() };
    p.ctx.full = false;
    p.ctx.damage.clear();
    let out = p.engine.paint(&mut p.ctx, &damage);
    // Lo que se copia al navegador: el dano mas la zona desplazada entera.
    let mut copy = damage.clone();
    if let Some((dx, dy, area)) = out.scroll
        && let Some(area) = area.clip(w, h)
        && damage != [full]
    {
        let exposed = rsm_gfx::scroll(&mut p.pixels, w, h, stride, IRect::new(area.x, area.y, area.width, area.height), dx, dy);
        damage.extend(exposed.iter().map(|r| Rect::new(r.x, r.y, r.w, r.h)));
        copy.push(area);
    }
    let irects: Vec<IRect> = damage.iter().map(|r| IRect::new(r.x, r.y, r.width, r.height)).collect();
    raster.render(&out.list, &mut p.pixels, w, h, stride, &irects);
    let copy = coalesce(copy, w, h);
    let Some(base) = s.layout.buffer_offset(buffer as u8) else { return false };
    for r in &copy {
        for y in r.y..r.y + r.height {
            let off = y as usize * stride + r.x as usize * 4;
            let len = r.width as usize * 4;
            if s.shm.write(base + off, &p.pixels[off..off + len]).is_err() {
                return false;
            }
        }
    }
    s.busy[buffer] = true;
    p.seq = p.seq.wrapping_add(1);
    p.ctx.out.push(ToBrowser::FrameReady { page: p.ctx.id, surface: s.id, buffer: buffer as u8, seq: p.seq, damage: copy });
    true
}

/// Recorta y une las zonas si son demasiadas.
fn coalesce(rects: Vec<Rect>, w: u32, h: u32) -> Vec<Rect> {
    let mut v: Vec<Rect> = rects.iter().filter_map(|r| r.clip(w, h)).collect();
    if v.len() > MAX_DAMAGE || v.iter().any(|r| r.width as u32 == w && r.height as u32 == h) {
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, 0, 0);
        for r in &v {
            x0 = x0.min(r.x);
            y0 = y0.min(r.y);
            x1 = x1.max(r.x + r.width);
            y1 = y1.max(r.y + r.height);
        }
        v = if x1 > x0 { vec![Rect::new(x0, y0, x1 - x0, y1 - y0)] } else { Vec::new() };
    }
    v
}
