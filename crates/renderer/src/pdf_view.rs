//! Visor de PDF: el motor de una pagina cuyo documento es un PDF.
//!
//! Solo corre en un proceso del visor (el navegador lo asigna con su propia clave, origen
//! opaco y sin scripts: ver `SiteKey::for_pdf` en `rsm-host`). Junta los bytes del documento,
//! lo abre con `rsm-pdf` al terminar y pinta las paginas visibles a mapas de bits que guarda
//! en una cache con tope de memoria; cada fotograma es una lista fija con la barra de
//! herramientas, el fondo gris y esas imagenes. Las paginas se pintan de una en una en `tick`,
//! para que la entrada siga respondiendo mientras tanto.
//!
//! Barra: titulo, pagina actual (pulsando se escribe el numero al que ir), zoom (- y +),
//! ajustar al ancho y descargar. Teclado: flechas, Re Pag, Av Pag, espacio, Inicio y Fin.
//! Sin texto seleccionable, busqueda, enlaces ni impresion todavia (docs/estado/pdf.md).

use crate::renderer::engine::{EngineHost, EngineInit, PageEngine};
use crate::strings as s;
use rsm_engine::{Commit, compose::Frame};
use rsm_gfx::{Builder, Color, IRect, Image, ImageQuality, Point, Rect as GRect};
use rsm_pdf::{Document, FontSource, Limits};
use rsm_protocol::{ConsoleLevel, Cursor, DocumentId, InputEvent, LoadState, MouseButton, NetErrorCode, ResponseHead};
use rsm_sys::window::vk;
use rsm_text::{FamilyName, FontDb, FontQuery, FontStyle, TextShaper, TextStyle};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

/// Bytes maximos de un PDF en el visor; uno mayor se ofrece para descargar.
pub const MAX_PDF_BYTES: usize = 256 << 20;
/// Pixeles maximos del mapa de bits de una pagina (64 MiB); una mayor se pinta a menos
/// resolucion y se amplia.
pub const MAX_PAGE_PIXELS: u64 = 16 << 20;
/// Memoria maxima de los mapas de bits de las paginas.
pub const MAX_CACHE_BYTES: usize = 192 << 20;
/// Zoom del visor (1 = 100 %: un punto son 96/72 pixeles CSS).
const ZOOM_STEPS: [f32; 17] = [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];
/// Alto de la barra de herramientas y separacion entre paginas, en pixeles CSS.
const BAR: f32 = 44.0;
const GAP: f32 = 12.0;
/// Desplazamiento por muesca de rueda y por flecha, en pixeles CSS.
const WHEEL_STEP: f32 = 100.0;
const ARROW_STEP: f32 = 40.0;
/// Cifras maximas del numero de pagina que se escribe.
const MAX_GOTO_DIGITS: usize = 7;
/// Una pagina pintada a una escala que difiere menos que esto de la pedida se reutiliza.
const SCALE_TOLERANCE: f64 = 0.01;

/// Si una respuesta es un PDF para el visor (`application/pdf` o `text/pdf`).
pub fn is_pdf(content_type: &str) -> bool {
    let m = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    matches!(m.as_str(), "application/pdf" | "text/pdf")
}

pub fn create(init: EngineInit) -> Box<dyn PageEngine> {
    Box::new(PdfView::new(init))
}

/// Fuentes del sistema para el texto no incrustado (las sustitutas de las 14 estandar).
struct SystemFonts(Arc<FontDb>);

impl FontSource for SystemFonts {
    fn font(&self, family: &str, bold: bool, italic: bool) -> Option<rsm_text::Font> {
        let style = if italic { FontStyle::Italic } else { FontStyle::Normal };
        let q = FontQuery { weight: if bold { 700.0 } else { 400.0 }, style, ..Default::default() };
        let face = self.0.match_family(family, &q)?;
        self.0.load(face)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Button {
    Page,
    ZoomOut,
    ZoomIn,
    Fit,
    Download,
}

enum State {
    Loading,
    Ready,
    Failed(String),
}

struct Cached {
    image: Arc<Image>,
    /// Pixeles por punto a los que se pinto.
    ppt: f64,
}

pub struct PdfView {
    fonts: Arc<FontDb>,
    shaper: TextShaper,
    raster: rsm_gfx::Renderer,
    waker: Arc<dyn Fn() + Send + Sync>,
    width: u32,
    height: u32,
    /// Escala del dispositivo y zoom del navegador (Ctrl + rueda, Ctrl +).
    scale: f32,
    zoom: f32,
    /// Zoom propio del visor; `None` hasta abrir el documento (entonces se ajusta al ancho).
    view_zoom: Option<f32>,
    url: String,
    bytes: Vec<u8>,
    too_big: bool,
    state: State,
    doc: Option<Document>,
    pages: Vec<rsm_pdf::Page>,
    /// Tamano de cada pagina en puntos, ya girada.
    sizes: Vec<(f64, f64)>,
    cache: HashMap<usize, Cached>,
    cache_bytes: usize,
    /// Desplazamiento en pixeles del dispositivo.
    scroll: (f32, f32),
    hover: Option<Button>,
    /// Numero de pagina que se esta escribiendo.
    goto: Option<String>,
    warned: bool,
}

impl PdfView {
    fn new(init: EngineInit) -> PdfView {
        PdfView {
            shaper: TextShaper::new(init.fonts.clone(), 1 << 20),
            fonts: init.fonts,
            raster: rsm_gfx::Renderer::new(rsm_gfx::RenderOptions { threads: 1, ..Default::default() }, 1 << 20, 1 << 20),
            waker: init.waker,
            width: init.width,
            height: init.height,
            scale: init.scale,
            zoom: init.zoom,
            view_zoom: None,
            url: String::new(),
            bytes: Vec::new(),
            too_big: false,
            state: State::Loading,
            doc: None,
            pages: Vec::new(),
            sizes: Vec::new(),
            cache: HashMap::new(),
            cache_bytes: 0,
            scroll: (0.0, 0.0),
            hover: None,
            goto: None,
            warned: false,
        }
    }

    /// Pixeles del dispositivo por pixel CSS de la interfaz (la barra no sigue al zoom).
    fn ui(&self) -> f32 {
        self.scale.max(0.25)
    }

    fn bar_h(&self) -> f32 {
        (BAR * self.ui()).round()
    }

    /// Pixeles del dispositivo por punto del PDF.
    fn ppt(&self) -> f64 {
        f64::from(self.view_zoom.unwrap_or(1.0) * self.zoom * self.scale) * 96.0 / 72.0
    }

    /// Zoom que hace caber la pagina mas ancha en la ventana, sin pasar del 100 %.
    fn fit_zoom(&self) -> f32 {
        let widest = self.sizes.iter().map(|s| s.0).fold(1.0, f64::max);
        let room = (self.width as f32 - 2.0 * GAP * self.ui()).max(1.0);
        let at_one = widest as f32 * self.zoom * self.scale * 96.0 / 72.0;
        (room / at_one).clamp(ZOOM_STEPS[0], ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    }

    /// Posicion vertical de cada pagina (en el documento, pixeles del dispositivo) y alto total.
    fn layout(&self) -> (Vec<f32>, f32) {
        let ppt = self.ppt() as f32;
        let gap = GAP * self.ui();
        let mut y = gap;
        let mut tops = Vec::with_capacity(self.sizes.len());
        for &(_, h) in &self.sizes {
            tops.push(y);
            y += (h as f32 * ppt).round() + gap;
        }
        (tops, y)
    }

    fn page_px(&self, i: usize) -> (f32, f32) {
        let ppt = self.ppt() as f32;
        let (w, h) = self.sizes[i];
        ((w as f32 * ppt).round().max(1.0), (h as f32 * ppt).round().max(1.0))
    }

    fn doc_width(&self) -> f32 {
        let widest = (0..self.sizes.len()).map(|i| self.page_px(i).0).fold(0.0, f32::max);
        widest + 2.0 * GAP * self.ui()
    }

    fn max_scroll(&self) -> (f32, f32) {
        let (_, total) = self.layout();
        let view_h = self.height as f32 - self.bar_h();
        ((self.doc_width() - self.width as f32).max(0.0), (total - view_h).max(0.0))
    }

    fn scroll_to(&mut self, x: f32, y: f32) {
        let (mx, my) = self.max_scroll();
        let to = (x.clamp(0.0, mx).round(), y.clamp(0.0, my).round());
        if to != self.scroll {
            self.scroll = to;
            (self.waker)();
        }
    }

    /// Paginas que se ven (o casi): indices con su rectangulo en pantalla.
    fn visible(&self) -> Vec<(usize, GRect)> {
        let (tops, _) = self.layout();
        let bar = self.bar_h();
        let (vw, vh) = (self.width as f32, self.height as f32);
        let content_w = self.doc_width().max(vw);
        let mut out = Vec::new();
        for (i, &top) in tops.iter().enumerate() {
            let (w, h) = self.page_px(i);
            let y = bar + top - self.scroll.1;
            if y > vh {
                break;
            }
            if y + h < bar {
                continue;
            }
            let x = ((content_w - w) / 2.0).round() - self.scroll.0;
            out.push((i, GRect::new(x, y, w, h)));
        }
        out
    }

    /// Pagina actual: la que ocupa el centro de la vista (o la ultima ya pasada).
    fn current_page(&self) -> usize {
        let (tops, _) = self.layout();
        let mid = self.scroll.1 + (self.height as f32 - self.bar_h()) / 3.0;
        tops.iter().rposition(|&t| t <= mid).unwrap_or(0)
    }

    fn go_to_page(&mut self, i: usize) {
        let (tops, _) = self.layout();
        if let Some(&t) = tops.get(i) {
            self.scroll_to(self.scroll.0, t - GAP * self.ui());
        }
    }

    /// Cambia el zoom del visor conservando el punto del documento que estaba arriba.
    fn set_view_zoom(&mut self, z: f32) {
        let old = self.ppt();
        self.view_zoom = Some(z.clamp(ZOOM_STEPS[0], ZOOM_STEPS[ZOOM_STEPS.len() - 1]));
        self.rescale(old);
    }

    fn rescale(&mut self, old_ppt: f64) {
        let k = (self.ppt() / old_ppt.max(1e-6)) as f32;
        let y = self.scroll.1 * k;
        let x = self.scroll.0 * k;
        self.scroll = (0.0, 0.0);
        self.scroll_to(x, y);
        (self.waker)();
    }

    fn step_zoom(&mut self, up: bool) {
        let z = self.view_zoom.unwrap_or(1.0);
        let next = if up { ZOOM_STEPS.iter().copied().find(|&s| s > z + 1e-3) } else { ZOOM_STEPS.iter().rev().copied().find(|&s| s < z - 1e-3) };
        if let Some(n) = next {
            self.set_view_zoom(n);
        }
    }

    /// Centro del grupo de pagina y zoom: el de la ventana, o mas a la izquierda si no cabe junto
    /// a la descarga.
    fn bar_mid(&self) -> f32 {
        let (w, u) = (self.width as f32, self.ui());
        (w / 2.0).min(w - 288.0 * u).max(150.0 * u)
    }

    /// Botones de la barra con su rectangulo, de izquierda a derecha. En una ventana estrecha,
    /// la descarga queda en una flecha.
    fn buttons(&self) -> Vec<(Button, GRect)> {
        let u = self.ui();
        let (w, bar) = (self.width as f32, self.bar_h());
        let h = 30.0 * u;
        let y = ((bar - h) / 2.0).round();
        let mid = self.bar_mid();
        let compact_download = GRect::new((w - 42.0 * u).round(), y, 30.0 * u, h);
        if self.narrow() {
            // Sin sitio para el zoom (queda el del navegador): pagina y descarga.
            return vec![(Button::Page, GRect::new((12.0 * u).round(), y, 96.0 * u, h)), (Button::Download, compact_download)];
        }
        let mut out = vec![
            (Button::Page, GRect::new((mid - 150.0 * u).round(), y, 96.0 * u, h)),
            (Button::ZoomOut, GRect::new((mid - 36.0 * u).round(), y, 30.0 * u, h)),
            (Button::ZoomIn, GRect::new((mid + 54.0 * u).round(), y, 30.0 * u, h)),
            (Button::Fit, GRect::new((mid + 96.0 * u).round(), y, 72.0 * u, h)),
        ];
        if mid + 176.0 * u > w - 112.0 * u {
            out.push((Button::Download, compact_download));
        } else {
            out.push((Button::Download, GRect::new((w - 112.0 * u).round(), y, 100.0 * u, h)));
        }
        out
    }

    /// Ventana demasiado estrecha para el grupo de zoom.
    fn narrow(&self) -> bool {
        (self.width as f32) < 368.0 * self.ui()
    }

    fn hit(&self, x: f32, y: f32) -> Option<Button> {
        if y >= self.bar_h() {
            return None;
        }
        self.buttons().into_iter().find(|(_, r)| x >= r.x && x < r.right() && y >= r.y && y < r.bottom()).map(|b| b.0)
    }

    fn press(&mut self, host: &mut dyn EngineHost, b: Button) {
        match b {
            Button::Page => self.goto = Some(String::new()),
            Button::ZoomOut => self.step_zoom(false),
            Button::ZoomIn => self.step_zoom(true),
            Button::Fit => {
                let z = self.fit_zoom();
                self.set_view_zoom(z);
            }
            Button::Download => host.save_document(),
        }
        host.invalidate(None);
    }

    /// Abre el documento con lo recibido.
    fn open(&mut self, host: &mut dyn EngineHost) {
        if self.too_big {
            self.state = State::Failed(s::PDF_TOO_BIG.into());
            return;
        }
        let data = std::mem::take(&mut self.bytes);
        let opened = Document::open(data, Limits::default()).and_then(|d| {
            let pages = d.pages()?;
            Ok((d, pages))
        });
        match opened {
            Ok((doc, pages)) if !pages.is_empty() => {
                self.sizes = pages
                    .iter()
                    .map(|p| {
                        let (w, h) = ((p.crop_box[2] - p.crop_box[0]).abs().max(1.0), (p.crop_box[3] - p.crop_box[1]).abs().max(1.0));
                        if p.rotate.rem_euclid(180) == 0 { (w, h) } else { (h, w) }
                    })
                    .collect();
                self.pages = pages;
                self.doc = Some(doc);
                self.state = State::Ready;
                let z = self.fit_zoom().min(1.0);
                self.view_zoom = Some(z);
            }
            Ok(_) => self.state = State::Failed(format!("{}: sin paginas", s::PDF_FAILED)),
            Err(rsm_pdf::Error::Password) => self.state = State::Failed(s::PDF_PASSWORD.into()),
            Err(e) => {
                host.console(ConsoleLevel::Error, &format!("PDF: {e}"), &self.url, 0);
                self.state = State::Failed(format!("{}: {e}", s::PDF_FAILED));
            }
        }
    }

    /// Siguiente pagina visible sin pintar a la escala actual.
    fn next_to_paint(&self) -> Option<usize> {
        let ppt = self.ppt();
        self.visible().into_iter().map(|v| v.0).find(|i| self.cache.get(i).is_none_or(|c| (c.ppt / ppt - 1.0).abs() > SCALE_TOLERANCE))
    }

    /// Pinta la pagina `i` a la escala actual (o a la que quepa en [`MAX_PAGE_PIXELS`]).
    fn paint_page(&mut self, host: &mut dyn EngineHost, i: usize) {
        let Some(doc) = &self.doc else { return };
        let want = self.ppt();
        let (w, h) = self.sizes[i];
        let pixels = w * want * h * want;
        let ppt = if pixels > MAX_PAGE_PIXELS as f64 { want * (MAX_PAGE_PIXELS as f64 / pixels).sqrt() } else { want };
        let r = doc.render(&self.pages[i], ppt, &SystemFonts(self.fonts.clone()));
        if let Some(e) = &r.error {
            host.console(ConsoleLevel::Warning, &format!("PDF, pagina {}: {e}", i + 1), &self.url, 0);
        } else if r.skipped > 0 && !self.warned {
            self.warned = true;
            host.console(ConsoleLevel::Warning, &format!("PDF, pagina {}: {} elementos sin pintar (docs/estado/pdf.md)", i + 1, r.skipped), &self.url, 0);
        }
        let (pw, ph) = (r.width.max(1), r.height.max(1));
        let mut data = vec![255u8; pw as usize * ph as usize * 4];
        self.raster.render(&r.list, &mut data, pw, ph, pw as usize * 4, &[IRect::new(0, 0, pw as i32, ph as i32)]);
        let Some(image) = Image::new(pw, ph, data) else { return };
        let bytes = image.bytes();
        if let Some(old) = self.cache.insert(i, Cached { image, ppt: want }) {
            self.cache_bytes -= old.image.bytes();
        }
        self.cache_bytes += bytes;
        self.evict(i);
    }

    /// Quita las paginas mas lejanas de `keep` hasta caber en [`MAX_CACHE_BYTES`].
    fn evict(&mut self, keep: usize) {
        while self.cache_bytes > MAX_CACHE_BYTES && self.cache.len() > 1 {
            let Some(far) = self.cache.keys().copied().filter(|&k| k != keep).max_by_key(|&k| k.abs_diff(keep)) else { break };
            if let Some(c) = self.cache.remove(&far) {
                self.cache_bytes -= c.image.bytes();
            }
        }
    }

    fn text_w(&self, text: &str, style: &TextStyle) -> f32 {
        self.shaper.shape_paragraph(text, style, Some(0)).1.iter().map(|r| r.width).sum()
    }

    fn text(&self, b: &mut Builder, text: &str, style: &TextStyle, x: f32, baseline: f32, color: Color) {
        let (_, runs) = self.shaper.shape_paragraph(text, style, Some(0));
        let mut px = x;
        for r in &runs {
            b.shaped_run(r, Point::new(px, baseline), color);
            px += r.width;
        }
    }

    fn centered(&self, b: &mut Builder, text: &str, style: &TextStyle, r: GRect, color: Color) {
        let w = self.text_w(text, style);
        self.text(b, text, style, (r.x + (r.w - w) / 2.0).round(), (r.y + r.h / 2.0 + style.size * 0.35).round(), color);
    }

    fn file_name(&self) -> String {
        let path = self.url.split(['?', '#']).next().unwrap_or("");
        let last = path.rsplit('/').next().unwrap_or("");
        let name = percent_decode(last);
        if name.is_empty() { "PDF".into() } else { name.chars().take(200).collect() }
    }

    fn paint_bar(&self, b: &mut Builder) {
        let u = self.ui();
        let bar = self.bar_h();
        let (fg, dim, hover) = (Color::rgb(0xF1, 0xF3, 0xF4), Color::rgb(0x9A, 0xA0, 0xA6), Color::rgb(0x4A, 0x4E, 0x51));
        b.rect(GRect::new(0.0, 0.0, self.width as f32, bar), Color::rgb(0x32, 0x36, 0x39));
        let st = ui_style(13.0 * u);
        let buttons = self.buttons();
        // Titulo, recortado antes del primer boton.
        let limit = buttons.first().map_or(self.width as f32, |b| b.1.x) - 16.0 * u;
        b.push_clip_rect(GRect::new(0.0, 0.0, limit.max(0.0), bar));
        self.text(b, &self.file_name(), &st, (16.0 * u).round(), (bar / 2.0 + 13.0 * u * 0.35).round(), fg);
        b.pop_clip();
        let n = self.pages.len();
        for (k, r) in buttons {
            if self.hover == Some(k) || (k == Button::Page && self.goto.is_some()) {
                b.rect(r, hover);
            }
            let label = match k {
                Button::Page => match &self.goto {
                    Some(t) => format!("{t}_ / {n}"),
                    None if n > 0 => format!("{} / {n}", self.current_page() + 1),
                    None => "- / -".into(),
                },
                Button::ZoomOut => "\u{2212}".into(),
                Button::ZoomIn => "+".into(),
                Button::Fit => s::PDF_FIT.into(),
                Button::Download if r.w < 50.0 * u => "\u{2193}".into(),
                Button::Download => s::PDF_DOWNLOAD.into(),
            };
            self.centered(b, &label, &if matches!(k, Button::ZoomOut | Button::ZoomIn) { ui_style(18.0 * u) } else { st.clone() }, r, fg);
        }
        // Porcentaje entre - y +.
        if self.narrow() {
            return;
        }
        let pct = format!("{} %", (self.view_zoom.unwrap_or(1.0) * 100.0).round());
        let mid = self.bar_mid();
        self.centered(b, &pct, &st, GRect::new((mid - 6.0 * u).round(), 0.0, 60.0 * u, bar), dim);
    }
}

fn ui_style(size: f32) -> TextStyle {
    TextStyle { families: vec![FamilyName::parse("Segoe UI"), FamilyName::parse("sans-serif")], size, ..Default::default() }
}

/// Nombre legible de un segmento de URL: decodificado y sin caracteres de control.
fn percent_decode(s: &str) -> String {
    rsm_url::percent::percent_decode_str(s).chars().filter(|c| !c.is_control()).collect()
}

impl PageEngine for PdfView {
    fn unload_document(&mut self, _host: &mut dyn EngineHost) {
        self.bytes = Vec::new();
        self.too_big = false;
        self.doc = None;
        self.pages.clear();
        self.sizes.clear();
        self.cache.clear();
        self.cache_bytes = 0;
        self.scroll = (0.0, 0.0);
        self.view_zoom = None;
        self.goto = None;
        self.warned = false;
        self.state = State::Loading;
    }

    fn load_document(&mut self, host: &mut dyn EngineHost, _doc: DocumentId, response: &ResponseHead, _secure: bool) {
        self.url = response.url.clone();
        host.set_title(&self.file_name());
        host.load_state(LoadState::Started, 0.1);
        host.invalidate(None);
    }

    fn document_data(&mut self, host: &mut dyn EngineHost, data: &[u8]) {
        if self.too_big || self.bytes.len() + data.len() > MAX_PDF_BYTES {
            self.too_big = true;
            self.bytes = Vec::new();
            return;
        }
        self.bytes.extend_from_slice(data);
        host.load_state(LoadState::Interactive, 0.5);
    }

    fn document_end(&mut self, host: &mut dyn EngineHost, error: Option<NetErrorCode>) {
        if error.is_some() {
            self.state = State::Failed(s::PDF_INCOMPLETE.into());
            self.bytes = Vec::new();
        } else {
            self.open(host);
        }
        host.load_state(if error.is_some() { LoadState::Failed } else { LoadState::Complete }, 1.0);
        host.invalidate(None);
        (self.waker)();
    }

    fn resize(&mut self, host: &mut dyn EngineHost, width: u32, height: u32, scale: f32) {
        let old = self.ppt();
        (self.width, self.height, self.scale) = (width, height, scale);
        self.rescale(old);
        host.invalidate(None);
    }

    fn set_zoom(&mut self, host: &mut dyn EngineHost, zoom: f32) {
        let old = self.ppt();
        self.zoom = zoom;
        self.rescale(old);
        host.invalidate(None);
    }

    fn input(&mut self, host: &mut dyn EngineHost, event: &InputEvent) {
        let u = self.ui();
        let before = (self.scroll, self.hover, self.goto.clone());
        match event {
            InputEvent::Wheel { dx, dy, mods, .. } if !mods.ctrl => {
                let (dx, dy) = if mods.shift { (*dy, 0.0) } else { (*dx, *dy) };
                self.scroll_to(self.scroll.0 - dx * WHEEL_STEP * u, self.scroll.1 - dy * WHEEL_STEP * u);
            }
            InputEvent::MouseMove { x, y, .. } => {
                self.hover = self.hit(*x as f32, *y as f32);
                host.set_cursor(if self.hover.is_some() { Cursor::Hand } else { Cursor::Arrow });
            }
            InputEvent::MouseLeave {} => self.hover = None,
            InputEvent::MouseDown { button: MouseButton::Left, x, y, .. } => match self.hit(*x as f32, *y as f32) {
                Some(b) => self.press(host, b),
                None => self.goto = None,
            },
            InputEvent::Text { text } if self.goto.is_some() => {
                if let Some(g) = &mut self.goto {
                    g.extend(text.chars().filter(char::is_ascii_digit));
                    g.truncate(MAX_GOTO_DIGITS);
                }
            }
            InputEvent::Key { key, pressed: true, mods, .. } if !mods.ctrl && !mods.alt => {
                let view = (self.height as f32 - self.bar_h()).max(1.0);
                let (x, y) = self.scroll;
                if let Some(g) = &mut self.goto {
                    match *key {
                        vk::RETURN => {
                            let target = g.parse::<usize>().ok();
                            self.goto = None;
                            if let Some(n) = target.filter(|&n| n >= 1) {
                                self.go_to_page((n - 1).min(self.pages.len().saturating_sub(1)));
                            }
                        }
                        vk::ESCAPE => self.goto = None,
                        vk::BACK => {
                            g.pop();
                        }
                        _ => {}
                    }
                } else {
                    match *key {
                        vk::DOWN => self.scroll_to(x, y + ARROW_STEP * u),
                        vk::UP => self.scroll_to(x, y - ARROW_STEP * u),
                        vk::RIGHT => self.scroll_to(x + ARROW_STEP * u, y),
                        vk::LEFT => self.scroll_to(x - ARROW_STEP * u, y),
                        vk::PAGE_DOWN => self.scroll_to(x, y + view * 0.9),
                        vk::SPACE if !mods.shift => self.scroll_to(x, y + view * 0.9),
                        vk::PAGE_UP | vk::SPACE => self.scroll_to(x, y - view * 0.9),
                        vk::HOME => self.scroll_to(x, 0.0),
                        vk::END => self.scroll_to(x, f32::MAX),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if (self.scroll, self.hover, self.goto.clone()) != before {
            host.invalidate(None);
        }
    }

    fn find(&mut self, host: &mut dyn EngineHost, find_id: u32, _text: &str, _forward: bool, _match_case: bool, _find_next: bool) {
        host.find_result(find_id, 0, 0, true);
    }

    fn tick(&mut self, host: &mut dyn EngineHost, now: Instant) -> Option<Instant> {
        let i = self.next_to_paint()?;
        self.paint_page(host, i);
        host.invalidate(None);
        Some(now)
    }

    fn commit(&mut self, _host: &mut dyn EngineHost) -> Option<Commit> {
        let (w, h) = (self.width as f32, self.height as f32);
        let mut b = Builder::new();
        b.rect(GRect::new(0.0, 0.0, w, h), Color::rgb(0x52, 0x56, 0x59));
        let u = self.ui();
        let st = ui_style(14.0 * u);
        let fg = Color::rgb(0xF1, 0xF3, 0xF4);
        let body = GRect::new(0.0, self.bar_h(), w, (h - self.bar_h()).max(0.0));
        match &self.state {
            State::Loading => self.centered(&mut b, s::PDF_LOADING, &st, body, fg),
            State::Failed(m) => self.centered(&mut b, m, &st, body, fg),
            State::Ready => {
                b.push_clip_rect(body);
                for (i, r) in self.visible() {
                    b.rect(r, Color::WHITE);
                    if let Some(c) = self.cache.get(&i) {
                        b.draw_image(&c.image, r, ImageQuality::High);
                    }
                }
                b.pop_clip();
            }
        }
        self.paint_bar(&mut b);
        Some(Commit { frame: Some(Arc::new(Frame::still(Arc::new(b.finish()), self.width, self.height))), order: None })
    }

    fn memory_bytes(&self) -> usize {
        self.bytes.capacity() + self.cache_bytes + self.shaper.cache_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_types() {
        assert!(is_pdf("application/pdf") && is_pdf("Application/PDF; charset=binary") && is_pdf("text/pdf"));
        assert!(!is_pdf("application/x-pdf") && !is_pdf("text/plain") && !is_pdf(""));
    }

    #[test]
    fn file_names_are_decoded_and_clean() {
        assert_eq!(percent_decode("informe%20anual.pdf"), "informe anual.pdf");
        assert_eq!(percent_decode("a%ZZb%"), "a%ZZb%");
        assert_eq!(percent_decode("%FF.pdf"), "\u{FFFD}.pdf");
        assert_eq!(percent_decode("a%0Ab.pdf"), "ab.pdf");
    }

    use crate::renderer::PageCtx;
    use rsm_protocol::{Modifiers, ResponseKind, ToBrowser};

    /// PDF de `n` paginas de 200 x 200 puntos, cada una con un cuadrado rojo.
    fn pdf(n: usize) -> Vec<u8> {
        let mut objs = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string()];
        let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + 2 * i)).collect();
        objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" ")));
        for i in 0..n {
            objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents {} 0 R >>", 4 + 2 * i));
            let c = "1 0 0 rg 50 50 100 100 re f";
            objs.push(format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len()));
        }
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    fn view(width: u32, height: u32) -> (PdfView, PageCtx) {
        let fonts = Arc::new(FontDb::new(Vec::new(), Arc::new(rsm_text::db::DirSource::new(std::path::Path::new("."))), 1 << 20));
        let v = PdfView::new(EngineInit {
            page: 1,
            fonts: fonts.clone(),
            width,
            height,
            scale: 1.0,
            zoom: 1.0,
            visible: true,
            scheme: rsm_protocol::ColorScheme::Light,
            waker: Arc::new(|| {}),
            environment: Arc::default(),
        });
        (v, PageCtx { id: 1, doc: 2, fonts, out: Vec::new(), dirty: true, raf: false, next_id: 0, frame_acks: Vec::new(), pixels: Vec::new() })
    }

    fn open(v: &mut PdfView, h: &mut PageCtx, url: &str, data: &[u8], error: Option<NetErrorCode>) {
        let head = ResponseHead {
            url: url.into(),
            status: 200,
            status_text: "OK".into(),
            content_type: "application/pdf".into(),
            headers: Vec::new(),
            kind: ResponseKind::Basic,
            redirected: false,
        };
        v.load_document(h, 2, &head, true);
        // En dos trozos, como llega de la red.
        let (a, b) = data.split_at(data.len() / 2);
        v.document_data(h, a);
        v.document_data(h, b);
        v.document_end(h, error);
    }

    fn ready(pages: usize, width: u32, height: u32) -> (PdfView, PageCtx) {
        let (mut v, mut h) = view(width, height);
        open(&mut v, &mut h, "https://example.test/dir/informe%20anual.pdf?x=1", &pdf(pages), None);
        assert!(matches!(v.state, State::Ready), "{:?}", failed(&v));
        (v, h)
    }

    fn failed(v: &PdfView) -> Option<&str> {
        match &v.state {
            State::Failed(m) => Some(m),
            _ => None,
        }
    }

    fn key(v: &mut PdfView, h: &mut PageCtx, key: u16) {
        v.input(h, &InputEvent::Key { key, scancode: 0, pressed: true, repeat: false, mods: Modifiers::default() });
    }

    fn click(v: &mut PdfView, h: &mut PageCtx, b: Button) {
        let r = v.buttons().into_iter().find(|x| x.0 == b).unwrap().1;
        let (x, y) = ((r.x + r.w / 2.0) as i32, (r.y + r.h / 2.0) as i32);
        v.input(h, &InputEvent::MouseDown { button: MouseButton::Left, x, y, clicks: 1, mods: Modifiers::default() });
    }

    #[test]
    fn opens_fits_and_paints_only_visible_pages() {
        let (mut v, mut h) = ready(5, 400, 300);
        assert_eq!(v.pages.len(), 5);
        assert_eq!(v.file_name(), "informe anual.pdf");
        // 200 puntos son 267 px: caben a 100 % (no se amplia mas); en 200 px, se ajusta al ancho.
        assert_eq!(v.view_zoom, Some(1.0));
        let (mut narrow, mut hn) = view(200, 300);
        open(&mut narrow, &mut hn, "https://example.test/a.pdf", &pdf(1), None);
        assert!((narrow.page_px(0).0 - (200.0 - 2.0 * GAP)).abs() <= 2.0, "{:?}", narrow.page_px(0));
        // Se pintan las visibles, de una en una, y luego nada mas.
        let now = Instant::now();
        let mut ticks = 0;
        while v.tick(&mut h, now).is_some() {
            ticks += 1;
            assert!(ticks < 10);
        }
        let visible: Vec<usize> = v.visible().iter().map(|p| p.0).collect();
        assert!(!visible.is_empty() && visible.len() < 5, "{visible:?}");
        let mut cached: Vec<usize> = v.cache.keys().copied().collect();
        cached.sort();
        assert_eq!(cached, visible);
        // La pagina pintada lleva el cuadrado rojo en el centro.
        let img = &v.cache[&0].image;
        let (w, hh) = (img.width as usize, img.height as usize);
        let px = &img.data[(hh / 2 * w + w / 2) * 4..][..4];
        assert!(px[2] > 200 && px[1] < 50 && px[0] < 50, "{px:?}");
        assert!(v.commit(&mut h).and_then(|c| c.frame).is_some());
    }

    #[test]
    fn keys_and_wheel_scroll_within_the_document() {
        let (mut v, mut h) = ready(5, 400, 300);
        key(&mut v, &mut h, vk::END);
        assert_eq!(v.scroll.1, v.max_scroll().1);
        assert_eq!(v.current_page(), 4);
        key(&mut v, &mut h, vk::HOME);
        assert_eq!(v.scroll, (0.0, 0.0));
        key(&mut v, &mut h, vk::DOWN);
        assert_eq!(v.scroll.1, ARROW_STEP);
        key(&mut v, &mut h, vk::UP);
        key(&mut v, &mut h, vk::UP);
        assert_eq!(v.scroll.1, 0.0);
        v.input(&mut h, &InputEvent::Wheel { x: 10, y: 100, dx: 0.0, dy: -2.0, precise: false, mods: Modifiers::default() });
        assert_eq!(v.scroll.1, 2.0 * WHEEL_STEP);
        // Sin documento mas ancho que la ventana no hay desplazamiento lateral.
        key(&mut v, &mut h, vk::RIGHT);
        assert_eq!(v.scroll.0, 0.0);
    }

    #[test]
    fn zoom_buttons_keep_the_place() {
        let (mut v, mut h) = ready(5, 400, 300);
        let fit = v.view_zoom.unwrap();
        click(&mut v, &mut h, Button::ZoomIn);
        let z = v.view_zoom.unwrap();
        assert!(z > fit && ZOOM_STEPS.contains(&z), "{z}");
        // Mas ancho que la ventana: ya se desplaza de lado.
        click(&mut v, &mut h, Button::ZoomIn);
        click(&mut v, &mut h, Button::ZoomIn);
        assert!(v.max_scroll().0 > 0.0);
        // Bajando a mitad del documento, el zoom conserva la posicion relativa.
        key(&mut v, &mut h, vk::END);
        let page = v.current_page();
        click(&mut v, &mut h, Button::ZoomOut);
        assert_eq!(v.current_page(), page);
        click(&mut v, &mut h, Button::Fit);
        assert_eq!(v.view_zoom, Some(v.fit_zoom()));
        // El zoom tiene tope.
        for _ in 0..40 {
            click(&mut v, &mut h, Button::ZoomOut);
        }
        assert_eq!(v.view_zoom, Some(ZOOM_STEPS[0]));
    }

    #[test]
    fn page_numbers_can_be_typed() {
        let (mut v, mut h) = ready(5, 400, 300);
        click(&mut v, &mut h, Button::Page);
        v.input(&mut h, &InputEvent::Text { text: "3x".into() });
        assert_eq!(v.goto.as_deref(), Some("3"));
        key(&mut v, &mut h, vk::RETURN);
        assert_eq!((v.goto.as_deref(), v.current_page()), (None, 2));
        // Fuera de rango: la ultima; Escape cancela.
        click(&mut v, &mut h, Button::Page);
        v.input(&mut h, &InputEvent::Text { text: "99999999999".into() });
        assert_eq!(v.goto.as_ref().map(String::len), Some(MAX_GOTO_DIGITS));
        key(&mut v, &mut h, vk::RETURN);
        assert_eq!(v.current_page(), 4);
        click(&mut v, &mut h, Button::Page);
        key(&mut v, &mut h, vk::ESCAPE);
        assert_eq!(v.goto, None);
    }

    #[test]
    fn toolbar_buttons_never_overlap() {
        for w in [200, 300, 400, 437, 438, 800, 1600] {
            let (v, _) = view(w, 300);
            let b = v.buttons();
            for pair in b.windows(2) {
                assert!(pair[0].1.right() <= pair[1].1.x, "{w}: {pair:?}");
            }
        }
    }

    #[test]
    fn download_asks_the_browser() {
        let (mut v, mut h) = ready(1, 400, 300);
        h.out.clear();
        click(&mut v, &mut h, Button::Download);
        assert!(h.out.iter().any(|m| matches!(m, ToBrowser::SaveDocument { page: 1, doc: 2 })));
    }

    #[test]
    fn broken_documents_say_why() {
        let (mut v, mut h) = view(400, 300);
        let data = pdf(2);
        open(&mut v, &mut h, "https://example.test/a.pdf", &data, Some(NetErrorCode::Failed));
        assert_eq!(failed(&v), Some(&**s::PDF_INCOMPLETE));
        let (mut v, mut h) = view(400, 300);
        open(&mut v, &mut h, "https://example.test/b.pdf", b"esto no es un PDF", None);
        assert!(failed(&v).is_some_and(|m| m.starts_with(&**s::PDF_FAILED)), "{:?}", failed(&v));
        assert!(v.commit(&mut h).is_some());
        // Descargar el documento siguiente empieza de cero.
        v.unload_document(&mut h);
        open(&mut v, &mut h, "https://example.test/c.pdf", &data, None);
        assert_eq!((failed(&v), v.pages.len()), (None, 2));
    }

    #[test]
    fn page_bitmaps_are_capped() {
        // Una pagina enorme se pinta a menos resolucion.
        let (mut v, mut h) = ready(1, 400, 300);
        v.set_view_zoom(ZOOM_STEPS[ZOOM_STEPS.len() - 1]);
        v.set_zoom(&mut h, 5.0);
        while v.tick(&mut h, Instant::now()).is_some() {}
        let img = &v.cache[&0].image;
        assert!(u64::from(img.width) * u64::from(img.height) <= MAX_PAGE_PIXELS, "{}x{}", img.width, img.height);
    }
}
