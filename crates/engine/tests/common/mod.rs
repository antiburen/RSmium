//! Anfitrion de mentira: guarda lo que pide la pagina y sirve los recursos de un mapa.
#![allow(dead_code)]

use rsm_dom::NodeId;
use rsm_engine::Page;
use rsm_engine::host::*;
use rsm_gfx::{Color, DisplayList, IRect, Item, Paint};
use rsm_text::FontDb;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub fn fonts() -> Arc<FontDb> {
    static DB: OnceLock<Arc<FontDb>> = OnceLock::new();
    DB.get_or_init(|| Arc::new(FontDb::system(128 << 20))).clone()
}

#[derive(Default)]
pub struct Fake {
    pub next: RequestId,
    pub requests: Vec<(RequestId, FetchRequest)>,
    pub cancelled: Vec<RequestId>,
    pub titles: Vec<String>,
    pub favicons: Vec<(u32, u32)>,
    pub cursors: Vec<Cursor>,
    pub links: Vec<Option<String>>,
    pub navigations: Vec<NavigationRequest>,
    pub menus: Vec<ContextMenu>,
    pub states: Vec<LoadState>,
    pub finds: Vec<(u32, u32, u32)>,
    pub warnings: Vec<String>,
    pub clipboard: Vec<String>,
    pub same_document: Vec<String>,
    pub text_input: Vec<bool>,
    pub damage: Vec<Option<IRect>>,
    pub frames: u32,
    /// Recursos por URL: (tipo, bytes).
    pub resources: HashMap<String, (String, Vec<u8>)>,
    served: usize,
}

impl Host for Fake {
    fn fetch(&mut self, req: FetchRequest) -> RequestId {
        self.next += 1;
        self.requests.push((self.next, req));
        self.next
    }
    fn cancel_fetch(&mut self, id: RequestId) {
        self.cancelled.push(id);
    }
    fn set_title(&mut self, title: &str) {
        self.titles.push(title.into());
    }
    fn set_favicon(&mut self, width: u32, height: u32, rgba: Vec<u8>) {
        assert_eq!(rgba.len(), (width * height * 4) as usize);
        self.favicons.push((width, height));
    }
    fn set_cursor(&mut self, cursor: Cursor) {
        self.cursors.push(cursor);
    }
    fn set_hover_link(&mut self, url: Option<&str>) {
        self.links.push(url.map(str::to_string));
    }
    fn navigate(&mut self, req: NavigationRequest) {
        self.navigations.push(req);
    }
    fn context_menu(&mut self, menu: ContextMenu) {
        self.menus.push(menu);
    }
    fn load_state(&mut self, state: LoadState, progress: f32) {
        assert!((0.0..=1.0).contains(&progress));
        self.states.push(state);
    }
    fn find_result(&mut self, find_id: u32, matches: u32, active: u32) {
        self.finds.push((find_id, matches, active));
    }
    fn warn(&mut self, message: &str, _source: &str) {
        self.warnings.push(message.into());
    }
    fn clipboard_write(&mut self, _command_id: u32, text: &str) {
        self.clipboard.push(text.into());
    }
    fn same_document_navigation(&mut self, url: &str, _replace: bool) {
        self.same_document.push(url.into());
    }
    fn text_input_state(&mut self, editable: bool, _caret: IRect) {
        self.text_input.push(editable);
    }
    fn invalidate(&mut self, rect: Option<IRect>) {
        self.damage.push(rect);
    }
    fn request_frame(&mut self) {
        self.frames += 1;
    }
    fn digest(&mut self, _alg: HashAlg, data: &[u8]) -> Option<Vec<u8>> {
        // Resumen de mentira: basta para comprobar que se compara.
        Some(vec![data.len() as u8; 4])
    }
}

pub const W: u32 = 800;
pub const H: u32 = 600;

pub struct Test {
    pub page: Page,
    pub host: Fake,
    pub now: Instant,
}

pub fn head(url: &str, content_type: &str) -> ResponseHead {
    ResponseHead { url: url.into(), status: 200, content_type: content_type.into(), headers: Vec::new(), opaque: false }
}

impl Test {
    pub fn new() -> Test {
        Self::sized(W, H, 1.0)
    }

    pub fn sized(width: u32, height: u32, scale: f32) -> Test {
        let o = PageOptions { fonts: fonts(), width, height, scale, zoom: 1.0, visible: true, dark: false, reduced_motion: false, waker: Arc::new(|| {}) };
        Test { page: Page::new(o), host: Fake::default(), now: Instant::now() }
    }

    pub fn resource(&mut self, url: &str, content_type: &str, body: impl AsRef<[u8]>) -> &mut Self {
        self.host.resources.insert(url.into(), (content_type.into(), body.as_ref().to_vec()));
        self
    }

    /// Carga un documento HTML completo y sirve todo lo que pida.
    pub fn load(&mut self, html: &str) -> &mut Self {
        self.load_as("https://example.test/dir/page.html", "text/html; charset=utf-8", html.as_bytes())
    }

    pub fn load_as(&mut self, url: &str, content_type: &str, body: &[u8]) -> &mut Self {
        self.page.load_document(&mut self.host, &head(url, content_type), None);
        self.page.document_data(&mut self.host, body);
        self.page.document_end(&mut self.host, false);
        self.settle()
    }

    /// Responde a las peticiones pendientes. Devuelve cuantas atendio.
    pub fn serve(&mut self) -> usize {
        let mut n = 0;
        while self.host.served < self.host.requests.len() {
            let (id, req) = self.host.requests[self.host.served].clone();
            self.host.served += 1;
            n += 1;
            if self.host.cancelled.contains(&id) {
                continue;
            }
            match self.host.resources.get(&req.url).cloned() {
                Some((ct, body)) => {
                    self.page.fetch_response(&mut self.host, id, &head(&req.url, &ct));
                    for c in body.chunks(1000) {
                        self.page.fetch_data(&mut self.host, id, c);
                    }
                    self.page.fetch_end(&mut self.host, id, true);
                }
                None => self.page.fetch_end(&mut self.host, id, false),
            }
        }
        n
    }

    /// Sirve recursos y deja pasar el tiempo hasta que no quede trabajo en otros hilos.
    pub fn settle(&mut self) -> &mut Self {
        for _ in 0..200 {
            let served = self.serve();
            self.tick(0);
            self.paint();
            let done = self.host.states.last() == Some(&LoadState::Complete) || self.host.states.last() == Some(&LoadState::Failed);
            if served == 0 && done && self.host.served == self.host.requests.len() && self.page.idle() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.tick(0);
        self
    }

    /// Avanza el reloj de la pagina.
    pub fn tick(&mut self, ms: u64) -> &mut Self {
        self.now += Duration::from_millis(ms);
        self.page.tick(&mut self.host, self.now);
        self
    }

    pub fn paint(&mut self) -> Arc<DisplayList> {
        self.host.damage.clear();
        self.page.paint(&mut self.host).list
    }

    pub fn id(&self, id: &str) -> NodeId {
        self.page.document().and_then(|d| d.element_by_id(id)).unwrap_or_else(|| panic!("no hay #{id}"))
    }

    pub fn rect(&mut self, id: &str) -> [f32; 4] {
        let n = self.id(id);
        self.page.node_rect(n).unwrap_or_else(|| panic!("#{id} no tiene caja"))
    }

    pub fn style(&mut self, id: &str, property: &str) -> String {
        let n = self.id(id);
        self.page.computed(n, property).unwrap_or_default()
    }

    pub fn input(&mut self, e: InputEvent) -> &mut Self {
        self.page.input(&mut self.host, &e);
        self
    }

    pub fn move_to(&mut self, x: i32, y: i32) -> &mut Self {
        self.input(InputEvent::MouseMove { x, y, left: false, mods: Modifiers::default() })
    }

    pub fn click_with(&mut self, x: i32, y: i32, button: MouseButton, mods: Modifiers) -> &mut Self {
        self.move_to(x, y);
        self.input(InputEvent::MouseDown { button, x, y, clicks: 1, mods });
        self.input(InputEvent::MouseUp { button, x, y, mods })
    }

    pub fn click(&mut self, x: i32, y: i32) -> &mut Self {
        self.click_with(x, y, MouseButton::Left, Modifiers::default())
    }

    /// Clic en el centro de un elemento.
    pub fn click_on(&mut self, id: &str) -> &mut Self {
        let r = self.rect(id);
        self.click((r[0] + r[2] / 2.0) as i32, (r[1] + r[3] / 2.0) as i32)
    }

    pub fn key(&mut self, key: Key) -> &mut Self {
        self.key_with(key, Modifiers::default())
    }

    pub fn key_with(&mut self, key: Key, mods: Modifiers) -> &mut Self {
        self.input(InputEvent::KeyDown { key, mods });
        self.input(InputEvent::KeyUp { key, mods })
    }

    pub fn text(&mut self, t: &str) -> &mut Self {
        self.input(InputEvent::Text(t.into()))
    }

    pub fn value(&self, id: &str) -> String {
        self.page.control_value(self.id(id)).unwrap_or_default()
    }

    pub fn urls(&self) -> Vec<&str> {
        self.host.requests.iter().map(|r| r.1.url.as_str()).collect()
    }
}

/// Hay algun relleno solido de ese color.
pub fn has_fill(list: &DisplayList, c: Color) -> bool {
    list.items.iter().any(|i| matches!(i, Item::Rect { paint: Paint::Solid(p), .. } | Item::RoundedRect { paint: Paint::Solid(p), .. } if *p == c))
}

/// Rectangulos rellenos con un color.
pub fn fills(list: &DisplayList, c: Color) -> Vec<rsm_gfx::Rect> {
    list.items
        .iter()
        .filter_map(|i| match i {
            Item::Rect { rect, paint: Paint::Solid(p) } | Item::RoundedRect { rect, paint: Paint::Solid(p), .. } if *p == c => Some(*rect),
            _ => None,
        })
        .collect()
}

pub fn glyph_runs(list: &DisplayList) -> usize {
    list.items.iter().filter(|i| matches!(i, Item::Glyphs { .. })).count()
}

pub fn images(list: &DisplayList) -> usize {
    list.items.iter().filter(|i| matches!(i, Item::Image { .. })).count()
}

/// Rasteriza una lista para comprobar pixeles (BGRA).
pub fn raster(list: &DisplayList, w: u32, h: u32) -> Vec<u8> {
    let r = rsm_gfx::Renderer::new(rsm_gfx::RenderOptions { threads: 1, ..Default::default() }, 4 << 20, 1 << 20);
    let mut px = vec![0u8; (w * h * 4) as usize];
    r.render(list, &mut px, w, h, w as usize * 4, &[]);
    px
}

pub fn pixel(px: &[u8], w: u32, x: u32, y: u32) -> (u8, u8, u8) {
    let at = ((y * w + x) * 4) as usize;
    (px[at + 2], px[at + 1], px[at])
}

/// PNG de un solo color, para las pruebas de imagenes.
pub fn png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    let px: Vec<u8> = std::iter::repeat_n(rgba, (w * h) as usize).flatten().collect();
    rsm_image::encode_png(w, h, &px, rsm_image::PixelFormat::Straight).unwrap()
}
