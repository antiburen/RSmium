//! `Intl.NumberFormat`: decimales exactos, redondeo, notaciones, monedas y unidades.

use super::data::{self, Node};
use super::plural;
use super::*;
use std::cmp::Ordering;

pub(crate) const UNITS: [&str; 45] = [
    "acre",
    "bit",
    "byte",
    "celsius",
    "centimeter",
    "day",
    "degree",
    "fahrenheit",
    "fluid-ounce",
    "foot",
    "gallon",
    "gigabit",
    "gigabyte",
    "gram",
    "hectare",
    "hour",
    "inch",
    "kilobit",
    "kilobyte",
    "kilogram",
    "kilometer",
    "liter",
    "megabit",
    "megabyte",
    "meter",
    "microsecond",
    "mile",
    "mile-scandinavian",
    "milliliter",
    "millimeter",
    "millisecond",
    "minute",
    "month",
    "nanosecond",
    "ounce",
    "percent",
    "petabyte",
    "pound",
    "second",
    "stone",
    "terabit",
    "terabyte",
    "week",
    "yard",
    "year",
];

/// Exponente decimal a partir del cual un valor se trata como infinito (o como cero).
const MAX_POINT: i64 = 10_000;

const NBSP: &str = "\u{a0}";

/// Numero decimal exacto: 0.d1d2... x 10^point, sin ceros a la izquierda. Sin cifras es cero.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Dec {
    pub neg: bool,
    pub digits: Vec<u8>,
    pub point: i32,
    /// 0 finito, 1 infinito, 2 NaN.
    pub special: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}
const MODES: [&str; 9] = ["ceil", "floor", "expand", "trunc", "halfCeil", "halfFloor", "halfExpand", "halfTrunc", "halfEven"];
const MODE_VALUES: [Mode; 9] =
    [Mode::Ceil, Mode::Floor, Mode::Expand, Mode::Trunc, Mode::HalfCeil, Mode::HalfFloor, Mode::HalfExpand, Mode::HalfTrunc, Mode::HalfEven];

impl Dec {
    pub fn nan() -> Dec {
        Dec { neg: false, digits: Vec::new(), point: 0, special: 2 }
    }
    pub fn is_nan(&self) -> bool {
        self.special == 2
    }
    pub fn is_zero(&self) -> bool {
        self.special == 0 && self.digits.is_empty()
    }
    fn normalize(&mut self) {
        let lead = self.digits.iter().take_while(|d| **d == 0).count();
        self.digits.drain(..lead);
        self.point -= lead as i32;
        while self.digits.last() == Some(&0) {
            self.digits.pop();
        }
        if self.digits.is_empty() {
            self.point = 0;
        }
    }
    /// Literal decimal sin signo: cifras, punto y exponente.
    pub fn parse(s: &str, neg: bool) -> Option<Dec> {
        let b = s.as_bytes();
        let mut digits = Vec::new();
        let (mut i, mut point, mut any) = (0, 0i64, false);
        while i < b.len() && b[i].is_ascii_digit() {
            digits.push(b[i] - b'0');
            i += 1;
            any = true;
        }
        point += digits.len() as i64;
        if i < b.len() && b[i] == b'.' {
            i += 1;
            while i < b.len() && b[i].is_ascii_digit() {
                digits.push(b[i] - b'0');
                i += 1;
                any = true;
            }
        }
        if !any {
            return None;
        }
        if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
            i += 1;
            let mut eneg = false;
            if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
                eneg = b[i] == b'-';
                i += 1;
            }
            let start = i;
            let mut e = 0i64;
            while i < b.len() && b[i].is_ascii_digit() {
                e = (e * 10 + (b[i] - b'0') as i64).min(1_000_000);
                i += 1;
            }
            if i == start {
                return None;
            }
            point += if eneg { -e } else { e };
        }
        if i != b.len() {
            return None;
        }
        let lead = digits.iter().take_while(|d| **d == 0).count() as i64;
        let mut d = Dec { neg, digits, point: 0, special: 0 };
        if lead as usize == d.digits.len() {
            d.digits.clear();
            return Some(d);
        }
        if point - lead > MAX_POINT {
            return Some(Dec { neg, digits: Vec::new(), point: 0, special: 1 });
        }
        if point - lead < -MAX_POINT {
            d.digits.clear();
            return Some(d);
        }
        d.point = point as i32;
        d.normalize();
        Some(d)
    }
    pub fn from_f64(x: f64) -> Dec {
        if x.is_nan() {
            return Dec::nan();
        }
        let neg = x.is_sign_negative();
        if x.is_infinite() {
            return Dec { neg, digits: Vec::new(), point: 0, special: 1 };
        }
        Dec::parse(&crate::numconv::num_to_string(x.abs()), neg).unwrap_or_else(Dec::nan)
    }
    /// StringToNumber sin perder precision.
    pub fn from_js_string(s: &str) -> Dec {
        let t = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if t.is_empty() {
            return Dec { neg: false, digits: Vec::new(), point: 0, special: 0 };
        }
        let (neg, body) = match t.as_bytes()[0] {
            b'-' => (true, &t[1..]),
            b'+' => (false, &t[1..]),
            _ => (false, t),
        };
        if body == "Infinity" {
            return Dec { neg, digits: Vec::new(), point: 0, special: 1 };
        }
        if body.bytes().next().is_some_and(|c| c.is_ascii_digit() || c == b'.')
            && let Some(d) = Dec::parse(body, neg)
        {
            return d;
        }
        if body.len() == t.len() {
            return Dec::from_f64(crate::numconv::str_to_num(&Str::from_utf8(t)));
        }
        Dec::nan()
    }

    /// Redondea para que la ultima cifra conservada valga 10^pos, a multiplos de `inc`.
    pub fn round_at(&mut self, pos: i32, mode: Mode, inc: u32) {
        if self.special != 0 || self.digits.is_empty() {
            return;
        }
        let keep = self.point as i64 - pos as i64;
        let len = self.digits.len() as i64;
        if keep >= len && inc == 1 {
            return;
        }
        let (mut n, first, rest): (Vec<u8>, u8, bool) = if keep <= 0 {
            (Vec::new(), if keep == 0 { self.digits[0] } else { 0 }, keep < 0 || self.digits[1..].iter().any(|d| *d != 0))
        } else {
            let k = keep.min(len) as usize;
            let mut n = self.digits[..k].to_vec();
            n.resize(keep.min(MAX_POINT * 2) as usize, 0);
            (n, self.digits.get(k).copied().unwrap_or(0), self.digits.iter().skip(k + 1).any(|d| *d != 0))
        };
        let n4 = n.iter().rev().take(4).rev().fold(0u32, |a, d| a * 10 + *d as u32);
        let r = n4 % inc;
        let lower_even = ((n4 - r) / inc).is_multiple_of(2);
        let frac_zero = first == 0 && !rest;
        let frac_half = first.cmp(&5).then(if rest { Ordering::Greater } else { Ordering::Equal });
        let h = inc as i64 - 2 * r as i64;
        let mid = if h > 1 {
            Ordering::Less
        } else if h == 1 {
            frac_half
        } else if h == 0 && frac_zero {
            Ordering::Equal
        } else {
            Ordering::Greater
        };
        let up = if r == 0 && frac_zero {
            false
        } else {
            match mode {
                Mode::Ceil => !self.neg,
                Mode::Floor => self.neg,
                Mode::Expand => true,
                Mode::Trunc => false,
                _ => match mid {
                    Ordering::Greater => true,
                    Ordering::Less => false,
                    Ordering::Equal => match mode {
                        Mode::HalfCeil => !self.neg,
                        Mode::HalfFloor => self.neg,
                        Mode::HalfExpand => true,
                        Mode::HalfTrunc => false,
                        _ => !lower_even,
                    },
                },
            }
        };
        let mut carry = if up { inc as i64 } else { 0 } - r as i64;
        for d in n.iter_mut().rev() {
            let v = *d as i64 + carry;
            *d = v.rem_euclid(10) as u8;
            carry = v.div_euclid(10);
        }
        while carry > 0 {
            n.insert(0, (carry % 10) as u8);
            carry /= 10;
        }
        self.point = n.len() as i32 + pos;
        self.digits = n;
        self.normalize();
    }

    /// Parte entera y fraccionaria como cifras, con los minimos indicados.
    pub fn int_frac(&self, min_int: usize, min_frac: usize) -> (String, String) {
        let ch = |d: &u8| (b'0' + *d) as char;
        let mut int = String::new();
        let mut frac = String::new();
        if self.point > 0 {
            int.extend(self.digits.iter().take(self.point as usize).map(ch));
            for _ in self.digits.len()..self.point as usize {
                int.push('0');
            }
            frac.extend(self.digits.iter().skip(self.point as usize).map(ch));
        } else if !self.digits.is_empty() {
            for _ in 0..-self.point {
                frac.push('0');
            }
            frac.extend(self.digits.iter().map(ch));
        }
        if int.is_empty() {
            int.push('0');
        }
        while int.len() < min_int {
            int.insert(0, '0');
        }
        while frac.len() < min_frac {
            frac.push('0');
        }
        (int, frac)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RoundingType {
    Significant,
    Fraction,
    More,
    Less,
}

/// Propiedades para `resolvedOptions`, en orden.
type Props = Vec<(&'static str, Value)>;

/// Opciones de cifras de NumberFormat y PluralRules.
#[derive(Clone, Debug)]
pub(crate) struct Digits {
    pub min_int: u32,
    pub min_frac: u32,
    pub max_frac: u32,
    pub min_sig: u32,
    pub max_sig: u32,
    pub kind: RoundingType,
    pub mode: Mode,
    pub inc: u32,
    pub strip_if_integer: bool,
    pub priority: &'static str,
}

impl Digits {
    pub fn default_for(max_frac: u32) -> Digits {
        Digits {
            min_int: 1,
            min_frac: 0,
            max_frac,
            min_sig: 1,
            max_sig: 21,
            kind: RoundingType::Fraction,
            mode: Mode::HalfExpand,
            inc: 1,
            strip_if_integer: false,
            priority: "auto",
        }
    }
    /// Redondea y devuelve el minimo de cifras decimales que hay que mostrar.
    pub fn round(&self, x: &Dec) -> (Dec, usize) {
        let sig = |x: &Dec| {
            let mut d = x.clone();
            if d.is_zero() {
                return (d, self.min_sig as usize - 1, 1 - self.max_sig as i32);
            }
            let pos = d.point - self.max_sig as i32;
            d.round_at(pos, self.mode, 1);
            let min = (self.min_sig as i32 - d.point).max(0) as usize;
            (d, min, pos)
        };
        let frac = |x: &Dec| {
            let mut d = x.clone();
            d.round_at(-(self.max_frac as i32), self.mode, self.inc);
            (d, self.min_frac as usize, -(self.max_frac as i32))
        };
        let (d, min, _) = match self.kind {
            RoundingType::Significant => sig(x),
            RoundingType::Fraction => frac(x),
            k => {
                let (s, f) = (sig(x), frac(x));
                if (s.2 <= f.2) == (k == RoundingType::More) { s } else { f }
            }
        };
        (d, min)
    }
    /// Cifras enteras y decimales ya redondeadas.
    pub fn format(&self, x: &Dec) -> (Dec, String, String) {
        let (d, min) = self.round(x);
        let (int, mut frac) = d.int_frac(self.min_int as usize, min);
        if self.strip_if_integer && frac.bytes().all(|c| c == b'0') {
            frac.clear();
        }
        (d, int, frac)
    }
    /// SetNumberFormatDigitOptions.
    pub fn read(rt: &mut Runtime, o: Option<ObjId>, mnfd_default: u32, mxfd_default: u32, compact: bool) -> Res<Digits> {
        let mnid = rt.opt_num(o, "minimumIntegerDigits", 1.0, 21.0)?.unwrap_or(1.0);
        let mnfd = rt.opt_get(o, "minimumFractionDigits")?;
        let mxfd = rt.opt_get(o, "maximumFractionDigits")?;
        let mnsd = rt.opt_get(o, "minimumSignificantDigits")?;
        let mxsd = rt.opt_get(o, "maximumSignificantDigits")?;
        let inc = rt.opt_num(o, "roundingIncrement", 1.0, 5000.0)?.unwrap_or(1.0) as u32;
        if ![1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000].contains(&inc) {
            return Err(rt.range_err("roundingIncrement value is out of range"));
        }
        let mode = rt.opt_enum_or(o, "roundingMode", &MODES, "halfExpand")?;
        let mode = MODE_VALUES[MODES.iter().position(|m| *m == mode).unwrap_or(6)];
        let priority = rt.opt_enum_or(o, "roundingPriority", &["auto", "morePrecision", "lessPrecision"], "auto")?;
        let strip = rt.opt_enum_or(o, "trailingZeroDisplay", &["auto", "stripIfInteger"], "auto")? == "stripIfInteger";
        let mxfd_default = if inc != 1 { mnfd_default } else { mxfd_default };
        let has_sd = !mnsd.is_undefined() || !mxsd.is_undefined();
        let has_fd = !mnfd.is_undefined() || !mxfd.is_undefined();
        let (mut need_sd, mut need_fd) = (true, true);
        if priority == "auto" {
            need_sd = has_sd;
            if need_sd || (!has_fd && compact) {
                need_fd = false;
            }
        }
        let mut d = Digits {
            min_int: mnid as u32,
            min_frac: 0,
            max_frac: 0,
            min_sig: 1,
            max_sig: 21,
            kind: RoundingType::Fraction,
            mode,
            inc,
            strip_if_integer: strip,
            priority,
        };
        if need_sd && has_sd {
            d.min_sig = rt.num_option(mnsd, 1.0, 21.0, "minimumSignificantDigits")?.unwrap_or(1.0) as u32;
            d.max_sig = rt.num_option(mxsd, d.min_sig as f64, 21.0, "maximumSignificantDigits")?.unwrap_or(21.0) as u32;
        }
        if need_fd {
            if has_fd {
                let mn = rt.num_option(mnfd, 0.0, 100.0, "minimumFractionDigits")?;
                let mx = rt.num_option(mxfd, 0.0, 100.0, "maximumFractionDigits")?;
                match (mn, mx) {
                    (None, Some(mx)) => {
                        d.max_frac = mx as u32;
                        d.min_frac = mnfd_default.min(d.max_frac);
                    }
                    (Some(mn), None) => {
                        d.min_frac = mn as u32;
                        d.max_frac = mxfd_default.max(d.min_frac);
                    }
                    (Some(mn), Some(mx)) => {
                        if mn > mx {
                            return Err(rt.range_err("maximumFractionDigits value is out of range"));
                        }
                        d.min_frac = mn as u32;
                        d.max_frac = mx as u32;
                    }
                    (None, None) => {}
                }
            } else {
                d.min_frac = mnfd_default;
                d.max_frac = mxfd_default;
            }
        }
        if !need_sd && !need_fd {
            d.min_frac = 0;
            d.max_frac = 0;
            d.min_sig = 1;
            d.max_sig = 2;
            d.kind = RoundingType::More;
            d.priority = "morePrecision";
        } else if priority == "morePrecision" {
            d.kind = RoundingType::More;
        } else if priority == "lessPrecision" {
            d.kind = RoundingType::Less;
        } else if has_sd {
            d.kind = RoundingType::Significant;
        }
        if inc != 1 {
            if d.kind != RoundingType::Fraction {
                return Err(rt.type_err("roundingIncrement requires fraction digit rounding"));
            }
            if d.max_frac != d.min_frac {
                return Err(rt.range_err("roundingIncrement requires equal minimum and maximum fraction digits"));
            }
        }
        Ok(d)
    }
    /// Propiedades de `resolvedOptions`: primero las de cifras, luego las de redondeo.
    pub fn props(&self, rt: &mut Runtime) -> (Props, Props) {
        let mut a = vec![("minimumIntegerDigits", Value::number(self.min_int as f64))];
        if self.kind != RoundingType::Significant {
            a.push(("minimumFractionDigits", Value::number(self.min_frac as f64)));
            a.push(("maximumFractionDigits", Value::number(self.max_frac as f64)));
        }
        if self.kind != RoundingType::Fraction {
            a.push(("minimumSignificantDigits", Value::number(self.min_sig as f64)));
            a.push(("maximumSignificantDigits", Value::number(self.max_sig as f64)));
        }
        let mode = MODES[MODE_VALUES.iter().position(|m| *m == self.mode).unwrap_or(6)];
        let b = vec![
            ("roundingIncrement", Value::number(self.inc as f64)),
            ("roundingMode", rt.str(mode)),
            ("roundingPriority", rt.str(self.priority)),
            ("trailingZeroDisplay", rt.str(if self.strip_if_integer { "stripIfInteger" } else { "auto" })),
        ];
        (a, b)
    }
}

pub(crate) struct NumberFormat {
    pub locale: String,
    pub node: Node,
    /// Etiqueta de los datos, para las reglas de plural.
    pub data: &'static str,
    pub style: &'static str,
    pub currency: String,
    pub currency_display: &'static str,
    pub currency_sign: &'static str,
    pub unit: String,
    pub unit_display: &'static str,
    pub notation: &'static str,
    pub compact_display: &'static str,
    /// "auto", "always", "min2" o "false".
    pub use_grouping: &'static str,
    pub sign_display: &'static str,
    pub d: Digits,
}

fn is_unit(u: &str) -> bool {
    match u.split_once("-per-") {
        Some((a, b)) => UNITS.contains(&a) && UNITS.contains(&b),
        None => UNITS.contains(&u),
    }
}

fn push(out: &mut Vec<Part>, kind: &'static str, text: &str) {
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(l) if l.0 == kind && kind == "literal" => l.1.push_str(text),
        _ => out.push((kind, text.to_string())),
    }
}

/// Divide un subpatron en prefijo, nucleo numerico y sufijo.
fn split_pattern(p: &str) -> (&str, &str, &str) {
    let is_num = |c: char| matches!(c, '#' | '0' | ',' | '.' | '@');
    let mut start = None;
    let mut end = 0;
    let mut quoted = false;
    for (i, c) in p.char_indices() {
        if c == '\'' {
            quoted = !quoted;
        } else if !quoted && is_num(c) {
            if start.is_none() {
                if c == '.' || c == ',' {
                    continue;
                }
                start = Some(i);
            }
            if c == '#' || c == '0' || c == '@' {
                end = i + 1;
            }
        }
    }
    match start {
        Some(s) if end > s => (&p[..s], &p[s..end], &p[end..]),
        _ => (p, "", ""),
    }
}

/// Subpatrones positivo y negativo.
fn subpatterns(p: &str) -> (&str, Option<&str>) {
    let mut quoted = false;
    for (i, c) in p.char_indices() {
        if c == '\'' {
            quoted = !quoted;
        } else if c == ';' && !quoted {
            return (&p[..i], Some(&p[i + 1..]));
        }
    }
    (p, None)
}

/// Tamanos de grupo primario y secundario de un patron.
fn grouping(pattern: &str) -> (usize, usize) {
    let (_, core, _) = split_pattern(subpatterns(pattern).0);
    let int = core.split('.').next().unwrap_or("");
    let groups: Vec<&str> = int.split(',').collect();
    if groups.len() < 2 {
        return (0, 0);
    }
    let primary = groups[groups.len() - 1].len();
    let secondary = if groups.len() > 2 { groups[groups.len() - 2].len() } else { primary };
    (primary, secondary)
}

struct Affix<'a> {
    sign: Option<&'a str>,
    sign_kind: &'static str,
    currency: Option<&'a str>,
    percent: &'a str,
    per_mille: &'a str,
    /// Tipo del texto que no es espacio.
    text: &'static str,
    /// El numero empieza y acaba en cifra (el espacio de la moneda solo se pone junto a cifras).
    digits: (bool, bool),
}

impl Affix<'_> {
    /// Emite las partes de un prefijo o sufijo. `inner_last`: el nucleo numerico va a
    /// continuacion (prefijo) o justo antes (sufijo).
    fn emit(&self, affix: &str, prefix: bool, out: &mut Vec<Part>) {
        let chars: Vec<char> = affix.chars().collect();
        let mut quoted = false;
        let mut i = 0;
        let mut pending = String::new();
        let mut items: Vec<Part> = Vec::new();
        let flush = |pending: &mut String, items: &mut Vec<Part>| {
            if pending.is_empty() {
                return;
            }
            if self.text == "literal" {
                push(items, "literal", pending);
            } else {
                let t = pending.trim_start_matches(|c: char| c.is_whitespace());
                let lead = &pending[..pending.len() - t.len()];
                let core = t.trim_end_matches(|c: char| c.is_whitespace());
                push(items, "literal", lead);
                if !core.is_empty() {
                    items.push((self.text, core.to_string()));
                }
                push(items, "literal", &t[core.len()..]);
            }
            pending.clear();
        };
        while i < chars.len() {
            let c = chars[i];
            i += 1;
            if c == '\'' {
                if chars.get(i) == Some(&'\'') {
                    pending.push('\'');
                    i += 1;
                } else {
                    quoted = !quoted;
                }
                continue;
            }
            if quoted {
                pending.push(c);
                continue;
            }
            match c {
                '¤' => {
                    flush(&mut pending, &mut items);
                    while chars.get(i) == Some(&'¤') {
                        i += 1;
                    }
                    if let Some(cur) = self.currency {
                        let at_inner = if prefix { i == chars.len() } else { items.is_empty() };
                        let edge = if prefix { cur.chars().next_back() } else { cur.chars().next() };
                        let spaced = at_inner && edge.is_some_and(|e| e.is_alphabetic()) && if prefix { self.digits.0 } else { self.digits.1 };
                        if spaced && !prefix {
                            push(&mut items, "literal", NBSP);
                        }
                        items.push(("currency", cur.to_string()));
                        if spaced && prefix {
                            push(&mut items, "literal", NBSP);
                        }
                    }
                }
                '%' => {
                    flush(&mut pending, &mut items);
                    items.push(("percentSign", self.percent.to_string()));
                }
                '‰' => {
                    flush(&mut pending, &mut items);
                    items.push(("perMille", self.per_mille.to_string()));
                }
                '-' | '+' => {
                    flush(&mut pending, &mut items);
                    if let Some(s) = self.sign {
                        items.push((self.sign_kind, s.to_string()));
                    }
                }
                _ => pending.push(c),
            }
        }
        flush(&mut pending, &mut items);
        for (k, t) in items {
            push(out, k, &t);
        }
    }
}

impl NumberFormat {
    fn sym(&self, i: usize) -> &'static str {
        self.node.sub("n.sym").s(i)
    }
    fn compact_table(&self) -> Node {
        self.node.sub(if self.style == "currency" && self.currency_display != "name" {
            "n.ccs"
        } else if self.compact_display == "long" {
            "n.cl"
        } else {
            "n.cs"
        })
    }
    fn compact_exp(&self, mag: i32) -> i32 {
        if mag < 3 {
            return 0;
        }
        let m = mag.min(14);
        let p = self.compact_table().get_str(&format!("{m}-other")).unwrap_or("0");
        let zeros = p.bytes().filter(|c| *c == b'0').count() as i32;
        if p == "0" || zeros == 0 { 0 } else { m - (zeros - 1) }
    }
    fn exp_for(&self, mag: i32) -> i32 {
        match self.notation {
            "scientific" => mag,
            "engineering" => mag.div_euclid(3) * 3,
            "compact" => self.compact_exp(mag),
            _ => 0,
        }
    }
    /// Exponente, valor redondeado y cifras.
    fn scale(&self, v: &Dec) -> (i32, Dec, String, String) {
        if v.is_zero() || self.notation == "standard" {
            let (d, i, f) = self.d.format(v);
            return (0, d, i, f);
        }
        let mag = v.point - 1;
        let mut e = self.exp_for(mag);
        let mut s = v.clone();
        s.point -= e;
        let (mut d, mut i, mut f) = self.d.format(&s);
        if !d.is_zero() && d.point - 1 != mag - e {
            e = self.exp_for(mag + 1);
            s = v.clone();
            s.point -= e;
            (d, i, f) = self.d.format(&s);
        }
        (e, d, i, f)
    }
    fn group(&self, int: &str, out: &mut Vec<Part>) {
        let (primary, secondary) = grouping(self.node.sub("n.pat").s(0));
        let min = match self.use_grouping {
            "always" => 1,
            "min2" => self.node.get_str("n.mgd").and_then(|s| s.parse().ok()).unwrap_or(1).max(2),
            "auto" => self.node.get_str("n.mgd").and_then(|s| s.parse().ok()).unwrap_or(1),
            _ => usize::MAX,
        };
        if primary == 0 || min == usize::MAX || int.len() < primary + min {
            push(out, "integer", int);
            return;
        }
        let sep = self.sym(1);
        let mut cuts = vec![int.len() - primary];
        while secondary > 0 && cuts[cuts.len() - 1] > secondary {
            cuts.push(cuts[cuts.len() - 1] - secondary);
        }
        let mut at = 0;
        for c in cuts.iter().rev() {
            out.push(("integer", int[at..*c].to_string()));
            out.push(("group", sep.to_string()));
            at = *c;
        }
        out.push(("integer", int[at..].to_string()));
    }
    fn currency_text(&self) -> &str {
        let code = self.currency.as_str();
        let sym = self.node.sub("c.sym").get_str(code);
        match self.currency_display {
            "code" => code,
            "narrowSymbol" => self.node.sub("c.nar").get_str(code).or(sym).unwrap_or(code),
            _ => sym.unwrap_or(code),
        }
    }
    /// Envuelve el nucleo con los afijos de un patron y el signo.
    fn wrap(&self, pattern: &str, core: Vec<Part>, sign: Option<char>, text: &'static str, currency: Option<&str>, digits: (bool, bool)) -> Vec<Part> {
        let (pos, neg) = subpatterns(pattern);
        let (mut pre, _, mut suf) = split_pattern(pos);
        let mut explicit = false;
        if let (Some('-'), Some(n)) = (sign, neg)
            && (self.currency_sign == "accounting" || !n.contains('-'))
        {
            let (p, _, s) = split_pattern(n);
            pre = p;
            suf = s;
            explicit = true;
        }
        let sign_text = match sign {
            Some('-') => Some(self.sym(4)),
            Some(_) => Some(self.sym(3)),
            None => None,
        };
        let a = Affix {
            sign: sign_text,
            sign_kind: if sign == Some('-') { "minusSign" } else { "plusSign" },
            currency,
            percent: self.sym(2),
            per_mille: self.sym(7),
            text,
            digits,
        };
        let mut out = Vec::new();
        if let (Some(s), false) = (sign_text, explicit) {
            out.push((a.sign_kind, s.to_string()));
        }
        a.emit(pre, true, &mut out);
        out.extend(core);
        a.emit(suf, false, &mut out);
        out
    }

    fn sign_for(&self, neg: bool, zero: bool, nan: bool) -> Option<char> {
        let neg = neg && !nan;
        match self.sign_display {
            "never" => None,
            "always" => Some(if neg { '-' } else { '+' }),
            "exceptZero" if zero || nan => None,
            "exceptZero" => Some(if neg { '-' } else { '+' }),
            "negative" => (neg && !zero).then_some('-'),
            _ => neg.then_some('-'),
        }
    }

    /// Numero formateado por capas, con sus operandos de plural.
    fn layers(&self, x: &Dec) -> Layers {
        let pats = self.node.sub("n.pat");
        let mut core: Vec<Part> = Vec::new();
        let mut ops = plural::Operands::default();
        let mut compact: Option<&'static str> = None;
        // Operandos del numero entero (con su exponente) para elegir la forma de los textos: Chrome
        // escribe `1E4 bits` y `1K US dollars`, no la forma de la mantisa.
        let mut shown: Option<plural::Operands> = None;
        let zero;
        if x.special == 2 {
            core.push(("nan", self.sym(9).to_string()));
            zero = true;
        } else if x.special == 1 {
            core.push(("infinity", self.sym(8).to_string()));
            zero = false;
        } else {
            let mut v = x.clone();
            if self.style == "percent" && !v.is_zero() {
                v.point += 2;
            }
            let (exp, d, int, frac) = self.scale(&v);
            zero = d.is_zero();
            let scaled = plural::Operands::new(&int, &frac, 0);
            let full = if exp != 0 && self.notation != "standard" {
                let mut full = d.clone();
                full.point += exp;
                let (i, f) = full.int_frac(1, 0);
                plural::Operands::new(&i, &f, exp)
            } else {
                scaled
            };
            shown = Some(full);
            // `PluralRules` mira el numero entero y su exponente, no el abreviado.
            ops = if self.notation == "compact" { full } else { scaled };
            self.group(&int, &mut core);
            if !frac.is_empty() {
                core.push(("decimal", self.sym(0).to_string()));
                core.push(("fraction", frac));
            }
            match self.notation {
                "scientific" | "engineering" => {
                    core.push(("exponentSeparator", self.sym(5).to_string()));
                    if exp < 0 {
                        core.push(("exponentMinusSign", self.sym(4).to_string()));
                    }
                    core.push(("exponentInteger", exp.unsigned_abs().to_string()));
                }
                "compact" if exp != 0 => {
                    let mag = (exp + if d.is_zero() { 0 } else { d.point - 1 }).clamp(3, 14);
                    let cat = plural::category(self.data, false, &scaled);
                    let t = self.compact_table();
                    compact = t.get_str(&format!("{mag}-{cat}")).or(t.get_str(&format!("{mag}-other"))).filter(|p| *p != "0");
                }
                _ => {}
            }
        }
        let sign = self.sign_for(x.neg, zero, x.special == 2);
        let name_style = self.style == "currency" && self.currency_display == "name";
        let hole = || vec![("@", String::new())];
        let around = |v: Vec<Part>| -> (Vec<Part>, Vec<Part>) {
            let at = v.iter().position(|p| p.0 == "@").unwrap_or(v.len());
            let mut pre = v;
            let suf = pre.split_off((at + 1).min(pre.len()));
            pre.truncate(at);
            (pre, suf)
        };
        let mut digits =
            (core.first().is_some_and(|p| p.0 == "integer"), core.last().is_some_and(|p| matches!(p.0, "integer" | "fraction" | "exponentInteger")));
        let mut l = Layers { core, inner: (Vec::new(), Vec::new()), middle: (Vec::new(), Vec::new()), outer: (Vec::new(), Vec::new()), ops };
        match (self.style, compact) {
            ("currency", Some(p)) if !name_style => l.middle = around(self.wrap(p, hole(), sign, "compact", Some(self.currency_text()), digits)),
            (_, c) => {
                if let Some(p) = c {
                    l.inner = around(self.wrap(p, hole(), None, "compact", None, digits));
                    digits = (digits.0 && l.inner.0.is_empty(), digits.1 && l.inner.1.is_empty());
                }
                l.middle = around(match self.style {
                    "percent" => self.wrap(pats.s(1), hole(), sign, "literal", None, digits),
                    "currency" if !name_style => {
                        self.wrap(pats.s(if self.currency_sign == "accounting" { 3 } else { 2 }), hole(), sign, "literal", Some(self.currency_text()), digits)
                    }
                    _ => self.wrap(pats.s(0), hole(), sign, "literal", None, digits),
                });
            }
        }
        let cat = match &shown {
            Some(o) => plural::category(self.data, false, o),
            None => "other",
        };
        if name_style {
            let code = self.currency.as_str();
            let name = self
                .node
                .sub("c.pl")
                .get_str(&format!("{code}-{cat}"))
                // Sin la forma de la categoria vale la de `other`; la de `one` es el nombre.
                .or_else(|| self.node.sub("c.pl").get_str(&format!("{code}-other")).filter(|_| cat != "one"))
                .or(self.node.sub("c.name").get_str(code))
                .unwrap_or(code);
            let cup = self.node.sub("n.cup");
            let pat = cup.get_str(cat).or(cup.get_str("other")).unwrap_or("{0} {1}");
            let mut out = Vec::new();
            for p in pieces(pat) {
                match p {
                    Piece::Lit(l) => push(&mut out, "literal", l),
                    Piece::Arg(0) => out.extend(hole()),
                    Piece::Arg(_) => out.push(("currency", name.to_string())),
                }
            }
            l.outer = around(out);
        } else if self.style == "unit" {
            l.outer = around(self.unit_parts(hole(), cat));
        }
        l
    }

    fn unit_pattern(&self, unit: &str, cat: &str) -> Option<&'static str> {
        let t = self.unit_table();
        t.get_str(&format!("{unit}-{cat}")).or(t.get_str(&format!("{unit}-other")))
    }
    fn unit_table(&self) -> Node {
        self.node.sub(match self.unit_display {
            "long" => "u.long",
            "narrow" => "u.narrow",
            _ => "u.short",
        })
    }
    fn unit_parts(&self, num: Vec<Part>, cat: &str) -> Vec<Part> {
        let t = self.unit_table();
        let unit = self.unit.as_str();
        let apply = |pat: &str, num: Vec<Part>| {
            let mut out = Vec::new();
            let mut num = Some(num);
            let lit = |out: &mut Vec<Part>, l: &str| {
                let core = l.trim_matches(|c: char| c.is_whitespace());
                let start = l.len() - l.trim_start_matches(|c: char| c.is_whitespace()).len();
                push(out, "literal", &l[..start]);
                if !core.is_empty() {
                    out.push(("unit", core.to_string()));
                }
                push(out, "literal", &l[start + core.len()..]);
            };
            let mut rest = pat;
            while let Some(i) = rest.find("{0}") {
                lit(&mut out, &rest[..i]);
                out.extend(num.take().unwrap_or_default());
                rest = &rest[i + 3..];
            }
            lit(&mut out, rest);
            out
        };
        if let Some(p) = self.unit_pattern(unit, cat) {
            return apply(p, num);
        }
        let Some((a, b)) = unit.split_once("-per-") else { return num };
        let first = match self.unit_pattern(a, cat) {
            Some(p) => apply(p, num),
            None => num,
        };
        if let Some(per) = t.get_str(&format!("{b}-per")) {
            return apply(per, first);
        }
        // Patron compuesto: el denominador es su forma singular sin el numero.
        let denom = self.unit_pattern(b, "one").unwrap_or(b).replace("{0}", "");
        let denom = denom.trim_matches(|c: char| c.is_whitespace() || c == '\u{a0}' || c == '\u{202f}');
        let pat = t.get_str("per").unwrap_or("{0}/{1}");
        let mut out = Vec::new();
        let mut first = Some(first);
        for p in pieces(pat) {
            match p {
                Piece::Lit(l) => push(&mut out, "literal", l),
                Piece::Arg(0) => out.extend(first.take().unwrap_or_default()),
                Piece::Arg(_) => out.push(("unit", denom.to_string())),
            }
        }
        out
    }

    pub fn parts(&self, x: &Dec) -> Vec<Part> {
        self.layers(x).assemble(true, true)
    }
    pub fn format(&self, x: &Dec) -> String {
        join(&self.parts(x))
    }
    /// Operandos de plural del numero tal como se mostraria.
    pub fn operands(&self, x: &Dec) -> plural::Operands {
        self.layers(x).ops
    }

    /// Partes de un intervalo y el origen de cada una.
    pub fn range_parts(&self, x: &Dec, y: &Dec) -> (Vec<Part>, Vec<&'static str>) {
        let (la, lb) = (self.layers(x), self.layers(y));
        let (a, b) = (la.clone().assemble(true, true), lb.clone().assemble(true, true));
        if join(&a) == join(&b) {
            let mut parts = a;
            parts.insert(0, ("approximatelySign", self.sym(10).to_string()));
            let n = parts.len();
            return (parts, vec!["shared"; n]);
        }
        // Como ICU: las unidades iguales se dan una vez; el signo y la moneda, solo si ocupan
        // mas de un caracter; la abreviatura compacta se repite siempre.
        let count = |l: &(Vec<Part>, Vec<Part>)| l.0.iter().chain(&l.1).map(|p| p.1.chars().count()).sum::<usize>();
        let outer = la.outer == lb.outer;
        let middle = outer && la.middle == lb.middle && count(&la.middle) > 1;
        let repeated = (!outer && count(&la.outer) > 0) || (!middle && count(&la.middle) > 0) || count(&la.inner) > 0;
        let mut out: Vec<Part> = Vec::new();
        let mut src: Vec<&'static str> = Vec::new();
        let mut add = |parts: &[Part], s: &'static str| {
            for p in parts {
                out.push(p.clone());
                src.push(s);
            }
        };
        if outer {
            add(&la.outer.0, "shared");
        }
        if middle {
            add(&la.middle.0, "shared");
        }
        for piece in pieces(self.node.sub("n.misc").s(0)) {
            match piece {
                Piece::Lit(l) => {
                    let mut l = l.to_string();
                    if repeated && !l.starts_with(char::is_whitespace) {
                        l.insert(0, ' ');
                    }
                    if repeated && !l.ends_with(char::is_whitespace) {
                        l.push(' ');
                    }
                    add(&[("literal", l)], "shared");
                }
                Piece::Arg(0) => add(&la.clone().assemble(!outer, !middle), "startRange"),
                Piece::Arg(_) => add(&lb.clone().assemble(!outer, !middle), "endRange"),
            }
        }
        if middle {
            add(&la.middle.1, "shared");
        }
        if outer {
            add(&la.outer.1, "shared");
        }
        (out, src)
    }
}

/// Capas de un numero formateado: cifras, abreviatura compacta, afijos del patron (signo,
/// moneda, porcentaje) y unidad o nombre de moneda. Cada capa es (prefijo, sufijo).
#[derive(Clone)]
struct Layers {
    core: Vec<Part>,
    inner: (Vec<Part>, Vec<Part>),
    middle: (Vec<Part>, Vec<Part>),
    outer: (Vec<Part>, Vec<Part>),
    ops: plural::Operands,
}

impl Layers {
    fn assemble(self, outer: bool, middle: bool) -> Vec<Part> {
        let mut out = Vec::new();
        let none = (Vec::new(), Vec::new());
        let (o, m) = (if outer { self.outer } else { none.clone() }, if middle { self.middle } else { none });
        for p in o.0.into_iter().chain(m.0).chain(self.inner.0).chain(self.core).chain(self.inner.1).chain(m.1).chain(o.1) {
            push(&mut out, p.0, &p.1);
        }
        out
    }
}

/// ToIntlMathematicalValue.
pub(crate) fn to_dec(rt: &mut Runtime, v: Value) -> Res<Dec> {
    let p = rt.to_primitive(v, 1)?;
    match p.v() {
        V::Big(b) => {
            let big = rt.big(b).clone();
            rt.work(big.mag.len() * big.mag.len())?;
            let s = big.to_string_radix(10);
            let (neg, body) = match s.strip_prefix('-') {
                Some(r) => (true, r),
                None => (false, s.as_str()),
            };
            Ok(Dec::parse(body, neg).unwrap_or_else(Dec::nan))
        }
        V::Str(_) => {
            let s = rt.to_rust_string(p)?;
            rt.work(s.len())?;
            Ok(Dec::from_js_string(&s))
        }
        _ => Ok(Dec::from_f64(rt.to_number(p)?)),
    }
}

pub(crate) fn create(rt: &mut Runtime, locales: Value, options: Value) -> Res<NumberFormat> {
    let requested = rt.canonical_locales(locales)?;
    let o = rt.coerce_opts(options)?;
    rt.opt_matcher(o)?;
    let nu = rt.opt_string(o, "numberingSystem")?;
    if let Some(n) = &nu
        && !locale::is_type(n)
    {
        return Err(rt.range_err("Invalid numberingSystem"));
    }
    let mut keys = [KeyReq::new("nu", &["latn"], nu)];
    let r = rt.resolve_locale(&requested, &mut keys);
    let style = rt.opt_enum_or(o, "style", &["decimal", "percent", "currency", "unit"], "decimal")?;
    let currency = rt.opt_string(o, "currency")?;
    if let Some(c) = &currency
        && !(c.len() == 3 && c.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        return Err(rt.range_err("Invalid currency code"));
    }
    if style == "currency" && currency.is_none() {
        return Err(rt.type_err("Currency code is required with currency style."));
    }
    let currency_display = rt.opt_enum_or(o, "currencyDisplay", &["code", "symbol", "narrowSymbol", "name"], "symbol")?;
    let currency_sign = rt.opt_enum_or(o, "currencySign", &["standard", "accounting"], "standard")?;
    let unit = rt.opt_string(o, "unit")?;
    if let Some(u) = &unit
        && !is_unit(u)
    {
        return Err(rt.range_err("Invalid unit argument"));
    }
    if style == "unit" && unit.is_none() {
        return Err(rt.type_err("Unit is required with unit style."));
    }
    let unit_display = rt.opt_enum_or(o, "unitDisplay", &["short", "narrow", "long"], "short")?;
    let notation = rt.opt_enum_or(o, "notation", &["standard", "scientific", "engineering", "compact"], "standard")?;
    let currency = currency.map(|c| c.to_ascii_uppercase()).unwrap_or_default();
    let (mnfd, mxfd) = if style == "currency" && notation == "standard" {
        let d = data::table("curfrac").get_str(&currency).and_then(|s| s.parse().ok()).unwrap_or(2);
        (d, d)
    } else {
        (0, if style == "percent" { 0 } else { 3 })
    };
    let d = Digits::read(rt, o, mnfd, mxfd, notation == "compact")?;
    let compact_display = rt.opt_enum_or(o, "compactDisplay", &["short", "long"], "short")?;
    let default_grouping = if notation == "compact" { "min2" } else { "auto" };
    let g = rt.opt_get(o, "useGrouping")?;
    let use_grouping = if g.is_undefined() {
        default_grouping
    } else if g == Value::TRUE {
        "always"
    } else if g == Value::FALSE || !rt.truthy(g) {
        "false"
    } else {
        let s = rt.to_rust_string(g)?;
        match s.as_str() {
            "min2" => "min2",
            "auto" => "auto",
            "always" => "always",
            "true" | "false" => default_grouping,
            _ => return Err(rt.range_err("Value out of range for Intl option useGrouping")),
        }
    };
    let sign_display = rt.opt_enum_or(o, "signDisplay", &["auto", "never", "always", "exceptZero", "negative"], "auto")?;
    Ok(NumberFormat {
        locale: r.locale,
        node: r.node,
        data: r.data,
        style,
        currency,
        currency_display,
        currency_sign,
        unit: unit.unwrap_or_default(),
        unit_display,
        notation,
        compact_display,
        use_grouping,
        sign_display,
        d,
    })
}

/// Formato decimal por defecto de un idioma, para usos internos.
pub(crate) fn plain(r: &Resolved) -> NumberFormat {
    NumberFormat {
        locale: r.locale.clone(),
        node: r.node,
        data: r.data,
        style: "decimal",
        currency: String::new(),
        currency_display: "symbol",
        currency_sign: "standard",
        unit: String::new(),
        unit_display: "short",
        notation: "standard",
        compact_display: "short",
        use_grouping: "auto",
        sign_display: "auto",
        d: Digits::default_for(3),
    }
}

fn this_nf(rt: &mut Runtime, v: Value) -> Res<Rc<NumberFormat>> {
    match rt.intl_state(v) {
        Some(State::Number(n)) => Ok(n.clone()),
        _ => Err(rt.type_err("Intl.NumberFormat method called on incompatible receiver")),
    }
}

fn ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let proto = rt.proto_from_ctor(a.new_target, P::IntlNumberFormat)?;
    let nf = create(rt, rt.arg(&a, 0), rt.arg(&a, 1))?;
    Ok(Value::obj(rt.intl_object(proto, State::Number(Rc::new(nf)))))
}

fn format_bound(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (_, this) = rt.fn_data(&a);
    let nf = this_nf(rt, this)?;
    let x = to_dec(rt, rt.arg(&a, 0))?;
    rt.work(x.digits.len() + 16)?;
    Ok(rt.str(&nf.format(&x)))
}

fn format_getter(rt: &mut Runtime, a: Args) -> Res<Value> {
    this_nf(rt, a.this)?;
    rt.bound_fn(a.this, 1, format_bound)
}

fn format_to_parts(rt: &mut Runtime, a: Args) -> Res<Value> {
    let nf = this_nf(rt, a.this)?;
    let x = to_dec(rt, rt.arg(&a, 0))?;
    rt.work(x.digits.len() + 16)?;
    rt.parts_array(&nf.parts(&x), None)
}

/// formatRange (0) y formatRangeToParts (1).
fn format_range(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let nf = this_nf(rt, a.this)?;
    let (s, e) = (rt.arg(&a, 0), rt.arg(&a, 1));
    if s.is_undefined() || e.is_undefined() {
        return Err(rt.type_err("start and end are required"));
    }
    let x = to_dec(rt, s)?;
    let y = to_dec(rt, e)?;
    if x.is_nan() || y.is_nan() {
        return Err(rt.range_err("Invalid number range"));
    }
    rt.work(x.digits.len() + y.digits.len() + 32)?;
    let (parts, src) = nf.range_parts(&x, &y);
    if which == 0 { Ok(rt.str(&join(&parts))) } else { rt.parts_array(&parts, Some(("source", &src))) }
}

fn resolved_options(rt: &mut Runtime, a: Args) -> Res<Value> {
    let nf = this_nf(rt, a.this)?;
    let mut props = vec![("locale", rt.str(&nf.locale)), ("numberingSystem", rt.str("latn")), ("style", rt.str(nf.style))];
    if nf.style == "currency" {
        props.push(("currency", rt.str(&nf.currency)));
        props.push(("currencyDisplay", rt.str(nf.currency_display)));
        props.push(("currencySign", rt.str(nf.currency_sign)));
    }
    if nf.style == "unit" {
        props.push(("unit", rt.str(&nf.unit)));
        props.push(("unitDisplay", rt.str(nf.unit_display)));
    }
    let (digits, rounding) = nf.d.props(rt);
    props.extend(digits);
    props.push(("useGrouping", if nf.use_grouping == "false" { Value::FALSE } else { rt.str(nf.use_grouping) }));
    props.push(("notation", rt.str(nf.notation)));
    if nf.notation == "compact" {
        props.push(("compactDisplay", rt.str(nf.compact_display)));
    }
    props.push(("signDisplay", rt.str(nf.sign_display)));
    props.extend(rounding);
    rt.plain(&props)
}

/// `Number.prototype.toLocaleString` y `BigInt.prototype.toLocaleString`.
pub(crate) fn to_locale_string(rt: &mut Runtime, x: Value, locales: Value, options: Value) -> Res<Value> {
    let nf = create(rt, locales, options)?;
    let d = to_dec(rt, x)?;
    rt.work(d.digits.len() + 16)?;
    Ok(rt.str(&nf.format(&d)))
}

pub(super) fn init(rt: &mut Runtime, intl: ObjId) {
    let p = rt.proto(P::IntlNumberFormat);
    rt.intl_ctor(intl, "NumberFormat", 0, ctor, p);
    rt.getter(p, "format", format_getter);
    rt.method(p, "formatToParts", 1, format_to_parts);
    rt.method_magic(p, "formatRange", 2, format_range, 0);
    rt.method_magic(p, "formatRangeToParts", 2, format_range, 1);
    rt.method(p, "resolvedOptions", 0, resolved_options);
    rt.tag(p, "Intl.NumberFormat");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(s: &str) -> Dec {
        Dec::from_js_string(s)
    }
    fn show(d: &Dec) -> String {
        let (i, f) = d.int_frac(1, 0);
        format!("{}{i}{}{f}", if d.neg { "-" } else { "" }, if f.is_empty() { "" } else { "." })
    }

    #[test]
    fn rounding_modes_and_increments() {
        let r = |s: &str, pos: i32, m: Mode, inc: u32| {
            let mut d = dec(s);
            d.round_at(pos, m, inc);
            show(&d)
        };
        assert_eq!(r("2.5", 0, Mode::HalfEven, 1), "2");
        assert_eq!(r("3.5", 0, Mode::HalfEven, 1), "4");
        assert_eq!(r("2.5", 0, Mode::HalfExpand, 1), "3");
        assert_eq!(r("-2.5", 0, Mode::HalfCeil, 1), "-2");
        assert_eq!(r("-2.5", 0, Mode::HalfFloor, 1), "-3");
        assert_eq!(r("0.001", 0, Mode::Ceil, 1), "1");
        assert_eq!(r("-0.001", 0, Mode::Ceil, 1), "-0");
        assert_eq!(r("999.99", -1, Mode::HalfExpand, 1), "1000");
        assert_eq!(r("1.23", -2, Mode::HalfExpand, 5), "1.25");
        assert_eq!(r("1.22", -2, Mode::HalfExpand, 5), "1.2");
        assert_eq!(r("1.225", -2, Mode::HalfEven, 5), "1.2");
        assert_eq!(r("1.275", -2, Mode::HalfEven, 5), "1.3");
        assert_eq!(r("1234", 0, Mode::HalfExpand, 5000), "0");
        assert_eq!(r("2500", 0, Mode::HalfExpand, 5000), "5000");
        assert_eq!(r("0.4", 1, Mode::Expand, 1), "10");
        assert_eq!(r("123456789012345678901234567890.5", 0, Mode::HalfExpand, 1), "123456789012345678901234567891");
        assert_eq!(show(&dec("1e3")), "1000");
        assert_eq!(show(&dec(" .5e-2 ")), "0.005");
        assert!(dec("abc").is_nan());
        assert_eq!(dec("1e99999").special, 1);
        assert_eq!(show(&dec("0x10")), "16");
    }
}
