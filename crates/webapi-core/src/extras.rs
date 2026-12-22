//! API pequenas que los sitios esperan: elementos con nombre como propiedades de la
//! ventana, `PerformanceObserver` y la entrada de navegacion, `document.fonts`,
//! `navigator.sendBeacon` y `visualViewport`.
//!
//! Contra la huella digital: `visualViewport` da lo mismo que `innerWidth`/`innerHeight`
//! (escala 1) y `document.fonts` no enumera fuentes.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::events::{self, Tgt};
use crate::host::{Destination, FetchRequest};
use crate::obj::ObjData;
use rsm_dom::{Namespace, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// Bytes maximos de un `sendBeacon`.
pub const MAX_BEACON_BYTES: usize = 64 << 10;

#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Extras {
    /// Selectores ya analizados por `matches`, `closest` y `querySelector*` (las bibliotecas
    /// repiten los mismos miles de veces). Se vacia entera al llenarse.
    pub selectors: RefCell<HashMap<Box<str>, Option<rsm_css::SelectorList>>>,
    /// Acceso por nombre en la ventana, valido para una version del documento.
    named: RefCell<Named>,
    /// Instantes (ms desde el origen) en que el documento paso a `interactive` y a `complete`.
    pub interactive: Cell<f64>,
    pub complete: Cell<f64>,
    /// Hay una entrega a los `PerformanceObserver` encolada (la lleva `rsm-webapi-perf`).
    pub observer_task: Cell<bool>,
}

// ---- elementos con nombre en la ventana ----

/// Pocas busquedas sueltas por version antes de indexar el documento entero.
const NAMED_SINGLE: usize = 8;

#[derive(Default)]
pub(crate) struct Named {
    version: u64,
    /// Ya se indexo todo el documento en esta version.
    full: bool,
    /// Indice nombre -> elemento; aparte, los marcos por su nombre, que van antes.
    ids: HashMap<Box<str>, NodeId>,
    frames: HashMap<Box<str>, NodeId>,
    /// Respuestas sueltas de esta version, antes de indexar. Las paginas que cambian el DOM sin
    /// parar y preguntan por unos pocos globales que no existen (YouTube) no recorren el documento
    /// entero creando el indice tras cada cambio.
    single: HashMap<Box<str>, Option<(NodeId, bool)>>,
}

/// Lo que da el acceso por nombre buscando solo `name`: el primer marco con ese nombre o, si no
/// hay, el primer elemento con ese `id` (o ese `name`, si es de los que lo admiten).
fn named_scan(d: &rsm_dom::Document, name: &str) -> Option<(NodeId, bool)> {
    let mut first = None;
    for n in d.descendants(d.root()) {
        let Some(e) = d.element(n) else { continue };
        if crate::frames::hosts_frame(e) && e.attr("name") == Some(name) {
            return Some((n, true));
        }
        if first.is_none() {
            let named = e.namespace == Namespace::Html && matches!(&*e.name.as_str(), "embed" | "form" | "img" | "object");
            if e.id() == Some(name) || named && e.attr("name") == Some(name) {
                first = Some(n);
            }
        }
    }
    first.map(|n| (n, false))
}

/// Elemento con ese nombre en la ventana; `true` si es un marco (cuenta su ventana, no el elemento).
fn named_element(cx: &Cx, name: &str) -> Option<(NodeId, bool)> {
    if name.is_empty() || name.len() > 1024 {
        return None;
    }
    let d = cx.doc.try_borrow().ok()?;
    let d = d.get();
    let mut cache = cx.ex.named.try_borrow_mut().ok()?;
    if cache.version != d.version() || cache.version == 0 {
        cache.version = d.version();
        cache.full = false;
        cache.ids.clear();
        cache.frames.clear();
        cache.single.clear();
    }
    if !cache.full {
        if let Some(r) = cache.single.get(name) {
            return *r;
        }
        if cache.single.len() < NAMED_SINGLE {
            let r = named_scan(d, name);
            cache.single.insert(name.into(), r);
            return r;
        }
        cache.full = true;
        for n in d.descendants(d.root()) {
            let Some(e) = d.element(n) else { continue };
            if crate::frames::hosts_frame(e)
                && let Some(nm) = e.attr("name").filter(|v| !v.is_empty())
                && !cache.frames.contains_key(nm)
                && cache.frames.len() < crate::limits::MAX_FRAMES
            {
                cache.frames.insert(nm.into(), n);
            }
            if let Some(id) = e.id()
                && !cache.ids.contains_key(id)
                && cache.ids.len() < 1 << 20
            {
                cache.ids.insert(id.into(), n);
            }
            let named = e.namespace == Namespace::Html && matches!(&*e.name.as_str(), "embed" | "form" | "img" | "object");
            if named
                && let Some(nm) = e.attr("name").filter(|v| !v.is_empty())
                && !cache.ids.contains_key(nm)
                && cache.ids.len() < 1 << 20
            {
                cache.ids.insert(nm.into(), n);
            }
        }
    }
    if let Some(&n) = cache.frames.get(name) {
        return Some((n, true));
    }
    cache.ids.get(name).map(|&n| (n, false))
}

fn round(v: f64) -> f64 {
    // La misma resolucion que `performance.now()`.
    (v * 10.0).round() / 10.0
}

// ---- document.fonts ----

fn fonts_obj(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "fontSet")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("FontFaceSet");
    let v = cx.new_obj(rt, c, ObjData::Plain)?;
    let p = rt.create_promise();
    if cx.page.borrow().ready_state == "complete" {
        rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e))?;
    }
    cx.slot_set(rt, v, "ready", p)?;
    cx.slot_set(rt, g, "fontSet", v)?;
    Ok(v)
}

/// El documento termino de cargar: `document.fonts.ready` se cumple.
#[doc(hidden)] // interno de rsm-webapi
pub fn on_load(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    cx.ex.complete.set(round(cx.now()));
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "fontSet")?;
    if !v.is_object() {
        return Ok(());
    }
    let p = cx.slot_get(rt, v, "ready")?;
    if rt.promise_state(p).is_none() {
        rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e))?;
        let t = events::target_of(cx, rt, v)?;
        let (ev, d) = events::new_event(cx, rt, "Event", "loadingdone", false, false)?;
        events::dispatch(cx, rt, t, v, ev, d)?;
    }
    Ok(())
}

/// El documento paso a `interactive`.
#[doc(hidden)] // interno de rsm-webapi
pub fn on_interactive(cx: &Cx) {
    cx.ex.interactive.set(round(cx.now()));
}

// ---- sendBeacon ----

fn send_beacon(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    need(cx, rt, c, 1, "sendBeacon")?;
    let s = arg_str(cx, rt, c, 0)?;
    // Beacon: el parser de URL, siempre en UTF-8 (no la codificacion del documento).
    let Some(url) = crate::page::resolve_utf8(cx, &s) else {
        return Err(crate::exc::dom_err(cx, rt, "TypeError", &format!("Failed to execute 'sendBeacon' on 'Navigator': Invalid URL '{s}'.")));
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Err(cx.type_error(rt, "Failed to execute 'sendBeacon' on 'Navigator': Beacons are only supported over HTTP(S)."));
    }
    let data = c.arg(1);
    crate::data::reject_shared(cx, rt, data, "Failed to execute 'sendBeacon' on 'Navigator'")?;
    let (body, ctype): (Option<Rc<[u8]>>, Option<&str>) = if data.is_nullish() {
        (None, None)
    } else if let Some(b) = rt.buffer_bytes(data) {
        (Some(b.into()), None)
    } else {
        let t = to_str(cx, rt, data)?;
        (Some(t.into_bytes().into()), Some("text/plain;charset=UTF-8"))
    };
    if body.as_ref().is_some_and(|b| b.len() > MAX_BEACON_BYTES) {
        return boolean(false);
    }
    // CSP `connect-src`: no sale, pero se acepto (como en el estandar, la negativa llega despues).
    if !crate::csp::check_connect(cx, &url) {
        return boolean(true);
    }
    let mut headers = Vec::new();
    if let Some(t) = ctype {
        headers.push(("content-type".to_string(), t.to_string()));
    }
    let req = FetchRequest {
        url: url.as_str().to_string(),
        method: "POST".into(),
        headers,
        body,
        mode: "no-cors".into(),
        credentials: "include".into(),
        cache: "default".into(),
        redirect: "follow".into(),
        referrer_policy: String::new(),
        integrity: String::new(),
        keepalive: true,
        destination: Destination::Empty,
        csp_src: crate::csp::connect_lists(cx),
    };
    // La respuesta no le llega a nadie: la ventana ignora las de peticiones que no conoce. Se
    // recuerda solo para avisar si una redireccion suya choca con la CSP.
    let id = cx.host().fetch(req);
    if let Some(id) = id {
        let mut p = cx.page.borrow_mut();
        if p.net.beacons.len() >= crate::net::MAX_BEACONS {
            p.net.beacons.pop_front();
        }
        p.net.beacons.push_back(id);
    }
    boolean(id.is_some())
}

// ---- visualViewport ----

fn viewport_obj(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "visualViewport")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("VisualViewport");
    let v = cx.new_obj(rt, c, ObjData::Plain)?;
    cx.slot_set(rt, g, "visualViewport", v)?;
    Ok(v)
}

/// Cambio el tamano de la ventana: `resize` tambien en `visualViewport`.
#[doc(hidden)] // interno de rsm-webapi
pub fn on_resize(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "visualViewport")?;
    if v.is_object() {
        let t = events::target_of(cx, rt, v)?;
        let (ev, d) = events::new_event(cx, rt, "Event", "resize", false, false)?;
        events::with_event(cx, d, |e| e.trusted = true);
        events::dispatch(cx, rt, t, v, ev, d)?;
    }
    Ok(())
}

fn vp(f: fn(&crate::host::Viewport, &crate::host::ScrollMetrics) -> f64) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, _, _| {
        let v = cx.host().viewport();
        let s = cx.with_host(|h, d| h.scroll_metrics(d, None));
        num(f(&v, &s))
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let wp = Cls::new(cx, "WindowProperties")
        .named_getter(|cx, rt, _, name| match named_element(cx, name) {
            Some((n, true)) => crate::frames::content_window(cx, rt, n).map(Some),
            Some((n, false)) => cx.wrap(rt, n).map(Some),
            None => Ok(None),
        })
        // `window[i]`: la ventana del marco i-esimo.
        .indexed(|cx, rt, _, i| crate::frames::nth_frame(cx, rt, i), |cx, _, _| crate::frames::frame_count(cx))
        .plain(rt, reg);
    let g = rt.global_object();
    let _ = rt.delete_property(g, "WindowProperties");
    let _ = wp;
    (crate::areas::areas().perf_register_observers)(cx, rt, reg)?;
    let fonts = Cls::new(cx, "FontFaceSet")
        .parent(reg.get("EventTarget"))
        .getter("ready", |cx, rt, c| cx.slot_get(rt, c.this, "ready"))
        .getter("status", |cx, rt, _| {
            let done = cx.page.borrow().ready_state == "complete";
            sv(rt, if done { "loaded" } else { "loading" })
        })
        .getter("size", |_, _, _| num(0.0))
        .method("check", 1, |cx, rt, c| {
            need(cx, rt, c, 1, "check")?;
            arg_str(cx, rt, c, 0)?;
            boolean(cx.page.borrow().ready_state == "complete")
        })
        .method("load", 1, |cx, rt, c| {
            need(cx, rt, c, 1, "load")?;
            arg_str(cx, rt, c, 0)?;
            let p = rt.create_promise();
            let a = rt.array(&[])?;
            rt.fulfill_promise(p, a).map_err(|e| cx.jerr(e))?;
            Ok(p)
        })
        .method("has", 1, |_, _, _| boolean(false))
        .method("forEach", 1, |_, _, _| UNDEF);
    let fonts = events::handler_props(fonts, &["loading", "loadingdone", "loadingerror"]);
    fonts.obj(rt, reg);
    let vv = Cls::new(cx, "VisualViewport")
        .parent(reg.get("EventTarget"))
        .getter("width", vp(|v, _| v.width))
        .getter("height", vp(|v, _| v.height))
        .getter("offsetLeft", |_, _, _| num(0.0))
        .getter("offsetTop", |_, _, _| num(0.0))
        .getter("pageLeft", vp(|_, s| s.scroll_left))
        .getter("pageTop", vp(|_, s| s.scroll_top))
        .getter("scale", |_, _, _| num(1.0));
    let vv = events::handler_props(vv, &["resize", "scroll", "scrollend"]);
    vv.obj(rt, reg);
    Ok(())
}

/// Coloca los objetos en la ventana, el documento y el navegador.
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    // Elementos con nombre: objeto entre `Window.prototype` y `EventTarget.prototype`.
    let wp = rt.new_host_object(cx.c().get("WindowProperties"), 0);
    let winp = rt.class_prototype(cx.c().get("Window"));
    let etp = rt.class_prototype(cx.c().get("EventTarget"));
    let sp = cx.misc(rt, "setProto");
    call(cx, rt, sp, Value::UNDEFINED, &[wp, etp])?;
    call(cx, rt, sp, Value::UNDEFINED, &[winp, wp])?;
    (crate::areas::areas().perf_install)(cx, rt)?;
    let def = rt
        .eval("(function(){const d=Object.defineProperty;return(o,n,g)=>d(o,n,{__proto__:null,get:g,enumerable:true,configurable:true});})()", "rsm:extras")
        .map_err(|e| cx.jerr(e))?;
    let docp = rt.class_prototype(cx.c().get("Document"));
    let c3 = cx.clone();
    let g = rt.new_function("get fonts", 0, move |rt, _| fonts_obj(&c3, rt));
    let k = rt.string("fonts")?;
    call(cx, rt, def, Value::UNDEFINED, &[docp, k, g])?;
    let c4 = cx.clone();
    let g = rt.new_function("get visualViewport", 0, move |rt, _| viewport_obj(&c4, rt));
    let k = rt.string("visualViewport")?;
    call(cx, rt, def, Value::UNDEFINED, &[winp, k, g])?;
    let navp = rt.class_prototype(cx.c().get("Navigator"));
    let c5 = cx.clone();
    let f = rt.new_function("sendBeacon", 1, move |rt, call| send_beacon(&c5, rt, call));
    rt.define_property(navp, "sendBeacon", f, false).map_err(|e| cx.jerr(e))?;
    let _ = Tgt::Window;
    Ok(())
}
