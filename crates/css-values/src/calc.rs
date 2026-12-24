//! Numeros con unidad y funciones matematicas.

use crate::context::Ctx;
use crate::limits::MAX_CALC_NODES;
use crate::parser::Parser;
use crate::token::Token;
use crate::util::{write_number, write_unit};
use std::rc::Rc;

/// Longitud, porcentaje o combinacion de ambos que solo el layout puede resolver.
#[derive(Clone, Debug, PartialEq)]
pub enum LengthPercentage {
    Px(f32),
    /// 50.0 es el 50 %.
    Percent(f32),
    Calc(Rc<CalcNode>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum CalcNode {
    /// `px + pct %`. En expresiones que no son longitudes, `px` guarda el valor.
    Linear {
        px: f32,
        pct: f32,
    },
    Sum(Box<[CalcNode]>),
    Scale(Box<CalcNode>, f32),
    Func(MathFn, Box<[CalcNode]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathFn {
    Min,
    Max,
    Clamp,
    RoundNearest,
    RoundUp,
    RoundDown,
    RoundToZero,
    Mod,
    Rem,
    Abs,
    Hypot,
}

impl MathFn {
    fn eval(self, a: &[f64]) -> f64 {
        // Un NaN debe propagarse, y f64::min/max lo descartan.
        if a.iter().any(|v| v.is_nan()) {
            return f64::NAN;
        }
        let round = |f: fn(f64) -> f64| {
            let (v, step) = (a[0], a[1].abs());
            if step == 0.0 {
                f64::NAN
            } else if step.is_infinite() {
                0.0
            } else {
                f(v / step) * step
            }
        };
        match self {
            MathFn::Min => a.iter().copied().fold(f64::INFINITY, f64::min),
            MathFn::Max => a.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            MathFn::Clamp => a[0].max(a[1].min(a[2])),
            MathFn::RoundNearest => round(|v| (v + 0.5).floor()),
            MathFn::RoundUp => round(f64::ceil),
            MathFn::RoundDown => round(f64::floor),
            MathFn::RoundToZero => round(f64::trunc),
            MathFn::Mod => a[0] - a[1] * (a[0] / a[1]).floor(),
            MathFn::Rem => a[0] % a[1],
            MathFn::Abs => a[0].abs(),
            MathFn::Hypot => a.iter().map(|v| v * v).sum::<f64>().sqrt(),
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            MathFn::Min => "min(",
            MathFn::Max => "max(",
            MathFn::Clamp => "clamp(",
            MathFn::RoundNearest => "round(",
            MathFn::RoundUp => "round(up, ",
            MathFn::RoundDown => "round(down, ",
            MathFn::RoundToZero => "round(to-zero, ",
            MathFn::Mod => "mod(",
            MathFn::Rem => "rem(",
            MathFn::Abs => "abs(",
            MathFn::Hypot => "hypot(",
        }
    }
}

// La profundidad de estos arboles esta acotada por MAX_VALUE_DEPTH al leerlos y por `lerp`.
impl CalcNode {
    fn eval(&self, base: f64) -> f64 {
        match self {
            CalcNode::Linear { px, pct } => f64::from(*px) + if *pct == 0.0 { 0.0 } else { f64::from(*pct) * base / 100.0 },
            CalcNode::Sum(v) => v.iter().map(|n| n.eval(base)).sum(),
            CalcNode::Scale(n, k) => n.eval(base) * f64::from(*k),
            CalcNode::Func(f, v) => {
                let args: Vec<f64> = v.iter().map(|n| n.eval(base)).collect();
                f.eval(&args)
            }
        }
    }

    fn size(&self) -> usize {
        match self {
            CalcNode::Linear { .. } => 1,
            CalcNode::Sum(v) | CalcNode::Func(_, v) => 1 + v.iter().map(Self::size).sum::<usize>(),
            CalcNode::Scale(n, _) => 1 + n.size(),
        }
    }

    fn depth(&self) -> usize {
        match self {
            CalcNode::Linear { .. } => 1,
            CalcNode::Sum(v) | CalcNode::Func(_, v) => 1 + v.iter().map(Self::depth).max().unwrap_or(0),
            CalcNode::Scale(n, _) => 1 + n.depth(),
        }
    }

    fn scale(self, k: f32) -> CalcNode {
        // Un sumando nulo lo sigue siendo: con k infinito o NaN no debe contaminar al otro.
        let mul = |v: f32| if v == 0.0 { 0.0 } else { v * k };
        match self {
            CalcNode::Linear { px, pct } => CalcNode::Linear { px: mul(px), pct: mul(pct) },
            CalcNode::Scale(n, j) => CalcNode::Scale(n, j * k),
            n => CalcNode::Scale(n.into(), k),
        }
    }

    fn add(self, other: CalcNode) -> CalcNode {
        let mut linear = (0.0, 0.0);
        let mut rest = Vec::new();
        for side in [self, other] {
            let parts = match side {
                CalcNode::Sum(v) => v.into_vec(),
                n => vec![n],
            };
            for n in parts {
                match n {
                    CalcNode::Linear { px, pct } => linear = (linear.0 + px, linear.1 + pct),
                    n => rest.push(n),
                }
            }
        }
        if rest.is_empty() {
            return CalcNode::Linear { px: linear.0, pct: linear.1 };
        }
        if linear != (0.0, 0.0) {
            rest.insert(0, CalcNode::Linear { px: linear.0, pct: linear.1 });
        }
        if rest.len() == 1 { rest.remove(0) } else { CalcNode::Sum(rest.into()) }
    }

    fn write(&self, out: &mut String) {
        match self {
            CalcNode::Linear { px, pct } => {
                if *pct == 0.0 {
                    write_unit(*px, "px", out);
                } else {
                    write_unit(*pct, "%", out);
                    if *px != 0.0 {
                        out.push_str(if *px < 0.0 { " - " } else { " + " });
                        write_unit(px.abs(), "px", out);
                    }
                }
            }
            CalcNode::Sum(v) => {
                for (i, n) in v.iter().enumerate() {
                    if i > 0 {
                        out.push_str(" + ");
                    }
                    n.write(out);
                }
            }
            CalcNode::Scale(n, k) => {
                let sum = matches!(**n, CalcNode::Sum(_));
                write_number(*k, out);
                out.push_str(if sum { " * (" } else { " * " });
                n.write(out);
                if sum {
                    out.push(')');
                }
            }
            CalcNode::Func(f, v) => {
                out.push_str(f.prefix());
                for (i, n) in v.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    n.write(out);
                }
                out.push(')');
            }
        }
    }
}

/// NaN pasa a 0 y los infinitos al mayor valor util.
pub fn sanitize(v: f64) -> f32 {
    const LIMIT: f64 = 33_554_428.0;
    if v.is_nan() { 0.0 } else { v.clamp(-LIMIT, LIMIT) as f32 }
}

impl LengthPercentage {
    pub const ZERO: Self = Self::Px(0.0);

    /// Valor usado en px; los porcentajes se aplican a `base`. Un `calc()` puede dar negativo
    /// incluso donde la propiedad no lo admite: ahi se usa [`Self::resolve_non_negative`].
    pub fn resolve(&self, base: f32) -> f32 {
        match self {
            Self::Px(v) => *v,
            Self::Percent(p) => p * base / 100.0,
            Self::Calc(n) => sanitize(n.eval(base.into())),
        }
    }

    pub fn resolve_non_negative(&self, base: f32) -> f32 {
        self.resolve(base).max(0.0)
    }

    /// Longitud en px si no intervienen porcentajes.
    pub fn as_px(&self) -> Option<f32> {
        if let Self::Px(v) = self { Some(*v) } else { None }
    }

    pub fn has_percent(&self) -> bool {
        !matches!(self, Self::Px(_))
    }

    pub fn is_zero(&self) -> bool {
        matches!(self, Self::Px(v) | Self::Percent(v) if *v == 0.0)
    }

    fn node(&self) -> CalcNode {
        match self {
            Self::Px(px) => CalcNode::Linear { px: *px, pct: 0.0 },
            Self::Percent(pct) => CalcNode::Linear { px: 0.0, pct: *pct },
            Self::Calc(n) => (**n).clone(),
        }
    }

    fn from_node(node: CalcNode) -> Self {
        match node {
            CalcNode::Linear { px, pct: 0.0 } => Self::Px(sanitize(px.into())),
            CalcNode::Linear { px: 0.0, pct } => Self::Percent(sanitize(pct.into())),
            n => Self::Calc(n.into()),
        }
    }

    /// `100% - self`, para posiciones medidas desde el lado opuesto.
    pub fn from_far_side(&self) -> Self {
        let full = CalcNode::Linear { px: 0.0, pct: 100.0 };
        Self::from_node(full.add(self.node().scale(-1.0)))
    }

    pub fn lerp(&self, other: &Self, t: f32) -> Option<Self> {
        match (self, other) {
            // Una curva que se pasa no saca una longitud de lo que cabe en la maqueta.
            (Self::Px(a), Self::Px(b)) => return Some(Self::Px((a + (b - a) * t).clamp(-33_554_428.0, 33_554_428.0))),
            (Self::Percent(a), Self::Percent(b)) => return Some(Self::Percent(a + (b - a) * t)),
            _ => {}
        }
        // Al final del tramo queda el valor de llegada tal cual (`0%`, no `0px`).
        if t == 1.0 {
            return Some(other.clone());
        }
        let (a, b) = (self.node(), other.node());
        // Reanudar transiciones encadenadas no debe hacer crecer el arbol sin fin.
        if a.size() + b.size() > MAX_CALC_NODES || a.depth().max(b.depth()) > 64 {
            return None;
        }
        let mut sum = a.scale(1.0 - t).add(b.scale(t));
        // Lo que deja el redondeo de `t` de una longitud que se anula no se escribe
        // (`calc(-100% - 0px)`).
        if let CalcNode::Linear { px, .. } = &mut sum
            && px.abs() < 1e-3
        {
            *px = 0.0;
        }
        Some(Self::from_node(sum))
    }

    /// La suma; `None` si el `calc` resultante creceria sin fin.
    pub fn add(&self, other: &Self) -> Option<Self> {
        match (self, other) {
            (Self::Px(a), Self::Px(b)) => return Some(Self::Px(a + b)),
            (Self::Percent(a), Self::Percent(b)) => return Some(Self::Percent(a + b)),
            _ => {}
        }
        let (a, b) = (self.node(), other.node());
        if a.size() + b.size() > MAX_CALC_NODES || a.depth().max(b.depth()) > 64 {
            return None;
        }
        Some(Self::from_node(a.add(b)))
    }

    pub fn write(&self, out: &mut String) {
        match self {
            Self::Px(v) => write_unit(*v, "px", out),
            Self::Percent(v) => write_unit(*v, "%", out),
            Self::Calc(n) if matches!(**n, CalcNode::Func(..)) => n.write(out),
            Self::Calc(n) => {
                out.push_str("calc(");
                n.write(out);
                out.push(')');
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Number,
    Length,
    Percent,
    Angle,
    Time,
    Resolution,
    Flex,
}

/// Resultado de leer un numero, dimension, porcentaje o expresion.
#[derive(Clone, Debug)]
pub struct Numeric {
    pub unit: Unit,
    node: CalcNode,
    has_percent: bool,
    /// Procede de una funcion matematica: se recorta al rango valido en vez de rechazarse.
    pub math: bool,
    /// Numero escrito como entero.
    pub int: bool,
}

impl Numeric {
    fn new(unit: Unit, v: f32) -> Self {
        let node = if unit == Unit::Percent { CalcNode::Linear { px: 0.0, pct: v } } else { CalcNode::Linear { px: v, pct: 0.0 } };
        Self { unit, node, has_percent: unit == Unit::Percent, math: false, int: false }
    }

    fn math(unit: Unit, v: f64) -> Self {
        Self { math: true, ..Self::new(unit, v as f32) }
    }

    /// Valor si es una constante de su unidad.
    fn constant(&self) -> Option<f64> {
        match self.node {
            CalcNode::Linear { px, pct } => match self.unit {
                Unit::Percent => Some(pct.into()),
                _ if self.has_percent => None,
                _ => Some(px.into()),
            },
            _ => None,
        }
    }

    pub fn value(&self) -> Option<f32> {
        // Nunca infinito: un literal enorme por un factor de unidad no debe desbordar.
        let literal = |v: f64| (v as f32).clamp(f32::MIN, f32::MAX);
        self.constant().map(|v| if self.math { sanitize(v) } else { literal(v) })
    }

    pub fn length_percentage(self) -> Option<LengthPercentage> {
        // `0%` sigue siendo un porcentaje: frente a una referencia indefinida no vale 0px.
        if self.unit == Unit::Percent
            && let Some(v) = self.constant()
        {
            return Some(LengthPercentage::Percent(sanitize(v)));
        }
        matches!(self.unit, Unit::Length | Unit::Percent).then(|| LengthPercentage::from_node(self.node))
    }

    fn add(self, rhs: Numeric, sign: f32) -> Option<Numeric> {
        let unit = match (self.unit, rhs.unit) {
            (a, b) if a == b => a,
            (Unit::Length, Unit::Percent) | (Unit::Percent, Unit::Length) => Unit::Length,
            _ => return None,
        };
        Some(Numeric { unit, has_percent: self.has_percent || rhs.has_percent, node: self.node.add(rhs.node.scale(sign)), math: true, int: false })
    }

    fn mul(self, rhs: Numeric) -> Option<Numeric> {
        let (value, factor) = if rhs.unit == Unit::Number { (self, rhs) } else { (rhs, self) };
        if factor.unit != Unit::Number {
            return None;
        }
        let k = factor.constant()? as f32;
        Some(Numeric { node: value.node.scale(k), math: true, int: false, ..value })
    }

    fn div(self, rhs: Numeric) -> Option<Numeric> {
        let d = rhs.constant()?;
        if rhs.unit == Unit::Number {
            let node = match self.constant() {
                // 0/0 debe dar NaN, cosa que `scale` evita a proposito.
                Some(n) if d == 0.0 => Numeric::new(self.unit, (n / d) as f32).node,
                _ => self.node.scale((1.0 / d) as f32),
            };
            return Some(Numeric { node, math: true, int: false, ..self });
        }
        if self.unit != rhs.unit {
            return None;
        }
        Some(Numeric::math(Unit::Number, self.constant()? / d))
    }
}

/// Lee un valor numerico literal o una funcion matematica. No consume nada si no lo hay.
pub fn parse_numeric(p: &mut Parser, cx: &Ctx) -> Option<Numeric> {
    p.attempt(|p| match p.next()? {
        Token::Number { value, int, .. } => Some(Numeric { int: *int, ..Numeric::new(Unit::Number, *value) }),
        Token::Percentage(v) => Some(Numeric::new(Unit::Percent, *v)),
        Token::Dimension { value, unit } => dimension(*value, unit, cx),
        Token::Ident(name) => cx.channel(name).map(|v| Numeric::new(Unit::Number, v)),
        Token::Function(name) => {
            let inner = p.nested();
            math_function(name, inner, cx)
        }
        _ => None,
    })
}

fn dimension(v: f32, unit: &str, cx: &Ctx) -> Option<Numeric> {
    if let Some(k) = cx.px_per_unit(unit) {
        return Some(Numeric::new(Unit::Length, v * k));
    }
    let (unit, k) = match &*crate::util::lower(unit) {
        "deg" => (Unit::Angle, 1.0),
        "grad" => (Unit::Angle, 0.9),
        "rad" => (Unit::Angle, 180.0 / std::f32::consts::PI),
        "turn" => (Unit::Angle, 360.0),
        "s" => (Unit::Time, 1.0),
        "ms" => (Unit::Time, 0.001),
        "dppx" | "x" => (Unit::Resolution, 1.0),
        "dpi" => (Unit::Resolution, 1.0 / 96.0),
        "dpcm" => (Unit::Resolution, 2.54 / 96.0),
        "fr" => (Unit::Flex, 1.0),
        _ => return None,
    };
    Some(Numeric::new(unit, (v * k).clamp(f32::MIN, f32::MAX)))
}

fn sum(p: &mut Parser, cx: &Ctx) -> Option<Numeric> {
    let mut acc = product(p, cx)?;
    let mut terms = 1;
    loop {
        let spaced = p.peek_raw() == Some(&Token::Whitespace);
        let sign = match p.peek() {
            Some(Token::Delim('+')) => 1.0,
            Some(Token::Delim('-')) => -1.0,
            _ => return Some(Numeric { math: true, ..acc }),
        };
        p.next();
        terms += 1;
        if terms > MAX_CALC_NODES || !spaced || p.peek_raw() != Some(&Token::Whitespace) {
            return None;
        }
        acc = acc.add(product(p, cx)?, sign)?;
    }
}

fn product(p: &mut Parser, cx: &Ctx) -> Option<Numeric> {
    let mut acc = operand(p, cx)?;
    loop {
        if p.delim('*') {
            acc = acc.mul(operand(p, cx)?)?;
        } else if p.delim('/') {
            acc = acc.div(operand(p, cx)?)?;
        } else {
            return Some(acc);
        }
    }
}

fn operand(p: &mut Parser, cx: &Ctx) -> Option<Numeric> {
    if let Some(mut inner) = p.parens() {
        let v = sum(&mut inner, cx)?;
        inner.finish()?;
        return Some(v);
    }
    if let Some(id) = p.ident() {
        if let Some(v) = cx.channel(id) {
            return Some(Numeric::new(Unit::Number, v));
        }
        let v = match &*crate::util::lower(id) {
            "pi" => std::f64::consts::PI,
            "e" => std::f64::consts::E,
            "infinity" => f64::INFINITY,
            "-infinity" => f64::NEG_INFINITY,
            "nan" => f64::NAN,
            _ => return None,
        };
        return Some(Numeric::math(Unit::Number, v));
    }
    parse_numeric(p, cx)
}

pub fn is_math_function(name: &str) -> bool {
    const NAMES: [&str; 22] = [
        "calc",
        "min",
        "max",
        "clamp",
        "round",
        "mod",
        "rem",
        "abs",
        "sign",
        "sin",
        "cos",
        "tan",
        "asin",
        "acos",
        "atan",
        "atan2",
        "pow",
        "sqrt",
        "hypot",
        "log",
        "exp",
        "-webkit-calc",
    ];
    NAMES.iter().any(|n| name.eq_ignore_ascii_case(n))
}

fn math_function(name: &str, mut p: Parser, cx: &Ctx) -> Option<Numeric> {
    if !is_math_function(name) {
        return None;
    }
    let name = name.to_ascii_lowercase();
    let mut strategy = MathFn::RoundNearest;
    if name == "round" {
        let found = p.attempt(|p| {
            let s = match p.ident()? {
                "nearest" => MathFn::RoundNearest,
                "up" => MathFn::RoundUp,
                "down" => MathFn::RoundDown,
                "to-zero" => MathFn::RoundToZero,
                _ => return None,
            };
            p.comma().then_some(s)
        });
        strategy = found.unwrap_or(strategy);
    }
    let mut index = 0;
    let mut args = p.comma_list(|p| {
        index += 1;
        if name == "clamp" && p.keyword("none") {
            let v = if index == 1 { f64::NEG_INFINITY } else { f64::INFINITY };
            return Some(Numeric::math(Unit::Number, v));
        }
        sum(p, cx)
    })?;
    p.finish()?;
    let number = |v: f64| Some(Numeric::math(Unit::Number, v));
    let angle = |v: f64| Some(Numeric::math(Unit::Angle, v.to_degrees()));
    let one = |args: &[Numeric]| if args.len() == 1 { args[0].constant() } else { None };
    let plain = |args: &[Numeric]| args.iter().all(|a| a.unit == Unit::Number);
    let op = match &*name {
        "calc" | "-webkit-calc" => {
            return (args.len() == 1).then(|| args.remove(0));
        }
        "min" => MathFn::Min,
        "max" => MathFn::Max,
        "clamp" => MathFn::Clamp,
        "hypot" => MathFn::Hypot,
        "abs" => MathFn::Abs,
        "mod" => MathFn::Mod,
        "rem" => MathFn::Rem,
        "round" => {
            if args.len() == 1 && plain(&args) {
                args.push(Numeric::math(Unit::Number, 1.0));
            }
            strategy
        }
        "sign" => {
            let v = one(&args)?;
            return number(if v == 0.0 || v.is_nan() { v } else { v.signum() });
        }
        "sin" | "cos" | "tan" => {
            let v = one(&args)?;
            let v = match args[0].unit {
                Unit::Angle => v.to_radians(),
                Unit::Number => v,
                _ => return None,
            };
            return number(match &*name {
                "sin" => v.sin(),
                "cos" => v.cos(),
                _ => v.tan(),
            });
        }
        "atan2" => {
            let [a, b] = &args[..] else { return None };
            if a.unit != b.unit {
                return None;
            }
            return angle(a.constant()?.atan2(b.constant()?));
        }
        _ if !plain(&args) => return None,
        "asin" => return angle(one(&args)?.asin()),
        "acos" => return angle(one(&args)?.acos()),
        "atan" => return angle(one(&args)?.atan()),
        "sqrt" => return number(one(&args)?.sqrt()),
        "exp" => return number(one(&args)?.exp()),
        "pow" => {
            let [a, b] = &args[..] else { return None };
            return number(a.constant()?.powf(b.constant()?));
        }
        "log" => {
            return match &args[..] {
                [a] => number(a.constant()?.ln()),
                [a, b] => number(a.constant()?.ln() / b.constant()?.ln()),
                _ => None,
            };
        }
        _ => return None,
    };
    let arity_ok = match op {
        MathFn::Clamp => args.len() == 3,
        MathFn::Abs => args.len() == 1,
        MathFn::Min | MathFn::Max | MathFn::Hypot => true,
        _ => args.len() == 2,
    };
    if !arity_ok {
        return None;
    }
    // Los `none` de clamp() son infinitos sin unidad que adoptan la del resto.
    let unit_of = |a: &Numeric| match a.node {
        CalcNode::Linear { px, .. } if op == MathFn::Clamp && px.is_infinite() => None,
        _ => Some(a.unit),
    };
    let mut unit = None;
    for u in args.iter().filter_map(unit_of) {
        unit = Some(match (unit, u) {
            (None, u) => u,
            (Some(a), b) if a == b => a,
            (Some(Unit::Length | Unit::Percent), Unit::Length | Unit::Percent) => Unit::Length,
            _ => return None,
        });
    }
    let unit = unit.unwrap_or(Unit::Number);
    if unit == Unit::Percent {
        for a in &mut args {
            if let (Unit::Number, CalcNode::Linear { px, .. }) = (a.unit, &a.node) {
                *a = Numeric::math(Unit::Percent, (*px).into());
            }
        }
    }
    let has_percent = args.iter().any(|a| a.has_percent);
    if unit == Unit::Percent || !has_percent {
        let c: Option<Vec<f64>> = args.iter().map(Numeric::constant).collect();
        if let Some(c) = c {
            return Some(Numeric::math(unit, op.eval(&c)));
        }
    }
    let nodes: Box<[CalcNode]> = args.into_iter().map(|a| a.node).collect();
    Some(Numeric { unit, node: CalcNode::Func(op, nodes), has_percent, math: true, int: false })
}

/// Rango admitido por una propiedad.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Range {
    All,
    NonNegative,
}

impl Range {
    pub(crate) fn apply(self, v: f32, math: bool) -> Option<f32> {
        match self {
            Range::NonNegative if v < 0.0 => math.then_some(0.0),
            _ => Some(v),
        }
    }
}

pub fn parse_number(p: &mut Parser, cx: &Ctx, range: Range) -> Option<f32> {
    p.attempt(|p| {
        let n = parse_numeric(p, cx).filter(|n| n.unit == Unit::Number)?;
        range.apply(n.value()?, n.math)
    })
}

/// Entero; los resultados de funciones matematicas se redondean.
pub fn parse_integer(p: &mut Parser, cx: &Ctx) -> Option<i32> {
    p.attempt(|p| {
        let n = parse_numeric(p, cx).filter(|n| n.unit == Unit::Number && (n.int || n.math))?;
        Some((n.value()? + 0.5).floor() as i32)
    })
}

/// Numero o porcentaje, este ultimo dividido entre 100.
pub fn parse_number_or_percent(p: &mut Parser, cx: &Ctx, range: Range) -> Option<f32> {
    p.attempt(|p| {
        let n = parse_numeric(p, cx)?;
        let v = match n.unit {
            Unit::Number => n.value()?,
            Unit::Percent => n.value()? / 100.0,
            _ => return None,
        };
        range.apply(v, n.math)
    })
}

/// Angulo en grados; `zero` admite un `0` sin unidad, donde el estandar lo conserva.
pub fn parse_angle(p: &mut Parser, cx: &Ctx, zero: bool) -> Option<f32> {
    p.attempt(|p| {
        let n = parse_numeric(p, cx)?;
        match n.unit {
            Unit::Angle => n.value(),
            Unit::Number if zero && !n.math => n.value().filter(|&v| v == 0.0),
            _ => None,
        }
    })
}

/// Tiempo en segundos.
pub fn parse_time(p: &mut Parser, cx: &Ctx, range: Range) -> Option<f32> {
    p.attempt(|p| {
        let n = parse_numeric(p, cx).filter(|n| n.unit == Unit::Time)?;
        range.apply(n.value()?, n.math)
    })
}

pub fn parse_length(p: &mut Parser, cx: &Ctx, range: Range) -> Option<f32> {
    parse_lp_with(p, cx, range, false, false)?.as_px()
}

pub fn parse_lp(p: &mut Parser, cx: &Ctx, range: Range) -> Option<LengthPercentage> {
    parse_lp_with(p, cx, range, true, false)
}

/// Como [`parse_lp`], aceptando en quirks numeros sin unidad.
pub fn parse_lp_quirky(p: &mut Parser, cx: &Ctx, range: Range) -> Option<LengthPercentage> {
    parse_lp_with(p, cx, range, true, cx.quirks)
}

pub fn parse_lp_with(p: &mut Parser, cx: &Ctx, range: Range, percent: bool, unitless: bool) -> Option<LengthPercentage> {
    p.attempt(|p| {
        let n = parse_numeric(p, cx)?;
        if n.unit == Unit::Number && !n.math {
            let v = n.value()?;
            if v != 0.0 && !unitless {
                return None;
            }
            return range.apply(v, false).map(LengthPercentage::Px);
        }
        if n.has_percent && !percent {
            return None;
        }
        let math = n.math;
        Some(match n.length_percentage()? {
            LengthPercentage::Px(v) => LengthPercentage::Px(range.apply(v, math)?),
            LengthPercentage::Percent(v) => LengthPercentage::Percent(range.apply(v, math)?),
            lp => lp,
        })
    })
}
