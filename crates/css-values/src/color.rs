//! Colores de CSS Color 4, `color-mix()` y colores relativos (`rgb(from ...)`, CSS Color 5).

use crate::calc::{Range, Unit, parse_number_or_percent, parse_numeric};
use crate::context::{Channels, Ctx};
use crate::named_colors::NAMED;
use crate::parser::Parser;
use crate::token::{Token, tokenize};
use crate::util::{lower, write_number, write_unit};
use std::cell::Cell;
use std::fmt::Write;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorSpace {
    /// sRGB con sintaxis heredada: hex, nombres, `rgb()`, `hsl()` y `hwb()`.
    Legacy,
    Srgb,
    /// Solo como espacio de interpolacion.
    Hsl,
    /// Solo como espacio de interpolacion.
    Hwb,
    SrgbLinear,
    DisplayP3,
    A98Rgb,
    ProphotoRgb,
    Rec2020,
    XyzD50,
    XyzD65,
    Lab,
    Lch,
    Oklab,
    Oklch,
}

impl ColorSpace {
    fn name(self) -> &'static str {
        match self {
            Self::Legacy | Self::Srgb => "srgb",
            Self::Hsl => "hsl",
            Self::Hwb => "hwb",
            Self::SrgbLinear => "srgb-linear",
            Self::DisplayP3 => "display-p3",
            Self::A98Rgb => "a98-rgb",
            Self::ProphotoRgb => "prophoto-rgb",
            Self::Rec2020 => "rec2020",
            Self::XyzD50 => "xyz-d50",
            Self::XyzD65 => "xyz-d65",
            Self::Lab => "lab",
            Self::Lch => "lch",
            Self::Oklab => "oklab",
            Self::Oklch => "oklch",
        }
    }

    fn from_name(s: &str) -> Option<Self> {
        const ALL: [ColorSpace; 14] = [
            ColorSpace::Srgb,
            ColorSpace::Hsl,
            ColorSpace::Hwb,
            ColorSpace::SrgbLinear,
            ColorSpace::DisplayP3,
            ColorSpace::A98Rgb,
            ColorSpace::ProphotoRgb,
            ColorSpace::Rec2020,
            ColorSpace::XyzD50,
            ColorSpace::XyzD65,
            ColorSpace::Lab,
            ColorSpace::Lch,
            ColorSpace::Oklab,
            ColorSpace::Oklch,
        ];
        if s.eq_ignore_ascii_case("xyz") {
            return Some(Self::XyzD65);
        }
        ALL.into_iter().find(|c| c.name().eq_ignore_ascii_case(s))
    }

    /// Indice de la componente de tono, si el espacio es polar.
    fn hue(self) -> Option<usize> {
        match self {
            Self::Hsl | Self::Hwb => Some(0),
            Self::Lch | Self::Oklch => Some(2),
            _ => None,
        }
    }

    /// Admite `color(espacio ...)`.
    fn is_predefined(self) -> bool {
        !matches!(self, Self::Legacy | Self::Hsl | Self::Hwb | Self::Lab | Self::Lch | Self::Oklab | Self::Oklch)
    }
}

thread_local! {
    static SPECIFIED: Cell<bool> = const { Cell::new(false) };
}

/// Mientras viva, los colores se escriben como se declararon (`red`, `rgb(from …)`): es el
/// valor especificado del CSSOM. Sin el se escribe su valor.
pub(crate) struct Specified(bool);

impl Specified {
    pub(crate) fn begin() -> Self {
        Self(SPECIFIED.replace(true))
    }
}

impl Drop for Specified {
    fn drop(&mut self) {
        SPECIFIED.set(self.0);
    }
}

/// Los colores del sistema, por orden alfabetico.
const SYSTEM: &[&str] = &[
    "-webkit-activelink",
    "-webkit-link",
    "accentcolor",
    "accentcolortext",
    "activeborder",
    "activecaption",
    "activetext",
    "appworkspace",
    "background",
    "buttonborder",
    "buttonface",
    "buttonhighlight",
    "buttonshadow",
    "buttontext",
    "canvas",
    "canvastext",
    "captiontext",
    "field",
    "fieldtext",
    "graytext",
    "highlight",
    "highlighttext",
    "inactiveborder",
    "inactivecaption",
    "inactivecaptiontext",
    "infobackground",
    "infotext",
    "linktext",
    "mark",
    "marktext",
    "menu",
    "menutext",
    "scrollbar",
    "selecteditem",
    "selecteditemtext",
    "threeddarkshadow",
    "threedface",
    "threedhighlight",
    "threedlightshadow",
    "threedshadow",
    "visitedtext",
    "window",
    "windowframe",
    "windowtext",
];

/// Valores de [`AbsColor::keyword`]: 0 ninguna, 1 `transparent`, despues los colores con
/// nombre y despues los del sistema.
const NAMED_KEYWORD: u8 = 2;
const SYSTEM_KEYWORD: u8 = NAMED_KEYWORD + NAMED.len() as u8;

/// Color absoluto. Las componentes `none` se guardan como NaN.
#[derive(Clone, Copy)]
pub struct AbsColor {
    pub space: ColorSpace,
    pub c: [f32; 3],
    pub alpha: f32,
    /// La palabra clave con la que se escribio; no cuenta para comparar.
    keyword: u8,
}

/// Sin la palabra clave, que no es parte del valor.
impl std::fmt::Debug for AbsColor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AbsColor").field("space", &self.space).field("c", &self.c).field("alpha", &self.alpha).finish()
    }
}

/// El color del sistema que es `text`, en su forma canonica.
pub(crate) fn system_keyword(text: &str) -> Option<&'static str> {
    SYSTEM.iter().find(|n| n.eq_ignore_ascii_case(text)).copied()
}

impl PartialEq for AbsColor {
    fn eq(&self, o: &Self) -> bool {
        let same = |a: f32, b: f32| a == b || (a.is_nan() && b.is_nan());
        self.space == o.space && same(self.alpha, o.alpha) && self.c.iter().zip(o.c).all(|(a, b)| same(*a, b))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Color {
    Current,
    Abs(AbsColor),
    /// Mezcla que depende de `currentColor`.
    Mix(Rc<ColorMix>),
    /// Color relativo a otro que depende de `currentColor`.
    Relative(Rc<RelativeColor>),
    /// Funcion ya resuelta (color relativo, `color-mix` o `light-dark` de colores fijos): su
    /// valor y como se declaro.
    Written(Rc<(AbsColor, Box<str>)>),
}

/// `funcion(from origen canales)` a la espera de saber el color de origen.
#[derive(Debug, PartialEq)]
pub struct RelativeColor {
    function: &'static str,
    origin: Color,
    /// Lo que sigue al origen, como se escribio; ya comprobado.
    channels: Box<str>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColorMix {
    pub space: ColorSpace,
    pub hue: HueMethod,
    pub a: Color,
    pub b: Color,
    /// Peso de `b`, entre 0 y 1.
    pub weight: f32,
    /// Factor sobre el alfa cuando los porcentajes suman menos del 100 %.
    pub alpha: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum HueMethod {
    #[default]
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

impl HueMethod {
    fn suffix(self) -> &'static str {
        match self {
            Self::Shorter => "",
            Self::Longer => " longer hue",
            Self::Increasing => " increasing hue",
            Self::Decreasing => " decreasing hue",
        }
    }
}

impl AbsColor {
    pub const TRANSPARENT: Self = Self { space: ColorSpace::Legacy, c: [0.0; 3], alpha: 0.0, keyword: 0 };
    pub const BLACK: Self = Self { space: ColorSpace::Legacy, c: [0.0; 3], alpha: 1.0, keyword: 0 };

    pub fn new(space: ColorSpace, c: [f32; 3], alpha: f32) -> Self {
        Self { space, c, alpha, keyword: 0 }
    }

    pub fn rgb(hex: u32) -> Self {
        let f = |s: u32| ((hex >> s) & 255) as f32 / 255.0;
        Self::new(ColorSpace::Legacy, [f(16), f(8), f(0)], 1.0)
    }

    /// Convierte a sRGB (0..1) recortado a su gama, con alfa sin premultiplicar.
    pub fn to_srgb(self) -> [f32; 4] {
        let c = self.convert(ColorSpace::Srgb).c.map(|v| zero_nan(v).clamp(0.0, 1.0));
        [c[0], c[1], c[2], zero_nan(self.alpha).clamp(0.0, 1.0)]
    }

    pub fn to_rgba8(self) -> [u8; 4] {
        self.to_srgb().map(|v| (v * 255.0).round() as u8)
    }

    pub fn convert(self, to: ColorSpace) -> Self {
        let srgb = |s| matches!(s, ColorSpace::Srgb | ColorSpace::Legacy);
        if self.space == to || (srgb(self.space) && srgb(to)) {
            return Self { space: to, keyword: 0, ..self };
        }
        let c = self.c.map(|v| f64::from(zero_nan(v)));
        let out = match (self.space, to) {
            (a, ColorSpace::Hsl) if srgb(a) => rgb_to_hsl(c),
            (a, ColorSpace::Hwb) if srgb(a) => rgb_to_hwb(c),
            _ => from_xyz(to_xyz(self.space, c), to),
        };
        let mut c = out.map(|v| v as f32);
        // Un tono sin croma carece de significado y no debe influir en la interpolacion.
        let chroma = match to {
            ColorSpace::Lch => c[1] / 100.0,
            ColorSpace::Oklch => c[1],
            ColorSpace::Hsl => c[1] / 100.0,
            ColorSpace::Hwb => 1.0 - (c[1] + c[2]) / 100.0,
            _ => 1.0,
        };
        if let Some(h) = to.hue()
            && chroma < 1e-4
        {
            c[h] = f32::NAN;
        }
        Self { space: to, c, alpha: self.alpha, keyword: 0 }
    }

    /// Interpola en `space`; `t` va de `self` a `other`.
    pub fn mix(self, other: Self, t: f32, space: ColorSpace, method: HueMethod) -> Self {
        let (mut a, mut b) = (self.convert(space), other.convert(space));
        for i in 0..3 {
            if a.c[i].is_nan() {
                a.c[i] = b.c[i];
            } else if b.c[i].is_nan() {
                b.c[i] = a.c[i];
            }
        }
        if a.alpha.is_nan() {
            a.alpha = b.alpha;
        } else if b.alpha.is_nan() {
            b.alpha = a.alpha;
        }
        if let Some(h) = space.hue() {
            let (h1, h2) = (a.c[h].rem_euclid(360.0), b.c[h].rem_euclid(360.0));
            let d = h2 - h1;
            let turn = match method {
                HueMethod::Shorter if d > 180.0 => -360.0,
                HueMethod::Shorter if d < -180.0 => 360.0,
                HueMethod::Longer if d > 0.0 && d < 180.0 => -360.0,
                HueMethod::Longer if d > -180.0 && d <= 0.0 => 360.0,
                HueMethod::Increasing if d < 0.0 => 360.0,
                HueMethod::Decreasing if d > 0.0 => -360.0,
                _ => 0.0,
            };
            (a.c[h], b.c[h]) = (h1, h2 + turn);
        }
        let lerp = |x: f32, y: f32| x + (y - x) * t;
        let alpha = lerp(a.alpha, b.alpha);
        let mut c = [0.0; 3];
        for (i, out) in c.iter_mut().enumerate() {
            *out = if space.hue() == Some(i) {
                lerp(a.c[i], b.c[i]).rem_euclid(360.0)
            } else if alpha > 0.0 {
                lerp(a.c[i] * a.alpha, b.c[i] * b.alpha) / alpha
            } else {
                lerp(a.c[i], b.c[i])
            };
        }
        // Con una curva que se pasa, el alfa puede salirse de [0, 1].
        Self { space, c, alpha: alpha.clamp(0.0, 1.0), keyword: 0 }
    }

    /// El mismo color con otro alfa.
    #[must_use]
    pub fn with_alpha(self, alpha: f32) -> Self {
        Self { alpha, keyword: 0, ..self }
    }

    fn keyword_name(self) -> Option<&'static str> {
        match self.keyword {
            0 => None,
            1 => Some("transparent"),
            k if k < SYSTEM_KEYWORD => NAMED.get(usize::from(k - NAMED_KEYWORD)).map(|n| n.0),
            k => SYSTEM.get(usize::from(k - SYSTEM_KEYWORD)).copied(),
        }
    }

    pub fn write(&self, out: &mut String) {
        use ColorSpace as S;
        if SPECIFIED.get()
            && let Some(name) = self.keyword_name()
        {
            return out.push_str(name);
        }
        let alpha = round_alpha(zero_nan(self.alpha));
        if self.space == S::Legacy {
            let [r, g, b, _] = self.to_rgba8();
            if alpha >= 1.0 {
                let _ = write!(out, "rgb({r}, {g}, {b})");
            } else {
                let _ = write!(out, "rgba({r}, {g}, {b}, ");
                write_number(alpha, out);
                out.push(')');
            }
            return;
        }
        if matches!(self.space, S::Hsl | S::Hwb) {
            return self.convert(S::Srgb).write(out);
        }
        if self.space.is_predefined() {
            let _ = write!(out, "color({} ", self.space.name());
        } else {
            let _ = write!(out, "{}(", self.space.name());
        }
        for (i, v) in self.c.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            if v.is_nan() { out.push_str("none") } else { write_number(*v, out) }
        }
        if self.alpha.is_nan() {
            out.push_str(" / none");
        } else if self.alpha < 1.0 {
            out.push_str(" / ");
            write_number(self.alpha, out);
        }
        out.push(')');
    }
}

fn zero_nan(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v }
}

/// Dos decimales si bastan para recuperar el alfa de 8 bits; si no, tres.
fn round_alpha(a: f32) -> f32 {
    let two = (a * 100.0).round() / 100.0;
    if (two * 255.0).round() == (a * 255.0).round() { two } else { (a * 1000.0).round() / 1000.0 }
}

impl Color {
    pub const TRANSPARENT: Self = Self::Abs(AbsColor::TRANSPARENT);
    pub const BLACK: Self = Self::Abs(AbsColor::BLACK);
    /// El inicial de `-webkit-tap-highlight-color` en Chrome.
    pub const TAP_HIGHLIGHT: Self = Self::Abs(AbsColor { alpha: 0.18, ..AbsColor::BLACK });

    /// Sustituye `currentColor`.
    pub fn resolve(&self, current: AbsColor) -> AbsColor {
        match self {
            Self::Current => current,
            Self::Abs(c) => *c,
            Self::Mix(m) => m.resolve(current),
            Self::Relative(r) => r.resolve(current),
            Self::Written(w) => w.0,
        }
    }

    /// El color, si no depende de `currentColor`.
    pub fn as_abs(&self) -> Option<AbsColor> {
        match self {
            Self::Abs(c) => Some(*c),
            Self::Written(w) => Some(w.0),
            _ => None,
        }
    }

    /// `value` con el texto de `declared`, escrito como se declaro.
    fn written(value: AbsColor, declared: impl FnOnce(&mut String)) -> Self {
        let _specified = Specified::begin();
        let mut text = String::new();
        declared(&mut text);
        Self::Written(Rc::new((value, text.into())))
    }

    pub fn is_transparent(&self) -> bool {
        self.as_abs().is_some_and(|c| c.alpha == 0.0)
    }

    pub fn write(&self, out: &mut String) {
        match self {
            Self::Current => out.push_str("currentcolor"),
            Self::Abs(c) => c.write(out),
            Self::Written(w) => {
                if SPECIFIED.get() {
                    out.push_str(&w.1);
                } else {
                    w.0.write(out);
                }
            }
            Self::Relative(r) => write_relative(out, r.function, &r.origin, &r.channels),
            Self::Mix(m) => {
                let _ = write!(out, "color-mix(in {}", m.space.name());
                out.push_str(m.hue.suffix());
                for (c, w) in [(&m.a, 1.0 - m.weight), (&m.b, m.weight)] {
                    out.push_str(", ");
                    c.write(out);
                    out.push(' ');
                    write_unit(w * m.alpha * 100.0, "%", out);
                }
                out.push(')');
            }
        }
    }

    pub fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Self::parse_with(p, cx, false)
    }

    /// Con `hashless`, admite el hexadecimal sin `#` del modo quirks.
    pub fn parse_with(p: &mut Parser, cx: &Ctx, hashless: bool) -> Option<Self> {
        p.attempt(|p| match p.next()? {
            Token::Ident(name) => named(&lower(name), cx).or_else(|| if hashless { hex(name).map(Self::Abs) } else { None }),
            Token::Hash { value, .. } => hex(value).map(Self::Abs),
            Token::Function(name) => {
                let inner = p.nested();
                function(&lower(name), inner, cx)
            }
            t @ (Token::Number { .. } | Token::Dimension { .. }) if hashless => {
                // Color sin almohadilla que empieza por cifra: `color: 00ff00`. Un numero
                // entero se completa con ceros a la izquierda; una dimension vale tal cual.
                let text = p.source().get(p.last_start()..p.end_offset())?;
                let padded = format!("{text:0>6}");
                let integer = matches!(t, Token::Number { int: true, signed: false, .. });
                let text = if integer { &padded } else { text };
                hex(text).filter(|_| matches!(text.len(), 3 | 6)).map(Self::Abs)
            }
            _ => None,
        })
    }

    fn depth(&self) -> usize {
        match self {
            Self::Mix(m) => 1 + m.a.depth().max(m.b.depth()),
            Self::Relative(r) => 1 + r.origin.depth(),
            _ => 0,
        }
    }

    /// La suma componente a componente, con la opacidad aplicada; `None` si alguno depende de
    /// `currentcolor`.
    pub fn add(&self, other: &Self) -> Option<Self> {
        let (a, b) = (self.as_abs()?, other.as_abs()?);
        let legacy = a.space == ColorSpace::Legacy && b.space == ColorSpace::Legacy;
        let space = if legacy { ColorSpace::Legacy } else { ColorSpace::Oklab };
        let (a, b) = (a.convert(space), b.convert(space));
        let alpha = (a.alpha + b.alpha).min(1.0);
        let mut r = a;
        for (i, c) in r.c.iter_mut().enumerate() {
            let sum = a.c[i] * a.alpha + b.c[i] * b.alpha;
            *c = if alpha > 0.0 { sum / alpha } else { 0.0 };
        }
        (r.alpha, r.keyword) = (alpha, 0);
        Some(Self::Abs(r))
    }

    /// Interpolacion para animaciones.
    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        if let (Some(a), Some(b)) = (self.as_abs(), other.as_abs()) {
            let legacy = a.space == ColorSpace::Legacy && b.space == ColorSpace::Legacy;
            let space = if legacy { ColorSpace::Legacy } else { ColorSpace::Oklab };
            return Self::Abs(a.mix(b, t, space, HueMethod::Shorter));
        }
        // Al final del tramo, el color de llegada como se escribio, sin mezcla alrededor. (Entre
        // dos fijos no: ahi el resultado va en el espacio de la mezcla, tambien al final.)
        if self == other || t == 1.0 {
            return other.clone();
        }
        // Encadenar animaciones interrumpidas no debe anidar mezclas sin fin.
        if self.depth().max(other.depth()) > 32 {
            return if t < 0.5 { self.clone() } else { other.clone() };
        }
        let mix = ColorMix { space: ColorSpace::Srgb, hue: HueMethod::Shorter, a: self.clone(), b: other.clone(), weight: t, alpha: 1.0 };
        Self::Mix(mix.into())
    }
}

impl ColorMix {
    fn resolve(&self, current: AbsColor) -> AbsColor {
        let mut c = self.a.resolve(current).mix(self.b.resolve(current), self.weight, self.space, self.hue);
        if matches!(c.space, ColorSpace::Hsl | ColorSpace::Hwb) {
            c = c.convert(ColorSpace::Srgb);
        }
        c.alpha *= self.alpha;
        c
    }
}

/// `#rgb`, `#rgba`, `#rrggbb` o `#rrggbbaa`, sin la almohadilla.
pub fn hex(s: &str) -> Option<AbsColor> {
    if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    let dup = |shift: u32| ((v >> shift) & 15) * 17;
    let (rgb, a) = match s.len() {
        3 => (dup(8) << 16 | dup(4) << 8 | dup(0), 255),
        4 => (dup(12) << 16 | dup(8) << 8 | dup(4), dup(0)),
        6 => (v, 255),
        8 => (v >> 8, v & 255),
        _ => return None,
    };
    Some(AbsColor { alpha: a as f32 / 255.0, ..AbsColor::rgb(rgb) })
}

pub fn named_color(name: &str) -> Option<AbsColor> {
    let i = NAMED.binary_search_by(|(n, _)| (*n).cmp(name)).ok()?;
    Some(AbsColor { keyword: NAMED_KEYWORD + i as u8, ..AbsColor::rgb(NAMED[i].1) })
}

fn named(name: &str, cx: &Ctx) -> Option<Color> {
    match name {
        "currentcolor" => return Some(Color::Current),
        "transparent" => return Some(Color::Abs(AbsColor { keyword: 1, ..AbsColor::TRANSPARENT })),
        _ => {}
    }
    if let Some(c) = named_color(name) {
        return Some(Color::Abs(c));
    }
    let dark = || cx.depend().is_some_and(|e| e.dark);
    system_color(name, &dark).map(Color::Abs)
}

/// Colores del sistema, con una paleta fija por esquema para no revelar el tema real.
fn system_color(name: &str, dark: &dyn Fn() -> bool) -> Option<AbsColor> {
    let (l, d) = match name {
        "canvas" | "window" | "appworkspace" | "background" => (0xffffff, 0x121212),
        "canvastext" | "windowtext" | "infotext" | "menutext" => (0x000000, 0xffffff),
        "linktext" | "-webkit-link" => (0x0000ee, 0x9e9eff),
        "visitedtext" => (0x551a8b, 0xd0adf0),
        "activetext" | "-webkit-activelink" => (0xff0000, 0xff9e9e),
        "buttonface" | "threedface" => (0xefefef, 0x6b6b6b),
        "buttontext" | "captiontext" => (0x000000, 0xffffff),
        "buttonborder" | "activeborder" | "inactiveborder" | "windowframe" | "threedhighlight" | "threedlightshadow" | "threedshadow" | "threeddarkshadow"
        | "buttonhighlight" | "buttonshadow" => (0x767676, 0x858585),
        "field" | "menu" | "infobackground" | "scrollbar" | "activecaption" | "inactivecaption" => (0xffffff, 0x3b3b3b),
        "fieldtext" => (0x000000, 0xffffff),
        "highlight" | "selecteditem" | "accentcolor" => (0x1967d2, 0x8ab4f8),
        "highlighttext" | "selecteditemtext" | "accentcolortext" => (0xffffff, 0x000000),
        "mark" => (0xffff00, 0xffff00),
        "marktext" => (0x000000, 0x000000),
        "graytext" | "inactivecaptiontext" => (0x808080, 0x808080),
        _ => return None,
    };
    let keyword = SYSTEM.binary_search(&name).map_or(0, |i| SYSTEM_KEYWORD + i as u8);
    Some(AbsColor { keyword, ..AbsColor::rgb(if dark() { d } else { l }) })
}

/// Componente: numero, porcentaje (`100% = full`) o `none`.
fn component(p: &mut Parser, cx: &Ctx, full: f32) -> Option<(f32, Unit)> {
    if p.keyword("none") {
        return Some((f32::NAN, Unit::Number));
    }
    let n = parse_numeric(p, cx)?;
    match n.unit {
        Unit::Number => Some((n.value()?, Unit::Number)),
        Unit::Percent => Some((n.value()? * full / 100.0, Unit::Percent)),
        _ => None,
    }
}

fn hue(p: &mut Parser, cx: &Ctx) -> Option<f32> {
    if p.keyword("none") {
        return Some(f32::NAN);
    }
    let n = parse_numeric(p, cx)?;
    let v = matches!(n.unit, Unit::Number | Unit::Angle).then(|| n.value())??;
    Some(v.rem_euclid(360.0))
}

fn alpha(p: &mut Parser, cx: &Ctx, legacy: bool) -> Option<f32> {
    let present = if legacy { p.comma() } else { p.delim('/') };
    if !present {
        return Some(1.0);
    }
    if !legacy && p.keyword("none") {
        return Some(f32::NAN);
    }
    parse_number_or_percent(p, cx, Range::All).map(|v| v.clamp(0.0, 1.0))
}

fn clamp01(v: f32) -> f32 {
    if v.is_nan() { v } else { v.clamp(0.0, 1.0) }
}

/// Funciones que admiten `from`, con el nombre con que se escriben.
fn relative_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "rgb" | "rgba" => "rgb",
        "hsl" | "hsla" => "hsl",
        "hwb" => "hwb",
        "lab" => "lab",
        "oklab" => "oklab",
        "lch" => "lch",
        "oklch" => "oklch",
        "color" => "color",
        _ => return None,
    })
}

/// `funcion(from origen ...)`, con `p` detras de `from`.
fn relative(function: &'static str, p: &mut Parser, cx: &Ctx) -> Option<Color> {
    let origin = Color::parse(p, cx)?;
    let channels = p.rest();
    if let Some(fixed) = origin.as_abs() {
        let value = relative_channels(function, p, fixed, cx)?;
        return Some(Color::written(value, |out| write_relative(out, function, &origin, channels)));
    }
    // Se comprueba ya con un origen cualquiera: la sintaxis no depende de el.
    relative_channels(function, p, AbsColor::BLACK, cx)?;
    Some(Color::Relative(Rc::new(RelativeColor { function, origin, channels: channels.into() })))
}

/// `funcion(from origen canales)`, con los canales en minusculas y sin espacios de mas.
fn write_relative(out: &mut String, function: &str, origin: &Color, channels: &str) {
    let _ = write!(out, "{function}(from ");
    origin.write(out);
    for word in channels.split_whitespace() {
        let _ = write!(out, " {}", word.to_ascii_lowercase());
    }
    out.push(')');
}

fn relative_channels(function: &str, p: &mut Parser, origin: AbsColor, cx: &Ctx) -> Option<AbsColor> {
    use ColorSpace as S;
    // Espacio, nombres de sus canales y lo que vale en cada uno el 100 %.
    let (space, names, full): (S, [&'static str; 3], [f32; 3]) = match function {
        "rgb" => (S::Srgb, ["r", "g", "b"], [255.0; 3]),
        "hsl" => (S::Hsl, ["h", "s", "l"], [100.0; 3]),
        "hwb" => (S::Hwb, ["h", "w", "b"], [100.0; 3]),
        "lab" => (S::Lab, ["l", "a", "b"], [100.0, 125.0, 125.0]),
        "oklab" => (S::Oklab, ["l", "a", "b"], [1.0, 0.4, 0.4]),
        "lch" => (S::Lch, ["l", "c", "h"], [100.0, 150.0, 1.0]),
        "oklch" => (S::Oklch, ["l", "c", "h"], [1.0, 0.4, 1.0]),
        _ => {
            let space = ColorSpace::from_name(p.ident()?).filter(|s| s.is_predefined())?;
            let names = if matches!(space, S::XyzD50 | S::XyzD65) { ["x", "y", "z"] } else { ["r", "g", "b"] };
            (space, names, [1.0; 3])
        }
    };
    let from = origin.convert(space);
    let scale = if function == "rgb" { 255.0 } else { 1.0 };
    let [a, b, c] = from.c.map(|v| zero_nan(v) * scale);
    let inner = cx.with_channels(Channels { names, values: [a, b, c, zero_nan(from.alpha)] });
    let mut v = [0.0; 3];
    for (i, slot) in v.iter_mut().enumerate() {
        *slot = if space.hue() == Some(i) { hue(p, &inner)? } else { component(p, &inner, full[i])?.0 };
    }
    // Sin `/`, el alfa es el del origen.
    let alpha = if !p.delim('/') {
        from.alpha
    } else if p.keyword("none") {
        f32::NAN
    } else {
        parse_number_or_percent(p, &inner, Range::All)?.clamp(0.0, 1.0)
    };
    p.finish()?;
    if inner.take_dependent() {
        cx.depend();
    }
    let srgb = |rgb: [f64; 3]| AbsColor::new(S::Srgb, rgb.map(|v| v as f32), alpha);
    let c = v.map(|v| f64::from(zero_nan(v)));
    Some(match function {
        "rgb" => AbsColor::new(S::Srgb, v.map(|v| v / 255.0), alpha),
        "hsl" => srgb(hsl_to_rgb(c)),
        "hwb" => srgb(hwb_to_rgb(c)),
        _ => AbsColor::new(space, v, alpha),
    })
}

impl RelativeColor {
    fn resolve(&self, current: AbsColor) -> AbsColor {
        let origin = self.origin.resolve(current);
        let src = crate::token::preprocess(&self.channels);
        let toks = tokenize(&src);
        let mut p = Parser::new(&src, &toks);
        relative_channels(self.function, &mut p, origin, &Ctx::parse_time(false, None)).unwrap_or(origin)
    }
}

fn function(name: &str, mut p: Parser, cx: &Ctx) -> Option<Color> {
    let p = &mut p;
    if let Some(function) = relative_name(name)
        && p.keyword("from")
    {
        return relative(function, p, cx);
    }
    let color = match name {
        "rgb" | "rgba" => {
            let (r, u) = component(p, cx, 255.0)?;
            let legacy = p.comma();
            let mut c = [r, 0.0, 0.0];
            for (i, slot) in c.iter_mut().enumerate().skip(1) {
                if i == 2 && legacy && !p.comma() {
                    return None;
                }
                let (v, w) = component(p, cx, 255.0)?;
                if legacy && w != u {
                    return None;
                }
                *slot = v;
            }
            if legacy && c.iter().any(|v| v.is_nan()) {
                return None;
            }
            let a = alpha(p, cx, legacy)?;
            // La sintaxis heredada pierde los `none`.
            AbsColor::new(ColorSpace::Legacy, c.map(|v| zero_nan(v / 255.0).clamp(0.0, 1.0)), { zero_nan(a) })
        }
        "hsl" | "hsla" => {
            let h = hue(p, cx)?;
            let legacy = p.comma();
            let (s, su) = component(p, cx, 100.0)?;
            if legacy && !p.comma() {
                return None;
            }
            let (l, lu) = component(p, cx, 100.0)?;
            if legacy && (su != Unit::Percent || lu != Unit::Percent || h.is_nan()) {
                return None;
            }
            let a = alpha(p, cx, legacy)?;
            let c = [h, s.max(0.0), l].map(|v| f64::from(zero_nan(v)));
            let rgb = hsl_to_rgb(c).map(|v| (v as f32).clamp(0.0, 1.0));
            AbsColor::new(ColorSpace::Legacy, rgb, zero_nan(a))
        }
        "hwb" => {
            let h = hue(p, cx)?;
            let w = component(p, cx, 100.0)?.0;
            let b = component(p, cx, 100.0)?.0;
            let a = alpha(p, cx, false)?;
            let c = [h, w, b].map(|v| f64::from(zero_nan(v)));
            let rgb = hwb_to_rgb(c).map(|v| (v as f32).clamp(0.0, 1.0));
            AbsColor::new(ColorSpace::Legacy, rgb, zero_nan(a))
        }
        "lab" | "oklab" => {
            let (space, l_max, ab) = if name == "lab" { (ColorSpace::Lab, 100.0, 125.0) } else { (ColorSpace::Oklab, 1.0, 0.4) };
            let l = component(p, cx, l_max)?.0;
            let a = component(p, cx, ab)?.0;
            let b = component(p, cx, ab)?.0;
            let l = if l.is_nan() { l } else { l.clamp(0.0, l_max) };
            AbsColor::new(space, [l, a, b], alpha(p, cx, false)?)
        }
        "lch" | "oklch" => {
            let (space, l_max, c_max) = if name == "lch" { (ColorSpace::Lch, 100.0, 150.0) } else { (ColorSpace::Oklch, 1.0, 0.4) };
            let l = component(p, cx, l_max)?.0;
            let c = component(p, cx, c_max)?.0;
            let h = hue(p, cx)?;
            let l = if l.is_nan() { l } else { l.clamp(0.0, l_max) };
            let c = if c.is_nan() { c } else { c.max(0.0) };
            AbsColor::new(space, [l, c, h], alpha(p, cx, false)?)
        }
        "color" => {
            let space = ColorSpace::from_name(p.ident()?).filter(|s| s.is_predefined())?;
            let mut c = [0.0; 3];
            for v in &mut c {
                *v = component(p, cx, 1.0)?.0;
            }
            AbsColor::new(space, c, alpha(p, cx, false)?)
        }
        "color-mix" => {
            let (space, hue) = interpolation_method(p)?;
            if !p.comma() {
                return None;
            }
            let (a, pa) = mix_item(p, cx)?;
            if !p.comma() {
                return None;
            }
            let (b, pb) = mix_item(p, cx)?;
            p.finish()?;
            let (pa, pb) = match (pa, pb) {
                (None, None) => (50.0, 50.0),
                (Some(a), None) => (a, 100.0 - a),
                (None, Some(b)) => (100.0 - b, b),
                (Some(a), Some(b)) => (a, b),
            };
            let total = pa + pb;
            if total <= 0.0 {
                return None;
            }
            let mix = ColorMix { space, hue, weight: pb / total, alpha: (total / 100.0).min(1.0), a, b };
            return Some(match (mix.a.as_abs(), mix.b.as_abs()) {
                (Some(_), Some(_)) => Color::written(mix.resolve(AbsColor::BLACK), |out| write_mix(out, &mix)),
                _ => Color::Mix(mix.into()),
            });
        }
        "light-dark" => {
            let light = Color::parse(p, cx)?;
            if !p.comma() {
                return None;
            }
            let dark = Color::parse(p, cx)?;
            p.finish()?;
            let used = if cx.depend().is_some_and(|e| e.dark) { &dark } else { &light };
            return Some(match used.as_abs() {
                Some(value) => Color::written(value, |out| {
                    out.push_str("light-dark(");
                    light.write(out);
                    out.push_str(", ");
                    dark.write(out);
                    out.push(')');
                }),
                None => used.clone(),
            });
        }
        _ => return None,
    };
    p.finish()?;
    let c = AbsColor { c: if color.space == ColorSpace::Legacy { color.c.map(clamp01) } else { color.c }, ..color };
    Some(Color::Abs(c))
}

/// `in <espacio> [<metodo> hue]`.
pub fn interpolation_method(p: &mut Parser) -> Option<(ColorSpace, HueMethod)> {
    if !p.keyword("in") {
        return None;
    }
    let space = ColorSpace::from_name(p.ident()?)?;
    let method = match p.peek_ident() {
        Some(m) => match &*lower(m) {
            "shorter" => Some(HueMethod::Shorter),
            "longer" => Some(HueMethod::Longer),
            "increasing" => Some(HueMethod::Increasing),
            "decreasing" => Some(HueMethod::Decreasing),
            _ => None,
        },
        None => None,
    };
    if method.is_some() {
        p.next();
        if space.hue().is_none() || !p.keyword("hue") {
            return None;
        }
    }
    Some((space, method.unwrap_or_default()))
}

/// `color-mix()` de dos colores fijos como lo escribe Chrome: sin `in oklab` ni los
/// porcentajes cuando son los de por defecto.
fn write_mix(out: &mut String, m: &ColorMix) {
    out.push_str("color-mix(");
    if m.space != ColorSpace::Oklab || m.hue != HueMethod::Shorter {
        let _ = write!(out, "in {}{}, ", m.space.name(), m.hue.suffix());
    }
    let even = m.weight == 0.5 && m.alpha == 1.0;
    for (i, (c, w)) in [(&m.a, 1.0 - m.weight), (&m.b, m.weight)].into_iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        c.write(out);
        if !even {
            out.push(' ');
            write_unit(w * m.alpha * 100.0, "%", out);
        }
    }
    out.push(')');
}

fn mix_item(p: &mut Parser, cx: &Ctx) -> Option<(Color, Option<f32>)> {
    let percent = |p: &mut Parser| {
        p.attempt(|p| {
            let n = parse_numeric(p, cx).filter(|n| n.unit == Unit::Percent)?;
            n.value().filter(|v| (0.0..=100.0).contains(v))
        })
    };
    let before = percent(p);
    let c = Color::parse(p, cx)?;
    Some((c, before.or_else(|| percent(p))))
}

// --- Conversiones, con las matrices de CSS Color 4 ---

type V3 = [f64; 3];
type M3 = [V3; 3];

const SRGB: M3 = [
    [0.412_390_799_265_959_34, 0.357_584_339_383_878, 0.180_480_788_401_834_3],
    [0.212_639_005_871_510_27, 0.715_168_678_767_756, 0.072_192_315_360_733_71],
    [0.019_330_818_715_591_82, 0.119_194_779_794_625_98, 0.950_532_152_249_660_7],
];
const P3: M3 = [
    [0.486_570_948_648_216_2, 0.265_667_693_169_093_06, 0.198_217_285_234_362_5],
    [0.228_974_564_069_748_8, 0.691_738_521_836_506_4, 0.079_286_914_093_745],
    [0.0, 0.045_113_381_858_902_64, 1.043_944_368_900_976],
];
const A98: M3 = [
    [0.576_669_042_910_130_5, 0.185_558_237_906_546_3, 0.188_228_646_234_994_7],
    [0.297_344_975_250_536_05, 0.627_363_566_255_466_1, 0.075_291_458_493_997_88],
    [0.027_031_361_386_412_34, 0.070_688_852_535_827_23, 0.991_337_536_837_638_8],
];
const PROPHOTO: M3 = [
    [0.797_760_489_672_302_7, 0.135_185_837_175_740_31, 0.031_349_349_581_524_8],
    [0.288_071_128_229_293_4, 0.711_843_217_810_101_4, 0.000_085_653_960_605_259_02],
    [0.0, 0.0, 0.825_104_602_510_460_1],
];
const REC2020: M3 = [
    [0.636_958_048_301_291_4, 0.144_616_903_586_208_32, 0.168_880_975_164_172_1],
    [0.262_700_212_011_267_1, 0.677_998_071_518_870_8, 0.059_301_716_469_861_96],
    [0.0, 0.028_072_693_049_087_428, 1.060_985_057_710_791],
];
const D65_TO_D50: M3 = [
    [1.047_929_792_544_996_9, 0.022_946_870_601_609_652, -0.050_192_266_289_205_24],
    [0.029_627_808_770_055_99, 0.990_434_426_753_879_9, -0.017_073_799_063_418_826],
    [-0.009_243_040_646_204_504, 0.015_055_191_490_298_152, 0.751_874_281_428_137_1],
];
const XYZ_TO_LMS: M3 = [
    [0.819_022_437_996_703, 0.361_906_260_052_890_4, -0.128_873_781_520_987_9],
    [0.032_983_653_932_388_5, 0.929_286_861_586_343_4, 0.036_144_666_350_642_4],
    [0.048_177_189_359_624_2, 0.264_239_531_752_730_8, 0.633_547_828_469_430_9],
];
const LMS_TO_OKLAB: M3 = [
    [0.210_454_268_309_314, 0.793_617_774_702_305_4, -0.004_072_043_011_619_3],
    [1.977_998_532_431_168_4, -2.428_592_242_048_58, 0.450_593_709_617_411],
    [0.025_904_042_465_547_8, 0.782_771_712_457_529_6, -0.808_675_754_923_077_4],
];
const D50: V3 = [0.3457 / 0.3585, 1.0, (1.0 - 0.3457 - 0.3585) / 0.3585];

fn mul(m: &M3, v: V3) -> V3 {
    m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2])
}

fn inverse(m: &M3) -> M3 {
    let c = |a: usize, b: usize, i: usize, j: usize| m[a][i] * m[b][j] - m[a][j] * m[b][i];
    let det = m[0][0] * c(1, 2, 1, 2) - m[0][1] * c(1, 2, 0, 2) + m[0][2] * c(1, 2, 0, 1);
    [
        [c(1, 2, 1, 2) / det, -c(0, 2, 1, 2) / det, c(0, 1, 1, 2) / det],
        [-c(1, 2, 0, 2) / det, c(0, 2, 0, 2) / det, -c(0, 1, 0, 2) / det],
        [c(1, 2, 0, 1) / det, -c(0, 2, 0, 1) / det, c(0, 1, 0, 1) / det],
    ]
}

fn signed(v: f64, f: impl Fn(f64) -> f64) -> f64 {
    f(v.abs()).copysign(v)
}

fn srgb_decode(v: f64) -> f64 {
    signed(v, |a| if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) })
}

fn srgb_encode(v: f64) -> f64 {
    signed(v, |a| if a > 0.003_130_8 { 1.055 * a.powf(1.0 / 2.4) - 0.055 } else { 12.92 * a })
}

const REC_A: f64 = 1.099_296_826_809_44;
const REC_B: f64 = 0.018_053_968_510_807;

fn polar(c: V3) -> V3 {
    let h = c[2].to_radians();
    [c[0], c[1] * h.cos(), c[1] * h.sin()]
}

fn rect(c: V3) -> V3 {
    [c[0], c[1].hypot(c[2]), c[2].atan2(c[1]).to_degrees().rem_euclid(360.0)]
}

fn to_xyz(space: ColorSpace, c: V3) -> V3 {
    use ColorSpace as S;
    match space {
        S::Legacy | S::Srgb => mul(&SRGB, c.map(srgb_decode)),
        S::Hsl => mul(&SRGB, hsl_to_rgb(c).map(srgb_decode)),
        S::Hwb => mul(&SRGB, hwb_to_rgb(c).map(srgb_decode)),
        S::SrgbLinear => mul(&SRGB, c),
        S::DisplayP3 => mul(&P3, c.map(srgb_decode)),
        S::A98Rgb => mul(&A98, c.map(|v| signed(v, |a| a.powf(563.0 / 256.0)))),
        S::ProphotoRgb => {
            let lin = c.map(|v| signed(v, |a| if a <= 16.0 / 512.0 { a / 16.0 } else { a.powf(1.8) }));
            mul(&inverse(&D65_TO_D50), mul(&PROPHOTO, lin))
        }
        S::Rec2020 => mul(&REC2020, c.map(|v| signed(v, |a| if a < REC_B * 4.5 { a / 4.5 } else { ((a + REC_A - 1.0) / REC_A).powf(1.0 / 0.45) }))),
        S::XyzD65 => c,
        S::XyzD50 => mul(&inverse(&D65_TO_D50), c),
        S::Lch => to_xyz(S::Lab, polar(c)),
        S::Oklch => to_xyz(S::Oklab, polar(c)),
        S::Lab => {
            const K: f64 = 24389.0 / 27.0;
            const E: f64 = 216.0 / 24389.0;
            let f1 = (c[0] + 16.0) / 116.0;
            let f = [c[1] / 500.0 + f1, f1, f1 - c[2] / 200.0];
            let cube = |f: f64| if f.powi(3) > E { f.powi(3) } else { (116.0 * f - 16.0) / K };
            let y = if c[0] > K * E { f1.powi(3) } else { c[0] / K };
            let xyz = [cube(f[0]) * D50[0], y, cube(f[2]) * D50[2]];
            mul(&inverse(&D65_TO_D50), xyz)
        }
        S::Oklab => {
            let lms = mul(&inverse(&LMS_TO_OKLAB), c);
            mul(&inverse(&XYZ_TO_LMS), lms.map(|v| v.powi(3)))
        }
    }
}

fn from_xyz(xyz: V3, to: ColorSpace) -> V3 {
    use ColorSpace as S;
    match to {
        S::Legacy | S::Srgb => mul(&inverse(&SRGB), xyz).map(srgb_encode),
        S::Hsl => rgb_to_hsl(from_xyz(xyz, S::Srgb)),
        S::Hwb => rgb_to_hwb(from_xyz(xyz, S::Srgb)),
        S::SrgbLinear => mul(&inverse(&SRGB), xyz),
        S::DisplayP3 => mul(&inverse(&P3), xyz).map(srgb_encode),
        S::A98Rgb => mul(&inverse(&A98), xyz).map(|v| signed(v, |a| a.powf(256.0 / 563.0))),
        S::ProphotoRgb => mul(&inverse(&PROPHOTO), mul(&D65_TO_D50, xyz)).map(|v| signed(v, |a| if a >= 1.0 / 512.0 { a.powf(1.0 / 1.8) } else { 16.0 * a })),
        S::Rec2020 => mul(&inverse(&REC2020), xyz).map(|v| signed(v, |a| if a > REC_B { REC_A * a.powf(0.45) - (REC_A - 1.0) } else { 4.5 * a })),
        S::XyzD65 => xyz,
        S::XyzD50 => mul(&D65_TO_D50, xyz),
        S::Lch => rect(from_xyz(xyz, S::Lab)),
        S::Oklch => rect(from_xyz(xyz, S::Oklab)),
        S::Lab => {
            let v = mul(&D65_TO_D50, xyz);
            let f = |v: f64| {
                if v > 216.0 / 24389.0 { v.cbrt() } else { (24389.0 / 27.0 * v + 16.0) / 116.0 }
            };
            let f = [f(v[0] / D50[0]), f(v[1]), f(v[2] / D50[2])];
            [116.0 * f[1] - 16.0, 500.0 * (f[0] - f[1]), 200.0 * (f[1] - f[2])]
        }
        S::Oklab => mul(&LMS_TO_OKLAB, mul(&XYZ_TO_LMS, xyz).map(f64::cbrt)),
    }
}

fn hsl_to_rgb([h, s, l]: V3) -> V3 {
    let (s, l) = (s / 100.0, l / 100.0);
    let f = |n: f64| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [f(0.0), f(8.0), f(4.0)]
}

fn hwb_to_rgb([h, w, b]: V3) -> V3 {
    let (w, b) = (w / 100.0, b / 100.0);
    if w + b >= 1.0 {
        return [w / (w + b); 3];
    }
    hsl_to_rgb([h, 100.0, 50.0]).map(|v| v * (1.0 - w - b) + w)
}

fn rgb_to_hsl([r, g, b]: V3) -> V3 {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((max + min) / 2.0, max - min);
    if d.abs() < 1e-9 {
        return [0.0, 0.0, l * 100.0];
    }
    let s = (max - l) / l.min(1.0 - l);
    let h = if max == r {
        (g - b) / d
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    [(h * 60.0).rem_euclid(360.0), s * 100.0, l * 100.0]
}

fn rgb_to_hwb(c: V3) -> V3 {
    let h = rgb_to_hsl(c)[0];
    [h, c[0].min(c[1]).min(c[2]) * 100.0, (1.0 - c[0].max(c[1]).max(c[2])) * 100.0]
}
