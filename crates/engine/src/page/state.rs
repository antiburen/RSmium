//! Estado del documento: congelado, carga, primer pintado, temporizadores, compactacion del
//! heap y el estado del texto editable.

use super::{CARET_BLINK, Doc, Fetch, PAINT_BLOCK, TIDY_AFTER, TIDY_MIN, TIDY_PERIOD};
use crate::controls;
use crate::host::*;
use rsm_dom::NodeId;
use rsm_gfx::IRect;
use std::time::Instant;

impl Doc {
    /// El documento puede quedarse congelado en la cache de ida y vuelta.
    pub(crate) fn can_freeze(&self) -> bool {
        self.parsed
            && self.finished
            && !self.failed
            && !self.stopped
            && !self.blocked
            && self.fetches.is_empty()
            && self.queue.is_empty()
            && !self.view.shared.media.borrow().has_players()
            && self.dom.script().is_none_or(|s| !s.window.blocks_back_forward_cache())
    }

    /// Recursos de los que depende que la carga se de por terminada.
    pub(crate) fn busy(&self) -> bool {
        // Como en Chrome, ni un `fetch` de la pagina (una espera larga, por ejemplo), ni una precarga
        // (`rel=preload`: quien la use pide lo suyo), ni el icono, ni lo que pide el documento en blanco de
        // un marco (que ya esta cargado) retrasan `load`.
        let waiting = |f: &Fetch| match f {
            Fetch::Script(_, delays, _) | Fetch::Preload(_, delays) => *delays,
            Fetch::Image(key) => self.view.image_awaited(key),
            Fetch::Icon | Fetch::Blank(..) => false,
            _ => true,
        };
        // Los `load` de imagenes y hojas que faltan por avisar van antes que el de la ventana.
        self.fetches.values().any(waiting)
            || self.queue.iter().any(|q| waiting(&q.1))
            || self.blocked
            || self.dom.pending_scripts()
            || !self.loads.is_empty()
            || self.frames.loading()
            || self.view.shared.images.borrow().analyzing()
            || self.view.fonts.loading()
            || self.view.shared.media.borrow().delays_load()
    }

    pub(crate) fn report(&mut self, host: &mut dyn Host) {
        let mut done = self.parsed && !self.busy();
        // Como en Chrome, las fuentes y las imagenes de fondo de lo que se ve retrasan `load`: se
        // piden al maquetar, asi que se maqueta antes de dar la primera carga por terminada.
        if done && !self.failed && self.reported.is_none_or(|r| r.0 != LoadState::Complete) {
            self.prepare(host, self.now());
            done = !self.busy();
        }
        let state = if self.failed && self.parsed {
            LoadState::Failed
        } else if done {
            LoadState::Complete
        } else if self.parsed {
            LoadState::Interactive
        } else {
            LoadState::Started
        };
        let (asked, got) = self.counts;
        let parse = if self.parsed { 0.5 } else { 0.1 + 0.4 * (self.received as f32 / (self.received as f32 + 65_536.0)) };
        let progress = if done { 1.0 } else { parse + 0.5 * got as f32 / asked.max(1) as f32 * if self.parsed { 1.0 } else { 0.5 } };
        // Solo se avisa de cambios apreciables.
        let key = (state, (progress.clamp(0.0, 1.0) * 10.0) as u8);
        if self.reported != Some(key) {
            let first_complete = state == LoadState::Complete && self.reported.is_none_or(|r| r.0 != LoadState::Complete);
            self.reported = Some(key);
            host.load_state(state, progress.clamp(0.0, 1.0));
            if first_complete {
                self.js(|w| w.fire_load());
                self.drain(host);
                self.restore_position(true);
                self.restore_forms(true);
            }
        }
    }

    /// Vuelve a donde estaba la entrada del historial que se carga: al acabar de leer el
    /// documento y, con `last`, otra vez al terminar la carga (las imagenes pueden haberlo
    /// alargado). Si mientras tanto el usuario o la pagina se han movido, se deja como esta.
    pub(crate) fn restore_position(&mut self, last: bool) {
        let Some((x, y)) = self.restore_scroll else { return };
        let now = self.now();
        self.view.flush(self.dom.doc(), now);
        let doc = self.dom.doc();
        let at = self.view.root_scroll(doc);
        // La primera vez manda sobre el fragmento de la URL.
        let untouched = match self.restored_at {
            Some(then) => at == then,
            None => at == (0.0, 0.0) || self.url.fragment().is_some(),
        };
        if let Some(root) = doc.document_element().filter(|_| untouched) {
            self.fragment_pending = false;
            self.view.scroll_to(doc, root, x, y);
            self.restored_at = Some(self.view.root_scroll(doc));
        }
        if last || !untouched {
            self.restore_scroll = None;
        }
    }

    /// Marca el primer pintado; dice si queda pendiente el salto al fragmento de la URL.
    pub(crate) fn first_paint(&mut self) -> bool {
        if !self.painted {
            self.painted = true;
            self.fragment_pending = self.url.fragment().is_some();
            return self.fragment_pending;
        }
        false
    }

    /// El primer pintado espera a que el parser salga del `<head>` y a las hojas de estilo que ya
    /// se conocen, con un tope. Mientras, se sigue viendo lo anterior: un documento vacio o sin
    /// sus hojas no se pinta, porque pintarlo contaria como primer pintado y lo que llegara
    /// despues ya no esperaria a nadie.
    pub(crate) fn paint_blocked(&self, now: Instant) -> bool {
        !self.painted && !self.stopped && self.holding() && now < self.started + PAINT_BLOCK
    }

    /// Hay algo por lo que retener el primer pintado (sin contar el tope).
    fn holding(&self) -> bool {
        self.view.slots.iter().any(|s| s.loading && s.blocking) || !(self.body_seen || self.parsed || self.finished)
    }

    /// Estilos, layout y recursos al dia antes de generar un fotograma.
    pub(crate) fn prepare(&mut self, host: &mut dyn Host, now: Instant) {
        if let Some(s) = self.dom.script().filter(|_| self.view.env.composited) {
            let mut list = s.window.wheel_blockers();
            list.extend(s.window.frame_wheel_blockers().into_iter().map(Some));
            if list != self.view.wheel_blockers {
                self.view.wheel_blockers = list;
                self.view.canvas.stale = true;
            }
        }
        let doc = self.dom.doc();
        self.view.flush(doc, now);
        if self.view.style_gen != self.styles_seen {
            self.styles_seen = self.view.style_gen;
            self.view.request_style_images(doc);
        }
        if !self.lazy.is_empty() {
            let (near, far): (Vec<NodeId>, Vec<NodeId>) =
                std::mem::take(&mut self.lazy).into_iter().filter(|n| doc.is_connected(*n)).partition(|n| self.view.near_viewport(*n));
            self.lazy = far;
            for n in near {
                self.picture(host, n, false);
            }
            self.view.flush(self.dom.doc(), now);
        }
        if self.frames.has_lazy() {
            self.start_lazy_frames(host);
        }
        self.report_rendered_frames(host);
        self.prepare_blank_frames();
        self.start_wanted(host);
        self.update_text_input(host);
        self.update_autofill_focus(host);
    }

    pub(crate) fn tick(&mut self, host: &mut dyn Host, now: Instant) -> Option<Instant> {
        self.resume(host);
        let media = self.media_tick(host, now);
        self.media_flush(host);
        self.run_scripts(host, now);
        self.report_media_panel(host);
        self.sweep_pictures(now, false);
        // Imagenes y fuentes terminadas en otros hilos.
        let news = self.view.shared.images.borrow_mut().poll(now);
        for key in &news.sizes {
            self.image_changed(key);
        }
        if news.redraw {
            self.view.canvas.stale = true;
        }
        let (retry, fonts, dropped) = self.view.fonts.poll(now);
        let retry_empty = retry.is_empty();
        self.view.want_fonts.extend(retry);
        if fonts {
            self.view.rebuild_fonts(self.dom.doc());
        }
        // Una cara descartada tras decodificarla deja de ocultar su texto.
        if fonts || dropped || !retry_empty {
            self.view.canvas.stale = true;
        }
        self.report(host);
        let doc = self.dom.doc();
        // Lo que mueve la vista se ve desde la pagina: va en la rejilla de sus relojes. Los
        // plazos, con el instante exacto.
        let seen = self.clock.snap(now);
        if let Some((at, n, from)) = self.input.snap_after
            && at <= now
        {
            self.input.snap_after = None;
            self.view.settle_snap(doc, n, Some(from), seen);
        }
        let mut moved = !self.view.advance_glides(doc, seen).is_empty();
        if self.advance_frame_glides(now) {
            // Su `scroll` lo da el siguiente paso.
            host.request_frame();
            moved = true;
        }
        if std::mem::take(&mut self.moved) || moved {
            self.rehover(host);
        }
        if self.fragment_pending && self.parsed {
            self.fragment_pending = false;
            let u = self.url.clone();
            self.view.flush(self.dom.doc(), seen);
            self.go_to_fragment(&u);
        }
        if self.parsed && self.restored_at.is_none() {
            self.restore_position(false);
        }
        if self.parsed && self.form_restore.as_ref().is_some_and(|f| !f.tried) {
            self.restore_forms(false);
        }
        let mut next: Option<Instant> = None;
        let mut wake = |t: Option<Instant>| next = [next, t].into_iter().flatten().min();
        if let Some((at, url)) = &self.refresh {
            if *at <= now {
                let url = url.clone();
                self.refresh = None;
                host.navigate(NavigationRequest {
                    url,
                    method: "GET",
                    body: None,
                    files: Vec::new(),
                    content_type: None,
                    disposition: Disposition::CurrentTab,
                    user_gesture: false,
                    replace: true,
                    form: false,
                    opener: false,
                    referrer_policy: self.policy,
                });
            } else {
                wake(Some(*at));
            }
        }
        if (self.editing().is_some() || self.view.ui.edit_host.is_some()) && self.view.ui.window_focus {
            if self.caret_at <= now {
                self.view.ui.caret_on = !self.view.ui.caret_on;
                self.view.canvas.stale = true;
                self.caret_at = now + CARET_BLINK;
            }
            wake(Some(self.caret_at));
        }
        if !self.painted && self.holding() {
            wake(Some(self.started + PAINT_BLOCK));
        }
        wake(media);
        wake(self.input.snap_after.map(|s| s.0));
        wake(self.view.shared.images.borrow().next_due(now));
        wake(self.view.fonts.next_due(now));
        wake(self.script_wakeup(now));
        wake(self.tidy(now));
        if self.view.fonts.next_due(now).is_none() && self.view.fonts.loading() {
            // Al vencer un plazo de `font-display`, el texto oculto se muestra.
            self.view.canvas.stale |= !self.view.fonts.is_empty();
        }
        next
    }

    /// Con la pagina cargada y quieta recoge la basura y compacta el heap de los scripts, que
    /// tras la carga tiene mucho hueco. Luego, solo si ha vuelto a haber movimiento.
    fn tidy(&mut self, now: Instant) -> Option<Instant> {
        if !self.parsed || self.dom.js_bytes() < TIDY_MIN {
            return None;
        }
        let count = |d: &Doc| d.dom.script().map_or(0, |s| s.window.gc_count());
        match self.tidy.0 {
            Some(at) if at > now => Some(at),
            // Todavia carga, se mueve o gasta memoria: mas tarde.
            Some(_) if self.busy() || self.view.animating() || self.dom.js_bytes() > self.tidy_bytes + self.tidy_bytes / 16 => {
                self.tidy_bytes = self.dom.js_bytes();
                self.tidy.0 = Some(now + TIDY_AFTER);
                self.tidy.0
            }
            Some(_) => {
                self.js(|w| w.collect_garbage());
                self.tidy = (None, count(self));
                // La proxima, como pronto, tras un buen rato.
                self.tidied = now;
                None
            }
            None if self.tidy.1 != count(self) || self.tidy.1 == 0 => {
                self.tidy_bytes = self.dom.js_bytes();
                self.tidy.0 = Some((now + TIDY_AFTER).max(self.tidied + TIDY_PERIOD));
                self.tidy.0
            }
            None => None,
        }
    }

    fn update_text_input(&mut self, host: &mut dyn Host) {
        let editable = self.editing_root();
        if self.view.ui.edit_host != editable {
            self.view.ui.edit_host = editable;
            self.view.canvas.stale = true;
        }
        let field = self.editing().and_then(|n| {
            let (content, st) = controls::content_box(&self.view, n)?;
            let f = controls::field(&self.view, self.dom.doc(), n, content, &st)?;
            let caret = self.view.shared.forms.borrow().get(n)?.edit.caret;
            Some(f.caret(caret))
        });
        let caret =
            field.or_else(|| editable.and(self.view.selection).and_then(|s| rsm_editing::caret::caret_rect(self.dom.doc(), &self.view.layout, s.focus)));
        let s = self.view.env.px();
        let state = caret.map(|c| IRect::new((c.x * s) as i32, (c.y * s) as i32, 1, (c.h * s).ceil() as i32));
        if self.input.text_input != Some(state) {
            self.input.text_input = Some(state);
            host.text_input_state(state.is_some(), state.unwrap_or_default());
        }
    }
}
