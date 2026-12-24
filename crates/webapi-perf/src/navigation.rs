//! `PerformanceResourceTiming` y la entrada de navegacion (`PerformanceNavigationTiming`), con
//! lo que el navegador midio de la peticion del documento.

use crate::bind::*;
use crate::cx::{Cx, Res};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::window_api::coarse;
use rsm_webapi_host::host::BodyTiming;
use std::rc::Rc;

/// Miembros de `PerformanceResourceTiming` que valen 0 si no se han medido.
const RESOURCE_ZERO: &[&str] = &[
    "workerStart",
    "redirectStart",
    "redirectEnd",
    "fetchStart",
    "domainLookupStart",
    "domainLookupEnd",
    "connectStart",
    "connectEnd",
    "secureConnectionStart",
    "requestStart",
    "firstInterimResponseStart",
    "responseStart",
    "transferSize",
    "encodedBodySize",
    "decodedBodySize",
];

/// Tipo de la navegacion del documento, como lo cuentan `type` y `performance.navigation`.
pub fn navigation_type(cx: &Cx) -> (&'static str, u32) {
    match cx.page.borrow().navigation.kind {
        1 => ("reload", 1),
        2 => ("back_forward", 2),
        _ => ("navigate", 0),
    }
}

pub(crate) fn nav_entry(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "navEntry")?;
    if v.is_object() {
        return Ok(v);
    }
    let url = cx.page.borrow().url.as_str().to_string();
    let v = crate::entry::new_entry(cx, rt, "PerformanceNavigationTiming", &url, "navigation", 0.0, 0.0)?;
    fill_navigation(cx, rt, v)?;
    cx.slot_set(rt, g, "navEntry", v)?;
    Ok(v)
}

/// Pone en la entrada de navegacion lo que se sabe de la peticion del documento. Sin dato (no vino
/// de la red, o no se puede saber) quedan los valores de [`RESOURCE_ZERO`].
fn fill_navigation(cx: &Cx, rt: &mut Runtime, entry: Value) -> Res<()> {
    let n = cx.page.borrow().navigation.clone();
    let marks = &n.response.marks;
    if n.response.timing_allow_passed && marks.len() == crate::resource::MARK_NAMES.len() {
        for (name, ms) in crate::resource::MARK_NAMES.iter().zip(marks) {
            cx.slot_set(rt, entry, name, Value::number(coarse(*ms)))?;
        }
        crate::entry::text(cx, rt, entry, "nextHopProtocol", &n.response.next_hop_protocol)?;
        crate::entry::text(cx, rt, entry, "deliveryType", if n.response.from_cache { "cache" } else { "" })?;
        for (key, v) in crate::resource::header_fields(&n.response) {
            crate::entry::text(cx, rt, entry, key, v)?;
        }
    }
    let b = &n.body;
    if b.response_end > 0.0 {
        cx.slot_set(rt, entry, "responseEnd", Value::number(coarse(b.response_end)))?;
        for (name, size) in [("transferSize", b.transfer_size), ("encodedBodySize", b.encoded_body_size), ("decodedBodySize", b.decoded_body_size)] {
            cx.slot_set(rt, entry, name, Value::number(size as f64))?;
        }
    }
    Ok(())
}

/// Llego el final del cuerpo del documento.
pub fn navigation_body(cx: &Cx, rt: &mut Runtime, body: &BodyTiming) -> Res<()> {
    cx.page.borrow_mut().navigation.body = body.clone();
    let g = rt.global_object();
    let entry = cx.slot_get(rt, g, "navEntry")?;
    if entry.is_object() {
        fill_navigation(cx, rt, entry)?;
    }
    Ok(())
}

/// Valor propio de la entrada (`slot`) o, si no lo tiene, `default`.
fn own_or(cx: &Cx, rt: &mut Runtime, c: &CallInfo, slot: &str, default: impl Fn(&mut Runtime) -> HostResult) -> HostResult {
    let v = cx.slot_get(rt, c.this, slot)?;
    if v.is_undefined() { default(rt) } else { Ok(v) }
}

fn resource_keys() -> Vec<&'static str> {
    let mut keys = crate::entry::BASE_KEYS.to_vec();
    keys.extend(["initiatorType", "deliveryType", "nextHopProtocol", "renderBlockingStatus", "contentType", "contentEncoding", "workerStart"]);
    keys.extend(&crate::resource::MARK_NAMES[..9]);
    keys.extend(["responseStart", "firstInterimResponseStart", "finalResponseHeadersStart", "responseEnd"]);
    keys.extend(["transferSize", "encodedBodySize", "decodedBodySize", "responseStatus", "serverTiming"]);
    keys
}

fn timing(f: fn(&Cx) -> f64) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, _, _| num(f(cx))
}

/// Las dos clases.
pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    // Las entradas llevan sus valores; las que no los tienen (un documento que no vino de la red),
    // los de siempre: 0, el inicio de la navegacion.
    let mut res = Cls::new(cx, "PerformanceResourceTiming")
        .parent(reg.get("PerformanceEntry"))
        .getter("initiatorType", |cx, rt, c| {
            let own = cx.slot_get(rt, c.this, "initiatorType")?;
            if own.is_string() {
                return Ok(own);
            }
            let nav = cx.slot_get(rt, c.this, "entryType")?;
            let nav = rt.value_to_string(nav).unwrap_or_default() == "navigation";
            sv(rt, if nav { "navigation" } else { "other" })
        })
        .getter("nextHopProtocol", |cx, rt, c| own_or(cx, rt, c, "nextHopProtocol", |rt| sv(rt, "")))
        .getter("renderBlockingStatus", |_, rt, _| sv(rt, "non-blocking"))
        .getter("deliveryType", |cx, rt, c| own_or(cx, rt, c, "deliveryType", |rt| sv(rt, "")))
        .getter("responseStatus", |cx, rt, c| own_or(cx, rt, c, "responseStatus", |_| num(200.0)))
        .getter("responseEnd", |cx, rt, c| own_or(cx, rt, c, "responseEnd", |_| num(cx.ex.interactive.get())))
        // Las cabeceras finales llegan con `responseStart`.
        .getter("finalResponseHeadersStart", |cx, rt, c| own_or(cx, rt, c, "responseStart", |_| num(0.0)))
        .getter("contentType", |cx, rt, c| own_or(cx, rt, c, "contentType", |rt| sv(rt, "")))
        .getter("contentEncoding", |cx, rt, c| own_or(cx, rt, c, "contentEncoding", |rt| sv(rt, "")))
        // El mismo array cada vez.
        .getter("serverTiming", |cx, rt, c| {
            let made = cx.slot_get(rt, c.this, "serverTiming")?;
            if made.is_object() {
                return Ok(made);
            }
            let header = cx.slot_get(rt, c.this, "serverTimingHeader")?;
            let header = if header.is_string() { to_str(cx, rt, header)? } else { String::new() };
            let list = crate::server::list(cx, rt, &header)?;
            cx.slot_set(rt, c.this, "serverTiming", list)?;
            Ok(list)
        })
        .method("toJSON", 0, |cx, rt, c| crate::entry::json(cx, rt, c.this, &resource_keys()));
    for name in RESOURCE_ZERO {
        res = res.getter(name, move |cx, rt, c| own_or(cx, rt, c, name, |_| num(0.0)));
    }
    let res = res.obj(rt, reg);
    Cls::new(cx, "PerformanceNavigationTiming")
        .parent(res)
        .getter("type", |cx, rt, _| sv(rt, navigation_type(cx).0))
        .getter("redirectCount", |cx, _, _| num(f64::from(cx.page.borrow().navigation.redirects)))
        .getter("duration", timing(|cx| cx.ex.complete.get()))
        .getter("domInteractive", timing(|cx| cx.ex.interactive.get()))
        .getter("domContentLoadedEventStart", timing(|cx| cx.ex.interactive.get()))
        .getter("domContentLoadedEventEnd", timing(|cx| cx.ex.interactive.get()))
        .getter("domComplete", timing(|cx| cx.ex.complete.get()))
        .getter("loadEventStart", timing(|cx| cx.ex.complete.get()))
        .getter("loadEventEnd", timing(|cx| cx.ex.complete.get()))
        .getter("unloadEventStart", |_, _, _| num(0.0))
        .getter("unloadEventEnd", |_, _, _| num(0.0))
        // Nunca hay prerenderizado ni reinicio por client hints.
        .getter("activationStart", |_, _, _| num(0.0))
        .getter("criticalCHRestart", |_, _, _| num(0.0))
        .getter("notRestoredReasons", |_, _, _| Ok(Value::NULL))
        .method("toJSON", 0, |cx, rt, c| {
            let mut keys = resource_keys();
            keys.extend(["unloadEventStart", "unloadEventEnd", "domInteractive", "domContentLoadedEventStart", "domContentLoadedEventEnd"]);
            keys.extend([
                "domComplete",
                "loadEventStart",
                "loadEventEnd",
                "type",
                "redirectCount",
                "activationStart",
                "criticalCHRestart",
                "notRestoredReasons",
            ]);
            crate::entry::json(cx, rt, c.this, &keys)
        })
        .obj(rt, reg);
    Ok(())
}
