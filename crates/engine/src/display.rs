//! Grabacion de la display list y calculo de la zona que cambio respecto a la anterior.
//!
//! De cada orden de dibujo se guarda una huella de su aspecto, independiente de su posicion,
//! ademas de donde esta y que ocupa. Asi, tras desplazar la pagina, lo que solo se movio con
//! ella no se vuelve a pintar.

use rsm_gfx::{
    BlendMode, BorderSide, Builder, Color, DisplayList, FillRule, Filter, GlyphInstance, IRect, Image, ImageQuality, Item, Paint, Path, Point, Radii, Rect, Stroke,
    Transform,
};
use rsm_text::{Font, Synthesis};
use std::sync::Arc;

/// Distancia a la que se busca de nuevo la coincidencia entre dos listas.
const LOOKAHEAD: usize = 48;
/// Zonas separadas como mucho.
const MAX_ZONES: usize = 12;

#[derive(Clone, Copy)]
pub(crate) struct Hash(u64);

impl Hash {
    pub fn new(tag: u32) -> Self {
        let mut h = Self(0x9e37_79b9_7f4a_7c15);
        h.u(tag);
        h
    }
    pub fn u(&mut self, v: u32) -> &mut Self {
        self.0 = (self.0 ^ u64::from(v)).wrapping_mul(0x0100_0000_01b3).rotate_left(23) ^ 0x5bd1_e995;
        self
    }
    pub fn l(&mut self, v: u64) -> &mut Self {
        self.u(v as u32).u((v >> 32) as u32)
    }
    /// Medidas en dieciseisavos de pixel.
    pub fn f(&mut self, v: f32) -> &mut Self {
        self.u((v * 16.0).round() as i32 as u32)
    }
    /// Factores sin unidades.
    pub fn k(&mut self, v: f32) -> &mut Self {
        self.u((v * 4096.0).round() as i32 as u32)
    }
    pub fn c(&mut self, c: Color) -> &mut Self {
        self.u(u32::from_le_bytes([c.r, c.g, c.b, c.a]))
    }
    fn size(&mut self, r: &Rect) -> &mut Self {
        self.f(r.w).f(r.h)
    }
    fn radii(&mut self, r: &Radii) -> &mut Self {
        for (x, y) in r.0 {
            self.f(x).f(y);
        }
        self
    }
    fn path(&mut self, p: &Path, o: Point) -> &mut Self {
        self.u(p.verbs.len() as u32);
        for q in &p.points {
            self.f(q.x - o.x).f(q.y - o.y);
        }
        self
    }
    fn paint(&mut self, p: &Paint, o: Point) -> &mut Self {
        match p {
            Paint::Solid(c) => self.c(*c),
            Paint::Gradient(g) => {
                use rsm_gfx::list::GradientKind as K;
                // El origen del gradiente se desplaza con la caja salvo que este fijo.
                let t = &g.transform;
                let at = |x: f32, y: f32| {
                    let (x, y) = t.apply_xy(x, y);
                    (x - o.x, y - o.y)
                };
                let v = match g.kind {
                    K::Linear { start, end } => [at(start.x, start.y), at(end.x, end.y), (0.0, 0.0)],
                    K::Radial { c0, r0, c1, r1 } => [at(c0.x, c0.y), at(c1.x + r1, c1.y), (r0, 0.0)],
                    K::Conic { center, start_angle, end_angle } => [at(center.x, center.y), (start_angle, end_angle), (0.0, 0.0)],
                };
                for (x, y) in v {
                    self.f(x).f(y);
                }
                self.k(t.a).k(t.b).k(t.c).k(t.d).u(g.spread as u32);
                for (p, c) in &g.stops {
                    self.k(*p).c(*c);
                }
                self
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Mark {
    hash: u64,
    /// Posicion en el dispositivo del punto al que se refiere la huella.
    at: (f32, f32),
    bounds: IRect,
}

struct Clip {
    hash: u64,
    at: (f32, f32),
    /// Recorte efectivo en el dispositivo, con los anteriores.
    bounds: Rect,
}

struct Layer {
    hash: u64,
    /// Cuanto se extiende el contenido por los filtros.
    outset: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Open {
    Clip,
    Transform,
    Layer,
    /// Los dos anteriores se cierran juntos.
    Joined,
}

pub(crate) struct Recorder {
    b: Builder,
    marks: Vec<Mark>,
    transforms: Vec<Transform>,
    clips: Vec<Clip>,
    layers: Vec<Layer>,
    stack: Vec<Open>,
    view: Rect,
}

/// Lista terminada con sus marcas.
pub(crate) struct Recorded {
    pub list: Arc<DisplayList>,
    pub marks: Vec<Mark>,
}

impl Recorder {
    pub fn new(width: f32, height: f32, background: Color) -> Self {
        Self {
            b: Builder::new().with_background(background),
            marks: Vec::new(),
            transforms: vec![Transform::IDENTITY],
            clips: Vec::new(),
            layers: Vec::new(),
            stack: Vec::new(),
            view: Rect::new(0.0, 0.0, width, height),
        }
    }

    fn ctm(&self) -> Transform {
        self.transforms.last().copied().unwrap_or(Transform::IDENTITY)
    }

    /// Sin transformaciones abiertas las coordenadas son las del dispositivo.
    pub fn plain(&self) -> bool {
        self.transforms.len() == 1
    }

    fn limit(&self) -> Rect {
        let r = self.clips.last().map_or(self.view, |c| c.bounds);
        let o: f32 = self.layers.iter().map(|l| l.outset).sum();
        if o > 0.0 { r.inflate(o, o) } else { r }
    }

    /// Algo de `r` puede llegar a verse.
    pub fn visible(&self, r: &Rect) -> bool {
        let d = self.ctm().map_rect(r);
        let l = self.limit();
        d.x < l.right() && d.right() > l.x && d.y < l.bottom() && d.bottom() > l.y
    }

    /// Parte de `r` que puede verse, si no hay transformaciones.
    pub fn clip_to_view(&self, r: &Rect) -> Rect {
        if self.plain() { r.intersect(&self.limit()) } else { *r }
    }

    /// Anade la marca de una orden que ocupa `r` en las coordenadas actuales.
    fn mark(&mut self, mut h: Hash, r: &Rect) -> bool {
        if !r.is_finite() || !self.visible(r) {
            return false;
        }
        let t = self.ctm();
        let at = t.apply_xy(r.x, r.y);
        h.k(t.a).k(t.b).k(t.c).k(t.d);
        for c in &self.clips {
            h.l(c.hash).f(c.at.0 - at.0).f(c.at.1 - at.1);
        }
        for l in &self.layers {
            h.l(l.hash);
        }
        let o: f32 = self.layers.iter().map(|l| l.outset).sum();
        let d = t.map_rect(r).inflate(o, o);
        let limit = self.clips.last().map_or(self.view, |c| c.bounds);
        let d = d.intersect(&if o > 0.0 { limit.inflate(o, o) } else { limit }).intersect(&self.view);
        self.marks.push(Mark { hash: h.0, at, bounds: d.round_out().inflate(1) });
        true
    }

    pub fn rect(&mut self, r: Rect, p: impl Into<Paint>) {
        self.rounded_rect(r, Radii::default(), p);
    }

    pub fn rounded_rect(&mut self, r: Rect, radii: Radii, p: impl Into<Paint>) {
        let p = p.into();
        if matches!(p, Paint::Solid(c) if c.a == 0) || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let mut h = Hash::new(1);
        h.size(&r).radii(&radii).paint(&p, Point::new(r.x, r.y));
        if self.mark(h, &r) {
            self.b.rounded_rect(r, radii, p);
        }
    }

    pub fn border(&mut self, r: Rect, radii: Radii, sides: [BorderSide; 4]) {
        let mut h = Hash::new(2);
        h.size(&r).radii(&radii);
        for s in &sides {
            h.f(s.width).c(s.color).u(s.style as u32);
        }
        if self.mark(h, &r) {
            self.b.border(r, radii, sides);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn shadow(&mut self, r: Rect, radii: Radii, offset: Point, blur: f32, spread: f32, color: Color, inset: bool) {
        if color.a == 0 {
            return;
        }
        let mut h = Hash::new(3);
        h.size(&r).radii(&radii).f(offset.x).f(offset.y).f(blur).f(spread).c(color).u(u32::from(inset));
        let e = if inset { 0.0 } else { blur * 1.5 + spread.max(0.0) + 1.0 };
        let area = if inset { r } else { r.union(&r.translate(offset.x, offset.y)).inflate(e, e) };
        if self.mark(h, &area) {
            self.b.box_shadow(r, radii, offset, blur, spread, color, inset);
        }
    }

    pub fn glyphs(&mut self, font: &Font, size: f32, synthesis: Synthesis, color: Color, glyphs: Vec<GlyphInstance>, area: Rect) {
        if color.a == 0 || glyphs.is_empty() || !self.visible(&area) {
            return;
        }
        let mut h = Hash::new(4);
        h.l(font.key()).f(size).c(color).u(u32::from(synthesis.bold) | u32::from(synthesis.italic) << 1);
        for g in &glyphs {
            h.u(u32::from(g.id)).f(g.x - area.x).f(g.y - area.y);
        }
        if self.mark(h, &area) {
            let font = self.b.font(font);
            self.b.push(Item::Glyphs { font, size, color, bold: synthesis.bold, italic: synthesis.italic, glyphs: glyphs.into() });
        }
    }

    pub fn image(&mut self, img: &Arc<Image>, src: Rect, dest: Rect, quality: ImageQuality) {
        let mut h = Hash::new(5);
        h.l(Arc::as_ptr(img) as usize as u64).size(&dest).f(src.x).f(src.y).size(&src);
        if self.mark(h, &dest) {
            self.b.draw_image_part(img, src, dest, quality);
        }
    }

    pub fn fill_path(&mut self, p: Path, rule: FillRule, paint: impl Into<Paint>) {
        let (paint, b) = (paint.into(), p.bounds());
        let o = Point::new(b.x, b.y);
        let mut h = Hash::new(6);
        h.path(&p, o).paint(&paint, o);
        if self.mark(h, &b) {
            self.b.fill_path(p, rule, paint);
        }
    }

    pub fn stroke_path(&mut self, p: Path, s: Stroke, color: Color) {
        let e = s.width * s.miter_limit.max(1.0);
        let b = p.bounds().inflate(e, e);
        let mut h = Hash::new(7);
        h.path(&p, Point::new(b.x, b.y)).c(color).f(s.width).u(s.cap as u32);
        s.dashes.iter().for_each(|d| {
            h.f(*d);
        });
        if self.mark(h, &b) {
            self.b.stroke_path(p, s, color);
        }
    }

    /// Dibuja otra lista con su origen en `dest` y recortada a el. `id` identifica su contenido.
    pub fn embed(&mut self, list: &DisplayList, dest: Rect, scale: (f32, f32), id: u64) {
        let mut h = Hash::new(8);
        h.l(id).size(&dest).k(scale.0).k(scale.1);
        if !self.mark(h, &dest) {
            return;
        }
        let fonts: Vec<_> = list.fonts.iter().map(|f| self.b.font(f)).collect();
        let images: Vec<_> = list.images.iter().map(|i| self.b.image(i)).collect();
        self.b.push(Item::PushTransform(Transform::translate(dest.x, dest.y).pre(&Transform::scale(scale.0, scale.1))));
        for i in &list.items {
            let mut i = i.clone();
            match &mut i {
                Item::Glyphs { font, .. } => *font = fonts.get(font.0 as usize).copied().unwrap_or_default(),
                Item::Image { image, .. } => *image = images.get(image.0 as usize).copied().unwrap_or_default(),
                _ => {}
            }
            self.b.push(i);
        }
        self.b.push(Item::PopTransform);
    }

    fn open_clip(&mut self, mut h: Hash, r: &Rect) {
        let t = self.ctm();
        let at = t.apply_xy(r.x, r.y);
        h.k(t.a).k(t.b).k(t.c).k(t.d);
        let up = self.clips.last().map_or(self.view, |c| c.bounds);
        let bounds = t.map_rect(r).intersect(&up);
        self.clips.push(Clip { hash: h.0, at, bounds });
        self.stack.push(Open::Clip);
    }

    pub fn push_clip(&mut self, r: Rect, radii: Radii) {
        let mut h = Hash::new(9);
        h.size(&r).radii(&radii);
        self.open_clip(h, &r);
        if radii.is_zero() {
            self.b.push_clip_rect(r);
        } else {
            self.b.push_clip_rounded_rect(r, radii);
        }
    }

    pub fn push_clip_path(&mut self, p: Path, rule: FillRule) {
        let b = p.bounds();
        let mut h = Hash::new(10);
        h.path(&p, Point::new(b.x, b.y)).u(rule as u32);
        self.open_clip(h, &b);
        self.b.push_clip_path(p, rule);
    }

    pub fn push_transform(&mut self, t: Transform) {
        let t = if t.is_finite() { t } else { Transform::scale(0.0, 0.0) };
        self.transforms.push(self.ctm().pre(&t));
        self.stack.push(Open::Transform);
        self.b.push_transform(t);
    }

    pub fn push_layer(&mut self, opacity: f32, blend: BlendMode, filters: Vec<Filter>) {
        let mut h = Hash::new(11);
        h.k(opacity).u(blend as u32);
        let mut outset = 0.0;
        let s = self.ctm().mean_scale();
        for f in &filters {
            let (tag, v) = match *f {
                Filter::Blur(v) => {
                    outset += v * 3.0 * s;
                    (1, v)
                }
                Filter::DropShadow { offset, blur, color } => {
                    h.f(offset.x).f(offset.y).c(color);
                    outset += (blur * 3.0 + offset.x.abs().max(offset.y.abs())) * s;
                    (2, blur)
                }
                Filter::Brightness(v) => (3, v),
                Filter::Contrast(v) => (4, v),
                Filter::Grayscale(v) => (5, v),
                Filter::HueRotate(v) => (6, v),
                Filter::Invert(v) => (7, v),
                Filter::Opacity(v) => (8, v),
                Filter::Saturate(v) => (9, v),
                Filter::Sepia(v) => (10, v),
            };
            h.u(tag).k(v);
        }
        self.layers.push(Layer { hash: h.0, outset });
        self.stack.push(Open::Layer);
        self.b.push_layer(opacity, blend, filters);
    }

    /// Une los dos ultimos niveles abiertos: un solo `pop` cerrara ambos.
    pub fn join(&mut self) {
        if self.stack.len() >= 2 {
            self.stack.push(Open::Joined);
        }
    }

    /// Cierra lo ultimo que se abrio.
    pub fn pop(&mut self) {
        match self.stack.pop() {
            Some(Open::Joined) => {
                self.pop();
                self.pop();
            }
            Some(Open::Clip) => {
                self.clips.pop();
                self.b.pop_clip();
            }
            Some(Open::Transform) => {
                self.transforms.pop();
                self.b.pop_transform();
            }
            Some(Open::Layer) => {
                self.layers.pop();
                self.b.pop_layer();
            }
            None => {}
        }
    }

    /// Cuantas cosas hay abiertas, para cerrarlas con [`Self::pop_to`].
    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    pub fn pop_to(&mut self, depth: usize) {
        while self.stack.len() > depth {
            self.pop();
        }
    }

    pub fn finish(mut self) -> Recorded {
        self.pop_to(0);
        Recorded { list: Arc::new(self.b.finish()), marks: self.marks }
    }
}

/// Zonas del dispositivo que difieren entre lo pintado y lo nuevo, si los pixeles de `area`
/// se desplazan antes `by`.
pub(crate) fn damage(old: &[Mark], new: &[Mark], by: (i32, i32), area: IRect) -> Vec<IRect> {
    let moved = |m: &Mark| if by == (0, 0) { m.bounds } else { IRect::new(m.bounds.x + by.0, m.bounds.y + by.1, m.bounds.w, m.bounds.h).union(&outside(m.bounds, area)) };
    let delta = (by.0 as f32, by.1 as f32);
    let same = |a: &Mark, b: &Mark| a.hash == b.hash && (b.at.0 - a.at.0 - delta.0).abs() < 0.01 && (b.at.1 - a.at.1 - delta.1).abs() < 0.01;
    let mut z = Zones::default();
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if same(&old[i], &new[j]) {
            // Lo recortado en el borde de la zona desplazada asoma ahora mas.
            (i, j) = (i + 1, j + 1);
            continue;
        }
        let mut found = None;
        'search: for d in 1..LOOKAHEAD * 2 {
            for a in 0..=d.min(LOOKAHEAD) {
                let b = d - a;
                if b <= LOOKAHEAD
                    && let (Some(x), Some(y)) = (old.get(i + a), new.get(j + b))
                    && same(x, y)
                {
                    found = Some((a, b));
                    break 'search;
                }
            }
        }
        let (a, b) = found.unwrap_or((1, 1));
        old[i..i + a].iter().for_each(|m| z.add(moved(m)));
        new[j..j + b].iter().for_each(|m| z.add(m.bounds));
        (i, j) = (i + a, j + b);
    }
    old[i..].iter().for_each(|m| z.add(moved(m)));
    new[j..].iter().for_each(|m| z.add(m.bounds));
    z.0
}

/// `r` si se sale de `area`: esos pixeles no se desplazan.
fn outside(r: IRect, area: IRect) -> IRect {
    if area.contains(&r) { IRect::default() } else { r }
}

#[derive(Default)]
struct Zones(Vec<IRect>);

impl Zones {
    fn add(&mut self, r: IRect) {
        if r.is_empty() {
            return;
        }
        let mut r = r;
        // Absorbe las que toca; al crecer puede tocar otras.
        while let Some(i) = self.0.iter().position(|z| z.intersects(&r)) {
            r = r.union(&self.0.swap_remove(i));
        }
        self.0.push(r);
        if self.0.len() > MAX_ZONES {
            // Se unen las dos que menos superficie anaden.
            let area = |r: IRect| i64::from(r.w) * i64::from(r.h);
            let mut best = (i64::MAX, 0, 1);
            for i in 0..self.0.len() {
                for j in i + 1..self.0.len() {
                    let (a, b) = (self.0[i], self.0[j]);
                    let cost = area(a.union(&b)) - area(a) - area(b);
                    if cost < best.0 {
                        best = (cost, i, j);
                    }
                }
            }
            let b = self.0.swap_remove(best.2);
            let a = self.0.swap_remove(best.1);
            self.add(a.union(&b));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: IRect = IRect::new(0, 0, 100, 100);

    fn boxes(v: &[(f32, f32, Color)]) -> Vec<Mark> {
        let mut r = Recorder::new(100.0, 100.0, Color::WHITE);
        for (x, y, c) in v {
            r.rect(Rect::new(*x, *y, 10.0, 10.0), *c);
        }
        r.finish().marks
    }

    const RED: Color = Color::rgb(255, 0, 0);

    #[test]
    fn unchanged_is_clean() {
        let a = boxes(&[(0.0, 0.0, RED), (50.0, 50.0, RED)]);
        assert!(damage(&a, &a, (0, 0), AREA).is_empty());
    }

    #[test]
    fn only_the_changed_item() {
        let a = boxes(&[(0.0, 0.0, RED), (50.0, 50.0, RED), (80.0, 0.0, RED)]);
        let b = boxes(&[(0.0, 0.0, RED), (50.0, 50.0, Color::BLACK), (80.0, 0.0, RED)]);
        assert_eq!(damage(&a, &b, (0, 0), AREA), vec![IRect::new(49, 49, 12, 12)]);
        let c = boxes(&[(0.0, 0.0, RED), (80.0, 0.0, RED)]);
        assert_eq!(damage(&a, &c, (0, 0), AREA), vec![IRect::new(49, 49, 12, 12)]);
    }

    #[test]
    fn scrolled_content_is_clean_and_fixed_is_not() {
        let a = boxes(&[(0.0, 50.0, RED), (80.0, 0.0, Color::BLACK)]);
        let b = boxes(&[(0.0, 30.0, RED), (80.0, 0.0, Color::BLACK)]);
        let d = damage(&a, &b, (0, -20), AREA);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].x == 79 && d[0].contains(&IRect::new(80, 0, 10, 10)));
    }

    #[test]
    fn clip_change_damages_content() {
        let make = |w: f32| {
            let mut r = Recorder::new(100.0, 100.0, Color::WHITE);
            r.push_clip(Rect::new(0.0, 0.0, w, 50.0), Radii::default());
            r.rect(Rect::new(0.0, 0.0, 90.0, 10.0), RED);
            r.pop();
            r.finish().marks
        };
        assert!(!damage(&make(50.0), &make(60.0), (0, 0), AREA).is_empty());
        assert!(damage(&make(50.0), &make(50.0), (0, 0), AREA).is_empty());
    }

    #[test]
    fn zones_are_bounded() {
        let mut z = Zones::default();
        for i in 0..200 {
            z.add(IRect::new((i * 37) % 1000, (i * 91) % 1000, 5, 5));
        }
        assert!(z.0.len() <= MAX_ZONES);
    }
}
