//! Resource Timing: una entrada `PerformanceResourceTiming` por cada peticion de `fetch()` y de
//! `XMLHttpRequest` del documento, con los tiempos y tamanos que da el navegador, y el bufer de
//! esas entradas (`setResourceTimingBufferSize`, `clearResourceTimings` y el evento
//! `resourcetimingbufferfull`).
//!
//! El navegador ya da los tiempos opacos (a 0) si no paso `Timing-Allow-Origin`: aqui no se decide
//! nada de eso. Los tiempos llegan como desplazamientos desde que empezo la peticion; se anclan al
//! instante en que el documento la pidio (su `startTime`) y se acotan entre ese instante y el de
//! su llegada: nunca negativos ni en el futuro, aunque el navegador mintiera.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::events;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::window_api::{coarse, coarse_now};
use rsm_webapi_host::host::{BodyTiming, RequestId, ResourceTiming};

/// Tamano del bufer por defecto (el del estandar) y el que se admite como mucho.
pub const DEFAULT_BUFFER: u32 = 250;
pub const MAX_BUFFER: u32 = 1 << 16;
/// Peticiones esperando su entrada a la vez como mucho (las demas no la tienen).
pub const MAX_PENDING: usize = 4096;

/// Atributos de tiempo de una entrada, en el orden de las marcas que da el navegador.
pub const MARK_NAMES: [&str; 11] = [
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
];
/// Marcas para las que 0 es "no hubo" (sin redireccion, sin TLS, sin respuesta intermedia).
const OPTIONAL: [usize; 4] = [0, 1, 7, 9];

fn global_obj(cx: &Cx, rt: &mut Runtime, key: &str) -> Res<Value> {
    let g = rt.global_object();
    cx.slot_obj(rt, g, key)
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

fn len(cx: &Cx, rt: &mut Runtime, a: Value) -> Res<u32> {
    Ok(get(cx, rt, a, "length")?.as_number().unwrap_or(0.0) as u32)
}

fn push(cx: &Cx, rt: &mut Runtime, a: Value, v: Value) -> Res<()> {
    let n = len(cx, rt, a)?;
    rt.define_property(a, &n.to_string(), v, true).map_err(|e| cx.jerr(e))
}

fn pending_key(id: RequestId) -> String {
    format!("r{id}")
}

/// Empieza una peticion con entrada (enganche `perf_request` del nucleo). `data:`, `blob:` y
/// `about:` no la tienen.
pub fn request(cx: &Cx, rt: &mut Runtime, id: RequestId, url: &str, initiator: &'static str) -> Res<()> {
    if !(url.starts_with("http:") || url.starts_with("https:")) {
        return Ok(());
    }
    let pending = global_obj(cx, rt, "perfPending")?;
    if rt.own_property_names(pending).map_err(|e| cx.jerr(e))?.len() >= MAX_PENDING {
        return Ok(());
    }
    let p = rt.object();
    cx.slot_set(rt, p, "startTime", Value::number(coarse_now(cx)))?;
    let u = rt.string(url)?;
    cx.slot_set(rt, p, "name", u)?;
    let t = rt.string(initiator)?;
    cx.slot_set(rt, p, "initiatorType", t)?;
    define(cx, rt, pending, &pending_key(id), p)
}

fn pending(cx: &Cx, rt: &mut Runtime, id: RequestId) -> Res<Option<Value>> {
    let pending = global_obj(cx, rt, "perfPending")?;
    let v = get(cx, rt, pending, &pending_key(id))?;
    Ok(v.is_object().then_some(v))
}

/// Ancla `ms` (desde que empezo la peticion) en `start` y lo acota a `[start, now]`.
fn anchor(start: f64, ms: f64, now: f64) -> f64 {
    let ms = if ms.is_finite() { ms.max(0.0) } else { 0.0 };
    coarse((start + ms).min(now)).max(start)
}

/// Lo de las cabeceras que la entrada cuenta: atributo y valor.
pub(crate) fn header_fields(t: &ResourceTiming) -> [(&'static str, &str); 3] {
    [("contentType", &t.content_type), ("contentEncoding", &t.content_encoding), ("serverTimingHeader", &t.server_timing)]
}

/// Estado de la respuesta (0 si es opaca).
pub fn status(cx: &Cx, rt: &mut Runtime, id: RequestId, status: u16, opaque: bool) -> Res<()> {
    let Some(p) = pending(cx, rt, id)? else { return Ok(()) };
    cx.slot_set(rt, p, "responseStatus", Value::number(if opaque { 0.0 } else { f64::from(status) }))
}

/// Tiempos de la respuesta, al llegar su cabecera.
pub fn timing(cx: &Cx, rt: &mut Runtime, id: RequestId, t: &ResourceTiming) -> Res<()> {
    let Some(p) = pending(cx, rt, id)? else { return Ok(()) };
    let start = cx.slot_get(rt, p, "startTime")?.as_number().unwrap_or(0.0);
    let now = coarse_now(cx).max(start);
    let tao = t.timing_allow_passed && t.marks.len() == MARK_NAMES.len();
    let mut last = start;
    for (i, name) in MARK_NAMES.iter().enumerate() {
        let ms = if tao { t.marks[i] } else { 0.0 };
        let v = if !tao {
            if i == 2 { start } else { 0.0 }
        } else if OPTIONAL.contains(&i) && ms <= 0.0 {
            0.0
        } else {
            anchor(start, ms, now)
        };
        if !OPTIONAL.contains(&i) {
            last = last.max(v);
        }
        cx.slot_set(rt, p, name, Value::number(v))?;
    }
    cx.slot_set(rt, p, "responseStartAt", Value::number(last))?;
    if tao {
        let proto = rt.string(&t.next_hop_protocol)?;
        cx.slot_set(rt, p, "nextHopProtocol", proto)?;
        let d = rt.string(if t.from_cache { "cache" } else { "" })?;
        cx.slot_set(rt, p, "deliveryType", d)?;
        for (key, v) in header_fields(t) {
            crate::entry::text(cx, rt, p, key, v)?;
        }
    }
    Ok(())
}

/// Fin del cuerpo y sus tamanos.
pub fn body(cx: &Cx, rt: &mut Runtime, id: RequestId, b: &BodyTiming) -> Res<()> {
    let Some(p) = pending(cx, rt, id)? else { return Ok(()) };
    let start = cx.slot_get(rt, p, "startTime")?.as_number().unwrap_or(0.0);
    let floor = cx.slot_get(rt, p, "responseStartAt")?.as_number().unwrap_or(start);
    let now = coarse_now(cx).max(floor);
    cx.slot_set(rt, p, "responseEnd", Value::number(anchor(start, b.response_end, now).max(floor)))?;
    for (k, v) in [("transferSize", b.transfer_size), ("encodedBodySize", b.encoded_body_size), ("decodedBodySize", b.decoded_body_size)] {
        cx.slot_set(rt, p, k, Value::number(v.min(1 << 53) as f64))?;
    }
    Ok(())
}

/// La peticion termino (`ok` falso: error de red): crea su entrada, la pone en el bufer y la da
/// a los observadores. Un error de red da una entrada opaca (solo inicio y fin).
pub fn finished(cx: &Cx, rt: &mut Runtime, id: RequestId, ok: bool) -> Res<()> {
    let Some(p) = pending(cx, rt, id)? else { return Ok(()) };
    let list = global_obj(cx, rt, "perfPending")?;
    rt.delete_property(list, &pending_key(id)).map_err(|e| cx.jerr(e))?;
    let start = cx.slot_get(rt, p, "startTime")?.as_number().unwrap_or(0.0);
    let e = crate::entry::new_entry(cx, rt, "PerformanceResourceTiming", "", "resource", 0.0, 0.0)?;
    for k in ["name", "initiatorType", "startTime"] {
        let v = cx.slot_get(rt, p, k)?;
        cx.slot_set(rt, e, k, v)?;
    }
    // Sin tiempos del navegador (no los hubo): como opaca.
    let timed = !cx.slot_get(rt, p, "fetchStart")?.is_undefined();
    let end = if ok { cx.slot_get(rt, p, "responseEnd")?.as_number() } else { None };
    let end = end.unwrap_or_else(|| coarse_now(cx).max(start));
    cx.slot_set(rt, e, "responseEnd", Value::number(end))?;
    // Como Chrome, la resta exacta: `duration === responseEnd - startTime`.
    cx.slot_set(rt, e, "duration", Value::number(end - start))?;
    if ok {
        let mut keys: Vec<&str> = MARK_NAMES.to_vec();
        keys.extend(["nextHopProtocol", "deliveryType", "responseStatus", "transferSize", "encodedBodySize", "decodedBodySize"]);
        keys.extend(["contentType", "contentEncoding", "serverTimingHeader"]);
        for k in keys {
            let v = cx.slot_get(rt, p, k)?;
            if !v.is_undefined() {
                cx.slot_set(rt, e, k, v)?;
            }
        }
    } else {
        cx.slot_set(rt, e, "responseStatus", Value::number(0.0))?;
    }
    if !ok || !timed {
        cx.slot_set(rt, e, "fetchStart", Value::number(start))?;
    }
    add(cx, rt, e)?;
    crate::observer::perf_notify(cx, rt, e)
}

// ---- bufer ----

fn limit(cx: &Cx, rt: &mut Runtime) -> Res<u32> {
    let g = rt.global_object();
    Ok(cx.slot_get(rt, g, "perfResLimit")?.as_number().map_or(DEFAULT_BUFFER, |n| n as u32))
}

/// Entradas de recursos del bufer.
pub fn entries(cx: &Cx, rt: &mut Runtime) -> Res<Vec<Value>> {
    let buf = global_array(cx, rt, "perfResources")?;
    own_list(cx, rt, buf)
}

/// `responseEnd` de la ultima entrada de `url` en el bufer, o 0.
pub(crate) fn response_end(cx: &Cx, rt: &mut Runtime, url: &str) -> Res<f64> {
    for e in entries(cx, rt)?.into_iter().rev() {
        let name = cx.slot_get(rt, e, "name")?;
        if rt.value_to_string(name).is_ok_and(|n| n == url) {
            return Ok(cx.slot_get(rt, e, "responseEnd")?.as_number().unwrap_or(0.0));
        }
    }
    Ok(0.0)
}

/// "Add a PerformanceResourceTiming entry": al bufer si cabe; si no, al secundario, y el evento
/// de bufer lleno (una sola vez hasta que se atienda).
fn add(cx: &Cx, rt: &mut Runtime, e: Value) -> Res<()> {
    let buf = global_array(cx, rt, "perfResources")?;
    if len(cx, rt, buf)? < limit(cx, rt)? {
        return push(cx, rt, buf, e);
    }
    let sec = global_array(cx, rt, "perfSecondary")?;
    if len(cx, rt, sec)? < MAX_BUFFER {
        push(cx, rt, sec, e)?;
    }
    let g = rt.global_object();
    if cx.slot_get(rt, g, "perfFullPending")?.as_bool() != Some(true) {
        cx.slot_set(rt, g, "perfFullPending", Value::TRUE)?;
        crate::eventloop::queue_task(cx, Box::new(buffer_full));
    }
    Ok(())
}

/// Tarea "fire a buffer full event": avisa mientras haya entradas sin sitio y pasa al bufer las
/// que quepan tras cada aviso; si un aviso no hizo sitio, las que sobran se pierden.
fn buffer_full(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    loop {
        let sec = global_array(cx, rt, "perfSecondary")?;
        let before = len(cx, rt, sec)?;
        if before == 0 {
            break;
        }
        let buf = global_array(cx, rt, "perfResources")?;
        if len(cx, rt, buf)? >= limit(cx, rt)? {
            let perf = perf_obj(cx, rt)?;
            let t = events::target_of(cx, rt, perf)?;
            let (ev, d) = events::new_event(cx, rt, "Event", "resourcetimingbufferfull", false, false)?;
            events::with_event(cx, d, |e| e.trusted = true);
            events::dispatch(cx, rt, t, perf, ev, d)?;
        }
        // Lo que quepa del secundario pasa al bufer, en orden.
        let sec = global_array(cx, rt, "perfSecondary")?;
        let items = own_list(cx, rt, sec)?;
        let buf = global_array(cx, rt, "perfResources")?;
        let room = limit(cx, rt)?.saturating_sub(len(cx, rt, buf)?) as usize;
        let moved = room.min(items.len());
        for e in &items[..moved] {
            push(cx, rt, buf, *e)?;
        }
        let rest = array(rt, &items[moved..])?;
        let g = rt.global_object();
        cx.slot_set(rt, g, "perfSecondary", rest)?;
        if before <= (items.len() - moved) as u32 {
            let empty = array(rt, &[])?;
            cx.slot_set(rt, g, "perfSecondary", empty)?;
            break;
        }
    }
    let g = rt.global_object();
    cx.slot_set(rt, g, "perfFullPending", Value::FALSE)?;
    Ok(())
}

fn perf_obj(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "performance")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("Performance");
    let o = cx.new_obj(rt, c, crate::obj::ObjData::Plain)?;
    cx.slot_set(rt, g, "performance", o)?;
    Ok(o)
}

/// `performance.clearResourceTimings()`.
pub fn clear(cx: &Cx, rt: &mut Runtime, _: &CallInfo) -> HostResult {
    let empty = array(rt, &[])?;
    let g = rt.global_object();
    cx.slot_set(rt, g, "perfResources", empty)?;
    UNDEF
}

/// `performance.setResourceTimingBufferSize(n)`.
pub fn set_buffer_size(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "setResourceTimingBufferSize")?;
    let n = to_u32(cx, rt, call.arg(0))?.min(MAX_BUFFER);
    let g = rt.global_object();
    cx.slot_set(rt, g, "perfResLimit", Value::number(f64::from(n)))?;
    UNDEF
}
