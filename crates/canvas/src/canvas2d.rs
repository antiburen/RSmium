//! Lienzo del contexto 2D de `canvas` sobre el rasterizador de `rsm-gfx`.
//!
//! Cada orden se rasteriza con `rsm-gfx` en una capa del tamano de su caja (la parte que cae en
//! el lienzo) y se compone sobre los pixeles del lienzo con la operacion de composicion, el
//! alfa global, el recorte, la sombra y los filtros. Los pixeles viven en una `Image` de
//! `rsm-gfx`: la instantanea que se pinta en la pagina la comparte sin copiarla, y solo si se
//! vuelve a dibujar mientras la pagina aun la usa se copia una vez.
//!
//! Sin `unsafe`; los buffers temporales se acotan al lienzo.

use rsm_gfx::blend::{apply_color_filter, blend_px, blur};
use rsm_gfx::path::stroke_polygons;
use rsm_gfx::{
    BlendMode, Builder, Color, FillRule, Filter, Gradient, Image, ImageQuality, LineCap, LineJoin, Paint, Path, Point, Rect, Renderer, Stroke, Transform,
};
use rsm_text::font::OutlineSink;
use rsm_text::{FamilyName, FontDb, FontQuery, FontStyle, TextShaper, TextStyle};
use rsm_webapi_host::canvas_api as w;
use std::sync::Arc;

/// Desenfoque maximo (desviacion tipica) de sombras y filtros.
const MAX_SIGMA: f32 = 100.0;
/// Baldosas maximas para pintar un patron.
const MAX_TILES: usize = 16_384;

/// Lo que comparten los lienzos de una pagina (o de un worker).
#[doc(hidden)] // interno de rsm-engine
pub struct CanvasKit {
    renderer: Renderer,
    shaper: TextShaper,
}

impl CanvasKit {
    pub fn new(fonts: Arc<FontDb>) -> Arc<CanvasKit> {
        let renderer = Renderer::new(rsm_gfx::RenderOptions::default(), 2 << 20, 1 << 20);
        Arc::new(CanvasKit { renderer, shaper: TextShaper::new(fonts, 1 << 20) })
    }
}

/// Lienzo de pixeles BGRA premultiplicados.
#[doc(hidden)] // interno de rsm-engine
pub struct GfxCanvas {
    kit: Arc<CanvasKit>,
    image: Option<Arc<Image>>,
    width: u32,
    height: u32,
}

impl GfxCanvas {
    pub fn new(kit: Arc<CanvasKit>) -> GfxCanvas {
        GfxCanvas { kit, image: None, width: 0, height: 0 }
    }

    /// Pixeles para escribir: se copian solo si la pagina aun usa la instantanea anterior.
    fn pixels(&mut self) -> Option<&mut [u8]> {
        let img = self.image.as_mut()?;
        let unique = Arc::get_mut(img).is_some_and(|i| Arc::get_mut(&mut i.data).is_some());
        if !unique {
            let copy = Image::new(img.width, img.height, img.data.to_vec())?;
            *img = copy;
        }
        Image::recycle(img)
    }
}

fn color(c: [u8; 4]) -> Color {
    Color::rgba(c[0], c[1], c[2], c[3])
}

fn matrix(m: &w::Matrix) -> Transform {
    Transform::new(m[0] as f32, m[1] as f32, m[2] as f32, m[3] as f32, m[4] as f32, m[5] as f32)
}

fn gfx_path(p: &w::CanvasPath) -> Path {
    let mut out = Path::new();
    let mut i = 0;
    for v in &p.verbs {
        let pt = |k: usize| p.points.get(i + k).copied().unwrap_or([0.0, 0.0]);
        match v {
            w::PathVerb::Move => {
                out.move_to(pt(0)[0], pt(0)[1]);
                i += 1;
            }
            w::PathVerb::Line => {
                out.line_to(pt(0)[0], pt(0)[1]);
                i += 1;
            }
            w::PathVerb::Quad => {
                out.quad_to(pt(0)[0], pt(0)[1], pt(1)[0], pt(1)[1]);
                i += 2;
            }
            w::PathVerb::Cubic => {
                out.cubic_to(pt(0)[0], pt(0)[1], pt(1)[0], pt(1)[1], pt(2)[0], pt(2)[1]);
                i += 3;
            }
            w::PathVerb::Close => {
                out.close();
            }
        }
    }
    out
}

/// Trazado en pixeles del lienzo llevado al espacio de usuario de `m`.
fn to_user(p: &w::CanvasPath, m: &w::Matrix) -> Option<w::CanvasPath> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    let (e, f) = (-(a * m[4] + c * m[5]), -(b * m[4] + d * m[5]));
    let points = p.points.iter().map(|q| {
        let (x, y) = (q[0] as f64, q[1] as f64);
        [(a * x + c * y + e) as f32, (b * x + d * y + f) as f32]
    });
    Some(w::CanvasPath { verbs: p.verbs.clone(), points: points.collect() })
}

fn gfx_stroke(s: &w::StrokeStyle) -> Stroke {
    Stroke {
        width: s.width,
        cap: [LineCap::Butt, LineCap::Round, LineCap::Square][s.cap.min(2) as usize],
        join: [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][s.join.min(2) as usize],
        miter_limit: s.miter_limit,
        dashes: s.dashes.clone(),
        dash_offset: s.dash_offset,
    }
}

fn gradient(g: &w::GradientSpec) -> Option<Paint> {
    if g.stops.is_empty() {
        return None;
    }
    let stops: Vec<(f32, Color)> = g.stops.iter().map(|s| (s.0, color(s.1))).collect();
    let kind = match g.shape {
        w::GradientShape::Linear { x0, y0, x1, y1 } => {
            if x0 == x1 && y0 == y1 {
                return None;
            }
            rsm_gfx::list::GradientKind::Linear { start: Point::new(x0, y0), end: Point::new(x1, y1) }
        }
        w::GradientShape::Radial { x0, y0, r0, x1, y1, r1 } => {
            if x0 == x1 && y0 == y1 && r0 == r1 {
                return None;
            }
            rsm_gfx::list::GradientKind::Radial { c0: Point::new(x0, y0), r0, c1: Point::new(x1, y1), r1 }
        }
        w::GradientShape::Conic { angle, x, y } => {
            let a = angle.to_degrees() + 90.0;
            rsm_gfx::list::GradientKind::Conic { center: Point::new(x, y), start_angle: a, end_angle: a + 360.0 }
        }
    };
    let spread = if matches!(g.shape, w::GradientShape::Conic { .. }) { rsm_gfx::list::Spread::Repeat } else { rsm_gfx::list::Spread::Pad };
    Some(Paint::Gradient(Arc::new(Gradient { kind, stops, spread, transform: Transform::IDENTITY })))
}

/// Imagen de `rsm-gfx` sobre los pixeles de un `Bitmap` (sin copia).
#[doc(hidden)] // interno de rsm-engine
pub fn image_of(b: &w::Bitmap) -> Option<Arc<Image>> {
    Image::from_shared(b.width, b.height, b.data.clone())
}

/// Caja entera (x0, y0, x1, y1) dentro del lienzo.
type Area = (i32, i32, i32, i32);

fn area_of(r: Rect, w: u32, h: u32) -> Option<Area> {
    if !r.x.is_finite() || !r.y.is_finite() || !r.w.is_finite() || !r.h.is_finite() {
        return Some((0, 0, w as i32, h as i32));
    }
    let x0 = r.x.floor().max(0.0) as i32;
    let y0 = r.y.floor().max(0.0) as i32;
    let x1 = (r.x + r.w).ceil().min(w as f32) as i32;
    let y1 = (r.y + r.h).ceil().min(h as f32) as i32;
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

fn intersect(a: Area, b: Area) -> Option<Area> {
    let r = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    (r.2 > r.0 && r.3 > r.1).then_some(r)
}

/// Sumidero de contornos de glifos a un `Path` de `rsm-gfx`, ya colocado.
struct GlyphPath<'a> {
    path: &'a mut Path,
    scale: f32,
    x: f32,
    y: f32,
}
impl OutlineSink for GlyphPath<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(self.x + x * self.scale, self.y - y * self.scale);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(self.x + x * self.scale, self.y - y * self.scale);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.path.quad_to(self.x + x1 * self.scale, self.y - y1 * self.scale, self.x + x * self.scale, self.y - y * self.scale);
    }
    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let s = self.scale;
        self.path.cubic_to(self.x + x1 * s, self.y - y1 * s, self.x + x2 * s, self.y - y2 * s, self.x + x * s, self.y - y * s);
    }
    fn close(&mut self) {
        self.path.close();
    }
}

fn text_style(f: &w::FontSpec) -> TextStyle {
    TextStyle {
        families: f.families.iter().map(|s| FamilyName::parse(s)).collect(),
        size: f.size,
        query: FontQuery { weight: f.weight, stretch: f.stretch, style: if f.italic { FontStyle::Italic } else { FontStyle::Normal } },
        features: if f.small_caps { vec![(rsm_text::Tag::new(b"smcp"), 1)] } else { Vec::new() },
        variations: Vec::new(),
        letter_spacing: f.letter_spacing,
        word_spacing: f.word_spacing,
        lang: f.lang.clone(),
    }
}

/// Texto con forma: tramos en orden visual con su desplazamiento horizontal.
struct Laid {
    runs: Vec<(rsm_text::ShapedRun, f32)>,
    width: f32,
    ascent: f32,
    descent: f32,
}

fn lay_out(shaper: &TextShaper, text: &str, font: &w::FontSpec, rtl: bool) -> Laid {
    let style = text_style(font);
    let (_, mut runs) = shaper.shape_paragraph(text, &style, Some(rtl as u8));
    // Orden visual sencillo: los tramos de nivel impar se invierten respecto a la base.
    if rtl {
        runs.reverse();
    }
    let mut x = 0.0;
    let mut out = Vec::with_capacity(runs.len());
    for r in runs {
        let wd = r.width;
        out.push((r, x));
        x += wd;
    }
    let m = shaper.metrics(&style);
    Laid { runs: out, width: x, ascent: m.ascent, descent: m.descent }
}

/// Desplazamiento vertical de la linea base alfabetica respecto a la pedida.
fn baseline_shift(b: w::TextBaseline, ascent: f32, descent: f32, size: f32) -> f32 {
    let (em_a, em_d) = em(ascent, descent, size);
    match b {
        w::TextBaseline::Top => em_a,
        w::TextBaseline::Hanging => ascent * 0.8,
        w::TextBaseline::Middle => (em_a - em_d) / 2.0,
        w::TextBaseline::Alphabetic => 0.0,
        w::TextBaseline::Ideographic => -descent,
        w::TextBaseline::Bottom => -em_d,
    }
}

fn em(ascent: f32, descent: f32, size: f32) -> (f32, f32) {
    let total = ascent + descent;
    if total <= 0.0 {
        return (size * 0.8, size * 0.2);
    }
    (size * ascent / total, size * descent / total)
}

/// Contornos del texto colocado en (0, 0) = origen de la linea base.
fn text_outline(laid: &Laid) -> Path {
    let mut path = Path::new();
    for (run, x0) in &laid.runs {
        let upem = run.font.units_per_em().max(1) as f32;
        let scale = run.size / upem;
        let mut x = *x0;
        for g in &run.glyphs {
            let mut sink = GlyphPath { path: &mut path, scale, x: x + g.x_offset, y: -g.y_offset };
            run.font.outline(g.id, &mut sink);
            x += g.x_advance;
        }
    }
    path
}

impl GfxCanvas {
    /// Lista de dibujo de una orden, en coordenadas del lienzo desplazadas a la capa.
    fn render_layer(&self, area: Area, items: impl FnOnce(&mut Builder)) -> Vec<u8> {
        let (w, h) = ((area.2 - area.0) as u32, (area.3 - area.1) as u32);
        let mut buf = vec![0u8; w as usize * h as usize * 4];
        let mut b = Builder::new();
        b.push_transform(Transform::translate(-area.0 as f32, -area.1 as f32));
        items(&mut b);
        let list = b.finish();
        self.kit.renderer.render(&list, &mut buf, w, h, w as usize * 4, &[]);
        buf
    }

    /// Cobertura (0..255) del recorte en la caja, o `None` si no hay recorte.
    fn clip_mask(&self, clip: &Option<Arc<Vec<(w::CanvasPath, bool)>>>, area: Area) -> Option<Vec<u8>> {
        let list = clip.as_ref()?;
        let n = ((area.2 - area.0) * (area.3 - area.1)) as usize;
        let mut mask = vec![255u8; n];
        for (p, eo) in list.iter() {
            let layer = self.render_layer(area, |b| {
                b.fill_path(gfx_path(p), if *eo { FillRule::EvenOdd } else { FillRule::NonZero }, Color::WHITE);
            });
            for (m, px) in mask.iter_mut().zip(layer.as_chunks::<4>().0) {
                *m = ((*m as u32 * px[3] as u32 + 127) / 255) as u8;
            }
        }
        Some(mask)
    }

    fn clip_bounds(&self, clip: &Option<Arc<Vec<(w::CanvasPath, bool)>>>) -> Option<Area> {
        let full = (0, 0, self.width as i32, self.height as i32);
        let Some(list) = clip else { return Some(full) };
        let mut a = full;
        for (p, _) in list.iter() {
            a = intersect(a, area_of(gfx_path(p).bounds().inflate(1.0, 1.0), self.width, self.height)?)?;
        }
        Some(a)
    }

    /// Dibuja `items` (en coordenadas del lienzo) con todo el estado. `bounds` es lo que
    /// pueden tocar, en pixeles del lienzo.
    fn paint(&mut self, st: &w::DrawState, bounds: Rect, items: &dyn Fn(&mut Builder)) {
        if self.image.is_none() || st.alpha <= 0.0 {
            return;
        }
        let Some(clip_area) = self.clip_bounds(&st.clip) else { return };
        let unbounded = matches!(
            st.op,
            w::CompositeOp::SourceIn | w::CompositeOp::SourceOut | w::CompositeOp::DestinationIn | w::CompositeOp::DestinationAtop | w::CompositeOp::Copy
        );
        // Lo que alcanzan el desenfoque de los filtros.
        let mut reach = 0.0f32;
        for f in &st.filters {
            match f {
                w::CanvasFilter::Blur(s) => reach += 3.0 * s.min(MAX_SIGMA),
                w::CanvasFilter::DropShadow { dx, dy, blur, .. } => reach += dx.abs().max(dy.abs()) + 3.0 * (blur / 2.0).min(MAX_SIGMA),
                _ => {}
            }
        }
        let shape = bounds.inflate(reach + 1.0, reach + 1.0);
        let area = if unbounded { Some(clip_area) } else { area_of(shape, self.width, self.height).and_then(|a| intersect(a, clip_area)) };
        // La sombra se dibuja aunque la forma caiga fuera del lienzo.
        if let Some(sh) = st.shadow {
            let sigma = (sh.blur / 2.0).min(MAX_SIGMA);
            let sb = shape.translate(sh.dx, sh.dy).inflate(3.0 * sigma + 1.0, 3.0 * sigma + 1.0);
            if let Some(sa) = area_of(sb, self.width, self.height).and_then(|a| intersect(a, clip_area)) {
                // La capa de la forma, en la caja de la sombra desplazada.
                let src = (sa.0 - sh.dx.round() as i32, sa.1 - sh.dy.round() as i32, sa.2 - sh.dx.round() as i32, sa.3 - sh.dy.round() as i32);
                let mut layer = self.render_layer(src, items);
                self.filter(&mut layer, src, &st.filters);
                let c = color(sh.color);
                for px in layer.as_chunks_mut::<4>().0 {
                    let a = px[3] as u32 * c.a as u32 / 255;
                    let m = |v: u8| (v as u32 * a / 255) as u8;
                    *px = [m(c.b), m(c.g), m(c.r), a as u8];
                }
                if sigma > 0.0 {
                    blur(&mut layer, (sa.2 - sa.0) as usize, (sa.3 - sa.1) as usize, 4, sigma);
                }
                let mask = self.clip_mask(&st.clip, sa);
                self.composite(&layer, sa, mask.as_deref(), st.alpha, st.op);
            }
        }
        let Some(area) = area else { return };
        let mut layer = self.render_layer(area, items);
        self.filter(&mut layer, area, &st.filters);
        let mask = self.clip_mask(&st.clip, area);
        self.composite(&layer, area, mask.as_deref(), st.alpha, st.op);
    }

    fn filter(&self, layer: &mut [u8], area: Area, filters: &[w::CanvasFilter]) {
        let (w, h) = ((area.2 - area.0) as usize, (area.3 - area.1) as usize);
        for f in filters {
            match *f {
                w::CanvasFilter::Blur(s) => blur(layer, w, h, 4, s.min(MAX_SIGMA)),
                w::CanvasFilter::Brightness(v) => apply_color_filter(layer, &Filter::Brightness(v)),
                w::CanvasFilter::Contrast(v) => apply_color_filter(layer, &Filter::Contrast(v)),
                w::CanvasFilter::Grayscale(v) => apply_color_filter(layer, &Filter::Grayscale(v)),
                w::CanvasFilter::HueRotate(v) => apply_color_filter(layer, &Filter::HueRotate(v)),
                w::CanvasFilter::Invert(v) => apply_color_filter(layer, &Filter::Invert(v)),
                w::CanvasFilter::Opacity(v) => apply_color_filter(layer, &Filter::Opacity(v)),
                w::CanvasFilter::Saturate(v) => apply_color_filter(layer, &Filter::Saturate(v)),
                w::CanvasFilter::Sepia(v) => apply_color_filter(layer, &Filter::Sepia(v)),
                w::CanvasFilter::DropShadow { dx, dy, blur: b, color: c } => {
                    let mut shadow = layer.to_vec();
                    let c = color(c);
                    for px in shadow.as_chunks_mut::<4>().0 {
                        let a = px[3] as u32 * c.a as u32 / 255;
                        let m = |v: u8| (v as u32 * a / 255) as u8;
                        *px = [m(c.b), m(c.g), m(c.r), a as u8];
                    }
                    if b > 0.0 {
                        blur(&mut shadow, w, h, 4, (b / 2.0).min(MAX_SIGMA));
                    }
                    let (ox, oy) = (dx.round() as i64, dy.round() as i64);
                    let src = layer.to_vec();
                    for y in 0..h as i64 {
                        for x in 0..w as i64 {
                            let (sx, sy) = (x - ox, y - oy);
                            let s = if sx >= 0 && sy >= 0 && sx < w as i64 && sy < h as i64 {
                                let i = (sy as usize * w + sx as usize) * 4;
                                [shadow[i], shadow[i + 1], shadow[i + 2], shadow[i + 3]]
                            } else {
                                [0; 4]
                            };
                            let i = (y as usize * w + x as usize) * 4;
                            let top = &src[i..i + 4];
                            let ia = 255 - top[3] as u32;
                            for k in 0..4 {
                                layer[i + k] = (top[k] as u32 + s[k] as u32 * ia / 255).min(255) as u8;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Compone una capa (BGRA premultiplicado) sobre el lienzo.
    fn composite(&mut self, layer: &[u8], area: Area, mask: Option<&[u8]>, alpha: f32, op: w::CompositeOp) {
        let width = self.width as usize;
        let Some(px) = self.pixels() else { return };
        let lw = (area.2 - area.0) as usize;
        let alpha = alpha.clamp(0.0, 1.0);
        let blend = match op {
            w::CompositeOp::Multiply => Some(BlendMode::Multiply),
            w::CompositeOp::Screen => Some(BlendMode::Screen),
            w::CompositeOp::Overlay => Some(BlendMode::Overlay),
            w::CompositeOp::Darken => Some(BlendMode::Darken),
            w::CompositeOp::Lighten => Some(BlendMode::Lighten),
            w::CompositeOp::ColorDodge => Some(BlendMode::ColorDodge),
            w::CompositeOp::ColorBurn => Some(BlendMode::ColorBurn),
            w::CompositeOp::HardLight => Some(BlendMode::HardLight),
            w::CompositeOp::SoftLight => Some(BlendMode::SoftLight),
            w::CompositeOp::Difference => Some(BlendMode::Difference),
            w::CompositeOp::Exclusion => Some(BlendMode::Exclusion),
            w::CompositeOp::Hue => Some(BlendMode::Hue),
            w::CompositeOp::Saturation => Some(BlendMode::Saturation),
            w::CompositeOp::Color => Some(BlendMode::Color),
            w::CompositeOp::Luminosity => Some(BlendMode::Luminosity),
            _ => None,
        };
        for y in area.1..area.3 {
            let ly = (y - area.1) as usize;
            for x in area.0..area.2 {
                let lx = (x - area.0) as usize;
                let li = (ly * lw + lx) * 4;
                let cov = mask.map_or(1.0, |m| m[ly * lw + lx] as f32 / 255.0);
                if cov <= 0.0 {
                    continue;
                }
                let di = (y as usize * width + x as usize) * 4;
                let s: [f32; 4] = [0, 1, 2, 3].map(|k| layer[li + k] as f32 / 255.0 * alpha);
                let d: [f32; 4] = [0, 1, 2, 3].map(|k| px[di + k] as f32 / 255.0);
                if op == w::CompositeOp::SourceOver && s[3] <= 0.0 {
                    continue;
                }
                let (sa, da) = (s[3], d[3]);
                let r: [f32; 4] = if let Some(m) = blend {
                    blend_px(m, s, d)
                } else {
                    let (fa, fb) = match op {
                        w::CompositeOp::SourceOver => (1.0, 1.0 - sa),
                        w::CompositeOp::SourceIn => (da, 0.0),
                        w::CompositeOp::SourceOut => (1.0 - da, 0.0),
                        w::CompositeOp::SourceAtop => (da, 1.0 - sa),
                        w::CompositeOp::DestinationOver => (1.0 - da, 1.0),
                        w::CompositeOp::DestinationIn => (0.0, sa),
                        w::CompositeOp::DestinationOut => (0.0, 1.0 - sa),
                        w::CompositeOp::DestinationAtop => (1.0 - da, sa),
                        w::CompositeOp::Lighter => (1.0, 1.0),
                        w::CompositeOp::Copy => (1.0, 0.0),
                        _ => (1.0 - da, 1.0 - sa),
                    };
                    [0, 1, 2, 3].map(|k| (s[k] * fa + d[k] * fb).min(1.0))
                };
                for k in 0..4 {
                    let v = r[k] * cov + d[k] * (1.0 - cov);
                    px[di + k] = (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    /// Anade a `b` el relleno de `path` (espacio de usuario de `t`) con una pintura cualquiera.
    fn fill_items(b: &mut Builder, path: Path, rule: FillRule, paint: &w::CanvasPaint, t: &Transform, area: Rect) {
        match paint {
            w::CanvasPaint::Color(c) => {
                b.push_transform(*t);
                b.fill_path(path, rule, color(*c));
                b.pop_transform();
            }
            w::CanvasPaint::Gradient(g) => {
                if let Some(p) = gradient(g) {
                    b.push_transform(*t);
                    b.fill_path(path, rule, p);
                    b.pop_transform();
                }
            }
            w::CanvasPaint::Pattern(p) => {
                b.push_transform(*t);
                b.push_clip_path(path, rule);
                pattern_tiles(b, p, t, area);
                b.pop_clip();
                b.pop_transform();
            }
        }
    }
}

/// Baldosas de un patron que cubren `area` (pixeles del lienzo), bajo la transformacion `t`.
fn pattern_tiles(b: &mut Builder, p: &w::PatternSpec, t: &Transform, area: Rect) {
    let Some(img) = image_of(&p.image) else { return };
    let pt = matrix(&p.transform);
    let Some(inv) = t.pre(&pt).invert() else { return };
    // Caja del area en el espacio del patron.
    let r = inv.map_rect(&area);
    let (iw, ih) = (img.width as f32, img.height as f32);
    let (x0, x1) = if p.repeat_x { ((r.x / iw).floor() as i64, ((r.x + r.w) / iw).ceil() as i64) } else { (0, 1) };
    let (y0, y1) = if p.repeat_y { ((r.y / ih).floor() as i64, ((r.y + r.h) / ih).ceil() as i64) } else { (0, 1) };
    let count = (x1 - x0).max(0) as u64 * (y1 - y0).max(0) as u64;
    if count == 0 || count > MAX_TILES as u64 {
        return;
    }
    b.push_transform(pt);
    for ty in y0..y1 {
        for tx in x0..x1 {
            let dest = Rect::new(tx as f32 * iw, ty as f32 * ih, iw, ih);
            b.draw_image_part(&img, Rect::new(0.0, 0.0, iw, ih), dest, ImageQuality::Low);
        }
    }
    b.pop_transform();
}

fn device_bounds(path: &Path, t: &Transform, inflate: f32) -> Rect {
    t.map_rect(&path.bounds()).inflate(inflate, inflate)
}

impl w::CanvasBackend for GfxCanvas {
    fn resize(&mut self, width: u32, height: u32) -> bool {
        self.width = width;
        self.height = height;
        self.image = None;
        if width == 0 || height == 0 {
            return true;
        }
        let Some(n) = (width as usize).checked_mul(height as usize).and_then(|n| n.checked_mul(4)) else { return false };
        match Image::new(width, height, vec![0; n]) {
            Some(i) => {
                self.image = Some(i);
                true
            }
            None => false,
        }
    }

    fn draw(&mut self, st: &w::DrawState, op: w::DrawOp<'_>) {
        let t = matrix(&st.transform);
        match op {
            w::DrawOp::Fill { path, even_odd, paint } => {
                let p = gfx_path(path);
                let bounds = p.bounds().inflate(1.0, 1.0);
                let rule = if even_odd { FillRule::EvenOdd } else { FillRule::NonZero };
                // El trazado ya esta en pixeles del lienzo; la pintura, en el espacio de usuario.
                let Some(user) = to_user(path, &st.transform) else { return };
                let up = gfx_path(&user);
                let paint = paint.clone();
                self.paint(st, bounds, &|b| GfxCanvas::fill_items(b, up.clone(), rule, &paint, &t, bounds));
                let _ = p;
            }
            w::DrawOp::Stroke { path, style, paint } => {
                let Some(user) = to_user(path, &st.transform) else { return };
                let up = gfx_path(&user);
                let stroke = gfx_stroke(style);
                let e = style.width * style.miter_limit.max(1.0) + 2.0;
                let bounds = device_bounds(&up, &t, 0.0);
                let scale = t.mean_scale().max(1e-6);
                let bounds = bounds.inflate(e * scale, e * scale);
                let paint = paint.clone();
                self.paint(st, bounds, &|b| match &paint {
                    w::CanvasPaint::Color(c) => {
                        b.push_transform(t);
                        b.stroke_path(up.clone(), stroke.clone(), color(*c));
                        b.pop_transform();
                    }
                    w::CanvasPaint::Gradient(g) => {
                        if let Some(p) = gradient(g) {
                            b.push_transform(t);
                            b.stroke_path(up.clone(), stroke.clone(), p);
                            b.pop_transform();
                        }
                    }
                    w::CanvasPaint::Pattern(_) => {
                        // El contorno del trazo como trazado, para recortar el patron.
                        let polys = up.flatten(&Transform::IDENTITY, 0.25 / scale);
                        let outline = stroke_polygons(&polys, &stroke, 0.25 / scale);
                        let mut op = Path::new();
                        for poly in outline {
                            for (i, (x, y)) in poly.iter().enumerate() {
                                if i == 0 {
                                    op.move_to(*x, *y)
                                } else {
                                    op.line_to(*x, *y)
                                };
                            }
                            op.close();
                        }
                        GfxCanvas::fill_items(b, op, FillRule::NonZero, &paint, &t, bounds);
                    }
                });
            }
            w::DrawOp::Image { image, src, dst } => {
                let Some(img) = image_of(image) else { return };
                let d = Rect::new(dst[0], dst[1], dst[2], dst[3]);
                let bounds = t.map_rect(&d).inflate(1.0, 1.0);
                let q = if !st.smoothing {
                    ImageQuality::Pixelated
                } else if st.quality == 0 {
                    ImageQuality::Low
                } else {
                    ImageQuality::High
                };
                let s = Rect::new(src[0], src[1], src[2], src[3]);
                self.paint(st, bounds, &|b| {
                    b.push_transform(t);
                    b.draw_image_part(&img, s, d, q);
                    b.pop_transform();
                });
            }
            w::DrawOp::Text { text, font, x, y, max_width, anchor, baseline, rtl, paint, stroke } => {
                let laid = lay_out(&self.kit.shaper, text, font, rtl);
                if laid.runs.is_empty() {
                    return;
                }
                let sx = match max_width {
                    Some(m) if laid.width > m && laid.width > 0.0 => m / laid.width,
                    _ => 1.0,
                };
                let dx = match anchor {
                    w::TextAnchor::Left => 0.0,
                    w::TextAnchor::Center => -laid.width * sx / 2.0,
                    w::TextAnchor::Right => -laid.width * sx,
                };
                let dy = baseline_shift(baseline, laid.ascent, laid.descent, font.size);
                let tt = t.pre(&Transform::translate(x + dx, y + dy)).pre(&Transform::scale(sx, 1.0));
                let outline = text_outline(&laid);
                let sw = stroke.map_or(0.0, |s| s.width * s.miter_limit.max(1.0));
                let bounds = device_bounds(&outline, &tt, 2.0 + sw * tt.mean_scale());
                let paint = paint.clone();
                let stroke = stroke.cloned();
                self.paint(st, bounds, &|b| match (&stroke, &paint) {
                    (None, w::CanvasPaint::Color(c)) => {
                        b.push_transform(tt);
                        for (run, x0) in &laid.runs {
                            b.shaped_run(run, Point::new(*x0, 0.0), color(*c));
                        }
                        b.pop_transform();
                    }
                    (None, _) => GfxCanvas::fill_items(b, outline.clone(), FillRule::NonZero, &paint, &tt, bounds),
                    (Some(s), w::CanvasPaint::Color(c)) => {
                        b.push_transform(tt);
                        b.stroke_path(outline.clone(), gfx_stroke(s), color(*c));
                        b.pop_transform();
                    }
                    (Some(s), w::CanvasPaint::Gradient(g)) => {
                        if let Some(p) = gradient(g) {
                            b.push_transform(tt);
                            b.stroke_path(outline.clone(), gfx_stroke(s), p);
                            b.pop_transform();
                        }
                    }
                    (Some(_), w::CanvasPaint::Pattern(_)) => GfxCanvas::fill_items(b, outline.clone(), FillRule::NonZero, &paint, &tt, bounds),
                });
            }
            w::DrawOp::Clear { path } => {
                let p = gfx_path(path);
                let Some(clip_area) = self.clip_bounds(&st.clip) else { return };
                let Some(area) = area_of(p.bounds().inflate(1.0, 1.0), self.width, self.height).and_then(|a| intersect(a, clip_area)) else { return };
                let layer = self.render_layer(area, |b| {
                    b.fill_path(p.clone(), FillRule::NonZero, Color::WHITE);
                });
                let mask = self.clip_mask(&st.clip, area);
                let width = self.width as usize;
                let lw = (area.2 - area.0) as usize;
                let Some(px) = self.pixels() else { return };
                for y in area.1..area.3 {
                    for x in area.0..area.2 {
                        let li = (y - area.1) as usize * lw + (x - area.0) as usize;
                        let mut c = layer[li * 4 + 3] as u32;
                        if let Some(m) = &mask {
                            c = c * m[li] as u32 / 255;
                        }
                        if c == 0 {
                            continue;
                        }
                        let di = (y as usize * width + x as usize) * 4;
                        for k in 0..4 {
                            px[di + k] = (px[di + k] as u32 * (255 - c) / 255) as u8;
                        }
                    }
                }
            }
        }
    }

    fn read(&self, x: i32, y: i32, w: u32, h: u32) -> Vec<u8> {
        match &self.image {
            Some(img) => w::Bitmap { width: img.width, height: img.height, data: img.data.clone() }.read_rgba(x, y, w, h),
            None => vec![0; w as usize * h as usize * 4],
        }
    }

    fn write(&mut self, x: i32, y: i32, w: u32, h: u32, rgba: &[u8]) {
        let (cw, ch) = (self.width as i64, self.height as i64);
        let Some(px) = self.pixels() else { return };
        for row in 0..h as i64 {
            let ty = y as i64 + row;
            if ty < 0 || ty >= ch {
                continue;
            }
            for col in 0..w as i64 {
                let tx = x as i64 + col;
                if tx < 0 || tx >= cw {
                    continue;
                }
                let s = ((row * w as i64 + col) * 4) as usize;
                let Some(p) = rgba.get(s..s + 4) else { continue };
                let a = p[3] as u32;
                let m = |c: u8| ((c as u32 * a + 127) / 255) as u8;
                let d = ((ty * cw + tx) * 4) as usize;
                px[d..d + 4].copy_from_slice(&[m(p[2]), m(p[1]), m(p[0]), p[3]]);
            }
        }
    }

    fn snapshot(&self) -> Option<w::Bitmap> {
        let img = self.image.as_ref()?;
        Some(w::Bitmap { width: img.width, height: img.height, data: img.data.clone() })
    }

    fn measure_text(&mut self, text: &str, font: &w::FontSpec) -> w::TextMeasure {
        let laid = lay_out(&self.kit.shaper, text, font, false);
        let (em_a, em_d) = em(laid.ascent, laid.descent, font.size);
        let mut m = w::TextMeasure {
            width: laid.width,
            font_ascent: laid.ascent,
            font_descent: laid.descent,
            em_ascent: em_a,
            em_descent: em_d,
            hanging: laid.ascent * 0.8,
            alphabetic: 0.0,
            ideographic: -laid.descent,
            ..w::TextMeasure::default()
        };
        // Caja real de los glifos.
        let (mut l, mut r, mut top, mut bottom) = (f32::MAX, f32::MIN, f32::MIN, f32::MAX);
        for (run, x0) in &laid.runs {
            let scale = run.size / run.font.units_per_em().max(1) as f32;
            let mut x = *x0;
            for g in &run.glyphs {
                if let Some(bb) = run.font.glyph_bbox(g.id) {
                    l = l.min(x + g.x_offset + bb.x_min * scale);
                    r = r.max(x + g.x_offset + bb.x_max * scale);
                    top = top.max(bb.y_max * scale + g.y_offset);
                    bottom = bottom.min(bb.y_min * scale + g.y_offset);
                }
                x += g.x_advance;
            }
        }
        if l <= r {
            m.actual_left = -l;
            m.actual_right = r;
            m.actual_ascent = top;
            m.actual_descent = -bottom;
        }
        m
    }

    fn encode(&self, rgba: &[u8], width: u32, height: u32, mime: &str, quality: Option<f64>) -> Option<(String, Vec<u8>)> {
        if mime.eq_ignore_ascii_case("image/jpeg") {
            // Calidad fuera de 0..=1 o sin dar: la de Chrome.
            let q = quality.filter(|q| (0.0..=1.0).contains(q)).unwrap_or(rsm_image::DEFAULT_JPEG_QUALITY);
            let jpeg = rsm_image::encode_jpeg(width, height, rgba, rsm_image::PixelFormat::Straight, q).ok()?;
            return Some(("image/jpeg".into(), jpeg));
        }
        // Cualquier otro tipo cae en PNG, como pide el estandar.
        let png = rsm_image::encode_png(width, height, rgba, rsm_image::PixelFormat::Straight).ok()?;
        Some(("image/png".into(), png))
    }

    fn hit(&mut self, path: &w::CanvasPath, even_odd: bool, stroke: Option<(&w::StrokeStyle, &w::Matrix)>, x: f32, y: f32) -> bool {
        let Some((s, m)) = stroke else { return false };
        let _ = even_odd;
        let Some(user) = to_user(path, m) else { return false };
        let t = matrix(m);
        let p = gfx_path(&user);
        let polys = p.flatten(&Transform::IDENTITY, 0.1);
        let outline = stroke_polygons(&polys, &gfx_stroke(s), 0.1);
        let Some(inv) = t.invert() else { return false };
        let (px, py) = inv.apply_xy(x, y);
        let mut winding = 0i32;
        for poly in &outline {
            let n = poly.len();
            for k in 0..n {
                let (a, b) = (poly[k], poly[(k + 1) % n]);
                let cross = (b.0 - a.0) * (py - a.1) - (b.1 - a.1) * (px - a.0);
                if a.1 <= py {
                    if b.1 > py && cross > 0.0 {
                        winding += 1;
                    }
                } else if b.1 <= py && cross < 0.0 {
                    winding -= 1;
                }
            }
        }
        winding != 0
    }
}

/// Decodifica una imagen a `Bitmap` (`createImageBitmap(blob)`).
#[doc(hidden)] // interno de rsm-engine
pub fn decode(bytes: &[u8]) -> Option<w::Bitmap> {
    let limits = rsm_image::Limits { max_pixels: 1 << 26, max_bytes: 1 << 28, ..rsm_image::Limits::default() };
    let mut img = rsm_image::decode(bytes, &limits).ok()?;
    for p in img.rgba.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    w::Bitmap::new(img.width, img.height, img.rgba.into())
}
