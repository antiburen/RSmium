//! Antes de dejar un documento, el navegador pregunta a la pagina (`Processes::before_unload`):
//! si su documento pide confirmar y tiene activacion del usuario, el navegador muestra su propio
//! dialogo, con texto fijo. Pasa por aqui lo que hace el usuario (barra de direcciones,
//! historial, recargar, cerrar la pestana o la ventana, salir del navegador) y lo que la propia
//! pagina pide para la pestana entera (`location`, enlaces, formularios, `history`, recargar) y lo
//! que otra ventana pide para ella (navegarla por su nombre o su `location`, o cerrarla).
//! La carga de un marco la retiene el anfitrion, y aqui solo se pregunta.
//!
//! Uno por pestana: mientras esta, otra accion del usuario sobre ella espera a la respuesta, lo
//! que pida la pagina se descarta y sus dialogos tambien. Al cerrar una ventana o salir del
//! navegador se pregunta pestana a pestana, y la que pregunta se pone delante; si el usuario se
//! queda, no se cierra nada.
//!
//! Chrome deja que una pagina vuelva a preguntar enseguida tras quedarse el usuario (medido); aqui
//! no: tras quedarse, lo que pida la pagina sale sin preguntar hasta que el usuario vuelva a
//! tocarla. Asi una pagina no puede encadenar dialogos sin una accion suya entre medias. Lo que
//! pida otra ventana, en cambio, se descarta: no decide ella sobre lo que el usuario no quiso
//! perder.

use crate::app::App;
use crate::app::cmd::Cmd;
use crate::app::tab::{self, Internal, Transition, View};
use crate::app::window::Focus;
use crate::host::{PageEvent, PageNavigation};
use crate::strings as s;
use rsm_protocol::{DialogKind, DocumentId};
use rsm_sys::window::EventLoop;
use rsm_url::Url;

/// Lo que espera a `beforeunload`.
#[derive(Debug, Clone)]
pub enum Leave {
    /// Una orden del usuario.
    Cmd(Cmd),
    /// Lo que pidio la pagina para la pestana, desde ese documento de la pagina de arriba.
    Page(Box<PageEvent>, Option<DocumentId>),
    /// Lo que pide para esta pestana la de `from`: navegarla (`nav`) o cerrarla; `doc` es el
    /// documento que habia al pedirlo.
    Window { from: u64, nav: Option<Box<PageNavigation>>, doc: Option<DocumentId> },
    /// La carga de un marco, que retiene el anfitrion.
    Frame,
}

impl Leave {
    /// La provoco la pagina.
    fn by_page(&self) -> bool {
        matches!(self, Leave::Page(..) | Leave::Window { .. } | Leave::Frame)
    }

    /// Recarga el documento.
    fn reloads(&self) -> bool {
        matches!(self, Leave::Cmd(Cmd::Reload | Cmd::HardReload)) || matches!(self, Leave::Page(e, _) if matches!(**e, PageEvent::Reload { .. }))
    }
}

impl App {
    /// Si `c` deja el documento de una pestana y hay que preguntar antes: queda pendiente y
    /// devuelve `true`. Cerrar la ventana y salir tambien se resuelven aqui.
    pub(super) fn leave_first(&mut self, el: &EventLoop, w: usize, c: &Cmd) -> bool {
        let active = self.windows[w].active;
        // Atras o adelante sin donde ir no deja nada.
        let tab = &self.windows[w].tabs[active];
        if (matches!(c, Cmd::Back) && !tab.can_back()) || (matches!(c, Cmd::Forward) && !tab.can_forward()) {
            return false;
        }
        let t = match c {
            Cmd::Go(_, false) | Cmd::OpenUrl(_) | Cmd::Home | Cmd::Back | Cmd::Forward | Cmd::Reload | Cmd::HardReload | Cmd::CloseTab(None) => active,
            Cmd::CloseTab(Some(i)) if *i < self.windows[w].tabs.len() => *i,
            Cmd::CloseWindow => return self.close_window_asking(w, 0),
            Cmd::Exit => return self.quit_asking(el, 0, 0),
            _ => return false,
        };
        self.leave_asks(w, t, Leave::Cmd(c.clone()))
    }

    /// Pregunta a la pestana `t` antes de `l`; `true` si hay que esperar.
    fn leave_asks(&mut self, w: usize, t: usize, l: Leave) -> bool {
        // Lo que el script de la pagina estuviera preguntando se cancela ya: no puede contestar a
        // `beforeunload` mientras espera.
        self.drop_dialog(w, t);
        let tab = &mut self.windows[w].tabs[t];
        if tab.dialog.as_ref().is_some_and(|d| d.kind == DialogKind::BeforeUnload) {
            return true;
        }
        // La pregunta en curso por otra orden del usuario vale para esta: preguntar otra vez
        // reiniciaria su plazo y, insistiendo, una pagina que no contesta no se cerraria nunca.
        if matches!((&tab.leaving, &l), (Some(Leave::Cmd(_)), Leave::Cmd(_))) {
            tab.leaving = Some(l);
            return true;
        }
        let Some(page) = tab.page.filter(|_| matches!(tab.view, View::Web)) else { return false };
        // Si es el usuario quien lo deja, lo escrito en sus formularios aun puede no haber llegado
        // (la pagina lo cuenta a ritmo): se espera a que lo cuente.
        let waits = if l.by_page() { self.s.procs.before_unload(page) } else { self.s.procs.before_unload_by_user(page) };
        if !waits {
            self.windows[w].tabs[t].leaving = None;
            return false;
        }
        self.windows[w].tabs[t].leaving = Some(l);
        true
    }

    /// La pagina de la pestana `t` pide algo que la deja (`e`): `true` si no hay que hacerlo ya
    /// (espera a `beforeunload`, o se descarta).
    pub(super) fn page_leave_asks(&mut self, w: usize, t: usize, e: &PageEvent) -> bool {
        let tab = &mut self.windows[w].tabs[t];
        if tab.dialog.as_ref().is_some_and(|d| d.kind == DialogKind::BeforeUnload) {
            return true;
        }
        match &mut tab.leaving {
            // Lo que pidio el usuario manda.
            Some(Leave::Cmd(_) | Leave::Window { .. } | Leave::Frame) => return true,
            // La pregunta en curso vale para la ultima peticion de la pagina.
            Some(Leave::Page(old, _)) => {
                **old = e.clone();
                return true;
            }
            None => {}
        }
        let doc = tab.page.and_then(|p| self.s.procs.page_doc(p));
        self.leave_asks(w, t, Leave::Page(Box::new(e.clone()), doc))
    }

    /// La pestana `from` quiere navegar la `t` con `nav`, o cerrarla (tambien la propia, con
    /// `close()`): `true` si no hay que hacerlo ya (espera a `beforeunload`, o se descarta).
    pub(super) fn window_leave_asks(&mut self, w: usize, t: usize, from: u64, nav: Option<&PageNavigation>) -> bool {
        let tab = &mut self.windows[w].tabs[t];
        if tab.dialog.as_ref().is_some_and(|d| d.kind == DialogKind::BeforeUnload) {
            return true;
        }
        let nav = nav.cloned().map(Box::new);
        match &mut tab.leaving {
            // La pregunta en curso vale para la ultima peticion.
            Some(Leave::Window { from: old_from, nav: old, .. }) => {
                (*old_from, *old) = (from, nav);
                return true;
            }
            Some(_) => return true,
            None => {}
        }
        let doc = tab.page.and_then(|p| self.s.procs.page_doc(p));
        self.leave_asks(w, t, Leave::Window { from, nav, doc })
    }

    /// Cierra la ventana preguntando antes a sus pestanas desde `from`, en orden.
    pub(super) fn close_window_asking(&mut self, w: usize, from: usize) -> bool {
        for t in from..self.windows[w].tabs.len() {
            if self.leave_asks(w, t, Leave::Cmd(Cmd::CloseWindow)) {
                return true;
            }
        }
        self.close_window(w);
        if self.windows.is_empty() {
            self.exiting = true;
        }
        true
    }

    /// Sale del navegador preguntando antes a todas las pestanas desde la `t` de la ventana `w`,
    /// en orden. Hasta que todas lo dejan, no se cierra nada.
    fn quit_asking(&mut self, _el: &EventLoop, w: usize, t: usize) -> bool {
        for wi in w..self.windows.len() {
            let from = if wi == w { t } else { 0 };
            for ti in from..self.windows[wi].tabs.len() {
                if self.leave_asks(wi, ti, Leave::Cmd(Cmd::Exit)) {
                    return true;
                }
            }
        }
        self.quit_now();
        true
    }

    /// Sale ya.
    pub(super) fn quit_now(&mut self) {
        self.save();
        self.exiting = true;
    }

    /// Lo que se pidio, ya sin preguntar, en la pestana `t`.
    fn leave_now(&mut self, el: &EventLoop, w: usize, t: usize, l: Leave) {
        let c = match l {
            Leave::Cmd(c) => c,
            Leave::Page(e, doc) => {
                // Solo si sigue el documento que lo pidio.
                let tab = &self.windows[w].tabs[t];
                if tab.page.is_some_and(|p| self.s.procs.page_doc(p) == doc && doc.is_some()) {
                    self.leave_replay = true;
                    self.on_page_event(el, *e);
                    self.leave_replay = false;
                }
                return;
            }
            Leave::Window { from, nav, doc } => {
                // Solo si sigue el documento al que se le pregunto.
                let tab = &self.windows[w].tabs[t];
                if tab.page.is_some_and(|p| self.s.procs.page_doc(p) == doc && doc.is_some()) {
                    match nav {
                        Some(nav) => {
                            let from = self.find_tab(from).unwrap_or((w, t));
                            self.page_navigate(el, from, *nav, Some((w, t)));
                        }
                        None => self.close_tab(w, t),
                    }
                }
                return;
            }
            Leave::Frame => return,
        };
        match c {
            Cmd::Go(text, _) => self.go(w, t, &text),
            Cmd::OpenUrl(u) => {
                if let Ok(url) = Url::parse(&u) {
                    self.navigate(w, t, url, Transition::Typed, None);
                }
            }
            Cmd::Home => self.navigate_internal(w, t, Internal::NewTab, Transition::Typed),
            Cmd::Back => self.go_history(w, t, -1, true),
            Cmd::Forward => self.go_history(w, t, 1, true),
            Cmd::Reload | Cmd::HardReload => self.reload(w, t, c == Cmd::HardReload),
            Cmd::CloseTab(_) => self.close_tab(w, t),
            Cmd::CloseWindow => {
                self.close_window_asking(w, t + 1);
            }
            Cmd::Exit => {
                self.quit_asking(el, w, t + 1);
            }
            _ => {}
        }
    }

    /// Respuesta de la pagina: seguir, o preguntar al usuario. `frame`: por la carga de un marco.
    pub(super) fn on_before_unload(&mut self, el: &EventLoop, w: usize, t: usize, ask: bool, frame: bool) {
        let top = self.windows[w].tabs[t].page.unwrap_or(0);
        if frame {
            let tb = &mut self.windows[w].tabs[t];
            if tb.leaving.is_some() || tb.dialog.as_ref().is_some_and(|d| d.kind == DialogKind::BeforeUnload) {
                // Ya hay una pregunta en la pestana: no se encadena otra, el marco carga.
                return self.s.procs.frame_leave_answer(top, true);
            }
            tb.leaving = Some(Leave::Frame);
        }
        let Some(l) = self.windows[w].tabs[t].leaving.clone() else { return };
        let tb = &self.windows[w].tabs[t];
        // Sin una entrada del usuario desde que se quedo, la pagina no vuelve a preguntar, y lo
        // que pida otra ventana no se hace.
        let refused = tb.leave_refused == Some(tb.input_seq);
        if ask && refused && matches!(l, Leave::Window { .. }) {
            return self.leave_answered(el, w, t, false);
        }
        let ask = ask && !(l.by_page() && refused);
        // En el modo de prueba el dialogo ni se pinta ni espera: contesta el guion.
        let answer = if ask {
            let title = tb.title().to_string();
            self.test.as_mut().map(|r| r.leave_dialog(&title))
        } else {
            Some(true)
        };
        if let Some(go) = answer {
            self.leave_answered(el, w, t, go);
            return;
        }
        // La pestana que pregunta, delante (y su ventana); un solo dialogo (el de la pagina se
        // descarta).
        if self.windows[w].active != t {
            self.activate_tab(w, t);
        }
        if !self.s.test {
            let win = &self.windows[w].win;
            if win.is_minimized() {
                win.restore();
            }
            win.show(true);
        }
        self.drop_dialog(w, t);
        let tb = &mut self.windows[w].tabs[t];
        let title = if l.reloads() { s::LEAVE_RELOAD_TITLE } else { s::LEAVE_TITLE };
        tb.dialog = Some(tab::PageDialog::new(top, 0, DialogKind::BeforeUnload, s::LEAVE_TEXT, title.to_string(), ""));
        self.windows[w].focus = Focus::Dialog;
        self.windows[w].redraw();
    }

    /// El usuario contesto al dialogo de salida de la pestana `t`.
    pub(super) fn leave_reply(&mut self, el: &EventLoop, w: usize, t: usize, accepted: bool) {
        self.windows[w].focus = Focus::Content;
        self.windows[w].redraw();
        self.leave_answered(el, w, t, accepted);
    }

    /// Se sabe si seguir (`go`) con lo que espera en la pestana `t`.
    fn leave_answered(&mut self, el: &EventLoop, w: usize, t: usize, go: bool) {
        let tb = &mut self.windows[w].tabs[t];
        let Some(l) = tb.leaving.take() else { return };
        if !go && l.by_page() {
            tb.leave_refused = Some(tb.input_seq);
        }
        if matches!(l, Leave::Frame) {
            let top = tb.page.unwrap_or(0);
            return self.s.procs.frame_leave_answer(top, go);
        }
        if go {
            self.leave_now(el, w, t, l);
        }
    }

    /// La pagina cayo mientras se le preguntaba: lo que pidio el usuario sigue; lo de la pagina
    /// se pierde con ella.
    pub(super) fn leave_gone(&mut self, el: &EventLoop, w: usize, t: usize) {
        if let Some(l @ Leave::Cmd(_)) = self.windows[w].tabs[t].leaving.take() {
            self.leave_now(el, w, t, l);
        }
    }
}
