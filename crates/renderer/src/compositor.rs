//! Hilo compositor del renderer: es el unico que rasteriza y entrega fotogramas.
//!
//! Recibe del hilo principal lo que las paginas graban y, directamente del navegador, la rueda
//! y las superficies. Asi el desplazamiento del documento no espera a los scripts ni al
//! layout: se anima aqui con la ultima lista grabada y la pagina se entera despues.
//!
//! Ritmo: como mucho un fotograma por refresco del monitor. Cada fotograma gasta un permiso,
//! que el navegador repone con `FrameTick` tras el refresco. En reposo el permiso esta
//! disponible, de modo que el primer fotograma sale sin esperar. El `requestAnimationFrame`
//! de las paginas sigue los mismos avisos.

use crate::renderer::Wake;
use rsm_engine::compose::{Composer, Frame, ScrollOrder};
use rsm_gfx::{IRect, Part};
use rsm_protocol::{ConsoleLevel, DocumentId, InputEvent, PageId, Rect, SurfaceLayout, ToBrowser, ToRenderer};
use rsm_sys::ipc::{Channel, SharedAccess, SharedHandle, SharedMemory};
use rsm_sys::wait;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Px CSS por muesca de la rueda, como Chrome con los ajustes normales de Windows.
const WHEEL_STEP: f32 = 100.0;
/// Espera maxima del aviso de refresco: sin el, se sigue a este ritmo.
const TICK_TIMEOUT: Duration = Duration::from_millis(50);
/// Fotogramas entre dos resumenes de tiempos.
const FRAMES_PER_REPORT: u32 = 60;
/// Zonas a partir de las cuales se unen en una.
const MAX_DAMAGE: usize = 16;

/// Ordenes para el compositor.
pub enum Msg {
    /// Mensaje del navegador que le afecta.
    Browser(ToRenderer),
    /// La pagina grabo algo nuevo o pide desplazarse.
    Commit { page: PageId, doc: DocumentId, frame: Option<Arc<Frame>>, order: Option<ScrollOrder> },
    /// La pagina quiere un aviso en el proximo refresco.
    WantTick(PageId),
    /// Mensaje al navegador que sale cuando lo grabado antes ya este pintado y colocado.
    AfterFrame(PageId, ToBrowser),
}

/// Ultimo desplazamiento de cada pagina que el hilo principal aun no ha recogido.
pub type Positions = Arc<Mutex<HashMap<PageId, ((f32, f32), u32)>>>;

struct Surface {
    id: u32,
    shm: SharedMemory,
    layout: SurfaceLayout,
    busy: [bool; 2],
}

struct View {
    doc: DocumentId,
    width: u32,
    height: u32,
    scale: f32,
    visible: bool,
    composer: Composer,
    surface: Option<Surface>,
    pixels: Vec<u8>,
    seq: u32,
    /// Permiso para un fotograma, y cuando se pidio el siguiente.
    token: bool,
    asked: Option<Instant>,
    /// El hilo principal espera el refresco.
    wants_tick: bool,
    /// Fotograma de la pagina recibido y aun sin mostrar.
    unseen: bool,
    /// Videos ya comunicados al navegador.
    videos: Vec<rsm_engine::VideoLayer>,
    /// Lienzos WebGL que el navegador compone, como `videos`.
    gl: Vec<rsm_engine::GlPlace>,
    /// Posicion ya comunicada a la pagina.
    told: ((f32, f32), u32),
    /// Mensajes que esperan a que lo grabado este pintado.
    after: Vec<ToBrowser>,
    /// Donde estan los marcos del documento segun lo ultimo que se dijo al navegador.
    placed: Vec<rsm_engine::compose::PlacedFrame>,
    /// Fotogramas desde el ultimo resumen: duraciones, e inicio del ultimo para medir huecos.
    times: Vec<f32>,
    gaps: Vec<f32>,
    /// Solo si despues de el quedo movimiento por mostrar: lo demas son pausas, no tirones.
    last: Option<Instant>,
}

pub struct Compositor {
    chan: Arc<Channel>,
    main: wait::Sender<Wake>,
    positions: Positions,
    raster: rsm_gfx::Renderer,
    views: HashMap<PageId, View>,
}

/// Arranca el hilo. Devuelve por donde hablarle y el buzon de desplazamientos.
pub fn spawn(chan: Arc<Channel>, main: wait::Sender<Wake>) -> std::io::Result<(Sender<Msg>, Positions)> {
    let (tx, rx) = channel();
    let positions = Positions::default();
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 4);
    let raster = rsm_gfx::Renderer::new(rsm_gfx::RenderOptions { threads, ..Default::default() }, 4 << 20, 1 << 20);
    let mut c = Compositor { chan, main, positions: positions.clone(), raster, views: HashMap::new() };
    std::thread::Builder::new().name("rsm-compositor".into()).spawn(move || c.run(&rx))?;
    Ok((tx, positions))
}

impl Compositor {
    fn run(&mut self, rx: &Receiver<Msg>) {
        loop {
            let now = Instant::now();
            let next = self.views.values().filter_map(|v| v.asked).map(|a| (a + TICK_TIMEOUT).saturating_duration_since(now)).min();
            match rx.recv_timeout(next.unwrap_or(Duration::from_secs(60))) {
                Ok(m) => {
                    self.handle(m);
                    while let Ok(m) = rx.try_recv() {
                        self.handle(m);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let now = Instant::now();
            let pages: Vec<PageId> = self.views.keys().copied().collect();
            for p in pages {
                self.step(p, now);
            }
        }
    }

    fn send(&self, m: &ToBrowser) {
        let _ = self.chan.send(&m.encode());
    }

    fn handle(&mut self, m: Msg) {
        let now = Instant::now();
        match m {
            Msg::Browser(m) => self.browser(m, now),
            Msg::Commit { page, doc, frame, order } => {
                let Some(v) = self.views.get_mut(&page).filter(|v| v.doc == doc) else {
                    // De un documento ya sustituido: la pagina no debe quedarse esperando.
                    let _ = self.main.send(Wake::Shown(page));
                    return;
                };
                match frame {
                    Some(f) => {
                        v.unseen = true;
                        v.composer.commit(f, order, now);
                    }
                    None => {
                        if let Some(o) = order {
                            v.composer.order(o, now);
                        }
                        let _ = self.main.send(Wake::Shown(page));
                    }
                }
            }
            Msg::WantTick(page) => {
                if let Some(v) = self.views.get_mut(&page) {
                    v.wants_tick = true;
                }
            }
            Msg::AfterFrame(page, m) => {
                if let Some(v) = self.views.get_mut(&page) {
                    v.after.push(m);
                }
            }
        }
    }

    fn browser(&mut self, m: ToRenderer, now: Instant) {
        use ToRenderer as T;
        match m {
            T::CreatePage { page, width, height, scale, visible, .. } => {
                let v = View {
                    doc: 0,
                    width,
                    height,
                    scale,
                    visible,
                    composer: Composer::default(),
                    surface: None,
                    pixels: Vec::new(),
                    seq: 0,
                    token: true,
                    asked: None,
                    wants_tick: false,
                    unseen: false,
                    told: ((0.0, 0.0), 0),
                    placed: Vec::new(),
                    after: Vec::new(),
                    videos: Vec::new(),
                    gl: Vec::new(),
                    times: Vec::new(),
                    gaps: Vec::new(),
                    last: None,
                };
                self.views.insert(page, v);
            }
            T::ClosePage { page } => {
                self.views.remove(&page);
            }
            T::LoadDocument { page, doc, .. } => {
                if let Some(v) = self.views.get_mut(&page) {
                    v.doc = doc;
                    v.composer.reset();
                    v.told = ((0.0, 0.0), 0);
                    v.placed.clear();
                    if std::mem::take(&mut v.unseen) {
                        let _ = self.main.send(Wake::Shown(page));
                    }
                }
            }
            T::Surface { page, surface, handle, width, height } => {
                let Some(v) = self.views.get_mut(&page) else { return };
                let Some(layout) = SurfaceLayout::new(width, height) else { return };
                if let Ok(shm) = SharedMemory::open_received(SharedHandle(handle), layout.total_len(), SharedAccess::ReadWrite) {
                    v.surface = Some(Surface { id: surface, shm, layout, busy: [false; 2] });
                    v.composer.forget();
                }
            }
            T::SurfaceAck { page, surface, buffer } => {
                if let Some(s) = self.views.get_mut(&page).and_then(|v| v.surface.as_mut()).filter(|s| s.id == surface) {
                    s.busy[buffer as usize & 1] = false;
                }
            }
            T::Resize { page, width, height, scale } => {
                let Some(v) = self.views.get_mut(&page) else { return };
                (v.width, v.height, v.scale) = (width, height, scale);
                if v.surface.as_ref().is_some_and(|s| s.layout.width != width || s.layout.height != height) {
                    v.surface = None;
                }
            }
            T::Visibility { page, visible } => {
                let Some(v) = self.views.get_mut(&page) else { return };
                v.visible = visible;
                if !visible {
                    // Sin superficie ni pixeles mientras esta oculta: el navegador enviara otra.
                    v.surface = None;
                    v.pixels = Vec::new();
                    v.composer.forget();
                    if std::mem::take(&mut v.unseen) {
                        let _ = self.main.send(Wake::Shown(page));
                    }
                }
            }
            T::FrameTick { page } => {
                let Some(v) = self.views.get_mut(&page) else { return };
                (v.token, v.asked) = (true, None);
                if std::mem::take(&mut v.wants_tick) {
                    let _ = self.main.send(Wake::Tick(page));
                }
            }
            T::Input { page, doc, event } => {
                // Para otro documento: ni se desplaza este ni se le entrega.
                if event.acts_on_document() && self.views.get(&page).is_some_and(|v| v.doc != doc) {
                    return;
                }
                // Sin un oyente que pueda cancelarla, el zoom de la Ctrl+rueda no espera a la
                // pagina (como Chrome): se pide ya y sus scripts la ven despues.
                if let InputEvent::Wheel { x, y, dy, precise: false, mods, .. } = event
                    && mods.ctrl
                    && dy != 0.0
                    && !self.views.get(&page).is_some_and(|v| v.composer.wheel_listener(x, y))
                {
                    let _ = self.chan.send(&ToBrowser::ZoomWheel { page, zoom_in: dy > 0.0 }.encode());
                    let _ = self.main.send(Wake::Wheel(page, event));
                    return;
                }
                let taken = match (&event, self.views.get_mut(&page)) {
                    (InputEvent::Wheel { x, y, dx, dy, precise, mods }, Some(v)) if !mods.ctrl && !mods.shift => {
                        let k = WHEEL_STEP * v.scale;
                        v.composer.wheel(*x, *y, (-dx * k, -dy * k), !precise, now)
                    }
                    _ => false,
                };
                let _ = self.main.send(if taken { Wake::Wheel(page, event) } else { Wake::Message(T::Input { page, doc, event }) });
            }
            _ => {}
        }
    }

    /// Entrega el fotograma que toque y pide el siguiente permiso.
    fn step(&mut self, page: PageId, now: Instant) {
        let Some(v) = self.views.get_mut(&page) else { return };
        if v.asked.is_some_and(|a| now >= a + TICK_TIMEOUT) {
            // El navegador no contesta (ventana tapada, otra sesion): se sigue sin el.
            (v.token, v.asked) = (true, None);
            if std::mem::take(&mut v.wants_tick) {
                let _ = self.main.send(Wake::Tick(page));
            }
        }
        let mut ask = v.wants_tick;
        if v.visible && v.token && (v.composer.dirty() || v.composer.gliding()) {
            v.composer.animate(now);
            // Los marcos se colocan antes que el fotograma en el que cambian de sitio.
            let placed = v.composer.frames();
            if placed != v.placed {
                let rect = |r: &IRect| Rect::new(r.x, r.y, r.w.max(0), r.h.max(0));
                let frames = placed.iter().take(rsm_protocol::limits::MAX_FRAMES_PER_DOCUMENT).map(|f| rsm_protocol::FramePlacement {
                    frame: f.key,
                    rect: rect(&f.rect),
                    clip: rect(&f.clip),
                    covers: f.covers.iter().map(rect).collect(),
                });
                let m = ToBrowser::FramePlacements { page, frames: frames.collect() };
                if m.validate().is_ok() {
                    let _ = self.chan.send(&m.encode());
                }
                v.placed = placed;
            }
            let out = paint(&self.raster, page, v);
            match out {
                Painted::Blocked => {}
                Painted::Same => {
                    ask |= v.composer.gliding();
                    // No habia nada nuevo que ensenar: no cuenta como espera.
                    v.last = v.composer.gliding().then_some(now);
                    if std::mem::take(&mut v.unseen) {
                        let _ = self.main.send(Wake::Shown(page));
                    }
                }
                Painted::Done(m) => {
                    // Antes del fotograma, donde quedan en el los videos.
                    let videos = v.composer.videos();
                    let gl = v.composer.gl_layers();
                    if (videos != v.videos || gl != v.gl)
                        && let ToBrowser::FrameReady { surface, .. } = &*m
                    {
                        let r = |r: IRect| Rect::new(r.x, r.y, r.w, r.h);
                        let list = videos.iter().take(16).map(|l| rsm_protocol::VideoRect { player: l.player, dest: r(l.dest), area: r(l.area) }).collect();
                        // Cada lienzo encima de los videos que tiene debajo, de los que van en la lista.
                        let gl_list = gl
                            .iter()
                            .take(16)
                            .map(|l| rsm_protocol::GlRect { ctx: l.ctx, dest: r(l.dest), area: r(l.area), backdrop: l.backdrop, after: l.after.min(16) })
                            .collect();
                        let _ = self.chan.send(&ToBrowser::VideoLayers { page, surface: *surface, videos: list, gl: gl_list }.encode());
                        v.videos = videos;
                        v.gl = gl;
                    }
                    let _ = self.chan.send(&m.encode());
                    v.token = false;
                    ask = true;
                    if std::mem::take(&mut v.unseen) {
                        let _ = self.main.send(Wake::Shown(page));
                    }
                    let more = v.composer.gliding();
                    if let Some(text) = v.measure(now, more) {
                        let m = ToBrowser::Console { page, doc: v.doc, level: ConsoleLevel::Debug, message: text, source: "rsm:tiempos".into(), line: 0 };
                        let _ = self.chan.send(&m.encode());
                    }
                }
            }
            let at = v.composer.position();
            if at != v.told {
                v.told = at;
                // Solo cuenta la ultima posicion: si la pagina esta ocupada no se acumulan.
                let fresh = self.positions.lock().is_ok_and(|mut p| p.insert(page, at).is_none());
                if fresh {
                    let _ = self.main.send(Wake::Scrolled(page));
                }
            }
        }
        // Sin verse no hay fotogramas que esperar.
        if !v.after.is_empty() && (!v.visible || !v.composer.dirty()) {
            for m in v.after.drain(..) {
                let _ = self.chan.send(&m.encode());
            }
        }
        if ask && v.asked.is_none() {
            v.asked = Some(now);
            self.send(&ToBrowser::FrameRequest { page });
        }
    }
}

impl View {
    /// Apunta lo que costo un fotograma y cuanto paso desde el anterior si entre ambos habia
    /// movimiento que mostrar (`more`: lo sigue habiendo). Cada
    /// cierto numero, un resumen para la consola.
    fn measure(&mut self, start: Instant, more: bool) -> Option<String> {
        self.times.push(start.elapsed().as_secs_f32() * 1000.0);
        if let Some(l) = self.last {
            self.gaps.push(start.duration_since(l).as_secs_f32() * 1000.0);
        }
        self.last = more.then_some(start);
        if self.times.len() < FRAMES_PER_REPORT as usize {
            return None;
        }
        let stats = |v: &mut Vec<f32>| {
            v.sort_by(f32::total_cmp);
            let r = (v.get(v.len() / 2).copied().unwrap_or(0.0), v.get(v.len() * 95 / 100).copied().unwrap_or(0.0), v.last().copied().unwrap_or(0.0));
            v.clear();
            r
        };
        let (t, g) = (stats(&mut self.times), stats(&mut self.gaps));
        Some(format!(
            "{FRAMES_PER_REPORT} fotogramas: mediana {:.2} ms, p95 {:.2} ms, maximo {:.2} ms; entre fotogramas: mediana {:.1} ms, p95 {:.1} ms, maximo {:.1} ms",
            t.0, t.1, t.2, g.0, g.1, g.2
        ))
    }
}

enum Painted {
    /// Falta superficie o un buffer libre.
    Blocked,
    /// No cambio ningun pixel.
    Same,
    Done(Box<ToBrowser>),
}

/// Pinta lo que cambio en la copia local y lo lleva a un buffer libre de la superficie.
fn paint(raster: &rsm_gfx::Renderer, page: PageId, v: &mut View) -> Painted {
    let (w, h) = (v.width, v.height);
    let Some(s) = v.surface.as_mut().filter(|s| s.layout.width == w && s.layout.height == h) else { return Painted::Blocked };
    if v.composer.size() != Some((w, h)) {
        return Painted::Blocked;
    }
    let Some(buffer) = s.busy.iter().position(|b| !b) else { return Painted::Blocked };
    let stride = s.layout.stride();
    if v.pixels.len() != s.layout.buffer_len() {
        v.pixels = vec![0; s.layout.buffer_len()];
        v.composer.forget();
    }
    let Some(c) = v.composer.compose() else { return Painted::Same };
    // Lo que se copia al navegador: lo pintado mas la zona desplazada entera.
    let mut copy: Vec<IRect> = c.damage.clone();
    if let Some((dx, dy, area)) = c.scroll {
        rsm_gfx::scroll(&mut v.pixels, w, h, stride, area, dx, dy);
        copy.push(area);
    }
    let part = Part { origin: c.origin, moves: &c.moves, skip: &c.skip };
    raster.render_part(&c.frame.list, part, &mut v.pixels, w, h, stride, &c.damage);
    let copy = coalesce(copy, w, h);
    let Some(base) = s.layout.buffer_offset(buffer as u8) else { return Painted::Blocked };
    for r in &copy {
        // Las zonas de todo el ancho van de una vez.
        let whole = r.width as u32 == w;
        let (rows, len) = if whole { (1, r.height as usize * stride) } else { (r.height, r.width as usize * 4) };
        for y in r.y..r.y + rows {
            let off = y as usize * stride + r.x as usize * 4;
            if s.shm.write(base + off, &v.pixels[off..off + len]).is_err() {
                return Painted::Blocked;
            }
        }
    }
    s.busy[buffer] = true;
    v.seq = v.seq.wrapping_add(1);
    Painted::Done(Box::new(ToBrowser::FrameReady { page, doc: v.doc, surface: s.id, buffer: buffer as u8, seq: v.seq, damage: copy }))
}

/// Recorta las zonas, quita las contenidas en otras y las une si son demasiadas.
fn coalesce(rects: Vec<IRect>, w: u32, h: u32) -> Vec<Rect> {
    let full = IRect::new(0, 0, w as i32, h as i32);
    let v: Vec<IRect> = rects.iter().map(|r| r.intersect(&full)).filter(|r| !r.is_empty()).collect();
    let mut out: Vec<IRect> = Vec::new();
    for (i, r) in v.iter().enumerate() {
        if !v.iter().enumerate().any(|(j, o)| o.contains(r) && (o != r || j < i)) {
            out.push(*r);
        }
    }
    if out.len() > MAX_DAMAGE {
        out = vec![out.iter().fold(IRect::default(), |a, b| if a.is_empty() { *b } else { a.union(b) })];
    }
    out.iter().map(|r| Rect::new(r.x, r.y, r.w, r.h)).collect()
}

/// El mensaje interesa al compositor; `true` si ademas es solo suyo.
pub fn route(m: &ToRenderer) -> Option<bool> {
    use ToRenderer as T;
    match m {
        T::Surface { .. } | T::SurfaceAck { .. } | T::FrameTick { .. } => Some(true),
        // La rueda llega a la pagina despues de pasar por aqui.
        T::Input { event: InputEvent::Wheel { .. }, .. } => Some(true),
        T::CreatePage { .. } | T::ClosePage { .. } | T::LoadDocument { .. } | T::Resize { .. } | T::Visibility { .. } => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_zones_do_not_overlap_needlessly() {
        let a = IRect::new(0, 0, 100, 80);
        let v = coalesce(vec![IRect::new(10, 10, 5, 5), a, a, IRect::new(90, 70, 50, 50)], 120, 100);
        assert_eq!(v, vec![Rect::new(0, 0, 100, 80), Rect::new(90, 70, 30, 30)]);
        let many: Vec<IRect> = (0..40).map(|i| IRect::new(i * 3, 0, 1, 1)).collect();
        assert_eq!(coalesce(many, 120, 100), vec![Rect::new(0, 0, 118, 1)]);
    }

    /// La rueda girada mientras se veia un documento no toca el siguiente: ni lo desplaza ni le llega.
    #[test]
    fn wheel_for_another_document_is_dropped() {
        let (chan, _browser) = Channel::pair().unwrap();
        let (main, woken) = wait::channel();
        let raster = rsm_gfx::Renderer::new(rsm_gfx::RenderOptions::default(), 1 << 20, 1 << 20);
        let mut c = Compositor { chan: Arc::new(chan), main, positions: Positions::default(), raster, views: HashMap::new() };
        let (url, status_text, content_type) = ("https://a.example/".into(), "OK".into(), "text/html".into());
        let kind = rsm_protocol::ResponseKind::Basic;
        let head = rsm_protocol::ResponseHead { url, status: 200, status_text, content_type, headers: Vec::new(), kind, redirected: false };
        c.handle(Msg::Browser(ToRenderer::CreatePage { page: 1, width: 10, height: 10, scale: 1.0, zoom: 1.0, visible: true }));
        c.handle(Msg::Browser(ToRenderer::LoadDocument { page: 1, doc: 2, response: head, secure_context: true }));
        let event = InputEvent::Wheel { x: 1, y: 1, dx: 0.0, dy: -1.0, precise: false, mods: Default::default() };
        let wheel = |doc| Msg::Browser(ToRenderer::Input { page: 1, doc, event: event.clone() });
        c.handle(wheel(1));
        assert!(woken.try_recv().is_err());
        c.handle(wheel(2));
        assert!(woken.try_recv().is_ok());
    }
}
