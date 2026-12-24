//! Rasterizador por software: prepara la display list a espacio de dispositivo y pinta por
//! tiles (en bandas de filas repartidas entre hilos) solo las zonas danadas.

use crate::blend::{self, blend_row, blend_solid, blend_solid_mask, composite_row, composite_row_steady, fill_row, mul_mask};
use crate::colrpaint::{ColorBitmap, ColorGlyphCache};
use crate::filter::Graph;
use crate::geom::{Color, IRect, Point, Rect, Transform};
use crate::list::{BlendMode, BorderSide, BorderStyle, DisplayList, Filter, Item, Paint};
use crate::paint::{PGradient, PImage, PPaint};
use crate::path::{LineCap, Path, Radii, Stroke, stroke_polygons};
use rsm_text::font::{Font, OutlineSink};
use rsm_text::glyph::{GlyphCache, GlyphMask, GlyphRenderOptions, Synthesis};
use rsm_text::raster::{FillRule, Rasterizer};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Maximo de segmentos de linea preparados por fotograma.
pub const MAX_LINES: usize = 1 << 23;
/// Profundidad maxima de pilas (recortes, transformaciones y capas).
pub const MAX_STACK: usize = 256;
/// Pixeles que justifican otro hilo.
const MIN_PIXELS_PER_THREAD: i64 = 48_000;
/// Desenfoque maximo (desviacion tipica) admitido.
pub const MAX_SIGMA: f32 = 100.0;

/// Opciones del rasterizador.
#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    pub threads: usize,
    pub tile_width: u32,
    pub tile_height: u32,
}

impl Default for RenderOptions {
    fn default() -> Self {
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(16);
        RenderOptions { threads: n, tile_width: 256, tile_height: 32 }
    }
}

/// Que se usa de una display list y como se recoloca, sin copiarla.
#[derive(Debug, Clone, Copy, Default)]
pub struct Part<'a> {
    /// Traslacion de toda la lista.
    pub origin: Point,
    /// Traslaciones que sustituyen a la de esos `PushTransform`, por indice creciente.
    pub moves: &'a [(u32, Point)],
    /// Intervalos de elementos que no hace falta pintar, en orden y sin solaparse. Deben
    /// contener aperturas y cierres equilibrados.
    pub skip: &'a [(u32, u32)],
}

/// Estadisticas de un fotograma.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderStats {
    pub ops: usize,
    pub tiles: usize,
    /// Pixeles que se volvieron a pintar aparte para desenfocar lo de debajo (`backdrop-filter`)
    /// o una capa con filtro, margenes incluidos.
    pub filtered_px: u64,
    pub prepare_us: u64,
    pub raster_us: u64,
}

#[derive(Clone)]
enum Geo {
    Rect(Rect),
    Lines(Arc<[[f32; 4]]>, FillRule),
}

struct ShadowOp {
    shape: Geo,
    boxg: Geo,
    sigma: f32,
    color: u32,
    inset: bool,
}

enum Op {
    Fill { geo: Geo, paint: PPaint, bbox: IRect },
    Masks { items: Vec<(Arc<GlyphMask>, i32, i32)>, color: u32, bbox: IRect },
    Bitmaps { items: Vec<(Arc<ColorBitmap>, i32, i32)>, alpha: u32, bbox: IRect },
    Shadow(Box<ShadowOp>, IRect),
    PushClip(Geo, IRect),
    PopClip,
    PushLayer { opacity: u32, blend: BlendMode, filters: Vec<Filter>, outset: i32, graph: Option<Arc<Graph>> },
    PopLayer,
    Backdrop { geo: Geo, bbox: IRect, filters: Vec<Filter>, outset: i32 },
}

/// Rasterizador con caches de glifos.
pub struct Renderer {
    pub options: RenderOptions,
    pub glyphs: GlyphCache,
    pub color_glyphs: ColorGlyphCache,
}

fn lines_bbox(lines: &[[f32; 4]]) -> IRect {
    let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for s in lines {
        l = l.min(s[0]).min(s[2]);
        r = r.max(s[0]).max(s[2]);
        t = t.min(s[1]).min(s[3]);
        b = b.max(s[1]).max(s[3]);
    }
    if l > r {
        return IRect::default();
    }
    Rect::from_ltrb(l, t, r, b).round_out()
}

fn poly_lines(polys: &[Vec<(f32, f32)>], out: &mut Vec<[f32; 4]>) {
    for p in polys {
        let n = p.len();
        if n < 2 {
            continue;
        }
        for i in 0..n {
            let a = p[i];
            let b = p[(i + 1) % n];
            if a.0.is_finite() && a.1.is_finite() && b.0.is_finite() && b.1.is_finite() && a.1 != b.1 {
                out.push([a.0, a.1, b.0, b.1]);
            }
        }
        if out.len() > MAX_LINES {
            return;
        }
    }
}

fn path_lines(path: &Path, t: &Transform, out: &mut Vec<[f32; 4]>) {
    let polys: Vec<Vec<(f32, f32)>> = path.flatten(t, 0.05).into_iter().map(|p| p.0).collect();
    poly_lines(&polys, out);
}

fn geo_bbox(g: &Geo) -> IRect {
    match g {
        Geo::Rect(r) => r.round_out(),
        Geo::Lines(l, _) => lines_bbox(l),
    }
}

fn rect_geo(r: Rect, t: &Transform) -> Geo {
    if t.is_axis_aligned() {
        Geo::Rect(t.map_rect(&r))
    } else {
        let p = [t.apply_xy(r.x, r.y), t.apply_xy(r.right(), r.y), t.apply_xy(r.right(), r.bottom()), t.apply_xy(r.x, r.bottom())];
        let mut v = Vec::with_capacity(4);
        poly_lines(&[p.to_vec()], &mut v);
        Geo::Lines(v.into(), FillRule::NonZero)
    }
}

fn rrect_geo(r: Rect, radii: Radii, t: &Transform) -> Geo {
    if radii.is_zero() {
        return rect_geo(r, t);
    }
    let mut v = Vec::new();
    path_lines(&Path::rounded_rect(r, radii), t, &mut v);
    Geo::Lines(v.into(), FillRule::NonZero)
}

/// Sumidero de contornos de glifo hacia segmentos de dispositivo.
struct GlyphLines<'a> {
    m: [f32; 6],
    out: &'a mut Vec<[f32; 4]>,
    path: Path,
}
impl GlyphLines<'_> {
    fn tp(&self, x: f32, y: f32) -> (f32, f32) {
        (self.m[0] * x + self.m[2] * y + self.m[4], self.m[1] * x + self.m[3] * y + self.m[5])
    }
}
impl OutlineSink for GlyphLines<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.tp(x, y);
        self.path.move_to(p.0, p.1);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.tp(x, y);
        self.path.line_to(p.0, p.1);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let a = self.tp(x1, y1);
        let p = self.tp(x, y);
        self.path.quad_to(a.0, a.1, p.0, p.1);
    }
    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let a = self.tp(x1, y1);
        let b = self.tp(x2, y2);
        let p = self.tp(x, y);
        self.path.cubic_to(a.0, a.1, b.0, b.1, p.0, p.1);
    }
    fn close(&mut self) {
        self.path.close();
    }
}
impl Drop for GlyphLines<'_> {
    fn drop(&mut self) {
        let p = std::mem::take(&mut self.path);
        path_lines(&p, &Transform::IDENTITY, self.out);
    }
}

fn shade_color(c: Color, f: f32) -> Color {
    let m = |v: u8| ((v as f32 * f).round().clamp(0.0, 255.0)) as u8;
    Color { r: m(c.r), g: m(c.g), b: m(c.b), a: c.a }
}

impl Renderer {
    pub fn new(options: RenderOptions, glyph_budget: usize, color_glyph_budget: usize) -> Renderer {
        Renderer { options, glyphs: GlyphCache::new(glyph_budget, GlyphRenderOptions::default()), color_glyphs: ColorGlyphCache::new(color_glyph_budget) }
    }

    fn paint(&self, p: &Paint, t: &Transform) -> Option<PPaint> {
        match p {
            Paint::Solid(c) => {
                if c.a == 0 {
                    None
                } else {
                    Some(PPaint::Solid(c.premul()))
                }
            }
            Paint::Gradient(g) => PGradient::new(g, t).map(|g| PPaint::Gradient(Arc::new(g))),
        }
    }

    /// Convierte la lista a operaciones de dispositivo.
    fn prepare(&self, list: &DisplayList, part: Part<'_>, r: &mut Rasterizer) -> Vec<Op> {
        let mut ops = Vec::with_capacity(list.items.len());
        let mut ts: Vec<Transform> = vec![Transform::translate(part.origin.x, part.origin.y)];
        // 0 recorte, 1 transformacion, 2 capa.
        let mut kinds: Vec<u8> = Vec::new();
        let mut total_lines = 0usize;
        let (mut moves, mut skip) = (part.moves.iter().peekable(), part.skip.iter().peekable());
        let mut next = 0usize;
        while let Some(it) = list.items.get(next) {
            let at = next as u32;
            next += 1;
            while skip.peek().is_some_and(|s| s.1 <= at) {
                skip.next();
            }
            if let Some(s) = skip.peek().filter(|s| s.0 <= at) {
                next = s.1 as usize;
                continue;
            }
            let t = *ts.last().unwrap_or(&Transform::IDENTITY);
            let is_push = matches!(
                it,
                Item::PushClipRect(_)
                    | Item::PushClipRoundedRect(..)
                    | Item::PushClipPath(..)
                    | Item::PushTransform(_)
                    | Item::PushLayer { .. }
                    | Item::PushFilter(_)
            );
            if is_push && kinds.len() >= MAX_STACK {
                // Se ignora el exceso pero se mantiene el equilibrio con un marcador.
                kinds.push(255);
                continue;
            }
            match it {
                Item::Rect { rect, paint } => {
                    if let Some(p) = self.paint(paint, &t)
                        && rect.is_finite()
                        && !rect.is_empty()
                    {
                        let g = rect_geo(*rect, &t);
                        ops.push(Op::Fill { bbox: geo_bbox(&g), geo: g, paint: p });
                    }
                }
                Item::RoundedRect { rect, radii, paint } => {
                    if let Some(p) = self.paint(paint, &t)
                        && rect.is_finite()
                        && !rect.is_empty()
                    {
                        let g = rrect_geo(*rect, *radii, &t);
                        ops.push(Op::Fill { bbox: geo_bbox(&g), geo: g, paint: p });
                    }
                }
                Item::FillPath { path, rule, paint } => {
                    if let Some(p) = self.paint(paint, &t)
                        && path.is_valid()
                    {
                        let mut v = Vec::new();
                        path_lines(path, &t, &mut v);
                        total_lines += v.len();
                        let g = Geo::Lines(v.into(), *rule);
                        ops.push(Op::Fill { bbox: geo_bbox(&g), geo: g, paint: p });
                    }
                }
                Item::StrokePath { path, stroke, paint } => {
                    if let Some(p) = self.paint(paint, &t)
                        && path.is_valid()
                        && stroke.width.is_finite()
                    {
                        let v = stroke_lines(path, stroke, &t);
                        total_lines += v.len();
                        let g = Geo::Lines(v.into(), FillRule::NonZero);
                        ops.push(Op::Fill { bbox: geo_bbox(&g), geo: g, paint: p });
                    }
                }
                Item::Border { rect, radii, sides } => {
                    if rect.is_finite() {
                        self.border(&mut ops, *rect, *radii, sides, &t);
                    }
                }
                Item::Image { image, dest, src, quality } => {
                    let Some(img) = list.images.get(image.0 as usize) else { continue };
                    if !(dest.is_finite() && src.is_finite()) || dest.is_empty() || src.is_empty() {
                        continue;
                    }
                    let s =
                        Transform::translate(src.x, src.y).pre(&Transform::scale(src.w / dest.w, src.h / dest.h)).pre(&Transform::translate(-dest.x, -dest.y));
                    let Some(inv_t) = t.invert() else { continue };
                    let inv = s.pre(&inv_t);
                    let (iw, ih) = (img.width as f32, img.height as f32);
                    let pi = PImage {
                        image: img.clone(),
                        inv,
                        quality: *quality,
                        src: (src.x.max(0.0), src.y.max(0.0), src.right().min(iw), src.bottom().min(ih)),
                        opacity: 255,
                    };
                    let g = rect_geo(*dest, &t);
                    ops.push(Op::Fill { bbox: geo_bbox(&g), geo: g, paint: PPaint::Image(Arc::new(pi)) });
                }
                Item::Glyphs { font, size, color, bold, italic, glyphs } => {
                    let Some(f) = list.fonts.get(font.0 as usize) else { continue };
                    if !(size.is_finite() && *size > 0.0 && *size < 4096.0) || color.a == 0 {
                        continue;
                    }
                    self.glyph_run(&mut ops, f, *size, *color, Synthesis { bold: *bold, italic: *italic }, glyphs, &t, r);
                }
                Item::BoxShadow { rect, radii, offset, blur, spread, color, inset } => {
                    if color.a == 0 || !rect.is_finite() || !blur.is_finite() || !spread.is_finite() {
                        continue;
                    }
                    let sigma = (blur.max(0.0) / 2.0 * t.mean_scale()).min(MAX_SIGMA);
                    let rn = radii.normalized(rect);
                    let (shape_r, shape_radii) = if *inset {
                        let r2 = Rect::new(
                            rect.x + spread + offset.x,
                            rect.y + spread + offset.y,
                            (rect.w - 2.0 * spread).max(0.0),
                            (rect.h - 2.0 * spread).max(0.0),
                        );
                        (r2, rn.adjusted([*spread; 4]))
                    } else {
                        let r2 = Rect::new(rect.x - spread + offset.x, rect.y - spread + offset.y, rect.w + 2.0 * spread, rect.h + 2.0 * spread);
                        let s = -*spread;
                        // Radios crecen con el spread (sin bajar de cero).
                        let rr = Radii(rn.0.map(|(x, y)| if x > 0.0 && y > 0.0 { ((x - s).max(0.0), (y - s).max(0.0)) } else { (0.0, 0.0) }));
                        (r2, rr)
                    };
                    let shape = rrect_geo(shape_r, shape_radii, &t);
                    let boxg = rrect_geo(*rect, rn, &t);
                    let m = (3.0 * sigma).ceil() as i32 + 1;
                    let bbox = if *inset { geo_bbox(&boxg) } else { geo_bbox(&shape).inflate(m) };
                    ops.push(Op::Shadow(Box::new(ShadowOp { shape, boxg, sigma, color: color.premul(), inset: *inset }), bbox));
                }
                Item::PushClipRect(rc) => {
                    kinds.push(0);
                    let g = if rc.is_finite() { rect_geo(*rc, &t) } else { Geo::Rect(Rect::default()) };
                    ops.push(Op::PushClip(g.clone(), geo_bbox(&g)));
                }
                Item::PushClipRoundedRect(rc, radii) => {
                    kinds.push(0);
                    let g = if rc.is_finite() { rrect_geo(*rc, *radii, &t) } else { Geo::Rect(Rect::default()) };
                    ops.push(Op::PushClip(g.clone(), geo_bbox(&g)));
                }
                Item::PushClipPath(p, rule) => {
                    kinds.push(0);
                    let mut v = Vec::new();
                    if p.is_valid() {
                        path_lines(p, &t, &mut v);
                    }
                    let g = Geo::Lines(v.into(), *rule);
                    ops.push(Op::PushClip(g.clone(), geo_bbox(&g)));
                }
                Item::PushTransform(m) => {
                    kinds.push(1);
                    while moves.peek().is_some_and(|m| m.0 < at) {
                        moves.next();
                    }
                    let moved = moves.peek().filter(|m| m.0 == at).map(|m| Transform::translate(m.1.x, m.1.y));
                    let m = moved.as_ref().unwrap_or(m);
                    let nt = if m.is_finite() { t.pre(m) } else { t };
                    ts.push(if nt.is_finite() { nt } else { t });
                }
                Item::Backdrop { rect, radii, filters } => {
                    if !rect.is_finite() || rect.is_empty() {
                        continue;
                    }
                    let sc = t.mean_scale();
                    let mut outset = 0i32;
                    let mut fs = Vec::new();
                    for f in filters.iter().take(32) {
                        match *f {
                            Filter::Blur(s) => {
                                let s = (s * sc).clamp(0.0, MAX_SIGMA);
                                outset += (3.0 * s).ceil() as i32;
                                fs.push(Filter::Blur(s));
                            }
                            // No tiene sentido sobre el fondo.
                            Filter::DropShadow { .. } => {}
                            other => fs.push(other),
                        }
                    }
                    let geo = rrect_geo(*rect, radii.normalized(rect), &t);
                    ops.push(Op::Backdrop { bbox: geo_bbox(&geo), geo, filters: fs, outset: outset.min(512) });
                }
                Item::PushLayer { opacity, blend, filters } => {
                    kinds.push(2);
                    let sc = t.mean_scale();
                    let mut outset = 0i32;
                    let mut fs = Vec::with_capacity(filters.len().min(32));
                    for f in filters.iter().take(32) {
                        let f = match *f {
                            Filter::Blur(s) => Filter::Blur((s * sc).clamp(0.0, MAX_SIGMA)),
                            Filter::DropShadow { offset, blur, color } => Filter::DropShadow {
                                offset: Point::new(offset.x * t.a + offset.y * t.c, offset.x * t.b + offset.y * t.d),
                                blur: (blur * sc).clamp(0.0, MAX_SIGMA),
                                color,
                            },
                            other => other,
                        };
                        match f {
                            Filter::Blur(s) => outset += (3.0 * s).ceil() as i32,
                            Filter::DropShadow { offset, blur, .. } => {
                                let o = offset.x.abs().max(offset.y.abs());
                                outset += (3.0 * blur + o.min(4096.0)).ceil() as i32;
                            }
                            _ => {}
                        }
                        fs.push(f);
                    }
                    let op = if opacity.is_finite() { (opacity.clamp(0.0, 1.0) * 255.0).round() as u32 } else { 255 };
                    ops.push(Op::PushLayer { opacity: op, blend: *blend, filters: fs, outset: outset.min(4096), graph: None });
                }
                Item::PushFilter(graph) => {
                    kinds.push(2);
                    let graph = graph.device(&t, MAX_SIGMA);
                    let outset = graph.reach();
                    let graph = Some(Arc::new(graph));
                    ops.push(Op::PushLayer { opacity: 255, blend: BlendMode::Normal, filters: Vec::new(), outset, graph });
                }
                Item::PopClip | Item::PopTransform | Item::PopLayer => {
                    // Cierre de una apertura ignorada por exceso de profundidad.
                    if kinds.last() == Some(&255) {
                        kinds.pop();
                        continue;
                    }
                    let want = match it {
                        Item::PopClip => 0,
                        Item::PopTransform => 1,
                        _ => 2,
                    };
                    if !kinds.contains(&want) {
                        continue;
                    }
                    while let Some(k) = kinds.pop() {
                        match k {
                            0 => ops.push(Op::PopClip),
                            1 => {
                                if ts.len() > 1 {
                                    ts.pop();
                                }
                            }
                            2 => ops.push(Op::PopLayer),
                            _ => {}
                        }
                        if k == want {
                            break;
                        }
                    }
                }
            }
            if total_lines > MAX_LINES {
                break;
            }
        }
        while let Some(k) = kinds.pop() {
            match k {
                0 => ops.push(Op::PopClip),
                2 => ops.push(Op::PopLayer),
                _ => {}
            }
        }
        ops
    }

    #[allow(clippy::too_many_arguments)]
    fn glyph_run(
        &self,
        ops: &mut Vec<Op>,
        f: &Font,
        size: f32,
        color: Color,
        synth: Synthesis,
        glyphs: &[crate::list::GlyphInstance],
        t: &Transform,
        r: &mut Rasterizer,
    ) {
        let simple = t.b == 0.0 && t.c == 0.0 && t.a > 0.0 && (t.a - t.d).abs() < 1e-4;
        let dsize = size * t.a;
        if simple && dsize <= rsm_text::glyph::MAX_GLYPH_PX {
            let mut masks = Vec::with_capacity(glyphs.len());
            let mut bitmaps = Vec::new();
            let mut bbox = IRect::default();
            let mut cbbox = IRect::default();
            for g in glyphs {
                let (dx, dy) = t.apply_xy(g.x, g.y);
                if !(dx.is_finite() && dy.is_finite()) || dx.abs() > 1e7 || dy.abs() > 1e7 {
                    continue;
                }
                if f.is_color_glyph(g.id) {
                    if let Some(bm) = self.color_glyphs.get(f, g.id, dsize, color) {
                        let x = dx.round() as i32 + bm.left;
                        let y = dy.round() as i32 + bm.top;
                        cbbox = cbbox.union(&IRect::new(x, y, bm.width as i32, bm.height as i32));
                        bitmaps.push((bm, x, y));
                    }
                    continue;
                }
                let q = (dx * rsm_text::glyph::SUBPIXEL_STEPS as f32).round();
                let ix = (q / rsm_text::glyph::SUBPIXEL_STEPS as f32).floor();
                let phase_x = ix + (q - ix * rsm_text::glyph::SUBPIXEL_STEPS as f32) / rsm_text::glyph::SUBPIXEL_STEPS as f32;
                let (m, _) = self.glyphs.get(f, g.id, dsize, phase_x, synth, r);
                if let Some(m) = m {
                    if m.width == 0 {
                        continue;
                    }
                    let x = ix as i32 + m.left;
                    let y = dy.round() as i32 + m.top;
                    bbox = bbox.union(&IRect::new(x, y, m.width as i32, m.height as i32));
                    masks.push((m, x, y));
                }
            }
            if !masks.is_empty() {
                ops.push(Op::Masks { items: masks, color: color.premul(), bbox });
            }
            if !bitmaps.is_empty() {
                ops.push(Op::Bitmaps { items: bitmaps, alpha: color.a as u32, bbox: cbbox });
            }
            return;
        }
        // Transformacion general o tamano grande: contornos como path.
        let s = size / f.units_per_em() as f32;
        let skew = if synth.italic { 0.2 } else { 0.0 };
        let mut lines = Vec::new();
        for g in glyphs {
            let gm = t.pre(&Transform::new(s, 0.0, skew * -s, -s, g.x, g.y));
            let m = [gm.a, gm.b, gm.c, gm.d, gm.e, gm.f];
            let mut sink = GlyphLines { m, out: &mut lines, path: Path::new() };
            f.outline(g.id, &mut sink);
            drop(sink);
            if lines.len() > MAX_LINES {
                break;
            }
        }
        if !lines.is_empty() {
            let g = Geo::Lines(lines.into(), FillRule::NonZero);
            ops.push(Op::Fill { bbox: geo_bbox(&g), geo: g, paint: PPaint::Solid(color.premul()) });
        }
    }

    /// Bordes CSS de todos los estilos.
    fn border(&self, ops: &mut Vec<Op>, rect: Rect, radii: Radii, sides: &[BorderSide; 4], t: &Transform) {
        let w: [f32; 4] =
            sides.map(|s| if s.width.is_finite() && !matches!(s.style, BorderStyle::None | BorderStyle::Hidden) { s.width.max(0.0) } else { 0.0 });
        if w.iter().all(|&v| v <= 0.0) {
            return;
        }
        let outer_r = radii.normalized(&rect);
        let inner_rect = Rect::new(rect.x + w[3], rect.y + w[0], (rect.w - w[1] - w[3]).max(0.0), (rect.h - w[0] - w[2]).max(0.0));
        let inner_r = outer_r.adjusted(w);
        // Region de cada lado: poligono desde las esquinas exteriores por las diagonales.
        let (l, tp, r, b) = (rect.x, rect.y, rect.right(), rect.bottom());
        let polys: [Vec<(f32, f32)>; 4] = if outer_r.is_zero() {
            // Esquinas rectas: hasta las esquinas interiores, como pide CSS. Si los bordes se
            // solapan, se encuentran en proporcion a sus grosores; con el interior vacio un lado
            // puede quedar en triangulo (el truco de las flechas con bordes).
            let split = |a: f32, z: f32, wa: f32, wz: f32| {
                if wa + wz <= z - a {
                    (a + wa, z - wz)
                } else {
                    let m = a + (z - a) * wa / (wa + wz);
                    (m, m)
                }
            };
            let (x0, x1) = split(l, r, w[3], w[1]);
            let (y0, y1) = split(tp, b, w[0], w[2]);
            [
                vec![(l, tp), (r, tp), (x1, y0), (x0, y0)],
                vec![(r, tp), (r, b), (x1, y1), (x1, y0)],
                vec![(r, b), (l, b), (x0, y1), (x1, y1)],
                vec![(l, b), (l, tp), (x0, y0), (x0, y1)],
            ]
        } else {
            // Esquinas redondeadas: la curva puede entrar en el rectangulo interior, asi que las
            // diagonales siguen hasta las lineas medias y se cierran en el centro.
            let c = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
            let diag = |o: (f32, f32), d: (f32, f32)| -> (f32, f32) {
                let kx = if d.0.abs() > 1e-6 { (c.0 - o.0) / d.0 } else { f32::MAX };
                let ky = if d.1.abs() > 1e-6 { (c.1 - o.1) / d.1 } else { f32::MAX };
                let k = kx.abs().min(ky.abs());
                if k == f32::MAX { c } else { (o.0 + d.0 * k, o.1 + d.1 * k) }
            };
            let tl = diag((l, tp), (w[3].max(1e-3), w[0].max(1e-3)));
            let tr = diag((r, tp), (-w[1].max(1e-3), w[0].max(1e-3)));
            let br = diag((r, b), (-w[1].max(1e-3), -w[2].max(1e-3)));
            let bl = diag((l, b), (w[3].max(1e-3), -w[2].max(1e-3)));
            [vec![(l, tp), (r, tp), tr, c, tl], vec![(r, tp), (r, b), br, c, tr], vec![(r, b), (l, b), bl, c, br], vec![(l, b), (l, tp), tl, c, bl]]
        };
        // Los lados lisos del mismo color se pintan juntos: sin costura en la esquina que comparten.
        let visible = |k: usize| w[k] > 0.0 && sides[k].color.a > 0;
        let solid = |k: usize| matches!(sides[k].style, BorderStyle::Solid);
        let same = |a: usize, k: usize| solid(a) && solid(k) && sides[a].color == sides[k].color;
        // Un lado con grosor pero transparente tambien ocupa su region: sin el recorte, el anillo de
        // los demas la invadiria (las flechas hechas con bordes saldrian rectangulos).
        let uniform_all = (0..4).filter(|&k| w[k] > 0.0).all(|k| visible(k) && (0..4).filter(|&a| visible(a)).all(|a| same(a, k)))
            || (sides.iter().all(|s| s.color == sides[0].color && s.style == sides[0].style) && w.iter().all(|&x| x == w[0]));
        let mut done = [false; 4];
        for side in 0..4 {
            if !visible(side) || done[side] {
                continue;
            }
            let group: Vec<usize> = if uniform_all {
                (0..4).filter(|&k| visible(k)).collect()
            } else {
                (side..4).filter(|&k| visible(k) && !done[k] && (k == side || same(side, k))).collect()
            };
            for &k in &group {
                done[k] = true;
            }
            let s = sides[side];
            let clip = if uniform_all {
                None
            } else {
                let mut v = Vec::new();
                let tpolys: Vec<Vec<(f32, f32)>> = group.iter().map(|&k| polys[k].iter().map(|&(x, y)| t.apply_xy(x, y)).collect()).collect();
                poly_lines(&tpolys, &mut v);
                Some(Geo::Lines(v.into(), FillRule::NonZero))
            };
            if let Some(g) = &clip {
                ops.push(Op::PushClip(g.clone(), geo_bbox(g)));
            }
            let ring = |ops: &mut Vec<Op>, a: f32, bb: f32, col: Color| {
                // Anillo entre las fracciones a y bb del grosor (0 = exterior, 1 = interior).
                let ins = |f: f32| -> (Rect, Radii) {
                    let d = w.map(|x| x * f);
                    (Rect::new(rect.x + d[3], rect.y + d[0], (rect.w - d[1] - d[3]).max(0.0), (rect.h - d[0] - d[2]).max(0.0)), outer_r.adjusted(d))
                };
                let (ro, rro) = ins(a);
                let (ri, rri) = ins(bb);
                let mut p = Path::new();
                p.add_rounded_rect(ro, rro, false);
                p.add_rounded_rect(ri, rri, true);
                let mut v = Vec::new();
                path_lines(&p, t, &mut v);
                if col.a > 0 {
                    let g = Geo::Lines(v.into(), FillRule::NonZero);
                    ops.push(Op::Fill { bbox: geo_bbox(&g), geo: g, paint: PPaint::Solid(col.premul()) });
                }
            };
            let dark = shade_color(s.color, 0.5);
            let light = s.color;
            match s.style {
                BorderStyle::Solid | BorderStyle::None | BorderStyle::Hidden => ring(ops, 0.0, 1.0, s.color),
                BorderStyle::Double => {
                    if w[side] < 3.0 {
                        ring(ops, 0.0, 1.0, s.color);
                    } else {
                        ring(ops, 0.0, 1.0 / 3.0, s.color);
                        ring(ops, 2.0 / 3.0, 1.0, s.color);
                    }
                }
                BorderStyle::Groove | BorderStyle::Ridge => {
                    let top_left = side == 0 || side == 3;
                    let (a, bcol) = if (s.style == BorderStyle::Groove) == top_left { (dark, light) } else { (light, dark) };
                    ring(ops, 0.0, 0.5, a);
                    ring(ops, 0.5, 1.0, bcol);
                }
                BorderStyle::Inset | BorderStyle::Outset => {
                    let top_left = side == 0 || side == 3;
                    let col = if (s.style == BorderStyle::Inset) == top_left { dark } else { light };
                    ring(ops, 0.0, 1.0, col);
                }
                BorderStyle::Dashed | BorderStyle::Dotted => {
                    let ww = w[side];
                    let half = w.map(|x| x / 2.0);
                    let cr = Rect::new(rect.x + half[3], rect.y + half[0], (rect.w - half[1] - half[3]).max(0.0), (rect.h - half[0] - half[2]).max(0.0));
                    let p = Path::rounded_rect(cr, outer_r.adjusted(half));
                    let stroke = if s.style == BorderStyle::Dashed {
                        Stroke { width: ww, dashes: vec![ww * 3.0, ww * 3.0], ..Default::default() }
                    } else {
                        Stroke { width: ww, cap: LineCap::Round, dashes: vec![0.0, ww * 2.0], ..Default::default() }
                    };
                    let v = stroke_lines(&p, &stroke, t);
                    let g = Geo::Lines(v.into(), FillRule::NonZero);
                    ops.push(Op::Fill { bbox: geo_bbox(&g), geo: g, paint: PPaint::Solid(s.color.premul()) });
                }
            }
            if clip.is_some() {
                ops.push(Op::PopClip);
            }
        }
        let _ = (inner_rect, inner_r);
    }

    /// Pinta `list` en `target` (BGRA8 premultiplicado, `stride` bytes por fila) solo en `damage`.
    /// Si `damage` esta vacio se repinta todo.
    pub fn render(&self, list: &DisplayList, target: &mut [u8], width: u32, height: u32, stride: usize, damage: &[IRect]) -> RenderStats {
        self.render_part(list, Part::default(), target, width, height, stride, damage)
    }

    /// Como [`Self::render`], con solo una parte de la lista y recolocando algunos grupos.
    #[allow(clippy::too_many_arguments)]
    pub fn render_part(&self, list: &DisplayList, part: Part<'_>, target: &mut [u8], width: u32, height: u32, stride: usize, damage: &[IRect]) -> RenderStats {
        let mut stats = RenderStats::default();
        let (w, h) = (width as i32, height as i32);
        if width == 0 || height == 0 || stride < width as usize * 4 || target.len() < stride * (height as usize - 1) + width as usize * 4 {
            return stats;
        }
        let t0 = Instant::now();
        let mut r = Rasterizer::new(1, 1);
        let ops = self.prepare(list, part, &mut r);
        stats.ops = ops.len();
        stats.prepare_us = t0.elapsed().as_micros() as u64;
        let t1 = Instant::now();
        let full = IRect::new(0, 0, w, h);
        let mut dmg: Vec<IRect> = if damage.is_empty() { vec![full] } else { damage.iter().map(|d| d.intersect(&full)).filter(|d| !d.is_empty()).collect() };
        // Une los rectangulos solapados, salvo que juntos abarquen mucho mas que por separado.
        let size = |r: IRect| i64::from(r.w) * i64::from(r.h);
        let mut merged = true;
        while merged {
            merged = false;
            'o: for i in 0..dmg.len() {
                for j in i + 1..dmg.len() {
                    let u = dmg[i].union(&dmg[j]);
                    if dmg[i].intersects(&dmg[j]) && size(u) <= size(dmg[i]) + size(dmg[j]) {
                        dmg[i] = u;
                        dmg.swap_remove(j);
                        merged = true;
                        break 'o;
                    }
                }
            }
        }
        let mut th = self.options.tile_height.clamp(8, 1024) as i32;
        let mut tw = self.options.tile_width.clamp(16, 4096) as i32;
        // Una capa con filtro se pinta y filtra en cada baldosa con un margen de unas tres `sigma`
        // por lado: con baldosas de 256x32 y `blur(20px)` eso es siete veces su area. Con esos
        // filtros, baldosas del ancho entero y altas en proporcion al margen.
        let reach = ops.iter().map(|o| if let Op::PushLayer { outset, .. } = o { *outset } else { 0 }).max().unwrap_or(0);
        if reach > 0 {
            th = th.max((reach * 4).clamp(8, MAX_FILTER_TILE));
            tw = tw.max(w);
        }
        let bg = list.background.premul();
        let filtered = std::sync::atomic::AtomicU64::new(0);
        // Lo de debajo de cada `backdrop-filter` se pinta y filtra una sola vez para toda la zona
        // dañada (antes, una por baldosa con su margen) y las baldosas lo toman de aqui.
        let backdrops = self.backdrops(&ops, &dmg, full, bg, &filtered);
        // Por debajo de cierta superficie cuesta mas arrancar un hilo que pintar.
        let pixels: i64 = dmg.iter().map(|d| i64::from(d.w) * i64::from(d.h)).sum();
        let threads = self.options.threads.clamp(1, 64).min((pixels / MIN_PIXELS_PER_THREAD) as usize + 1);
        let rows_per_band = th as usize;
        let bands: Vec<(usize, &mut [u8])> = target
            .chunks_mut(stride * rows_per_band)
            .enumerate()
            .filter(|(i, _)| {
                let y0 = *i as i32 * th;
                let band = IRect::new(0, y0, w, th.min(h - y0));
                dmg.iter().any(|d| d.intersects(&band))
            })
            .collect();
        let tiles_done = std::sync::atomic::AtomicUsize::new(0);
        let queue = Mutex::new(bands);
        let work = || {
            let mut sc = Scratch { bounds: full, backdrops: backdrops.clone(), ..Scratch::default() };
            loop {
                let job = queue.lock().ok().and_then(|mut q| q.pop());
                let Some((bi, slice)) = job else { break };
                let y0 = bi as i32 * th;
                let band = IRect::new(0, y0, w, th.min(h - y0));
                for d in &dmg {
                    let area = d.intersect(&band);
                    if area.is_empty() {
                        continue;
                    }
                    let mut x = area.x;
                    while x < area.right() {
                        let tile = IRect::from_ltrb(x, area.y, (x + tw).min(area.right()), area.bottom());
                        render_tile(&ops, slice, (stride, 0, y0), tile, bg, &mut sc, 0);
                        tiles_done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        filtered.fetch_add(std::mem::take(&mut sc.filtered), std::sync::atomic::Ordering::Relaxed);
                        x += tw;
                    }
                }
            }
        };
        in_threads(threads, work);
        stats.tiles = tiles_done.into_inner();
        stats.filtered_px = filtered.into_inner();
        stats.raster_us = t1.elapsed().as_micros() as u64;
        stats
    }

    /// Pinta y filtra lo que queda debajo de cada `backdrop-filter` (fuera de capas) en la zona
    /// dañada, en orden: los posteriores toman de aqui los anteriores.
    fn backdrops(&self, ops: &[Op], dmg: &[IRect], full: IRect, bg: u32, filtered: &std::sync::atomic::AtomicU64) -> Vec<Arc<Cached>> {
        let mut out: Vec<Arc<Cached>> = Vec::new();
        let Some(first) = dmg.first() else { return out };
        // Los que estan fuera de capas, y que parte de cada uno hace falta: la de la zona dañada y,
        // de abajo arriba, la que cae bajo el margen de los que vienen despues.
        let mut layers = 0usize;
        let mut found: Vec<usize> = Vec::new();
        for (index, op) in ops.iter().enumerate() {
            match op {
                Op::PushLayer { .. } => layers += 1,
                Op::PopLayer => layers = layers.saturating_sub(1),
                Op::Backdrop { .. } if layers == 0 => found.push(index),
                _ => {}
            }
        }
        let mut want = dmg.iter().fold(*first, |a, d| a.union(d));
        let mut areas: Vec<(usize, IRect)> = Vec::new();
        for &index in found.iter().rev() {
            let Op::Backdrop { bbox, outset, .. } = &ops[index] else { continue };
            let area = bbox.intersect(&want).intersect(&full);
            if area.is_empty() || areas.len() >= MAX_CACHED_BACKDROPS {
                continue;
            }
            want = want.union(&area.inflate(*outset).intersect(&full));
            areas.push((index, area));
        }
        areas.reverse();
        for (index, area) in areas {
            match &ops[index] {
                Op::Backdrop { filters, outset, .. } => {
                    let region = area.inflate(*outset).intersect(&full);
                    let (w, h) = (region.w.max(0) as usize, region.h.max(0) as usize);
                    if area.is_empty() || w * h > 1 << 24 {
                        continue;
                    }
                    let mut under = vec![0u8; w * h * 4];
                    filtered.fetch_add((w * h) as u64, std::sync::atomic::Ordering::Relaxed);
                    let rows = 32usize;
                    let threads = self.options.threads.clamp(1, 64).min(w * h / MIN_PIXELS_PER_THREAD as usize + 1);
                    let queue = Mutex::new(under.chunks_mut(w * 4 * rows).enumerate().collect::<Vec<_>>());
                    let work = || {
                        let mut sc = Scratch { bounds: full, backdrops: out.clone(), ..Scratch::default() };
                        while let Some((i, slice)) = queue.lock().ok().and_then(|mut q| q.pop()) {
                            let y0 = region.y + (i * rows) as i32;
                            let tile = IRect::new(region.x, y0, region.w, (rows as i32).min(region.bottom() - y0));
                            render_tile(&ops[..index], slice, (w * 4, region.x, y0), tile, bg, &mut sc, 1);
                            filtered.fetch_add(std::mem::take(&mut sc.filtered), std::sync::atomic::Ordering::Relaxed);
                        }
                    };
                    in_threads(threads, work);
                    for f in filters {
                        match *f {
                            Filter::Blur(s) => blend::blur(&mut under, w, h, 4, s),
                            Filter::DropShadow { .. } => {}
                            ref cf => blend::apply_color_filter(&mut under, cf),
                        }
                    }
                    out.push(Arc::new(Cached { index, region, buf: under }));
                }
                _ => continue,
            }
        }
        out
    }
}

fn stroke_lines(path: &Path, stroke: &Stroke, t: &Transform) -> Vec<[f32; 4]> {
    let sc = t.mean_scale().max(1e-3);
    let polys = path.flatten(&Transform::IDENTITY, 0.05 / sc);
    let mut s = stroke.clone();
    // Trazos finisimos: al menos un pixel de dispositivo (como el modo "hairline").
    if s.width * sc < 1.0 && s.width > 0.0 {
        s.width = 1.0 / sc;
    }
    let pg = stroke_polygons(&polys, &s, 0.2 / sc);
    let tp: Vec<Vec<(f32, f32)>> = pg.into_iter().map(|p| p.into_iter().map(|(x, y)| t.apply_xy(x, y)).collect()).collect();
    let mut v = Vec::new();
    poly_lines(&tp, &mut v);
    v
}

#[derive(Default)]
struct Scratch {
    r: Rasterizer,
    cov: Vec<u8>,
    src: Vec<u32>,
    m1: Vec<u8>,
    m2: Vec<u8>,
    /// Superficie entera: fuera de ella no hay nada que filtrar.
    bounds: IRect,
    /// Pixeles repintados aparte para filtrarlos (ver [`RenderStats::filtered_px`]).
    filtered: u64,
    /// Lo de debajo de los `backdrop-filter`, ya filtrado (ver `Renderer::backdrops`).
    backdrops: Vec<Arc<Cached>>,
}

/// Lo que queda debajo del `backdrop-filter` numero `index` de las operaciones, filtrado, en
/// `region`.
struct Cached {
    index: usize,
    region: IRect,
    buf: Vec<u8>,
}

struct Clip {
    scissor: IRect,
    /// Mascara sobre `mregion` (None = todo cubierto dentro del scissor).
    mask: Option<Arc<Vec<u8>>>,
    mregion: IRect,
}

struct Layer {
    buf: Vec<u8>,
    region: IRect,
    opacity: u32,
    blend: BlendMode,
    filters: Vec<Filter>,
    graph: Option<Arc<Graph>>,
    clip_base: usize,
    /// Dentro lleva lo que salio de un filtro: se compone tambien sin atajos.
    steady: bool,
}

/// Superficie actual: (bytes, stride, origen x, origen y).
struct Surf<'a> {
    d: &'a mut [u8],
    stride: usize,
    ox: i32,
    oy: i32,
}

impl Surf<'_> {
    #[inline]
    fn row(&mut self, x: i32, y: i32, len: usize) -> Option<&mut [u8]> {
        let o = (y - self.oy) as usize * self.stride + (x - self.ox) as usize * 4;
        self.d.get_mut(o..o + len * 4)
    }
}

/// Rasteriza una geometria en `region` como mascara completa (region.w * region.h).
fn raster_geo(g: &Geo, region: IRect, r: &mut Rasterizer, out: &mut Vec<u8>) {
    let n = (region.w.max(0) * region.h.max(0)) as usize;
    out.clear();
    out.resize(n, 0);
    if n == 0 {
        return;
    }
    match g {
        Geo::Rect(rc) => {
            let (l, t, rr, b) = (rc.x - region.x as f32, rc.y - region.y as f32, rc.right() - region.x as f32, rc.bottom() - region.y as f32);
            for y in 0..region.h {
                let fy = ((y + 1) as f32).min(b) - (y as f32).max(t);
                if fy <= 0.0 {
                    continue;
                }
                let row = &mut out[(y * region.w) as usize..((y + 1) * region.w) as usize];
                for (x, v) in row.iter_mut().enumerate() {
                    let fx = ((x + 1) as f32).min(rr) - (x as f32).max(l);
                    if fx > 0.0 {
                        *v = (fx.min(1.0) * fy.min(1.0) * 255.0 + 0.5) as u8;
                    }
                }
            }
        }
        Geo::Lines(lines, rule) => {
            r.reset(region.w as usize, region.h as usize);
            let (ox, oy) = (region.x as f32, region.y as f32);
            for s in lines.iter() {
                if s[1].max(s[3]) < oy || s[1].min(s[3]) > oy + region.h as f32 {
                    continue;
                }
                r.line(s[0] - ox, s[1] - oy, s[2] - ox, s[3] - oy);
            }
            r.accumulate(*rule, out, region.w as usize);
        }
    }
}

/// Pinta las filas de `area` con cobertura por fila de una mascara (o completa) y el recorte.
fn emit(surf: &mut Surf, clip: &Clip, area: IRect, mask: Option<(&[u8], IRect)>, paint: &PPaint, sc_cov: &mut Vec<u8>, sc_src: &mut Vec<u32>) {
    let len = area.w as usize;
    for y in area.y..area.bottom() {
        let Some(dst) = surf.row(area.x, y, len) else { continue };
        let mut have_cov = false;
        if let Some((m, mr)) = mask {
            let o = ((y - mr.y) * mr.w + (area.x - mr.x)) as usize;
            let Some(src) = m.get(o..o + len) else { continue };
            sc_cov.clear();
            sc_cov.extend_from_slice(src);
            have_cov = true;
        }
        if let Some(cm) = &clip.mask {
            let o = ((y - clip.mregion.y) * clip.mregion.w + (area.x - clip.mregion.x)) as usize;
            let Some(cmr) = cm.get(o..o + len) else { continue };
            if have_cov {
                mul_mask(sc_cov, cmr);
            } else {
                sc_cov.clear();
                sc_cov.extend_from_slice(cmr);
                have_cov = true;
            }
        }
        if have_cov && sc_cov.iter().all(|&v| v == 0) {
            continue;
        }
        let cov = if have_cov && !sc_cov.iter().all(|&v| v == 255) { Some(&sc_cov[..]) } else { None };
        match paint {
            PPaint::Solid(c) => match cov {
                None => blend_solid(dst, *c),
                Some(cv) => blend_solid_mask(dst, *c, cv),
            },
            p => {
                sc_src.resize(len, 0);
                p.shade(area.x, y, &mut sc_src[..len]);
                blend_row(dst, &sc_src[..len], cov);
            }
        }
    }
}

/// Fondos con filtro anidados que se resuelven; los demas se dejan sin filtrar.
const MAX_BACKDROP_DEPTH: u8 = 2;
/// Alto maximo de las baldosas cuando hay filtros (ver `render_part`).
const MAX_FILTER_TILE: i32 = 256;
/// `backdrop-filter` que se preparan por fotograma; los demas, baldosa a baldosa.
const MAX_CACHED_BACKDROPS: usize = 16;

/// `work` en `threads` hilos, contando el que llama: dibuja como los demas en vez de esperarlos
/// parado, y si el sistema no da mas hilos acaba el solo.
fn in_threads(threads: usize, work: impl Fn() + Copy + Send) {
    if threads <= 1 {
        return work();
    }
    std::thread::scope(|s| {
        for _ in 1..threads {
            if std::thread::Builder::new().spawn_scoped(s, work).is_err() {
                break;
            }
        }
        work();
    });
}

/// Pinta `tile` en `base`, cuyo primer pixel es `origin` (bytes por fila, x, y).
fn render_tile(ops: &[Op], base: &mut [u8], origin: (usize, i32, i32), tile: IRect, bg: u32, sc: &mut Scratch, depth: u8) {
    let (stride, base_x, band_y) = origin;
    // Fondo.
    {
        let mut s = Surf { d: base, stride, ox: base_x, oy: band_y };
        for y in tile.y..tile.bottom() {
            if let Some(row) = s.row(tile.x, y, tile.w as usize) {
                fill_row(row, bg);
            }
        }
    }
    let mut clips: Vec<Clip> = vec![Clip { scissor: tile, mask: None, mregion: tile }];
    let mut layers: Vec<Layer> = Vec::new();
    // Si una capa cae fuera del tile se saltan sus operaciones hasta su cierre.
    let mut skip_depth = 0usize;
    for (index, op) in ops.iter().enumerate() {
        if skip_depth > 0 {
            match op {
                Op::PushLayer { .. } => skip_depth += 1,
                Op::PopLayer => skip_depth -= 1,
                _ => {}
            }
            continue;
        }
        let Some(clip) = clips.last() else { break };
        macro_rules! surf {
            () => {
                match layers.last_mut() {
                    Some(l) => Surf { stride: l.region.w as usize * 4, ox: l.region.x, oy: l.region.y, d: &mut l.buf[..] },
                    None => Surf { d: &mut *base, stride, ox: base_x, oy: band_y },
                }
            };
        }
        match op {
            Op::Fill { geo, paint, bbox } => {
                let area = clip.scissor.intersect(bbox);
                if area.is_empty() {
                    continue;
                }
                let mut s = surf!();
                match geo {
                    Geo::Rect(rc) => {
                        // Camino rapido: interior sin mascaras.
                        let inner =
                            IRect::from_ltrb(rc.x.ceil() as i32, rc.y.ceil() as i32, rc.right().floor() as i32, rc.bottom().floor() as i32).intersect(&area);
                        if clip.mask.is_none() && !inner.is_empty() && inner == area {
                            for y in area.y..area.bottom() {
                                if let Some(dst) = s.row(area.x, y, area.w as usize) {
                                    match paint {
                                        PPaint::Solid(c) => blend_solid(dst, *c),
                                        p => {
                                            sc.src.resize(area.w as usize, 0);
                                            p.shade(area.x, y, &mut sc.src[..area.w as usize]);
                                            blend_row(dst, &sc.src[..area.w as usize], None);
                                        }
                                    }
                                }
                            }
                        } else {
                            let mut m = std::mem::take(&mut sc.m1);
                            raster_geo(geo, area, &mut sc.r, &mut m);
                            emit(&mut s, clip, area, Some((&m, area)), paint, &mut sc.cov, &mut sc.src);
                            sc.m1 = m;
                        }
                    }
                    Geo::Lines(..) => {
                        let mut m = std::mem::take(&mut sc.m1);
                        raster_geo(geo, area, &mut sc.r, &mut m);
                        emit(&mut s, clip, area, Some((&m, area)), paint, &mut sc.cov, &mut sc.src);
                        sc.m1 = m;
                    }
                }
            }
            Op::Masks { items, color, bbox } => {
                if clip.scissor.intersect(bbox).is_empty() {
                    continue;
                }
                let mut s = surf!();
                for (m, x, y) in items {
                    let gr = IRect::new(*x, *y, m.width as i32, m.height as i32);
                    let area = clip.scissor.intersect(&gr);
                    if area.is_empty() {
                        continue;
                    }
                    emit(&mut s, clip, area, Some((&m.data, gr)), &PPaint::Solid(*color), &mut sc.cov, &mut sc.src);
                }
            }
            Op::Bitmaps { items, alpha, bbox } => {
                if clip.scissor.intersect(bbox).is_empty() {
                    continue;
                }
                let mut s = surf!();
                for (bm, x, y) in items {
                    let gr = IRect::new(*x, *y, bm.width as i32, bm.height as i32);
                    let area = clip.scissor.intersect(&gr);
                    if area.is_empty() {
                        continue;
                    }
                    for yy in area.y..area.bottom() {
                        let o = (((yy - gr.y) * gr.w + (area.x - gr.x)) * 4) as usize;
                        let Some(src) = bm.data.get(o..o + area.w as usize * 4) else { continue };
                        let cov = clip.mask.as_ref().and_then(|cm| {
                            let o = ((yy - clip.mregion.y) * clip.mregion.w + (area.x - clip.mregion.x)) as usize;
                            cm.get(o..o + area.w as usize)
                        });
                        if let Some(dst) = s.row(area.x, yy, area.w as usize) {
                            composite_row(dst, src, cov, *alpha, BlendMode::Normal);
                        }
                    }
                }
            }
            Op::Backdrop { geo, bbox, filters, outset } => {
                let area = clip.scissor.intersect(bbox);
                // Dentro de una capa abierta no se conoce aun lo que quedara debajo.
                if area.is_empty() || !layers.is_empty() || depth >= MAX_BACKDROP_DEPTH {
                    continue;
                }
                // Lo anterior, ya filtrado para toda la zona; si no esta, se vuelve a pintar aparte,
                // con margen para el desenfoque.
                let needed = area.inflate(*outset).intersect(&sc.bounds);
                let cached = sc.backdrops.iter().find(|c| c.index == index && c.region.contains(&needed)).cloned();
                let own;
                let (under, region): (&[u8], IRect) = match &cached {
                    Some(c) => (&c.buf, c.region),
                    None => {
                        let region = needed;
                        let (w, h) = (region.w as usize, region.h as usize);
                        if w * h > 1 << 24 {
                            continue;
                        }
                        let mut buf = vec![0u8; w * h * 4];
                        sc.filtered += (w * h) as u64;
                        let mut inner = Scratch { bounds: sc.bounds, backdrops: sc.backdrops.clone(), ..Scratch::default() };
                        render_tile(&ops[..index], &mut buf, (w * 4, region.x, region.y), region, bg, &mut inner, depth + 1);
                        sc.filtered += inner.filtered;
                        for f in filters {
                            match *f {
                                Filter::Blur(s) => blend::blur(&mut buf, w, h, 4, s),
                                Filter::DropShadow { .. } => {}
                                ref cf => blend::apply_color_filter(&mut buf, cf),
                            }
                        }
                        own = buf;
                        (&own, region)
                    }
                };
                let mut m = std::mem::take(&mut sc.m1);
                raster_geo(geo, area, &mut sc.r, &mut m);
                let mut s = surf!();
                let len = area.w as usize;
                for y in area.y..area.bottom() {
                    let o = ((y - area.y) * area.w) as usize;
                    sc.cov.clear();
                    sc.cov.extend_from_slice(&m[o..o + len]);
                    if let Some(cm) = &clip.mask {
                        let o = ((y - clip.mregion.y) * clip.mregion.w + (area.x - clip.mregion.x)) as usize;
                        let Some(row) = cm.get(o..o + len) else { continue };
                        mul_mask(&mut sc.cov, row);
                    }
                    let from = (((y - region.y) * region.w + (area.x - region.x)) * 4) as usize;
                    if let Some(dst) = s.row(area.x, y, len) {
                        composite_row_steady(dst, &under[from..from + len * 4], Some(&sc.cov), 255, BlendMode::Normal);
                    }
                }
                sc.m1 = m;
            }
            Op::Shadow(sh, bbox) => {
                let area = clip.scissor.intersect(bbox);
                if area.is_empty() {
                    continue;
                }
                let m = (3.0 * sh.sigma).ceil() as i32 + 1;
                let ext = area.inflate(m);
                let mut shape = std::mem::take(&mut sc.m1);
                raster_geo(&sh.shape, ext, &mut sc.r, &mut shape);
                if sh.sigma > 0.0 {
                    blend::blur(&mut shape, ext.w as usize, ext.h as usize, 1, sh.sigma);
                }
                let mut boxm = std::mem::take(&mut sc.m2);
                raster_geo(&sh.boxg, area, &mut sc.r, &mut boxm);
                // Cobertura final sobre `area`.
                for y in 0..area.h {
                    for x in 0..area.w {
                        let sv = shape[((y + m) * ext.w + x + m) as usize] as u32;
                        let bv = boxm[(y * area.w + x) as usize] as u32;
                        boxm[(y * area.w + x) as usize] = if sh.inset { (bv * (255 - sv) / 255) as u8 } else { (sv * (255 - bv) / 255) as u8 };
                    }
                }
                let mut s = surf!();
                emit(&mut s, clip, area, Some((&boxm, area)), &PPaint::Solid(sh.color), &mut sc.cov, &mut sc.src);
                sc.m1 = shape;
                sc.m2 = boxm;
            }
            Op::PushClip(geo, bbox) => {
                let parent = clip;
                let mut scissor = parent.scissor.intersect(bbox);
                let aligned = match geo {
                    Geo::Rect(r) => [r.x, r.y, r.right(), r.bottom()].iter().all(|v| (v - v.round()).abs() < 1e-3),
                    _ => false,
                };
                if aligned {
                    if let Geo::Rect(r) = geo {
                        scissor = parent.scissor.intersect(&r.round_out());
                    }
                    let c = Clip { scissor, mask: parent.mask.clone(), mregion: parent.mregion };
                    clips.push(c);
                } else if scissor.is_empty() {
                    clips.push(Clip { scissor, mask: None, mregion: scissor });
                } else {
                    let mut m = Vec::new();
                    raster_geo(geo, scissor, &mut sc.r, &mut m);
                    if let Some(pm) = &parent.mask {
                        for y in 0..scissor.h {
                            let o = ((scissor.y + y - parent.mregion.y) * parent.mregion.w + (scissor.x - parent.mregion.x)) as usize;
                            if let Some(pr) = pm.get(o..o + scissor.w as usize) {
                                mul_mask(&mut m[(y * scissor.w) as usize..((y + 1) * scissor.w) as usize], pr);
                            }
                        }
                    }
                    clips.push(Clip { scissor, mask: Some(Arc::new(m)), mregion: scissor });
                }
            }
            Op::PopClip => {
                let base_len = layers.last().map(|l| l.clip_base + 1).unwrap_or(1);
                if clips.len() > base_len {
                    clips.pop();
                }
            }
            Op::PushLayer { opacity, blend: bm, filters, outset, graph } => {
                let mut region = clip.scissor.inflate(*outset);
                let mut graph = graph.as_ref();
                if let Some(g) = graph {
                    // Nada sale de la region del filtro, ni entra de fuera de ella.
                    let inside = region.intersect(&geo_bbox(&rect_geo(g.region, &Transform::IDENTITY)));
                    if g.fits(inside) {
                        region = inside;
                        sc.filtered += inside.w.max(0) as u64 * inside.h.max(0) as u64 * g.steps.len() as u64;
                    } else {
                        // No cabe en los topes: se pinta sin filtrar.
                        region = clip.scissor;
                        graph = None;
                    }
                }
                if clip.scissor.is_empty() || region.is_empty() || region.w as i64 * region.h as i64 > 1 << 26 {
                    skip_depth = 1;
                    continue;
                }
                let buf = vec![0u8; (region.w * region.h * 4) as usize];
                if !filters.is_empty() {
                    sc.filtered += (region.w * region.h) as u64;
                }
                let clip_base = clips.len();
                clips.push(Clip { scissor: region, mask: None, mregion: region });
                layers.push(Layer { buf, region, opacity: *opacity, blend: *bm, filters: filters.clone(), graph: graph.cloned(), clip_base, steady: false });
            }
            Op::PopLayer => {
                let Some(mut l) = layers.pop() else { continue };
                clips.truncate(l.clip_base);
                let (w, h) = (l.region.w as usize, l.region.h as usize);
                if let Some(g) = &l.graph {
                    l.buf = g.run(std::mem::take(&mut l.buf), l.region);
                }
                for f in &l.filters {
                    match *f {
                        Filter::Blur(s) => blend::blur(&mut l.buf, w, h, 4, s),
                        Filter::DropShadow { offset, blur, color } => {
                            let mut a: Vec<u8> = l.buf.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
                            blend::blur(&mut a, w, h, 1, blur);
                            let c = color.premul().to_le_bytes();
                            let (ox, oy) = (offset.x.round() as i32, offset.y.round() as i32);
                            let mut out = vec![0u8; w * h * 4];
                            for y in 0..h as i32 {
                                for x in 0..w as i32 {
                                    let (sx, sy) = (x - ox, y - oy);
                                    if sx < 0 || sy < 0 || sx >= w as i32 || sy >= h as i32 {
                                        continue;
                                    }
                                    let av = a[(sy as usize) * w + sx as usize] as u32;
                                    let o = (y as usize * w + x as usize) * 4;
                                    for k in 0..4 {
                                        out[o + k] = ((c[k] as u32 * av + 127) / 255) as u8;
                                    }
                                }
                            }
                            for (orow, srow) in out.chunks_exact_mut(w * 4).zip(l.buf.chunks_exact(w * 4)) {
                                composite_row_steady(orow, srow, None, 255, BlendMode::Normal);
                            }
                            l.buf = out;
                        }
                        ref cf => blend::apply_color_filter(&mut l.buf, cf),
                    }
                }
                // Lo que sale de un filtro, y las capas que lo contienen, se componen sin saltarse
                // lo transparente: su alfa puede decir lo que habia dentro.
                let steady = l.steady || l.graph.is_some() || !l.filters.is_empty();
                if let Some(below) = layers.last_mut() {
                    below.steady |= steady;
                }
                let Some(parent) = clips.last() else { break };
                let area = parent.scissor.intersect(&l.region);
                if area.is_empty() || l.opacity == 0 {
                    continue;
                }
                let row = if steady { composite_row_steady } else { composite_row };
                let mut s = surf!();
                for y in area.y..area.bottom() {
                    let o = (((y - l.region.y) * l.region.w + (area.x - l.region.x)) * 4) as usize;
                    let src = &l.buf[o..o + area.w as usize * 4];
                    let cov = parent.mask.as_ref().and_then(|cm| {
                        let o = ((y - parent.mregion.y) * parent.mregion.w + (area.x - parent.mregion.x)) as usize;
                        cm.get(o..o + area.w as usize)
                    });
                    if let Some(dst) = s.row(area.x, y, area.w as usize) {
                        row(dst, src, cov, l.opacity, l.blend);
                    }
                }
            }
        }
    }
}

/// Desplaza el contenido de `area` (dx, dy) reutilizando pixeles. Devuelve las zonas expuestas
/// que hay que repintar.
pub fn scroll(target: &mut [u8], width: u32, height: u32, stride: usize, area: IRect, dx: i32, dy: i32) -> Vec<IRect> {
    let full = IRect::new(0, 0, width as i32, height as i32);
    let a = area.intersect(&full);
    if a.is_empty() || (dx == 0 && dy == 0) {
        return Vec::new();
    }
    if dx.abs() >= a.w || dy.abs() >= a.h || target.len() < stride * height as usize {
        return vec![a];
    }
    let src = IRect::from_ltrb(a.x.max(a.x - dx), a.y.max(a.y - dy), a.right().min(a.right() - dx), a.bottom().min(a.bottom() - dy));
    let rowlen = src.w as usize * 4;
    let mv = |y: i32, target: &mut [u8]| {
        let so = y as usize * stride + src.x as usize * 4;
        let d = (y + dy) as usize * stride + (src.x + dx) as usize * 4;
        target.copy_within(so..so + rowlen, d);
    };
    if dy > 0 {
        for y in (src.y..src.bottom()).rev() {
            mv(y, target);
        }
    } else {
        for y in src.y..src.bottom() {
            mv(y, target);
        }
    }
    let mut exposed = Vec::new();
    if dy > 0 {
        exposed.push(IRect::from_ltrb(a.x, a.y, a.right(), a.y + dy));
    } else if dy < 0 {
        exposed.push(IRect::from_ltrb(a.x, a.bottom() + dy, a.right(), a.bottom()));
    }
    if dx > 0 {
        exposed.push(IRect::from_ltrb(a.x, a.y, a.x + dx, a.bottom()));
    } else if dx < 0 {
        exposed.push(IRect::from_ltrb(a.right() + dx, a.y, a.right(), a.bottom()));
    }
    exposed
}
