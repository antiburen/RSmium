//! `Intl.Collator`: algoritmo de colacion de Unicode con los pesos de la raiz de CLDR para
//! latin, griego, cirilico, puntuacion y simbolos comunes. El resto de escrituras se ordena
//! por punto de codigo, detras de las anteriores. Sin contracciones ni mas adaptacion por
//! idioma que la `ñ` como letra propia.

use super::data;
use super::*;
use std::cmp::Ordering;

pub(crate) struct Collator {
    pub locale: String,
    pub usage: &'static str,
    pub sensitivity: &'static str,
    pub ignore_punctuation: bool,
    pub numeric: bool,
    pub case_first: &'static str,
    /// La `ñ` va detras de la `n` como letra distinta.
    pub enye: bool,
}

/// Elemento de colacion: primario, secundario, terciario y si es variable.
type Ce = (u32, u8, u8, bool);

struct Table {
    cps: &'static [u8],
    index: &'static [u8],
    pool: &'static [u8],
    n: usize,
}

fn table() -> Table {
    let b = data::table("col").bytes();
    let n = data::word(b, 0) as usize;
    let a = 4 + n * 2;
    let c = a + n * 4;
    if b.len() < c {
        return Table { cps: &[], index: &[], pool: &[], n: 0 };
    }
    Table { cps: &b[4..a], index: &b[a..c], pool: &b[c..], n }
}

impl Table {
    fn push(&self, cp: u32, out: &mut Vec<Ce>) {
        if cp <= 0xFFFF {
            let (mut lo, mut hi) = (0, self.n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let v = u16::from_le_bytes([self.cps[mid * 2], self.cps[mid * 2 + 1]]) as u32;
                match v.cmp(&cp) {
                    Ordering::Equal => {
                        let e = data::word(self.index, mid);
                        for i in 0..(e & 7) as usize {
                            let ce = data::word(self.pool, (e >> 3) as usize + i);
                            out.push((ce >> 16, (ce >> 8) as u8, (ce >> 1) as u8 & 0x1F, ce & 1 != 0));
                        }
                        return;
                    }
                    Ordering::Less => lo = mid + 1,
                    Ordering::Greater => hi = mid,
                }
            }
        }
        // Sin peso propio: por punto de codigo, detras de todo lo conocido.
        out.push((0x2_0000 + cp, 1, 2, false));
    }
}

fn code_points(s: &Str) -> Vec<u32> {
    let v = s.view();
    let mut out = Vec::with_capacity(v.len());
    let mut i = 0;
    while let Some((c, n)) = v.code_point(i) {
        out.push(c);
        i += n;
    }
    out
}

impl Collator {
    fn elements(&self, t: &Table, s: &Str) -> Vec<Ce> {
        let mut cps = code_points(s);
        if cps.iter().any(|&c| c >= 0xC0) {
            cps = crate::unicode::normalize(cps.into_iter(), false, false);
        }
        let mut out = Vec::with_capacity(cps.len() + 4);
        let mut i = 0;
        while i < cps.len() {
            let c = cps[i];
            if self.numeric && c.is_ascii_digit_cp() {
                let mut j = i;
                while j < cps.len() && cps[j].is_ascii_digit_cp() {
                    j += 1;
                }
                let mut k = i;
                while k + 1 < j && cps[k] == 0x30 {
                    k += 1;
                }
                // Numero: peso del cero, cuantas cifras y las cifras.
                let mut zero = Vec::new();
                t.push(0x30, &mut zero);
                let lead = zero.first().map_or(1, |z| z.0);
                out.push((lead, 1, 2, false));
                out.push(((j - k) as u32, 0, 0, false));
                for &d in &cps[k..j] {
                    out.push((1 + d - 0x30, 0, 0, false));
                }
                i = j;
                continue;
            }
            if self.enye && matches!(c, 0x6E | 0x4E) && cps.get(i + 1) == Some(&0x303) {
                let mut base = Vec::new();
                t.push(c, &mut base);
                if let Some(&(p, s, ter, _)) = base.first() {
                    out.push((p + 1, s, ter, false));
                }
                i += 2;
                continue;
            }
            t.push(c, &mut out);
            i += 1;
        }
        if self.ignore_punctuation {
            // Variables desplazados: desaparecen junto con los ignorables que los siguen.
            let mut after = false;
            out.retain(|ce| {
                if ce.3 {
                    after = true;
                    false
                } else if ce.0 == 0 && after {
                    false
                } else {
                    after = false;
                    true
                }
            });
        }
        out
    }

    pub fn compare(&self, a: &Str, b: &Str) -> Ordering {
        let t = table();
        let (x, y) = (self.elements(&t, a), self.elements(&t, b));
        let level = |f: &dyn Fn(&Ce) -> u32| x.iter().map(f).filter(|v| *v != 0).cmp(y.iter().map(f).filter(|v| *v != 0));
        let o = level(&|c| c.0);
        if o != Ordering::Equal || self.sensitivity == "base" {
            return o;
        }
        let upper_first = self.case_first == "upper";
        let case = move |c: &Ce| match (c.2, upper_first) {
            _ if c.0 == 0 => 0,
            (0, _) => 0,
            (8..=12, true) => 1,
            (_, true) => 2,
            (8..=12, false) => 2,
            _ => 1,
        };
        if self.sensitivity == "case" {
            return level(&case);
        }
        let o = level(&|c| c.1 as u32);
        if o != Ordering::Equal || self.sensitivity == "accent" {
            return o;
        }
        let o = level(&case);
        if o != Ordering::Equal {
            return o;
        }
        level(&|c| c.2 as u32)
    }
}

trait DigitCp {
    fn is_ascii_digit_cp(&self) -> bool;
}
impl DigitCp for u32 {
    fn is_ascii_digit_cp(&self) -> bool {
        (0x30..=0x39).contains(self)
    }
}

/// Crea el estado a partir de `locales` y `options`.
pub(crate) fn create(rt: &mut Runtime, locales: Value, options: Value) -> Res<Collator> {
    let requested = rt.canonical_locales(locales)?;
    let opts = rt.coerce_opts(options)?;
    let usage = rt.opt_enum_or(opts, "usage", &["sort", "search"], "sort")?;
    rt.opt_matcher(opts)?;
    if let Some(c) = rt.opt_string(opts, "collation")?
        && !locale::is_type(&c)
    {
        return Err(rt.range_err("Invalid collation"));
    }
    let numeric = rt.opt_bool(opts, "numeric")?.map(|b| if b { "true" } else { "false" }.to_string());
    let case_first = rt.opt_enum(opts, "caseFirst", &["upper", "lower", "false"])?.map(str::to_string);
    let mut keys =
        [KeyReq::new("co", &["default"], None), KeyReq::new("kn", &["false", "true"], numeric), KeyReq::new("kf", &["false", "lower", "upper"], case_first)];
    let r = rt.resolve_locale(&requested, &mut keys);
    let sensitivity = rt.opt_enum_or(opts, "sensitivity", &["base", "accent", "case", "variant"], "variant")?;
    let ignore_punctuation = rt.opt_bool(opts, "ignorePunctuation")?.unwrap_or(false);
    Ok(Collator {
        locale: r.locale,
        usage,
        sensitivity,
        ignore_punctuation,
        numeric: keys[1].value == "true",
        case_first: keys[2].value,
        enye: r.node.get_str("col.t") == Some("n"),
    })
}

fn this_collator(rt: &mut Runtime, v: Value) -> Res<Rc<Collator>> {
    match rt.intl_state(v) {
        Some(State::Collator(c)) => Ok(c.clone()),
        _ => Err(rt.type_err("Intl.Collator method called on incompatible receiver")),
    }
}

fn ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    let proto = rt.proto_from_ctor(a.new_target, P::IntlCollator)?;
    let c = create(rt, rt.arg(&a, 0), rt.arg(&a, 1))?;
    Ok(Value::obj(rt.intl_object(proto, State::Collator(Rc::new(c)))))
}

fn compare_bound(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (_, this) = rt.fn_data(&a);
    let c = this_collator(rt, this)?;
    let x = rt.to_str(rt.arg(&a, 0))?;
    let y = rt.to_str(rt.arg(&a, 1))?;
    rt.work((x.len() + y.len()) * 4)?;
    Ok(Value::int(c.compare(&x, &y) as i32))
}

fn compare_getter(rt: &mut Runtime, a: Args) -> Res<Value> {
    this_collator(rt, a.this)?;
    rt.bound_fn(a.this, 2, compare_bound)
}

fn resolved_options(rt: &mut Runtime, a: Args) -> Res<Value> {
    let c = this_collator(rt, a.this)?;
    let props = [
        ("locale", rt.str(&c.locale)),
        ("usage", rt.str(c.usage)),
        ("sensitivity", rt.str(c.sensitivity)),
        ("ignorePunctuation", Value::boolean(c.ignore_punctuation)),
        ("collation", rt.str("default")),
        ("numeric", Value::boolean(c.numeric)),
        ("caseFirst", rt.str(c.case_first)),
    ];
    rt.plain(&props)
}

/// `String.prototype.localeCompare`.
pub(crate) fn locale_compare(rt: &mut Runtime, s: &Str, that: &Str, locales: Value, options: Value) -> Res<Ordering> {
    let c = if locales.is_undefined() && options.is_undefined() {
        let (locale, tag) = rt.default_locale();
        Collator {
            locale,
            usage: "sort",
            sensitivity: "variant",
            ignore_punctuation: false,
            numeric: false,
            case_first: "false",
            enye: data::locale(tag).get_str("col.t") == Some("n"),
        }
    } else {
        create(rt, locales, options)?
    };
    rt.work((s.len() + that.len()) * 4)?;
    Ok(c.compare(s, that))
}

pub(super) fn init(rt: &mut Runtime, intl: ObjId) {
    let p = rt.proto(P::IntlCollator);
    rt.intl_ctor(intl, "Collator", 0, ctor, p);
    rt.getter(p, "compare", compare_getter);
    rt.method(p, "resolvedOptions", 0, resolved_options);
    rt.tag(p, "Intl.Collator");
}
