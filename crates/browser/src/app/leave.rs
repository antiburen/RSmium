//! Antes de dejar un documento por algo que hace el usuario (barra de direcciones, historial,
//! recargar, cerrar la pestana o la ventana), el navegador pregunta a la pagina
//! (`Processes::before_unload`): si su documento pide confirmar y tiene activacion del usuario,
//! el navegador muestra su propio dialogo, con texto fijo. Uno por pestana: mientras esta, otra
//! accion sobre ella espera a la respuesta y los dialogos de la pagina se descartan. Solo lo
//! provoca el usuario, asi que no se encadenan sin una accion suya entre medias. Al cerrar una
//! ventana se pregunta pestana a pestana, y la que pregunta se pone delante.
//!
//! Lo que empieza la propia pagina (enlaces, `location`) no pasa por aqui.

use super::{App, Cmd, Focus, Internal, Transition, View, tab};
use crate::strings as s;
use rsm_protocol::DialogKind;
use rsm_url::Url;

impl App {
    /// Si `c` deja el documento de una pestana y hay que preguntar antes: queda pendiente y
    /// devuelve `true`. Cerrar la ventana tambien se resuelve aqui.
    pub(super) fn leave_first(&mut self, w: usize, c: &Cmd) -> bool {
        let active = self.windows[w].active;
        let t = match c {
            Cmd::Go(_, false) | Cmd::OpenUrl(_) | Cmd::Home | Cmd::Back | Cmd::Forward | Cmd::Reload | Cmd::HardReload | Cmd::CloseTab(None) => active,
            Cmd::CloseTab(Some(i)) if *i < self.windows[w].tabs.len() => *i,
            Cmd::CloseWindow => return self.close_window_asking(w, 0),
            _ => return false,
        };
        self.leave_asks(w, t, c.clone())
    }

    /// Pregunta a la pestana `t` antes de `c`; `true` si hay que esperar.
    fn leave_asks(&mut self, w: usize, t: usize, c: Cmd) -> bool {
        let tab = &mut self.windows[w].tabs[t];
        if tab.dialog.as_ref().is_some_and(|d| d.kind == DialogKind::BeforeUnload) {
            return true;
        }
        let Some(page) = tab.page.filter(|_| matches!(tab.view, View::Web)) else { return false };
        if !self.s.procs.before_unload(page) {
            self.windows[w].tabs[t].leaving = None;
            return false;
        }
        self.windows[w].tabs[t].leaving = Some(c);
        true
    }

    /// Cierra la ventana preguntando antes a sus pestanas desde `from`, en orden.
    pub(super) fn close_window_asking(&mut self, w: usize, from: usize) -> bool {
        for t in from..self.windows[w].tabs.len() {
            if self.leave_asks(w, t, Cmd::CloseWindow) {
                return true;
            }
        }
        self.close_window(w);
        if self.windows.is_empty() {
            self.exiting = true;
        }
        true
    }

    /// Lo que pidio el usuario, ya sin preguntar, en la pestana `t`.
    fn leave_now(&mut self, w: usize, t: usize, c: Cmd) {
        match c {
            Cmd::Go(text, _) => self.go(w, t, &text),
            Cmd::OpenUrl(u) => {
                if let Ok(url) = Url::parse(&u) {
                    self.navigate(w, t, url, Transition::Typed, None);
                }
            }
            Cmd::Home => self.navigate_internal(w, t, Internal::NewTab, Transition::Typed),
            Cmd::Back => self.go_history(w, t, -1),
            Cmd::Forward => self.go_history(w, t, 1),
            Cmd::Reload | Cmd::HardReload => self.reload(w, t, c == Cmd::HardReload),
            Cmd::CloseTab(_) => self.close_tab(w, t),
            Cmd::CloseWindow => {
                self.close_window_asking(w, t + 1);
            }
            _ => {}
        }
    }

    /// Respuesta de la pagina: seguir, o preguntar al usuario.
    pub(super) fn on_before_unload(&mut self, w: usize, t: usize, ask: bool) {
        let Some(c) = self.windows[w].tabs[t].leaving.clone() else { return };
        // En el modo de prueba el dialogo ni se pinta ni espera: contesta el guion.
        let answer = if ask { self.test.as_mut().map(|r| r.leave_dialog()) } else { Some(true) };
        if let Some(go) = answer {
            self.windows[w].tabs[t].leaving = None;
            if go {
                self.leave_now(w, t, c);
            }
            return;
        }
        // La pestana que pregunta, delante; un solo dialogo (el de la pagina se descarta).
        if self.windows[w].active != t {
            self.activate_tab(w, t);
        }
        let tb = &mut self.windows[w].tabs[t];
        if let Some(d) = tb.dialog.take() {
            self.s.procs.dialog_reply(d.page, d.id, false, None);
        }
        let reload = matches!(c, Cmd::Reload | Cmd::HardReload);
        let page = tb.page.unwrap_or(0);
        tb.dialog = Some(tab::PageDialog {
            page,
            id: 0,
            kind: DialogKind::BeforeUnload,
            message: s::LEAVE_TEXT.to_string(),
            origin: if reload { s::LEAVE_RELOAD_TITLE } else { s::LEAVE_TITLE }.to_string(),
            edit: crate::ui::edit::TextEdit::new(""),
        });
        self.windows[w].focus = Focus::Dialog;
        self.windows[w].redraw();
    }

    /// El usuario contesto al dialogo de salida de la pestana `t`.
    pub(super) fn leave_reply(&mut self, w: usize, t: usize, accepted: bool) {
        let c = self.windows[w].tabs[t].leaving.take();
        self.windows[w].focus = Focus::Content;
        self.windows[w].redraw();
        if let Some(c) = c.filter(|_| accepted) {
            self.leave_now(w, t, c);
        }
    }

    /// La pagina cayo mientras se le preguntaba: lo que pidio el usuario sigue.
    pub(super) fn leave_gone(&mut self, w: usize, t: usize) {
        if let Some(c) = self.windows[w].tabs[t].leaving.take() {
            self.leave_now(w, t, c);
        }
    }
}
