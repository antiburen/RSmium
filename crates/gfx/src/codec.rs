//! Formato binario propio de la display list (little-endian). La decodificacion trata la
//! entrada como hostil: valida cada indice, numero, enumerado y el equilibrio de pilas, y
//! nunca reserva memoria segun un tamano declarado sin comprobar antes que caben los bytes.

use crate::geom::{Color, Point, Rect, Transform};
use crate::list::*;
use crate::path::{LineCap, LineJoin, MAX_DASHES, Path, Radii, Stroke, Verb};
use rsm_text::Font;
use rsm_text::raster::FillRule;
use std::sync::Arc;

const MAGIC: &[u8; 4] = b"RSDL";
const VERSION: u32 = 1;
/// Limites de decodificacion.
pub const MAX_ITEMS: usize = 1 << 22;
pub const MAX_FONTS: usize = 4096;
pub const MAX_IMAGES: usize = 4096;
pub const MAX_STOPS: usize = 256;
pub const MAX_FILTERS: usize = 32;
/// Valor absoluto maximo de una coordenada.
pub const MAX_COORD: f32 = 1.0e7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    Truncated,
    BadMagic,
    BadVersion,
    BadValue,
    BadIndex,
    Unbalanced,
    TooLarge,
    MissingFont,
}

struct W(Vec<u8>);
impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn color(&mut self, c: Color) {
        self.0.extend_from_slice(&[c.r, c.g, c.b, c.a]);
    }
    fn rect(&mut self, r: &Rect) {
        for v in [r.x, r.y, r.w, r.h] {
            self.f(v);
        }
    }
    fn radii(&mut self, r: &Radii) {
        for (x, y) in r.0 {
            self.f(x);
            self.f(y);
        }
    }
    fn t(&mut self, t: &Transform) {
        for v in [t.a, t.b, t.c, t.d, t.e, t.f] {
            self.f(v);
        }
    }
    fn path(&mut self, p: &Path) {
        self.u32(p.verbs.len() as u32);
        for v in &p.verbs {
            self.u8(*v as u8);
        }
        for pt in &p.points {
            self.f(pt.x);
            self.f(pt.y);
        }
    }
    fn paint(&mut self, p: &Paint) {
        match p {
            Paint::Solid(c) => {
                self.u8(0);
                self.color(*c);
            }
            Paint::Gradient(g) => {
                self.u8(1);
                match g.kind {
                    GradientKind::Linear { start, end } => {
                        self.u8(0);
                        for v in [start.x, start.y, end.x, end.y] {
                            self.f(v);
                        }
                    }
                    GradientKind::Radial { c0, r0, c1, r1 } => {
                        self.u8(1);
                        for v in [c0.x, c0.y, r0, c1.x, c1.y, r1] {
                            self.f(v);
                        }
                    }
                    GradientKind::Conic { center, start_angle, end_angle } => {
                        self.u8(2);
                        for v in [center.x, center.y, start_angle, end_angle] {
                            self.f(v);
                        }
                    }
                }
                self.u8(g.spread as u8);
                self.t(&g.transform);
                self.u16(g.stops.len().min(MAX_STOPS) as u16);
                for (p, c) in g.stops.iter().take(MAX_STOPS) {
                    self.f(*p);
                    self.color(*c);
                }
            }
        }
    }
}

/// Serializa una display list.
pub fn encode(list: &DisplayList) -> Vec<u8> {
    let mut w = W(Vec::with_capacity(64 + list.items.len() * 24));
    w.0.extend_from_slice(MAGIC);
    w.u32(VERSION);
    w.color(list.background);
    w.u32(list.fonts.len() as u32);
    w.u32(list.images.len() as u32);
    w.u32(list.items.len() as u32);
    for f in &list.fonts {
        w.u64(f.key());
    }
    for i in &list.images {
        w.u32(i.width);
        w.u32(i.height);
        w.0.extend_from_slice(&i.data);
    }
    for it in &list.items {
        match it {
            Item::Rect { rect, paint } => {
                w.u8(0);
                w.rect(rect);
                w.paint(paint);
            }
            Item::RoundedRect { rect, radii, paint } => {
                w.u8(1);
                w.rect(rect);
                w.radii(radii);
                w.paint(paint);
            }
            Item::Border { rect, radii, sides } => {
                w.u8(2);
                w.rect(rect);
                w.radii(radii);
                for s in sides {
                    w.f(s.width);
                    w.color(s.color);
                    w.u8(s.style as u8);
                }
            }
            Item::FillPath { path, rule, paint } => {
                w.u8(3);
                w.path(path);
                w.u8(*rule as u8);
                w.paint(paint);
            }
            Item::StrokePath { path, stroke, paint } => {
                w.u8(4);
                w.path(path);
                w.f(stroke.width);
                w.u8(stroke.cap as u8);
                w.u8(stroke.join as u8);
                w.f(stroke.miter_limit);
                w.u16(stroke.dashes.len().min(MAX_DASHES) as u16);
                for d in stroke.dashes.iter().take(MAX_DASHES) {
                    w.f(*d);
                }
                w.f(stroke.dash_offset);
                w.paint(paint);
            }
            Item::Image { image, dest, src, quality } => {
                w.u8(5);
                w.u32(image.0);
                w.rect(dest);
                w.rect(src);
                w.u8(*quality as u8);
            }
            Item::Glyphs { font, size, color, bold, italic, glyphs } => {
                w.u8(6);
                w.u32(font.0);
                w.f(*size);
                w.color(*color);
                w.u8(*bold as u8 | (*italic as u8) << 1);
                w.u32(glyphs.len() as u32);
                for g in glyphs.iter() {
                    w.u16(g.id);
                    w.f(g.x);
                    w.f(g.y);
                }
            }
            Item::BoxShadow { rect, radii, offset, blur, spread, color, inset } => {
                w.u8(7);
                w.rect(rect);
                w.radii(radii);
                w.f(offset.x);
                w.f(offset.y);
                w.f(*blur);
                w.f(*spread);
                w.color(*color);
                w.u8(*inset as u8);
            }
            Item::PushClipRect(r) => {
                w.u8(8);
                w.rect(r);
            }
            Item::PushClipRoundedRect(r, radii) => {
                w.u8(9);
                w.rect(r);
                w.radii(radii);
            }
            Item::PushClipPath(p, rule) => {
                w.u8(10);
                w.path(p);
                w.u8(*rule as u8);
            }
            Item::PopClip => w.u8(11),
            Item::PushTransform(t) => {
                w.u8(12);
                w.t(t);
            }
            Item::PopTransform => w.u8(13),
            Item::PushLayer { filters, .. } | Item::Backdrop { filters, .. } => {
                match it {
                    Item::PushLayer { opacity, blend, .. } => {
                        w.u8(14);
                        w.f(*opacity);
                        w.u8(*blend as u8);
                    }
                    Item::Backdrop { rect, radii, .. } => {
                        w.u8(16);
                        w.rect(rect);
                        w.radii(radii);
                    }
                    _ => {}
                }
                w.u8(filters.len().min(MAX_FILTERS) as u8);
                for f in filters.iter().take(MAX_FILTERS) {
                    match *f {
                        Filter::Blur(s) => {
                            w.u8(0);
                            w.f(s);
                        }
                        Filter::DropShadow { offset, blur, color } => {
                            w.u8(1);
                            w.f(offset.x);
                            w.f(offset.y);
                            w.f(blur);
                            w.color(color);
                        }
                        Filter::Brightness(v) => {
                            w.u8(2);
                            w.f(v);
                        }
                        Filter::Contrast(v) => {
                            w.u8(3);
                            w.f(v);
                        }
                        Filter::Grayscale(v) => {
                            w.u8(4);
                            w.f(v);
                        }
                        Filter::HueRotate(v) => {
                            w.u8(5);
                            w.f(v);
                        }
                        Filter::Invert(v) => {
                            w.u8(6);
                            w.f(v);
                        }
                        Filter::Opacity(v) => {
                            w.u8(7);
                            w.f(v);
                        }
                        Filter::Saturate(v) => {
                            w.u8(8);
                            w.f(v);
                        }
                        Filter::Sepia(v) => {
                            w.u8(9);
                            w.f(v);
                        }
                        Filter::LuminanceToAlpha => w.u8(10),
                    }
                }
            }
            Item::PopLayer => w.u8(15),
        }
    }
    w.0
}

struct R<'a> {
    d: &'a [u8],
    p: usize,
}

type Res<T> = Result<T, DecodeError>;

impl<'a> R<'a> {
    fn left(&self) -> usize {
        self.d.len() - self.p
    }
    fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let s = self.d.get(self.p..self.p.checked_add(n).ok_or(DecodeError::Truncated)?).ok_or(DecodeError::Truncated)?;
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Res<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Res<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Res<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Res<u64> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }
    fn f(&mut self) -> Res<f32> {
        let v = f32::from_bits(self.u32()?);
        if v.is_finite() && v.abs() <= MAX_COORD { Ok(v) } else { Err(DecodeError::BadValue) }
    }
    fn color(&mut self) -> Res<Color> {
        let b = self.take(4)?;
        Ok(Color::rgba(b[0], b[1], b[2], b[3]))
    }
    fn rect(&mut self) -> Res<Rect> {
        Ok(Rect::new(self.f()?, self.f()?, self.f()?, self.f()?))
    }
    fn radii(&mut self) -> Res<Radii> {
        let mut r = [(0.0, 0.0); 4];
        for c in &mut r {
            *c = (self.f()?, self.f()?);
        }
        Ok(Radii(r))
    }
    fn t(&mut self) -> Res<Transform> {
        Ok(Transform::new(self.f()?, self.f()?, self.f()?, self.f()?, self.f()?, self.f()?))
    }
    fn rule(&mut self) -> Res<FillRule> {
        match self.u8()? {
            0 => Ok(FillRule::NonZero),
            1 => Ok(FillRule::EvenOdd),
            _ => Err(DecodeError::BadValue),
        }
    }
    fn path(&mut self) -> Res<Path> {
        let n = self.u32()? as usize;
        if n > self.left() {
            return Err(DecodeError::Truncated);
        }
        let mut verbs = Vec::with_capacity(n);
        let mut np = 0usize;
        for _ in 0..n {
            let v = match self.u8()? {
                0 => Verb::Move,
                1 => Verb::Line,
                2 => Verb::Quad,
                3 => Verb::Cubic,
                4 => Verb::Close,
                _ => return Err(DecodeError::BadValue),
            };
            np += v.points();
            verbs.push(v);
        }
        if np.checked_mul(8).is_none_or(|b| b > self.left()) {
            return Err(DecodeError::Truncated);
        }
        let mut points = Vec::with_capacity(np);
        for _ in 0..np {
            points.push(Point::new(self.f()?, self.f()?));
        }
        let p = Path { verbs, points };
        if !p.is_valid() {
            return Err(DecodeError::BadValue);
        }
        Ok(p)
    }
    fn paint(&mut self) -> Res<Paint> {
        match self.u8()? {
            0 => Ok(Paint::Solid(self.color()?)),
            1 => {
                let kind = match self.u8()? {
                    0 => GradientKind::Linear { start: Point::new(self.f()?, self.f()?), end: Point::new(self.f()?, self.f()?) },
                    1 => {
                        let c0 = Point::new(self.f()?, self.f()?);
                        let r0 = self.f()?;
                        let c1 = Point::new(self.f()?, self.f()?);
                        let r1 = self.f()?;
                        if r0 < 0.0 || r1 < 0.0 {
                            return Err(DecodeError::BadValue);
                        }
                        GradientKind::Radial { c0, r0, c1, r1 }
                    }
                    2 => GradientKind::Conic { center: Point::new(self.f()?, self.f()?), start_angle: self.f()?, end_angle: self.f()? },
                    _ => return Err(DecodeError::BadValue),
                };
                let spread = match self.u8()? {
                    0 => Spread::Pad,
                    1 => Spread::Repeat,
                    2 => Spread::Reflect,
                    _ => return Err(DecodeError::BadValue),
                };
                let transform = self.t()?;
                let n = self.u16()? as usize;
                if n > MAX_STOPS {
                    return Err(DecodeError::TooLarge);
                }
                let mut stops = Vec::with_capacity(n.min(self.left() / 8));
                for _ in 0..n {
                    stops.push((self.f()?, self.color()?));
                }
                Ok(Paint::Gradient(Arc::new(Gradient { kind, stops, spread, transform })))
            }
            _ => Err(DecodeError::BadValue),
        }
    }
}

fn border_style(v: u8) -> Res<BorderStyle> {
    use BorderStyle::*;
    [None, Hidden, Dotted, Dashed, Solid, Double, Groove, Ridge, Inset, Outset].get(v as usize).copied().ok_or(DecodeError::BadValue)
}

/// Decodifica validando todo. `fonts` resuelve claves de fuente a fuentes abiertas.
pub fn decode(data: &[u8], fonts: &dyn Fn(u64) -> Option<Font>) -> Result<DisplayList, DecodeError> {
    let mut r = R { d: data, p: 0 };
    if r.take(4)? != MAGIC {
        return Err(DecodeError::BadMagic);
    }
    if r.u32()? != VERSION {
        return Err(DecodeError::BadVersion);
    }
    let background = r.color()?;
    let nf = r.u32()? as usize;
    let ni = r.u32()? as usize;
    let nitems = r.u32()? as usize;
    if nf > MAX_FONTS || ni > MAX_IMAGES || nitems > MAX_ITEMS {
        return Err(DecodeError::TooLarge);
    }
    if nf * 8 + ni * 8 + nitems > r.left() {
        return Err(DecodeError::Truncated);
    }
    let mut list = DisplayList { background, ..Default::default() };
    for _ in 0..nf {
        let k = r.u64()?;
        list.fonts.push(fonts(k).ok_or(DecodeError::MissingFont)?);
    }
    for _ in 0..ni {
        let w = r.u32()?;
        let h = r.u32()?;
        if w == 0 || h == 0 || w > crate::MAX_IMAGE_DIM || h > crate::MAX_IMAGE_DIM {
            return Err(DecodeError::BadValue);
        }
        let n = (w as usize).checked_mul(h as usize).and_then(|v| v.checked_mul(4)).ok_or(DecodeError::TooLarge)?;
        if n > r.left() {
            return Err(DecodeError::Truncated);
        }
        let px = r.take(n)?.to_vec();
        list.images.push(Image::new(w, h, px).ok_or(DecodeError::BadValue)?);
    }
    let mut stack: Vec<u8> = Vec::new();
    list.items.reserve(nitems.min(r.left()));
    for _ in 0..nitems {
        let tag = r.u8()?;
        let it = match tag {
            0 => Item::Rect { rect: r.rect()?, paint: r.paint()? },
            1 => Item::RoundedRect { rect: r.rect()?, radii: r.radii()?, paint: r.paint()? },
            2 => {
                let rect = r.rect()?;
                let radii = r.radii()?;
                let mut sides = [BorderSide::default(); 4];
                for s in &mut sides {
                    s.width = r.f()?;
                    s.color = r.color()?;
                    s.style = border_style(r.u8()?)?;
                }
                Item::Border { rect, radii, sides }
            }
            3 => {
                let path = r.path()?;
                let rule = r.rule()?;
                Item::FillPath { path: Arc::new(path), rule, paint: r.paint()? }
            }
            4 => {
                let path = r.path()?;
                let width = r.f()?;
                let cap = match r.u8()? {
                    0 => LineCap::Butt,
                    1 => LineCap::Round,
                    2 => LineCap::Square,
                    _ => return Err(DecodeError::BadValue),
                };
                let join = match r.u8()? {
                    0 => LineJoin::Miter,
                    1 => LineJoin::Round,
                    2 => LineJoin::Bevel,
                    _ => return Err(DecodeError::BadValue),
                };
                let miter_limit = r.f()?;
                let nd = r.u16()? as usize;
                if nd > MAX_DASHES {
                    return Err(DecodeError::TooLarge);
                }
                let mut dashes = Vec::with_capacity(nd);
                for _ in 0..nd {
                    dashes.push(r.f()?);
                }
                let dash_offset = r.f()?;
                if width < 0.0 {
                    return Err(DecodeError::BadValue);
                }
                let stroke = Stroke { width, cap, join, miter_limit, dashes, dash_offset };
                Item::StrokePath { path: Arc::new(path), stroke: Arc::new(stroke), paint: r.paint()? }
            }
            5 => {
                let id = r.u32()?;
                if id as usize >= list.images.len() {
                    return Err(DecodeError::BadIndex);
                }
                let dest = r.rect()?;
                let src = r.rect()?;
                let quality = match r.u8()? {
                    0 => ImageQuality::Pixelated,
                    1 => ImageQuality::Low,
                    2 => ImageQuality::High,
                    _ => return Err(DecodeError::BadValue),
                };
                Item::Image { image: ImageId(id), dest, src, quality }
            }
            6 => {
                let font = r.u32()?;
                if font as usize >= list.fonts.len() {
                    return Err(DecodeError::BadIndex);
                }
                let size = r.f()?;
                let color = r.color()?;
                let fl = r.u8()?;
                if fl > 3 || size.is_nan() || size <= 0.0 {
                    return Err(DecodeError::BadValue);
                }
                let n = r.u32()? as usize;
                if n.checked_mul(10).is_none_or(|b| b > r.left()) {
                    return Err(DecodeError::Truncated);
                }
                let mut gl = Vec::with_capacity(n);
                for _ in 0..n {
                    gl.push(GlyphInstance { id: r.u16()?, x: r.f()?, y: r.f()? });
                }
                Item::Glyphs { font: FontId(font), size, color, bold: fl & 1 != 0, italic: fl & 2 != 0, glyphs: gl.into() }
            }
            7 => {
                let rect = r.rect()?;
                let radii = r.radii()?;
                let offset = Point::new(r.f()?, r.f()?);
                let blur = r.f()?;
                let spread = r.f()?;
                let color = r.color()?;
                let inset = match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(DecodeError::BadValue),
                };
                if blur < 0.0 {
                    return Err(DecodeError::BadValue);
                }
                Item::BoxShadow { rect, radii, offset, blur, spread, color, inset }
            }
            8 => Item::PushClipRect(r.rect()?),
            9 => Item::PushClipRoundedRect(r.rect()?, r.radii()?),
            10 => {
                let p = r.path()?;
                Item::PushClipPath(Arc::new(p), r.rule()?)
            }
            11 => Item::PopClip,
            12 => Item::PushTransform(r.t()?),
            13 => Item::PopTransform,
            tag @ (14 | 16) => {
                let layer = if tag == 14 { Some((r.f()?, *BlendMode::ALL.get(r.u8()? as usize).ok_or(DecodeError::BadValue)?)) } else { None };
                let area = if tag == 16 { Some((r.rect()?, r.radii()?)) } else { None };
                let nf = r.u8()? as usize;
                if nf > MAX_FILTERS {
                    return Err(DecodeError::TooLarge);
                }
                let mut filters = Vec::with_capacity(nf);
                for _ in 0..nf {
                    let f = match r.u8()? {
                        0 => Filter::Blur(r.f()?.max(0.0)),
                        1 => Filter::DropShadow { offset: Point::new(r.f()?, r.f()?), blur: r.f()?.max(0.0), color: r.color()? },
                        2 => Filter::Brightness(r.f()?),
                        3 => Filter::Contrast(r.f()?),
                        4 => Filter::Grayscale(r.f()?),
                        5 => Filter::HueRotate(r.f()?),
                        6 => Filter::Invert(r.f()?),
                        7 => Filter::Opacity(r.f()?),
                        8 => Filter::Saturate(r.f()?),
                        9 => Filter::Sepia(r.f()?),
                        10 => Filter::LuminanceToAlpha,
                        _ => return Err(DecodeError::BadValue),
                    };
                    filters.push(f);
                }
                match (layer, area) {
                    (Some((opacity, blend)), _) => Item::PushLayer { opacity, blend, filters },
                    (None, Some((rect, radii))) => Item::Backdrop { rect, radii, filters },
                    (None, None) => return Err(DecodeError::BadValue),
                }
            }
            15 => Item::PopLayer,
            _ => return Err(DecodeError::BadValue),
        };
        // Pilas: cada cierre debe corresponder con la ultima apertura.
        let (open, close) = match &it {
            Item::PushClipRect(_) | Item::PushClipRoundedRect(..) | Item::PushClipPath(..) => (Some(0u8), None),
            Item::PushTransform(_) => (Some(1), None),
            Item::PushLayer { .. } => (Some(2), None),
            Item::PopClip => (None, Some(0u8)),
            Item::PopTransform => (None, Some(1)),
            Item::PopLayer => (None, Some(2)),
            _ => (None, None),
        };
        if let Some(k) = open {
            stack.push(k);
        }
        if let Some(k) = close
            && stack.pop() != Some(k)
        {
            return Err(DecodeError::Unbalanced);
        }
        if stack.len() > crate::render::MAX_STACK {
            return Err(DecodeError::TooLarge);
        }
        list.items.push(it);
    }
    if !stack.is_empty() {
        return Err(DecodeError::Unbalanced);
    }
    if r.left() != 0 {
        return Err(DecodeError::BadValue);
    }
    Ok(list)
}
