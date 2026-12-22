//! Primitivas de dibujo de la interfaz sobre `rsm-gfx`: texto, iconos y zonas de impacto.

pub mod edit;
pub mod icons;
pub(crate) mod origin;
pub mod theme;
pub(crate) mod url_view;

use rsm_gfx::{Builder, Color, FillRule, Path, Point, Radii, Rect, Stroke};
use rsm_text::{FamilyName, FontDb, FontQuery, ShapedRun, TextShaper, TextStyle};
use std::sync::Arc;

pub use icons::Icon;

/// Texto de la interfaz (Segoe UI) con cache de shaping.
pub struct Fonts {
    pub shaper: TextShaper,
}

impl Fonts {
    pub fn new(db: Arc<FontDb>) -> Fonts {
        Fonts { shaper: TextShaper::new(db, 2 << 20) }
    }

    pub fn style(size: f32, bold: bool) -> TextStyle {
        TextStyle {
            families: vec![FamilyName::parse("Segoe UI"), FamilyName::parse("sans-serif")],
            size,
            query: FontQuery { weight: if bold { 600.0 } else { 400.0 }, ..FontQuery::default() },
            ..TextStyle::default()
        }
    }

    pub fn measure(&self, s: &str, size: f32, bold: bool) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        self.shaper.measure(s, &Self::style(size, bold))
    }

    pub fn runs(&self, s: &str, size: f32, bold: bool) -> Vec<ShapedRun> {
        if s.is_empty() {
            return Vec::new();
        }
        self.shaper.shape_paragraph(s, &Self::style(size, bold), Some(0)).1
    }

    /// (ascenso, descenso) en pixeles.
    pub fn metrics(&self, size: f32) -> (f32, f32) {
        let m = self.shaper.metrics(&Self::style(size, false));
        (m.ascent.abs(), m.descent.abs())
    }

    /// Posicion x de cada limite de caracter (byte, x), en orden.
    pub fn carets(&self, s: &str, size: f32) -> Vec<(usize, f32)> {
        let mut out: Vec<(usize, f32)> = Vec::with_capacity(s.len() + 1);
        let runs = self.runs(s, size, false);
        let mut x = 0.0;
        let mut starts: Vec<(usize, f32)> = Vec::new();
        for r in &runs {
            for g in &r.glyphs {
                starts.push((g.cluster as usize, x));
                x += g.x_advance;
            }
        }
        starts.sort_by_key(|a| a.0);
        let mut si = 0;
        for (i, _) in s.char_indices() {
            while si + 1 < starts.len() && starts[si + 1].0 <= i {
                si += 1;
            }
            let px = starts.get(si).filter(|st| st.0 == i).map(|st| st.1);
            let px = px.unwrap_or_else(|| out.last().map_or(0.0, |l| l.1));
            out.push((i, px));
        }
        out.push((s.len(), x));
        // Monotono (por si el shaping reordena).
        for k in 1..out.len() {
            if out[k].1 < out[k - 1].1 {
                out[k].1 = out[k - 1].1;
            }
        }
        out
    }

    /// Texto recortado con puntos suspensivos para caber en `w`.
    pub fn ellipsize(&self, s: &str, size: f32, bold: bool, w: f32) -> String {
        if self.measure(s, size, bold) <= w {
            return s.to_string();
        }
        let idx: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
        let (mut lo, mut hi) = (0usize, idx.len());
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let cand = format!("{}\u{2026}", &s[..idx[mid.min(idx.len() - 1)].min(s.len())]);
            if self.measure(&cand, size, bold) <= w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        if lo == 0 {
            return String::new();
        }
        format!("{}\u{2026}", s[..idx[lo.min(idx.len() - 1)]].trim_end())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Constructor de la display list con zonas de impacto.
pub struct Painter<'a, H: Copy> {
    pub b: Builder,
    pub fonts: &'a Fonts,
    pub hits: Vec<(Rect, H)>,
}

pub fn rr(r: f32) -> Radii {
    Radii::uniform(r)
}

impl<'a, H: Copy> Painter<'a, H> {
    pub fn new(fonts: &'a Fonts, background: Color) -> Painter<'a, H> {
        Painter { b: Builder::new().with_background(background), fonts, hits: Vec::new() }
    }

    pub fn hit(&mut self, r: Rect, h: H) {
        self.hits.push((r, h));
    }

    pub fn rect(&mut self, r: Rect, c: Color) {
        if c.a > 0 && r.w > 0.0 && r.h > 0.0 {
            self.b.rect(r, c);
        }
    }

    pub fn rrect(&mut self, r: Rect, radius: f32, c: Color) {
        if c.a > 0 && r.w > 0.0 && r.h > 0.0 {
            self.b.rounded_rect(r, rr(radius), c);
        }
    }

    pub fn stroke_rrect(&mut self, r: Rect, radius: f32, width: f32, c: Color) {
        let r = r.inflate(-width / 2.0, -width / 2.0);
        self.b.stroke_path(Path::rounded_rect(r, rr(radius)), Stroke { width, ..Stroke::default() }, c);
    }

    pub fn circle(&mut self, cx: f32, cy: f32, radius: f32, c: Color) {
        self.b.fill_path(Path::ellipse(Point::new(cx, cy), radius, radius), FillRule::NonZero, c);
    }

    pub fn shadow(&mut self, r: Rect, radius: f32, blur: f32, c: Color) {
        self.b.box_shadow(r, rr(radius), Point::new(0.0, blur / 4.0), blur, 0.0, c, false);
    }

    pub fn icon(&mut self, i: Icon, r: Rect, c: Color) {
        icons::draw(&mut self.b, i, r, c);
    }

    /// Texto con la linea base en `baseline`. Devuelve la anchura.
    pub fn text(&mut self, s: &str, x: f32, baseline: f32, size: f32, c: Color, bold: bool) -> f32 {
        let mut px = x;
        for r in self.fonts.runs(s, size, bold) {
            self.b.shaped_run(&r, Point::new(px, baseline), c);
            px += r.width;
        }
        px - x
    }

    /// Linea base para centrar verticalmente texto de `size` en `r`.
    pub fn baseline(&self, r: Rect, size: f32) -> f32 {
        let (a, d) = self.fonts.metrics(size);
        (r.y + (r.h - (a + d)) / 2.0 + a).round()
    }

    /// Texto centrado en vertical dentro de `r`, recortado con puntos suspensivos.
    pub fn text_in(&mut self, s: &str, r: Rect, size: f32, c: Color, bold: bool, align: Align) -> f32 {
        let t = self.fonts.ellipsize(s, size, bold, r.w);
        let w = self.fonts.measure(&t, size, bold);
        let x = match align {
            Align::Left => r.x,
            Align::Center => r.x + (r.w - w) / 2.0,
            Align::Right => r.right() - w,
        };
        let base = self.baseline(r, size);
        self.text(&t, x, base, size, c, bold)
    }

    /// Parrafo con ajuste por palabras. Devuelve la altura usada.
    #[allow(clippy::too_many_arguments)]
    pub fn paragraph(&mut self, s: &str, x: f32, y: f32, w: f32, size: f32, c: Color, line_h: f32) -> f32 {
        let lines = wrap(self.fonts, s, size, w);
        let (a, _) = self.fonts.metrics(size);
        for (i, l) in lines.iter().enumerate() {
            self.text(l, x, (y + i as f32 * line_h + a).round(), size, c, false);
        }
        lines.len() as f32 * line_h
    }
}

/// Lineas de un parrafo ajustado por palabras a `w`.
pub fn wrap(fonts: &Fonts, s: &str, size: f32, w: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for para in s.split('\n') {
        let mut cur = String::new();
        for word in para.split(' ') {
            let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if !cur.is_empty() && fonts.measure(&cand, size, false) > w {
                lines.push(std::mem::take(&mut cur));
                cur = word.to_string();
            } else {
                cur = cand;
            }
            if lines.len() > 200 {
                return lines;
            }
        }
        lines.push(cur);
    }
    lines
}

/// Interseccion de un punto con un rectangulo.
pub fn contains(r: &Rect, x: f32, y: f32) -> bool {
    x >= r.x && y >= r.y && x < r.right() && y < r.bottom()
}
