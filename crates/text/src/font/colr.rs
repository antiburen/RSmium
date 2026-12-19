//! Glifos de color COLR v0 y v1 con paletas CPAL. Se recorre el grafo de pintura y se
//! emiten ordenes a un `ColorPainter` (implementado por el rasterizador grafico).
//! Las variaciones de COLR v1 (formatos Var*) se leen con sus valores por defecto.

use super::reader::*;
use super::{BBox, BBoxSink, Font};

/// Profundidad maxima del grafo de pintura.
const MAX_DEPTH: u32 = 64;
/// Maximo de nodos de pintura visitados por glifo.
const MAX_PAINTS: u32 = 10_000;
/// Maximo de paradas en una linea de color.
const MAX_STOPS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extend {
    Pad,
    Repeat,
    Reflect,
}

/// Color RGBA no premultiplicado, componentes 0..1.
pub type Rgba = [f32; 4];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorStop {
    pub offset: f32,
    pub color: Rgba,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Brush {
    Solid(Rgba),
    /// p0, p1 y p2 segun COLRv1 (p2 define la rotacion).
    Linear {
        p0: (f32, f32),
        p1: (f32, f32),
        p2: (f32, f32),
        stops: Vec<ColorStop>,
        extend: Extend,
    },
    Radial {
        c0: (f32, f32),
        r0: f32,
        c1: (f32, f32),
        r1: f32,
        stops: Vec<ColorStop>,
        extend: Extend,
    },
    /// Angulos en grados, en sentido antihorario con y hacia arriba.
    Sweep {
        center: (f32, f32),
        start: f32,
        end: f32,
        stops: Vec<ColorStop>,
        extend: Extend,
    },
}

/// Modos de composicion de COLRv1 (mismos indices que la especificacion).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositeMode {
    Clear,
    Src,
    Dest,
    SrcOver,
    DestOver,
    SrcIn,
    DestIn,
    SrcOut,
    DestOut,
    SrcAtop,
    DestAtop,
    Xor,
    Plus,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Multiply,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl CompositeMode {
    fn from_u8(v: u8) -> CompositeMode {
        use CompositeMode::*;
        const ALL: [CompositeMode; 28] = [
            Clear, Src, Dest, SrcOver, DestOver, SrcIn, DestIn, SrcOut, DestOut, SrcAtop, DestAtop, Xor, Plus, Screen, Overlay, Darken, Lighten, ColorDodge,
            ColorBurn, HardLight, SoftLight, Difference, Exclusion, Multiply, Hue, Saturation, Color, Luminosity,
        ];
        ALL.get(v as usize).copied().unwrap_or(SrcOver)
    }
}

/// Receptor de ordenes de pintura en unidades de fuente (y hacia arriba).
pub trait ColorPainter {
    /// Matriz [xx, yx, xy, yy, dx, dy]: x' = xx*x + xy*y + dx, y' = yx*x + yy*y + dy.
    fn push_transform(&mut self, m: [f32; 6]);
    fn pop_transform(&mut self);
    fn push_clip_glyph(&mut self, gid: u16);
    fn push_clip_box(&mut self, b: BBox);
    fn pop_clip(&mut self);
    /// Rellena la region de recorte actual.
    fn paint(&mut self, brush: &Brush);
    fn push_layer(&mut self, mode: CompositeMode);
    fn pop_layer(&mut self);
}

fn palette_color(font: &Font, palette: u16, idx: u16, alpha: f32, fg: Rgba) -> Rgba {
    if idx == 0xFFFF {
        return [fg[0], fg[1], fg[2], fg[3] * alpha];
    }
    let Some(c) = font.t(b"CPAL") else { return [0.0, 0.0, 0.0, alpha] };
    let get = || -> Option<Rgba> {
        let entries = u16_at(c, 2)?;
        let npal = u16_at(c, 4)?;
        let recs = u32_at(c, 8)? as usize;
        let pal = if palette < npal { palette } else { 0 };
        let first = u16_at(c, 12 + pal as usize * 2)? as usize;
        if idx >= entries {
            return None;
        }
        let r = recs + (first + idx as usize) * 4;
        let (b, g, rr, a) = (u8_at(c, r)?, u8_at(c, r + 1)?, u8_at(c, r + 2)?, u8_at(c, r + 3)?);
        Some([rr as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0 * alpha])
    };
    get().unwrap_or([0.0, 0.0, 0.0, alpha])
}

fn v1_base_paint(c: &[u8], gid: u16) -> Option<usize> {
    if u16_at(c, 0)? < 1 {
        return None;
    }
    let bl = off32(c, 0, 14)?;
    let n = u32_at(c, bl)? as usize;
    let (mut lo, mut hi) = (0usize, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let r = bl + 4 + mid * 6;
        let g = u16_at(c, r)?;
        if gid < g {
            hi = mid;
        } else if gid > g {
            lo = mid + 1;
        } else {
            return off32(c, bl, r + 2);
        }
    }
    None
}

fn v0_layers(c: &[u8], gid: u16) -> Option<(usize, usize)> {
    let n = u16_at(c, 2)? as usize;
    let base = u32_at(c, 4)? as usize;
    let (mut lo, mut hi) = (0usize, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let r = base + mid * 6;
        let g = u16_at(c, r)?;
        if gid < g {
            hi = mid;
        } else if gid > g {
            lo = mid + 1;
        } else {
            let first = u16_at(c, r + 2)? as usize;
            let count = u16_at(c, r + 4)? as usize;
            return Some((first, count));
        }
    }
    None
}

pub(crate) fn has_glyph(c: &[u8], gid: u16) -> bool {
    v1_base_paint(c, gid).is_some() || v0_layers(c, gid).is_some_and(|l| l.1 > 0)
}

/// Caja de recorte declarada en ClipList (COLRv1).
pub fn clip_box(font: &Font, gid: u16) -> Option<BBox> {
    let c = font.t(b"COLR")?;
    if u16_at(c, 0)? < 1 {
        return None;
    }
    let cl = off32(c, 0, 22)?;
    let n = u32_at(c, cl + 1)? as usize;
    for i in 0..n.min(65536) {
        let r = cl + 5 + i * 7;
        let s = u16_at(c, r)?;
        let e = u16_at(c, r + 2)?;
        if gid >= s && gid <= e {
            let b = cl + u24_at(c, r + 4)? as usize;
            return Some(BBox {
                x_min: i16_at(c, b + 1)? as f32,
                y_min: i16_at(c, b + 3)? as f32,
                x_max: i16_at(c, b + 5)? as f32,
                y_max: i16_at(c, b + 7)? as f32,
            });
        }
        if s > gid {
            break;
        }
    }
    None
}

pub(crate) fn paint(font: &Font, gid: u16, palette: u16, fg: Rgba, p: &mut dyn ColorPainter) -> bool {
    let Some(c) = font.t(b"COLR") else { return false };
    if let Some(po) = v1_base_paint(c, gid) {
        let mut w = Walker { font, c, palette, fg, budget: MAX_PAINTS, stack: Vec::new() };
        let clip = clip_box(font, gid);
        if let Some(b) = clip {
            p.push_clip_box(b);
        }
        let ok = w.paint(po, p, 0).is_some();
        if clip.is_some() {
            p.pop_clip();
        }
        return ok;
    }
    let Some((first, count)) = v0_layers(c, gid) else { return false };
    let Some(lr) = u32_at(c, 8) else { return false };
    let Some(nl) = u16_at(c, 12) else { return false };
    for k in 0..count.min(1024) {
        let li = first + k;
        if li >= nl as usize {
            return false;
        }
        let r = lr as usize + li * 4;
        let (Some(lg), Some(pi)) = (u16_at(c, r), u16_at(c, r + 2)) else { return false };
        p.push_clip_glyph(lg);
        p.paint(&Brush::Solid(palette_color(font, palette, pi, 1.0, fg)));
        p.pop_clip();
    }
    true
}

struct Walker<'a> {
    font: &'a Font,
    c: &'a [u8],
    palette: u16,
    fg: Rgba,
    budget: u32,
    stack: Vec<usize>,
}

impl Walker<'_> {
    fn color_line(&self, at: usize, var: bool) -> Option<(Vec<ColorStop>, Extend)> {
        let c = self.c;
        let ext = match u8_at(c, at)? {
            1 => Extend::Repeat,
            2 => Extend::Reflect,
            _ => Extend::Pad,
        };
        let n = u16_at(c, at + 1)? as usize;
        let sz = if var { 10 } else { 6 };
        let mut stops = Vec::with_capacity(n.min(MAX_STOPS));
        for i in 0..n.min(MAX_STOPS) {
            let r = at + 3 + i * sz;
            let off = f2dot14_at(c, r)?;
            let pi = u16_at(c, r + 2)?;
            let a = f2dot14_at(c, r + 4)?;
            stops.push(ColorStop { offset: off, color: palette_color(self.font, self.palette, pi, a, self.fg) });
        }
        stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Some((stops, ext))
    }

    fn paint(&mut self, o: usize, p: &mut dyn ColorPainter, depth: u32) -> Option<()> {
        if depth > MAX_DEPTH || self.budget == 0 || self.stack.contains(&o) {
            return None;
        }
        self.budget -= 1;
        self.stack.push(o);
        let r = self.paint_inner(o, p, depth);
        self.stack.pop();
        r
    }

    fn child(&mut self, o: usize, at: usize, p: &mut dyn ColorPainter, depth: u32) -> Option<()> {
        let off = u24_at(self.c, at)? as usize;
        if off == 0 {
            return None;
        }
        self.paint(o + off, p, depth + 1)
    }

    fn with_transform(&mut self, o: usize, m: [f32; 6], p: &mut dyn ColorPainter, depth: u32) -> Option<()> {
        p.push_transform(m);
        let r = self.child(o, o + 1, p, depth);
        p.pop_transform();
        r
    }

    fn paint_inner(&mut self, o: usize, p: &mut dyn ColorPainter, depth: u32) -> Option<()> {
        let c = self.c;
        let fmt = u8_at(c, o)?;
        let fw = |at: usize| i16_at(c, at).map(|v| v as f32);
        match fmt {
            1 => {
                let n = u8_at(c, o + 1)? as usize;
                let first = u32_at(c, o + 2)? as usize;
                let ll = off32(c, 0, 18)?;
                let total = u32_at(c, ll)? as usize;
                for k in 0..n {
                    let i = first + k;
                    if i >= total {
                        return None;
                    }
                    let po = off32(c, ll, ll + 4 + i * 4)?;
                    self.paint(po, p, depth + 1)?;
                }
                Some(())
            }
            2 | 3 => {
                let pi = u16_at(c, o + 1)?;
                let a = f2dot14_at(c, o + 3)?;
                p.paint(&Brush::Solid(palette_color(self.font, self.palette, pi, a, self.fg)));
                Some(())
            }
            4 | 5 => {
                let cl = o + u24_at(c, o + 1)? as usize;
                let (stops, extend) = self.color_line(cl, fmt == 5)?;
                let v = [fw(o + 4)?, fw(o + 6)?, fw(o + 8)?, fw(o + 10)?, fw(o + 12)?, fw(o + 14)?];
                p.paint(&Brush::Linear { p0: (v[0], v[1]), p1: (v[2], v[3]), p2: (v[4], v[5]), stops, extend });
                Some(())
            }
            6 | 7 => {
                let cl = o + u24_at(c, o + 1)? as usize;
                let (stops, extend) = self.color_line(cl, fmt == 7)?;
                let x0 = fw(o + 4)?;
                let y0 = fw(o + 6)?;
                let r0 = u16_at(c, o + 8)? as f32;
                let x1 = fw(o + 10)?;
                let y1 = fw(o + 12)?;
                let r1 = u16_at(c, o + 14)? as f32;
                p.paint(&Brush::Radial { c0: (x0, y0), r0, c1: (x1, y1), r1, stops, extend });
                Some(())
            }
            8 | 9 => {
                let cl = o + u24_at(c, o + 1)? as usize;
                let (stops, extend) = self.color_line(cl, fmt == 9)?;
                let cx = fw(o + 4)?;
                let cy = fw(o + 6)?;
                let s = f2dot14_at(c, o + 8)? * 180.0;
                let e = f2dot14_at(c, o + 10)? * 180.0;
                p.paint(&Brush::Sweep { center: (cx, cy), start: s, end: e, stops, extend });
                Some(())
            }
            10 => {
                let g = u16_at(c, o + 4)?;
                p.push_clip_glyph(g);
                let r = self.child(o, o + 1, p, depth);
                p.pop_clip();
                r
            }
            11 => {
                let g = u16_at(c, o + 1)?;
                let po = v1_base_paint(c, g)?;
                self.paint(po, p, depth + 1)
            }
            12 | 13 => {
                let t = o + u24_at(c, o + 4)? as usize;
                let m = [fixed_at(c, t)?, fixed_at(c, t + 4)?, fixed_at(c, t + 8)?, fixed_at(c, t + 12)?, fixed_at(c, t + 16)?, fixed_at(c, t + 20)?];
                self.with_transform(o, m, p, depth)
            }
            14 | 15 => {
                let m = [1.0, 0.0, 0.0, 1.0, fw(o + 4)?, fw(o + 6)?];
                self.with_transform(o, m, p, depth)
            }
            16..=23 => {
                let (sx, sy, center) = match fmt {
                    16 | 17 => (f2dot14_at(c, o + 4)?, f2dot14_at(c, o + 6)?, None),
                    18 | 19 => (f2dot14_at(c, o + 4)?, f2dot14_at(c, o + 6)?, Some((fw(o + 8)?, fw(o + 10)?))),
                    20 | 21 => {
                        let s = f2dot14_at(c, o + 4)?;
                        (s, s, None)
                    }
                    _ => {
                        let s = f2dot14_at(c, o + 4)?;
                        (s, s, Some((fw(o + 6)?, fw(o + 8)?)))
                    }
                };
                let m = around([sx, 0.0, 0.0, sy, 0.0, 0.0], center);
                self.with_transform(o, m, p, depth)
            }
            24..=27 => {
                let a = f2dot14_at(c, o + 4)? * core::f32::consts::PI;
                let center = if fmt >= 26 { Some((fw(o + 6)?, fw(o + 8)?)) } else { None };
                let (s, co) = a.sin_cos();
                let m = around([co, s, -s, co, 0.0, 0.0], center);
                self.with_transform(o, m, p, depth)
            }
            28..=31 => {
                let ax = f2dot14_at(c, o + 4)? * core::f32::consts::PI;
                let ay = f2dot14_at(c, o + 6)? * core::f32::consts::PI;
                let center = if fmt >= 30 { Some((fw(o + 8)?, fw(o + 10)?)) } else { None };
                let m = around([1.0, ay.tan(), -ax.tan(), 1.0, 0.0, 0.0], center);
                self.with_transform(o, m, p, depth)
            }
            32 => {
                let mode = CompositeMode::from_u8(u8_at(c, o + 4)?);
                p.push_layer(CompositeMode::SrcOver);
                let b = self.child(o, o + 5, p, depth);
                p.push_layer(mode);
                let s = self.child(o, o + 1, p, depth);
                p.pop_layer();
                p.pop_layer();
                b.and(s)
            }
            _ => None,
        }
    }
}

fn around(m: [f32; 6], center: Option<(f32, f32)>) -> [f32; 6] {
    match center {
        None => m,
        Some((cx, cy)) => {
            // T(c) * M * T(-c)
            let [a, b, c, d, _, _] = m;
            [a, b, c, d, cx - (a * cx + c * cy), cy - (b * cx + d * cy)]
        }
    }
}

/// Pintor que solo calcula la caja (en unidades de fuente) de un glifo de color.
pub struct BoundsPainter<'a> {
    font: &'a Font,
    transforms: Vec<[f32; 6]>,
    pub bbox: Option<BBox>,
}

impl<'a> BoundsPainter<'a> {
    pub fn new(font: &'a Font) -> Self {
        BoundsPainter { font, transforms: vec![[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]], bbox: None }
    }
}

pub fn mul(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    // a * b (b se aplica primero)
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

impl ColorPainter for BoundsPainter<'_> {
    fn push_transform(&mut self, m: [f32; 6]) {
        let top = *self.transforms.last().unwrap_or(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        if self.transforms.len() < 128 {
            self.transforms.push(mul(top, m));
        }
    }
    fn pop_transform(&mut self) {
        if self.transforms.len() > 1 {
            self.transforms.pop();
        }
    }
    fn push_clip_glyph(&mut self, gid: u16) {
        let mut s = BBoxSink::default();
        if !self.font.outline(gid, &mut s) {
            return;
        }
        let Some(b) = s.bbox else { return };
        let m = *self.transforms.last().unwrap_or(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        for (x, y) in [(b.x_min, b.y_min), (b.x_max, b.y_min), (b.x_min, b.y_max), (b.x_max, b.y_max)] {
            let tx = m[0] * x + m[2] * y + m[4];
            let ty = m[1] * x + m[3] * y + m[5];
            match &mut self.bbox {
                None => self.bbox = Some(BBox { x_min: tx, y_min: ty, x_max: tx, y_max: ty }),
                Some(bb) => {
                    bb.x_min = bb.x_min.min(tx);
                    bb.y_min = bb.y_min.min(ty);
                    bb.x_max = bb.x_max.max(tx);
                    bb.y_max = bb.y_max.max(ty);
                }
            }
        }
    }
    fn push_clip_box(&mut self, _b: BBox) {}
    fn pop_clip(&mut self) {}
    fn paint(&mut self, _brush: &Brush) {}
    fn push_layer(&mut self, _mode: CompositeMode) {}
    fn pop_layer(&mut self) {}
}

/// Caja de un glifo de color en unidades de fuente.
pub fn color_glyph_bounds(font: &Font, gid: u16) -> Option<BBox> {
    if let Some(b) = clip_box(font, gid) {
        return Some(b);
    }
    let mut bp = BoundsPainter::new(font);
    if !font.paint_color_glyph(gid, 0, [0.0, 0.0, 0.0, 1.0], &mut bp) {
        return None;
    }
    bp.bbox
}
