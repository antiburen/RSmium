//! Geometria basica en px CSS. Las longitudes se ajustan a 1/64 px, como en Chrome, para que
//! las sumas de porcentajes no desborden por redondeo.

/// Valor absoluto maximo de una longitud; evita infinitos con entradas hostiles.
pub const MAX_LEN: f32 = 33_554_428.0;

/// Acota y trunca a 1/64 px. NaN pasa a 0.
pub(crate) fn snap(v: f32) -> f32 {
    if v.is_nan() {
        return 0.0;
    }
    let v = v.clamp(-MAX_LEN, MAX_LEN);
    // Por encima de 2^18 px un f32 ya no representa 1/64.
    if v.abs() < 262_144.0 {
        (v * 64.0).trunc() / 64.0
    } else {
        v
    }
}

/// Como [`snap`], pero hacia arriba: para anchos que deben contener su texto.
pub(crate) fn snap_up(v: f32) -> f32 {
    let s = snap(v);
    if s < v && s.abs() < 262_144.0 {
        s + 1.0 / 64.0
    } else {
        s
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn shift(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
    /// Menor rectangulo que contiene a ambos, tambien si alguno esta vacio.
    pub fn union(self, o: Self) -> Self {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Self {
            x,
            y,
            w: self.right().max(o.right()) - x,
            h: self.bottom().max(o.bottom()) - y,
        }
    }
    pub fn intersect(self, o: Self) -> Self {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
        Self {
            x,
            y,
            w: (r - x).max(0.0),
            h: (b - y).max(0.0),
        }
    }
}

/// Medidas por lado.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Sides {
    pub t: f32,
    pub r: f32,
    pub b: f32,
    pub l: f32,
}

impl Sides {
    pub fn hor(&self) -> f32 {
        self.l + self.r
    }
    pub fn ver(&self) -> f32 {
        self.t + self.b
    }
}

impl std::ops::Add for Sides {
    type Output = Sides;
    fn add(self, o: Sides) -> Sides {
        Sides {
            t: self.t + o.t,
            r: self.r + o.r,
            b: self.b + o.b,
            l: self.l + o.l,
        }
    }
}

/// Transformacion afin 2D: `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Affine {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Affine {
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    pub fn translate(x: f32, y: f32) -> Self {
        Self {
            e: x,
            f: y,
            ..Self::IDENTITY
        }
    }
    /// `self * o`: primero se aplica `o`.
    pub fn then_outer(self, o: Self) -> Self {
        let m = Self {
            a: self.a * o.a + self.c * o.b,
            b: self.b * o.a + self.d * o.b,
            c: self.a * o.c + self.c * o.d,
            d: self.b * o.c + self.d * o.d,
            e: self.a * o.e + self.c * o.f + self.e,
            f: self.b * o.e + self.d * o.f + self.f,
        };
        let fix = |v: f32| {
            if v.is_nan() {
                0.0
            } else {
                v.clamp(-1e15, 1e15)
            }
        };
        Self {
            a: fix(m.a),
            b: fix(m.b),
            c: fix(m.c),
            d: fix(m.d),
            e: fix(m.e),
            f: fix(m.f),
        }
    }
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }
    /// Caja envolvente del rectangulo transformado.
    pub fn bounds(&self, r: Rect) -> Rect {
        if self.b == 0.0 && self.c == 0.0 && self.a == 1.0 && self.d == 1.0 {
            return r.shift(self.e, self.f);
        }
        let p = [
            self.apply(r.x, r.y),
            self.apply(r.right(), r.y),
            self.apply(r.x, r.bottom()),
            self.apply(r.right(), r.bottom()),
        ];
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in p {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
    pub fn inverse(&self) -> Option<Self> {
        let det = self.a * self.d - self.b * self.c;
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        Some(Self {
            a: self.d / det,
            b: -self.b / det,
            c: -self.c / det,
            d: self.a / det,
            e: (self.c * self.f - self.d * self.e) / det,
            f: (self.b * self.e - self.a * self.f) / det,
        })
    }
}
