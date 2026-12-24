//! La ventana flotante de Picture in Picture: una para todo el navegador, encima de las demas y
//! sin quitar el foco. Ensena el video de una pagina; se arrastra por cualquier sitio, mantiene
//! la forma del video y, con el raton encima, ensena sus botones: cerrar (que tambien para el
//! video), volver a la pestana y reproducir o parar. Quien la abre y la quita es el anfitrion
//! (`Processes::picture_in_picture`); aqui solo esta la ventana.

use crate::app::{App, Shared};
use crate::host::PipVideo;
use crate::host::gpu::{GpuPending, GpuWindow, PendingState};
use crate::strings as s;
use crate::ui::{Fonts, Painter, icons::Icon};
use rsm_gfx::{Color, Rect};
use rsm_sys::window::{EventLoop, HitArea, HitTestConfig, MouseButton, Rect as SRect, SizeState, Window, WindowEvent, WindowId};
use std::time::{Duration, Instant};

/// Ancho minimo, en DIP.
const MIN_WIDTH: u32 = 200;
/// Margen hasta la esquina de la pantalla en la que aparece, en DIP.
const MARGIN: i32 = 16;
/// Lado de un boton, en DIP.
const BUTTON: f32 = 36.0;
/// Si el proceso de GPU falla, cuando se vuelve a intentar.
const GPU_RETRY: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    Close,
    Back,
    Play,
}

/// Estado de la ventana.
pub struct Floating {
    pub win: Window,
    pub video: PipVideo,
    incognito: bool,
    gpu: Option<GpuWindow>,
    gpu_pending: Option<GpuPending>,
    gpu_retry: Option<Instant>,
    /// Tamano en pixeles y escala.
    w: u32,
    h: u32,
    scale: f32,
    /// Con el raton encima se ven los botones.
    hover: bool,
    pressed: Option<Button>,
    /// Botones, en pixeles.
    buttons: [(SRect, Button); 3],
    playing: bool,
    /// Fotogramas nuevos del video desde que hay ventana.
    pub frames: u64,
}

impl Floating {
    pub fn id(&self) -> WindowId {
        self.win.id()
    }

    pub fn has_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    /// La superficie por GPU de la ventana (el modo de prueba lee lo presentado).
    pub(crate) fn gpu(&self) -> Option<&GpuWindow> {
        self.gpu.as_ref()
    }

    /// Lo ultimo pintado ya se ve.
    pub fn presented(&self) -> bool {
        self.gpu.as_ref().is_none_or(GpuWindow::up_to_date)
    }

    /// Cambia el tamano de la ventana (en pixeles), como arrastrando su esquina.
    pub fn resize(&self, width: i32, height: i32) {
        let o = self.win.outer_rect();
        self.win.set_outer_rect(SRect::new(o.x, o.y, width, height));
    }

    /// Lo que dice el modo de prueba: tamano de la ventana, el video y los botones.
    pub fn describe(&self) -> String {
        let shown = if self.hover { "con_botones" } else { "sin_botones" };
        let state = if self.playing { "reproduciendo" } else { "parado" };
        format!("flotante {}x{} video {}x{} {state} {shown}", self.w, self.h, self.video.width, self.video.height)
    }

    /// Centro de un boton, en pixeles de la ventana.
    pub fn button_center(&self, b: Button) -> (i32, i32) {
        let r = self.buttons.iter().find(|x| x.1 == b).map_or(SRect::new(0, 0, 0, 0), |x| x.0);
        (r.x + r.width / 2, r.y + r.height / 2)
    }

    fn button_at(&self, x: i32, y: i32) -> Option<Button> {
        self.buttons.iter().find(|(r, _)| x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height).map(|x| x.1)
    }

    /// Coloca los botones y le dice al sistema que lo demas sirve para arrastrar.
    fn lay_out(&mut self) {
        let side = (BUTTON * self.scale) as i32;
        let gap = (8.0 * self.scale) as i32;
        let (w, h) = (self.w as i32, self.h as i32);
        self.buttons = [
            (SRect::new(w - side - gap, gap, side, side), Button::Close),
            (SRect::new(gap, gap, side, side), Button::Back),
            (SRect::new((w - side) / 2, h - side - gap, side, side), Button::Play),
        ];
        let regions = self.buttons.iter().map(|b| (b.0, HitArea::Client)).collect();
        self.win.set_hit_test(HitTestConfig { caption_height: i32::MAX, regions });
    }

    /// Donde va el video entero: encajado, con franjas negras si la ventana no tiene su forma.
    fn video_box(&self) -> rsm_protocol::Rect {
        let (w, h) = (i64::from(self.w), i64::from(self.h));
        let (vw, vh) = (i64::from(self.video.width.max(1)), i64::from(self.video.height.max(1)));
        let (bw, bh) = if w * vh <= h * vw { (w, (w * vh + vw / 2) / vw) } else { ((h * vw + vh / 2) / vh, h) };
        rsm_protocol::Rect::new(((w - bw) / 2) as i32, ((h - bh) / 2) as i32, bw as i32, bh as i32)
    }

    fn sync_gpu(&mut self, sh: &Shared) {
        let host = if self.incognito { &sh.procs.gpu_incognito } else { &sh.procs.gpu };
        if self.gpu.as_ref().is_some_and(|g| !g.alive()) {
            self.gpu = None;
        }
        if let Some(p) = self.gpu_pending.take() {
            match p.poll(&self.win) {
                PendingState::Ready(g) => self.gpu = Some(g),
                PendingState::Waiting(p) => self.gpu_pending = Some(p),
                PendingState::Failed => self.gpu_retry = Some(Instant::now() + GPU_RETRY),
            }
        }
        if self.gpu.is_none() && self.gpu_pending.is_none() && self.gpu_retry.is_none_or(|t| Instant::now() >= t) {
            self.gpu_retry = None;
            self.gpu_pending = GpuPending::request(host, &self.win);
        }
    }

    /// El video y, con el raton encima, los botones.
    pub fn paint(&mut self, sh: &Shared) {
        if self.w == 0 || self.h == 0 {
            return;
        }
        self.sync_gpu(sh);
        self.playing = sh.procs.media.playing(self.video.page, self.video.player);
        let (w, h) = (self.w, self.h);
        let full = SRect::new(0, 0, w as i32, h as i32);
        let dest = self.video_box();
        // Con el video en el proceso de GPU, este lo pone debajo: aqui queda transparente.
        let layer = self
            .gpu
            .as_ref()
            .and_then(|_| sh.procs.media.gpu_layer(self.video.page, self.video.player))
            .map(|(stream, frame)| rsm_protocol::gpu::VideoLayer { stream, frame, dest, area: dest });
        let list = self.hover.then(|| self.record_buttons(&sh.ui));
        let on_gpu = layer.is_some();
        let paint = |px: &mut [u8]| {
            // Negro opaco; donde va el video de la GPU, nada.
            for (y, row) in px.chunks_exact_mut(w as usize * 4).enumerate().take(h as usize) {
                for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let under = on_gpu && (dest.x..dest.x + dest.width).contains(&(x as i32)) && (dest.y..dest.y + dest.height).contains(&(y as i32));
                    *p = if under { [0, 0, 0, 0] } else { [0, 0, 0, 255] };
                }
            }
            if !on_gpu {
                sh.procs.paint_picture_in_picture(px, w, h, dest);
            }
            if let Some(list) = &list {
                // El rasterizador borra lo que pinta: los botones se hacen aparte y se ponen
                // encima de lo que ya hay.
                let mut over = vec![0; px.len()];
                sh.raster.render(list, &mut over, w, h, w as usize * 4, &[rsm_gfx::IRect::new(0, 0, w as i32, h as i32)]);
                blend_over(px, &over);
            }
        };
        match &mut self.gpu {
            Some(g) => {
                let layers: Vec<_> = layer.into_iter().collect();
                if g.draw(w, h, &[full], &layers, &[], paint).is_err() {
                    self.gpu = None;
                    self.gpu_retry = Some(Instant::now() + GPU_RETRY);
                    self.win.request_redraw();
                } else if g.up_to_date() {
                    // Lo presenta la GPU: la superficie de GDI queda tapada y no hace falta.
                    self.win.release_surface(false);
                }
            }
            None => {
                let _ = self.win.draw(w, h, &[full], paint);
            }
        }
    }

    fn record_buttons(&self, fonts: &Fonts) -> rsm_gfx::DisplayList {
        let mut p: Painter<Button> = Painter::new(fonts, Color::rgba(0, 0, 0, 0));
        let s = self.scale;
        for (r, b) in self.buttons {
            let r = Rect::new(r.x as f32, r.y as f32, r.width as f32, r.height as f32);
            let back = if self.pressed == Some(b) { 0xc0 } else { 0x99 };
            p.rrect(r, r.w / 2.0, Color::rgba(0, 0, 0, back));
            let icon = match b {
                Button::Close => Icon::Close,
                Button::Back => Icon::BackToTab,
                Button::Play if self.playing => Icon::Pause,
                Button::Play => Icon::Play,
            };
            let m = 8.0 * s;
            p.icon(icon, Rect::new(r.x + m, r.y + m, r.w - 2.0 * m, r.h - 2.0 * m), Color::rgb(0xff, 0xff, 0xff));
        }
        p.b.finish()
    }
}

/// Pone `over` (BGRA premultiplicado) encima de `under`.
fn blend_over(under: &mut [u8], over: &[u8]) {
    for (u, o) in under.as_chunks_mut::<4>().0.iter_mut().zip(over.as_chunks::<4>().0).filter(|(_, o)| o[3] != 0) {
        let rest = 255 - u16::from(o[3]);
        for (u, o) in u.iter_mut().zip(o) {
            *u = o.saturating_add(((u16::from(*u) * rest + 127) / 255) as u8);
        }
    }
}

/// Tamano inicial en DIP para un video de `video` en una pantalla de trabajo de ancho `screen`:
/// un quinto de ella (entre 320 y el doble), sin pasar del tamano del video.
fn first_size(video: (u32, u32), screen: u32) -> (u32, u32) {
    let (vw, vh) = (u64::from(video.0.max(1)), u64::from(video.1.max(1)));
    let width = u64::from((screen / 5).clamp(320, 640)).min(vw.max(u64::from(MIN_WIDTH)));
    let height = (width * vh + vw / 2) / vw;
    // Un video muy alto no llena la pantalla de arriba abajo.
    if height > width * 2 { ((width * 2 * vw / vh).max(u64::from(MIN_WIDTH)) as u32, (width * 2) as u32) } else { (width as u32, height.max(1) as u32) }
}

impl App {
    /// Un documento de una pestana de la ventana `w` pide la ventana flotante.
    pub(crate) fn pip_request(&mut self, el: &EventLoop, w: usize) {
        let Some(video) = self.s.procs.picture_in_picture_asked() else { return };
        let incognito = self.windows[w].incognito;
        // Ya hay una: cambia de video donde esta. La del otro perfil se hace de nuevo (su proceso
        // de GPU es otro).
        if self.floating.as_ref().is_some_and(|f| f.incognito != incognito) {
            self.floating = None;
        }
        let made = self.floating.is_none();
        if made {
            self.floating = self.make_floating(el, w, video);
        }
        let Some(f) = &mut self.floating else {
            self.s.procs.picture_in_picture_reply(None);
            return;
        };
        f.video = video;
        let size = ((f.w as f32 / f.scale).round() as u32, (f.h as f32 / f.scale).round() as u32);
        if !self.s.procs.picture_in_picture_reply(Some(size)) {
            if made {
                self.floating = None;
            }
            return;
        }
        if let Some(f) = &mut self.floating {
            if !made {
                f.reshape();
            }
            f.win.show(false);
            f.win.request_redraw();
        }
    }

    fn make_floating(&mut self, el: &EventLoop, w: usize, video: PipVideo) -> Option<Box<Floating>> {
        let of = &self.windows[w];
        let scale = of.scale;
        let work = of.win.monitor_work_area();
        let (dw, dh) = first_size((video.width, video.height), (work.width as f32 / scale) as u32);
        let px = |v: u32| (v as f32 * scale).round() as i32;
        let (pw, ph, margin) = (px(dw), px(dh), px(MARGIN as u32));
        // En modo de prueba no se pone encima de lo que este haciendo quien usa el equipo.
        let at = if self.s.test { (work.x + margin, work.y + margin) } else { (work.x + work.width - pw - margin, work.y + work.height - ph - margin) };
        let win = Window::new_floating(el, s::PIP_TITLE.get(), SRect::new(at.0, at.1, pw, ph), (MIN_WIDTH, 1), !self.s.test).ok()?;
        win.set_aspect((video.width, video.height));
        let (iw, ih) = win.inner_size();
        let mut f = Box::new(Floating {
            win,
            video,
            incognito: of.incognito,
            gpu: None,
            gpu_pending: None,
            gpu_retry: None,
            w: iw,
            h: ih,
            scale,
            hover: false,
            pressed: None,
            buttons: [(SRect::new(0, 0, 0, 0), Button::Close); 3],
            playing: false,
            frames: 0,
        });
        f.lay_out();
        Some(f)
    }

    /// Pone la ventana al dia con lo que dice el anfitrion: otro video, o ninguno.
    pub(crate) fn pip_sync(&mut self) {
        // Tambien tras cada suceso: el panel multimedia de Windows.
        self.media_panel_sync();
        let Some(f) = &mut self.floating else { return };
        let Some(video) = self.s.procs.picture_in_picture() else {
            // Aun sin contestar, la ventana recien hecha espera.
            if self.s.procs.picture_in_picture_asked().is_none() {
                self.floating = None;
            }
            return;
        };
        if f.video != video {
            let shape = (f.video.width, f.video.height);
            f.video = video;
            if shape != (video.width, video.height) {
                f.reshape();
            }
            f.win.request_redraw();
        }
    }

    /// Hay un fotograma nuevo de la pagina `page`.
    pub(crate) fn pip_frame(&mut self, page: rsm_protocol::PageId) {
        if let Some(f) = self.floating.as_mut().filter(|f| f.video.page == page) {
            f.frames += 1;
            f.win.request_redraw();
        }
    }

    /// Cierra la ventana: `pause` para tambien el video.
    fn close_floating(&mut self, pause: bool) {
        self.floating = None;
        self.s.procs.close_picture_in_picture(pause);
    }

    /// La ventana flotante se cierra y se vuelve a la pestana de su video.
    fn back_to_tab(&mut self) {
        let Some(page) = self.floating.as_ref().map(|f| f.video.page) else { return };
        let top = self.s.procs.top_of(page);
        self.close_floating(false);
        let Some((w, t)) = self.find_page(top) else { return };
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
    }

    /// Modo de prueba: un clic en un boton de la ventana, como lo daria el raton.
    pub(crate) fn click_floating(&mut self, b: Button) {
        let Some(f) = &self.floating else { return };
        let ((x, y), area, mods) = (f.button_center(b), HitArea::Client, Default::default());
        self.floating_event(WindowEvent::MouseMove { x, y, area, mods });
        self.floating_event(WindowEvent::MouseDown { button: MouseButton::Left, x, y, area, clicks: 1, mods });
        self.floating_event(WindowEvent::MouseUp { button: MouseButton::Left, x, y, area, mods });
    }

    pub(crate) fn floating_event(&mut self, ev: WindowEvent) {
        let Some(f) = &mut self.floating else { return };
        match ev {
            WindowEvent::RedrawRequested => f.paint(&self.s),
            WindowEvent::Resized { width, height, state } => {
                if state != SizeState::Minimized && (width, height) != (f.w, f.h) && width > 0 && height > 0 {
                    (f.w, f.h) = (width, height);
                    f.lay_out();
                    f.win.request_redraw();
                    let size = ((width as f32 / f.scale).round() as u32, (height as f32 / f.scale).round() as u32);
                    self.s.procs.picture_in_picture_resized(size.0, size.1);
                }
            }
            WindowEvent::ScaleChanged { dpi } => {
                if self.s.scale_override.is_none() {
                    f.scale = dpi as f32 / 96.0;
                    f.lay_out();
                }
                f.win.request_redraw();
            }
            WindowEvent::MouseMove { .. } => {
                if !f.hover {
                    f.hover = true;
                    f.win.request_redraw();
                }
            }
            WindowEvent::MouseLeave => {
                f.hover = false;
                f.pressed = None;
                f.win.request_redraw();
            }
            WindowEvent::MouseDown { button: MouseButton::Left, x, y, .. } => {
                f.pressed = f.button_at(x, y);
                f.win.request_redraw();
            }
            WindowEvent::MouseUp { button: MouseButton::Left, x, y, .. } => {
                let pressed = f.pressed.take();
                f.win.request_redraw();
                match pressed.filter(|b| f.button_at(x, y) == Some(*b)) {
                    Some(Button::Close) => self.close_floating(true),
                    Some(Button::Back) => self.back_to_tab(),
                    Some(Button::Play) => self.s.procs.picture_in_picture_toggle(),
                    None => {}
                }
            }
            WindowEvent::CloseRequested => self.close_floating(true),
            _ => {}
        }
    }
}

impl Floating {
    /// El video tiene otra forma: se conserva el ancho y cambia el alto, sin moverse de su
    /// esquina de abajo.
    fn reshape(&mut self) {
        self.win.set_aspect((self.video.width, self.video.height));
        let o = self.win.outer_rect();
        let h = ((i64::from(o.width) * i64::from(self.video.height.max(1))) / i64::from(self.video.width.max(1))).max(1) as i32;
        self.win.set_outer_rect(SRect::new(o.x, o.y + o.height - h, o.width, h));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_go_over_the_picture_without_erasing_it() {
        let mut px = vec![200, 100, 50, 255, 200, 100, 50, 255, 0, 0, 0, 0];
        blend_over(&mut px, &[0, 0, 0, 0, 0, 0, 0, 153, 255, 255, 255, 255]);
        assert_eq!(px, [200, 100, 50, 255, 80, 40, 20, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn the_first_size_follows_the_video_and_the_screen() {
        assert_eq!(first_size((1920, 1080), 1920), (384, 216));
        assert_eq!(first_size((1920, 1080), 1000), (320, 180));
        assert_eq!(first_size((1920, 1080), 7680), (640, 360));
        // Un video pequeno no se agranda por encima de su tamano (salvo el minimo).
        assert_eq!(first_size((256, 144), 1920), (256, 144));
        assert_eq!(first_size((64, 36), 1920), (200, 113));
        // Uno vertical no pasa del doble del ancho de alto.
        assert_eq!(first_size((1080, 2400), 1920), (345, 768));
    }
}
