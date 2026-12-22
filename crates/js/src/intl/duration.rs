//! `Intl.DurationFormat`.

use super::data::Node;
use super::misc::ListFormat;
use super::number::{self, Dec, Mode};
use super::*;

/// Las diez unidades, en orden: su nombre en las duraciones y en `NumberFormat`.
const UNITS: [(&str, &str); 10] = [
    ("years", "year"),
    ("months", "month"),
    ("weeks", "week"),
    ("days", "day"),
    ("hours", "hour"),
    ("minutes", "minute"),
    ("seconds", "second"),
    ("milliseconds", "millisecond"),
    ("microseconds", "microsecond"),
    ("nanoseconds", "nanosecond"),
];
const HOURS: usize = 4;
const MINUTES: usize = 5;
const SECONDS: usize = 6;
const MILLISECONDS: usize = 7;

/// Nanosegundos de cada unidad desde los dias.
const NANOS: [i128; 7] = [86_400_000_000_000, 3_600_000_000_000, 60_000_000_000, 1_000_000_000, 1_000_000, 1_000, 1];

pub(crate) struct DurationFormat {
    locale: String,
    node: Node,
    data: &'static str,
    style: &'static str,
    /// Estilo y `auto` o `always` de cada unidad.
    units: [(&'static str, &'static str); 10],
    fractional: Option<u32>,
}

fn create(rt: &mut Runtime, locales: Value, options: Value) -> Res<DurationFormat> {
    let requested = rt.canonical_locales(locales)?;
    let o = rt.opts_object(options)?;
    rt.opt_matcher(o)?;
    let nu = rt.opt_string(o, "numberingSystem")?;
    if let Some(n) = &nu
        && !locale::is_type(n)
    {
        return Err(rt.range_err("Invalid numberingSystem"));
    }
    let mut keys = [KeyReq::new("nu", &["latn"], nu)];
    let r = rt.resolve_locale(&requested, &mut keys);
    let style = rt.opt_enum_or(o, "style", &["long", "short", "narrow", "digital"], "short")?;
    let mut units = [("short", "auto"); 10];
    let mut previous = "";
    for (i, (name, _)) in UNITS.into_iter().enumerate() {
        let allowed: &[&'static str] = match i {
            0..HOURS => &["long", "short", "narrow"],
            HOURS..MILLISECONDS => &["long", "short", "narrow", "numeric", "2-digit"],
            _ => &["long", "short", "narrow", "numeric"],
        };
        let asked = rt.opt_enum(o, name, allowed)?;
        let numeric_before = matches!(previous, "fractional" | "numeric" | "2-digit");
        let mut default_display = "always";
        let mut unit_style = match asked {
            Some(s) => s,
            None if style == "digital" => {
                if !(HOURS..=SECONDS).contains(&i) {
                    default_display = "auto";
                }
                if i < HOURS { "short" } else { "numeric" }
            }
            None if numeric_before => {
                if i != MINUTES && i != SECONDS {
                    default_display = "auto";
                }
                "numeric"
            }
            None => {
                default_display = "auto";
                style
            }
        };
        if unit_style == "numeric" && i >= MILLISECONDS {
            unit_style = "fractional";
            default_display = "auto";
        }
        let display = rt.opt_enum_or(o, &format!("{name}Display"), &["auto", "always"], default_display)?;
        if (display == "always" && unit_style == "fractional")
            || (previous == "fractional" && unit_style != "fractional")
            || (matches!(previous, "numeric" | "2-digit") && !matches!(unit_style, "fractional" | "numeric" | "2-digit"))
        {
            return Err(rt.range_err(&format!("Invalid style or display for {name}")));
        }
        if (i == MINUTES || i == SECONDS) && matches!(previous, "numeric" | "2-digit") {
            unit_style = "2-digit";
        }
        units[i] = (unit_style, display);
        if i >= HOURS {
            previous = unit_style;
        }
    }
    let fractional = rt.opt_num(o, "fractionalDigits", 0.0, 9.0)?.map(|n| n as u32);
    Ok(DurationFormat { locale: r.locale, node: r.node, data: r.data, style, units, fractional })
}

/// ToDurationRecord e IsValidDuration.
fn record(rt: &mut Runtime, input: Value) -> Res<[f64; 10]> {
    let Some(o) = input.as_obj() else {
        return Err(if input.is_string() { rt.range_err("Invalid duration string") } else { rt.type_err("Duration must be an object") });
    };
    let mut d = [0.0f64; 10];
    let mut any = false;
    // Las propiedades se leen en orden alfabetico.
    for i in [3, 4, 8, 7, 5, 1, 9, 6, 2, 0] {
        let key = rt.key(UNITS[i].0);
        let v = rt.get(o, key, input)?;
        if v.is_undefined() {
            continue;
        }
        let n = rt.to_number(v)?;
        if !n.is_finite() || n.fract() != 0.0 {
            return Err(rt.range_err(&format!("Duration field {} must be an integer", UNITS[i].0)));
        }
        d[i] = n + 0.0;
        any = true;
    }
    if !any {
        return Err(rt.type_err("Duration object has no duration fields"));
    }
    let mixed = d.iter().any(|x| *x > 0.0) && d.iter().any(|x| *x < 0.0);
    let calendar_too_big = d[..3].iter().any(|x| x.abs() >= 4_294_967_296.0);
    // Los segundos que suman dias y unidades menores, sin redondeo: menos de 2^53.
    let total = d[3..].iter().zip(NANOS).try_fold(0i128, |acc, (x, f)| {
        if x.abs() >= 1e30 {
            return None;
        }
        acc.checked_add((*x as i128).checked_mul(f)?)
    });
    let limit = (1i128 << 53) * 1_000_000_000;
    if mixed || calendar_too_big || total.is_none_or(|t| t.unsigned_abs() >= limit as u128) {
        return Err(rt.range_err("Invalid duration"));
    }
    Ok(d)
}

/// La unidad `i` con las menores como decimales: segundos, milisegundos o microsegundos.
fn combined(d: &[f64; 10], i: usize) -> Dec {
    let places = 3 * (9 - i);
    let total: i128 = (i..10).map(|j| (d[j] as i128).saturating_mul(NANOS[j - 3])).sum();
    let scale = NANOS[i - 3].unsigned_abs();
    let text = format!("{}.{:0places$}", total.unsigned_abs() / scale, total.unsigned_abs() % scale);
    Dec::parse(&text, total < 0).unwrap_or_else(|| Dec::from_f64(d[i]))
}

/// PartitionDurationFormatPattern: las partes y, para cada una, su unidad (vacia en las
/// que ponen la lista).
fn partition(rt: &mut Runtime, f: &DurationFormat, d: &[f64; 10]) -> Res<(Vec<Part>, Vec<&'static str>)> {
    let negative = d.iter().any(|x| *x < 0.0);
    // Cada grupo es un elemento de la lista: una unidad, o varias unidas por `:`.
    let mut groups: Vec<Vec<(Part, &'static str)>> = Vec::new();
    let mut joined = false;
    let mut first = true;
    let number_locale = Resolved { node: f.node, locale: f.locale.clone(), lang: String::new(), region: String::new(), data: f.data };
    for (i, (_, unit)) in UNITS.into_iter().enumerate() {
        let (style, display) = f.units[i];
        let combine = (SECONDS..9).contains(&i) && f.units[i + 1].0 == "fractional";
        let (mut value, zero) = if combine { (combined(d, i), d[i..].iter().all(|x| *x == 0.0)) } else { (Dec::from_f64(d[i]), d[i] == 0.0) };
        let required = i == MINUTES && joined && (f.units[SECONDS].1 == "always" || d[SECONDS..].iter().any(|x| *x != 0.0));
        if !zero || display != "auto" || required {
            let mut nf = number::plain(&number_locale);
            // Solo la primera unidad lleva el signo, aunque valga cero.
            if first {
                first = false;
                if zero && negative {
                    value.neg = true;
                }
            } else {
                nf.sign_display = "never";
            }
            if style == "2-digit" {
                nf.d.min_int = 2;
            }
            if style == "numeric" || style == "2-digit" {
                nf.use_grouping = "false";
            } else {
                nf.style = "unit";
                nf.unit = unit.to_string();
                nf.unit_display = style;
            }
            if combine {
                nf.d.max_frac = f.fractional.unwrap_or(9);
                nf.d.min_frac = f.fractional.unwrap_or(0);
                nf.d.mode = Mode::Trunc;
            }
            let parts = nf.parts(&value);
            rt.charge(parts.len() * 64)?;
            let mut parts: Vec<(Part, &'static str)> = parts.into_iter().map(|p| (p, unit)).collect();
            match groups.last_mut() {
                Some(group) if joined => {
                    group.push((("literal", ":".to_string()), ""));
                    group.append(&mut parts);
                }
                _ => {
                    joined = style == "numeric" || style == "2-digit";
                    groups.push(parts);
                }
            }
        }
        if combine {
            break;
        }
    }
    let list = ListFormat {
        locale: f.locale.clone(),
        node: f.node,
        spanish: f.data.starts_with("es"),
        kind: "unit",
        style: if f.style == "digital" { "short" } else { f.style },
    };
    let strings: Vec<String> = groups.iter().map(|g| g.iter().map(|(p, _)| p.1.as_str()).collect()).collect();
    let mut groups = groups.into_iter();
    let (mut parts, mut units) = (Vec::new(), Vec::new());
    for (kind, text) in list.parts(&strings) {
        if kind == "element" {
            for (p, unit) in groups.next().unwrap_or_default() {
                parts.push(p);
                units.push(unit);
            }
        } else {
            parts.push((kind, text));
            units.push("");
        }
    }
    Ok((parts, units))
}

fn this_duration(rt: &mut Runtime, v: Value) -> Res<Rc<DurationFormat>> {
    match rt.intl_state(v) {
        Some(State::Duration(d)) => Ok(d.clone()),
        _ => Err(rt.type_err("Intl.DurationFormat method called on incompatible receiver")),
    }
}

fn ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() || a.new_target.is_undefined() {
        return Err(rt.type_err("Constructor Intl.DurationFormat requires 'new'"));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::IntlDurationFormat)?;
    let d = create(rt, rt.arg(&a, 0), rt.arg(&a, 1))?;
    Ok(Value::obj(rt.intl_object(proto, State::Duration(Rc::new(d)))))
}

/// format (0), formatToParts (1).
fn format(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let f = this_duration(rt, a.this)?;
    let d = record(rt, rt.arg(&a, 0))?;
    let (parts, units) = partition(rt, &f, &d)?;
    if which == 0 {
        return Ok(rt.str(&join(&parts)));
    }
    rt.parts_array(&parts, Some(("unit", &units)))
}

fn resolved(rt: &mut Runtime, a: Args) -> Res<Value> {
    let f = this_duration(rt, a.this)?;
    let o = rt.new_object();
    let put = |rt: &mut Runtime, name: &str, value: Value| {
        let key = rt.key(name);
        rt.create_data(o, key, value)
    };
    for (name, value) in [("locale", f.locale.as_str()), ("numberingSystem", "latn"), ("style", f.style)] {
        let value = rt.str(value);
        put(rt, name, value)?;
    }
    for ((name, _), (style, display)) in UNITS.into_iter().zip(f.units) {
        let style = rt.str(if style == "fractional" { "numeric" } else { style });
        put(rt, name, style)?;
        let display = rt.str(display);
        put(rt, &format!("{name}Display"), display)?;
    }
    if let Some(n) = f.fractional {
        put(rt, "fractionalDigits", Value::int(n as i32))?;
    }
    Ok(Value::obj(o))
}

pub(super) fn init(rt: &mut Runtime, intl: ObjId) {
    let p = rt.proto(P::IntlDurationFormat);
    rt.intl_ctor(intl, "DurationFormat", 0, ctor, p);
    rt.method(p, "resolvedOptions", 0, resolved);
    rt.method_magic(p, "format", 1, format, 0);
    rt.method_magic(p, "formatToParts", 1, format, 1);
    rt.tag(p, "Intl.DurationFormat");
}
