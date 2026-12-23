//! `scroll-snap-type` y `scroll-snap-align`.

use super::CssValue;
use super::keywords::keywords;
use crate::context::Ctx;
use crate::parser::Parser;
use crate::util::lower;

keywords! {
    SnapAxis { X = "x", Y = "y", Block = "block", Inline = "inline", Both = "both" }
    SnapAlign { None = "none", Start = "start", End = "end", Center = "center" }
    ScrollSnapStop { Normal = "normal", Always = "always" }
}

/// `scroll-snap-type`: sin eje es `none`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollSnapType {
    pub axis: Option<SnapAxis>,
    /// `mandatory`; si no, `proximity`.
    pub mandatory: bool,
}

impl ScrollSnapType {
    pub const NONE: Self = Self { axis: None, mandatory: false };
}

impl CssValue for ScrollSnapType {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::NONE);
        }
        let axis = SnapAxis::parse(p, cx)?;
        let mandatory = p.keyword("mandatory");
        if !mandatory {
            p.keyword("proximity");
        }
        Some(Self { axis: Some(axis), mandatory })
    }

    fn write(&self, out: &mut String) {
        match self.axis {
            None => out.push_str("none"),
            Some(a) => {
                out.push_str(a.as_str());
                if self.mandatory {
                    out.push_str(" mandatory");
                }
            }
        }
    }
}

/// `scroll-snap-align`: bloque y en linea.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollSnapAlign {
    pub block: SnapAlign,
    pub inline: SnapAlign,
}

impl ScrollSnapAlign {
    pub const NONE: Self = Self { block: SnapAlign::None, inline: SnapAlign::None };
}

impl CssValue for ScrollSnapAlign {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let block = SnapAlign::parse(p, cx)?;
        let inline = SnapAlign::parse(p, cx).unwrap_or(block);
        Some(Self { block, inline })
    }

    fn write(&self, out: &mut String) {
        out.push_str(self.block.as_str());
        if self.inline != self.block {
            out.push(' ');
            out.push_str(self.inline.as_str());
        }
    }
}
