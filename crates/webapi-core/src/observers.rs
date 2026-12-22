//! `ResizeObserver` e `IntersectionObserver`. La geometria la da el
//! integrador; el disparo lo pide con [`crate::Window::run_resize_observers`] y
//! [`crate::Window::run_intersection_observers`] en "update the rendering".

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::host::Rect;
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value, ValueType};
use std::rc::Rc;

/// Vueltas maximas de `ResizeObserver` por fotograma.
pub const MAX_RESIZE_ROUNDS: u32 = 4;
/// Objetivos maximos por observador.
pub const MAX_TARGETS: usize = 1 << 16;

#[doc(hidden)] // interno de rsm-webapi
pub struct Target {
    pub node: NodeId,
    /// Ultimo tamano informado (Resize) o (indice de umbral, intersecta) (Intersection).
    pub last: (f64, f64),
    pub box_kind: u8,
}

#[doc(hidden)] // interno de rsm-webapi
pub struct ObsData {
    pub intersection: bool,
    pub targets: Vec<Target>,
    pub root: Option<NodeId>,
    pub margin: [String; 4],
    pub thresholds: Vec<f64>,
}

fn obs_of(cx: &Cx, rt: &Runtime, v: Value, intersection: bool) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Observer(o)) if o.intersection == intersection).then_some(d)
}
fn this_obs(cx: &Cx, rt: &mut Runtime, call: &CallInfo, intersection: bool) -> Res<u64> {
    match obs_of(cx, rt, call.this, intersection) {
        Some(d) => Ok(d),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// Lista global de observadores activos (los mantiene vivos mientras observan).
fn registry(cx: &Cx, rt: &mut Runtime) -> Res<Value> {
    let g = rt.global_object();
    cx.slot_obj(rt, g, "observers")
}
fn set_active(cx: &Cx, rt: &mut Runtime, v: Value, d: u64, active: bool) -> Res<()> {
    let r = registry(cx, rt)?;
    if active {
        define(cx, rt, r, &d.to_string(), v)
    } else {
        rt.delete_property(r, &d.to_string()).map_err(|e| cx.jerr(e))?;
        Ok(())
    }
}

fn observe(cx: &Cx, rt: &mut Runtime, call: &CallInfo, intersection: bool) -> HostResult {
    let d = this_obs(cx, rt, call, intersection)?;
    // Un elemento del documento en blanco de un marco no tiene caja (esos documentos no tienen
    // layout): su tamano sigue en 0x0, que es el de partida, asi que nunca hay nada que avisar.
    if !intersection && crate::transplant::is_foreign_element(cx, rt, call.arg(0)) {
        return UNDEF;
    }
    let Some(n) = cx.node_of(rt, call.arg(0)).filter(|&n| cx.doc().element(n).is_some()) else {
        return Err(cx.type_error(rt, "Failed to execute 'observe': parameter 1 is not of type 'Element'."));
    };
    let box_kind = if intersection {
        0
    } else {
        match dict_str(cx, rt, call.arg(1), "box")?.as_deref() {
            None | Some("content-box") => 0,
            Some("border-box") => 1,
            Some("device-pixel-content-box") => 2,
            Some(_) => return Err(cx.type_error(rt, "The provided value is not a valid enum value of type ResizeObserverBoxOptions.")),
        }
    };
    {
        let mut s = cx.s.borrow_mut();
        let Some(ObjData::Observer(o)) = s.objs.get_mut(d) else { return UNDEF };
        o.targets.retain(|t| t.node != n);
        if o.targets.len() >= MAX_TARGETS {
            drop(s);
            return Err(dom_err(cx, rt, "QuotaExceededError", "Too many observation targets."));
        }
        o.targets.push(Target { node: n, last: (-1.0, -1.0), box_kind });
    }
    let w = cx.wrap(rt, n)?;
    let t = cx.slot_obj(rt, call.this, "t")?;
    define(cx, rt, t, &n.index().to_string(), w)?;
    set_active(cx, rt, call.this, d, true)?;
    cx.page.borrow_mut().ev.observing = true;
    UNDEF
}
fn unobserve(cx: &Cx, rt: &mut Runtime, call: &CallInfo, intersection: bool) -> HostResult {
    let d = this_obs(cx, rt, call, intersection)?;
    if !intersection && crate::transplant::is_foreign_element(cx, rt, call.arg(0)) {
        return UNDEF;
    }
    let Some(n) = cx.node_of(rt, call.arg(0)) else {
        return Err(cx.type_error(rt, "Failed to execute 'unobserve': parameter 1 is not of type 'Element'."));
    };
    let empty = {
        let mut s = cx.s.borrow_mut();
        let Some(ObjData::Observer(o)) = s.objs.get_mut(d) else { return UNDEF };
        o.targets.retain(|t| t.node != n);
        o.targets.is_empty()
    };
    let t = cx.slot_obj(rt, call.this, "t")?;
    rt.delete_property(t, &n.index().to_string()).map_err(|e| cx.jerr(e))?;
    if empty {
        set_active(cx, rt, call.this, d, false)?;
    }
    UNDEF
}
fn disconnect(cx: &Cx, rt: &mut Runtime, call: &CallInfo, intersection: bool) -> HostResult {
    let d = this_obs(cx, rt, call, intersection)?;
    if let Some(ObjData::Observer(o)) = cx.s.borrow_mut().objs.get_mut(d) {
        o.targets.clear();
    }
    let n = cx.nobj(rt)?;
    cx.slot_set(rt, call.this, "t", n)?;
    let q = array(rt, &[])?;
    cx.slot_set(rt, call.this, "q", q)?;
    set_active(cx, rt, call.this, d, false)?;
    UNDEF
}

fn active_observers(cx: &Cx, rt: &mut Runtime, intersection: bool) -> Res<Vec<(Value, u64)>> {
    let r = registry(cx, rt)?;
    let keys = rt.own_property_names(r).map_err(|e| cx.jerr(e))?;
    let mut out = Vec::new();
    for k in keys {
        let v = get(cx, rt, r, &k)?;
        if let Some(d) = obs_of(cx, rt, v, intersection) {
            out.push((v, d));
        }
    }
    Ok(out)
}

fn size_obj(cx: &Cx, rt: &mut Runtime, inline: f64, block: f64) -> HostResult {
    let c = cx.c().get("ResizeObserverSize");
    let v = cx.new_obj(rt, c, ObjData::Plain)?;
    cx.slot_set(rt, v, "inlineSize", Value::number(inline))?;
    cx.slot_set(rt, v, "blockSize", Value::number(block))?;
    Ok(v)
}

/// Una pasada de `ResizeObserver`. Devuelve si quedaron cambios sin entregar.
fn resize_round(cx: &Cx, rt: &mut Runtime) -> Res<bool> {
    let list = active_observers(cx, rt, false)?;
    let mut any = false;
    for (ov, d) in list {
        let targets: Vec<(NodeId, (f64, f64), u8)> = match cx.s.borrow().objs.get(d) {
            Some(ObjData::Observer(o)) => o.targets.iter().map(|t| (t.node, t.last, t.box_kind)).collect(),
            _ => continue,
        };
        let mut entries = Vec::new();
        for (n, last, kind) in targets {
            if cx.doc().get(n).is_none() {
                continue;
            }
            let sizes = cx.with_host(|h, doc| h.box_sizes(doc, n)).unwrap_or_default();
            let cur = match kind {
                1 => sizes.border_box,
                2 => sizes.device_pixel_content_box,
                _ => sizes.content_box,
            };
            if cur == last {
                continue;
            }
            if let Some(ObjData::Observer(o)) = cx.s.borrow_mut().objs.get_mut(d)
                && let Some(t) = o.targets.iter_mut().find(|t| t.node == n)
            {
                t.last = cur;
            }
            let c = cx.c().get("ResizeObserverEntry");
            let e = cx.new_obj(rt, c, ObjData::Plain)?;
            let tw = cx.wrap(rt, n)?;
            cx.slot_set(rt, e, "target", tw)?;
            let cr = crate::geometry::dom_rect(cx, rt, sizes.content)?;
            cx.slot_set(rt, e, "contentRect", cr)?;
            for (k, s) in
                [("borderBoxSize", sizes.border_box), ("contentBoxSize", sizes.content_box), ("devicePixelContentBoxSize", sizes.device_pixel_content_box)]
            {
                let so = size_obj(cx, rt, s.0, s.1)?;
                let a = array(rt, &[so])?;
                let f = cx.misc(rt, "freeze");
                call(cx, rt, f, Value::UNDEFINED, &[a])?;
                cx.slot_set(rt, e, k, a)?;
            }
            entries.push(e);
        }
        if !entries.is_empty() {
            any = true;
            let a = array(rt, &entries)?;
            let cb = cx.slot_get(rt, ov, "cb")?;
            cx.invoke(rt, cb, ov, &[a, ov])?;
        }
    }
    Ok(any)
}

#[doc(hidden)] // interno de rsm-webapi
pub fn run_resize(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let mut rounds = 0;
    while resize_round(cx, rt)? {
        rounds += 1;
        if rounds >= MAX_RESIZE_ROUNDS {
            // Observadores que se realimentan: se corta y se avisa como los navegadores.
            let (ev, d) = crate::events::new_event(cx, rt, "ErrorEvent", "error", false, true)?;
            crate::events::with_event(cx, d, |e| {
                e.trusted = true;
                e.set_str("message", Some("ResizeObserver loop completed with undelivered notifications.".into()))
            });
            let g = rt.global_object();
            if crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d)? {
                cx.console(crate::host::ConsoleLevel::Error, "ResizeObserver loop completed with undelivered notifications.");
            }
            break;
        }
    }
    Ok(())
}

fn parse_margin(s: &str) -> Option<[String; 4]> {
    let parts: Vec<&str> = s.split_ascii_whitespace().collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    for p in &parts {
        let ok = p.strip_suffix("px").or_else(|| p.strip_suffix('%')).is_some_and(|n| n.parse::<f64>().is_ok()) || *p == "0";
        if !ok {
            return None;
        }
    }
    let g = |i: usize| parts[i].to_string();
    Some(match parts.len() {
        1 => [g(0), g(0), g(0), g(0)],
        2 => [g(0), g(1), g(0), g(1)],
        3 => [g(0), g(1), g(2), g(1)],
        _ => [g(0), g(1), g(2), g(3)],
    })
}
fn margin_px(m: &[String; 4], w: f64, h: f64) -> [f64; 4] {
    let one = |s: &str, base: f64| -> f64 {
        if let Some(p) = s.strip_suffix('%') { p.parse::<f64>().unwrap_or(0.0) * base / 100.0 } else { s.trim_end_matches("px").parse().unwrap_or(0.0) }
    };
    [one(&m[0], h), one(&m[1], w), one(&m[2], h), one(&m[3], w)]
}

#[doc(hidden)] // interno de rsm-webapi
pub fn run_intersection(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let list = active_observers(cx, rt, true)?;
    let now = crate::window_api::coarse_now(cx);
    for (ov, d) in list {
        let (targets, root, margin, thresholds) = match cx.s.borrow().objs.get(d) {
            Some(ObjData::Observer(o)) => (o.targets.iter().map(|t| (t.node, t.last)).collect::<Vec<_>>(), o.root, o.margin.clone(), o.thresholds.clone()),
            _ => continue,
        };
        // Los porcentajes de `rootMargin` se miden sobre la raiz; la implicita es el viewport sin
        // sus barras, como `clientWidth`.
        let base = match root {
            None => {
                let m = cx.with_host(|h, doc| h.scroll_metrics(doc, None));
                (m.client_width, m.client_height)
            }
            Some(_) => {
                let vp = cx.host().viewport();
                (vp.width, vp.height)
            }
        };
        let px = margin_px(&margin, base.0, base.1);
        let mut entries = Vec::new();
        for (n, last) in targets {
            if cx.doc().get(n).is_none() {
                continue;
            }
            let info = cx.with_host(|h, doc| h.intersection(doc, n, root, px)).unwrap_or_default();
            let area = |r: &Rect| r.width.max(0.0) * r.height.max(0.0);
            let ba = area(&info.bounding);
            let ratio = if ba > 0.0 {
                (area(&info.intersection) / ba).clamp(0.0, 1.0)
            } else if info.is_intersecting {
                1.0
            } else {
                0.0
            };
            let idx = thresholds.iter().filter(|&&t| ratio >= t && (t > 0.0 || info.is_intersecting)).count() as f64;
            let state = (idx, info.is_intersecting as u8 as f64);
            if state == last {
                continue;
            }
            if let Some(ObjData::Observer(o)) = cx.s.borrow_mut().objs.get_mut(d)
                && let Some(t) = o.targets.iter_mut().find(|t| t.node == n)
            {
                t.last = state;
            }
            let c = cx.c().get("IntersectionObserverEntry");
            let e = cx.new_obj(rt, c, ObjData::Plain)?;
            let tw = cx.wrap(rt, n)?;
            cx.slot_set(rt, e, "target", tw)?;
            cx.slot_set(rt, e, "time", Value::number(now))?;
            let rb = crate::geometry::dom_rect(cx, rt, info.root_bounds)?;
            cx.slot_set(rt, e, "rootBounds", rb)?;
            let bb = crate::geometry::dom_rect(cx, rt, info.bounding)?;
            cx.slot_set(rt, e, "boundingClientRect", bb)?;
            let ir = crate::geometry::dom_rect(cx, rt, info.intersection)?;
            cx.slot_set(rt, e, "intersectionRect", ir)?;
            cx.slot_set(rt, e, "isIntersecting", Value::boolean(info.is_intersecting))?;
            cx.slot_set(rt, e, "intersectionRatio", Value::number(ratio))?;
            entries.push(e);
        }
        if !entries.is_empty() {
            let q = cx.slot_get(rt, ov, "q")?;
            let mut all = if q.is_object() { list_from(cx, rt, q, 1 << 20)? } else { Vec::new() };
            all.extend(entries);
            let a = array(rt, &all)?;
            let empty = array(rt, &[])?;
            cx.slot_set(rt, ov, "q", empty)?;
            let cb = cx.slot_get(rt, ov, "cb")?;
            cx.invoke(rt, cb, ov, &[a, ov])?;
        }
    }
    Ok(())
}

fn slot_getter(k: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let v = cx.slot_get(rt, call.this, k)?;
        Ok(if v.is_undefined() { Value::NULL } else { v })
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "ResizeObserver")
        .ctor(|cx, rt, call| {
            if rt.type_of(call.arg(0)) != ValueType::Function {
                return Err(cx.type_error(rt, "Failed to construct 'ResizeObserver': The callback provided as parameter 1 is not a function."));
            }
            let c = cx.c().get("ResizeObserver");
            let v = cx.new_obj_for(
                rt,
                call,
                c,
                ObjData::Observer(Box::new(ObsData {
                    intersection: false,
                    targets: Vec::new(),
                    root: None,
                    margin: Default::default(),
                    thresholds: Vec::new(),
                })),
            )?;
            cx.slot_set(rt, v, "cb", call.arg(0))?;
            Ok(v)
        })
        .method("observe", 1, |cx, rt, call| observe(cx, rt, call, false))
        .method("unobserve", 1, |cx, rt, call| unobserve(cx, rt, call, false))
        .method("disconnect", 0, |cx, rt, call| disconnect(cx, rt, call, false))
        .obj(rt, reg);
    let mut e = Cls::new(cx, "ResizeObserverEntry");
    for k in ["target", "contentRect", "borderBoxSize", "contentBoxSize", "devicePixelContentBoxSize"] {
        e = e.getter(k, slot_getter(k));
    }
    e.obj(rt, reg);
    Cls::new(cx, "ResizeObserverSize").getter("inlineSize", slot_getter("inlineSize")).getter("blockSize", slot_getter("blockSize")).obj(rt, reg);
    Cls::new(cx, "IntersectionObserver")
        .ctor(|cx, rt, call| {
            if rt.type_of(call.arg(0)) != ValueType::Function {
                return Err(cx.type_error(rt, "Failed to construct 'IntersectionObserver': The callback provided as parameter 1 is not a function."));
            }
            let o = call.arg(1);
            let rootv = dict_get(cx, rt, o, "root")?;
            let root = if rootv.is_nullish() {
                None
            } else {
                match cx.node_of(rt, rootv) {
                    Some(n) => Some(n),
                    None => {
                        return Err(cx.type_error(rt, "Failed to construct 'IntersectionObserver': The provided value is not of type '(Document or Element)'."));
                    }
                }
            };
            let ms = dict_str(cx, rt, o, "rootMargin")?.unwrap_or_else(|| "0px".into());
            let Some(margin) = parse_margin(&ms) else {
                return Err(dom_err(cx, rt, "SyntaxError", "Failed to construct 'IntersectionObserver': rootMargin must be specified in pixels or percent."));
            };
            let tv = dict_get(cx, rt, o, "threshold")?;
            let mut thresholds = if tv.is_undefined() {
                vec![0.0]
            } else if tv.is_object() {
                let items = list_from(cx, rt, tv, 1 << 12)?;
                let mut v = Vec::new();
                for i in items {
                    v.push(to_num(cx, rt, i)?);
                }
                v
            } else {
                vec![to_num(cx, rt, tv)?]
            };
            if thresholds.iter().any(|t| !(0.0..=1.0).contains(t)) {
                return Err(cx.range_error(rt, "Failed to construct 'IntersectionObserver': Threshold values must be numbers between 0 and 1"));
            }
            if thresholds.is_empty() {
                thresholds.push(0.0);
            }
            thresholds.sort_by(f64::total_cmp);
            let c = cx.c().get("IntersectionObserver");
            let v = cx.new_obj_for(rt, call, c, ObjData::Observer(Box::new(ObsData { intersection: true, targets: Vec::new(), root, margin, thresholds })))?;
            cx.slot_set(rt, v, "cb", call.arg(0))?;
            cx.slot_set(rt, v, "root", if root.is_some() { rootv } else { Value::NULL })?;
            let q = array(rt, &[])?;
            cx.slot_set(rt, v, "q", q)?;
            Ok(v)
        })
        .getter("root", slot_getter("root"))
        .getter("rootMargin", |cx, rt, call| {
            let d = this_obs(cx, rt, call, true)?;
            let m = match cx.s.borrow().objs.get(d) {
                Some(ObjData::Observer(o)) => o.margin.join(" "),
                _ => String::new(),
            };
            let m = m.split(' ').map(|p| if p == "0" { "0px" } else { p }).collect::<Vec<_>>().join(" ");
            sv(rt, &m)
        })
        .getter("thresholds", |cx, rt, call| {
            let d = this_obs(cx, rt, call, true)?;
            let t: Vec<f64> = match cx.s.borrow().objs.get(d) {
                Some(ObjData::Observer(o)) => o.thresholds.clone(),
                _ => Vec::new(),
            };
            let vals: Vec<Value> = t.into_iter().map(Value::number).collect();
            let a = array(rt, &vals)?;
            let f = cx.misc(rt, "freeze");
            call_fn(cx, rt, f, a)
        })
        .method("observe", 1, |cx, rt, call| observe(cx, rt, call, true))
        .method("unobserve", 1, |cx, rt, call| unobserve(cx, rt, call, true))
        .method("disconnect", 0, |cx, rt, call| disconnect(cx, rt, call, true))
        .method("takeRecords", 0, |cx, rt, call| {
            this_obs(cx, rt, call, true)?;
            let q = cx.slot_get(rt, call.this, "q")?;
            let empty = array(rt, &[])?;
            cx.slot_set(rt, call.this, "q", empty)?;
            Ok(if q.is_object() { q } else { array(rt, &[])? })
        })
        .obj(rt, reg);
    let mut ie = Cls::new(cx, "IntersectionObserverEntry");
    for k in ["target", "time", "rootBounds", "boundingClientRect", "intersectionRect", "isIntersecting", "intersectionRatio"] {
        ie = ie.getter(k, slot_getter(k));
    }
    ie.obj(rt, reg);
    Ok(())
}

fn call_fn(cx: &Cx, rt: &mut Runtime, f: Value, a: Value) -> HostResult {
    call(cx, rt, f, Value::UNDEFINED, &[a])
}
