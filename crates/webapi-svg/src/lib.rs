//! DOM de SVG: geometria de los elementos (`getBBox`, `getCTM`, trazados), medidas del texto y,
//! en `svgdom.js`, los valores animables (`SVGAnimatedLength` y compania). La geometria y la
//! colocacion del texto las calcula el integrador en unidades de usuario. El nucleo crea las
//! interfaces de cada elemento y llama aqui por sus enganches.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod matrix;

use rsm_dom::{Namespace, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::element::this_element;
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::geometry::dom_rect;
use rsm_webapi_core::obj::ObjData;
use rsm_webapi_host::host::{Rect, SvgChar};
use std::rc::Rc;

/// `SVGGraphicsElement.getBBox()`: caja de lo que dibuja, sin trazo. Vacia si no dibuja nada.
fn get_bbox(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let g = cx.with_host(|h, d| h.svg_geometry(d, n, None));
    let r = g.and_then(|g| g.bbox).unwrap_or(Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 });
    dom_rect(cx, rt, r)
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
        return Err(dom_err(cx, rt, "InvalidStateError", "The element's path is empty."));
    };
    point(cx, rt, x, y)
}

fn point(cx: &Cx, rt: &mut Runtime, x: f64, y: f64) -> Res<Value> {
    let f = cx.misc(rt, "domPoint");
    rt.call_raw(f, Value::UNDEFINED, &[Value::number(x), Value::number(y)])
}

/// `getCTM()` y `getScreenCTM()`.
fn get_ctm(cx: &Cx, rt: &mut Runtime, call: &CallInfo, screen: bool) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let Some((near, outer)) = cx.with_host(|h, d| h.svg_ctm(d, n)) else { return Ok(Value::NULL) };
    let values: Vec<Value> = (if screen { outer } else { near }).iter().map(|v| Value::number(*v)).collect();
    let values = array(rt, &values)?;
    let f = cx.misc(rt, "domMatrix");
    rt.call_raw(f, Value::UNDEFINED, &[values])
}

pub fn graphics(c: Cls) -> Cls {
    c.method("getBBox", 0, get_bbox)
        .method("getCTM", 0, |cx, rt, call| get_ctm(cx, rt, call, false))
        .method("getScreenCTM", 0, |cx, rt, call| get_ctm(cx, rt, call, true))
}

/// Los caracteres del `<text>` o `<tspan>` sobre el que se llama.
fn chars(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Vec<SvgChar>> {
    let n = this_element(cx, rt, call)?;
    Ok(cx.with_host(|h, d| h.svg_text(d, n)))
}

/// Indice de caracter (`unsigned long`), con `IndexSizeError` si no existe.
fn char_index(cx: &Cx, rt: &mut Runtime, call: &CallInfo, len: usize, method: &str) -> Res<usize> {
    let v = to_num(cx, rt, call.arg(0))?;
    // ToUint32: un negativo da la vuelta y queda fuera de rango.
    let i = if v.is_finite() { v.trunc().rem_euclid(4_294_967_296.0) as usize } else { 0 };
    if i < len {
        return Ok(i);
    }
    let text =
        format!("Failed to execute '{method}' on 'SVGTextContentElement': The charnum provided ({i}) is greater than or equal to the maximum bound ({len}).");
    Err(dom_err(cx, rt, "IndexSizeError", &text))
}

fn one_char(cx: &Cx, rt: &mut Runtime, call: &CallInfo, method: &str) -> Res<SvgChar> {
    need(cx, rt, call, 1, method)?;
    let c = chars(cx, rt, call)?;
    let i = char_index(cx, rt, call, c.len(), method)?;
    Ok(c[i])
}

/// Suma de avances; la segunda mitad de un par sustituto no vuelve a contar.
fn advance(chars: &[SvgChar]) -> f64 {
    chars.iter().enumerate().filter(|(i, c)| *i == 0 || !c.trailing).map(|(_, c)| c.advance).sum()
}

/// `SVGTextContentElement`: medidas sobre el texto ya colocado.
pub fn text_content(c: Cls) -> Cls {
    c.method("getNumberOfChars", 0, |cx, rt, call| Ok(Value::number(chars(cx, rt, call)?.len() as f64)))
        .method("getComputedTextLength", 0, |cx, rt, call| Ok(Value::number(advance(&chars(cx, rt, call)?))))
        .method("getSubStringLength", 2, |cx, rt, call| {
            need(cx, rt, call, 2, "getSubStringLength")?;
            let c = chars(cx, rt, call)?;
            let i = char_index(cx, rt, call, c.len(), "getSubStringLength")?;
            let n = to_num(cx, rt, call.arg(1))?;
            let n = if n.is_finite() { n.trunc().rem_euclid(4_294_967_296.0) as usize } else { 0 };
            Ok(Value::number(advance(&c[i..i.saturating_add(n).min(c.len())])))
        })
        .method("getStartPositionOfChar", 1, |cx, rt, call| {
            let c = one_char(cx, rt, call, "getStartPositionOfChar")?;
            point(cx, rt, c.start.0, c.start.1)
        })
        .method("getEndPositionOfChar", 1, |cx, rt, call| {
            let c = one_char(cx, rt, call, "getEndPositionOfChar")?;
            point(cx, rt, c.end.0, c.end.1)
        })
        .method("getExtentOfChar", 1, |cx, rt, call| {
            let c = one_char(cx, rt, call, "getExtentOfChar")?;
            dom_rect(cx, rt, c.extent)
        })
        .method("getRotationOfChar", 1, |cx, rt, call| Ok(Value::number(one_char(cx, rt, call, "getRotationOfChar")?.rotate)))
        .method("getCharNumAtPosition", 0, |cx, rt, call| {
            let p = call.arg(0);
            let mut at = [0.0, 0.0];
            if p.is_object() {
                for (slot, name) in at.iter_mut().zip(["x", "y"]) {
                    let v = rt.get_property(p, name).map_err(|e| cx.jerr(e))?;
                    if v != Value::UNDEFINED {
                        *slot = to_num(cx, rt, v)?;
                    }
                }
            }
            let inside = |r: Rect| at[0] >= r.x && at[0] < r.x + r.width && at[1] >= r.y && at[1] < r.y + r.height;
            // El que se pinta encima es el ultimo.
            let found = chars(cx, rt, call)?.iter().enumerate().filter(|(_, c)| !c.trailing && inside(c.extent)).map(|(i, _)| i).next_back();
            Ok(Value::number(found.map_or(-1.0, |i| i as f64)))
        })
}

/// Define las clases de valores de SVG y sus propiedades en los elementos.
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    matrix::install(cx, rt)?;
    let element = |cx: &Cx, rt: &mut Runtime, v: Value| -> Res<NodeId> {
        match cx.node_of(rt, v).filter(|n| cx.doc().element(*n).is_some_and(|e| e.namespace == Namespace::Svg)) {
            Some(n) => Ok(n),
            None => Err(cx.type_error(rt, "Illegal invocation")),
        }
    };
    let c1 = cx.clone();
    let viewport = rt.new_function("", 1, move |rt, call| {
        let n = element(&c1, rt, call.arg(0))?;
        let (w, h, em) = c1.with_host(|h, d| h.svg_viewport(d, n));
        array(rt, &[Value::number(w), Value::number(h), Value::number(em)])
    });
    let c2 = cx.clone();
    let anim_string = rt.new_function("", 2, move |rt, call| {
        element(&c2, rt, call.arg(0))?;
        let c = c2.c().get("SVGAnimatedString");
        let o = c2.new_obj(rt, c, ObjData::Plain)?;
        c2.slot_set(rt, o, "el", call.arg(0))?;
        c2.slot_set(rt, o, "attr", call.arg(1))?;
        Ok(o)
    });
    let f = rt.eval_internal(include_str!("svgdom.js"), "rsm:svgdom").map_err(|e| cx.jerr(e))?;
    let [later, ran] = rsm_webapi_core::deferred::helpers(cx, rt);
    let [class_of, member, constants, capture] = rsm_webapi_core::deferred::completers(cx, rt);
    rt.call_raw(f, Value::UNDEFINED, &[viewport, anim_string, later, ran, class_of, member, constants, capture])?;
    Ok(())
}

pub fn geometry(c: Cls) -> Cls {
    c.method("getTotalLength", 0, get_total_length).method("getPointAtLength", 1, get_point_at_length)
}
