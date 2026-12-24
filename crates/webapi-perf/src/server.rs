//! `PerformanceServerTiming`: las metricas de `Server-Timing` que el navegador deja ver de una
//! respuesta (las mismas condiciones que sus tiempos).

use crate::bind::*;
use crate::cx::{Cx, Res};
use crate::obj::ObjData;
use rsm_js::{HostResult, Runtime, Value};
use std::rc::Rc;

/// Metricas que se cuentan de una respuesta, como mucho.
const MAX_METRICS: usize = 128;

#[derive(Debug, PartialEq)]
struct Metric {
    name: String,
    duration: f64,
    description: String,
}

fn is_token(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

/// Trozos de `text` separados por `separator`, sin cortar dentro de una cadena entre comillas.
fn split(text: &str, separator: char) -> Vec<&str> {
    let (mut out, mut start, mut quoted, mut escaped) = (Vec::new(), 0, false, false);
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == separator && !quoted {
            out.push(&text[start..i]);
            start = i + 1;
        }
    }
    out.push(&text[start..]);
    out
}

/// El valor de un parametro: la cadena entre comillas, sin sus escapes, o el testigo.
fn value(text: &str) -> String {
    let text = text.trim();
    let Some(rest) = text.strip_prefix('"') else {
        return text.chars().take_while(|&c| is_token(c)).collect();
    };
    let (mut out, mut escaped) = (String::new(), false);
    for c in rest.chars() {
        if !escaped && c == '\\' {
            escaped = true;
        } else if !escaped && c == '"' {
            break;
        } else {
            out.push(c);
            escaped = false;
        }
    }
    out
}

/// Las metricas de la cabecera: nombre y, si vienen, `dur` y `desc` (la primera vez de cada uno).
/// Lo que no empieza por un nombre valido se descarta.
fn parse(header: &str) -> Vec<Metric> {
    let mut out = Vec::new();
    for metric in split(header, ',') {
        let mut parts = split(metric, ';').into_iter();
        let name = parts.next().unwrap_or("").trim();
        if name.is_empty() || !name.chars().all(is_token) {
            continue;
        }
        let (mut duration, mut description) = (None, None);
        for part in parts {
            let (key, v) = part.split_once('=').map_or((part, ""), |(k, v)| (k, v));
            let key = key.trim().to_ascii_lowercase();
            if key == "dur" && duration.is_none() {
                duration = Some(value(v).parse::<f64>().ok().filter(|d| d.is_finite()).unwrap_or(0.0));
            } else if key == "desc" && description.is_none() {
                description = Some(value(v));
            }
        }
        out.push(Metric { name: name.to_string(), duration: duration.unwrap_or(0.0), description: description.unwrap_or_default() });
        if out.len() == MAX_METRICS {
            break;
        }
    }
    out
}

/// El array congelado `serverTiming` de una entrada con la cabecera `header`.
pub(crate) fn list(cx: &Cx, rt: &mut Runtime, header: &str) -> HostResult {
    let out = array(rt, &[])?;
    let keep = rt.root(out);
    for (i, m) in parse(header).into_iter().enumerate() {
        let c = cx.c().get("PerformanceServerTiming");
        let o = cx.new_obj(rt, c, ObjData::Plain)?;
        rt.define_property(out, &i.to_string(), o, true).map_err(|e| cx.jerr(e))?;
        crate::entry::text(cx, rt, o, "name", &m.name)?;
        crate::entry::number(cx, rt, o, "duration", m.duration)?;
        crate::entry::text(cx, rt, o, "description", &m.description)?;
    }
    let freeze = cx.misc(rt, "freeze");
    call(cx, rt, freeze, Value::UNDEFINED, &[out])?;
    drop(keep);
    Ok(out)
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let mut c = Cls::new(cx, "PerformanceServerTiming");
    for key in ["name", "duration", "description"] {
        c = c.getter(key, move |cx, rt, call| cx.slot_get(rt, call.this, key));
    }
    c.method("toJSON", 0, |cx, rt, c| crate::entry::json(cx, rt, c.this, &["name", "duration", "description"])).obj(rt, reg);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_and_their_parameters() {
        let got = parse(r#"db;dur=53.5;desc="Consulta, con \"comillas\"; y mas", cache;desc=HIT;dur=x;dur=9, app ; DUR="2" ,, mal nombre;dur=1, ;dur=3, solo"#);
        let want = [("db", 53.5, "Consulta, con \"comillas\"; y mas"), ("cache", 0.0, "HIT"), ("app", 2.0, ""), ("solo", 0.0, "")];
        assert_eq!(got.len(), want.len(), "{got:?}");
        for (m, (name, duration, description)) in got.iter().zip(want) {
            assert_eq!((m.name.as_str(), m.duration, m.description.as_str()), (name, duration, description));
        }
        assert_eq!(parse(&"a,".repeat(1000)).len(), MAX_METRICS);
        assert!(parse("").is_empty());
    }
}
