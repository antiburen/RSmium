//! Arbol de marcos de cada pestana. Solo existe aqui, en el navegador.
//!
//! Un marco (`<iframe>`) es una pagina mas de un renderer: la del sitio de su documento, asi
//! que un marco de otro sitio nunca comparte proceso con quien lo contiene, y los del mismo
//! sitio si. Los documentos sin red (`about:srcdoc`, `data:`) van en el proceso de quien los
//! escribio. Los que no tienen su origen (`sandbox` sin `allow-same-origin`) van aparte de los
//! que si, entre ellos con el mismo criterio ([`SiteKey::sandboxed`]). El renderer que contiene
//! un marco solo sabe su clave; el que lo aloja, que es un marco y a que profundidad. Todo lo
//! demas lo decide el navegador con lo que el mismo sabe:
//!
//! - **Origen y particion**: el origen de cada documento sale de la URL que el navegador
//!   pidio (u opaco si el marco esta aislado); el sitio de nivel superior, del de la pestana.
//!   Cookies, almacenamiento y peticiones del marco usan esos datos, no los del renderer.
//! - **Incrustacion**: `X-Frame-Options`, `frame-ancestors` y `frame-src` se comprueban aqui
//!   (ver [`crate::embed`]) antes de entregar un solo byte al renderer.
//! - **Mensajes**: un `postMessage` nombra a su destino con una referencia relativa
//!   ([`WindowRef`]) que se resuelve contra este arbol; el origen del remitente lo pone el
//!   navegador y el origen exigido al destino se compara con el que el navegador conoce.
//! - **Pintado**: cada marco pinta en su superficie. El documento que lo contiene dice donde
//!   va, que parte dejan ver sus recortes y que zonas tapa el mismo con lo que pinta encima;
//!   el navegador compone los marcos sobre la pagina respetando las tres cosas.
//! - **Entrada**: el raton va al marco que el navegador ve bajo el puntero, y solo donde
//!   nada del documento contenedor lo tapa. Lo que el usuario ve es lo que recibe el clic: un
//!   renderer no puede tapar un marco ajeno y hacer que el clic le llegue, ni inventar
//!   entrada para el. El teclado va al documento que tiene el foco (ver [`focus`]).
//! - **Caidas y bloqueos**: si cae el renderer de un marco, el marco queda vacio y la pagina
//!   sigue; un renderer que solo aloja marcos y deja de responder se termina.
//!
//! Ademas, los marcos de otro sitio llevan el sitio de nivel superior en su clave de proceso
//! ([`SiteKey::for_frame`]), y la politica de contenido de quien escribe un documento sin red
//! rige tambien para el.
//!
//! No soportado: historial conjunto (navegar dentro de un marco no anade entradas), mover el
//! foco entre marcos con el tabulador, buscar dentro de los marcos,
//! transformaciones, opacidad y esquinas del elemento del marco (se muestra recto y opaco), rueda
//! encadenada al padre, permisos en
//! marcos (se deniegan) y descargas iniciadas en un marco.

pub(crate) mod before_unload;
pub(crate) mod focus;
pub(crate) mod fullscreen;
pub mod pip;
pub(crate) mod pointerlock;
pub(crate) mod ports;
pub(crate) mod script_cookies;
pub mod storage_access;

use crate::delivery::Credit;
use crate::host::isolation::Isolation;
use crate::host::{GoneReason, HostMsg, PageEvent, PageNavigation, PageOptions, Processes, SiteKey, embed, image_bytes_mut, push_console};
use crate::network::broker::{self, DocContext};
use crate::service_workers::Asker;
use rsm_net::permissions_policy::Container;
use rsm_net::{Canceller, Event, Fetch, Request};
use rsm_protocol::{
    Bytes, Cursor, Disposition, DocumentId, FocusAt, FrameId, FramePlacement, InputEvent, LoadState, NetErrorCode, PageId, Rect, ReferrerPolicy, ToRenderer,
    WindowRef, limits, sandbox,
};
use rsm_url::{Origin, Site, Url};
use std::sync::Arc;
use std::time::Instant;

/// Marcos por pestana, contando todos los niveles.
pub const MAX_FRAMES_PER_TAB: usize = 256;
/// Bytes de un documento de marco.
const MAX_FRAME_DOCUMENT: usize = 64 << 20;
/// Tamano de un marco que aun no se sabe donde va.
const DEFAULT_SIZE: (u32, u32) = (300, 150);
/// Un marco no pinta mas que esto por lado respecto a la pagina de nivel superior, ni todos
/// juntos mas que esta area respecto a la suya.
const MAX_SIDE_RATIO: u32 = 4;
const MAX_AREA_RATIO: u64 = 12;

/// Un marco de un documento.
pub(crate) struct Frame {
    /// Pagina del documento que lo contiene, y clave que eligio para el.
    parent: PageId,
    key: u32,
    top: PageId,
    depth: u8,
    /// Que numero de orden tuvo al crearse entre los marcos de ese documento.
    ordinal: u32,
    name: String,
    /// Permisos efectivos: los del atributo, limitados por los de quien lo contiene. Los de la
    /// ultima navegacion que pidio; las que el marco empiece despues parten de ellos.
    sandbox: u32,
    /// Los de la carga en curso: los que habia al recibir el navegador su navegacion. Lo que el
    /// renderer pida despues es otra navegacion y no cambia esta.
    loading: u32,
    referrer_policy: ReferrerPolicy,
    /// Pagina que muestra su documento; `None` si esta vacio (`about:blank`, bloqueado, caido).
    page: Option<PageId>,
    /// Navegacion en curso.
    nav: Option<(u64, Canceller)>,
    /// Bytes entregados del documento en curso.
    received: usize,
    /// El documento que lo contiene espera el aviso de fin de carga.
    pending_load: bool,
    /// Hasta cuando esa carga sube la prioridad de su proceso ([`Processes::frame_keeps_priority`]).
    priority_until: Option<Instant>,
    /// El documento que habia cuando se pidio esa carga: sus avisos ya no son de ella.
    replaced: Option<DocumentId>,
    /// Lo que su elemento dice de como se ve (`scrolling`, margenes).
    look: rsm_protocol::FrameLook,
    /// Lo que su elemento concede (`allow`, `allowfullscreen`) a la politica de permisos.
    container: Container,
}

/// Lo que un documento sabe de los marcos de las ventanas ajenas (ver `ToRenderer::FrameTree`).
#[derive(Default, Clone, PartialEq)]
struct TreeView {
    self_index: u32,
    top: Vec<String>,
    parent: Vec<String>,
    children: Vec<(u32, Vec<String>)>,
    same_top: Option<PageId>,
    same_parent: Option<(PageId, u32)>,
    same_siblings: Vec<(u32, PageId)>,
    same_children: Vec<(u32, PageId)>,
    same_grandchildren: Vec<(u32, (u32, PageId))>,
}

/// Paginas del mismo agente que un documento: la superior, la que lo contiene, sus hermanas y
/// las de sus marcos (ver [`Processes::frame_relatives`]).
pub type FrameRelatives = (Option<PageId>, Option<PageId>, Vec<PageId>, Vec<PageId>);

/// Lo que una pagina sabe del arbol: su lugar y sus marcos.
#[derive(Default)]
pub(crate) struct Node {
    /// La pagina es el documento de este marco.
    pub link: Option<FrameId>,
    /// Lo de los formularios de sus marcos (ver `crate::frame_forms`).
    pub(crate) forms: crate::frame_forms::State,
    /// Marcos de su documento.
    pub children: Vec<FrameId>,
    /// Agente de su documento (ver `Processes::agent_for`).
    agent: u64,
    /// Lo ultimo que se le dijo de los marcos de las ventanas ajenas, y para que documento.
    sent_tree: Option<(DocumentId, TreeView)>,
    /// Donde los muestra, segun su compositor.
    placements: Vec<FramePlacement>,
    /// Cabeceras `Content-Security-Policy` de su documento, y las de sus workers de red.
    pub(crate) csp: Vec<String>,
    /// Las de sus `<meta>` (ver `crate::csp::add_meta_policy`).
    pub(crate) meta_csp: Vec<String>,
    pub(crate) workers: crate::csp::Workers,
    /// Ultimo cursor que pidio.
    cursor: Option<Cursor>,
    // --- Solo en la pagina de nivel superior ---
    /// Su contenido con los marcos encima; solo existe si tiene alguno.
    pub composed: Option<Arc<rsm_gfx::Image>>,
    /// Pagina bajo el raton y la que recibio la pulsacion en curso.
    pointer: Option<PageId>,
    capture: Option<PageId>,
    /// El teclado.
    pub(crate) focus: focus::Tab,
    /// Pagina del dialogo abierto.
    pub(crate) dialog: Option<PageId>,
    pub(crate) fullscreen: fullscreen::Tab,
    pub(crate) pointer_lock: pointerlock::Tab,
    /// El usuario silencio la pestana.
    muted: bool,
    /// Pantalla, area de trabajo y ventana de la pestana (ver `ToRenderer::Screen`).
    screen: Option<(Rect, Rect, Rect)>,
    // --- En cualquier pagina ---
    /// Lo ultimo que se le dijo de donde esta el foco, y a que documento.
    told_focus: Option<(DocumentId, FocusAt)>,
    /// Esta sonando.
    pub(crate) audible: bool,
}

impl Node {
    /// Las politicas de su documento: las de sus cabeceras y las de sus `<meta>`.
    pub(crate) fn policies(&self) -> Vec<String> {
        crate::csp::inheritable(&self.csp, &self.meta_csp)
    }
}

pub(crate) enum FrameEv {
    Head(Box<rsm_net::ResponseHead>),
    Data(Vec<u8>),
    Done(rsm_net::BodyTiming),
    Error(rsm_net::NetError),
}

/// De donde sale el documento de un marco. `check`: comprobacion de cada salto (la
/// `form-action` del envio que lo navega).
pub(crate) enum Source {
    Blank,
    Srcdoc(String),
    /// Una URL `blob:` del origen de la pagina, con su contenido (que vive en su renderer).
    Blob {
        url: Url,
        text: String,
    },
    Net {
        url: Url,
        method: String,
        body: Option<rsm_net::Body>,
        content_type: Option<String>,
        check: Option<rsm_net::RedirectCheck>,
    },
}

fn irect(r: &Rect) -> rsm_gfx::IRect {
    rsm_gfx::IRect::new(r.x, r.y, r.width, r.height)
}

fn inside(r: &Rect, x: i32, y: i32) -> bool {
    x >= r.x && y >= r.y && x < r.x.saturating_add(r.width) && y < r.y.saturating_add(r.height)
}

/// Copia `src` (BGRA premultiplicado) sobre `dst` en `at`, dentro de `clip` y fuera de `holes`.
#[allow(clippy::too_many_arguments)]
fn blit(dst: &mut [u8], dw: u32, dh: u32, src: &rsm_gfx::Image, at: (i32, i32), clip: rsm_gfx::IRect, holes: &[rsm_gfx::IRect]) {
    let area =
        rsm_gfx::IRect::new(at.0, at.1, src.width as i32, src.height as i32).intersect(&clip).intersect(&rsm_gfx::IRect::new(0, 0, dw as i32, dh as i32));
    if area.is_empty() {
        return;
    }
    let mut spans: Vec<(i32, i32)> = Vec::with_capacity(8);
    for y in area.y..area.bottom() {
        spans.clear();
        spans.push((area.x, area.right()));
        for h in holes.iter().filter(|h| y >= h.y && y < h.bottom()) {
            let mut next = Vec::with_capacity(spans.len() + 1);
            for &(a, b) in &spans {
                if h.right() <= a || h.x >= b {
                    next.push((a, b));
                    continue;
                }
                if h.x > a {
                    next.push((a, h.x));
                }
                if h.right() < b {
                    next.push((h.right(), b));
                }
            }
            spans = next;
        }
        for &(a, b) in &spans {
            let n = (b - a) as usize * 4;
            let s0 = ((y - at.1) as usize * src.width as usize + (a - at.0) as usize) * 4;
            let d0 = (y as usize * dw as usize + a as usize) * 4;
            let (Some(s), Some(d)) = (src.data.get(s0..s0 + n), dst.get_mut(d0..d0 + n)) else { continue };
            for (sp, dp) in s.as_chunks::<4>().0.iter().zip(d.as_chunks_mut::<4>().0) {
                match sp[3] {
                    255 => dp.copy_from_slice(sp),
                    0 => {}
                    alpha => {
                        let k = 255 - u32::from(alpha);
                        for i in 0..4 {
                            dp[i] = (u32::from(sp[i]) + (u32::from(dp[i]) * k + 127) / 255).min(255) as u8;
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn pump(mut fetch: Fetch, inbox: Arc<crate::inbox::Inbox<HostMsg>>, frame: FrameId, nav: u64, mut log: Option<crate::netlog::Entry>) {
    pump_events(&mut fetch, &inbox, frame, nav, &mut log);
    if let Some(e) = log {
        e.finish();
    }
}

fn pump_events(fetch: &mut Fetch, inbox: &crate::inbox::Inbox<HostMsg>, frame: FrameId, nav: u64, log: &mut Option<crate::netlog::Entry>) {
    let mut sent = 0usize;
    loop {
        let next = fetch.recv();
        if let Some(e) = log.as_mut() {
            match &next {
                Some(Event::Head(h)) => e.response(h),
                Some(Event::Data(d)) => e.data(d.len()),
                Some(Event::Error(rsm_net::NetError::Blocked(r))) => e.blocked(format!("{r:?}")),
                Some(Event::Error(err)) => e.error(err),
                _ => {}
            }
        }
        let ev = match next {
            Some(Event::Head(h)) => FrameEv::Head(h),
            Some(Event::Data(d)) => {
                sent += d.len();
                if sent > MAX_FRAME_DOCUMENT {
                    if let Some(e) = log.as_mut() {
                        e.error("documento demasiado grande");
                    }
                    inbox.push(HostMsg::Frame { frame, nav, ev: FrameEv::Done(Default::default()) });
                    return;
                }
                // La interfaz no debe acumular un documento entero si va mas lenta que la red.
                while inbox.len() > 512 {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                FrameEv::Data(d)
            }
            Some(Event::Progress { .. }) => continue,
            Some(Event::Done { timing, .. }) => FrameEv::Done(timing),
            Some(Event::Error(e)) => FrameEv::Error(e),
            None => return,
        };
        let last = matches!(ev, FrameEv::Done(_) | FrameEv::Error(_));
        inbox.push(HostMsg::Frame { frame, nav, ev });
        if last {
            return;
        }
    }
}

/// A donde va un mensaje de ventana, puerto o `BroadcastChannel`, decidido con el documento que
/// lo manda aun presente.
pub(crate) enum Route {
    /// El destino no esta o el origen no coincide: los datos se descartan.
    Nowhere,
    Frame {
        to: PageId,
        doc: DocumentId,
        source: WindowRef,
        origin: String,
        ports: Vec<(u64, u64)>,
    },
    Port {
        to: PageId,
        doc: DocumentId,
        port: u64,
        ports: Vec<(u64, u64)>,
    },
    Broadcast {
        targets: Vec<(crate::coord::Client, Vec<u32>)>,
    },
    /// El puerto va en un mensaje de service worker que aun espera: se guarda con el.
    Parked {
        from: PageId,
        doc: DocumentId,
        port: u64,
        ports: Vec<(u64, u64)>,
    },
}

impl Processes {
    // ---- consultas del arbol ----

    /// Si `page` es el documento de un marco: la pagina que lo contiene y su numero de orden en ella.
    pub(crate) fn frame_place(&self, page: PageId) -> Option<(PageId, u32)> {
        self.frame_of(page).map(|(_, f)| (f.parent, f.ordinal))
    }

    /// De la carga en curso de `frame`: la pagina que lo contiene, la de su pestana y si va
    /// aislado sin su origen.
    pub(crate) fn frame_loading(&self, frame: FrameId) -> Option<(PageId, PageId, bool)> {
        self.frames.get(&frame).map(|f| (f.parent, f.top, !sandbox::allows(f.loading, sandbox::SAME_ORIGIN)))
    }

    pub(crate) fn frame_of(&self, page: PageId) -> Option<(FrameId, &Frame)> {
        let id = self.pages.get(&page)?.tree.link?;
        Some((id, self.frames.get(&id)?))
    }

    /// Pagina de nivel superior del arbol de `page` (ella misma si lo es).
    pub fn top_of(&self, page: PageId) -> PageId {
        self.frame_of(page).map_or(page, |f| f.1.top)
    }

    fn child_frame(&self, page: PageId, key: u32) -> Option<FrameId> {
        self.pages.get(&page)?.tree.children.iter().copied().find(|f| self.frames.get(f).is_some_and(|x| x.key == key))
    }

    /// Si la pagina contiene marcos: la cache de ida y vuelta no la congela, porque sus marcos
    /// viven en otros procesos que seguirian ejecutando tareas y red.
    pub fn has_frames(&self, top: PageId) -> bool {
        self.pages.get(&top).is_some_and(|p| !p.tree.children.is_empty()) || self.frames.values().any(|f| f.top == top)
    }

    /// Paginas de los marcos de una pestana (diagnostico y pruebas): (pagina, profundidad, URL).
    pub fn frame_pages(&self, top: PageId) -> Vec<(PageId, u8, String)> {
        let mut v: Vec<(PageId, u8, String)> = self
            .frames
            .values()
            .filter(|f| f.top == top)
            .filter_map(|f| {
                let p = f.page?;
                Some((p, f.depth, self.pages.get(&p)?.ctx.as_ref().map_or(String::new(), |c| c.url.as_str().to_string())))
            })
            .collect();
        v.sort();
        v
    }

    /// Origen de los documentos que contienen a `page`, del padre al de nivel superior.
    pub(crate) fn ancestor_origins(&self, mut page: PageId) -> Vec<Origin> {
        let mut out = Vec::new();
        for _ in 0..=limits::MAX_FRAME_DEPTH {
            if let Some(c) = self.pages.get(&page).and_then(|p| p.ctx.as_ref()) {
                out.push(c.origin.clone());
            }
            match self.frame_of(page) {
                Some((_, f)) => page = f.parent,
                None => break,
            }
        }
        out
    }

    /// Esquina del contenido de `page` dentro de la pagina de nivel superior.
    fn origin_in_top(&self, mut page: PageId) -> Option<(i32, i32)> {
        let (mut x, mut y) = (0i32, 0i32);
        for _ in 0..=limits::MAX_FRAME_DEPTH {
            let Some((_, f)) = self.frame_of(page) else { return Some((x, y)) };
            let r = self.pages.get(&f.parent)?.tree.placements.iter().find(|p| p.frame == f.key)?.rect;
            x = x.saturating_add(r.x);
            y = y.saturating_add(r.y);
            page = f.parent;
        }
        None
    }

    /// El documento de `page` es de otro sitio que el de nivel superior o que alguno intermedio.
    pub(crate) fn cross_site(&self, page: PageId) -> bool {
        let Some(ctx) = self.pages.get(&page).and_then(|p| p.ctx.as_ref()) else { return false };
        if self.frame_of(page).is_none() {
            return false;
        }
        let own = Site::from_origin(&ctx.origin);
        ctx.origin.is_opaque() || own != ctx.top_site || self.ancestor_origins(page).iter().skip(1).any(|o| o.is_opaque() || !o.same_site(&ctx.origin))
    }

    // ---- vida de los marcos ----

    /// Se ha pedido cargar otra cosa en el marco: el documento que lo contiene espera su fin.
    fn expect_load(&mut self, id: FrameId) {
        let doc = self.frames.get(&id).and_then(|f| f.page).and_then(|p| self.pages.get(&p)).map(|p| p.doc);
        let until = Instant::now() + self.cfg.frame_load_priority;
        if let Some(f) = self.frames.get_mut(&id) {
            (f.pending_load, f.replaced, f.priority_until) = (true, doc, Some(until));
        }
        self.frame_priority_changed(id);
    }

    /// Vuelve a calcular la prioridad del proceso del marco `id`, si ya tiene uno.
    fn frame_priority_changed(&mut self, id: FrameId) {
        if let Some(host) = self.frames.get(&id).and_then(|f| f.page).and_then(|p| self.pages.get(&p)).map(|p| p.host) {
            self.update_priority(host);
        }
    }

    /// Los marcos que siguen sin cargar pasado su plazo dejan de contar para la prioridad.
    pub(crate) fn expire_frame_priorities(&mut self, now: Instant) {
        let expired: Vec<FrameId> = self.frames.iter().filter(|(_, f)| f.priority_until.is_some_and(|t| now >= t)).map(|(&id, _)| id).collect();
        for id in expired {
            if let Some(f) = self.frames.get_mut(&id) {
                f.priority_until = None;
            }
            self.frame_priority_changed(id);
        }
    }

    fn notify_loaded(&mut self, id: FrameId) {
        self.sw_loaded(crate::service_workers::navigate::Slot::Frame(id));
        let Some(f) = self.frames.get_mut(&id) else { return };
        if !std::mem::take(&mut f.pending_load) {
            return;
        }
        f.priority_until = None;
        let (parent, key) = (f.parent, f.key);
        if let Some(doc) = self.pages.get(&parent).map(|p| p.doc) {
            self.send_page(parent, ToRenderer::FrameLoaded { page: parent, doc, frame: key });
        }
        self.frame_priority_changed(id);
    }

    /// Quita el documento de un marco: su pagina y todo lo que colgaba de ella.
    fn empty_frame(&mut self, id: FrameId) {
        if let Some((_, c)) = self.frames.get_mut(&id).and_then(|f| f.nav.take()) {
            c.cancel();
        }
        self.close_frame_page(id);
    }

    /// Cierra la pagina del marco, sin tocar la navegacion que tenga en curso.
    fn close_frame_page(&mut self, id: FrameId) {
        if let Some(page) = self.frames.get(&id).and_then(|f| f.page) {
            self.fullscreen_lost(page);
        }
        let Some(f) = self.frames.get_mut(&id) else { return };
        if let Some(page) = f.page.take() {
            let (top, parent) = (f.top, f.parent);
            if let Some(p) = self.pages.get_mut(&page) {
                p.tree.link = None;
            }
            self.forget_page(top, page, parent);
            self.close_page(page);
        }
    }

    /// Ninguna pagina de nivel superior debe seguir apuntando a una pagina que se va.
    fn forget_page(&mut self, top: PageId, page: PageId, parent: PageId) {
        if let Some(t) = self.pages.get_mut(&top) {
            for slot in [&mut t.tree.pointer, &mut t.tree.capture, &mut t.tree.dialog] {
                if *slot == Some(page) {
                    *slot = None;
                }
            }
            // El teclado de un marco que se va pasa a quien lo contenia.
            if t.tree.focus.page == Some(page) {
                t.tree.focus.page = (parent != top).then_some(parent);
            }
        }
    }

    fn remove_frame(&mut self, id: FrameId) {
        self.empty_frame(id);
        self.sw.forget_reserved(crate::service_workers::navigate::Slot::Frame(id));
        if let Some(f) = self.frames.remove(&id)
            && let Some(p) = self.pages.get_mut(&f.parent)
        {
            p.tree.children.retain(|c| *c != id);
        }
    }

    /// El documento de `page` cambia o desaparece: sus marcos dejan de existir.
    pub(crate) fn drop_frames(&mut self, page: PageId) {
        let Some(p) = self.pages.get_mut(&page) else { return };
        p.tree.placements.clear();
        for id in std::mem::take(&mut p.tree.children) {
            self.remove_frame(id);
        }
        if let Some(p) = self.pages.get_mut(&page) {
            p.tree.composed = None;
        }
    }

    /// Lo que el resto de la pestana debe saber de una pagina que se va.
    fn leave(&mut self, page: PageId) {
        self.ports.forget(page);
        self.page_clients_gone(page);
        if self.is_frame_page(page) && self.pages.get(&page).is_some_and(|p| p.tree.audible) {
            let mut deferred = std::mem::take(&mut self.deferred);
            self.page_audible(page, false, &mut deferred);
            self.deferred = deferred;
        }
    }

    /// La pagina se cierra: si era el documento de un marco, el marco queda vacio.
    pub(crate) fn page_closing(&mut self, page: PageId) {
        self.drop_frames(page);
        self.leave(page);
        if let Some((id, top, parent)) = self.frame_of(page).map(|f| (f.0, f.1.top, f.1.parent)) {
            if let Some(f) = self.frames.get_mut(&id) {
                f.page = None;
            }
            self.forget_page(top, page, parent);
        }
    }

    /// El renderer de `page` cayo o fue expulsado. Devuelve `true` si era un marco: la
    /// pestana sigue, con el marco vacio.
    pub(crate) fn page_lost(&mut self, page: PageId, reason: &GoneReason, out: &mut Vec<PageEvent>) -> bool {
        self.fullscreen_lost(page);
        self.drop_frames(page);
        self.leave(page);
        let Some((id, top, parent)) = self.frame_of(page).map(|f| (f.0, f.1.top, f.1.parent)) else { return false };
        if let Some(f) = self.frames.get_mut(&id) {
            f.page = None;
            if let Some((_, c)) = f.nav.take() {
                c.cancel();
            }
        }
        self.forget_page(top, page, parent);
        self.sync_frame_trees(top);
        // Solo si se esperaba su carga: un marco ya cargado no vuelve a disparar `load`.
        self.notify_loaded(id);
        if let Some(t) = self.pages.get_mut(&top) {
            // El motivo en la consola: sin el no hay forma de saber por que fallo un marco ajeno.
            let msg = match reason {
                GoneReason::Crashed(code) => crate::strings::frame_lost(*code, false, false),
                GoneReason::OutOfMemory => crate::strings::frame_lost(None, false, true),
                r if *r == hung_reason() => crate::strings::frame_lost(None, true, false),
                _ => crate::strings::FRAME_CRASHED.to_string(),
            };
            push_console(t, msg);
        }
        self.recompose_all(top, out);
        true
    }

    /// Renderers que no responden y solo alojan marcos: se terminan sin preguntar. Los que
    /// alojan alguna pestana siguen el camino normal (aviso al usuario).
    pub(crate) fn only_hosts_frames(&self, host: u32) -> bool {
        self.hosts.get(&host).is_some_and(|h| !h.pages.is_empty() && h.pages.iter().all(|p| self.frame_of(*p).is_some()))
    }

    /// Si el proceso del marco de `page` cuenta como a la vista aunque el marco no se vea, con su
    /// pestana a la vista (con prioridad ociosa y el equipo ocupado tarda segundos en cargar):
    /// mientras carga lo pedido, con un plazo, y siempre si es un documento sin su origen del sitio
    /// de la pestana, que con su origen iria en el proceso de ella.
    pub(crate) fn frame_keeps_priority(&self, page: PageId) -> bool {
        let Some((_, f)) = self.frame_of(page) else { return false };
        if !self.pages.get(&f.top).is_some_and(|t| t.visible) {
            return false;
        }
        let loading = f.priority_until.is_some_and(|t| Instant::now() < t);
        loading || matches!((self.page_key(page), self.page_key(f.top)), (Some(own), Some(tabs)) if own.sandboxed && own.site == tabs.site)
    }

    pub(crate) fn link_frame_page(&mut self, id: FrameId, page: PageId) {
        if let (Some(p), Some(f)) = (self.pages.get_mut(&page), self.frames.get_mut(&id)) {
            (p.tree.link, f.page) = (Some(id), Some(page));
        }
    }

    pub(crate) fn is_frame_page(&self, page: PageId) -> bool {
        self.pages.get(&page).is_some_and(|p| p.tree.link.is_some())
    }

    // ---- navegacion de marcos ----

    #[allow(clippy::too_many_arguments)]
    /// `name`: el nombre del marco y si su elemento lleva `scrolling="no"`.
    pub(crate) fn on_frame_navigate(
        &mut self,
        page: PageId,
        key: u32,
        url: &str,
        srcdoc: Option<String>,
        name: (String, rsm_protocol::FrameLook),
        allow: (String, bool),
        flags: u32,
        policy: ReferrerPolicy,
    ) {
        let (name, look) = name;
        let Some(p) = self.pages.get(&page) else { return };
        let Some(pctx) = p.ctx.as_ref() else { return };
        let parent_origin = pctx.origin.clone();
        let doc = p.doc;
        let (top, depth) = match self.frame_of(page) {
            Some((_, f)) => (f.top, f.depth),
            None => (page, 0),
        };
        // Las efectivas del documento: las de su marco y las de su CSP.
        let parent_flags = self.frame_sandbox(page);
        let known = self.child_frame(page, key);
        let created = known.is_none();
        let id = match known {
            Some(id) => id,
            None => {
                let in_tab = self.frames.values().filter(|f| f.top == top).count();
                let in_doc = p.tree.children.len();
                if u32::from(depth) >= limits::MAX_FRAME_DEPTH || in_tab >= MAX_FRAMES_PER_TAB || in_doc >= limits::MAX_FRAMES_PER_DOCUMENT {
                    if let Some(t) = self.pages.get_mut(&top) {
                        push_console(t, crate::strings::FRAME_LIMIT.to_string());
                    }
                    self.send_page(page, ToRenderer::FrameLoaded { page, doc, frame: key });
                    return;
                }
                let id = self.next_frame;
                self.next_frame = self.next_frame.wrapping_add(1).max(1);
                let ordinal = self.pages.get_mut(&page).map_or(0, |p| p.tree.forms.next_ordinal());
                self.frames.insert(
                    id,
                    Frame {
                        parent: page,
                        key,
                        top,
                        depth: depth + 1,
                        ordinal,
                        name: String::new(),
                        sandbox: 0,
                        loading: 0,
                        referrer_policy: policy,
                        page: None,
                        nav: None,
                        received: 0,
                        pending_load: false,
                        priority_until: None,
                        replaced: None,
                        look,
                        container: Container::default(),
                    },
                );
                if let Some(p) = self.pages.get_mut(&page) {
                    p.tree.children.push(id);
                }
                id
            }
        };
        // Un marco nuevo o con otro nombre cambia lo que las demas ventanas saben del arbol.
        let renamed = self.frames.get(&id).is_some_and(|f| f.name != name);
        let flags = sandbox::inherit(parent_flags, flags);
        // El origen que el elemento pide, al que se refiere `'src'` en `allow`.
        let src = if flags & sandbox::ON != 0 && flags & sandbox::SAME_ORIGIN == 0 {
            Origin::new_opaque()
        } else {
            Url::parse(url).ok().filter(|u| srcdoc.is_none() && u.scheme() != "about").map_or_else(|| parent_origin.clone(), |u| u.origin())
        };
        if let Some(f) = self.frames.get_mut(&id) {
            f.name = name;
            f.look = look;
            f.container = Container::new(&allow.0, allow.1, &parent_origin, &src);
            f.sandbox = flags;
            f.referrer_policy = policy;
        }
        self.expect_load(id);
        if created || renamed {
            self.sync_frame_trees(top);
        }
        let source = match (srcdoc, Url::parse(url)) {
            // El contenido lo da el renderer, como un `srcdoc`; que la URL sea de la pagina lo
            // comprueba el navegador con el origen que conoce de ella.
            (Some(text), Ok(u)) if u.scheme() == "blob" => {
                if !parent_origin.is_opaque() && u.origin().same_origin(&parent_origin) {
                    Source::Blob { url: u, text }
                } else {
                    Source::Blank
                }
            }
            (Some(s), _) => Source::Srcdoc(s),
            (None, Ok(u)) if matches!(u.scheme(), "http" | "https" | "data") => {
                Source::Net { url: u, method: "GET".into(), body: None, content_type: None, check: None }
            }
            _ => Source::Blank,
        };
        self.start_frame_load(id, source, page, false);
    }

    pub(crate) fn on_frame_detach(&mut self, page: PageId, key: u32, out: &mut Vec<PageEvent>) {
        if let Some(id) = self.child_frame(page, key) {
            let top = self.frames.get(&id).map_or(page, |f| f.top);
            if let Some(shown) = self.frames.get(&id).and_then(|f| f.page) {
                self.frame_gone(shown, out);
            }
            self.remove_frame(id);
            self.sync_frame_trees(top);
            self.recompose_all(top, out);
        }
    }

    /// Los documentos cuyo contenido llega con la peticion (`srcdoc` y `blob:`): del origen y con
    /// la politica de quien los contiene.
    fn load_written(&mut self, id: FrameId, url: Url, text: String) {
        let Some((parent, top, policy)) = self.frames.get(&id).map(|f| (f.parent, f.top, f.referrer_policy)) else { return };
        let Some(pp) = self.pages.get(&parent) else { return };
        let Some(pctx) = pp.ctx.as_ref() else { return };
        // La politica de quien lo escribio rige tambien para el: si no, un `srcdoc` inyectado
        // serviria para saltarsela.
        let csp = pp.tree.policies();
        let head = rsm_protocol::ResponseHead {
            url: url.as_str().into(),
            status: 200,
            status_text: "OK".into(),
            content_type: "text/html; charset=utf-8".into(),
            headers: crate::csp::inherited_headers(&csp),
            kind: rsm_protocol::ResponseKind::Basic,
            redirected: false,
        };
        let isolation = Isolation::frame(&pctx.isolation, &url, &rsm_net::Headers::new());
        let ctx = DocContext {
            url,
            origin: pctx.origin.clone(),
            top_site: pctx.top_site.clone(),
            top_origin: pctx.top_origin.clone(),
            address_space: pctx.address_space,
            isolation,
            policy: Default::default(),
            sandbox: 0,
        };
        let headers = rsm_net::Headers::new();
        // Ve de quien lo escribio lo que veria otra direccion: su origen, salvo otra politica.
        let referrer = self.referrer_source(parent).and_then(|u| rsm_net::compute_referrer(Some(&u), &ctx.url, broker::referrer_policy(policy)));
        let Some((page, doc)) = self.commit_frame(id, ctx, &headers, (head, referrer), (crate::timing::no_timing(), 0), csp, true) else {
            self.sync_frame_trees(top);
            return self.notify_loaded(id);
        };
        self.document_data(page, doc, text.as_bytes());
        self.document_end(page, doc, None);
    }

    /// Bloquea la carga de un marco: queda vacio y la consola de la pestana dice por que.
    fn block_frame(&mut self, id: FrameId, url: &str, why: &str) {
        let Some(top) = self.frames.get(&id).map(|f| f.top) else { return };
        self.empty_frame(id);
        self.sync_frame_trees(top);
        if let Some(t) = self.pages.get_mut(&top) {
            let shown: String = url.chars().take(200).collect();
            push_console(t, format!("{}: {shown} ({why})", crate::strings::FRAME_BLOCKED));
        }
        if self.cfg.log_console {
            eprintln!("marco bloqueado: {why}");
        }
        if let Some(l) = &self.cfg.net_log {
            let mut e = l.begin("", url, format!("marco {id:?} (pagina {top:?})"), "Iframe".into());
            e.blocked(format!("marco: {why}"));
            e.finish();
        }
        self.notify_loaded(id);
    }

    /// Lo pedido para el marco no cambia su documento: quien lo contiene deja de esperarlo, sin
    /// `load` en el elemento.
    fn keep_frame(&mut self, id: FrameId) {
        let Some(f) = self.frames.get_mut(&id) else { return };
        if let Some((_, c)) = f.nav.take() {
            c.cancel();
        }
        if !std::mem::take(&mut f.pending_load) {
            return;
        }
        f.priority_until = None;
        let (parent, key) = (f.parent, f.key);
        if let Some(doc) = self.pages.get(&parent).map(|p| p.doc) {
            self.send_page(parent, ToRenderer::FrameKept { page: parent, doc, frame: key });
        }
        self.frame_priority_changed(id);
    }

    /// `stop()` o el boton de parar en `page`: lo que cargaban su marco (si es uno) y los que
    /// contiene se abandona. Con `frame`, solo el de esa clave (`stop()` en su documento en blanco).
    pub(crate) fn stop_frames(&mut self, page: PageId, frame: u32) {
        let children = |s: &Self, p: PageId| s.pages.get(&p).map_or_else(Vec::new, |p| p.tree.children.clone());
        let mut pending = if frame == 0 {
            if let Some(own) = self.frame_of(page).map(|f| f.0) {
                self.keep_frame(own);
            }
            children(self, page)
        } else {
            self.child_frame(page, frame).into_iter().collect()
        };
        while let Some(id) = pending.pop() {
            self.keep_frame(id);
            if let Some(p) = self.frames.get(&id).and_then(|f| f.page) {
                pending.extend(children(self, p));
                self.send_page(p, ToRenderer::Stop { page: p });
            }
        }
    }

    /// El elemento del marco cambio su `sandbox`: rige desde la siguiente carga, la pida quien la
    /// pida; el documento que hay (y la carga que vaya en camino) sigue con el suyo.
    pub(crate) fn on_frame_sandbox(&mut self, page: PageId, key: u32, flags: u32) {
        let inherited = self.frame_sandbox(page);
        if let Some(f) = self.child_frame(page, key).and_then(|id| self.frames.get_mut(&id)) {
            f.sandbox = sandbox::inherit(inherited, flags);
        }
    }

    /// Empieza a cargar `source` en el marco, por encargo del documento de `initiator`.
    /// Carga `source` en el marco `id`; si ya tiene documento, tras su `beforeunload` (ver
    /// `before_unload`).
    fn start_frame_load(&mut self, id: FrameId, source: Source, initiator: PageId, gesture: bool) {
        let sandbox = self.frames.get(&id).map_or(0, |f| f.sandbox);
        if let Some(l) = self.hold_frame_load(before_unload::FrameLoad { id, source, initiator, gesture, sandbox }) {
            self.load_frame_now(l);
        }
    }

    pub(crate) fn load_frame_now(&mut self, l: before_unload::FrameLoad) {
        let before_unload::FrameLoad { id, source, initiator, gesture: user_gesture, sandbox } = l;
        let Some(f) = self.frames.get_mut(&id) else { return };
        if let Some((_, c)) = f.nav.take() {
            c.cancel();
        }
        (f.received, f.loading) = (0, sandbox);
        let (parent, top, policy) = (f.parent, f.top, f.referrer_policy);
        let Some(pp) = self.pages.get(&parent) else { return };
        let Some(pctx) = pp.ctx.as_ref() else { return };
        let net = pp.net.clone();
        match source {
            Source::Blank => {
                self.empty_frame(id);
                self.sync_frame_trees(top);
                self.notify_loaded(id);
            }
            Source::Srcdoc(text) => self.load_written(id, Url::parse("about:srcdoc").expect("valida"), text),
            Source::Blob { url, text } => {
                if !embed::frame_src_allowed(&pp.tree.policies(), &pctx.network_url().unwrap_or_else(|| pctx.url.clone()), &url) {
                    return self.block_frame(id, url.as_str(), "frame-src");
                }
                self.load_written(id, url, text);
            }
            Source::Net { url, method, body, content_type, check } => {
                let Some(ictx) = self.pages.get(&initiator).and_then(|p| p.ctx.as_ref()) else { return };
                // Un documento no se incrusta a si mismo sin fin.
                let mut up = parent;
                let mut seen = 0;
                for _ in 0..=limits::MAX_FRAME_DEPTH {
                    if self.pages.get(&up).and_then(|p| p.ctx.as_ref()).is_some_and(|c| c.url.without_fragment().as_str() == url.without_fragment().as_str()) {
                        seen += 1;
                    }
                    match self.frame_of(up) {
                        Some((_, f)) => up = f.parent,
                        None => break,
                    }
                }
                if seen >= 2 {
                    return self.block_frame(id, url.as_str(), "se contiene a si mismo");
                }
                if !embed::frame_src_allowed(&pp.tree.policies(), &pctx.network_url().unwrap_or_else(|| pctx.url.clone()), &url) {
                    return self.block_frame(id, url.as_str(), "frame-src");
                }
                let mut r = Request::navigate(url.clone());
                r.destination = rsm_net::Destination::Iframe;
                r.initiator = Some(ictx.origin.clone());
                r.initiator_address_space = ictx.address_space;
                r.top_level_site = Some(pctx.top_site.clone());
                r.top_level_origin = Some(pctx.top_origin.clone());
                r.referrer = self.referrer_source(initiator);
                r.referrer_policy = broker::referrer_policy(policy);
                r.user_activated = user_gesture;
                r.redirect_check = check;
                // HTTPS primero tambien aqui: solo se vuelve a HTTP si la pestana ya es HTTP.
                r.allow_http_fallback = self.pages.get(&top).and_then(|p| p.ctx.as_ref()).is_some_and(|c| c.url.scheme() == "http");
                r.allow_local_network = false;
                // Solo GET y POST con los tipos de un formulario: el renderer no elige otra cosa.
                let Some((m, ct, b)) = broker::form_navigation(&method, content_type.as_deref(), body) else {
                    return self.block_frame(id, url.as_str(), "metodo o tipo de la navegacion");
                };
                r.method = m;
                if let Some(b) = b {
                    r.body = b;
                }
                if let Some(ct) = &ct {
                    r.headers.set("content-type", ct);
                }
                let log = self.cfg.net_log.as_ref().map(|l| {
                    let who = format!("marco {id:?} pedido por {initiator:?} {}", ictx.url.as_str().chars().take(300).collect::<String>());
                    let mut e = l.begin(r.method.as_str(), r.url.as_str(), who, "Iframe".into());
                    e.request(&r.headers, r.body.len());
                    e
                });
                self.fetch_frame(id, top, &net.client, r, log);
            }
        }
    }

    /// Pide lo que carga el marco y lo bombea desde su hilo.
    fn fetch_frame(&mut self, id: FrameId, top: PageId, client: &rsm_net::Client, request: Request, log: Option<crate::netlog::Entry>) {
        let url = request.url.clone();
        let fetch = self.fetch_as(Asker::Frame { top, frame: id }, client, request);
        let nav = self.next_doc;
        self.next_doc += 1;
        if let Some(f) = self.frames.get_mut(&id) {
            f.nav = Some((nav, fetch.canceller()));
        }
        let inbox = self.inbox.clone();
        let spawned = std::thread::Builder::new().name("rsm-marco".into()).stack_size(256 << 10).spawn(move || pump(fetch, inbox, id, nav, log));
        if spawned.is_err() {
            self.block_frame(id, url.as_str(), "sin hilos");
        }
    }

    /// El salto siguiente de la navegacion de un marco.
    fn follow_frame_redirect(&mut self, id: FrameId, next: Request) {
        let Some((parent, top)) = self.frames.get(&id).map(|f| (f.parent, f.top)) else { return };
        let Some(client) = self.pages.get(&parent).map(|p| p.net.client.clone()) else { return };
        let log = self.cfg.net_log.as_ref().map(|l| {
            let mut e = l.begin(next.method.as_str(), next.url.as_str(), format!("marco {id:?} redirigido"), "Iframe".into());
            e.request(&next.headers, next.body.len());
            e
        });
        self.fetch_frame(id, top, &client, next, log);
    }

    /// Pone un documento nuevo en el marco: elige proceso, fija lo que el navegador sabe de
    /// el y lo anuncia al renderer. Devuelve su pagina y su documento. `headers`: las de su
    /// respuesta.
    #[allow(clippy::too_many_arguments)]
    fn commit_frame(
        &mut self,
        id: FrameId,
        mut ctx: DocContext,
        headers: &rsm_net::Headers,
        (response, referrer): (rsm_protocol::ResponseHead, Option<String>),
        (navigation, redirects): (rsm_protocol::ResourceTiming, u32),
        csp: Vec<String>,
        inherits_process: bool,
    ) -> Option<(PageId, DocumentId)> {
        let f = self.frames.get(&id)?;
        let (parent, top, depth, name, old, look) = (f.parent, f.top, f.depth, f.name.clone(), f.page, f.look);
        // Las del marco y las de la directiva de CSP de este documento.
        let flags = sandbox::inherit(f.loading, sandbox::from_csp(csp.iter().map(String::as_str)));
        ctx.sandbox = flags;
        let isolated = !sandbox::allows(flags, sandbox::SAME_ORIGIN);
        // Un PDF va en el proceso del visor de la pestana, con origen opaco y sin scripts.
        let pdf = broker::is_pdf_mime(&response.content_type);
        if isolated || pdf {
            ctx.origin = Origin::new_opaque();
        }
        let pp = self.pages.get(&parent)?;
        let parent_url = pp.ctx.as_ref()?.url.clone();
        // La politica de permisos se fija al cargar el documento: la de quien lo contiene, lo
        // que concede su elemento y lo que declara su cabecera.
        let pctx = pp.ctx.as_ref()?;
        ctx.policy = pctx.policy.frame(&pctx.origin, &f.container, &ctx.origin, headers);
        let (net, scale, zoom) = (pp.net.clone(), pp.scale, pp.zoom);
        // El teclado sigue en el marco aunque estrene documento, y lo hecho en el anterior no cuenta.
        let focused = old.is_some_and(|o| self.holds(o, self.focus_page(top)));
        if let Some(old) = old {
            self.forget_use(old);
        }
        // El documento que habia se va, y con el su pantalla completa.
        if let Some(old) = old {
            self.fullscreen_lost(old);
        }
        let mut key = if pdf {
            SiteKey::for_pdf(&ctx.url, &ctx.top_site, net.incognito)
        } else if inherits_process {
            self.page_key(parent)?.clone()
        } else {
            SiteKey::for_frame(&ctx.url, &ctx.top_site, net.incognito)
        };
        // El visor de PDF no ejecuta scripts: su proceso no entra en los grupos aislados.
        if ctx.isolation.cluster && !inherits_process && !pdf {
            key = key.isolate(&ctx.url.origin(), Some(&ctx.top_origin));
        }
        // Sin su origen, aparte de los que lo tienen; tambien el `srcdoc` o el `data:` del proceso
        // de quien lo escribio.
        if !pdf {
            key.sandboxed = isolated;
        }
        if !self.by_key.contains_key(&key) {
            let hosts: std::collections::HashSet<u32> =
                self.frames.values().filter(|f| f.top == top).filter_map(|f| Some(self.pages.get(&f.page?)?.host)).collect();
            if hosts.len() >= self.cfg.frame_processes {
                if !key.sandboxed {
                    return None;
                }
                match self.overflow_key(top, &hosts, &key) {
                    Some(other) => key = other,
                    // El de desborde: uno solo.
                    None if hosts.len() > self.cfg.frame_processes => return None,
                    None => {}
                }
            }
        }
        // Mismo proceso: la pagina del marco sirve para el documento nuevo.
        let page = match old.filter(|o| self.page_key(*o) == Some(&key)) {
            Some(p) => {
                self.drop_frames(p);
                p
            }
            None => {
                let (w, h) = old.and_then(|o| self.pages.get(&o)).map_or(DEFAULT_SIZE, |o| (o.width, o.height));
                let visible = old.and_then(|o| self.pages.get(&o)).is_some_and(|o| o.visible);
                self.close_frame_page(id);
                let page = self.create_page_for(PageOptions { key, net, width: w, height: h, scale, zoom, visible }, Some(id)).ok()?;
                if self.pages.get(&top).is_some_and(|t| t.tree.muted) {
                    self.media.set_page_muted(page, true);
                }
                if let Some((screen, avail, window)) = self.pages.get(&top).and_then(|t| t.tree.screen) {
                    self.send_page(page, ToRenderer::Screen { page, screen, avail, window });
                }
                self.layout_children(parent);
                page
            }
        };
        if focused && let Some(t) = self.pages.get_mut(&top) {
            t.tree.focus.page = Some(page);
        }
        let doc = self.next_doc;
        self.next_doc += 1;
        let scripts_allowed = sandbox::allows(flags, sandbox::SCRIPTS);
        // Lo que decide el usuario sobre scripts sigue al documento de la red; los que no
        // vienen de ella siguen al que los contiene.
        let policy_url = if matches!(ctx.url.scheme(), "http" | "https") { ctx.url.clone() } else { parent_url.clone() };
        let incognito = self.pages.get(&page)?.net.incognito;
        let enabled = scripts_allowed && !pdf && self.scripts.allows_in(&policy_url, incognito);
        self.media.close_page(page);
        self.retire_gl(page);
        // El script del documento que se va puede estar esperando un dialogo.
        self.cancel_dialog(page);
        self.ports.forget(page);
        self.document_clients_gone(page);
        let origin = ctx.origin.serialize();
        let secure =
            ctx.origin.is_potentially_trustworthy() && self.pages.get(&top).and_then(|t| t.ctx.as_ref()).is_some_and(|c| c.origin.is_potentially_trustworthy());
        let base = if ctx.url.scheme() == "about" { parent_url.as_str().to_string() } else { String::new() };
        let cross_before = self.cross_site(page);
        let p = self.pages.get_mut(&page)?;
        self.keepalive.release(p.host, p.net.incognito, &mut p.fetches);
        let old_csp = p.tree.csp.clone();
        p.retired = storage_access::retire(p, cross_before, old_csp, self.cfg.hang_cap);
        p.doc = doc;
        p.pending_edits.clear();
        p.tree.csp = csp;
        p.tree.meta_csp.clear();
        p.ctx = Some(ctx);
        p.tree.forms.new_document();
        p.tree.forms.no_store = crate::frame_forms::no_store(headers);
        let agent = self.agent_for(top, page);
        self.set_agent(page, agent);
        let decided = self.page_permissions(page);
        self.storage_cleared();
        // El `sessionStorage` es el de la pestana.
        let store = self.pages.get(&top).and_then(|t| t.session_storage.clone());
        self.pages.get_mut(&page)?.session_storage = store;
        let p = self.pages.get(&page)?;
        let mut context = self.scripts.context(page, doc, p.ctx.as_ref()?, &p.net, referrer.unwrap_or_default(), 1);
        // Donde las cookies de terceros estan bloqueadas, el documento solo ve y escribe las
        // particionadas; si hay otro sitio por medio, solo las que admiten uso entre sitios.
        let cross = self.cross_site(page);
        let (mut third_party, mut seen) = (false, None);
        if let Some((c, url)) = p.ctx.as_ref().and_then(|c| Some((c, c.network_url()?))) {
            let cc = storage_access::script_cookies(p, c, &url, cross);
            third_party = p.net.client.cookies().blocks(&cc);
            seen = Some(p.net.client.cookies().cookie_header(&cc).unwrap_or_default()).filter(|c| c.len() <= limits::MAX_COOKIE_STRING);
        }
        let opaque = p.ctx.as_ref().is_some_and(|c| c.origin.is_opaque());
        if let ToRenderer::ScriptContext {
            enabled: e,
            cookies_allowed,
            data_blocked,
            cookies,
            time_origin_ms,
            navigation: timing,
            redirects: hops,
            agent: a,
            permissions,
            ..
        } = &mut context
        {
            *permissions = decided;
            *a = agent;
            *hops = redirects;
            *time_origin_ms -= navigation.marks.last().map_or(0, |m| i64::from(*m / 10));
            **timing = navigation;
            *cookies_allowed = enabled && !opaque && !*data_blocked;
            *e = enabled;
            *cookies = seen.filter(|_| *cookies_allowed).unwrap_or_default();
        }
        self.note_data_blocked(page, &context);
        self.frame_document(page, &mut context);
        if let ToRenderer::ScriptContext { enabled: true, session, .. } = &mut context
            && let Some(view) = self.pages.get(&page).and_then(|p| p.session_view())
        {
            **session = view;
        }
        self.send_page(page, context);
        // Los origenes de sus antepasados, del mas cercano a la pestana: solo los pone el navegador.
        let ancestors = self.ancestor_origins(parent).iter().map(Origin::serialize).collect();
        self.send_page(page, ToRenderer::FrameContext { page, doc, tab: top, depth, ancestors, origin, base, name, cookies_blocked: third_party, look });
        self.window_frame_document(page, doc, flags);
        let sent = self.send_page(page, ToRenderer::LoadDocument { page, doc, response, secure_context: secure });
        self.sw_document(page, pdf);
        if self.pages.get(&top).is_some_and(|t| t.background_window) {
            self.send_input(page, InputEvent::Focus { focused: false });
        }
        self.sync_frame_trees(top);
        sent.then_some((page, doc))
    }

    // ---- agentes ----

    /// Agente del documento que `page` acaba de estrenar en la pestana `top`: el de otro documento
    /// vivo de ella con su mismo origen exacto, su mismo `crossOriginIsolated` y en su mismo
    /// proceso, o uno nuevo (su numero de documento). Un origen opaco no comparte con nadie. Solo
    /// cuenta lo que el navegador sabe: el renderer no interviene.
    fn agent_for(&self, top: PageId, page: PageId) -> u64 {
        let Some(p) = self.pages.get(&page) else { return 0 };
        let Some(ctx) = p.ctx.as_ref().filter(|c| !c.origin.is_opaque()) else { return p.doc };
        let isolated = |c: &DocContext| c.isolation.capability(&c.policy);
        std::iter::once(top)
            .chain(self.frames.values().filter(|f| f.top == top).filter_map(|f| f.page))
            .filter(|other| *other != page)
            .find_map(|other| {
                let q = self.pages.get(&other)?;
                let c = q.ctx.as_ref()?;
                let same = q.host == p.host && c.origin.same_origin(&ctx.origin) && isolated(c) == isolated(ctx);
                same.then_some(q.tree.agent)
            })
            .unwrap_or(p.doc)
    }

    pub(crate) fn set_agent(&mut self, page: PageId, agent: u64) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.tree.agent = agent;
        }
    }

    /// Los dos documentos comparten agente.
    fn same_agent(&self, a: PageId, b: PageId) -> bool {
        self.agent_of(a).is_some() && self.agent_of(a) == self.agent_of(b)
    }

    /// Agente del documento de `page` (diagnostico y pruebas).
    pub fn agent_of(&self, page: PageId) -> Option<u64> {
        self.pages.get(&page).filter(|p| p.ctx.is_some()).map(|p| p.tree.agent)
    }

    /// Paginas del mismo agente que se le han dicho a `page` (diagnostico y pruebas).
    pub fn frame_relatives(&self, page: PageId) -> FrameRelatives {
        let Some((_, v)) = self.pages.get(&page).and_then(|p| p.tree.sent_tree.as_ref()) else { return Default::default() };
        let pages = |list: &[(u32, PageId)]| list.iter().map(|x| x.1).collect();
        (v.same_top, v.same_parent.map(|x| x.0), pages(&v.same_siblings), pages(&v.same_children))
    }

    /// Dice a cada pagina de la pestana `top` cuantos marcos tienen las ventanas ajenas que
    /// puede tocar y como se llaman, si ha cambiado desde la ultima vez.
    fn sync_frame_trees(&mut self, top: PageId) {
        let pages: Vec<PageId> = std::iter::once(top).chain(self.frames.values().filter(|f| f.top == top).filter_map(|f| f.page)).collect();
        for page in pages {
            let view = self.tree_view(top, page);
            let Some(p) = self.pages.get_mut(&page).filter(|p| p.ctx.is_some()) else { continue };
            let doc = p.doc;
            let unchanged = match &p.tree.sent_tree {
                Some((d, last)) if *d == doc => *last == view,
                // Un documento nuevo empieza sin saber nada.
                _ => view == TreeView::default(),
            };
            if unchanged {
                continue;
            }
            let TreeView { self_index, top, parent, children, same_top, same_parent, same_siblings, same_children, same_grandchildren } = view.clone();
            let message =
                ToRenderer::FrameTree { page, doc, self_index, top, parent, children, same_top, same_parent, same_siblings, same_children, same_grandchildren };
            // Lo que no sale no se da por dicho: se repite en el siguiente cambio.
            if self.send_page(page, message)
                && let Some(p) = self.pages.get_mut(&page)
            {
                p.tree.sent_tree = Some((doc, view));
            }
        }
        self.sync_focus(top);
    }

    fn tree_view(&self, top: PageId, page: PageId) -> TreeView {
        let kids = |p: PageId| self.pages.get(&p).map_or(&[][..], |p| p.tree.children.as_slice());
        // Un nombre largo lleva datos, no sirve de destino: no viaja en el arbol.
        let target = |f: &Frame| if f.name.len() <= rsm_protocol::limits::MAX_FRAME_NAME { f.name.clone() } else { String::new() };
        let names = |p: PageId| -> Vec<String> { kids(p).iter().map(|c| self.frames.get(c).map_or_else(String::new, target)).collect() };
        let own = self.agent_of(page);
        let same = |p: PageId| p != page && own.is_some() && self.agent_of(p) == own;
        let mut view = TreeView::default();
        if let Some((id, f)) = self.frame_of(page) {
            view.same_top = same(top).then_some(top);
            view.same_parent = same(f.parent).then_some((f.parent, f.key));
            view.top = names(top);
            view.parent = names(f.parent);
            view.self_index = kids(f.parent).iter().position(|c| *c == id).unwrap_or(0) as u32;
            view.same_siblings =
                kids(f.parent).iter().enumerate().filter_map(|(i, c)| Some((i as u32, self.frames.get(c)?.page.filter(|p| same(*p))?))).collect();
        }
        view.children = kids(page).iter().filter_map(|c| self.frames.get(c)).map(|f| (f.key, f.page.map_or_else(Vec::new, names))).collect();
        view.same_children = kids(page).iter().filter_map(|c| self.frames.get(c)).filter_map(|f| Some((f.key, f.page.filter(|p| same(*p))?))).collect();
        // Los nietos del agente, tambien bajo un hijo de otro origen (`frames[0].frames[0]`).
        view.same_grandchildren = kids(page)
            .iter()
            .filter_map(|c| self.frames.get(c))
            .filter_map(|f| Some((f.key, f.page?)))
            .flat_map(|(key, child)| {
                kids(child).iter().enumerate().filter_map(move |(i, c)| Some((key, (i as u32, self.frames.get(c)?.page.filter(|p| same(*p))?))))
            })
            .take(limits::MAX_FRAMES_PER_DOCUMENT)
            .collect();
        view
    }

    pub(crate) fn on_frame_event(&mut self, id: FrameId, nav: u64, ev: FrameEv, out: &mut Vec<PageEvent>) {
        let Some(f) = self.frames.get(&id) else { return };
        if f.nav.as_ref().is_none_or(|n| n.0 != nav) {
            return;
        }
        let (parent, page) = (f.parent, f.page);
        match ev {
            FrameEv::Head(head) => {
                // Una redireccion que la red no sigue sola (service workers): otra vuelta.
                if let Some(next) = head.next {
                    return self.follow_frame_redirect(id, *next);
                }
                // Sin nada que mostrar (204, 205 o una descarga), el marco se queda como estaba.
                let attachment = head.headers.get("content-disposition").is_some_and(|d| d.trim_start().to_ascii_lowercase().starts_with("attachment"));
                if matches!(head.status, 204 | 205) || attachment {
                    return self.keep_frame(id);
                }
                let url = head.url.clone();
                let ancestors = self.ancestor_origins(parent);
                if let Err(why) = embed::embedding_allowed(&head.headers.iter().collect::<Vec<_>>(), &url, &ancestors) {
                    return self.block_frame(id, url.as_str(), why);
                }
                // Tras una redireccion, la politica de quien incrusta vale para el destino final.
                let parent_csp = self.pages.get(&parent).map(|p| p.tree.policies()).unwrap_or_default();
                if head.url_list.len() > 1
                    && !self
                        .pages
                        .get(&parent)
                        .and_then(|p| p.ctx.as_ref())
                        .is_some_and(|c| embed::frame_src_allowed(&parent_csp, &c.network_url().unwrap_or_else(|| c.url.clone()), &url))
                {
                    return self.block_frame(id, url.as_str(), "frame-src");
                }
                let mime = broker::mime_essence(head.headers.get("content-type").unwrap_or(""));
                let pdf = broker::is_pdf_mime(&mime);
                if pdf && !self.scripts.pdf_viewer {
                    return self.block_frame(id, url.as_str(), "visor de PDF desactivado");
                }
                // El visor es un complemento, como en Chrome: rige `object-src` de quien lo
                // incrusta y no se carga en un documento con `sandbox` (ni en un marco con el).
                if pdf {
                    let own = self.pages.get(&parent).and_then(|p| p.ctx.as_ref()).map(|c| c.network_url().unwrap_or_else(|| c.url.clone()));
                    if !own.is_some_and(|own| embed::object_src_allowed(&parent_csp, &own, &url)) {
                        return self.block_frame(id, url.as_str(), "object-src");
                    }
                    if self.frames.get(&id).is_none_or(|f| f.loading & sandbox::ON != 0) {
                        return self.block_frame(id, url.as_str(), "complemento en un documento con sandbox");
                    }
                }
                let shown = mime.is_empty()
                    || pdf
                    || mime == "text/html"
                    || mime == "application/xhtml+xml"
                    || mime.starts_with("text/")
                    || mime.starts_with("image/")
                    || mime == "application/json";
                if !shown {
                    return self.block_frame(id, url.as_str(), "no se puede mostrar en un marco");
                }
                let Some(pctx) = self.pages.get(&parent).and_then(|p| p.ctx.as_ref()) else { return };
                if let Err(e) = rsm_net::isolation::frame_response_allowed(pctx.isolation.coep, &pctx.origin, &url, &head.headers) {
                    return self.block_frame(id, url.as_str(), if e == rsm_net::BlockReason::Coep { "COEP" } else { "CORP" });
                }
                let isolation = Isolation::frame(&pctx.isolation, &url, &head.headers);
                let ctx = DocContext {
                    origin: url.origin(),
                    top_site: pctx.top_site.clone(),
                    top_origin: pctx.top_origin.clone(),
                    address_space: head.address_space,
                    url: url.clone(),
                    isolation,
                    policy: Default::default(),
                    sandbox: 0,
                };
                let mut csp = crate::csp::document_headers(head.headers.get_all("content-security-policy"));
                let mut doc_head = broker::to_document_head(&head);
                // Los documentos `data:` van en el proceso de quien los escribio, con su politica.
                let inherits = url.scheme() == "data" && !pdf;
                if inherits {
                    doc_head.headers.extend(crate::csp::inherited_headers(&parent_csp));
                    doc_head.headers.truncate(limits::MAX_HEADERS);
                    csp = parent_csp;
                }
                let timing = (crate::timing::navigation_timing(&head), crate::timing::redirect_count(&head));
                if self.commit_frame(id, ctx, &head.headers, (doc_head, head.referrer.clone()), timing, csp, inherits).is_none() {
                    self.block_frame(id, url.as_str(), "sin proceso");
                }
                self.recompose_all(self.frames.get(&id).map_or(parent, |f| f.top), out);
            }
            FrameEv::Data(data) => {
                let Some((page, doc)) = page.and_then(|p| Some((p, self.pages.get(&p)?.doc))) else { return };
                if let Some(f) = self.frames.get_mut(&id) {
                    f.received += data.len();
                }
                self.document_data(page, doc, &data);
            }
            FrameEv::Done(timing) => {
                if let Some(f) = self.frames.get_mut(&id) {
                    f.nav = None;
                }
                if let Some((page, doc)) = page.and_then(|p| Some((p, self.pages.get(&p)?.doc))) {
                    self.document_timing(page, doc, &timing);
                    self.document_end(page, doc, None);
                }
            }
            FrameEv::Error(e) => {
                let committed = self.frames.get(&id).is_some_and(|f| f.received > 0 || f.page.is_some() && f.nav.is_some());
                if let Some(f) = self.frames.get_mut(&id) {
                    f.nav = None;
                }
                match page.and_then(|p| Some((p, self.pages.get(&p)?.doc))) {
                    // Cortado a medias: el documento se queda con lo que llego.
                    Some((page, doc)) if committed && self.frames.get(&id).is_some_and(|f| f.received > 0) => {
                        self.document_end(page, doc, Some(NetErrorCode::Failed))
                    }
                    _ => {
                        let why = format!("{e}");
                        self.block_frame(id, "", &why);
                        self.recompose_all(self.frames.get(&id).map_or(parent, |f| f.top), out);
                    }
                }
            }
        }
    }

    /// El documento de un marco cambio de estado de carga: quien lo contiene se entera del fin.
    pub(crate) fn frame_load_state(&mut self, page: PageId, state: LoadState) {
        // El documento que se va puede volver a decir que termino (cargo algo mas) antes de que
        // llegue el nuevo: eso no es el fin de la carga pedida.
        let doc = self.pages.get(&page).map(|p| p.doc);
        if matches!(state, LoadState::Complete | LoadState::Failed)
            && let Some((id, f)) = self.frame_of(page)
            && (f.replaced.is_none() || f.replaced != doc)
        {
            self.notify_loaded(id);
        }
    }

    /// Resuelve una referencia a otra ventana desde `page`. Solo dentro de su mismo arbol.
    pub(crate) fn resolve(&self, page: PageId, w: &WindowRef) -> Option<PageId> {
        let own = self.frame_of(page);
        match w {
            // Solo un documento de la misma pestana que comparte agente con quien lo nombra.
            WindowRef::Member { page: other } => (self.same_agent(page, *other) && self.top_of(*other) == self.top_of(page)).then_some(*other),
            WindowRef::Top {} => Some(own.map_or(page, |f| f.1.top)),
            WindowRef::Parent {} => Some(own.map_or(page, |f| f.1.parent)),
            WindowRef::Child { frame } => self.frames.get(&self.child_frame(page, *frame)?)?.page,
            WindowRef::Frame { id } => {
                let f = self.frames.get(id)?;
                (f.top == self.top_of(page)).then_some(f.page).flatten()
            }
            WindowRef::Named { .. } => self.frames.get(&self.named_frame(page, w)?)?.page,
            WindowRef::Opener {} | WindowRef::Popup { .. } | WindowRef::Window { .. } => self.window_ref_page(page, w),
        }
    }

    /// La direccion de la que sale el `Referer` de lo que pide el documento de `page`: la suya,
    /// o la de quien lo contiene si es un `about:srcdoc` (Referrer Policy, "determine request's
    /// referrer").
    pub(crate) fn referrer_source(&self, mut page: PageId) -> Option<Url> {
        for _ in 0..=limits::MAX_FRAME_DEPTH {
            let url = &self.pages.get(&page)?.ctx.as_ref()?.url;
            if url.as_str() != "about:srcdoc" {
                return Some(url.clone());
            }
            page = self.frame_of(page)?.1.parent;
        }
        None
    }

    /// Ningun otro marco de `holder` se llama `name`.
    fn unique_child_name(&self, holder: PageId, name: &str) -> bool {
        let Some(p) = self.pages.get(&holder) else { return false };
        p.tree.children.iter().filter(|k| self.frames.get(k).is_some_and(|f| f.name == name)).count() == 1
    }

    /// Marco de [`WindowRef::Named`]: el hijo de esa ventana con ese nombre o en esa posicion.
    fn named_frame(&self, page: PageId, w: &WindowRef) -> Option<FrameId> {
        let WindowRef::Named { base, id, index, name } = w else { return None };
        use rsm_protocol::window_base as b;
        let base = match *base {
            b::TOP => WindowRef::Top {},
            b::PARENT => WindowRef::Parent {},
            b::CHILD => WindowRef::Child { frame: *id },
            b::FRAME => WindowRef::Frame { id: *id },
            _ => return None,
        };
        let holder = self.resolve(page, &base)?;
        let kids = &self.pages.get(&holder)?.tree.children;
        if *index != u32::MAX {
            return kids.get(*index as usize).copied();
        }
        kids.iter().copied().find(|k| self.frames.get(k).is_some_and(|f| f.name == *name))
    }

    /// Marco (no pagina) al que apunta una referencia: existe aunque este vacio.
    fn resolve_frame(&self, page: PageId, w: &WindowRef) -> Option<FrameId> {
        match w {
            WindowRef::Child { frame } => self.child_frame(page, *frame),
            // De otra pestana solo si es de una ventana del mismo grupo.
            WindowRef::Frame { id } => {
                self.frames.get(id).filter(|f| f.top == self.top_of(page) || f.page.is_some_and(|p| self.same_group(page, p))).map(|_| *id)
            }
            WindowRef::Opener {} | WindowRef::Popup { .. } | WindowRef::Window { .. } => self.window_frame_ref(page, w),
            WindowRef::Parent {} => self.frame_of(self.frame_of(page)?.1.parent).map(|f| f.0),
            WindowRef::Top {} => None,
            WindowRef::Named { .. } => self.named_frame(page, w),
            WindowRef::Member { .. } => self.frame_of(self.resolve(page, w)?).map(|f| f.0),
        }
    }

    /// `postMessage` entre ventanas. El origen que ve el destino es el que el navegador
    /// conoce del remitente, y el destino solo lo recibe si su origen es el exigido.
    pub(crate) fn on_post_message(&mut self, page: PageId, target: &WindowRef, target_origin: &str, data: Bytes, ports: &[(u64, u64)], credit: Option<Credit>) {
        let route = self.post_route(page, target, target_origin, ports);
        let Some(sender) = self.pages.get(&page).map(|p| p.host) else { return };
        self.send_route(sender, route, data, credit);
    }

    /// Mensaje para un puerto que esta en otra ventana. Solo llega si el navegador dio ese
    /// puerto (o su par) a `page`.
    pub(crate) fn on_port_message(&mut self, page: PageId, port: u64, data: Bytes, ports: &[(u64, u64)], credit: Option<Credit>) {
        let route = self.port_route(page, port, ports);
        let Some(sender) = self.pages.get(&page).map(|p| p.host) else { return };
        self.send_route(sender, route, data, credit);
    }

    /// A donde va un `postMessage` del documento actual de `page`. Los puertos que lleva cambian
    /// de manos ya.
    pub(crate) fn post_route(&mut self, page: PageId, target: &WindowRef, target_origin: &str, ports: &[(u64, u64)]) -> Route {
        let Some(to) = self.resolve(page, target) else { return Route::Nowhere };
        // Si esta en otra ventana, como la conoce el destino.
        let other = self.window_source(page, to);
        let (Some(from), Some(dest)) = (self.pages.get(&page).and_then(|p| p.ctx.as_ref()), self.pages.get(&to)) else { return Route::Nowhere };
        let Some(dctx) = dest.ctx.as_ref() else { return Route::Nowhere };
        if target_origin != "*" {
            let wanted = Url::parse(target_origin).map(|u| u.origin());
            if !wanted.is_ok_and(|o| !o.is_opaque() && o.same_origin(&dctx.origin)) {
                return Route::Nowhere;
            }
        }
        // Como ve el destino a quien se lo envia.
        let sender = self.frame_of(page);
        let source = match (sender, self.frame_of(to)) {
            (_, Some((_, t))) if t.parent == page => WindowRef::Parent {},
            (None, _) => WindowRef::Top {},
            (Some((_, s)), _) if s.parent == to => WindowRef::Child { frame: s.key },
            // Un hermano con un nombre que no repite ningun otro: por su nombre, como lo busca
            // el destino en `parent.frames`.
            (Some((_, s)), Some((_, t)))
                if s.parent == t.parent
                    && !s.name.is_empty()
                    && s.name.len() <= rsm_protocol::limits::MAX_FRAME_NAME
                    && self.unique_child_name(s.parent, &s.name) =>
            {
                WindowRef::Named { base: rsm_protocol::window_base::PARENT, id: 0, index: u32::MAX, name: s.name.clone() }
            }
            (Some((id, _)), _) => WindowRef::Frame { id },
        };
        // De otra pestana, como la conoce el destino.
        let source = other.unwrap_or(source);
        // Dentro del agente el destino alcanza al documento que envia: lo nombra por su pagina.
        let source = if self.same_agent(page, to) { WindowRef::Member { page } } else { source };
        let (doc, origin) = (dest.doc, from.origin.serialize());
        let Some(ports) = self.ports.translate(page, to, ports) else { return Route::Nowhere };
        Route::Frame { to, doc, source, origin, ports }
    }

    pub(crate) fn port_route(&mut self, page: PageId, port: u64, ports: &[(u64, u64)]) -> Route {
        if let Some(doc) = self.pages.get(&page).map(|p| p.doc).filter(|&d| self.sw.parked_ports.holds(page, d, port)) {
            return Route::Parked { from: page, doc, port, ports: ports.to_vec() };
        }
        let Some((to, port)) = self.ports.target(page, port) else { return Route::Nowhere };
        let Some(doc) = self.pages.get(&to).map(|p| p.doc) else { return Route::Nowhere };
        let Some(ports) = self.ports.translate(page, to, ports) else { return Route::Nowhere };
        Route::Port { to, doc, port, ports }
    }

    /// Entrega lo que mando el proceso `sender` a donde se decidio.
    pub(crate) fn send_route(&mut self, sender: u32, route: Route, data: Bytes, credit: Option<Credit>) {
        match route {
            Route::Nowhere => {}
            Route::Frame { to, doc, source, origin, ports } => {
                self.send_message_from(sender, to, data, credit, |data| ToRenderer::FrameMessage { page: to, doc, source, origin, data, ports });
            }
            Route::Port { to, doc, port, ports } => {
                self.send_message_from(sender, to, data, credit, |data| ToRenderer::PortMessage { page: to, doc, port, data, ports });
            }
            Route::Parked { from, doc, port, ports } => {
                let message = crate::service_workers::ports::Held { sender, port, data, ports, credit };
                // Anunciado cuando su puerto esperaba y llegado cuando ya se entrego.
                if let Some(m) = self.sw.parked_ports.hold(from, doc, message)
                    && self.pages.get(&from).is_some_and(|p| p.doc == doc)
                {
                    let route = self.port_route(from, m.port, &m.ports);
                    self.send_route(m.sender, route, m.data, m.credit);
                }
            }
            Route::Broadcast { targets } => {
                self.coord.post(sender, targets, data.0, credit.map(|c| std::sync::Arc::new(c) as crate::coord::Held));
                self.deliver_coord();
            }
        }
    }

    // ---- sonido ----

    /// Una pagina empezo a sonar o callo: quien suena, para el usuario, es la pestana.
    pub(crate) fn page_audible(&mut self, page: PageId, audible: bool, out: &mut Vec<PageEvent>) {
        let top = self.top_of(page);
        let was = self.tab_audible(top);
        if let Some(p) = self.pages.get_mut(&page) {
            p.tree.audible = audible;
            let host = p.host;
            self.update_priority(host);
        }
        let is = self.tab_audible(top);
        if was != is {
            if is {
                self.tab_sounded(top);
            }
            out.push(PageEvent::Audible { page: top, audible: is });
        }
    }

    fn tab_audible(&self, top: PageId) -> bool {
        let sounds = |p: PageId| self.pages.get(&p).is_some_and(|p| p.tree.audible);
        sounds(top) || self.frames.values().filter(|f| f.top == top).filter_map(|f| f.page).any(sounds)
    }

    /// La pagina de la pestana `top` y las de sus marcos, y si el usuario la silencio.
    pub(crate) fn tab_frames_muted(&self, top: PageId) -> Option<(bool, impl Iterator<Item = PageId>)> {
        let muted = self.pages.get(&top)?.tree.muted;
        Some((muted, std::iter::once(top).chain(self.frames.values().filter(move |f| f.top == top).filter_map(|f| f.page))))
    }

    /// Silencia una pestana entera, con sus marcos presentes y futuros.
    pub fn set_tab_muted(&mut self, top: PageId, muted: bool) {
        if let Some(t) = self.pages.get_mut(&top) {
            t.tree.muted = muted;
        }
        self.media.set_page_muted(top, muted);
        for p in self.frames.values().filter(|f| f.top == top).filter_map(|f| f.page) {
            self.media.set_page_muted(p, muted);
        }
    }

    /// Pantalla, area de trabajo y ventana de una pestana, en pixeles fisicos de pantalla: van a
    /// su pagina y a todos sus marcos, presentes y futuros, para que todos vean las mismas. Solo
    /// se envian si cambian. Lo que el renderer no admitiria (una ventana minimizada esta en
    /// (-32000, -32000)) no se envia: se quedan con lo ultimo que vieron.
    pub fn set_tab_screen(&mut self, top: PageId, screen: Rect, avail: Rect, window: Rect) {
        if !(screen.is_sane() && avail.is_sane() && window.is_sane()) {
            return;
        }
        let now = Some((screen, avail, window));
        let Some(t) = self.pages.get_mut(&top).filter(|t| t.tree.screen != now) else { return };
        t.tree.screen = now;
        let frames: Vec<PageId> = self.frames.values().filter(|f| f.top == top).filter_map(|f| f.page).collect();
        for page in std::iter::once(top).chain(frames) {
            self.send_page(page, ToRenderer::Screen { page, screen, avail, window });
        }
    }

    /// El elemento de un marco perdio su caja o la recupero.
    pub(crate) fn on_frame_rendered(&mut self, page: PageId, key: u32, rendered: bool) {
        if let Some(child) = self.child_frame(page, key).and_then(|f| self.frames.get(&f)?.page) {
            self.send_page(child, ToRenderer::FrameRendered { page: child, rendered });
        }
    }

    pub(crate) fn frame_page(&self, frame: FrameId) -> Option<PageId> {
        self.frames.get(&frame)?.page
    }

    pub(crate) fn frame_id(&self, page: PageId) -> Option<FrameId> {
        self.frame_of(page).map(|f| f.0)
    }

    pub(crate) fn find_named(&self, top: PageId, name: &str) -> Option<FrameId> {
        let mut ids: Vec<FrameId> = self.frames.iter().filter(|(_, f)| f.top == top && f.name == name).map(|(id, _)| *id).collect();
        ids.sort_unstable();
        ids.first().copied()
    }

    /// `page` es `ancestor` o esta dentro de alguno de sus marcos.
    pub(crate) fn page_within(&self, mut page: PageId, ancestor: PageId) -> bool {
        for _ in 0..=limits::MAX_FRAME_DEPTH {
            if page == ancestor {
                return true;
            }
            match self.frame_of(page) {
                Some((_, f)) => page = f.parent,
                None => return false,
            }
        }
        false
    }

    /// Navegacion de un marco pedida por su propio documento (`location`, enlaces, envios).
    pub(crate) fn navigate_own_frame(&mut self, page: PageId, source: Source, gesture: bool) {
        let Some((id, _)) = self.frame_of(page) else { return };
        self.expect_load(id);
        self.start_frame_load(id, source, page, gesture);
    }

    /// Navegacion de otra ventana, por referencia o por nombre.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn on_navigate_frame(
        &mut self,
        page: PageId,
        window: Option<WindowRef>,
        name: &str,
        url: &str,
        method: String,
        body: Option<rsm_net::Body>,
        content_type: Option<String>,
        (arrived_gesture, user_gesture, replace, form, opener, referrer_policy): (Option<bool>, bool, bool, bool, bool, ReferrerPolicy),
        out: &mut Vec<PageEvent>,
    ) {
        let Ok(url) = Url::parse(url) else { return };
        let Some(p) = self.pages.get(&page) else { return };
        let Some(ctx) = p.ctx.as_ref() else { return };
        // Solo un formulario navega con POST: aunque el renderer no lo marque, lo es.
        let method = method.to_ascii_uppercase();
        let form = form || method == "POST";
        let form_check = crate::csp::form_action(form, &p.tree.policies(), &url, ctx);
        let gesture = user_gesture && arrived_gesture.unwrap_or_else(|| p.last_input.is_some_and(|t| t.elapsed() < self.cfg.user_activation));
        let (initiator, referrer) = (ctx.origin.clone(), self.referrer_source(page).unwrap_or_else(|| ctx.url.clone()));
        let own = self.frame_of(page).map(|f| f.0);
        let top = self.top_of(page);
        let flags = self.frame_sandbox(page);
        if !matches!(method.as_str(), "GET" | "POST") {
            return;
        }
        // Destino: la pestana entera (`None`) o un marco.
        enum To {
            Tab,
            Frame(FrameId),
            NewTab,
            Window(u32),
        }
        let to = match &window {
            Some(WindowRef::Top {}) => To::Tab,
            Some(w @ (WindowRef::Opener {} | WindowRef::Popup { .. } | WindowRef::Window { .. })) => match self.window_refs(page, w) {
                Some(w) => To::Window(w),
                None => match self.window_frame_ref(page, w) {
                    Some(f) => To::Frame(f),
                    None => return,
                },
            },
            Some(w) => match self.resolve_frame(page, w) {
                Some(f) => To::Frame(f),
                None if matches!(w, WindowRef::Parent {}) => To::Tab,
                // La pestana, nombrada por el documento de arriba del agente.
                None if matches!(w, WindowRef::Member { .. }) && self.resolve(page, w) == Some(top) => To::Tab,
                None => return,
            },
            None if name.eq_ignore_ascii_case("_top") => To::Tab,
            None if name.eq_ignore_ascii_case("_parent") => match own.and_then(|o| self.frames.get(&o)).and_then(|f| self.frame_of(f.parent)) {
                Some((f, _)) => To::Frame(f),
                None => To::Tab,
            },
            None => match self.find_named(top, name) {
                Some(f) => To::Frame(f),
                None => To::NewTab,
            },
        };
        let blocked = |s: &mut Self, why: &str| {
            if let Some(t) = s.pages.get_mut(&top) {
                push_console(t, format!("{}: {why}", crate::strings::NAV_BLOCKED_FRAME));
            }
        };
        let Ok(check) = form_check else { return blocked(self, "CSP form-action") };
        if form && !sandbox::allows(flags, sandbox::FORMS) {
            return blocked(self, "sandbox sin allow-forms");
        }
        match to {
            To::Tab | To::NewTab => {
                if !matches!(url.scheme(), "http" | "https") {
                    return;
                }
                let new_tab = matches!(to, To::NewTab);
                let named = (new_tab && opener).then(|| self.named_window(page, name)).flatten().filter(|w| self.may_navigate(page, *w));
                if new_tab && named.is_none() {
                    if !sandbox::allows(flags, sandbox::POPUPS) {
                        return blocked(self, "sandbox sin allow-popups");
                    }
                    let unblocked = self.cfg.popups_without_gesture;
                    if !unblocked
                        && self.pages.get_mut(&page).filter(|p| gesture && p.popup_input != p.last_input).map(|p| p.popup_input = p.last_input).is_none()
                    {
                        out.push(PageEvent::PopupBlocked { page: top, url, sandbox: sandbox::inherited_by_popup(flags) });
                        return;
                    }
                } else if !new_tab && own.is_some() {
                    // Un marco solo saca a la pestana de su pagina si su sandbox lo permite y,
                    // siendo de otro origen, si el usuario acaba de actuar en el.
                    let by_user = flags & sandbox::TOP_NAVIGATION_BY_USER != 0 && gesture;
                    if !(sandbox::allows(flags, sandbox::TOP_NAVIGATION) || by_user) {
                        return blocked(self, "sandbox sin allow-top-navigation");
                    }
                    let same = self.pages.get(&top).and_then(|t| t.ctx.as_ref()).is_some_and(|t| t.origin.same_origin(&initiator));
                    if !same && !gesture {
                        return blocked(self, "un marco de otro origen sin gesto del usuario no puede navegar la pestana");
                    }
                }
                let nav = PageNavigation {
                    url,
                    initiator,
                    referrer,
                    referrer_policy: broker::referrer_policy(referrer_policy),
                    body: if method == "POST" { body } else { None },
                    method,
                    content_type,
                    disposition: if new_tab { Disposition::NewForegroundTab } else { Disposition::CurrentTab },
                    user_gesture: gesture,
                    replace,
                    form_check: check,
                    sandbox: flags,
                };
                if let Some(window) = named {
                    let nav = Box::new(PageNavigation { disposition: Disposition::CurrentTab, ..nav });
                    out.push(PageEvent::Window { page: top, window, nav: Some(nav), features: None });
                } else if new_tab {
                    self.open_window(page, name, !opener, Some(nav), None, out);
                } else {
                    out.push(PageEvent::Navigate { page: top, nav: Box::new(nav) });
                }
            }
            To::Window(window) => {
                if !matches!(url.scheme(), "http" | "https") {
                    return;
                }
                if !self.may_navigate(page, window) {
                    return blocked(self, "la ventana no es de quien la quiere navegar");
                }
                let nav = PageNavigation {
                    url,
                    initiator,
                    referrer,
                    referrer_policy: broker::referrer_policy(referrer_policy),
                    body: if method == "POST" { body } else { None },
                    method,
                    content_type,
                    disposition: Disposition::CurrentTab,
                    user_gesture: gesture,
                    replace,
                    form_check: check,
                    sandbox: flags,
                };
                out.push(PageEvent::Window { page: top, window, nav: Some(Box::new(nav)), features: None });
            }
            To::Frame(id) => {
                let Some(f) = self.frames.get(&id) else { return };
                // Puede navegarlo quien lo contiene (a cualquier nivel), el mismo, o un
                // documento del mismo origen que el que muestra o que quien lo contiene. Uno
                // aislado, solo a si mismo y a los que contiene.
                let target_origin = f.page.and_then(|p| self.pages.get(&p)).and_then(|p| p.ctx.as_ref()).map(|c| c.origin.clone());
                let parent_origin = self.pages.get(&f.parent).and_then(|p| p.ctx.as_ref()).map(|c| c.origin.clone());
                let same = |o: &Option<Origin>| o.as_ref().is_some_and(|o| o.same_origin(&initiator));
                let beside = flags & sandbox::ON == 0 && (same(&target_origin) || same(&parent_origin));
                let allowed = self.page_within(f.parent, page) || f.page == Some(page) || beside;
                if !allowed {
                    return blocked(self, "el marco no es de quien lo quiere navegar");
                }
                let source = match url.scheme() {
                    "http" | "https" | "data" => Source::Net { url, body: if method == "POST" { body } else { None }, method, content_type, check },
                    "about" => Source::Blank,
                    _ => return,
                };
                self.expect_load(id);
                self.start_frame_load(id, source, page, gesture);
            }
        }
    }

    // ---- pintado ----

    pub(crate) fn on_placements(&mut self, page: PageId, frames: Vec<FramePlacement>, out: &mut Vec<PageEvent>) {
        let top = self.top_of(page);
        let Some((tw, th)) = self.pages.get(&top).map(|t| (t.width, t.height)) else { return };
        let Some(p) = self.pages.get_mut(&page) else { return };
        let old = std::mem::replace(&mut p.tree.placements, frames.clone());
        self.layout_children(page);
        // Se repinta donde estaban y donde quedan.
        let Some((ox, oy)) = self.origin_in_top(page) else { return };
        let mut damage: Vec<Rect> = Vec::new();
        for x in old.iter().chain(frames.iter()) {
            let moved = old.iter().find(|o| o.frame == x.frame) != frames.iter().find(|n| n.frame == x.frame);
            if moved && let Some(r) = Rect::new(x.rect.x.saturating_add(ox), x.rect.y.saturating_add(oy), x.rect.width, x.rect.height).clip(tw, th) {
                damage.push(r);
            }
        }
        if !damage.is_empty() {
            if damage.len() > limits::MAX_DAMAGE_RECTS / 2 {
                damage = vec![Rect::new(0, 0, tw as i32, th as i32)];
            }
            self.recompose(top, &damage);
            out.push(PageEvent::Frame { page: top, damage });
        }
    }

    /// Da a las paginas de los marcos de `page` el tamano y la visibilidad que les toca segun
    /// donde los coloca su documento.
    fn layout_children(&mut self, page: PageId) {
        let top = self.top_of(page);
        let Some((tw, th, tvisible, scale)) = self.pages.get(&top).map(|t| (t.width, t.height, t.visible, t.scale)) else { return };
        let Some(p) = self.pages.get(&page) else { return };
        let (frames, children) = (p.tree.placements.clone(), p.tree.children.clone());
        let (max_w, max_h) = (tw.saturating_mul(MAX_SIDE_RATIO).min(rsm_protocol::MAX_SIDE), th.saturating_mul(MAX_SIDE_RATIO).min(rsm_protocol::MAX_SIDE));
        let budget = u64::from(tw) * u64::from(th) * MAX_AREA_RATIO;
        // Lo que ya ocupan los marcos de los demas documentos de la pestana.
        let mut used: u64 = self
            .frames
            .values()
            .filter(|f| f.top == top && f.parent != page)
            .filter_map(|f| self.pages.get(&f.page?))
            .map(|p| u64::from(p.width) * u64::from(p.height))
            .sum();
        for id in children {
            let Some(f) = self.frames.get(&id) else { continue };
            let Some(child) = f.page else { continue };
            let place = frames.iter().find(|x| x.frame == f.key);
            let mut shown = place.is_some_and(|x| x.clip.width > 0 && x.clip.height > 0) && tvisible;
            if let Some(x) = place {
                let (w, h) = ((x.rect.width.max(1) as u32).min(max_w.max(1)), (x.rect.height.max(1) as u32).min(max_h.max(1)));
                let area = u64::from(w) * u64::from(h);
                if used + area <= budget {
                    used += area;
                    self.resize(child, w, h, scale);
                } else {
                    shown = false;
                }
            }
            self.set_visible(child, shown);
        }
    }

    fn has_frame_pages(&self, top: PageId) -> bool {
        self.frames.values().any(|f| f.top == top && f.page.is_some())
    }

    fn recompose_all(&mut self, top: PageId, out: &mut Vec<PageEvent>) {
        let Some((w, h)) = self.pages.get(&top).map(|t| (t.width, t.height)) else { return };
        if self.pages.get(&top).is_some_and(|t| t.tree.composed.is_none()) && !self.has_frame_pages(top) {
            return;
        }
        let full = vec![Rect::new(0, 0, w as i32, h as i32)];
        self.recompose(top, &full);
        out.push(PageEvent::Frame { page: top, damage: full });
    }

    /// Rehace `damage` en la imagen compuesta de la pestana: su contenido y, encima, los marcos.
    fn recompose(&mut self, top: PageId, damage: &[Rect]) {
        let Some(t) = self.pages.get_mut(&top) else { return };
        let Some(content) = t.content.clone() else {
            t.tree.composed = None;
            return;
        };
        let (w, h) = (content.width, content.height);
        let mut composed = match t.tree.composed.take().filter(|c| c.width == w && c.height == h) {
            Some(c) => c,
            None => {
                if !self.has_frame_pages(top) {
                    return;
                }
                // Imagen nueva: hay que rehacerla entera.
                let Some(c) = rsm_gfx::Image::new(w, h, content.data.to_vec()) else { return };
                let full = [Rect::new(0, 0, w as i32, h as i32)];
                let mut c = c;
                self.paint_frames(top, image_bytes_mut(&mut c), w, h, &full);
                if let Some(t) = self.pages.get_mut(&top) {
                    t.tree.composed = Some(c);
                }
                return;
            }
        };
        if !self.has_frame_pages(top) {
            // Ya no queda ningun marco con contenido: vuelve a valer el de la pagina.
            return;
        }
        {
            let dst = image_bytes_mut(&mut composed);
            let stride = w as usize * 4;
            for r in damage.iter().filter_map(|r| r.clip(w, h)) {
                for y in r.y..r.y + r.height {
                    let off = y as usize * stride + r.x as usize * 4;
                    let len = r.width as usize * 4;
                    if let (Some(d), Some(s)) = (dst.get_mut(off..off + len), content.data.get(off..off + len)) {
                        d.copy_from_slice(s);
                    }
                }
            }
            self.paint_frames(top, dst, w, h, damage);
        }
        if let Some(t) = self.pages.get_mut(&top) {
            t.tree.composed = Some(composed);
        }
    }

    fn paint_frames(&self, top: PageId, dst: &mut [u8], w: u32, h: u32, damage: &[Rect]) {
        for r in damage.iter().filter_map(|r| r.clip(w, h)) {
            self.paint_children(top, dst, w, h, (0, 0), irect(&r), &[], 0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_children(&self, page: PageId, dst: &mut [u8], w: u32, h: u32, at: (i32, i32), clip: rsm_gfx::IRect, holes: &[rsm_gfx::IRect], depth: u32) {
        let Some(p) = self.pages.get(&page) else { return };
        if depth > limits::MAX_FRAME_DEPTH {
            return;
        }
        for place in &p.tree.placements {
            let Some(child) = self.child_frame(page, place.frame).and_then(|f| self.frames.get(&f)?.page) else { continue };
            let Some(cp) = self.pages.get(&child) else { continue };
            let origin = (at.0.saturating_add(place.rect.x), at.1.saturating_add(place.rect.y));
            let area = irect(&place.clip).translate(at.0, at.1).intersect(&clip);
            if area.is_empty() {
                continue;
            }
            let mut all: Vec<rsm_gfx::IRect> = holes.to_vec();
            all.extend(place.covers.iter().map(|c| irect(c).translate(at.0, at.1)));
            if let Some(img) = &cp.content {
                blit(dst, w, h, img, origin, area, &all);
            }
            self.paint_children(child, dst, w, h, origin, area, &all, depth + 1);
        }
    }

    /// Un renderer entrego pixeles nuevos de `page` en `rects`. Devuelve el evento para la
    /// interfaz, que siempre habla de la pagina de nivel superior.
    pub(crate) fn frame_painted(&mut self, page: PageId, rects: Vec<Rect>, out: &mut Vec<PageEvent>) {
        let top = self.top_of(page);
        if top == page {
            if self.pages.get(&page).is_some_and(|p| p.tree.composed.is_some() || !p.tree.children.is_empty()) {
                self.recompose(top, &rects);
            }
            out.push(PageEvent::Frame { page, damage: rects });
            return;
        }
        let Some((ox, oy)) = self.origin_in_top(page) else { return };
        let Some((tw, th)) = self.pages.get(&top).map(|t| (t.width, t.height)) else { return };
        let damage: Vec<Rect> =
            rects.iter().filter_map(|r| Rect::new(r.x.saturating_add(ox), r.y.saturating_add(oy), r.width, r.height).clip(tw, th)).collect();
        if damage.is_empty() {
            return;
        }
        self.recompose(top, &damage);
        out.push(PageEvent::Frame { page: top, damage });
    }

    /// La pestana cambio de tamano, escala, zoom o visibilidad: sus marcos la siguen.
    pub(crate) fn tab_changed(&mut self, top: PageId) {
        let Some(t) = self.pages.get(&top) else { return };
        if t.tree.link.is_some() || t.tree.children.is_empty() {
            return;
        }
        let (visible, zoom, scale) = (t.visible, t.zoom, t.scale);
        let pages: Vec<(PageId, bool)> = self
            .frames
            .values()
            .filter(|f| f.top == top)
            .filter_map(|f| {
                let placed = self.pages.get(&f.parent)?.tree.placements.iter().any(|x| x.frame == f.key && x.clip.width > 0 && x.clip.height > 0);
                Some((f.page?, placed))
            })
            .collect();
        for (p, placed) in pages {
            let Some(c) = self.pages.get(&p) else { continue };
            let (w, h, was_zoom) = (c.width, c.height, c.zoom);
            self.set_visible(p, visible && placed);
            // Tambien la del que sigue sin verse: ver [`Self::frame_keeps_priority`].
            if let Some(host) = self.pages.get(&p).map(|c| c.host) {
                self.update_priority(host);
            }
            if was_zoom != zoom {
                if let Some(c) = self.pages.get_mut(&p) {
                    c.zoom = zoom;
                }
                self.send_page(p, ToRenderer::Zoom { page: p, factor: zoom });
            }
            self.resize(p, w, h, scale);
        }
        if let Some(t) = self.pages.get_mut(&top) {
            // El tamano pudo cambiar: la imagen compuesta se rehace con el proximo fotograma.
            if t.tree.composed.as_ref().is_some_and(|c| t.content.as_ref().is_none_or(|x| x.width != c.width || x.height != c.height)) {
                t.tree.composed = None;
            }
        }
    }

    // ---- entrada ----

    /// Pagina que el usuario ve en el punto (`x`, `y`) de la pestana: el marco mas profundo
    /// que no esta recortado ni tapado ahi por quien lo contiene.
    pub fn page_at(&self, top: PageId, x: i32, y: i32) -> (PageId, (i32, i32)) {
        let (mut page, mut at) = (top, (0i32, 0i32));
        for _ in 0..=limits::MAX_FRAME_DEPTH {
            let Some(p) = self.pages.get(&page) else { break };
            let (lx, ly) = (x - at.0, y - at.1);
            let hit = p.tree.placements.iter().rev().find_map(|pl| {
                let child = self.frames.get(&self.child_frame(page, pl.frame)?)?.page?;
                (inside(&pl.clip, lx, ly) && inside(&pl.rect, lx, ly) && !pl.covers.iter().any(|c| inside(c, lx, ly))).then_some((child, pl.rect))
            });
            match hit {
                Some((child, r)) => {
                    page = child;
                    at = (at.0.saturating_add(r.x), at.1.saturating_add(r.y));
                }
                None => break,
            }
        }
        (page, at)
    }

    /// Reparte la entrada de la pestana entre su pagina y sus marcos. Devuelve `false` si la
    /// pestana no tiene marcos y el evento sigue el camino de siempre.
    pub(crate) fn route_input(&mut self, top: PageId, event: &InputEvent, out: &mut Vec<PageEvent>) -> bool {
        let Some(t) = self.pages.get(&top) else { return false };
        if t.tree.link.is_some() || (t.tree.children.is_empty() && t.tree.focus.page.is_none() && t.tree.pointer.is_none() && t.tree.capture.is_none()) {
            return false;
        }
        let (pointer, capture) = (t.tree.pointer.unwrap_or(top), t.tree.capture);
        let t_lock = t.tree.pointer_lock.owner;
        let shift = |s: &Self, page: PageId, x: i32, y: i32| s.origin_in_top(page).map_or((x, y), |o| (x - o.0, y - o.1));
        let enter = |s: &mut Self, page: PageId, out: &mut Vec<PageEvent>| {
            if page != pointer {
                s.send_input(pointer, InputEvent::MouseLeave {});
                if let Some(t) = s.pages.get_mut(&top) {
                    t.tree.pointer = Some(page);
                }
                // El cursor y el enlace bajo el raton son los de la pagina nueva.
                let cursor = s.pages.get(&page).and_then(|p| p.tree.cursor).unwrap_or(Cursor::Arrow);
                out.push(PageEvent::Cursor { page: top, cursor });
                out.push(PageEvent::HoverLink { page: top, url: None });
            }
        };
        // Con el puntero bloqueado todo el raton es del documento que lo tiene.
        if let Some(owner) = t_lock
            && matches!(
                event,
                InputEvent::MouseMotion { .. }
                    | InputEvent::MouseMove { .. }
                    | InputEvent::MouseDown { .. }
                    | InputEvent::MouseUp { .. }
                    | InputEvent::Wheel { .. }
            )
        {
            self.send_user_input(owner, event.clone());
            return true;
        }
        match event.clone() {
            InputEvent::MouseMove { x, y, buttons, mods } => {
                let page = capture.unwrap_or_else(|| self.page_at(top, x, y).0);
                enter(self, page, out);
                let (x, y) = shift(self, page, x, y);
                self.send_user_input(page, InputEvent::MouseMove { x, y, buttons, mods });
            }
            InputEvent::MouseDown { button, x, y, clicks, mods } => {
                let page = self.page_at(top, x, y).0;
                enter(self, page, out);
                if let Some(t) = self.pages.get_mut(&top) {
                    t.tree.capture = Some(page);
                }
                self.move_focus(top, page, out);
                let (x, y) = shift(self, page, x, y);
                self.send_user_input(page, InputEvent::MouseDown { button, x, y, clicks, mods });
            }
            InputEvent::MouseUp { button, x, y, mods } => {
                let page = capture.unwrap_or_else(|| self.page_at(top, x, y).0);
                if let Some(t) = self.pages.get_mut(&top) {
                    t.tree.capture = None;
                }
                let (x, y) = shift(self, page, x, y);
                self.send_user_input(page, InputEvent::MouseUp { button, x, y, mods });
            }
            InputEvent::MouseLeave {} => {
                if let Some(t) = self.pages.get_mut(&top) {
                    t.tree.pointer = None;
                }
                self.send_user_input(pointer, InputEvent::MouseLeave {});
            }
            InputEvent::Wheel { x, y, dx, dy, precise, mods } => {
                let page = self.page_at(top, x, y).0;
                let (x, y) = shift(self, page, x, y);
                self.send_user_input(page, InputEvent::Wheel { x, y, dx, dy, precise, mods });
            }
            other => self.route_keys(top, other),
        }
        true
    }

    /// Pagina que recibe las ordenes de edicion y el teclado de la pestana.
    pub(crate) fn focus_page(&self, top: PageId) -> PageId {
        self.pages.get(&top).and_then(|t| t.tree.focus.page).filter(|p| self.pages.contains_key(p)).unwrap_or(top)
    }

    pub(crate) fn pointer_page(&self, top: PageId) -> PageId {
        self.pages.get(&top).and_then(|t| t.tree.pointer).unwrap_or(top)
    }

    pub(crate) fn note_cursor(&mut self, page: PageId, cursor: Cursor) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.tree.cursor = Some(cursor);
        }
    }

    pub(crate) fn set_dialog_owner(&mut self, top: PageId, page: Option<PageId>) -> Option<PageId> {
        let t = self.pages.get_mut(&top)?;
        std::mem::replace(&mut t.tree.dialog, page)
    }

    /// Banderas `sandbox` efectivas del documento de `page`, sea o no un marco.
    pub(crate) fn frame_sandbox(&self, page: PageId) -> u32 {
        self.pages.get(&page).and_then(|p| p.ctx.as_ref()).map_or(0, |c| c.sandbox)
    }

    pub(crate) fn set_csp(&mut self, page: PageId, csp: Vec<String>) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.tree.csp = csp;
            p.tree.meta_csp.clear();
        }
    }

    /// Traslada un punto del contenido de `page` al de la pestana.
    pub(crate) fn to_top(&self, page: PageId, x: i32, y: i32) -> (i32, i32) {
        self.origin_in_top(page).map_or((x, y), |o| (x.saturating_add(o.0), y.saturating_add(o.1)))
    }

    /// Recarga el documento de un marco (`location.reload()` dentro de el).
    pub(crate) fn reload_frame(&mut self, page: PageId) {
        let Some(url) = self.pages.get(&page).and_then(|p| p.ctx.as_ref()).map(|c| c.url.clone()) else { return };
        if matches!(url.scheme(), "http" | "https" | "data") {
            self.navigate_own_frame(page, Source::Net { url, method: "GET".into(), body: None, content_type: None, check: None }, false);
        }
    }
}

/// Motivo con el que se termina un renderer que solo aloja marcos y no responde.
pub(crate) fn hung_reason() -> GoneReason {
    GoneReason::Killed(crate::strings::FRAME_HUNG.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(w: u32, h: u32, px: [u8; 4]) -> Arc<rsm_gfx::Image> {
        rsm_gfx::Image::new(w, h, px.repeat((w * h) as usize)).unwrap()
    }

    #[test]
    fn blit_respects_clip_and_covers() {
        let mut dst = [10u8, 10, 10, 255].repeat(8 * 4);
        let src = image(4, 4, [200, 0, 0, 255]);
        // Marco en (2,0), recortado a las columnas 2..5 y tapado en la fila 1.
        blit(&mut dst, 8, 4, &src, (2, 0), rsm_gfx::IRect::new(2, 0, 3, 4), &[rsm_gfx::IRect::new(0, 1, 8, 1)]);
        let px = |d: &[u8], x: usize, y: usize| d[(y * 8 + x) * 4];
        assert_eq!((px(&dst, 1, 0), px(&dst, 2, 0), px(&dst, 4, 0), px(&dst, 5, 0)), (10, 200, 200, 10));
        assert_eq!((px(&dst, 2, 1), px(&dst, 4, 1)), (10, 10), "lo que el documento pinta encima no se pisa");
        assert_eq!(px(&dst, 3, 3), 200);
        // Fuera de la imagen de destino no se escribe.
        blit(&mut dst, 8, 4, &src, (6, 2), rsm_gfx::IRect::new(-50, -50, 500, 500), &[]);
        assert_eq!((px(&dst, 7, 3), px(&dst, 5, 3)), (200, 10));
    }

    #[test]
    fn blit_blends_transparent_frames() {
        let mut dst = [100u8, 100, 100, 255].repeat(4);
        // Mitad transparente, premultiplicado; y un pixel del todo transparente.
        let src = rsm_gfx::Image::new(2, 2, [[50, 0, 0, 128], [0, 0, 0, 0], [255, 255, 255, 255], [0, 0, 0, 0]].concat()).unwrap();
        blit(&mut dst, 2, 2, &src, (0, 0), rsm_gfx::IRect::new(0, 0, 2, 2), &[]);
        assert_eq!(&dst[0..4], &[100, 50, 50, 255]);
        assert_eq!(&dst[4..8], &[100, 100, 100, 255], "un marco sin fondo deja ver la pagina");
        assert_eq!(&dst[8..12], &[255, 255, 255, 255]);
    }
}
