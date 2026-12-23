//! Pantalla completa de una pagina (`requestFullscreen`). La ventana la maneja solo el
//! navegador: mientras dura, ensena el origen y como salir, Escape sale sin que la pagina lo vea,
//! y cualquier otra cosa que el usuario deba mirar (otra pestana, un dialogo, una pregunta, una
//! navegacion, la barra de direcciones) la termina.

use crate::app::window::{BrowserWindow, Focus, Hit};
use crate::app::{App, Shared, tab::View};
use crate::commands::Cmd;
use crate::host::PageEvent;
use crate::strings as s;
use crate::ui::{Align, Painter, origin};
use rsm_gfx::{Color, Rect};
use rsm_protocol::{Disposition, PageId};
use rsm_sys::window::{KeyEvent, vk};
use std::time::{Duration, Instant};

/// Lo que dura el aviso de pantalla completa.
const NOTICE: Duration = Duration::from_secs(5);
/// Franja de arriba (en puntos) en la que el raton vuelve a ensenar el aviso.
const NOTICE_EDGE: f32 = 3.0;

/// Pantalla completa de una pagina.
pub struct PageFullscreen {
    /// La pestana y la pagina que la tienen.
    pub tab: u64,
    pub page: PageId,
    /// Origen del documento que llena la pantalla.
    pub origin: String,
    /// La ventana ya estaba a pantalla completa (F11).
    pub was: bool,
    /// Hasta cuando se ve el aviso.
    notice: Option<Instant>,
}

impl PageFullscreen {
    pub(crate) fn new(tab: u64, page: PageId, origin: String, was: bool, now: Instant) -> Self {
        Self { tab, page, origin, was, notice: Some(now + NOTICE) }
    }

    /// El aviso esta a la vista.
    pub(crate) fn noticed(&self, now: Instant) -> bool {
        self.notice.is_some_and(|until| now < until)
    }

    /// Vuelve a ensenar el aviso. `true` si estaba escondido.
    pub(crate) fn remind(&mut self, now: Instant) -> bool {
        let hidden = !self.noticed(now);
        self.notice = Some(now + NOTICE);
        hidden
    }

    /// `true` cuando el aviso acaba de caducar: hay que repintar sin el.
    pub(crate) fn expire(&mut self, now: Instant) -> bool {
        self.notice.is_some() && !self.noticed(now) && self.notice.take().is_some()
    }
}

impl BrowserWindow {
    /// Escape sale de la pantalla completa y suelta el puntero antes que ninguna otra cosa, y la
    /// pagina no ve ni la pulsacion ni el soltado. `true` si la tecla se queda aqui.
    pub(crate) fn fullscreen_key(&mut self, k: &KeyEvent, out: &mut Vec<Cmd>) -> bool {
        if k.key != vk::ESCAPE {
            return false;
        }
        if k.pressed && (self.page_fullscreen.is_some() || self.page_lock.is_some()) {
            self.swallow_escape = true;
            if self.page_lock.is_some() {
                out.push(Cmd::EscapePointer);
            }
            if self.page_fullscreen.is_some() {
                out.push(Cmd::ExitPageFullscreen);
            }
            return true;
        }
        if !self.swallow_escape {
            return false;
        }
        self.swallow_escape = k.pressed && k.repeat;
        !k.pressed || k.repeat
    }

    /// El raton en el borde de arriba vuelve a ensenar el aviso.
    pub(crate) fn fullscreen_pointer(&mut self, y: f32, now: Instant) {
        if y <= NOTICE_EDGE && self.page_fullscreen.as_mut().is_some_and(|f| f.remind(now)) {
            self.redraw();
        }
    }

    /// Quien ocupa la pantalla o tiene el raton y como salir, unos segundos al entrar y al llevar
    /// el raton arriba. Devuelve la caja que ocupa.
    pub(crate) fn paint_fullscreen_notice(&self, p: &mut Painter<Hit>, sh: &Shared, c: Rect) -> Option<Rect> {
        let now = sh.clock.now();
        if let Some(full) = self.page_fullscreen.as_ref().filter(|f| f.noticed(now)) {
            let exit = if self.page_lock.is_some() { s::FULLSCREEN_POINTER_EXIT } else { s::FULLSCREEN_EXIT };
            return Some(paint_notice(p, c, &full.origin, s::fullscreen_by, exit.to_string()));
        }
        let lock = self.page_lock.as_ref().filter(|l| l.noticed(now))?;
        Some(paint_notice(p, c, &lock.origin, s::pointer_locked_by, s::POINTER_EXIT.to_string()))
    }
}

/// Caja arriba y en el centro de `c`: quien (`origin`, con la frase `who`) y como salir (`exit`).
fn paint_notice(p: &mut Painter<Hit>, c: Rect, origin: &str, who: fn(&str) -> String, exit: String) -> Rect {
    let room = (c.w - 48.0).clamp(0.0, 520.0);
    let fonts = p.fonts;
    let mut lines = origin::lines(origin, who, |l| fonts.measure(l, 15.0, true) <= room);
    let title = lines.len();
    lines.push(exit);
    let widest = lines.iter().enumerate().map(|(i, l)| fonts.measure(l, if i < title { 15.0 } else { 13.0 }, i < title)).fold(0.0, f32::max);
    let w = (widest + 40.0).min(c.w);
    let h = 20.0 + 22.0 * title as f32 + 19.0;
    let r = Rect::new(c.x + (c.w - w) / 2.0, c.y + 12.0, w, h);
    // Colores fijos y opacos: se lee sobre cualquier pagina.
    p.rrect(r, 10.0, Color::rgb(0x20, 0x21, 0x24));
    p.stroke_rrect(r, 10.0, 1.0, Color::rgb(0x8a, 0x8d, 0x91));
    let mut y = r.y + 10.0;
    for (i, line) in lines.iter().enumerate() {
        let (size, step, bold) = if i < title { (15.0, 22.0, true) } else { (13.0, 19.0, false) };
        p.text_in(line, Rect::new(r.x + 8.0, y, w - 16.0, step), size, Color::rgb(0xff, 0xff, 0xff), bold, Align::Center);
        y += step;
    }
    p.hit(r, Hit::Overlay);
    r
}

impl App {
    /// La pagina `page` (la de la pestana `t` de la ventana `w`) pide la pantalla: se concede si
    /// es lo que el usuario esta mirando y no hay nada suyo esperando.
    pub(crate) fn fullscreen_request(&mut self, w: usize, t: usize, page: PageId, origin: String) {
        let win = &mut self.windows[w];
        let tab = &win.tabs[t];
        let watched = t == win.active && tab.page == Some(page) && matches!(tab.view, View::Web);
        if !watched || tab.question().is_some() || tab.hung || win.win.is_minimized() {
            self.s.procs.fullscreen_reply(page, false);
            return;
        }
        let was = win.page_fullscreen.as_ref().map_or_else(|| win.win.is_fullscreen(), |f| f.was);
        let tab = tab.id;
        win.close_find();
        win.blur_omnibox();
        win.overlay = None;
        win.focus = Focus::Content;
        win.page_fullscreen = Some(PageFullscreen::new(tab, page, origin, was, self.s.clock.now()));
        // En modo de prueba no se tapa la pantalla de quien usa el equipo.
        if !self.s.test && !was {
            win.win.set_fullscreen(true);
        }
        // La respuesta va antes que el tamano nuevo: al verlo (`resize`), la pagina ya sabe que
        // elemento llena la ventana.
        self.s.procs.fullscreen_reply(page, true);
        self.resize_active(w);
    }

    /// Saca la ventana `w` de la pantalla completa de la pagina, sin contar con ella.
    pub(crate) fn leave_page_fullscreen(&mut self, w: usize) {
        let Some(win) = self.windows.get_mut(w) else { return };
        let Some(full) = win.page_fullscreen.take() else { return };
        if !self.s.test && !full.was {
            win.win.set_fullscreen(false);
        }
        self.s.procs.exit_fullscreen(full.page);
        self.resize_active(w);
    }

    /// Antes de atender `e`: una ventana o pestana que la pagina pone delante la termina (y
    /// suelta el puntero).
    pub(crate) fn fullscreen_before(&mut self, w: usize, e: &PageEvent) {
        let in_front = matches!(e, PageEvent::Navigate { nav, .. } if !matches!(nav.disposition, Disposition::CurrentTab | Disposition::NewBackgroundTab));
        if in_front || matches!(e, PageEvent::Window { .. }) {
            self.release_pointer(w);
            self.leave_page_fullscreen(w);
        }
    }

    /// El anfitrion la dio por terminada: la pagina salio, navego o murio.
    pub(crate) fn fullscreen_ended(&mut self, w: usize, page: PageId) {
        if self.windows[w].page_fullscreen.as_ref().is_some_and(|f| f.page == page) {
            self.leave_page_fullscreen(w);
        }
    }

    /// F11. Con una pagina a pantalla completa, sale de todo.
    pub(crate) fn toggle_fullscreen(&mut self, w: usize) {
        let page = self.windows[w].page_fullscreen.is_some();
        self.leave_page_fullscreen(w);
        let win = &mut self.windows[w];
        let fs = !win.win.is_fullscreen() && !page;
        win.win.set_fullscreen(fs);
        win.redraw();
    }

    /// El tamano de la pagina activa segun la disposicion de ahora.
    fn resize_active(&mut self, w: usize) {
        let bm = self.s.profile.settings.show_bookmarks_bar;
        let home = self.s.profile.settings.show_home_button;
        let dl = self.s.has_downloads(self.windows[w].incognito);
        let win = &mut self.windows[w];
        win.compute_layout(bm, home, dl);
        if let Some(page) = win.tab().page {
            let (_, _, cw, ch) = win.layout.content_px;
            self.s.procs.resize(page, cw, ch, win.scale);
        }
        self.push_screen(w);
        self.windows[w].redraw();
    }

    /// Termina la pantalla completa de las ventanas en las que ya no debe seguir.
    pub(crate) fn guard_fullscreen(&mut self) {
        self.guard_pointer();
        for w in 0..self.windows.len() {
            let win = &self.windows[w];
            let Some(full) = &win.page_fullscreen else { continue };
            let keep = win
                .tabs
                .get(win.active)
                .is_some_and(|t| t.id == full.tab && t.page == Some(full.page) && matches!(t.view, View::Web) && t.question().is_none() && !t.hung);
            if !keep || win.omni.focused {
                self.leave_page_fullscreen(w);
            }
        }
    }

    /// Guardia y ocultacion del aviso cuando pasa su tiempo.
    pub(crate) fn tick_fullscreen(&mut self) {
        self.guard_fullscreen();
        let now = self.s.clock.now();
        for win in &mut self.windows {
            let full = win.page_fullscreen.as_mut().is_some_and(|f| f.expire(now));
            if win.page_lock.as_mut().is_some_and(|l| l.expire(now)) || full {
                win.redraw();
            }
        }
    }
}
