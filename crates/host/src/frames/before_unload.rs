//! `beforeunload` antes de dejar un documento: por lo que hace el usuario con la pestana (barra
//! de direcciones, historial, recargar, cerrar) y por lo que empieza la propia pagina. Como en
//! Chrome, la pagina solo consigue que el navegador pregunte si el documento que pide confirmar
//! tiene activacion del usuario, y nunca retiene: sus oyentes tienen un plazo en el renderer y
//! aqui se espera a cada renderer [`WAIT`], o algo mas si no ha tenido turno (ver `hang`).
//!
//! Lo que deja toda la pestana (incluido lo que pide la pagina para ella: `location`, enlaces,
//! formularios, `history`, recargar) lo decide la interfaz con [`Processes::before_unload`]. La
//! carga de un marco ya existente (el marco que navega, el que navega su padre o cualquiera por su
//! nombre, `src`, recargar el marco) espera aqui: `beforeunload` en el marco y sus marcos, y si
//! hay que preguntar, la interfaz lo hace y contesta con [`Processes::frame_leave_answer`].
//!
//! La activacion la decide el navegador con la entrada que el mismo entrego, y solo cuenta la del
//! documento actual de cada pagina (no la de uno anterior). Como en Chrome (medido): la de un
//! documento vale tambien para los que lo contienen y para los de su mismo origen en la pestana;
//! un clic en la pagina no activa a un marco de otro origen. Un marco aislado sin
//! `allow-modals` nunca pide.
//!
//! Mientras se espera su respuesta, lo que el documento intenta (dialogos, permisos,
//! navegaciones) no sale: tampoco lo deja salir el renderer.
//!
//! La misma ida y vuelta recoge lo escrito en los formularios cuando quien deja el documento es la
//! interfaz ([`Processes::before_unload_by_user`]): el renderer lo cuenta antes de contestar.

use crate::frames::Source;
use crate::hang::{self, Silence};
use crate::host::{PageEvent, Processes};
use rsm_protocol::{DocumentId, FrameId, PageId, ToRenderer, limits, sandbox};
use std::time::{Duration, Instant};

/// Lo que se espera a un renderer que tiene turno (ver [`Silence::hung`]).
pub(crate) const WAIT: Duration = Duration::from_secs(1);

/// Carga de un marco a la espera de su `beforeunload` (los argumentos de `start_frame_load`).
pub(crate) struct FrameLoad {
    pub id: FrameId,
    pub source: Source,
    pub initiator: PageId,
    pub gesture: bool,
    /// Las banderas `sandbox` de quien lo pidio, fijadas al recibirlo.
    pub sandbox: u32,
}

/// Que se hace al saber si preguntar.
enum Then {
    /// Lo decide la interfaz (la pestana entera).
    App,
    /// La carga de un marco.
    Frame(Box<FrameLoad>),
}

struct Pending {
    top: PageId,
    request: u32,
    /// Documentos cuya respuesta se espera y aun no llego, cuanto se lleva esperando a cada uno
    /// y si su respuesta puede pedir confirmacion (con oyentes y activacion). A los demas solo se
    /// les espera por lo escrito en sus formularios.
    waiting: Vec<(PageId, DocumentId, Silence, bool)>,
    then: Then,
}

#[derive(Default)]
pub(crate) struct BeforeUnload {
    next: u32,
    pending: Vec<Pending>,
    /// Cargas de marcos cuya pregunta esta ante el usuario, por pestana (una como mucho).
    asked: Vec<(PageId, FrameLoad)>,
}

impl BeforeUnload {
    /// Se espera la respuesta de esta pagina.
    pub(crate) fn waiting(&self, page: PageId) -> bool {
        self.pending.iter().any(|p| p.waiting.iter().any(|w| w.0 == page))
    }
}

impl Processes {
    /// El documento de la pestana `top` se va a dejar: `beforeunload` en sus documentos (y los de
    /// sus marcos) con oyentes. Devuelve `true` si hay que esperar a [`PageEvent::BeforeUnload`],
    /// que dira si preguntar; `false`, seguir ya. Una pregunta anterior de la misma pestana
    /// (tambien la de la carga de un marco) queda sin efecto.
    pub fn before_unload(&mut self, top: PageId) -> bool {
        self.leave_tab(top, false)
    }

    /// Como [`Processes::before_unload`], cuando quien deja el documento es la interfaz (barra de
    /// direcciones, recargar, cerrar): ademas espera a que los documentos a la vista que el usuario
    /// ha tocado cuenten lo escrito en sus formularios (los ocultos ya lo contaron al ocultarse).
    pub fn before_unload_by_user(&mut self, top: PageId) -> bool {
        self.leave_tab(top, true)
    }

    fn leave_tab(&mut self, top: PageId, forms: bool) -> bool {
        self.leave.pending.retain(|p| p.top != top);
        self.leave.asked.retain(|a| a.0 != top);
        let pages = self.tab_pages(top);
        self.ask_pages(top, &pages, &pages, forms, Then::App).is_none()
    }

    /// La carga `l` de un marco que ya tiene documento: `beforeunload` en el y en sus marcos.
    /// Devuelve la carga si puede seguir ya; si no, queda aqui hasta saber si preguntar.
    pub(crate) fn hold_frame_load(&mut self, l: FrameLoad) -> Option<FrameLoad> {
        let Some(f) = self.frames.get(&l.id) else { return Some(l) };
        let (top, root) = (f.top, f.page);
        if root.is_none() || self.leave.asked.iter().any(|a| a.0 == top) {
            // Sin documento no hay a quien preguntar; con la pregunta de otro marco delante, no
            // se encadena otra: la carga sigue sin preguntar.
            return Some(l);
        }
        self.leave.pending.retain(|p| !matches!(&p.then, Then::Frame(x) if x.id == l.id));
        let tab = self.tab_pages(top);
        let sub: Vec<PageId> = tab.iter().copied().filter(|&p| self.in_frame(p, l.id)).collect();
        self.ask_pages(top, &tab, &sub, false, Then::Frame(Box::new(l))).map(|t| match t {
            Then::Frame(l) => *l,
            Then::App => unreachable!("se paso una carga"),
        })
    }

    /// La pagina de la pestana y las de todos sus marcos.
    pub(crate) fn tab_pages(&self, top: PageId) -> Vec<PageId> {
        std::iter::once(top).chain(self.frames.values().filter(|f| f.top == top).filter_map(|f| f.page)).collect()
    }

    /// `page` es el documento del marco `id` o esta dentro de el.
    fn in_frame(&self, page: PageId, id: FrameId) -> bool {
        let mut x = page;
        for _ in 0..=limits::MAX_FRAME_DEPTH {
            let Some((f, frame)) = self.frame_of(x) else { return false };
            if f == id {
                return true;
            }
            x = frame.parent;
        }
        false
    }

    /// Envia `beforeunload` a los documentos de `pages` con oyentes y, con `forms`, a los que
    /// puedan tener algo escrito sin contar; la activacion se mira en toda la pestana (`tab`).
    /// Devuelve `then` si no hay que esperar a nadie.
    fn ask_pages(&mut self, top: PageId, tab: &[PageId], pages: &[PageId], forms: bool, then: Then) -> Option<Then> {
        let active = self.activated_in(tab);
        self.leave.next = self.leave.next.wrapping_add(1).max(1);
        let request = self.leave.next;
        let mut waiting = Vec::new();
        for &page in pages {
            let Some(p) = self.pages.get(&page) else { continue };
            let (doc, listens) = (p.doc, p.before_unload == Some(p.doc));
            let typed = forms && p.visible && p.activated == Some(p.doc);
            if !listens && !typed {
                continue;
            }
            self.send_page(page, ToRenderer::BeforeUnload { page, request });
            let asks = listens && active.contains(&page) && sandbox::allows(self.frame_sandbox(page), sandbox::MODALS);
            if asks || typed {
                waiting.push((page, doc, Silence::new(Instant::now()), asks));
            }
        }
        if waiting.is_empty() {
            return Some(then);
        }
        self.leave.pending.push(Pending { top, request, waiting, then });
        None
    }

    /// Paginas de `pages` (una pestana) con activacion de su documento actual.
    fn activated_in(&self, pages: &[PageId]) -> Vec<PageId> {
        let origin = |id: PageId| self.pages.get(&id).and_then(|p| p.ctx.as_ref()).map(|c| c.origin.clone()).filter(|o| !o.is_opaque());
        let mut out = Vec::new();
        for &a in pages.iter().filter(|id| self.pages.get(id).is_some_and(|p| p.activated == Some(p.doc))) {
            out.push(a);
            let mut x = a;
            for _ in 0..=limits::MAX_FRAME_DEPTH {
                let Some((_, f)) = self.frame_of(x) else { break };
                x = f.parent;
                out.push(x);
            }
            if let Some(o) = origin(a) {
                out.extend(pages.iter().copied().filter(|&q| origin(q).as_ref() == Some(&o)));
            }
        }
        out
    }

    /// Respuesta del documento `doc` de `page` (ya comprobado que es de su renderer). Solo
    /// cuenta si se esperaba.
    pub(crate) fn before_unload_reply(&mut self, page: PageId, doc: DocumentId, request: u32, wants: bool, out: &mut Vec<PageEvent>) {
        let Some(i) = self.leave.pending.iter().position(|p| p.request == request && p.waiting.iter().any(|w| (w.0, w.1) == (page, doc))) else { return };
        let p = &mut self.leave.pending[i];
        let wants = wants && p.waiting.iter().any(|w| w.0 == page && w.3);
        p.waiting.retain(|w| w.0 != page);
        if wants || p.waiting.is_empty() {
            let p = self.leave.pending.remove(i);
            self.before_unload_done(p, wants, out);
        }
    }

    /// Las preguntas fuera de plazo, o sin nadie de quien esperar (paginas cerradas, caidas o que
    /// cambiaron de documento): se sigue sin preguntar.
    pub(crate) fn before_unload_expired(&mut self, out: &mut Vec<PageEvent>) {
        if self.leave.pending.is_empty() {
            return;
        }
        let now = Instant::now();
        let asking = self.hosts_in_dialog();
        let (pages, hosts) = (&self.pages, &self.hosts);
        let mut done = Vec::new();
        let mut i = 0;
        while i < self.leave.pending.len() {
            let p = &mut self.leave.pending[i];
            p.waiting.retain_mut(|(page, doc, silence, asks)| {
                let Some(s) = pages.get(page).filter(|s| s.doc == *doc) else { return false };
                silence.look(now, hosts.get(&s.host).and_then(|h| hang::cpu(&h.process)));
                // Con un dialogo abierto no puede contestar hasta que lo cierre el usuario: basta
                // el plazo.
                // Por los formularios solos no se retiene mas que el plazo: quien cierra una pagina
                // que no contesta no espera.
                !if asking.contains(&s.host) || !*asks { silence.overdue(WAIT) } else { silence.hung(WAIT) }
            });
            if p.waiting.is_empty() {
                done.push(self.leave.pending.remove(i));
            } else {
                i += 1;
            }
        }
        for p in done {
            self.before_unload_done(p, false, out);
        }
    }

    /// Ya se sabe si preguntar (`ask`).
    fn before_unload_done(&mut self, p: Pending, ask: bool, out: &mut Vec<PageEvent>) {
        match p.then {
            Then::App => out.push(PageEvent::BeforeUnload { page: p.top, ask, frame: false }),
            Then::Frame(l) if !ask || !self.pages.contains_key(&p.top) => self.load_frame_now(*l),
            Then::Frame(l) => {
                self.leave.asked.retain(|a| a.0 != p.top);
                self.leave.asked.push((p.top, *l));
                out.push(PageEvent::BeforeUnload { page: p.top, ask: true, frame: true });
            }
        }
    }

    /// El usuario contesto a la pregunta por la carga de un marco de la pestana `top`: `go`,
    /// seguir con ella.
    pub fn frame_leave_answer(&mut self, top: PageId, go: bool) {
        let Some(i) = self.leave.asked.iter().position(|a| a.0 == top) else { return };
        let (_, l) = self.leave.asked.remove(i);
        if go {
            self.load_frame_now(l);
        }
    }

    /// Olvida lo pendiente de la pestana `top` (cerrada o caida).
    pub(crate) fn forget_before_unload(&mut self, top: PageId) {
        self.leave.pending.retain(|p| p.top != top);
        self.leave.asked.retain(|a| a.0 != top);
    }
}
