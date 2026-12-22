//! Pintar paginas a pixeles en las pruebas, y fuentes del sistema para sustituir.

use rsm_pdf::{Document, FontSource, Limits, Rendered};
use std::sync::OnceLock;

/// Pixeles BGRA premultiplicados de una pagina.
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
    pub rendered: Rendered,
}

impl Pixels {
    /// Color (r, g, b) del pixel; la pagina es opaca.
    pub fn rgb(&self, x: u32, y: u32) -> (u8, u8, u8) {
        assert!(x < self.w && y < self.h, "pixel ({x}, {y}) fuera de {}x{}", self.w, self.h);
        let i = (y as usize * self.w as usize + x as usize) * 4;
        (self.data[i + 2], self.data[i + 1], self.data[i])
    }

    /// Pixeles que no son blancos en el rectangulo dado.
    pub fn ink(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        let mut n = 0;
        for y in y0..y1.min(self.h) {
            for x in x0..x1.min(self.w) {
                let (r, g, b) = self.rgb(x, y);
                if (r as u32 + g as u32 + b as u32) < 600 {
                    n += 1;
                }
            }
        }
        n
    }
}

/// Rasteriza una display list.
pub fn raster(rendered: Rendered) -> Pixels {
    let (w, h) = (rendered.width, rendered.height);
    let r = rsm_gfx::Renderer::new(rsm_gfx::RenderOptions { threads: 1, ..Default::default() }, 1 << 20, 1 << 20);
    let mut data = vec![0u8; w as usize * h as usize * 4];
    r.render(&rendered.list, &mut data, w, h, w as usize * 4, &[rsm_gfx::IRect::new(0, 0, w as i32, h as i32)]);
    Pixels { w, h, data, rendered }
}

/// Fuentes del sistema (las de Windows en esta plataforma).
pub struct SystemFonts(rsm_text::FontDb);

impl FontSource for SystemFonts {
    fn font(&self, family: &str, bold: bool, italic: bool) -> Option<rsm_text::Font> {
        let style = if italic { rsm_text::FontStyle::Italic } else { rsm_text::FontStyle::Normal };
        let q = rsm_text::FontQuery { weight: if bold { 700.0 } else { 400.0 }, style, ..Default::default() };
        let face = self.0.match_family(family, &q)?;
        self.0.load(face)
    }
}

pub fn system_fonts() -> &'static SystemFonts {
    static DB: OnceLock<SystemFonts> = OnceLock::new();
    DB.get_or_init(|| SystemFonts(rsm_text::FontDb::system(64 << 20)))
}

/// Abre `data` y pinta la pagina `index` a `scale` pixeles por punto.
pub fn render_page(data: Vec<u8>, index: usize, scale: f64) -> Pixels {
    let doc = Document::open(data, Limits::default()).expect("abre");
    let pages = doc.pages().expect("paginas");
    raster(doc.render(&pages[index], scale, system_fonts()))
}
