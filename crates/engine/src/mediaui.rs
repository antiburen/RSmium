//! Controles nativos de `<audio>` y `<video>` (atributo `controls`): disposicion, dibujo,
//! raton y teclado. Los dibuja el motor, no hay arbol de sombra.
//!
//! Teclado con el foco en el elemento: Espacio o Intro reproducen o paran, izquierda y derecha
//! saltan 5 s, arriba y abajo cambian el volumen, Inicio y Fin van a los extremos, M silencia,
//! F alterna la pantalla completa y Escape sale de ella. En un video con subtitulos, C abre su
//! menu; con el abierto, arriba, abajo, Inicio y Fin senalan una fila, Intro o Espacio la eligen y
//! Escape, C o Tab lo cierran. El navegador no tiene aun apoyo a lectores de pantalla.

use crate::controls::{self, label};
use crate::host::{Host, Key};
use crate::media::{Media, playable};
use crate::page::Doc;
use crate::paint::Painter;
use rsm_css::ComputedStyle;
use rsm_dom::{Document, NodeId};
use rsm_gfx::{Color, FillRule, Path, Point, Radii};
use rsm_layout::Rect as LRect;
use rsm_strings::{CAPTIONS_OFF, CAPTIONS_UNKNOWN};

/// Alto de la barra y lado de sus botones, en px CSS.
pub(crate) const BAR: f32 = 40.0;
const SLIDER: f32 = 56.0;
const PAD: f32 = 10.0;
const TIME: f32 = 84.0;
const SEEK_STEP: f64 = 5.0;
const VOLUME_STEP: f64 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Play,
    Track,
    Time,
    Mute,
    Volume,
    Full,
    /// La imagen del video.
    Picture,
    /// El boton de los subtitulos y una fila de su menu: cero, desactivados; luego las pistas.
    Captions,
    Choice(u8),
}

/// Fila del menu de subtitulos y su ancho.
const ROW: f32 = 28.0;
const MENU: f32 = 200.0;

/// A pantalla completa siempre; si no, lo que diga el usuario y, sin eso, el atributo.
pub(crate) fn has_controls(doc: &Document, n: NodeId, full: bool, wanted: Option<bool>) -> bool {
    full || wanted.unwrap_or_else(|| doc.attr(n, "controls").is_some())
}

/// Partes de los controles dentro de la caja `r`; las que no caben se omiten.
pub(crate) fn parts(r: LRect, m: &Media, video: bool) -> Vec<(Part, LRect)> {
    let h = BAR.min(r.h);
    let bar = LRect::new(r.x, if video { r.bottom() - h } else { r.y + (r.h - h) / 2.0 }, r.w, h);
    let mut out = Vec::new();
    let (mut left, mut right) = (bar.x + 4.0, bar.right() - 4.0);
    let button = |x: f32| LRect::new(x, bar.y, h, h);
    if right - left < h {
        return out;
    }
    out.push((Part::Play, button(left)));
    left += h;
    if video && right - left >= h {
        right -= h;
        out.push((Part::Full, button(right)));
    }
    if video && !m.choices.is_empty() && right - left >= h {
        right -= h;
        out.push((Part::Captions, button(right)));
        if m.choosing {
            // Encima de la barra, lo que quepa dentro del video.
            let rows = (m.choices.len() + 1).min(((r.h - h) / ROW).max(0.0) as usize);
            let w = MENU.min(r.w - 8.0);
            let top = bar.y - rows as f32 * ROW;
            out.extend((0..rows).map(|i| (Part::Choice(i as u8), LRect::new(r.right() - 4.0 - w, top + i as f32 * ROW, w, ROW))));
        }
    }
    let sound = m.el.ready == 0 || m.el.has_audio;
    if sound && right - left >= h {
        if right - left >= h + SLIDER + TIME + 120.0 {
            right -= SLIDER + PAD;
            out.push((Part::Volume, LRect::new(right, bar.y, SLIDER, h)));
        }
        right -= h;
        out.push((Part::Mute, button(right)));
    }
    if right - left >= TIME + 40.0 {
        out.push((Part::Time, LRect::new(left, bar.y, TIME, h)));
        left += TIME;
    }
    if right - left >= 30.0 {
        out.push((Part::Track, LRect::new(left + PAD, bar.y, right - left - 2.0 * PAD, h)));
    }
    out
}

/// `m:ss` o `h:mm:ss`.
pub(crate) fn clock_text(seconds: f64) -> String {
    if !seconds.is_finite() {
        return "--:--".into();
    }
    let s = seconds.clamp(0.0, 360_000_000.0) as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

fn polygon(points: &[(f32, f32)]) -> Path {
    let mut p = Path::new();
    for (i, (x, y)) in points.iter().enumerate() {
        if i == 0 {
            p.move_to(*x, *y)
        } else {
            p.line_to(*x, *y)
        };
    }
    p.close();
    p
}

/// Los controles de un video se ven: parado, con el raton encima hace poco o con el foco.
fn shown(p: &Painter, n: NodeId, m: &Media) -> bool {
    let focused = p.v.ui.focus == Some(n) && p.v.ui.focus_visible;
    m.el.paused || m.touched.is_some() || focused || m.choosing
}

/// Como [`shown`], para quien no tiene el elemento prestado.
pub(crate) fn controls_shown(p: &Painter, n: NodeId) -> bool {
    p.v.shared.media.borrow().get(n).is_some_and(|m| shown(p, n, m))
}

/// Dibuja los controles sobre la caja `r` del elemento.
pub(crate) fn paint(p: &mut Painter, n: NodeId, st: &ComputedStyle, r: LRect, full: bool) {
    let shared = &p.v.shared;
    let media = shared.media.borrow();
    let Some(m) = media.get(n) else { return };
    let video = p.doc.element(n).is_some_and(|e| e.is_html("video"));
    if video && !shown(p, n, m) {
        return;
    }
    let list = parts(r, m, video);
    let s = p.s;
    let (ink, dim) = if video { (Color::WHITE, Color::rgba(255, 255, 255, 90)) } else { (Color::rgb(32, 33, 36), Color::rgba(32, 33, 36, 60)) };
    if video {
        let h = BAR.min(r.h);
        let back = p.snap(LRect::new(r.x, r.bottom() - h, r.w, h));
        p.rec.rect(back, Color::rgba(0, 0, 0, 150));
    } else {
        let q = p.snap(r);
        p.rec.rounded_rect(q, Radii::uniform(q.h / 2.0), Color::rgb(241, 243, 244));
    }
    let on = playable(&m.el);
    let faded = if on { ink } else { dim };
    for (part, b) in list {
        let (cx, cy) = ((b.x + b.w / 2.0) * s, (b.y + b.h / 2.0) * s);
        let at = |x: f32, y: f32| (cx + x * s, cy + y * s);
        match part {
            Part::Play => {
                if m.el.paused {
                    p.rec.fill_path(polygon(&[at(-5.0, -7.0), at(7.0, 0.0), at(-5.0, 7.0)]), FillRule::NonZero, faded);
                } else {
                    for x in [-5.5, 1.5] {
                        p.rec.fill_path(polygon(&[at(x, -7.0), at(x + 4.0, -7.0), at(x + 4.0, 7.0), at(x, 7.0)]), FillRule::NonZero, faded);
                    }
                }
            }
            Part::Time => {
                let mut st = st.clone();
                st.set(rsm_css::PropertyValue::font_size(rsm_css::values::Length(12.0)));
                let text = format!("{} / {}", clock_text(m.time()), clock_text(if m.el.duration.is_nan() { 0.0 } else { m.el.duration }));
                label(p, &st, &text, b.x + 2.0, b.y + b.h / 2.0 + 4.0, ink);
            }
            Part::Track => {
                let bar = |x0: f32, x1: f32| LRect::new(x0, b.y + b.h / 2.0 - 2.0, (x1 - x0).max(0.0), 4.0);
                let d = m.el.duration;
                let place = |t: f64| b.x + b.w * if d.is_finite() && d > 0.0 { (t / d).clamp(0.0, 1.0) as f32 } else { 0.0 };
                let radii = Radii::uniform(2.0 * s);
                let whole = p.snap(bar(b.x, b.right()));
                p.rec.rounded_rect(whole, radii, dim);
                for (from, to) in m.el.buffered.iter() {
                    let q = p.snap(bar(place(from), place(to)));
                    p.rec.rounded_rect(q, radii, dim);
                }
                let x = place(m.time());
                let done = p.snap(bar(b.x, x));
                p.rec.rounded_rect(done, radii, ink);
                p.rec.fill_path(Path::ellipse(Point::new(x * s, cy), 6.0 * s, 6.0 * s), FillRule::NonZero, faded);
            }
            Part::Mute => {
                p.rec.fill_path(polygon(&[at(-8.0, -3.0), at(-4.0, -3.0), at(1.0, -7.0), at(1.0, 7.0), at(-4.0, 3.0), at(-8.0, 3.0)]), FillRule::NonZero, ink);
                if m.el.muted || m.el.volume == 0.0 {
                    for k in [1.0, -1.0] {
                        p.rec.fill_path(polygon(&[at(3.0, -3.5 * k), at(4.0, -4.5 * k), at(9.0, 3.5 * k), at(8.0, 4.5 * k)]), FillRule::NonZero, ink);
                    }
                } else {
                    p.rec.fill_path(polygon(&[at(3.0, -4.0), at(5.0, -4.0), at(5.0, 4.0), at(3.0, 4.0)]), FillRule::NonZero, ink);
                    if m.el.volume > 0.5 {
                        p.rec.fill_path(polygon(&[at(7.0, -6.5), at(9.0, -6.5), at(9.0, 6.5), at(7.0, 6.5)]), FillRule::NonZero, ink);
                    }
                }
            }
            Part::Volume => {
                let v = if m.el.muted { 0.0 } else { m.el.volume as f32 };
                let bar = |w: f32| LRect::new(b.x, b.y + b.h / 2.0 - 2.0, w, 4.0);
                let radii = Radii::uniform(2.0 * s);
                let (whole, done) = (p.snap(bar(b.w)), p.snap(bar(b.w * v)));
                p.rec.rounded_rect(whole, radii, dim);
                p.rec.rounded_rect(done, radii, ink);
                p.rec.fill_path(Path::ellipse(Point::new((b.x + b.w * v) * s, cy), 5.0 * s, 5.0 * s), FillRule::NonZero, ink);
            }
            Part::Full => {
                // Cuatro esquinas; hacia dentro cuando ya esta a pantalla completa.
                for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                    let (o, i) = if full { (3.0, 7.0) } else { (7.0, 3.0) };
                    let t = if full { 1.5 } else { -1.5 };
                    let (ox, oy) = (o * sx, o * sy);
                    let path = [at(ox, oy), at(i * sx, oy), at(i * sx, oy + t * sy), at(ox + t * sx, oy + t * sy), at(ox + t * sx, i * sy), at(ox, i * sy)];
                    p.rec.fill_path(polygon(&path), FillRule::NonZero, ink);
                }
            }
            Part::Picture => {}
            Part::Captions => {
                let q = p.snap(LRect::new(b.x + b.w / 2.0 - 10.0, b.y + b.h / 2.0 - 7.0, 20.0, 14.0));
                let on = m.choices.iter().any(|c| c.showing);
                let (box_ink, text_ink) = if on { (ink, Color::rgb(0, 0, 0)) } else { (dim, ink) };
                p.rec.rounded_rect(q, Radii::uniform(3.0 * s), box_ink);
                let mut small = st.clone();
                small.set(rsm_css::PropertyValue::font_size(rsm_css::values::Length(10.0)));
                label(p, &small, "CC", b.x + b.w / 2.0 - 7.0, b.y + b.h / 2.0 + 3.5, text_ink);
            }
            Part::Choice(i) => {
                let q = p.snap(b);
                let back = if m.highlight == Some(i) { Color::rgba(88, 88, 88, 245) } else { Color::rgba(28, 28, 28, 235) };
                p.rec.rect(q, back);
                let (name, chosen) = match i.checked_sub(1).map(|k| m.choices.get(usize::from(k))) {
                    Some(Some(c)) if c.name.is_empty() => (CAPTIONS_UNKNOWN.get().to_string(), c.showing),
                    Some(Some(c)) => (c.name.clone(), c.showing),
                    Some(None) => continue,
                    None => (CAPTIONS_OFF.get().to_string(), m.choices.iter().all(|c| !c.showing)),
                };
                if chosen {
                    let (mx, my) = ((b.x + 12.0) * s, cy);
                    let tick = [(mx - 5.0 * s, my), (mx - 2.0 * s, my + 3.0 * s), (mx + 5.0 * s, my - 4.0 * s), (mx + 4.0 * s, my - 5.0 * s)];
                    let tick = [tick[0], tick[1], tick[2], tick[3], (mx - 2.0 * s, my + s), (mx - 4.0 * s, my - s)];
                    p.rec.fill_path(polygon(&tick), FillRule::NonZero, Color::WHITE);
                }
                let mut small = st.clone();
                small.set(rsm_css::PropertyValue::font_size(rsm_css::values::Length(13.0)));
                p.rec.push_clip(q, Radii::uniform(0.0));
                label(p, &small, &name, b.x + 24.0, b.y + b.h / 2.0 + 4.5, Color::WHITE);
                p.rec.pop();
            }
        }
    }
}

impl Doc {
    /// Caja de contenido en la que se dibujan los controles de `n`.
    fn media_box(&self, n: NodeId) -> Option<LRect> {
        controls::content_box(&self.view, n).map(|c| c.0)
    }

    /// Elemento multimedia con controles y parte que hay en un punto. `hit` es lo que hay ahi
    /// segun el layout.
    pub(crate) fn media_at(&self, hit: Option<NodeId>, x: f32, y: f32) -> Option<(NodeId, Part)> {
        let g = self.view.shared.media.borrow();
        let n = hit?;
        let m = g.get(n)?;
        let doc = self.dom.doc();
        if !has_controls(doc, n, self.view.fullscreen_element() == Some(n), m.controls) {
            return None;
        }
        let video = doc.element(n)?.is_html("video");
        let r = self.media_box(n)?;
        let inside = |b: &LRect| x >= b.x && x < b.right() && y >= b.y && y < b.bottom();
        let found = parts(r, m, video).into_iter().find(|(_, b)| inside(b)).map(|p| p.0);
        found.or((video && inside(&r) && y < r.bottom() - BAR).then_some(Part::Picture)).map(|p| (n, p))
    }

    /// El raton paso por encima: los controles se muestran un rato.
    pub(crate) fn media_hover(&mut self, hit: Option<NodeId>) {
        let now = self.now();
        let woke = {
            let mut g = self.view.shared.media.borrow_mut();
            hit.is_some_and(|n| g.touch(n, Some(now)))
        };
        if woke {
            self.view.canvas.stale = true;
        }
    }

    /// Posicion del raton sobre la barra de progreso o la de volumen.
    pub(crate) fn media_drag(&mut self, n: NodeId, part: Part, x: f32) {
        let Some(r) = self.media_box(n) else { return };
        let base = self.view.shared.base();
        let doc = self.dom.doc();
        let video = doc.element(n).is_some_and(|e| e.is_html("video"));
        let mut g = self.view.shared.media.borrow_mut();
        let Some(b) = g.get(n).and_then(|m| parts(r, m, video).into_iter().find(|p| p.0 == part)).map(|p| p.1) else { return };
        let k = f64::from(((x - b.x) / b.w.max(1.0)).clamp(0.0, 1.0));
        g.user(doc, n, &base, |e, _, clock| match part {
            Part::Track if e.duration.is_finite() => e.seek(e.duration * k, clock),
            Part::Volume => e.set_volume(k, false, true, clock),
            _ => {}
        });
        drop(g);
        self.view.canvas.stale = true;
    }

    /// Clic en una parte de los controles.
    pub(crate) fn media_click(&mut self, host: &mut dyn Host, n: NodeId, part: Part) {
        match part {
            // Con el menu abierto, pulsar la imagen solo lo cierra.
            Part::Picture if self.view.shared.media.borrow().get(n).is_some_and(|m| m.choosing) => self.captions_menu(n, Some(false)),
            Part::Play | Part::Picture => self.media_user(n, |e, m, clock| if e.paused { e.play(m, None, true, clock) } else { e.pause(m, clock) }),
            Part::Mute => self.media_user(n, |e, _, clock| {
                // Con el volumen a cero, quitar el silencio no se oiria.
                let v = if e.muted && e.volume == 0.0 { 0.5 } else { e.volume };
                e.set_volume(v, !e.muted, true, clock);
            }),
            Part::Full => self.fullscreen_from_controls(host, n),
            Part::Captions => self.captions_menu(n, None),
            Part::Choice(i) => {
                self.captions_menu(n, Some(false));
                if self.dom.scripted() {
                    self.js(move |w| w.choose_text_track(n, usize::from(i).checked_sub(1)));
                    self.drain(host);
                }
            }
            Part::Track | Part::Volume | Part::Time => {}
        }
    }

    /// Abre o cierra el menu de subtitulos de `n`; sin `open`, lo cambia.
    fn captions_menu(&mut self, n: NodeId, open: Option<bool>) {
        let changed = self.view.shared.media.borrow_mut().choosing(n, open);
        self.view.canvas.stale |= changed;
    }

    /// Un clic fuera de un video cierra su menu de subtitulos.
    pub(crate) fn close_captions_menus(&mut self, except: Option<NodeId>) {
        let changed = self.view.shared.media.borrow_mut().close_menus(except);
        self.view.canvas.stale |= changed;
    }

    /// La fila del menu que senala el teclado y, sin ninguna, la de la pista que se ve.
    fn captions_row(&self, n: NodeId) -> u8 {
        let media = self.view.shared.media.borrow();
        let Some(m) = media.get(n) else { return 0 };
        m.highlight.unwrap_or_else(|| m.choices.iter().position(|c| c.showing).map_or(0, |i| i as u8 + 1))
    }

    /// Mueve la fila senalada entre las que caben en el video.
    fn captions_move(&mut self, n: NodeId, key: Key) {
        let row = self.captions_row(n);
        let Some(r) = self.media_box(n) else { return };
        let mut media = self.view.shared.media.borrow_mut();
        let rows = media.get(n).map_or(0, |m| parts(r, m, true).iter().filter(|p| matches!(p.0, Part::Choice(_))).count());
        let Some(last) = rows.checked_sub(1).map(|l| l as u8) else { return };
        let to = match key {
            Key::Up => row.saturating_sub(1),
            Key::Down => row.saturating_add(1),
            Key::Home => 0,
            _ => last,
        };
        media.highlight(n, to.min(last));
        drop(media);
        self.view.canvas.stale = true;
    }

    /// El boton de pantalla completa (o la tecla F) de un video: entra o sale. Con scripts lo
    /// hace la ventana, como `requestFullscreen`; sin ellos, el motor.
    fn fullscreen_from_controls(&mut self, host: &mut dyn Host, n: NodeId) {
        if self.dom.scripted() {
            self.js(move |w| w.fullscreen_from_controls(n));
            self.drain(host);
        } else if self.view.fullscreen_element() == Some(n) {
            self.view.set_fullscreen(self.dom.doc(), &[]);
            host.fullscreen(0, false);
        } else {
            self.pending_full = Some(n);
            host.fullscreen(1, true);
        }
    }

    pub(crate) fn pointer_lock_reply(&mut self, host: &mut dyn Host, id: u32, result: u8) {
        if self.dom.scripted() {
            self.js(move |w| w.pointer_lock_reply(id, result));
            self.drain(host);
        }
    }

    /// Respuesta del anfitrion a una peticion de pantalla completa o, con `id` cero, la salida
    /// que decidio el.
    pub(crate) fn fullscreen_reply(&mut self, host: &mut dyn Host, id: u32, on: bool) {
        if self.dom.scripted() {
            self.js(move |w| w.fullscreen_reply(id, on));
            self.drain(host);
        } else {
            let pending = self.pending_full.take().filter(|_| id != 0 && on);
            let stack: Vec<NodeId> = pending.into_iter().filter(|&n| self.dom.doc().is_connected(n)).collect();
            self.view.set_fullscreen(self.dom.doc(), &stack);
        }
    }

    /// El elemento del marco `key` entra o sale de pantalla completa porque su documento lo pide.
    pub(crate) fn frame_fullscreen(&mut self, host: &mut dyn Host, key: u32, on: bool) {
        let Some(n) = self.frames.node(key) else { return };
        if self.dom.scripted() {
            self.js(move |w| w.frame_fullscreen(n, on));
            self.drain(host);
        } else {
            let stack: &[NodeId] = if on { &[n] } else { &[] };
            self.view.set_fullscreen(self.dom.doc(), stack);
        }
    }

    pub(crate) fn media_user(&mut self, n: NodeId, f: impl FnOnce(&mut rsm_media::element::Element, &rsm_media::element::Markup, Option<i64>)) {
        let base = self.view.shared.base();
        self.view.shared.media.borrow_mut().user(self.dom.doc(), n, &base, f);
        self.view.canvas.stale = true;
    }

    /// Tecla con el foco en un elemento con controles, o a pantalla completa. `true` si se uso.
    pub(crate) fn media_key(&mut self, host: &mut dyn Host, key: Key, vk: u16) -> bool {
        let full = self.view.fullscreen_element().filter(|n| self.view.shared.media.borrow().get(*n).is_some());
        let Some(n) = full.or(self.view.ui.focus) else { return false };
        if !self.view.shared.media.borrow().get(n).is_some_and(|m| has_controls(self.dom.doc(), n, full == Some(n), m.controls)) {
            return false;
        }
        let jump = |d: f64| {
            move |e: &mut rsm_media::element::Element, _: &rsm_media::element::Markup, clock: Option<i64>| {
                let to = e.current_time(clock) + d;
                e.seek(to.max(0.0), clock);
            }
        };
        let louder = |d: f64| {
            move |e: &mut rsm_media::element::Element, _: &rsm_media::element::Markup, clock: Option<i64>| {
                e.set_volume((e.volume + d).clamp(0.0, 1.0), e.muted && d < 0.0, true, clock);
            }
        };
        let video = self.dom.doc().element(n).is_some_and(|e| e.is_html("video"));
        let (choosing, captions) = self.view.shared.media.borrow().get(n).map_or((false, false), |m| (m.choosing, video && !m.choices.is_empty()));
        match key {
            Key::Escape if choosing => self.captions_menu(n, Some(false)),
            Key::Up | Key::Down | Key::Home | Key::End if choosing => self.captions_move(n, key),
            Key::Space | Key::Enter if choosing => {
                let row = self.captions_row(n);
                self.media_click(host, n, Part::Choice(row));
            }
            // Con el menu abierto no se salta por el video.
            Key::Left | Key::Right if choosing => {}
            Key::Other if vk == u16::from(b'C') && captions => {
                self.captions_menu(n, None);
                if !choosing {
                    let row = self.captions_row(n);
                    self.view.shared.media.borrow_mut().highlight(n, row);
                }
            }
            Key::Space | Key::Enter => self.media_click(host, n, Part::Play),
            Key::Left => self.media_user(n, jump(-SEEK_STEP)),
            Key::Right => self.media_user(n, jump(SEEK_STEP)),
            Key::Up => self.media_user(n, louder(VOLUME_STEP)),
            Key::Down => self.media_user(n, louder(-VOLUME_STEP)),
            Key::Home => self.media_user(n, |e, _, clock| e.seek(0.0, clock)),
            Key::End => self.media_user(n, |e, _, clock| {
                if e.duration.is_finite() {
                    e.seek(e.duration, clock);
                }
            }),
            Key::Other if vk == u16::from(b'M') => self.media_click(host, n, Part::Mute),
            Key::Other if vk == u16::from(b'F') && video => self.media_click(host, n, Part::Full),
            _ => return false,
        }
        let now = self.now();
        self.view.shared.media.borrow_mut().touch(n, Some(now));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(clock_text(0.0), "0:00");
        assert_eq!(clock_text(75.9), "1:15");
        assert_eq!(clock_text(3725.0), "1:02:05");
        assert_eq!(clock_text(f64::INFINITY), "--:--");
        assert_eq!(clock_text(f64::NAN), "--:--");
    }
}
