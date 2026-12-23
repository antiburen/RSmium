//! Event Timing: `event` y `first-input` de los eventos del usuario, `performance.eventCounts` y
//! `performance.interactionCount`.
//!
//! La duracion va del momento en que el evento se despacha al siguiente refresco pintado (lo que
//! tarda en verse la respuesta), redondeada a 8 ms como Chrome.

use crate::bind::*;
use crate::cx::{Cx, Res};
use crate::entry::{BASE_KEYS, new_entry, number, set_state, state};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::window_api::coarse_now;
use std::rc::Rc;

/// Los tipos que cuenta `eventCounts`, en el orden de Chrome.
const COUNTED: [&str; 36] = [
    "pointerdown",
    "touchend",
    "input",
    "keydown",
    "mouseleave",
    "mouseenter",
    "drop",
    "beforeinput",
    "pointerenter",
    "dragend",
    "pointercancel",
    "compositionupdate",
    "mousedown",
    "dragleave",
    "dragover",
    "mouseup",
    "pointerover",
    "lostpointercapture",
    "mouseover",
    "gotpointercapture",
    "dblclick",
    "keyup",
    "keypress",
    "pointerup",
    "compositionstart",
    "auxclick",
    "dragstart",
    "touchstart",
    "compositionend",
    "pointerout",
    "dragenter",
    "touchcancel",
    "click",
    "contextmenu",
    "mouseout",
    "pointerleave",
];
/// Eventos esperando su refresco como mucho.
const MAX_WAITING: u32 = 512;

fn counts(cx: &Cx, rt: &mut Runtime) -> Value {
    cx.misc(rt, "perfEventCounts")
}

/// El `Map` de las cuentas, hecho antes que la pagina y con sus metodos como propios: cambiar
/// `Map` o su prototipo no le da el mapa ni cambia lo que se cuenta.
fn new_counts(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let g = rt.global_object();
    let m = get(cx, rt, g, "Map")?;
    let m = rt.construct_object(m, &[]).map_err(|e| cx.jerr(e))?;
    cx.set_misc(rt, "perfEventCounts", m);
    // El lector de `size` esta en `Map.prototype`: se toma ahora, antes de la pagina.
    let size = rt.lookup_functions(m, "size").map_err(|e| cx.jerr(e))?.0;
    cx.set_misc(rt, "perfEventCountsSize", size);
    for name in ["get", "set", "has", "entries", "keys", "values"] {
        let f = get(cx, rt, m, name)?;
        rt.define_property(m, name, f, false).map_err(|e| cx.jerr(e))?;
    }
    let set = get(cx, rt, m, "set")?;
    for t in COUNTED {
        let k = rt.string(t)?;
        call(cx, rt, set, m, &[k, Value::number(0.0)])?;
    }
    Ok(())
}

fn waiting(cx: &Cx, rt: &mut Runtime) -> Res<Value> {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "perfWaiting")?;
    if v.is_object() {
        return Ok(v);
    }
    let a = array(rt, &[])?;
    cx.slot_set(rt, g, "perfWaiting", a)?;
    Ok(a)
}

/// La interaccion a la que pertenece un evento (0, a ninguna): una pulsacion del puntero
/// (`pointerdown`, `pointerup` y `click`) o de una tecla (`keydown` y `keyup`).
fn interaction(cx: &Cx, rt: &mut Runtime, ty: &str) -> Res<f64> {
    let (starts, shares) = match ty {
        "pointerdown" => ("pointer", false),
        "keydown" => ("key", false),
        "pointerup" | "click" => ("pointer", true),
        "keyup" => ("key", true),
        _ => return Ok(0.0),
    };
    let slot = format!("interaction:{starts}");
    if shares {
        return state(cx, rt, &slot);
    }
    let id = crate::entry::next_id(cx, rt, "interactionId")?;
    set_state(cx, rt, &slot, id)?;
    let n = state(cx, rt, "interactionCount")?;
    set_state(cx, rt, "interactionCount", n + 1.0)?;
    Ok(id)
}

/// Va a despacharse un evento del usuario de tipo `ty`; `queued` son los ms que espero antes de
/// llegar aqui. Devuelve la entrada a completar con [`dispatched`].
pub fn dispatching(cx: &Cx, rt: &mut Runtime, ty: &str, queued: f64) -> Res<Option<Value>> {
    let now = coarse_now(cx);
    // Con la primera pulsacion, tecla o rueda deja de buscarse el mayor contenido pintado.
    if matches!(ty, "keydown" | "pointerdown" | "wheel") {
        set_state(cx, rt, "inputSeen", 1.0)?;
    }
    if matches!(ty, "keydown" | "pointerdown" | "click") {
        set_state(cx, rt, "lastInput", now)?;
    }
    if !COUNTED.contains(&ty) {
        return Ok(None);
    }
    let map = counts(cx, rt);
    let key = rt.string(ty)?;
    let get_count = get(cx, rt, map, "get")?;
    let n = call(cx, rt, get_count, map, &[key])?.as_number().unwrap_or(0.0);
    let set = get(cx, rt, map, "set")?;
    call(cx, rt, set, map, &[key, Value::number(n + 1.0)])?;
    let start = (now - queued.max(0.0)).max(0.0);
    let e = new_entry(cx, rt, "PerformanceEventTiming", ty, "event", start, 0.0)?;
    number(cx, rt, e, "processingStart", now)?;
    let id = interaction(cx, rt, ty)?;
    number(cx, rt, e, "interactionId", id)?;
    Ok(Some(e))
}

/// Ya se despacho: quedan `target` y `cancelable`, y espera al siguiente refresco.
pub fn dispatched(cx: &Cx, rt: &mut Runtime, entry: Value, target: Value, cancelable: bool) -> Res<()> {
    number(cx, rt, entry, "processingEnd", coarse_now(cx))?;
    cx.slot_set(rt, entry, "target", target)?;
    cx.slot_set(rt, entry, "cancelable", Value::boolean(cancelable))?;
    let list = waiting(cx, rt)?;
    let n = get(cx, rt, list, "length")?.as_number().unwrap_or(0.0) as u32;
    if n < MAX_WAITING {
        rt.define_property(list, &n.to_string(), entry, true).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

/// Se pinto un refresco (o no hacia falta ninguno): los eventos que esperaban ya tienen su
/// duracion.
pub fn presented(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let list = waiting(cx, rt)?;
    let items = own_list(cx, rt, list)?;
    if items.is_empty() {
        return Ok(());
    }
    let g = rt.global_object();
    let empty = array(rt, &[])?;
    cx.slot_set(rt, g, "perfWaiting", empty)?;
    let now = coarse_now(cx);
    for e in items {
        let start = cx.slot_get(rt, e, "startTime")?.as_number().unwrap_or(0.0);
        let duration = (((now - start) / 8.0).round() * 8.0).max(0.0);
        number(cx, rt, e, "duration", duration)?;
        first_input(cx, rt, e)?;
        crate::entry::record(cx, rt, "event", e, duration >= crate::observer::DEFAULT_THRESHOLD)?;
    }
    Ok(())
}

/// La primera pulsacion, del puntero o de una tecla, se anota ademas como `first-input`.
fn first_input(cx: &Cx, rt: &mut Runtime, e: Value) -> Res<()> {
    let ty = cx.slot_get(rt, e, "name")?;
    let ty = to_str(cx, rt, ty)?;
    if !matches!(ty.as_str(), "pointerdown" | "keydown" | "click") || state(cx, rt, "firstInput")? != 0.0 {
        return Ok(());
    }
    set_state(cx, rt, "firstInput", 1.0)?;
    let start = cx.slot_get(rt, e, "startTime")?.as_number().unwrap_or(0.0);
    let duration = cx.slot_get(rt, e, "duration")?.as_number().unwrap_or(0.0);
    let first = new_entry(cx, rt, "PerformanceEventTiming", &ty, "first-input", start, duration)?;
    for k in ["processingStart", "processingEnd", "cancelable", "target", "interactionId"] {
        let v = cx.slot_get(rt, e, k)?;
        cx.slot_set(rt, first, k, v)?;
    }
    crate::timeline::push_entry(cx, rt, first)
}

fn slot(k: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, c| {
        let v = cx.slot_get(rt, c.this, k)?;
        if v.is_undefined() {
            return Err(cx.type_error(rt, "Illegal invocation"));
        }
        Ok(v)
    }
}

/// Un metodo de `EventCounts`: el mismo de su `Map`.
fn of_map(name: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, c| {
        let map = cx.slot_get(rt, c.this, "map")?;
        if !map.is_object() {
            return Err(cx.type_error(rt, "Illegal invocation"));
        }
        let f = get(cx, rt, map, name)?;
        call(cx, rt, f, map, &[c.arg(0)])
    }
}

/// `forEach` recorre las cuentas aqui: el del `Map` pasaria el propio mapa a la funcion.
fn for_each(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let map = cx.slot_get(rt, c.this, "map")?;
    if !map.is_object() {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    if !is_callable(rt, c.arg(0)) {
        return Err(cx.type_error(rt, "Failed to execute 'forEach' on 'EventCounts': parameter 1 is not a function."));
    }
    let read = get(cx, rt, map, "get")?;
    for ty in COUNTED {
        let key = rt.string(ty)?;
        let n = call(cx, rt, read, map, &[key])?;
        call(cx, rt, c.arg(0), c.arg(1), &[n, key, c.this])?;
    }
    Ok(Value::UNDEFINED)
}

pub(crate) fn event_counts(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "perfEventCountsObject")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("EventCounts");
    let v = cx.new_obj(rt, c, crate::obj::ObjData::Plain)?;
    let map = counts(cx, rt);
    cx.slot_set(rt, v, "map", map)?;
    cx.slot_set(rt, g, "perfEventCountsObject", v)?;
    Ok(v)
}

/// `PerformanceEventTiming` y `EventCounts`.
pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let attributes = ["processingStart", "processingEnd", "cancelable", "target", "interactionId"];
    new_counts(cx, rt)?;
    let mut keys = BASE_KEYS.to_vec();
    keys.extend(["interactionId", "processingStart", "processingEnd", "cancelable"]);
    let mut class = Cls::new(cx, "PerformanceEventTiming").parent(reg.get("PerformanceEntry"));
    for k in attributes {
        class = class.getter(k, slot(k));
    }
    class.method("toJSON", 0, move |cx, rt, c| crate::entry::json(cx, rt, c.this, &keys)).obj(rt, reg);
    Cls::new(cx, "EventCounts")
        .getter("size", |cx, rt, c| {
            let map = cx.slot_get(rt, c.this, "map")?;
            if !map.is_object() {
                return Err(cx.type_error(rt, "Illegal invocation"));
            }
            let size = cx.misc(rt, "perfEventCountsSize");
            call(cx, rt, size, map, &[])
        })
        .method("entries", 0, of_map("entries"))
        .method("forEach", 1, for_each)
        .method("get", 1, of_map("get"))
        .method("has", 1, of_map("has"))
        .method("keys", 0, of_map("keys"))
        .method("values", 0, of_map("values"))
        .obj(rt, reg);
    Ok(())
}
