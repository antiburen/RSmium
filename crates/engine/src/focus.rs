//! El foco entre marcos. Donde esta lo decide el anfitrion (el navegador); aqui, lo que ve cada
//! documento cuando se mueve y lo que un script suyo pide.

use crate::frames::key;
use crate::host::{FrameFocus, Host};
use crate::page::Doc;
use rsm_dom::NodeId;
use rsm_webapi as w;

impl Doc {
    /// El foco de la pestana estaba en `old` y pasa a `at`, visto desde este documento. Quien lo
    /// pierde avisa a su elemento y despues a su ventana; el `<iframe>` que lo tiene pasa a ser su
    /// elemento activo, sin avisos.
    pub(crate) fn frame_focus(&mut self, old: FrameFocus, at: FrameFocus) {
        let element = |d: &Doc, at| match at {
            FrameFocus::Child(k) => d.frames.node(k),
            _ => None,
        };
        let (was, now) = (element(self, old), element(self, at));
        let in_front = !self.view.env.window_behind;
        if old == FrameFocus::Here {
            self.view.popup = None;
            self.view.set_active(self.dom.doc(), None);
            if self.view.ui.focus.is_some() && self.view.ui.focus != now {
                self.focus(None, false);
            }
            if in_front {
                self.js(|w| w.window_focus_event(false));
            }
        }
        self.view.env.frame_focus = at;
        self.view.ui.window_focus = self.view.env.has_focus();
        if now.is_some() {
            self.focus_silently(now);
        } else if was.is_some() && self.view.ui.focus == was {
            self.focus_silently(None);
        }
        if at == FrameFocus::Here {
            // El campo enfocado se vuelve a anunciar: lo dicho sin tener el foco no se atendio.
            self.input.text_input = None;
            if in_front {
                self.js(|w| w.window_focus_event(true));
            }
        }
        self.show_caret();
    }

    /// La ventana del sistema deja de estar delante, o vuelve: el documento con el foco avisa a su
    /// elemento activo y a su ventana.
    pub(crate) fn window_switched(&mut self, on: bool) {
        let changed = self.view.env.window_behind == on;
        self.view.env.window_behind = !on;
        self.view.ui.window_focus = self.view.env.has_focus();
        if changed && self.view.env.frame_focus == FrameFocus::Here {
            self.js(move |w| w.window_switched(on));
        }
    }

    fn focus_silently(&mut self, n: Option<NodeId>) {
        self.view.set_focus(self.dom.doc(), n, false);
        self.js(move |w| w.set_focus_silently(n));
    }

    /// Un script llamo a `focus()` en el elemento `n`, o en su ventana (`None`): si con eso el
    /// teclado cambiaria de documento, se le pide al anfitrion.
    pub(crate) fn focus_wanted(&mut self, host: &mut dyn Host, n: Option<NodeId>) {
        let at = self.view.env.frame_focus;
        match n.filter(|&n| self.frames.node(key(n)) == Some(n)).map(key) {
            Some(k) if at != FrameFocus::Child(k) => host.window_op(w::WindowOp::Focus(w::WindowRef::Child(k)), None),
            None if at != FrameFocus::Here => host.window_op(w::WindowOp::FocusSelf, None),
            _ => {}
        }
    }
}
