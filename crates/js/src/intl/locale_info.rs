//! Lo que `Intl.Locale` cuenta de su region e idioma: `getCalendars`, `getCollations`,
//! `getHourCycles`, `getNumberingSystems`, `getTimeZones`, `getTextInfo` y `getWeekInfo`.
//!
//! Son datos de CLDR sobre lo que es habitual en cada sitio; no dicen lo que `Intl.Collator` o
//! `Intl.NumberFormat` saben hacer (su `resolvedOptions()` lo dice). Zonas, calendarios y el
//! sentido de las escrituras van en `data/locale_info.txt` (`tools/gen_locale_info.py`).

use super::data;
use super::locale::Tag;
use super::*;

const DATA: &str = include_str!("../../data/locale_info.txt");

/// Regiones donde el arabe usa sus propias cifras.
const ARABIC_DIGITS: &str = "BH DJ EG ER IL IQ JO KM KW LB MR OM PS QA SA SD SO SS SY TD YE";

const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

fn region_list(kind: &str, region: &str) -> Option<&'static str> {
    DATA.lines().find_map(|l| l.strip_prefix(kind)?.strip_prefix(' ')?.strip_prefix(region)?.strip_prefix(' '))
}

fn script_list(kind: &str) -> &'static str {
    DATA.lines().find_map(|l| l.strip_prefix(kind)?.strip_prefix(' ')).unwrap_or("")
}

fn is_region_code(r: &str) -> bool {
    (r.len() == 2 && r.bytes().all(|b| b.is_ascii_alphabetic())) || (r.len() == 3 && r.bytes().all(|b| b.is_ascii_digit()))
}

/// La region cuyos usos se siguen: la de `rg`, la de la etiqueta, la de la subdivision `sd`, la
/// mas probable o el mundo.
fn region_of(t: &Tag) -> String {
    if let Some(r) = t.keyword("rg").and_then(|v| v.strip_suffix("zzzz"))
        && is_region_code(r)
    {
        return r.to_ascii_uppercase();
    }
    if !t.region.is_empty() {
        return t.region.clone();
    }
    if let Some(r) = t.keyword("sd").and_then(|v| v.get(..2))
        && is_region_code(r)
    {
        return r.to_ascii_uppercase();
    }
    let mut max = t.clone();
    max.maximize();
    if max.region.is_empty() { "001".to_string() } else { max.region }
}

fn collations(lang: &str) -> &'static str {
    match lang {
        "ar" => "compat emoji eor",
        "de" => "emoji eor phonebk",
        "es" => "emoji eor trad",
        "ja" => "emoji eor unihan",
        "ko" => "emoji eor searchjl unihan",
        "zh" => "emoji eor pinyin stroke zhuyin",
        _ => "emoji eor",
    }
}

/// El sistema de cifras habitual.
fn numbering(t: &Tag) -> &'static str {
    let region = region_of(t);
    match (t.lang.as_str(), region.as_str()) {
        ("bn", _) => "beng",
        ("fa", _) => "arabext",
        ("mr", _) => "deva",
        // El arabe sin region escrita usa las cifras latinas.
        ("ar", r) if !t.region.is_empty() && ARABIC_DIGITS.split(' ').any(|a| a == r) => "arab",
        ("ur", "IN") | ("pa", "PK") | ("uz", "AF") => "arabext",
        _ => "latn",
    }
}

/// El dia de la semana como numero: 1 es lunes y 7 domingo.
fn day_number(name: &str) -> Option<i32> {
    DAYS.iter().position(|d| *d == name).map(|i| i as i32 + 1)
}

/// `firstDayOfWeek` tal como se admite en las opciones: tambien `0` a `7`.
pub(super) fn weekday_name(value: &str) -> &str {
    match value {
        "0" | "7" => "sun",
        "1" => "mon",
        "2" => "tue",
        "3" => "wed",
        "4" => "thu",
        "5" => "fri",
        "6" => "sat",
        other => other,
    }
}

/// Primer dia y dias de fin de semana.
fn week(t: &Tag) -> (i32, Vec<i32>) {
    let region = region_of(t);
    let day = |table: &str| {
        let d = data::table(table);
        d.get_str(&region).or(d.get_str("001")).and_then(day_number).unwrap_or(1)
    };
    let first = t.keyword("fw").and_then(day_number).unwrap_or_else(|| day("week.first"));
    let (start, end) = (day("week.start"), day("week.end"));
    let mut weekend: Vec<i32> = (0..7).map(|i| (start - 1 + i) % 7 + 1).take((end - start).rem_euclid(7) as usize + 1).collect();
    weekend.sort_unstable();
    (first, weekend)
}

/// Array con las palabras de `items`; una cadena vacia es un elemento (la clave sin valor).
fn list(rt: &mut Runtime, items: &str) -> Value {
    let v: Vec<Value> = items.split(' ').map(|s| rt.str(s)).collect();
    Value::obj(rt.new_array(v))
}

fn object(rt: &mut Runtime, props: &[(&str, Value)]) -> Res<Value> {
    let o = rt.new_object();
    for (name, value) in props {
        let key = rt.key(name);
        rt.create_data(o, key, *value)?;
    }
    Ok(Value::obj(o))
}

/// Los metodos `get*`, en el orden de [`NAMES`].
pub(super) const NAMES: [&str; 7] = ["getCalendars", "getCollations", "getHourCycles", "getNumberingSystems", "getTextInfo", "getTimeZones", "getWeekInfo"];

pub(super) fn info(rt: &mut Runtime, which: i32, t: &Tag) -> Res<Value> {
    Ok(match which {
        0 => match t.keyword("ca") {
            Some(c) => list(rt, c),
            None => list(rt, region_list("ca", &region_of(t)).unwrap_or("gregory")),
        },
        1 => list(rt, t.keyword("co").unwrap_or_else(|| collations(&t.lang))),
        2 => match t.keyword("hc") {
            Some(c) => list(rt, c),
            None => list(rt, datetime::default_hour_cycle(&t.lang, &region_of(t))),
        },
        3 => list(rt, t.keyword("nu").unwrap_or_else(|| numbering(t))),
        4 => {
            let mut max = t.clone();
            if max.script.is_empty() {
                max.maximize();
            }
            // Sin escritura, o con una de sentido desconocido, no hay direccion.
            let direction = match ["ltr", "rtl"].into_iter().find(|d| script_list(d).split(' ').any(|s| s == max.script)) {
                Some(d) => rt.str(d),
                None => Value::UNDEFINED,
            };
            object(rt, &[("direction", direction)])?
        }
        5 if t.region.is_empty() => Value::UNDEFINED,
        5 => match region_list("tz", &t.region) {
            Some(zones) => list(rt, zones),
            None => Value::obj(rt.new_array(Vec::new())),
        },
        _ => {
            let (first, weekend) = week(t);
            let days = weekend.into_iter().map(Value::int).collect();
            let weekend = Value::obj(rt.new_array(days));
            object(rt, &[("firstDay", Value::int(first)), ("weekend", weekend)])?
        }
    })
}
