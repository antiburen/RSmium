//! Motor minimo: no interpreta HTML, CSS ni JavaScript.
//!
//! El ejecutable usa `rsm-engine` (ver [`super::page`]). Este se conserva para las pruebas de
//! orquestacion de procesos, que recorren el camino completo (red, IPC, superficies, entrada,
//! busqueda, portapapeles, zoom) sin depender del motor de paginas. Muestra el tipo de la respuesta y su
//! texto tal cual, en monoespaciada y con ajuste de linea; las imagenes se decodifican y se
//! muestran. Lo indica en un aviso visible en la propia pagina.

use super::engine::{EngineHost, EngineInit, PageEngine, PaintOutput};
use crate::strings as s;
use rsm_gfx::{Builder, Color, ImageQuality, Point, Rect as GRect};
use rsm_protocol::{
    ColorScheme, ContextMenuInfo, Cursor, DocumentId, EditCommand, InputEvent, LoadState, MediaKind, MouseButton, NetErrorCode,
    Rect, ResponseHead, StopFindAction, edit_flags,
};
use rsm_sys::window::vk;
use rsm_text::{FamilyName, TextShaper, TextStyle};
use std::sync::Arc;

/// Bytes maximos que se guardan de un documento.
const MAX_DOC_BYTES: usize = 4 << 20;
/// Lineas visuales maximas.
const MAX_LINES: usize = 200_000;
/// Coincidencias maximas de busqueda.
const MAX_MATCHES: usize = 1000;
/// Bytes maximos de texto que se muestran.
const MAX_TEXT: usize = 1 << 20;

pub fn create(init: EngineInit) -> Box<dyn PageEngine> {
    let shaper = TextShaper::new(init.fonts.clone(), 1 << 20);
    Box::new(Provisional {
        shaper,
        width: init.width,
        height: init.height,
        scale: init.scale,
        zoom: init.zoom,
        dark: init.scheme == ColorScheme::Dark,
        doc: None,
        scroll_y: 0.0,
        pending_scroll: 0,
        wrap_cols: 0,
        matches: Vec::new(),
        active: None,
        select_all: false,
    })
}

struct Doc {
    url: String,
    content_type: String,
    status: u16,
    status_text: String,
    bytes: Vec<u8>,
    received: u64,
    finished: bool,
    error: Option<NetErrorCode>,
    text: String,
    /// Lineas visuales: rangos de bytes de `text`.
    lines: Vec<(u32, u32)>,
    image: Option<Arc<rsm_gfx::Image>>,
}

struct Provisional {
    shaper: TextShaper,
    width: u32,
    height: u32,
    scale: f32,
    zoom: f32,
    dark: bool,
    doc: Option<Doc>,
    scroll_y: f32,
    pending_scroll: i32,
    wrap_cols: usize,
    matches: Vec<(usize, usize)>,
    active: Option<usize>,
    select_all: bool,
}

fn mono(size: f32) -> TextStyle {
    TextStyle { families: vec![FamilyName::parse("Consolas"), FamilyName::parse("monospace")], size, ..Default::default() }
}

fn ui(size: f32) -> TextStyle {
    TextStyle { families: vec![FamilyName::parse("Segoe UI"), FamilyName::parse("sans-serif")], size, ..Default::default() }
}

/// Titulo de un documento HTML con una busqueda literal de `<title>` (provisional).
fn naive_title(text: &str) -> Option<String> {
    let lower = text.get(..text.len().min(64 << 10))?.to_ascii_lowercase();
    let a = lower.find("<title")?;
    let b = a + lower[a..].find('>')? + 1;
    let c = b + lower[b..].find("</title")?;
    let raw = text.get(b..c)?;
    let t = raw.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'");
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    (!t.is_empty()).then_some(t)
}

impl Provisional {
    fn px(&self) -> f32 {
        self.scale * self.zoom
    }
    fn line_h(&self) -> f32 {
        (18.0 * self.px()).round().max(1.0)
    }
    fn char_w(&self) -> f32 {
        self.shaper.measure("0", &mono(13.0 * self.px())).max(1.0)
    }
    fn header_h(&self) -> f32 {
        (64.0 * self.px()).round()
    }
    fn margin(&self) -> f32 {
        (12.0 * self.px()).round()
    }

    fn content_height(&self) -> f32 {
        let Some(d) = &self.doc else { return 0.0 };
        let img_h = d.image.as_ref().map_or(0.0, |i| {
            let avail = (self.width as f32 - 2.0 * self.margin()).max(1.0);
            let w = (i.width as f32 * self.px()).min(avail);
            i.height as f32 * w / i.width.max(1) as f32 + self.margin()
        });
        self.header_h() + img_h + d.lines.len() as f32 * self.line_h() + self.margin()
    }

    fn max_scroll(&self) -> f32 {
        (self.content_height() - self.height as f32).max(0.0)
    }

    fn scroll_to(&mut self, host: &mut dyn EngineHost, y: f32) {
        let y = y.clamp(0.0, self.max_scroll()).round();
        let d = (y - self.scroll_y) as i32;
        if d != 0 {
            self.scroll_y = y;
            self.pending_scroll = self.pending_scroll.saturating_add(d);
            host.invalidate(None);
        }
    }

    fn rewrap(&mut self) {
        let cols = (((self.width as f32 - 2.0 * self.margin()) / self.char_w()).floor() as usize).max(8);
        self.wrap_cols = cols;
        let Some(d) = &mut self.doc else { return };
        d.lines.clear();
        let mut start = 0usize;
        let mut count = 0usize;
        for (i, c) in d.text.char_indices() {
            if d.lines.len() >= MAX_LINES {
                return;
            }
            if c == '\n' {
                d.lines.push((start as u32, i as u32));
                start = i + 1;
                count = 0;
                continue;
            }
            if count == cols {
                d.lines.push((start as u32, i as u32));
                start = i;
                count = 0;
            }
            count += 1;
        }
        if start < d.text.len() || d.lines.is_empty() {
            d.lines.push((start as u32, d.text.len() as u32));
        }
    }

    fn rebuild_text(&mut self) {
        let Some(d) = &mut self.doc else { return };
        let raw = &d.bytes[..d.bytes.len().min(MAX_TEXT)];
        let mut t = String::with_capacity(raw.len());
        for c in String::from_utf8_lossy(raw).chars() {
            match c {
                '\r' => {}
                '\t' => t.push_str("    "),
                '\n' => t.push('\n'),
                c if c.is_control() => t.push('\u{00B7}'),
                c => t.push(c),
            }
        }
        if d.bytes.len() > MAX_TEXT {
            t.push_str("\n\n");
            t.push_str(s::PROV_TRUNCATED);
        }
        d.text = t;
        self.rewrap();
    }

    fn is_image(d: &Doc) -> bool {
        d.content_type.trim().to_ascii_lowercase().starts_with("image/")
    }

    fn decode_image(d: &mut Doc) {
        let limits = rsm_image::Limits::default();
        if let Ok(img) = rsm_image::decode(&d.bytes, &limits) {
            let mut bgra = img.rgba;
            for px in bgra.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
            d.image = rsm_gfx::Image::new(img.width, img.height, bgra);
        }
    }

    fn line_of(&self, byte: usize) -> usize {
        let Some(d) = &self.doc else { return 0 };
        d.lines.partition_point(|&(s, _)| s as usize <= byte).saturating_sub(1)
    }

    fn reveal_active(&mut self, host: &mut dyn EngineHost) {
        let Some(i) = self.active else { return };
        let Some(&(start, _)) = self.matches.get(i) else { return };
        let line = self.line_of(start);
        let y = self.header_h() + line as f32 * self.line_h();
        if y < self.scroll_y || y + self.line_h() > self.scroll_y + self.height as f32 {
            self.scroll_to(host, y - self.height as f32 / 3.0);
        }
    }

    fn find_all(&mut self, text: &str, match_case: bool) {
        self.matches.clear();
        let Some(d) = &self.doc else { return };
        if text.is_empty() {
            return;
        }
        let fold = |c: char| if match_case { c } else { c.to_lowercase().next().unwrap_or(c) };
        let needle: Vec<char> = text.chars().map(fold).collect();
        let hay: Vec<(usize, char)> = d.text.char_indices().map(|(i, c)| (i, fold(c))).collect();
        let mut i = 0;
        while i + needle.len() <= hay.len() && self.matches.len() < MAX_MATCHES {
            if hay[i..i + needle.len()].iter().zip(&needle).all(|(a, b)| a.1 == *b) {
                let end = hay.get(i + needle.len()).map_or(d.text.len(), |x| x.0);
                self.matches.push((hay[i].0, end));
                i += needle.len();
            } else {
                i += 1;
            }
        }
    }

    fn page_step(&self) -> f32 {
        (self.height as f32 * 0.875).max(self.line_h())
    }
}

impl PageEngine for Provisional {
    fn load_document(&mut self, host: &mut dyn EngineHost, _doc: DocumentId, response: &ResponseHead, _secure: bool) {
        self.doc = Some(Doc {
            url: response.url.clone(),
            content_type: response.content_type.clone(),
            status: response.status,
            status_text: response.status_text.clone(),
            bytes: Vec::new(),
            received: 0,
            finished: false,
            error: None,
            text: String::new(),
            lines: Vec::new(),
            image: None,
        });
        self.scroll_y = 0.0;
        self.pending_scroll = 0;
        self.matches.clear();
        self.active = None;
        self.select_all = false;
        host.set_cursor(Cursor::Arrow);
        host.load_state(LoadState::Started, 0.1);
        host.invalidate(None);
    }

    fn document_data(&mut self, host: &mut dyn EngineHost, data: &[u8]) {
        let Some(d) = &mut self.doc else { return };
        d.received += data.len() as u64;
        let room = MAX_DOC_BYTES.saturating_sub(d.bytes.len());
        d.bytes.extend_from_slice(&data[..data.len().min(room)]);
        let image = Self::is_image(d);
        if !image {
            self.rebuild_text();
        }
        host.load_state(LoadState::Interactive, 0.5);
        host.invalidate(None);
    }

    fn document_end(&mut self, host: &mut dyn EngineHost, error: Option<NetErrorCode>) {
        let Some(d) = &mut self.doc else { return };
        d.finished = true;
        d.error = error;
        if Self::is_image(d) {
            Self::decode_image(d);
        }
        let ct = d.content_type.to_ascii_lowercase();
        let image = d.image.as_ref().map(|i| (i.width, i.height));
        let name = d.url.rsplit('/').next().unwrap_or("").to_string();
        let title = if ct.contains("html") {
            self.doc.as_ref().and_then(|d| naive_title(&String::from_utf8_lossy(&d.bytes)))
        } else {
            image.map(|(w, h)| format!("{name} ({w}\u{00D7}{h})"))
        };
        if image.is_none() {
            self.rebuild_text();
        } else if let Some(d) = &mut self.doc {
            d.text.clear();
            d.lines.clear();
        }
        if let Some(t) = title {
            host.set_title(&t);
        }
        host.load_state(if error.is_some() { LoadState::Failed } else { LoadState::Complete }, 1.0);
        host.invalidate(None);
    }

    fn resize(&mut self, host: &mut dyn EngineHost, width: u32, height: u32, scale: f32) {
        self.width = width;
        self.height = height;
        self.scale = scale;
        self.rewrap();
        self.scroll_y = self.scroll_y.min(self.max_scroll());
        self.pending_scroll = 0;
        host.invalidate(None);
    }

    fn set_zoom(&mut self, host: &mut dyn EngineHost, zoom: f32) {
        self.zoom = zoom;
        self.rewrap();
        self.scroll_y = self.scroll_y.min(self.max_scroll());
        self.pending_scroll = 0;
        host.invalidate(None);
    }

    fn set_color_scheme(&mut self, host: &mut dyn EngineHost, scheme: ColorScheme) {
        self.dark = scheme == ColorScheme::Dark;
        host.invalidate(None);
    }

    fn set_visible(&mut self, host: &mut dyn EngineHost, visible: bool) {
        if visible {
            self.pending_scroll = 0;
            host.invalidate(None);
        }
    }

    fn input(&mut self, host: &mut dyn EngineHost, event: &InputEvent) {
        match event {
            InputEvent::Wheel { dy, precise, .. } => {
                let step = if *precise { self.line_h() * 3.0 * dy } else { self.line_h() * 3.0 * dy.round() };
                self.scroll_to(host, self.scroll_y - step);
            }
            InputEvent::Key { key, pressed: true, mods, .. } => {
                let y = self.scroll_y;
                match *key {
                    vk::DOWN => self.scroll_to(host, y + self.line_h() * 2.0),
                    vk::UP => self.scroll_to(host, y - self.line_h() * 2.0),
                    vk::PAGE_DOWN => self.scroll_to(host, y + self.page_step()),
                    vk::SPACE if !mods.shift => self.scroll_to(host, y + self.page_step()),
                    vk::PAGE_UP => self.scroll_to(host, y - self.page_step()),
                    vk::SPACE => self.scroll_to(host, y - self.page_step()),
                    vk::HOME => self.scroll_to(host, 0.0),
                    vk::END => self.scroll_to(host, f32::MAX),
                    _ => {}
                }
            }
            InputEvent::MouseDown { button: MouseButton::Right, x, y, .. } => {
                let selection = if self.select_all { self.doc.as_ref().map(|d| d.text.clone()).unwrap_or_default() } else { String::new() };
                let mut flags = edit_flags::CAN_SELECT_ALL;
                if !selection.is_empty() {
                    flags |= edit_flags::CAN_COPY;
                }
                let image = self.doc.as_ref().is_some_and(|d| d.image.is_some());
                host.context_menu(ContextMenuInfo {
                    x: *x,
                    y: *y,
                    link_url: None,
                    link_text: String::new(),
                    src_url: if image { self.doc.as_ref().map(|d| d.url.clone()) } else { None },
                    media: if image { MediaKind::Image } else { MediaKind::None },
                    selection,
                    editable: false,
                    edit_flags: flags,
                });
            }
            InputEvent::MouseDown { button: MouseButton::Left, .. } if self.select_all => {
                self.select_all = false;
                host.invalidate(None);
            }
            _ => {}
        }
    }

    fn find(&mut self, host: &mut dyn EngineHost, find_id: u32, text: &str, forward: bool, match_case: bool, find_next: bool) {
        if !find_next || self.matches.is_empty() {
            self.find_all(text, match_case);
            self.active = if self.matches.is_empty() { None } else { Some(0) };
        } else if let Some(a) = self.active {
            let n = self.matches.len();
            self.active = Some(if forward { (a + 1) % n } else { (a + n - 1) % n });
        }
        self.reveal_active(host);
        host.find_result(find_id, self.matches.len() as u32, self.active.map_or(0, |a| a as u32 + 1), true);
        host.invalidate(None);
    }

    fn stop_find(&mut self, host: &mut dyn EngineHost, _action: StopFindAction) {
        self.matches.clear();
        self.active = None;
        host.invalidate(None);
    }

    fn edit(&mut self, host: &mut dyn EngineHost, command: EditCommand, command_id: u32, _text: Option<&str>) {
        match command {
            EditCommand::SelectAll => {
                self.select_all = true;
                host.invalidate(None);
            }
            EditCommand::Unselect => {
                self.select_all = false;
                host.invalidate(None);
            }
            EditCommand::Copy | EditCommand::Cut if self.select_all => {
                if let Some(d) = &self.doc {
                    host.clipboard_write(command_id, &d.text);
                }
            }
            _ => {}
        }
    }

    fn paint(&mut self, _host: &mut dyn EngineHost, _damage: &[Rect]) -> PaintOutput {
        let (bg, fg, dim, banner, banner_fg, sel, hit, hit_active) = if self.dark {
            (
                Color::rgb(0x20, 0x21, 0x24),
                Color::rgb(0xE8, 0xEA, 0xED),
                Color::rgb(0x9A, 0xA0, 0xA6),
                Color::rgb(0x41, 0x3A, 0x1E),
                Color::rgb(0xFD, 0xE2, 0x93),
                Color::rgba(0x8A, 0xB4, 0xF8, 0x60),
                Color::rgba(0xFD, 0xD6, 0x63, 0x90),
                Color::rgb(0xF2, 0x99, 0x00),
            )
        } else {
            (
                Color::WHITE,
                Color::rgb(0x20, 0x21, 0x24),
                Color::rgb(0x5F, 0x63, 0x68),
                Color::rgb(0xFE, 0xF7, 0xE0),
                Color::rgb(0x5C, 0x46, 0x00),
                Color::rgba(0x1A, 0x73, 0xE8, 0x40),
                Color::rgba(0xFF, 0xEB, 0x3B, 0xC0),
                Color::rgb(0xFF, 0x96, 0x32),
            )
        };
        let mut b = Builder::new().with_background(bg);
        let scroll = (self.pending_scroll != 0 && self.pending_scroll.unsigned_abs() < self.height)
            .then(|| (0, -self.pending_scroll, Rect::new(0, 0, self.width as i32, self.height as i32)));
        self.pending_scroll = 0;
        let px = self.px();
        let m = self.margin();
        let w = self.width as f32;
        b.push_transform(rsm_gfx::Transform::translate(0.0, -self.scroll_y));
        // Aviso provisional y datos de la respuesta.
        b.rect(GRect::new(0.0, 0.0, w, (28.0 * px).round()), banner);
        let st = ui(12.0 * px);
        self.text(&mut b, s::PROV_BANNER, &st, m, (19.0 * px).round(), banner_fg);
        if let Some(d) = &self.doc {
            let size = if d.finished { s::bytes(d.received) } else { format!("{} \u{2026}", s::bytes(d.received)) };
            let status = format!("{} {}", d.status, d.status_text);
            let mut info = format!("{} {} \u{00B7} {} {} \u{00B7} {}", s::PROV_TYPE, if d.content_type.is_empty() { "?" } else { &d.content_type }, s::PROV_STATUS, status.trim(), size);
            if d.error.is_some() {
                info.push_str(" \u{00B7} ");
                info.push_str(s::PROV_INCOMPLETE);
            }
            self.text(&mut b, &info, &ui(12.0 * px), m, (50.0 * px).round(), dim);
        }
        let mut y = self.header_h();
        if let Some(img) = self.doc.as_ref().and_then(|d| d.image.clone()) {
            let avail = (w - 2.0 * m).max(1.0);
            let iw = (img.width as f32 * px).min(avail);
            let ih = img.height as f32 * iw / img.width.max(1) as f32;
            b.draw_image(&img, GRect::new(m, y, iw, ih), ImageQuality::High);
            y += ih + m;
        }
        if let Some(d) = &self.doc {
            let lh = self.line_h();
            let cw = self.char_w();
            let style = mono(13.0 * px);
            let first = (((self.scroll_y - y) / lh).floor().max(0.0)) as usize;
            let count = (self.height as f32 / lh).ceil() as usize + 2;
            for (i, &(ls, le)) in d.lines.iter().enumerate().skip(first).take(count) {
                let ly = y + i as f32 * lh;
                let (ls, le) = (ls as usize, le as usize);
                let line = &d.text[ls..le];
                if self.select_all && !line.is_empty() {
                    b.rect(GRect::new(m, ly, line.chars().count() as f32 * cw, lh), sel);
                }
                for (k, &(ms, me)) in self.matches.iter().enumerate() {
                    if me <= ls || ms >= le.max(ls + 1) {
                        continue;
                    }
                    let a = d.text[ls..ms.max(ls)].chars().count() as f32;
                    let z = d.text[ls..me.min(le)].chars().count() as f32;
                    b.rect(GRect::new(m + a * cw, ly, ((z - a) * cw).max(cw * 0.5), lh), if Some(k) == self.active { hit_active } else { hit });
                }
                if !line.trim().is_empty() {
                    self.text(&mut b, line, &style, m, ly + (lh * 0.75).round(), fg);
                }
            }
        }
        b.pop_transform();
        PaintOutput { list: Arc::new(b.finish()), scroll }
    }

    fn memory_bytes(&self) -> usize {
        self.doc.as_ref().map_or(0, |d| d.bytes.capacity() + d.text.capacity() + d.lines.capacity() * 8 + d.image.as_ref().map_or(0, |i| i.bytes()))
            + self.shaper.cache_bytes()
    }
}

impl Provisional {
    fn text(&self, b: &mut Builder, text: &str, style: &TextStyle, x: f32, baseline: f32, color: Color) {
        let (_, runs) = self.shaper.shape_paragraph(text, style, Some(0));
        let mut px = x;
        for r in &runs {
            b.shaped_run(r, Point::new(px, baseline), color);
            px += r.width;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::naive_title;

    #[test]
    fn title_extraction() {
        assert_eq!(naive_title("<html><head><TITLE>Hola &amp;\n mundo</title>").as_deref(), Some("Hola & mundo"));
        assert_eq!(naive_title("<title></title>"), None);
        assert_eq!(naive_title("sin titulo"), None);
    }
}
