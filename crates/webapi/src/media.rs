//! `HTMLMediaElement` en un navegador que no reproduce ningun formato.
//!
//! No simula una reproduccion: dice la verdad con las respuestas que el estandar preve para un
//! navegador sin codecs. `canPlayType` devuelve la cadena vacia, el elemento no tiene nunca
//! datos (`HAVE_NOTHING`, duracion desconocida) y `play()` rechaza con `NotSupportedError`. Con
//! eso las paginas recurren a su imagen fija en vez de fallar por una API ausente.
//!
//! No soportado: pistas, `MediaSource`, `captureStream` y la velocidad de reproduccion; tampoco
//! se disparan `error` ni `emptied` al poner una fuente.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::element::this_element;
use crate::exc::dom_err;
use rsm_js::{Runtime, Value};
use std::rc::Rc;

const NETWORK: &[(&str, u16)] = &[("NETWORK_EMPTY", 0), ("NETWORK_IDLE", 1), ("NETWORK_LOADING", 2), ("NETWORK_NO_SOURCE", 3), ("HAVE_NOTHING", 0), ("HAVE_METADATA", 1), ("HAVE_CURRENT_DATA", 2), ("HAVE_FUTURE_DATA", 3), ("HAVE_ENOUGH_DATA", 4)];
const ERRORS: &[(&str, u16)] = &[("MEDIA_ERR_ABORTED", 1), ("MEDIA_ERR_NETWORK", 2), ("MEDIA_ERR_DECODE", 3), ("MEDIA_ERR_SRC_NOT_SUPPORTED", 4)];

/// El elemento declara alguna fuente.
fn has_source(cx: &Cx, n: rsm_dom::NodeId) -> bool {
    let d = cx.doc();
    d.attr(n, "src").is_some_and(|s| !s.is_empty()) || d.children(n).any(|c| d.element(c).is_some_and(|e| e.is_html("source")))
}

pub(crate) fn extras(c: Cls) -> Cls {
    c.method("canPlayType", 1, |cx, rt, call| {
        this_element(cx, rt, call)?;
        sv(rt, "")
    })
    .method("play", 0, |cx, rt, call| {
        this_element(cx, rt, call)?;
        let p = rt.create_promise();
        let e = dom_err(cx, rt, "NotSupportedError", "The element has no supported sources.");
        rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
        Ok(p)
    })
    .method("pause", 0, |cx, rt, call| {
        this_element(cx, rt, call)?;
        UNDEF
    })
    .method("load", 0, |cx, rt, call| {
        this_element(cx, rt, call)?;
        UNDEF
    })
    .getter("paused", |_, _, _| boolean(true))
    .getter("ended", |_, _, _| boolean(false))
    .getter("seeking", |_, _, _| boolean(false))
    .getter("duration", |_, _, _| num(f64::NAN))
    .getter("readyState", |_, _, _| num(0.0))
    .getter("networkState", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        num(if has_source(cx, n) { 3.0 } else { 0.0 })
    })
    .getter("error", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        if !cx.doc().attr(n, "src").is_some_and(|s| !s.is_empty()) {
            return Ok(Value::NULL);
        }
        let c = cx.c().get("MediaError");
        cx.new_obj(rt, c, crate::obj::ObjData::Plain)
    })
    .getter("currentSrc", |_, rt, _| sv(rt, ""))
    .accessor("currentTime", |_, _, _| num(0.0), |_, _, _| UNDEF)
    .accessor("muted", |cx, rt, call| muted(cx, rt, call.this), |cx, rt, call| {
        let v = Value::boolean(to_bool(rt, call.arg(0)));
        cx.slot_set(rt, call.this, "muted", v)?;
        UNDEF
    })
    .accessor("volume", |cx, rt, call| {
        let v = cx.slot_get(rt, call.this, "volume")?;
        num(v.as_number().unwrap_or(1.0))
    }, |cx, rt, call| {
        let v = to_num(cx, rt, call.arg(0))?;
        if !(0.0..=1.0).contains(&v) {
            return Err(dom_err(cx, rt, "IndexSizeError", "The volume provided is outside the range [0, 1]."));
        }
        cx.slot_set(rt, call.this, "volume", Value::number(v))?;
        UNDEF
    })
}

fn muted(cx: &Cx, rt: &mut Runtime, this: Value) -> rsm_js::HostResult {
    let v = cx.slot_get(rt, this, "muted")?;
    if !v.is_undefined() {
        return Ok(v);
    }
    let on = cx.node_of(rt, this).is_some_and(|n| cx.doc().attr(n, "muted").is_some());
    boolean(on)
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let id = Cls::new(cx, "MediaError").getter("code", |_, _, _| num(4.0)).getter("message", |_, rt, _| sv(rt, "MEDIA_ELEMENT_ERROR: Format error")).obj(rt, reg);
    crate::classes::constants(rt, id, ERRORS)?;
    crate::classes::constants(rt, reg.get("HTMLMediaElement"), NETWORK)
}
