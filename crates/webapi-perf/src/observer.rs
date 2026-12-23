//! `PerformanceObserver` y las entradas de navegacion.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};

/// Observadores de rendimiento activos como maximo.
pub const MAX_PERF_OBSERVERS: usize = 1024;
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::window_api::coarse;
use rsm_webapi_host::host::BodyTiming;
use std::rc::Rc;

// ---- rendimiento ----

fn perf_list(cx: &Cx, rt: &mut Runtime) -> Res<Value> {
    let g = rt.global_object();
    cx.slot_obj(rt, g, "perfObservers")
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
    for k in keys {
        let o = get(cx, rt, list, &k)?;
        let types = cx.slot_get(rt, o, "types")?;
        let types = to_str(cx, rt, types)?;
        if !types.split(',').any(|t| t == ty) {
            continue;
        }
        let buf = cx.slot_get(rt, o, "buffer")?;
        let n = get(cx, rt, buf, "length")?.as_number().unwrap_or(0.0) as u32;
        if n < 1 << 16 {
            rt.define_property(buf, &n.to_string(), entry, true).map_err(|e| cx.jerr(e))?;
        }
    }
    if !cx.ex.observer_task.replace(true) {
        let f = cx.misc(rt, "perfDeliver");
        rt.enqueue_microtask(f);
    }
    Ok(())
}

fn deliver(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    cx.ex.observer_task.set(false);
    let list = perf_list(cx, rt)?;
    let keys = rt.own_property_names(list).map_err(|e| cx.jerr(e))?;
    for k in keys {
        let o = get(cx, rt, list, &k)?;
        let buf = cx.slot_get(rt, o, "buffer")?;
        let n = get(cx, rt, buf, "length")?.as_number().unwrap_or(0.0);
        if n == 0.0 {
            continue;
        }
        let empty = rt.array(&[])?;
        cx.slot_set(rt, o, "buffer", empty)?;
        let entries = entry_list(cx, rt, buf)?;
        let cb = cx.slot_get(rt, o, "callback")?;
        cx.invoke(rt, cb, o, &[entries, o])?;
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
    let items = list_from(cx, rt, arr, 1 << 16)?;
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

const ENTRY_TYPES: &[&str] = &["mark", "measure", "navigation", "resource"];

fn observer_ctor(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    if c.new_target.is_none() {
        return Err(cx.type_error(rt, "Failed to construct 'PerformanceObserver': Please use the 'new' operator."));
    }
    if !is_callable(rt, c.arg(0)) {
        return Err(cx.type_error(rt, "Failed to construct 'PerformanceObserver': The callback provided as parameter 1 is not a function."));
    }
    let class = cx.c().get("PerformanceObserver");
    let o = cx.new_obj_for(rt, c, class, ObjData::Plain)?;
    cx.slot_set(rt, o, "callback", c.arg(0))?;
    let b = rt.array(&[])?;
    cx.slot_set(rt, o, "buffer", b)?;
    let t = rt.string("")?;
    cx.slot_set(rt, o, "types", t)?;
    Ok(o)
}

fn observe(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let Some(key) = cx.obj_data(rt, c.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
    let opts = c.arg(0);
    let list_v = dict_get(cx, rt, opts, "entryTypes")?;
    let ty = dict_str(cx, rt, opts, "type")?;
    let buffered = dict_bool(cx, rt, opts, "buffered", false)?;
    let mut types: Vec<String> = Vec::new();
    match (list_v.is_undefined(), ty) {
        (false, None) => {
            for v in list_from(cx, rt, list_v, 64)? {
                types.push(to_str(cx, rt, v)?);
            }
        }
        (true, Some(t)) => types.push(t),
        _ => return Err(cx.type_error(rt, "Failed to execute 'observe' on 'PerformanceObserver': An observe() call must include either entryTypes or type.")),
    }
    types.retain(|t| ENTRY_TYPES.contains(&t.as_str()));
    if types.is_empty() {
        return UNDEF;
    }
    let old = cx.slot_get(rt, c.this, "types")?;
    let mut all: Vec<String> = to_str(cx, rt, old)?.split(',').filter(|s| !s.is_empty()).map(String::from).collect();
    for t in &types {
        if !all.contains(t) {
            all.push(t.clone());
        }
    }
    let joined = rt.string(&all.join(","))?;
    cx.slot_set(rt, c.this, "types", joined)?;
    let list = perf_list(cx, rt)?;
    if rt.own_property_names(list).map_err(|e| cx.jerr(e))?.len() >= MAX_PERF_OBSERVERS {
        return Err(cx.range_error(rt, "Too many performance observers."));
    }
    define(cx, rt, list, &format!("o{key}"), c.this)?;
    if buffered {
        let entries = cx.misc(rt, "perfAll");
        let all_entries = call(cx, rt, entries, Value::UNDEFINED, &[])?;
        for e in list_from(cx, rt, all_entries, 1 << 16)? {
            let et = cx.slot_get(rt, e, "entryType")?;
            if types.contains(&to_str(cx, rt, et)?) {
                let buf = cx.slot_get(rt, c.this, "buffer")?;
                let n = get(cx, rt, buf, "length")?.as_number().unwrap_or(0.0) as u32;
                rt.define_property(buf, &n.to_string(), e, true).map_err(|e| cx.jerr(e))?;
            }
        }
        if !cx.ex.observer_task.replace(true) {
            let f = cx.misc(rt, "perfDeliver");
            rt.enqueue_microtask(f);
        }
    }
    UNDEF
}

// ---- entrada de navegacion ----

/// Miembros de `PerformanceResourceTiming` que no se miden.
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

pub(crate) fn nav_entry(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "navEntry")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("PerformanceNavigationTiming");
    let v = cx.new_obj(rt, c, ObjData::Plain)?;
    let url = cx.page.borrow().url.as_str().to_string();
    let n = rt.string(&url)?;
    cx.slot_set(rt, v, "name", n)?;
    let t = rt.string("navigation")?;
    cx.slot_set(rt, v, "entryType", t)?;
    cx.slot_set(rt, v, "startTime", Value::number(0.0))?;
    cx.slot_set(rt, v, "detail", Value::NULL)?;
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
        let proto = rt.string(&n.response.next_hop_protocol)?;
        cx.slot_set(rt, entry, "nextHopProtocol", proto)?;
        let delivery = rt.string(if n.response.from_cache { "cache" } else { "" })?;
        cx.slot_set(rt, entry, "deliveryType", delivery)?;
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

/// `toJSON` de `PerformanceResourceTiming` (y de la entrada de navegacion): todos sus atributos.
fn resource_json(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let o = rt.object();
    let mut keys = vec!["name", "entryType", "startTime", "duration", "initiatorType", "nextHopProtocol", "deliveryType", "workerStart"];
    keys.extend(crate::resource::MARK_NAMES);
    keys.extend(["responseEnd", "transferSize", "encodedBodySize", "decodedBodySize", "responseStatus", "renderBlockingStatus"]);
    for k in keys {
        let v = get(cx, rt, c.this, k)?;
        define(cx, rt, o, k, v)?;
    }
    Ok(o)
}

fn timing(f: fn(&Cx) -> f64) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, _, _| num(f(cx))
}

/// `PerformanceObserver` y las entradas (en el punto del registro donde estaban en el nucleo).
pub fn register_observers(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let po_id = Cls::new(cx, "PerformanceObserver")
        .ctor(observer_ctor)
        .method("observe", 1, observe)
        .method("disconnect", 0, |cx, rt, c| {
            let Some(key) = cx.obj_data(rt, c.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let list = perf_list(cx, rt)?;
            rt.delete_property(list, &format!("o{key}")).map_err(|e| cx.jerr(e))?;
            let b = rt.array(&[])?;
            cx.slot_set(rt, c.this, "buffer", b)?;
            let t = rt.string("")?;
            cx.slot_set(rt, c.this, "types", t)?;
            UNDEF
        })
        .method("takeRecords", 0, |cx, rt, c| {
            let buf = cx.slot_get(rt, c.this, "buffer")?;
            if !buf.is_object() {
                return Err(cx.type_error(rt, "Illegal invocation"));
            }
            let b = rt.array(&[])?;
            cx.slot_set(rt, c.this, "buffer", b)?;
            Ok(buf)
        })
        .obj(rt, reg);
    let po = rt.class_constructor(po_id);
    let types: Vec<Value> = ENTRY_TYPES.iter().map(|t| rt.string(t)).collect::<Result<_, _>>()?;
    let arr = rt.array(&types)?;
    let fr = cx.misc(rt, "freeze");
    let arr = call(cx, rt, fr, Value::UNDEFINED, &[arr])?;
    rt.define_property(po, "supportedEntryTypes", arr, false).map_err(|e| cx.jerr(e))?;
    Cls::new(cx, "PerformanceObserverEntryList")
        .method("getEntries", 0, |cx, rt, c| list_filter(cx, rt, c, false, false))
        .method("getEntriesByType", 1, |cx, rt, c| list_filter(cx, rt, c, false, true))
        .method("getEntriesByName", 1, |cx, rt, c| list_filter(cx, rt, c, true, false))
        .obj(rt, reg);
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
        .method("toJSON", 0, resource_json)
        .getter("serverTiming", |cx, rt, _| {
            let a = rt.array(&[])?;
            let fr = cx.misc(rt, "freeze");
            call(cx, rt, fr, Value::UNDEFINED, &[a])
        });
    for name in RESOURCE_ZERO {
        res = res.getter(name, move |cx, rt, c| own_or(cx, rt, c, name, |_| num(0.0)));
    }
    let res = res.obj(rt, reg);
    Cls::new(cx, "PerformanceNavigationTiming")
        .parent(res)
        .getter("type", |_, rt, _| sv(rt, "navigate"))
        .getter("redirectCount", |_, _, _| num(0.0))
        .getter("duration", timing(|cx| cx.ex.complete.get()))
        .getter("domInteractive", timing(|cx| cx.ex.interactive.get()))
        .getter("domContentLoadedEventStart", timing(|cx| cx.ex.interactive.get()))
        .getter("domContentLoadedEventEnd", timing(|cx| cx.ex.interactive.get()))
        .getter("domComplete", timing(|cx| cx.ex.complete.get()))
        .getter("loadEventStart", timing(|cx| cx.ex.complete.get()))
        .getter("loadEventEnd", timing(|cx| cx.ex.complete.get()))
        .getter("unloadEventStart", |_, _, _| num(0.0))
        .getter("unloadEventEnd", |_, _, _| num(0.0))
        .obj(rt, reg);
    Ok(())
}

/// Ayudantes del observador en la ventana.
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let c1 = cx.clone();
    let deliver_fn = rt.new_function("", 0, move |rt, _| {
        deliver(&c1, rt)?;
        UNDEF
    });
    cx.set_misc(rt, "perfDeliver", deliver_fn);
    let c2 = cx.clone();
    let all = rt.new_function("", 0, move |rt, _| crate::timeline::all_entries(&c2, rt));
    cx.set_misc(rt, "perfAll", all);
    Ok(())
}
