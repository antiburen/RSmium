//! Propiedades personalizadas registradas (`@property` y `CSS.registerProperty`): la sintaxis que
//! declaran, el valor computado segun ella y su interpolacion (CSS Properties and Values API).

use crate::calc::{LengthPercentage, Range, Unit, parse_angle, parse_integer, parse_length, parse_lp, parse_number, parse_numeric, parse_time};
use crate::color::Color;
use crate::context::{Ctx, ElementCx, ResolveUrl};
use crate::custom::CustomMap;
use crate::limits::MAX_VAR_BYTES;
use crate::parser::Parser;
use crate::token::{Token, tokenize};
use crate::util::{write_number, write_unit};
use crate::values::{CssValue, Image, Transform, TransformOp};
use std::collections::HashMap;
use std::rc::Rc;

/// Componentes que admite una sintaxis.
const MAX_ALTERNATIVES: usize = 64;

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Length,
    Number,
    Percentage,
    LengthPercentage,
    Color,
    Image,
    Url,
    Integer,
    Angle,
    Time,
    Resolution,
    TransformFunction,
    TransformList,
    CustomIdent,
    String,
    /// Una palabra concreta, con sus mayusculas.
    Keyword(Box<str>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Repeat {
    One,
    /// `+`: lista separada por espacios.
    Spaces,
    /// `#`: lista separada por comas.
    Commas,
}

#[derive(Clone, Debug, PartialEq)]
struct Component {
    kind: Kind,
    repeat: Repeat,
}

/// La sintaxis de una propiedad registrada. Sin componentes es `*`: cualquier valor.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Syntax(Vec<Component>);

impl Syntax {
    pub fn is_universal(&self) -> bool {
        self.0.is_empty()
    }

    /// Lee el descriptor `syntax`. `None` si no es una sintaxis valida.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim_matches(is_space);
        if text == "*" {
            return Some(Self::default());
        }
        let mut out = Vec::new();
        for alternative in text.split('|') {
            if out.len() == MAX_ALTERNATIVES {
                return None;
            }
            out.push(Component::parse(alternative.trim_matches(is_space))?);
        }
        Some(Self(out))
    }
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

impl Component {
    fn parse(text: &str) -> Option<Self> {
        let (name, repeat) = match text.as_bytes().last()? {
            b'+' => (&text[..text.len() - 1], Repeat::Spaces),
            b'#' => (&text[..text.len() - 1], Repeat::Commas),
            _ => (text, Repeat::One),
        };
        let kind = if let Some(data) = name.strip_prefix('<') {
            match data.strip_suffix('>')? {
                "length" => Kind::Length,
                "number" => Kind::Number,
                "percentage" => Kind::Percentage,
                "length-percentage" => Kind::LengthPercentage,
                "color" => Kind::Color,
                "image" => Kind::Image,
                "url" => Kind::Url,
                "integer" => Kind::Integer,
                "angle" => Kind::Angle,
                "time" => Kind::Time,
                "resolution" => Kind::Resolution,
                "transform-function" => Kind::TransformFunction,
                // Ya es una lista: no admite multiplicador.
                "transform-list" if repeat == Repeat::One => Kind::TransformList,
                "custom-ident" => Kind::CustomIdent,
                "string" => Kind::String,
                _ => return None,
            }
        } else {
            let toks = tokenize(name);
            let mut p = Parser::new(name, &toks);
            let ident = p.ident()?;
            if !p.at_end() || ident != name || is_wide(ident) || ident.eq_ignore_ascii_case("default") {
                return None;
            }
            Kind::Keyword(name.into())
        };
        Some(Self { kind, repeat })
    }
}

fn is_wide(s: &str) -> bool {
    ["initial", "inherit", "unset", "revert", "revert-layer"].iter().any(|k| s.eq_ignore_ascii_case(k))
}

/// Como se escribio una funcion de transformacion: el valor computado de una propiedad
/// registrada conserva su nombre y cuantos argumentos llevaba.
#[derive(Clone, Copy, PartialEq)]
struct Form {
    name: &'static str,
    args: u8,
}

const FUNCTIONS: [&str; 21] = [
    "translate",
    "translateX",
    "translateY",
    "translateZ",
    "translate3d",
    "scale",
    "scaleX",
    "scaleY",
    "scaleZ",
    "scale3d",
    "rotate",
    "rotateX",
    "rotateY",
    "rotateZ",
    "rotate3d",
    "skew",
    "skewX",
    "skewY",
    "matrix",
    "matrix3d",
    "perspective",
];

impl Form {
    /// La forma del resultado de mezclar o sumar dos funciones: la suya si es la misma.
    fn join(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (Some(a), Some(b)) if a.name == b.name => Some(Self { name: a.name, args: a.args.max(b.args) }),
            _ => None,
        }
    }

    /// Escribe `op` como esta forma; `false` si ya no es de su clase.
    fn write(self, op: &TransformOp, out: &mut String) -> bool {
        let mut list = |v: &[(f32, &str)]| {
            out.push_str(self.name);
            for (i, (x, unit)) in v.iter().enumerate() {
                out.push_str(if i > 0 { ", " } else { "(" });
                write_unit(*x, unit, out);
            }
            out.push(')');
            true
        };
        match (self.name, op) {
            ("translate" | "translateX" | "translateY" | "translateZ" | "translate3d", TransformOp::Translate(x, y, z)) => {
                out.push_str(self.name);
                out.push('(');
                match self.name {
                    "translateX" => x.write(out),
                    "translateY" => y.write(out),
                    "translateZ" => write_unit(*z, "px", out),
                    _ => {
                        x.write(out);
                        if self.name == "translate3d" || self.args > 1 {
                            out.push_str(", ");
                            y.write(out);
                        }
                        if self.name == "translate3d" {
                            out.push_str(", ");
                            write_unit(*z, "px", out);
                        }
                    }
                }
                out.push(')');
                true
            }
            ("scale", TransformOp::Scale(x, y, _)) if self.args < 2 && x == y => list(&[(*x, "")]),
            ("scale", TransformOp::Scale(x, y, _)) => list(&[(*x, ""), (*y, "")]),
            ("scaleX", TransformOp::Scale(x, ..)) => list(&[(*x, "")]),
            ("scaleY", TransformOp::Scale(_, y, _)) => list(&[(*y, "")]),
            ("scaleZ", TransformOp::Scale(_, _, z)) => list(&[(*z, "")]),
            ("scale3d", TransformOp::Scale(x, y, z)) => list(&[(*x, ""), (*y, ""), (*z, "")]),
            ("rotate" | "rotateX" | "rotateY" | "rotateZ", TransformOp::Rotate(.., a)) => list(&[(*a, "deg")]),
            ("skew", TransformOp::Skew(x, y)) if self.args < 2 && *y == 0.0 => list(&[(*x, "deg")]),
            ("skew", TransformOp::Skew(x, y)) => list(&[(*x, "deg"), (*y, "deg")]),
            ("skewX", TransformOp::Skew(x, _)) => list(&[(*x, "deg")]),
            ("skewY", TransformOp::Skew(_, y)) => list(&[(*y, "deg")]),
            _ => false,
        }
    }
}

/// Una lista de funciones con la forma de cada una.
#[derive(Clone, PartialEq)]
struct Functions {
    value: Transform,
    forms: Vec<Option<Form>>,
}

impl Functions {
    /// Lee una funcion.
    fn parse_one(&mut self, ops: &mut Vec<TransformOp>, p: &mut Parser, cx: &Ctx) -> Option<()> {
        let (name, mut inner) = p.clone().any_function()?;
        let name = FUNCTIONS.iter().find(|f| f.eq_ignore_ascii_case(name))?;
        let mut args = 1u8;
        while let Some(t) = inner.peek() {
            args = args.saturating_add(u8::from(*t == Token::Comma));
            inner.skip_component();
        }
        ops.push(TransformOp::parse(p, cx)?);
        self.forms.push(Some(Form { name, args }));
        Some(())
    }

    fn parse(p: &mut Parser, cx: &Ctx, list: bool) -> Option<Self> {
        let mut out = Self { value: Transform::none(), forms: Vec::new() };
        let mut ops = Vec::new();
        out.parse_one(&mut ops, p, cx)?;
        while list && !p.at_end() {
            out.parse_one(&mut ops, p, cx)?;
        }
        out.value = Transform(ops.into());
        Some(out)
    }

    /// `value`, resultado de juntar `self` y `other` funcion a funcion.
    fn joined(&self, other: &Self, value: Transform) -> Self {
        let at = |f: &Self, i: usize| f.forms.get(i).copied().flatten();
        let forms = (0..value.0.len()).map(|i| match (at(self, i), at(other, i)) {
            (a, b) if i >= self.forms.len() || i >= other.forms.len() => a.or(b),
            (a, b) => Form::join(a, b),
        });
        Self { forms: forms.collect(), value }
    }

    fn write(&self, out: &mut String) {
        for (i, op) in self.value.0.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            if !self.forms.get(i).copied().flatten().is_some_and(|f| f.write(op, out)) {
                op.write(out);
            }
        }
    }
}

/// Un valor ya leido segun un tipo, para escribirlo computado o interpolarlo.
#[derive(Clone, PartialEq)]
enum Item {
    Length(LengthPercentage),
    Number(f32),
    Integer(i32),
    Percentage(f32),
    Angle(f32),
    Time(f32),
    Resolution(f32),
    Color(Color),
    /// Una sola funcion (`<transform-function>`) o una lista.
    Function(Functions),
    List(Functions),
    /// Sin interpolacion.
    Text(Rc<str>),
}

impl Item {
    fn parse(kind: &Kind, p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Some(match kind {
            Kind::Length => Self::Length(LengthPercentage::Px(parse_length(p, cx, Range::All)?)),
            Kind::LengthPercentage => Self::Length(parse_lp(p, cx, Range::All)?),
            Kind::Number => Self::Number(parse_number(p, cx, Range::All)?),
            Kind::Integer => Self::Integer(parse_integer(p, cx)?),
            Kind::Percentage => p.attempt(|p| {
                let n = parse_numeric(p, cx).filter(|n| n.unit == Unit::Percent)?;
                Some(Self::Percentage(n.value()?))
            })?,
            Kind::Angle => Self::Angle(parse_angle(p, cx, false)?),
            Kind::Time => Self::Time(parse_time(p, cx, Range::All)?),
            Kind::Resolution => p.attempt(|p| {
                let n = parse_numeric(p, cx).filter(|n| n.unit == Unit::Resolution)?;
                Some(Self::Resolution(n.value().filter(|v| *v >= 0.0 || n.math)?.max(0.0)))
            })?,
            Kind::Color => Self::Color(Color::parse(p, cx)?),
            Kind::Image | Kind::Url => p.attempt(|p| {
                let mut image = Image::parse(p, cx)?;
                if let (Image::Url(u), Some(resolve)) = (&mut image, cx.resolve)
                    && let Some(absolute) = Some(&*u.url).filter(|s| !s.is_empty()).and_then(|s| resolve(s, u.base.as_deref()))
                {
                    u.url = absolute.into();
                }
                let url = matches!(image, Image::Url(_));
                if image == Image::None || (*kind == Kind::Url && !url) {
                    return None;
                }
                Some(Self::Text(image.to_css().into()))
            })?,
            Kind::TransformFunction => p.attempt(|p| Functions::parse(p, cx, false).map(Self::Function))?,
            Kind::TransformList => p.attempt(|p| Functions::parse(p, cx, true).map(Self::List))?,
            Kind::CustomIdent => p.attempt(|p| {
                let s = p.ident().filter(|s| !is_wide(s) && !s.eq_ignore_ascii_case("default"))?;
                let mut out = String::new();
                crate::util::write_ident(s, &mut out);
                Some(Self::Text(out.into()))
            })?,
            Kind::String => p.attempt(|p| match p.next()? {
                Token::Str(s) => {
                    let mut out = String::new();
                    crate::util::write_string(s, &mut out);
                    Some(Self::Text(out.into()))
                }
                _ => None,
            })?,
            Kind::Keyword(word) => p.attempt(|p| {
                let s = p.ident().filter(|s| *s == &**word)?;
                Some(Self::Text(s.into()))
            })?,
        })
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::Length(v) => v.write(out),
            Self::Number(v) => write_number(*v, out),
            Self::Integer(v) => out.push_str(&v.to_string()),
            Self::Percentage(v) => write_unit(*v, "%", out),
            Self::Angle(v) => write_unit(*v, "deg", out),
            Self::Time(v) => write_unit(*v, "s", out),
            Self::Resolution(v) => write_unit(*v, "dppx", out),
            // Lo computado es el color, no como se escribio.
            Self::Color(Color::Written(c)) => Color::Abs(c.0).write(out),
            Self::Color(c) => c.write(out),
            Self::Function(t) | Self::List(t) => t.write(out),
            Self::Text(t) => out.push_str(t),
        }
    }

    fn lerp(&self, other: &Self, t: f32) -> Option<Self> {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Some(match (self, other) {
            (Self::Length(a), Self::Length(b)) => Self::Length(a.lerp(b, t)?),
            (Self::Number(a), Self::Number(b)) => Self::Number(mix(*a, *b)),
            (Self::Integer(a), Self::Integer(b)) => Self::Integer((mix(*a as f32, *b as f32) + 0.5).floor() as i32),
            (Self::Percentage(a), Self::Percentage(b)) => Self::Percentage(mix(*a, *b)),
            (Self::Angle(a), Self::Angle(b)) => Self::Angle(mix(*a, *b)),
            (Self::Time(a), Self::Time(b)) => Self::Time(mix(*a, *b)),
            (Self::Resolution(a), Self::Resolution(b)) => Self::Resolution(mix(*a, *b).max(0.0)),
            (Self::Color(a), Self::Color(b)) => Self::Color(a.lerp(b, t)),
            (Self::Function(a), Self::Function(b)) => Self::Function(a.joined(b, a.value.lerp(&b.value, t)?)),
            (Self::List(a), Self::List(b)) => Self::List(a.joined(b, a.value.lerp(&b.value, t)?)),
            _ => return None,
        })
    }

    /// `self`, lo de debajo, mas `over` (`animation-composition: add` y `accumulate`); `None` si
    /// no se suman.
    fn composite(&self, over: &Self, accumulate: bool) -> Option<Self> {
        Some(match (self, over) {
            (Self::Length(a), Self::Length(b)) => Self::Length(a.add(b)?),
            (Self::Number(a), Self::Number(b)) => Self::Number(a + b),
            (Self::Integer(a), Self::Integer(b)) => Self::Integer(a.saturating_add(*b)),
            (Self::Percentage(a), Self::Percentage(b)) => Self::Percentage(a + b),
            (Self::Angle(a), Self::Angle(b)) => Self::Angle(a + b),
            (Self::Time(a), Self::Time(b)) => Self::Time(a + b),
            (Self::Resolution(a), Self::Resolution(b)) => Self::Resolution(a + b),
            (Self::Color(a), Self::Color(b)) => Self::Color(a.add(b)?),
            // Una funcion sola no se puede poner detras de otra: se suman sus argumentos, si es
            // la misma clase.
            (Self::Function(a), Self::Function(b)) => {
                let same = matches!((a.value.0.first(), b.value.0.first()), (Some(x), Some(y)) if std::mem::discriminant(x) == std::mem::discriminant(y));
                Self::Function(a.joined(b, same.then(|| a.value.accumulate(&b.value)).flatten()?))
            }
            (Self::List(a), Self::List(b)) if accumulate => Self::List(a.joined(b, a.value.accumulate(&b.value)?)),
            (Self::List(a), Self::List(b)) => {
                let value = a.value.add(&b.value)?;
                Self::List(Functions { value, forms: a.forms.iter().chain(&b.forms).copied().collect() })
            }
            _ => return None,
        })
    }
}

/// Las piezas de un valor que sigue un componente, y con cual.
struct Typed {
    component: usize,
    items: Vec<Item>,
}

impl Syntax {
    fn typed(&self, text: &str, cx: &Ctx) -> Option<Typed> {
        let toks = tokenize(text);
        self.0.iter().enumerate().find_map(|(component, c)| {
            let mut p = Parser::new(text, &toks);
            let mut items = vec![Item::parse(&c.kind, &mut p, cx)?];
            while c.repeat != Repeat::One && !p.at_end() {
                if c.repeat == Repeat::Commas && !p.comma() {
                    return None;
                }
                items.push(Item::parse(&c.kind, &mut p, cx)?);
            }
            p.at_end().then_some(Typed { component, items })
        })
    }

    fn write(&self, v: &Typed) -> Option<Rc<str>> {
        let comma = self.0[v.component].repeat == Repeat::Commas;
        let mut out = String::new();
        for (i, item) in v.items.iter().enumerate() {
            if i > 0 {
                out.push_str(if comma { ", " } else { " " });
            }
            item.write(&mut out);
            if out.len() > MAX_VAR_BYTES {
                return None;
            }
        }
        Some(out.into())
    }

    /// El valor computado de `text`, ya sin `var()`; `None` si no sigue la sintaxis.
    pub fn compute(&self, text: &str, cx: &Ctx) -> Option<Rc<str>> {
        if self.is_universal() {
            return Some(text.into());
        }
        let v = self.typed(text, cx)?;
        self.write(&v)
    }

    /// Entre dos valores computados. `None` si solo admiten animacion discreta.
    pub fn interpolate(&self, a: &str, b: &str, t: f32) -> Option<Rc<str>> {
        if self.is_universal() {
            return None;
        }
        let cx = Ctx::parse_time(false, None);
        let (a, b) = (self.typed(a, &cx)?, self.typed(b, &cx)?);
        if a.component != b.component || a.items.len() != b.items.len() {
            return None;
        }
        let items = a.items.iter().zip(&b.items).map(|(a, b)| a.lerp(b, t)).collect::<Option<Vec<_>>>()?;
        self.write(&Typed { component: a.component, items })
    }

    /// `over` sumado a `under`, valores computados. `None` si no se suman y queda `over`.
    pub fn composite(&self, under: &str, over: &str, accumulate: bool) -> Option<Rc<str>> {
        if self.is_universal() {
            return None;
        }
        let cx = Ctx::parse_time(false, None);
        let (a, b) = (self.typed(under, &cx)?, self.typed(over, &cx)?);
        if a.component != b.component || a.items.len() != b.items.len() {
            return None;
        }
        let items = a.items.iter().zip(&b.items).map(|(a, b)| a.composite(b, accumulate)).collect::<Option<Vec<_>>>()?;
        self.write(&Typed { component: a.component, items })
    }

    /// El valor no depende del elemento (ni de su fuente ni de la ventana), como tiene que ser un
    /// `initial-value`.
    fn independent(&self, text: &str) -> bool {
        let cx = Ctx::parse_time(false, None);
        let ok = if self.is_universal() { true } else { self.typed(text, &cx).is_some() };
        ok && !cx.take_dependent()
    }
}

/// Una propiedad registrada.
#[derive(Clone, Debug, PartialEq)]
pub struct Registration {
    pub name: Rc<str>,
    pub syntax: Syntax,
    pub inherits: bool,
    /// Tal como se escribio; `None` si no tiene.
    pub initial: Option<Rc<str>>,
    /// El inicial ya computado.
    pub computed_initial: Option<Rc<str>>,
    base: Option<Rc<str>>,
}

/// Por que no se puede registrar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterError {
    Name,
    Syntax,
    Initial,
}

impl Registration {
    /// Valida los descriptores y calcula el inicial. `base` es la URL de la hoja o del documento.
    pub fn new(name: &str, syntax: &str, inherits: bool, initial: Option<&str>, base: Option<&Rc<str>>) -> Result<Self, RegisterError> {
        if !name.starts_with("--") || name.len() < 3 {
            return Err(RegisterError::Name);
        }
        let syntax = Syntax::parse(syntax).ok_or(RegisterError::Syntax)?;
        let initial: Option<Rc<str>> = initial.map(|v| v.trim_matches(is_space).into());
        let computed_initial = match &initial {
            None if syntax.is_universal() => None,
            None => return Err(RegisterError::Initial),
            Some(v) => {
                if v.len() > MAX_VAR_BYTES || is_wide(v) || !syntax.independent(v) || uses_references(v) {
                    return Err(RegisterError::Initial);
                }
                let cx = Ctx::parse_time(false, base);
                Some(syntax.compute(v, &cx).ok_or(RegisterError::Initial)?)
            }
        };
        Ok(Self { name: name.into(), syntax, inherits, initial, computed_initial, base: base.cloned() })
    }
}

/// Como hacer absolutas las URL de los valores registrados; lo pone quien conoce la del documento.
#[derive(Clone)]
pub struct UrlResolver(pub Rc<ResolveUrl>);

impl std::fmt::Debug for UrlResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UrlResolver")
    }
}

/// Las propiedades registradas de un documento.
#[derive(Clone, Debug, Default)]
pub struct Registry {
    map: HashMap<Rc<str>, Rc<Registration>>,
    /// Los valores iniciales: el mapa del que parte la herencia.
    base: Rc<CustomMap>,
    resolver: Option<UrlResolver>,
}

impl PartialEq for Registry {
    fn eq(&self, o: &Self) -> bool {
        self.map == o.map
    }
}

impl Registry {
    /// Las registradas mas tarde sustituyen a las anteriores del mismo nombre.
    pub fn new(registrations: impl IntoIterator<Item = Rc<Registration>>, resolver: Option<UrlResolver>) -> Self {
        let map: HashMap<Rc<str>, Rc<Registration>> = registrations.into_iter().map(|r| (r.name.clone(), r)).collect();
        if map.is_empty() {
            return Self::default();
        }
        let mut map = map;
        // El inicial se computo sin conocer la URL del documento.
        if let Some(UrlResolver(resolve)) = &resolver {
            for r in map.values_mut() {
                let Some(initial) = r.initial.clone().filter(|_| !r.syntax.is_universal()) else { continue };
                let mut cx = Ctx::parse_time(false, r.base.as_ref());
                cx.resolve = Some(&**resolve);
                let computed = r.syntax.compute(&initial, &cx);
                if computed != r.computed_initial {
                    *r = Rc::new(Registration { computed_initial: computed, ..(**r).clone() });
                }
            }
        }
        let initial = map.values().filter_map(|r| Some((r.name.clone(), Some(r.computed_initial.clone()?)))).collect::<HashMap<_, _>>();
        let base = Rc::new(CustomMap::root(initial));
        Self { map, base, resolver }
    }

    /// El valor computado de `text` (ya sin `var()`, escrito en la hoja `base`) para un elemento;
    /// `None` si no sigue la sintaxis. El segundo dato dice si salio de los datos del elemento
    /// (fuente, ventana...).
    pub fn compute(&self, registration: &Registration, text: &str, base: Option<&Rc<str>>, element: &ElementCx) -> (Option<Rc<str>>, bool) {
        let mut cx = Ctx::computed(element, false, base);
        cx.resolve = self.resolver.as_ref().map(|r| &*r.0);
        let v = registration.syntax.compute(text, &cx);
        (v, cx.take_dependent())
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&Rc<Registration>> {
        self.map.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &Rc<str>> {
        self.map.keys()
    }

    /// Entre dos valores computados de `name` (`None`: invalido), con `t` de 0 a 1. Sin
    /// interpolacion posible, cambia de golpe a la mitad. El segundo dato dice si la hubo.
    pub fn mix(&self, name: &str, a: &Option<Rc<str>>, b: &Option<Rc<str>>, t: f32) -> (Option<Rc<str>>, bool) {
        let smooth = match (self.get(name), a, b) {
            (Some(r), Some(a), Some(b)) => r.syntax.interpolate(a, b, t),
            _ => None,
        };
        match smooth {
            Some(v) => (Some(v), true),
            None => (if t < 0.5 { a.clone() } else { b.clone() }, false),
        }
    }

    /// El valor de `name` en un fotograma clave con `add` o `accumulate`, sobre lo que haya
    /// debajo. Lo que no se suma queda como `over`.
    pub fn composite(&self, name: &str, under: &Option<Rc<str>>, over: &Option<Rc<str>>, accumulate: bool) -> Option<Rc<str>> {
        let sum = match (self.get(name), under, over) {
            (Some(r), Some(a), Some(b)) => r.syntax.composite(a, b, accumulate),
            _ => None,
        };
        sum.or_else(|| over.clone())
    }

    pub fn base(&self) -> &Rc<CustomMap> {
        &self.base
    }
}

/// El valor usa unidades de la fuente del propio elemento: si de el depende `font-size`,
/// forman un ciclo.
pub fn uses_font_units(text: &str) -> bool {
    tokenize(text)
        .iter()
        .any(|t| matches!(&t.token, Token::Dimension { unit, .. } if ["em", "ex", "ch", "cap", "ic", "lh"].iter().any(|u| unit.eq_ignore_ascii_case(u))))
}

fn uses_references(text: &str) -> bool {
    crate::custom::references(&tokenize(text)).0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compute(syntax: &str, value: &str) -> Option<String> {
        let cx = Ctx::parse_time(false, None);
        Syntax::parse(syntax)?.compute(value, &cx).map(|s| s.to_string())
    }

    #[test]
    fn syntax_strings() {
        for ok in ["*", " <length> | auto ", "foo | <number>+ | <percentage>#", "<transform-list>", "<color>#"] {
            assert!(Syntax::parse(ok).is_some(), "{ok}");
        }
        for bad in ["", "bad(", "<lenght>", "<transform-list>+", "<length> ||", "inherit", "a b", "<length>*"] {
            assert!(Syntax::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn computed_values_like_chrome() {
        for (syntax, value, want) in [
            ("<angle>", "0.25turn", "90deg"),
            ("<angle>", "100grad", "90deg"),
            ("<time>", "200ms", "0.2s"),
            ("<resolution>", "2x", "2dppx"),
            ("<color>", "hsl(120 100% 50%)", "rgb(0, 255, 0)"),
            ("<color>", "red", "rgb(255, 0, 0)"),
            ("<color>", "currentColor", "currentcolor"),
            ("<color>#", "red, rgb(0 0 0 / 50%)", "rgb(255, 0, 0), rgba(0, 0, 0, 0.5)"),
            ("<length-percentage>", "calc(50% + 1in)", "calc(50% + 96px)"),
            ("<number>+", "1 2 3", "1 2 3"),
            ("<string>", "'x'", "\"x\""),
            ("<transform-function>", "rotate(1turn)", "rotate(360deg)"),
            ("<length> | auto", "auto", "auto"),
            ("*", "a ( b", "a ( b"),
        ] {
            assert_eq!(compute(syntax, value).as_deref(), Some(want), "{syntax}: {value}");
        }
        for (syntax, value) in [("<integer>", "2.5"), ("<custom-ident>", "\"no\""), ("<length>", "red"), ("<length>", "10%"), ("a", "A")] {
            assert_eq!(compute(syntax, value), None, "{syntax}: {value}");
        }
    }

    #[test]
    fn interpolation_like_chrome() {
        let at = |syntax: &str, a: &str, b: &str, t: f32| Syntax::parse(syntax).unwrap().interpolate(a, b, t).map(|s| s.to_string());
        assert_eq!(at("<number>", "1", "2", 0.3).as_deref(), Some("1.3"));
        assert_eq!(at("<integer>", "0", "3", 0.5).as_deref(), Some("2"));
        assert_eq!(at("<length-percentage>", "10px", "50%", 0.5).as_deref(), Some("calc(25% + 5px)"));
        assert_eq!(at("<color>", "rgb(255, 0, 0)", "rgb(0, 0, 255)", 0.5).as_deref(), Some("rgb(128, 0, 128)"));
        assert_eq!(at("<color>", "rgba(255, 0, 0, 0)", "rgb(0, 0, 255)", 0.5).as_deref(), Some("rgba(0, 0, 255, 0.5)"));
        assert_eq!(at("<length>#", "1px, 2px", "3px, 6px", 0.5).as_deref(), Some("2px, 4px"));
        assert_eq!(at("<length>#", "1px", "3px, 6px", 0.5), None);
        assert_eq!(at("a | b", "a", "b", 0.5), None);
    }

    #[test]
    fn registration_rules() {
        let new = |syntax: &str, initial: Option<&str>| Registration::new("--x", syntax, false, initial, None);
        assert!(new("<length>", Some("1px")).is_ok());
        assert!(new("*", None).is_ok());
        assert_eq!(new("<length>", None).err(), Some(RegisterError::Initial));
        assert_eq!(new("<length>", Some("1em")).err(), Some(RegisterError::Initial));
        assert_eq!(new("<length>", Some("var(--y)")).err(), Some(RegisterError::Initial));
        assert_eq!(new("<transform-list>", Some("translate(10px, 1em)")).err(), Some(RegisterError::Initial));
        assert_eq!(new("<bad>", Some("1px")).err(), Some(RegisterError::Syntax));
        assert_eq!(Registration::new("x", "*", false, None, None).err(), Some(RegisterError::Name));
    }
}
