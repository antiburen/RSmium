//! Dibujo de la ventana: tira de pestanas, barra de herramientas, omnibox, barra de
//! marcadores, contenido, buscador, globo de estado, dialogos, menus y burbujas.

use super::Shared;
use super::cmd::Cmd;
use super::omnibox::SugKind;
use super::tab::{Internal, Security, View};
use super::window::*;
use crate::strings as s;
use crate::ui::{Align, Icon, Painter, origin, theme::Theme, url_view};
use rsm_gfx::{Color, DisplayList, ImageQuality, Item, Rect, Transform};
use rsm_sys::window::{HitArea, Rect as SRect};
use std::time::Instant;

type P<'a> = Painter<'a, Hit>;

fn ring(p: &mut P, r: Rect, radius: f32, t: &Theme) {
    p.stroke_rrect(r.inflate(1.0, 1.0), radius + 1.0, 2.0, t.focus_ring);
}

/// Copia una zona de la pagina, que empieza en `origin`, a la superficie de la ventana.
fn copy_rows(img: &rsm_gfx::Image, origin: (i32, i32), px: &mut [u8], stride: usize, r: &SRect) {
    let len = r.width as usize * 4;
    for y in r.y..r.y + r.height {
        let from = ((y - origin.1) as usize * img.width as usize + (r.x - origin.0) as usize) * 4;
        let to = y as usize * stride + r.x as usize * 4;
        if let (Some(s), Some(d)) = (img.data.get(from..from + len), px.get_mut(to..to + len)) {
            d.copy_from_slice(s);
        }
    }
}

/// En `r` (la caja de un video que compone la GPU), donde ninguna capa de la interfaz tapa, deja
/// los pixeles no opacos de la pagina tal cual: transparentes en el hueco del video y
/// semitransparentes donde la pagina pinta encima (los controles de un reproductor).
fn punch(img: &rsm_gfx::Image, origin: (i32, i32), px: &mut [u8], stride: usize, r: &SRect, overlays: &[SRect]) {
    for y in r.y..r.y + r.height {
        for x in r.x..r.x + r.width {
            if overlays.iter().any(|o| o.x <= x && x < o.x + o.width && o.y <= y && y < o.y + o.height) {
                continue;
            }
            // Tal cual (premultiplicado): la GPU lo mezcla encima del video, no aqui.
            let from = ((y - origin.1) as usize * img.width as usize + (x - origin.0) as usize) * 4;
            if let Some(src) = img.data.get(from..from + 4).filter(|p| p[3] < 255)
                && let Some(d) = px.get_mut(y as usize * stride + x as usize * 4..y as usize * stride + x as usize * 4 + 4)
            {
                d.copy_from_slice(src);
            }
        }
    }
}

/// Pinta en `r`, sobre lo de la pagina que ya hay en `px`, la interfaz que flota (lo de `list` desde
/// `from`), sin el fondo de la ventana ni la pagina en memoria: sobre un video de la GPU, sus
/// esquinas redondeadas, sombras y partes translucidas se mezclan con lo que la GPU pone debajo.
fn float_over(raster: &rsm_gfx::Renderer, list: &DisplayList, from: usize, px: &mut [u8], stride: usize, r: &SRect) {
    let mut over = list.clone();
    over.background = Color::TRANSPARENT;
    // La escala de la ventana (el primer elemento) sigue; delante, el origen de `r`.
    over.items.drain(1..from);
    over.items.insert(0, Item::PushTransform(Transform::translate(-(r.x as f32), -(r.y as f32))));
    over.items.push(Item::PopTransform);
    let row = r.width as usize * 4;
    let mut buf = vec![0; row * r.height as usize];
    raster.render(&over, &mut buf, r.width as u32, r.height as u32, row, &[]);
    for (y, line) in buf.chunks_exact(row).enumerate() {
        let at = (r.y as usize + y) * stride + r.x as usize * 4;
        let Some(dst) = px.get_mut(at..at + row) else { continue };
        for (d, s) in dst.as_chunks_mut::<4>().0.iter_mut().zip(line.as_chunks::<4>().0) {
            let inv = 255 - u32::from(s[3]);
            for k in 0..4 {
                d[k] = (u32::from(s[k]) + (u32::from(d[k]) * inv + 127) / 255).min(255) as u8;
            }
        }
    }
}

/// Tras un fallo del proceso de GPU con una ventana, lo que tarda en volver a intentarse.
const GPU_RETRY: std::time::Duration = std::time::Duration::from_secs(5);

impl BrowserWindow {
    /// Pinta lo danado y lo presenta.
    pub fn paint(&mut self, sh: &Shared) {
        if self.w == 0 || self.h == 0 {
            return;
        }
        if !self.full_damage && self.damage.is_empty() && self.page_damage.is_empty() && !self.gpu_video_dirty {
            return;
        }
        self.sync_gpu(sh);
        if self.win.is_minimized() || self.minimized {
            // No se ve, o Windows ya la restauro pero su aviso no ha llegado y la pagina sigue sin
            // pixeles: el dano queda apuntado y con el aviso se pinta entera.
            return;
        }
        if let Some(since) = self.restoring {
            // La pagina solto sus pixeles al minimizar: presentar antes de que vuelva a pintar
            // ensenaria un fotograma en blanco. Con tope, por si no llega a pintar.
            let waiting = matches!(self.tab().view, View::Web) && self.tab().page.is_some_and(|p| !sh.procs.drawn(p));
            if waiting && since.elapsed() < sh.procs.config().first_paint_hold {
                return;
            }
            self.restoring = None;
        }
        self.gpu_video_dirty = false;
        self.third_party = super::pages::third_party_state(self, sh);
        self.compute_layout(sh.profile.settings.show_bookmarks_bar, sh.profile.settings.show_home_button, sh.has_downloads(self.incognito));
        let full = SRect::new(0, 0, self.w as i32, self.h as i32);
        let (cx, cy, cw, ch) = self.layout.content_px;
        let content = match (&self.tab().view, self.tab().page) {
            (View::Web, Some(page)) => sh.procs.content(page).filter(|i| (i.width, i.height) == (cw, ch)).cloned(),
            _ => None,
        };
        let has_surface = match &self.gpu {
            Some(g) => g.has_surface(self.w, self.h),
            None => self.win.has_surface(self.w, self.h),
        };
        let mut ui: Vec<SRect> = if self.full_damage || !has_surface { vec![full] } else { self.damage.iter().filter_map(|r| r.intersect(&full)).collect() };
        // Lo que solo cambio en la pagina se copia tal cual, salvo donde la interfaz tapa.
        let zones = std::mem::take(&mut self.page_damage);
        let mut direct: Vec<SRect> = Vec::new();
        let port = SRect::new(cx, cy, cw as i32, ch as i32);
        for r in zones.iter().filter_map(|r| r.intersect(&port)) {
            if content.is_none() {
                ui.push(r);
                continue;
            }
            direct.push(r);
            ui.extend(self.overlays.iter().filter_map(|o| o.intersect(&r)));
        }
        self.full_damage = false;
        self.damage.clear();
        if ui.contains(&full) {
            ui = vec![full];
            direct.clear();
        }
        let page = self.tab().page;
        let videos = page.map_or(&[][..], |p| sh.procs.videos(p));
        let (w, h) = (self.w, self.h);
        // Videos que compone el proceso de GPU debajo de la ventana (solo si esta presenta por GPU).
        let offset = |r: rsm_protocol::Rect| rsm_protocol::Rect::new(r.x + cx, r.y + cy, r.width, r.height);
        let gpu_layers: Vec<(rsm_protocol::PlayerId, rsm_protocol::gpu::VideoLayer)> = match (&self.gpu, page, &content) {
            (Some(_), Some(page), Some(_)) => videos
                .iter()
                .filter_map(|v| {
                    // Desplazada a la ventana, una caja que el proceso de GPU no aceptaria haria
                    // rechazar la presentacion entera: ese video no va por la GPU.
                    let dest = Some(offset(v.dest)).filter(rsm_protocol::Rect::is_sane)?;
                    let (stream, frame) = sh.procs.media.gpu_layer(page, v.player)?;
                    let a = offset(v.area);
                    let area = SRect::new(a.x, a.y, a.width, a.height).intersect(&port)?;
                    Some((
                        v.player,
                        rsm_protocol::gpu::VideoLayer { stream, frame, dest, area: rsm_protocol::Rect::new(area.x, area.y, area.width, area.height) },
                    ))
                })
                .collect(),
            _ => Vec::new(),
        };
        // Lienzos WebGL que compone el proceso de GPU, igual que los videos, cada uno encima de
        // los que la pagina pinta antes (`after`, contado entre los que van aqui). Con la ventana
        // por GDI no hay capas: la pagina los pinta (se le dice abajo).
        let gl_layers: Vec<rsm_protocol::gpu::GlLayer> = match (&self.gpu, page, &content) {
            (Some(_), Some(page), Some(_)) => sh
                .procs
                .gl_layers(page)
                .into_iter()
                .filter_map(|(context, l)| {
                    let dest = Some(offset(l.dest)).filter(rsm_protocol::Rect::is_sane)?;
                    let a = offset(l.area);
                    let area = SRect::new(a.x, a.y, a.width, a.height).intersect(&port)?;
                    let below = &videos[..usize::from(l.after).min(videos.len())];
                    let after = gpu_layers.iter().filter(|(p, _)| below.iter().any(|v| v.player == *p)).count() as u8;
                    Some(rsm_protocol::gpu::GlLayer {
                        context,
                        dest,
                        area: rsm_protocol::Rect::new(area.x, area.y, area.width, area.height),
                        backdrop: l.backdrop,
                        after,
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        if let Some(page) = page {
            sh.procs.set_gl_layers(page, self.gpu.is_some());
        }
        // Si cambia que videos o lienzos compone la GPU, o donde, su caja se repinta entera.
        let rect = |a: rsm_protocol::Rect| SRect::new(a.x, a.y, a.width, a.height);
        let boxes: Vec<(u64, SRect)> = gpu_layers
            .iter()
            .map(|(p, l)| (u64::from(*p), rect(l.area)))
            .chain(gl_layers.iter().map(|l| (1 << 32 | u64::from(l.context), rect(l.area))))
            .collect();
        if boxes != self.gpu_video_boxes {
            for (_, r) in boxes.iter().chain(&self.gpu_video_boxes) {
                if content.is_some()
                    && let Some(r) = r.intersect(&port)
                {
                    direct.push(r);
                    ui.extend(self.overlays.iter().filter_map(|o| o.intersect(&r)));
                }
            }
            self.gpu_video_boxes = boxes;
        }
        let list = (!ui.is_empty()).then(|| self.record_ui(sh));
        let changed: Vec<SRect> = direct.iter().chain(&ui).copied().collect();
        let stride = self.w as usize * 4;
        let on_gpu: Vec<rsm_protocol::PlayerId> = gpu_layers.iter().map(|l| l.0).collect();
        let overlays = self.overlays.clone();
        let paint = |px: &mut [u8]| {
            if let Some(img) = &content {
                for r in &direct {
                    // Un video tapa toda la zona: se compone directamente, sin copiar antes.
                    let covered = |v: &rsm_protocol::VideoRect| {
                        [v.area, v.dest]
                            .iter()
                            .all(|a| a.x + cx <= r.x && a.y + cy <= r.y && a.x + a.width + cx >= r.x + r.width && a.y + a.height + cy >= r.y + r.height)
                    };
                    if !videos.iter().filter(|v| !on_gpu.contains(&v.player)).any(covered) {
                        copy_rows(img, (cx, cy), px, stride, r);
                    }
                    if let Some(page) = page {
                        sh.procs.composite_videos_except(page, (r.x - cx, r.y - cy, r.width, r.height), px, stride, (cx, cy), &on_gpu);
                    }
                }
            }
            if let Some((list, _)) = &list {
                let irects: Vec<rsm_gfx::IRect> = ui.iter().map(|r| rsm_gfx::IRect::new(r.x, r.y, r.width, r.height)).collect();
                sh.raster.render(list, px, w, h, stride, &irects);
            }
            // Lo que flota sobre un video o un lienzo de la GPU se vuelve a pintar sobre lo de la
            // pagina tal cual: con la pagina compuesta en memoria, alli quedaba otro fotograma.
            if let (Some(img), Some((list, from)), Some(page)) = (&content, &list, page) {
                for area in gpu_layers.iter().map(|l| l.1.area).chain(gl_layers.iter().map(|l| l.area)) {
                    let area = SRect::new(area.x, area.y, area.width, area.height);
                    for r in ui.iter().filter_map(|u| u.intersect(&area)) {
                        for r in overlays.iter().filter_map(|o| o.intersect(&r)) {
                            copy_rows(img, (cx, cy), px, stride, &r);
                            sh.procs.composite_videos_except(page, (r.x - cx, r.y - cy, r.width, r.height), px, stride, (cx, cy), &on_gpu);
                            float_over(&sh.raster, list, *from, px, stride, &r);
                        }
                    }
                }
            }
            // Donde la pagina deja ver un video de la GPU y la interfaz no tapa, transparente:
            // el proceso de GPU pone el video debajo.
            if let Some(img) = &content {
                for area in gpu_layers.iter().map(|l| l.1.area).chain(gl_layers.iter().map(|l| l.area)) {
                    let area = SRect::new(area.x, area.y, area.width, area.height);
                    for r in changed.iter().filter_map(|c| c.intersect(&area)) {
                        punch(img, (cx, cy), px, stride, &r, &overlays);
                    }
                }
            }
        };
        let layers: Vec<rsm_protocol::gpu::VideoLayer> = gpu_layers.iter().map(|l| l.1).collect();
        match &mut self.gpu {
            Some(g) => {
                if g.draw(w, h, &changed, &layers, &gl_layers, paint).is_err() {
                    // El proceso de GPU fallo o no llego a tiempo: de vuelta a GDI en el acto,
                    // repintando todo, y otro intento dentro de un rato. Los lienzos WebGL los
                    // vuelve a pintar la pagina.
                    self.gpu = None;
                    if let Some(page) = page {
                        sh.procs.set_gl_layers(page, false);
                    }
                    self.gpu_retry = Some(Instant::now() + GPU_RETRY);
                    self.full_damage = true;
                    self.win.request_redraw();
                }
            }
            None => {
                sh.counts.gdi_frames.set(sh.counts.gdi_frames.get() + 1);
                let _ = self.win.draw(w, h, &changed, paint);
            }
        }
        self.release_covered_surface();
        self.last_paint = Some(Instant::now());
    }

    /// Con la ventana entera ya presentada por la GPU, la superficie de GDI queda tapada y no
    /// hace falta. La confirmacion puede llegar despues de pintar.
    pub fn release_covered_surface(&self) {
        if self.gpu.as_ref().is_some_and(|g| g.has_surface(self.w, self.h) && g.up_to_date()) {
            self.win.release_surface(false);
        }
    }

    /// Con la ventana minimizada, suelta sus pixeles: la superficie de GDI y la copia que se
    /// sube a la GPU. Al volver se pinta entera.
    pub fn release_pixels(&mut self) {
        self.win.release_surface(true);
        if let Some(g) = &mut self.gpu {
            g.release_copy();
        }
    }

    /// El proceso de GPU de esta ventana: incognito tiene el suyo.
    pub fn gpu_host<'a>(&self, sh: &'a Shared) -> &'a crate::host::gpu::GpuHost {
        if self.incognito { &sh.procs.gpu_incognito } else { &sh.procs.gpu }
    }

    /// Si hay algo pendiente con el proceso de GPU que requiera pasar por `paint`.
    pub fn gpu_needs_paint(&self, sh: &Shared) -> bool {
        self.gpu_pending.is_some()
            || self.gpu.as_ref().is_some_and(|g| !g.alive() || g.wants_redraw())
            || (self.gpu.is_none() && self.gpu_epoch != Some(self.gpu_host(sh).epoch()))
            || self.gpu_retry.is_some_and(|t| Instant::now() >= t)
    }

    /// Pasa a presentar por el proceso de GPU cuando esta disponible, y vuelve a GDI si muere.
    /// Nunca espera: la superficie se pide y se usa cuando llega.
    fn sync_gpu(&mut self, sh: &Shared) {
        use crate::host::gpu::{GpuPending, PendingState};
        let host = self.gpu_host(sh);
        if self.incognito {
            host.ensure_started();
        }
        if self.gpu.as_ref().is_some_and(|g| !g.alive()) {
            self.gpu = None;
            self.full_damage = true;
        }
        if let Some(p) = self.gpu_pending.take() {
            match p.poll(&self.win) {
                PendingState::Ready(g) => {
                    self.gpu = Some(g);
                    self.full_damage = true;
                }
                PendingState::Waiting(p) => self.gpu_pending = Some(p),
                PendingState::Failed => self.gpu_retry = Some(Instant::now() + GPU_RETRY),
            }
        }
        let epoch = host.epoch();
        let due = self.gpu_retry.is_none_or(|t| Instant::now() >= t);
        if self.gpu.is_none() && self.gpu_pending.is_none() && due && (self.gpu_epoch != Some(epoch) || self.gpu_retry.is_some()) {
            self.gpu_epoch = Some(epoch);
            self.gpu_retry = None;
            self.gpu_pending = GpuPending::request(host, &self.win);
        }
    }

    /// Lista de dibujo de la ventana entera, con la pagina debajo de la interfaz.
    /// Con el numero del primer elemento de lo que flota sobre la pagina.
    fn record_ui(&mut self, sh: &Shared) -> (DisplayList, usize) {
        let t = *self.theme();
        let mut p: P = Painter::new(&sh.ui, t.frame);
        p.b.push_transform(Transform::scale(self.scale, self.scale));
        let mut actions = Vec::new();
        self.keep_question_focus();
        let above = self.paint_all(&mut p, sh, &t, &mut actions);
        // El aviso, lo ultimo: nada lo tapa. Flota su caja justa, no la holgada de su texto, que
        // alrededor dejaria de verse el video que pone debajo la GPU.
        if self.layout.fullscreen {
            self.paint_fullscreen_recording(&mut p, self.layout.content);
        }
        let floating = p.b.len();
        let notice = self.paint_fullscreen_notice(&mut p, sh, self.layout.content);
        p.b.pop_transform();
        self.page_actions = actions;
        self.hits = std::mem::take(&mut p.hits);
        // Tapada (algo encima de sus botones, o las sugerencias del omnibox), no cuenta como vista.
        let answer = |h: &Hit| matches!(h, Hit::PermAllow | Hit::PermBlock | Hit::DownloadsAllow | Hit::DownloadsBlock | Hit::DialogOk | Hit::DialogCancel);
        let on_top = |(r, h): &(Rect, Hit)| self.hit_at(r.x + r.w / 2.0, r.y + r.h / 2.0) == Some(*h);
        let covered = self.omni.focused && self.omni.popup || !self.hits.iter().filter(|x| answer(&x.1)).all(on_top);
        self.question.painted(self.tab().question().filter(|_| !covered), sh.clock.now());
        let list = p.b.finish();
        let s = self.scale;
        let outer = |r: Rect| {
            let r = Rect::new(r.x * s, r.y * s, r.w * s, r.h * s).round_out();
            SRect::new(r.x, r.y, r.w, r.h)
        };
        let from = above.min(floating);
        self.overlays = list.items[from..floating].iter().filter_map(|i| i.bounds()).chain(notice).map(outer).collect();
        (list, from)
    }

    /// Devuelve cuantos elementos quedan debajo de la interfaz que flota sobre la pagina.
    fn paint_all(&mut self, p: &mut P, sh: &Shared, t: &Theme, actions: &mut Vec<crate::app::cmd::PageAction>) -> usize {
        let l = self.layout.clone();
        if !l.fullscreen {
            self.paint_strip(p, sh, t, &l);
            self.paint_toolbar(p, sh, t, &l);
        }
        if let Some(bm) = l.bookmarks {
            self.paint_bookmarks(p, sh, t, bm);
        }
        if let Some(r) = l.notice {
            self.paint_notice(p, t, r);
        }
        // Contenido.
        let c = l.content;
        p.hit(c, Hit::Content);
        let tab = self.tab();
        match &tab.view {
            View::Web => {
                p.rect(c, t.content);
                // Con el mismo tope con que el host le niega la entrada a la pagina nueva.
                let hold = sh.procs.config().first_paint_hold;
                let held = tab.held.as_ref().filter(|h| h.1.elapsed() < hold).map(|h| &h.0);
                if let Some(page) = tab.page
                    && let Some(img) = sh.procs.content(page).or(held)
                {
                    let r = Rect::new(c.x, c.y, img.width as f32 / self.scale, img.height as f32 / self.scale);
                    // Con videos, la interfaz que flota encima necesita la pagina ya compuesta.
                    let whole = (!sh.procs.videos(page).is_empty())
                        .then(|| sh.procs.snapshot(page))
                        .flatten()
                        .and_then(|d| rsm_gfx::Image::new(img.width, img.height, d));
                    p.b.draw_image(whole.as_ref().unwrap_or(img), r, ImageQuality::Pixelated);
                }
            }
            _ => {
                let mut pa = Vec::new();
                super::pages::paint(p, self, sh, t, c, &mut pa);
                actions.extend(pa);
                if let Some(f) = self.page_focus
                    && let Some((r, _)) = p.hits.iter().find(|(_, h)| *h == Hit::Page(f)).copied()
                {
                    ring(p, r, 6.0, t);
                }
            }
        }
        let above = p.b.len();
        if let Some(fr) = l.find {
            self.paint_find(p, sh, t, fr);
        }
        self.paint_status(p, t, c);
        self.paint_modal(p, t, c);
        crate::autofill_ui::paint(self, p, sh, t, c);
        if self.omni.focused && self.omni.popup {
            self.paint_popup(p, sh, t, &l);
        }
        self.paint_overlay(p, sh, t, &l);
        above
    }

    fn paint_strip(&self, p: &mut P, sh: &Shared, t: &Theme, l: &Layout) {
        p.rect(l.strip, if self.focused { t.frame } else { t.frame_inactive });
        let now = Instant::now();
        let active = self.active;
        let dragging = self.drag.as_ref().filter(|d| d.moved).map(|d| d.index);
        let order: Vec<usize> = (0..self.tabs.len())
            .filter(|&i| i != active && Some(i) != dragging)
            .chain(std::iter::once(active).filter(|_| Some(active) != dragging))
            .chain(dragging)
            .collect();
        for (k, &i) in order.iter().enumerate() {
            let Some(mut r) = l.tabs.get(i).copied() else { continue };
            if Some(i) == dragging
                && let Some(d) = &self.drag
            {
                r.x = (d.x - d.grab_dx).clamp(TAB_START, l.new_tab.x - r.w);
            }
            let tab = &self.tabs[i];
            let is_active = i == active;
            let hovered = matches!(self.hover, Some(Hit::Tab(j) | Hit::TabClose(j) | Hit::TabSound(j)) if j == i);
            if is_active {
                // Pestana activa unida a la barra con "pies" curvos.
                let body = Rect::new(r.x, r.y, r.w, r.h + 1.0);
                p.b.rounded_rect(body, rsm_gfx::Radii([(8.0, 8.0), (8.0, 8.0), (0.0, 0.0), (0.0, 0.0)]), t.toolbar);
                for (fx, flip) in [(r.x - 8.0, false), (r.right(), true)] {
                    let mut path = rsm_gfx::Path::new();
                    let y1 = r.bottom() + 1.0;
                    if flip {
                        path.move_to(fx, y1 - 8.0);
                        path.quad_to(fx, y1, fx + 8.0, y1);
                        path.line_to(fx, y1);
                    } else {
                        path.move_to(fx + 8.0, y1 - 8.0);
                        path.quad_to(fx + 8.0, y1, fx, y1);
                        path.line_to(fx + 8.0, y1);
                    }
                    path.close();
                    p.b.fill_path(path, rsm_gfx::FillRule::NonZero, t.toolbar);
                }
            } else {
                if hovered {
                    p.rrect(Rect::new(r.x + 2.0, r.y + 3.0, r.w - 4.0, r.h - 6.0), 8.0, t.tab_hover);
                }
                // Separador con la siguiente si ninguna de las dos esta activa ni resaltada.
                let next_active = i + 1 == active;
                if !hovered && !next_active && i + 1 < self.tabs.len() && k < order.len() {
                    p.rect(Rect::new(r.right() - 0.5, r.y + 9.0, 1.0, r.h - 18.0), t.separator);
                }
            }
            p.hit(r, Hit::Tab(i));
            // Contenido de la pestana.
            let narrow = r.w < 60.0;
            let show_close = !tab.pinned && (is_active || !narrow);
            let icon_x = if tab.pinned || (narrow && !is_active) { r.x + (r.w - 16.0) / 2.0 } else { r.x + 12.0 };
            let icon = Rect::new(icon_x, r.y + (r.h - 16.0) / 2.0, 16.0, 16.0);
            if tab.loading {
                let ang = now.duration_since(tab.load_start).as_secs_f32() * 6.0;
                let mut path = rsm_gfx::Path::new();
                path.arc(rsm_gfx::Point::new(icon.x + 8.0, icon.y + 8.0), 6.5, 6.5, ang, 4.2, false);
                let col = if tab.nav.as_ref().is_some_and(|n| n.doc.is_none()) { t.text_dim } else { t.accent };
                p.b.stroke_path(path, rsm_gfx::Stroke { width: 2.0, cap: rsm_gfx::LineCap::Round, ..Default::default() }, col);
            } else if let Some(img) = tab.favicon() {
                p.b.draw_image(img, icon, ImageQuality::High);
            } else {
                let ic = match tab.view {
                    View::Error(_) => Icon::Warning,
                    View::Internal(Internal::NewTab) | View::Blank => Icon::Globe,
                    View::Internal(Internal::Settings | Internal::ClearData) => Icon::Settings,
                    View::Internal(Internal::History) => Icon::History,
                    View::Internal(Internal::Downloads) => Icon::Download,
                    View::Internal(Internal::Bookmarks) => Icon::Star,
                    _ => Icon::Globe,
                };
                p.icon(ic, icon, if is_active { t.tab_text } else { t.tab_text_inactive });
            }
            self.paint_recording_dot(p, i, r.w, icon);
            if !tab.pinned && r.w >= 52.0 {
                let tx = icon.right() + 8.0;
                let mut right = if show_close { r.right() - 30.0 } else { r.right() - 10.0 };
                if tab.audible || tab.muted {
                    let sr = Rect::new(right - 20.0, r.y + (r.h - 20.0) / 2.0, 20.0, 20.0);
                    if self.hover == Some(Hit::TabSound(i)) {
                        p.rrect(sr, 10.0, t.button_hover);
                    }
                    p.icon(if tab.muted { Icon::SoundOff } else { Icon::Sound }, sr.inflate(-3.0, -3.0), t.icon);
                    p.hit(sr, Hit::TabSound(i));
                    right -= 24.0;
                }
                let tr = Rect::new(tx, r.y, (right - tx).max(0.0), r.h);
                let title = tab.url_title().map_or_else(|| tab.title(), |u| url_view::fit(u, p, 12.0, tr.w));
                p.text_in(&title, tr, 12.0, if is_active { t.tab_text } else { t.tab_text_inactive }, false, Align::Left);
            }
            if show_close {
                let cr = Rect::new(r.right() - 28.0, r.y + (r.h - 20.0) / 2.0, 20.0, 20.0);
                if self.hover == Some(Hit::TabClose(i)) {
                    p.rrect(cr, 10.0, t.button_hover);
                }
                p.icon(Icon::Close, cr.inflate(-3.0, -3.0), t.icon);
                p.hit(cr, Hit::TabClose(i));
            }
        }
        // Boton de pestana nueva.
        let nt = l.new_tab;
        if self.hover == Some(Hit::NewTab) {
            p.rrect(nt, 14.0, t.button_hover);
        }
        p.icon(Icon::Plus, nt.inflate(-6.0, -6.0), t.icon);
        p.hit(nt, Hit::NewTab);
        if self.incognito {
            let r = Rect::new(l.caption[0].x - INCOGNITO_W + 4.0, TAB_TOP + 4.0, INCOGNITO_W - 12.0, 26.0);
            p.rrect(r, 13.0, t.omnibox);
            p.icon(Icon::Incognito, Rect::new(r.x + 8.0, r.y + 4.0, 18.0, 18.0), t.text);
            p.text_in(s::INCOGNITO, Rect::new(r.x + 30.0, r.y, r.w - 34.0, r.h), 12.0, t.text, false, Align::Left);
        }
        // Botones del marco.
        let icons = [Icon::Minimize, if self.maximized { Icon::Restore } else { Icon::Maximize }, Icon::WinClose];
        let areas = [HitArea::Minimize, HitArea::Maximize, HitArea::Close];
        for ((r, ic), a) in l.caption.iter().zip(icons).zip(areas) {
            let hot = self.caption_hover == Some(a);
            let mut col = t.icon;
            if hot && a == HitArea::Close {
                p.rect(*r, Color::rgb(0xC4, 0x2B, 0x1C));
                col = Color::WHITE;
            } else if hot {
                p.rect(*r, t.button_hover);
            }
            p.icon(ic, Rect::new(r.x + (r.w - 20.0) / 2.0, r.y + (r.h - 20.0) / 2.0, 20.0, 20.0), col);
        }
        let _ = sh;
    }

    fn tool_button(&self, p: &mut P, t: &Theme, r: Rect, ic: Icon, hit: Hit, enabled: bool) {
        if enabled && self.hover == Some(hit) {
            p.rrect(r, r.h / 2.0, if self.pressed == Some(hit) { t.button_pressed } else { t.button_hover });
        }
        p.icon(ic, r.inflate(-7.0, -7.0), if enabled { t.icon } else { t.icon_disabled });
        if matches!(self.focus, Focus::Toolbar(i) if TOOLBAR_ORDER[i] == hit) {
            ring(p, r, r.h / 2.0, t);
        }
        if enabled {
            p.hit(r, hit);
        }
    }

    fn paint_toolbar(&self, p: &mut P, sh: &Shared, t: &Theme, l: &Layout) {
        p.rect(l.toolbar, t.toolbar);
        let tab = self.tab();
        self.tool_button(p, t, l.back, Icon::Back, Hit::Back, tab.can_back());
        self.tool_button(p, t, l.forward, Icon::Forward, Hit::Forward, tab.can_forward());
        self.tool_button(p, t, l.reload, if tab.loading { Icon::Close } else { Icon::Reload }, Hit::Reload, true);
        if let Some(h) = l.home {
            self.tool_button(p, t, h, Icon::Home, Hit::Home, true);
        }
        if let Some(d) = l.downloads {
            self.tool_button(p, t, d, Icon::Download, Hit::Downloads, true);
            if let Some(prog) = sh.download_progress(self.incognito) {
                let mut path = rsm_gfx::Path::new();
                path.arc(
                    rsm_gfx::Point::new(d.x + d.w / 2.0, d.y + d.h / 2.0),
                    13.0,
                    13.0,
                    -std::f32::consts::FRAC_PI_2,
                    prog.max(0.05) * std::f32::consts::TAU,
                    false,
                );
                p.b.stroke_path(path, rsm_gfx::Stroke { width: 2.0, ..Default::default() }, t.accent);
            }
        }
        self.tool_button(p, t, l.menu, Icon::Menu, Hit::AppMenu, true);
        self.paint_omnibox(p, sh, t, l);
        if l.bookmarks.is_none() {
            p.rect(Rect::new(0.0, l.toolbar.bottom() - 1.0, l.w, 1.0), t.separator);
        }
    }

    fn paint_omnibox(&self, p: &mut P, sh: &Shared, t: &Theme, l: &Layout) {
        let o = l.omnibox;
        let tab = self.tab();
        let focused = self.omni.focused;
        let bg = if focused {
            t.toolbar
        } else if self.hover == Some(Hit::Omnibox) {
            t.omnibox_hover
        } else {
            t.omnibox
        };
        p.rrect(o, o.h / 2.0, bg);
        if focused {
            p.stroke_rrect(o, o.h / 2.0, 2.0, t.focus_ring);
        }
        p.hit(o, Hit::Omnibox);
        // Indicador de seguridad.
        let (icon, label, col) = match (&tab.security, &tab.view) {
            (_, View::Error(super::nav::ErrorKind::Cert { .. })) | (Security::Dangerous, _) => (Icon::Warning, Some(s::NOT_SECURE), t.danger),
            (Security::Secure(_), _) => (Icon::Tune, None, t.icon),
            (Security::Insecure, _) => (Icon::Info, Some(s::NOT_SECURE), t.icon),
            (Security::File, _) => (Icon::Document, None, t.icon),
            (Security::Internal, _) => (Icon::Info, None, t.icon),
            (Security::None, _) => (Icon::Search, None, t.icon),
        };
        let right = l.recording.or(l.location).or(l.popup).or(l.zoom).map_or(l.star.x, |r| r.x) - 6.0;
        let url = tab.display_url().filter(|u| Internal::from_url(u) != Some(Internal::NewTab)).map(url_view::Shown::of);
        // Con la ventana estrecha, el texto del aviso cede su sitio al dominio.
        let needed = url.as_ref().map_or(0.0, |u| sh.ui.measure(&u.essential(), 14.0, false));
        let label = label.filter(|lbl| l.site.x + 44.0 + sh.ui.measure(lbl, 13.0, false) + needed <= right);
        let mut chip = l.site;
        if let Some(lbl) = label.filter(|_| !focused) {
            chip.w = 34.0 + sh.ui.measure(lbl, 13.0, false);
        }
        let chip_hover = self.hover == Some(Hit::SiteInfo) || matches!(self.overlay, Some(Overlay::SiteInfo));
        if chip_hover {
            p.rrect(chip, 14.0, t.button_hover);
        }
        p.icon(icon, Rect::new(chip.x + 5.0, chip.y + 5.0, 18.0, 18.0), col);
        if let Some(lbl) = label.filter(|_| !focused) {
            p.text_in(lbl, Rect::new(chip.x + 28.0, chip.y, chip.w - 30.0, chip.h), 13.0, col, false, Align::Left);
            p.rect(Rect::new(chip.right() + 4.0, chip.y + 7.0, 1.0, chip.h - 14.0), t.separator);
        }
        if matches!(self.focus, Focus::Toolbar(i) if TOOLBAR_ORDER[i] == Hit::SiteInfo) {
            ring(p, chip, 14.0, t);
        }
        p.hit(chip, Hit::SiteInfo);
        let tx = if label.is_some() && !focused { chip.right() + 10.0 } else { o.x + 38.0 };
        let text_r = Rect::new(tx, o.y, (right - tx).max(10.0), o.h);
        p.b.push_clip_rect(text_r);
        let size = 14.0;
        let base = p.baseline(text_r, size);
        if focused {
            let (txt, cur) = self.omni.edit.display();
            let carets = sh.ui.carets(&txt, size);
            let at = |b: usize| carets.iter().find(|c| c.0 >= b).map_or(0.0, |c| c.1);
            let caret_x = at(cur);
            let scroll = (caret_x - text_r.w + 4.0).max(0.0);
            if self.omni.edit.has_selection() && self.omni.edit.preedit.is_none() {
                let (a, b) = self.omni.edit.selection();
                p.rect(Rect::new(tx + at(a) - scroll, o.y + 8.0, at(b) - at(a), o.h - 16.0), t.selection);
            }
            if txt.is_empty() {
                let (engine, _) = sh.profile.settings.engine();
                p.text(&s::omnibox_placeholder(&engine), tx, base, size, t.text_dim, false);
            }
            p.text(&txt, tx - scroll, base, size, t.text, false);
            if let Some((pre, _)) = &self.omni.edit.preedit {
                let w = sh.ui.measure(pre, size, false);
                p.rect(Rect::new(tx + caret_x - scroll, base + 2.0, w, 1.0), t.text);
            } else {
                p.rect(Rect::new(tx + caret_x - scroll, o.y + 9.0, 1.0, o.h - 18.0), t.text);
            }
        } else {
            match &url {
                Some(u) => u.fit(|x| sh.ui.measure(x, size, false) <= text_r.w).paint(p, tx, base, size, t.text, t.text_dim),
                None => {
                    let (engine, _) = sh.profile.settings.engine();
                    p.text(&s::omnibox_placeholder(&engine), tx, base, size, t.text_dim, false);
                }
            }
        }
        p.b.pop_clip();
        if let Some(z) = l.zoom {
            if self.hover == Some(Hit::Zoom) {
                p.rrect(z, 14.0, t.button_hover);
            }
            p.icon(if tab.zoom > 1.0 { Icon::ZoomIn } else { Icon::ZoomOut }, z.inflate(-5.0, -5.0), t.icon);
            p.hit(z, Hit::Zoom);
        }
        if let Some(pr) = l.popup {
            if self.hover == Some(Hit::Popup) {
                p.rrect(pr, 14.0, t.button_hover);
            }
            p.icon(Icon::NewWindow, pr.inflate(-5.0, -5.0), t.danger);
            p.hit(pr, Hit::Popup);
        }
        if let Some(r) = l.recording {
            self.paint_recording_button(p, r, t.button_hover);
        }
        if let Some(r) = l.third_party {
            if self.hover == Some(Hit::ThirdParty) || matches!(self.overlay, Some(Overlay::ThirdParty)) {
                p.rrect(r, 14.0, t.button_hover);
            }
            p.icon(if self.third_party == Some(true) { Icon::Eye } else { Icon::EyeOff }, r.inflate(-5.0, -5.0), t.icon);
            p.hit(r, Hit::ThirdParty);
        }
        if let Some(r) = l.location {
            p.icon(Icon::Location, r.inflate(-5.0, -5.0), t.accent);
        }
        let starred = tab.url().is_some_and(|u| sh.profile.is_bookmarked(u.as_str()));
        if tab.url().is_some() && tab.is_internal() != Some(Internal::NewTab) {
            if self.hover == Some(Hit::Star) {
                p.rrect(l.star, 14.0, t.button_hover);
            }
            p.icon(if starred { Icon::StarFilled } else { Icon::Star }, l.star.inflate(-5.0, -5.0), if starred { t.accent } else { t.icon });
            if matches!(self.focus, Focus::Toolbar(i) if TOOLBAR_ORDER[i] == Hit::Star) {
                ring(p, l.star, 14.0, t);
            }
            p.hit(l.star, Hit::Star);
        }
    }

    fn paint_bookmarks(&self, p: &mut P, sh: &Shared, t: &Theme, r: Rect) {
        p.rect(r, t.toolbar);
        p.rect(Rect::new(0.0, r.bottom() - 1.0, r.w, 1.0), t.separator);
        let mut x = 8.0;
        if sh.profile.bookmarks.is_empty() {
            p.text_in(s::BOOKMARKS_EMPTY_BAR, Rect::new(14.0, r.y, r.w - 28.0, r.h), 12.0, t.text_dim, false, Align::Left);
            return;
        }
        for (i, b) in sh.profile.bookmarks.iter().enumerate() {
            let title = sh.ui.ellipsize(&b.title, 12.0, false, 150.0);
            let w = 32.0 + sh.ui.measure(&title, 12.0, false);
            if x + w > r.w - 8.0 {
                break;
            }
            let br = Rect::new(x, r.y + 4.0, w, r.h - 8.0);
            if self.hover == Some(Hit::Bookmark(i)) {
                p.rrect(br, 12.0, t.button_hover);
            }
            p.icon(Icon::Globe, Rect::new(x + 8.0, br.y + (br.h - 16.0) / 2.0, 16.0, 16.0), t.icon);
            p.text_in(&title, Rect::new(x + 28.0, br.y, w - 30.0, br.h), 12.0, t.text, false, Align::Left);
            p.hit(br, Hit::Bookmark(i));
            x += w + 2.0;
        }
    }

    fn paint_find(&self, p: &mut P, sh: &Shared, t: &Theme, r: Rect) {
        p.shadow(r, 8.0, 12.0, t.shadow);
        p.rrect(r, 8.0, t.menu);
        p.hit(r, Hit::Overlay);
        let field = Rect::new(r.x + 10.0, r.y + 7.0, r.w - 160.0, r.h - 14.0);
        p.hit(field, Hit::FindField);
        let size = 14.0;
        let base = p.baseline(field, size);
        let (txt, cur) = self.find.edit.display();
        p.b.push_clip_rect(field);
        let carets = sh.ui.carets(&txt, size);
        let at = |b: usize| carets.iter().find(|c| c.0 >= b).map_or(0.0, |c| c.1);
        if self.find.edit.has_selection() {
            let (a, b) = self.find.edit.selection();
            p.rect(Rect::new(field.x + 4.0 + at(a), field.y + 4.0, at(b) - at(a), field.h - 8.0), t.selection);
        }
        p.text(&txt, field.x + 4.0, base, size, t.text, false);
        if self.focus == Focus::Find {
            p.rect(Rect::new(field.x + 4.0 + at(cur), field.y + 6.0, 1.0, field.h - 12.0), t.text);
        }
        p.b.pop_clip();
        let (active, total) = self.tab().find_result;
        let count = format!("{active}/{total}");
        p.text_in(&count, Rect::new(field.right() + 4.0, r.y, 44.0, r.h), 12.0, t.text_dim, false, Align::Right);
        p.rect(Rect::new(field.right() + 54.0, r.y + 10.0, 1.0, r.h - 20.0), t.separator);
        let mut bx = field.right() + 60.0;
        for (ic, h) in [(Icon::ChevronUp, Hit::FindPrev), (Icon::ChevronDown, Hit::FindNext), (Icon::Close, Hit::FindClose)] {
            let br = Rect::new(bx, r.y + 7.0, 30.0, 32.0);
            if self.hover == Some(h) {
                p.rrect(br, 15.0, t.button_hover);
            }
            p.icon(ic, br.inflate(-7.0, -8.0), t.icon);
            p.hit(br, h);
            bx += 32.0;
        }
    }

    fn paint_status(&self, p: &mut P, t: &Theme, c: Rect) {
        let tab = self.tab();
        let room = c.w * 0.6 - 16.0;
        let text = if let Some(u) = &tab.hover_url {
            url_view::fit(u, p, 12.0, room)
        } else if let Some(n) = tab.nav.as_ref().filter(|n| n.doc.is_none() && n.started.elapsed().as_millis() > 300) {
            let fonts = p.fonts;
            s::waiting_for(&origin::elide_line(n.url.host_str().unwrap_or(""), |h| fonts.measure(&s::waiting_for(h), 12.0, false) <= room))
        } else {
            return;
        };
        let w = (p.fonts.measure(&text, 12.0, false) + 16.0).min(c.w * 0.6);
        let r = Rect::new(c.x, c.bottom() - 24.0, w, 24.0);
        p.b.rounded_rect(r, rsm_gfx::Radii([(0.0, 0.0), (6.0, 6.0), (0.0, 0.0), (0.0, 0.0)]), t.status);
        p.stroke_rrect(r, 0.0, 1.0, t.separator);
        p.text_in(&text, Rect::new(r.x + 8.0, r.y, r.w - 12.0, r.h), 12.0, t.text, false, Align::Left);
    }

    pub(crate) fn button(&self, p: &mut P, t: &Theme, r: Rect, label: &str, hit: Hit, primary: bool) {
        let hot = self.hover == Some(hit);
        if primary {
            p.rrect(r, r.h / 2.0, t.accent);
            if hot {
                p.rrect(r, r.h / 2.0, t.button_hover);
            }
            p.text_in(label, r, 13.0, t.on_accent, true, Align::Center);
        } else {
            p.stroke_rrect(r, r.h / 2.0, 1.0, t.separator);
            if hot {
                p.rrect(r, r.h / 2.0, t.button_hover);
            }
            p.text_in(label, r, 13.0, t.accent, true, Align::Center);
        }
        p.hit(r, hit);
    }

    /// Dialogos de la pagina, permisos y pagina que no responde (modales sobre el contenido).
    fn paint_modal(&self, p: &mut P, t: &Theme, c: Rect) {
        let tab = self.tab();
        let w = 440.0f32.min(c.w - 24.0);
        let x = c.x + (c.w - w) / 2.0;
        if let Some(d) = &tab.dialog {
            self.paint_dialog(p, t, c, d);
        } else if tab.hung {
            let r = Rect::new(x, c.y + 12.0, w, 128.0);
            p.shadow(r, 10.0, 18.0, t.shadow);
            p.rrect(r, 10.0, t.menu);
            p.hit(r, Hit::Overlay);
            p.text_in(s::HANG_TITLE, Rect::new(r.x + 24.0, r.y + 16.0, w - 48.0, 24.0), 15.0, t.text, true, Align::Left);
            p.paragraph(s::HANG_TEXT, r.x + 24.0, r.y + 48.0, w - 48.0, 13.0, t.text_dim, 19.0);
            self.button(p, t, Rect::new(r.right() - 24.0 - 150.0, r.bottom() - 50.0, 150.0, 34.0), s::HANG_KILL, Hit::HangKill, true);
            self.button(p, t, Rect::new(r.right() - 24.0 - 250.0, r.bottom() - 50.0, 92.0, 34.0), s::HANG_WAIT, Hit::HangWait, false);
        } else if let Some(pp) = &tab.permission {
            // Acceso al almacenamiento: lo pide un marco y vale solo dentro de este sitio.
            let what = match (pp.kind, tab.url().and_then(|u| u.host_str())) {
                (rsm_protocol::PermissionKind::StorageAccess, Some(top)) => {
                    let fonts = p.fonts;
                    s::storage_access_prompt(&origin::elide(top, |h| fonts.measure(h, 13.0, false) <= 274.0))
                }
                (k, _) => s::permission_name(k).to_string(),
            };
            self.paint_question(p, t, &pp.origin.serialize(), &what, [Hit::PermAllow, Hit::PermBlock]);
        } else if let Some(dp) = &tab.download_prompt {
            self.paint_question(p, t, &dp.origin, s::MULTIPLE_DOWNLOADS, [Hit::DownloadsAllow, Hit::DownloadsBlock]);
        }
    }

    /// La barra de una pregunta: quien pide, que pide y las respuestas (permitir y bloquear).
    fn paint_question(&self, p: &mut P, t: &Theme, origin: &str, what: &str, [allow, block]: [Hit; 2]) {
        let o = self.layout.omnibox;
        let fonts = p.fonts;
        let title = origin::lines(origin, s::wants, |l| fonts.measure(l, 13.0, true) <= 300.0);
        let fits = |l: &str| fonts.measure(l, 13.0, false) <= 274.0;
        let what: Vec<String> = crate::ui::wrap(fonts, what, 13.0, 274.0).iter().flat_map(|l| origin::break_line(l, fits)).collect();
        let above = 20.0 * (title.len() - 1) as f32;
        let r = Rect::new(o.x, o.bottom() + 6.0, 340.0, 140.0 + above + 20.0 * what.len().saturating_sub(2) as f32);
        p.shadow(r, 10.0, 18.0, t.shadow);
        p.rrect(r, 10.0, t.menu);
        p.hit(r, Hit::Overlay);
        for (i, line) in title.iter().enumerate() {
            p.text_in(line, Rect::new(r.x + 20.0, r.y + 14.0 + i as f32 * 20.0, 300.0, 22.0), 13.0, t.text, true, Align::Left);
        }
        p.icon(Icon::Info, Rect::new(r.x + 20.0, r.y + 48.0 + above, 18.0, 18.0), t.icon);
        for (i, line) in what.iter().enumerate() {
            p.text_in(line, Rect::new(r.x + 46.0, r.y + 46.0 + above + i as f32 * 20.0, 274.0, 22.0), 13.0, t.text, false, Align::Left);
        }
        for (i, label, hit, x) in [(1, s::ALLOW, allow, 96.0), (0, s::BLOCK, block, 200.0)] {
            let b = Rect::new(r.right() - 20.0 - x, r.bottom() - 48.0, 96.0, 34.0);
            self.button(p, t, b, label, hit, false);
            if self.focus == Focus::Question(i) {
                ring(p, b, b.h / 2.0, t);
            }
        }
    }

    fn paint_popup(&self, p: &mut P, sh: &Shared, t: &Theme, l: &Layout) {
        let o = l.omnibox;
        let rows = self.omni.suggestions.len();
        let rh = 36.0;
        let r = Rect::new(o.x, o.bottom() + 4.0, o.w, rows as f32 * rh + 12.0);
        p.shadow(r, 12.0, 18.0, t.shadow);
        p.rrect(r, 12.0, t.menu);
        p.hit(r, Hit::Overlay);
        for (i, sg) in self.omni.suggestions.iter().enumerate() {
            let row = Rect::new(r.x, r.y + 6.0 + i as f32 * rh, r.w, rh);
            if i == self.omni.selected {
                p.rect(row, t.row_selected);
            } else if self.hover == Some(Hit::Suggestion(i)) {
                p.rect(row, t.menu_hover);
            }
            let ic = match sg.kind {
                SugKind::Search => Icon::Search,
                SugKind::History => Icon::History,
                SugKind::Bookmark => Icon::Star,
                SugKind::Url => Icon::Globe,
            };
            p.icon(ic, Rect::new(row.x + 14.0, row.y + 9.0, 18.0, 18.0), t.icon);
            let text = match sg.kind {
                SugKind::Search => sg.text.clone(),
                _ => url_view::fit_str(&sg.url, p, 14.0, row.w * 0.55),
            };
            let tw = sh.ui.measure(&text, 14.0, false).min(row.w * 0.55);
            p.text_in(&text, Rect::new(row.x + 44.0, row.y, tw + 2.0, rh), 14.0, t.text, false, Align::Left);
            if !sg.detail.is_empty() {
                let dx = row.x + 44.0 + tw + 8.0;
                let det = format!("\u{2013} {}", sg.detail);
                p.text_in(
                    &det,
                    Rect::new(dx, row.y, (row.right() - dx - 16.0).max(0.0), rh),
                    13.0,
                    if sg.kind == SugKind::Search { t.text_dim } else { t.link },
                    false,
                    Align::Left,
                );
            }
            p.hit(row, Hit::Suggestion(i));
        }
    }

    fn paint_overlay(&self, p: &mut P, sh: &Shared, t: &Theme, l: &Layout) {
        let Some(ov) = &self.overlay else { return };
        match ov {
            Overlay::Menu(m) => self.paint_menu(p, sh, t, m, l),
            Overlay::SiteInfo => super::pages::paint_site_info(p, self, sh, t, l),
            Overlay::ThirdParty => crate::site_ui::paint_third_party(p, self, sh, t, l),
            Overlay::Zoom => crate::site_ui::paint_zoom_bubble(p, self, t, l),
            Overlay::Downloads => super::pages::paint_downloads_bubble(p, self, sh, t, l),
            Overlay::BookmarkAdded(added) => {
                let r = Rect::new(l.star.right() - 320.0, l.star.bottom() + 10.0, 320.0, 124.0);
                p.shadow(r, 10.0, 18.0, t.shadow);
                p.rrect(r, 10.0, t.menu);
                p.hit(r, Hit::Overlay);
                p.text_in(
                    if *added { s::BOOKMARK_ADDED } else { s::BOOKMARK_REMOVED },
                    Rect::new(r.x + 20.0, r.y + 14.0, r.w - 60.0, 24.0),
                    15.0,
                    t.text,
                    true,
                    Align::Left,
                );
                let title = self.tab().title();
                p.text_in(&title, Rect::new(r.x + 20.0, r.y + 44.0, r.w - 40.0, 22.0), 13.0, t.text_dim, false, Align::Left);
                if *added {
                    self.button(p, t, Rect::new(r.right() - 20.0 - 190.0, r.bottom() - 46.0, 90.0, 32.0), s::REMOVE, Hit::BubbleAction(0), false);
                }
                self.button(p, t, Rect::new(r.right() - 20.0 - 90.0, r.bottom() - 46.0, 90.0, 32.0), s::DONE, Hit::BubbleClose, true);
            }
        }
    }

    fn paint_menu(&self, p: &mut P, sh: &Shared, t: &Theme, m: &Menu, l: &Layout) {
        let w = match m.kind {
            MenuKind::App => 340.0,
            MenuKind::History => {
                let widest = m.items.iter().map(|i| sh.ui.measure(&i.label, 13.0, false)).fold(0.0f32, f32::max);
                (widest + 90.0).clamp(200.0, 520.0)
            }
            _ => {
                let widest = m.items.iter().map(|i| sh.ui.measure(&i.label, 13.0, false) + sh.ui.measure(&i.accel, 12.0, false)).fold(0.0f32, f32::max);
                (widest + 90.0).clamp(200.0, 420.0)
            }
        };
        let h: f32 = m.items.iter().map(|i| if i.separator { 9.0 } else { 32.0 }).sum::<f32>() + 16.0;
        let x = m.x.clamp(4.0, (l.w - w - 4.0).max(4.0));
        // El de atras y adelante no sube sobre su boton: al soltarlo se elegiria una entrada.
        let y = if m.y + h > l.h - 4.0 && m.kind != MenuKind::History { (m.y - h).max(4.0) } else { m.y };
        let r = Rect::new(x, y, w, h);
        p.shadow(r, 8.0, 16.0, t.shadow);
        p.rrect(r, 8.0, t.menu);
        p.hit(r, Hit::Overlay);
        let mut yy = y + 8.0;
        for (i, it) in m.items.iter().enumerate() {
            if it.separator {
                p.rect(Rect::new(x, yy + 4.0, w, 1.0), t.separator);
                yy += 9.0;
                continue;
            }
            let row = Rect::new(x, yy, w, 32.0);
            if it.zoom_row {
                p.text_in(&it.label, Rect::new(row.x + 44.0, row.y, 80.0, row.h), 13.0, t.text, false, Align::Left);
                let z = s::percent((self.tab().zoom * 100.0).round());
                let bx = row.right() - 160.0;
                for (k, (ic, h)) in [(Icon::ZoomOut, Hit::ZoomOut), (Icon::ZoomIn, Hit::ZoomIn)].into_iter().enumerate() {
                    let br = Rect::new(bx + k as f32 * 84.0, row.y + 1.0, 30.0, 30.0);
                    if self.hover == Some(h) {
                        p.rrect(br, 15.0, t.button_hover);
                    }
                    p.icon(ic, br.inflate(-6.0, -6.0), t.icon);
                    p.hit(br, h);
                }
                p.text_in(&z, Rect::new(bx + 30.0, row.y, 54.0, row.h), 13.0, t.text, false, Align::Center);
                let fr = Rect::new(row.right() - 44.0, row.y + 1.0, 30.0, 30.0);
                if self.hover == Some(Hit::ZoomFull) {
                    p.rrect(fr, 15.0, t.button_hover);
                }
                p.icon(Icon::Fullscreen, fr.inflate(-6.0, -6.0), t.icon);
                p.hit(fr, Hit::ZoomFull);
                yy += 32.0;
                continue;
            }
            if m.selected == Some(i) && it.enabled {
                p.rect(row, t.menu_hover);
            }
            let col = if it.enabled { t.text } else { t.icon_disabled };
            let favicon = match it.cmd {
                Some(Cmd::GoToEntry(j, _)) => self.tab().entry_icon(j),
                _ => None,
            };
            if let Some(img) = favicon {
                p.b.draw_image(img, Rect::new(row.x + 17.0, row.y + 8.0, 16.0, 16.0), ImageQuality::High);
            } else if let Some(ic) = it.icon {
                p.icon(ic, Rect::new(row.x + 16.0, row.y + 7.0, 18.0, 18.0), if it.enabled { t.icon } else { t.icon_disabled });
            }
            if it.checked {
                p.icon(Icon::Check, Rect::new(row.right() - 34.0, row.y + 7.0, 18.0, 18.0), t.accent);
            }
            let lx = if matches!(m.kind, MenuKind::App | MenuKind::History) { row.x + 48.0 } else { row.x + 20.0 };
            let aw = if it.accel.is_empty() { 0.0 } else { sh.ui.measure(&it.accel, 12.0, false) + 24.0 };
            p.text_in(&it.label, Rect::new(lx, row.y, w - (lx - x) - aw - 16.0, row.h), 13.0, col, false, Align::Left);
            if !it.accel.is_empty() {
                let ax = if it.checked { row.right() - 44.0 } else { row.right() - 16.0 };
                p.text_in(
                    &it.accel,
                    Rect::new(ax - 110.0, row.y, 110.0, row.h),
                    12.0,
                    if it.enabled { t.text_dim } else { t.icon_disabled },
                    false,
                    Align::Right,
                );
            }
            p.hit(row, Hit::MenuItem(i));
            yy += 32.0;
        }
    }
}
