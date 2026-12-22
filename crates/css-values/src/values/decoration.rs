//! `text-emphasis-*`, `-webkit-text-stroke-width` y `-webkit-text-security`.

use super::keywords::keywords;
use super::{CssValue, Length, parse_length};
use crate::calc::Range;
use crate::context::Ctx;
use crate::parser::Parser;
use crate::util::{lower, write_string};
use std::rc::Rc;

keywords! {
    EmphasisShape { Dot = "dot", Circle = "circle", DoubleCircle = "double-circle", Triangle = "triangle",
        Sesame = "sesame" }
    TextSecurity { None = "none", Disc = "disc", Circle = "circle", Square = "square" }
}

impl TextSecurity {
    /// Con lo que se sustituye cada caracter.
    pub fn mask(self) -> Option<char> {
        match self {
            Self::None => None,
            Self::Disc => Some('\u{2022}'),
            Self::Circle => Some('\u{25E6}'),
            Self::Square => Some('\u{25A0}'),
        }
    }
}

/// `text-emphasis-style`.
#[derive(Clone, Debug, PartialEq)]
pub enum EmphasisStyle {
    None,
    Mark {
        open: bool,
        shape: EmphasisShape,
    },
    /// Una cadena: su primer caracter es la marca.
    String(Rc<str>),
}

impl EmphasisStyle {
    /// La marca que se dibuja sobre cada caracter.
    pub fn mark(&self) -> Option<char> {
        use EmphasisShape as S;
        match self {
            Self::None => None,
            Self::String(s) => s.chars().next(),
            Self::Mark { open, shape } => Some(match (shape, open) {
                (S::Dot, false) => '\u{2022}',
                (S::Dot, true) => '\u{25E6}',
                (S::Circle, false) => '\u{25CF}',
                (S::Circle, true) => '\u{25CB}',
                (S::DoubleCircle, false) => '\u{25C9}',
                (S::DoubleCircle, true) => '\u{25CE}',
                (S::Triangle, false) => '\u{25B2}',
                (S::Triangle, true) => '\u{25B3}',
                (S::Sesame, false) => '\u{FE45}',
                (S::Sesame, true) => '\u{FE46}',
            }),
        }
    }
}

impl CssValue for EmphasisStyle {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::None);
        }
        if let Some(s) = p.string() {
            return Some(Self::String(s.into()));
        }
        let fill = |p: &mut Parser| if p.keyword("filled") { Some(false) } else { p.keyword("open").then_some(true) };
        let open = fill(p);
        let shape = EmphasisShape::parse(p, cx);
        let open = open.or_else(|| fill(p));
        (open.is_some() || shape.is_some()).then(|| Self::Mark { open: open == Some(true), shape: shape.unwrap_or(EmphasisShape::Dot) })
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("none"),
            Self::String(s) => write_string(s, out),
            Self::Mark { open, shape } => {
                if *open {
                    out.push_str("open ");
                }
                out.push_str(shape.as_str());
            }
        }
    }
}

/// `text-emphasis-position`: encima o debajo (y el lado, que solo cuenta en vertical).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmphasisPosition {
    pub under: bool,
    pub left: bool,
}

impl CssValue for EmphasisPosition {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        let side = |p: &mut Parser| if p.keyword("right") { Some(false) } else { p.keyword("left").then_some(true) };
        let left = side(p);
        let under = if p.keyword("over") {
            false
        } else if p.keyword("under") {
            true
        } else {
            return None;
        };
        let left = left.or_else(|| side(p)).unwrap_or(false);
        Some(Self { under, left })
    }

    fn write(&self, out: &mut String) {
        out.push_str(if self.under { "under" } else { "over" });
        if self.left {
            out.push_str(" left");
        }
    }
}

/// `-webkit-text-stroke-width`: `thin`, `medium` y `thick` son 1, 3 y 5 partes de 48 del `em`.
pub fn text_stroke_width(p: &mut Parser, cx: &Ctx) -> Option<Length> {
    let parts = p.attempt(|p| match &*lower(p.ident()?) {
        "thin" => Some(1.0),
        "medium" => Some(3.0),
        "thick" => Some(5.0),
        _ => None,
    });
    match parts {
        Some(n) => Some(Length(cx.depend().map_or(16.0, |e| e.font.font_size.0) * n / 48.0)),
        None => parse_length(p, cx, Range::NonNegative).map(Length),
    }
}
