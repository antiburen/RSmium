//! `contain` y `contain-intrinsic-*`.

use super::{CssValue, Length, parse_length};
use crate::calc::Range;
use crate::context::Ctx;
use crate::parser::Parser;

/// `contain`: las contenciones pedidas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Contain(pub u8);

impl Contain {
    pub const NONE: Self = Self(0);
    pub const SIZE: u8 = 1;
    pub const INLINE_SIZE: u8 = 2;
    pub const LAYOUT: u8 = 4;
    pub const STYLE: u8 = 8;
    pub const PAINT: u8 = 16;
    const CONTENT: u8 = Self::LAYOUT | Self::STYLE | Self::PAINT;
    const KEYWORDS: [(&'static str, u8); 5] =
        [("size", Self::SIZE), ("inline-size", Self::INLINE_SIZE), ("layout", Self::LAYOUT), ("style", Self::STYLE), ("paint", Self::PAINT)];

    /// Pide alguna de estas.
    pub fn any(self, which: u8) -> bool {
        self.0 & which != 0
    }
}

impl CssValue for Contain {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::NONE);
        }
        if p.keyword("strict") {
            return Some(Self(Self::SIZE | Self::CONTENT));
        }
        if p.keyword("content") {
            return Some(Self(Self::CONTENT));
        }
        let mut set = 0;
        while let Some((_, bit)) = Self::KEYWORDS.iter().find(|(k, _)| p.keyword(k)) {
            // Cada una una vez; `size` e `inline-size` se excluyen.
            let taken = if bit & (Self::SIZE | Self::INLINE_SIZE) != 0 { Self::SIZE | Self::INLINE_SIZE } else { *bit };
            if set & taken != 0 {
                return None;
            }
            set |= bit;
        }
        (set != 0).then_some(Self(set))
    }

    fn write(&self, out: &mut String) {
        match self.0 {
            0 => out.push_str("none"),
            s if s == Self::SIZE | Self::CONTENT => out.push_str("strict"),
            Self::CONTENT => out.push_str("content"),
            s => {
                for (i, (k, _)) in Self::KEYWORDS.iter().filter(|(_, bit)| s & bit != 0).enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    out.push_str(k);
                }
            }
        }
    }
}

/// `contain-intrinsic-width` y `-height`: `auto? [ none | <length> ]`.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ContainIntrinsic {
    pub auto: bool,
    pub size: Option<Length>,
}

impl ContainIntrinsic {
    pub const NONE: Self = Self { auto: false, size: None };
}

impl CssValue for ContainIntrinsic {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        p.attempt(|p| {
            let auto = p.keyword("auto");
            if p.keyword("none") {
                return Some(Self { auto, size: None });
            }
            parse_length(p, cx, Range::NonNegative).map(|v| Self { auto, size: Some(Length(v)) })
        })
    }

    fn write(&self, out: &mut String) {
        if self.auto {
            out.push_str("auto ");
        }
        match self.size {
            Some(l) => l.write(out),
            None => out.push_str("none"),
        }
    }
}
