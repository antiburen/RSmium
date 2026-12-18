//! Imagenes, gradientes, posiciones y capas de fondo.

use super::{AutoLength, CssValue, keywords::*, mix};
use crate::calc::*;
use crate::color::{Color, ColorSpace, HueMethod, interpolation_method};
use crate::context::Ctx;
use crate::parser::Parser;
use crate::token::Token;
use crate::util::{lower, write_number, write_string, write_unit};
use std::rc::Rc;

/// URL tal como se escribio, con la de la hoja respecto a la que hay que resolverla
/// (`None`: la del documento).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct UrlRef {
    pub url: Rc<str>,
    pub base: Option<Rc<str>>,
}

impl UrlRef {
    pub(crate) fn new(url: &str, cx: &Ctx) -> Self {
        Self { url: url.into(), base: cx.base.cloned() }
    }
}

impl CssValue for UrlRef {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        p.attempt(|p| match p.next()? {
            Token::Url(u) => Some(Self::new(u, cx)),
            Token::Function(f)
                if f.eq_ignore_ascii_case("url") || f.eq_ignore_ascii_case("src") =>
            {
                let mut inner = p.nested();
                Some(Self::new(inner.string()?, cx))
            }
            _ => None,
        })
    }
    fn write(&self, out: &mut String) {
        out.push_str("url(");
        write_string(&self.url, out);
        out.push(')');
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Image {
    None,
    Url(UrlRef),
    Gradient(Rc<Gradient>),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Gradient {
    pub kind: GradientKind,
    pub repeating: bool,
    pub space: ColorSpace,
    pub hue: HueMethod,
    pub stops: Vec<GradientStop>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum GradientKind {
    Linear(LinearDirection),
    Radial {
        size: RadialSize,
        position: Point,
    },
    /// Angulo inicial en grados. Las posiciones de las paradas son porcentajes de vuelta.
    Conic {
        from: f32,
        position: Point,
    },
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LinearDirection {
    /// Grados en sentido horario desde arriba.
    Angle(f32),
    Corner {
        right: bool,
        bottom: bool,
    },
}

#[derive(Clone, PartialEq, Debug)]
pub enum RadialSize {
    Extent { circle: bool, extent: Extent },
    Circle(f32),
    Ellipse(LengthPercentage, LengthPercentage),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Extent {
    ClosestSide,
    ClosestCorner,
    FarthestSide,
    FarthestCorner,
}

#[derive(Clone, PartialEq, Debug)]
pub enum GradientStop {
    Color(Color, Option<LengthPercentage>),
    /// Punto medio de la transicion entre las paradas contiguas.
    Hint(LengthPercentage),
}

impl CssValue for Image {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::None);
        }
        Self::parse_some(p, cx)
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("none"),
            Self::Url(u) => u.write(out),
            Self::Gradient(g) => g.write(out),
        }
    }
}

impl Image {
    /// Imagen distinta de `none`.
    pub fn parse_some(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if let Some(u) = UrlRef::parse(p, cx) {
            return Some(Self::Url(u));
        }
        p.attempt(|p| {
            let (name, inner) = p.any_function()?;
            let name = lower(name);
            if matches!(&*name, "image-set" | "-webkit-image-set") {
                return image_set(inner, cx);
            }
            gradient(&name, inner, cx).map(|g| Self::Gradient(g.into()))
        })
    }

    pub fn url(&self) -> Option<&UrlRef> {
        if let Self::Url(u) = self { Some(u) } else { None }
    }
}

/// Elige la candidata de menor resolucion que cubra la de la pantalla.
fn image_set(mut p: Parser, cx: &Ctx) -> Option<Image> {
    let items = p.comma_list(|p| {
        let image = match p.string() {
            Some(s) => Image::Url(UrlRef::new(s, cx)),
            None => Image::parse_some(p, cx)?,
        };
        let (mut res, mut supported) = (1.0, true);
        loop {
            if let Some(mut t) = p.function("type") {
                supported = matches!(
                    t.string()?,
                    "image/png"
                        | "image/jpeg"
                        | "image/gif"
                        | "image/webp"
                        | "image/bmp"
                        | "image/x-icon"
                        | "image/vnd.microsoft.icon"
                );
            } else if let Some(n) = parse_numeric(p, cx) {
                if n.unit != Unit::Resolution {
                    return None;
                }
                res = n.value()?;
            } else {
                break;
            }
        }
        Some((image, res, supported))
    })?;
    p.finish()?;
    let dppx = cx.depend().map_or(1.0, |e| e.device.dppx);
    let usable = || items.iter().filter(|i| i.2);
    let best = usable()
        .filter(|i| i.1 >= dppx)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .or_else(|| usable().max_by(|a, b| a.1.total_cmp(&b.1)));
    Some(best.map_or(Image::None, |i| i.0.clone()))
}

fn gradient(name: &str, mut p: Parser, cx: &Ctx) -> Option<Gradient> {
    let p = &mut p;
    let (name, repeating) = match name.strip_prefix("repeating-") {
        Some(n) => (n, true),
        None => (name, false),
    };
    let (name, legacy) = match name.strip_prefix("-webkit-").or(name.strip_prefix("-moz-")) {
        Some("linear-gradient") => ("linear-gradient", true),
        Some("repeating-linear-gradient") => return legacy_linear(p, cx, true),
        Some(_) => return None,
        None => (name, false),
    };
    if legacy {
        return legacy_linear(p, cx, repeating);
    }
    let mut method = interpolation(p)?;
    let mut configured = method.is_some();
    let start = p.pos();
    let kind = match name {
        "linear-gradient" => {
            let mut dir = LinearDirection::Angle(180.0);
            if p.keyword("to") {
                dir = side_or_corner(p)?;
            } else if let Some(a) = parse_angle(p, cx, true) {
                dir = LinearDirection::Angle(a);
            }
            GradientKind::Linear(dir)
        }
        "radial-gradient" => {
            let size = radial_size(p, cx)?;
            GradientKind::Radial { size, position: at_position(p, cx)? }
        }
        "conic-gradient" => {
            let from = if p.keyword("from") { parse_angle(p, cx, true)? } else { 0.0 };
            GradientKind::Conic { from, position: at_position(p, cx)? }
        }
        _ => return None,
    };
    configured |= p.pos() != start;
    if method.is_none() {
        method = interpolation(p)?;
        configured |= method.is_some();
    }
    if configured && !p.comma() {
        return None;
    }
    let stops = color_stops(p, cx, matches!(kind, GradientKind::Conic { .. }))?;
    let legacy_colors = stops.iter().all(|s| match s {
        GradientStop::Color(Color::Abs(c), _) => c.space == ColorSpace::Legacy,
        _ => true,
    });
    let default = if legacy_colors { ColorSpace::Srgb } else { ColorSpace::Oklab };
    let (space, hue) = method.unwrap_or((default, HueMethod::Shorter));
    Some(Gradient { kind, repeating, space, hue, stops })
}

/// `Some(None)` si no hay metodo; `None` si es invalido.
fn interpolation(p: &mut Parser) -> Option<Option<(ColorSpace, HueMethod)>> {
    match p.peek_ident() {
        Some(i) if i.eq_ignore_ascii_case("in") => interpolation_method(p).map(Some),
        _ => Some(None),
    }
}

/// Sintaxis con prefijo: el lado indica el origen y 0deg apunta a la derecha.
fn legacy_linear(p: &mut Parser, cx: &Ctx, repeating: bool) -> Option<Gradient> {
    let mut dir = LinearDirection::Angle(180.0);
    if let Some(a) = parse_angle(p, cx, true) {
        dir = LinearDirection::Angle((90.0 - a).rem_euclid(360.0));
        if !p.comma() {
            return None;
        }
    } else if let Some(d) = p.attempt(side_or_corner) {
        dir = match d {
            LinearDirection::Angle(a) => LinearDirection::Angle((a + 180.0) % 360.0),
            LinearDirection::Corner { right, bottom } => {
                LinearDirection::Corner { right: !right, bottom: !bottom }
            }
        };
        if !p.comma() {
            return None;
        }
    }
    let stops = color_stops(p, cx, false)?;
    let kind = GradientKind::Linear(dir);
    Some(Gradient { kind, repeating, space: ColorSpace::Srgb, hue: HueMethod::Shorter, stops })
}

fn side_or_corner(p: &mut Parser) -> Option<LinearDirection> {
    let (mut x, mut y) = (None, None);
    while let Some(k) = p.peek_ident() {
        match &*lower(k) {
            "left" if x.is_none() => x = Some(false),
            "right" if x.is_none() => x = Some(true),
            "top" if y.is_none() => y = Some(false),
            "bottom" if y.is_none() => y = Some(true),
            _ => break,
        }
        p.next();
    }
    Some(match (x, y) {
        (Some(right), Some(bottom)) => LinearDirection::Corner { right, bottom },
        (Some(right), None) => LinearDirection::Angle(if right { 90.0 } else { 270.0 }),
        (None, Some(bottom)) => LinearDirection::Angle(if bottom { 180.0 } else { 0.0 }),
        _ => return None,
    })
}

fn at_position(p: &mut Parser, cx: &Ctx) -> Option<Point> {
    if p.keyword("at") { Point::parse(p, cx) } else { Some(Point::CENTER) }
}

fn radial_size(p: &mut Parser, cx: &Ctx) -> Option<RadialSize> {
    let (mut circle, mut extent, mut x, mut y) = (None, None, None, None);
    loop {
        if circle.is_none() {
            if p.keyword("circle") {
                circle = Some(true);
                continue;
            }
            if p.keyword("ellipse") {
                circle = Some(false);
                continue;
            }
        }
        if extent.is_none() && x.is_none() {
            if let Some(e) = p.attempt(extent_keyword) {
                extent = Some(e);
                continue;
            }
            if let Some(v) = parse_lp(p, cx, Range::NonNegative) {
                x = Some(v);
                y = parse_lp(p, cx, Range::NonNegative);
                continue;
            }
        }
        break;
    }
    Some(match (x, y, circle) {
        (None, _, c) => RadialSize::Extent {
            circle: c == Some(true),
            extent: extent.unwrap_or(Extent::FarthestCorner),
        },
        (Some(x), None, None | Some(true)) => RadialSize::Circle(x.as_px()?),
        (Some(x), Some(y), None | Some(false)) => RadialSize::Ellipse(x, y),
        _ => return None,
    })
}

pub(crate) fn extent_keyword(p: &mut Parser) -> Option<Extent> {
    Some(match &*lower(p.ident()?) {
        "closest-side" => Extent::ClosestSide,
        "closest-corner" => Extent::ClosestCorner,
        "farthest-side" => Extent::FarthestSide,
        "farthest-corner" => Extent::FarthestCorner,
        _ => return None,
    })
}

impl Extent {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ClosestSide => "closest-side",
            Self::ClosestCorner => "closest-corner",
            Self::FarthestSide => "farthest-side",
            Self::FarthestCorner => "farthest-corner",
        }
    }
}

fn color_stops(p: &mut Parser, cx: &Ctx, conic: bool) -> Option<Vec<GradientStop>> {
    let position = |p: &mut Parser| {
        if conic && let Some(a) = parse_angle(p, cx, true) {
            return Some(LengthPercentage::Percent(a / 3.6));
        }
        parse_lp(p, cx, Range::All).filter(|l| !conic || matches!(l, LengthPercentage::Percent(_)))
    };
    let mut stops = Vec::new();
    let mut colors = 0;
    let mut after_hint = true;
    loop {
        let before = position(p);
        match Color::parse(p, cx) {
            Some(c) => {
                let first = before.or_else(|| position(p));
                let second = if first.is_some() { position(p) } else { None };
                colors += 1 + usize::from(second.is_some());
                stops.push(GradientStop::Color(c.clone(), first));
                if second.is_some() {
                    stops.push(GradientStop::Color(c, second));
                }
                after_hint = false;
            }
            None => {
                // No puede haber puntos medios seguidos ni en los extremos.
                let hint = before.filter(|_| !after_hint)?;
                stops.push(GradientStop::Hint(hint));
                after_hint = true;
            }
        }
        if !p.comma() {
            break;
        }
    }
    p.finish()?;
    (colors >= 2 && !after_hint).then_some(stops)
}

impl Gradient {
    fn write(&self, out: &mut String) {
        if self.repeating {
            out.push_str("repeating-");
        }
        let start;
        match &self.kind {
            GradientKind::Linear(d) => {
                out.push_str("linear-gradient(");
                start = out.len();
                match d {
                    LinearDirection::Angle(a) if *a == 180.0 => {}
                    LinearDirection::Angle(a) => write_unit(*a, "deg", out),
                    LinearDirection::Corner { right, bottom } => {
                        out.push_str(if *bottom { "to bottom " } else { "to top " });
                        out.push_str(if *right { "right" } else { "left" });
                    }
                }
            }
            GradientKind::Radial { size, position } => {
                out.push_str("radial-gradient(");
                start = out.len();
                match size {
                    RadialSize::Extent { circle, extent } => {
                        if *circle {
                            out.push_str("circle");
                        }
                        if *extent != Extent::FarthestCorner {
                            out.push_str(if *circle { " " } else { "" });
                            out.push_str(extent.as_str());
                        }
                    }
                    RadialSize::Circle(r) => write_unit(*r, "px", out),
                    RadialSize::Ellipse(x, y) => {
                        x.write(out);
                        out.push(' ');
                        y.write(out);
                    }
                }
                write_at(position, start, out);
            }
            GradientKind::Conic { from, position } => {
                out.push_str("conic-gradient(");
                start = out.len();
                if *from != 0.0 {
                    out.push_str("from ");
                    write_unit(*from, "deg", out);
                }
                write_at(position, start, out);
            }
        }
        if !matches!(self.space, ColorSpace::Srgb | ColorSpace::Legacy) {
            let mut s = String::new();
            Color::Mix(Rc::new(crate::color::ColorMix {
                space: self.space,
                hue: self.hue,
                a: Color::Current,
                b: Color::Current,
                weight: 0.0,
                alpha: 1.0,
            }))
            .write(&mut s);
            let method = s.trim_start_matches("color-mix(").split(',').next().unwrap_or("");
            out.push_str(if out.len() > start { " " } else { "" });
            out.push_str(method);
        }
        for (i, s) in self.stops.iter().enumerate() {
            if i > 0 || out.len() > start {
                out.push_str(", ");
            }
            match s {
                GradientStop::Color(c, pos) => {
                    c.write(out);
                    if let Some(l) = pos {
                        out.push(' ');
                        l.write(out);
                    }
                }
                GradientStop::Hint(l) => l.write(out),
            }
        }
        out.push(')');
    }
}

fn write_at(position: &Point, start: usize, out: &mut String) {
    if *position != Point::CENTER {
        out.push_str(if out.len() > start { " at " } else { "at " });
        position.write(out);
    }
}

/// Punto dentro de una caja: `<position>`.
#[derive(Clone, PartialEq, Debug)]
pub struct Point {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
}

const PCT0: LengthPercentage = LengthPercentage::Percent(0.0);
const PCT50: LengthPercentage = LengthPercentage::Percent(50.0);
const PCT100: LengthPercentage = LengthPercentage::Percent(100.0);

impl Point {
    pub const CENTER: Self = Self { x: PCT50, y: PCT50 };

    pub fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        enum Part {
            X(bool),
            Y(bool),
            Center,
            L(LengthPercentage),
        }
        let part = |p: &mut Parser| {
            if let Some(l) = parse_lp_quirky(p, cx, Range::All) {
                return Some(Part::L(l));
            }
            p.attempt(|p| {
                Some(match &*lower(p.ident()?) {
                    "left" => Part::X(false),
                    "right" => Part::X(true),
                    "top" => Part::Y(false),
                    "bottom" => Part::Y(true),
                    "center" => Part::Center,
                    _ => return None,
                })
            })
        };
        let side = |far: bool| if far { PCT100 } else { PCT0 };
        let offset = |far: bool, l: &LengthPercentage| {
            if far { l.from_far_side() } else { l.clone() }
        };
        let mut parts = vec![part(p)?];
        while parts.len() < 4
            && let Some(x) = part(p)
        {
            parts.push(x);
        }
        use Part::*;
        // La forma de tres o cuatro valores exige pares borde-distancia.
        if parts.len() > 2 {
            let (mut x, mut y, mut i) = (None, None, 0);
            while i < parts.len() {
                let next = match parts.get(i + 1) {
                    Some(L(l)) => Some(l),
                    _ => None,
                };
                let value = |far: bool| next.map_or(side(far), |l| offset(far, l));
                match &parts[i] {
                    X(far) if x.is_none() => x = Some(value(*far)),
                    Y(far) if y.is_none() => y = Some(value(*far)),
                    // `center` ocupa el eje que quede libre al final.
                    Center if next.is_none() => {}
                    _ => return None,
                }
                i += if next.is_some() { 2 } else { 1 };
            }
            return (x.is_some() || y.is_some())
                .then(|| Self { x: x.unwrap_or(PCT50), y: y.unwrap_or(PCT50) });
        }
        Some(match (&parts[0], parts.get(1)) {
            (X(f), None) => Self { x: side(*f), y: PCT50 },
            (Y(f), None) => Self { x: PCT50, y: side(*f) },
            (Center, None) => Self::CENTER,
            (L(l), None) => Self { x: l.clone(), y: PCT50 },
            (Y(b), Some(X(a))) => Self { x: side(*a), y: side(*b) },
            (Y(b), Some(Center)) => Self { x: PCT50, y: side(*b) },
            (Center, Some(X(a))) => Self { x: side(*a), y: PCT50 },
            (a, Some(b)) => Self {
                x: match a {
                    X(f) => side(*f),
                    Center => PCT50,
                    L(l) => l.clone(),
                    Y(_) => return None,
                },
                y: match b {
                    Y(f) => side(*f),
                    Center => PCT50,
                    L(l) => l.clone(),
                    X(_) => return None,
                },
            },
        })
    }

    /// `transform-origin`: dos componentes y una profundidad opcional que se descarta.
    pub fn parse_origin(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        // Con tres valores, el ultimo es z y debe ser una longitud.
        let saved = p.clone();
        if let Some(v) = p.attempt(|p| Self::parse(p, cx).filter(|_| p.at_end())) {
            let z_like = {
                let mut q = saved.clone();
                let mut n = 0;
                while q.skip_component_ws() {
                    n += 1;
                }
                n == 3
            };
            if !z_like {
                return Some(v);
            }
        }
        *p = saved;
        let mut two = p.clone();
        two.skip_component_ws();
        two.skip_component_ws();
        let end = two.pos();
        let mut head = p.clone();
        head.truncate(end);
        let v = Self::parse(&mut head, cx)?;
        head.finish()?;
        *p = two;
        parse_length(p, cx, Range::All)?;
        Some(v)
    }
}

impl CssValue for Point {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Point::parse(p, cx)
    }
    fn write(&self, out: &mut String) {
        self.x.write(out);
        out.push(' ');
        self.y.write(out);
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some(Self { x: self.x.lerp(&o.x, t)?, y: self.y.lerp(&o.y, t)? })
    }
}

/// Un eje de `background-position`: `low` y `high` son sus bordes (`left` y `right`).
pub(crate) fn axis_position(
    p: &mut Parser,
    cx: &Ctx,
    low: &str,
    high: &str,
) -> Option<LengthPercentage> {
    if p.keyword("center") {
        return Some(PCT50);
    }
    let far = p.keyword(high);
    if far || p.keyword(low) {
        let l = parse_lp(p, cx, Range::All);
        return Some(match (l, far) {
            (None, true) => PCT100,
            (None, false) => PCT0,
            (Some(l), true) => l.from_far_side(),
            (Some(l), false) => l,
        });
    }
    parse_lp_quirky(p, cx, Range::All)
}

#[derive(Clone, PartialEq, Debug)]
pub enum BgSize {
    Cover,
    Contain,
    Size(AutoLength, AutoLength),
}

impl BgSize {
    pub const AUTO: Self = Self::Size(AutoLength::Auto, AutoLength::Auto);
}

impl CssValue for BgSize {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("cover") {
            return Some(Self::Cover);
        }
        if p.keyword("contain") {
            return Some(Self::Contain);
        }
        let one = |p: &mut Parser| {
            if p.keyword("auto") {
                return Some(AutoLength::Auto);
            }
            parse_lp(p, cx, Range::NonNegative).map(AutoLength::Length)
        };
        let x = one(p)?;
        Some(Self::Size(x, one(p).unwrap_or(AutoLength::Auto)))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Cover => out.push_str("cover"),
            Self::Contain => out.push_str("contain"),
            Self::Size(x, y) => {
                x.write(out);
                if *y != AutoLength::Auto {
                    out.push(' ');
                    y.write(out);
                }
            }
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (Self::Size(a, b), Self::Size(c, d)) => {
                let axis = |a: &AutoLength, b: &AutoLength| {
                    if a == b { Some(a.clone()) } else { a.lerp(b, t) }
                };
                Some(Self::Size(axis(a, c)?, axis(b, d)?))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Repeat {
    Repeat,
    NoRepeat,
    Space,
    Round,
    /// Solo en `border-image-repeat`.
    Stretch,
}

impl Repeat {
    fn read(p: &mut Parser) -> Option<Self> {
        p.attempt(|p| {
            Some(match &*lower(p.ident()?) {
                "repeat" => Self::Repeat,
                "no-repeat" => Self::NoRepeat,
                "space" => Self::Space,
                "round" => Self::Round,
                "stretch" => Self::Stretch,
                _ => return None,
            })
        })
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Repeat => "repeat",
            Self::NoRepeat => "no-repeat",
            Self::Space => "space",
            Self::Round => "round",
            Self::Stretch => "stretch",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RepeatStyle {
    pub x: Repeat,
    pub y: Repeat,
}

impl RepeatStyle {
    pub fn parse_border(p: &mut Parser, _: &Ctx) -> Option<Self> {
        let ok = |r: &Repeat| *r != Repeat::NoRepeat;
        let x = Repeat::read(p).filter(ok)?;
        Some(Self { x, y: p.attempt(|p| Repeat::read(p).filter(ok)).unwrap_or(x) })
    }
}

impl CssValue for RepeatStyle {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("repeat-x") {
            return Some(Self { x: Repeat::Repeat, y: Repeat::NoRepeat });
        }
        if p.keyword("repeat-y") {
            return Some(Self { x: Repeat::NoRepeat, y: Repeat::Repeat });
        }
        let ok = |r: &Repeat| *r != Repeat::Stretch;
        let x = p.attempt(|p| Repeat::read(p).filter(ok))?;
        Some(Self { x, y: p.attempt(|p| Repeat::read(p).filter(ok)).unwrap_or(x) })
    }
    fn write(&self, out: &mut String) {
        match (self.x, self.y) {
            (Repeat::Repeat, Repeat::NoRepeat) => out.push_str("repeat-x"),
            (Repeat::NoRepeat, Repeat::Repeat) => out.push_str("repeat-y"),
            (x, y) => {
                out.push_str(x.as_str());
                if x != y {
                    out.push(' ');
                    out.push_str(y.as_str());
                }
            }
        }
    }
}

/// Cuatro lados de `border-image-slice`, `-width` u `-outset`: arriba, derecha, abajo, izquierda.
#[derive(Clone, PartialEq, Debug)]
pub struct ImageSides {
    pub sides: [ImageSide; 4],
    /// Palabra clave `fill` de `border-image-slice`.
    pub fill: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub enum ImageSide {
    Auto,
    /// Pixeles de la imagen (slice) o multiplo del ancho del borde (width, outset).
    Number(f32),
    Length(LengthPercentage),
}

impl ImageSides {
    pub fn uniform(s: ImageSide) -> Self {
        Self { sides: [s.clone(), s.clone(), s.clone(), s], fill: false }
    }

    fn read(p: &mut Parser, one: impl Fn(&mut Parser) -> Option<ImageSide>) -> Option<Self> {
        let mut fill = p.keyword("fill");
        let mut v = vec![one(p)?];
        while v.len() < 4
            && let Some(s) = one(p)
        {
            v.push(s);
        }
        fill |= p.keyword("fill");
        let get = |i: usize| v.get(i).cloned();
        let right = get(1).unwrap_or_else(|| v[0].clone());
        Some(Self {
            sides: [
                v[0].clone(),
                right.clone(),
                get(2).unwrap_or_else(|| v[0].clone()),
                get(3).unwrap_or(right),
            ],
            fill,
        })
    }

    pub fn parse_slice(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Self::read(p, |p| {
            if let Some(n) = parse_number(p, cx, Range::NonNegative) {
                return Some(ImageSide::Number(n));
            }
            parse_lp(p, cx, Range::NonNegative)
                .filter(|l| matches!(l, LengthPercentage::Percent(_)))
                .map(ImageSide::Length)
        })
    }

    pub fn parse_width(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Self::read(p, |p| {
            if p.keyword("auto") {
                return Some(ImageSide::Auto);
            }
            if let Some(n) = parse_number(p, cx, Range::NonNegative) {
                return Some(ImageSide::Number(n));
            }
            parse_lp(p, cx, Range::NonNegative).map(ImageSide::Length)
        })
        .filter(|s| !s.fill)
    }

    pub fn parse_outset(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Self::parse_width(p, cx).filter(|s| {
            s.sides.iter().all(|v| match v {
                ImageSide::Auto => false,
                ImageSide::Number(_) => true,
                ImageSide::Length(l) => !l.has_percent(),
            })
        })
    }
}

impl CssValue for ImageSides {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Self::parse_width(p, cx)
    }
    fn write(&self, out: &mut String) {
        let s = &self.sides;
        let n = if s[3] != s[1] {
            4
        } else if s[2] != s[0] {
            3
        } else if s[1] != s[0] {
            2
        } else {
            1
        };
        for (i, v) in s[..n].iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            match v {
                ImageSide::Auto => out.push_str("auto"),
                ImageSide::Number(n) => write_number(*n, out),
                ImageSide::Length(l) => l.write(out),
            }
        }
        if self.fill {
            out.push_str(" fill");
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        let mut r = self.clone();
        for (a, b) in r.sides.iter_mut().zip(&o.sides) {
            *a = match (&*a, b) {
                (ImageSide::Number(x), ImageSide::Number(y)) => ImageSide::Number(mix(*x, *y, t)),
                (ImageSide::Length(x), ImageSide::Length(y)) => ImageSide::Length(x.lerp(y, t)?),
                _ => return None,
            };
        }
        (self.fill == o.fill).then_some(r)
    }
}

/// `aspect-ratio`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct AspectRatio {
    /// Los elementos reemplazados usan primero su proporcion natural.
    pub auto: bool,
    /// Ancho y alto.
    pub ratio: Option<(f32, f32)>,
}

impl AspectRatio {
    pub const AUTO: Self = Self { auto: true, ratio: None };

    /// Ancho entre alto, si la proporcion no es degenerada.
    pub fn value(&self) -> Option<f32> {
        self.ratio.filter(|r| r.0 > 0.0 && r.1 > 0.0).map(|r| r.0 / r.1)
    }
}

impl CssValue for AspectRatio {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let mut auto = p.keyword("auto");
        let ratio = parse_ratio(p, cx);
        if !auto {
            auto = p.keyword("auto");
        }
        (auto || ratio.is_some()).then_some(Self { auto, ratio })
    }
    fn write(&self, out: &mut String) {
        if self.auto {
            out.push_str("auto");
        }
        if let Some((a, b)) = self.ratio {
            out.push_str(if self.auto { " " } else { "" });
            write_number(a, out);
            out.push_str(" / ");
            write_number(b, out);
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        if self.auto || o.auto {
            return None;
        }
        // Las proporciones se interpolan en escala logaritmica.
        let v = mix(self.value()?.ln(), o.value()?.ln(), t).exp();
        Some(Self { auto: false, ratio: Some((v, 1.0)) })
    }
}

/// `<numero> [/ <numero>]`.
pub(crate) fn parse_ratio(p: &mut Parser, cx: &Ctx) -> Option<(f32, f32)> {
    p.attempt(|p| {
        let a = parse_number(p, cx, Range::NonNegative)?;
        let b = if p.delim('/') { parse_number(p, cx, Range::NonNegative)? } else { 1.0 };
        Some((a, b))
    })
}

pub(crate) mod layer_parsers {
    use super::*;
    use crate::values::List;

    pub fn position_x(p: &mut Parser, cx: &Ctx) -> Option<List<LengthPercentage>> {
        p.comma_list(|p| axis_position(p, cx, "left", "right")).map(Into::into)
    }

    pub fn position_y(p: &mut Parser, cx: &Ctx) -> Option<List<LengthPercentage>> {
        p.comma_list(|p| axis_position(p, cx, "top", "bottom")).map(Into::into)
    }

    fn boxes(p: &mut Parser, cx: &Ctx, ok: fn(BgBox) -> bool) -> Option<List<BgBox>> {
        p.comma_list(|p| BgBox::parse(p, cx).filter(|b| ok(*b))).map(Into::into)
    }

    pub fn origin(p: &mut Parser, cx: &Ctx) -> Option<List<BgBox>> {
        boxes(p, cx, |b| !matches!(b, BgBox::Text | BgBox::NoClip))
    }

    pub fn bg_clip(p: &mut Parser, cx: &Ctx) -> Option<List<BgBox>> {
        boxes(p, cx, |b| b != BgBox::NoClip)
    }
}
