//! Fuentes, texto, listas, contadores, contenido generado y cursores.

use super::{CssValue, Ident, Image, Length, UrlRef, image_set, mix, write_joined};
use crate::calc::*;
use crate::context::Ctx;
use crate::parser::Parser;
use crate::util::{lower, write_ident, write_number, write_string, write_unit};
use std::rc::Rc;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum FontFamily {
    Named(Rc<str>),
    Generic(GenericFamily),
}

super::keywords::keywords! {
    GenericFamily { Standard = "-webkit-standard", Serif = "serif", SansSerif = "sans-serif", Monospace = "monospace",
        Cursive = "cursive", Fantasy = "fantasy", SystemUi = "system-ui", UiSerif = "ui-serif",
        UiSansSerif = "ui-sans-serif",
        UiMonospace = "ui-monospace", UiRounded = "ui-rounded", Math = "math",
        Emoji = "emoji", Fangsong = "fangsong" }
    CursorKind { Auto = "auto", Default = "default", None = "none",
        ContextMenu = "context-menu", Help = "help", Pointer = "pointer",
        Progress = "progress", Wait = "wait", Cell = "cell", Crosshair = "crosshair",
        Text = "text", VerticalText = "vertical-text", Alias = "alias", Copy = "copy",
        Move = "move", NoDrop = "no-drop", NotAllowed = "not-allowed",
        Grab = "grab" | "-webkit-grab", Grabbing = "grabbing" | "-webkit-grabbing",
        EResize = "e-resize", NResize = "n-resize", NeResize = "ne-resize",
        NwResize = "nw-resize", SResize = "s-resize", SeResize = "se-resize",
        SwResize = "sw-resize", WResize = "w-resize", EwResize = "ew-resize",
        NsResize = "ns-resize", NeswResize = "nesw-resize", NwseResize = "nwse-resize",
        ColResize = "col-resize", RowResize = "row-resize", AllScroll = "all-scroll",
        ZoomIn = "zoom-in" | "-webkit-zoom-in", ZoomOut = "zoom-out" | "-webkit-zoom-out" }
}

impl CssValue for FontFamily {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if let Some(s) = p.string() {
            return Some(Self::Named(s.into()));
        }
        let first = Ident::custom(p, &[])?;
        let mut name = String::from(&*first.0);
        let mut words = 1;
        while let Some(w) = p.ident() {
            name.push(' ');
            name.push_str(w);
            words += 1;
        }
        if words == 1
            && let Some(g) = GenericFamily::from_keyword(&lower(&name))
        {
            return Some(Self::Generic(g));
        }
        Some(Self::Named(name.into()))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Named(n) if is_plain_family(n) => out.push_str(n),
            Self::Named(n) => write_string(n, out),
            // La de por defecto, que no es `serif`: Chrome la nombra asi en el valor calculado.
            Self::Generic(GenericFamily::Standard) => out.push_str("\"Times New Roman\""),
            Self::Generic(g) => out.push_str(g.as_str()),
        }
    }
}

/// Como Chrome: un nombre va sin comillas si es un solo identificador que no se confunde con una
/// familia generica ni con una palabra reservada.
fn is_plain_family(name: &str) -> bool {
    let start = |c: char| c.is_ascii_alphabetic() || c == '_' || !c.is_ascii();
    let mut chars = name.chars();
    let first = match chars.next() {
        Some('-') => chars.next(),
        c => c,
    };
    first.is_some_and(start)
        && chars.all(|c| start(c) || c.is_ascii_digit() || c == '-')
        && !["serif", "sans-serif", "cursive", "fantasy", "monospace", "system-ui", "math", "inherit", "initial", "unset", "revert", "revert-layer", "default"]
            .iter()
            .any(|k| name.eq_ignore_ascii_case(k))
}

/// Peso entre 1 y 1000.
#[derive(Clone, Copy, PartialEq, Debug, PartialOrd)]
pub struct FontWeight(pub f32);

impl FontWeight {
    pub const NORMAL: Self = Self(400.0);
    pub const BOLD: Self = Self(700.0);
}

impl CssValue for FontWeight {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let k = p.attempt(|p| {
            let k = lower(p.ident()?);
            let parent = |cx: &Ctx| cx.depend().map_or(400.0, |e| e.parent_font.font_weight.0);
            Some(Self(match &*k {
                "normal" => 400.0,
                "bold" => 700.0,
                "bolder" => match parent(cx) {
                    w if w < 350.0 => 400.0,
                    w if w < 550.0 => 700.0,
                    w => w.max(900.0),
                },
                "lighter" => match parent(cx) {
                    w if w < 550.0 => w.min(100.0),
                    w if w < 750.0 => 400.0,
                    _ => 700.0,
                },
                _ => return None,
            }))
        });
        k.or_else(|| {
            p.attempt(|p| {
                let n = parse_numeric(p, cx).filter(|n| n.unit == Unit::Number)?;
                let v = n.value()?;
                if n.math {
                    return Some(Self(v.clamp(1.0, 1000.0)));
                }
                (1.0..=1000.0).contains(&v).then_some(Self(v))
            })
        })
    }
    fn write(&self, out: &mut String) {
        write_number(self.0, out);
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some(Self(mix(self.0, o.0, t).clamp(1.0, 1000.0)))
    }
    fn add(&self, o: &Self) -> Option<Self> {
        Some(Self((self.0 + o.0).clamp(1.0, 1000.0)))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FontStyle {
    Normal,
    Italic,
    /// Inclinacion en grados.
    Oblique(f32),
}

impl CssValue for FontStyle {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("normal") {
            return Some(Self::Normal);
        }
        if p.keyword("italic") {
            return Some(Self::Italic);
        }
        if p.keyword("oblique") {
            let a = parse_angle(p, cx, false).unwrap_or(14.0);
            return (-90.0..=90.0).contains(&a).then_some(Self::Oblique(a));
        }
        None
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Normal => out.push_str("normal"),
            Self::Italic => out.push_str("italic"),
            Self::Oblique(a) => {
                out.push_str("oblique");
                if *a != 14.0 {
                    out.push(' ');
                    write_unit(*a, "deg", out);
                }
            }
        }
    }
}

/// Anchura de la fuente en porcentaje (100 = normal).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct FontStretch(pub f32);

impl FontStretch {
    pub(crate) fn keyword(p: &mut Parser) -> Option<Self> {
        p.attempt(|p| {
            Some(Self(match &*lower(p.ident()?) {
                "ultra-condensed" => 50.0,
                "extra-condensed" => 62.5,
                "condensed" => 75.0,
                "semi-condensed" => 87.5,
                "normal" => 100.0,
                "semi-expanded" => 112.5,
                "expanded" => 125.0,
                "extra-expanded" => 150.0,
                "ultra-expanded" => 200.0,
                _ => return None,
            }))
        })
    }
}

impl CssValue for FontStretch {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Self::keyword(p).or_else(|| {
            p.attempt(|p| {
                let n = parse_numeric(p, cx).filter(|n| n.unit == Unit::Percent)?;
                n.value().filter(|v| *v >= 0.0).map(Self)
            })
        })
    }
    fn write(&self, out: &mut String) {
        write_unit(self.0, "%", out);
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some(Self(mix(self.0, o.0, t).max(0.0)))
    }
    fn add(&self, o: &Self) -> Option<Self> {
        Some(Self(self.0 + o.0))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LineHeight {
    Normal,
    /// Multiplo del tamano de fuente del elemento que lo usa (se hereda el factor).
    Number(f32),
    /// Pixeles.
    Length(f32),
}

impl LineHeight {
    /// Altura usada en px; `normal` la aporta quien conoce la fuente.
    pub fn resolve(&self, font_size: f32, normal: impl FnOnce() -> f32) -> f32 {
        match self {
            Self::Normal => normal(),
            Self::Number(n) => n * font_size,
            Self::Length(l) => *l,
        }
    }
}

impl CssValue for LineHeight {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("normal") {
            return Some(Self::Normal);
        }
        if let Some(n) = parse_number(p, cx, Range::NonNegative) {
            return Some(Self::Number(n));
        }
        let lp = parse_lp(p, cx, Range::NonNegative)?;
        let size = if lp.has_percent() { cx.depend().map_or(16.0, |e| e.font.font_size.0) } else { 0.0 };
        Some(Self::Length(lp.resolve_non_negative(size)))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Normal => out.push_str("normal"),
            Self::Number(n) => write_number(*n, out),
            Self::Length(l) => write_unit(*l, "px", out),
        }
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (Self::Number(a), Self::Number(b)) => Some(Self::Number(mix(*a, *b, t))),
            (Self::Length(a), Self::Length(b)) => Some(Self::Length(mix(*a, *b, t))),
            _ => None,
        }
    }
    fn add(&self, o: &Self) -> Option<Self> {
        match (self, o) {
            (Self::Number(a), Self::Number(b)) => Some(Self::Number(a + b)),
            (Self::Length(a), Self::Length(b)) => Some(Self::Length(a + b)),
            _ => None,
        }
    }
}

/// Los px de las palabras de `font-size`, como Chrome: con los tamanos de fabrica (16, y 13 de ancho
/// fijo) son los de su tabla, no un multiplo; con otros, el multiplo.
fn keyword_size(at: usize, base: f32) -> f32 {
    const DEFAULT: [f32; 8] = [9.0, 10.0, 13.0, 16.0, 18.0, 24.0, 32.0, 48.0];
    const MONOSPACE: [f32; 8] = [9.0, 10.0, 12.0, 13.0, 16.0, 20.0, 26.0, 39.0];
    const FACTORS: [f32; 8] = [0.6, 0.75, 8.0 / 9.0, 1.0, 1.2, 1.5, 2.0, 3.0];
    if base == 16.0 {
        DEFAULT[at]
    } else if base == 13.0 {
        MONOSPACE[at]
    } else {
        base * FACTORS[at]
    }
}

/// `font-size`: se resuelve siempre a px, respecto a la fuente del padre.
pub(crate) fn font_size(p: &mut Parser, cx: &Ctx) -> Option<Length> {
    let k = p.attempt(|p| {
        let k = lower(p.ident()?);
        // Lugar de la palabra en la escala.
        let at = match &*k {
            "xx-small" => 0,
            "x-small" => 1,
            "small" => 2,
            "medium" => 3,
            "large" => 4,
            "x-large" => 5,
            "xx-large" => 6,
            "xxx-large" | "-webkit-xxx-large" => 7,
            "larger" => return Some(cx.depend().map_or(16.0, |e| e.parent_font.font_size.0) * 1.2),
            "smaller" => {
                return Some(cx.depend().map_or(16.0, |e| e.parent_font.font_size.0) / 1.2);
            }
            _ => return None,
        };
        let base = cx.depend().map_or(16.0, |e| if e.monospace { e.device.default_monospace_size } else { e.device.default_font_size });
        Some(keyword_size(at, base))
    });
    if let Some(v) = k {
        return Some(Length(v));
    }
    let lp = parse_lp_quirky(p, cx, Range::NonNegative)?;
    let parent = if lp.has_percent() { cx.depend().map_or(16.0, |e| e.parent_font.font_size.0) } else { 0.0 };
    Some(Length(lp.resolve_non_negative(parent)))
}

/// Etiqueta OpenType con su valor: `font-feature-settings` y `font-variation-settings`.
#[derive(Clone, PartialEq, Debug)]
pub struct FontSetting {
    pub tag: [u8; 4],
    pub value: f32,
}

impl FontSetting {
    fn tag(p: &mut Parser) -> Option<[u8; 4]> {
        let s = p.string()?;
        let b: [u8; 4] = s.as_bytes().try_into().ok()?;
        b.iter().all(|c| (0x20..0x7f).contains(c)).then_some(b)
    }

    pub(crate) fn parse_feature(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let tag = Self::tag(p)?;
        let value = if p.keyword("on") {
            1.0
        } else if p.keyword("off") {
            0.0
        } else {
            parse_integer(p, cx).filter(|v| *v >= 0).map_or(1.0, |v| v as f32)
        };
        Some(Self { tag, value })
    }
}

impl CssValue for FontSetting {
    const EMPTY: Option<&'static str> = Some("normal");

    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Some(Self { tag: Self::tag(p)?, value: parse_number(p, cx, Range::All)? })
    }
    fn write(&self, out: &mut String) {
        write_string(&String::from_utf8_lossy(&self.tag), out);
        out.push(' ');
        write_number(self.value, out);
    }
}

/// Lista de ajustes donde `normal` es la lista vacia.
pub(crate) fn font_settings(p: &mut Parser, cx: &Ctx, one: fn(&mut Parser, &Ctx) -> Option<FontSetting>) -> Option<super::List<FontSetting>> {
    if p.keyword("normal") {
        return Some(super::List::empty());
    }
    p.comma_list(|p| one(p, cx)).map(Into::into)
}

#[derive(Clone, PartialEq, Debug)]
pub enum VerticalAlign {
    Baseline,
    Sub,
    Super,
    Top,
    TextTop,
    Middle,
    Bottom,
    TextBottom,
    /// Desplazamiento sobre la linea base; los porcentajes son de `line-height`.
    Length(LengthPercentage),
}

impl CssValue for VerticalAlign {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let k = p.attempt(|p| {
            Some(match &*lower(p.ident()?) {
                "baseline" => Self::Baseline,
                "sub" => Self::Sub,
                "super" => Self::Super,
                "top" => Self::Top,
                "text-top" => Self::TextTop,
                "middle" | "-webkit-baseline-middle" => Self::Middle,
                "bottom" => Self::Bottom,
                "text-bottom" => Self::TextBottom,
                _ => return None,
            })
        });
        k.or_else(|| parse_lp_quirky(p, cx, Range::All).map(Self::Length))
    }
    fn write(&self, out: &mut String) {
        out.push_str(match self {
            Self::Baseline => "baseline",
            Self::Sub => "sub",
            Self::Super => "super",
            Self::Top => "top",
            Self::TextTop => "text-top",
            Self::Middle => "middle",
            Self::Bottom => "bottom",
            Self::TextBottom => "text-bottom",
            Self::Length(l) => return l.write(out),
        });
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

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TextDecorationLine {
    pub underline: bool,
    pub overline: bool,
    pub line_through: bool,
}

impl CssValue for TextDecorationLine {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::default());
        }
        let mut v = Self::default();
        let mut any = false;
        loop {
            let slot = match p.peek_ident().map(lower).as_deref() {
                Some("underline") => &mut v.underline,
                Some("overline") => &mut v.overline,
                Some("line-through") => &mut v.line_through,
                // `blink` se acepta y no hace nada.
                Some("blink") => {
                    p.next();
                    any = true;
                    continue;
                }
                _ => break,
            };
            if std::mem::replace(slot, true) {
                return None;
            }
            p.next();
            any = true;
        }
        any.then_some(v)
    }
    fn write(&self, out: &mut String) {
        let names = [(self.underline, "underline"), (self.overline, "overline"), (self.line_through, "line-through")];
        let on: Vec<&str> = names.iter().filter(|n| n.0).map(|n| n.1).collect();
        out.push_str(&if on.is_empty() { "none".into() } else { on.join(" ") });
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum TextOverflow {
    Clip,
    Ellipsis,
    Text(Rc<str>),
}

impl CssValue for TextOverflow {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("clip") {
            return Some(Self::Clip);
        }
        if p.keyword("ellipsis") {
            return Some(Self::Ellipsis);
        }
        p.string().map(|s| Self::Text(s.into()))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Clip => out.push_str("clip"),
            Self::Ellipsis => out.push_str("ellipsis"),
            Self::Text(s) => write_string(s, out),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TabSize {
    /// Numero de espacios.
    Spaces(f32),
    Length(f32),
}

impl CssValue for TabSize {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if let Some(n) = parse_number(p, cx, Range::NonNegative) {
            return Some(Self::Spaces(n));
        }
        parse_length(p, cx, Range::NonNegative).map(Self::Length)
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Spaces(n) => write_number(*n, out),
            Self::Length(l) => write_unit(*l, "px", out),
        }
    }
    fn add(&self, o: &Self) -> Option<Self> {
        match (self, o) {
            (Self::Spaces(a), Self::Spaces(b)) => Some(Self::Spaces(a + b)),
            (Self::Length(a), Self::Length(b)) => Some(Self::Length(a + b)),
            _ => None,
        }
    }
}

/// `color-scheme`. Sin ninguno de los dos, es `normal`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ColorScheme {
    pub light: bool,
    pub dark: bool,
    pub only: bool,
}

impl ColorScheme {
    /// Indica si el elemento debe usar la paleta oscura.
    pub fn use_dark(&self, prefers_dark: bool) -> bool {
        self.dark && (prefers_dark || !self.light)
    }
}

impl CssValue for ColorScheme {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("normal") {
            return Some(Self::default());
        }
        let mut v = Self::default();
        let mut any = false;
        while let Some(i) = Ident::custom(p, &["normal"]) {
            match &*lower(&i.0) {
                "light" => v.light = true,
                "dark" => v.dark = true,
                "only" if !v.only => v.only = true,
                "only" => return None,
                _ => {}
            }
            any = true;
        }
        // `only` necesita al menos un esquema.
        (any && !(v.only && !v.light && !v.dark)).then_some(v)
    }
    fn write(&self, out: &mut String) {
        let names = [(self.light, "light"), (self.dark, "dark"), (self.only, "only")];
        let on: Vec<&str> = names.iter().filter(|n| n.0).map(|n| n.1).collect();
        out.push_str(&if on.is_empty() { "normal".into() } else { on.join(" ") });
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum ListStyleType {
    None,
    /// `disc`, `decimal`, `lower-alpha`... o el nombre de un `@counter-style`.
    Named(Ident),
    Text(Rc<str>),
}

impl ListStyleType {
    pub fn named(s: &str) -> Self {
        Self::Named(Ident(s.into()))
    }
}

impl CssValue for ListStyleType {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::None);
        }
        if let Some(s) = p.string() {
            return Some(Self::Text(s.into()));
        }
        let i = Ident::custom(p, &[])?;
        // Los estilos predefinidos no distinguen mayusculas.
        Some(Self::Named(Ident(lower(&i.0).into())))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("none"),
            Self::Named(i) => i.write(out),
            Self::Text(s) => write_string(s, out),
        }
    }
}

/// `-webkit-locale`: el idioma del elemento, que pone el atributo `lang` y con el que se eligen
/// las fuentes de las genericas y de los ideogramas.
#[derive(Clone, PartialEq, Debug)]
pub enum Locale {
    Auto,
    Lang(Rc<str>),
}

impl CssValue for Locale {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        p.string().map(|s| Self::Lang(s.into()))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::Lang(l) => write_string(l, out),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Quotes {
    Auto,
    None,
    /// Pares de apertura y cierre por nivel de anidamiento.
    Pairs(Rc<[(Rc<str>, Rc<str>)]>),
}

impl CssValue for Quotes {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        if p.keyword("none") {
            return Some(Self::None);
        }
        let mut v = Vec::new();
        while let Some(open) = p.string() {
            v.push((open.into(), p.string()?.into()));
        }
        (!v.is_empty()).then(|| Self::Pairs(v.into()))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::None => out.push_str("none"),
            Self::Pairs(v) => {
                for (i, (a, b)) in v.iter().enumerate() {
                    out.push_str(if i > 0 { " " } else { "" });
                    write_string(a, out);
                    out.push(' ');
                    write_string(b, out);
                }
            }
        }
    }
}

/// Elemento de `counter-reset`, `counter-increment` o `counter-set`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CounterChange {
    pub name: Ident,
    pub value: i32,
}

impl CounterChange {
    fn list(p: &mut Parser, cx: &Ctx, default: i32) -> Option<super::List<Self>> {
        if p.keyword("none") {
            return Some(super::List::empty());
        }
        let mut v = Vec::new();
        while let Some(name) = Ident::custom(p, &["none"]) {
            v.push(Self { name, value: parse_integer(p, cx).unwrap_or(default) });
        }
        (!v.is_empty()).then(|| v.into())
    }

    pub(crate) fn parse_increment(p: &mut Parser, cx: &Ctx) -> Option<super::List<Self>> {
        Self::list(p, cx, 1)
    }

    pub(crate) fn parse_reset(p: &mut Parser, cx: &Ctx) -> Option<super::List<Self>> {
        Self::list(p, cx, 0)
    }
}

impl CssValue for CounterChange {
    const SEPARATOR: &'static str = " ";
    const EMPTY: Option<&'static str> = Some("none");

    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let name = Ident::custom(p, &["none"])?;
        Some(Self { name, value: parse_integer(p, cx).unwrap_or(0) })
    }
    fn write(&self, out: &mut String) {
        self.name.write(out);
        out.push(' ');
        out.push_str(&self.value.to_string());
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Content {
    Normal,
    None,
    Items(Rc<[ContentItem]>),
}

#[derive(Clone, PartialEq, Debug)]
pub enum ContentItem {
    Text(Rc<str>),
    Image(Image),
    Counter {
        name: Ident,
        style: ListStyleType,
    },
    /// Todos los contadores con ese nombre, de fuera adentro, unidos por `separator`.
    Counters {
        name: Ident,
        separator: Rc<str>,
        style: ListStyleType,
    },
    /// Valor del atributo indicado en el elemento de origen; sin el, el segundo texto.
    Attr(Rc<str>, Rc<str>),
    OpenQuote,
    CloseQuote,
    NoOpenQuote,
    NoCloseQuote,
}

impl CssValue for Content {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("normal") {
            return Some(Self::Normal);
        }
        if p.keyword("none") {
            return Some(Self::None);
        }
        let mut items = Vec::new();
        loop {
            if let Some(s) = p.string() {
                items.push(ContentItem::Text(s.into()));
            } else if let Some(i) = Image::parse_some(p, cx) {
                items.push(ContentItem::Image(i));
            } else if let Some(k) = p.attempt(|p| {
                Some(match &*lower(p.ident()?) {
                    "open-quote" => ContentItem::OpenQuote,
                    "close-quote" => ContentItem::CloseQuote,
                    "no-open-quote" => ContentItem::NoOpenQuote,
                    "no-close-quote" => ContentItem::NoCloseQuote,
                    _ => return None,
                })
            }) {
                items.push(k);
            } else if let Some((name, mut f)) = p.any_function() {
                let style = |f: &mut Parser| {
                    if !f.comma() {
                        return Some(ListStyleType::named("decimal"));
                    }
                    ListStyleType::parse(f, cx)
                };
                items.push(match &*lower(name) {
                    "counter" => {
                        let name = Ident::custom(&mut f, &["none"])?;
                        ContentItem::Counter { name, style: style(&mut f)? }
                    }
                    "counters" => {
                        let name = Ident::custom(&mut f, &["none"])?;
                        let separator = f.comma().then(|| f.string())??.into();
                        ContentItem::Counters { name, separator, style: style(&mut f)? }
                    }
                    "attr" => {
                        let name = f.ident()?.into();
                        let fallback = if f.comma() { f.string()?.into() } else { "".into() };
                        ContentItem::Attr(name, fallback)
                    }
                    _ => return None,
                });
                f.finish()?;
            } else {
                break;
            }
        }
        // Texto alternativo: se valida y se descarta.
        if p.delim('/') {
            let mut any = false;
            while p.string().is_some() || p.function("attr").is_some() {
                any = true;
            }
            if !any {
                return None;
            }
        }
        (!items.is_empty()).then(|| Self::Items(items.into()))
    }
    fn write(&self, out: &mut String) {
        let items = match self {
            Self::Normal => return out.push_str("normal"),
            Self::None => return out.push_str("none"),
            Self::Items(i) => i,
        };
        for (i, item) in items.iter().enumerate() {
            out.push_str(if i > 0 { " " } else { "" });
            let style = |s: &ListStyleType, out: &mut String| {
                if *s != ListStyleType::named("decimal") {
                    out.push_str(", ");
                    s.write(out);
                }
                out.push(')');
            };
            match item {
                ContentItem::Text(s) => write_string(s, out),
                ContentItem::Image(i) => i.write(out),
                ContentItem::Counter { name, style: s } => {
                    out.push_str("counter(");
                    name.write(out);
                    style(s, out);
                }
                ContentItem::Counters { name, separator, style: s } => {
                    out.push_str("counters(");
                    name.write(out);
                    out.push_str(", ");
                    write_string(separator, out);
                    style(s, out);
                }
                ContentItem::Attr(a, fallback) => {
                    out.push_str("attr(");
                    write_ident(a, out);
                    if !fallback.is_empty() {
                        out.push_str(", ");
                        write_string(fallback, out);
                    }
                    out.push(')');
                }
                ContentItem::OpenQuote => out.push_str("open-quote"),
                ContentItem::CloseQuote => out.push_str("close-quote"),
                ContentItem::NoOpenQuote => out.push_str("no-open-quote"),
                ContentItem::NoCloseQuote => out.push_str("no-close-quote"),
            }
        }
    }
}

/// Imagen de cursor con su punto activo.
pub type CursorImage = (UrlRef, Option<(f32, f32)>);

#[derive(Clone, PartialEq, Debug)]
pub struct Cursor {
    /// Imagenes por orden de preferencia.
    pub images: Rc<[CursorImage]>,
    pub kind: CursorKind,
}

impl CssValue for Cursor {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let mut images = Vec::new();
        let image = |p: &mut Parser| {
            UrlRef::parse(p, cx).or_else(|| {
                p.attempt(|p| {
                    let (name, inner) = p.any_function()?;
                    matches!(&*lower(name), "image-set" | "-webkit-image-set").then_some(())?;
                    match image_set(inner, cx)? {
                        Image::Url(u) => Some(u),
                        _ => None,
                    }
                })
            })
        };
        while let Some(u) = image(p) {
            let spot = p.attempt(|p| Some((parse_number(p, cx, Range::All)?, parse_number(p, cx, Range::All)?)));
            images.push((u, spot));
            if !p.comma() {
                return None;
            }
        }
        Some(Self { images: images.into(), kind: CursorKind::parse(p, cx)? })
    }
    fn write(&self, out: &mut String) {
        for (u, spot) in self.images.iter() {
            u.write(out);
            if let Some((x, y)) = spot {
                out.push(' ');
                write_number(*x, out);
                out.push(' ');
                write_number(*y, out);
            }
            out.push_str(", ");
        }
        out.push_str(self.kind.as_str());
    }
}

/// `touch-action`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TouchAction {
    pub pan_x: bool,
    pub pan_y: bool,
    pub pinch_zoom: bool,
    /// `auto` o `manipulation` frente a una lista explicita.
    pub double_tap_zoom: bool,
}

impl TouchAction {
    pub const AUTO: Self = Self { pan_x: true, pan_y: true, pinch_zoom: true, double_tap_zoom: true };
    pub const NONE: Self = Self { pan_x: false, pan_y: false, pinch_zoom: false, double_tap_zoom: false };
}

impl CssValue for TouchAction {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::AUTO);
        }
        if p.keyword("none") {
            return Some(Self::NONE);
        }
        if p.keyword("manipulation") {
            return Some(Self { double_tap_zoom: false, ..Self::AUTO });
        }
        let mut v = Self::NONE;
        let mut any = false;
        loop {
            let slot = match p.peek_ident().map(lower).as_deref() {
                Some("pan-x" | "pan-left" | "pan-right") => &mut v.pan_x,
                Some("pan-y" | "pan-up" | "pan-down") => &mut v.pan_y,
                Some("pinch-zoom") => &mut v.pinch_zoom,
                _ => break,
            };
            if std::mem::replace(slot, true) {
                return None;
            }
            p.next();
            any = true;
        }
        any.then_some(v)
    }
    fn write(&self, out: &mut String) {
        if *self == Self::AUTO {
            return out.push_str("auto");
        }
        if *self == (Self { double_tap_zoom: false, ..Self::AUTO }) {
            return out.push_str("manipulation");
        }
        let names = [(self.pan_x, "pan-x"), (self.pan_y, "pan-y"), (self.pinch_zoom, "pinch-zoom")];
        let on: Vec<&str> = names.iter().filter(|n| n.0).map(|n| n.1).collect();
        out.push_str(&if on.is_empty() { "none".into() } else { on.join(" ") });
    }
}

/// Lista de identificadores separados por espacios donde `none` es la lista vacia
/// (`container-name`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NameList(pub Rc<[Ident]>);

impl CssValue for NameList {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self(Rc::new([])));
        }
        let mut v = Vec::new();
        while let Some(i) = Ident::custom(p, &["none", "and", "or", "not"]) {
            v.push(i);
        }
        (!v.is_empty()).then(|| Self(v.into()))
    }
    fn write(&self, out: &mut String) {
        if self.0.is_empty() {
            return out.push_str("none");
        }
        write_joined(&self.0, " ", out);
    }
}

/// `will-change`: la lista vacia es `auto`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WillChange(pub Rc<[Ident]>);

impl CssValue for WillChange {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self(Rc::new([])));
        }
        let v = p.comma_list(|p| Ident::custom(p, &["auto", "none", "will-change"]))?;
        Some(Self(v.into()))
    }
    fn write(&self, out: &mut String) {
        if self.0.is_empty() {
            return out.push_str("auto");
        }
        write_joined(&self.0, ", ", out);
    }
}

/// `text-size-adjust`: en escritorio no cambia nada, tampoco en Chrome. `none` computa 100%.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TextSizeAdjust {
    Auto,
    Percent(f32),
}

impl CssValue for TextSizeAdjust {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        if p.keyword("none") {
            return Some(Self::Percent(100.0));
        }
        p.attempt(|p| {
            let n = parse_numeric(p, cx).filter(|n| n.unit == Unit::Percent)?;
            let v = n.value().filter(|v| *v >= 0.0 || n.math)?;
            Some(Self::Percent(v.max(0.0)))
        })
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::Percent(v) => crate::util::write_unit(*v, "%", out),
        }
    }
}
