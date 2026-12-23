//! Lo comun a todas las entradas: como se crean, donde se guardan y el estado del documento.

use crate::bind::*;
use crate::cx::{Cx, Res};
use crate::obj::ObjData;
use rsm_js::{HostResult, Runtime, Value};

/// Lo que se guarda como mucho de cada tipo que solo ven los observadores (los tamanos del
/// registro de tipos de Performance Timeline). Lo que no cabe se cuenta como perdido.
fn capacity(ty: &str) -> u32 {
    if ty == "longtask" { 200 } else { 150 }
}

/// Numero guardado en el estado del documento (0 si no hay).
pub(crate) fn state(cx: &Cx, rt: &mut Runtime, key: &str) -> Res<f64> {
    let g = rt.global_object();
    let s = cx.slot_obj(rt, g, "perfState")?;
    Ok(cx.slot_get(rt, s, key)?.as_number().unwrap_or(0.0))
}

pub(crate) fn set_state(cx: &Cx, rt: &mut Runtime, key: &str, v: f64) -> Res<()> {
    let g = rt.global_object();
    let s = cx.slot_obj(rt, g, "perfState")?;
    cx.slot_set(rt, s, key, Value::number(v))
}

/// Un identificador que empieza en un valor cualquiera y sube de 7 en 7, como los de Chrome
/// (`navigationId`, `interactionId`). No son secretos: salen del origen de tiempos, que la pagina
/// ya ve, sin gastar numeros del generador de `crypto`.
pub(crate) fn next_id(cx: &Cx, rt: &mut Runtime, key: &str) -> Res<f64> {
    let mut id = state(cx, rt, key)?;
    if id == 0.0 {
        // Mezcla de splitmix64.
        let mut x = cx.page.borrow().time_origin.to_bits().wrapping_add(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(key.len() as u64));
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        id = 100.0 + ((x ^ (x >> 31)) % 9900) as f64;
    } else {
        id += 7.0;
    }
    set_state(cx, rt, key, id)?;
    Ok(id)
}

fn navigation_id(cx: &Cx, rt: &mut Runtime) -> Res<f64> {
    match state(cx, rt, "navigationId")? {
        0.0 => next_id(cx, rt, "navigationId"),
        id => Ok(id),
    }
}

/// Entrada de la clase `class` con los atributos de `PerformanceEntry`.
pub(crate) fn new_entry(cx: &Cx, rt: &mut Runtime, class: &str, name: &str, ty: &str, start: f64, duration: f64) -> HostResult {
    let c = cx.c().get(class);
    let v = cx.new_obj(rt, c, ObjData::Plain)?;
    let n = rt.string(name)?;
    cx.slot_set(rt, v, "name", n)?;
    let t = rt.string(ty)?;
    cx.slot_set(rt, v, "entryType", t)?;
    cx.slot_set(rt, v, "startTime", Value::number(start))?;
    cx.slot_set(rt, v, "duration", Value::number(duration))?;
    let id = navigation_id(cx, rt)?;
    cx.slot_set(rt, v, "navigationId", Value::number(id))?;
    Ok(v)
}

pub(crate) fn text(cx: &Cx, rt: &mut Runtime, o: Value, key: &str, v: &str) -> Res<()> {
    let v = rt.string(v)?;
    cx.slot_set(rt, o, key, v)
}

pub(crate) fn number(cx: &Cx, rt: &mut Runtime, o: Value, key: &str, v: f64) -> Res<()> {
    cx.slot_set(rt, o, key, Value::number(v))
}

fn global_array(cx: &Cx, rt: &mut Runtime, key: &str) -> Res<Value> {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, key)?;
    if v.is_object() {
        return Ok(v);
    }
    let a = array(rt, &[])?;
    cx.slot_set(rt, g, key, a)?;
    Ok(a)
}

/// Las entradas guardadas de un tipo que solo ven los observadores.
pub(crate) fn buffered(cx: &Cx, rt: &mut Runtime, ty: &str) -> Res<Vec<Value>> {
    let buf = global_array(cx, rt, &format!("perfBuffer:{ty}"))?;
    list_from(cx, rt, buf, capacity(ty) as usize)
}

/// Cuantas entradas de `ty` no cupieron.
pub(crate) fn dropped(cx: &Cx, rt: &mut Runtime, ty: &str) -> Res<f64> {
    state(cx, rt, &format!("dropped:{ty}"))
}

/// Guarda (si cabe y `keep`) una entrada de un tipo que solo ven los observadores, y se la da.
pub(crate) fn record(cx: &Cx, rt: &mut Runtime, ty: &str, entry: Value, keep: bool) -> Res<()> {
    if keep {
        let buf = global_array(cx, rt, &format!("perfBuffer:{ty}"))?;
        let n = get(cx, rt, buf, "length")?.as_number().unwrap_or(0.0) as u32;
        if n < capacity(ty) {
            rt.define_property(buf, &n.to_string(), entry, true).map_err(|e| cx.jerr(e))?;
        } else {
            let lost = dropped(cx, rt, ty)?;
            set_state(cx, rt, &format!("dropped:{ty}"), lost + 1.0)?;
        }
    }
    crate::observer::perf_notify(cx, rt, entry)
}

/// `toJSON` de una entrada: sus atributos `keys`, en ese orden.
pub(crate) fn json(cx: &Cx, rt: &mut Runtime, this: Value, keys: &[&str]) -> HostResult {
    let o = rt.object();
    for k in keys {
        let v = get(cx, rt, this, k)?;
        define(cx, rt, o, k, v)?;
    }
    Ok(o)
}

/// Los de toda `PerformanceEntry`.
pub(crate) const BASE_KEYS: [&str; 5] = ["name", "entryType", "startTime", "duration", "navigationId"];
