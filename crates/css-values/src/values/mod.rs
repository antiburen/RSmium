//! Tipos de los valores computados. Cada uno sabe leerse, serializarse e interpolarse.

mod contain;
mod decoration;
mod effects;
mod grid;
mod image;
mod keywords;
mod scroll;
mod svg;
mod text;

pub use contain::*;
pub use decoration::*;
pub use effects::*;
pub use grid::*;
pub use image::*;
pub use keywords::*;
pub use scroll::*;
pub use svg::*;
pub use text::*;

use crate::calc::*;
use crate::color::Color;
use crate::context::Ctx;
use crate::parser::Parser;
use crate::util::{write_ident, write_number, write_unit};
use std::fmt;
use std::ops::Deref;
use std::rc::Rc;

pub trait CssValue: Clone + PartialEq {
    /// Separador cuando forma una [`List`].
    const SEPARATOR: &'static str = ", ";
    /// Palabra clave que representa la lista vacia, si se admite.
    const EMPTY: Option<&'static str> = None;

    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self>;
    fn write(&self, out: &mut String);
    /// Interpolacion; `None` si el valor solo admite animacion discreta.
    fn lerp(&self, _other: &Self, _t: f32) -> Option<Self> {
        None
    }

    /// Si la suma de dos listas de estos es una seguida de la otra (`filter`, las sombras).
    const APPENDS: bool = false;

    /// `self`, que es lo de debajo, mas `over` (`animation-composition: add`); `None` si no se
    /// suman y queda `over`.
    fn add(&self, _over: &Self) -> Option<Self> {
        None
    }

    /// Como [`CssValue::add`], para `accumulate`.
    fn accumulate(&self, over: &Self) -> Option<Self> {
        self.add(over)
    }

    /// El elemento de una lista que no hace nada, para acumular listas de distinto largo.
    fn neutral(&self) -> Option<Self> {
        None
    }

    fn to_css(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s
    }
}

/// Lista inmutable y compartida.
#[derive(PartialEq)]
pub struct List<T>(Rc<[T]>);

impl<T> Clone for List<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: fmt::Debug> fmt::Debug for List<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<T> Deref for List<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.0
    }
}

impl<T> From<Vec<T>> for List<T> {
    fn from(v: Vec<T>) -> Self {
        Self(v.into())
    }
}

impl<T> List<T> {
    pub fn one(v: T) -> Self {
        Self(Rc::new([v]))
    }

    pub fn empty() -> Self {
        Self(Rc::new([]))
    }

    /// Elemento `i`, repitiendo la lista si es mas corta, como exigen las propiedades con
    /// varias capas (`background-*`, `animation-*`...).
    pub fn cycle(&self, i: usize) -> Option<&T> {
        if self.0.is_empty() { None } else { self.0.get(i % self.0.len()) }
    }
}

impl<T: CssValue> CssValue for List<T> {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if let Some(k) = T::EMPTY
            && p.keyword(k)
        {
            return Some(Self::empty());
        }
        if T::SEPARATOR == " " {
            let mut v = vec![T::parse(p, cx)?];
            while !p.at_end() {
                v.push(T::parse(p, cx)?);
            }
            return Some(v.into());
        }
        p.comma_list(|p| T::parse(p, cx)).map(Into::into)
    }

    fn write(&self, out: &mut String) {
        if self.0.is_empty() {
            return out.push_str(T::EMPTY.unwrap_or("none"));
        }
        write_joined(&self.0, T::SEPARATOR, out);
    }

    fn lerp(&self, other: &Self, t: f32) -> Option<Self> {
        // En las de filtros y sombras, a la mas corta (o `none`) se le completan las que faltan
        // con la que no hace nada; en las demas han de ser igual de largas.
        if !T::APPENDS && self.len() != other.len() {
            return None;
        }
        let at = |a: &Self, b: &Self, i: usize| a.get(i).cloned().or_else(|| b.0[i].neutral());
        let v: Option<Vec<T>> = (0..self.len().max(other.len())).map(|i| at(self, other, i)?.lerp(&at(other, self, i)?, t)).collect();
        v.map(Into::into)
    }
    fn add(&self, over: &Self) -> Option<Self> {
        if T::APPENDS {
            return (self.len() + over.len() <= MAX_APPENDED).then(|| self.iter().chain(over.iter()).cloned().collect::<Vec<_>>().into());
        }
        if self.len() != over.len() {
            return None;
        }
        let v: Option<Vec<T>> = self.iter().zip(&*over.0).map(|(a, b)| a.add(b)).collect();
        v.map(Into::into)
    }

    fn accumulate(&self, over: &Self) -> Option<Self> {
        if !T::APPENDS && self.len() != over.len() {
            return None;
        }
        let at = |a: &Self, b: &Self, i: usize| a.get(i).cloned().or_else(|| b.0[i].neutral());
        let v: Option<Vec<T>> = (0..self.len().max(over.len())).map(|i| at(self, over, i)?.accumulate(&at(over, self, i)?)).collect();
        v.map(Into::into)
    }
}

/// Tope de una lista a la que se le van sumando otras.
const MAX_APPENDED: usize = 1024;

pub(crate) fn write_joined<T: CssValue>(items: &[T], separator: &str, out: &mut String) {
    for (i, v) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(separator);
        }
        v.write(out);
    }
}

pub(crate) fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Identificador de autor; distingue mayusculas.
#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct Ident(pub Rc<str>);

impl Ident {
    /// Identificador que no sea una palabra clave global ni ninguna de `reserved`.
    pub fn custom(p: &mut Parser, reserved: &[&str]) -> Option<Self> {
        p.attempt(|p| {
            let s = p.ident()?;
            let is = |w: &&str| s.eq_ignore_ascii_case(w);
            let wide = ["initial", "inherit", "unset", "revert", "revert-layer", "default"];
            (!wide.iter().any(is) && !reserved.iter().any(is)).then(|| Self(s.into()))
        })
    }
}

impl CssValue for Ident {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        Self::custom(p, &[])
    }
    fn write(&self, out: &mut String) {
        write_ident(&self.0, out);
    }
}

/// Longitud absoluta en px.
#[derive(Clone, Copy, PartialEq, Debug, Default, PartialOrd)]
pub struct Length(pub f32);

impl CssValue for Length {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        parse_length(p, cx, Range::All).map(Self)
    }
    fn write(&self, out: &mut String) {
        write_unit(self.0, "px", out);
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some(Self(mix(self.0, o.0, t)))
    }
    fn add(&self, o: &Self) -> Option<Self> {
        Some(Self(self.0 + o.0))
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default, PartialOrd)]
pub struct Number(pub f32);

impl CssValue for Number {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        parse_number(p, cx, Range::All).map(Self)
    }
    fn write(&self, out: &mut String) {
        write_number(self.0, out);
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some(Self(mix(self.0, o.0, t)))
    }
    fn add(&self, o: &Self) -> Option<Self> {
        Some(Self(self.0 + o.0))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, PartialOrd, Ord)]
pub struct Integer(pub i32);

impl CssValue for Integer {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        parse_integer(p, cx).map(Self)
    }
    fn write(&self, out: &mut String) {
        out.push_str(&self.0.to_string());
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some(Self((mix(self.0 as f32, o.0 as f32, t) + 0.5).floor() as i32))
    }
    fn add(&self, o: &Self) -> Option<Self> {
        Some(Self(self.0.saturating_add(o.0)))
    }
}

/// Entero o `auto` (`z-index`, `column-count`, `line-clamp`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AutoInteger {
    Auto,
    Value(i32),
}

impl CssValue for AutoInteger {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        parse_integer(p, cx).map(Self::Value)
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::Value(v) => out.push_str(&v.to_string()),
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (Self::Value(a), Self::Value(b)) => Integer(*a).lerp(&Integer(*b), t).map(|v| Self::Value(v.0)),
            _ => None,
        }
    }
    fn add(&self, o: &Self) -> Option<Self> {
        match (self, o) {
            (Self::Value(a), Self::Value(b)) => Some(Self::Value(a.saturating_add(*b))),
            _ => None,
        }
    }
}

impl CssValue for LengthPercentage {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        parse_lp(p, cx, Range::All)
    }
    fn write(&self, out: &mut String) {
        LengthPercentage::write(self, out);
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        LengthPercentage::lerp(self, o, t)
    }
    fn add(&self, o: &Self) -> Option<Self> {
        LengthPercentage::add(self, o)
    }
}

impl CssValue for Color {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Color::parse(p, cx)
    }
    fn write(&self, out: &mut String) {
        Color::write(self, out);
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some(Color::lerp(self, o, t))
    }
    fn add(&self, o: &Self) -> Option<Self> {
        Color::add(self, o)
    }
}

/// `auto` o un color (`caret-color`, `accent-color`).
#[derive(Clone, PartialEq, Debug)]
pub enum AutoColor {
    Auto,
    Color(Color),
}

impl CssValue for AutoColor {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        Color::parse(p, cx).map(Self::Color)
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::Color(c) => c.write(out),
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (Self::Color(a), Self::Color(b)) => Some(Self::Color(a.lerp(b, t))),
            _ => None,
        }
    }
    fn add(&self, o: &Self) -> Option<Self> {
        match (self, o) {
            (Self::Color(a), Self::Color(b)) => Color::add(a, b).map(Self::Color),
            _ => None,
        }
    }
}

/// Longitud o `auto`: margenes, `top`/`left`..., `text-underline-offset`.
#[derive(Clone, PartialEq, Debug)]
pub enum AutoLength {
    Auto,
    Length(LengthPercentage),
}

impl AutoLength {
    pub const ZERO: Self = Self::Length(LengthPercentage::ZERO);

    /// `None` si es `auto`.
    pub fn resolve(&self, base: f32) -> Option<f32> {
        match self {
            Self::Auto => None,
            Self::Length(l) => Some(l.resolve(base)),
        }
    }
}

impl CssValue for AutoLength {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        parse_lp_quirky(p, cx, Range::All).map(Self::Length)
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::Length(l) => l.write(out),
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (Self::Length(a), Self::Length(b)) => a.lerp(b, t).map(Self::Length),
            _ => None,
        }
    }
    fn add(&self, o: &Self) -> Option<Self> {
        match (self, o) {
            (Self::Length(a), Self::Length(b)) => a.add(b).map(Self::Length),
            _ => None,
        }
    }
}

/// `width`, `height`, `min-*`, `max-*` y `flex-basis`. No todas admiten todas las variantes:
/// `None` es de `max-*` y `Content` de `flex-basis`.
#[derive(Clone, PartialEq, Debug)]
pub enum Size {
    Auto,
    None,
    Content,
    MinContent,
    MaxContent,
    FitContent,
    Stretch,
    /// `fit-content(limite)`. Como en Chrome, el analizador no lo produce: solo vale en las
    /// pistas de una rejilla.
    FitContentLimit(LengthPercentage),
    Length(LengthPercentage),
}

impl Size {
    fn intrinsic(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let k = p.attempt(|p| {
            Some(match &*crate::util::lower(p.ident()?) {
                "min-content" | "-webkit-min-content" => Self::MinContent,
                "max-content" | "-webkit-max-content" => Self::MaxContent,
                "fit-content" | "-webkit-fit-content" => Self::FitContent,
                "stretch" | "-webkit-fill-available" => Self::Stretch,
                _ => return None,
            })
        });
        k.or_else(|| parse_lp_quirky(p, cx, Range::NonNegative).map(Self::Length))
    }

    pub fn parse_max(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") { Some(Self::None) } else { Self::intrinsic(p, cx) }
    }

    pub fn parse_basis(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("content") {
            return Some(Self::Content);
        }
        // Chrome no admite aqui los nombres con prefijo.
        let prefixed = ["-webkit-min-content", "-webkit-max-content", "-webkit-fit-content", "-webkit-fill-available"];
        if p.peek_ident().is_some_and(|k| prefixed.iter().any(|n| k.eq_ignore_ascii_case(n))) {
            return None;
        }
        Self::parse(p, cx)
    }

    /// Tamano definido en px, si lo es; `base` es `None` cuando la referencia es indefinida.
    pub fn resolve(&self, base: Option<f32>) -> Option<f32> {
        match (self, base) {
            (Self::Length(LengthPercentage::Px(v)), _) => Some(*v),
            (Self::Length(l), Some(b)) => Some(l.resolve_non_negative(b)),
            _ => None,
        }
    }
}

impl CssValue for Size {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("auto") { Some(Self::Auto) } else { Self::intrinsic(p, cx) }
    }
    fn write(&self, out: &mut String) {
        let keyword = match self {
            Self::Auto => "auto",
            Self::None => "none",
            Self::Content => "content",
            Self::MinContent => "min-content",
            Self::MaxContent => "max-content",
            Self::FitContent => "fit-content",
            Self::Stretch => "stretch",
            Self::FitContentLimit(l) => {
                out.push_str("fit-content(");
                l.write(out);
                ")"
            }
            Self::Length(l) => return l.write(out),
        };
        out.push_str(keyword);
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (Self::Length(a), Self::Length(b)) => a.lerp(b, t).map(Self::Length),
            _ => None,
        }
    }
    fn add(&self, o: &Self) -> Option<Self> {
        match (self, o) {
            (Self::Length(a), Self::Length(b)) => a.add(b).map(Self::Length),
            _ => None,
        }
    }
}

/// `normal` o una longitud: `gap`, `letter-spacing`, `word-spacing`.
#[derive(Clone, PartialEq, Debug)]
pub enum Spacing {
    Normal,
    Length(LengthPercentage),
}

impl Spacing {
    pub fn parse_gap(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("normal") {
            return Some(Self::Normal);
        }
        parse_lp(p, cx, Range::NonNegative).map(Self::Length)
    }

    pub fn resolve(&self, normal: f32, base: f32) -> f32 {
        match self {
            Self::Normal => normal,
            Self::Length(l) => l.resolve(base),
        }
    }
}

impl CssValue for Spacing {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("normal") {
            return Some(Self::Normal);
        }
        parse_lp_quirky(p, cx, Range::All).map(Self::Length)
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Normal => out.push_str("normal"),
            Self::Length(l) => l.write(out),
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        let get = |s: &Self| match s {
            Self::Normal => LengthPercentage::ZERO,
            Self::Length(l) => l.clone(),
        };
        get(self).lerp(&get(o), t).map(Self::Length)
    }
    fn add(&self, o: &Self) -> Option<Self> {
        let get = |s: &Self| match s {
            Self::Normal => LengthPercentage::ZERO,
            Self::Length(l) => l.clone(),
        };
        get(self).add(&get(o)).map(Self::Length)
    }
}

/// Dos longitudes: radios de borde (horizontal y vertical) y `border-spacing`.
#[derive(Clone, PartialEq, Debug)]
pub struct Pair {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
}

impl Pair {
    pub const ZERO: Self = Self { x: LengthPercentage::ZERO, y: LengthPercentage::ZERO };

    pub fn parse_lengths(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let one = |p: &mut Parser| parse_lp_with(p, cx, Range::NonNegative, false, cx.quirks);
        let x = one(p)?;
        let y = one(p).unwrap_or_else(|| x.clone());
        Some(Self { x, y })
    }
}

impl CssValue for Pair {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let x = parse_lp(p, cx, Range::NonNegative)?;
        let y = parse_lp(p, cx, Range::NonNegative).unwrap_or_else(|| x.clone());
        Some(Self { x, y })
    }
    fn write(&self, out: &mut String) {
        self.x.write(out);
        if self.x != self.y {
            out.push(' ');
            self.y.write(out);
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some(Self { x: self.x.lerp(&o.x, t)?, y: self.y.lerp(&o.y, t)? })
    }
    fn add(&self, o: &Self) -> Option<Self> {
        Some(Self { x: self.x.add(&o.x)?, y: self.y.add(&o.y)? })
    }
}

/// Analizadores con rango propio para tipos que comparten varias propiedades.
pub(crate) mod parsers {
    use super::*;

    use crate::color::AbsColor;

    /// `outline-color` admite ademas el color del anillo del foco.
    pub fn outline_color(p: &mut Parser, cx: &Ctx) -> Option<Color> {
        if p.keyword("-webkit-focus-ring-color") {
            return Some(Color::Abs(AbsColor::rgb(0x0010_1010)));
        }
        Color::parse(p, cx)
    }

    pub fn padding(p: &mut Parser, cx: &Ctx) -> Option<LengthPercentage> {
        parse_lp_quirky(p, cx, Range::NonNegative)
    }

    pub fn border_width(p: &mut Parser, cx: &Ctx) -> Option<Length> {
        let k = p.attempt(|p| match &*crate::util::lower(p.ident()?) {
            "thin" => Some(1.0),
            "medium" => Some(3.0),
            "thick" => Some(5.0),
            _ => None,
        });
        let v = match k {
            Some(v) => v,
            None => parse_lp_with(p, cx, Range::NonNegative, false, cx.quirks)?.as_px()?,
        };
        // Se ajusta a pixeles fisicos: nunca desaparece, y por encima de uno trunca.
        let Some(e) = cx.element else {
            if v.fract() != 0.0 {
                cx.depend();
            }
            return Some(Length(v));
        };
        let dppx = e.device.dppx.max(0.01);
        let d = v * dppx;
        Some(Length(if d > 0.0 && d < 1.0 { 1.0 } else { d.floor() } / dppx))
    }

    pub fn positive_number(p: &mut Parser, cx: &Ctx) -> Option<Number> {
        parse_number(p, cx, Range::NonNegative).map(Number)
    }

    /// Opacidades: numero o porcentaje recortado a 0..1.
    pub fn alpha(p: &mut Parser, cx: &Ctx) -> Option<Number> {
        parse_number_or_percent(p, cx, Range::All).map(|v| Number(v.clamp(0.0, 1.0)))
    }

    pub fn positive_integer(p: &mut Parser, cx: &Ctx) -> Option<Integer> {
        parse_integer(p, cx).filter(|&v| v >= 1).map(Integer)
    }

    pub fn non_negative_number(p: &mut Parser, cx: &Ctx) -> Option<Number> {
        parse_number(p, cx, Range::NonNegative).map(Number)
    }

    pub fn column_count(p: &mut Parser, cx: &Ctx) -> Option<AutoInteger> {
        AutoInteger::parse(p, cx).filter(|v| !matches!(v, AutoInteger::Value(..=0)))
    }

    pub fn line_clamp(p: &mut Parser, cx: &Ctx) -> Option<AutoInteger> {
        if p.keyword("none") { Some(AutoInteger::Auto) } else { column_count(p, cx) }
    }

    fn length_only(p: &mut Parser, cx: &Ctx) -> Option<AutoLength> {
        let v = parse_length(p, cx, Range::NonNegative)?;
        Some(AutoLength::Length(LengthPercentage::Px(v)))
    }

    pub fn column_width(p: &mut Parser, cx: &Ctx) -> Option<AutoLength> {
        if p.keyword("auto") { Some(AutoLength::Auto) } else { length_only(p, cx) }
    }

    /// `perspective`: `none` se guarda como `auto`.
    pub fn perspective(p: &mut Parser, cx: &Ctx) -> Option<AutoLength> {
        if p.keyword("none") { Some(AutoLength::Auto) } else { length_only(p, cx) }
    }

    pub fn quirky_color(p: &mut Parser, cx: &Ctx) -> Option<Color> {
        Color::parse_with(p, cx, cx.quirks)
    }

    pub fn durations(p: &mut Parser, cx: &Ctx) -> Option<List<Time>> {
        p.comma_list(|p| {
            // `auto` de animation-duration equivale a 0s sin linea de tiempo.
            if p.keyword("auto") { Some(Time(0.0)) } else { Time::parse_duration(p, cx) }
        })
        .map(Into::into)
    }

    pub fn decoration_thickness(p: &mut Parser, cx: &Ctx) -> Option<AutoLength> {
        if p.keyword("from-font") { Some(AutoLength::Auto) } else { strict_auto_length(p, cx) }
    }

    /// Como [`AutoLength`], sin las longitudes sin unidad de quirks.
    pub fn strict_auto_length(p: &mut Parser, cx: &Ctx) -> Option<AutoLength> {
        if p.keyword("auto") {
            return Some(AutoLength::Auto);
        }
        parse_lp(p, cx, Range::All).map(AutoLength::Length)
    }

    pub fn quirky_length(p: &mut Parser, cx: &Ctx) -> Option<LengthPercentage> {
        parse_lp_quirky(p, cx, Range::All)
    }
}
