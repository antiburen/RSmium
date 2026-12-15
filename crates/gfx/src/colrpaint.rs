//! Glifos de color (COLR v0/v1): pintor que rasteriza el grafo de pintura a un mapa BGRA
//! premultiplicado y cache de esos mapas con presupuesto.

use crate::blend::{blend_px, mul_mask};
use crate::geom::{Color, Point, Transform};
use crate::list::{BlendMode, Gradient, GradientKind, Spread};
use crate::paint::{PGradient, scale_px};
use rsm_text::font::colr::{self, Brush, ColorPainter, CompositeMode, Extend};
use rsm_text::font::{BBox, Font};
use rsm_text::raster::{FillRule, OutlineRaster, Rasterizer};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Lado maximo de un mapa de glifo de color.
const MAX_BITMAP: u32 = 512;

/// Mapa BGRA premultiplicado de un glifo de color.
#[derive(Debug, Clone)]
pub struct ColorBitmap {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

struct Painter<'a> {
    font: &'a Font,
    w: usize,
    h: usize,
    transforms: Vec<Transform>,
    clips: Vec<Vec<u8>>,
    layers: Vec<(Vec<u8>, CompositeMode)>,
    buf: Vec<u8>,
    r: Rasterizer,
}

impl Painter<'_> {
    fn ctm(&self) -> Transform {
        *self.transforms.last().unwrap_or(&Transform::IDENTITY)
    }
}

fn to_color(c: [f32; 4]) -> Color {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    Color::rgba(q(c[0]), q(c[1]), q(c[2]), q(c[3]))
}

fn spread(e: Extend) -> Spread {
    match e {
        Extend::Pad => Spread::Pad,
        Extend::Repeat => Spread::Repeat,
        Extend::Reflect => Spread::Reflect,
    }
}

fn composite(mode: CompositeMode, s: [f32; 4], d: [f32; 4]) -> [f32; 4] {
    use CompositeMode::*;
    let (sa, da) = (s[3], d[3]);
    let pd = |fs: f32, fd: f32| [0, 1, 2, 3].map(|k| s[k] * fs + d[k] * fd);
    match mode {
        Clear => [0.0; 4],
        Src => s,
        Dest => d,
        SrcOver => pd(1.0, 1.0 - sa),
        DestOver => pd(1.0 - da, 1.0),
        SrcIn => pd(da, 0.0),
        DestIn => pd(0.0, sa),
        SrcOut => pd(1.0 - da, 0.0),
        DestOut => pd(0.0, 1.0 - sa),
        SrcAtop => pd(da, 1.0 - sa),
        DestAtop => pd(1.0 - da, sa),
        Xor => pd(1.0 - da, 1.0 - sa),
        Plus => [0, 1, 2, 3].map(|k| (s[k] + d[k]).min(1.0)),
        m => {
            let bm = match m {
                Screen => BlendMode::Screen,
                Overlay => BlendMode::Overlay,
                Darken => BlendMode::Darken,
                Lighten => BlendMode::Lighten,
                ColorDodge => BlendMode::ColorDodge,
                ColorBurn => BlendMode::ColorBurn,
                HardLight => BlendMode::HardLight,
                SoftLight => BlendMode::SoftLight,
                Difference => BlendMode::Difference,
                Exclusion => BlendMode::Exclusion,
                Multiply => BlendMode::Multiply,
                Hue => BlendMode::Hue,
                Saturation => BlendMode::Saturation,
                Color => BlendMode::Color,
                _ => BlendMode::Luminosity,
            };
            blend_px(bm, s, d)
        }
    }
}

impl ColorPainter for Painter<'_> {
    fn push_transform(&mut self, m: [f32; 6]) {
        if self.transforms.len() < 64 {
            let t = self.ctm().pre(&Transform::new(m[0], m[1], m[2], m[3], m[4], m[5]));
            self.transforms.push(if t.is_finite() { t } else { self.ctm() });
        } else {
            self.transforms.push(self.ctm());
        }
    }
    fn pop_transform(&mut self) {
        if self.transforms.len() > 1 {
            self.transforms.pop();
        }
    }
    fn push_clip_glyph(&mut self, gid: u16) {
        let t = self.ctm();
        self.r.reset(self.w, self.h);
        {
            let mut sink = OutlineRaster::new(&mut self.r, [t.a, t.b, t.c, t.d, t.e, t.f]);
            self.font.outline(gid, &mut sink);
        }
        let mut m = vec![0u8; self.w * self.h];
        self.r.accumulate(FillRule::NonZero, &mut m, self.w);
        if let Some(p) = self.clips.last() {
            mul_mask(&mut m, p);
        }
        self.clips.push(m);
    }
    fn push_clip_box(&mut self, b: BBox) {
        let t = self.ctm();
        self.r.reset(self.w, self.h);
        let p = [(b.x_min, b.y_min), (b.x_max, b.y_min), (b.x_max, b.y_max), (b.x_min, b.y_max)].map(|(x, y)| t.apply_xy(x, y));
        for i in 0..4 {
            let (a, c) = (p[i], p[(i + 1) % 4]);
            self.r.line(a.0, a.1, c.0, c.1);
        }
        let mut m = vec![0u8; self.w * self.h];
        self.r.accumulate(FillRule::NonZero, &mut m, self.w);
        if let Some(pm) = self.clips.last() {
            mul_mask(&mut m, pm);
        }
        self.clips.push(m);
    }
    fn pop_clip(&mut self) {
        self.clips.pop();
    }
    fn paint(&mut self, brush: &Brush) {
        let t = self.ctm();
        let shader: Option<PGradient> = match brush {
            Brush::Solid(_) => None,
            Brush::Linear { p0, p1, p2, stops, extend } => {
                // Proyeccion de p1 sobre la normal de p0->p2 (especificacion COLRv1).
                let d = (p2.0 - p0.0, p2.1 - p0.1);
                let n = (d.1, -d.0);
                let nn = n.0 * n.0 + n.1 * n.1;
                let e = if nn > 1e-9 {
                    let k = ((p1.0 - p0.0) * n.0 + (p1.1 - p0.1) * n.1) / nn;
                    (p0.0 + n.0 * k, p0.1 + n.1 * k)
                } else {
                    *p1
                };
                let g = Gradient {
                    kind: GradientKind::Linear { start: Point::new(p0.0, p0.1), end: Point::new(e.0, e.1) },
                    stops: stops.iter().map(|s| (s.offset, to_color(s.color))).collect(),
                    spread: spread(*extend),
                    transform: Transform::IDENTITY,
                };
                norm_stops(g, &t)
            }
            Brush::Radial { c0, r0, c1, r1, stops, extend } => {
                let g = Gradient {
                    kind: GradientKind::Radial { c0: Point::new(c0.0, c0.1), r0: *r0, c1: Point::new(c1.0, c1.1), r1: *r1 },
                    stops: stops.iter().map(|s| (s.offset, to_color(s.color))).collect(),
                    spread: spread(*extend),
                    transform: Transform::IDENTITY,
                };
                norm_stops(g, &t)
            }
            Brush::Sweep { center, start, end, stops, extend } => {
                // COLR: antihorario desde +x con y arriba; aqui 0 arriba y horario sobre y abajo
                // medido en el espacio del gradiente (y arriba) equivale a sumar 90 grados.
                let g = Gradient {
                    kind: GradientKind::Conic { center: Point::new(center.0, center.1), start_angle: start + 90.0, end_angle: end + 90.0 },
                    stops: stops.iter().map(|s| (s.offset, to_color(s.color))).collect(),
                    spread: spread(*extend),
                    transform: Transform::IDENTITY,
                };
                norm_stops(g, &t)
            }
        };
        let solid = if let Brush::Solid(c) = brush { Some(to_color(*c).premul()) } else { None };
        let mut row = vec![0u32; self.w];
        let clip = self.clips.last();
        for y in 0..self.h {
            match (&shader, solid) {
                (Some(g), _) => g.shade(0, y as i32, &mut row),
                (None, Some(c)) => row.iter_mut().for_each(|v| *v = c),
                _ => return,
            }
            let dst = &mut self.buf[y * self.w * 4..(y + 1) * self.w * 4];
            for x in 0..self.w {
                let cov = clip.map(|m| m[y * self.w + x] as u32).unwrap_or(255);
                if cov == 0 {
                    continue;
                }
                let s = scale_px(row[x], cov).to_le_bytes();
                let d = &mut dst[x * 4..x * 4 + 4];
                let inv = 255 - s[3] as u32;
                for k in 0..4 {
                    d[k] = (s[k] as u32 + (d[k] as u32 * inv + 127) / 255).min(255) as u8;
                }
            }
        }
    }
    fn push_layer(&mut self, mode: CompositeMode) {
        if self.layers.len() >= 32 {
            self.layers.push((Vec::new(), mode));
            return;
        }
        let prev = std::mem::replace(&mut self.buf, vec![0u8; self.w * self.h * 4]);
        self.layers.push((prev, mode));
    }
    fn pop_layer(&mut self) {
        let Some((mut below, mode)) = self.layers.pop() else { return };
        if below.is_empty() {
            return;
        }
        for (d, s) in below.as_chunks_mut::<4>().0.iter_mut().zip(self.buf.as_chunks::<4>().0.iter()) {
            let sf = [0, 1, 2, 3].map(|k| s[k] as f32 / 255.0);
            let df = [0, 1, 2, 3].map(|k| d[k] as f32 / 255.0);
            let r = composite(mode, sf, df);
            for k in 0..4 {
                d[k] = (r[k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
        self.buf = below;
    }
}

/// Los offsets de COLR pueden salir de [0,1]; se normalizan reescalando la geometria.
fn norm_stops(mut g: Gradient, t: &Transform) -> Option<PGradient> {
    if g.stops.is_empty() {
        return None;
    }
    let lo = g.stops.iter().map(|s| s.0).fold(f32::MAX, f32::min);
    let hi = g.stops.iter().map(|s| s.0).fold(f32::MIN, f32::max);
    if (lo < 0.0 || hi > 1.0) && hi > lo {
        let span = hi - lo;
        for s in &mut g.stops {
            s.0 = (s.0 - lo) / span;
        }
        g.kind = match g.kind {
            GradientKind::Linear { start, end } => {
                let d = (end.x - start.x, end.y - start.y);
                GradientKind::Linear { start: Point::new(start.x + d.0 * lo, start.y + d.1 * lo), end: Point::new(start.x + d.0 * hi, start.y + d.1 * hi) }
            }
            GradientKind::Radial { c0, r0, c1, r1 } => {
                let at = |f: f32| (Point::new(c0.x + (c1.x - c0.x) * f, c0.y + (c1.y - c0.y) * f), r0 + (r1 - r0) * f);
                let (a, ra) = at(lo);
                let (b, rb) = at(hi);
                GradientKind::Radial { c0: a, r0: ra.max(0.0), c1: b, r1: rb.max(0.0) }
            }
            GradientKind::Conic { center, start_angle, end_angle } => {
                let sp = end_angle - start_angle;
                GradientKind::Conic { center, start_angle: start_angle + sp * lo, end_angle: start_angle + sp * hi }
            }
        };
    }
    PGradient::new(&g, t)
}

/// Rasteriza un glifo de color a `size` px por em.
pub fn render_color_glyph(font: &Font, gid: u16, size: f32, fg: Color) -> Option<ColorBitmap> {
    let b = colr::color_glyph_bounds(font, gid)?;
    let s = size / font.units_per_em() as f32;
    let l = (b.x_min * s).floor() as i32 - 1;
    let r = (b.x_max * s).ceil() as i32 + 1;
    let t = (-b.y_max * s).floor() as i32 - 1;
    let bt = (-b.y_min * s).ceil() as i32 + 1;
    let (w, h) = ((r - l).max(1) as u32, (bt - t).max(1) as u32);
    if w > MAX_BITMAP || h > MAX_BITMAP {
        return None;
    }
    let base = Transform::new(s, 0.0, 0.0, -s, -l as f32, -t as f32);
    let mut p = Painter {
        font,
        w: w as usize,
        h: h as usize,
        transforms: vec![base],
        clips: Vec::new(),
        layers: Vec::new(),
        buf: vec![0u8; (w * h * 4) as usize],
        r: Rasterizer::new(w as usize, h as usize),
    };
    let fgf = [fg.r as f32 / 255.0, fg.g as f32 / 255.0, fg.b as f32 / 255.0, fg.a as f32 / 255.0];
    if !font.paint_color_glyph(gid, 0, fgf, &mut p) {
        return None;
    }
    while !p.layers.is_empty() {
        p.pop_layer();
    }
    Some(ColorBitmap { left: l, top: t, width: w, height: h, data: p.buf })
}

type Key = (u64, u16, u32, u32);

struct Inner {
    map: HashMap<Key, (Option<Arc<ColorBitmap>>, u64)>,
    bytes: usize,
    clock: u64,
}

/// Cache de mapas de glifos de color con presupuesto en bytes.
pub struct ColorGlyphCache {
    inner: Mutex<Inner>,
    budget: usize,
}

impl ColorGlyphCache {
    pub fn new(budget: usize) -> ColorGlyphCache {
        ColorGlyphCache { inner: Mutex::new(Inner { map: HashMap::new(), bytes: 0, clock: 0 }), budget }
    }
    pub fn get(&self, font: &Font, gid: u16, size: f32, fg: Color) -> Option<Arc<ColorBitmap>> {
        let key = (font.key(), gid, (size * 16.0).round() as u32, u32::from_le_bytes([fg.r, fg.g, fg.b, fg.a]));
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.clock += 1;
            let c = g.clock;
            if let Some(e) = g.map.get_mut(&key) {
                e.1 = c;
                return e.0.clone();
            }
        }
        let bm = render_color_glyph(font, gid, key.2 as f32 / 16.0, fg).map(Arc::new);
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let sz = bm.as_ref().map(|b| b.data.len()).unwrap_or(0) + 64;
        g.bytes += sz;
        g.clock += 1;
        let c = g.clock;
        if let Some(old) = g.map.insert(key, (bm.clone(), c)) {
            g.bytes -= old.0.as_ref().map(|b| b.data.len()).unwrap_or(0) + 64;
        }
        if g.bytes > self.budget {
            let target = self.budget * 3 / 4;
            let mut v: Vec<(u64, Key)> = g.map.iter().map(|(k, e)| (e.1, *k)).collect();
            v.sort_unstable_by_key(|x| x.0);
            for (_, k) in v {
                if g.bytes <= target {
                    break;
                }
                if let Some(e) = g.map.remove(&k) {
                    g.bytes -= e.0.as_ref().map(|b| b.data.len()).unwrap_or(0) + 64;
                }
            }
        }
        bm
    }
    pub fn bytes(&self) -> usize {
        self.inner.lock().map(|g| g.bytes).unwrap_or(0)
    }
}
