//! Miembros propios de los elementos de SVG: `getBBox`, `getTotalLength`, `getPointAtLength` y
//! `viewBox`. La geometria la calcula el integrador en las unidades de usuario del elemento.

use crate::bind::*;
use crate::cx::{Cx, Res};
use crate::element::this_element;
use crate::host::Rect;
use rsm_js::{CallInfo, HostResult, Runtime, Value};

/// `SVGGraphicsElement.getBBox()`: caja de lo que dibuja, sin trazo. Vacia si no dibuja nada.
fn get_bbox(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let g = cx.with_host(|h, d| h.svg_geometry(d, n, None));
    let r = g.and_then(|g| g.bbox).unwrap_or(Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 });
    crate::geometry::dom_rect(cx, rt, r)
}

fn get_total_length(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let g = cx.with_host(|h, d| h.svg_geometry(d, n, None));
    Ok(Value::number(g.map_or(0.0, |g| g.length)))
}

fn get_point_at_length(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    need(cx, rt, call, 1, "getPointAtLength")?;
    let d = to_num(cx, rt, call.arg(0))?;
    if !d.is_finite() {
        return Err(cx.type_error(rt, "Failed to execute 'getPointAtLength' on 'SVGGeometryElement': The provided float value is non-finite."));
    }
    let g = cx.with_host(|h, doc| h.svg_geometry(doc, n, Some(d)));
    let Some((x, y)) = g.and_then(|g| g.point) else {
        return Err(crate::exc::dom_err(cx, rt, "InvalidStateError", "The element's path is empty."));
    };
    point(cx, rt, x, y)
}

fn point(cx: &Cx, rt: &mut Runtime, x: f64, y: f64) -> Res<Value> {
    let g = rt.global_object();
    let c = rt.get_property(g, "DOMPoint").map_err(|e| cx.jerr(e))?;
    rt.construct_object(c, &[Value::number(x), Value::number(y)]).map_err(|e| cx.jerr(e))
}

pub(crate) fn graphics(c: Cls) -> Cls {
    c.method("getBBox", 0, get_bbox)
}

pub(crate) fn geometry(c: Cls) -> Cls {
    c.method("getTotalLength", 0, get_total_length).method("getPointAtLength", 1, get_point_at_length)
}
