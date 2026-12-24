//! `performance`: marcas, medidas, la linea de tiempo y `performance.timing`.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::entry::{BASE_KEYS, new_entry};
use crate::exc::dom_err;
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::window_api::{coarse, coarse_now};
use std::rc::Rc;

// ---- performance ----

fn perf_entry(cx: &Cx, rt: &mut Runtime, class: &str, name: &str, ty: &str, start: f64, dur: f64, detail: Value) -> HostResult {
    let v = new_entry(cx, rt, class, name, ty, start, dur)?;
    cx.slot_set(rt, v, "detail", detail)?;
    Ok(v)
}
pub(crate) fn perf_entries(cx: &Cx, rt: &mut Runtime) -> Res<Value> {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "perfEntries")?;
    if v.is_object() {
        return Ok(v);
    }
    // Un worker no navega ni tiene visibilidad: empieza sin entradas.
    if rsm_webapi_core::worker::is_worker(cx) {
        let a = array(rt, &[])?;
        cx.slot_set(rt, g, "perfEntries", a)?;
        return Ok(a);
    }
    // La entrada de navegacion va siempre la primera, y despues la visibilidad con la que empezo
    // el documento (si cambio antes de que se mirara, [`visibility_changed`] ya la creo).
    let nav = crate::navigation::nav_entry(cx, rt)?;
    let hidden = cx.page.borrow().hidden;
    let shown = crate::kinds::visibility_entry(cx, rt, hidden, 0.0)?;
    let a = array(rt, &[nav, shown])?;
    cx.slot_set(rt, g, "perfEntries", a)?;
    Ok(a)
}

/// `document.visibilityState` acaba de cambiar (antes de avisar a los scripts).
pub fn visibility_changed(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let hidden = cx.page.borrow().hidden;
    let g = rt.global_object();
    if !cx.slot_get(rt, g, "perfEntries")?.is_object() {
        // Aun sin linea de tiempo: la inicial es la de antes del cambio.
        cx.page.borrow_mut().hidden = !hidden;
        let made = perf_entries(cx, rt);
        cx.page.borrow_mut().hidden = hidden;
        made?;
    }
    let e = crate::kinds::visibility_entry(cx, rt, hidden, coarse_now(cx))?;
    push_entry(cx, rt, e)
}

/// Anade una entrada a la linea de tiempo y la da a los observadores.
pub(crate) fn push_entry(cx: &Cx, rt: &mut Runtime, e: Value) -> Res<()> {
    let list = perf_entries(cx, rt)?;
    let n = get(cx, rt, list, "length")?.as_number().unwrap_or(0.0) as u32;
    if n >= 1 << 16 {
        return Ok(());
    }
    rt.define_property(list, &n.to_string(), e, true).map_err(|e| cx.jerr(e))?;
    crate::observer::perf_notify(cx, rt, e)
}
/// Atributos de `PerformanceTiming`.
const TIMING: &[&str] = &[
    "navigationStart",
    "unloadEventStart",
    "unloadEventEnd",
    "redirectStart",
    "redirectEnd",
    "fetchStart",
    "domainLookupStart",
    "domainLookupEnd",
    "connectStart",
    "connectEnd",
    "secureConnectionStart",
    "requestStart",
    "responseStart",
    "responseEnd",
    "domLoading",
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
    "domComplete",
    "loadEventStart",
    "loadEventEnd",
];

/// Un instante de `PerformanceTiming`, en ms desde el origen; 0 si no se conoce o no ha
/// llegado. Los de la red son los de la peticion del documento.
fn timing_value(cx: &Cx, name: &str) -> Option<f64> {
    if !TIMING.contains(&name) {
        return None;
    }
    Some(match name {
        "domInteractive" | "domContentLoadedEventStart" | "domContentLoadedEventEnd" => cx.ex.interactive.get(),
        "domComplete" | "loadEventStart" | "loadEventEnd" => cx.ex.complete.get(),
        "responseEnd" => cx.page.borrow().navigation.body.response_end,
        _ => {
            let n = &cx.page.borrow().navigation.response;
            let at = crate::resource::MARK_NAMES.iter().position(|m| *m == name);
            at.and_then(|i| n.marks.get(i).copied()).filter(|_| n.timing_allow_passed).unwrap_or(0.0)
        }
    })
}

/// Instantes de la peticion que, sin dato de la red, coinciden con el principio de la navegacion.
fn at_start(name: &str) -> bool {
    matches!(
        name,
        "navigationStart"
            | "fetchStart"
            | "domainLookupStart"
            | "domainLookupEnd"
            | "connectStart"
            | "connectEnd"
            | "requestStart"
            | "responseStart"
            | "responseEnd"
            | "domLoading"
    )
}

/// Un atributo de `performance.timing`: en ms desde la epoca, 0 si no se conoce.
fn legacy_value(cx: &Cx, name: &str) -> f64 {
    let origin = coarse(cx.page.borrow().time_origin).floor();
    let v = timing_value(cx, name).unwrap_or(0.0);
    // Sin dato, los de la peticion coinciden con el principio y los demas son 0.
    if v > 0.0 {
        origin + v.floor()
    } else if at_start(name) {
        origin
    } else {
        0.0
    }
}

/// `performance.timing` o `performance.navigation`, en desuso pero aun muy consultados: siempre
/// el mismo objeto.
fn legacy_object(cx: &Cx, rt: &mut Runtime, class: &str, key: &str) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, key)?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get(class);
    let o = cx.new_obj(rt, c, ObjData::Plain)?;
    cx.slot_set(rt, g, key, o)?;
    Ok(o)
}

/// La marca que piden `performance.mark(nombre, opciones)` y `new PerformanceMark(...)`.
fn make_mark(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let name = arg_str(cx, rt, call, 0)?;
    // Los nombres de `performance.timing` ya son marcas de la navegacion (en un worker no las hay).
    if !rsm_webapi_core::worker::is_worker(cx) && TIMING.contains(&name.as_str()) {
        let message = format!("'{name}' is part of the PerformanceTiming interface, and cannot be used as a mark name.");
        return Err(dom_err(cx, rt, "SyntaxError", &message));
    }
    let options = call.arg(1);
    if !options.is_undefined() && !options.is_null() && !options.is_object() {
        return Err(cx.type_error(rt, "The provided value is not of type 'PerformanceMarkOptions'."));
    }
    let start = dict_num(cx, rt, options, "startTime")?.unwrap_or_else(|| coarse_now(cx));
    if start < 0.0 {
        return Err(cx.type_error(rt, "'startTime' cannot be negative."));
    }
    let detail = dict_get(cx, rt, call.arg(1), "detail")?;
    let detail = if detail.is_undefined() { Value::NULL } else { crate::eventloop::structured_clone(cx, rt, detail, Value::UNDEFINED)? };
    perf_entry(cx, rt, "PerformanceMark", &name, "mark", start, 0.0, detail)
}

fn find_mark(cx: &Cx, rt: &mut Runtime, name: &str) -> Res<Option<f64>> {
    let list = perf_entries(cx, rt)?;
    let n = get(cx, rt, list, "length")?.as_number().unwrap_or(0.0) as u32;
    for i in (0..n).rev() {
        let e = rt.get_index(list, i).map_err(|e| cx.jerr(e))?;
        let en = cx.slot_get(rt, e, "name")?;
        let et = cx.slot_get(rt, e, "entryType")?;
        if to_str(cx, rt, en)? == name && to_str(cx, rt, et)? == "mark" {
            return Ok(cx.slot_get(rt, e, "startTime")?.as_number());
        }
    }
    Ok(None)
}
/// Todas las entradas (las de la linea de tiempo y las del bufer de recursos), por su `startTime`.
pub(crate) fn all_entries(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let list = perf_entries(cx, rt)?;
    let mut all = own_list(cx, rt, list)?;
    all.extend(crate::resource::entries(cx, rt)?);
    let mut keyed = Vec::with_capacity(all.len());
    for e in all {
        let t = cx.slot_get(rt, e, "startTime")?.as_number().unwrap_or(0.0);
        keyed.push((t, e));
    }
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
    let sorted: Vec<Value> = keyed.into_iter().map(|k| k.1).collect();
    array(rt, &sorted)
}
fn filter_entries(cx: &Cx, rt: &mut Runtime, name: Option<&str>, ty: Option<&str>) -> HostResult {
    let list = all_entries(cx, rt)?;
    let n = get(cx, rt, list, "length")?.as_number().unwrap_or(0.0) as u32;
    let mut out = Vec::new();
    for i in 0..n {
        let e = rt.get_index(list, i).map_err(|e| cx.jerr(e))?;
        let en = cx.slot_get(rt, e, "name")?;
        let et = cx.slot_get(rt, e, "entryType")?;
        if name.is_some_and(|x| to_str(cx, rt, en).is_ok_and(|y| y != x)) {
            continue;
        }
        if ty.is_some_and(|x| to_str(cx, rt, et).is_ok_and(|y| y != x)) {
            continue;
        }
        out.push(e);
    }
    array(rt, &out)
}
fn clear_entries(cx: &Cx, rt: &mut Runtime, ty: &str, name: Option<String>) -> HostResult {
    let list = perf_entries(cx, rt)?;
    let n = get(cx, rt, list, "length")?.as_number().unwrap_or(0.0) as u32;
    let mut keep = Vec::new();
    for i in 0..n {
        let e = rt.get_index(list, i).map_err(|e| cx.jerr(e))?;
        let en = cx.slot_get(rt, e, "name")?;
        let et = cx.slot_get(rt, e, "entryType")?;
        let matches = to_str(cx, rt, et)? == ty && name.as_deref().is_none_or(|x| to_str(cx, rt, en).is_ok_and(|y| y == x));
        if !matches {
            keep.push(e);
        }
    }
    let a = array(rt, &keep)?;
    let g = rt.global_object();
    cx.slot_set(rt, g, "perfEntries", a)?;
    UNDEF
}

fn entry_get(k: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| cx.slot_get(rt, call.this, k)
}

/// Clases de `performance` (en el punto del registro donde estaban en el nucleo).
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let entry = Cls::new(cx, "PerformanceEntry")
        .getter("name", entry_get("name"))
        .getter("entryType", entry_get("entryType"))
        .getter("startTime", entry_get("startTime"))
        .getter("duration", entry_get("duration"))
        .getter("navigationId", entry_get("navigationId"))
        .method("toJSON", 0, |cx, rt, call| crate::entry::json(cx, rt, call.this, &BASE_KEYS))
        .obj(rt, reg);
    let mut mark = Cls::new(cx, "PerformanceMark")
        .parent(entry)
        // El constructor hace la marca sin anotarla en la linea de tiempo.
        .ctor(|cx, rt, call| {
            if call.new_target.is_none() {
                return Err(cx.type_error(rt, &crate::observer::needs_new("PerformanceMark")));
            }
            if call.args.is_empty() {
                return Err(cx.type_error(rt, "Failed to construct 'PerformanceMark': 1 argument required, but only 0 present."));
            }
            make_mark(cx, rt, call)
        })
        .getter("detail", entry_get("detail"));
    mark.b = mark.b.constructor_length(1);
    mark.obj(rt, reg);
    Cls::new(cx, "PerformanceMeasure").parent(entry).getter("detail", entry_get("detail")).obj(rt, reg);
    let pn = Cls::new(cx, "PerformanceNavigation")
        .getter("type", |cx, _, _| num(f64::from(crate::navigation::navigation_type(cx).1)))
        .getter("redirectCount", |cx, _, _| num(f64::from(cx.page.borrow().navigation.redirects)))
        .method("toJSON", 0, |cx, rt, c| crate::entry::json(cx, rt, c.this, &["type", "redirectCount"]))
        .obj(rt, reg);
    let mut timing = Cls::new(cx, "PerformanceTiming");
    for &name in TIMING {
        timing = timing.getter(name, move |cx, _, _| num(legacy_value(cx, name)));
    }
    timing.method("toJSON", 0, |cx, rt, c| crate::entry::json(cx, rt, c.this, TIMING)).obj(rt, reg);
    crate::classes::constants(rt, pn, &[("TYPE_NAVIGATE", 0), ("TYPE_RELOAD", 1), ("TYPE_BACK_FORWARD", 2), ("TYPE_RESERVED", 255)])?;
    let perf = Cls::new(cx, "Performance")
        .parent(reg.get("EventTarget"))
        .method("now", 0, |cx, _, _| num(coarse_now(cx)))
        .getter("timeOrigin", |cx, _, _| num(coarse(cx.page.borrow().time_origin)))
        .getter("timing", |cx, rt, _| legacy_object(cx, rt, "PerformanceTiming", "perfTiming"))
        .getter("navigation", |cx, rt, _| legacy_object(cx, rt, "PerformanceNavigation", "perfNavigation"))
        .getter("eventCounts", |cx, rt, _| crate::input::event_counts(cx, rt))
        .getter("interactionCount", |cx, rt, _| num(crate::entry::state(cx, rt, "interactionCount")?))
        .method("mark", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "mark")?;
            let e = make_mark(cx, rt, call)?;
            push_entry(cx, rt, e)?;
            Ok(e)
        })
        .method("measure", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "measure")?;
            let name = arg_str(cx, rt, call, 0)?;
            let now = coarse_now(cx);
            let resolve = |cx: &Cx, rt: &mut Runtime, v: Value| -> Res<Option<f64>> {
                if v.is_undefined() {
                    return Ok(None);
                }
                if let Some(n) = v.as_number() {
                    return Ok(Some(n));
                }
                let s = to_str(cx, rt, v)?;
                // Los instantes de `performance.timing` valen como marcas, salvo los que no
                // han llegado.
                if let Some(t) = timing_value(cx, &s) {
                    if t == 0.0 && !at_start(&s) {
                        return Err(dom_err(
                            cx,
                            rt,
                            "InvalidAccessError",
                            &format!("'{s}' is empty: either the event hasn't happened yet, or it would provide cross-origin timing information."),
                        ));
                    }
                    return Ok(Some(t));
                }
                match find_mark(cx, rt, &s)? {
                    Some(t) => Ok(Some(t)),
                    None => Err(dom_err(cx, rt, "SyntaxError", &format!("The mark '{s}' does not exist."))),
                }
            };
            let (start, end, detail) = if call.arg(1).is_object() {
                let s = dict_get(cx, rt, call.arg(1), "start")?;
                let e = dict_get(cx, rt, call.arg(1), "end")?;
                let det = dict_get(cx, rt, call.arg(1), "detail")?;
                (resolve(cx, rt, s)?, resolve(cx, rt, e)?, det)
            } else {
                (resolve(cx, rt, call.arg(1))?, resolve(cx, rt, call.arg(2))?, Value::NULL)
            };
            let start = start.unwrap_or(0.0);
            let end = end.unwrap_or(now);
            let detail = if detail.is_nullish() { Value::NULL } else { crate::eventloop::structured_clone(cx, rt, detail, Value::UNDEFINED)? };
            let e = perf_entry(cx, rt, "PerformanceMeasure", &name, "measure", start, end - start, detail)?;
            push_entry(cx, rt, e)?;
            Ok(e)
        })
        .method("getEntries", 0, |cx, rt, _| filter_entries(cx, rt, None, None))
        .method("getEntriesByName", 1, |cx, rt, call| {
            let n = arg_str(cx, rt, call, 0)?;
            let t = opt_str(cx, rt, call.arg(1))?;
            filter_entries(cx, rt, Some(&n), t.as_deref())
        })
        .method("getEntriesByType", 1, |cx, rt, call| {
            let t = arg_str(cx, rt, call, 0)?;
            filter_entries(cx, rt, None, Some(&t))
        })
        .method("clearMarks", 0, |cx, rt, call| {
            let n = opt_str(cx, rt, call.arg(0))?;
            clear_entries(cx, rt, "mark", n)
        })
        .method("clearMeasures", 0, |cx, rt, call| {
            let n = opt_str(cx, rt, call.arg(0))?;
            clear_entries(cx, rt, "measure", n)
        })
        .method("clearResourceTimings", 0, crate::resource::clear)
        .method("setResourceTimingBufferSize", 1, crate::resource::set_buffer_size)
        .method("toJSON", 0, |cx, rt, c| {
            // `timing` y `navigation` solo existen en la ventana.
            let keys: &[&str] = if rsm_webapi_core::worker::is_worker(cx) { &["timeOrigin"] } else { &["timeOrigin", "timing", "navigation"] };
            crate::entry::json(cx, rt, c.this, keys)
        });
    crate::events::handler_props(perf, &["resourcetimingbufferfull"]).obj(rt, reg);
    Ok(())
}
