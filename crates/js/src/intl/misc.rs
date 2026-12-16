//! `Intl.RelativeTimeFormat`, `Intl.ListFormat` e `Intl.DisplayNames`.

use super::data::Node;
use super::number::{self, Dec, NumberFormat};
use super::plural;
use super::*;

// ---- RelativeTimeFormat ----

pub(crate) struct Relative {
    pub nf: NumberFormat,
    pub style: &'static str,
    pub numeric: &'static str,
}

const REL_UNITS: [&str; 8] = ["second", "minute", "hour", "day", "week", "month", "quarter", "year"];

impl Relative {
    /// Partes y, para las numericas, la unidad.
    fn parts(&self, value: f64, unit: &'static str) -> (Vec<Part>, Vec<&'static str>) {
        let t = self.nf.node.sub("r");
        let key = format!("{unit}-{}", &self.style[..1]);
        if self.numeric == "auto" && value.fract() == 0.0 && value.abs() <= 2.0 {
            let v = value as i32;
            if let Some(s) = t.get_str(&format!("{key}/{v}")) {
                return (vec![("literal", s.to_string())], vec![""]);
            }
        }
        let past = value.is_sign_negative();
        let d = Dec::from_f64(value.abs());
        let (num, ops) = (self.nf.parts(&d), self.nf.operands(&d));
        let cat = plural::category(self.nf.data, false, &ops);
        let dir = if past { "p" } else { "f" };
        let pat = t.get_str(&format!("{key}/{dir}-{cat}")).or(t.get_str(&format!("{key}/{dir}-other"))).unwrap_or("{0}");
        let mut out = Vec::new();
        let mut units = Vec::new();
        for piece in pieces(pat) {
            match piece {
                Piece::Lit(l) => {
                    out.push(("literal", l.to_string()));
                    units.push("");
                }
                Piece::Arg(_) => {
                    for p in &num {
                        out.push(p.clone());
                        units.push(unit);
                    }
                }
            }
        }
        (out, units)
    }
}

fn this_rel(rt: &mut Runtime, v: Value) -> Res<Rc<Relative>> {
    match rt.intl_state(v) {
        Some(State::Relative(r)) => Ok(r.clone()),
        _ => Err(rt.type_err("Intl.RelativeTimeFormat method called on incompatible receiver")),
    }
}

fn rel_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor Intl.RelativeTimeFormat requires 'new'"));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::IntlRelativeTimeFormat)?;
    let requested = rt.canonical_locales(rt.arg(&a, 0))?;
    let o = rt.coerce_opts(rt.arg(&a, 1))?;
    rt.opt_matcher(o)?;
    let nu = rt.opt_string(o, "numberingSystem")?;
    if let Some(n) = &nu
        && !locale::is_type(n)
    {
        return Err(rt.range_err("Invalid numberingSystem"));
    }
    let mut keys = [KeyReq::new("nu", &["latn"], nu)];
    let r = rt.resolve_locale(&requested, &mut keys);
    let style = rt.opt_enum_or(o, "style", &["long", "short", "narrow"], "long")?;
    let numeric = rt.opt_enum_or(o, "numeric", &["always", "auto"], "always")?;
    Ok(Value::obj(rt.intl_object(proto, State::Relative(Rc::new(Relative { nf: number::plain(&r), style, numeric })))))
}

/// format (0) y formatToParts (1).
fn rel_format(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let r = this_rel(rt, a.this)?;
    let value = rt.to_number(rt.arg(&a, 0))?;
    let unit = rt.to_rust_string(rt.arg(&a, 1))?;
    let singular = unit.strip_suffix('s').unwrap_or(&unit);
    let Some(unit) = REL_UNITS.iter().find(|u| **u == singular).copied() else {
        return Err(rt.range_err(&format!("Invalid unit argument for format() '{}'", unit.chars().take(32).collect::<String>())));
    };
    if !value.is_finite() {
        return Err(rt.range_err("Invalid time value"));
    }
    let (parts, units) = r.parts(value, unit);
    if which == 0 { Ok(rt.str(&join(&parts))) } else { rt.parts_array(&parts, Some(("unit", &units))) }
}

fn rel_resolved(rt: &mut Runtime, a: Args) -> Res<Value> {
    let r = this_rel(rt, a.this)?;
    let props = [("locale", rt.str(&r.nf.locale)), ("style", rt.str(r.style)), ("numeric", rt.str(r.numeric)), ("numberingSystem", rt.str("latn"))];
    rt.plain(&props)
}

// ---- ListFormat ----

pub(crate) struct ListFormat {
    pub locale: String,
    pub node: Node,
    pub spanish: bool,
    pub kind: &'static str,
    pub style: &'static str,
}

/// En español, «y» pasa a «e» ante el sonido i y «o» a «u» ante el sonido o.
fn spanish_fix(pattern: &str, next: &str) -> String {
    let n = next.to_lowercase();
    let starts = |p: &str| n.starts_with(p);
    if pattern.contains(" y ") && ((starts("hi") && !starts("hia") && !starts("hie")) || (starts("i") && !starts("ia") && !starts("ie"))) {
        return pattern.replace(" y ", " e ");
    }
    if pattern.contains(" o ") && (starts("o") || starts("ho") || starts("8") || n == "11" || starts("11 ")) {
        return pattern.replace(" o ", " u ");
    }
    pattern.to_string()
}

impl ListFormat {
    pub fn parts(&self, items: &[String]) -> Vec<Part> {
        let pats = self.node.sub("l").sub(&format!("{}-{}", &self.kind[..1], self.style));
        let n = items.len();
        match n {
            0 => return Vec::new(),
            1 => return vec![("element", items[0].clone())],
            _ => {}
        }
        // De derecha a izquierda: cada patron une un elemento con lo ya formado.
        let mut acc: Vec<Part> = vec![("element", items[n - 1].clone())];
        for i in (0..n - 1).rev() {
            let raw = if n == 2 {
                pats.s(3)
            } else if i == n - 2 {
                pats.s(2)
            } else if i == 0 {
                pats.s(0)
            } else {
                pats.s(1)
            };
            let pat = if self.spanish && i == n - 2 { spanish_fix(raw, &items[n - 1]) } else { raw.to_string() };
            let mut out = Vec::new();
            let mut tail = Some(std::mem::take(&mut acc));
            for piece in pieces(&pat) {
                match piece {
                    Piece::Lit(l) => out.push(("literal", l.to_string())),
                    Piece::Arg(0) => out.push(("element", items[i].clone())),
                    Piece::Arg(_) => out.extend(tail.take().unwrap_or_default()),
                }
            }
            acc = out;
        }
        acc
    }
}

fn this_list(rt: &mut Runtime, v: Value) -> Res<Rc<ListFormat>> {
    match rt.intl_state(v) {
        Some(State::List(l)) => Ok(l.clone()),
        _ => Err(rt.type_err("Intl.ListFormat method called on incompatible receiver")),
    }
}

fn list_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor Intl.ListFormat requires 'new'"));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::IntlListFormat)?;
    let requested = rt.canonical_locales(rt.arg(&a, 0))?;
    let o = rt.opts_object(rt.arg(&a, 1))?;
    rt.opt_matcher(o)?;
    let r = rt.resolve_locale(&requested, &mut []);
    let kind = rt.opt_enum_or(o, "type", &["conjunction", "disjunction", "unit"], "conjunction")?;
    let style = rt.opt_enum_or(o, "style", &["long", "short", "narrow"], "long")?;
    let l = ListFormat { locale: r.locale, node: r.node, spanish: r.data.starts_with("es"), kind, style };
    Ok(Value::obj(rt.intl_object(proto, State::List(Rc::new(l)))))
}

/// StringListFromIterable.
pub(crate) fn string_list(rt: &mut Runtime, v: Value) -> Res<Vec<String>> {
    let mut out = Vec::new();
    if v.is_undefined() {
        return Ok(out);
    }
    let (it, next) = rt.get_iterator(v)?;
    while let Some(item) = rt.iter_step(it, next)? {
        if !item.is_string() {
            let e = rt.type_err("Iterable yielded a non-String value");
            return rt.iter_close_err(it, e);
        }
        let s = rt.to_rust_string(item)?;
        rt.charge(s.len() + 24)?;
        out.push(s);
    }
    Ok(out)
}

/// format (0) y formatToParts (1).
fn list_format(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let l = this_list(rt, a.this)?;
    let items = string_list(rt, rt.arg(&a, 0))?;
    let parts = l.parts(&items);
    if which == 0 { Ok(rt.str(&join(&parts))) } else { rt.parts_array(&parts, None) }
}

fn list_resolved(rt: &mut Runtime, a: Args) -> Res<Value> {
    let l = this_list(rt, a.this)?;
    let props = [("locale", rt.str(&l.locale)), ("type", rt.str(l.kind)), ("style", rt.str(l.style))];
    rt.plain(&props)
}

// ---- DisplayNames ----

pub(crate) struct DisplayNames {
    pub locale: String,
    pub node: Node,
    pub style: &'static str,
    pub kind: &'static str,
    pub fallback: &'static str,
    pub language_display: &'static str,
}

const DATE_FIELDS: [&str; 12] = ["era", "year", "quarter", "month", "weekOfYear", "weekday", "day", "dayPeriod", "hour", "minute", "second", "timeZoneName"];

impl DisplayNames {
    fn language(&self, tag: &locale::Tag) -> Option<String> {
        let names = self.node.sub("dn.lang");
        let mut rest: Vec<String> = Vec::new();
        let mut base = None;
        let dialect = self.language_display == "dialect";
        // Un nombre que cubra toda la etiqueta, o el del idioma y lo demas entre parentesis.
        let tries: [(bool, bool); 2] = [(!tag.script.is_empty(), !tag.region.is_empty()), (false, false)];
        for (sc, rg) in tries {
            if (sc && tag.script.is_empty()) || (rg && tag.region.is_empty()) || ((sc || rg) && !dialect) {
                continue;
            }
            let mut k = tag.lang.clone();
            if sc {
                k.push('-');
                k.push_str(&tag.script);
            }
            if rg {
                k.push('-');
                k.push_str(&tag.region);
            }
            if let Some(n) = names.get_str(&k) {
                base = Some(n.to_string());
                if !sc && !tag.script.is_empty() {
                    rest.push(self.node.sub("dn.script").get_str(&tag.script).unwrap_or(&tag.script).to_string());
                }
                if !rg && !tag.region.is_empty() {
                    rest.push(self.node.sub("dn.region").get_str(&tag.region).unwrap_or(&tag.region).to_string());
                }
                break;
            }
        }
        let base = base?;
        rest.extend(tag.variants.iter().cloned());
        if rest.is_empty() {
            return Some(base);
        }
        let pats = self.node.sub("dn.pat");
        let mut joined = rest[0].clone();
        for r in &rest[1..] {
            joined = fill_str(pats.s(1), &[&joined, r]);
        }
        Some(fill_str(pats.s(0), &[&base, &joined]))
    }

    /// Codigo canonico y nombre, si lo hay. Err si el codigo no es valido.
    fn of(&self, code: &str) -> Result<(String, Option<String>), ()> {
        let alpha = |s: &str, n: usize| s.len() == n && s.bytes().all(|c| c.is_ascii_alphabetic());
        match self.kind {
            "language" => {
                let t = locale::Tag::parse(code).ok_or(())?;
                if !t.kw.is_empty() || !t.attrs.is_empty() || t.t.is_some() || !t.other.is_empty() || !t.private.is_empty() {
                    return Err(());
                }
                let mut t = t;
                t.canonicalize();
                let name = self.language(&t);
                Ok((t.to_string(), name))
            }
            "region" => {
                if !(alpha(code, 2) || (code.len() == 3 && code.bytes().all(|c| c.is_ascii_digit()))) {
                    return Err(());
                }
                let c = code.to_ascii_uppercase();
                let t = self.node.sub("dn.region");
                let short = if self.style == "long" { None } else { t.get_str(&format!("{c}-short")) };
                let name = short.or(t.get_str(&c)).map(str::to_string);
                Ok((c, name))
            }
            "script" => {
                if !alpha(code, 4) {
                    return Err(());
                }
                let c = format!("{}{}", code[..1].to_ascii_uppercase(), code[1..].to_ascii_lowercase());
                let name = self.node.sub("dn.script").get_str(&c).map(str::to_string);
                Ok((c, name))
            }
            "currency" => {
                if !alpha(code, 3) {
                    return Err(());
                }
                let c = code.to_ascii_uppercase();
                // Como en los demas navegadores, el nombre no depende del estilo.
                let name = self.node.sub("c.name").get_str(&c).map(str::to_string);
                Ok((c, name))
            }
            "calendar" => {
                if !locale::is_type(code) {
                    return Err(());
                }
                let c = code.to_ascii_lowercase();
                let name = self.node.sub("dn.cal").get_str(&c).map(str::to_string);
                Ok((c, name))
            }
            _ => {
                if !DATE_FIELDS.contains(&code) {
                    return Err(());
                }
                Ok((code.to_string(), self.node.sub("dn.field").get_str(&format!("{code}-{}", self.style)).map(str::to_string)))
            }
        }
    }
}

fn this_dn(rt: &mut Runtime, v: Value) -> Res<Rc<DisplayNames>> {
    match rt.intl_state(v) {
        Some(State::Display(d)) => Ok(d.clone()),
        _ => Err(rt.type_err("Intl.DisplayNames method called on incompatible receiver")),
    }
}

fn dn_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor Intl.DisplayNames requires 'new'"));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::IntlDisplayNames)?;
    let requested = rt.canonical_locales(rt.arg(&a, 0))?;
    let Some(o) = rt.arg(&a, 1).as_obj() else { return Err(rt.type_err("Options must be an object")) };
    let o = Some(o);
    rt.opt_matcher(o)?;
    let r = rt.resolve_locale(&requested, &mut []);
    let style = rt.opt_enum_or(o, "style", &["narrow", "short", "long"], "long")?;
    let Some(kind) = rt.opt_enum(o, "type", &["language", "region", "script", "currency", "calendar", "dateTimeField"])? else {
        return Err(rt.type_err("Required option \"type\" must be provided"));
    };
    let fallback = rt.opt_enum_or(o, "fallback", &["code", "none"], "code")?;
    let language_display = rt.opt_enum_or(o, "languageDisplay", &["dialect", "standard"], "dialect")?;
    let d = DisplayNames { locale: r.locale, node: r.node, style, kind, fallback, language_display };
    Ok(Value::obj(rt.intl_object(proto, State::Display(Rc::new(d)))))
}

fn dn_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let d = this_dn(rt, a.this)?;
    let code = rt.to_rust_string(rt.arg(&a, 0))?;
    match d.of(&code) {
        Err(()) => Err(rt.range_err(&format!("Invalid argument to Intl.DisplayNames.prototype.of: {}", code.chars().take(32).collect::<String>()))),
        Ok((_, Some(name))) => Ok(rt.str(&name)),
        Ok((c, None)) => Ok(if d.fallback == "code" { rt.str(&c) } else { Value::UNDEFINED }),
    }
}

fn dn_resolved(rt: &mut Runtime, a: Args) -> Res<Value> {
    let d = this_dn(rt, a.this)?;
    let mut props = vec![("locale", rt.str(&d.locale)), ("style", rt.str(d.style)), ("type", rt.str(d.kind)), ("fallback", rt.str(d.fallback))];
    if d.kind == "language" {
        props.push(("languageDisplay", rt.str(d.language_display)));
    }
    rt.plain(&props)
}

pub(super) fn init(rt: &mut Runtime, intl: ObjId) {
    let p = rt.proto(P::IntlRelativeTimeFormat);
    rt.intl_ctor(intl, "RelativeTimeFormat", 0, rel_ctor, p);
    rt.method_magic(p, "format", 2, rel_format, 0);
    rt.method_magic(p, "formatToParts", 2, rel_format, 1);
    rt.method(p, "resolvedOptions", 0, rel_resolved);
    rt.tag(p, "Intl.RelativeTimeFormat");

    let p = rt.proto(P::IntlListFormat);
    rt.intl_ctor(intl, "ListFormat", 0, list_ctor, p);
    rt.method_magic(p, "format", 1, list_format, 0);
    rt.method_magic(p, "formatToParts", 1, list_format, 1);
    rt.method(p, "resolvedOptions", 0, list_resolved);
    rt.tag(p, "Intl.ListFormat");

    let p = rt.proto(P::IntlDisplayNames);
    rt.intl_ctor(intl, "DisplayNames", 2, dn_ctor, p);
    rt.method(p, "of", 1, dn_of);
    rt.method(p, "resolvedOptions", 0, dn_resolved);
    rt.tag(p, "Intl.DisplayNames");
}
