//! La captura vista por la interfaz. Mientras una pestana captura (o va a hacerlo) lleva un
//! punto rojo y un boton en la barra, desde el que se detiene o se bloquea en el sitio. El
//! dispositivo no se abre hasta que el punto se ha pintado; si no se puede pintar, no se abre.

use crate::app::App;
use crate::app::window::{BrowserWindow, Hit, Menu, MenuKind, Overlay};
use crate::commands::{Cmd, MenuItem};
use crate::permission_policy::remember;
use crate::strings as s;
use rsm_gfx::{Color, Rect};
use rsm_protocol::{PageId, PermissionKind};
use std::time::{Duration, Instant};

/// El indicador sigue a la vista al menos esto, aunque la captura dure menos.
const MIN_SHOWN: Duration = Duration::from_secs(3);
/// Si en esto no se ha podido pintar, no se abre.
const PAINT_LIMIT: Duration = Duration::from_secs(5);
/// Ancho desde el que el punto de una pestana que no es la activa se ve entero.
const MIN_TAB_W: f32 = 24.0;
const RED: Color = Color::rgb(0xE5, 0x1A, 0x1A);

/// Lo que capta una pestana.
pub struct Recording {
    /// La pagina que capta.
    page: PageId,
    /// Lo que espera a que el indicador se pinte: (peticion, desde cuando).
    pending: Vec<(u64, Instant)>,
    /// Cuando se pinto por primera vez.
    shown: Option<Instant>,
}

impl BrowserWindow {
    /// El punto sobre el icono de la pestana `i`, y apunta que se ha visto.
    pub(crate) fn paint_recording_dot(&self, p: &mut crate::app::pages::P, i: usize, tab_w: f32, icon: Rect) {
        let tab = &self.tabs[i];
        if tab.recording.is_none() {
            return;
        }
        p.rrect(Rect::new(icon.right() - 6.0, icon.bottom() - 6.0, 9.0, 9.0), 4.5, RED);
        if i == self.active || tab_w >= MIN_TAB_W {
            self.recording_painted.borrow_mut().push(tab.id);
        }
    }

    /// El boton de la barra.
    pub(crate) fn paint_recording_button(&self, p: &mut crate::app::pages::P, r: Rect, hover: Color) {
        if self.hover == Some(Hit::Recording) {
            p.rrect(r, r.h / 2.0, hover);
        }
        p.rrect(r.inflate(-8.0, -8.0), (r.w - 16.0) / 2.0, RED);
        p.hit(r, Hit::Recording);
    }

    /// Con la pagina a pantalla completa no hay barra: un punto en la esquina.
    pub(crate) fn paint_fullscreen_recording(&self, p: &mut crate::app::pages::P, content: Rect) {
        if self.tabs.iter().any(|t| t.recording.is_some()) {
            let r = Rect::new(content.right() - 26.0, content.y + 10.0, 16.0, 16.0);
            p.rrect(r.inflate(3.0, 3.0), 11.0, Color::WHITE);
            p.rrect(r, 8.0, RED);
        }
    }

    /// El menu del boton (o lo cierra si ya esta abierto).
    pub(crate) fn toggle_recording_menu(&mut self) {
        if matches!(&self.overlay, Some(Overlay::Menu(m)) if m.kind == MenuKind::Recording) {
            self.close_overlay();
            return;
        }
        let Some(r) = self.layout.recording else { return };
        let items = vec![MenuItem::new(s::STOP_CAPTURE.get(), "", Cmd::StopCapture), MenuItem::new(s::BLOCK_CAPTURE.get(), "", Cmd::BlockCapture)];
        self.blur_omnibox();
        self.overlay = Some(Overlay::Menu(Menu { kind: MenuKind::Recording, items, x: r.right() - 340.0, y: r.bottom() + 4.0, selected: None }));
        self.redraw();
    }
}

impl App {
    /// La pestana `t` va a capturar la peticion `token`: ensenarlo antes.
    pub(crate) fn capture_indicator(&mut self, w: usize, t: usize, page: PageId, token: u64) {
        let now = self.s.clock.now();
        let win = &mut self.windows[w];
        if win.win.is_minimized() || win.layout.fullscreen {
            self.s.procs.capture_indicator(token, false);
            return;
        }
        let rec = win.tabs[t].recording.get_or_insert_with(|| Recording { page, pending: Vec::new(), shown: None });
        rec.page = page;
        rec.pending.push((token, now));
        win.full_damage = true;
        win.redraw();
    }

    /// Tras pintar la ventana `w`: lo que esperaba a ver su indicador ya puede abrirse.
    pub(crate) fn confirm_indicators(&mut self, w: usize) {
        let now = self.s.clock.now();
        let painted = self.windows[w].recording_painted.take();
        let mut ready = Vec::new();
        for tab in self.windows[w].tabs.iter_mut().filter(|t| painted.contains(&t.id)) {
            if let Some(rec) = &mut tab.recording {
                rec.shown.get_or_insert(now);
                ready.extend(rec.pending.drain(..).map(|p| p.0));
            }
        }
        for token in ready {
            self.s.procs.capture_indicator(token, true);
        }
    }

    /// Quita los indicadores de lo que ya no capta y abandona lo que no se pudo pintar.
    pub(crate) fn tick_recording(&mut self) {
        let now = self.s.clock.now();
        let mut refused = Vec::new();
        for win in &mut self.windows {
            let mut changed = false;
            for tab in &mut win.tabs {
                let Some(rec) = &mut tab.recording else { continue };
                rec.pending.retain(|&(token, since)| {
                    let late = now.saturating_duration_since(since) >= PAINT_LIMIT;
                    if late {
                        refused.push(token);
                    }
                    !late
                });
                let done =
                    rec.pending.is_empty() && !self.s.procs.capturing(rec.page) && rec.shown.is_none_or(|at| now.saturating_duration_since(at) >= MIN_SHOWN);
                if done {
                    tab.recording = None;
                    changed = true;
                }
            }
            if changed {
                win.full_damage = true;
                win.redraw();
            }
        }
        for token in refused {
            self.s.procs.capture_indicator(token, false);
        }
    }

    /// Hay un indicador que mirar pronto: por pintar o por quitar.
    pub(crate) fn recording_soon(&self) -> bool {
        let soon = |r: &Recording| !r.pending.is_empty() || !self.s.procs.capturing(r.page);
        self.windows.iter().any(|w| w.tabs.iter().any(|t| t.recording.as_ref().is_some_and(soon)))
    }

    /// «Dejar de usar»: lo que capta la pestana activa se cierra.
    pub(crate) fn stop_capture(&mut self, w: usize) {
        let Some(page) = self.windows[w].tab().recording.as_ref().map(|r| r.page) else { return };
        self.s.procs.stop_capture(page);
    }

    /// «Bloquear en este sitio»: se cierra y se recuerda.
    pub(crate) fn block_capture(&mut self, w: usize) {
        self.stop_capture(w);
        let incognito = self.windows[w].incognito;
        let Some(origin) = self.windows[w].tab().url().map(|u| u.origin()).filter(|o| !o.is_opaque()) else { return };
        let origin = origin.serialize();
        let (normal, private) = (&mut self.s.profile.settings, &mut self.s.incog_permissions);
        self.s.profile.dirty_settings |= remember(normal, private, incognito, &origin, PermissionKind::Microphone as u32, false);
        self.send_site_permissions(incognito, &origin);
    }
}
