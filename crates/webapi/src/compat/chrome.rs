//! `chrome.loadTimes()`, `chrome.csi()` y `chrome.app` en el `window.chrome` que crea el nucleo
//! (si no lo crea, no hay nada que hacer). Las formas y los valores fijos son los de Chrome; los
//! instantes y el protocolo salen de la misma linea de tiempo que `performance`; lo que no se
//! sabe queda a 0 o como "unknown". De la clase de navegacion solo se distinguen la recarga y el
//! historial; lo demas es "Other" (Chrome dice lo mismo de una URL escrita en la barra, pero
//! "LinkClicked" de un enlace).

use super::method;
use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use std::rc::Rc;

/// Instantes absolutos (ms) de la navegacion, de su `DOMContentLoaded` y de su `load` (0 si
/// aun no han llegado).
fn times(cx: &Cx) -> (f64, f64, f64) {
    let origin = rsm_webapi_core::window_api::coarse(cx.page.borrow().time_origin);
    let at = |t: f64| if t > 0.0 { origin + t } else { 0.0 };
    (origin, at(cx.ex.interactive.get()), at(cx.ex.complete.get()))
}

fn put(cx: &Cx, rt: &mut Runtime, o: Value, k: &str, v: Value) -> Res<()> {
    rt.define_property(o, k, v, true).map_err(|e| cx.jerr(e))
}

fn load_times(cx: &Cx, rt: &mut Runtime) -> rsm_js::HostResult {
    let (start, dcl, load) = times(cx);
    let paint = rsm_webapi_perf::kinds::first_paint(cx, rt)?;
    let paint = if paint > 0.0 { start + paint } else { 0.0 };
    let (commit, protocol, kind) = {
        let page = cx.page.borrow();
        let n = &page.navigation;
        // La ultima marca es `responseStart`; 0 sin red.
        let commit = n.response.marks.last().map_or(0.0, |m| *m);
        (start + rsm_webapi_core::window_api::coarse(commit), n.response.next_hop_protocol.clone(), n.kind)
    };
    let o = rt.object();
    let s = |ms: f64| Value::number(ms / 1000.0);
    for (k, v) in [
        ("requestTime", s(start)),
        ("startLoadTime", s(start)),
        ("commitLoadTime", s(commit)),
        ("finishDocumentLoadTime", s(dcl)),
        ("finishLoadTime", s(load)),
        ("firstPaintTime", s(paint)),
        ("firstPaintAfterLoadTime", Value::number(0.0)),
    ] {
        put(cx, rt, o, k, v)?;
    }
    let kind = rt.string(match kind {
        1 => "Reload",
        2 => "BackForward",
        _ => "Other",
    })?;
    put(cx, rt, o, "navigationType", kind)?;
    let h2 = protocol == "h2";
    put(cx, rt, o, "wasFetchedViaSpdy", Value::boolean(h2))?;
    put(cx, rt, o, "wasNpnNegotiated", Value::boolean(h2))?;
    let negotiated = rt.string(if h2 { "h2" } else { "unknown" })?;
    put(cx, rt, o, "npnNegotiatedProtocol", negotiated)?;
    put(cx, rt, o, "wasAlternateProtocolAvailable", Value::FALSE)?;
    let info = rt.string(if protocol.is_empty() { "unknown" } else { &protocol })?;
    put(cx, rt, o, "connectionInfo", info)?;
    Ok(o)
}

/// `tran` de Chrome para una navegacion "Other".
const TRANSITION_OTHER: f64 = 15.0;

fn csi(cx: &Cx, rt: &mut Runtime) -> rsm_js::HostResult {
    let (start, dcl, _) = times(cx);
    let o = rt.object();
    put(cx, rt, o, "startE", Value::number(start.floor()))?;
    put(cx, rt, o, "onloadT", Value::number(dcl.floor()))?;
    put(cx, rt, o, "pageT", Value::number(rsm_webapi_core::window_api::coarse_now(cx)))?;
    put(cx, rt, o, "tran", Value::number(TRANSITION_OTHER))?;
    Ok(o)
}

fn constants(cx: &Cx, rt: &mut Runtime, pairs: &[(&str, &str)]) -> rsm_js::HostResult {
    let o = rt.object();
    for (k, v) in pairs {
        let v = rt.string(v)?;
        put(cx, rt, o, k, v)?;
    }
    Ok(o)
}

/// `chrome.app` de una pagina que no es una aplicacion instalada.
fn app(cx: &Rc<Cx>, rt: &mut Runtime) -> rsm_js::HostResult {
    let o = rt.object();
    put(cx, rt, o, "isInstalled", Value::FALSE)?;
    method(cx, rt, o, "getDetails", 0, |_, _, _| Ok(Value::NULL))?;
    method(cx, rt, o, "getIsInstalled", 0, |_, _, _| Ok(Value::FALSE))?;
    // La respuesta llega en otra tarea, como en Chrome.
    method(cx, rt, o, "installState", 1, |cx, rt, info| {
        let cb = info.arg(0);
        if !is_callable(rt, cb) {
            return Err(cx.type_error(rt, "Error in invocation of app.installState(function callback)"));
        }
        let cb = rt.root(cb);
        rsm_webapi_core::eventloop::queue_task(
            cx,
            Box::new(move |cx, rt| {
                let f = cb.get(rt);
                let s = rt.string("not_installed")?;
                call(cx, rt, f, Value::UNDEFINED, &[s])?;
                Ok(())
            }),
        );
        Ok(Value::UNDEFINED)
    })?;
    method(cx, rt, o, "runningState", 0, |_, rt, _| sv(rt, "cannot_run"))?;
    let install = constants(cx, rt, &[("DISABLED", "disabled"), ("INSTALLED", "installed"), ("NOT_INSTALLED", "not_installed")])?;
    put(cx, rt, o, "InstallState", install)?;
    let running = constants(cx, rt, &[("CANNOT_RUN", "cannot_run"), ("READY_TO_RUN", "ready_to_run"), ("RUNNING", "running")])?;
    put(cx, rt, o, "RunningState", running)?;
    Ok(o)
}

pub(super) fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let g = rt.global_object();
    let chrome = rt.get_property(g, "chrome").map_err(|e| cx.jerr(e))?;
    if !chrome.is_object() {
        return Ok(());
    }
    // En el orden de Chrome, y anonimas como alli: `function () { [native code] }`.
    let c = cx.clone();
    let f = rt.new_function("", 0, move |rt, _| load_times(&c, rt));
    put(cx, rt, chrome, "loadTimes", f)?;
    let c = cx.clone();
    let f = rt.new_function("", 0, move |rt, _| csi(&c, rt));
    put(cx, rt, chrome, "csi", f)?;
    let a = app(cx, rt)?;
    put(cx, rt, chrome, "app", a)?;
    Ok(())
}
