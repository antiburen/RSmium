//! Propiedades de SVG: pintura, trazo, geometria y texto.

use super::keywords::keywords;
use super::{Color, CssValue, LengthPercentage, UrlRef};
use crate::calc::{Range, Unit, parse_lp, parse_numeric};
use crate::context::Ctx;
use crate::parser::Parser;
use crate::token::Token;
use crate::util::{lower, write_number, write_string};
use std::rc::Rc;

keywords! {
    SvgFillRule { NonZero = "nonzero", EvenOdd = "evenodd" }
    StrokeLinecap { Butt = "butt", Round = "round", Square = "square" }
    StrokeLinejoin { Miter = "miter", Round = "round", Bevel = "bevel" }
    TextAnchor { Start = "start", Middle = "middle", End = "end" }
    DominantBaseline {
        Auto = "auto", Alphabetic = "alphabetic", Ideographic = "ideographic", Middle = "middle", Central = "central",
        Mathematical = "mathematical", Hanging = "hanging", UseScript = "use-script", NoChange = "no-change",
        ResetSize = "reset-size", TextAfterEdge = "text-after-edge", TextBeforeEdge = "text-before-edge",
    }
    PaintLayer { Fill = "fill", Stroke = "stroke", Markers = "markers" }
    VectorEffect { None = "none", NonScalingStroke = "non-scaling-stroke" }
}

/// Una longitud de SVG: tambien admite numeros sin unidad (pixeles), y se escribe como se dio.
#[derive(Clone, PartialEq, Debug)]
pub struct SvgLength {
    pub value: LengthPercentage,
    pub number: bool,
}

impl SvgLength {
    pub const ZERO: Self = Self::px(0.0);

    pub const fn px(v: f32) -> Self {
        Self { value: LengthPercentage::Px(v), number: false }
    }

    /// El valor computado: los numeros son ya pixeles.
    pub fn computed(&self) -> Self {
        Self { value: self.value.clone(), number: false }
    }

    fn parse_in(p: &mut Parser, cx: &Ctx, range: Range) -> Option<Self> {
        let number = p.attempt(|p| {
            let n = parse_numeric(p, cx)?;
            if n.unit == Unit::Number && !n.math { n.value() } else { None }
        });
        match number {
            Some(v) => range.apply(v, false).map(|v| Self { value: LengthPercentage::Px(v), number: true }),
            None => parse_lp(p, cx, range).map(|value| Self { value, number: false }),
        }
    }

    pub fn non_negative(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Self::parse_in(p, cx, Range::NonNegative)
    }
}

impl CssValue for SvgLength {
    const SEPARATOR: &'static str = ", ";

    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Self::parse_in(p, cx, Range::All)
    }

    fn write(&self, out: &mut String) {
        match &self.value {
            &LengthPercentage::Px(v) if self.number => write_number(v, out),
            value => value.write(out),
        }
    }

    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some(Self { value: self.value.lerp(&o.value, t)?, number: false })
    }
    fn add(&self, o: &Self) -> Option<Self> {
        Some(Self { value: self.value.add(&o.value)?, number: false })
    }
}

/// `rx` y `ry`: `auto` toma el del otro eje.
#[derive(Clone, PartialEq, Debug)]
pub enum SvgRadius {
    Auto,
    Length(SvgLength),
}

impl CssValue for SvgRadius {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        SvgLength::non_negative(p, cx).map(Self::Length)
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

/// `stroke-dasharray`.
#[derive(Clone, PartialEq, Debug)]
pub struct DashArray(pub Rc<[SvgLength]>);

/// Trazos que admite la mezcla de dos listas.
const MAX_MIXED_DASHES: usize = 1024;

impl DashArray {
    pub fn none() -> Self {
        Self(Rc::new([]))
    }

    pub fn computed(&self) -> Self {
        Self(self.0.iter().map(SvgLength::computed).collect())
    }
}

impl CssValue for DashArray {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::none());
        }
        let mut list = vec![SvgLength::non_negative(p, cx)?];
        while list.len() < 256 {
            let comma = p.comma();
            match SvgLength::non_negative(p, cx) {
                Some(l) => list.push(l),
                None if comma => return None,
                None => break,
            }
        }
        Some(Self(list.into()))
    }

    fn write(&self, out: &mut String) {
        if self.0.is_empty() {
            out.push_str("none");
        }
        for (i, l) in self.0.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            l.write(out);
        }
    }

    /// Las dos listas repetidas hasta el minimo comun multiplo de sus largos; `none` cambia de
    /// golpe. No se suman (SVG 2).
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        let (a, b) = (self.0.len(), o.0.len());
        if a == 0 || b == 0 {
            return None;
        }
        let (mut x, mut y) = (a, b);
        while y != 0 {
            (x, y) = (y, x % y);
        }
        let n = a / x * b;
        if n > MAX_MIXED_DASHES {
            return None;
        }
        let dash = |i: usize| {
            let value = self.0[i % a].value.lerp(&o.0[i % b].value, t)?;
            // Una curva que se pasa no da trazos negativos.
            let value = match value {
                LengthPercentage::Px(v) => LengthPercentage::Px(v.max(0.0)),
                LengthPercentage::Percent(v) => LengthPercentage::Percent(v.max(0.0)),
                calc => calc,
            };
            Some(SvgLength { value, number: false })
        };
        (0..n).map(dash).collect::<Option<Vec<_>>>().map(|v| Self(v.into()))
    }
}

/// Lo que se pinta si la referencia de una pintura no vale.
#[derive(Clone, PartialEq, Debug)]
pub enum PaintFallback {
    Missing,
    None,
    Color(Color),
}

/// `fill` y `stroke`.
#[derive(Clone, PartialEq, Debug)]
pub enum SvgPaint {
    None,
    Color(Color),
    Url(UrlRef, PaintFallback),
    /// La pintura del elemento que usa este (`<use>`).
    ContextFill,
    ContextStroke,
}

impl SvgPaint {
    pub fn map_color(&self, f: impl Fn(&Color) -> Color) -> Self {
        match self {
            Self::Color(c) => Self::Color(f(c)),
            Self::Url(u, PaintFallback::Color(c)) => Self::Url(u.clone(), PaintFallback::Color(f(c))),
            other => other.clone(),
        }
    }
}

impl CssValue for SvgPaint {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::None);
        }
        if p.keyword("context-fill") {
            return Some(Self::ContextFill);
        }
        if p.keyword("context-stroke") {
            return Some(Self::ContextStroke);
        }
        if let Some(url) = p.attempt(|p| UrlRef::parse(p, cx)) {
            let fallback = if p.keyword("none") { PaintFallback::None } else { Color::parse(p, cx).map_or(PaintFallback::Missing, PaintFallback::Color) };
            return Some(Self::Url(url, fallback));
        }
        Color::parse(p, cx).map(Self::Color)
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("none"),
            Self::ContextFill => out.push_str("context-fill"),
            Self::ContextStroke => out.push_str("context-stroke"),
            Self::Color(c) => c.write(out),
            Self::Url(u, fallback) => {
                out.push_str("url(");
                write_string(&u.url, out);
                out.push(')');
                match fallback {
                    PaintFallback::Missing => {}
                    PaintFallback::None => out.push_str(" none"),
                    PaintFallback::Color(c) => {
                        out.push(' ');
                        c.write(out);
                    }
                }
            }
        }
    }

    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (Self::Color(a), Self::Color(b)) => CssValue::lerp(a, b, t).map(Self::Color),
            _ => None,
        }
    }
}

/// `paint-order`: el orden en que se pintan relleno, trazo y marcadores.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PaintOrder {
    pub normal: bool,
    pub order: [PaintLayer; 3],
}

impl PaintOrder {
    const DEFAULT: [PaintLayer; 3] = [PaintLayer::Fill, PaintLayer::Stroke, PaintLayer::Markers];
    pub const NORMAL: Self = Self { normal: true, order: Self::DEFAULT };

    pub fn stroke_first(&self) -> bool {
        self.order.iter().find(|l| **l != PaintLayer::Markers) == Some(&PaintLayer::Stroke)
    }

    /// Las que se nombran y detras las demas en su orden.
    fn complete(given: &[PaintLayer]) -> [PaintLayer; 3] {
        let mut all = given.iter().copied().chain(Self::DEFAULT.into_iter().filter(|l| !given.contains(l)));
        std::array::from_fn(|_| all.next().unwrap_or(PaintLayer::Fill))
    }
}

impl CssValue for PaintOrder {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("normal") {
            return Some(Self::NORMAL);
        }
        let mut given = vec![PaintLayer::parse(p, cx)?];
        while let Some(l) = PaintLayer::parse(p, cx) {
            if given.contains(&l) {
                return None;
            }
            given.push(l);
        }
        Some(Self { normal: false, order: Self::complete(&given) })
    }

    fn write(&self, out: &mut String) {
        if self.normal {
            out.push_str("normal");
            return;
        }
        // Lo mas corto que dice el mismo orden.
        let n = (1..3).find(|n| Self::complete(&self.order[..*n]) == self.order).unwrap_or(3);
        let words: Vec<&str> = self.order[..n].iter().map(|l| l.as_str()).collect();
        out.push_str(&words.join(" "));
    }
}

/// Una orden de un trazado y sus numeros.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Segment {
    pub command: u8,
    pub args: [f32; 7],
}

impl Segment {
    fn len(command: u8) -> Option<usize> {
        Some(match command.to_ascii_uppercase() {
            b'M' | b'L' | b'T' => 2,
            b'H' | b'V' => 1,
            b'S' | b'Q' => 4,
            b'C' => 6,
            b'A' => 7,
            b'Z' => 0,
            _ => return None,
        })
    }
}

/// `d`: `none` o `path("...")`.
#[derive(Clone, PartialEq, Debug)]
pub enum PathData {
    None,
    Path(Rc<[Segment]>),
}

impl PathData {
    /// Lee datos de trazado; `None` si algo no vale.
    pub fn from_data(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        let mut i = 0;
        let skip = |i: &mut usize, comma: bool| {
            while b.get(*i).is_some_and(u8::is_ascii_whitespace) {
                *i += 1;
            }
            if comma && b.get(*i) == Some(&b',') {
                *i += 1;
                while b.get(*i).is_some_and(u8::is_ascii_whitespace) {
                    *i += 1;
                }
            }
        };
        let mut out: Vec<Segment> = Vec::new();
        skip(&mut i, false);
        let mut command = 0;
        while i < b.len() && out.len() < 100_000 {
            if b[i].is_ascii_alphabetic() {
                command = b[i];
                i += 1;
            } else if command == 0 || command.eq_ignore_ascii_case(&b'Z') {
                return None;
            } else if command == b'M' {
                // Los pares que siguen a un `M` son lineas.
                command = b'L';
            } else if command == b'm' {
                command = b'l';
            }
            if out.is_empty() && !command.eq_ignore_ascii_case(&b'M') {
                return None;
            }
            let count = Segment::len(command)?;
            let mut args = [0.0; 7];
            for (k, slot) in args.iter_mut().enumerate().take(count) {
                skip(&mut i, k > 0);
                // Las dos banderas de un arco son un solo digito y pueden ir pegadas.
                if command.eq_ignore_ascii_case(&b'A') && (k == 3 || k == 4) {
                    *slot = match b.get(i)? {
                        b'0' => 0.0,
                        b'1' => 1.0,
                        _ => return None,
                    };
                    i += 1;
                } else {
                    let (v, n) = number(&b[i..])?;
                    *slot = v;
                    i += n;
                }
            }
            out.push(Segment { command, args });
            skip(&mut i, count > 0);
        }
        Some(if out.is_empty() { Self::None } else { Self::Path(out.into()) })
    }

    /// Las mismas ordenes con coordenadas absolutas, como en el valor computado.
    pub fn absolute(&self) -> Self {
        let Self::Path(list) = self else { return Self::None };
        let (mut at, mut start) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
        let out = list
            .iter()
            .map(|s| {
                let relative = s.command.is_ascii_lowercase();
                let command = s.command.to_ascii_uppercase();
                let mut args = s.args;
                if relative {
                    match command {
                        b'H' => args[0] += at.0,
                        b'V' => args[0] += at.1,
                        b'A' => (args[5], args[6]) = (args[5] + at.0, args[6] + at.1),
                        _ => {
                            for (k, v) in args.iter_mut().enumerate().take(Segment::len(command).unwrap_or(0)) {
                                *v += if k % 2 == 0 { at.0 } else { at.1 };
                            }
                        }
                    }
                }
                match command {
                    b'Z' => at = start,
                    b'H' => at.0 = args[0],
                    b'V' => at.1 = args[0],
                    _ => {
                        let n = Segment::len(command).unwrap_or(2);
                        at = (args[n - 2], args[n - 1]);
                    }
                }
                if command == b'M' {
                    start = at;
                }
                Segment { command, args }
            })
            .collect();
        Self::Path(out)
    }

    /// Los datos, con cada orden y cada numero separados.
    pub fn write_data(&self, out: &mut String) {
        let Self::Path(list) = self else { return };
        for (i, s) in list.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push(if s.command.eq_ignore_ascii_case(&b'z') { 'Z' } else { char::from(s.command) });
            for v in &s.args[..Segment::len(s.command).unwrap_or(0)] {
                out.push(' ');
                write_number(*v, out);
            }
        }
    }
}

/// Un numero de SVG al principio de `b` y los bytes que ocupa.
fn number(b: &[u8]) -> Option<(f32, usize)> {
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let start = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let mut end = digits(start);
    let mut any = end > start;
    if b.get(end) == Some(&b'.') {
        let after = digits(end + 1);
        any |= after > end + 1;
        end = after;
    }
    if !any {
        return None;
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let sign = end + 1 + usize::from(matches!(b.get(end + 1), Some(b'+' | b'-')));
        if digits(sign) > sign {
            end = digits(sign);
        }
    }
    let v: f32 = std::str::from_utf8(&b[..end]).ok()?.parse().ok()?;
    v.is_finite().then_some((v, end))
}

impl CssValue for PathData {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::None);
        }
        p.attempt(|p| match p.next()? {
            Token::Function(f) if f.eq_ignore_ascii_case("path") => {
                let mut inner = p.nested();
                let data = inner.string()?;
                inner.finish()?;
                Self::from_data(data)
            }
            _ => None,
        })
    }

    fn write(&self, out: &mut String) {
        if matches!(self, Self::None) {
            out.push_str("none");
            return;
        }
        let mut data = String::new();
        self.write_data(&mut data);
        out.push_str("path(");
        write_string(&data, out);
        out.push(')');
    }

    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        let (Self::Path(a), Self::Path(b)) = (self.absolute(), o.absolute()) else { return None };
        if a.len() != b.len() || a.iter().zip(&*b).any(|(x, y)| x.command != y.command) {
            return None;
        }
        let mix = |(x, y): (&Segment, &Segment)| {
            let args = std::array::from_fn(|k| {
                let v = x.args[k] + (y.args[k] - x.args[k]) * t;
                // Las dos marcas de un arco: puestas mientras la mezcla pase de cero, como Chrome.
                if x.command == b'A' && (k == 3 || k == 4) { f32::from(u8::from(v > 0.0)) } else { v }
            });
            Segment { command: x.command, args }
        };
        Some(Self::Path(a.iter().zip(&*b).map(mix).collect()))
    }
}

/// `marker-start`, `marker-mid` y `marker-end`: el `<marker>` que se pone en los vertices.
#[derive(Clone, PartialEq, Debug)]
pub enum MarkerRef {
    None,
    Url(UrlRef),
}

impl CssValue for MarkerRef {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::None);
        }
        UrlRef::parse(p, cx).map(Self::Url)
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("none"),
            Self::Url(u) => u.write(out),
        }
    }
}
