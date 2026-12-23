//! Rejillas: pistas, areas con nombre y lineas.

use super::{CssValue, Ident};
use crate::calc::*;
use crate::context::Ctx;
use crate::limits::MAX_GRID_LINE;
use crate::parser::Parser;
use crate::token::Token;
use crate::util::{lower, write_string, write_unit};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, PartialEq, Debug)]
pub enum TrackBreadth {
    Auto,
    MinContent,
    MaxContent,
    Length(LengthPercentage),
    /// Fraccion `fr`.
    Flex(f32),
}

#[derive(Clone, PartialEq, Debug)]
pub enum TrackSize {
    Breadth(TrackBreadth),
    MinMax(TrackBreadth, TrackBreadth),
    FitContent(LengthPercentage),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RepeatCount {
    Number(u32),
    AutoFill,
    AutoFit,
}

#[derive(Clone, PartialEq, Debug)]
pub enum TrackItem {
    /// Nombres de la linea situada en este punto.
    Names(Rc<[Ident]>),
    Size(TrackSize),
    /// Las repeticiones no contienen otras repeticiones. Las numericas no vienen expandidas.
    Repeat(RepeatCount, Rc<[TrackItem]>),
}

/// `grid-template-columns` y `grid-template-rows`.
#[derive(Clone, PartialEq, Debug)]
pub enum GridTemplate {
    None,
    /// `subgrid` con sus nombres de linea (solo items `Names` y `Repeat`).
    Subgrid(Rc<[TrackItem]>),
    Tracks(Rc<[TrackItem]>),
}

impl TrackBreadth {
    fn read(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let k = p.attempt(|p| match &*lower(p.ident()?) {
            "auto" => Some(Self::Auto),
            "min-content" => Some(Self::MinContent),
            "max-content" => Some(Self::MaxContent),
            _ => None,
        });
        if k.is_some() {
            return k;
        }
        if let Some(l) = parse_lp(p, cx, Range::NonNegative) {
            return Some(Self::Length(l));
        }
        p.attempt(|p| {
            let n = parse_numeric(p, cx).filter(|n| n.unit == Unit::Flex)?;
            n.value().filter(|v| *v >= 0.0).map(Self::Flex)
        })
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::MinContent => out.push_str("min-content"),
            Self::MaxContent => out.push_str("max-content"),
            Self::Length(l) => l.write(out),
            Self::Flex(f) => write_unit(*f, "fr", out),
        }
    }
}

/// Interpola listas iguales pista a pista; lo que no se puede mezclar salta a la mitad.
fn lerp_items(a: &[TrackItem], b: &[TrackItem], t: f32) -> Option<Vec<TrackItem>> {
    let breadth = |a: &TrackBreadth, b: &TrackBreadth| match (a, b) {
        (TrackBreadth::Flex(a), TrackBreadth::Flex(b)) => TrackBreadth::Flex((a + (b - a) * t).max(0.0)),
        (TrackBreadth::Length(x), TrackBreadth::Length(y)) => x.lerp(y, t).map_or_else(|| a.clone(), TrackBreadth::Length),
        _ => (if t < 0.5 { a } else { b }).clone(),
    };
    if a.len() != b.len() {
        return None;
    }
    let item = |(a, b): (&TrackItem, &TrackItem)| {
        Some(match (a, b) {
            (TrackItem::Size(a), TrackItem::Size(b)) => TrackItem::Size(match (a, b) {
                (TrackSize::Breadth(a), TrackSize::Breadth(b)) => TrackSize::Breadth(breadth(a, b)),
                (TrackSize::MinMax(a, c), TrackSize::MinMax(b, d)) => TrackSize::MinMax(breadth(a, b), breadth(c, d)),
                _ => (if t < 0.5 { a } else { b }).clone(),
            }),
            (TrackItem::Names(_), TrackItem::Names(_)) => (if t < 0.5 { a } else { b }).clone(),
            (TrackItem::Repeat(n, a), TrackItem::Repeat(m, b)) if n == m => TrackItem::Repeat(*n, lerp_items(a, b, t)?.into()),
            _ => return None,
        })
    };
    a.iter().zip(b).map(item).collect()
}

impl TrackSize {
    pub const AUTO: Self = Self::Breadth(TrackBreadth::Auto);

    /// Admite una cantidad de pistas conocida de antemano, como exige `auto-fill`.
    fn is_fixed(&self) -> bool {
        match self {
            Self::Breadth(b) => matches!(b, TrackBreadth::Length(_)),
            Self::MinMax(a, b) => matches!(a, TrackBreadth::Length(_)) || matches!(b, TrackBreadth::Length(_)),
            Self::FitContent(_) => false,
        }
    }
}

impl CssValue for TrackSize {
    const SEPARATOR: &'static str = " ";

    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if let Some(mut f) = p.function("minmax") {
            let min = TrackBreadth::read(&mut f, cx).filter(|b| !matches!(b, TrackBreadth::Flex(_)))?;
            let max = f.comma().then(|| TrackBreadth::read(&mut f, cx))??;
            f.finish()?;
            return Some(Self::MinMax(min, max));
        }
        if let Some(mut f) = p.function("fit-content") {
            let l = parse_lp(&mut f, cx, Range::NonNegative)?;
            f.finish()?;
            return Some(Self::FitContent(l));
        }
        TrackBreadth::read(p, cx).map(Self::Breadth)
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Breadth(b) => b.write(out),
            Self::MinMax(a, b) => {
                out.push_str("minmax(");
                a.write(out);
                out.push_str(", ");
                b.write(out);
                out.push(')');
            }
            Self::FitContent(l) => {
                out.push_str("fit-content(");
                l.write(out);
                out.push(')');
            }
        }
    }
}

fn line_names(p: &mut Parser) -> Option<Option<Rc<[Ident]>>> {
    if p.peek() != Some(&Token::SquareOpen) {
        return Some(None);
    }
    p.next();
    let mut inner = p.nested();
    let mut names = Vec::new();
    while !inner.at_end() {
        names.push(Ident::custom(&mut inner, &["span", "auto"])?);
    }
    Some(Some(names.into()))
}

/// `repeat()` sin anidar. `sizes` indica si contiene pistas o solo nombres (subgrid).
fn repeat(p: &mut Parser, cx: &Ctx, sizes: bool) -> Option<TrackItem> {
    let mut f = p.function("repeat")?;
    let count = if f.keyword("auto-fill") {
        RepeatCount::AutoFill
    } else if sizes && f.keyword("auto-fit") {
        RepeatCount::AutoFit
    } else {
        let n = parse_integer(&mut f, cx).filter(|n| *n >= 1)?;
        RepeatCount::Number(n.min(MAX_GRID_LINE) as u32)
    };
    if !f.comma() {
        return None;
    }
    let mut items = Vec::new();
    let mut found = false;
    while !f.at_end() {
        if let Some(n) = line_names(&mut f)? {
            found |= !sizes;
            items.push(TrackItem::Names(n));
            continue;
        }
        if !sizes {
            return None;
        }
        let size = TrackSize::parse(&mut f, cx)?;
        if !matches!(count, RepeatCount::Number(_)) && !size.is_fixed() {
            return None;
        }
        found = true;
        items.push(TrackItem::Size(size));
    }
    found.then(|| TrackItem::Repeat(count, items.into()))
}

impl GridTemplate {
    /// Lee pistas hasta que deja de haberlas; con `stop_at_slash` sirve a los shorthands.
    pub(crate) fn read_tracks(p: &mut Parser, cx: &Ctx) -> Option<Vec<TrackItem>> {
        let mut items = Vec::new();
        let (mut tracks, mut auto, mut flexible) = (false, 0, false);
        loop {
            if let Some(n) = line_names(p)? {
                if matches!(items.last(), Some(TrackItem::Names(_))) {
                    return None;
                }
                items.push(TrackItem::Names(n));
                continue;
            }
            if let Some(Token::Function(f)) = p.peek()
                && f.eq_ignore_ascii_case("repeat")
            {
                let r = repeat(p, cx, true)?;
                if let TrackItem::Repeat(count, inner) = &r {
                    if matches!(count, RepeatCount::Number(_)) {
                        flexible |= inner.iter().any(|i| matches!(i, TrackItem::Size(s) if !s.is_fixed()));
                    } else {
                        auto += 1;
                    }
                }
                items.push(r);
                tracks = true;
                continue;
            }
            match TrackSize::parse(p, cx) {
                Some(s) => {
                    flexible |= !s.is_fixed();
                    tracks = true;
                    items.push(TrackItem::Size(s));
                }
                None => break,
            }
        }
        (tracks && auto <= 1 && !(auto == 1 && flexible)).then_some(items)
    }
}

fn write_items(items: &[TrackItem], out: &mut String) {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        match item {
            TrackItem::Names(n) => {
                out.push('[');
                super::write_joined(n, " ", out);
                out.push(']');
            }
            TrackItem::Size(s) => s.write(out),
            TrackItem::Repeat(count, inner) => {
                out.push_str("repeat(");
                match count {
                    RepeatCount::Number(n) => out.push_str(&n.to_string()),
                    RepeatCount::AutoFill => out.push_str("auto-fill"),
                    RepeatCount::AutoFit => out.push_str("auto-fit"),
                }
                out.push_str(", ");
                write_items(inner, out);
                out.push(')');
            }
        }
    }
}

impl CssValue for GridTemplate {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self::None);
        }
        if p.keyword("subgrid") {
            let mut items = Vec::new();
            loop {
                if let Some(n) = line_names(p)? {
                    items.push(TrackItem::Names(n));
                } else if matches!(p.peek(), Some(Token::Function(_))) {
                    items.push(repeat(p, cx, false)?);
                } else {
                    return Some(Self::Subgrid(items.into()));
                }
            }
        }
        Self::read_tracks(p, cx).map(|t| Self::Tracks(t.into()))
    }
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (Self::Tracks(a), Self::Tracks(b)) => Some(Self::Tracks(lerp_items(a, b, t)?.into())),
            _ => None,
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("none"),
            Self::Subgrid(i) => {
                out.push_str("subgrid");
                if !i.is_empty() {
                    out.push(' ');
                    write_items(i, out);
                }
            }
            Self::Tracks(i) => write_items(i, out),
        }
    }
}

/// `grid-template-areas`.
#[derive(Clone, PartialEq, Debug)]
pub struct GridAreas(pub Option<Rc<AreaGrid>>);

#[derive(PartialEq, Debug)]
pub struct AreaGrid {
    pub columns: u32,
    /// Filas con sus celdas; `None` es una celda sin nombre.
    pub rows: Vec<Vec<Option<Ident>>>,
    pub areas: Vec<NamedArea>,
}

/// Area rectangular; los finales son exclusivos y los indices empiezan en 0.
#[derive(Clone, PartialEq, Debug)]
pub struct NamedArea {
    pub name: Ident,
    pub rows: std::ops::Range<u32>,
    pub columns: std::ops::Range<u32>,
}

impl GridAreas {
    /// Una fila de `grid-template-areas`, con las reglas de Grid y no las de CSS: cada tanda de
    /// caracteres de nombre es una celda (tambien `-` o `1a`) y cada tanda de puntos, una vacia.
    pub(crate) fn parse_row(s: &str) -> Option<Vec<Option<Ident>>> {
        let name = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii();
        let mut cells = Vec::new();
        let mut rest = s;
        while let Some(c) = rest.chars().next() {
            if matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c') {
                rest = &rest[1..];
            } else if c == '.' {
                rest = rest.trim_start_matches('.');
                cells.push(None);
            } else if name(c) {
                let end = rest.find(|c| !name(c)).unwrap_or(rest.len());
                cells.push(Some(Ident(rest[..end].into())));
                rest = &rest[end..];
            } else {
                return None;
            }
        }
        (!cells.is_empty()).then_some(cells)
    }

    pub(crate) fn from_rows(rows: Vec<Vec<Option<Ident>>>) -> Option<Self> {
        let columns = rows.first()?.len();
        if rows.iter().any(|r| r.len() != columns) {
            return None;
        }
        let mut areas: Vec<(NamedArea, u64)> = Vec::new();
        let mut index: HashMap<Ident, usize> = HashMap::new();
        for (r, row) in rows.iter().enumerate() {
            for (c, cell) in row.iter().enumerate() {
                let Some(name) = cell else { continue };
                let (r, c) = (r as u32, c as u32);
                let i = *index.entry(name.clone()).or_insert_with(|| {
                    let area = NamedArea { name: name.clone(), rows: r..r, columns: c..c };
                    areas.push((area, 0));
                    areas.len() - 1
                });
                let (a, cells) = &mut areas[i];
                a.rows.end = a.rows.end.max(r + 1);
                a.columns.start = a.columns.start.min(c);
                a.columns.end = a.columns.end.max(c + 1);
                *cells += 1;
            }
        }
        // Un area es rectangular si sus celdas llenan su caja.
        let full = |(a, cells): &(NamedArea, u64)| u64::from(a.rows.end - a.rows.start) * u64::from(a.columns.end - a.columns.start) == *cells;
        if !areas.iter().all(full) {
            return None;
        }
        let areas = areas.into_iter().map(|a| a.0).collect();
        Some(Self(Some(AreaGrid { columns: columns as u32, rows, areas }.into())))
    }
}

impl CssValue for GridAreas {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("none") {
            return Some(Self(None));
        }
        let mut rows = Vec::new();
        while let Some(s) = p.string() {
            rows.push(Self::parse_row(s)?);
        }
        Self::from_rows(rows)
    }
    fn write(&self, out: &mut String) {
        let Some(g) = &self.0 else { return out.push_str("none") };
        for (i, row) in g.rows.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            write_string(&area_row_text(row), out);
        }
    }
}

pub(crate) fn area_row_text(row: &[Option<Ident>]) -> String {
    let cells: Vec<&str> = row.iter().map(|c| c.as_ref().map_or(".", |i| &*i.0)).collect();
    cells.join(" ")
}

/// `grid-row-start` y similares.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum GridLine {
    Auto,
    /// Linea por numero (negativo desde el final, nunca 0) o por nombre. Con solo el nombre,
    /// puede ser el de un area.
    Line {
        number: Option<i32>,
        name: Option<Ident>,
    },
    Span {
        count: u32,
        name: Option<Ident>,
    },
}

impl GridLine {
    /// Valor que adopta el lado opuesto cuando un shorthand lo omite.
    pub(crate) fn implied(&self) -> Self {
        match self {
            Self::Line { number: None, name: Some(_) } => self.clone(),
            _ => Self::Auto,
        }
    }
}

impl CssValue for GridLine {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        let (mut span, mut number, mut name) = (false, None, None);
        loop {
            if !span && p.keyword("span") {
                // `span` va delante o detras del resto, nunca en medio.
                if number.is_some() && name.is_some() && !p.at_end() {
                    return None;
                }
                span = true;
            } else if number.is_none()
                && let Some(n) = parse_integer(p, cx)
            {
                number = Some(n);
            } else if name.is_none()
                && let Some(n) = Ident::custom(p, &["span", "auto"])
            {
                name = Some(n);
            } else {
                break;
            }
        }
        if number.is_none() && name.is_none() || number == Some(0) {
            return None;
        }
        if span {
            let count = number.unwrap_or(1);
            let count = u32::try_from(count).ok()?.min(MAX_GRID_LINE as u32);
            return Some(Self::Span { count, name });
        }
        let number = number.map(|n| n.clamp(-MAX_GRID_LINE, MAX_GRID_LINE));
        Some(Self::Line { number, name })
    }
    fn write(&self, out: &mut String) {
        let (number, name) = match self {
            Self::Auto => return out.push_str("auto"),
            Self::Line { number, name } => (number.map(|n| n.to_string()), name),
            Self::Span { count, name } => {
                out.push_str("span ");
                let hide = *count == 1 && name.is_some();
                ((!hide).then(|| count.to_string()), name)
            }
        };
        if let Some(n) = &number {
            out.push_str(n);
        }
        if let Some(n) = name {
            out.push_str(if number.is_some() { " " } else { "" });
            n.write(out);
        }
    }
}

/// `grid-auto-flow`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GridAutoFlow {
    pub column: bool,
    pub dense: bool,
}

impl CssValue for GridAutoFlow {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        let (mut axis, mut dense) = (None, false);
        loop {
            if axis.is_none() && p.keyword("row") {
                axis = Some(false);
            } else if axis.is_none() && p.keyword("column") {
                axis = Some(true);
            } else if !dense && p.keyword("dense") {
                dense = true;
            } else {
                break;
            }
        }
        (axis.is_some() || dense).then_some(Self { column: axis == Some(true), dense })
    }
    fn write(&self, out: &mut String) {
        out.push_str(match (self.column, self.dense) {
            (false, false) => "row",
            (true, false) => "column",
            (false, true) => "row dense",
            (true, true) => "column dense",
        });
    }
}
