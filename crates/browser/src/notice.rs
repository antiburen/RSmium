//! La barra que avisa de que no se saben los ajustes (no se pueden leer ni ellos ni su copia) y de
//! lo que se apaga mientras, con el boton para volver a intentarlo.

use crate::app::window::{BrowserWindow, Hit};
use crate::strings as s;
use crate::ui::{Align, Painter, theme::Theme};
use rsm_gfx::Rect;

pub(crate) const HEIGHT: f32 = 36.0;

impl BrowserWindow {
    pub(crate) fn paint_notice(&self, p: &mut Painter<'_, Hit>, t: &Theme, r: Rect) {
        p.rect(r, t.toolbar);
        p.rect(Rect::new(r.x, r.bottom() - 1.0, r.w, 1.0), t.separator);
        let button = Rect::new(r.right() - 132.0, r.y + 4.0, 120.0, r.h - 8.0);
        p.text_in(s::settings_unread_notice(), Rect::new(r.x + 12.0, r.y, button.x - r.x - 24.0, r.h), 13.0, t.text, false, Align::Left);
        self.button(p, t, button, s::settings_retry(), Hit::RetrySettings, false);
    }
}
