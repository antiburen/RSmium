//! Geometria basica: puntos, rectangulos, transformaciones afines y colores.

/// Punto o vector en pixeles CSS (y hacia abajo).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Point {
        Point { x, y }
    }
}

/// Rectangulo (x, y, ancho, alto).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn from_ltrb(l: f32, t: f32, r: f32, b: f32) -> Rect {
        Rect { x: l, y: t, w: r - l, h: b - t }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn is_empty(&self) -> bool {
        !(self.w > 0.0 && self.h > 0.0)
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let l = self.x.max(o.x);
        let t = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        Rect::from_ltrb(l, t, r.max(l), b.max(t))
    }
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        Rect::from_ltrb(self.x.min(o.x), self.y.min(o.y), self.right().max(o.right()), self.bottom().max(o.bottom()))
    }
    pub fn inflate(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x - dx, self.y - dy, self.w + 2.0 * dx, self.h + 2.0 * dy)
    }
    pub fn translate(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
    pub fn is_finite(&self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.w.is_finite() && self.h.is_finite()
    }
    /// Rectangulo entero que lo contiene.
    pub fn round_out(&self) -> IRect {
        let c = |v: f32| v.clamp(-(1 << 24) as f32, (1 << 24) as f32);
        IRect::from_ltrb(c(self.x).floor() as i32, c(self.y).floor() as i32, c(self.right()).ceil() as i32, c(self.bottom()).ceil() as i32)
    }
}

/// Rectangulo entero en pixeles de dispositivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct IRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl IRect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> IRect {
        IRect { x, y, w, h }
    }
    pub fn from_ltrb(l: i32, t: i32, r: i32, b: i32) -> IRect {
        IRect { x: l, y: t, w: (r - l).max(0), h: (b - t).max(0) }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn intersect(&self, o: &IRect) -> IRect {
        IRect::from_ltrb(self.x.max(o.x), self.y.max(o.y), self.right().min(o.right()), self.bottom().min(o.bottom()))
    }
    pub fn union(&self, o: &IRect) -> IRect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        IRect::from_ltrb(self.x.min(o.x), self.y.min(o.y), self.right().max(o.right()), self.bottom().max(o.bottom()))
    }
    pub fn translate(&self, dx: i32, dy: i32) -> IRect {
        IRect { x: self.x.saturating_add(dx), y: self.y.saturating_add(dy), ..*self }
    }
    pub fn inflate(&self, d: i32) -> IRect {
        IRect::from_ltrb(self.x - d, self.y - d, self.right() + d, self.bottom() + d)
    }
    pub fn intersects(&self, o: &IRect) -> bool {
        !self.intersect(o).is_empty()
    }
    pub fn to_rect(&self) -> Rect {
        Rect::new(self.x as f32, self.y as f32, self.w as f32, self.h as f32)
    }
    pub fn contains(&self, o: &IRect) -> bool {
        o.x >= self.x && o.y >= self.y && o.right() <= self.right() && o.bottom() <= self.bottom()
    }
}

/// Transformacion afin: x' = a*x + c*y + e; y' = b*x + d*y + f.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Default for Transform {
    fn default() -> Self {
        Transform::IDENTITY
    }
}

impl Transform {
    pub const IDENTITY: Transform = Transform { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };
    pub const fn new(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Transform {
        Transform { a, b, c, d, e, f }
    }
    pub fn translate(x: f32, y: f32) -> Transform {
        Transform { e: x, f: y, ..Transform::IDENTITY }
    }
    pub fn scale(x: f32, y: f32) -> Transform {
        Transform { a: x, d: y, ..Transform::IDENTITY }
    }
    /// Rotacion en radianes (sentido horario en pantalla con y hacia abajo).
    pub fn rotate(rad: f32) -> Transform {
        let (s, c) = rad.sin_cos();
        Transform { a: c, b: s, c: -s, d: c, e: 0.0, f: 0.0 }
    }
    pub fn skew(ax: f32, ay: f32) -> Transform {
        Transform { a: 1.0, b: ay.tan(), c: ax.tan(), d: 1.0, e: 0.0, f: 0.0 }
    }
    /// self * o (o se aplica primero).
    pub fn then(&self, o: &Transform) -> Transform {
        o.pre(self)
    }
    /// Devuelve self ∘ o: aplica `o` y despues `self`.
    pub fn pre(&self, o: &Transform) -> Transform {
        // self se aplica despues de o: M = self * o
        Transform {
            a: self.a * o.a + self.c * o.b,
            b: self.b * o.a + self.d * o.b,
            c: self.a * o.c + self.c * o.d,
            d: self.b * o.c + self.d * o.d,
            e: self.a * o.e + self.c * o.f + self.e,
            f: self.b * o.e + self.d * o.f + self.f,
        }
    }
    pub fn apply(&self, p: Point) -> Point {
        Point::new(self.a * p.x + self.c * p.y + self.e, self.b * p.x + self.d * p.y + self.f)
    }
    pub fn apply_xy(&self, x: f32, y: f32) -> (f32, f32) {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }
    pub fn invert(&self) -> Option<Transform> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-12 || !det.is_finite() {
            return None;
        }
        let id = 1.0 / det;
        Some(Transform {
            a: self.d * id,
            b: -self.b * id,
            c: -self.c * id,
            d: self.a * id,
            e: (self.c * self.f - self.d * self.e) * id,
            f: (self.b * self.e - self.a * self.f) * id,
        })
    }
    pub fn is_identity(&self) -> bool {
        *self == Transform::IDENTITY
    }
    /// Solo traslacion y escala positiva (los rectangulos siguen alineados).
    pub fn is_axis_aligned(&self) -> bool {
        self.b == 0.0 && self.c == 0.0 && self.a > 0.0 && self.d > 0.0
    }
    pub fn is_translate(&self) -> bool {
        self.a == 1.0 && self.b == 0.0 && self.c == 0.0 && self.d == 1.0
    }
    pub fn is_finite(&self) -> bool {
        [self.a, self.b, self.c, self.d, self.e, self.f].iter().all(|v| v.is_finite())
    }
    /// Escala media (para tolerancias y tamanos de glifo).
    pub fn mean_scale(&self) -> f32 {
        ((self.a * self.d - self.b * self.c).abs()).sqrt()
    }
    pub fn map_rect(&self, r: &Rect) -> Rect {
        let pts = [self.apply_xy(r.x, r.y), self.apply_xy(r.right(), r.y), self.apply_xy(r.x, r.bottom()), self.apply_xy(r.right(), r.bottom())];
        let (mut l, mut t, mut rr, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in pts {
            l = l.min(x);
            t = t.min(y);
            rr = rr.max(x);
            b = b.max(y);
        }
        Rect::from_ltrb(l, t, rr, b)
    }
}

/// Color sRGB no premultiplicado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0 };
    pub const BLACK: Color = Color { r: 0, g: 0, b: 0, a: 255 };
    pub const WHITE: Color = Color { r: 255, g: 255, b: 255, a: 255 };
    pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color { r, g, b, a: 255 }
    }
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color { r, g, b, a }
    }
    /// Valor BGRA premultiplicado empaquetado (b en el byte bajo).
    pub fn premul(&self) -> u32 {
        let a = self.a as u32;
        let m = |c: u8| (c as u32 * a + 127) / 255;
        m(self.b) | (m(self.g) << 8) | (m(self.r) << 16) | (a << 24)
    }
    pub fn with_alpha_f(&self, f: f32) -> Color {
        Color { a: (self.a as f32 * f.clamp(0.0, 1.0) + 0.5) as u8, ..*self }
    }
}
