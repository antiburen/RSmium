//! Bloqueo del puntero de una pagina (`requestPointerLock`). El raton lo maneja solo el
//! navegador: mientras dura, ensena el origen y como recuperarlo, Escape lo suelta sin que la
//! pagina vea la tecla, y cualquier otra cosa que el usuario deba mirar (otra pestana u otra
//! ventana, un dialogo, una pregunta, una navegacion, la barra de direcciones, un menu) lo suelta.

use crate::app::window::{BrowserWindow, Focus, mods};
use crate::app::{App, tab::View};
use crate::commands::Cmd;
use rsm_protocol::{InputEvent, MouseButton, PageId};
use rsm_sys::window::WindowEvent;
use std::time::{Duration, Instant};

/// Lo que dura el aviso.
const NOTICE: Duration = Duration::from_secs(5);

/// Puntero bloqueado por una pagina.
pub struct PageLock {
    /// La pestana y la pagina que lo tienen.
    pub tab: u64,
    pub page: PageId,
    /// Origen del documento que lo tiene.
    pub origin: String,
    /// Hasta cuando se ve el aviso.
    notice: Option<Instant>,
}

impl PageLock {
    /// El aviso esta a la vista.
    pub(crate) fn noticed(&self, now: Instant) -> bool {
        self.notice.is_some_and(|until| now < until)
    }

    /// `true` cuando el aviso acaba de caducar: hay que repintar sin el.
    pub(crate) fn expire(&mut self, now: Instant) -> bool {
        self.notice.is_some() && !self.noticed(now) && self.notice.take().is_some()
    }
}

impl BrowserWindow {
    /// La pestana activa es la que tiene el puntero, con su pagina.
    fn holds_pointer(&self) -> bool {
        self.page_lock.as_ref().is_some_and(|l| {
            self.tabs
                .get(self.active)
                .is_some_and(|t| t.id == l.tab && t.page == Some(l.page) && matches!(t.view, View::Web) && t.question().is_none() && !t.hung)
        })
    }

    /// Con el puntero bloqueado el raton no toca la interfaz: va entero a la pagina. `true` si
    /// `ev` se queda aqui.
    pub(crate) fn locked_event(&mut self, ev: &WindowEvent, out: &mut Vec<Cmd>) -> bool {
        if matches!(ev, WindowEvent::Focused(false)) {
            out.push(Cmd::ReleasePointer);
        }
        if !self.holds_pointer() {
            return false;
        }
        let button = |b: rsm_sys::window::MouseButton| match b {
            rsm_sys::window::MouseButton::Left => Some((MouseButton::Left, 1)),
            rsm_sys::window::MouseButton::Right => Some((MouseButton::Right, 2)),
            rsm_sys::window::MouseButton::Middle => Some((MouseButton::Middle, 4)),
            _ => None,
        };
        match ev {
            WindowEvent::MouseMotion { dx, dy, mods: m } => {
                out.push(Cmd::PageInput(InputEvent::MouseMotion { dx: *dx, dy: *dy, buttons: self.content_buttons, mods: mods(*m) }));
            }
            WindowEvent::MouseDown { button: b, clicks, mods: m, .. } => {
                // Los botones de atras y adelante siguen siendo del navegador.
                let Some((b, bit)) = button(*b) else { return false };
                self.content_buttons |= bit;
                out.push(Cmd::PageInput(InputEvent::MouseDown { button: b, x: 0, y: 0, clicks: (*clicks).min(255) as u8, mods: mods(*m) }));
            }
            WindowEvent::MouseUp { button: b, mods: m, .. } => {
                let Some((b, bit)) = button(*b) else { return false };
                self.content_buttons &= !bit;
                out.push(Cmd::PageInput(InputEvent::MouseUp { button: b, x: 0, y: 0, mods: mods(*m) }));
            }
            WindowEvent::Wheel { delta_x, delta_y, precise, mods: m, .. } => {
                out.push(Cmd::PageInput(InputEvent::Wheel { x: 0, y: 0, dx: *delta_x, dy: *delta_y, precise: *precise, mods: mods(*m) }));
            }
            WindowEvent::MouseMove { .. } | WindowEvent::MouseLeave => {}
            _ => return false,
        }
        true
    }
}

impl App {
    /// La pagina `page` (la de la pestana `t` de la ventana `w`) pide el puntero: se concede si
    /// es lo que el usuario esta mirando, en la ventana que tiene delante, y no hay nada suyo
    /// esperando.
    pub(crate) fn pointer_request(&mut self, w: usize, t: usize, page: PageId, origin: String, unadjusted: bool) {
        let test = self.s.test;
        let win = &mut self.windows[w];
        let tab = &win.tabs[t];
        let watched = t == win.active && tab.page == Some(page) && matches!(tab.view, View::Web);
        let busy = tab.question().is_some() || tab.hung || win.win.is_minimized() || win.omni.focused || win.overlay.is_some();
        // Las ventanas de las pruebas nunca estan delante ni se quedan con el raton de nadie.
        if !watched || busy || (!test && (!win.focused || !win.win.lock_pointer(unadjusted))) {
            self.s.procs.pointer_lock_reply(page, false);
            // Si fallo al cambiar de modo, la ventana ya no lo tiene.
            if self.windows[w].page_lock.as_ref().is_some_and(|l| l.page == page) {
                self.release_pointer(w);
            }
            return;
        }
        let tab = tab.id;
        win.close_find();
        win.focus = Focus::Content;
        let now = self.s.clock.now();
        win.page_lock = Some(PageLock { tab, page, origin, notice: Some(now + NOTICE) });
        // A pantalla completa, un solo aviso dice las dos cosas.
        if let Some(full) = &mut win.page_fullscreen {
            full.remind(now);
        }
        win.redraw();
        self.s.procs.pointer_lock_reply(page, true);
    }

    /// Suelta el puntero de la ventana `w`, sin contar con la pagina.
    pub(crate) fn release_pointer(&mut self, w: usize) {
        let Some(win) = self.windows.get_mut(w) else { return };
        let Some(lock) = win.page_lock.take() else { return };
        win.win.unlock_pointer();
        win.content_buttons = 0;
        win.redraw();
        self.s.procs.release_pointer(lock.page);
    }

    /// El anfitrion lo dio por soltado: la pagina salio, navego o murio.
    pub(crate) fn pointer_ended(&mut self, w: usize, page: PageId) {
        if self.windows[w].page_lock.as_ref().is_some_and(|l| l.page == page) {
            self.release_pointer(w);
        }
    }

    /// Suelta el puntero en las ventanas en las que ya no debe seguir bloqueado.
    pub(crate) fn guard_pointer(&mut self) {
        for w in 0..self.windows.len() {
            let win = &self.windows[w];
            let free = win.page_lock.is_some()
                && (!win.holds_pointer() || win.omni.focused || win.overlay.is_some() || win.focus != Focus::Content || win.win.is_minimized());
            if free {
                self.release_pointer(w);
            }
        }
    }
}
