//! Motion Path: los valores de `offset-*`. La geometria de los caminos esta en `track`.

mod track;

pub use track::{Placement, Track, arc_to_cubics};

use crate::calc::{LengthPercentage, Range, parse_angle, parse_lp};
use crate::context::Ctx;
use crate::parser::Parser;
use crate::util::{lower, write_unit};
use crate::values::{BasicShape, CssValue, IDENTITY, Matrix, Pair, PathData, Point, ShapeRadius, UrlRef, keywords, parse_radii, write_radii};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

keywords! {
    CoordBox {
        ContentBox = "content-box", PaddingBox = "padding-box", BorderBox = "border-box",
        FillBox = "fill-box", StrokeBox = "stroke-box", ViewBox = "view-box",
    }
    RaySize {
        ClosestSide = "closest-side", ClosestCorner = "closest-corner", FarthestSide = "farthest-side",
        FarthestCorner = "farthest-corner", Sides = "sides",
    }
}

thread_local! {
    static URL_PATHS: Cell<bool> = const { Cell::new(false) };
}

/// Alguna hoja de este hilo ha dado un `offset-path: url()`: solo entonces merece la pena buscar
/// los elementos que apuntan a un camino.
pub fn uses_url_paths() -> bool {
    URL_PATHS.get()
}

/// `ray()`.
#[derive(Clone, PartialEq, Debug)]
pub struct Ray {
    /// Grados; 0 hacia arriba y en el sentido del reloj.
    pub angle: f32,
    pub size: RaySize,
    pub contain: bool,
    pub at: Option<Point>,
}

/// El camino de `offset-path`.
#[derive(Clone, PartialEq, Debug)]
pub enum PathShape {
    Ray(Ray),
    Url(UrlRef),
    /// `positioned`: la forma dice `at`; si no, su centro es `offset-position`.
    Basic {
        shape: BasicShape,
        positioned: bool,
    },
    Data(PathData),
    /// Solo la caja: su contorno.
    Box,
}

#[derive(Debug)]
pub struct OffsetShape {
    pub shape: PathShape,
    coord: CoordBox,
    /// El camino aplanado para la ultima caja. Los estilos que solo cambian la distancia comparten
    /// el valor, y con el esto.
    cache: RefCell<Option<([u32; 12], Rc<Track>)>>,
}

impl PartialEq for OffsetShape {
    fn eq(&self, o: &Self) -> bool {
        std::ptr::eq(self, o) || self.shape == o.shape && self.coord == o.coord
    }
}

/// `offset-path`; vacio es `none`.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct OffsetPath(pub Option<Rc<OffsetShape>>);

impl OffsetPath {
    pub fn new(shape: PathShape, coord: CoordBox) -> Self {
        if matches!(shape, PathShape::Url(_)) {
            URL_PATHS.set(true);
        }
        Self(Some(Rc::new(OffsetShape { shape, coord, cache: RefCell::new(None) })))
    }

    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }

    /// El valor computado: las ordenes de `path()` con coordenadas absolutas.
    pub fn absolute(&self) -> Self {
        match self.0.as_deref() {
            Some(OffsetShape { shape: PathShape::Data(d), coord, .. }) => Self::new(PathShape::Data(d.absolute()), *coord),
            _ => self.clone(),
        }
    }

    /// El `url()` del camino, si es uno.
    pub fn url(&self) -> Option<&str> {
        match self.0.as_deref().map(|s| &s.shape) {
            Some(PathShape::Url(u)) => Some(&u.url),
            _ => None,
        }
    }
}

/// `rect()` y `xywh()` se computan como `inset()`.
fn rect_like(name: &str, f: &mut Parser, cx: &Ctx) -> Option<BasicShape> {
    let side = |f: &mut Parser, auto: LengthPercentage| if f.keyword("auto") { Some(auto) } else { parse_lp(f, cx, Range::All) };
    let sides = if name == "rect" {
        let (zero, full) = (LengthPercentage::Px(0.0), LengthPercentage::Percent(100.0));
        let (top, right, bottom, left) = (side(f, zero.clone())?, side(f, full.clone())?, side(f, full)?, side(f, zero)?);
        [top, right.from_far_side(), bottom.from_far_side(), left]
    } else {
        let (x, y) = (parse_lp(f, cx, Range::All)?, parse_lp(f, cx, Range::All)?);
        let (w, h) = (parse_lp(f, cx, Range::NonNegative)?, parse_lp(f, cx, Range::NonNegative)?);
        [y.clone(), x.add(&w)?.from_far_side(), y.add(&h)?.from_far_side(), x]
    };
    let radii = if f.keyword("round") { Some(Box::new(parse_radii(f, cx)?)) } else { None };
    Some(BasicShape::Inset { sides, radii })
}

/// Un `<offset-path>`: `ray()`, `url()`, `path()` o una forma basica.
fn parse_shape(p: &mut Parser, cx: &Ctx) -> Option<PathShape> {
    if let Some(u) = UrlRef::parse(p, cx) {
        return Some(PathShape::Url(u));
    }
    p.attempt(|p| {
        let (name, mut f) = p.any_function()?;
        let name = lower(name);
        let f = &mut f;
        let shape = match &*name {
            "ray" => PathShape::Ray(parse_ray(f, cx)?),
            "path" => {
                let data = PathData::from_data(f.string()?).filter(|d| matches!(d, PathData::Path(list) if !list.is_empty()));
                PathShape::Data(data?)
            }
            "rect" | "xywh" => PathShape::Basic { shape: rect_like(&name, f, cx)?, positioned: true },
            _ => {
                let (shape, positioned) = BasicShape::parse_function(&name, f, cx)?;
                PathShape::Basic { shape, positioned }
            }
        };
        f.finish()?;
        Some(shape)
    })
}

fn parse_ray(f: &mut Parser, cx: &Ctx) -> Option<Ray> {
    let (mut angle, mut size, mut contain, mut at) = (None, None, false, None);
    while !f.at_end() {
        if angle.is_none()
            && let Some(a) = parse_angle(f, cx, false)
        {
            angle = Some(a);
        } else if size.is_none()
            && let Some(s) = RaySize::parse(f, cx)
        {
            size = Some(s);
        } else if !contain && f.keyword("contain") {
            contain = true;
        } else if at.is_none() && f.keyword("at") {
            at = Some(Point::parse(f, cx)?);
        } else {
            return None;
        }
    }
    Some(Ray { angle: angle?, size: size.unwrap_or(RaySize::ClosestSide), contain, at })
}

/// Como se combinan dos longitudes: mezclandolas o sumandolas.
type Lengths<'a> = &'a dyn Fn(&LengthPercentage, &LengthPercentage) -> Option<LengthPercentage>;

impl OffsetPath {
    /// Dos caminos de la misma funcion sobre la misma caja, pieza a pieza.
    fn combine(&self, o: &Self, f: Lengths, angle: &dyn Fn(f32, f32) -> f32, data: impl Fn(&PathData, &PathData) -> Option<PathData>) -> Option<Self> {
        let (a, b) = (self.0.as_deref()?, o.0.as_deref()?);
        if a.coord != b.coord {
            return None;
        }
        let shape = match (&a.shape, &b.shape) {
            (PathShape::Ray(p), PathShape::Ray(q)) if p.size == q.size && p.contain == q.contain => {
                let at = match (&p.at, &q.at) {
                    (None, None) => None,
                    (Some(a), Some(b)) => Some(Point { x: f(&a.x, &b.x)?, y: f(&a.y, &b.y)? }),
                    _ => return None,
                };
                PathShape::Ray(Ray { angle: angle(p.angle, q.angle), size: p.size, contain: p.contain, at })
            }
            (PathShape::Basic { shape: p, positioned: at }, PathShape::Basic { shape: q, positioned }) if at == positioned => {
                PathShape::Basic { shape: p.combine(q, f)?, positioned: *at }
            }
            (PathShape::Data(p), PathShape::Data(q)) => PathShape::Data(data(p, q)?),
            _ => return None,
        };
        Some(Self::new(shape, a.coord))
    }
}

impl CssValue for OffsetPath {
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        let mix = |a: &LengthPercentage, b: &LengthPercentage| a.lerp(b, t);
        self.combine(o, &mix, &|a, b| a + (b - a) * t, |p, q| p.lerp(q, t))
    }

    fn add(&self, over: &Self) -> Option<Self> {
        let sum = |a: &LengthPercentage, b: &LengthPercentage| a.add(b);
        self.combine(over, &sum, &|a, b| a + b, |_, _| None)
    }

    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self(None));
        }
        let before = CoordBox::parse(p, cx);
        let shape = parse_shape(p, cx);
        let coord = before.or_else(|| CoordBox::parse(p, cx));
        match (shape, coord) {
            (None, None) => None,
            (shape, coord) => Some(Self::new(shape.unwrap_or(PathShape::Box), coord.unwrap_or(CoordBox::BorderBox))),
        }
    }

    fn write(&self, out: &mut String) {
        let Some(s) = &self.0 else { return out.push_str("none") };
        match &s.shape {
            PathShape::Box => return s.coord.write(out),
            PathShape::Url(u) => u.write(out),
            PathShape::Data(d) => d.write(out),
            PathShape::Basic { shape, positioned } => write_shape(shape, *positioned, out),
            PathShape::Ray(r) => {
                out.push_str("ray(");
                write_unit(r.angle, "deg", out);
                if r.size != RaySize::ClosestSide {
                    out.push(' ');
                    r.size.write(out);
                }
                if r.contain {
                    out.push_str(" contain");
                }
                if let Some(at) = &r.at {
                    out.push_str(" at ");
                    at.write(out);
                }
                out.push(')');
            }
        }
        if s.coord != CoordBox::BorderBox {
            out.push(' ');
            s.coord.write(out);
        }
    }
}

/// Una forma como la serializa `offset-path`: sin lo que ya dicen sus valores iniciales.
fn write_shape(shape: &BasicShape, positioned: bool, out: &mut String) {
    let closest = ShapeRadius::Extent(crate::values::Extent::ClosestSide);
    let radii: Vec<&ShapeRadius> = match shape {
        BasicShape::Circle { radius, .. } => Some(radius).filter(|r| **r != closest).into_iter().collect(),
        BasicShape::Ellipse { x, y, .. } if *x != closest || *y != closest => vec![x, y],
        _ => Vec::new(),
    };
    let mut at = None;
    match shape {
        BasicShape::Circle { at: p, .. } => {
            out.push_str("circle(");
            at = Some(p);
        }
        BasicShape::Ellipse { at: p, .. } => {
            out.push_str("ellipse(");
            at = Some(p);
        }
        BasicShape::Inset { sides, radii } => {
            out.push_str("inset(");
            // De cuatro lados, los que no repiten al opuesto.
            let n = if sides[3] != sides[1] {
                4
            } else if sides[2] != sides[0] {
                3
            } else if sides[1] != sides[0] {
                2
            } else {
                1
            };
            for (i, s) in sides[..n].iter().enumerate() {
                out.push_str(if i > 0 { " " } else { "" });
                s.write(out);
            }
            if let Some(r) = radii.as_deref().filter(|r| r.iter().any(|p| *p != Pair::ZERO)) {
                out.push_str(" round ");
                write_radii(r, out);
            }
        }
        BasicShape::Polygon { evenodd, points } => {
            out.push_str(if *evenodd { "polygon(evenodd, " } else { "polygon(" });
            for (i, (x, y)) in points.iter().enumerate() {
                out.push_str(if i > 0 { ", " } else { "" });
                x.write(out);
                out.push(' ');
                y.write(out);
            }
        }
    }
    for (i, r) in radii.iter().enumerate() {
        out.push_str(if i > 0 { " " } else { "" });
        r.write(out);
    }
    if let (Some(p), true) = (at, positioned) {
        out.push_str(if radii.is_empty() { "at " } else { " at " });
        p.write(out);
    }
    out.push(')');
}

impl OffsetAnchor {
    /// La matriz de estar en un camino, que se aplica alrededor del `transform-origin`: el ancla va a
    /// `point` y la caja gira `angle` grados sobre ella. `reference` es la caja de referencia (x,
    /// y, ancho, alto) y `origin` su `transform-origin`.
    pub fn on_path(&self, (point, angle): ((f32, f32), f32), reference: (f32, f32, f32, f32), origin: (f32, f32)) -> Matrix {
        let anchor = match self {
            Self::Auto => origin,
            Self::At(a) => (reference.0 + a.x.resolve(reference.2), reference.1 + a.y.resolve(reference.3)),
        };
        let (back, (s, c)) = ((origin.0 - anchor.0, origin.1 - anchor.1), angle.to_radians().sin_cos());
        let mut m = IDENTITY;
        (m[0], m[1], m[4], m[5]) = (c, s, -s, c);
        (m[12], m[13]) = (point.0 - origin.0 + c * back.0 - s * back.1, point.1 - origin.1 + s * back.0 + c * back.1);
        m
    }
}

/// `offset-rotate`: con `auto` el angulo se suma a la direccion del camino; `reverse` es lo mismo
/// mirando hacia atras, y solo se conserva en el valor especificado.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct OffsetRotate {
    pub auto: bool,
    pub reverse: bool,
    pub angle: f32,
}

impl Default for OffsetRotate {
    fn default() -> Self {
        Self { auto: true, reverse: false, angle: 0.0 }
    }
}

impl OffsetRotate {
    /// El valor computado: `reverse` es media vuelta sobre `auto`.
    pub fn computed(self) -> Self {
        if self.reverse { Self { auto: true, reverse: false, angle: self.angle + 180.0 } } else { self }
    }

    /// Giro en grados sobre un camino que va en `direction`.
    pub fn resolve(self, direction: f32) -> f32 {
        let v = self.computed();
        if v.auto { direction + v.angle } else { v.angle }
    }
}

impl CssValue for OffsetRotate {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let keyword = |p: &mut Parser| {
            if p.keyword("auto") {
                Some(false)
            } else if p.keyword("reverse") {
                Some(true)
            } else {
                None
            }
        };
        let before = keyword(p);
        let angle = parse_angle(p, cx, false);
        let turn = before.or_else(|| keyword(p));
        match (turn, angle) {
            (None, None) => None,
            (turn, angle) => Some(Self { auto: turn == Some(false), reverse: turn == Some(true), angle: angle.unwrap_or(0.0) }),
        }
    }

    fn write(&self, out: &mut String) {
        if self.auto || self.reverse {
            out.push_str(if self.reverse { "reverse" } else { "auto" });
            if self.angle == 0.0 {
                return;
            }
            out.push(' ');
        }
        write_unit(self.angle, "deg", out);
    }

    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        let (a, b) = (self.computed(), o.computed());
        (a.auto == b.auto).then_some(Self { angle: a.angle + (b.angle - a.angle) * t, ..a })
    }

    fn add(&self, o: &Self) -> Option<Self> {
        let (a, b) = (self.computed(), o.computed());
        (a.auto == b.auto).then_some(Self { angle: a.angle + b.angle, ..a })
    }
}

/// Un `<position>`: sin la forma de tres valores, que solo admiten los fondos.
fn position(p: &mut Parser, cx: &Ctx) -> Option<Point> {
    p.attempt(|p| {
        let mut read = p.clone();
        let at = Point::parse(p, cx)?;
        let mut components = 0;
        read.skip_ws();
        while read.pos() < p.pos() && read.skip_component_ws() {
            components += 1;
            read.skip_ws();
        }
        (components != 3).then_some(at)
    })
}

/// `offset-anchor`: `auto` es el `transform-origin`.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum OffsetAnchor {
    #[default]
    Auto,
    At(Point),
}

impl CssValue for OffsetAnchor {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        position(p, cx).map(Self::At)
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::At(p) => p.write(out),
        }
    }

    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (Self::At(a), Self::At(b)) => a.lerp(b, t).map(Self::At),
            _ => None,
        }
    }

    fn add(&self, o: &Self) -> Option<Self> {
        match (self, o) {
            (Self::At(a), Self::At(b)) => a.add(b).map(Self::At),
            _ => None,
        }
    }
}

/// `offset-position`: de donde parte un camino que no lo dice. `normal` es el centro.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum OffsetPosition {
    #[default]
    Normal,
    Auto,
    At(Point),
}

impl CssValue for OffsetPosition {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("normal") {
            return Some(Self::Normal);
        }
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        position(p, cx).map(Self::At)
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::Normal => out.push_str("normal"),
            Self::Auto => out.push_str("auto"),
            Self::At(p) => p.write(out),
        }
    }

    fn add(&self, o: &Self) -> Option<Self> {
        match (self, o) {
            (Self::At(a), Self::At(b)) => a.add(b).map(Self::At),
            _ => None,
        }
    }

    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (Self::At(a), Self::At(b)) => a.lerp(b, t).map(Self::At),
            _ => None,
        }
    }
}
