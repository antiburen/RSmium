//! Condiciones de `@media`, `@supports` y `@container`.

use crate::calc::{Unit, parse_numeric};
use crate::context::{Ctx, ElementCx};
use crate::device::{Contrast, Device, MediaType};
use crate::parser::Parser;
use crate::token::Token;
use crate::util::lower;

/// Condicion booleana con logica de tres valores: lo desconocido no es ni cierto ni falso.
#[derive(Clone, Debug, PartialEq)]
pub enum Condition<F> {
    Feature(F),
    Not(Box<Condition<F>>),
    And(Vec<Condition<F>>),
    Or(Vec<Condition<F>>),
    Unknown,
}

impl<F> Condition<F> {
    /// Lee una condicion completa. `leaf` interpreta el contenido de un parentesis que no
    /// sea otra condicion; `function` las funciones (`selector()`, `style()`...).
    #[doc(hidden)] // interno de rsm-css
    pub fn parse(p: &mut Parser, leaf: &mut dyn FnMut(&mut Parser) -> Option<F>, function: &mut dyn FnMut(&str, &mut Parser) -> Option<F>) -> Option<Self> {
        if p.keyword("not") {
            return Some(Self::Not(Self::in_parens(p, leaf, function)?.into()));
        }
        let first = Self::in_parens(p, leaf, function)?;
        let mut rest = Vec::new();
        let mut and = None;
        loop {
            let is_and = match p.peek_ident().map(lower).as_deref() {
                Some("and") => true,
                Some("or") => false,
                _ => break,
            };
            // No se pueden mezclar `and` y `or` al mismo nivel.
            if *and.get_or_insert(is_and) != is_and {
                return None;
            }
            p.next();
            rest.push(Self::in_parens(p, leaf, function)?);
        }
        Some(match and {
            None => first,
            Some(is_and) => {
                rest.insert(0, first);
                if is_and { Self::And(rest) } else { Self::Or(rest) }
            }
        })
    }

    fn in_parens(p: &mut Parser, leaf: &mut dyn FnMut(&mut Parser) -> Option<F>, function: &mut dyn FnMut(&str, &mut Parser) -> Option<F>) -> Option<Self> {
        if let Some((name, mut inner)) = p.any_function() {
            // Una funcion desconocida es valida y de resultado desconocido.
            return Some(function(&lower(name), &mut inner).map_or(Self::Unknown, Self::Feature));
        }
        let mut inner = p.parens()?;
        let mut nested = inner.clone();
        // La profundidad esta acotada por el anidamiento maximo de bloques del cursor.
        if let Some(c) = Self::parse(&mut nested, leaf, function).filter(|_| nested.at_end()) {
            return Some(c);
        }
        Some(match leaf(&mut inner).filter(|_| inner.at_end()) {
            Some(f) => Self::Feature(f),
            None => Self::Unknown,
        })
    }

    #[doc(hidden)] // interno de rsm-css
    pub fn eval(&self, feature: &dyn Fn(&F) -> Option<bool>) -> Option<bool> {
        match self {
            Self::Feature(f) => feature(f),
            Self::Not(c) => c.eval(feature).map(|v| !v),
            Self::And(v) => {
                let r: Vec<Option<bool>> = v.iter().map(|c| c.eval(feature)).collect();
                if r.contains(&Some(false)) {
                    Some(false)
                } else if r.contains(&None) {
                    None
                } else {
                    Some(true)
                }
            }
            Self::Or(v) => {
                let r: Vec<Option<bool>> = v.iter().map(|c| c.eval(feature)).collect();
                if r.contains(&Some(true)) {
                    Some(true)
                } else if r.contains(&None) {
                    None
                } else {
                    Some(false)
                }
            }
            Self::Unknown => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmp {
    Eq,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Cmp {
    fn test(self, a: f32, b: f32) -> bool {
        match self {
            Self::Eq => a == b,
            Self::Lt => a < b,
            Self::Le => a <= b,
            Self::Gt => a > b,
            Self::Ge => a >= b,
        }
    }

    fn flipped(self) -> Self {
        match self {
            Self::Lt => Self::Gt,
            Self::Le => Self::Ge,
            Self::Gt => Self::Lt,
            Self::Ge => Self::Le,
            Self::Eq => Self::Eq,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FeatureValue {
    /// Longitud en px, numero, resolucion en dppx o proporcion.
    Number(f32),
    Ident(Box<str>),
}

/// Caracteristica consultada: `nombre`, `nombre: valor` o una comparacion de rango. Las
/// comparaciones se leen como `caracteristica <cmp> valor`.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaFeature {
    pub name: Box<str>,
    pub tests: Vec<(Cmp, FeatureValue)>,
}

impl MediaFeature {
    fn value(p: &mut Parser, cx: &Ctx) -> Option<FeatureValue> {
        if let Some(n) = parse_numeric(p, cx) {
            let v = n.value()?;
            return match n.unit {
                // `a / b` es una proporcion.
                Unit::Number if p.delim('/') => {
                    let d = parse_numeric(p, cx).filter(|d| d.unit == Unit::Number)?.value()?;
                    Some(FeatureValue::Number(if d == 0.0 { f32::INFINITY } else { v / d }))
                }
                Unit::Number | Unit::Length | Unit::Resolution => Some(FeatureValue::Number(v)),
                _ => None,
            };
        }
        p.ident().map(|i| FeatureValue::Ident(lower(i).into()))
    }

    fn cmp(p: &mut Parser) -> Option<Cmp> {
        p.attempt(|p| {
            let c = match p.next()? {
                Token::Delim('=') => return Some(Cmp::Eq),
                Token::Delim('<') => Cmp::Lt,
                Token::Delim('>') => Cmp::Gt,
                _ => return None,
            };
            Some(match (p.peek_raw(), c) {
                (Some(Token::Delim('=')), Cmp::Lt) => {
                    p.next_raw();
                    Cmp::Le
                }
                (Some(Token::Delim('=')), _) => {
                    p.next_raw();
                    Cmp::Ge
                }
                _ => c,
            })
        })
    }

    pub(crate) fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        // `valor <cmp> nombre [<cmp> valor]`
        let leading = p.attempt(|p| {
            let v = Self::value(p, cx).filter(|v| matches!(v, FeatureValue::Number(_)))?;
            Some((v, Self::cmp(p)?))
        });
        let name = lower(p.ident()?);
        let name = name.strip_prefix("-webkit-").unwrap_or(&name);
        let mut tests = Vec::new();
        if let Some((v, c)) = leading {
            tests.push((c.flipped(), v));
            if let Some(c2) = Self::cmp(p) {
                // Ambas comparaciones deben ir en el mismo sentido.
                let dir = |c: Cmp| matches!(c, Cmp::Lt | Cmp::Le);
                if c == Cmp::Eq || c2 == Cmp::Eq || dir(c) != dir(c2) {
                    return None;
                }
                tests.push((c2, Self::value(p, cx)?));
            }
            return Some(Self { name: name.into(), tests });
        }
        if p.colon() {
            let v = Self::value(p, cx)?;
            let (name, cmp) = match name.strip_prefix("min-") {
                Some(n) => (n, Cmp::Ge),
                None => match name.strip_prefix("max-") {
                    Some(n) => (n, Cmp::Le),
                    None => (name, Cmp::Eq),
                },
            };
            if cmp != Cmp::Eq && !matches!(v, FeatureValue::Number(_)) {
                return None;
            }
            return Some(Self { name: name.into(), tests: vec![(cmp, v)] });
        }
        if let Some(c) = Self::cmp(p) {
            tests.push((c, Self::value(p, cx)?));
        }
        Some(Self { name: name.into(), tests })
    }

    /// Evalua contra el valor actual de la caracteristica; `None` si no se conoce.
    pub(crate) fn eval(&self, actual: Option<FeatureValue>) -> Option<bool> {
        let actual = actual?;
        if self.tests.is_empty() {
            return Some(match actual {
                FeatureValue::Number(n) => n != 0.0,
                // Sin valor, la pregunta es si hay algo: ninguna preferencia es que no.
                FeatureValue::Ident(i) => !matches!(&*i, "none" | "no-preference"),
            });
        }
        Some(self.tests.iter().all(|(cmp, want)| match (&actual, want) {
            (FeatureValue::Number(a), FeatureValue::Number(b)) => cmp.test(*a, *b),
            (FeatureValue::Ident(a), FeatureValue::Ident(b)) => *cmp == Cmp::Eq && a == b,
            _ => false,
        }))
    }
}

impl Device {
    /// Valor de una caracteristica de medios; `None` si no se reconoce.
    pub(crate) fn feature(&self, name: &str) -> Option<FeatureValue> {
        let num = |v: f32| Some(FeatureValue::Number(v));
        let id = |s: &str| Some(FeatureValue::Ident(s.into()));
        let name = name.strip_prefix("-webkit-").unwrap_or(name);
        match name {
            "width" => num(self.width),
            "height" => num(self.height),
            "device-width" => num(self.screen_width),
            "device-height" => num(self.screen_height),
            "aspect-ratio" => num(self.width / self.height.max(f32::MIN_POSITIVE)),
            "device-aspect-ratio" => num(self.screen_width / self.screen_height.max(f32::MIN_POSITIVE)),
            "orientation" => id(if self.height >= self.width { "portrait" } else { "landscape" }),
            "resolution" | "device-pixel-ratio" => num(self.dppx),
            "color" => num(8.0),
            "color-index" | "monochrome" | "grid" => num(0.0),
            "color-gamut" => id("srgb"),
            "dynamic-range" | "video-dynamic-range" => id("standard"),
            "hover" | "any-hover" => id(if self.hover { "hover" } else { "none" }),
            "pointer" | "any-pointer" => id(if self.fine_pointer { "fine" } else { "coarse" }),
            "prefers-color-scheme" => id(if self.prefers_dark { "dark" } else { "light" }),
            "prefers-reduced-motion" => id(if self.prefers_reduced_motion { "reduce" } else { "no-preference" }),
            "prefers-reduced-transparency" => id(if self.prefers_reduced_transparency { "reduce" } else { "no-preference" }),
            "prefers-reduced-data" => id("no-preference"),
            "prefers-contrast" => id(match self.prefers_contrast {
                Contrast::NoPreference => "no-preference",
                Contrast::More => "more",
                Contrast::Less => "less",
                Contrast::Custom => "custom",
            }),
            "forced-colors" => id(if self.forced_colors { "active" } else { "none" }),
            "inverted-colors" => id("none"),
            "scripting" => id(if self.scripting { "enabled" } else { "none" }),
            "update" => id(if self.media == MediaType::Print { "none" } else { "fast" }),
            "overflow-block" => id(if self.media == MediaType::Print { "paged" } else { "scroll" }),
            "overflow-inline" => id(if self.media == MediaType::Print { "none" } else { "scroll" }),
            "display-mode" => id("browser"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaQuery {
    pub negated: bool,
    /// `None` equivale a `all`.
    pub media_type: Option<Box<str>>,
    pub condition: Option<Condition<MediaFeature>>,
}

/// Lista de consultas separadas por comas. Vacia, se cumple siempre.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MediaList {
    pub queries: Vec<MediaQuery>,
    /// Texto original, para CSSOM.
    pub text: Box<str>,
}

impl MediaQuery {
    /// `not all`: lo que vale una consulta mal formada.
    fn never() -> Self {
        Self { negated: true, media_type: None, condition: None }
    }

    fn parse(p: &mut Parser) -> Option<Self> {
        // En una consulta de medios, las unidades relativas son las iniciales.
        let cx = Ctx::parse_time(false, None);
        let mut leaf = |p: &mut Parser| MediaFeature::parse(p, &cx);
        let mut function = |_: &str, _: &mut Parser| None;
        let mut q = Self { negated: false, media_type: None, condition: None };
        let typed = p.attempt(|p| {
            let negated = p.keyword("not");
            if !negated {
                p.keyword("only");
            }
            let t = lower(p.ident()?);
            (!matches!(&*t, "and" | "or" | "not" | "only" | "layer")).then_some((negated, t))
        });
        match typed {
            Some((negated, t)) => {
                q.negated = negated;
                q.media_type = (&*t != "all").then(|| (&*t).into());
                if p.keyword("and") {
                    // Tras el tipo no se admite `or` en el nivel superior.
                    let c = Condition::parse(p, &mut leaf, &mut function)?;
                    if matches!(c, Condition::Or(_)) {
                        return None;
                    }
                    q.condition = Some(c);
                }
            }
            None => q.condition = Some(Condition::parse(p, &mut leaf, &mut function)?),
        }
        p.finish()?;
        Some(q)
    }

    fn matches(&self, device: &Device) -> bool {
        let type_ok = match self.media_type.as_deref() {
            None => true,
            Some("screen") => device.media == MediaType::Screen,
            Some("print") => device.media == MediaType::Print,
            Some(_) => false,
        };
        let cond = match &self.condition {
            None => Some(true),
            Some(c) => c.eval(&|f| f.eval(device.feature(&f.name))),
        };
        // Un resultado desconocido hace falsa la consulta, negada o no.
        match (type_ok, cond) {
            (_, None) => false,
            (t, Some(c)) => (t && c) != self.negated,
        }
    }
}

impl MediaList {
    pub fn parse(p: &mut Parser) -> Self {
        let text = p.rest().into();
        let mut queries = Vec::new();
        while !p.at_end() {
            let mut item = p.until(|t| *t == Token::Comma);
            queries.push(MediaQuery::parse(&mut item).unwrap_or_else(MediaQuery::never));
            p.comma();
        }
        Self { queries, text }
    }

    pub fn parse_str(text: &str) -> Self {
        let src = crate::token::preprocess(text);
        let toks = crate::token::tokenize(&src);
        Self::parse(&mut Parser::new(&src, &toks))
    }

    pub fn matches(&self, device: &Device) -> bool {
        self.queries.is_empty() || self.queries.iter().any(|q| q.matches(device))
    }
}

/// Condicion de `@container`: caracteristicas de tamano del contenedor.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerCondition {
    pub name: Option<Box<str>>,
    pub condition: Condition<MediaFeature>,
    pub text: Box<str>,
    /// Usa unidades que dependen del contenedor (`em`, `rem`, `cqw`...).
    relative: bool,
}

impl ContainerCondition {
    #[doc(hidden)] // interno de rsm-css
    pub fn parse(p: &mut Parser) -> Option<Self> {
        let cx = Ctx::parse_time(false, None);
        let condition = Self::parse_with(p, &cx)?;
        Some(Self { relative: cx.take_dependent(), ..condition })
    }

    fn parse_with(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let text = p.rest().into();
        let name = p.attempt(|p| {
            let n = p.ident()?;
            (!["not", "and", "or", "none"].iter().any(|k| n.eq_ignore_ascii_case(k))).then_some(n)
        });
        let mut leaf = |p: &mut Parser| MediaFeature::parse(p, cx);
        // style() y scroll-state() no se evaluan: quedan como desconocidas.
        let mut function = |_: &str, _: &mut Parser| None;
        let condition = Condition::parse(p, &mut leaf, &mut function)?;
        p.finish()?;
        Some(Self { name: name.map(Into::into), condition, text, relative: false })
    }

    /// Si hay que evaluarla con [`Self::matches_in`].
    #[doc(hidden)] // interno de rsm-css
    pub fn is_relative(&self) -> bool {
        self.relative
    }

    /// Como [`Self::matches`], con las unidades resueltas contra el contenedor, `element`.
    #[doc(hidden)] // interno de rsm-css
    pub fn matches_in(&self, element: &ElementCx, width: Option<f32>, height: Option<f32>, vertical: bool) -> bool {
        let src = crate::token::preprocess(&self.text);
        let toks = crate::token::tokenize(&src);
        let cx = Ctx::computed(element, false, None);
        Self::parse_with(&mut Parser::new(&src, &toks), &cx).is_some_and(|c| c.matches(width, height, vertical))
    }

    /// La condicion tal como se escribio, sin el nombre del contenedor.
    pub fn query_text(&self) -> &str {
        let text = self.text.trim();
        if self.name.is_none() {
            return text;
        }
        text[text.find(|c: char| c.is_whitespace() || c == '(').unwrap_or(text.len())..].trim_start()
    }

    /// Evalua contra un contenedor de tamano conocido en los ejes indicados.
    #[doc(hidden)] // interno de rsm-css
    pub fn matches(&self, width: Option<f32>, height: Option<f32>, vertical: bool) -> bool {
        let (inline, block) = if vertical { (height, width) } else { (width, height) };
        let num = |v: Option<f32>| v.map(FeatureValue::Number);
        self.condition
            .eval(&|f| {
                f.eval(match &*f.name {
                    "width" => num(width),
                    "height" => num(height),
                    "inline-size" => num(inline),
                    "block-size" => num(block),
                    "aspect-ratio" => num(Some(width? / height?.max(f32::MIN_POSITIVE))),
                    "orientation" => Some(FeatureValue::Ident(if height? >= width? { "portrait" } else { "landscape" }.into())),
                    _ => None,
                })
            })
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_without_value_are_false_by_default() {
        let m = |q: &str, d: &Device| MediaList::parse_str(q).matches(d);
        let normal = Device::default();
        let reduced = Device { prefers_reduced_motion: true, ..Device::default() };
        assert!(!m("(prefers-reduced-motion)", &normal) && m("(prefers-reduced-motion: no-preference)", &normal));
        assert!(m("(prefers-reduced-motion)", &reduced) && m("(prefers-reduced-motion: reduce)", &reduced));
        assert!(!m("(prefers-contrast)", &normal) && m("(prefers-color-scheme)", &normal));
    }
}
