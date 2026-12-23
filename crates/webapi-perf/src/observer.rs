//! `PerformanceObserver` y `PerformanceObserverEntryList`, como los define Performance Timeline:
//! los registros por `entryTypes` o por `type` (con `buffered` y `durationThreshold`), la entrega
//! en una tarea y la cuenta de entradas perdidas.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

/// Observadores de rendimiento activos como maximo.
pub const MAX_PERF_OBSERVERS: usize = 1024;

/// Lo que se puede observar, en orden alfabetico (`supportedEntryTypes`). Solo lo que de verdad
/// se mide.
const ENTRY_TYPES: &[&str] = &[
    "element",
    "event",
    "first-input",
    "largest-contentful-paint",
    "layout-shift",
    "longtask",
    "mark",
    "measure",
    "navigation",
    "paint",
    "resource",
    "visibility-state",
];
/// Los de un worker.
const WORKER_TYPES: &[&str] = &["mark", "measure", "resource"];
/// Los que ademas estan en la linea de tiempo (`getEntries`); el resto solo llega a los
/// observadores.
const TIMELINE: &[&str] = &["first-input", "mark", "measure", "navigation", "paint", "resource", "visibility-state"];
/// `durationThreshold` de `event` sin pedir otro, y el menor que se admite.
pub(crate) const DEFAULT_THRESHOLD: f64 = 104.0;
const MIN_THRESHOLD: f64 = 16.0;

fn perf_list(cx: &Cx, rt: &mut Runtime) -> Res<Value> {
    let g = rt.global_object();
    cx.slot_obj(rt, g, "perfObservers")
}

fn types_of(cx: &Cx, rt: &mut Runtime, o: Value) -> Res<Vec<String>> {
    let types = cx.slot_get(rt, o, "types")?;
    Ok(to_str(cx, rt, types)?.split(',').filter(|s| !s.is_empty()).map(String::from).collect())
}

/// Una entrada de evento que no llega al `durationThreshold` del observador no es para el.
fn wanted(cx: &Cx, rt: &mut Runtime, o: Value, ty: &str, entry: Value) -> Res<bool> {
    if ty != "event" {
        return Ok(true);
    }
    let threshold = cx.slot_get(rt, o, "threshold")?.as_number().unwrap_or(DEFAULT_THRESHOLD);
    Ok(cx.slot_get(rt, entry, "duration")?.as_number().unwrap_or(0.0) >= threshold)
}

fn append(cx: &Cx, rt: &mut Runtime, o: Value, entry: Value) -> Res<()> {
    let buf = cx.slot_get(rt, o, "buffer")?;
    let n = get(cx, rt, buf, "length")?.as_number().unwrap_or(0.0) as u32;
    if n < 1 << 16 {
        rt.define_property(buf, &n.to_string(), entry, true).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

/// Deja pedida la tarea que entrega lo acumulado.
fn schedule(cx: &Cx) {
    if !cx.ex.observer_task.replace(true) {
        crate::eventloop::queue_task(cx, Box::new(deliver));
    }
}

/// Se anadio una entrada de rendimiento: la reciben los observadores de su tipo.
pub(crate) fn perf_notify(cx: &Cx, rt: &mut Runtime, entry: Value) -> Res<()> {
    let list = perf_list(cx, rt)?;
    let keys = rt.own_property_names(list).map_err(|e| cx.jerr(e))?;
    if keys.is_empty() {
        return Ok(());
    }
    let ty = cx.slot_get(rt, entry, "entryType")?;
    let ty = to_str(cx, rt, ty)?;
    let mut any = false;
    for k in keys {
        let o = get(cx, rt, list, &k)?;
        if types_of(cx, rt, o)?.contains(&ty) && wanted(cx, rt, o, &ty, entry)? {
            append(cx, rt, o, entry)?;
            any = true;
        }
    }
    if any {
        schedule(cx);
    }
    Ok(())
}

/// Las entradas, por su `startTime`.
fn sorted(cx: &Cx, rt: &mut Runtime, entries: Vec<Value>) -> Res<Vec<Value>> {
    let mut keyed = Vec::with_capacity(entries.len());
    for e in entries {
        keyed.push((cx.slot_get(rt, e, "startTime")?.as_number().unwrap_or(0.0), e));
    }
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(keyed.into_iter().map(|k| k.1).collect())
}

fn deliver(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    cx.ex.observer_task.set(false);
    let list = perf_list(cx, rt)?;
    let keys = rt.own_property_names(list).map_err(|e| cx.jerr(e))?;
    for k in keys {
        // Un observador anterior pudo desconectar a este.
        let o = get(cx, rt, list, &k)?;
        if !o.is_object() {
            continue;
        }
        let buf = cx.slot_get(rt, o, "buffer")?;
        if get(cx, rt, buf, "length")?.as_number().unwrap_or(0.0) == 0.0 {
            continue;
        }
        let empty = rt.array(&[])?;
        cx.slot_set(rt, o, "buffer", empty)?;
        let entries = own_list(cx, rt, buf)?;
        let entries = sorted(cx, rt, entries)?;
        let entries = rt.array(&entries)?;
        let entries = entry_list(cx, rt, entries)?;
        // El tercer argumento solo lleva la cuenta de perdidas en la primera entrega tras
        // `observe()`.
        let options = rt.object();
        if cx.slot_get(rt, o, "tellDropped")?.as_bool() == Some(true) {
            cx.slot_set(rt, o, "tellDropped", Value::FALSE)?;
            let mut lost = 0.0;
            for t in types_of(cx, rt, o)? {
                lost += crate::entry::dropped(cx, rt, &t)?;
            }
            define(cx, rt, options, "droppedEntriesCount", Value::number(lost))?;
        }
        let cb = cx.slot_get(rt, o, "callback")?;
        cx.invoke(rt, cb, o, &[entries, o, options])?;
    }
    Ok(())
}

fn entry_list(cx: &Cx, rt: &mut Runtime, arr: Value) -> HostResult {
    let c = cx.c().get("PerformanceObserverEntryList");
    let v = cx.new_obj(rt, c, ObjData::Plain)?;
    cx.slot_set(rt, v, "list", arr)?;
    Ok(v)
}

fn list_filter(cx: &Cx, rt: &mut Runtime, c: &CallInfo, by_name: bool, by_type: bool) -> HostResult {
    let arr = cx.slot_get(rt, c.this, "list")?;
    if !arr.is_object() {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    let name = if by_name { Some(arg_str(cx, rt, c, 0)?) } else { None };
    let ty = if by_type {
        Some(arg_str(cx, rt, c, 0)?)
    } else if by_name {
        opt_str(cx, rt, c.arg(1))?
    } else {
        None
    };
    let items = own_list(cx, rt, arr)?;
    let mut out = Vec::new();
    for e in items {
        let en = cx.slot_get(rt, e, "name")?;
        let et = cx.slot_get(rt, e, "entryType")?;
        if name.as_ref().is_some_and(|n| to_str(cx, rt, en).is_ok_and(|x| &x != n)) {
            continue;
        }
        if ty.as_ref().is_some_and(|t| to_str(cx, rt, et).is_ok_and(|x| &x != t)) {
            continue;
        }
        out.push(e);
    }
    Ok(rt.array(&out)?)
}

/// El mensaje de Chrome al llamar a un constructor sin `new`.
pub(crate) fn needs_new(class: &str) -> String {
    format!("Failed to construct '{class}': Please use the 'new' operator, this DOM object constructor cannot be called as a function.")
}

fn observer_ctor(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    if c.new_target.is_none() {
        return Err(cx.type_error(rt, &needs_new("PerformanceObserver")));
    }
    if c.args.is_empty() {
        return Err(cx.type_error(rt, "Failed to construct 'PerformanceObserver': 1 argument required, but only 0 present."));
    }
    if !is_callable(rt, c.arg(0)) {
        return Err(cx.type_error(rt, "Failed to construct 'PerformanceObserver': The callback provided as parameter 1 is not a function."));
    }
    let class = cx.c().get("PerformanceObserver");
    let o = cx.new_obj_for(rt, c, class, ObjData::Plain)?;
    cx.slot_set(rt, o, "callback", c.arg(0))?;
    let b = rt.array(&[])?;
    cx.slot_set(rt, o, "buffer", b)?;
    crate::entry::text(cx, rt, o, "types", "")?;
    Ok(o)
}

/// Lo que ya paso de `ty`, para un registro con `buffered`.
fn past(cx: &Cx, rt: &mut Runtime, ty: &str) -> Res<Vec<Value>> {
    if !TIMELINE.contains(&ty) {
        return crate::entry::buffered(cx, rt, ty);
    }
    let mut out = Vec::new();
    let all = crate::timeline::all_entries(cx, rt)?;
    for e in own_list(cx, rt, all)? {
        let et = cx.slot_get(rt, e, "entryType")?;
        if to_str(cx, rt, et)? == ty {
            out.push(e);
        }
    }
    Ok(out)
}

fn observe(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let Some(key) = cx.obj_data(rt, c.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
    const WHAT: &str = "Failed to execute 'observe' on 'PerformanceObserver':";
    let opts = c.arg(0);
    let many = dict_get(cx, rt, opts, "entryTypes")?;
    let one = dict_str(cx, rt, opts, "type")?;
    let by_type = match (many.is_undefined(), &one) {
        (true, None) => return Err(cx.type_error(rt, &format!("{WHAT} An observe() call must include either entryTypes or type arguments."))),
        (false, Some(_)) => return Err(cx.type_error(rt, &format!("{WHAT} An observe() call must not include both entryTypes and type arguments."))),
        (_, t) => t.is_some(),
    };
    let mode = cx.slot_get(rt, c.this, "byType")?.as_bool();
    if mode.is_some_and(|m| m != by_type) {
        let (had, asked) = if by_type { ("entryTypes", "type") } else { ("type", "entryTypes") };
        let msg = if had == "type" {
            format!("{WHAT} This PerformanceObserver has performed observe({{type:...}}, therefore it cannot perform observe({{{asked}:...}})")
        } else {
            format!("{WHAT} This observer has performed observe({{entryTypes:...}}, therefore it cannot perform observe({{type:...}})")
        };
        return Err(dom_err(cx, rt, "InvalidModificationError", &msg));
    }
    cx.slot_set(rt, c.this, "byType", Value::from(by_type))?;
    let mut types = match one {
        Some(t) => vec![t],
        None => {
            let mut v = Vec::new();
            for t in list_from(cx, rt, many, 64)? {
                v.push(to_str(cx, rt, t)?);
            }
            v
        }
    };
    let supported = if rsm_webapi_core::worker::is_worker(cx) { WORKER_TYPES } else { ENTRY_TYPES };
    types.retain(|t| supported.contains(&t.as_str()));
    types.dedup();
    if types.is_empty() {
        return UNDEF;
    }
    let buffered = by_type && dict_bool(cx, rt, opts, "buffered", false)?;
    if by_type {
        // Cada `type` se suma a los que ya habia.
        let mut all = types_of(cx, rt, c.this)?;
        if !all.contains(&types[0]) {
            all.push(types[0].clone());
        }
        crate::entry::text(cx, rt, c.this, "types", &all.join(","))?;
        if types[0] == "event" {
            let t = dict_num(cx, rt, opts, "durationThreshold")?.map_or(DEFAULT_THRESHOLD, |t| t.max(MIN_THRESHOLD));
            crate::entry::number(cx, rt, c.this, "threshold", t)?;
        }
    } else {
        // `entryTypes` sustituye a lo anterior.
        crate::entry::text(cx, rt, c.this, "types", &types.join(","))?;
    }
    let list = perf_list(cx, rt)?;
    let name = format!("o{key}");
    if !get(cx, rt, list, &name)?.is_object() && rt.own_property_names(list).map_err(|e| cx.jerr(e))?.len() >= MAX_PERF_OBSERVERS {
        return Err(cx.range_error(rt, "Too many performance observers."));
    }
    define(cx, rt, list, &name, c.this)?;
    cx.slot_set(rt, c.this, "tellDropped", Value::TRUE)?;
    if buffered {
        let mut any = false;
        for e in past(cx, rt, &types[0])? {
            if wanted(cx, rt, c.this, &types[0], e)? {
                append(cx, rt, c.this, e)?;
                any = true;
            }
        }
        if any {
            schedule(cx);
        }
    }
    UNDEF
}

fn disconnect(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let Some(key) = cx.obj_data(rt, c.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
    let list = perf_list(cx, rt)?;
    rt.delete_property(list, &format!("o{key}")).map_err(|e| cx.jerr(e))?;
    let b = rt.array(&[])?;
    cx.slot_set(rt, c.this, "buffer", b)?;
    crate::entry::text(cx, rt, c.this, "types", "")?;
    UNDEF
}

fn supported_types(cx: &Cx, rt: &mut Runtime, po: Value, list: &[&str]) -> Res<()> {
    let types: Vec<Value> = list.iter().map(|t| rt.string(t)).collect::<Result<_, _>>()?;
    let arr = rt.array(&types)?;
    let fr = cx.misc(rt, "freeze");
    let arr = call(cx, rt, fr, Value::UNDEFINED, &[arr])?;
    let keep = rt.root(arr);
    rt.define_getter(po, "supportedEntryTypes", move |rt, _| Ok(keep.get(rt))).map_err(|e| cx.jerr(e))
}

/// En un worker se puede observar menos, y `performance` no habla de la navegacion ni del
/// usuario, como en Chrome (se sabe que es un worker despues de registrar las clases).
pub fn for_worker(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let g = rt.global_object();
    let po = get(cx, rt, g, "PerformanceObserver")?;
    if po.is_object() {
        supported_types(cx, rt, po, WORKER_TYPES)?;
    }
    let perf = get(cx, rt, g, "Performance")?;
    if perf.is_object() {
        let proto = get(cx, rt, perf, "prototype")?;
        for name in ["timing", "navigation", "eventCounts", "interactionCount"] {
            rt.delete_property(proto, name).map_err(|e| cx.jerr(e))?;
        }
    }
    Ok(())
}

/// Las dos clases del observador.
pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let mut po = Cls::new(cx, "PerformanceObserver").ctor(observer_ctor).method("disconnect", 0, disconnect).method("observe", 0, observe).method(
        "takeRecords",
        0,
        |cx, rt, c| {
            let buf = cx.slot_get(rt, c.this, "buffer")?;
            if !buf.is_object() {
                return Err(cx.type_error(rt, "Illegal invocation"));
            }
            let b = rt.array(&[])?;
            cx.slot_set(rt, c.this, "buffer", b)?;
            Ok(buf)
        },
    );
    po.b = po.b.constructor_length(1);
    let po_id = po.obj(rt, reg);
    let po = rt.class_constructor(po_id);
    supported_types(cx, rt, po, ENTRY_TYPES)?;
    Cls::new(cx, "PerformanceObserverEntryList")
        .method("getEntries", 0, |cx, rt, c| list_filter(cx, rt, c, false, false))
        .method("getEntriesByName", 1, |cx, rt, c| list_filter(cx, rt, c, true, false))
        .method("getEntriesByType", 1, |cx, rt, c| list_filter(cx, rt, c, false, true))
        .obj(rt, reg);
    Ok(())
}
