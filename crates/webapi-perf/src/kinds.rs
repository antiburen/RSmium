//! Las entradas de `visibility-state`, `longtask`, `paint`, `element`,
//! `largest-contentful-paint` y `layout-shift`: sus clases y como se anotan. Los datos (cuanto
//! duro una tarea, que se pinto y donde, que se movio) los mide quien llama.

use crate::bind::*;
use crate::cx::{Cx, Res};
use crate::entry::{BASE_KEYS, new_entry, number, text};
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

/// Una tarea se cuenta como larga a partir de estos milisegundos.
pub const LONG_TASK_MS: f64 = 50.0;
/// Movimientos que se citan como mucho en una entrada `layout-shift`.
pub const MAX_SHIFT_SOURCES: usize = 5;

/// `x`, `y`, ancho y alto en px CSS del viewport.
pub type Area = [f64; 4];

/// Algo con contenido que se ha pintado por primera vez.
pub struct Content {
    /// El elemento (su envoltorio).
    pub element: Value,
    /// Su parte visible.
    pub rect: Area,
    /// El area que cuenta para LCP.
    pub size: f64,
    /// Valor de `elementtiming`, si lo lleva.
    pub identifier: Option<String>,
    /// Si es una imagen: URL y tamano natural.
    pub image: Option<(String, f64, f64)>,
}

/// Una caja que se movio.
pub struct Moved {
    /// El nodo (su envoltorio), o `null`.
    pub node: Value,
    pub previous: Area,
    pub current: Area,
}

fn rect(cx: &Cx, rt: &mut Runtime, r: Area) -> HostResult {
    let c = cx.c().get("DOMRectReadOnly");
    let v = cx.new_obj(rt, c, ObjData::Plain)?;
    for (k, n) in [("x", r[0]), ("y", r[1]), ("w", r[2]), ("h", r[3])] {
        number(cx, rt, v, k, n)?;
    }
    Ok(v)
}

fn frozen(cx: &Cx, rt: &mut Runtime, items: &[Value]) -> HostResult {
    let a = rt.array(items)?;
    let fr = cx.misc(rt, "freeze");
    call(cx, rt, fr, Value::UNDEFINED, &[a])
}

/// `document.visibilityState` paso a `hidden` o a `visible` en el instante `at`.
pub(crate) fn visibility_entry(cx: &Cx, rt: &mut Runtime, hidden: bool, at: f64) -> HostResult {
    let name = if hidden { "hidden" } else { "visible" };
    new_entry(cx, rt, "VisibilityStateEntry", name, "visibility-state", at, 0.0)
}

/// Cuando fue el primer pintado, en ms desde el origen; 0 si aun no lo hubo.
pub fn first_paint(cx: &Cx, rt: &mut Runtime) -> Res<f64> {
    crate::entry::state(cx, rt, "firstPaint")
}

/// El recurso de `element` esta listo para el (`load`): es el `loadTime` de sus entradas.
pub fn loaded(cx: &Cx, rt: &mut Runtime, element: Value) {
    let at = rsm_webapi_core::window_api::coarse_now(cx);
    let _ = cx.slot_set(rt, element, "loadedAt", Value::number(at));
}

/// Una tarea que empezo en `start` y ocupo el hilo `duration` ms.
pub fn long_task(cx: &Cx, rt: &mut Runtime, start: f64, duration: f64) -> Res<()> {
    if duration <= LONG_TASK_MS {
        return Ok(());
    }
    let task = new_entry(cx, rt, "TaskAttributionTiming", "unknown", "taskattribution", 0.0, 0.0)?;
    text(cx, rt, task, "containerType", "window")?;
    for k in ["containerSrc", "containerId", "containerName"] {
        text(cx, rt, task, k, "")?;
    }
    let attribution = frozen(cx, rt, &[task])?;
    let e = new_entry(cx, rt, "PerformanceLongTaskTiming", "self", "longtask", start, duration.floor())?;
    cx.slot_set(rt, e, "attribution", attribution)?;
    crate::entry::record(cx, rt, "longtask", e, true)
}

fn paint_times(cx: &Cx, rt: &mut Runtime, e: Value, at: f64) -> Res<()> {
    number(cx, rt, e, "paintTime", at)?;
    // El instante en que llega a la pantalla no se conoce desde aqui (`null` lo admite el
    // estandar).
    cx.slot_set(rt, e, "presentationTime", Value::NULL)
}

fn image_fields(cx: &Cx, rt: &mut Runtime, e: Value, c: &Content, at: f64) -> Res<()> {
    // Cuando termino de cargar para este elemento; sin `load` (una imagen de fondo), segun su
    // entrada de Resource Timing (0 si no la tiene).
    let (url, load) = match &c.image {
        Some((url, _, _)) => {
            let own = cx.slot_get(rt, c.element, "loadedAt")?.as_number();
            (
                url.as_str(),
                match own {
                    Some(at) => at,
                    None => crate::resource::response_end(cx, rt, url)?,
                },
            )
        }
        None => ("", 0.0),
    };
    text(cx, rt, e, "url", url)?;
    number(cx, rt, e, "loadTime", load)?;
    number(cx, rt, e, "renderTime", at)?;
    cx.slot_set(rt, e, "element", c.element)
}

/// Un refresco pinto por primera vez algo (`any`), quiza con contenido (texto o imagen), y
/// `content` es lo que no se habia pintado antes.
pub fn painted(cx: &Cx, rt: &mut Runtime, any: bool, content: &[Content], contentful: bool) -> Res<()> {
    let at = rsm_webapi_core::window_api::coarse_now(cx);
    for (flag, name, shown) in [("firstPaint", "first-paint", any || contentful), ("firstContentfulPaint", "first-contentful-paint", contentful)] {
        if shown && crate::entry::state(cx, rt, flag)? == 0.0 {
            crate::entry::set_state(cx, rt, flag, at.max(1.0))?;
            let e = new_entry(cx, rt, "PerformancePaintTiming", name, "paint", at, 0.0)?;
            paint_times(cx, rt, e, at)?;
            crate::timeline::push_entry(cx, rt, e)?;
        }
    }
    for c in content {
        let Some(identifier) = &c.identifier else { continue };
        let kind = if c.image.is_some() { "image-paint" } else { "text-paint" };
        let e = new_entry(cx, rt, "PerformanceElementTiming", kind, "element", at, 0.0)?;
        paint_times(cx, rt, e, at)?;
        image_fields(cx, rt, e, c, at)?;
        let r = rect(cx, rt, c.rect)?;
        cx.slot_set(rt, e, "intersectionRect", r)?;
        text(cx, rt, e, "identifier", identifier)?;
        let (w, h) = c.image.as_ref().map_or((0.0, 0.0), |i| (i.1, i.2));
        number(cx, rt, e, "naturalWidth", w)?;
        number(cx, rt, e, "naturalHeight", h)?;
        crate::entry::record(cx, rt, "element", e, true)?;
    }
    // LCP: solo lo mayor que lo anterior, y nada despues de que el usuario actue.
    if crate::entry::state(cx, rt, "inputSeen")? == 0.0
        && let Some(c) = content.iter().max_by(|a, b| a.size.total_cmp(&b.size))
        && c.size > crate::entry::state(cx, rt, "lcpSize")?
    {
        crate::entry::set_state(cx, rt, "lcpSize", c.size)?;
        let e = new_entry(cx, rt, "LargestContentfulPaint", "", "largest-contentful-paint", at, 0.0)?;
        paint_times(cx, rt, e, at)?;
        image_fields(cx, rt, e, c, at)?;
        number(cx, rt, e, "size", c.size.floor())?;
        crate::entry::record(cx, rt, "largest-contentful-paint", e, true)?;
    }
    Ok(())
}

/// Un refresco movio cajas que ya estaban; `value` es su puntuacion.
pub fn layout_shift(cx: &Cx, rt: &mut Runtime, value: f64, moved: &[Moved]) -> Res<()> {
    let at = rsm_webapi_core::window_api::coarse_now(cx);
    let last = crate::entry::state(cx, rt, "lastInput")?;
    let mut sources = Vec::new();
    for m in moved.iter().take(MAX_SHIFT_SOURCES) {
        let c = cx.c().get("LayoutShiftAttribution");
        let s = cx.new_obj(rt, c, ObjData::Plain)?;
        cx.slot_set(rt, s, "node", m.node)?;
        let previous = rect(cx, rt, m.previous)?;
        cx.slot_set(rt, s, "previousRect", previous)?;
        let current = rect(cx, rt, m.current)?;
        cx.slot_set(rt, s, "currentRect", current)?;
        sources.push(s);
    }
    let sources = frozen(cx, rt, &sources)?;
    let e = new_entry(cx, rt, "LayoutShift", "", "layout-shift", at, 0.0)?;
    number(cx, rt, e, "value", value)?;
    // Los movimientos en el medio segundo siguiente a una pulsacion son esperables.
    cx.slot_set(rt, e, "hadRecentInput", Value::boolean(last > 0.0 && at - last < 500.0))?;
    number(cx, rt, e, "lastInputTime", last)?;
    cx.slot_set(rt, e, "sources", sources)?;
    crate::entry::record(cx, rt, "layout-shift", e, true)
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

/// Un elemento citado en una entrada: `null` si ya no esta en el documento.
fn connected(k: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, c| {
        let v = cx.slot_get(rt, c.this, k)?;
        if !v.is_object() {
            return Ok(Value::NULL);
        }
        let on = get(cx, rt, v, "isConnected")?;
        Ok(if on.as_bool() == Some(true) { v } else { Value::NULL })
    }
}

/// Las clases de las entradas que no llevan nada mas que sus atributos.
pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let entry = reg.get("PerformanceEntry");
    Cls::new(cx, "VisibilityStateEntry").parent(entry).obj(rt, reg);
    // (clase, atributos en el orden de Chrome, atributo que cita un elemento)
    let shapes: [(&str, &[&str], Option<&str>); 6] = [
        ("PerformancePaintTiming", &["paintTime", "presentationTime"], None),
        ("PerformanceLongTaskTiming", &["attribution"], None),
        ("TaskAttributionTiming", &["containerType", "containerSrc", "containerId", "containerName"], None),
        ("PerformanceElementTiming", &["renderTime", "loadTime", "intersectionRect", "identifier", "naturalWidth", "naturalHeight", "url"], Some("element")),
        ("LargestContentfulPaint", &["renderTime", "loadTime", "size", "url"], Some("element")),
        ("LayoutShift", &["value", "hadRecentInput", "lastInputTime", "sources"], None),
    ];
    for (name, attributes, element) in shapes {
        let mut class = Cls::new(cx, name).parent(entry);
        let mut keys = BASE_KEYS.to_vec();
        keys.extend_from_slice(attributes);
        for k in attributes {
            class = class.getter(k, slot(k));
        }
        if let Some(k) = element {
            class = class.getter(k, connected(k)).getter("id", move |cx, rt, c| {
                let v = cx.slot_get(rt, c.this, k)?;
                if !v.is_object() {
                    return sv(rt, "");
                }
                get(cx, rt, v, "id")
            });
            keys.extend(["id", k]);
            if name == "PerformanceElementTiming" || name == "LargestContentfulPaint" {
                class = class.getter("paintTime", slot("paintTime")).getter("presentationTime", slot("presentationTime"));
                keys.extend(["paintTime", "presentationTime"]);
            }
        }
        class.method("toJSON", 0, move |cx, rt, c| crate::entry::json(cx, rt, c.this, &keys)).obj(rt, reg);
    }
    let mut source = Cls::new(cx, "LayoutShiftAttribution");
    for k in ["previousRect", "currentRect"] {
        source = source.getter(k, slot(k));
    }
    source
        .getter("node", connected("node"))
        .method("toJSON", 0, |cx, rt, c| crate::entry::json(cx, rt, c.this, &["node", "previousRect", "currentRect"]))
        .obj(rt, reg);
    Ok(())
}
